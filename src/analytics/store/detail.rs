//! Local token detail is an extension of the existing private ledger, never part
//! of the schema-1 remote summary. Keep event admission and cursors atomic.
use super::*;
use serde::Deserialize;

const PAGE: usize = 1024;
pub(super) const MAX_MIB: i64 = 1024;
const REPORT_SCAN: usize = 8192;
const CREATE: &str = "
CREATE TABLE IF NOT EXISTS detail_policy(
 id INTEGER PRIMARY KEY CHECK(id=1), enabled INTEGER NOT NULL, since INTEGER NOT NULL,
 days INTEGER NOT NULL, mib INTEGER NOT NULL, salt TEXT NOT NULL, entries INTEGER NOT NULL DEFAULT 0,
 trimmed INTEGER NOT NULL DEFAULT 0, evicted INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS detail(
 id INTEGER PRIMARY KEY AUTOINCREMENT, at INTEGER NOT NULL, provider TEXT NOT NULL,
 session TEXT NOT NULL, account TEXT NOT NULL, model TEXT NOT NULL,
 input INTEGER, output INTEGER, hit INTEGER, written INTEGER, reasoning INTEGER, other INTEGER);
CREATE INDEX IF NOT EXISTS detail_time ON detail(at,id);
CREATE TRIGGER IF NOT EXISTS detail_add AFTER INSERT ON detail BEGIN
 UPDATE detail_policy SET entries=entries+1 WHERE id=1; END;
CREATE TRIGGER IF NOT EXISTS detail_drop AFTER DELETE ON detail BEGIN
 UPDATE detail_policy SET entries=entries-1,evicted=evicted+1,trimmed=max(trimmed,OLD.at+1) WHERE id=1; END;
CREATE TABLE IF NOT EXISTS detail_context(source BLOB PRIMARY KEY, file BLOB NOT NULL,
 model TEXT NOT NULL, account TEXT NOT NULL, observed INTEGER NOT NULL, continuous INTEGER NOT NULL, splits INTEGER NOT NULL) WITHOUT ROWID;
CREATE TRIGGER IF NOT EXISTS detail_expire AFTER DELETE ON cursors BEGIN
 DELETE FROM detail_context WHERE source=OLD.source; END;
CREATE INDEX IF NOT EXISTS detail_age ON detail_context(observed);";

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    Initialize,
    Status,
    Configure {
        epoch: String,
        enabled: bool,
        days: i64,
        mib: i64,
        confirm: bool,
    },
    Clear {
        epoch: String,
        confirm: bool,
    },
    Read {
        from: i64,
        until: i64,
        cursor: Option<Cursor>,
        bins: Option<Vec<i64>>,
    },
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Cursor {
    epoch: String,
    high: i64,
    evicted: i64,
    at: i64,
    id: i64,
    floor: i64,
}

pub(super) fn exists(db: &Connection) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='detail_policy' AND type='table')",
        [],
        |r| r.get(0),
    )?)
}
fn uuid() -> String {
    uuid::Uuid::new_v4().to_string()
}
fn limit(mib: i64) -> i64 {
    // Conservative 1 KiB admission charge for a bounded row plus time index.
    mib * 1024
}
// A request scope is also a replay guard. A fixed 10k quota would stop
// request-based providers long before their configured detail budget.
pub(super) fn admission_rows(tx: &Connection) -> Result<i64> {
    if !exists(tx)? {
        return Ok(0);
    }
    let mib: i64 = tx
        .query_row("SELECT mib FROM detail_policy WHERE enabled=1", [], |r| {
            r.get(0)
        })
        .optional()?
        .unwrap_or(0);
    Ok(limit(mib.clamp(0, MAX_MIB)))
}
pub(super) fn prune_detail(tx: &Connection, now: i64) -> Result<()> {
    if !exists(tx)? {
        return Ok(());
    }
    let (days, n, mib): (i64, i64, i64) = tx.query_row(
        "SELECT min(days,retention),entries,mib FROM detail_policy,metadata",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let cutoff = now - days * DAY;
    tx.execute("DELETE FROM detail WHERE id IN (SELECT id FROM detail WHERE at<? ORDER BY at,id LIMIT 1000)",[cutoff])?;
    if n >= limit(mib) {
        tx.execute(
            "DELETE FROM detail WHERE id IN (SELECT id FROM detail ORDER BY at,id LIMIT ?)",
            [(n - limit(mib) + 128).min(1000)],
        )?;
    }
    tx.execute("DELETE FROM detail_context WHERE source IN (SELECT source FROM detail_context WHERE observed<? ORDER BY observed LIMIT 256)",[cutoff])?;
    Ok(())
}
pub(super) fn boundary(tx: &Connection, now: i64, purge: bool) -> Result<()> {
    if !exists(tx)? {
        return Ok(());
    }
    tx.execute("DELETE FROM detail_context", [])?;
    tx.execute("UPDATE detail_policy SET since=?,days=min(days,(SELECT retention FROM metadata)),enabled=enabled AND (SELECT enabled FROM metadata)",[now])?;
    if purge {
        tx.execute("DELETE FROM detail", [])?;
        tx.execute("UPDATE detail_policy SET salt=?,trimmed=0", [uuid()])?;
    }
    Ok(())
}
fn status(tx: &Connection, now: i64) -> Result<Value> {
    let (epoch, on, retention): (String, bool, i64) =
        tx.query_row("SELECT epoch,enabled,retention FROM metadata", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?;
    let pages: i64 = tx.query_row("PRAGMA page_count", [], |r| r.get(0))?;
    let mut result = json!({"epoch":epoch,"daily":on,"retention":retention,"enabled":false,"days":retention.min(14),"mib":64,"entries":0,"bytes":4096*pages,"now":now});
    if exists(tx)? {
        let policy=tx.query_row("SELECT enabled,since,days,mib,entries,trimmed,salt,evicted FROM detail_policy",[],|r|Ok(json!({
            "enabled":on&&r.get::<_,bool>(0)?,"since":r.get::<_,i64>(1)?,"days":r.get::<_,i64>(2)?.min(retention),
            "mib":r.get::<_,i64>(3)?,"entries":r.get::<_,i64>(4)?,"trimmed":r.get::<_,i64>(5)?,"salt":r.get::<_,String>(6)?,"evicted":r.get::<_,i64>(7)?
        })))?;
        result
            .as_object_mut()
            .unwrap()
            .extend(policy.as_object().unwrap().clone());
    }
    if result["entries"].as_i64().unwrap_or_default() > 0 {
        let cutoff = now - result["days"].as_i64().unwrap() * DAY;
        // Two indexed seeks. Do not scan retained detail for settings.
        let (first, last): (Option<i64>, Option<i64>) = tx.query_row(
            "SELECT (SELECT at FROM detail WHERE at>=?1 ORDER BY at,id LIMIT 1),
                    (SELECT at FROM detail WHERE at>=?1 ORDER BY at DESC,id DESC LIMIT 1)",
            [cutoff],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        result["first"] = json!(first);
        result["last"] = json!(last);
    }
    Ok(result)
}

pub(crate) fn handle(root: &Path, value: Value, now: i64) -> Result<Value> {
    let req: Request = serde_json::from_value(value)?;
    let initialize = matches!(req, Request::Initialize);
    let write = initialize || matches!(req, Request::Configure { .. } | Request::Clear { .. });
    let Some(mut db) = Store::open(&root.join("analytics"), initialize, write)? else {
        ensure!(!write, "Enable private analytics first");
        return Ok(
            json!({"epoch":NIL_EPOCH,"daily":false,"enabled":false,"days":14,"retention":90,"mib":64,"bytes":0,"entries":0,"now":now,"rows":[]}),
        );
    };
    let tx = db.db.transaction_with_behavior(if write {
        TransactionBehavior::Immediate
    } else {
        TransactionBehavior::Deferred
    })?;
    let before = status(&tx, now)?;
    match req {
        Request::Initialize => {
            // Installed desktop startup only. Every explicit setting, even
            // saving the legacy OFF value, increments metadata.revision.
            // Check both decisions under the same writer lock as their edits.
            let (enabled, revision, retention): (bool, i64, i64) = tx.query_row(
                "SELECT enabled,revision,retention FROM metadata WHERE id=1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?;
            if exists(&tx)? || (!enabled && revision != 0) {
                return Ok(before);
            }
            ensure!((1..=90).contains(&retention), "Invalid analytics retention");
            if !enabled {
                tx.execute(
                    "UPDATE metadata SET enabled=1,boundary=max(boundary,?) WHERE id=1",
                    [now],
                )?;
                gap(&tx, Gap::Observation, now)?;
            }
            tx.execute_batch(CREATE)?;
            tx.execute(
                "INSERT INTO detail_policy(id,enabled,since,days,mib,salt) VALUES(1,1,?,?,64,?)",
                params![now, retention.min(14), uuid()],
            )?;
        }
        Request::Status => return Ok(before),
        Request::Configure {
            epoch,
            enabled,
            days,
            mib,
            confirm,
        } => {
            ensure!(
                confirm
                    && before["epoch"] == epoch
                    && (1..=30).contains(&days)
                    && days <= before["retention"].as_i64().unwrap()
                    && (1..=MAX_MIB).contains(&mib)
                    && (!enabled || before["daily"] == true),
                "Refresh settings and confirm"
            );
            tx.execute_batch(CREATE)?;
            tx.execute("INSERT INTO detail_policy(id,enabled,since,days,mib,salt) VALUES(1,?,?,?,?,?) ON CONFLICT(id) DO UPDATE SET enabled=excluded.enabled,days=excluded.days,mib=excluded.mib,since=excluded.since",params![enabled,now,days,mib,uuid()])?;
            tx.execute("DELETE FROM detail_context", [])?;
            // A shortened policy takes effect immediately, including after a later extension.
            tx.execute("DELETE FROM detail WHERE at<?", [now - days * DAY])?;
            tx.execute("DELETE FROM detail WHERE id IN (SELECT id FROM detail ORDER BY at DESC,id DESC LIMIT -1 OFFSET ?)",[limit(mib)])?;
        }
        Request::Clear { epoch, confirm } => {
            ensure!(
                confirm && before["epoch"] == epoch,
                "Refresh settings and confirm"
            );
            boundary(&tx, now, true)?;
        }
        Request::Read {
            from,
            until,
            cursor,
            bins,
        } => {
            ensure!(
                from >= 0 && from < until && until <= now + 2 * DAY && until - from <= 32 * DAY,
                "Invalid usage period"
            );
            if let Some(times) = &bins {
                ensure!(
                    (2..=33).contains(&times.len())
                        && times.first() == Some(&from)
                        && times.last() == Some(&until)
                        && times.windows(2).all(|p| p[0] < p[1]),
                    "Invalid usage bins"
                );
            }
            let mut out = before;
            out["rows"] = json!([]);
            if !exists(&tx)? {
                return Ok(out);
            }
            let days = out["days"].as_i64().unwrap();
            let floor = now - days * DAY;
            let (high, start, id, floor) = if let Some(c) = cursor {
                ensure!(
                    out["epoch"] == c.epoch
                        && out["evicted"] == c.evicted
                        && c.floor <= floor
                        && c.floor >= floor - if bins.is_some() { 300_000 } else { 60_000 }
                        && c.at >= from
                        && c.at < until
                        && c.id >= 0
                        && c.high >= c.id,
                    "Usage changed, refresh"
                );
                (c.high, c.at, c.id, c.floor)
            } else {
                let high: i64 =
                    tx.query_row("SELECT coalesce(max(id),0) FROM detail", [], |r| r.get(0))?;
                (high, from.max(floor), 0, floor)
            };
            let mut stmt=tx.prepare("SELECT at,id,provider,session,account,model,input,output,hit,written,reasoning,other FROM detail WHERE (at,id)>(?,?) AND at>=? AND at<? AND id<=? ORDER BY at,id LIMIT ?")?;
            if let Some(times) = bins {
                report_page(&mut stmt, &mut out, &times, start, id, floor, high)?;
                return Ok(out);
            }
            let mut rows = stmt
                .query_map(params![start, id, floor, until, high, PAGE + 1], |r| {
                    let n = |i: usize| r.get::<_, Option<i64>>(i);
                    let text = |i: usize| r.get::<_, String>(i);
                    Ok((
                        r.get::<_, i64>(1)?,
                        json!([
                            n(0)?,
                            text(2)?,
                            text(3)?,
                            text(4)?,
                            text(5)?,
                            n(6)?,
                            n(7)?,
                            n(8)?,
                            n(9)?,
                            n(10)?,
                            n(11)?
                        ]),
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            if rows.len() > PAGE {
                rows.pop();
                let (id, r) = rows.last().unwrap();
                out["next"] = json!({"epoch":out["epoch"],"evicted":out["evicted"],"at":r[0],"id":id,"high":high,"floor":floor});
            }
            out["rows"] = Value::Array(rows.into_iter().map(|(_, r)| r).collect());
            return Ok(out);
        }
    }
    tx.execute("UPDATE metadata SET epoch=?,revision=revision+1", [uuid()])?;
    let result = status(&tx, now)?;
    tx.commit()?;
    Ok(result)
}

// Fold a bounded time-index scan on its owner before any network transfer.
// Do not skip the first row belonging to a group that did not fit this page.
fn report_page(
    stmt: &mut rusqlite::Statement<'_>,
    out: &mut Value,
    times: &[i64],
    start: i64,
    id: i64,
    floor: i64,
    high: i64,
) -> Result<()> {
    use std::collections::BTreeMap;
    let until = times.last().context("missing end")?;
    let mut groups = BTreeMap::new();
    let mut rows = stmt.query(params![start, id, floor, until, high, REPORT_SCAN + 1])?;
    let mut last = (start, id);
    let mut count = 0;
    while let Some(row) = rows.next()? {
        let at: i64 = row.get(0)?;
        let bin = times.partition_point(|t| *t <= at) - 1;
        let text = |i| row.get::<_, String>(i);
        let key = (times[bin], text(2)?, text(3)?, text(4)?, text(5)?);
        if count == REPORT_SCAN || (groups.len() == PAGE && !groups.contains_key(&key)) {
            out["next"] = json!({"epoch":out["epoch"],"evicted":out["evicted"],"at":last.0,"id":last.1,"high":high,"floor":floor});
            break;
        }
        let totals = groups.entry(key).or_insert([None::<i64>; 7]);
        for (i, total) in totals.iter_mut().enumerate() {
            // Preserve the denominator for reported reasoning independently.
            let value = if i == 6 {
                if row.get::<_, Option<i64>>(10)?.is_some() {
                    row.get::<_, Option<i64>>(7)?
                } else {
                    None
                }
            } else {
                row.get::<_, Option<i64>>(6 + i)?
            };
            if let Some(n) = value {
                ensure!(n >= 0, "Negative usage");
                *total = Some(
                    total
                        .unwrap_or(0)
                        .checked_add(n)
                        .context("Usage overflow")?,
                );
            }
        }
        count += 1;
        last = (at, row.get(1)?);
    }
    out["rows"] = Value::Array(
        groups
            .into_iter()
            .map(|((bin, provider, session, account, model), n)| {
                json!([
                    bin, provider, session, account, model, n[0], n[1], n[2], n[3], n[4], n[5],
                    n[6]
                ])
            })
            .collect(),
    );
    Ok(())
}

// Hash only explicit, source-scoped binding identifiers. The local view
// resolves these references against the already authorized live catalog.
fn opaque(salt: &str, kind: &str, provider: &str, id: &str) -> String {
    if id.is_empty() {
        return String::new();
    }
    format!(
        "{:x}",
        Sha256::digest(format!("{salt}\0{kind}\0{provider}\0{id}").as_bytes())
    )
}
fn model(value: &Value) -> String {
    value
        .as_str()
        .map(|s| s.strip_prefix("kimi-code/").unwrap_or(s))
        .filter(|s| {
            let lower = s.to_ascii_lowercase();
            s.len() <= 96
                && s.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._-:".contains(&c))
                && (s.starts_with("claude-")
                    || s.starts_with("gpt-")
                    || s.starts_with("codex-")
                    || [
                        "gemini-",
                        "kimi-",
                        "qwen",
                        "deepseek-",
                        "glm-",
                        "grok-",
                        "minimax-",
                        "llama-",
                        "mistral-",
                        "opus-",
                    ]
                    .iter()
                    .any(|prefix| lower.starts_with(prefix))
                    || s.starts_with("o1")
                    || s.starts_with("o3")
                    || s.starts_with("o4"))
        })
        .unwrap_or_default()
        .into()
}
pub(crate) struct Detail {
    provider: String,
    advanced: bool,
    source: Identity,
    file: Identity,
    since: i64,
    session: String,
    account: String,
    previous: String,
    model: String,
    read: Option<u64>,
    write: Option<u64>,
    continuous: bool,
    splits: u8,
}
impl Detail {
    pub(crate) fn begin(
        batch: &NativeBatch<'_>,
        record: &Value,
        source: &Identity,
        file: &Identity,
        continuous: bool,
    ) -> Result<Option<Self>> {
        let tx = &batch.tx;
        if !exists(tx)? {
            return Ok(None);
        }
        let Some((salt, since)) = tx
            .query_row(
                "SELECT salt,since FROM detail_policy WHERE enabled=1",
                [],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
            )
            .optional()?
        else {
            return Ok(None);
        };
        let provider = record["agent"].as_str().unwrap_or_default();
        let key = |kind: &str, field: &str| {
            opaque(
                &salt,
                kind,
                provider,
                record[field]
                    .as_str()
                    .filter(|v| v.len() <= 256 && !v.chars().any(char::is_control))
                    .unwrap_or_default(),
            )
        };
        let prior: Option<(String, String, bool,u8)> = tx
            .query_row(
                "SELECT model,account,continuous,splits FROM detail_context WHERE source=? AND file=?",
                params![source.0.as_slice(), file.0.as_slice()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        let (model, previous, continuous, splits) =
            prior.filter(|_| continuous).unwrap_or_default();
        Ok(Some(Self {
            provider: match provider {
                "codex" | "claude" | "kimi" | "qwen" | "agy" | "dsh" | "opencode" | "hermes" => {
                    provider
                }
                _ => "other",
            }
            .into(),
            advanced: false,
            source: source.clone(),
            file: file.clone(),
            since,
            session: key("session", "conversation_id"),
            account: key("profile", "account_id"),
            previous,
            model,
            read: None,
            write: None,
            continuous,
            splits,
        }))
    }
    pub(crate) fn start_after(&mut self, time: i64) {
        self.since = self.since.max(time);
    }
    pub(crate) fn interrupt(&mut self) {
        self.model.clear();
        self.continuous = false;
    }
    pub(crate) fn snapshot(&mut self, name: &Value, read: Option<u64>) {
        self.model = model(name);
        self.read = read;
    }
    pub(crate) fn advanced(&self) -> bool {
        self.advanced
    }
    pub(crate) fn row(&mut self, row: &Value) {
        match self.provider.as_str() {
            "kimi" => {
                if matches!(row["agentId"].as_str(), None | Some("" | "main")) {
                    if matches!(row["type"].as_str(), Some("profile.bind" | "llm.request")) {
                        self.model = model(&row["modelAlias"]);
                    }
                    self.read = row["usage"]["inputCacheRead"].as_u64();
                    self.write = row["usage"]["inputCacheCreation"].as_u64();
                }
                return;
            }
            "agy" | "qwen" => {
                self.model = model(&row["model"]);
                self.read = if self.provider == "agy" {
                    row["cache_read_tokens"].as_u64()
                } else {
                    row["usageMetadata"]["cachedContentTokenCount"].as_u64()
                };
                return;
            }
            _ => (),
        }
        if row["type"] == "event_msg"
            && matches!(
                row["payload"]["type"].as_str(),
                Some("turn_started" | "task_started")
            )
        {
            self.model.clear();
        }
        if row["type"] == "turn_context" {
            self.model = model(&row["payload"]["model"]);
        }
        if row["type"] == "assistant" {
            let msg = &row["message"];
            self.model = model(&msg["model"]);
            self.read = msg["usage"]["cache_read_input_tokens"].as_u64();
            self.write = msg["usage"]["cache_creation_input_tokens"].as_u64();
        }
    }
    pub(crate) fn save(self, batch: &NativeBatch<'_>, now: i64) -> Result<()> {
        batch.tx.execute(
            "INSERT OR REPLACE INTO detail_context VALUES(?,?,?,?,?,?,?)",
            params![
                self.source.0.as_slice(),
                self.file.0.as_slice(),
                self.model,
                self.previous,
                now,
                self.continuous,
                self.splits
            ],
        )?;
        Ok(())
    }
    pub(super) fn append(
        &mut self,
        db: &Connection,
        event: &Event,
        tokens: &Tokens,
        before: Option<(&Tokens, i64)>,
        cumulative: bool,
    ) -> Result<()> {
        let at = event.observed_ms;
        if at < self.since {
            return Ok(());
        }
        // The daily ledger deliberately carries missing counters forward.
        // Never subtract a cache/reasoning baseline spanning a different
        // interval than the inclusive input/output counter.
        self.advanced = true;
        let prior_splits = self.splits;
        self.splits = u8::from(tokens.input_tokens.is_some() && tokens.cache_tokens.is_some())
            | (u8::from(tokens.output_tokens.is_some() && tokens.reasoning_tokens.is_some()) << 1);
        let continuous = self.continuous;
        let account = if cumulative && self.previous != self.account {
            String::new()
        } else {
            self.account.clone()
        };
        self.previous = self.account.clone();
        self.continuous = true;
        if cumulative && (!continuous || before.is_none_or(|(_, t)| t < self.since)) {
            return Ok(());
        }
        let prior = before.map(|(t, _)| t);
        let diff = |n: Option<u64>, old: Option<u64>| {
            n?.checked_sub(if cumulative {
                old?
            } else {
                old.unwrap_or_default()
            })
        };
        let input = diff(tokens.input_tokens, prior.and_then(|t| t.input_tokens));
        let output = diff(tokens.output_tokens, prior.and_then(|t| t.output_tokens));
        let reasoning = diff(
            tokens.reasoning_tokens,
            prior.and_then(|t| t.reasoning_tokens),
        )
        .filter(|_| !cumulative || prior_splits & 2 != 0)
        .filter(|n| output.is_some_and(|o| *n <= o));
        let cache = diff(tokens.cache_tokens, prior.and_then(|t| t.cache_tokens))
            .filter(|_| !cumulative || prior_splits & 1 != 0)
            .filter(|n| input.is_some_and(|i| *n <= i));
        let plain = input.zip(cache).map(|(i, c)| i - c);
        let (hit, write) = if cumulative && self.provider != "codex" {
            match self.read.zip(cache).filter(|(r, c)| r <= c) {
                Some((r, c)) => (Some(r), Some(c - r)),
                None => (None, None),
            }
        } else if cumulative
            || (prior.is_none()
                && matches!(self.provider.as_str(), "agy" | "qwen")
                && self.read == cache)
        {
            (cache, None)
        } else if prior.is_none()
            && cache.is_some()
            && self
                .read
                .zip(self.write)
                .and_then(|(a, b)| a.checked_add(b))
                == cache
        {
            (self.read, self.write)
        } else {
            (None, None)
        };
        let other = input
            .and_then(|i| {
                i.checked_sub(
                    plain.unwrap_or_default() + hit.unwrap_or_default() + write.unwrap_or_default(),
                )
            })
            .filter(|n| *n > 0);
        if input.unwrap_or_default() == 0 && output.unwrap_or_default() == 0 {
            return Ok(());
        }
        let (n, mib): (i64, i64) =
            db.query_row("SELECT entries,mib FROM detail_policy", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?;
        if n >= limit(mib) {
            db.execute(
                "DELETE FROM detail WHERE id IN (SELECT id FROM detail ORDER BY at,id LIMIT 4)",
                [],
            )?;
        }
        db.execute("INSERT INTO detail(at,provider,session,account,model,input,output,hit,written,reasoning,other) VALUES(?,?,?,?,?,?,?,?,?,?,?)",params![at,self.provider,self.session,account,self.model,plain,output,hit,write,reasoning,other])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn desktop_defaults_are_once_only_and_respect_both_switches() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let now = 100 * DAY;
        let initialize = |t| handle(root, json!({"action":"initialize"}), t).unwrap();
        let empty = handle(root, json!({"action":"status"}), now).unwrap();
        assert_eq!(empty["daily"], false);
        assert!(!root.join("analytics").exists());

        let first = initialize(now);
        assert_eq!(first["daily"], true);
        assert_eq!(first["enabled"], true);
        assert_eq!(first["since"], now);
        assert_eq!(first["days"], 14);
        assert_eq!(first["mib"], 64);
        let again = initialize(now + 123);
        for k in ["epoch", "salt", "since"] {
            assert_eq!(first[k], again[k]);
        }
        let off = handle(
            root,
            json!({"action":"configure","epoch":first["epoch"],"days":3,
            "mib":16,"enabled":false,"confirm":true}),
            now + 222,
        )
        .unwrap();
        let after = initialize(now + 333);
        for k in ["epoch", "salt", "since", "days", "mib", "enabled"] {
            assert_eq!(off[k], after[k]);
        }
        assert_eq!(after["enabled"], false);
        assert_eq!(after["daily"], true);
        let mut store = Store::open(&root.join("analytics"), false, true)
            .unwrap()
            .unwrap();
        store
            .configure(after["epoch"].as_str().unwrap(), false, 30, now + 444)
            .unwrap();
        let disabled = initialize(now + 555);
        assert_eq!(disabled["daily"], false);
        assert_eq!(disabled["enabled"], false);
    }

    #[test]
    fn legacy_desktop_keeps_an_explicit_refusal_or_a_shorter_retention() {
        for enabled in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path();
            let mut store = Store::open(&root.join("analytics"), true, true)
                .unwrap()
                .unwrap();
            store.configure(NIL_EPOCH, enabled, 3, 100 * DAY).unwrap();
            let first = handle(root, json!({"action":"initialize"}), 101 * DAY).unwrap();
            assert_eq!(first["daily"], enabled);
            assert_eq!(first["enabled"], enabled);
            assert_eq!(first["retention"], 3);
            assert_eq!(first["days"], 3);
            assert_eq!(first.get("salt").is_some(), enabled);
        }
    }

    #[test]
    fn stable_pages_exclude_concurrent_rows_and_reject_evicted_history() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let mut store = Store::open(&root.join("analytics"), true, true)
            .unwrap()
            .unwrap();
        let now = 100 * DAY;
        store.configure(NIL_EPOCH, true, 90, now - 1).unwrap();
        let run = |q| handle(root, q, now).unwrap();
        let status = run(json!({"action":"status"}));
        let on = run(
            json!({"action":"configure","epoch":status["epoch"],"confirm":true,"days":14,"mib":64,"enabled":true}),
        );
        let fill = |n| {
            store.db.execute("WITH RECURSIVE seq(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM seq WHERE i<?)
            INSERT INTO detail(at,provider,session,account,model,input) SELECT ?,'codex','a','b','gpt-6',i FROM seq",params![n,now]).unwrap();
        };
        fill(PAGE + 1);
        let mut query = json!({"action":"read","from":now,"until":now+1});
        let first = run(query.clone());
        assert_eq!(first["rows"].as_array().unwrap().len(), PAGE);
        query["cursor"] = first["next"].clone();
        fill(2);
        let last = run(query.clone());
        assert_eq!(last["rows"].as_array().unwrap().len(), 1);
        assert!(last["next"].is_null());
        assert_eq!(last["rows"][0][5], PAGE + 1);
        store
            .db
            .execute("DELETE FROM detail WHERE id=1", [])
            .unwrap();
        assert!(handle(root, query, now).is_err());
        fill(16 * 1024);
        let small = run(
            json!({"action":"configure","epoch":on["epoch"],"confirm":true,"days":1,"mib":16,"enabled":true}),
        );
        assert_eq!(small["entries"], 16 * 1024);
        assert!(small["trimmed"].as_i64().unwrap() > now);
        let expired = handle(
            root,
            json!({"action":"read","from":now,"until":now+1}),
            now + DAY + 1,
        )
        .unwrap();
        assert_eq!(expired["rows"], json!([]));
        assert!(handle(
            root,
            json!({"action":"clear","epoch":small["epoch"],"confirm":false}),
            now
        )
        .is_err());
    }
}
