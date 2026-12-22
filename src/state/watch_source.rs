//! What `hgs watch` (src/watch) reads from session state: inspections and the
//! Activity journal exactly as `hgs inspect` reads them, as values instead of
//! printed output. Nothing here writes session state beyond what `hgs inspect`
//! and `hgs ls` already do, apart from the lock files of the git topic's shared
//! checks.
use super::*;
use rusqlite::{Connection, OpenFlags};
use std::collections::BTreeSet;
use std::time::Duration;

pub(crate) use super::provider_messages::{Tail as TranscriptTail, TailRead};
pub(crate) use super::scan_cache::enter_listing_worker;
pub(crate) use super::workspace::deferred;
pub(crate) use super::git_status::watch_remote_interval;

pub(crate) const LIVE_REFRESH_LIMIT: usize = 20;

/// Internal first-page terminal rows awaiting ownership resolution by Watch.
pub(crate) const UNCLAIMED_TERMINAL: &str = "_watch_unclaimed_terminal";

/// The session state folder.
pub(crate) fn state_root() -> PathBuf {
    root()
}

/// Create the paths the listing itself may need before its first indexed
/// walk. Creating these halfway through a cold walk changes the binding
/// directory stamp. Above the membership check limit that invalidates the
/// entire generation even when no session changed. No lock is acquired here.
pub(crate) fn prepare_listing_paths(path: &Path) {
    let Ok(path) = crate::platform::canonical(path) else { return };
    let Ok(directory) = repositories::directory::Directory::open(&path) else { return };
    let _ = directory.open_private_lock(".lock");
    for name in ["metadata-cache", "scan-cache", "telemetry"] {
        let _ = directory.ensure_listing_metadata_child(name);
    }
}

/// Whether `name` is a DeepSeek or OpenCode session. Their Activity comes from
/// the agent's own host and each read replaces the previous window.
pub(crate) fn native(name: &str) -> bool {
    dsh::exists(name) || opencode::exists(name)
}

/// Activity synthesized by an owned native adapter replaces its current bounded window.
pub(crate) fn replaces_history(name: &str) -> bool {
    if retired_agy::exists(name) {
        return true;
    }
    native(name)
}

/// `hgs inspect NAME --after AFTER --skip-processes`.
pub(crate) fn inspect(name: &str, after: i64) -> Result<Value> {
    local_sessions()?;
    if retired_agy::exists(name) {
        return retired_agy::inspect(name);
    }
    if opencode::exists(name) {
        return opencode::inspect(name, None);
    }
    if dsh::exists(name) {
        return dsh::inspect(name, None);
    }
    journal::inspection(name, after, None, false)
}

/// What `hgs inspect NAME` reports about a session's processes: `processes`,
/// `process_work` and the `run_id` they belong to.
pub(crate) fn processes(name: &str) -> Result<Value> {
    local_sessions()?;
    let inspection = if opencode::exists(name) {
        opencode::inspect(name, None)?
    } else if dsh::exists(name) {
        dsh::inspect_processes(name)?
    } else {
        // No journal row is newer than i64::MAX: the summary without events.
        journal::inspection(name, i64::MAX, None, true)?
    };
    Ok(json!({"run_id": inspection["run_id"], "processes": inspection["processes"], "process_work": inspection["process_work"]}))
}

