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
) WITHOUT ROWID";

pub(crate) struct Store {
    db: Option<Connection>,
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

    pub(crate) fn set_binding(&self, id: &str, binding: Option<&str>) -> Result<()> {
        let db = self.db.as_ref().ok_or("Advisor settings are read-only.")?;
        db.execute("INSERT INTO advisor_sessions(session_id, binding) VALUES (?1, ?2)
            ON CONFLICT(session_id) DO UPDATE SET binding=excluded.binding",
            params![id, binding]).map(|_| ()).map_err(|error| error.to_string())
    }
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
