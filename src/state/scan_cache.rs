//! Results of bounded transcript scans, kept across listings. Stopped or
//! archived conversations usually keep their transcripts unchanged.
//! Repeated listings can otherwise read megabytes per conversation.
//! An entry is reused only for the same file (device and inode), size and
//! modification time, and the same hgs version. Entries are advisory: anything
//! missing, partial or unexpected only costs a fresh scan.
use super::*;
use sha2::{Digest, Sha256};
use std::fs;
use std::sync::{Mutex, OnceLock};

thread_local! {
    static LISTING_WORKER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Only dedicated, single-use watch listing threads opt in. Short-lived CLI
/// calls still share the normal persistent cache across processes.
pub(crate) fn enter_listing_worker() {
    LISTING_WORKER.set(true);
}

// Keep small results across workers, never whole transcripts or arbitrary
// provider payloads. A collision replaces one slot, not the whole working set
// on each sequential traversal of a roster larger than the cache.
const SLOTS: usize = 16_384;
const MAX_BYTES: usize = 512;
type Fingerprint = [u8; 32];
#[derive(Default)]
struct Recent(std::collections::HashMap<usize, (Fingerprint, Box<[u8]>)>);

impl Recent {
    fn slot(key: &Fingerprint) -> usize {
        u16::from_le_bytes([key[0], key[1]]) as usize % SLOTS
    }

    fn get(&self, key: &Fingerprint) -> Option<Value> {
        let (stored, bytes) = self.0.get(&Self::slot(key))?;
        if stored != key { return None; }
        serde_json::from_slice(bytes).ok()
    }

    fn insert(&mut self, key: Fingerprint, bytes: &[u8]) {
        if bytes.len() <= MAX_BYTES {
            self.0.insert(Self::slot(&key), (key, bytes.into()));
        }
    }
}

fn recent() -> &'static Mutex<Recent> {
    static RECENT: OnceLock<Mutex<Recent>> = OnceLock::new();
    RECENT.get_or_init(Default::default)
}

#[cfg(test)]
thread_local! {
    pub(super) static DIR: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

fn dir() -> Option<PathBuf> {
    // Unit tests never touch the real state directory unless they opt in.
    #[cfg(test)]
    return DIR.with(|dir| dir.borrow().clone());
    #[cfg(not(test))]
    Some(root().join("scan-cache"))
}

/// A first child scan may populate this cache during the binding census.
/// Create its directory before taking the state root's membership stamp.
/// Failure is advisory, just as when populating an individual entry.
pub(super) fn prepare_for_census() {
    if let Some(path) = dir().filter(|path| !path.exists()) {
        let _ = private_dir(&path);
    }
}

/// The cached result of `scan` over `path` for `key`, or a fresh scan stored for later.
pub(super) fn cached(kind: &str, path: &Path, key: &str, scan: impl FnOnce() -> Option<Value>) -> Option<Value> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if effort::picker_entered() {
        // Preserve the exact scan/readiness semantics, without an unguarded
        // derived cache publication during an original keeper operation.
        return scan();
    }
    let (Some(dir), Ok((identity, meta))) = (dir(), crate::platform::FileIdentity::at(path)) else {
        return scan();
    };
    if !path.is_absolute() || !meta.is_file() || path.to_str().is_none() {
        return scan();
    }
    let history = matches!(kind, "effort-settings" | "codex-provider-errors-v4");
    let stamp = json!([env!("CARGO_PKG_VERSION"), kind, path, key, identity.device, identity.inode, meta.len(),
        identity.modified, identity.modified_nanos]);
    #[cfg(unix)]
    let stamp = if history {
        use std::os::unix::fs::MetadataExt;
        // Also invalidate a rewrite with the same length and restored mtime.
        json!([stamp, meta.ctime(), meta.ctime_nsec()])
    } else {
        stamp
    };
    let listing = LISTING_WORKER.get();
    if history && (listing || kind == "effort-settings") {
        let Ok(encoded) = serde_json::to_vec(&stamp) else { return scan() };
        let fingerprint: Fingerprint = Sha256::digest(encoded).into();
        if let Some(value) = recent().lock().ok().and_then(|cache| cache.get(&fingerprint)) {
            return Some(value);
        }
        // On macOS creating a derived file for each tiny transcript costs
        // more than scanning it. Keep disk reuse for expensive tails.
        let value = if cfg!(target_os = "macos") && listing && meta.len() <= 16 * 1024 {
            scan()?
        } else {
            persistent(&dir, kind, path, key, stamp, scan)?
        };
        let mut bytes = [0; MAX_BYTES];
        let mut output = &mut bytes[..];
        if serde_json::to_writer(&mut output, &value).is_ok() {
            let len = MAX_BYTES - output.len();
            if let Ok(mut cache) = recent().lock() {
                cache.insert(fingerprint, &bytes[..len]);
            }
        }
        return Some(value);
    }
    persistent(&dir, kind, path, key, stamp, scan)
}