/// A read-only connection to the Activity journal, once it exists. It never
/// creates the file or its schema, and holds no lock between statements.
pub(crate) fn journal() -> Option<Connection> {
    local_sessions().ok()?;
    let path = root().join("events.sqlite3");
    if !path.is_file() {
        return None;
    }
    let db = Connection::open_with_flags(
        &path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    db.busy_timeout(Duration::from_millis(250)).ok()?;
    Some(db)
}

/// Changes whenever another connection commits to the journal.
pub(crate) fn data_version(db: &Connection) -> Result<i64> {
    db.query_row("PRAGMA data_version", [], |row| row.get(0))
        .map_err(|e| e.to_string())
}

// MIN and MAX in one aggregate scan every retained event on each change.
// Seek both ends of the integer primary key in the same read snapshot.
const JOURNAL_BOUNDS: &str = "SELECT
    COALESCE((SELECT seq FROM events ORDER BY seq LIMIT 1),0),
    COALESCE((SELECT seq FROM events ORDER BY seq DESC LIMIT 1),0)";

/// The oldest and newest retained `seq` (0 when the journal is empty).
pub(crate) fn bounds(db: &Connection) -> Result<(i64, i64)> {
    db.query_row(JOURNAL_BOUNDS, [], |row| Ok((row.get(0)?, row.get(1)?)))
        .map_err(|e| e.to_string())
}

/// The journal names with rows after `after`, from at most `limit` rows.
pub(crate) fn changed_names(db: &Connection, after: i64, limit: usize) -> Result<Vec<String>> {
    let mut statement = db
        .prepare("SELECT DISTINCT name FROM (SELECT name FROM events WHERE seq>?1 ORDER BY seq LIMIT ?2)")
        .map_err(|e| e.to_string())?;
    let names = statement
        .query_map(rusqlite::params![after, limit as i64], |row| row.get::<_, Option<String>>(0))
        .map_err(|e| e.to_string())?
        .filter_map(|row| row.ok().flatten())
        .collect();
    Ok(names)
}

/// The journal names whose rows after `after`, from at most `limit` rows,
/// record a finished call of a tool that can change a checkout's files, with
/// the latest such row's time. A session that ran one makes the git topic
/// check its folders again.
pub(crate) fn writing_names(db: &Connection, after: i64, limit: usize) -> Result<Vec<(String, Option<f64>)>> {
    const QUERY: &str = "SELECT name, MAX(CASE WHEN json_valid(payload) THEN json_extract(payload, '$.at') END) \
        FROM (SELECT name, payload FROM events WHERE seq>?1 ORDER BY seq LIMIT ?2) \
        WHERE CASE WHEN json_valid(payload) THEN json_extract(payload, '$.type') END IN ('PostToolUse','PostToolUseFailure') \
        AND CASE WHEN json_valid(payload) THEN json_extract(payload, '$.tool') END \
        IN ('Edit','Write','MultiEdit','NotebookEdit','apply_patch','Bash') GROUP BY name";
    let mut statement = db.prepare(QUERY).map_err(|e| e.to_string())?;
    let names = statement
        .query_map(rusqlite::params![after, limit as i64], |row| {
            Ok(row.get::<_, Option<String>>(0)?.map(|name| (name, row.get::<_, Option<f64>>(1).ok().flatten())))
        })
        .map_err(|e| e.to_string())?
        .filter_map(|row| row.ok().flatten())
        .collect();
    Ok(names)
}

/// An exclusive lock on an auxiliary file, or None when another process
/// still holds it at `deadline`.
pub(crate) fn lock_until(path: &Path, deadline: std::time::Instant) -> Result<Option<crate::platform::FileLock>> {
    storage::lock_until(path, deadline)
}

/// `hgs git-status --path PATH --json` as a value: the same read-only checks,
/// remote cache and Git options, without a child `hgs`.
pub(crate) fn git_status(path: &Path) -> Result<Value> {
    session_operations()?;
    Ok(git_status::inspect(path, true))
}

/// The rows a tracked session's Activity shows: its journal name, the
/// conversations its timeline spans and, for a fork, its sources up to where
/// it began, taken from its saved binding.
pub(crate) struct Timeline {
    record: Value,
}

impl Timeline {
    /// The journal name, which a rename keeps.
    pub(crate) fn journal(&self) -> &str {
        journal::journal_name(&self.record)
    }

    pub(crate) fn run_id(&self) -> &str {
        string(&self.record, "run_id")
    }

    pub(crate) fn conversation(&self) -> &str {
        string(&self.record, "conversation_id")
    }

    /// The Codex or Claude transcript of the current conversation, followed
    /// from its end for messages between tools; None for other agents.
    pub(crate) fn transcript(&self) -> Option<TranscriptTail> {
        TranscriptTail::open(&self.record)
    }

    pub(crate) fn backfill(&self, generation: &str) -> Result<bool> {
        provider_messages::backfill(&self.record, generation)
    }

    /// Events after `after` as `inspect` shapes them, oldest first: the first
    /// `limit`, or with `newest` the last `limit`.
    pub(crate) fn events(&self, db: &Connection, after: i64, limit: usize, newest: bool) -> Result<Vec<Value>> {
        let scope = journal::activity_scope(db, &self.record);
        let rows = journal::timeline_rows(
            db,
            self.journal(),
            self.record["conversation_id"].as_str(),
            &scope,
            after,
            limit,
            newest,
        )?;
        rows.iter().map(|row| row.event(&self.record)).collect()
    }

    /// The page of events before `before` as `inspect` shapes them, oldest
    /// first: the newest `limit` of them, the sequence number the next older
    /// page starts before, and whether one exists.
    pub(crate) fn events_before(&self, db: &Connection, before: i64, limit: usize) -> Result<(Vec<Value>, i64, bool)> {
        let scope = journal::activity_scope(db, &self.record);
        let (rows, cursor, more) = journal::timeline_rows_before(
            db,
            self.journal(),
            self.record["conversation_id"].as_str(),
            &scope,
            before,
            limit,
        )?;
        let events = rows.iter().map(|row| row.event(&self.record)).collect::<Result<Vec<_>>>()?;
        Ok((events, cursor, more))
    }
}

/// The timeline of a tracked session; None for a session without a saved
/// binding (DeepSeek, OpenCode and untracked sessions).
pub(crate) fn timeline(name: &str) -> Result<Option<Timeline>> {
    local_sessions()?;
    if !record_path(name).exists() {
        return Ok(None);
    }
    let record = read(name)?;
    Ok(Some(Timeline { record }))
}

/// Whether a run is in Archive. Rare: only for a catalog row that disappeared.
pub(crate) fn archived(run_id: &str) -> bool {
    if run_id.is_empty() || local_sessions().is_err() || !root().join("archives").is_dir() {
        return false;
    }
    let Ok(_guard) = lock(None) else { return false };
    let Ok(db) = archive_catalog::catalog() else { return false };
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM archive_rows WHERE run=?1)",
        [run_id],
        |row| row.get::<_, bool>(0),
    )
    .unwrap_or(false)
}

