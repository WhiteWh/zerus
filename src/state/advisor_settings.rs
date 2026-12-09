//! Owner settings for durable session IDs. Listing projects the two flags
//! from the same store as the consultation admission check.
use super::*;
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use std::fs;
use std::io::Read;
use std::time::Duration;

pub(crate) const FILE: &str = "advisor-sessions.sqlite3";
const LEGACY: &str = "advisor-binding.json";
const LEGACY_LIMIT: u64 = 16 * 1024;
const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS advisor_sessions (
    session_id TEXT PRIMARY KEY NOT NULL,
    role INTEGER,
    binding TEXT
) WITHOUT ROWID";

pub(crate) struct Store {
    db: Option<Connection>,
    legacy_advisor: Option<String>,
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

// Preserve the previously selected candidate as an Advisor. There is no
// evidence of which requesters used a computer-wide choice, so it grants no
// session any assignment. An explicit role setting overrides this import.
fn legacy_advisor(root: &Path) -> Option<String> {
    let mut bytes = Vec::new();
    private_file(&root.join(LEGACY), false).ok()??
        .take(LEGACY_LIMIT + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > LEGACY_LIMIT {
        return None;
    }
    let old: Value = serde_json::from_slice(&bytes).ok()?;
    let id = string(&old["advisor"], "session_id");
    (session_id::canonical(id) && session_id::canonical(string(&old, "id"))
        && session_id::canonical(string(&old, "machine")))
        .then(|| id.to_owned())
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
        Ok(Self { db, legacy_advisor: legacy_advisor(root) })
    }

    fn flags(&self, id: &str) -> Result<(bool, Option<String>)> {
        let legacy_role = self.legacy_advisor.as_deref() == Some(id);
        let Some(db) = &self.db else { return Ok((legacy_role, None)) };
        let mut query = db.prepare_cached(
            "SELECT role, json_extract(binding, '$.id') FROM advisor_sessions WHERE session_id=?1",
        ).map_err(|error| error.to_string())?;
        let (role, binding): (Option<bool>, Option<String>) = query.query_row(
            [id], |row| Ok((row.get(0)?, row.get(1)?)),
        ).optional().map_err(|error| error.to_string())?.unwrap_or_default();
        Ok((role.unwrap_or(legacy_role), binding))
    }

    pub(crate) fn is_advisor(&self, id: &str) -> Result<bool> {
        self.flags(id).map(|(role, _)| role)
    }

    pub(crate) fn binding(&self, id: &str) -> Result<Option<String>> {
        let Some(db) = &self.db else { return Ok(None) };
        db.query_row("SELECT binding FROM advisor_sessions WHERE session_id=?1",
            [id], |row| row.get::<_, Option<String>>(0),
        ).optional().map(Option::flatten).map_err(|error| error.to_string())
    }

    pub(crate) fn set_role(&self, id: &str, enabled: bool) -> Result<()> {
        let db = self.db.as_ref().ok_or("Advisor settings are read-only.")?;
        db.execute("INSERT INTO advisor_sessions(session_id, role) VALUES (?1, ?2)
            ON CONFLICT(session_id) DO UPDATE SET role=excluded.role",
            params![id, enabled]).map(|_| ()).map_err(|error| error.to_string())
    }

    pub(crate) fn set_binding(&self, id: &str, binding: Option<&str>) -> Result<()> {
        let db = self.db.as_ref().ok_or("Advisor settings are read-only.")?;
        db.execute("INSERT INTO advisor_sessions(session_id, binding) VALUES (?1, ?2)
            ON CONFLICT(session_id) DO UPDATE SET binding=excluded.binding",
            params![id, binding]).map(|_| ()).map_err(|error| error.to_string())
    }
}

pub(super) fn decorate(rows: &mut [Value]) {
    let Ok(store) = Store::open(&root(), false) else { return };
    if store.db.is_none() && store.legacy_advisor.is_none() {
        return;
    }
    for row in rows {
        let id = string(row, "session_id");
        if !session_id::canonical(id) || !string(row, "archive_id").is_empty() {
            continue;
        }
        if let Ok((role, binding)) = store.flags(id) {
            row["advisor_role"] = json!(role);
            row["advisor_binding_id"] = json!(binding);
        }
    }
}
