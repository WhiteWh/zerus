//! One coalesced worker per state root; each transaction has a count/time budget.
//! Restart retains committed locators and a fenced row cursor. Discovery
//! resumes with metadata checks rather than reparsing its committed prefix.
//! No directory walk (including restart work) runs in inspection.
use super::*;
mod progress;
use fs2::FileExt;
use std::fs::ReadDir;
#[cfg(not(test))]
use std::process::{Command, Stdio};
use std::time::Instant;

const BATCH: usize = 64;
const SLICE: Duration = Duration::from_millis(25);
// A catch-up entry whose row already carries its stamp costs one metadata
// read and one indexed lookup: this many share one unit of the step budget.
const LIGHT: usize = 16;
// Catch-up listings per walk before the source stays unknown for this run.
const CATCHUP_ATTEMPTS: u32 = 8;
// Coarse filesystem clocks (1-2 s) can keep a rewritten original's stamp:
// catch-up re-reads anything modified this close to the walk's start.
const COARSE_CLOCK: f64 = 2.0;

pub(super) fn stamp(path: &Path) -> Result<String> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {
            let (seconds, nanos) = crate::platform::modified(&metadata);
            Ok(format!(
                "{}:{seconds}:{nanos}:{:?}",
                metadata.len(),
                metadata.created().ok()
            ))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok("absent".into()),
        _ => Err("Receipt source is unavailable".into()),
    }
}
fn try_guard(path: &Path) -> Result<Option<Guard>> {
    private_dir(path.parent().ok_or("Invalid index lock")?)?;
    let mut options = OpenOptions::new();
    options.create(true).truncate(false).write(true);
    crate::platform::private_open(&mut options);
    crate::platform::no_follow(&mut options);
    let file = options
        .open(path)
        .map_err(|_| "Receipt index worker lock is unavailable")?;
    if !file.metadata().is_ok_and(|m| m.is_file()) {
        return Err("Receipt index worker lock is unavailable".into());
    }
    match file.try_lock_exclusive() {
        Ok(()) => Ok(Some(Guard::held(file))),
        Err(error) if crate::platform::lock_contended(&error) => Ok(None),
        Err(_) => Err("Receipt index worker lock is unavailable".into()),
    }
}
fn busy(error: &rusqlite::Error) -> bool {
    matches!(error, rusqlite::Error::SqliteFailure(code, _) if code.code == rusqlite::ErrorCode::DatabaseBusy)
}
pub(super) fn priority(state: &Path, worker: bool) -> Result<Option<Guard>> {
    let path = state.join("receipt-index-priority.lock");
    if worker {
        return try_guard(&path);
    }
    private_dir(state)?;
    let mut options = OpenOptions::new();
    options.create(true).truncate(false).write(true);
    crate::platform::private_open(&mut options);
    crate::platform::no_follow(&mut options);
    let file = options
        .open(path)
        .map_err(|_| "Receipt admission lock is unavailable")?;
    if !file.metadata().is_ok_and(|m| m.is_file()) {
        return Err("Receipt admission lock is unavailable".into());
    }
    let until = admission::deadline().unwrap_or_else(|| Instant::now() + READ_BUSY_WAIT);
    loop {
        match FileExt::try_lock_shared(&file) {
            Ok(()) => return Ok(Some(Guard::held(file))),
            Err(error) if crate::platform::lock_contended(&error) && Instant::now() < until => {
                if admission::remaining().is_some() {
                    if !admission::pause(Duration::from_millis(1)) {
                        return Err("Receipt admission lock is unavailable".into());
                    }
                } else {
                    std::thread::sleep(
                        Duration::from_millis(1)
                            .min(until.saturating_duration_since(Instant::now())),
                    );
                }
            }
            Err(_) => return Err("Receipt admission lock is unavailable".into()),
        }
    }
}

pub(super) const FOREGROUND: &str = "Receipt index foreground admission is active";
pub(super) fn advisory_guard(state: &Path) -> Result<Option<Guard>> {
    if admission::prioritized() {
        return Ok(None);
    }
    priority(state, true)?
        .map(Some)
        .ok_or_else(|| FOREGROUND.into())
}