/// Whether `name` still has a saved binding of any agent.
pub(crate) fn saved(name: &str) -> bool {
    local_sessions().is_ok() && (record_path(name).exists() || native(name))
}

// ---- Rows between listings (zerus-604d.6) ------------------------------------
//
// A whole `ls --json --local --no-archives` summarizes every session. Between
// such listings `hgs watch` derives again only the live tracked rows whose
// inputs changed, through the same steps (`live_row`, `finish_rows`) and under
// the same lock, and probes what no file reports.

/// What the terminal showed a derivation: its listed sessions with their IDs,
/// attached clients, creation and launch, and every pane with its run marker.
/// A session that starts, ends, is renamed, attached or detached changes it.
fn structure(sessions: &[Value], ids: &BTreeMap<String, String>, snapshot: &Snapshot, names: &BTreeMap<String, String>) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    json!([sessions, ids, snapshot, names]).to_string().hash(&mut hasher);
    hasher.finish()
}

/// The terminal's rows and session IDs, as a listing starts from them.
fn terminal() -> Result<(Vec<Value>, BTreeMap<String, String>)> {
    let listing = backend::current().listing()?;
    Ok((listed_rows(&listing), listed_ids(&listing)))
}

/// The terminal's structure now. A listing that starts later sees this one or
/// a newer one, so taking it first never hides a change.
pub(crate) fn structure_now() -> Result<u64> {
    local_sessions()?;
    let (sessions, ids) = terminal()?;
    let (snapshot, names) = live_sessions()?;
    Ok(structure(&sessions, &ids, &snapshot, &names))
}

