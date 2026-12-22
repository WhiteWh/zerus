use super::*;
use super::accounting::{CensusReason, CloneReason, Started};
mod decode;
use anyhow::Context;
use std::{collections::{BTreeMap, BTreeSet}, fs, io::Read, sync::Arc};

const STEP_BYTES: usize = 16 << 20;
const STEP_ENTRIES: usize = 256;
const STEP_ROWS: usize = 128;
const MEMBERSHIP_ENTRIES: usize = 64 << 10;
const READ_MEMBERSHIP_BUDGET: Duration = Duration::from_millis(250);
const WORKER_MEMBERSHIP_BUDGET: Duration = Duration::from_secs(5);
pub(super) const CONTROL_DIRS: [&str; 3] = ["renames", "name_routes", "labels"];
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
type PointCommitHook = Box<dyn FnOnce() -> anyhow::Result<()> + Send>;

// Exact file observations from this publisher's active proof interval.
// The frontier limits the interval to 32 revisions and 512 KiB, even
// when one prompt burst arrives in multiple native drains.
#[cfg(any(target_os = "linux", target_os = "macos"))]
struct LiveProof {
    cut: coverage::Cut,
    rows: BTreeMap<String, (i64, String, String)>,
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[derive(Clone, Copy, PartialEq, Eq)]
enum PointPass {
    Initial,
    Redrain,
    #[cfg(target_os = "macos")]
    Restage,
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
struct Prepared {
    batch: changes::Batch,
    pass: PointPass,
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
enum PointResult {
    Published,
    Unchanged,
    Rejected(CloneReason),
    #[cfg(target_os = "macos")]
    Interrupted(CloneReason),
}

// On Darwin an unrelated cache write can change the root timestamp
// immediately before a hook tries to reserve its binding. Checking all
// the files while holding its gate can exhaust the hook's entire retry
// budget. Carry just the result of one pinned check to the next slice.
#[cfg(target_os = "macos")]
enum MembershipCheck {
    Unverified,
    Verified { cut: coverage::Cut, recorded: String, observed: String },
}

#[cfg(target_os = "macos")]
impl MembershipCheck {
    fn read(root: &Path, cut: &coverage::Cut, recorded: &str, observed: &str) -> anyhow::Result<Self> {
        let reader = Store::read_watch_index(root, Some(cut.database))?;
        if reader.active_cut()?.as_ref() != Some(cut) || !reader.covers(cut)
            || !recorded_membership_matches(&reader, recorded, observed, false, false, WORKER_MEMBERSHIP_BUDGET)?
        {
            return Ok(Self::Unverified);
        }
        Ok(Self::Verified {
            cut: cut.clone(), recorded: recorded.to_owned(), observed: observed.to_owned(),
        })
    }

    fn matches(&self, active: Option<&coverage::Cut>, before: &str, now: &str) -> bool {
        matches!(self, Self::Verified { cut, recorded, observed }
            if active == Some(cut) && recorded == before && observed == now)
    }
}

pub(in crate::state) struct Background {
    root: PathBuf,
    storage: store::Index,
    index: Option<(String, (u64, u64))>,
    iterator: Option<(i64, i64, fs::ReadDir)>,
    changes: Option<changes::Changes>,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    prepared: Option<Prepared>,
    #[cfg(target_os = "macos")]
    membership: Option<MembershipCheck>,
    covered_cut: Option<coverage::Cut>,
    next_census: CensusReason,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    live_proof: Option<LiveProof>,
    deferred_rename: Option<DeferredRename>,
    decoders: decode::Pool,
    #[cfg(unix)]
    census_pager: Option<store::CensusPager>,
    // Keep SQLite from checkpointing and recreating the WAL on every
    // short census slice. This connection holds neither a snapshot nor
    // the publisher gate. All work still uses a freshly verified Store.
    census_reader: Option<Store>,
    #[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
    pub(super) before_point_commit: Option<PointCommitHook>,
    #[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
    pub(super) next_point_budget: Option<Duration>,
    #[cfg(all(test, target_os = "linux"))]
    pub(super) after_idle_drain: Option<PointCommitHook>,
    #[cfg(all(test, target_os = "linux"))]
    pub(super) during_idle_settle: Option<PointCommitHook>,
    #[cfg(all(test, target_os = "macos"))]
    pub(super) before_membership: Option<PointCommitHook>,
}
#[derive(Default, Debug)]
pub(in crate::state) struct Stats {
    pub entries: usize,
    pub bytes: usize,
    pub rows: usize,
    pub cloned_rows: usize,
    pub(super) started: Option<Started>,
    pub(super) published_cut: Option<coverage::Cut>,
    pub seed_bytes: usize,
    pub wal_busy: bool,
    pub continuing: bool,
    pub done: bool,
    pub complete: bool,
}
struct Scan {
    // Sampled in the same immediate transaction as project(). No other
    // writer can reserve an intent until this slice has released the gate.
    has_intents: bool,
    generation: i64,
    phase: i64,
    folder: i64,
    after: String,
    dirs: String,
    writes: i64,
    gap: String,
    problems: i64,
    base: i64,
}
fn scan(db: &Connection) -> anyhow::Result<Option<Scan>> {
    Ok(db.query_row("SELECT generation,phase,folder,after_key,dirs,writes,gap,problems,base,
        EXISTS(SELECT 1 FROM intents) FROM scan WHERE id=1",[],|r|Ok(Scan{
        generation:r.get(0)?,phase:r.get(1)?,folder:r.get(2)?,after:r.get(3)?,dirs:r.get(4)?,writes:r.get(5)?,gap:r.get(6)?,problems:r.get(7)?,base:r.get(8)?,
        has_intents: r.get(9)?,
    })).optional()?)
}
// Directory identities and metadata surround each bounded census.
pub(super) fn directories(store: &Store) -> anyhow::Result<String> {
    let stamps = directory_stamps(&store.root, store.index == store::Index::Certified)?;
    store.verify()?;
    Ok(stamps)
}

/// A certified generation has a recorded roster in `sources`, including rows
/// hidden from `snapshots`. A timestamp change can come from publishing to an
/// existing name. In that case confirm the roster of the affected namespaces.
pub(super) fn directories_match(store: &Store, recorded: &str) -> anyhow::Result<bool> {
    let current = directories(store)?;
    recorded_membership_matches(store, recorded, &current, false, false, READ_MEMBERSHIP_BUDGET)
}

/// A new body proves the same roster before opening rows. Visible sources
/// get their version or canonical identity proof when the pinned rows are read.
pub(super) fn directories_match_for_new_cut(store: &Store, recorded: &str) -> anyhow::Result<bool> {
    let current = directories(store)?;
    recorded_membership_matches(store, recorded, &current, false, true, READ_MEMBERSHIP_BUDGET)
}

fn recorded_membership_matches(
    store: &Store,
    recorded: &str,
    current: &str,
    ignore_rename: bool,
    defer_snapshot_versions: bool,
    budget: Duration,
) -> anyhow::Result<bool> {
    if current == recorded || (!ignore_rename && store.index != store::Index::Certified) {
        return Ok(current == recorded);
    }
    let before: Vec<Value> = serde_json::from_str(recorded)?;
    let after: Vec<Value> = serde_json::from_str(current)?;
    let folders = storage::BINDING_DIRS.len();
    let count = folders + CONTROL_DIRS.len();
    let controls = folders + usize::from(ignore_rename);
    if before.len() != count || after.len() != count || before[controls..] != after[controls..] {
        return Ok(false);
    }
    if before[..folders] == after[..folders] {
        return Ok(true);
    }
    if store.index != store::Index::Certified {
        return Ok(false);
    }
    let until = Instant::now() + budget;
    let until = storage::listing_scope::deadline().map_or(until, |deadline| until.min(deadline));
    let mut affected = BTreeMap::new();
    let mut names = BTreeSet::new();
    let mut entries = 0;
    for (folder, (old, new)) in storage::BINDING_DIRS.into_iter().zip(before.iter().zip(&after)) {
        if old == new {
            continue;
        }
        let Some((old, new)) = old.as_array().zip(new.as_array()) else {
            return Ok(false);
        };
        if old.len() != 6 || new.len() != 6 || old[..2] != new[..2] {
            return Ok(false);
        }
        // Pin each changed namespace for this census only. Walking from the
        // filesystem root twice per row can exhaust the resident worker's
        // budget even when all 20,000 bindings are unchanged.
        let parent = checked(Directory::open_listing(&store.root.path.join(folder)))?;
        let (device, inode) = checked(parent.object())?;
        if new[0].as_u64() != Some(device) || new[1].as_u64() != Some(inode) {
            return Ok(false);
        }
        let directory = match fs::read_dir(&parent.path) {
            Ok(directory) => directory,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error.into()),
        };
        affected.insert(folder, parent);
        for entry in directory {
            if entries == MEMBERSHIP_ENTRIES || Instant::now() >= until {
                return Ok(false);
            }
            entries += 1;
            let entry = entry?;
            if let Some(key) = Key::at(&store.root.path, &entry.path()) {
                if !entry.file_type()?.is_file() {
                    return Ok(false);
                }
                names.insert(key.0);
            }
        }
    }
    let mut statement = store.db.prepare_cached(
        "SELECT substr(s.source,1,257),s.tombstone,substr(s.stamp,1,1025),
                CASE WHEN ?2 THEN EXISTS(SELECT 1 FROM snapshots AS p WHERE p.source=s.source AND
                    p.generation=(SELECT generation FROM meta WHERE id=1)) ELSE 0 END
         FROM sources AS s ORDER BY s.source LIMIT ?1",
    )?;
    let mut rows = statement.query(params![(MEMBERSHIP_ENTRIES + 1) as i64, defer_snapshot_versions])?;
    let mut recorded_entries = 0;
    while let Some(row) = rows.next()? {
        if recorded_entries == MEMBERSHIP_ENTRIES || Instant::now() >= until {
            return Ok(false);
        }
        recorded_entries += 1;
        let source: String = row.get(0)?;
        if row.get::<_, bool>(1)? {
            continue;
        }
        let Some(parent) = Path::new(&source).parent().and_then(Path::to_str)
            .and_then(|folder| affected.get(folder)) else {
            continue;
        };
        if !names.remove(&source) {
            return Ok(false);
        }
        // A continuation and a worker refresh cannot defer any version.
        // A hidden row does not get a later check in any read.
        if row.get::<_, bool>(3)? {
            continue;
        }
        let stamp: Option<String> = row.get(2)?;
        let key = Key(source);
        key.validate()?;
        let name = Path::new(&key.0).file_name().unwrap().to_str().unwrap();
        let Some(file) = checked(parent.open_existing_optional(name))? else {
            return Ok(false);
        };
        if !stamp.as_deref().is_some_and(store::valid_version) || Some(store::version(&file)?) != stamp {
            return Ok(false);
        }
    }
    for parent in affected.values() {
        checked(parent.verify_listing())?;
    }
    Ok(names.is_empty() && directories(store)? == current && Instant::now() < until)
}

pub(super) fn directories_at(root: &Directory) -> anyhow::Result<String> {
    directory_stamps(root, false)
}

