//! Advisor assignments keyed by durable requester session ID.
use super::*;
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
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
        tx.execute("INSERT INTO advisor_sessions(session_id, binding) VALUES (?1, ?2)
            ON CONFLICT(session_id) DO UPDATE SET binding=excluded.binding",
            params![id, binding]).map_err(|error| error.to_string())?;
        // A saved session may still have no native conversation. Its setting
        // and version are live, and its first hook will read them.
        tx.execute("INSERT INTO advisor_settings_events(requester,journal_name,conversation,event,projected)
            VALUES (?1,?2,?3,?4,?5)", params![id, journal_name, conversation, event.to_string(), conversation.is_empty()])
            .map_err(|error| error.to_string())?;
        retire_projected(&tx, id).map_err(|error| error.to_string())?;
        tx.commit().map_err(|error| error.to_string())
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
    let Ok(mut query) = db.prepare(
        "SELECT json_extract(binding, '$.id') FROM advisor_sessions WHERE session_id=?1",
    ) else { return };
    for row in rows {
        let id = string(row, "session_id");
        if !session_id::canonical(id) || !string(row, "archive_id").is_empty() {
            continue;
        }
        if let Ok(Some(binding)) = query.query_row([id], |entry| entry.get::<_, Option<String>>(0)).optional() {
            row["advisor_binding_id"] = json!(binding);
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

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
