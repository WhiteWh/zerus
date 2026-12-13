//! Advisor assignments keyed by durable requester session ID.
use super::*;
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use sha2::{Digest, Sha256};
use std::fs;
use std::time::Duration;

pub(crate) const FILE: &str = "advisor-sessions.sqlite3";
// Older previews read the nullable role column. Keep their table shape so a
// rollback still reads previously saved assignments.
const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS advisor_sessions (
    session_id TEXT PRIMARY KEY NOT NULL,
    role INTEGER,
    binding TEXT
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS advisor_users ON advisor_sessions(
    json_extract(binding,'$.machine'), json_extract(binding,'$.advisor.session_id'), session_id
) WHERE json_valid(binding);
CREATE TABLE IF NOT EXISTS advisor_settings_events (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    requester TEXT NOT NULL,
    journal_name TEXT NOT NULL,
    conversation TEXT NOT NULL,
    event TEXT NOT NULL,
    projected INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS advisor_settings_versions ON advisor_settings_events(requester,seq);
CREATE INDEX IF NOT EXISTS advisor_settings_pending ON advisor_settings_events(requester,seq)
    WHERE projected=0";

pub(crate) struct Store {
    db: Option<Connection>,
}

pub(crate) struct Snapshot {
    pub binding: Option<String>,
    pub version: i64,
}

#[derive(serde::Serialize)]
pub(crate) struct Usage {
    pub count: usize,
    pub revision: String,
}

pub(crate) struct Replacement {
    pub binding: String,
    pub journal_name: String,
    pub conversation: String,
    pub event: Value,
}

const USERS: &str = "FROM advisor_sessions WHERE json_valid(binding)
    AND json_extract(binding,'$.machine')=?1 AND json_extract(binding,'$.advisor.session_id')=?2";

pub(crate) struct Requester {
    pub journal_name: String,
    pub conversation: String,
    pub run: String,
}

/// Assignments outlive forgotten and archived sessions. Only a verified
/// absence removes a requester from the review. An incomplete index lookup
/// or ambiguous identity must never be treated as an absent session.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn saved_requester(id: &str) -> Result<Option<Requester>> {
    let records = session_index::metadata_records_for_id_unrepaired(id)?;
    match records.as_slice() {
        [] => Ok(None),
        [record] => Ok(Some(Requester {
            journal_name: journal::journal_name(record).to_owned(),
            conversation: string(record, "conversation_id").to_owned(),
            run: string(record, "run_id").to_owned(),
        })),
        _ => Err("Multiple saved sessions match an Advisor requester.".into()),
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(crate) fn saved_requester(_id: &str) -> Result<Option<Requester>> {
    Err("The advisor binding is available on Linux and macOS.".into())
}

// Review and commit walk the same ordered set. Hash only saved requesters,
// including each binding ID to catch reassignments with the same count.
// Advance past missing records as well as those the callback updates.
fn visit(db: &Connection, machine: &str, advisor: &str,
    mut include: impl FnMut(&str, &str) -> Result<bool>) -> Result<Usage> {
    let mut query = db.prepare(&format!(
        "SELECT session_id, binding, json_extract(binding,'$.id') {USERS}
         AND session_id>?3 ORDER BY session_id LIMIT 64"
    )).map_err(|e| e.to_string())?;
    let mut hash = Sha256::new();
    hash.update(machine);
    hash.update(advisor);
    let mut count = 0;
    let mut after = String::new();
    loop {
        let page = query.query_map(params![machine, advisor, after], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?))
        }).map_err(|e| e.to_string())?.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(|e| e.to_string())?;
        if page.is_empty() { break; }
        for (id, raw, binding_id) in page {
            if include(&id, &raw)? {
                hash.update(&id);
                hash.update(binding_id);
                count += 1;
            }
            after = id;
        }
    }
    Ok(Usage { count, revision: format!("{:x}", hash.finalize()) })
}

fn private_file(path: &Path, create: bool) -> Result<Option<fs::File>> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    if create {
        options.write(true).create(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
    }
    let file = match crate::platform::no_follow(&mut options).open(path) {
        Ok(file) => file,
        Err(error) if !create && error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.to_string()),
    };
    if !crate::platform::verify_private_file(&file).map_err(|error| error.to_string())? {
        return Err("Advisor settings must be a private regular file.".into());
    }
    Ok(Some(file))
}

