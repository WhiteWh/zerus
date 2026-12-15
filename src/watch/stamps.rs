//! A cheap stamp over the files the live listing reads, compared on every
//! pulse. Legacy bindings are replaced by rename, so a stamp of name, size,
//! mtime and inode sees every change; temporary `.hgs-*` files are ignored.
//! Indexed mode stamps only non-record inputs and uses metadata revisions for
//! binding/control namespaces.
use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

/// Session bindings: 64 lowercase hex digits and `.json`.
fn binding(name: &str) -> bool {
    name.strip_suffix(".json")
        .is_some_and(|stem| stem.len() == 64 && stem.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
}

fn ordinary(name: &str) -> bool {
    !name.starts_with(".hgs-") && name != ".lock" && !name.ends_with(".lock")
}

/// Root files other than bindings that change listed rows. Desktop presence
/// changes only `catalog.meta`, which the probe refreshes.
const ROOT_FILES: [&str; 3] = ["read-marks.json", "notifications.json", "favorites.json"];
/// The folder that holds routed bindings next to the root's own.
const BINDINGS: &str = "bindings";
/// Folders whose every entry counts.
const FOLDERS: [&str; 10] = [
    BINDINGS,
    "name_routes",
    "renames",
    "launches",
    "dsh/bindings",
    "opencode/bindings",
    // The ID layout and its label index (zerus-ucck P3a).
    "sessions",
    "dsh/sessions",
    "opencode/sessions",
    "labels",
];
const INDEXED_FOLDERS: [&str; 9] = [
    BINDINGS,
    "name_routes",
    "renames",
    "dsh/bindings",
    "opencode/bindings",
    "sessions",
    "dsh/sessions",
    "opencode/sessions",
    "labels",
];
/// Single files and folders whose own stamp counts. Archive files are added or
/// removed, which changes the folder.
const PATHS: [&str; 5] = ["coordination/waits.sqlite3", "coordination/waits.sqlite3-wal",
    "coordination/waits.sqlite3-journal", "archives", crate::state::advisor_settings::FILE];

#[cfg(target_os = "macos")]
mod macos;

#[cfg(target_os = "macos")]
fn mac_stamp(path: &Path, size: u64, ino: u64, modified: (i64, i64), changed: (i64, i64)) -> u64 {
    let mut hasher = DefaultHasher::new();
    (path, size, ino, modified, changed).hash(&mut hasher);
    hasher.finish()
}

#[cfg(target_os = "macos")]
fn entry(path: &Path, metadata: &fs::Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt;
    mac_stamp(path, metadata.len(), metadata.ino(), (metadata.mtime(), metadata.mtime_nsec()),
        (metadata.ctime(), metadata.ctime_nsec()))
}

#[cfg(not(target_os = "macos"))]
fn entry(path: &Path, metadata: &fs::Metadata) -> u64 {
    let mut hasher = DefaultHasher::new();
    path.hash(&mut hasher);
    metadata.len().hash(&mut hasher);
    metadata.modified().ok().hash(&mut hasher);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        metadata.ino().hash(&mut hasher);
        metadata.ctime().hash(&mut hasher);
        metadata.ctime_nsec().hash(&mut hasher);
    }
    hasher.finish()
}

/// One hash of these files' stamps; a missing file counts as missing. The git
/// topic stats a checkout's Git metadata with it on every pulse.
pub(crate) fn files(paths: &[PathBuf]) -> u64 {
    let mut hasher = DefaultHasher::new();
    for path in paths {
        match fs::metadata(path) {
            Ok(metadata) => entry(path, &metadata).hash(&mut hasher),
            Err(_) => (path, u8::MAX).hash(&mut hasher),
        }
    }
    hasher.finish()
}

/// An order-independent hash of every stamped entry, and their count.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Stamp {
    hash: u64,
    entries: usize,
}

impl Stamp {
    fn add(&mut self, path: &Path, metadata: &fs::Metadata) {
        self.hash = self.hash.wrapping_add(entry(path, metadata));
        self.entries += 1;
    }

    #[cfg(test)]
    fn entries(&self) -> usize {
        self.entries
    }
}

/// The stamps of a state folder: one for every input but session bindings,
/// and one per binding file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Scan {
    pub(super) global: Stamp,
    pub(super) bindings: HashMap<PathBuf, u64>,
}