pub(super) fn rename_pending(root: &Path) -> anyhow::Result<bool> {
    match fs::read_dir(root.join("renames")) {
        Ok(mut entries) => Ok(entries.next().transpose()?.is_some()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

#[derive(PartialEq)]
pub(super) struct PendingRename {
    path: PathBuf,
    stamp: String,
    pub epoch: String,
    #[cfg(target_os = "linux")]
    object: (u64, u64),
}

fn sole_rename_entry(root: &Path) -> anyhow::Result<Option<fs::DirEntry>> {
    let mut entries = match fs::read_dir(root.join("renames")) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let Some(first) = entries.next().transpose()? else {
        return Ok(None);
    };
    if entries.next().transpose()?.is_some() {
        return Ok(None);
    }
    Ok(Some(first))
}

fn pending_rename(root: &Path) -> anyhow::Result<Option<PendingRename>> {
    let Some(first) = sole_rename_entry(root)? else {
        return Ok(None);
    };
    let name = first.file_name();
    let Some(stem) = name.to_str().and_then(|name| name.strip_suffix(".json")) else {
        return Ok(None);
    };
    if uuid::Uuid::parse_str(stem).ok().map(|id| id.to_string()) != Some(stem.into()) {
        return Ok(None);
    }
    let path = first.path();
    let file = crate::platform::no_follow(fs::OpenOptions::new().read(true)).open(&path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Ok(None);
    }
    let stamp = store::version(&file)?;
    let mut bytes = Vec::new();
    file.take(64 * 1024 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > 64 * 1024 {
        return Ok(None);
    }
    let Ok(transaction) = serde_json::from_slice::<Value>(&bytes) else {
        return Ok(None);
    };
    if transaction["version"] != 1
        || string(&transaction, "old").is_empty()
        || string(&transaction, "new").is_empty()
    {
        return Ok(None);
    }
    let Some(epoch) = transaction["listing_epoch"]
        .as_str()
        .filter(|epoch| !epoch.is_empty())
    else {
        return Ok(None);
    };
    Ok(Some(PendingRename {
        path,
        stamp,
        epoch: epoch.into(),
        #[cfg(target_os = "linux")]
        object: rename_object(&metadata),
    }))
}

pub(super) fn rename_writer_active(root: &Path) -> anyhow::Result<Option<PendingRename>> {
    let Some(original) = pending_rename(root)? else {
        return Ok(None);
    };
    let guard = checked(storage::lock_until(&root.join(".lock"), Instant::now()))?;
    if guard.is_some() {
        return Ok(None);
    }
    Ok(pending_rename(root)?.and_then(|current| {
        (current.path == original.path && current.stamp == original.stamp).then_some(original)
    }))
}

// IN_CREATE can precede both the journal bytes and the atomic persist. Only
// the resident worker may defer invalidation for that object. Readers still
// require a stable, published journal and a matching pinned cut.
enum DeferredRename {
    #[cfg(target_os = "linux")]
    Staging((u64, u64)),
    Published(PendingRename),
}

#[cfg(target_os = "linux")]
fn rename_object(metadata: &fs::Metadata) -> (u64, u64) {
    use std::os::unix::fs::MetadataExt;
    (metadata.dev(), metadata.ino())
}

#[cfg(target_os = "linux")]
fn staging_rename(root: &Path) -> anyhow::Result<Option<(u64, u64)>> {
    let Some(entry) = sole_rename_entry(root)? else {
        return Ok(None);
    };
    if !entry.file_name().as_encoded_bytes().starts_with(storage::ATOMIC_PREFIX.as_bytes()) {
        return Ok(None);
    }
    let metadata = match entry.metadata() {
        Ok(metadata) => metadata,
        // Persist may already have moved the file. Check the journal next.
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    if !metadata.is_file()
        || checked(storage::lock_until(&root.join(".lock"), Instant::now()))?.is_some()
    {
        return Ok(None);
    }
    Ok(Some(rename_object(&metadata)))
}

fn defer_rename(
    root: &Path,
    previous: Option<&DeferredRename>,
) -> anyhow::Result<Option<DeferredRename>> {
    #[cfg(target_os = "linux")]
    if !matches!(previous, Some(DeferredRename::Published(_))) {
        if let Some(object) = staging_rename(root)? {
            if matches!(previous, Some(DeferredRename::Staging(old)) if *old != object) {
                return Ok(None);
            }
            return Ok(Some(DeferredRename::Staging(object)));
        }
    }
    let Some(active) = rename_writer_active(root)? else {
        return Ok(None);
    };
    match previous {
        #[cfg(target_os = "linux")]
        Some(DeferredRename::Staging(object)) if *object != active.object => Ok(None),
        Some(DeferredRename::Published(old)) if *old != active => Ok(None),
        _ => Ok(Some(DeferredRename::Published(active))),
    }
}

pub(super) fn directories_match_without_rename(
    pinned: &str,
    store: &Store,
) -> anyhow::Result<bool> {
    // The caller has verified the active rename. Keep the same bounded roster
    // check for every binding namespace against its pinned read transaction.
    let current = directories(store)?;
    recorded_membership_matches(store, pinned, &current, true, false, READ_MEMBERSHIP_BUDGET)
}

fn directory_stamps(root: &Directory, include_change_time: bool) -> anyhow::Result<String> {
    let mut stamps = Vec::new();
    for folder in storage::BINDING_DIRS.into_iter().chain(CONTROL_DIRS) {
        let mut parent = checked(Directory::open(&root.path))?;
        let mut missing = false;
        for part in Path::new(folder).components() {
            let name = part
                .as_os_str()
                .to_str()
                .ok_or_else(|| anyhow::anyhow!("Invalid binding namespace"))?;
            match fs::symlink_metadata(parent.path.join(name)) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    missing = true;
                    break;
                }
                Err(e) => return Err(e.into()),
                Ok(m) => anyhow::ensure!(
                    m.is_dir() && !m.file_type().is_symlink(),
                    "Binding namespace is not a directory"
                ),
            }
            parent = checked(parent.child(name))?;
        }
        if missing {
            stamps.push(Value::Null)
        } else {
            let (id, m) = crate::platform::FileIdentity::at(&parent.path)?;
            checked(parent.verify())?;
            let mut stamp = vec![
                json!(id.device),
                json!(id.inode),
                json!(id.modified),
                json!(id.modified_nanos),
                json!(m.len()),
            ];
            if include_change_time {
                #[cfg(unix)]
                let changed = {
                    use std::os::unix::fs::MetadataExt;
                    (m.ctime(), m.ctime_nsec())
                };
                #[cfg(not(unix))]
                let changed = (0, 0);
                stamp.push(json!(changed));
            }
            stamps.push(Value::Array(stamp));
        }
    }
    checked(root.verify())?;
    Ok(serde_json::to_string(&stamps)?)
}
pub(super) fn gap_stamp(store: &Store) -> anyhow::Result<String> {
    let parent = checked(store.root.child("listing-metadata"))?;
    let stamp = |directory: &Directory| -> anyhow::Result<_> {
        Ok(checked(directory.read_private_optional("coverage-lost.json"))?
            .as_ref()
            .map(store::version)
            .transpose()?
            .unwrap_or_default())
    };
    let shared = stamp(&parent)?;
    match store.index {
        store::Index::Shared => Ok(shared),
        store::Index::Certified => {
            Ok(serde_json::to_string(&[shared, stamp(&store.index.directory(parent)?)?])?)
        }
    }
}
fn begin(store: &Store, base: i64) -> anyhow::Result<Scan> {
    let dirs = directories(store)?;
    let gap = gap_stamp(store)?;
    store
        .db
        .execute("UPDATE meta SET ready=0,serial=serial+1 WHERE id=1", [])?;
    let generation = if cfg!(any(target_os = "linux", target_os = "macos")) {
        "INSERT INTO generations(generation,complete,dirs,gap,epoch) SELECT serial,0,?1,?2,epoch FROM meta WHERE id=1"
    } else {
        "INSERT INTO generations(generation,complete,dirs,gap) SELECT serial,0,?1,?2 FROM meta WHERE id=1"
    };
    store.db.execute(generation, params![dirs, gap])?;
    store.db.execute(
        "INSERT INTO scan SELECT 1,serial,?3,0,'',?1,writes,?2,0,?4 FROM meta WHERE id=1",
        params![dirs, gap, if base == 0 { 0 } else { 6 }, base],
    )?;
    scan(&store.db)?.ok_or_else(|| anyhow::anyhow!("Missing display scan"))
}
fn save(store: &Store, s: &Scan) -> anyhow::Result<()> {
    store.db.execute(
        "UPDATE scan SET phase=?1,folder=?2,after_key=?3,problems=?4 WHERE id=1 AND generation=?5",
        params![s.phase, s.folder, s.after, s.problems, s.generation],
    )?;
    Ok(())
}
enum Observation {
    Pending(decode::ResultSlot),
    Known {
        seed: Option<String>,
        stamp: Option<String>,
        shadow: bool,
    },
    Later,
}
// A legacy alias needing canonical repair is unsupported display input, not a
// second current session. This point read is charged to the same raw-I/O budget.
fn current_route(
    store: &Store,
    key: &Key,
    name: &Value,
    shadow: bool,
    stats: &mut Stats,
) -> anyhow::Result<bool> {
    if key.0.contains("/") && !key.0.starts_with("bindings/") || shadow {
        return Ok(true);
    }
    let path = store.root.path.join("name_routes").join(format!(
        "{}.json",
        storage::label_key(name.as_str().unwrap_or_default())
    ));
    let mut file = match crate::platform::no_follow(fs::OpenOptions::new().read(true)).open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(true),
        Err(error) => return Err(error.into()),
    };
    let length = file.metadata()?.len();
    anyhow::ensure!(
        file.metadata()?.is_file() && length <= 32 << 10,
        "Legacy display route is unavailable"
    );
    if length as usize > STEP_BYTES - stats.bytes {
        return Ok(false);
    }
    let mut raw = Vec::new();
    let result = Read::by_ref(&mut file).take(length).read_to_end(&mut raw);
    stats.bytes += raw.len();
    result?;
    let route: Value = serde_json::from_slice(&raw)?;
    anyhow::ensure!(
        route["version"] == 1 && route["name"] == *name,
        "Legacy display route identity changed"
    );
    anyhow::bail!("Legacy alias requires canonical reconciliation before display");
}
fn cached_source(store: &Store, key: &Key, stamp: &str) -> anyhow::Result<Option<(String, Value)>> {
    let cached: Option<String> = store.db.prepare_cached(
        "SELECT CASE WHEN length(CAST(seed AS BLOB))<=262144 THEN seed ELSE NULL END
         FROM sources WHERE source=?1 AND stamp=?2 AND tombstone=0 AND issue IS NULL",
    )?.query_row(params![key.0, stamp], |r| r.get(0)).optional()?.flatten();
    Ok(cached.and_then(|seed| {
        model::display_decode(key, &seed).ok().map(|value| (seed, value))
    }))
}

// A canonical writer settles its own observed file stamp and projection in
// the shared database. Borrow only a validated current seed, never its
// membership, tombstones, intents or certificate. Pin at most one read
// transaction per repair slice. A busy or old cache costs a raw read.
#[derive(Default)]
struct WriterSeeds(std::cell::OnceCell<Option<Store>>);
impl WriterSeeds {
    fn get(&self, store: &Store, key: &Key, stamp: &str) -> Option<(String, Value)> {
        if store.index != store::Index::Certified {
            return None;
        }
        let reader = self.0.get_or_init(|| {
            let shared = Store::read(&store.root.path).ok()?;
            if shared.root.object().ok()? != store.root.object().ok()? {
                return None;
            }
            let usable: bool = shared.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM sources) AND NOT EXISTS(SELECT 1 FROM intents)",
                [], |row| row.get(0),
            ).ok()?;
            usable.then_some(shared)
        }).as_ref()?;
        let (seed, value) = cached_source(reader, key, stamp).ok()??;
        value.get("damaged").is_none().then_some((seed, value))
    }
}

