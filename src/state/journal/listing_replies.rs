use super::{latest_reply_in, root, string, Result, Value};
use crate::platform::FileIdentity;
use rusqlite::{Connection, OpenFlags};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

/// A listing shares one lazy connection, including on publication retries.
/// Each query uses SQLite's normal locking and sees newly committed replies.
/// A missing or replaced journal is unavailable for this listing.
pub(crate) struct ListingReplies {
    path: PathBuf,
    reader: OnceLock<Result<Mutex<Reader>>>,
}

impl Default for ListingReplies {
    fn default() -> Self {
        Self::at(&root())
    }
}

impl ListingReplies {
    fn at(root: &Path) -> Self {
        Self {
            path: root.join("events.sqlite3"),
            reader: OnceLock::new(),
        }
    }

    pub(super) fn latest(&self, record: &Value, recurring_schedules: Option<u64>) -> Result<Value> {
        if string(record, "conversation_id").is_empty() {
            return Ok(serde_json::json!({}));
        }
        let reader = self
            .reader
            .get_or_init(|| Reader::open(&self.path).map(Mutex::new))
            .as_ref()
            .map_err(Clone::clone)?
            .lock()
            .map_err(|_| "Listing reply reader unavailable".to_string())?;
        reader.verify(&self.path)?;
        let reply = latest_reply_in(&reader.db, record, recurring_schedules)?;
        reader.verify(&self.path)?;
        Ok(reply)
    }
}

struct Reader {
    db: Connection,
    object: (u64, u64),
}

fn file_object(path: &Path) -> Result<(u64, u64)> {
    // On Unix FileIdentity::at uses path metadata only. Closing a raw
    // descriptor here would release this process's SQLite locks.
    let (identity, metadata) = FileIdentity::at(path).map_err(|error| error.to_string())?;
    if !metadata.is_file() {
        return Err("Reply journal is not a regular file".into());
    }
    Ok((identity.device, identity.inode))
}

impl Reader {
    fn open(path: &Path) -> Result<Self> {
        let object = file_object(path)?;
        let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|error| error.to_string())?;
        db.busy_timeout(Duration::from_secs(3))
            .map_err(|error| error.to_string())?;
        let reader = Self { db, object };
        #[cfg(windows)]
        if windows_object(&reader.db)? != object {
            return Err("Reply journal changed".into());
        }
        reader.verify(path)?;
        Ok(reader)
    }

    fn verify(&self, path: &Path) -> Result<()> {
        if file_object(path)? != self.object {
            return Err("Reply journal changed".into());
        }
        #[cfg(unix)]
        crate::sqlite_file::bind(
            &self.db,
            crate::sqlite_file::Identity {
                device: self.object.0,
                inode: self.object.1,
            },
        )
        .map_err(|error| error.to_string())?;
        Ok(())
    }
}

