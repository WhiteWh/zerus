//! Presentation matches are separate from delivery receipts and native events.
use super::*;
use input::acceptance::{BusyAppend, DEFERRED_WINDOW};
use sha2::{Digest, Sha256};
use std::time::{Duration, Instant};

const PENDING_LIFETIME: f64 = 600.0;

fn initialize(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS codex_busy_activity (
            seq INTEGER PRIMARY KEY, request TEXT NOT NULL UNIQUE, name TEXT NOT NULL,
            run TEXT NOT NULL, conversation TEXT NOT NULL, submitted_at REAL NOT NULL,
            has_files INTEGER NOT NULL
         );
         CREATE INDEX IF NOT EXISTS codex_busy_activity_scope
         ON codex_busy_activity(name, conversation, run, seq);
         CREATE TABLE IF NOT EXISTS codex_busy_pending (
            request TEXT PRIMARY KEY, name TEXT NOT NULL, run TEXT NOT NULL,
            conversation TEXT NOT NULL, submitted_at REAL NOT NULL, has_files INTEGER NOT NULL,
            digest BLOB NOT NULL, enter_at REAL NOT NULL, until REAL NOT NULL, witness TEXT NOT NULL
         );
         CREATE INDEX IF NOT EXISTS codex_busy_pending_scope ON codex_busy_pending(name,conversation,run,enter_at);
         CREATE INDEX IF NOT EXISTS codex_busy_pending_age ON codex_busy_pending(enter_at);",
    )
    .map_err(|error| error.to_string())
}

struct Claim {
    request: String,
    submitted_at: f64,
    has_files: bool,
    digest: Vec<u8>,
}

impl Claim {
    fn submitted(receipt: &Value) -> Option<Self> {
        if receipt["status"] != "submitted" || receipt["transport"] != "terminal"
            || receipt["delivery"] == "uncertain"
        {
            return None;
        }
        Some(Self {
            request: receipt["request_id"].as_str()?.to_owned(),
            submitted_at: receipt["submitted_at"].as_f64()?,
            has_files: !receipt["attachments"].as_array()?.is_empty(),
            digest: Sha256::digest(receipt["submitted_text"].as_str()?.as_bytes()).to_vec(),
        })
    }
}

pub(in crate::state) struct PriorInput {
    request: String,
    submitted_at: f64,
    equal: bool,
}

impl PriorInput {
    fn matches(&self, request: &str, submitted_at: f64) -> bool {
        self.request == request && self.submitted_at == submitted_at
    }
}

pub(in crate::state) fn previous_input(record: &Value, receipt: &Value) -> Option<PriorInput> {
    let submitted_at = record["input_pending_at"].as_f64()?;
    let request = record["input_pending_request"].as_str()?;
    if record["agent"] != "codex" || request.is_empty() || receipt["request_id"] == request
        || now() - submitted_at >= PENDING_LIFETIME
    {
        return None;
    }
    let digest = format!("{:x}", Sha256::digest(string(receipt, "submitted_text").as_bytes()));
    Some(PriorInput {
        request: request.to_owned(),
        submitted_at,
        equal: record["input_pending_text_sha256"] == digest,
    })
}

/// Root is held, and the canonical input reservation is already durable.
/// Cut off the preceding original before this Enter can reach the prompt hook.
/// A lost database admission only disables optional presentation evidence.
pub(in crate::state) fn fence_before_enter(
    record: &Value, receipt: &Value, enter_at: f64, witness: Option<&BusyAppend>, previous: Option<&PriorInput>,
) -> Result<bool> {
    let db = event_db_with_timeout(&root(), Duration::ZERO)?;
    fence_in(&db, record, receipt, enter_at, witness, previous)
}