fn persistent(dir: &Path, kind: &str, path: &Path, key: &str, stamp: Value,
              scan: impl FnOnce() -> Option<Value>) -> Option<Value> {
    let entry = dir.join(format!("{:x}.json", Sha256::digest(format!("{kind}\0{}\0{key}", path.display()))));
    let stored = fs::metadata(&entry)
        .ok()
        .filter(|m| m.len() < 1024 * 1024)
        .and_then(|_| fs::read_to_string(&entry).ok())
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .filter(|stored| stored["stamp"] == stamp && stored.get("value").is_some());
    if let Some(mut stored) = stored {
        return Some(stored["value"].take());
    }
    let value = scan()?;
    // Without fsync: a lost or partial entry is simply scanned again.
    let _ = private_dir(dir).and_then(|_| {
        let mut temp = tempfile::Builder::new().prefix(".hgs-").tempfile_in(dir).map_err(|e| e.to_string())?;
        std::io::Write::write_all(&mut temp, json!({"stamp": stamp, "value": value}).to_string().as_bytes())
            .map_err(|e| e.to_string())?;
        crate::platform::persist(temp, &entry).map(|_| ()).map_err(|e| e.to_string())
    });
    Some(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_scans_bound_payload_and_require_the_full_fingerprint() {
        let mut recent = Recent::default();
        let first = [0; 32];
        let mut second = first;
        second[31] = 1;
        recent.insert(first, b"1");
        assert_eq!(recent.get(&first), Some(json!(1)));
        recent.insert(second, &[b' '; MAX_BYTES + 1]);
        assert_eq!(recent.get(&first), Some(json!(1)));
        recent.insert(second, b"2");
        assert_eq!(recent.get(&first), None);
        assert_eq!(recent.get(&second), Some(json!(2)));
        for i in 0..=u16::MAX {
            let mut key = first;
            key[..2].copy_from_slice(&i.to_le_bytes());
            recent.insert(key, b"1");
        }
        assert_eq!(recent.0.len(), SLOTS);
    }

    #[test]
    fn watch_history_checks_identity_and_retries_failed_scans() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("history");
        let dir = temp.path().join("cache");
        fs::write(&path, "abc").unwrap();
        let original = fs::metadata(&path).unwrap().modified().unwrap();
        DIR.with(|slot| *slot.borrow_mut() = Some(dir.clone()));
        enter_listing_worker();
        let read = |key: &str| cached("effort-settings", &path, key, || Some(json!(fs::read_to_string(&path).ok()?)));
        assert_eq!(cached("effort-settings", &path, "id", || None), None);
        assert_eq!(read("id"), Some(json!("abc")));
        if cfg!(target_os = "macos") {
            assert!(!dir.exists());
        } else {
            fs::remove_dir_all(&dir).unwrap();
        }
        assert_eq!(read("id"), Some(json!("abc")));
        assert_eq!(cached("effort-settings", &path, "other", || None), None);
        assert_eq!(cached("codex-provider-errors-v4", &path, "id", || None), None);
        let next = temp.path().join("new");
        fs::write(&next, "def").unwrap();
        fs::OpenOptions::new().write(true).open(&next).unwrap().set_modified(original).unwrap();
        fs::rename(&next, &path).unwrap();
        assert_eq!(read("id"), Some(json!("def")));
        fs::remove_file(&path).unwrap();
        assert_eq!(cached("effort-settings", &path, "id", || None), None);
        LISTING_WORKER.set(false);
        DIR.with(|slot| *slot.borrow_mut() = None);
    }

    #[test]
    fn scans_are_reused_until_the_file_changes() {
        let temp = tempfile::tempdir().unwrap();
        DIR.with(|dir| *dir.borrow_mut() = Some(temp.path().join("cache")));
        let path = temp.path().join("transcript.jsonl");
        fs::write(&path, "one\n").unwrap();
        let scans = std::cell::Cell::new(0);
        let scan = || {
            scans.set(scans.get() + 1);
            Some(json!(fs::read_to_string(&path).unwrap().lines().count()))
        };
        assert_eq!(cached("lines", &path, "a", scan), Some(json!(1)));
        assert_eq!(cached("lines", &path, "a", scan), Some(json!(1)));
        assert_eq!(scans.get(), 1);
        // Another key or kind for the same file is its own entry.
        assert_eq!(cached("lines", &path, "b", scan), Some(json!(1)));
        assert_eq!(cached("words", &path, "a", scan), Some(json!(1)));
        assert_eq!(scans.get(), 3);
        fs::write(&path, "one\ntwo\n").unwrap();
        assert_eq!(cached("lines", &path, "a", scan), Some(json!(2)));
        assert_eq!(scans.get(), 4);
        // Failed scans are not stored, and damaged entries are scanned again.
        assert_eq!(cached("none", &path, "a", || None), None);
        assert_eq!(cached("none", &path, "a", scan), Some(json!(2)));
        for entry in fs::read_dir(temp.path().join("cache")).unwrap() {
            fs::write(entry.unwrap().path(), "{").unwrap();
        }
        assert_eq!(cached("lines", &path, "a", scan), Some(json!(2)));
        assert_eq!(scans.get(), 6);
        // Relative paths and missing files are never cached.
        assert_eq!(cached("lines", Path::new("relative.jsonl"), "a", || Some(json!(0))), Some(json!(0)));
        DIR.with(|dir| *dir.borrow_mut() = None);
    }
}