/// Task #14 (P2.4): the terminal's change counters; None where it has none
/// (tmux, a session host that predates them).
pub(crate) fn counters() -> Result<Option<backend::Counters>> {
    local_sessions()?;
    backend::current().counters()
}

/// The rows `ls --json --local --no-archives` lists now for the tracked
/// sessions in `wanted`, live or saved (task #13), with the terminal structure
/// they saw. None when only a whole listing can tell: the panes no longer
/// show exactly the listed sessions under their listed names (one started,
/// ended or was renamed), a wanted session's terminal does not run its saved
/// binding, or a saved session lists no row (no conversation yet, or its
/// launch still starting).
pub(crate) fn rows(wanted: &BTreeSet<String>) -> Result<Option<(Vec<Value>, u64)>> {
    Ok(terminal_rows(wanted, true)?.map(|(rows, shape, _)| (rows, shape)))
}

/// Upstream's display-only live walk: a full listing still owns approval and
/// completion reconciliation.
pub(crate) fn display_rows(wanted: &BTreeSet<String>) -> Result<Option<(Vec<Value>, u64, Duration)>> {
    terminal_rows(wanted, false)
}

fn terminal_rows(wanted: &BTreeSet<String>, reconcile: bool) -> Result<Option<(Vec<Value>, u64, Duration)>> {
    local_sessions()?;
    if !root().exists() {
        return Ok(None);
    }
    let (sessions, ids) = terminal()?;
    // As in a listing: the panes and the bindings are read under the lock, so
    // a rename is seen before it began or after it finished (zerus-gd02).
    let (snapshot, mut names, records, wait) = {
        let (_guard, wait) = storage::watch_lock()?;
        let (snapshot, names) = live_sessions()?;
        let mut records = Vec::with_capacity(wanted.len());
        for name in wanted {
            match read(name) {
                Ok(record) if record["rename_shadow"] != true => records.push(record),
                _ => return Ok(None),
            }
        }
        (snapshot, names, records, wait)
    };
    let shape = structure(&sessions, &ids, &snapshot, &names);
    let consistent = sessions.len() == snapshot.len()
        && sessions.iter().all(|session| {
            let listed = string(session, "name");
            match ids.get(listed).and_then(|id| names.get(id)) {
                Some(name) => name == listed,
                None => snapshot.contains_key(listed),
            }
        });
    if !consistent {
        return Ok(None);
    }
    let marks = read_marks::load();
    let preferences = notifications::load();
    let keep_warm_settings = keep_warm::load();
    let question_routing = question_routing::load();
    let route_outcomes = question_route_outcomes::Reader::load();
    let replies = ListingReplies::default();
    let until = std::time::Instant::now() + Duration::from_millis(100);
    let mut screens = watch_screens(&records, &snapshot, until);
    let shared = Shared {
        mobile: false,
        replies: &replies,
        marks: &marks,
        preferences: preferences.as_ref(),
        keep_warm: keep_warm_settings.as_ref(),
        question_routing: question_routing.as_ref(),
        route_outcomes: route_outcomes.as_ref(),
        budget: read_marks::question_budget(),
        #[cfg(target_os = "linux")]
        readiness_until: native_launch::catalog_deadline(),
    };
    let mut process_work = processes::WorkSample::watch();
    let mut rows = Vec::with_capacity(records.len());
    for (index, record) in records.into_iter().enumerate() {
        if record["backend"] == "agy" {
            rows.push(retired_agy::row(&record, None));
            continue;
        }
        // Its row is its own terminal's (P3b), listed under its label.
        let terminal = terminal_name(&record);
        let Some(session) = sessions.iter().find(|session| string(session, "name") == terminal) else {
            // Task #13 (P2.2): no terminal under its name, so the listing
            // lists its saved row, as derived here. A session without a
            // conversation, or whose launch is still starting, lists no row:
            // only a whole listing can tell.
            if string(&record, "conversation_id").is_empty() || terminal_live(&snapshot, &record).unwrap_or(false) {
                return Ok(None);
            }
            rows.push(saved_row(&record, &shared));
            continue;
        };
        if !matches(&record, panes_of(&snapshot, &record)) {
            return Ok(None);
        }
        let mut session = session.clone();
        label_row(&mut session, &record);
        workspace::relabel(&mut names, terminal, string(&record, "name"));
        session
            .as_object_mut()
            .ok_or("invalid session")?
            .extend(telemetry::unavailable().as_object().unwrap().clone());
        let screen = screens.remove(&index).filter(|_| std::time::Instant::now() < until);
        if reconcile {
            live_row_with_screen(&mut session, record, &shared, &mut process_work, screen)?;
        } else {
            live_display_row(&mut session, record, &shared, &mut process_work, screen)?;
        }
        rows.push(session);
    }
    finish_rows(&mut rows, &marks, &names);
    Ok(Some((rows, shape, wait)))
}