fn fence_in(
    db: &Connection, record: &Value, receipt: &Value, enter_at: f64,
    witness: Option<&BusyAppend>, previous: Option<&PriorInput>,
) -> Result<bool> {
    if witness.is_some() {
        initialize(db)?;
    }
    let tx = db.unchecked_transaction().map_err(|error| error.to_string())?;
    let scope = (journal_name(record), string(record, "conversation_id"), string(record, "run_id"));
    let mut unambiguous = false;
    if let Some(witness) = witness {
        let digest = Sha256::digest(string(receipt, "submitted_text").as_bytes());
        let mut query = tx.prepare(
            "SELECT substr(request,1,37),submitted_at,enter_at,until,
                    CASE WHEN length(CAST(witness AS BLOB))<=8192 THEN witness END
             FROM codex_busy_pending WHERE name=?1 AND conversation=?2 AND run=?3
             AND enter_at>=?4 AND enter_at<?5 AND digest=?6 LIMIT 9",
        ).map_err(|error| error.to_string())?;
        let rows = query.query_map(
            params![scope.0, scope.1, scope.2, enter_at - PENDING_LIFETIME, enter_at, digest.as_slice()],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, f64>(1)?, row.get::<_, f64>(2)?,
                row.get::<_, f64>(3)?, row.get::<_, Option<String>>(4)?)),
        ).map_err(|error| error.to_string())?
            .collect::<rusqlite::Result<Vec<_>>>().map_err(|error| error.to_string())?;
        // A previous equal original might have dispatched while SQLite
        // was unavailable. Its durable reservation still exposes ambiguity.
        let previous_known = if let Some(previous) = previous.filter(|prior| prior.equal
            && !rows.iter().any(|(id, at, ..)| prior.matches(id, *at))) {
            tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM codex_busy_activity WHERE request=?1 AND name=?2
                 AND conversation=?3 AND run=?4 AND submitted_at=?5)",
                params![previous.request, scope.0, scope.1, scope.2, previous.submitted_at],
                |row| row.get::<_, bool>(0),
            ).map_err(|error| error.to_string())?
        } else {
            true
        };
        unambiguous = previous_known && rows.len() <= 8
            && rows.into_iter().all(|(id, submitted_at, entered, until, encoded)| {
                let bounded = until < entered + DEFERRED_WINDOW
                    || previous.is_some_and(|prior| prior.matches(&id, submitted_at));
                bounded && encoded.as_deref().and_then(|value| serde_json::from_str::<BusyAppend>(value).ok())
                    .is_some_and(|earlier| earlier.precedes(witness, record, digest.as_slice(), until))
            });
    }
    if let Some(previous) = previous {
        // A reservation whose cutoff was missed must stay unfenced. The
        // current Enter cannot retroactively close an earlier reservation.
        tx.execute(
            "UPDATE codex_busy_pending SET until=?4 WHERE name=?1 AND conversation=?2 AND run=?3
             AND enter_at<?4 AND until>?4 AND request=?5 AND submitted_at=?6",
            params![scope.0, scope.1, scope.2, enter_at, previous.request, previous.submitted_at],
        ).map_err(|error| error.to_string())?;
    }
    tx.commit().map_err(|error| error.to_string())?;
    Ok(unambiguous)
}

/// Keep only a short-lived display witness. The already persisted terminal
/// receipt is still the sole source of submission status.
pub(in crate::state) fn remember(record: &Value, receipt: &Value, witness: &BusyAppend) -> Result<bool> {
    let db = event_db_with_timeout(&root(), Duration::ZERO)?;
    remember_in(&db, record, receipt, witness)
}