impl Scan {
    fn folder(&mut self, folder: &Path, keep: impl Fn(&str) -> bool, bindings: bool) {
        #[cfg(target_os = "macos")]
        if let Some(page) = macos::folder(folder, &keep, bindings) {
            self.global.hash = self.global.hash.wrapping_add(page.global.hash);
            self.global.entries += page.global.entries;
            if self.bindings.is_empty() {
                self.bindings = page.bindings;
            } else {
                self.bindings.extend(page.bindings);
            }
            return;
        }
        self.ordinary_folder(folder, keep, bindings);
    }

    fn ordinary_folder(&mut self, folder: &Path, keep: impl Fn(&str) -> bool, bindings: bool) {
        let Ok(entries) = fs::read_dir(folder) else { return };
        for found in entries.flatten() {
            let name = found.file_name();
            let Some(name) = name.to_str() else { continue };
            if !keep(name) {
                continue;
            }
            let Ok(metadata) = found.metadata() else { continue };
            let path = found.path();
            let stamp = entry(&path, &metadata);
            self.insert(path, stamp, bindings && binding(name));
        }
    }

    fn insert(&mut self, path: PathBuf, stamp: u64, bound: bool) {
        if bound {
            self.bindings.insert(path, stamp);
        } else {
            self.global.hash = self.global.hash.wrapping_add(stamp);
            self.global.entries += 1;
        }
    }

    /// Binding files whose stamp changed or that appeared, and whether any
    /// disappeared, since `before`.
    pub(super) fn changed_bindings(&self, before: &Scan) -> (Vec<PathBuf>, bool) {
        let mut changed = Vec::new();
        let mut retained = 0;
        for (path, stamp) in &self.bindings {
            let old = before.bindings.get(path);
            retained += usize::from(old.is_some());
            if old != Some(stamp) {
                changed.push(path.clone());
            }
        }
        let removed = retained < before.bindings.len();
        (changed, removed)
    }
}

/// Task #11 (P2.1a): whether a change notified at `relative` (to the state
/// folder) can move a pulse input: the stamped files and folders above, the
/// journal, the team store and the question route ledger. Everything else
/// (logs, team ticks, heartbeats, temporary files) never wakes the loop.
pub(crate) fn relevant(relative: &Path) -> bool {
    let Some(name) = relative.file_name().and_then(|name| name.to_str()) else { return false };
    // SQLite's shared memory changes on reads, this loop's own included.
    if name.ends_with("-shm") {
        return false;
    }
    let parent = relative.parent().unwrap_or(Path::new(""));
    let store = |stem: &str, path: &Path| path.to_str().is_some_and(|path| path.replace('\\', "/").starts_with(stem));
    if parent.as_os_str().is_empty() {
        return binding(name)
            || ROOT_FILES.contains(&name)
            || FOLDERS.contains(&name)
            || PATHS.contains(&name)
            || ["coordination", "dsh", "opencode", "teams", "desktop"].contains(&name)
            || store("events.sqlite3", relative);
    }
    if PATHS.iter().any(|path| store(path, relative)) || store("teams/teams.sqlite3", relative) || store("desktop/state.sqlite3", relative) {
        return true;
    }
    // A stamped folder, or one of its entries (the archives folder counts
    // as a whole: an entry added or removed changes it).
    FOLDERS.iter().chain(["archives"].iter()).any(|folder| relative == Path::new(folder) || (parent == Path::new(folder) && ordinary(name)))
}

/// The stamps of a state folder.
pub(super) fn scan(root: &Path, config_dir: &Path) -> Scan {
    scan_with_bindings(root, config_dir, true)
}

/// Only non-record inputs; the metadata reader covers binding/control folders.
pub(super) fn global(root: &Path, config_dir: &Path) -> Scan {
    scan_with_bindings(root, config_dir, false)
}

fn scan_with_bindings(root: &Path, config_dir: &Path, bindings: bool) -> Scan {
    let mut scan = Scan::default();
    if bindings {
        scan.folder(root, |name| ROOT_FILES.contains(&name) || binding(name), true);
    }
    for folder in FOLDERS {
        if !bindings && INDEXED_FOLDERS.contains(&folder) {
            continue;
        }
        scan.folder(&root.join(folder), ordinary, folder == BINDINGS);
    }
    // Legacy bindings can also live at the root. In indexed mode stat only
    // the fixed inputs there, so quiet pulses never enumerate those bindings.
    let state_paths = PATHS.into_iter().chain(ROOT_FILES.into_iter().filter(|_| !bindings));
    // Account marks decorate every row for a profile and live under config,
    // outside the state root and its listing revision feed.
    let marks = config_dir.join(crate::accounts::marks::FILE);
    for path in state_paths.map(|path| root.join(path)).chain(std::iter::once(marks)) {
        if let Ok(metadata) = fs::symlink_metadata(&path) {
            scan.global.add(&path, &metadata);
        }
    }
    // The service ledger is read once per scan, never once per session.
    // Only a failure revision changes this stamp; ordinary desktop writes do not.
    if let Some(revision) = crate::state::question_route_outcomes::Reader::at(root).and_then(|r| r.revision()) {
        let mut hash = DefaultHasher::new();
        ("question_route_outcome_revision", revision).hash(&mut hash);
        scan.global.hash = scan.global.hash.wrapping_add(hash.finish());
    }
    scan
}