pub(super) fn request(state: &Path) {
    // A libtest image is not an hgs helper. Actual detached-worker coverage
    // uses the separately built CLI and a private state root.
    #[cfg(test)]
    let _ = state;
    #[cfg(not(test))]
    request_worker(state);
}
#[cfg(not(test))]
fn request_worker(state: &Path) {
    let launch = (|| -> Result<()> {
        let canonical =
            crate::platform::canonical(state).map_err(|_| "Receipt state is unavailable")?;
        let state = canonical.as_path();
        let Some(_launch) = try_guard(&state.join("receipt-index-launch.lock"))? else {
            return Ok(());
        };
        let Some(probe) = try_guard(&state.join("receipt-index-worker.lock"))? else {
            return Ok(());
        };
        let attempt = state.join("receipt-index-attempt.json");
        // A corrupt hint must not park the requesting send/inspection. Keep
        // its existing 4 KiB read bound and refuse links/non-regular objects.
        let mut options = OpenOptions::new();
        options.read(true);
        crate::platform::refuse_link(&mut options);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
        }
        let hint = options
            .open(&attempt)
            .ok()
            .filter(|file| file.metadata().is_ok_and(|m| m.is_file()))
            .and_then(|file| serde_json::from_reader::<_, Value>(file.take(4096)).ok())
            .unwrap_or(Value::Null);
        let last = hint["at"].as_f64().unwrap_or(0.0);
        let retry = hint["retry_after"].as_f64().unwrap_or(0.0) - now();
        if now() - last < 5.0 || (retry > 0.0 && retry <= 60.0) {
            return Ok(());
        }
        atomic(&attempt, &json!({"at":now()}).to_string())?;
        let mut command =
            Command::new(std::env::current_exe().map_err(|_| "Receipt worker is unavailable")?);
        command
            .args(["__state", "receipt-index-worker"])
            .env("HGS_STATE_DIR", state)
            .env_remove("HGS_SESSION")
            .env_remove("HGS_RUN_ID")
            .env_remove("HGS_SESSION_ID")
            .env_remove("HGS_AGENT")
            .current_dir(state)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        drop(probe);
        let _child = crate::platform::spawn_detached(&mut command)
            .map_err(|_| "Receipt worker is unavailable")?;
        Ok(())
    })();
    let _ = launch;
}