fn remember_in(db: &Connection, record: &Value, receipt: &Value, witness: &BusyAppend) -> Result<bool> {
    let Some(claim) = Claim::submitted(receipt) else { return Ok(false) };
    let encoded = serde_json::to_string(witness).map_err(|error| error.to_string())?;
    if encoded.len() > 8192 {
        return Ok(false);
    }
    initialize(db)?;
    let tx = db.unchecked_transaction().map_err(|err| err.to_string())?;
    let name = journal_name(record);
    let run = string(record, "run_id");
    let conversation = string(record, "conversation_id");
    tx.execute(
        "DELETE FROM codex_busy_pending WHERE request IN
         (SELECT request FROM codex_busy_pending WHERE enter_at<?1 ORDER BY enter_at LIMIT 128)",
        [now() - PENDING_LIFETIME],
    ).map_err(|err| err.to_string())?;
    let saved = tx.execute(
        "INSERT OR IGNORE INTO codex_busy_pending
         SELECT ?1,?2,?3,?4,?5,?6,?7,?8,?9,?10
         WHERE (SELECT count(*) FROM codex_busy_pending)<4096",
        params![claim.request, name, run, conversation, claim.submitted_at, claim.has_files,
            claim.digest, witness.enter_at, witness.enter_at + DEFERRED_WINDOW, encoded],
    ).map_err(|err| err.to_string())?;
    tx.commit().map_err(|err| err.to_string())?;
    Ok(saved == 1)
}

pub(super) fn note_turn(record: &Value, hook: &Value, event: &mut Value) {
    if record["agent"] == "codex"
        && event["type"] == "UserPromptSubmit"
        && hook["session_id"] == record["conversation_id"]
        && !string(record, "conversation_id").is_empty()
        && event["message_text"].is_string()
    {
        if let Some(turn) = input::acceptance::codex_turn(hook) {
            event["codex_activity_turn"] = turn;
        }
    }
}

pub(in crate::state) fn record_match(
    record: &Value,
    receipt: &Value,
    turn: &Value,
    enter_at: f64,
    append_at: f64,
) -> Result<()> {
    let Some(claim) = Claim::submitted(receipt) else { return Ok(()) };
    let Some((_guard, fresh)) = fresh_binding(record) else { return Ok(()) };
    let db = event_db_with_timeout(&root(), Duration::ZERO)?;
    match_prompt(&db, &fresh, &claim, turn, enter_at, append_at)
}

fn fresh_binding(original: &Value) -> Option<(storage::Guard, Value)> {
    let guard = storage::existing_lock_until(&root().join(".lock"), Instant::now()).ok()??;
    let current = storage::read_bounded(string(original, "name"), storage::ID_RECORD_BYTES).ok()?;
    (current["agent"] == "codex" && journal_name(original) == journal_name(&current)
        && ["run_id", "conversation_id", "transcript"].iter().all(|key| current[*key] == original[*key]))
        .then_some((guard, current))
}

