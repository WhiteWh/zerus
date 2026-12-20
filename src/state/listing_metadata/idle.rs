//! A scheduling hint for an already applied Watch catalog. A match can only
//! defer an empty poll. No cut, row, identity or cursor is derived from it.
use super::{coverage, point, repair, storage, store};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::time::{Duration, Instant};

enum Input {
    Namespace,
    Container,
    Database,
    Wal,
    OptionalFile,
}

#[derive(PartialEq, Eq)]
enum Stamp {
    Absent,
    Container {
        object: (u64, u64),
        owner: u32,
        mode: u32,
    },
    Data {
        object: (u64, u64),
        size: u64,
        modified: (i64, i64),
        changed: (i64, i64),
    },
}

fn stamp(path: &Path, kind: Input) -> Option<Stamp> {
    let m = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e)
            if e.kind() == std::io::ErrorKind::NotFound
                && matches!(kind, Input::Namespace | Input::Wal | Input::OptionalFile) =>
        {
            return Some(Stamp::Absent);
        }
        Err(_) => return None,
    };
    let object = (m.dev(), m.ino());
    match kind {
        // SQLite recreates empty WALs and updates their parent in the
        // absence of commits. Check the directory object and its named
        // inputs separately. Binding directories still need both times.
        Input::Container => {
            return m.is_dir().then_some(Stamp::Container {
                object,
                owner: m.uid(),
                mode: m.mode(),
            });
        }
        Input::Namespace if !m.is_dir() => return None,
        Input::Namespace => (),
        _ if !m.is_file() => return None,
        Input::Wal if m.len() == 0 => {
            return crate::platform::verify_private(path, crate::platform::Private::File)
                .ok()?
                .then_some(Stamp::Absent);
        }
        _ => (),
    }
    Some(Stamp::Data {
        object,
        size: m.len(),
        modified: (m.mtime(), m.mtime_nsec()),
        changed: (m.ctime(), m.ctime_nsec()),
    })
}

pub(crate) struct IdlePublication {
    checked: Instant,
    inputs: Vec<Stamp>,
}

impl IdlePublication {
    // Keep the extra file observations out of bursts. Ordinary verified
    // reads run throughout this interval, including on the first change.
    pub(crate) fn after_activity(root: &Path, active: Instant, now: Instant) -> Option<Self> {
        if now.saturating_duration_since(active) < Duration::from_secs(1) {
            return None;
        }
        Self::observe(root, now)
    }

    // Capture before the verified read. A concurrent change must invalidate
    // the next poll even if that read saw the old snapshot. Never open a
    // second descriptor on a SQLite file or hold a transaction between ticks.
    fn observe(root: &Path, now: Instant) -> Option<Self> {
        let mut inputs = Vec::with_capacity(32);
        for name in ["dsh", "opencode"]
            .into_iter()
            .chain(storage::BINDING_DIRS)
            .chain(repair::CONTROL_DIRS)
        {
            inputs.push(stamp(&root.join(name), Input::Namespace)?);
        }
        let shared = root.join("listing-metadata");
        let certified = shared.join(store::Index::CERTIFIED);
        for dir in [shared, certified] {
            inputs.push(stamp(&dir, Input::Container)?);
            inputs.push(stamp(&dir.join("index.sqlite3"), Input::Database)?);
            inputs.push(stamp(&dir.join("index.sqlite3-wal"), Input::Wal)?);
            for name in ["index.sqlite3-journal", "coverage-lost.json"] {
                inputs.push(stamp(&dir.join(name), Input::OptionalFile)?);
            }
        }
        let coverage = root.join(coverage::DIRECTORY);
        inputs.push(stamp(&coverage, Input::Container)?);
        for name in point::CERTIFICATES {
            inputs.push(stamp(&coverage.join(name), Input::OptionalFile)?);
        }
        Some(Self {
            checked: now,
            inputs,
        })
    }

    pub(crate) fn quiet_since(&self, verified: &Self) -> bool {
        self.checked.saturating_duration_since(verified.checked) < Duration::from_secs(2)
            && self.inputs == verified.inputs
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn fixture() -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        let shared = root.path().join("listing-metadata");
        let certified = shared.join(store::Index::CERTIFIED);
        fs::create_dir_all(&certified).unwrap();
        for dir in [shared, certified] {
            fs::write(dir.join("index.sqlite3"), b"old").unwrap();
        }
        fs::create_dir(root.path().join(coverage::DIRECTORY)).unwrap();
        root
    }