impl Store {
    pub(crate) fn open(root: &Path, writable: bool) -> Result<Self> {
        // SQLite refuses symlinks in the full filename with NOFOLLOW. Resolve
        // the configured state directory while leaving the database leaf for
        // both private_file and SQLite to check without following links.
        let root = match crate::platform::canonical(root) {
            Ok(root) => root,
            Err(error) if !writable && error.kind() == io::ErrorKind::NotFound => {
                return Ok(Self { db: None });
            }
            Err(error) => return Err(error.to_string()),
        };
        let path = root.join(FILE);
        let db = if private_file(&path, writable)?.is_some() {
            let mode = if writable {
                OpenFlags::SQLITE_OPEN_READ_WRITE
            } else {
                OpenFlags::SQLITE_OPEN_READ_ONLY
            };
            let db = Connection::open_with_flags(path, mode | OpenFlags::SQLITE_OPEN_NOFOLLOW)
                .map_err(|error| error.to_string())?;
            db.busy_timeout(Duration::from_millis(250)).map_err(|error| error.to_string())?;
            if writable {
                db.execute_batch(SCHEMA).map_err(|error| error.to_string())?;
            }
            Some(db)
        } else {
            None
        };
        Ok(Self { db })
    }

    pub(crate) fn binding(&self, id: &str) -> Result<Option<String>> {
        let Some(db) = &self.db else { return Ok(None) };
        db.query_row("SELECT binding FROM advisor_sessions WHERE session_id=?1",
            [id], |row| row.get::<_, Option<String>>(0),
        ).optional().map(Option::flatten).map_err(|error| error.to_string())
    }

    pub(crate) fn snapshot(&self, id: &str) -> Result<Snapshot> {
        let Some(db) = &self.db else { return Ok(Snapshot { binding: None, version: 0 }) };
        let versioned = db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='advisor_settings_events')",
            [], |row| row.get::<_, bool>(0)).map_err(|error| error.to_string())?;
        if !versioned {
            return Ok(Snapshot { binding: self.binding(id)?, version: 0 });
        }
        db.query_row("SELECT (SELECT binding FROM advisor_sessions WHERE session_id=?1),
            COALESCE((SELECT seq FROM advisor_settings_events WHERE requester=?1 ORDER BY seq DESC LIMIT 1),0)",
            [id], |row| Ok(Snapshot { binding: row.get(0)?, version: row.get(1)? }),
        ).map_err(|error| error.to_string())
    }

    pub(crate) fn set_binding(&mut self, id: &str, binding: Option<&str>, journal_name: &str,
        conversation: &str, event: &Value) -> Result<()> {
        let db = self.db.as_mut().ok_or("Advisor settings are read-only.")?;
        let tx = db.transaction().map_err(|error| error.to_string())?;
        Self::write(&tx, id, binding, journal_name, conversation, event)?;
        tx.commit().map_err(|error| error.to_string())
    }

    fn write(tx: &Connection, id: &str, binding: Option<&str>, journal_name: &str,
        conversation: &str, event: &Value) -> Result<()> {
        tx.execute("INSERT INTO advisor_sessions(session_id, binding) VALUES (?1, ?2)
            ON CONFLICT(session_id) DO UPDATE SET binding=excluded.binding",
            params![id, binding]).map_err(|error| error.to_string())?;
        // A saved session may still have no native conversation. Its setting
        // and version are live, and its first hook will read them.
        tx.execute("INSERT INTO advisor_settings_events(requester,journal_name,conversation,event,projected)
            VALUES (?1,?2,?3,?4,?5)", params![id, journal_name, conversation, event.to_string(), conversation.is_empty()])
            .map_err(|error| error.to_string())?;
        retire_projected(tx, id).map_err(|error| error.to_string())?;
        Ok(())
    }

    pub(crate) fn usage(&self, machine: &str, advisor: &str,
        is_saved: impl Fn(&str) -> Result<bool>) -> Result<Option<Usage>> {
        let Some(db) = &self.db else { return Ok(None) };
        let tx = db.unchecked_transaction().map_err(|e| e.to_string())?;
        visit(&tx, machine, advisor, |id, _| is_saved(id)).map(Some)
    }

    /// Check the exact group we actually updated before committing. A session
    /// restored or archived since review invalidates all staged writes and notices.
    pub(crate) fn replace(&mut self, machine: &str, advisor: &str, revision: &str,
        mut build: impl FnMut(&str, &str) -> Result<Option<Replacement>>) -> Result<usize> {
        let db = self.db.as_mut().ok_or("Advisor settings are read-only.")?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|e| e.to_string())?;
        let applied = visit(&tx, machine, advisor, |id, previous| {
            let Some(change) = build(id, previous)? else { return Ok(false) };
            Self::write(&tx, id, Some(&change.binding), &change.journal_name,
                &change.conversation, &change.event)?;
            Ok(true)
        })?;
        if applied.count == 0 || applied.revision != revision {
            return Err("Advisor assignments changed. Review them again.".into());
        }
        tx.commit().map_err(|error| error.to_string())?;
        Ok(applied.count)
    }

    /// The setting and outbox entry are one commit. Projection can be retried
    /// on the next Activity read when the journal was temporarily busy.
    pub(crate) fn project(root: &Path, id: &str) -> Result<()> {
        let Some(db) = Self::open(root, false)?.db else { return Ok(()) };
        let exists = db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='advisor_settings_events')",
            [], |row| row.get::<_, bool>(0)).map_err(|error| error.to_string())?;
        if !exists { return Ok(()) }
        let pending = {
            let mut query = db.prepare("SELECT seq,journal_name,conversation,event FROM advisor_settings_events
                WHERE requester=?1 AND projected=0 ORDER BY seq LIMIT 8").map_err(|error| error.to_string())?;
            let rows = query.query_map([id], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?,
                row.get::<_, String>(2)?, row.get::<_, String>(3)?))).map_err(|error| error.to_string())?;
            rows.collect::<rusqlite::Result<Vec<_>>>().map_err(|error| error.to_string())?
        };
        if pending.is_empty() { return Ok(()) }
        drop(db);
        let mut writer = Self::open(root, true)?;
        let db = writer.db.as_mut().ok_or("Advisor settings are read-only.")?;
        for (seq, name, conversation, event) in pending {
            journal::advisor_assignment_notice(&name, &conversation, &event)?;
            let tx = db.transaction().map_err(|error| error.to_string())?;
            tx.execute("UPDATE advisor_settings_events SET projected=1 WHERE requester=?1 AND seq=?2",
                params![id, seq]).map_err(|error| error.to_string())?;
            retire_projected(&tx, id).map_err(|error| error.to_string())?;
            tx.commit().map_err(|error| error.to_string())?;
        }
        Ok(())
    }
}