fn match_prompt(
    db: &Connection, record: &Value, claim: &Claim, turn: &Value, enter_at: f64, append_at: f64,
) -> Result<()> {
    let name = journal_name(record);
    let run = string(record, "run_id");
    let conversation = string(record, "conversation_id");
    let Some(turn) = turn.as_str() else { return Ok(()) };
    // A synchronous hook reports the prompt before Codex appends its input.
    // Ambiguous or absent journal rows never get grouped.
    let mut search = db
        .prepare(
            "SELECT seq,payload FROM (SELECT seq,payload FROM events
           WHERE name=?1 AND conversation=?2 ORDER BY seq DESC LIMIT 64)
         WHERE json_extract(payload,'$.type')='UserPromptSubmit'
           AND json_extract(payload,'$.run_id')=?3
           AND json_extract(payload,'$.codex_activity_turn')=?4
           AND json_extract(payload,'$.at') BETWEEN ?5 AND ?6 LIMIT 2",
        )
        .map_err(|error| error.to_string())?;
    let mut rows = search
        .query(params![name, conversation, run, turn, enter_at, append_at])
        .map_err(|error| error.to_string())?;
    let Some(row) = rows.next().map_err(|error| error.to_string())? else {
        return Ok(());
    };
    let seq: i64 = row.get(0).map_err(|error| error.to_string())?;
    let payload: String = row.get(1).map_err(|error| error.to_string())?;
    if rows.next().map_err(|error| error.to_string())?.is_some() {
        return Ok(());
    }
    drop(rows);
    drop(search);
    let event: Value = serde_json::from_str(&payload).map_err(|error| error.to_string())?;
    if !event["message_text"].as_str().is_some_and(|text| Sha256::digest(text.as_bytes()).as_slice() == claim.digest)
        || event["message_text_truncated"] != false
        || event.get("codex_terminal_request_id").is_some()
    {
        return Ok(());
    }
    // Both uniqueness constraints apply atomically, including concurrent
    // observations of the same append. Neither original record is changed.
    let latest = record["input_pending_request"] == claim.request
        && record["input_pending_at"].as_f64() == Some(claim.submitted_at);
    let inserted = db.execute(
        "INSERT OR IGNORE INTO codex_busy_activity
         SELECT ?1,?2,?3,?4,?5,?6,?7 FROM events WHERE seq=?1 AND payload=?8
         AND EXISTS(SELECT 1 FROM codex_busy_pending WHERE request=?2 AND name=?3 AND run=?4
             AND conversation=?5 AND enter_at=?10 AND until>?9 AND (?11 OR until<enter_at+?12))",
        params![
            seq,
            claim.request,
            name,
            run,
            conversation,
            claim.submitted_at,
            claim.has_files,
            payload,
            append_at,
            enter_at,
            latest,
            DEFERRED_WINDOW
        ],
    )
    .map_err(|error| error.to_string())?;
    if inserted != 0 {
        let _ = db.execute("DELETE FROM codex_busy_pending WHERE request=?1", [&claim.request]);
        let _ = db.execute("DELETE FROM codex_busy_activity WHERE seq<=?1", [seq - 50000]);
    }
    Ok(())
}

fn resolve_pending(
    db: &Connection, record: &Value, root: &Path,
    mut binding: impl FnMut() -> Option<(storage::Guard, Value)>,
) {
    let read = || -> rusqlite::Result<_> {
        let mut query = db.prepare(
            "SELECT request,submitted_at,has_files,digest,until,
                    CASE WHEN length(CAST(witness AS BLOB))<=8192 THEN witness END
             FROM codex_busy_pending WHERE name=?1 AND conversation=?2 AND run=?3 AND enter_at>=?4
               AND length(digest)=32 AND length(request)=36
             ORDER BY enter_at DESC LIMIT 8",
        )?;
        let rows = query.query_map(params![
            journal_name(record), string(record, "conversation_id"),
            string(record, "run_id"), now() - PENDING_LIFETIME,
        ], |row| Ok((
            Claim { request: row.get(0)?, submitted_at: row.get(1)?, has_files: row.get(2)?, digest: row.get(3)? },
            row.get::<_, f64>(4)?, row.get::<_, Option<String>>(5)?,
        )))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
    };
    let Ok(rows) = read() else { return };
    let mut writer = None;
    for (claim, until, encoded) in rows.into_iter().rev() {
        let Some(witness): Option<BusyAppend> = encoded.as_deref().and_then(|value| serde_json::from_str(value).ok()) else {
            continue;
        };
        let Some(at) = witness.read(record, &claim.digest, until) else { continue };
        let Some((_guard, fresh)) = binding() else { continue };
        if writer.is_none() {
            let Ok(db) = event_db_with_timeout(root, Duration::ZERO) else { return };
            writer = Some(db);
        }
        let _ = match_prompt(writer.as_ref().unwrap(), &fresh, &claim, &witness.turn, witness.enter_at, at);
    }
}