    #[test]
    fn quiet_ticks_never_extend_the_time_since_the_verified_read() {
        let root = fixture();
        let active = Instant::now();
        assert!(IdlePublication::after_activity(
            root.path(),
            active,
            active + Duration::from_millis(999)
        )
        .is_none());
        let start = active + Duration::from_secs(1);
        let verified = IdlePublication::after_activity(root.path(), active, start).unwrap();
        let sample = |millis| {
            IdlePublication::observe(root.path(), start + Duration::from_millis(millis)).unwrap()
        };
        assert!(sample(250).quiet_since(&verified));
        assert!(sample(1999).quiet_since(&verified));
        assert!(!sample(2000).quiet_since(&verified));
    }

    #[test]
    fn only_a_private_empty_wal_is_equivalent_to_no_wal() {
        use std::os::unix::fs::OpenOptionsExt;
        let root = fixture();
        let observe = || IdlePublication::observe(root.path(), Instant::now());
        let before = observe().unwrap();
        let wal = root
            .path()
            .join("listing-metadata/certified/index.sqlite3-wal");
        for _ in 0..2 {
            fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(&wal)
                .unwrap();
            assert!(observe().unwrap().quiet_since(&before));
            fs::remove_file(&wal).unwrap();
        }
        fs::write(&wal, b"committed").unwrap();
        assert!(!observe().unwrap().quiet_since(&before));
        fs::write(&wal, b"").unwrap();
        fs::hard_link(&wal, wal.with_extension("other")).unwrap();
        assert!(observe().is_none());
    }

    #[test]
    fn database_certificates_gaps_and_membership_wake_the_reader() {
        let root = fixture();
        let path = root.path();
        let observe = || IdlePublication::observe(path, Instant::now()).unwrap();
        let shared = path.join("listing-metadata");
        for dir in [shared.clone(), shared.join(store::Index::CERTIFIED)] {
            let before = observe();
            fs::write(dir.join("new"), b"new").unwrap();
            fs::rename(dir.join("new"), dir.join("index.sqlite3")).unwrap();
            assert!(!observe().quiet_since(&before));
            for name in [
                "index.sqlite3-wal",
                "index.sqlite3-journal",
                "coverage-lost.json",
            ] {
                let file = dir.join(name);
                fs::write(&file, b"old").unwrap();
                let before = observe();
                fs::write(&file, b"extended").unwrap();
                assert!(!observe().quiet_since(&before));
                let before = observe();
                fs::remove_file(file).unwrap();
                assert!(!observe().quiet_since(&before));
            }
        }
        for name in point::CERTIFICATES {
            let file = path.join(coverage::DIRECTORY).join(name);
            fs::write(&file, b"old").unwrap();
            let before = observe();
            fs::write(&file, b"extended").unwrap();
            assert!(!observe().quiet_since(&before));
        }
        for name in storage::BINDING_DIRS
            .into_iter()
            .chain(repair::CONTROL_DIRS)
        {
            let dir = path.join(name);
            fs::create_dir_all(&dir).unwrap();
            let before = observe();
            fs::write(dir.join("row"), b"new").unwrap();
            assert!(!observe().quiet_since(&before));
        }
    }

    #[test]
    fn missing_databases_and_ambiguous_names_always_require_a_read() {
        let root = fixture();
        let path = root.path();
        let observe = || IdlePublication::observe(path, Instant::now());
        symlink("other", path.join("dsh")).unwrap();
        assert!(observe().is_none());
        fs::remove_file(path.join("dsh")).unwrap();
        fs::create_dir(path.join("listing-metadata/index.sqlite3-wal")).unwrap();
        assert!(observe().is_none());
        fs::remove_dir(path.join("listing-metadata/index.sqlite3-wal")).unwrap();
        fs::remove_file(path.join("listing-metadata/index.sqlite3")).unwrap();
        assert!(observe().is_none());
    }
}
