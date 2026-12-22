use super::*;
use fs2::FileExt;
const WAL_LIMIT: u64 = 64 << 20;
const WAL_QUOTA: &str = "Display WAL quota reached; background checkpoint required";
#[cfg(any(target_os = "linux", target_os = "macos"))]
const CHANGE_ITEMS: usize = 32_768;
#[cfg(any(target_os = "linux", target_os = "macos"))]
const CHANGE_BYTES: usize = 16 << 20;
#[cfg(any(target_os = "linux", target_os = "macos"))]
const CHANGE_GC_ROWS: usize = 128;

// SQLite unlinks a WAL when its last connection closes. Opening it and
// then validating the descriptor can observe a detached, zero-link file.
// On Unix check privacy, type, link count and length in one no-follow
// metadata lookup relative to the pinned directory, as for the main DB.
fn wal_bytes(dir: &Directory) -> anyhow::Result<u64> {
    #[cfg(unix)]
    let bytes = checked(dir.private_file_metadata("index.sqlite3-wal"))?.map(|(_, len)| len);
    #[cfg(windows)]
    let bytes = checked(dir.read_private_optional("index.sqlite3-wal"))?
        .map(|file| file.metadata().map(|m| m.len()))
        .transpose()?;
    Ok(bytes.unwrap_or(0))
}

fn wal_budget(dir: &Directory) -> anyhow::Result<()> {
    anyhow::ensure!(wal_bytes(dir)? <= WAL_LIMIT, WAL_QUOTA);
    Ok(())
}

#[cfg(all(test, unix))]
#[test]
fn wal_budget_observes_the_name_and_still_refuses_unsafe_or_oversized_files() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
    let root = tempfile::tempdir().unwrap();
    let dir = Directory::open(&crate::platform::canonical(root.path()).unwrap()).unwrap();
    let name = "index.sqlite3-wal";
    let path = dir.path.join(name);
    let retired = dir.write_new_file(name, b"old").unwrap();
    std::fs::remove_file(&path).unwrap();
    assert_eq!(retired.metadata().unwrap().nlink(), 0);
    assert!(!crate::platform::verify_private_file(&retired).unwrap());
    assert_eq!(wal_bytes(&dir).unwrap(), 0);
    let next = dir.write_new_file(name, b"next").unwrap();
    assert_eq!(wal_bytes(&dir).unwrap(), 4);
    next.set_len(WAL_LIMIT + 1).unwrap();
    assert_eq!(wal_budget(&dir).unwrap_err().to_string(), WAL_QUOTA);
    next.set_len(0).unwrap();
    let link = dir.path.join("second");
    std::fs::hard_link(&path, &link).unwrap();
    assert!(wal_bytes(&dir).is_err());
    std::fs::remove_file(&link).unwrap();
    next.set_permissions(std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(wal_bytes(&dir).is_err());
    std::fs::remove_file(&path).unwrap();
    symlink("missing", path).unwrap();
    assert!(wal_bytes(&dir).is_err());
}

#[cfg(unix)]
fn index_metadata(dir: &Directory) -> anyhow::Result<Option<(crate::platform::FileIdentity, u64)>> {
    checked(dir.private_file_metadata("index.sqlite3"))
}

#[cfg(windows)]
pub(super) fn verification_index_metadata(
    dir: &Directory,
) -> anyhow::Result<crate::platform::FileIdentity> {
    let Some(file) = checked(dir.read_private_optional("index.sqlite3"))? else {
        return Err(index_pending());
    };
    Ok(crate::platform::FileIdentity::of(&file)?)
}