#[cfg(windows)]
fn windows_object(db: &Connection) -> Result<(u64, u64)> {
    use rusqlite::ffi;
    use std::os::windows::io::BorrowedHandle;
    use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE};

    let mut handle: HANDLE = std::ptr::null_mut();
    // SAFETY: the live connection owns its main database. This control
    // writes the VFS's native HANDLE to the supplied out parameter.
    let rc = unsafe {
        ffi::sqlite3_file_control(
            db.handle(),
            c"main".as_ptr(),
            ffi::SQLITE_FCNTL_WIN32_GET_HANDLE,
            (&mut handle as *mut HANDLE).cast(),
        )
    };
    if rc != ffi::SQLITE_OK || handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return Err("Reply journal file handle is unavailable".into());
    }
    // SAFETY: db keeps the handle open throughout the borrowed query.
    let identity = FileIdentity::of_handle(unsafe { BorrowedHandle::borrow_raw(handle) })
        .map_err(|error| error.to_string())?;
    Ok((identity.device, identity.inode))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::journal::event_db_at;
    use rusqlite::params;
    use serde_json::json;

    fn record(agent: &str, conversation: &str) -> Value {
        json!({
            "name": format!("{agent}/example/session"),
            "agent": agent,
            "conversation_id": conversation,
            "run_id": "original-run",
        })
    }

    fn event(db: &Connection, record: &Value, kind: &str, at: i64, origin: &str) {
        db.execute(
            "INSERT INTO events(name, conversation, payload) VALUES (?1, ?2, ?3)",
            params![
                string(record, "name"),
                string(record, "conversation_id"),
                json!({"type":kind, "agent_id":"", "at":at, "turn_origin":origin}).to_string(),
            ],
        )
        .unwrap();
    }

    #[test]
    fn listing_reuses_a_read_only_journal_and_sees_wal_commits() {
        let fixture = tempfile::tempdir().unwrap();
        let writer = event_db_at(fixture.path()).unwrap();
        writer.execute_batch("PRAGMA journal_mode=WAL;").unwrap();
        let codex = record("codex", "first");
        let kimi = record("kimi", "other");
        event(&writer, &codex, "Stop", 10, "");
        event(&writer, &record("codex", "old"), "Stop", 15, "");
        event(&writer, &codex, "Stop", 20, "keep_warm");
        event(&writer, &kimi, "UserPromptSubmit", 30, "");
        event(&writer, &kimi, "Stop", 40, "");
        event(&writer, &kimi, "TurnStarted", 50, "cron_job");
        event(&writer, &kimi, "Stop", 60, "");

        let replies = ListingReplies::at(fixture.path());
        let first = replies.latest(&codex, None).unwrap();
        assert_eq!(first["reply_at"], 10);
        let reader = replies.reader.get().unwrap().as_ref().unwrap();
        assert!(reader
            .lock()
            .unwrap()
            .db
            .is_readonly(rusqlite::MAIN_DB)
            .unwrap());
        std::thread::scope(|scope| {
            for _ in 0..3 {
                scope.spawn(|| {
                    assert_eq!(replies.latest(&codex, None).unwrap()["reply_at"], 10);
                    assert_eq!(replies.latest(&kimi, Some(1)).unwrap()["reply_at"], 40);
                });
            }
        });
        assert_eq!(replies.latest(&kimi, Some(1)).unwrap()["reply_at"], 40);
        let scheduled = replies.latest(&kimi, Some(0)).unwrap();
        assert_eq!(scheduled["reply_at"], 60);
        assert_eq!(scheduled["reply_scheduled"], true);
        assert!(replies
            .latest(&record("codex", "unknown"), None)
            .unwrap()
            .as_object()
            .unwrap()
            .is_empty());

        event(&writer, &codex, "Stop", 70, "");
        writer
            .execute_batch("PRAGMA wal_checkpoint(PASSIVE);")
            .unwrap();
        assert_eq!(replies.latest(&codex, None).unwrap()["reply_at"], 70);
        assert!(std::ptr::eq(
            reader,
            replies.reader.get().unwrap().as_ref().unwrap()
        ));
    }

    #[test]
    fn listing_does_not_create_a_missing_journal_or_reopen_mid_listing() {
        let fixture = tempfile::tempdir().unwrap();
        let codex = record("codex", "retained");
        let replies = ListingReplies::at(fixture.path());
        assert!(replies.latest(&record("codex", ""), None).is_ok());
        assert!(replies.reader.get().is_none());
        assert!(replies.latest(&codex, None).is_err());
        assert!(!replies.path.exists());

        let writer = event_db_at(fixture.path()).unwrap();
        event(&writer, &codex, "Stop", 10, "");
        assert!(replies.latest(&codex, None).is_err());
        let next = ListingReplies::at(fixture.path());
        assert_eq!(next.latest(&codex, None).unwrap()["reply_at"], 10);
    }

    #[test]
    fn listing_never_adopts_a_replacement_journal() {
        let fixture = tempfile::tempdir().unwrap();
        let codex = record("codex", "original");
        let writer = event_db_at(fixture.path()).unwrap();
        event(&writer, &codex, "Stop", 10, "");
        drop(writer);
        let replies = ListingReplies::at(fixture.path());
        assert_eq!(replies.latest(&codex, None).unwrap()["reply_at"], 10);

        // Move the selected name away while the SQLite connection is live.
        // The Windows VFS's own no-delete-share handle can block the move.
        let retired = fixture.path().join("retired.sqlite3");
        let moved = std::fs::rename(&replies.path, &retired);
        #[cfg(windows)]
        if let Err(error) = moved {
            assert_eq!(error.raw_os_error(), Some(32));
            assert_eq!(replies.latest(&codex, None).unwrap()["reply_at"], 10);
            return;
        }
        moved.unwrap();
        let replacement = event_db_at(fixture.path()).unwrap();
        event(&replacement, &codex, "Stop", 20, "");
        assert!(replies.latest(&codex, None).is_err());
        let next = ListingReplies::at(fixture.path());
        assert_eq!(next.latest(&codex, None).unwrap()["reply_at"], 20);
    }
}
