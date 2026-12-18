//! A Windows reader of the previous control or Stop marker can prevent
//! MoveFileExW from replacing it, even with delete sharing. Coordinate the
//! open handles with the existing private store lock, never the journal lock.
use super::{fail, Path, Result, Store};
use std::io;
use std::time::{Duration, Instant};
use zerus_file_lock::OwnedLock;

pub(super) fn reader(dir: &Path) -> Result<OwnedLock> {
    let path = dir.join(Store::LOCK_NAME);
    #[cfg(windows)]
    let file = zerus_windows_private::open_file(&path, false, false).map_err(|_| fail())?;
    #[cfg(not(windows))]
    let file = crate::fsguard::private_file(&path, false)?.ok_or_else(fail)?;
    file.try_lock_shared().map_err(|_| fail())?;
    Ok(OwnedLock::acquired(file))
}

// A status probe can win the lock just before publication. Only wait for
// admission. The child, generation, and atomic replacement are never retried.
pub(super) fn writer(dir: &Path) -> io::Result<Store> {
    let deadline = Instant::now() + Duration::from_millis(250);
    crate::admission::acquire(
        || Store::try_lock(dir, false),
        || deadline.saturating_duration_since(Instant::now()),
        std::thread::sleep,
    )?
    .ok_or_else(|| io::ErrorKind::WouldBlock.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace_lifecycle::{publish, CONTROL};

    #[test]
    fn read_admission_never_creates_a_lock_or_opens_a_publishing_snapshot() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("receipts");
        crate::fsguard::create_directory(&state).unwrap();
        assert!(reader(&state).is_err());
        assert!(!state.join(Store::LOCK_NAME).exists());
        let _writer = Store::lock(&state, false).unwrap();
        assert!(reader(&state).is_err());
    }

    #[test]
    fn publication_waits_for_the_original_reader_and_a_busy_timeout_changes_nothing() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("receipts");
        crate::fsguard::create_directory(&state).unwrap();
        publish(&state).unwrap();
        let original = std::fs::read(state.join(CONTROL)).unwrap();
        let first = reader(&state).unwrap();
        let second = reader(&state).unwrap();
        assert_eq!(
            writer(&state).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        assert_eq!(std::fs::read(state.join(CONTROL)).unwrap(), original);
        drop(first);
        assert!(Store::try_lock(&state, false).unwrap().is_none());
        std::thread::scope(|scope| {
            scope.spawn(move || {
                std::thread::sleep(Duration::from_millis(60));
                drop(second);
            });
            let store = writer(&state).unwrap();
            assert!(reader(&state).is_err());
            assert_eq!(store.read(CONTROL).unwrap().unwrap(), original);
        });
    }

    #[cfg(windows)]
    #[test]
    fn status_defers_during_publication_and_stop_reuses_its_guard() {
        use crate::workspace_lifecycle::{fsguard, journal, status, status_snapshot, stop_marker};
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("receipts");
        fsguard::create_directory(&state).unwrap();
        let first = publish(&state).unwrap();
        let journal = fsguard::private_file(&state.join(journal::LOCK), true)
            .unwrap()
            .unwrap();
        fsguard::lock_exclusive(&journal).unwrap();
        let store = Store::lock(&state, false).unwrap();
        assert!(status(&state).is_err());
        assert!(stop_marker(&state).is_err());
        assert_eq!(
            status_snapshot(&state, Some(&store)).unwrap()["generation"],
            first
        );
        drop(store);
        let second = publish(&state).unwrap();
        assert_ne!(first, second);
        assert_eq!(status(&state).unwrap()["generation"], second);
    }
}