pub(super) fn decorate(db: &Connection, record: &Value, output: &mut Value) {
    if record["agent"] != "codex"
        || string(record, "conversation_id").is_empty()
        || string(record, "run_id").is_empty()
    {
        return;
    }
    resolve_pending(db, record, &root(), || fresh_binding(record));
    let rows = (|| {
        let mut query = db.prepare(
            "SELECT matches.seq, request, submitted_at, has_files
             FROM codex_busy_activity matches JOIN events ON events.seq=matches.seq
               AND events.name=matches.name AND events.conversation=matches.conversation
             WHERE matches.name=?1 AND matches.conversation=?2 AND matches.run=?3
             ORDER BY matches.seq DESC LIMIT 64",
        )?;
        let matches = query.query_map(
            params![
                journal_name(record),
                string(record, "conversation_id"),
                string(record, "run_id")
            ],
            |row| {
                Ok(json!({"native_seq": row.get::<_, i64>(0)?,
                "request_id": row.get::<_, String>(1)?,
                "submitted_at": row.get::<_, f64>(2)?,
                "has_files": row.get::<_, bool>(3)?}))
            },
        )?;
        matches.collect::<rusqlite::Result<Vec<_>>>()
    })();
    if let Ok(matches) = rows {
        output["codex_busy_activity_matches"] = json!(matches);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{DateTime, Utc};
    use std::fs::File;
    use std::io::Write;

    fn write_row(file: &mut File, kind: &str, at: f64, payload: Value) {
        let timestamp = DateTime::<Utc>::from_timestamp_micros((at * 1_000_000.0) as i64).unwrap().to_rfc3339();
        writeln!(file, "{}", json!({"type":kind,"timestamp":timestamp,"payload":payload})).unwrap();
    }

    fn reserve(record: &mut Value, receipt: &Value) {
        record["input_pending_request"] = receipt["request_id"].clone();
        record["input_pending_at"] = receipt["submitted_at"].clone();
        record["input_pending_text_sha256"] = json!(format!("{:x}",
            Sha256::digest(string(receipt, "submitted_text").as_bytes())));
    }

    fn resolve_fixture(db: &Connection, observed: &Value, current: &Value, root: &Path) {
        resolve_pending(db, observed, root, || {
            storage::lock_until(&root.join(".lock"), Instant::now())
                .unwrap().map(|guard| (guard, current.clone()))
        });
    }

    #[test]
    fn a_single_turn_recovers_multiple_late_appends_including_distinct_equal_sends() {
        let root = tempfile::tempdir().unwrap();
        let db = event_db_at(root.path()).unwrap();
        let mut rollout = tempfile::NamedTempFile::new_in(root.path()).unwrap();
        let base = now() - 26.0;
        write_row(rollout.as_file_mut(), "session_meta", base, json!({"id":"conversation"}));
        write_row(rollout.as_file_mut(), "event_msg", base, json!({"type":"task_started","turn_id":"turn"}));
        let mut record = json!({"name":"codex/example/same-turn","agent":"codex","activity":"busy",
            "conversation_id":"conversation","run_id":"run","transcript":rollout.path()});
        let mut expected = Vec::new();
        for (index, prompt) in ["Equal message", "Distinct message", "Equal message"].into_iter().enumerate() {
            let enter = base + 1.0 + index as f64 * 7.0;
            let seq = index as i64 + 1;
            let id = uuid::Uuid::new_v4().to_string();
            let receipt = json!({"status":"submitted","transport":"terminal","request_id":id,
                "submitted_at":enter - 0.1,"attachments":[],"submitted_text":prompt});
            let previous = previous_input(&record, &receipt);
            reserve(&mut record, &receipt);
            let witness = BusyAppend::fixture(&record, enter).unwrap();
            assert!(fence_in(&db, &record, &receipt, enter, Some(&witness), previous.as_ref()).unwrap());
            assert!(remember_in(&db, &record, &receipt, &witness).unwrap());
            let event = json!({"type":"UserPromptSubmit","run_id":"run","codex_activity_turn":"turn",
                "at":enter + 2.8,"message_text":prompt,"message_text_truncated":false});
            db.execute("INSERT INTO events VALUES(?1,?2,'conversation',?3)",
                params![seq, journal_name(&record), event.to_string()]).unwrap();
            write_row(rollout.as_file_mut(), "response_item", enter + 3.0,
                json!({"type":"message","role":"user","content":[{"type":"input_text","text":prompt}]}));
            expected.push((seq, id));
        }
        resolve_fixture(&db, &record, &record, root.path());
        let mut query = db.prepare("SELECT seq,request FROM codex_busy_activity ORDER BY seq").unwrap();
        let matched = query.query_map([], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))).unwrap()
            .collect::<rusqlite::Result<Vec<_>>>().unwrap();
        assert_eq!(matched, expected);
        assert_eq!(db.query_row("SELECT count(*) FROM codex_busy_pending", [], |row| row.get::<_, i64>(0)).unwrap(), 0);
    }

    #[test]
    fn later_equal_append_cannot_be_claimed_while_registration_is_held() {
        for fence_available in [true, false] {
            let root = tempfile::tempdir().unwrap();
            let db = event_db_at(root.path()).unwrap();
            let mut rollout = tempfile::NamedTempFile::new_in(root.path()).unwrap();
            let earlier = now() - 7.0;
            let later = earlier + 1.0;
            let body = "Equal overlapping input";
            write_row(rollout.as_file_mut(), "session_meta", earlier - 1.0, json!({"id":"conversation"}));
            write_row(rollout.as_file_mut(), "event_msg", earlier - 1.0, json!({"type":"task_started","turn_id":"turn"}));
            let mut record = json!({"name":"codex/example/same-turn","agent":"codex","activity":"busy",
                "conversation_id":"conversation","run_id":"run","transcript":rollout.path()});
            let receipt = |at: f64| json!({"status":"submitted","transport":"terminal",
                "request_id":uuid::Uuid::new_v4(),"submitted_at":at - 0.1,"attachments":[],"submitted_text":body});
            let first = receipt(earlier);
            reserve(&mut record, &first);
            assert!(remember_in(&db, &record, &first, &BusyAppend::fixture(&record, earlier).unwrap()).unwrap());

            let observed = record.clone();
            let second = receipt(later);
            let previous = previous_input(&record, &second);
            reserve(&mut record, &second);
            let incoming = BusyAppend::fixture(&record, later).unwrap();
            if fence_available {
                assert!(!fence_in(&db, &record, &second, later, Some(&incoming), previous.as_ref()).unwrap());
            }
            // Both receipts are durable while the later witness is still
            // absent. A reader can also hold the earlier binding snapshot.
            let first_path = root.path().join("first.json");
            let second_path = root.path().join("second.json");
            let first_bytes = first.to_string();
            let second_bytes = second.to_string();
            std::fs::write(&first_path, &first_bytes).unwrap();
            std::fs::write(&second_path, &second_bytes).unwrap();
            let event = json!({"type":"UserPromptSubmit","run_id":"run","codex_activity_turn":"turn",
                "at":later + 2.8,"message_text":body,"message_text_truncated":false});
            db.execute("INSERT INTO events VALUES(1,?1,'conversation',?2)",
                params![journal_name(&record), event.to_string()]).unwrap();
            write_row(rollout.as_file_mut(), "response_item", later + 3.0,
                json!({"type":"message","role":"user","content":[{"type":"input_text","text":body}]}));
            resolve_fixture(&db, &observed, &record, root.path());
            assert_eq!(db.query_row("SELECT count(*) FROM codex_busy_activity", [], |row| row.get::<_, i64>(0)).unwrap(), 0);
            assert_eq!(db.query_row("SELECT count(*) FROM codex_busy_pending", [], |row| row.get::<_, i64>(0)).unwrap(), 1);
            assert_eq!(std::fs::read_to_string(&first_path).unwrap(), first_bytes);
            assert_eq!(std::fs::read_to_string(&second_path).unwrap(), second_bytes);
        }
    }
}
