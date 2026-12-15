//! Short-lived directory discovery. Only bounded filename/stamp batches enter
//! the disk queue; provider text and full binding JSON are never retained here.
//! An interrupted iterator is not serialized or treated as a complete catalog.
use super::*;
use std::collections::VecDeque;

const BATCH: usize = 256;
pub(super) const DISCOVERY_BUSY: &str = "Search discovery is already being continued";

// Only this bounded owner retains native directory iterators. A crash drops the
// census and a new owner starts incomplete; no serialized offset proves absence.
pub(super) struct Census {
    stamp: String,
    identity: String,
    changed: bool,
    generation: String,
    streams: VecDeque<(&'static str, fs::ReadDir)>,
    pending: Option<(&'static str, PathBuf)>,
    _guard: storage::Guard,
}

pub(crate) struct DiscoveryBudget {
    pub entries: usize,
    pub path_bytes: usize,
    pub deadline: Instant,
}
impl DiscoveryBudget {
    pub fn interactive() -> Self {
        Self {
            entries: 65_536,
            path_bytes: 8 << 20,
            deadline: Instant::now() + Duration::from_millis(500),
        }
    }
}
#[derive(Default, Serialize)]
pub(crate) struct DiscoveryProgress {
    pub entries: usize,
    pub path_bytes: usize,
    pub staged: usize,
    pub complete: bool,
    pub changed: bool,
}

impl Store {
    pub(super) fn catalog_status(&self) -> Result<Value> {
        let exists: bool = self
            .index
            .connection()
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='catalog_totals')",
                [],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        if !exists {
            return Ok(json!({"discovery":"pending","queued_paths":0,"pending_paths":0}));
        }
        let (paths, pending): (u64, u64) = self
            .index
            .connection()
            .query_row(
                "SELECT paths,pending FROM catalog_totals WHERE id=1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(|e| e.to_string())?;
        let complete: bool = self
            .index
            .connection()
            .query_row(
                "SELECT COALESCE((SELECT value='1' FROM meta WHERE key='catalog_complete'),0)",
                [],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        let fresh = if complete {
            let saved: String = self
                .index
                .connection()
                .query_row(
                    "SELECT value FROM meta WHERE key='catalog_stamp'",
                    [],
                    |r| r.get(0),
                )
                .map_err(|e| e.to_string())?;
            saved
                == directory_stamp(&roots(
                    self.directory.parent().ok_or("Invalid index directory")?,
                ))?
        } else {
            false
        };
        let current: bool = self
            .index
            .connection()
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='catalog_source_fallback')",
                [],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        let (fallback, unknown, invalid) = if current {
            let fallback: u64 = self
                .index
                .connection()
                .query_row("SELECT fallback FROM catalog_totals WHERE id=1", [], |r| {
                    r.get(0)
                })
                .map_err(|e| e.to_string())?;
            let unknown: bool = self
                .index
                .connection()
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM catalog_queue WHERE identity IS NULL LIMIT 1)",
                    [],
                    |r| r.get(0),
                )
                .map_err(|e| e.to_string())?;
            let invalid: bool = self
                .index
                .connection()
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM catalog_queue WHERE skipped=1 LIMIT 1)",
                    [],
                    |r| r.get(0),
                )
                .map_err(|e| e.to_string())?;
            (fallback, unknown, invalid)
        } else {
            (paths, paths > 0, false)
        };
        let decoder_pending: bool = self
            .index
            .connection()
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM catalog_queue WHERE reader_version<? LIMIT 1)",
                [metadata_cache::VERSION],
                |r| r.get(0),
            )
            .unwrap_or(true);
        let unsupported_native = super::discovery::unsupported_native(
            self.directory.parent().ok_or("Invalid index directory")?,
        );
        let overflow: bool = self
            .index
            .connection()
            .query_row(
                "SELECT COALESCE((SELECT value='1' FROM meta WHERE key='invalidation_overflow'),0)",
                [],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        Ok(
            json!({"invalidation_overflow":overflow,"discovery":if fresh{"complete"}else if complete{"stale"}else{"incomplete"},"queued_paths":paths,"pending_paths":pending,
            "fallback_sources":fallback,"unknown_metadata":unknown,"decoder_pending":decoder_pending,"invalid_metadata":invalid,"unsupported_native":unsupported_native}),
        )
    }

    fn catalog_schema(&self) -> Result<()> {
        // Schema/migrations are one atomic disk commit. A sequence of implicit
        // DDL commits can spend the whole discovery deadline on Windows before
        // visiting even the first directory entry.
        let tx = self
            .index
            .connection()
            .unchecked_transaction()
            .map_err(|e| e.to_string())?;
        self.index.connection().execute_batch("CREATE TABLE IF NOT EXISTS catalog_queue(
            id INTEGER PRIMARY KEY AUTOINCREMENT,path TEXT NOT NULL UNIQUE,
            kind TEXT NOT NULL,stamp TEXT NOT NULL,seen TEXT NOT NULL,
            done INTEGER NOT NULL CHECK(done IN(0,1)),identity TEXT);
            CREATE INDEX IF NOT EXISTS catalog_pending ON catalog_queue(done,id);
            CREATE INDEX IF NOT EXISTS catalog_seen ON catalog_queue(seen,id);
            CREATE TABLE IF NOT EXISTS catalog_totals(id INTEGER PRIMARY KEY CHECK(id=1),paths INTEGER NOT NULL,pending INTEGER NOT NULL);
            INSERT OR IGNORE INTO catalog_totals(id,paths,pending) VALUES(1,0,0);
            CREATE TRIGGER IF NOT EXISTS catalog_insert AFTER INSERT ON catalog_queue BEGIN
                UPDATE catalog_totals SET paths=paths+1,pending=pending+1-NEW.done WHERE id=1; END;
            CREATE TRIGGER IF NOT EXISTS catalog_update AFTER UPDATE OF done ON catalog_queue BEGIN
                UPDATE catalog_totals SET pending=pending+OLD.done-NEW.done WHERE id=1; END;
            CREATE TRIGGER IF NOT EXISTS catalog_delete AFTER DELETE ON catalog_queue BEGIN
                UPDATE catalog_totals SET paths=paths-1,pending=pending-1+OLD.done WHERE id=1; END;")
            .map_err(|e|e.to_string())?;
        let columns: Vec<String> = self
            .index
            .connection()
            .prepare("PRAGMA table_info(catalog_queue)")
            .map_err(|e| e.to_string())?
            .query_map([], |r| r.get(1))
            .map_err(|e| e.to_string())?
            .collect::<rusqlite::Result<_>>()
            .map_err(|e| e.to_string())?;
        for (name, definition) in [
            ("source", "TEXT"),
            ("fallback", "INTEGER NOT NULL DEFAULT 1"),
            ("updated", "REAL NOT NULL DEFAULT 0"),
            ("skipped", "INTEGER NOT NULL DEFAULT 0"),
            ("reader_version", "INTEGER NOT NULL DEFAULT 0"),
        ] {
            if !columns.iter().any(|column| column == name) {
                self.index
                    .connection()
                    .execute(
                        &format!("ALTER TABLE catalog_queue ADD COLUMN {name} {definition}"),
                        [],
                    )
                    .map_err(|e| e.to_string())?;
            }
        }
        let counter: bool = self
            .index
            .connection()
            .prepare("PRAGMA table_info(catalog_totals)")
            .map_err(|e| e.to_string())?
            .query_map([], |r| r.get::<_, String>(1))
            .map_err(|e| e.to_string())?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(|e| e.to_string())?
            .iter()
            .any(|column| column == "fallback");
        if !counter {
            tx.execute_batch(
                "ALTER TABLE catalog_totals ADD COLUMN fallback INTEGER NOT NULL DEFAULT 0;
                UPDATE catalog_totals SET fallback=paths WHERE id=1",
            )
            .map_err(|e| e.to_string())?;
        }
        self.index.connection().execute_batch("CREATE INDEX IF NOT EXISTS catalog_known ON catalog_queue(identity,id);
            CREATE INDEX IF NOT EXISTS catalog_source ON catalog_queue(source,id);
            CREATE INDEX IF NOT EXISTS catalog_source_fallback ON catalog_queue(source,fallback,id);
            CREATE INDEX IF NOT EXISTS catalog_fallback ON catalog_queue(fallback,updated DESC,id DESC);
            CREATE INDEX IF NOT EXISTS catalog_skipped ON catalog_queue(skipped,id);
            CREATE TRIGGER IF NOT EXISTS fallback_insert AFTER INSERT ON catalog_queue BEGIN
                UPDATE catalog_totals SET fallback=fallback+NEW.fallback WHERE id=1; END;
            CREATE TRIGGER IF NOT EXISTS fallback_update AFTER UPDATE OF fallback ON catalog_queue BEGIN
                UPDATE catalog_totals SET fallback=fallback+NEW.fallback-OLD.fallback WHERE id=1; END;
            CREATE TRIGGER IF NOT EXISTS fallback_delete AFTER DELETE ON catalog_queue BEGIN
                UPDATE catalog_totals SET fallback=fallback-OLD.fallback WHERE id=1; END;").map_err(|e|e.to_string())?;
        metadata_cache::schema(self.index.connection())?;
        self.index
            .connection()
            .execute_batch(
                "CREATE INDEX IF NOT EXISTS catalog_decoder ON catalog_queue(reader_version,id)",
            )
            .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())
    }

    /// Explicit search discovery counts setup against the caller's deadline.
    pub fn discover(
        &self,
        state: &Path,
        budget: &DiscoveryBudget,
        cancel: &AtomicBool,
    ) -> Result<DiscoveryProgress> {
        self.discover_bounded(
            state,
            budget.entries,
            budget.path_bytes,
            Some(budget.deadline),
            cancel,
        )
    }

    pub(super) fn discover_for_worker(
        &self,
        state: &Path,
        cancel: &AtomicBool,
    ) -> Result<DiscoveryProgress> {
        self.discover_bounded(state, 256, 1 << 20, None, cancel)
    }

    fn discover_bounded(
        &self,
        state: &Path,
        entries: usize,
        path_bytes: usize,
        deadline: Option<Instant>,
        cancel: &AtomicBool,
    ) -> Result<DiscoveryProgress> {
        if entries > 65_536
            || path_bytes > 8 << 20
            || deadline.is_some_and(|end| end > Instant::now() + Duration::from_secs(2))
        {
            return Err("Invalid catalog discovery budget".into());
        }
        if crate::platform::canonical(state).map_err(|e| e.to_string())?
            != crate::platform::canonical(self.directory.parent().ok_or("Invalid index directory")?)
                .map_err(|e| e.to_string())?
        {
            return Err("Catalog discovery configuration changed".into());
        }
        let mut progress = DiscoveryProgress::default();
        if cancel.load(Ordering::Relaxed)
            || deadline.is_some_and(|end| Instant::now() >= end)
            || entries == 0
        {
            return Ok(progress);
        }
        self.catalog_schema()?;
        // Setup is already committed if this pass expires here. The next pass
        // reuses it instead of repeating the initial schema/migration writes.
        if cancel.load(Ordering::Relaxed) || deadline.is_some_and(|end| Instant::now() >= end) {
            return Ok(progress);
        }
        let roots = roots(state);
        let before = directory_stamp(&roots)?;
        let identity = directory_identity(&roots)?;
        let saved: Option<String> = self
            .index
            .connection()
            .query_row(
                "SELECT value FROM meta WHERE key='catalog_stamp'",
                [],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        if saved.as_deref() == Some(before.as_str()) {
            progress.complete = true;
            return Ok(progress);
        }
        self.index.catalog_ready(false).map_err(|e| e.to_string())?;
        self.index
            .connection()
            .execute(
                "INSERT OR REPLACE INTO meta VALUES('catalog_complete','0')",
                [],
            )
            .map_err(|e| e.to_string())?;
        let mut owned = self.census.borrow_mut();
        if owned
            .as_ref()
            .is_none_or(|census| census.identity != identity)
        {
            *owned = None;
            let mut streams = VecDeque::new();
            for (kind, path) in &roots {
                match fs::read_dir(path) {
                    Ok(stream) => streams.push_back((*kind, stream)),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                    Err(_) => return Err("Search catalog directory is unreadable".into()),
                }
            }
            use fs2::FileExt;
            let directory =
                super::super::repositories::directory::Directory::open(&self.directory)?;
            let file = directory.open_private_lock("discovery.lock")?;
            if let Err(error) = file.try_lock_exclusive() {
                return Err(if crate::platform::lock_contended(&error) {
                    DISCOVERY_BUSY.to_owned()
                } else {
                    error.to_string()
                });
            }
            *owned = Some(Census {
                stamp: before.clone(),
                identity,
                changed: false,
                generation: uuid::Uuid::new_v4().to_string(),
                streams,
                pending: None,
                _guard: storage::Guard::held(file),
            });
        }
        let census = owned.as_mut().expect("census was initialized");
        census.changed |= census.stamp != before;
        let generation = census.generation.clone();
        let mut batch = Vec::with_capacity(BATCH);
        let mut exhausted = true;
        // SQLite commits and Windows path checks can spend the entire slice.
        // A retained worker budgets enumeration after setup so its cursor advances.
        let scan_until = deadline.unwrap_or_else(|| Instant::now() + Duration::from_millis(25));
        loop {
            if cancel.load(Ordering::Relaxed)
                || Instant::now() >= scan_until
                || progress.entries >= entries
            {
                exhausted = false;
                break;
            }
            let (kind, path) = if let Some(pending) = census.pending.take() {
                pending
            } else {
                let Some((kind, stream)) = census.streams.front_mut() else {
                    break;
                };
                let Some(entry) = stream.next() else {
                    census.streams.pop_front();
                    continue;
                };
                progress.entries += 1;
                let entry = entry.map_err(|_| "Search catalog entry is unreadable")?;
                let path = entry.path();
                if !candidate(state, &path, kind) {
                    continue;
                }
                if !entry.file_type().map_err(|e| e.to_string())?.is_file() {
                    continue;
                }
                (*kind, path)
            };
            let Some(path_text) = path.to_str() else {
                return Err("Search catalog path is not UTF-8".into());
            };
            if path_text.len() > 16 << 10 {
                return Err("Search catalog path exceeds its limit".into());
            }
            if progress.path_bytes + path_text.len() > path_bytes {
                census.pending = Some((kind, path));
                exhausted = false;
                break;
            }
            let (identity, metadata) =
                crate::platform::FileIdentity::at(&path).map_err(|e| e.to_string())?;
            if !metadata.is_file() {
                return Err("Search catalog entry changed kind".into());
            }
            let stamp = format!(
                "{}:{}:{}:{}:{}",
                identity.device,
                identity.inode,
                metadata.len(),
                identity.modified,
                identity.modified_nanos
            );
            progress.path_bytes += path_text.len();
            batch.push((path_text.to_owned(), kind, stamp));
            if batch.len() == BATCH {
                self.stage(&batch, &generation)?;
                progress.staged += batch.len();
                batch.clear();
            }
        }
        if !batch.is_empty() {
            self.stage(&batch, &generation)?;
            progress.staged += batch.len();
        }
        let after = directory_stamp(&roots)?;
        let same_namespace = directory_identity(&roots)? == census.identity;
        census.changed |= before != after;
        progress.changed = census.changed || !same_namespace;
        progress.complete = exhausted && !progress.changed;
        if progress.complete {
            let tx = self
                .index
                .connection()
                .unchecked_transaction()
                .map_err(|e| e.to_string())?;
            tx.execute(
                "INSERT OR REPLACE INTO meta VALUES('catalog_stamp',?)",
                [after],
            )
            .map_err(|e| e.to_string())?;
            tx.execute(
                "INSERT OR REPLACE INTO meta VALUES('catalog_complete','1')",
                [],
            )
            .map_err(|e| e.to_string())?;
            tx.execute(
                "INSERT OR REPLACE INTO meta VALUES('catalog_generation',?)",
                [generation],
            )
            .map_err(|e| e.to_string())?;
            tx.commit().map_err(|e| e.to_string())?;
        }
        if exhausted || !same_namespace {
            *owned = None;
        }
        // Even complete discovery leaves coverage incomplete until the queued
        // sources and their public histories have actually been consumed.
        Ok(progress)
    }

    fn stage(&self, batch: &[(String, &str, String)], generation: &str) -> Result<()> {
        let tx = self
            .index
            .connection()
            .unchecked_transaction()
            .map_err(|e| e.to_string())?;
        for (path, kind, stamp) in batch {
            tx.execute("INSERT INTO catalog_queue(path,kind,stamp,seen,done) VALUES(?,?,?,?,0)
                ON CONFLICT(path) DO UPDATE SET
                done=CASE WHEN catalog_queue.stamp=excluded.stamp THEN catalog_queue.done ELSE 0 END,
                identity=CASE WHEN catalog_queue.stamp=excluded.stamp THEN catalog_queue.identity ELSE NULL END,
                source=CASE WHEN catalog_queue.stamp=excluded.stamp THEN catalog_queue.source ELSE NULL END,
                fallback=CASE WHEN catalog_queue.stamp=excluded.stamp THEN catalog_queue.fallback ELSE 1 END,
                skipped=CASE WHEN catalog_queue.stamp=excluded.stamp THEN catalog_queue.skipped ELSE 0 END,
                reader_version=CASE WHEN catalog_queue.stamp=excluded.stamp THEN catalog_queue.reader_version ELSE 0 END,
                stamp=excluded.stamp,seen=excluded.seen",params![path,kind,stamp,generation]).map_err(|e|e.to_string())?;
        }
        tx.commit().map_err(|e| e.to_string())
    }
}

fn roots(state: &Path) -> [(&'static str, PathBuf); 6] {
    [
        ("binding", state.to_owned()),
        ("binding", state.join("bindings")),
        // The ID layout (zerus-ucck P3a).
        ("binding", state.join("sessions")),
        ("archive", state.join("archives")),
        ("native", state.join("dsh/bindings")),
        ("native", state.join("dsh/sessions")),
    ]
}
fn candidate(state: &Path, path: &Path, kind: &str) -> bool {
    if path.extension().is_none_or(|v| v != "json") {
        return false;
    }
    let Some(stem) = path.file_stem().and_then(|v| v.to_str()) else {
        return false;
    };
    if kind == "archive" {
        uuid::Uuid::parse_str(stem).is_ok()
    } else if path.parent().is_some_and(|parent| {
        parent == state.join("sessions") || parent == state.join("dsh/sessions")
    }) {
        super::super::session_id::canonical(stem)
    } else if kind == "native" {
        true // Legacy provider bindings may use their native identifier.
    } else {
        stem.len() == 64
            && stem
                .bytes()
                .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
    }
}
pub(super) fn discovery_current(state: &Path, db: &Connection) -> bool {
    let saved: Option<String> = db
        .query_row(
            "SELECT value FROM meta WHERE key='catalog_stamp'",
            [],
            |r| r.get(0),
        )
        .ok();
    saved.is_some_and(|saved| directory_stamp(&roots(state)).is_ok_and(|current| current == saved))
}

fn directory_identity(roots: &[(&str, PathBuf)]) -> Result<String> {
    let mut hash = Sha256::new();
    hash.update(b"search-namespaces-v1");
    for (kind, path) in roots {
        hash.update(kind);
        hash.update(path.to_string_lossy().as_bytes());
        match crate::platform::FileIdentity::at(path) {
            Ok((id, meta)) if meta.is_dir() => hash.update(format!("{}:{}", id.device, id.inode)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => hash.update(b"absent"),
            _ => return Err("Search catalog namespace is unreadable or changed kind".into()),
        }
    }
    Ok(format!("{:x}", hash.finalize()))
}

fn directory_stamp(roots: &[(&str, PathBuf)]) -> Result<String> {
    let mut hash = Sha256::new();
    hash.update(b"search-census-v2");
    for (kind, path) in roots {
        hash.update(kind);
        hash.update(path.to_string_lossy().as_bytes());
        match crate::platform::FileIdentity::at(path) {
            Ok((id, meta)) if meta.is_dir() => hash.update(format!(
                "{}:{}:{}:{}",
                id.device, id.inode, id.modified, id.modified_nanos
            )),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => hash.update(b"absent"),
            _ => return Err("Search catalog root is unreadable or changed kind".into()),
        }
    }
    Ok(format!("{:x}", hash.finalize()))
}

mod queue;
#[cfg(test)]
mod tests;