struct Walk {
    source: Source,
    entries: Option<ReadDir>,
    started: String,
    covered: bool,
    after: Option<String>,
    indexed: i64,
    epoch: String,
    count_at_start: i64,
    // The schema the bounded count runs under: its triggers make the count
    // exact while the counter and epoch stay unchanged.
    schema: i64,
    // A row-set witness mismatch recorded before this walk began. Only a
    // complete walk that started after it may clear that error.
    witness_error: bool,
    // When the walk began, for the coarse-clock re-read in catch-up.
    at: f64,
    // A source or enumeration error recorded before this walk began. Like
    // a witness mismatch, only a complete walk that started after it may
    // clear it; an incomplete walk keeps it visible (zerus-kj3mb.2).
    walk_errors: bool,
    attempts: u32,
    catchup: Option<CatchUp>,
    // Repair invalidated projections by parsing originals; ordinary background
    // discovery can reuse only an unchanged, old original stamp.
    reparse: bool,
}
/// zerus-kj3mb: a listing after a walk that the directory or row set changed
/// under. It re-reads only unknown, changed or recently modified originals,
/// and seals at its own starting stamp only if nothing changed while it
/// listed, the source's token shows an exact counter, and every row maps to
/// a listed original or a recorded gap, both from the listing's own view
/// (zerus-kj3mb.1). Appends therefore cost a short, cheap
/// listing instead of another full walk; a listing that sees a change is
/// retried a bounded number of times, then the source stays unknown.
struct CatchUp {
    entries: ReadDir,
    started: String,
    epoch: String,
    schema: i64,
    // Listed originals whose row ends this listing without a gap stamp.
    matched: i64,
}
// A test seam: the next catch-up entry reads as an enumeration failure.
#[cfg(test)]
thread_local! {
    static FAIL_CATCHUP_ENTRY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static COUNT_ONLY_SLICE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
fn slice_live(deadline: Instant) -> bool {
    #[cfg(test)]
    if COUNT_ONLY_SLICE.with(std::cell::Cell::get) {
        return true;
    }
    Instant::now() < deadline
}
/// One source's outcome: stamp and completeness, the walk's bookkeeping
/// errors, a witness error this complete walk may clear, and the time.
fn publish(catalog: &Catalog, walk: &Walk, stamp: &str, complete: bool) -> Result<()> {
    sql(catalog.db.execute(
        "UPDATE receipt_sources SET stamp=?1,complete=?2 WHERE source=?3",
        params![stamp, complete, walk.source.key()],
    ))?;
    if complete && walk.walk_errors {
        sql(catalog.db.execute(
            "DELETE FROM receipt_errors WHERE source=? AND name IN('@source','@enumeration')",
            [walk.source.key()],
        ))?;
    }
    if complete && walk.witness_error {
        sql(catalog.db.execute(
            "DELETE FROM receipt_errors WHERE source=? AND name='@witness'",
            [walk.source.key()],
        ))?;
    }
    sql(catalog.db.execute(
        "INSERT INTO receipt_meta VALUES('verified_at',?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        [now().to_string()],
    ))?;
    Ok(())
}
/// Start or restart a catch-up listing. False once the attempts are spent or
/// the directory cannot be listed; the source then stays unknown.
fn begin_catchup(catalog: &Catalog, walk: &mut Walk) -> Result<bool> {
    walk.catchup = None;
    if walk.attempts >= CATCHUP_ATTEMPTS {
        return Ok(false);
    }
    let directory = catalog.state.join(walk.source.directory());
    let Some(started) = stamp(&directory).ok().filter(|stamp| stamp != "absent") else {
        return Ok(false);
    };
    let Ok(entries) = fs::read_dir(&directory) else {
        return Ok(false);
    };
    let (epoch, _, schema) = source_witness(catalog, walk.source)?;
    sql(catalog.db.execute("DELETE FROM receipt_walk_seen", []))?;
    walk.attempts += 1;
    walk.catchup = Some(CatchUp {
        entries,
        started,
        epoch,
        schema,
        matched: 0,
    });
    Ok(true)
}
fn source_witness(catalog: &Catalog, source: Source) -> Result<(String, i64, i64)> {
    sql(catalog.db.query_row(
        "SELECT (SELECT value FROM receipt_meta WHERE key='epoch'),indexed,
                (SELECT schema_version FROM pragma_schema_version)
           FROM receipt_sources WHERE source=?",
        [source.key()],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    ))
}
pub(super) struct Migration {
    catalog: Catalog,
    sources: Vec<Source>,
    force: bool,
    next_source: usize,
    walk: Option<Walk>,
    // Catch-up entries per unit of the step budget (LIGHT; tests lower it).
    light: usize,
    background: bool,
    incremental: bool,
    reuse_since: Option<f64>,
    _priority: Option<Guard>,
}
impl Migration {
    #[cfg(test)]
    pub(super) fn new(state: &Path) -> Result<Self> {
        // Restart reconciles originals even when cached directory metadata
        // claims completion. A lost locator is not a change to its directory.
        Self::with_sources(state, Source::ALL.to_vec(), true)
    }
    pub(super) fn questions(state: &Path) -> Result<Self> {
        let priority = priority(state, false)?;
        let mut migration = Self::with_sources(state, vec![Source::Question], true)?;
        migration._priority = priority;
        migration.reuse_since = admission::question_reconciled(state);
        migration.incremental = migration.reuse_since.is_some();
        Ok(migration)
    }
    fn with_sources(state: &Path, sources: Vec<Source>, force: bool) -> Result<Self> {
        let catalog = Catalog::open(state, true)?;
        // Disk-backed SQLite scratch, scoped to this worker connection. A
        // restart begins a new walk; no in-memory set grows with history.
        sql(catalog.db.execute_batch(
            "PRAGMA temp_store=FILE; CREATE TEMP TABLE receipt_walk_seen(request TEXT PRIMARY KEY);",
        ))?;
        Ok(Self {
            catalog,
            sources,
            force,
            next_source: 0,
            walk: None,
            light: LIGHT,
            background: false,
            incremental: false,
            reuse_since: None,
            _priority: None,
        })
    }
    fn background(state: &Path) -> Result<Self> {
        let mut migration = {
            let _publication = advisory_guard(state)?;
            Self::with_sources(state, Source::ALL.to_vec(), false)?
        };
        migration.background = true;
        migration.incremental = true;
        // Bound the bulk writer cache at 16 MiB. The default 2 MiB cache
        // churns the many receipt indexes at large histories; FULL durability
        // and the canonical original publication remain unchanged.
        sql(migration
            .catalog
            .db
            .execute_batch("PRAGMA cache_size=-16384"))?;
        // Capture age before refreshing the row-set tokens. A periodic census
        // compares file stamps, rather than parsing every unchanged original.
        migration.force = migration.catalog.verification_due();
        if !migration.catalog.witness_current() {
            migration.catalog.witness_cooperative()?;
        }
        progress::restore(&mut migration)?;
        Ok(migration)
    }
    fn unchanged(catalog: &Catalog, source: Source, path: &Path, at: f64) -> bool {
        #[cfg(not(unix))]
        {
            let _ = (catalog, source, path, at);
            false
        }
        #[cfg(unix)]
        Self::unchanged_native(catalog, source, path, at)
    }
    #[cfg(unix)]
    fn unchanged_native(catalog: &Catalog, source: Source, path: &Path, at: f64) -> bool {
        let Some(id) = path.file_stem().and_then(|id| id.to_str()) else {
            return false;
        };
        file_state(path).is_some_and(|(stamp, modified)| {
            modified < at - COARSE_CLOCK
                && catalog
                    .cached_row(source, id)
                    .ok()
                    .flatten()
                    .is_some_and(|row| row.stamp == stamp)
        })
    }
    /// A bounded slice. Holding ReadDir across slices avoids rescanning a
    /// prefix on every batch; committed locators survive process interruption.
    pub(super) fn step(&mut self) -> Result<bool> {
        let transaction = match rusqlite::Transaction::new_unchecked(
            &self.catalog.db,
            rusqlite::TransactionBehavior::Immediate,
        ) {
            Ok(transaction) => transaction,
            // No iterator/cursor has advanced yet. Keep the physical worker and
            // its retained walk; foreground checks keep their one bounded wait.
            Err(error) if self.background && busy(&error) => return Ok(false),
            Err(error) => return sql(Err(error)),
        };
        let deadline = Instant::now() + SLICE;
        let mut examined = 0;
        let mut light = 0;
        while examined < BATCH && slice_live(deadline) {
            if self.walk.is_none() {
                let Some(source) = self.sources.get(self.next_source).copied() else {
                    if self.background {
                        progress::save(self)?;
                    }
                    sql(transaction.commit())?;
                    return Ok(true);
                };
                self.next_source += 1;
                let directory = self.catalog.state.join(source.directory());
                let started = match stamp(&directory) {
                    Ok(stamp) => stamp,
                    Err(_) => {
                        self.catalog
                            .error(source, "@source", "source_unavailable")?;
                        sql(self.catalog.db.execute(
                            "UPDATE receipt_sources SET complete=0 WHERE source=?",
                            [source.key()],
                        ))?;
                        continue;
                    }
                };
                let prior: Option<(String, bool)> = sql(self
                    .catalog
                    .db
                    .query_row(
                        "SELECT stamp,complete FROM receipt_sources WHERE source=?",
                        [source.key()],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional())?;
                let errors: i64 = sql(self.catalog.db.query_row(
                    "SELECT errors FROM receipt_sources WHERE source=?",
                    [source.key()],
                    |row| row.get(0),
                ))?;
                if !self.force
                    && errors == 0
                    && self.catalog.source_witness_current(source.key())
                    && prior
                        .as_ref()
                        .is_some_and(|(stamp, complete)| *complete && *stamp == started)
                {
                    continue;
                }

                let covered = prior
                    .as_ref()
                    .is_some_and(|(stamp, complete)| *complete && *stamp == started)
                    && self.catalog.source_witness_current(source.key());
                if !covered {
                    sql(self.catalog.db.execute(
                        "UPDATE receipt_sources SET complete=0 WHERE source=?",
                        [source.key()],
                    ))?;
                }
                sql(self.catalog.db.execute("DELETE FROM receipt_walk_seen", []))?;
                let entries = if started == "absent" {
                    None
                } else {
                    Some(fs::read_dir(&directory).map_err(|_| "Receipt source is unavailable")?)
                };
                let (epoch, count_at_start, schema) = source_witness(&self.catalog, source)?;
                let witness_error: bool = sql(self.catalog.db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM receipt_errors WHERE source=? AND name='@witness')",
                    [source.key()],
                    |row| row.get(0),
                ))?;
                let walk_errors: bool = sql(self.catalog.db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM receipt_errors WHERE source=? AND name IN('@source','@enumeration'))",
                    [source.key()],
                    |row| row.get(0),
                ))?;
                self.walk = Some(Walk {
                    source,
                    entries,
                    started,
                    covered,
                    after: None,
                    indexed: 0,
                    epoch,
                    count_at_start,
                    schema,
                    witness_error,
                    at: self.reuse_since.unwrap_or_else(now),
                    walk_errors,
                    attempts: 0,
                    catchup: None,
                    reparse: !self.incremental || errors > 0,
                });
            }
            let walk = self.walk.as_mut().unwrap();
            if let Some(catchup) = walk.catchup.as_mut() {
                let next = catchup.entries.next();
                #[cfg(test)]
                let next = if FAIL_CATCHUP_ENTRY.with(|fail| fail.replace(false)) {
                    Some(Err(std::io::Error::other("injected enumeration failure")))
                } else {
                    next
                };
                match next {
                    Some(Ok(entry)) => {
                        light += 1;
                        if light % self.light == 0 {
                            examined += 1;
                        }
                        let filename = entry.file_name();
                        let Some(filename) =
                            filename.to_str().filter(|name| name.ends_with(".json"))
                        else {
                            continue;
                        };
                        let id = filename.strip_suffix(".json").unwrap();
                        // A name listed twice counts once.
                        if sql(self
                            .catalog
                            .db
                            .execute("INSERT OR IGNORE INTO receipt_walk_seen VALUES(?)", [id]))?
                            == 0
                        {
                            continue;
                        }
                        let path = entry.path();
                        let cached: Option<String> = sql(self
                            .catalog
                            .db
                            .query_row(
                                "SELECT stamp FROM receipt_rows WHERE source=? AND request=?",
                                params![walk.source.key(), id],
                                |row| row.get(0),
                            )
                            .optional())?;
                        let unchanged = file_state(&path).is_some_and(|(stamp, modified)| {
                            modified < walk.at - COARSE_CLOCK && cached.as_deref() == Some(&stamp)
                        });
                        // A row counts as matched only without a gap stamp:
                        // gap-stamped rows are counted once, as gaps, below.
                        let indexed = if unchanged {
                            true
                        } else {
                            examined += 1;
                            match read_indexable_original(&path, walk.source) {
                                Ok(value) => {
                                    if self.catalog.remember(walk.source, &path, &value).is_err() {
                                        self.catalog.error(walk.source, filename, "corrupt")?;
                                    }
                                }
                                Err(reason) => self.catalog.error(walk.source, filename, reason)?,
                            }
                            sql(self.catalog.db.query_row(
                                "SELECT EXISTS(SELECT 1 FROM receipt_rows WHERE source=? AND request=?
                                   AND substr(stamp,1,4)<>'gap:')",
                                params![walk.source.key(), id],
                                |row| row.get(0),
                            ))?
                        };
                        if indexed {
                            catchup.matched += 1;
                        }
                    }
                    Some(Err(_)) => {
                        examined += 1;
                        self.catalog.error(
                            walk.source,
                            "@enumeration",
                            "enumeration_incomplete",
                        )?;
                        walk.catchup = None;
                        publish(&self.catalog, walk, &walk.started.clone(), false)?;
                        self.walk = None;
                    }
                    None => {
                        let current = stamp(&self.catalog.state.join(walk.source.directory()));
                        let (epoch, count, schema) = source_witness(&self.catalog, walk.source)?;
                        let quiet = current
                            .as_ref()
                            .is_ok_and(|stamp| *stamp == catchup.started)
                            && epoch == catchup.epoch
                            && schema == catchup.schema;
                        // Rows recorded as explicit gaps, counted now: a gap
                        // restored since the row pass is matched above, and
                        // a listed original that vanished is in neither.
                        let gaps: i64 = sql(self.catalog.db.query_row(
                            "SELECT COUNT(*) FROM receipt_rows INDEXED BY receipt_gap
                               WHERE source=? AND substr(stamp,1,4)='gap:'",
                            [walk.source.key()],
                            |row| row.get(0),
                        ))?;
                        let sealed = quiet
                            && count == catchup.matched + gaps
                            && self.catalog.source_witness_current(walk.source.key());
                        if sealed {
                            let started = catchup.started.clone();
                            walk.catchup = None;
                            publish(&self.catalog, walk, &started, true)?;
                            self.walk = None;
                        } else if !begin_catchup(&self.catalog, walk)? {
                            publish(&self.catalog, walk, &walk.started.clone(), false)?;
                            self.walk = None;
                        }
                    }
                }
                continue;
            }
            if let Some(entries) = walk.entries.as_mut() {
                match entries.next() {
                    Some(Ok(entry)) => {
                        if self.incremental {
                            light += 1;
                            if light % self.light == 0 {
                                examined += 1;
                            }
                        } else {
                            examined += 1;
                        }
                        let filename = entry.file_name();
                        let Some(filename) =
                            filename.to_str().filter(|name| name.ends_with(".json"))
                        else {
                            continue;
                        };
                        let id = filename.strip_suffix(".json").unwrap();
                        let known: bool = sql(self.catalog.db.query_row(
                        "SELECT EXISTS(SELECT 1 FROM receipt_rows WHERE source=? AND request=?)",
                        params![walk.source.key(), id],
                        |row| row.get(0),
                    ))?;
                        if !known && walk.covered {
                            // The unchanged directory was previously covered, but
                            // its row vanished without notification. Reject old
                            // snapshot cursors and withhold completeness until the
                            // repair commits, then restore the original.
                            sql(self.catalog.db.execute(
                                "UPDATE receipt_meta SET value=? WHERE key='epoch'",
                                [uuid::Uuid::new_v4().to_string()],
                            ))?;
                            sql(self.catalog.db.execute(
                                "UPDATE receipt_sources SET complete=0 WHERE source=?",
                                [walk.source.key()],
                            ))?;
                        }
                        let unchanged = !walk.reparse
                            && Self::unchanged(&self.catalog, walk.source, &entry.path(), walk.at);
                        if !unchanged {
                            if self.incremental {
                                examined += 1;
                            }
                            let loaded = read_indexable_original(&entry.path(), walk.source);
                            match loaded {
                                Ok(value) => {
                                    if self
                                        .catalog
                                        .remember(walk.source, &entry.path(), &value)
                                        .is_err()
                                    {
                                        self.catalog.error(walk.source, filename, "corrupt")?;
                                    }
                                }
                                Err(reason) => self.catalog.error(walk.source, filename, reason)?,
                            }
                        }
                        sql(self
                            .catalog
                            .db
                            .execute("INSERT OR IGNORE INTO receipt_walk_seen VALUES(?)", [id]))?;
                    }
                    Some(Err(_)) => {
                        examined += 1;
                        self.catalog.error(
                            walk.source,
                            "@enumeration",
                            "enumeration_incomplete",
                        )?;
                        self.walk = None;
                    }
                    None => {
                        walk.entries = None;
                        // Discovery may repair a lost row and rotate the epoch.
                        // The retained-row count starts only after that repair.
                        (walk.epoch, walk.count_at_start, walk.schema) =
                            source_witness(&self.catalog, walk.source)?;
                    }
                }
                continue;
            }
            // The directory walk alone cannot find an original that vanished.
            // Page the existing binding index as well, using its (source,
            // request) unique index. Every checked row shares this step's
            // count/time budget. Present paths were already validated above.
            let row: Option<(String, bool)> = sql(self.catalog.db.query_row(
                "SELECT request,EXISTS(SELECT 1 FROM receipt_walk_seen WHERE request=receipt_rows.request)
                   FROM receipt_rows WHERE source=?1 AND request>?2
                   ORDER BY request LIMIT 1",
                params![walk.source.key(), walk.after.as_deref().unwrap_or("")],
                |row| Ok((row.get(0)?, row.get(1)?)),
            ).optional())?;
            if let Some((id, seen)) = row {
                if self.incremental {
                    light += 1;
                    if light % self.light == 0 {
                        examined += 1;
                    }
                } else {
                    examined += 1;
                }
                walk.indexed += 1;
                walk.after = Some(id.clone());
                if seen {
                    continue;
                }
                if id.is_empty() || !bounded_identity(&id, 128) || id.contains(['/', '\\']) {
                    return Err("Receipt index is unavailable".into());
                }
                let filename = format!("{id}.json");
                let path = self
                    .catalog
                    .state
                    .join(walk.source.directory())
                    .join(&filename);
                if !walk.reparse && Self::unchanged(&self.catalog, walk.source, &path, walk.at) {
                    continue;
                }
                if self.incremental {
                    examined += 1;
                }
                match read_indexable_original(&path, walk.source) {
                    Ok(value) => {
                        if self.catalog.remember(walk.source, &path, &value).is_err() {
                            self.catalog.error(walk.source, &filename, "corrupt")?;
                        }
                    }
                    Err(reason) => {
                        // Keep the original binding and locator. Its absence
                        // is a durable explicit gap, never an absent send or
                        // permission to replay. Publish a change so history
                        // consumers revisit an already imported original too.
                        self.catalog.error(walk.source, &filename, reason)?;
                        let stamp = format!("gap:{reason}");
                        let previous: String = sql(self.catalog.db.query_row(
                            "SELECT stamp FROM receipt_rows WHERE source=? AND request=?",
                            params![walk.source.key(), id],
                            |row| row.get(0),
                        ))?;
                        if previous != stamp {
                            let change = self.catalog.bump()?;
                            sql(self.catalog.db.execute(
                                "UPDATE receipt_rows SET stamp=?,change=? WHERE source=? AND request=?",
                                params![stamp, change, walk.source.key(), id],
                            ))?;
                        }
                    }
                }
                continue;
            }
            let source = walk.source;
            let current = stamp(&self.catalog.state.join(source.directory()));
            let (epoch, count, schema) = source_witness(&self.catalog, source)?;
            // The count publication carries the exact row-set witness in this
            // transaction (zerus-z5uax). The walk counted every row in bounded
            // slices; with the counter, epoch and schema unchanged since that
            // count began (no insert, delete, rebind or trigger change), it is
            // the exact COUNT(*). The trigger counter must equal it, or the
            // mismatch is recorded and nothing is sealed. The counter is never
            // overwritten by the walk's count. A changed guard is unknown.
            let guarded =
                epoch == walk.epoch && count == walk.count_at_start && schema == walk.schema;
            let witnessed = guarded && self.catalog.witness_publish(source, count, walk.indexed)?;
            // Count each retained binding in the already budgeted indexed
            // pass, including missing originals and previously seen paths.
            // A backdated arrival or a changed row set can pass the cursor:
            // a changed trigger count or a walk count that disagrees with
            // the witnessed rows leaves the source incomplete. An insert can
            // also repair an existing file without changing its directory
            // stamp or epoch. The trigger witness catches that race.
            let complete = witnessed && current.as_ref().is_ok_and(|stamp| *stamp == walk.started);
            publish(&self.catalog, walk, &walk.started.clone(), complete)?;
            // A directory or row set that changed under the walk gets a short
            // catch-up listing (zerus-kj3mb). A recorded mismatch never does:
            // that walk must not seal (zerus-z5uax).
            let mismatch = guarded && !witnessed;
            if complete || mismatch || !begin_catchup(&self.catalog, walk)? {
                self.walk = None;
            }
        }
        if self.background {
            progress::save(self)?;
        }
        sql(transaction.commit())?;
        Ok(false)
    }
}
/// Bounded discovery for the canonical history indexer. The detached worker
/// stays the long-running owner; this only keeps a synchronous indexer from
/// waiting on worker scheduling, one short budget at a time.
pub(super) fn advance(state: &Path, budget: Duration) -> Result<bool> {
    advance_with(state, budget, cfg!(windows), request)
}