fn index_pending() -> anyhow::Error {
    PublicationPending::Rebuilding("The session listing index is still being built. Try again shortly.").into()
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Index {
    Shared,
    Certified,
}

impl Index {
    pub(super) const CERTIFIED: &str = "certified";

    pub fn directory(self, directory: Directory) -> anyhow::Result<Directory> {
        match self {
            Self::Shared => Ok(directory),
            Self::Certified => {
                match std::fs::symlink_metadata(directory.path.join(Self::CERTIFIED)) {
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => Err(index_pending()),
                    Err(error) => Err(error.into()),
                    Ok(_) => checked(directory.child(Self::CERTIFIED)),
                }
            }
        }
    }
}

pub(super) struct Store {
    pub db: Connection,
    pub root: Directory,
    pub index: Index,
    selected: PathBuf,
    dir: Directory,
    object: (u64, u64),
    #[cfg(windows)]
    _file: File,
    // Drop after the connection, including its final SQLite cleanup.
    _gate: Option<storage::Guard>,
}

// Reuse the pager only across productive certified census slices. This
// carries neither an admission decision, a transaction nor the writer gate.
// Keep it private so the only way back to SQL is through open_for.
#[cfg(unix)]
pub(super) struct CensusPager {
    db: Connection,
    files: CensusFiles,
}

#[cfg(unix)]
#[derive(PartialEq, Eq)]
pub(super) struct CensusFiles {
    root: (u64, u64),
    dir: (u64, u64),
    files: [crate::platform::PrivateFileVersion; 3],
}

#[cfg(unix)]
impl CensusFiles {
    fn observe(root: &Directory, dir: &Directory) -> Option<Self> {
        // Opening and closing another descriptor can release SQLite's
        // process-wide locks. Also check ctime for in-place restorations.
        Some(Self {
            root: root.object().ok()?,
            dir: dir.object().ok()?,
            files: [
                dir.private_file_version("index.sqlite3").ok()??,
                dir.private_file_version("index.sqlite3-wal").ok()??,
                dir.private_file_version("index.sqlite3-shm").ok()??,
            ],
        })
    }

    fn objects(&self) -> [(u64, u64); 3] {
        self.files.map(|file| (file.id.device, file.id.inode))
    }
}

// An unrelated fork may retain a descriptor until exec. Only the publisher
// owns this gate, so release it explicitly when its scope ends.
fn writer_gate(file: File) -> std::io::Result<storage::Guard> {
    file.try_lock_exclusive()?;
    Ok(storage::Guard::held(file))
}

#[cfg(all(test, unix))]
#[test]
fn publisher_releases_its_gate_even_if_a_descriptor_survives_until_exec() {
    let file = tempfile::NamedTempFile::new().unwrap();
    let original = file.reopen().unwrap();
    let inherited = original.try_clone().unwrap();
    let owner = writer_gate(original).unwrap();
    let contender = file.reopen().unwrap();
    assert!(contender
        .try_lock_exclusive()
        .is_err_and(|e| crate::platform::lock_contended(&e)));
    drop(owner);
    let next = writer_gate(contender).unwrap();
    drop(inherited);
    assert!(file
        .reopen()
        .unwrap()
        .try_lock_exclusive()
        .is_err_and(|e| crate::platform::lock_contended(&e)));
    drop(next);
    file.reopen().unwrap().try_lock_exclusive().unwrap();
}

/// Only this exact failure precedes every native-feed read in a repair step.
#[derive(Debug)]
pub(super) struct PublisherBusy;
impl std::fmt::Display for PublisherBusy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Display publisher is busy; retain the background census")
    }
}
impl std::error::Error for PublisherBusy {}
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn migrate_changes(db: &mut Connection) -> anyhow::Result<()> {
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    tx.execute_batch(
        "CREATE TABLE source_change_state(id INTEGER PRIMARY KEY CHECK(id=1),floor INTEGER NOT NULL,items INTEGER NOT NULL,bytes INTEGER NOT NULL);
         CREATE TABLE source_changes(revision INTEGER NOT NULL,source TEXT NOT NULL,seed TEXT,stamp TEXT,tombstone INTEGER NOT NULL CHECK(tombstone IN(0,1)),bytes INTEGER NOT NULL,PRIMARY KEY(revision,source));
         CREATE TRIGGER source_change_insert AFTER INSERT ON source_changes BEGIN
           UPDATE source_change_state SET items=items+1,bytes=bytes+new.bytes WHERE id=1;
         END;
         CREATE TRIGGER source_change_delete AFTER DELETE ON source_changes BEGIN
           UPDATE source_change_state SET items=items-1,bytes=bytes-old.bytes WHERE id=1;
         END;
         ALTER TABLE generations ADD COLUMN epoch TEXT;
         UPDATE generations SET epoch=(SELECT epoch FROM meta WHERE id=1);",
    )?;
    tx.execute(
        "INSERT INTO source_change_state SELECT 1,revision,0,0 FROM meta WHERE id=1",
        [],
    )?;
    tx.execute("PRAGMA user_version=4", [])?;
    tx.commit()?;
    Ok(())
}
impl Store {
    pub fn open(path: &Path) -> anyhow::Result<Self> {
        Self::open_index(path, Index::Shared)
    }
    pub fn open_index(path: &Path, index: Index) -> anyhow::Result<Self> {
        Self::open_for(path, index, false, #[cfg(unix)] None)
    }

    #[cfg(unix)]
    pub(super) fn census_files(&self) -> Option<CensusFiles> {
        if self.index != Index::Certified || !self.db.is_autocommit() {
            return None;
        }
        let files = CensusFiles::observe(&self.root, &self.dir)?;
        (files.objects()[0] == self.object).then_some(files)
    }

    #[cfg(unix)]
    pub(super) fn park_census(self, before: &CensusFiles) -> Option<CensusPager> {
        let files = self.census_files()?;
        // Our commit can change lengths and timestamps, never the objects.
        if before.objects() != files.objects() {
            return None;
        }
        // Connection-local only. This cache disappears at the end of the
        // census. Keep the usual settings for readers and point publishers.
        self.db.execute_batch("PRAGMA cache_size=-8192").ok()?;
        Some(CensusPager { db: self.db, files })
    }

    pub(super) fn open_for(
        path: &Path,
        index: Index,
        checkpoint: bool,
        #[cfg(unix)] pager: Option<CensusPager>,
    ) -> anyhow::Result<Self> {
        let root = checked(Directory::open(&crate::platform::canonical(path)?))?;
        let dir = checked(root.ensure_listing_metadata_child("listing-metadata"))?;
        anyhow::ensure!(
            !dir.path.join("disabled").try_exists()?,
            "Display index is disabled"
        );
        let gate = checked(dir.open_private_lock("writer.lock"))?;
        let gate = match writer_gate(gate) {
            Ok(gate) => gate,
            Err(error) if crate::platform::lock_contended(&error) => {
                return Err(PublisherBusy.into());
            }
            Err(error) => return Err(error.into()),
        };
        // Canonical publications from every supported binary still reserve
        // the shared index under this same gate.
        let dir = match index {
            Index::Shared => dir,
            Index::Certified => checked(dir.ensure_listing_metadata_child(Index::CERTIFIED))?,
        };
        if !checkpoint {
            wal_budget(&dir)?;
        }
        #[cfg(unix)]
        let ((object, _), new) = match index_metadata(&dir)? {
            Some(found) => (found, false),
            None => {
                anyhow::ensure!(
                    checked(dir.read_private_optional("index.sqlite3-wal"))?.is_none()
                        && checked(dir.read_private_optional("index.sqlite3-shm"))?.is_none(),
                    "Orphaned display journal files"
                );
                let file = checked(dir.write_new_file("index.sqlite3", &[]))?;
                let found = (
                    crate::platform::FileIdentity::of(&file)?,
                    file.metadata()?.len(),
                );
                drop(file);
                (found, true)
            }
        };
        #[cfg(windows)]
        let (file, object, new) = match checked(dir.read_private_optional("index.sqlite3"))? {
            Some(file) => {
                let object = crate::platform::FileIdentity::of(&file)?;
                (file, object, false)
            }
            None => {
                anyhow::ensure!(
                    checked(dir.read_private_optional("index.sqlite3-wal"))?.is_none()
                        && checked(dir.read_private_optional("index.sqlite3-shm"))?.is_none(),
                    "Orphaned display journal files"
                );
                let file = checked(dir.write_new_file("index.sqlite3", &[]))?;
                let object = crate::platform::FileIdentity::of(&file)?;
                (file, object, true)
            }
        };
        let connect = || Connection::open_with_flags(
            dir.path.join("index.sqlite3"),
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX
                | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        );
        #[cfg(unix)]
        #[cfg_attr(not(any(target_os = "linux", target_os = "macos")), allow(unused_mut))]
        let mut db = match pager.filter(|saved| {
            index == Index::Certified && !new && !checkpoint
                && CensusFiles::observe(&root, &dir).as_ref() == Some(&saved.files)
        }) {
            Some(saved) => saved.db,
            None => connect()?,
        };
        #[cfg(windows)]
        let db = connect()?;
        // Concurrent Darwin WAL recovery can race the first schema read.
        // Only the background certified store waits inside SQLite. Shared
        // publishers release the gate before any pre-reservation reopen.
        db.busy_timeout(if cfg!(target_os = "macos") && index == Index::Certified && !checkpoint {
            Duration::from_millis(25)
        } else {
            Duration::ZERO
        })?;
        if new {
            db.execute_batch("PRAGMA synchronous=FULL; PRAGMA max_page_count=131072;")?;
            db.execute_batch("PRAGMA journal_mode=WAL; BEGIN IMMEDIATE; PRAGMA user_version=3;
              CREATE TABLE meta(id INTEGER PRIMARY KEY CHECK(id=1),version INTEGER NOT NULL,root TEXT NOT NULL,epoch TEXT NOT NULL,writes INTEGER NOT NULL DEFAULT 0,revision INTEGER NOT NULL DEFAULT 0,generation INTEGER NOT NULL DEFAULT 0,serial INTEGER NOT NULL DEFAULT 0,ready INTEGER NOT NULL DEFAULT 0);
              CREATE TABLE sources(source TEXT PRIMARY KEY,seed TEXT,stamp TEXT,revision INTEGER NOT NULL,tombstone INTEGER NOT NULL CHECK(tombstone IN(0,1)),issue TEXT);
              CREATE TABLE intents(id TEXT PRIMARY KEY,source TEXT NOT NULL,seed TEXT,created REAL NOT NULL);
              CREATE INDEX intents_source ON intents(source);
              CREATE INDEX sources_tombstone ON sources(tombstone,source);
              CREATE INDEX sources_name ON sources(json_extract(seed,'$.record.name')) WHERE tombstone=0;
              CREATE INDEX sources_issues ON sources(source) WHERE issue IS NOT NULL;
              CREATE TABLE scan(id INTEGER PRIMARY KEY CHECK(id=1),generation INTEGER NOT NULL,phase INTEGER NOT NULL,folder INTEGER NOT NULL,after_key TEXT NOT NULL,dirs TEXT NOT NULL,writes INTEGER NOT NULL,gap TEXT NOT NULL,problems INTEGER NOT NULL,base INTEGER NOT NULL DEFAULT 0);
              CREATE TABLE queue(generation INTEGER NOT NULL,source TEXT NOT NULL,PRIMARY KEY(generation,source)) WITHOUT ROWID;
              CREATE TABLE dirty(generation INTEGER NOT NULL,source TEXT NOT NULL,PRIMARY KEY(generation,source));
              CREATE TABLE snapshots(generation INTEGER NOT NULL,source TEXT NOT NULL,seed TEXT NOT NULL,stamp TEXT,PRIMARY KEY(generation,source));
              CREATE INDEX snapshots_session ON snapshots(generation,json_extract(seed,'$.record.session_id'));
              CREATE INDEX snapshots_conversation ON snapshots(generation,json_extract(seed,'$.record.conversation_id'));
              CREATE INDEX snapshots_journal ON snapshots(generation,coalesce(json_extract(seed,'$.record.journal_name'),json_extract(seed,'$.record.name')));
              CREATE TABLE generations(generation INTEGER PRIMARY KEY,complete INTEGER NOT NULL,dirs TEXT NOT NULL,gap TEXT NOT NULL,high_water INTEGER NOT NULL DEFAULT 0);
              CREATE INDEX generations_complete ON generations(complete,generation);")?;
            db.execute(
                "INSERT INTO meta(id,version,root,epoch) VALUES(1,1,?1,?2)",
                params![
                    serde_json::to_string(&checked(root.object())?)?,
                    uuid::Uuid::new_v4().to_string()
                ],
            )?;
            db.execute_batch("COMMIT")?;
        }
        let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        anyhow::ensure!(version != 0, "Incomplete display cache schema");
        anyhow::ensure!(
            !matches!(version, 1 | 2),
            "Display reader schema requires background rebuild"
        );
        anyhow::ensure!(matches!(version, 3 | 4), "Unknown display cache version");
        let identity: String =
            db.query_row("SELECT root FROM meta WHERE id=1 AND version=1", [], |r| {
                r.get(0)
            })?;
        anyhow::ensure!(
            identity == serde_json::to_string(&checked(root.object())?)?,
            "Display root/store identity changed"
        );
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if version == 3 {
            migrate_changes(&mut db)?;
        }
        if !new {
            db.execute_batch("PRAGMA synchronous=FULL; PRAGMA max_page_count=131072;")?;
        }
        let store = Self {
            db,
            root,
            index,
            selected: path.to_path_buf(),
            dir,
            object: (object.device, object.inode),
            #[cfg(windows)]
            _file: file,
            _gate: Some(gate),
        };
        store.verify()?;
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        point::initialize(&store)?;
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        Self::trim_changes(&store.db, CHANGE_ITEMS, CHANGE_BYTES)?;
        Ok(store)
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(super) fn wal_headroom(&self) -> anyhow::Result<bool> {
        // Reserve room for the snapshot, closed interval, locator, revision
        // row and its bounded log reclamation before touching any of them.
        Ok(wal_bytes(&self.dir)? <= WAL_LIMIT - (4 << 20))
    }

    /// A pinned reader never takes the advisory writer gate or initializes
    /// schema. WAL readers cannot force ordinary publishers to lose coverage.
    pub(super) fn read(path: &Path) -> anyhow::Result<Self> {
        Self::read_index(path, Index::Shared)
    }

    pub(super) fn read_index(path: &Path, index: Index) -> anyhow::Result<Self> {
        Self::read_with_busy_timeout(path, index, Duration::ZERO, None)
    }

    pub(super) fn read_listing(path: &Path, index: Index) -> anyhow::Result<Self> {
        // SQLite can briefly hold an exclusive lock during WAL recovery.
        // Give the foreground admission read time to obtain its snapshot.
        Self::read_with_busy_timeout(path, index, Duration::from_millis(100), None)
    }

    pub(super) fn read_watch_index(path: &Path, object: Option<(u64, u64)>) -> anyhow::Result<Self> {
        Self::read_with_busy_timeout(path, Index::Certified, Duration::ZERO, object)
    }

    fn read_with_busy_timeout(
        path: &Path,
        index: Index,
        timeout: Duration,
        expected: Option<(u64, u64)>,
    ) -> anyhow::Result<Self> {
        anyhow::ensure!(enabled(path), "Display index is disabled");
        let root = checked(Directory::open(&crate::platform::canonical(path)?))?;
        let dir = index.directory(checked(root.child("listing-metadata"))?)?;
        wal_budget(&dir)?;
        #[cfg(unix)]
        let Some((object, len)) = index_metadata(&dir)? else {
            return Err(index_pending());
        };
        #[cfg(windows)]
        let (file, object, len) = {
            let Some(file) = checked(dir.read_private_optional("index.sqlite3"))? else {
                return Err(index_pending());
            };
            let object = crate::platform::FileIdentity::of(&file)?;
            let len = file.metadata()?.len();
            (file, object, len)
        };
        let object = (object.device, object.inode);
        anyhow::ensure!(
            expected.is_none_or(|expected| expected == object),
            "Watch listing store was replaced"
        );
        // Leave the empty database to its creator. A SQLite reader can hold
        // a lock which prevents that writer from first switching to WAL.
        if len == 0 {
            return Err(index_pending());
        }
        let db = Connection::open_with_flags(
            dir.path.join("index.sqlite3"),
            OpenFlags::SQLITE_OPEN_READ_ONLY
                | OpenFlags::SQLITE_OPEN_NO_MUTEX
                | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        db.busy_timeout(timeout)?;
        db.execute_batch("BEGIN DEFERRED")?;
        let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version == 0 {
            return Err(PublicationPending::Rebuilding("Listing metadata is still rebuilding").into());
        }
        anyhow::ensure!(matches!(version, 3 | 4), "Display snapshot requires metadata repair");
        let identity: String =
            db.query_row("SELECT root FROM meta WHERE id=1 AND version=1", [], |r| {
                r.get(0)
            })?;
        anyhow::ensure!(
            identity == serde_json::to_string(&checked(root.object())?)?,
            "Display root/store identity changed"
        );
        let store = Self {
            db,
            root,
            index,
            selected: path.to_path_buf(),
            dir,
            object,
            #[cfg(windows)]
            _file: file,
            _gate: None,
        };
        store.verify()?;
        Ok(store)
    }
    pub fn verify(&self) -> anyhow::Result<()> {
        checked(self.root.verify())?;
        if self.selected != self.root.path {
            anyhow::ensure!(
                crate::platform::canonical(&self.selected)? == self.root.path,
                "Selected display root changed"
            );
        }
        checked(self.dir.verify())?;
        #[cfg(unix)]
        let at = index_metadata(&self.dir)?.ok_or_else(index_pending)?.0;
        #[cfg(windows)]
        let at = verification_index_metadata(&self.dir)?;
        anyhow::ensure!(
            self.object()? == (at.device, at.inode),
            "Display index namespace changed"
        );
        Ok(())
    }
    pub fn object(&self) -> anyhow::Result<(u64, u64)> {
        Ok(self.object)
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(super) fn record_change(
        db: &Connection,
        key: &Key,
        seed: Option<&str>,
        stamp: Option<&str>,
        tombstone: bool,
    ) -> anyhow::Result<()> {
        key.validate()?;
        anyhow::ensure!(
            seed.is_none_or(|seed| seed.len() <= model::SEED_BYTES)
                && stamp.is_none_or(|stamp| stamp.len() <= 1024),
            "Invalid display revision row"
        );
        let seed = seed.filter(|_| !tombstone);
        let bytes = key.0.len() + seed.map_or(0, str::len) + stamp.map_or(0, str::len) + 64;
        db.prepare_cached(
            "INSERT INTO source_changes(revision,source,seed,stamp,tombstone,bytes)
             VALUES((SELECT revision FROM meta WHERE id=1),?1,?2,?3,?4,?5)",
        )?.execute(params![key.0, seed, stamp, tombstone, bytes as i64])?;
        Self::trim_changes(db, CHANGE_ITEMS, CHANGE_BYTES)
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(super) fn trim_changes(db: &Connection, max_items: usize, max_bytes: usize) -> anyhow::Result<()> {
        let (mut items, mut bytes): (i64, i64) = db
            .prepare_cached("SELECT items,bytes FROM source_change_state WHERE id=1")?
            .query_row([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        if items <= max_items as i64 && bytes <= max_bytes as i64 {
            return Ok(());
        }
        // Usually one insert displaces just one revision. Stop reading at
        // the exact prefix we need, and release the cursor before deleting.
        let mut expired = Vec::new();
        {
            let mut statement = db.prepare_cached(
                "SELECT revision,bytes FROM source_changes ORDER BY revision,source LIMIT ?1",
            )?;
            let mut rows = statement.query([CHANGE_GC_ROWS])?;
            while items > max_items as i64 || bytes > max_bytes as i64 {
                let Some(row) = rows.next()? else { break };
                expired.push(row.get::<_, i64>(0)?);
                items -= 1;
                bytes -= row.get::<_, i64>(1)?;
            }
        }
        for revision in expired {
            db.prepare_cached("UPDATE source_change_state SET floor=max(floor,?1) WHERE id=1")?
                .execute([revision])?;
            db.prepare_cached("DELETE FROM source_changes WHERE revision=?1")?
                .execute([revision])?;
        }
        anyhow::ensure!(
            items <= max_items as i64 && bytes <= max_bytes as i64,
            "Display revision retention exceeds its bound; repair is required"
        );
        Ok(())
    }

    pub fn reserve(&mut self, key: &Key, seed: Option<&str>) -> anyhow::Result<String> {
        self.verify()?;
        key.validate()?;
        let id = uuid::Uuid::new_v4().to_string();
        let tx = self
            .db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        tx.execute("UPDATE meta SET writes=writes+1,ready=0 WHERE id=1", [])?;
        let outstanding: i64 = tx.query_row("SELECT count(*) FROM intents", [], |r| r.get(0))?;
        anyhow::ensure!(outstanding < 4096, "Display intent capacity exceeded");
        tx.execute(
            "INSERT INTO intents VALUES(?1,?2,?3,?4)",
            params![id, key.0, seed, now()],
        )?;
        tx.commit()?;
        self.verify()?;
        Ok(id)
    }
    pub fn settle(&mut self, id: &str, stamp: Option<&str>) -> anyhow::Result<()> {
        self.verify()?;
        let tx = self
            .db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let (source, seed): (String, Option<String>) =
            tx.query_row("SELECT source,seed FROM intents WHERE id=?1", [id], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?;
        tx.execute("UPDATE meta SET revision=revision+1 WHERE id=1", [])?;
        tx.execute("INSERT INTO sources(source,seed,stamp,revision,tombstone,issue) VALUES(?1,?2,?3,(SELECT revision FROM meta WHERE id=1),?4,NULL)
          ON CONFLICT(source) DO UPDATE SET seed=excluded.seed,stamp=excluded.stamp,revision=excluded.revision,tombstone=excluded.tombstone,issue=NULL",params![source,seed,stamp,i64::from(stamp.is_none())])?;
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            let shadow = seed
                .as_deref()
                .map(serde_json::from_str::<Value>)
                .transpose()?
                .is_some_and(|seed| seed["record"]["rename_shadow"] == true);
            Self::record_change(
                &tx,
                &Key(source.clone()),
                seed.as_deref(),
                stamp,
                stamp.is_none() || shadow,
            )?;
        }
        tx.execute("DELETE FROM intents WHERE id=?1", [id])?;
        tx.commit()?;
        self.verify()
    }
    pub fn source_parent(&self, key: &Key) -> anyhow::Result<(Directory, String)> {
        let (folder, leaf) = Key::parts(&key.0)?;
        Ok((binding_parent(&self.root.path, folder)?, leaf.into()))
    }
    pub fn source_stamp(&self, key: &Key) -> anyhow::Result<Option<String>> {
        let (parent, name) = self.source_parent(key)?;
        let stamp = match crate::platform::no_follow(std::fs::OpenOptions::new().read(true))
            .open(parent.path.join(name))
        {
            Ok(file) => Some(version(&file)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        checked(parent.verify_listing())?;
        Ok(stamp)
    }
}
pub(super) fn binding_parent(root: &Path, folder: &str) -> anyhow::Result<Directory> {
    let mut parent = checked(Directory::open_listing(root))?;
    if !folder.is_empty() {
        for component in folder.split('/') {
            parent = checked(parent.child(component))?;
        }
    }
    Ok(parent)
}

pub(super) fn version(file: &File) -> anyhow::Result<String> {
    Ok(version_and_length(file)?.0)
}

pub(super) fn version_and_length(file: &File) -> anyhow::Result<(String, u64)> {
    let (id, m) = crate::platform::FileIdentity::with_metadata(file)?;
    Ok((stamp(&id, &m)?, m.len()))
}

type NativeStamp = (u64, u64, i64, i64, u64, (i64, i64));

pub(super) fn valid_version(stamp: &str) -> bool {
    version_length(stamp).is_some()
}

pub(super) fn version_length(stamp: &str) -> Option<u64> {
    if stamp.len() > 1024 {
        return None;
    }
    serde_json::from_str::<NativeStamp>(stamp).ok().map(|version| version.4)
}

pub(super) fn publication_version(file: &File) -> anyhow::Result<(String, String)> {
    let (id, m) = crate::platform::FileIdentity::with_metadata(file)?;
    let stamp = stamp(&id, &m)?;
    // Rename can change ctime. The private written object's identity, length
    // and mtime must remain unchanged across its publication, before a full
    // post-publication stamp is certified. Both come from this one fstat.
    let stable =
        serde_json::to_string(&(id.device, id.inode, id.modified, id.modified_nanos, m.len()))?;
    Ok((stable, stamp))
}
fn stamp(id: &crate::platform::FileIdentity, m: &std::fs::Metadata) -> anyhow::Result<String> {
    anyhow::ensure!(m.is_file(), "Display source is not regular");
    #[cfg(unix)]
    let changed = {
        use std::os::unix::fs::MetadataExt;
        (m.ctime(), m.ctime_nsec())
    };
    #[cfg(not(unix))]
    let changed = (0, 0);
    let version: NativeStamp = (
        id.device,
        id.inode,
        id.modified,
        id.modified_nanos,
        m.len(),
        changed,
    );
    Ok(serde_json::to_string(&version)?)
}

impl Store {
    // The background writer owns the gate and has no open transaction.
    // A busy reader keeps its snapshot. Never force it out.
    pub(super) fn checkpoint(&self) -> anyhow::Result<bool> {
        let busy: i64 = self.db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))?;
        self.verify()?;
        Ok(busy == 0)
    }

    /// Recover only this component's disposable cache, never canonical files.
    /// One retained cache set bounds quarantine storage across repeated faults.
    pub fn recover(path: &Path, index: Index, error: &anyhow::Error) -> anyhow::Result<bool> {
        if error.to_string() == WAL_QUOTA {
            // Only the background owner may checkpoint. A pinned reader makes
            // this nonblocking attempt report busy; canonical writers do not wait.
            let store = match Self::open_for(path, index, true, #[cfg(unix)] None) {
                Ok(store) => store,
                Err(error)
                    if error.to_string() == "Display reader schema requires background rebuild" =>
                {
                    return Self::recover(path, index, &error);
                }
                Err(error) => return Err(error),
            };
            return store.checkpoint();
        }
        let eligible = match error.downcast_ref::<rusqlite::Error>() {
            Some(rusqlite::Error::SqliteFailure(code, message)) => {
                let code = code.extended_code & 0xff;
                code == rusqlite::ffi::SQLITE_CORRUPT
                    || code == rusqlite::ffi::SQLITE_NOTADB
                    || (code == rusqlite::ffi::SQLITE_ERROR
                        && message
                            .as_deref()
                            .is_some_and(|m| m.starts_with("no such table:")))
            }
            Some(rusqlite::Error::QueryReturnedNoRows) => true,
            _ => matches!(
                error.to_string().as_str(),
                "Display root/store identity changed"
                    | "Orphaned display journal files"
                    | "Incomplete display cache schema"
                    | "Display reader schema requires background rebuild"
            ),
        };
        if !eligible {
            return Ok(false);
        }
        let root = checked(Directory::open(&crate::platform::canonical(path)?))?;
        let dir = checked(root.child("listing-metadata"))?;
        anyhow::ensure!(
            !dir.path.join("disabled").try_exists()?,
            "Display index is disabled"
        );
        let gate = checked(dir.open_private_lock("writer.lock"))?;
        let _gate = writer_gate(gate)?;
        let dir = index.directory(dir)?;
        if checked(dir.read_private_optional("index.sqlite3"))?.is_some() {
            if let Ok(db) = Connection::open_with_flags(
                dir.path.join("index.sqlite3"),
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
            ) {
                if let Ok(version) = db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
                {
                    anyhow::ensure!(
                        matches!(version, 0..=4),
                        "Unknown display cache version; rebuild refused"
                    );
                }
            }
        }
        for name in ["index.sqlite3", "index.sqlite3-wal", "index.sqlite3-shm"] {
            checked(root.verify())?;
            checked(dir.verify())?;
            let Some(file) = checked(dir.read_private_optional(name))? else {
                continue;
            };
            let backup = format!("retained-{name}");
            if checked(dir.read_private_optional(&backup))?.is_some() {
                std::fs::remove_file(dir.path.join(&backup))?;
            }
            let current = checked(dir.read_private(name))?;
            anyhow::ensure!(
                crate::platform::FileIdentity::of(&file)?
                    == crate::platform::FileIdentity::of(&current)?,
                "Display cache changed before rebuild"
            );
            std::fs::rename(dir.path.join(name), dir.path.join(backup))?;
            crate::platform::sync_dir(&dir.path)?;
        }
        checked(root.verify())?;
        checked(dir.verify())?;
        Ok(true)
    }
}