fn retire_projected(db: &Connection, requester: &str) -> rusqlite::Result<usize> {
    db.execute("DELETE FROM advisor_settings_events WHERE requester=?1 AND projected=1 AND seq<
        (SELECT max(seq) FROM advisor_settings_events WHERE requester=?1)", [requester])
}

pub(super) fn decorate(rows: &mut [Value]) {
    let Ok(Store { db: Some(db) }) = Store::open(&root(), false) else { return };
    decorate_from(&db, rows);
}

// Project only the join keys alongside the binding ID. Details can draw the
// current name from its catalog before the selected-session read completes.
fn decorate_from(db: &Connection, rows: &mut [Value]) {
    let Ok(mut query) = db.prepare(
        "SELECT json_extract(binding, '$.id'), json_extract(binding, '$.advisor.session_id'),
                json_extract(binding, '$.advisor.conversation')
           FROM advisor_sessions WHERE session_id=?1 AND binding IS NOT NULL",
    ) else { return };
    for row in rows {
        let id = string(row, "session_id");
        if !session_id::canonical(id) || !string(row, "archive_id").is_empty() {
            continue;
        }
        if let Ok((binding, target, conversation)) = query.query_row([id], |entry| {
            Ok((entry.get::<_, String>(0)?, entry.get::<_, Option<String>>(1)?, entry.get::<_, Option<String>>(2)?))
        }) {
            row["advisor_binding_id"] = json!(binding);
            if let (Some(target), Some(conversation)) = (target, conversation) {
                if session_id::canonical(&target) {
                    row["advisor_session_id"] = json!(target);
                    row["advisor_conversation"] = json!(conversation);
                }
            }
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn advisor_listing_adds_only_identity_keys_to_saved_requesters() {
        let fixture = tempfile::tempdir().unwrap();
        let mut store = Store::open(fixture.path(), true).unwrap();
        let id = uuid::Uuid::new_v4().to_string();
        let target = uuid::Uuid::new_v4().to_string();
        let binding = json!({"id":"first", "advisor":{"session_id":target, "conversation":"conv",
            "name":"codex/example/old", "account":"example", "reference":"private"}}).to_string();
        store.set_binding(&id, Some(&binding), "requester", "", &json!({})).unwrap();
        let mut rows = [json!({"session_id":id}), json!({"session_id":id,"archive_id":"archive"}),
            json!({"session_id":target})];
        decorate_from(store.db.as_ref().unwrap(), &mut rows);
        assert_eq!(rows[0], json!({"session_id":id, "advisor_binding_id":"first",
            "advisor_session_id":target, "advisor_conversation":"conv"}));
        assert_eq!(rows[1], json!({"session_id":id,"archive_id":"archive"}));
        assert_eq!(rows[2], json!({"session_id":target}));
    }

    #[test]
    fn advisor_replacement_reviews_the_exact_set_and_commits_all_pages_and_notices_together() {
        let fixture = tempfile::tempdir().unwrap();
        let mut store = Store::open(fixture.path(), true).unwrap();
        let data = |id: &str, advisor: &str| json!({
            "id":id, "machine":"local", "advisor":{"session_id":advisor}
        }).to_string();
        for i in 0..70 {
            let id = format!("requester-{i:02}");
            store.set_binding(&id, Some(&data(&id, "old")), &id, "conv", &json!({})).unwrap();
        }
        store.set_binding("other", Some(&data("unrelated", "another")), "other", "", &json!({})).unwrap();
        let review = store.usage("local", "old", |_| Ok(true)).unwrap().unwrap();
        assert_eq!(review.count, 70);
        assert_eq!(store.usage("remote", "old", |_| Ok(true)).unwrap().unwrap().count, 0);
        store.set_binding("requester-00", Some(&data("reassigned", "old")), "first", "conv", &json!({})).unwrap();
        let current = store.usage("local", "old", |_| Ok(true)).unwrap().unwrap();
        let change = |id: &str, _: &str| Ok(Some(Replacement {
            binding: data(id, "new"), journal_name: id.into(), conversation: "conv".into(),
            event: json!({"change":"changed"}),
        }));
        assert!(store.replace("local", "old", &review.revision, change).is_err());
        let before = store.snapshot("requester-00").unwrap();
        let hidden = store.usage("local", "old", |id| Ok(id != "requester-01")).unwrap().unwrap();
        assert_eq!(hidden.count, 69);
        assert!(store.replace("local", "old", &hidden.revision, change).is_err());
        assert!(store.replace("local", "old", &hidden.revision, |id, raw| {
            if id == "requester-02" { return Ok(None); }
            change(id, raw)
        }).is_err());
        assert!(store.usage("local", "old", |_| Err("metadata unavailable".into())).is_err());
        let failed = store.replace("local", "old", &current.revision, |id, old| {
            if id == "requester-69" { return Err("self".into()); }
            change(id, old)
        });
        assert_eq!(failed.unwrap_err(), "self");
        assert_eq!(store.snapshot("requester-00").unwrap().version, before.version);
        assert_eq!(store.replace("local", "old", &current.revision, change).unwrap(), 70);
        assert!(store.snapshot("requester-00").unwrap().version > before.version);
        assert_eq!(store.usage("local", "new", |_| Ok(true)).unwrap().unwrap().count, 70);
        assert_eq!(store.binding("other").unwrap().unwrap(), data("unrelated", "another"));
        assert!(store.replace("local", "old", &current.revision, change).is_err());
        let notices: usize = store.db.as_ref().unwrap().query_row(
            "SELECT count(*) FROM advisor_settings_events WHERE projected=0 AND json_extract(event,'$.change')='changed'",
            [], |row| row.get(0)).unwrap();
        assert_eq!(notices, 70);
    }

    #[test]
    fn advisor_store_accepts_a_state_alias_and_refuses_a_database_symlink() {
        let fixture = tempfile::tempdir().unwrap();
        let state = fixture.path().join("state");
        assert!(Store::open(&state, false).unwrap().binding("fixture").unwrap().is_none());
        assert!(!state.exists());

        let alias = fixture.path().join("alias");
        fs::create_dir(&state).unwrap();
        std::os::unix::fs::symlink(&state, &alias).unwrap();
        let empty = Store::open(&alias, false).unwrap().snapshot("fixture").unwrap();
        assert_eq!(empty.version, 0);
        assert!(!state.join(FILE).exists());

        let mut writer = Store::open(&alias, true).unwrap();
        writer
            .set_binding("fixture", Some("binding"), "fixture/session", "conversation", &json!({}))
            .unwrap();
        drop(writer);
        for root in [&state, &alias] {
            let snapshot = Store::open(root, false).unwrap().snapshot("fixture").unwrap();
            assert_eq!(snapshot.binding.as_deref(), Some("binding"));
            assert_eq!(snapshot.version, 1);
        }

        let database = state.join(FILE);
        let moved = fixture.path().join("moved.sqlite3");
        fs::rename(&database, &moved).unwrap();
        std::os::unix::fs::symlink(moved, database).unwrap();
        assert!(Store::open(&alias, false).is_err());
        assert!(Store::open(&alias, true).is_err());
    }
}