fn advance_with(
    state: &Path,
    budget: Duration,
    handoff_discovery: bool,
    wake_worker: impl FnOnce(&Path),
) -> Result<bool> {
    let deadline = Instant::now() + budget;
    let Some(guard) = try_guard(&state.join("receipt-index-worker.lock"))? else {
        return Ok(false);
    };
    if priority(state, true)?.is_none() {
        return Ok(false);
    }
    let mut migration = match Migration::background(state) {
        Err(error) if error == FOREGROUND => return Ok(false),
        result => result?,
    };
    // Reopening ReadDir starts at the beginning. Where an original's stamp
    // cannot justify prefix reuse, let one worker keep the real iterator.
    // An already verified row-count cursor can still resume inline.
    let reopened_discovery = migration
        .walk
        .as_ref()
        .is_some_and(|walk| walk.entries.is_some());
    let complete = if handoff_discovery && reopened_discovery {
        false
    } else {
        loop {
            let Some(_publication) = priority(state, true)? else {
                break false;
            };
            if migration.step()? {
                break true;
            }
            if Instant::now() >= deadline {
                break false;
            }
        }
    };
    if handoff_discovery && !complete {
        drop(migration);
        drop(guard);
        wake_worker(state);
    }
    Ok(complete)
}

pub(super) fn worker(state: &Path) -> Result<i32> {
    let result = run_worker(state);
    if result.is_err() {
        // A genuinely unavailable cache stays unknown. Do not turn a durable
        // error into a five-second process storm; this is only a scheduling hint.
        let _ = atomic(
            &state.join("receipt-index-attempt.json"),
            &json!({"at":now(), "retry_after":now()+60.0}).to_string(),
        );
    }
    result
}
// Question receipts can become invalid after the single worker has already
// started a long terminal walk. A second start then loses the worker lease.
// Alternate bounded slices on an independent connection so the main walk's
// temporary census and persisted checkpoint survive. Both use the same
// publication lock, and neither can certify the other's evidence.
struct QuestionRepair {
    next: Instant,
    walk: Option<Migration>,
    yield_to_main: bool,
}