// Only the ordered queue shares a directory, within one transaction and
// one page. Reads still verify its identity and reopen each leaf.
struct QueuePage<'a> {
    writers: &'a WriterSeeds,
    pool: &'a mut decode::Pool,
    parent: Option<Arc<Directory>>,
    has_sources: bool,
    parallel_small: bool,
}

#[cfg(all(test, unix))]
#[test]
fn queue_page_rechecks_each_leaf_and_rejects_a_replaced_parent() {
    let tmp = tempfile::tempdir().unwrap();
    let root = crate::platform::canonical(tmp.path()).unwrap();
    Directory::open(&root).unwrap().ensure_child("listing-metadata").unwrap()
        .replace_file("enabled", b"1\n").unwrap();
    let store = Store::open(&root).unwrap();
    let mut pool = decode::Pool::default();
    let writers = WriterSeeds::default();
    let mut page = QueuePage { writers: &writers, pool: &mut pool, parent: None, has_sources: false, parallel_small: false };
    let mut stats = Stats::default();
    let name = "codex/example/pinned";
    let leaf = format!("{}.json", storage::label_key(name));
    let folder = root.join("bindings");
    fs::create_dir(&folder).unwrap();
    let key = Key(format!("bindings/{leaf}"));
    let record = json!({"version":1,"name":name,"agent":"codex","phase":"idle"});
    let read = |key: &Key, page: &mut QueuePage<'_>, stats: &mut Stats| {
        observe(&store, key, stats, Some(page))
    };
    fs::write(root.join(&leaf), record.to_string()).unwrap();
    assert!(matches!(read(&Key(leaf.clone()), &mut page, &mut stats), Ok(Observation::Known { seed: Some(_), .. })));
    fs::write(folder.join(&leaf), record.to_string()).unwrap();
    assert!(matches!(read(&key, &mut page, &mut stats), Ok(Observation::Known { seed: Some(_), .. })));
    let parent = page.parent.clone().unwrap();
    assert_eq!(parent.path, folder);
    fs::remove_file(folder.join(&leaf)).unwrap();
    assert!(matches!(read(&key, &mut page, &mut stats), Ok(Observation::Known { stamp: None, .. })));
    assert!(Arc::ptr_eq(&parent, page.parent.as_ref().unwrap()));
    fs::rename(&folder, root.join("old")).unwrap();
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join(&leaf), record.to_string()).unwrap();
    assert!(read(&key, &mut page, &mut stats).is_err());
}

fn open_parent(store: &Store, folder: &Path) -> anyhow::Result<Option<Arc<Directory>>> {
    let mut parent = checked(Directory::open_listing(&store.root.path))?;
    for part in folder.components() {
        let name = part.as_os_str().to_str().unwrap();
        match fs::symlink_metadata(parent.path.join(name)) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                store.verify()?;
                return Ok(None);
            }
            Err(e) => return Err(e.into()),
            Ok(m) => anyhow::ensure!(
                m.is_dir() && !m.file_type().is_symlink(),
                "Unverified display source parent"
            ),
        }
        parent = checked(parent.child(name))?;
    }
    Ok(Some(Arc::new(parent)))
}

fn observe(
    store: &Store,
    key: &Key,
    stats: &mut Stats,
    census: Option<&mut QueuePage<'_>>,
) -> anyhow::Result<Observation> {
    observe_binding(store, key, stats, census, true)
}

fn observe_binding(
    store: &Store,
    key: &Key,
    stats: &mut Stats,
    mut census: Option<&mut QueuePage<'_>>,
    allow_cached: bool,
) -> anyhow::Result<Observation> {
    let (folder, name) = Key::parts(&key.0)?;
    let folder = Path::new(folder);
    let pinned = census.as_ref().and_then(|page| page.parent.as_ref())
        .filter(|dir| dir.path.strip_prefix(&store.root.path).ok() == Some(folder));
    let parent = if let Some(parent) = pinned {
        Arc::clone(parent)
    } else {
        let Some(parent) = open_parent(store, folder)? else {
            return Ok(Observation::Known { seed: None, stamp: None, shadow: false });
        };
        if let Some(page) = &mut census {
            page.parent = Some(Arc::clone(&parent));
        }
        parent
    };
    let Some(file) = checked(parent.open_existing_optional(name))? else {
        checked(parent.verify_listing())?;
        return Ok(Observation::Known { seed: None, stamp: None, shadow: false });
    };
    let path = parent.path.join(name);
    let (stamp, length) = store::version_and_length(&file)?;
    anyhow::ensure!(
        length <= storage::ID_RECORD_BYTES,
        "Display source exceeds the saved-record bound"
    );
    let cached = if allow_cached && census.as_ref().is_none_or(|page| page.has_sources) {
        cached_source(store, key, &stamp)?
    } else {
        None
    };
    if let Some((seed, projected)) = cached.or_else(|| census.as_ref()?.writers.get(store, key, &stamp))
    {
        if projected.get("damaged").is_some() {
            damage::legacy_route_absent(&store.root, key)?;
        } else if !current_route(
            store, key, &projected["record"]["name"], projected["record"]["rename_shadow"] == true, stats,
        )? {
            return Ok(Observation::Later);
        }
        checked(parent.verify_listing())?;
        let current = crate::platform::no_follow(fs::OpenOptions::new().read(true)).open(&path)?;
        anyhow::ensure!(
            store::version(&current)? == stamp,
            "Display source changed during cache check"
        );
        return Ok(Observation::Known {
            seed: Some(seed),
            stamp: Some(stamp),
            shadow: projected["record"]["rename_shadow"] == true,
        });
    }
    if length as usize > STEP_BYTES - stats.bytes {
        return Ok(Observation::Later);
    }
    let input = decode::Input { parent, path, file, length, stamp };
    let input = if let Some(page) = census {
        match page.pool.submit(key, input, page.parallel_small) {
            decode::Submission::Queued(slot) => {
                // Charge the entire reservation before scheduling the next
                // source, even if this read fails or its result is discarded.
                stats.bytes += length as usize;
                return Ok(Observation::Pending(slot));
            }
            decode::Submission::Inline(input) => input,
        }
    } else {
        input
    };
    let mut bytes = Vec::with_capacity(length as usize);
    let read = input.read(&mut bytes);
    stats.bytes += bytes.len();
    decoded(store, key, stats, read?, decode::prepare(key, &bytes))
}

fn decoded(
    store: &Store,
    key: &Key,
    stats: &mut Stats,
    stamp: String,
    result: serde_json::Result<decode::Prepared>,
) -> anyhow::Result<Observation> {
    let value = match result {
        Ok(value) => value,
        Err(error) if damage::malformed(&error) => {
            damage::legacy_route_absent(&store.root, key)?;
            return Ok(Observation::Known { seed: Some(damage::encode(key)?), stamp: Some(stamp), shadow: false });
        }
        Err(error) => return Err(error.into()),
    };
    if !current_route(store, key, &value.name, value.shadow, stats)? {
        return Ok(Observation::Later);
    }
    Ok(Observation::Known {
        seed: Some(value.seed?),
        stamp: Some(stamp),
        shadow: value.shadow,
    })
}
fn project(
    store: &Store,
    s: &mut Scan,
    key: &Key,
    stats: &mut Stats,
    item: anyhow::Result<Observation>,
) -> anyhow::Result<bool> {
    match item {
        Ok(Observation::Pending(..)) => unreachable!("a completed decode cannot be pending"),
        Ok(Observation::Later) => return Ok(false),
        Ok(Observation::Known { seed, stamp, shadow }) => {
            let size = seed.as_ref().map_or(0, String::len);
            if size > (512 << 10) - stats.seed_bytes {
                return Ok(false);
            }
            stats.seed_bytes += size;
            store.db.prepare_cached("UPDATE meta SET revision=revision+1 WHERE id=1")?
                .execute([])?;
            store.db.prepare_cached(
                "INSERT INTO sources(source,seed,stamp,revision,tombstone,issue)
                 VALUES(?1,?2,?3,(SELECT revision FROM meta WHERE id=1),?4,NULL)
                 ON CONFLICT(source) DO UPDATE SET seed=excluded.seed,stamp=excluded.stamp,
                 revision=excluded.revision,tombstone=excluded.tombstone,issue=NULL",
            )?.execute(params![key.0, seed, stamp, i64::from(stamp.is_none())])?;
            if s.has_intents {
                store.db.prepare_cached("DELETE FROM intents WHERE source=?1")?.execute([&key.0])?;
            }
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            Store::record_change(
                &store.db, key, seed.as_deref(), stamp.as_deref(), stamp.is_none() || shadow,
            )?;
            if let Some(seed) = seed.filter(|_| !shadow) {
                store.db.prepare_cached(
                    "INSERT OR REPLACE INTO snapshots(generation,source,seed,stamp) VALUES(?1,?2,?3,?4)",
                )?.execute(params![s.generation, key.0, seed, stamp])?;
            } else {
                store.db.prepare_cached("DELETE FROM snapshots WHERE generation=?1 AND source=?2")?
                    .execute(params![s.generation, key.0])?;
            }
        }
        Err(error) => {
            // Unknown retains its previous seed. It is NOT a tombstone and
            // this scan cannot replace a complete published generation.
            let reason = error.to_string().chars().take(256).collect::<String>();
            store.db.execute("INSERT INTO sources(source,seed,stamp,revision,tombstone,issue) VALUES(?1,NULL,NULL,0,0,?2) ON CONFLICT(source) DO UPDATE SET issue=excluded.issue",params![key.0,reason])?;
        }
    }
    stats.rows += 1;
    Ok(true)
}
// Read ahead only in the initial queue phase.
// Charge each read immediately. A later byte or seed limit leaves the
// cursor before the first uncommitted key, including any prefetched rows.
fn project_queue(
    store: &Store,
    s: &mut Scan,
    names: Vec<String>,
    stats: &mut Stats,
    writers: &WriterSeeds,
    pool: &mut decode::Pool,
    until: Instant,
) -> anyhow::Result<bool> {
    // Queue keys increase strictly. If no local source remains above the
    // cursor, inserts of earlier keys cannot turn a later miss into a hit.
    // Probe again on every page, still checking the independent writer cache.
    let has_sources: bool = store.db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sources WHERE source>?1)",
        [&s.after], |row| row.get(0),
    )?;
    let parallel_small = !has_sources && names.len() == STEP_ROWS;
    let mut page = QueuePage { writers, pool, parent: None, has_sources, parallel_small };
    let mut pending = std::collections::VecDeque::new();
    let mut names = names.into_iter();
    let mut exhausted = false;
    loop {
        while pending.len() < decode::WINDOW
            && !exhausted
            && stats.entries + pending.len() < STEP_ENTRIES
            && stats.rows + pending.len() < STEP_ROWS
            && Instant::now() < until
        {
            let Some(name) = names.next() else { break };
            let key = Key(name);
            let item = observe(store, &key, stats, Some(&mut page));
            // A reservation that cannot fit will stop this page when its
            // turn comes. Do not speculatively open any later source.
            exhausted = matches!(item, Ok(Observation::Later));
            let scheduled = matches!(item, Ok(Observation::Pending(..)));
            pending.push_back((key, item));
            if !scheduled {
                break;
            }
        }
        let Some((key, item)) = pending.pop_front() else {
            return Ok(true);
        };
        let item = match item {
            Ok(Observation::Pending(slot)) => slot
                .receive()
                .context("Catalog decoder stopped")?
                .and_then(|(stamp, parsed)| decoded(store, &key, stats, stamp, parsed)),
            other => other,
        };
        if !project(store, s, &key, stats, item)? {
            return Ok(false);
        }
        s.after = key.0;
        stats.entries += 1;
        if Instant::now() >= until {
            return Ok(false);
        }
    }
}