fn watch_screens(
    records: &[Value], snapshot: &Snapshot, until: std::time::Instant,
) -> BTreeMap<usize, Vec<u8>> {
    if !(2..=LIVE_REFRESH_LIMIT).contains(&records.len()) {
        return BTreeMap::new();
    }
    // Keep approval reconciliation and Kimi completion on the original
    // path. They may change the record before the display observation.
    let (indices, panes): (Vec<_>, Vec<_>) = records.iter().enumerate().filter(|(_, record)| {
        !matches!(string(record, "agent"), "kimi" | "cursor")
            && record["backend"] != "agy" && record["phase"] != "approval"
            && matches(record, panes_of(snapshot, record))
    }).map(|(i, record)| (i, (string(record, "pane"), string(record, "run_id")))).unzip();
    let Some(screens) = backend::current().watch_screens(&panes, until) else {
        return BTreeMap::new();
    };
    indices.into_iter().zip(screens).collect()
}

/// The DeepSeek and OpenCode rows of `ls --json --local --no-archives`. Their
/// hosts answer them, so no file shows their changes.
pub(crate) fn native_rows() -> Result<Vec<Value>> {
    local_sessions()?;
    let mut rows = dsh::snapshots()?;
    rows.extend(opencode::snapshots()?);
    if !rows.is_empty() {
        let (_, names) = live_sessions()?;
        finish_rows(&mut rows, &read_marks::load(), &names);
    }
    Ok(rows)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn needs_liveness_read(row: &Value) -> bool {
    row["runtime_state"] != "stopped"
        || row["attached"].as_i64() != Some(0)
        || row["process_work"]["count"].as_i64().unwrap_or_default() != 0
}

/// What a probe between listings found.
pub(crate) struct Probe {
    /// The terminal's structure (`structure_now`).
    pub(crate) structure: u64,
    /// Live tracked rows to derive again.
    pub(crate) stale: Vec<String>,
}

/// `process_work` without its sampling time.
fn work(mut value: Value) -> Value {
    if let Some(fields) = value.as_object_mut() {
        fields.remove("sampled_at");
    }
    value
}

/// Compares the listed `rows` with what no file reports: the terminal's
/// structure and, for each live tracked session, its agent process and the
/// work that process owns, from one process sample. A session that has not
/// reported a hook event yet is always derived again: startup choosers have
/// no hook. It takes no lock; what it finds only asks for rows that do.
pub(crate) fn probe(rows: &[&Value]) -> Result<Probe> {
    local_sessions()?;
    let (sessions, ids) = terminal()?;
    let (snapshot, names) = live_sessions()?;
    let mut sample = processes::WorkSample::watch();
    let mut stale = Vec::new();
    #[cfg(target_os = "linux")]
    let readiness_until = native_launch::catalog_deadline();
    for row in rows {
        let name = string(row, "name");
        if row["tracked"] != true || native(name) {
            continue;
        }
        // The structure comparison below still catches a terminal that
        // appeared after the listing, including a resumed saved session.
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if !needs_liveness_read(row) {
            continue;
        }
        // A row lists its label; its liveness is its own terminal's (P3b).
        let Ok(record) = read(name) else {
            if snapshot.contains_key(name) {
                stale.push(name.to_owned());
            }
            continue;
        };
        if !terminal_live(&snapshot, &record).unwrap_or(true) {
            continue;
        }
        let quiet = string(&record, "conversation_id").is_empty()
            || record["last_event_at"].as_f64().unwrap_or(0.) == 0.;
        let idle = row["activity"] == "idle" && row["phase"] == "idle";
        let matched_pane = matches(&record, panes_of(&snapshot, &record));
        let process_running = process_alive(&record);
        // As live_display_row decides the catalog state. Child exit or PID
        // replacement can settle it even when terminal support stays false.
        let unverified = matched_pane && !process_running && catalog_process_unverified(&record);
        #[cfg(target_os = "linux")]
        if unverified && std::time::Instant::now() < readiness_until
            && row["native_readiness"] != json!(native_launch::catalog_readiness(&record, readiness_until))
        {
            stale.push(name.to_owned());
            continue;
        }
        let terminal = string(&record, "archive_id").is_empty() && process_running;
        // A provider can retire a wakeup or remove a durable job without a
        // record write. Expired native times must also leave the catalog.
        let claude_schedules_changed = record["agent"] == "claude"
            && claude_loops::projection(&record, matched_pane && process_running, false)
                .map_or(Value::Null, |(summary, _)| summary) != row["schedules"];
        if quiet
            || claude_schedules_changed
            || !matched_pane
            || (row["process_state"] == zerus_client_core::view::PROCESS_UNVERIFIED) != unverified
            || row["terminal_supported"] != json!(terminal)
            || work(row["process_work"].clone()) != work(sample.summary(&record, idle))
        {
            stale.push(name.to_owned());
        }
    }
    Ok(Probe { structure: structure(&sessions, &ids, &snapshot, &names), stale })
}

/// The session a binding file holds and the journal name its Activity rows
/// carry; None for a rename's shadow or a file that is no binding.
pub(crate) fn binding_identity(path: &Path) -> Option<(String, String)> {
    // The full listing reads the body separately. Skip nested tools and job
    // histories when all we need is the mapping from journal to session.
    #[derive(serde::Deserialize)]
    struct Identity {
        name: String,
        #[serde(default)]
        journal_name: Value,
        #[serde(default)]
        rename_shadow: Value,
    }
    let value: Identity = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    if value.rename_shadow == true || value.name.is_empty() {
        return None;
    }
    let journal = value.journal_name.as_str().filter(|s| !s.is_empty()).unwrap_or(&value.name).to_owned();
    Some((value.name, journal))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn journal_bounds_seek_the_retained_endpoints_even_with_holes() {
        use rusqlite::StatementStatus;
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE events(seq INTEGER PRIMARY KEY, name TEXT, conversation TEXT, payload TEXT);
            CREATE INDEX events_session ON events(name, conversation, seq);").unwrap();
        assert_eq!(bounds(&db).unwrap(), (0, 0));
        db.execute("INSERT INTO events(seq) VALUES(70001)", []).unwrap();
        assert_eq!(bounds(&db).unwrap(), (70001, 70001));
        db.execute_batch("WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<50000)
            INSERT INTO events(seq) SELECT i FROM n;
            DELETE FROM events WHERE seq<=100 OR seq=1234;").unwrap();
        let mut query = db.prepare(JOURNAL_BOUNDS).unwrap();
        let range: (i64, i64) = query.query_row([], |row| Ok((row.get(0)?, row.get(1)?))).unwrap();
        assert_eq!(range, (101, 70001));
        assert_eq!(query.get_status(StatementStatus::FullscanStep), 0);
        assert!(query.get_status(StatementStatus::VmStep) < 100);
        db.execute("DELETE FROM events WHERE seq=70001", []).unwrap();
        assert_eq!(bounds(&db).unwrap(), (101, 50000));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn only_exact_live_launch_births_can_dispute_the_catalog_exit() {
        let mut child = std::process::Command::new("sleep").arg("30").spawn().unwrap();
        let mut record = json!({"agent":"codex", "session_id":uuid::Uuid::new_v4().to_string(),
            "run_id":"fixture-run", "pid":child.id(), "process_start":"previous wall clock",
            "supervisor":{"pid":std::process::id(), "start":"previous supervisor wall clock"}});
        let original = crate::platform::process_identity(child.id()).unwrap();
        process_index_writer::capture_spawn(&mut record, &original);
        let disputed = catalog_process_unverified(&record);
        let legacy_live = process_alive(&record);
        let mut replacement = record.clone();
        replacement["process_index_pin"]["child"]["birth"]["Linux"] = json!(0);
        let rejected_replacement = !catalog_process_unverified(&replacement);
        let mut old_seed = record.clone();
        old_seed.as_object_mut().unwrap().remove("process_index_pin");
        let mut checked_seed = old_seed.clone();
        checked_seed["_listing"]["process_pin_checked"] = json!(true);
        let no_canonical_pin = !catalog_process_unverified(&old_seed);
        let (old_unverified, new_unpinned) = {
            let _budget = storage::listing_scope::Scope::enter(std::time::Instant::now() + Duration::from_secs(1));
            let _public = storage::listing_scope::Public::enter(&old_seed);
            (catalog_process_unverified(&old_seed), !catalog_process_unverified(&checked_seed))
        };
        child.kill().unwrap();
        child.wait().unwrap();
        let settled = catalog_process_unverified(&record);
        assert!(disputed && !legacy_live);
        assert!(rejected_replacement);
        assert!(no_canonical_pin && old_unverified && new_unpinned);
        assert!(!settled, "the original child's actual exit still settles the observation");
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn only_live_or_working_rows_need_a_canonical_liveness_read() {
        let stopped = json!({"runtime_state":"stopped","attached":0,"process_work":{"count":0}});
        assert!(!needs_liveness_read(&stopped));
        for row in [
            json!({"runtime_state":"live","attached":0,"process_work":{"count":0}}),
            json!({"runtime_state":"stopped","attached":1,"process_work":{"count":0}}),
            json!({"runtime_state":"stopped","attached":0,"process_work":{"count":1}}),
            json!({"attached":0,"process_work":{"count":0}}),
        ] {
            assert!(needs_liveness_read(&row), "{row}");
        }
        assert!(!needs_liveness_read(&json!({"runtime_state":"stopped","attached":0,"process_work":null})));
    }

    #[test]
    fn writing_names_carry_their_latest_file_changing_call() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE events (seq INTEGER PRIMARY KEY, name TEXT, conversation TEXT, payload TEXT);").unwrap();
        let rows = [
            ("codex/a", json!({"type":"PostToolUse","tool":"Bash","at":10.5})),
            ("codex/a", json!({"type":"PostToolUse","tool":"Edit","at":12.25})),
            ("codex/a", json!({"type":"PostToolUse","tool":"Read","at":20.0})),
            ("codex/b", json!({"type":"PostToolUseFailure","tool":"apply_patch"})),
            ("codex/c", json!({"type":"Stop","at":30.0})),
        ];
        for (name, payload) in rows {
            db.execute("INSERT INTO events(name,conversation,payload) VALUES(?,'c',?)", rusqlite::params![name, payload.to_string()]).unwrap();
        }
        db.execute("INSERT INTO events(name,conversation,payload) VALUES('codex/d','c','not json')", []).unwrap();
        let mut names = writing_names(&db, 0, 100).unwrap();
        names.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(names, vec![("codex/a".to_owned(), Some(12.25)), ("codex/b".to_owned(), None)]);
        assert_eq!(writing_names(&db, 2, 100).unwrap(), vec![("codex/b".to_owned(), None)]);
    }
}