impl QuestionRepair {
    fn new() -> Self {
        Self { next: Instant::now(), walk: None, yield_to_main: false }
    }

    fn start(main: &Migration) -> Result<Option<Migration>> {
        let state = &main.catalog.state;
        let (complete, previous): (bool, String) = sql(main.catalog.db.query_row(
            "SELECT complete, stamp FROM receipt_sources WHERE source='question'",
            [], |row| Ok((row.get(0)?, row.get(1)?)),
        ))?;
        if complete && stamp(&state.join(Source::Question.directory()))? == previous
            && main.catalog.source_witness_current(Source::Question.key())
        {
            return Ok(None);
        }
        Migration::with_sources(state, vec![Source::Question], true).map(Some)
    }

    // Called only under the worker's publication lock. A failed secondary
    // walk must not stall the other sources or clear a gap.
    fn take_slice(&mut self, main: &Migration) -> bool {
        if std::mem::take(&mut self.yield_to_main) {
            return false;
        }
        if self.walk.is_none() {
            if Instant::now() < self.next
                || !main.walk.as_ref().is_some_and(|walk| walk.source != Source::Question)
            {
                return false;
            }
            self.next = Instant::now() + Duration::from_secs(5);
            match Self::start(main) {
                Ok(Some(walk)) => self.walk = Some(walk),
                Ok(None) => return false,
                Err(_) => {
                    self.next = Instant::now() + Duration::from_secs(60);
                    return false;
                }
            }
        }
        if let Some(walk) = &mut self.walk {
            match walk.step() {
                Ok(false) => self.yield_to_main = true,
                result => {
                    self.walk = None;
                    self.next = Instant::now() + Duration::from_secs(if result.is_ok() { 5 } else { 60 });
                }
            }
        }
        true
    }
}

fn run_worker(state: &Path) -> Result<i32> {
    let Some(_guard) = try_guard(&state.join("receipt-index-worker.lock"))? else {
        return Ok(0);
    };
    let until = Instant::now() + Duration::from_secs(30);
    let mut migration = loop {
        if priority(state, true)?.is_none() {
            std::thread::sleep(Duration::from_millis(10));
            continue;
        }
        match Migration::background(state) {
            Ok(migration) => break migration,
            Err(error)
                if error == FOREGROUND
                    || error.contains("SQLite DatabaseBusy") && Instant::now() < until =>
            {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) => return Err(error),
        }
    };
    let mut questions = QuestionRepair::new();
    loop {
        // Foreground authority checks announce themselves before opening SQLite.
        // Every participating writer takes file custody before SQLite. The
        // answer takes shared custody before any of its SQLite transactions.
        let done = {
            let publication = priority(state, true)?;
            if publication.is_some() && !questions.take_slice(&migration) {
                migration.step()? && questions.walk.is_none()
            } else {
                false
            }
        };
        if done {
            return Ok(0);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(test)]
mod tests;