/// Task #7 of team c536f0e5 (P1.6): the whole scan of `root` as one number,
/// for the team worker's listing reuse: equal numbers, no listing input moved.
pub(crate) fn digest(root: &Path, config_dir: &Path) -> u64 {
    let scan = scan(root, config_dir);
    let mut hasher = DefaultHasher::new();
    (scan.global.hash, scan.global.entries).hash(&mut hasher);
    let mut bindings: Vec<_> = scan.bindings.iter().collect();
    bindings.sort();
    bindings.hash(&mut hasher);
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scan(root: &Path) -> Scan {
        super::scan(root, &root.join("config"))
    }

    fn global(root: &Path) -> Scan {
        super::global(root, &root.join("config"))
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn only_a_route_failure_revision_changes_the_watch_input() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let missing = scan(root);
        assert!(!root.join("desktop").exists(), "a read never creates service state");
        fs::create_dir(root.join("desktop")).unwrap();
        let path = root.join("desktop/state.sqlite3");
        let db = rusqlite::Connection::open(&path).unwrap();
        fs::set_permissions(&path,fs::Permissions::from_mode(0o600)).unwrap();
        db.execute_batch("CREATE TABLE desktop_question_route_outcome_revision(id INTEGER PRIMARY KEY,revision INTEGER);
            INSERT INTO desktop_question_route_outcome_revision VALUES(1,0);
            CREATE TABLE unrelated(value INTEGER); INSERT INTO unrelated VALUES(0);").unwrap();
        let before = scan(root);
        assert_ne!(before.global,missing.global);
        db.execute("UPDATE unrelated SET value=1",[]).unwrap();
        assert_eq!(scan(root),before,"ordinary Store writes never refresh the catalog");
        db.execute("UPDATE desktop_question_route_outcome_revision SET revision=1",[]).unwrap();
        assert_ne!(scan(root).global,before.global,"a settled failure refreshes the human request");
    }

    /// Task #11: notifications that can move an input wake the loop; logs,
    /// team ticks, temporary files and SQLite shared memory never do.
    #[test]
    fn only_notified_inputs_are_relevant() {
        let binding = format!("{}.json", "a".repeat(64));
        for path in [
            binding.as_str(),
            "read-marks.json",
            "events.sqlite3",
            "events.sqlite3-wal",
            "bindings/x.json",
            r"bindings\x.json",
            "dsh/bindings/x.json",
            "launches",
            "launches/1.json",
            "labels/l.json",
            "archives",
            "archives/a.json",
            "coordination/waits.sqlite3-wal",
            "teams/teams.sqlite3",
            "teams/teams.sqlite3-wal",
            "desktop/state.sqlite3-wal",
        ] {
            assert!(relevant(Path::new(path)), "{path}");
        }
        for path in [
            "logs/slow-calls.log",
            "teams/abc/tick.json",
            "teams/worker.heartbeat",
            ".hgs-next",
            "launches/.hgs-partial",
            "bindings/.lock",
            "events.sqlite3-shm",
            "teams/teams.sqlite3-shm",
            "notes.json",
            "desktop-presence.json",
            "catalog.meta",
        ] {
            assert!(!relevant(Path::new(path)), "{path}");
        }
    }

    /// zerus-ucck P3a: a session in the ID layout, and the label index, are
    /// inputs of `hgs watch` too.
    #[test]
    fn the_id_layout_changes_the_stamp() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("sessions")).unwrap();
        fs::create_dir_all(root.join("labels")).unwrap();
        let before = scan(root);
        fs::write(root.join("sessions/3f2a9c1d-6b7e-4c2a-9d1f-0a1b2c3d4e5f.json"), "{}").unwrap();
        let session = scan(root);
        assert_ne!(session, before);
        fs::write(root.join(format!("labels/{}.json", "b".repeat(64))), "{}").unwrap();
        assert_ne!(scan(root), session);
    }

    #[test]
    fn changing_membership_at_constant_size_still_reports_removal() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let first = root.join(format!("{}.json", "a".repeat(64)));
        let second = root.join(format!("{}.json", "b".repeat(64)));
        fs::write(&first, "{}").unwrap();
        let before = scan(root);
        fs::rename(first, &second).unwrap();
        assert_eq!(scan(root).changed_bindings(&before), (vec![second], true));
    }

    #[test]
    fn bindings_and_inputs_change_the_stamp_and_temporary_files_do_not() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let first = scan(root);
        let record = root.join(format!("{}.json", "a".repeat(64)));
        fs::write(&record, "{}").unwrap();
        let written = scan(root);
        assert_ne!(written, first);
        // A binding has a stamp of its own; every other input stays unchanged.
        assert_eq!((written.global, written.bindings.len()), (first.global, 1));
        assert_eq!(written.changed_bindings(&first), (vec![record.clone()], false));
        // Ignored: temporary files, locks, presence and unrelated files.
        fs::write(root.join(".hgs-temp"), "x").unwrap();
        fs::write(root.join("desktop-presence.json"), "{}").unwrap();
        fs::write(root.join(".lock"), "").unwrap();
        fs::write(root.join("notes.json"), "{}").unwrap();
        fs::create_dir_all(root.join("launches")).unwrap();
        fs::write(root.join("launches/.hgs-partial"), "x").unwrap();
        assert_eq!(scan(root), written);
        // An atomic replacement (new inode, same size) is seen.
        let temp = root.join(".hgs-next");
        fs::write(&temp, "[]").unwrap();
        fs::rename(&temp, &record).unwrap();
        let replaced = scan(root);
        assert_ne!(replaced, written);
        assert_eq!(replaced.global, written.global);
        assert_eq!(replaced.changed_bindings(&written), (vec![record.clone()], false));
        // A routed binding is a binding too.
        let routed = root.join(format!("bindings/{}.json", "b".repeat(64)));
        fs::create_dir_all(routed.parent().unwrap()).unwrap();
        fs::write(&routed, "{}").unwrap();
        let both = scan(root);
        assert_eq!((both.global, both.changed_bindings(&replaced)), (replaced.global, (vec![routed.clone()], false)));
        fs::remove_file(&record).unwrap();
        assert_eq!(scan(root).changed_bindings(&both), (vec![], true));
        for path in ["read-marks.json", "launches/1.json", "renames/r.json", "name_routes/n.json", "dsh/bindings/b.json", "bindings/notes.txt"] {
            let path = root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            let before = scan(root);
            fs::write(&path, "{}").unwrap();
            let after = scan(root);
            assert_ne!(after.global, before.global, "{}", path.display());
            assert_eq!(after.bindings, before.bindings, "{}", path.display());
        }
        let before = scan(root);
        fs::create_dir(root.join("archives")).unwrap();
        assert_ne!(scan(root).global, before.global);
        assert_eq!(before.global.entries(), 6);
    }

    #[test]
    fn indexed_stamps_skip_binding_namespaces_but_keep_other_inputs() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let before = global(root);
        let record = root.join(format!("{}.json", "a".repeat(64)));
        fs::write(&record, "{}").unwrap();
        assert_eq!(global(root), before);
        for folder in ["bindings", "sessions", "dsh/bindings", "opencode/sessions", "renames", "name_routes", "labels"] {
            fs::create_dir_all(root.join(folder)).unwrap();
            fs::write(root.join(folder).join("fixture.json"), "{}").unwrap();
        }
        assert_eq!(global(root), before);
        fs::write(root.join("read-marks.json"), "{}").unwrap();
        assert_ne!(global(root), before);
        let before = global(root);
        fs::create_dir(root.join("launches")).unwrap();
        fs::write(root.join("launches/launch.json"), "{}").unwrap();
        assert_ne!(global(root), before);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn indexed_stamps_find_root_inputs_without_reading_the_directory() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for name in ROOT_FILES {
            fs::write(root.join(name), "{}").unwrap();
        }
        fs::write(root.join(format!("{}.json", "a".repeat(64))), "{}").unwrap();
        let before = global(root);
        assert_eq!(before.global.entries(), ROOT_FILES.len());
        let permissions = fs::metadata(root).unwrap().permissions();
        // The file paths are accessible with search permission alone. On a
        // privileged test runner the mode may also allow directory reads.
        fs::set_permissions(root, fs::Permissions::from_mode(0o100)).unwrap();
        let without_directory_read = global(root);
        fs::set_permissions(root, permissions).unwrap();
        assert_eq!(without_directory_read, before);
    }
}