fn keys(store: &Store, sql: &str, generation: i64, after: &str) -> anyhow::Result<Vec<String>> {
    let mut statement = store.db.prepare_cached(sql)?;
    let rows = statement
        .query_map(params![generation, after], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

// The previous two complete snapshots are immutable cursor targets. Remove
// abandoned scans and older generations in small indexed batches, not one
// unbounded DELETE at startup or on a writer's hot path.
fn collect(store: &Store, until: Instant) -> anyhow::Result<()> {
    let scanning: Option<i64> = store
        .db
        .query_row("SELECT generation FROM scan WHERE id=1", [], |r| r.get(0))
        .optional()?;
    let previous:Option<i64>=store.db.query_row("SELECT generation FROM generations WHERE complete=1 ORDER BY generation DESC LIMIT 1 OFFSET 1",[],|r|r.get(0)).optional()?;
    let failed:Option<i64>=store.db.query_row("SELECT generation FROM generations WHERE complete=0 AND generation!=?1 ORDER BY generation LIMIT 1",[scanning.unwrap_or(-1)],|r|r.get(0)).optional()?;
    let old:Option<i64>=store.db.query_row("SELECT generation FROM generations WHERE complete=1 AND generation<?1 ORDER BY generation LIMIT 1",[previous.unwrap_or(-1)],|r|r.get(0)).optional()?;
    if let Some(generation) = failed.or(old) {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        store.db.execute(
            "UPDATE source_change_state SET floor=max(floor,(SELECT high_water FROM generations WHERE generation=?1)) WHERE id=1",
            [generation],
        )?;
        // A retired cursor must fail, not return a truncated old generation
        // while its rows are being collected in bounded batches.
        store.db.execute(
            "UPDATE generations SET complete=0 WHERE generation=?1",
            [generation],
        )?;
        let names = keys(
            store,
            "SELECT source FROM snapshots WHERE generation=?1 AND source>?2 ORDER BY source LIMIT 128",
            generation,
            "",
        )?;
        for name in names {
            if Instant::now() >= until {
                break;
            }
            store.db.execute(
                "DELETE FROM snapshots WHERE generation=?1 AND source=?2",
                params![generation, name],
            )?;
        }
        if Instant::now() < until {
            store.db.execute("DELETE FROM queue WHERE generation=?1 AND source IN(SELECT source FROM queue WHERE generation=?1 ORDER BY source LIMIT 128)",[generation])?;
        }
        store.db.execute("DELETE FROM dirty WHERE generation=?1 AND source IN(SELECT source FROM dirty WHERE generation=?1 ORDER BY source LIMIT 128)",[generation])?;
        let remains:bool=store.db.query_row("SELECT EXISTS(SELECT 1 FROM snapshots WHERE generation=?1) OR EXISTS(SELECT 1 FROM queue WHERE generation=?1) OR EXISTS(SELECT 1 FROM dirty WHERE generation=?1)",[generation],|r|r.get(0))?;
        if !remains {
            store
                .db
                .execute("DELETE FROM generations WHERE generation=?1", [generation])?;
        }
    }
    store.db.execute("DELETE FROM sources WHERE source IN(SELECT source FROM sources WHERE tombstone=1 AND NOT EXISTS(SELECT 1 FROM intents WHERE intents.source=sources.source) ORDER BY source LIMIT 8)",[])?;
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) fn same_point_namespace(old: &str, new: &str, key: &Key) -> anyhow::Result<bool> {
    let old: Vec<Value> = serde_json::from_str(old)?;
    let new: Vec<Value> = serde_json::from_str(new)?;
    let parent = Path::new(&key.0).parent().and_then(Path::to_str).unwrap_or_default();
    let folders = storage::BINDING_DIRS.into_iter().chain(CONTROL_DIRS);
    Ok(old.len() == storage::BINDING_DIRS.len() + CONTROL_DIRS.len() && old.len() == new.len()
        && folders.zip(old.iter().zip(&new)).all(|(folder, (before, after))| {
            before == after || (folder == parent && before.is_array() && after.is_array()
                && before[0] == after[0] && before[1] == after[1])
        }))
}

pub(super) fn saved_prompt_eligible(key: &Key, record: &Value) -> bool {
    !(key.0.starts_with("dsh/") || key.0.starts_with("opencode/")
        || !matches!(string(record, "backend"), "" | "tmux")
        || !(matches!(string(record, "state"), "stopped" | "paused") || record["phase"] == "interrupted")
        || string(record, "conversation_id").is_empty()
        || !record["pid"].is_null() || !record["supervisor_pid"].is_null()
        || record["_listing"]["requires_canonical"] != false
        || record["_listing"]["live_public"] != false
        || record["rename_shadow"] == true)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) fn live_activity_eligible(key: &Key, record: &Value) -> bool {
    !key.0.starts_with("dsh/") && !key.0.starts_with("opencode/")
        && matches!(string(record, "agent"), "codex" | "claude")
        && matches!(string(record, "backend"), "" | "tmux")
        && matches!(string(record, "state"), "" | "running")
        && matches!((string(record, "phase"), string(record, "activity")),
            ("idle", "idle") | ("working" | "tool", "busy"))
        && !string(record, "conversation_id").is_empty()
        && !string(record, "pane").is_empty()
        && record["rename_shadow"] != true
        && record["_listing"]["live_public"] == true
        && record["_listing"]["requires_canonical"] == false
        && record["_listing"]["process_pin_checked"] == true
        && process_index::pins::Pin::display_seed(record).is_some()
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PointChange {
    Saved,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    Live,
}

pub(super) fn point_change(key: &Key, old: &str, new: &str) -> anyhow::Result<Option<PointChange>> {
    let mut before = Seed::decode(key, old)?;
    let mut after = Seed::decode(key, new)?;
    let kind = if saved_prompt_eligible(key, &before["record"]) {
        PointChange::Saved
    } else {
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        return Ok(None);
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if live_activity_eligible(key, &before["record"]) && live_activity_eligible(key, &after["record"]) {
            PointChange::Live
        } else {
            return Ok(None);
        }
    };
    let before = before["record"].as_object_mut().unwrap();
    let after = after["record"].as_object_mut().unwrap();
    for row in [&mut *before, &mut *after] {
        row.remove("prompt");
        row.remove("updated");
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if kind == PointChange::Live {
            // Never ignore changes in ownership, launch pins, routing,
            // approvals, reply identity or the public classification.
            for field in [
                "activity", "phase", "last_event_at", "last_main_progress_at", "turn_started",
                // Only the bounded display roster (name, detail, start)
                // is projected. Watch still re-reads the live binding.
                "active_tools", "main_done", "last_error", "last_message", "recovery_user_text", "recovery_user_at",
                "recovery_success_at",
            ] {
                row.remove(field);
            }
        }
    }
    Ok((before == after).then_some(kind))
}

/// A short drain can itself observe the middle of a burst. Continue
/// until quiet, within the original event budget and at most eight
/// samples. The post-staging drain remains mandatory even after silence.
#[cfg(target_os = "linux")]
fn settle_batch(
    batch: &mut changes::Batch,
    mut sample: impl FnMut(usize, Duration) -> anyhow::Result<changes::Batch>,
) -> anyhow::Result<()> {
    for round in 0..8 {
        if batch.restart || !batch.caught_up || batch.entries >= STEP_ENTRIES
            || batch.keys.len() > point::PROOF_ROWS as usize
        {
            break;
        }
        let delay = Duration::from_millis(if round == 0 { 4 } else { 8 });
        let extra = sample(STEP_ENTRIES - batch.entries, delay)?;
        if !extend_batch(batch, extra) {
            break;
        }
    }
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn extend_batch(batch: &mut changes::Batch, extra: changes::Batch) -> bool {
    batch.entries += extra.entries;
    batch.caught_up = extra.caught_up;
    batch.restart |= extra.restart;
    batch.rename |= extra.rename;
    if extra.entries == 0 {
        return false;
    }
    batch.keys.extend(extra.keys);
    batch.keys.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    batch.keys.dedup_by(|a, b| a.0 == b.0);
    true
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn burst_drains_stop_on_quiet_loss_or_budget_and_deduplicate_across_samples() {
    let events = |entries, key: &str| changes::Batch {
        entries, keys: vec![Key(key.into())], restart: false, rename: false, caught_up: true,
    };
    let mut batch = events(1, "first");
    let mut samples = [events(2, "second"), events(1, "first"), events(3, "third"),
        changes::Batch { entries: 0, keys: Vec::new(), restart: false, rename: false, caught_up: true }].into_iter();
    settle_batch(&mut batch, |_, _| Ok(samples.next().unwrap())).unwrap();
    assert_eq!((batch.entries, batch.keys.len()), (7, 3));
    let mut batch = events(1, "first");
    settle_batch(&mut batch, |_, _| Ok(events(1, "first"))).unwrap();
    assert_eq!((batch.entries, batch.keys.len()), (9, 1));
    let mut batch = events(STEP_ENTRIES - 2, "first");
    settle_batch(&mut batch, |left, _| {
        assert_eq!(left, 2);
        Ok(events(left, "second"))
    }).unwrap();
    assert_eq!(batch.entries, STEP_ENTRIES);
    let mut batch = events(1, "first");
    settle_batch(&mut batch, |_, _| Ok(changes::Batch { restart: true, ..events(1, "lost") })).unwrap();
    assert!(batch.restart);
    assert_eq!(batch.entries, 2);
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn point_delivery(
    changes: &mut changes::Changes, batch: &mut changes::Batch, _until: Instant,
) -> anyhow::Result<bool> {
    #[cfg(target_os = "linux")]
    let extra = changes.drain(STEP_ENTRIES - batch.entries)?;
    #[cfg(target_os = "macos")]
    let extra = changes.point_barrier(STEP_ENTRIES - batch.entries, _until)?;
    // The Darwin sentinel itself is an event. Every source event, even
    // a duplicate of a staged key, still invalidates the transaction.
    #[cfg(target_os = "macos")]
    let quiet = extra.keys.is_empty();
    #[cfg(target_os = "linux")]
    let quiet = extra.entries == 0;
    extend_batch(batch, extra);
    // A replacement may have arrived after the sentinel was written.
    // Require a new delivery barrier for the enlarged set before retrying.
    #[cfg(target_os = "macos")]
    if !quiet {
        batch.caught_up = false;
    }
    Ok(quiet)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[cfg_attr(test, allow(clippy::too_many_arguments))]
fn try_point(
    store: &Store,
    coverage: &Directory,
    changes: &mut changes::Changes,
    candidate: &mut Prepared,
    stats: &mut Stats,
    live_proof: &mut Option<LiveProof>,
    #[cfg(test)] before_commit: &mut Option<PointCommitHook>,
    until: Instant,
) -> anyhow::Result<PointResult> {
    let batch = &mut candidate.batch;
    if store.index != store::Index::Certified || !batch.caught_up || batch.restart || batch.keys.is_empty() {
        return Ok(PointResult::Rejected(CloneReason::FeedBehind));
    }
    if batch.keys.len() > point::PROOF_ROWS as usize {
        return Ok(PointResult::Rejected(CloneReason::KeyLimit));
    }
    let Some(cut) = store.active_cut()? else { return Ok(PointResult::Rejected(CloneReason::Cut)) };
    let (ready, revision, old_dirs, old_gap): (bool, i64, String, String) = store.db.query_row(
        "SELECT m.ready,m.revision,g.dirs,g.gap FROM meta m JOIN generations g ON g.generation=m.generation WHERE m.id=1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    if !ready || revision != cut.high_water || !store.matches_certificate(&cut) {
        return Ok(PointResult::Rejected(CloneReason::Cut));
    }
    let dirs = directories(store)?;
    let gap = gap_stamp(store)?;
    let mut replacements = Vec::new();
    let mut replacement_charge = 0;
    let mut retained_charge = 0;
    let mut seed_bytes = 0;
    let mut kind = None;
    for key in &batch.keys {
        if Instant::now() >= until {
            return Ok(PointResult::Rejected(CloneReason::Deadline));
        }
        if gap != old_gap {
            return Ok(PointResult::Rejected(CloneReason::Gap));
        }
        if !same_point_namespace(&old_dirs, &dirs, key)? {
            return Ok(PointResult::Rejected(CloneReason::Namespace));
        }
        let Some((old_seed, old_stamp, from_revision)): Option<(String, String, i64)> = store.db.query_row(
            "SELECT p.seed,p.stamp,s.revision FROM snapshots p JOIN sources s ON s.source=p.source
             WHERE p.generation=?1 AND p.source=?2 AND s.tombstone=0 AND s.issue IS NULL
               AND s.seed=p.seed AND s.stamp=p.stamp AND s.revision BETWEEN 1 AND ?3
               AND length(CAST(p.seed AS BLOB))<=262144 AND length(CAST(p.stamp AS BLOB))<=1024",
            params![cut.generation, key.0, revision],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        ).optional()? else { return Ok(PointResult::Rejected(CloneReason::MissingBase)) };
        // A single hint can be a delayed duplicate. Compare against freshly
        // decoded bytes, never a seed looked up by the very stamp in question.
        let single = batch.keys.len() == 1;
        let Ok(Observation::Known { seed: Some(seed), stamp: Some(stamp), .. }) =
            observe_binding(store, key, stats, None, !single)
        else {
            return Ok(PointResult::Rejected(CloneReason::Observation));
        };
        let Ok(Some(change)) = point_change(key, &old_seed, &seed) else {
            return Ok(PointResult::Rejected(CloneReason::UnsupportedChange));
        };
        if stamp == old_stamp {
            // IN_CLOSE_WRITE can arrive without a write. Retain the exact
            // cut only if there is no other key, settlement or namespace
            // change to account for. A late event stays in the retry batch.
            if single && seed == old_seed && dirs == old_dirs && Instant::now() < until {
                let key = key.clone();
                if point_delivery(changes, batch, until)? && batch.caught_up && !batch.restart
                    && !watch::WatchIndexDisabled::observed(&store.root.path)
                    && directories(store)? == dirs && gap_stamp(store)? == gap
                    && store.covers(&cut) && store.source_stamp(&key)?.as_ref() == Some(&stamp)
                    && Instant::now() < until
                {
                    store.verify()?;
                    stats.entries = batch.entries;
                    stats.seed_bytes = seed.len() + old_seed.len();
                    stats.done = true;
                    stats.complete = true;
                    return Ok(PointResult::Unchanged);
                }
            }
            return Ok(PointResult::Rejected(CloneReason::SameStamp));
        }
        if kind.replace(change).is_some_and(|previous| previous != change) {
            return Ok(PointResult::Rejected(CloneReason::MixedChanges));
        }
        let charge = (key.0.len() + old_seed.len() + old_stamp.len() + 64) as i64;
        retained_charge += charge;
        replacement_charge += (key.0.len() + seed.len() + stamp.len() + 64) as i64;
        seed_bytes += seed.len() + old_seed.len();
        if seed_bytes > 512 << 10 || retained_charge > point::PROOF_BYTES || replacement_charge > point::PROOF_BYTES {
            return Ok(PointResult::Rejected(CloneReason::PayloadLimit));
        }
        replacements.push((key.clone(), old_seed, old_stamp, from_revision, seed, stamp, charge));
    }
    let stamps = replacements.iter().map(|(key, _, _, _, _, stamp, _)| {
        (key.0.as_str(), stamp.as_str())
    }).collect();
    let Some(canonical) = store.point_fence(&cut, &stamps)? else {
        // A settled writer can precede its FSEvents callback. Demand
        // another delivery cut outside the gate, then prove the whole
        // union again. On a second mismatch even a clone could omit a
        // settled key, so rediscover the sources instead.
        #[cfg(target_os = "macos")]
        {
            batch.caught_up = false;
            batch.restart = candidate.pass != PointPass::Initial;
        }
        return Ok(PointResult::Rejected(CloneReason::Settlement));
    };
    // A second burst can replace a file before the old interval needs
    // renewal. Only this worker's prior commit proves that old file. The
    // incoming stamp is checked independently here and again at commit.
    let mut rewritten = BTreeMap::new();
    if let Some(prior) = live_proof.as_ref().filter(|proof| proof.cut == cut && kind == Some(PointChange::Live)) {
        for (key, old_seed, old_stamp, from, _, stamp, _) in &replacements {
            if prior.rows.get(&key.0).is_some_and(|(revision, seed, version)| {
                revision == from && seed == old_seed && version == old_stamp
            }) {
                rewritten.insert(key.0.as_str(), stamp.as_str());
            }
        }
    }
    // A single commit and certificate cover the entire burst. Each key gets
    // its own contiguous revision so older journal readers can still follow.
    let tx = store.db.unchecked_transaction()?;
    let count = replacements.len() as i64;
    if !point::reserve_proof(store, &cut, replacement_charge, count, &rewritten, until)? {
        return Ok(PointResult::Rejected(CloneReason::Proof));
    }
    if !point::reserve(store, retained_charge, count)? {
        return Ok(PointResult::Rejected(CloneReason::History));
    }
    let frontier = if kind == Some(PointChange::Live) {
        Some(tx.query_row(
            "SELECT base_revision FROM point_frontier WHERE id=1 AND epoch=?1 AND generation=?2",
            params![cut.epoch, cut.generation], |row| row.get::<_, i64>(0),
        )?)
    } else {
        None
    };
    let mut next = revision;
    for (key, old_seed, old_stamp, from_revision, seed, stamp, charge) in &replacements {
        if Instant::now() >= until {
            return Ok(PointResult::Rejected(CloneReason::Deadline));
        }
        next = next.checked_add(1).ok_or_else(|| anyhow::anyhow!("Display revision is exhausted"))?;
        tx.execute(
            "INSERT INTO point_versions VALUES(?1,?2,?3,?4,?5,?6,?7)",
            params![next, cut.generation, key.0, from_revision, old_seed, old_stamp, charge],
        )?;
        tx.execute("UPDATE meta SET revision=?1 WHERE id=1", [next])?;
        tx.execute(
            "UPDATE sources SET seed=?2,stamp=?3,revision=?4 WHERE source=?1",
            params![key.0, seed, stamp, next],
        )?;
        tx.execute(
            "UPDATE snapshots SET seed=?3,stamp=?4 WHERE generation=?1 AND source=?2",
            params![cut.generation, key.0, seed, stamp],
        )?;
        Store::record_change(&tx, key, Some(seed), Some(stamp), false)?;
    }
    tx.execute(
        "UPDATE generations SET high_water=?2,dirs=?3 WHERE generation=?1",
        params![cut.generation, next, dirs],
    )?;
    let published = store.certify(coverage, Some(canonical), Some(&cut), Some(&batch.keys[0]))?;
    #[cfg(test)]
    if let Some(hook) = before_commit.take() {
        hook()?;
    }
    let quiet = point_delivery(changes, batch, until)?;
    let stable = quiet && batch.caught_up && !batch.restart;
    // The certificate is staged, but neither cut metadata nor closed
    // versions are visible until the source, fence and namespace recheck.
    store.verify()?;
    #[cfg(target_os = "macos")]
    if !stable && !batch.restart {
        return Ok(PointResult::Interrupted(if quiet {
            CloneReason::StageBarrier
        } else {
            CloneReason::StageEvent
        }));
    }
    if !stable || watch::WatchIndexDisabled::observed(&store.root.path) {
        return Ok(PointResult::Rejected(CloneReason::StageEvent));
    }
    if directories(store)? != dirs {
        // Just as at idle, a replacement can land between the empty drain
        // and the directory check. Only queued evidence permits a retry.
        let late = changes.drain(STEP_ENTRIES - batch.entries)?;
        #[cfg(target_os = "macos")]
        let interrupted = !late.keys.is_empty();
        extend_batch(batch, late);
        #[cfg(target_os = "macos")]
        if interrupted {
            // Require a fresh marker even if this delivery finished a drain.
            batch.caught_up = false;
            return Ok(PointResult::Interrupted(CloneReason::StageEvent));
        }
        return Ok(PointResult::Rejected(CloneReason::StageDirectory));
    }
    if gap_stamp(store)? != gap || !store.covers(&published) {
        return Ok(PointResult::Rejected(CloneReason::StageCoverage));
    }
    for (key, _, _, _, _, stamp, _) in &replacements {
        if store.source_stamp(key)?.as_deref() != Some(stamp.as_str()) {
            return Ok(PointResult::Rejected(CloneReason::StageVersion));
        }
    }
    tx.commit()?;
    stats.entries = batch.entries;
    stats.rows = replacements.len();
    // Install witnesses only after the transaction succeeds. A failed
    // attempt cannot discharge any of the next attempt's obligations.
    *live_proof = frontier.map(|base| {
        let mut rows = live_proof.take().filter(|previous| previous.cut == cut)
            .map(|previous| previous.rows).unwrap_or_default();
        rows.retain(|_, (at, _, _)| *at > base);
        for (offset, (key, _, _, _, seed, stamp, _)) in replacements.into_iter().enumerate() {
            rows.insert(key.0, (revision + offset as i64 + 1, seed, stamp));
        }
        LiveProof { cut: published.clone(), rows }
    });
    stats.seed_bytes = seed_bytes;
    stats.complete = true;
    stats.done = true;
    stats.published_cut = Some(published);
    Ok(PointResult::Published)
}

impl Background {
    #[cfg(all(test, target_os = "macos"))]
    pub(super) fn await_points(&mut self, count: usize) -> &mut Vec<Key> {
        let until = Instant::now() + Duration::from_secs(3);
        let batch = self.changes.as_mut().unwrap().point_barrier(STEP_ENTRIES, until).unwrap();
        assert!(batch.caught_up && !batch.restart && batch.keys.len() == count);
        self.next_point_budget = Some(Duration::from_secs(2));
        &mut self.prepared.insert(Prepared { batch, pass: PointPass::Initial }).batch.keys
    }

    #[cfg(all(test, target_os = "macos"))]
    pub(super) fn deliver_key(&self, key: &Key) {
        self.changes.as_ref().unwrap().inject_at(&self.root.join(&key.0), 0);
    }

    #[cfg(all(test, target_os = "macos"))]
    pub(super) fn repeat_after_staging(&mut self, key: &Key) {
        let deliver = self.changes.as_ref().unwrap().injector(&self.root.join(&key.0), 0);
        self.before_point_commit = Some(Box::new(move || {
            deliver();
            Ok(())
        }));
    }

    #[cfg(target_os = "macos")]
    pub(super) fn quiet(&self) -> bool {
        self.storage == store::Index::Certified && self.covered_cut.is_some()
            && self.prepared.is_none() && self.membership.is_none() && self.deferred_rename.is_none()
            && self.iterator.is_none() && self.census_reader.is_none() && self.census_pager.is_none()
            && self.changes.as_ref().is_some_and(changes::Changes::quiet)
    }

    pub(super) fn wait_for_activity(&self) {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if let Some(changes) = &self.changes {
            #[cfg(target_os = "linux")]
            {
                changes.wait_for_activity(140);
                std::thread::sleep(Duration::from_millis(60));
            }
            #[cfg(target_os = "macos")]
            changes.wait_for_activity();
            return;
        }
        std::thread::sleep(Duration::from_millis(200));
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(super) fn census_connection(&self) -> Option<&Connection> {
        self.census_reader.as_ref().map(|reader| &reader.db)
    }

    fn keep_census_wal(&mut self, store: &Store) {
        if self.storage != store::Index::Certified {
            return;
        }
        let Ok(object) = store.object() else { return };
        if self.census_reader.as_ref().is_some_and(|r| r.object().ok() == Some(object)) {
            return;
        }
        self.census_reader = Store::read_watch_index(&self.root, Some(object))
            .ok()
            .filter(|reader| reader.db.execute_batch("ROLLBACK").is_ok() && reader.db.is_autocommit());
    }

    fn reset_feed(&mut self) {
        #[cfg(target_os = "macos")]
        { self.membership = None; }
        self.census_reader = None;
        self.decoders = decode::Pool::default();
        self.iterator = None;
        self.changes = None;
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        { self.prepared = None; }
        self.covered_cut = None;
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        { self.live_proof = None; }
        self.index = None;
        self.deferred_rename = None;
    }
    fn control_step(
        &mut self, store: &Store, batch: changes::Batch, reason: CensusReason,
    ) -> anyhow::Result<Stats> {
        if batch.keys.is_empty() && (!batch.restart || batch.rename) {
            if let Some(next) = defer_rename(&self.root, self.deferred_rename.as_ref())? {
                self.deferred_rename = Some(next);
                return Ok(Stats {
                    entries: batch.entries,
                    done: true,
                    complete: true,
                    ..Stats::default()
                });
            }
        }
        store.db.execute("UPDATE meta SET ready=0 WHERE id=1", [])?;
        self.reset_feed();
        self.next_census = reason;
        Ok(Stats {
            entries: batch.entries,
            ..Stats::default()
        })
    }
    // Collect the burst before opening the writer gate. Canonical
    // publishers need that same gate to settle each replacement. Keep
    // the consumed events across a busy open, even if a scan has begun
    // by the time we acquire it. Feed replacement drops both together.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn prepare_idle(&mut self) -> anyhow::Result<()> {
        if self.storage != store::Index::Certified || self.covered_cut.is_none()
            || self.deferred_rename.is_some() || self.census_reader.is_some()
        {
            return Ok(());
        }
        let Some(changes) = self.changes.as_mut() else { return Ok(()) };
        if self.prepared.is_some() {
            #[cfg(target_os = "macos")]
            if let Some(p) = self.prepared.as_mut().filter(|p| {
                (p.pass != PointPass::Initial || self.membership.is_some()) && p.batch.entries == 0
            }) {
                let until = Instant::now() + Duration::from_millis(40);
                extend_batch(&mut p.batch, changes.point_barrier(STEP_ENTRIES, until)?);
            }
            return Ok(());
        }
        let mut batch = changes.drain(STEP_ENTRIES)?;
        if batch.entries > 0 || batch.restart {
            #[cfg(target_os = "linux")]
            settle_batch(&mut batch, |limit, delay| {
                #[cfg(test)]
                if let Some(hook) = self.during_idle_settle.take() {
                    hook()?;
                }
                std::thread::sleep(delay);
                changes.drain(limit)
            })?;
            #[cfg(target_os = "macos")]
            if !batch.restart && !batch.caught_up && batch.entries < STEP_ENTRIES && !batch.keys.is_empty() {
                // A callback can include both the sentinel and newer
                // bindings. Let a burst finish before competing with the
                // remaining writers, within one time and input budget.
                let until = Instant::now() + Duration::from_millis(60);
                loop {
                    let extra = changes.point_barrier(STEP_ENTRIES - batch.entries, until)?;
                    let more = !extra.keys.is_empty();
                    extend_batch(&mut batch, extra);
                    if !more || batch.restart || !batch.caught_up || batch.entries >= STEP_ENTRIES
                        || batch.keys.len() > point::PROOF_ROWS as usize || Instant::now() >= until
                    {
                        break;
                    }
                }
            }
            self.prepared = Some(Prepared { batch, pass: PointPass::Initial });
        }
        Ok(())
    }

    fn drain(&mut self, limit: usize) -> anyhow::Result<changes::Batch> {
        let changes = self.changes.as_mut().expect("active native feed");
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if let Some(Prepared { mut batch, .. }) = self.prepared.take() {
            anyhow::ensure!(batch.entries <= limit, "Prepared change batch exceeded the step budget");
            if batch.entries < limit && !batch.restart {
                let extra = changes.drain(limit - batch.entries)?;
                extend_batch(&mut batch, extra);
            }
            return Ok(batch);
        }
        changes.drain(limit)
    }

    fn hints(
        &mut self,
        store: &Store,
        s: &Scan,
        stats: &mut Stats,
    ) -> anyhow::Result<(bool, bool)> {
        if self.changes.is_none() {
            return Ok((true, false));
        }
        let batch = self.drain(STEP_ENTRIES - stats.entries)?;
        stats.entries += batch.entries;
        if batch.restart {
            store.db.execute("UPDATE meta SET ready=0 WHERE id=1", [])?;
            store.db.execute("DELETE FROM scan WHERE id=1", [])?;
            self.reset_feed();
            self.next_census = CensusReason::FeedRestart;
            return Ok((false, true));
        }
        for key in batch.keys {
            store.db.execute(
                "INSERT OR IGNORE INTO dirty VALUES(?1,?2)",
                params![s.generation, key.0],
            )?;
        }
        Ok((batch.caught_up, false))
    }
    fn step(&mut self, mode: RepairMode) -> anyhow::Result<Stats> {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        self.prepare_idle()?;
        let store = match Store::open_for(
            &self.root, self.storage, false, #[cfg(unix)] self.census_pager.take(),
        ) {
            Ok(store) => store,
            // Keep any prepared batch and discovery progress while a
            // publisher holds the lease or a status reader recovers the WAL.
            Err(error) if error.is::<store::PublisherBusy>() || sqlite_busy(&error) => {
                return Ok(Stats::default());
            }
            Err(error) => return Err(error),
        };
        store.verify()?;
        let skip_seeds = match mode {
            RepairMode::Reconcile { skip_seeds } => skip_seeds,
            RepairMode::AbandonedIntents => {
                // maintain_shared may have seen a live publisher between
                // reserve and settle. Only an intent that survives acquisition
                // of that same writer gate warrants a compatibility scan.
                let pending: bool = store.db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM intents)", [], |row| row.get(0),
                )?;
                if !pending {
                    return Ok(Stats::default());
                }
                false
            }
        };
        // A Watch walk can pin the WAL across many clone slices. Check
        // before applying a prepared batch. A busy reader can finish
        // without dropping events or restarting a census at the hard limit.
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if self.storage == store::Index::Certified && !store.wal_headroom()? && !store.checkpoint()? {
            return Ok(Stats { wal_busy: true, ..Stats::default() });
        }
        checked(store.root.ensure_listing_metadata_child("renames"))?;
        let active = store.active_cut()?;
        // A retained cut can still have a valid certificate after an in-place
        // rollback. The feed has only covered the cut it actually published.
        let coverage_mismatch = self
            .covered_cut
            .as_ref()
            .is_some_and(|covered| active.as_ref() != Some(covered));
        if self.deferred_rename.is_some() && !coverage_mismatch {
            let batch = self.changes.as_mut().unwrap().drain(STEP_ENTRIES)?;
            return self.control_step(&store, batch, CensusReason::FeedRestart);
        }
        // Initialize the separate directory before capturing the root's
        // membership stamp. Subsequent certificates only change that child.
        let coverage = store.coverage_directory()?;
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        point::reclaim(&store)?;
        let mut epoch: String = store
            .db
            .query_row("SELECT epoch FROM meta WHERE id=1", [], |r| r.get(0))?;
        let reset_coverage = coverage_mismatch || active.as_ref().is_some_and(|cut| !store.matches_certificate(cut));
        if reset_coverage {
            // An unverified base must never be cloned or re-certified using
            // events already consumed by a resident feed. Change the cursor
            // epoch before any generation number can be reused.
            epoch = uuid::Uuid::new_v4().to_string();
            let reset = store.db.unchecked_transaction()?;
            reset.execute(
                "UPDATE meta SET epoch=?1,generation=0,ready=0 WHERE id=1",
                [&epoch],
            )?;
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            {
                point::unbind(&store)?;
                reset.execute("DELETE FROM source_changes", [])?;
                reset.execute(
                    "UPDATE source_change_state SET floor=(SELECT revision FROM meta WHERE id=1) WHERE id=1",
                    [],
                )?;
            }
            reset.execute("DELETE FROM scan", [])?;
            reset.commit()?;
            self.next_census = CensusReason::Coverage;
        }
        let index = (epoch, store.object()?);
        if self.index.as_ref() != Some(&index) {
            if !reset_coverage && self.index.is_some() {
                self.next_census = CensusReason::IndexChanged;
            }
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            store.discard_staged(&coverage)?;
            self.reset_feed();
            self.changes = match changes::Changes::new(&store.root.path) {
                Ok(changes) => changes,
                Err(error) => {
                    store.db.execute("UPDATE meta SET ready=0 WHERE id=1", [])?;
                    let gap = publisher_trace::Gap::mark(
                        &store.root.path,
                        self.storage,
                        publisher_trace::Phase::Repair,
                        Some(&error),
                    );
                    if self.storage == store::Index::Shared {
                        gap.record(&store.root.path, None);
                    }
                    return Err(error);
                }
            };
            if self.changes.is_some() {
                // A new native stream cannot certify changes from its gap.
                // Restart discovery, retaining only version-checked sources.
                store.db.execute_batch("BEGIN IMMEDIATE; UPDATE meta SET ready=0 WHERE id=1; DELETE FROM scan; COMMIT;")?;
            }
            self.index = Some(index);
        }
        // An idle feed does not copy snapshots. A pulse with unchanged
        // directory stamps does not enumerate bindings either.
        let pending_scan = scan(&store.db)?.is_some();
        #[allow(unused_mut)]
        let mut point_stats = Stats::default();
        let mut clone_reason = CloneReason::IdleCoverage;
        #[cfg(target_os = "macos")]
        let membership = self.membership.take();
        let idle = if !pending_scan && self.covered_cut.is_some() {
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            let pass = self.prepared.as_ref().map_or(PointPass::Initial, |p| p.pass);
            #[cfg(target_os = "macos")]
            let continued = pass != PointPass::Initial;
            #[cfg(target_os = "macos")]
            let mut interrupted = false;
            #[allow(unused_mut)]
            let mut batch = self.drain(STEP_ENTRIES)?;
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            let changes = self.changes.as_mut().unwrap();
            #[cfg(target_os = "macos")]
            if continued && !batch.restart && !batch.caught_up
                && batch.entries < STEP_ENTRIES && !batch.keys.is_empty()
            {
                let until = Instant::now() + Duration::from_millis(15);
                let extra = changes.point_barrier(STEP_ENTRIES - batch.entries, until)?;
                extend_batch(&mut batch, extra);
            }
            #[cfg(all(test, target_os = "linux"))]
            if let Some(hook) = self.after_idle_drain.take() {
                hook()?;
            }
            // An atomic replacement can land after an empty drain, before
            // the directory observation. Check for its queued event before
            // paying for a census or cloning the entire generation. Reuse
            // this observation below unless more events arrive.
            let current: Option<(bool, String, String)> = if batch.caught_up && batch.keys.is_empty() && !batch.restart {
                store.db.query_row(
                    "SELECT m.ready,g.dirs,g.gap FROM meta m JOIN generations g
                     ON g.generation=m.generation AND g.complete=1 WHERE m.id=1",
                    [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                ).optional()?
            } else {
                None
            };
            #[allow(unused_mut)]
            let mut observed = current.as_ref().and_then(|_| directories(&store).ok());
            #[cfg(target_os = "linux")]
            let raced = current.as_ref().is_some_and(|(ready, dirs, _)| {
                *ready && observed.as_ref().is_some_and(|now| now != dirs)
            });
            #[cfg(target_os = "linux")]
            if raced && store.index == store::Index::Certified && batch.entries < STEP_ENTRIES {
                let before = batch.entries;
                let extra = changes.drain(STEP_ENTRIES - before)?;
                extend_batch(&mut batch, extra);
                if batch.entries != before && batch.keys.is_empty() && batch.caught_up && !batch.restart {
                    observed = current.as_ref().and_then(|_| directories(&store).ok());
                }
            }
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            if !batch.keys.is_empty() && store.index == store::Index::Certified {
                // Leave headroom for canonical publishers on Darwin, where
                // the post-staging marker itself needs a delivery interval.
                let budget = Duration::from_millis(if cfg!(target_os = "macos") { 32 } else { 50 });
                #[cfg(test)]
                let budget = self.next_point_budget.take().unwrap_or(budget);
                let until = Instant::now() + budget;
                // A late event invalidates the staged certificate. Roll back
                // and re-read the entire union, sharing one time, raw input
                // and native event budget across at most three attempts.
                let mut candidate = Prepared { batch, pass };
                for _ in 0..3 {
                    let entries = candidate.batch.entries;
                    match try_point(
                        &store, &coverage, changes, &mut candidate, &mut point_stats, &mut self.live_proof,
                        #[cfg(test)]
                        &mut self.before_point_commit,
                        until,
                    )? {
                        PointResult::Unchanged => return Ok(point_stats),
                        PointResult::Published => {
                            self.covered_cut = point_stats.published_cut.clone();
                            return Ok(point_stats);
                        }
                        #[cfg(target_os = "macos")]
                        PointResult::Interrupted(reason) => {
                            clone_reason = reason;
                            interrupted = true;
                            break;
                        }
                        PointResult::Rejected(reason) => clone_reason = reason,
                    }
                    if candidate.batch.entries == entries || candidate.batch.restart || !candidate.batch.caught_up
                        || Instant::now() >= until || watch::WatchIndexDisabled::observed(&self.root)
                    {
                        break;
                    }
                }
                batch = candidate.batch;
            }
            if store.index == store::Index::Certified && watch::WatchIndexDisabled::observed(&self.root) {
                return Ok(point_stats);
            }
            if batch.restart {
                let reason = if clone_reason == CloneReason::Settlement {
                    CensusReason::Settlement
                } else {
                    CensusReason::FeedRestart
                };
                return self.control_step(&store, batch, reason);
            }
            let idle_cut = batch.caught_up
                && batch.keys.is_empty()
                && (self.storage == store::Index::Shared
                    || store.active_cut()?.is_some_and(|cut| store.covers(&cut)));
            // A settled replacement can be visible before the first
            // native key. Give it the same single continuation. Never
            // clone an empty set across a persistent coverage mismatch.
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            let missing_keys = cfg!(target_os = "macos") && !idle_cut && batch.keys.is_empty()
                && store.index == store::Index::Certified;
            #[cfg(target_os = "macos")]
            if continued && missing_keys {
                batch.restart = true;
                return self.control_step(&store, batch, CensusReason::MissingKeys);
            }
            // One burst can exceed a raw event page even for a handful of
            // bindings. Carry only the candidate keys across a yield.
            // Neither the earlier proof nor any staged versions survive.
            // The next slice must reacquire the gate, drain the same feed
            // through its barrier and validate the full union from scratch.
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            let next_pass = match pass {
                PointPass::Initial if missing_keys || (!batch.caught_up && !batch.keys.is_empty()) => {
                    Some(PointPass::Redrain)
                }
                // A proven writer interval can be invalidated while the
                // certificate is staged. Only this race gets a final pass.
                // A second settlement mismatch still requires a census.
                #[cfg(target_os = "macos")]
                PointPass::Redrain if interrupted => Some(PointPass::Restage),
                _ => None,
            };
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            if let Some(pass) = next_pass.filter(|_| {
                batch.keys.len() <= point::PROOF_ROWS as usize && store.index == store::Index::Certified
            }) {
                point_stats.entries = batch.entries;
                point_stats.continuing = true;
                batch.entries = 0;
                #[cfg(target_os = "macos")]
                if batch.keys.len() > 1 {
                    // A second wave of hooks can still be writing. Let
                    // them reserve their bindings before the next drain.
                    // Wait only on this yield, never on a busy reopen.
                    drop(store);
                    changes.finish_burst();
                }
                self.prepared = Some(Prepared { batch, pass });
                return Ok(point_stats);
            }
            if let (true, Some((true, dirs, gap))) = (idle_cut, current.as_ref()) {
                #[cfg(target_os = "macos")]
                if let Some(new) = observed.as_ref().filter(|new| {
                    *new != dirs && store.index == store::Index::Certified && membership.is_none()
                }) {
                    drop(store);
                    #[cfg(test)]
                    if let Some(hook) = self.before_membership.take() {
                        hook()?;
                    }
                    let cut = self.covered_cut.as_ref().expect("idle publication");
                    self.membership = Some(MembershipCheck::read(&self.root, cut, dirs, new)
                        .unwrap_or(MembershipCheck::Unverified));
                    // Reacquire through the normal admission path. A new
                    // binding, control or lost event wins over this result.
                    point_stats.entries = batch.entries;
                    point_stats.continuing = true;
                    batch.entries = 0;
                    batch.caught_up = false;
                    self.prepared = Some(Prepared { batch, pass });
                    return Ok(point_stats);
                }
                clone_reason = CloneReason::Membership;
                if let Some(observed) = observed.filter(|observed| {
                    // The resident publisher can finish a bounded large roster
                    // while foreground readers retain their shorter deadline.
                    #[cfg(target_os = "macos")]
                    let matches = observed == dirs || membership.as_ref()
                        .is_some_and(|check| check.matches(self.covered_cut.as_ref(), dirs, observed));
                    #[cfg(not(target_os = "macos"))]
                    let matches = recorded_membership_matches(
                        &store,
                        dirs,
                        observed,
                        false,
                        false,
                        WORKER_MEMBERSHIP_BUDGET,
                    )
                    .unwrap_or(false);
                    if !matches {
                        return false;
                    }
                    if gap_stamp(&store).ok().as_ref() != Some(gap) {
                        clone_reason = CloneReason::Gap;
                        return false;
                    }
                    clone_reason = CloneReason::IdleCoverage;
                    observed == dirs || self.covered_cut.as_ref().is_some_and(|cut| store.covers(cut))
                }) {
                    // Retain the certified cut after metadata-only changes.
                    // Updating its directory witness keeps the idle path cheap.
                    if observed != *dirs {
                        store.db.execute(
                            "UPDATE generations SET dirs=?1 WHERE complete=1 AND generation=(SELECT generation FROM meta WHERE id=1)",
                            [observed],
                        )?;
                    }
                    return Ok(Stats {
                        entries: batch.entries,
                        done: true,
                        complete: true,
                        ..Stats::default()
                    });
                }
            }
            Some(batch)
        } else {
            None
        };
        self.keep_census_wal(&store);
        #[cfg(unix)]
        let before = store.census_files();
        store.db.execute_batch("BEGIN IMMEDIATE")?;
        let result = (|| -> anyhow::Result<Stats> {
            let until = Instant::now() + Duration::from_millis(50);
            collect(&store, until)?;
            let mut s = match scan(&store.db)? {
                Some(s) => s,
                None => {
                    let base = self.covered_cut.as_ref().map_or(0, |cut| cut.generation);
                    // Only returned after COMMIT. A retry or resumed slice
                    // never accounts for the same scan a second time.
                    point_stats.started = Some(if base == 0 {
                        Started::Census(self.next_census)
                    } else {
                        Started::Clone(clone_reason)
                    });
                    begin(&store, base)?
                }
            };
            let mut stats = point_stats;
            if let Some(batch) = idle {
                stats.entries += batch.entries;
                for key in batch.keys {
                    store.db.execute(
                        "INSERT OR IGNORE INTO dirty VALUES(?1,?2)",
                        params![s.generation, key.0],
                    )?;
                }
            }
            let (_, restart) = self.hints(&store, &s, &mut stats)?;
            if restart {
                return Ok(stats);
            }
            let writers = if skip_seeds {
                WriterSeeds(std::cell::OnceCell::from(None))
            } else {
                WriterSeeds::default()
            };
            while stats.entries < STEP_ENTRIES && stats.rows < STEP_ROWS && Instant::now() < until {
                match s.phase {
                    0 => {
                        if s.folder as usize >= storage::BINDING_DIRS.len() + CONTROL_DIRS.len() {
                            s.phase = 1;
                            s.after.clear();
                            self.iterator = None;
                            continue;
                        }
                        let folder = storage::BINDING_DIRS
                            .into_iter()
                            .chain(CONTROL_DIRS)
                            .nth(s.folder as usize)
                            .unwrap();
                        if self.iterator.as_ref().is_none_or(|(generation, index, _)| {
                            *generation != s.generation || *index != s.folder
                        }) {
                            let path = store.root.path.join(folder);
                            match fs::read_dir(&path) {
                                Ok(iter) => self.iterator = Some((s.generation, s.folder, iter)),
                                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                                    s.folder += 1;
                                    continue;
                                }
                                Err(e) => return Err(e.into()),
                            }
                        }
                        let entry = self.iterator.as_mut().unwrap().2.next();
                        stats.entries += 1;
                        match entry {
                            Some(Ok(entry)) => {
                                if folder == "renames"
                                    && entry.path().extension().is_some_and(|v| v == "json")
                                {
                                    s.problems += 1;
                                }
                                if let Some(key) = Key::at(&store.root.path, &entry.path()) {
                                    store.db.prepare_cached("INSERT OR IGNORE INTO queue(generation,source) VALUES(?1,?2)")?
                                        .execute(params![s.generation, key.0])?;
                                }
                            }
                            Some(Err(e)) => return Err(e.into()),
                            None => {
                                s.folder += 1;
                                self.iterator = None;
                            }
                        }
                    }
                    1 => {
                        let names = keys(
                            &store,
                            "SELECT DISTINCT source FROM intents WHERE ?1>=0 AND source>?2 ORDER BY source LIMIT 128",
                            s.generation,
                            &s.after,
                        )?;
                        if names.is_empty() {
                            s.phase = 2;
                            s.after.clear();
                            continue;
                        }
                        for name in names {
                            if stats.entries == STEP_ENTRIES || Instant::now() >= until {
                                break;
                            }
                            store.db.execute(
                                "INSERT OR IGNORE INTO queue VALUES(?1,?2)",
                                params![s.generation, name],
                            )?;
                            s.after = name;
                            stats.entries += 1;
                        }
                    }
                    2 => {
                        let names = keys(
                            &store,
                            "SELECT source FROM queue WHERE generation=?1 AND source>?2 ORDER BY source LIMIT 128",
                            s.generation, &s.after,
                        )?;
                        if names.is_empty() {
                            self.decoders = decode::Pool::default();
                            s.phase += 1;
                            s.after.clear();
                            continue;
                        }
                        if !project_queue(
                            &store, &mut s, names, &mut stats, &writers, &mut self.decoders, until,
                        )? {
                            save(&store, &s)?;
                            return Ok(stats);
                        }
                    }
                    3 => {
                        // Limit the sources examined, including matching ones.
                        // Filtering with NOT EXISTS before LIMIT could scan
                        // the whole catalogue in one slice.
                        let names = store.db.prepare_cached(
                            "SELECT s.source, EXISTS(SELECT 1 FROM queue q
                               WHERE q.generation=?1 AND q.source=s.source)
                             FROM sources s WHERE s.source>?2 ORDER BY s.source LIMIT 128",
                        )?.query_map(params![s.generation, s.after], |r| {
                            Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?))
                        })?.collect::<rusqlite::Result<Vec<_>>>()?;
                        if names.is_empty() {
                            s.phase += 1;
                            s.after.clear();
                            continue;
                        }
                        for (name, visited) in names {
                            if stats.entries == STEP_ENTRIES
                                || stats.rows == STEP_ROWS
                                || Instant::now() >= until
                            {
                                break;
                            }
                            if visited {
                                s.after = name;
                                stats.entries += 1;
                                continue;
                            }
                            let key = Key(name.clone());
                            let item = observe(&store, &key, &mut stats, None);
                            if !project(&store, &mut s, &key, &mut stats, item)? {
                                save(&store, &s)?;
                                return Ok(stats);
                            }
                            s.after = name;
                            stats.entries += 1;
                        }
                    }
                    5 => {
                        let names = keys(
                            &store,
                            "SELECT source FROM dirty WHERE generation=?1 AND source>?2 ORDER BY source LIMIT 128",
                            s.generation,
                            "",
                        )?;
                        if names.is_empty() {
                            s.phase = 4;
                            continue;
                        }
                        for name in names {
                            if stats.entries == STEP_ENTRIES
                                || stats.rows == STEP_ROWS
                                || Instant::now() >= until
                            {
                                break;
                            }
                            let key = Key(name.clone());
                            let item = observe(&store, &key, &mut stats, None);
                            if !project(&store, &mut s, &key, &mut stats, item)? {
                                save(&store, &s)?;
                                return Ok(stats);
                            }
                            store.db.execute(
                                "DELETE FROM dirty WHERE generation=?1 AND source=?2",
                                params![s.generation, name],
                            )?;
                            stats.entries += 1;
                        }
                    }
                    6 => {
                        let mut statement=store.db.prepare_cached("SELECT substr(source,1,257),CASE WHEN length(CAST(seed AS BLOB))<=262144 THEN seed ELSE NULL END,substr(stamp,1,1025) FROM snapshots WHERE generation=?1 AND source>?2 ORDER BY source LIMIT 128")?;
                        let mut query = statement.query(params![s.base, s.after])?;
                        let mut found = false;
                        let mut bytes = 0;
                        while let Some(row) = query.next()? {
                            if stats.entries == STEP_ENTRIES
                                || stats.rows == STEP_ROWS
                                || Instant::now() >= until
                            {
                                break;
                            }
                            let (source, seed, stamp): (String, String, String) =
                                (row.get(0)?, row.get(1)?, row.get(2)?);
                            anyhow::ensure!(
                                source.len() <= 256
                                    && seed.len() <= model::SEED_BYTES
                                    && stamp.len() <= 1024,
                                "Invalid display snapshot clone"
                            );
                            // The clone may span several queries in this one
                            // step. Exhaustion retains this exact phase/cursor;
                            // it never means the base snapshot ended.
                            if seed.len() > (512 << 10) - stats.seed_bytes {
                                save(&store, &s)?;
                                return Ok(stats);
                            }
                            if bytes + source.len() + seed.len() + stamp.len() > 512 << 10 {
                                break;
                            }
                            found = true;
                            bytes += source.len() + seed.len() + stamp.len();
                            stats.seed_bytes += seed.len();
                            Seed::decode(&Key(source.clone()), &seed)?;
                            store.db.execute("INSERT INTO snapshots(generation,source,seed,stamp) VALUES(?1,?2,?3,?4)",params![s.generation,source,seed,stamp])?;
                            s.after = source;
                            stats.entries += 1;
                            stats.rows += 1;
                            stats.cloned_rows += 1;
                        }
                        if !found && stats.rows < STEP_ROWS && Instant::now() < until {
                            s.phase = 5;
                            s.after.clear();
                        }
                    }
                    4 => {
                        let native = self.changes.is_some();
                        let (caught_up, restart) = self.hints(&store, &s, &mut stats)?;
                        if restart {
                            return Ok(stats);
                        }
                        let dirty: bool = store.db.query_row(
                            "SELECT EXISTS(SELECT 1 FROM dirty WHERE generation=?1)",
                            [s.generation],
                            |r| r.get(0),
                        )?;
                        if dirty {
                            s.phase = 5;
                            continue;
                        }
                        if !caught_up {
                            break;
                        }
                        let dirs = directories(&store)?;
                        let gap = gap_stamp(&store)?;
                        let (caught_up, restart) = self.hints(&store, &s, &mut stats)?;
                        if restart {
                            return Ok(stats);
                        }
                        let dirty: bool = store.db.query_row(
                            "SELECT EXISTS(SELECT 1 FROM dirty WHERE generation=?1)",
                            [s.generation],
                            |r| r.get(0),
                        )?;
                        if dirty {
                            s.phase = 5;
                            continue;
                        }
                        if !caught_up || directories(&store)? != dirs || gap_stamp(&store)? != gap {
                            break;
                        }
                        let writes: i64 =
                            store
                                .db
                                .query_row("SELECT writes FROM meta WHERE id=1", [], |r| {
                                    r.get(0)
                                })?;
                        let pending: bool = store.db.query_row(
                            "SELECT EXISTS(SELECT 1 FROM intents)",
                            [],
                            |r| r.get(0),
                        )?;
                        let issues: bool = store.db.query_row(
                            "SELECT EXISTS(SELECT 1 FROM sources WHERE issue IS NOT NULL)",
                            [],
                            |r| r.get(0),
                        )?;
                        let canonical = store.publication_fence()?;
                        stats.complete = s.problems == 0
                            && !issues
                            && !pending
                            && canonical.as_ref().is_none_or(|position| !position.state.pending)
                            && (native || (writes == s.writes && dirs == s.dirs && gap == s.gap));
                        store.db.execute(
                            "UPDATE generations SET complete=?2,dirs=?3,gap=?4,high_water=(SELECT revision FROM meta WHERE id=1) WHERE generation=?1",
                            params![s.generation, i64::from(stats.complete), dirs, gap],
                        )?;
                        if stats.complete {
                            let previous = store.active_cut()?;
                            store.db.execute(
                                "UPDATE meta SET generation=?1,ready=1 WHERE id=1",
                                [s.generation],
                            )?;
                            // Under the publisher gate, certify before COMMIT.
                            // Certified publication stages into a spare slot.
                            stats.published_cut = Some(store.certify(
                                &coverage, canonical, previous.as_ref(), None,
                            )?);
                        }
                        store.db.execute("DELETE FROM scan WHERE id=1", [])?;
                        stats.done = true;
                        break;
                    }
                    _ => anyhow::bail!("Unknown display repair phase"),
                }
            }
            if !stats.done {
                save(&store, &s)?;
            }
            store.verify()?;
            Ok(stats)
        })();
        match result {
            Ok(stats) => {
                store
                    .db
                    .execute_batch("COMMIT")
                    .context("Display repair COMMIT failed")?;
                if stats.done {
                    self.census_reader = None;
                    #[cfg(any(target_os = "linux", target_os = "macos"))]
                    { self.live_proof = None; }
                    self.covered_cut = stats.published_cut.clone().filter(|_| self.changes.is_some());
                    if !stats.complete {
                        self.next_census = CensusReason::Incomplete;
                    }
                }
                #[cfg(unix)]
                if !stats.done && stats.entries != 0 && self.census_reader.is_some() {
                    self.census_pager = before.and_then(|files| store.park_census(&files));
                }
                Ok(stats)
            }
            Err(error) => {
                let _ = store.db.execute_batch("ROLLBACK");
                Err(error)
            }
        }
    }
}
enum RepairMode {
    Reconcile { skip_seeds: bool },
    AbandonedIntents,
}

pub(super) fn settle_abandoned(
    root: &Path,
    state: &mut Option<Background>,
) -> anyhow::Result<Stats> {
    background(root, store::Index::Shared, state, RepairMode::AbandonedIntents)
}

#[cfg(any(test, not(any(target_os = "linux", target_os = "macos"))))]
pub(in crate::state) fn background_at(
    root: &Path,
    state: &mut Option<Background>,
) -> anyhow::Result<Stats> {
    background_for(root, store::Index::Shared, state)
}

#[cfg(any(test, not(any(target_os = "linux", target_os = "macos"))))]
pub(super) fn background_for(
    root: &Path,
    storage: store::Index,
    state: &mut Option<Background>,
) -> anyhow::Result<Stats> {
    background_with_hint(root, storage, state, false)
}

pub(super) fn background_with_hint(
    root: &Path,
    storage: store::Index,
    state: &mut Option<Background>,
    skip_seeds: bool,
) -> anyhow::Result<Stats> {
    background(root, storage, state, RepairMode::Reconcile { skip_seeds })
}

fn background(
    root: &Path,
    storage: store::Index,
    state: &mut Option<Background>,
    mode: RepairMode,
) -> anyhow::Result<Stats> {
    if !enabled(root) {
        *state = None;
        return Ok(Stats::default());
    }
    let canonical = crate::platform::canonical(root)?;
    if state.as_ref().is_none_or(|work| work.root != canonical || work.storage != storage) {
        *state = Some(Background {
            root: canonical,
            storage,
            index: None,
            iterator: None,
            changes: None,
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            prepared: None,
            #[cfg(target_os = "macos")]
            membership: None,
            covered_cut: None,
            next_census: CensusReason::StreamStart,
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            live_proof: None,
            deferred_rename: None,
            decoders: decode::Pool::default(),
            #[cfg(unix)]
            census_pager: None,
            census_reader: None,
            #[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
            before_point_commit: None,
            #[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
            next_point_budget: None,
            #[cfg(all(test, target_os = "linux"))]
            after_idle_drain: None,
            #[cfg(all(test, target_os = "linux"))]
            during_idle_settle: None,
            #[cfg(all(test, target_os = "macos"))]
            before_membership: None,
        });
    }
    let mut result = state.as_mut().unwrap().step(mode);
    if let Err(error) = &result {
        let selected = state.as_ref().unwrap().root.clone();
        // An unexpected step may already have consumed native events. Discard
        // before fallible recovery too: callers other than worker::entry retain
        // their slot on Err. Only typed open contention preserves a prepared batch.
        *state = None;
        if Store::recover(&selected, storage, error)? {
            result = Ok(Stats::default());
        }
    }
    if result.is_err() || (result.as_ref().is_ok_and(|s| s.done) && !changes::qualified()) {
        *state = None;
    }
    result
}
