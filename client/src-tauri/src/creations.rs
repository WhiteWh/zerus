//! New session's background host (SessionCreationController; SessionsWindow.cpp:1509-1593,
//! 3020-3070). One worker owns the core queue. Journal writes are ordered on
//! another thread; calls, launches and bounded binding reads run on blocking
//! jobs. Every acknowledgement returns to the queue, never to a second owner.
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender, SyncSender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use chrono::{Local, TimeZone};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
use zerus_client_core::creation::{
    self, BindingListing, BindingSession, Creations, Effect, Journal, Remember,
};
use zerus_client_core::launch::{self, Launch, Project};
use zerus_client_core::paths::{self, Style};
use zerus_client_core::swarm::{self, edit::Intent};
use zerus_client_core::{worktrees, Change, ComputerId};

const PARK: Duration = Duration::from_millis(100);
const FLUSH: Duration = Duration::from_secs(2);
const STOPPED: &str = "Session creation stopped.";
const RECOVERY_UNAVAILABLE: &str =
    "This creation is not eligible for separate worktree receipt recovery.";
const CAPTURE_PAUSED: &str = "Session creation is paused while its original journal is preserved.";
fn interrupted(detail: &str) -> String {
    format!("{}\n{detail}", creation::INTERRUPTED)
}

type Job = Box<dyn FnOnce() + Send>;
/// A service transport for one creation kind. `None` sends the call down the
/// unchanged direct path: only a completed probe that finds no support for
/// that kind on the selected service answers it.
type ServiceClone =
    Arc<dyn Fn(&str, &Value, bool, bool, &AtomicBool) -> Option<creation::Answer> + Send + Sync>;
/// A local detached launch through the desktop service: its id, the exact
/// durable launch checkpoint, whether it is this host's fresh Submit, and the
/// shutdown flag.
type ServiceLaunch = Arc<
    dyn Fn(&str, &Value, bool, &AtomicBool) -> crate::desktop_service::creation_launch::LaunchAnswer
        + Send
        + Sync,
>;
/// Read-only result of one original; no consent or dispatch path.
type ServiceLaunchLookup = Arc<
    dyn Fn(
            &str,
            &Value,
            &AtomicBool,
        ) -> Option<crate::desktop_service::creation_launch::LaunchAnswer>
        + Send
        + Sync,
>;
type JournalWriter = Arc<dyn Fn(&Path, &[u8]) -> bool + Send + Sync>;
type LaunchSession = Arc<dyn Fn(&Value) -> Result<(), String> + Send + Sync>;
type Recover = Arc<dyn Fn(&RecoveryTarget) -> Result<Value, String> + Send + Sync>;

/// Selected entirely from the native journal. Confirmation cannot follow an
/// alias change, another computer, or a later refusal on the same card.
#[derive(Clone, Debug, PartialEq, Eq)]
struct RecoveryTarget {
    computer: ComputerId,
    expected_machine: String,
    refusal_id: String,
}

impl RecoveryTarget {
    fn of(op: &Value, local_mac: bool) -> Option<Self> {
        let host = text(op, "host");
        let expected = text(op, "expected_machine");
        if !creation::receipt_recovery_eligible(op)
            || !creation::canonical_uuid(expected)
            || !(host.is_empty() && local_mac || zerus_client_core::fleet::valid_alias(host))
        {
            return None;
        }
        Some(Self {
            computer: ComputerId::from(host),
            expected_machine: expected.into(),
            refusal_id: text(op, "worktree_refusal_id").into(),
        })
    }
}

type ReadBinding = Arc<dyn Fn(&ComputerId) -> Result<BindingListing, String> + Send + Sync>;
type WatchBinding = Arc<dyn Fn(&ComputerId, &[String]) -> Option<BindingListing> + Send + Sync>;
type Resolve = Arc<dyn Fn(&mut Value, &Value) -> Result<(), String> + Send + Sync>;
type Bind =
    Arc<dyn Fn(&Value, &BindingSession, &mut BoundEdits) -> Result<bool, String> + Send + Sync>;

#[derive(Default)]
struct BoundEdits {
    folder_id: String,
    folder_attempted: bool,
    move_attempted: bool,
}

enum BindWait {
    Member,
    Readiness(Option<String>),
}

struct PendingBinding {
    operation: Value,
    session: BindingSession,
    edits: BoundEdits,
    waiting: Option<BindWait>,
}

fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value.lock().unwrap_or_else(PoisonError::into_inner)
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn flag(value: &Value, key: &str) -> bool {
    value.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_secs() as i64)
}

/// The wire shapes are shared with New session Task 6.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum Admission {
    Admitted { admitted: String },
    Refused { refused: String },
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CreationAction {
    Resume,
    Check,
    Stop,
    Hide,
    Show,
}

/// Only the five most recent distinct prior stages go to the list. The
/// selected card can still request the complete, bounded diagnostic text.
#[derive(Clone, Debug, PartialEq, Serialize)]
struct CreationStep {
    at: i64,
    caption: &'static str,
}

fn previous_steps(operation: &Value) -> Vec<CreationStep> {
    let mut previous = Vec::new();
    let mut last = text(operation, "state");
    for step in operation["history"]
        .as_array()
        .into_iter()
        .flatten()
        .rev()
        .take(creation::HISTORY)
    {
        let state = text(step, "state");
        if state.is_empty() || state == last {
            continue;
        }
        last = state;
        previous.push(CreationStep {
            at: step["at"].as_i64().unwrap_or_default(),
            caption: creation::caption(state),
        });
        if previous.len() == 5 {
            break;
        }
    }
    previous.reverse();
    previous
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct CreationCard {
    id: String,
    launch_id: String,
    tag: String,
    state: String,
    caption: String,
    error: String,
    created: i64,
    updated: i64,
    group: String,
    project: String,
    destination: String,
    branch: String,
    previous_steps: Vec<CreationStep>,
    host: String,
    machine: String,
    cmd: String,
    account: String,
    target: String,
    show_pending: bool,
    launch_dispatched: bool,
    stop_requested: bool,
    worktree_receipts: bool,
    worktree_pending: bool,
    worktree_fenced: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    worktree_refusal_id: Option<String>,
    worktree_recovery: bool,
    worktree_store_ready: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    worktree_recovery_error: Option<String>,
    can_resume: bool,
    can_edit: bool,
    bound_session: String,
}

impl CreationCard {
    fn of(id: &str, operation: &Value, can_edit: bool, local_mac: bool) -> Self {
        Self {
            id: id.into(),
            launch_id: text(operation, "launch_id").into(),
            tag: text(operation, "tag").into(),
            state: text(operation, "state").into(),
            caption: creation::caption(text(operation, "state")).into(),
            error: text(operation, "error").into(),
            created: operation["created"].as_i64().unwrap_or_default(),
            updated: operation["updated"]
                .as_i64()
                .filter(|time| *time > 0)
                .unwrap_or_else(|| operation["created"].as_i64().unwrap_or_default()),
            group: text(operation, "group").into(),
            project: text(
                operation,
                if flag(operation, "new_project") {
                    "project_name"
                } else {
                    "group_name"
                },
            )
            .into(),
            destination: text(operation, "destination").into(),
            branch: text(operation, "branch").into(),
            previous_steps: previous_steps(operation),
            host: text(operation, "host").into(),
            machine: text(operation, "machine").into(),
            cmd: text(operation, "cmd").into(),
            account: text(operation, "account").into(),
            target: text(operation, "target").into(),
            show_pending: flag(operation, "show_pending"),
            launch_dispatched: flag(operation, "launch_dispatched"),
            stop_requested: flag(operation, "stop_requested"),
            worktree_receipts: flag(operation, "worktree_receipts"),
            worktree_pending: !text(operation, "worktree_id").is_empty()
                && !flag(operation, "worktree_done"),
            worktree_fenced: operation["worktree_future_fence"].as_str()
                == operation["worktree_id"].as_str()
                && !text(operation, "worktree_id").is_empty(),
            worktree_refusal_id: operation["worktree_refusal_id"].as_str().map(str::to_owned),
            worktree_recovery: RecoveryTarget::of(operation, local_mac).is_some(),
            worktree_store_ready: flag(operation, "worktree_store_ready"),
            worktree_recovery_error: operation["worktree_recovery_error"]
                .as_str()
                .map(str::to_owned),
            can_resume: creation::can_resume(operation),
            can_edit,
            bound_session: text(operation, "bound_session").into(),
        }
    }
}

/// All effects are replaceable in tests; production uses the core's real
/// guarded calls and terminal launcher, never a stand-in.
struct Services {
    allowed: bool,
    clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    ids: Arc<dyn Fn() -> String + Send + Sync>,
    write: JournalWriter,
    call: Arc<dyn Fn(&creation::Call) -> creation::Answer + Send + Sync>,
    recover: Recover,
    recovery_mac: bool,
    service_clone: Option<ServiceClone>,
    /// The same native intent shape for the worktree leaf, never shared state.
    service_worktree: Option<ServiceClone>,
    service_worktree_cancel: Option<ServiceClone>,
    /// Local detached launches of the closed agent set, in desktop-service
    /// mode only; every other launch keeps `launch`.
    service_launch: Option<ServiceLaunch>,
    service_launch_lookup: Option<ServiceLaunchLookup>,
    launch: LaunchSession,
    binding: ReadBinding,
    watch: WatchBinding,
    online: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    resolve: Resolve,
    bind: Bind,
    readiness: Arc<dyn Fn() -> Option<String> + Send + Sync>,
    remember: Arc<dyn Fn(&Remember) + Send + Sync>,
    emit: Arc<dyn Fn(Value) + Send + Sync>,
    spawn: Arc<dyn Fn(Job) + Send + Sync>,
}

#[derive(Default)]
struct Cache {
    operations: BTreeMap<String, Value>,
    cards: BTreeMap<String, CreationCard>,
}

enum Input {
    Submit(Value, Option<String>, SyncSender<Admission>),
    Action(String, CreationAction, SyncSender<Result<(), String>>),
    Recover(String, RecoveryTarget, SyncSender<Result<(), String>>),
    Catalog,
    Flush(SyncSender<()>),
    #[cfg(all(test, unix))]
    Barrier(Job, SyncSender<()>),
}

enum Done {
    Written(u64, bool),
    Called(u64, creation::Answer),
    Recovered(creation::StoreRecovery),
    Launched(String, String, bool, Result<(), String>),
    /// A fresh launch the selected service definitively does not offer.
    LaunchUnsent(String, String),
    LaunchFailed(String, String),
    LaunchLookup(
        String,
        Option<crate::desktop_service::creation_launch::LaunchAnswer>,
    ),
    Binding(String, Result<BindingListing, String>),
}

enum Write {
    Journal(u64, Vec<u8>, Option<Remember>),
    Flush(SyncSender<()>),
}

struct Shared {
    input: SyncSender<Input>,
    cache: Arc<Mutex<Cache>>,
    catalog: Arc<AtomicBool>,
    quitting: Arc<AtomicBool>,
    recovery_mac: bool,
    clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    catalog_observer: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

/// Clones share the sole queue worker. The cached reads never do I/O.
#[derive(Clone)]
pub struct CreationHost(Arc<Shared>);

impl CreationHost {
    fn new(file: PathBuf, services: Services) -> Self {
        Self::new_with_capture(file, services, None)
    }
    fn new_with_capture(
        file: PathBuf,
        services: Services,
        capture: Option<Arc<zerus_client_core::migration::preload::Capture>>,
    ) -> Self {
        let services = Arc::new(services);
        let (input, received) = mpsc::sync_channel(128);
        let (done, finished) = mpsc::channel();
        let (writer, writes) = mpsc::sync_channel(8);
        let cache = Arc::new(Mutex::new(Cache::default()));
        let catalog = Arc::new(AtomicBool::new(false));
        let quitting = Arc::new(AtomicBool::new(false));
        let host = Self(Arc::new(Shared {
            input,
            cache: Arc::clone(&cache),
            catalog: Arc::clone(&catalog),
            quitting: Arc::clone(&quitting),
            recovery_mac: services.recovery_mac,
            clock: Arc::clone(&services.clock),
            catalog_observer: Mutex::new(None),
        }));
        let writing = Arc::clone(&services);
        let written = done.clone();
        let journal_path: Arc<std::sync::OnceLock<PathBuf>> = Arc::new(std::sync::OnceLock::new());
        let path = journal_path.clone();
        let writing_capture = capture.clone();
        std::thread::Builder::new()
            .name("zerus-creation-journal".into())
            .spawn(move || {
                for message in writes {
                    match message {
                        Write::Journal(write, bytes, remember) => {
                            let ok = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                let Some(path) = path.get() else {
                                    return false;
                                };
                                if writing_capture
                                    .as_ref()
                                    .is_some_and(|c| c.live_path().as_ref() != Ok(path))
                                {
                                    return false;
                                }
                                (writing.write)(path, &bytes)
                            }))
                            .unwrap_or(false);
                            if ok {
                                if let Some(remember) = remember {
                                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(
                                        || (writing.remember)(&remember),
                                    ));
                                }
                            }
                            let _ = written.send(Done::Written(write, ok));
                        }
                        Write::Flush(answer) => {
                            let _ = answer.send(());
                        }
                    }
                }
            })
            .expect("the creation journal thread starts");
        std::thread::Builder::new()
            .name("zerus-creations".into())
            .spawn(move || {
                let clock = Arc::clone(&services.clock);
                let ids = Arc::clone(&services.ids);
                let mut worker = Worker {
                    queue: Creations::new(move || clock(), move || ids()),
                    services,
                    done,
                    writer,
                    cache,
                    catalog,
                    polls: BTreeMap::new(),
                    pending: BTreeMap::new(),
                    shutdown: quitting,
                    quitting: false,
                    loaded: false,
                    fresh_creations: BTreeSet::new(),
                    fresh_worktrees: BTreeSet::new(),
                    fresh_launches: BTreeSet::new(),
                    recovering: BTreeSet::new(),
                    launch_lookup_running: false,
                    chains: BTreeMap::new(),
                    #[cfg(all(test, unix))]
                    barrier: None,
                };
                // The ORIGINAL owner is the only worker allowed to open the
                // live journal after the immutable pre-load archive is durable.
                let load_once = |worker: &mut Worker| {
                    worker.stop_if_requested();
                    if worker.loaded || worker.quitting {
                        return;
                    }
                    let selected = if let Some(capture) = &capture {
                        if !capture.take_retry() || capture.prepare().is_err() {
                            return;
                        }
                        let Ok(path) = capture.live_path() else {
                            return;
                        };
                        path
                    } else {
                        file.clone()
                    };
                    worker.stop_if_requested();
                    if worker.quitting {
                        return;
                    }
                    let _ = journal_path.set(selected.clone());
                    worker.loaded = true;
                    let effects = worker.queue.load(load(&selected));
                    let loaded: Vec<_> = worker
                        .queue
                        .operations()
                        .keys()
                        .map(|id| Effect::Changed { id: id.clone() })
                        .collect();
                    worker.refresh_cache(&loaded);
                    worker.effects(effects);
                };
                load_once(&mut worker);
                loop {
                    worker.stop_if_requested();
                    load_once(&mut worker);
                    while let Ok(done) = finished.try_recv() {
                        worker.stop_if_requested();
                        if !worker.quitting {
                            worker.finished(done);
                        }
                    }
                    match received.recv_timeout(PARK) {
                        Ok(message) => worker.input(message),
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                        Err(mpsc::RecvTimeoutError::Disconnected) => {
                            worker.queue.quit();
                            break;
                        }
                    }
                    if !worker.quitting && worker.loaded {
                        // Catalog wakeups coalesce; reads and reconciliation are
                        // bounded by the 128-operation queue, never the full fleet.
                        let changed = worker.catalog.swap(false, Ordering::AcqRel);
                        worker.reconcile_pending(changed);
                        worker.poll(changed);
                    }
                    // A fixture phase ends after this pass's reconciliation,
                    // then after its ordered journal writes. An input reply
                    // alone precedes reconciliation and is not such a fence.
                    #[cfg(all(test, unix))]
                    if let Some(answer) = worker.barrier.take() {
                        let _ = worker.writer.send(Write::Flush(answer));
                    }
                }
            })
            .expect("the creation worker starts");
        host
    }

    /// Cheap filter for the source drain's pre-push callback.
    pub(crate) fn observes(change: &Change) -> bool {
        matches!(
            change,
            Change::Upsert { .. }
                | Change::Replace { .. }
                | Change::Remove { .. }
                | Change::Computer { .. }
                | Change::Machine { .. }
                | Change::Organization { .. }
        )
    }

    /// Signals only after the source drain applied the change to its mirror.
    /// It never waits for the worker, journal or an organization lock.
    pub(crate) fn on_catalog(&self, callback: Arc<dyn Fn() + Send + Sync>) {
        *lock(&self.0.catalog_observer) = Some(callback);
    }
    pub(crate) fn phase(&self, id: &str) -> Option<String> {
        lock(&self.0.cache)
            .operations
            .get(id)
            .map(|v| text(v, "state").into())
    }
    pub(crate) fn catalog_changed(&self) {
        let observer = lock(&self.0.catalog_observer).clone();
        if let Some(observer) = observer {
            observer();
        }
        if !self.0.catalog.swap(true, Ordering::AcqRel) {
            let _ = self.0.input.try_send(Input::Catalog);
        }
    }

    #[cfg(all(test, unix))]
    fn observe(&self, change: &Change) {
        if Self::observes(change) {
            self.catalog_changed();
        }
    }

    fn submit(&self, plan: Value) -> Result<Admission, String> {
        self.submit_plan(plan, None)
    }
    pub(crate) fn submit_reserved(&self, plan: Value, id: String) -> Result<Admission, String> {
        self.submit_plan(plan, Some(id))
    }
    fn submit_plan(&self, plan: Value, id: Option<String>) -> Result<Admission, String> {
        let (send, answer) = mpsc::sync_channel(1);
        self.0
            .input
            .send(Input::Submit(plan, id, send))
            .map_err(|_| STOPPED.to_owned())?;
        answer.recv().map_err(|_| STOPPED.to_owned())
    }

    pub fn view(&self) -> Vec<CreationCard> {
        let mut cards: Vec<_> = lock(&self.0.cache)
            .cards
            .values()
            .filter(|card| card.state != "bound")
            .cloned()
            .collect();
        cards.sort_by(|a, b| b.created.cmp(&a.created).then_with(|| b.id.cmp(&a.id)));
        cards
    }

    fn details(&self, id: &str) -> Option<String> {
        let operation = lock(&self.0.cache).operations.get(id)?.clone();
        Some(creation::details(
            &operation,
            (self.0.clock)(),
            &|at, stamp| {
                Local
                    .timestamp_opt(at, 0)
                    .single()
                    .map(|time| match stamp {
                        creation::Stamp::Created => time.format("%Y-%m-%dT%H:%M:%S").to_string(),
                        creation::Stamp::Step => time.format("%H:%M:%S").to_string(),
                    })
                    .unwrap_or_default()
            },
        ))
    }

    fn plan(&self, id: &str) -> Option<Value> {
        let cache = lock(&self.0.cache);
        cache
            .cards
            .get(id)?
            .can_edit
            .then(|| cache.operations.get(id).cloned())
            .flatten()
    }

    fn action(&self, id: String, action: CreationAction) -> Result<(), String> {
        let (send, answer) = mpsc::sync_channel(1);
        self.0
            .input
            .send(Input::Action(id, action, send))
            .map_err(|_| STOPPED.to_owned())?;
        answer.recv().map_err(|_| STOPPED.to_owned())?
    }

    fn recovery_operation(&self, id: &str) -> Result<RecoveryTarget, String> {
        lock(&self.0.cache)
            .operations
            .get(id)
            .and_then(|op| RecoveryTarget::of(op, self.0.recovery_mac))
            .ok_or_else(|| RECOVERY_UNAVAILABLE.into())
    }

    fn recover(&self, id: String, target: RecoveryTarget) -> Result<(), String> {
        if self.recovery_operation(&id)? != target {
            return Err(RECOVERY_UNAVAILABLE.into());
        }
        let (send, answer) = mpsc::sync_channel(1);
        self.0
            .input
            .send(Input::Recover(id, target, send))
            .map_err(|_| STOPPED.to_owned())?;
        answer.recv().map_err(|_| STOPPED.to_owned())?
    }

    #[cfg(all(test, unix))]
    fn flush_journal_for_test(&self) -> bool {
        self.arrange_for_test(|| {})
    }

    /// Publish one fixture phase inside the original queue worker's turn,
    /// before it reads readiness or consumes the coalesced catalog wake.
    #[cfg(all(test, unix))]
    fn arrange_for_test(&self, arrange: impl FnOnce() + Send + 'static) -> bool {
        let (send, answer) = mpsc::sync_channel(1);
        if self
            .0
            .input
            .send(Input::Barrier(Box::new(arrange), send))
            .is_err()
        {
            return false;
        }
        answer.recv_timeout(Duration::from_secs(2)).is_ok()
    }

    fn flush(&self, limit: Duration) -> bool {
        self.0.quitting.store(true, Ordering::Release);
        let (send, answer) = mpsc::sync_channel(1);
        // Exit must remain bounded even when the worker is stalled. A full
        // channel leaves the durable barrier and recovery journal in charge.
        self.0.input.try_send(Input::Flush(send)).is_ok() && answer.recv_timeout(limit).is_ok()
    }
}

fn load(path: &Path) -> Journal {
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Journal::Missing,
        Err(_) => return Journal::Unreadable,
    };
    let mut bytes = Vec::new();
    match file
        .take(creation::JOURNAL_LIMIT as u64 + 1)
        .read_to_end(&mut bytes)
    {
        Ok(_) => Journal::Bytes(bytes),
        Err(_) => Journal::Unreadable,
    }
}

#[derive(Default)]
struct Poll {
    watched: bool,
    running: bool,
    force: bool,
    last: Option<Instant>,
}

struct Worker {
    queue: Creations,
    services: Arc<Services>,
    done: Sender<Done>,
    writer: SyncSender<Write>,
    cache: Arc<Mutex<Cache>>,
    catalog: Arc<AtomicBool>,
    polls: BTreeMap<String, Poll>,
    pending: BTreeMap<String, PendingBinding>,
    shutdown: Arc<AtomicBool>,
    quitting: bool,
    loaded: bool,
    fresh_creations: BTreeSet<String>,
    /// Consumed once by a fresh worktree intent, separately from clone's.
    fresh_worktrees: BTreeSet<String>,
    /// Submits (direct or task Start) whose first launch may be a fresh
    /// service intent, consumed once.
    fresh_launches: BTreeSet<String>,
    recovering: BTreeSet<String>,
    /// At most one explicit original-result read, independent of dispatch.
    launch_lookup_running: bool,
    /// One explicit Continue setup's chain per creation
    /// (zerus-5wmh.66.4.3.9); see [`Chain`].
    chains: BTreeMap<String, Chain>,
    #[cfg(all(test, unix))]
    barrier: Option<SyncSender<()>>,
}

/// A creation's service steps, in the reducer's order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Step {
    Clone,
    Worktree,
    Launch,
}

/// The reviewed plan's fixed choices: none of these changes while a creation
/// runs, so any difference means another plan.
const CHAIN_PLAN: [&str; 15] = [
    "host",
    "machine",
    "cmd",
    "tag",
    "account",
    "model",
    "effort",
    "source",
    "url",
    "repository_name",
    "branch",
    "terminal",
    "swarm",
    "auto",
    "repository",
];

fn chain_plan(operation: &Value) -> Value {
    Value::Object(
        CHAIN_PLAN
            .iter()
            .map(|key| ((*key).to_owned(), operation[*key].clone()))
            .collect(),
    )
}

/// One explicit Continue setup's authority over the remaining clone,
/// worktree and launch steps of that creation and its reviewed plan, in order
/// (zerus-5wmh.66.4.3.9). It is one process-local original, never persisted
/// or supplied by the renderer; restart, recovery, import, reconnect and a
/// replayed Continue cannot reconstruct it. Each step consumes its own
/// binding (kind, step ID, revision and plan) before its own intent, which
/// still needs fresh native proof and current lease and service checks after
/// BEGIN. The chain moves forward only after the preceding consumed step's
/// definite success; a mismatch discards it, and a creation that stops
/// (Failed, Unknown, stopped, recovering or bound) or is cancelled discards
/// it too.
struct Chain {
    /// The revision the Continue produced: every step is dispatched later.
    revision: i64,
    plan: Value,
    /// The clone and worktree requests found at the Continue (empty or
    /// finished): a consented step never reuses one.
    clone: String,
    worktree: String,
    /// The launch ID reserved before the Continue: the only launch covered.
    launch: String,
    /// The latest step consumed.
    reached: Option<Step>,
}

impl Chain {
    fn new(operation: &Value) -> Self {
        Self {
            revision: operation["revision"].as_i64().unwrap_or(i64::MAX),
            plan: chain_plan(operation),
            clone: text(operation, "clone_id").into(),
            worktree: text(operation, "worktree_id").into(),
            launch: text(operation, "launch_id").into(),
            reached: None,
        }
    }

    /// Whether this chain authorizes `kind`'s step `request` of `operation`.
    fn allows(&self, kind: Step, operation: &Value, request: &str) -> bool {
        let succeeded = match self.reached {
            None => true,
            Some(reached) if reached >= kind => false,
            Some(Step::Clone) => flag(operation, "clone_done"),
            Some(Step::Worktree) => flag(operation, "worktree_done"),
            Some(Step::Launch) => false,
        };
        succeeded
            && operation["revision"].as_i64().unwrap_or(-1) > self.revision
            && chain_plan(operation) == self.plan
            && match kind {
                Step::Clone => !request.is_empty() && request != self.clone,
                Step::Worktree => !request.is_empty() && request != self.worktree,
                Step::Launch => !self.launch.is_empty() && request == self.launch,
            }
    }
}

/// Consumes `kind`'s binding from this creation's chain: true when the chain
/// authorizes this exact step. Any mismatch discards the remainder.
fn chain_step(
    chains: &mut BTreeMap<String, Chain>,
    id: &str,
    kind: Step,
    operation: &Value,
    request: &str,
) -> bool {
    let Some(chain) = chains.get_mut(id) else {
        return false;
    };
    if chain.allows(kind, operation, request) {
        chain.reached = Some(kind);
        true
    } else {
        chains.remove(id);
        false
    }
}

struct Placement(Resolve);
impl creation::Placement for Placement {
    fn resolve(&mut self, plan: &mut Value, evidence: &Value) -> Result<(), String> {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (self.0)(plan, evidence)))
            .unwrap_or_else(|_| Err(interrupted("The project placement worker panicked.")))
    }
}

impl Worker {
    fn stop_if_requested(&mut self) {
        if self.shutdown.load(Ordering::Acquire) {
            self.quitting = true;
            self.queue.quit();
            self.pending.clear();
            self.fresh_creations.clear();
            self.fresh_worktrees.clear();
            self.fresh_launches.clear();
            self.recovering.clear();
            self.chains.clear();
        }
    }

    fn input(&mut self, message: Input) {
        self.stop_if_requested();
        match message {
            Input::Submit(plan, id, answer) => {
                // A reserved identity comes only from the task executor's
                // Start (the same New session button, an explicit native
                // command): fresh consent for its clone, worktree and launch
                // like a direct Submit.
                let (result, effects) = if self.quitting || !self.loaded || !self.services.allowed {
                    (
                        Err(if self.quitting {
                            STOPPED
                        } else if !self.loaded {
                            CAPTURE_PAUSED
                        } else {
                            crate::newsession::REPLAY_NEEDS_HGS
                        }
                        .into()),
                        Vec::new(),
                    )
                } else {
                    match id {
                        Some(id) => self.queue.submit_reserved(plan, &id),
                        None => self.queue.submit(plan),
                    }
                };
                if self.services.service_clone.is_some() {
                    if let Ok(id) = &result {
                        self.fresh_creations.insert(id.clone());
                    }
                }
                if self.services.service_worktree.is_some() {
                    if let Ok(id) = &result {
                        self.fresh_worktrees.insert(id.clone());
                    }
                }
                if self.services.service_launch.is_some() {
                    if let Ok(id) = &result {
                        self.fresh_launches.insert(id.clone());
                    }
                }
                self.effects(effects);
                let _ = answer.send(match result {
                    Ok(admitted) => Admission::Admitted { admitted },
                    Err(refused) => Admission::Refused { refused },
                });
            }
            Input::Action(id, action, answer) => {
                if !self.loaded {
                    let _ = answer.send(Err(CAPTURE_PAUSED.into()));
                    return;
                }
                if self.quitting
                    || self
                        .queue
                        .operation(&id)
                        .is_none_or(|operation| text(operation, "state") == "bound")
                {
                    let _ = answer.send(Err("This creation has already been resolved.".into()));
                    return;
                }
                if !self.services.allowed
                    && matches!(action, CreationAction::Resume | CreationAction::Check)
                {
                    let _ = answer.send(Err(crate::newsession::REPLAY_NEEDS_HGS.into()));
                    return;
                }
                if matches!(action, CreationAction::Check) {
                    let operation = self.queue.operation(&id).unwrap();
                    self.polls
                        .entry(text(operation, "host").into())
                        .or_default()
                        .force = true;
                }
                let effects = match action {
                    CreationAction::Resume => {
                        // Only a Resume the reducer applies, which requires
                        // definite clone and worktree predecessors and no
                        // dispatched launch, starts a chain for the remaining
                        // steps. A replayed or refused Resume grants nothing.
                        let before = self.queue.operation(&id).map(|o| o["revision"].clone());
                        let effects = self.queue.resume(&id);
                        match self.queue.operation(&id) {
                            Some(operation)
                                if text(operation, "state") == "queued"
                                    && before.as_ref() != Some(&operation["revision"]) =>
                            {
                                self.chains.insert(id.clone(), Chain::new(operation));
                            }
                            _ => {}
                        }
                        effects
                    }
                    CreationAction::Check => self.queue.check(&id),
                    CreationAction::Stop => {
                        self.chains.remove(&id);
                        self.queue.stop(&id)
                    }
                    CreationAction::Hide => self.queue.hide(&id),
                    CreationAction::Show => self.queue.show(&id),
                };
                self.effects(effects);
                if matches!(action, CreationAction::Check) {
                    self.check_launch(&id);
                }
                let _ = answer.send(Ok(()));
            }
            Input::Recover(id, target, answer) => {
                if !self.loaded {
                    let _ = answer.send(Err(CAPTURE_PAUSED.into()));
                    return;
                }
                let current = self
                    .queue
                    .operation(&id)
                    .and_then(|op| RecoveryTarget::of(op, self.services.recovery_mac));
                if !self.services.allowed
                    || current.as_ref() != Some(&target)
                    || !self.recovering.insert(id.clone())
                {
                    let _ = answer.send(Err(RECOVERY_UNAVAILABLE.into()));
                    return;
                }
                let services = Arc::clone(&self.services);
                let done = self.done.clone();
                (self.services.spawn)(Box::new(move || {
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        (services.recover)(&target)
                    }))
                    .unwrap_or_else(|_| Err(interrupted("The worktree recovery worker panicked.")));
                    let _ = done.send(Done::Recovered(creation::StoreRecovery {
                        id,
                        refusal_id: target.refusal_id,
                        result,
                    }));
                }));
                let _ = answer.send(Ok(()));
            }
            #[cfg(all(test, unix))]
            Input::Barrier(arrange, answer) => {
                arrange();
                self.barrier = Some(answer);
            }
            Input::Catalog => {}
            Input::Flush(answer) => {
                self.quitting = true;
                self.queue.quit();
                let _ = self.writer.send(Write::Flush(answer));
            }
        }
    }

    fn refresh_cache(&self, effects: &[Effect]) {
        let mut cache = lock(&self.cache);
        for id in effects
            .iter()
            .filter_map(|effect| match effect {
                Effect::Changed { id } => Some(id),
                _ => None,
            })
            .collect::<BTreeSet<_>>()
        {
            if let Some(operation) = self.queue.operation(id) {
                let card = CreationCard::of(
                    id,
                    operation,
                    self.queue.can_edit(id),
                    self.services.recovery_mac,
                );
                cache.operations.insert(id.clone(), operation.clone());
                cache.cards.insert(id.clone(), card);
            }
        }
    }

    fn check_launch(&mut self, id: &str) {
        if self.launch_lookup_running || self.shutdown.load(Ordering::Acquire) {
            return;
        }
        let Some(lookup) = self.services.service_launch_lookup.clone() else {
            return;
        };
        let Some(operation) = self.queue.operation(id).cloned().filter(|o| {
            flag(o, "launch_dispatched") && matches!(text(o, "state"), "unknown" | "recover")
        }) else {
            return;
        };
        self.launch_lookup_running = true;
        let id = id.to_owned();
        let shutdown = self.shutdown.clone();
        let done = self.done.clone();
        (self.services.spawn)(Box::new(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                lookup(&id, &operation, &shutdown)
            }))
            .ok()
            .flatten();
            let _ = done.send(Done::LaunchLookup(
                text(&operation, "launch_id").into(),
                result,
            ));
        }));
    }

    fn effects(&mut self, effects: Vec<Effect>) {
        if !self.loaded {
            return;
        }
        if effects.is_empty() {
            return;
        }
        self.refresh_cache(&effects);
        for effect in effects {
            match effect {
                Effect::Write {
                    write,
                    bytes,
                    remember,
                } => {
                    let _ = self.writer.send(Write::Journal(write, bytes, remember));
                }
                Effect::Changed { id } => {
                    // A creation that stopped (Failed, Unknown, stopped,
                    // recovering or bound) discards every unused consent,
                    // its Submit's included: only a new explicit Continue
                    // grants one again.
                    if self.queue.operation(&id).is_some_and(|operation| {
                        matches!(
                            text(operation, "state"),
                            "failed"
                                | "unknown"
                                | "stopped"
                                | "storage_error"
                                | "recover"
                                | "bound"
                        )
                    }) {
                        self.fresh_creations.remove(&id);
                        self.fresh_worktrees.remove(&id);
                        self.fresh_launches.remove(&id);
                        self.chains.remove(&id);
                    }
                    let card = lock(&self.cache).cards.get(&id).cloned();
                    if let Some(card) = card {
                        (self.services.emit)(serde_json::to_value(card).unwrap());
                    }
                }
                Effect::Removed { id } => {
                    self.fresh_creations.remove(&id);
                    self.fresh_worktrees.remove(&id);
                    self.fresh_launches.remove(&id);
                    self.chains.remove(&id);
                    self.pending.remove(&id);
                    let mut cache = lock(&self.cache);
                    cache.operations.remove(&id);
                    cache.cards.remove(&id);
                    drop(cache);
                    (self.services.emit)(json!({"id": id, "removed": true}));
                }
                Effect::Call { flight, call } => {
                    if self.shutdown.load(Ordering::Acquire) || !self.services.allowed {
                        continue;
                    }
                    let shutdown = Arc::clone(&self.shutdown);
                    let services = Arc::clone(&self.services);
                    let done = self.done.clone();
                    let clone_call = self.services.service_clone.as_ref().and_then(|sender| {
                        let creation::Call::Repository {
                            host,
                            action,
                            request_id,
                            ..
                        } = &call
                        else {
                            return None;
                        };
                        // Only a local destination uses the desktop-service
                        // clone callback. A remote host keeps its guarded
                        // native route (repository.rs) with --expect-machine.
                        if !host.is_empty() {
                            return None;
                        }
                        if !matches!(
                            action,
                            zerus_client_core::repository::Action::Clone
                                | zerus_client_core::repository::Action::Status
                        ) {
                            return None;
                        }
                        let mut originals =
                            self.queue.operations().iter().filter(|(_, value)| {
                                value["clone_id"].as_str() == Some(request_id)
                            });
                        let original = originals
                            .next()
                            .map(|(id, value)| (id.clone(), value.clone()));
                        if originals.next().is_some() {
                            return Some(Err(()));
                        }
                        let Some((id, value)) = original else {
                            return Some(Err(()));
                        };
                        let wait = *action == zerus_client_core::repository::Action::Clone;
                        // Consume BEFORE scheduling any helper. Even a lost
                        // response or later Resume never sends this ID again.
                        let fresh = wait
                            && (self.fresh_creations.remove(&id)
                                | chain_step(
                                    &mut self.chains,
                                    &id,
                                    Step::Clone,
                                    &value,
                                    request_id,
                                ));
                        Some(Ok((sender.clone(), id, value, fresh, wait)))
                    });
                    // A local receipt-backed checkout and its status reads go
                    // to the service, including explicit cancellation of its
                    // exact original. Remote calls retain their native route.
                    let clone_call = clone_call.or_else(|| {
                        let cancel = matches!(&call, creation::Call::WorktreeReceipt { host, action, .. } if host.is_empty() && action == "cancel");
                        let sender = if cancel { self.services.service_worktree_cancel.as_ref()? } else { self.services.service_worktree.as_ref()? };
                        let (request_id, wait) = match &call {
                            creation::Call::CreateWorktree {
                                host,
                                request_id,
                                receipt: true,
                                ..
                            } if host.is_empty() => (request_id, true),
                            creation::Call::WorktreeReceipt {
                                host,
                                action,
                                request_id,
                                ..
                            } if host.is_empty() && matches!(action.as_str(), "status" | "cancel") => (request_id, false),
                            _ => return None,
                        };
                        let mut originals =
                            self.queue.operations().iter().filter(|(_, value)| {
                                value["worktree_id"].as_str() == Some(request_id)
                            });
                        let original = originals
                            .next()
                            .map(|(id, value)| (id.clone(), value.clone()));
                        if originals.next().is_some() {
                            return Some(Err(()));
                        }
                        let Some((id, value)) = original else {
                            return Some(Err(()));
                        };
                        let fresh = wait
                            && (self.fresh_worktrees.remove(&id)
                                | chain_step(
                                    &mut self.chains,
                                    &id,
                                    Step::Worktree,
                                    &value,
                                    request_id,
                                ));
                        Some(Ok((sender.clone(), id, value, fresh, wait)))
                    });
                    (self.services.spawn)(Box::new(move || {
                        if shutdown.load(Ordering::Acquire) {
                            return;
                        }
                        let answer = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            match clone_call {
                                Some(Ok((sender, id, operation, fresh, wait))) => {
                                    sender(&id, &operation, fresh, wait, &shutdown)
                                        .unwrap_or_else(|| (services.call)(&call))
                                }
                                Some(Err(())) => creation::Answer {
                                    ok: false,
                                    data: Value::Null,
                                    error: zerus_client_core::repository::UNCONFIRMED_OPERATION
                                        .into(),
                                },
                                None => (services.call)(&call),
                            }
                        }))
                        .unwrap_or_else(|_| creation::Answer {
                            ok: false,
                            data: Value::Null,
                            error: interrupted("The creation worker panicked."),
                        });
                        let _ = done.send(Done::Called(flight, answer));
                    }));
                }
                Effect::Launch { id, operation } => {
                    // The launch is the last step: it consumes the chain's
                    // binding for this exact launch ID, or discards the chain.
                    let consented = chain_step(
                        &mut self.chains,
                        &id,
                        Step::Launch,
                        &operation,
                        text(&operation, "launch_id"),
                    );
                    self.chains.remove(&id);
                    if self.shutdown.load(Ordering::Acquire) || !self.services.allowed {
                        continue;
                    }
                    // A local detached launch of the closed agent set goes to
                    // the service; only native consent in this host makes its
                    // first and only dispatch fresh.
                    let service = self.services.service_launch.clone().filter(|_| {
                        text(&operation, "host").is_empty()
                            && !flag(&operation, "terminal")
                            && zerus_client_core::desktop::creation_launch::supported(text(
                                &operation, "cmd",
                            ))
                    });
                    let fresh = service.is_some() && (self.fresh_launches.remove(&id) | consented);
                    let shutdown = Arc::clone(&self.shutdown);
                    let services = Arc::clone(&self.services);
                    let done = self.done.clone();
                    (self.services.spawn)(Box::new(move || {
                        if shutdown.load(Ordering::Acquire) {
                            return;
                        }
                        if let Some(service) = service {
                            use crate::desktop_service::creation_launch::LaunchAnswer;
                            let answer =
                                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                    service(&id, &operation, fresh, &shutdown)
                                }))
                                .unwrap_or_else(|_| {
                                    LaunchAnswer::Unconfirmed(interrupted(
                                        "The session launch worker panicked.",
                                    ))
                                });
                            let launch = text(&operation, "launch_id").to_owned();
                            let _ = done.send(match answer {
                                // No launch support on the selected service:
                                // the unchanged direct path launches it.
                                LaunchAnswer::Direct => Done::Launched(
                                    text(&operation, "host").into(),
                                    launch,
                                    false,
                                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                        (services.launch)(&operation)
                                    }))
                                    .unwrap_or_else(|_| {
                                        Err(interrupted("The session launch worker panicked."))
                                    }),
                                ),
                                LaunchAnswer::Unsent(error) => Done::LaunchUnsent(launch, error),
                                LaunchAnswer::Failed(error) => Done::LaunchFailed(launch, error),
                                LaunchAnswer::Launched => Done::Launched(
                                    text(&operation, "host").into(),
                                    launch,
                                    false,
                                    Ok(()),
                                ),
                                LaunchAnswer::Unconfirmed(error) => Done::Launched(
                                    text(&operation, "host").into(),
                                    launch,
                                    false,
                                    Err(error),
                                ),
                            });
                            return;
                        }
                        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            (services.launch)(&operation)
                        }))
                        .unwrap_or_else(|_| {
                            Err(interrupted("The session launch worker panicked."))
                        });
                        let _ = done.send(Done::Launched(
                            text(&operation, "host").into(),
                            text(&operation, "launch_id").into(),
                            flag(&operation, "terminal"),
                            result,
                        ));
                    }));
                }
            }
        }
    }

    fn finished(&mut self, done: Done) {
        let effects = match done {
            Done::Written(write, ok) => self.queue.written(write, ok),
            Done::Called(flight, answer) => self.queue.answered(
                flight,
                answer,
                &mut Placement(Arc::clone(&self.services.resolve)),
            ),
            Done::Recovered(recovery) => {
                self.recovering.remove(&recovery.id);
                self.queue.recover_receipts(recovery)
            }
            Done::Launched(host, launch, terminal, result) => {
                self.polls.entry(host).or_default().force = true;
                if terminal && result.is_ok() {
                    Vec::new()
                } else {
                    self.queue.launch_finished(&launch, result)
                }
            }
            Done::LaunchUnsent(launch, error) => self.queue.launch_unsent(&launch, &error),
            Done::LaunchFailed(launch, error) => self.queue.launch_failed(&launch, &error),
            Done::LaunchLookup(launch, result) => {
                self.launch_lookup_running = false;
                use crate::desktop_service::creation_launch::LaunchAnswer;
                match result {
                    Some(LaunchAnswer::Failed(error)) => self.queue.launch_failed(&launch, &error),
                    Some(LaunchAnswer::Launched) => self.queue.launch_finished(&launch, Ok(())),
                    _ => Vec::new(),
                }
            }
            Done::Binding(host, result) => {
                if let Some(poll) = self.polls.get_mut(&host) {
                    poll.running = false;
                }
                // A read begun before capability discovery must not replace
                // the newer live stream's exact launch identities.
                let watched =
                    (self.services.watch)(&ComputerId(host.clone()), &self.launch_ids(&host));
                if let Some(poll) = self.polls.get_mut(&host) {
                    poll.watched = watched.is_some();
                }
                if let Some(listing) = watched.or_else(|| result.ok()) {
                    self.reconcile(&host, listing);
                }
                Vec::new()
            }
        };
        self.effects(effects);
    }

    fn waiting(&self) -> BTreeSet<String> {
        self.queue
            .operations()
            .values()
            .filter(|operation| {
                matches!(text(operation, "state"), "launching" | "confirming")
                    || (text(operation, "state") == "unknown"
                        && flag(operation, "launch_dispatched"))
            })
            .map(|operation| text(operation, "host").to_owned())
            .collect()
    }

    fn launch_ids(&self, host: &str) -> Vec<String> {
        self.queue
            .operations()
            .values()
            .filter(|operation| {
                text(operation, "host") == host
                    && text(operation, "state") != "bound"
                    && flag(operation, "launch_dispatched")
            })
            .map(|operation| text(operation, "launch_id").to_owned())
            .collect()
    }

    fn poll(&mut self, catalog_changed: bool) {
        if !self.services.allowed {
            return;
        }
        let waiting = self.waiting();
        self.polls
            .retain(|host, poll| waiting.contains(host) || poll.force || poll.running);
        for host in &waiting {
            self.polls.entry(host.clone()).or_insert_with(|| Poll {
                force: true,
                ..Default::default()
            });
        }
        // Query only after a coalesced catalog wake, a newly waiting launch,
        // launch completion or Check. An idle actor pass copies no snapshot.
        let hosts: Vec<_> = self
            .polls
            .iter()
            .filter(|(_, poll)| catalog_changed || poll.force)
            .map(|(host, _)| host.clone())
            .collect();
        for host in hosts {
            let listing = (self.services.watch)(&ComputerId(host.clone()), &self.launch_ids(&host));
            let poll = self.polls.get_mut(&host).unwrap();
            poll.watched = listing.is_some();
            if let Some(listing) = listing {
                poll.force = false;
                self.reconcile(&host, listing);
            }
        }
        for (host, poll) in &mut self.polls {
            if poll.watched {
                continue;
            }
            let gap = Duration::from_secs(if host.is_empty() { 2 } else { 60 });
            if poll.running || (!poll.force && poll.last.is_some_and(|last| last.elapsed() < gap)) {
                continue;
            }
            poll.force = false;
            poll.running = true;
            poll.last = Some(Instant::now());
            let host = host.clone();
            let shutdown = Arc::clone(&self.shutdown);
            let services = Arc::clone(&self.services);
            let done = self.done.clone();
            (self.services.spawn)(Box::new(move || {
                if shutdown.load(Ordering::Acquire) {
                    return;
                }
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    (services.binding)(&ComputerId(host.clone()))
                }))
                .unwrap_or_else(|_| Err(interrupted("The session listing worker panicked.")));
                let _ = done.send(Done::Binding(host, result));
            }));
        }
    }

    fn reconcile(&mut self, host: &str, listing: BindingListing) {
        if !listing.online {
            return;
        }
        if (self.services.online)(host) {
            for session in &listing.sessions {
                if session.launch_id.is_empty() || session.state == "archived" {
                    continue;
                }
                let Some(id) = self.queue.for_launch(&session.launch_id) else {
                    continue;
                };
                let Some(operation) = self.queue.operation(&id).cloned() else {
                    continue;
                };
                if text(&operation, "state") == "bound"
                    || text(&operation, "launch_id") != session.launch_id
                    || text(&operation, "host") != host
                    || text(&operation, "cmd") != session.cmd
                    || text(&operation, "tag")
                        != session.name.splitn(3, '/').nth(2).unwrap_or_default()
                {
                    continue;
                }
                // Qt completes first (3038-3041). Organization edits cannot
                // change a known running session back into an unknown creation.
                let effects = self.queue.complete_session(&id, &session.name);
                self.effects(effects);
                self.pending.insert(
                    id,
                    PendingBinding {
                        operation,
                        session: session.clone(),
                        edits: BoundEdits {
                            folder_id: (self.services.ids)(),
                            ..BoundEdits::default()
                        },
                        waiting: None,
                    },
                );
                while self.pending.len() > creation::OPERATIONS {
                    self.pending.pop_first();
                }
            }
        }
        for ended in listing.ended_launches {
            if ended.launch_id.is_empty()
                || listing
                    .sessions
                    .iter()
                    .any(|session| session.launch_id == ended.launch_id)
            {
                continue;
            }
            let Some(id) = self.queue.for_launch(&ended.launch_id) else {
                continue;
            };
            let Some(operation) = self.queue.operation(&id) else {
                continue;
            };
            if text(operation, "host") != host {
                continue;
            }
            let tag = text(operation, "tag");
            let mut reason = match ended.code {
                Some(code) => format!("Session {tag} ended before it appeared (exit code {code})."),
                None => format!("Session {tag} ended before it appeared."),
            };
            if ended.code.is_none() && ended.diagnostic_code == creation::SUPERVISOR_REPORT_MISSING
            {
                reason.push('\n');
                reason.push_str(creation::SUPERVISOR_REPORT_MISSING_DETAIL);
            }
            reason.push('\n');
            reason.extend(ended.output.chars().take(4000));
            let effects = self.queue.ended(&id, &ended.launch_id, &reason);
            self.effects(effects);
        }
        self.reconcile_pending(false);
    }

    fn reconcile_pending(&mut self, catalog_changed: bool) {
        if self.pending.is_empty() || self.quitting {
            return;
        }
        let readiness = (self.services.readiness)();
        let ids: Vec<_> = self
            .pending
            .iter()
            .filter_map(|(id, pending)| {
                let attempt = match &pending.waiting {
                    None => true,
                    Some(BindWait::Member) => catalog_changed,
                    Some(BindWait::Readiness(last)) => last != &readiness,
                };
                attempt.then(|| id.clone())
            })
            .collect();
        for id in ids {
            let mut pending = self.pending.remove(&id).unwrap();
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                (self.services.bind)(&pending.operation, &pending.session, &mut pending.edits)
            }))
            .unwrap_or(Ok(true));
            pending.waiting = match result {
                Ok(true) => continue,
                Ok(false) => Some(BindWait::Member),
                Err(error) if error == swarm::STARTING => {
                    Some(BindWait::Readiness(readiness.clone()))
                }
                Err(_) => continue,
            };
            self.pending.insert(id, pending);
        }
    }
}

/// Read the current watch snapshot for only this host's pending launch IDs.
fn watched(
    pump: &crate::pump::Pump,
    computer: &ComputerId,
    launches: &[String],
) -> Option<BindingListing> {
    pump.launch_bindings(&computer.0, launches)
}

/// Qt's project catalog, with this computer's name mapped to the empty alias
/// expected by launch::ProjectFolder (SessionsWindow.cpp:1539-1569).
fn projects(organization: &crate::organization::Organization, local: &str) -> Vec<Project> {
    organization.creation_projects(local)
}

fn style(path: &str) -> Style {
    if paths::windows_shaped(path) {
        Style::Windows
    } else {
        Style::Posix
    }
}

fn resolve(
    organization: &crate::organization::Organization,
    local: &str,
    plan: &mut Value,
    evidence: &Value,
) -> Result<(), String> {
    let placed = creation::place(plan, evidence, &projects(organization, local))?;
    if let Some((id, name)) = placed.create {
        organization.accept(move |_| Intent::Create {
            id,
            name,
            members: Vec::new(),
        })?;
    }
    if let Some(path) = placed.add_folder {
        let project = placed.group;
        let machine = text(plan, "machine").to_owned();
        let style = style(&path);
        organization.accept(move |_| Intent::AddFolder {
            id: uuid::Uuid::new_v4().to_string(),
            project,
            machine,
            path,
            name: String::new(),
            style,
        })?;
    }
    Ok(())
}

fn bind(
    organization: &crate::organization::Organization,
    pump: &crate::pump::Pump,
    operation: &Value,
    session: &BindingSession,
    edits: &mut BoundEdits,
) -> Result<bool, String> {
    let host = text(operation, "host");
    if !pump.online(host) {
        return Ok(false);
    }
    let requested = text(operation, "group");
    if flag(operation, "implicit_inbox") && requested == swarm::INBOX {
        return Ok(true);
    }
    if let Some(detail) = organization.creation_refusal() {
        return if detail == swarm::STARTING {
            Err(detail)
        } else {
            Ok(true)
        };
    }
    let row = pump.row_for_launch(host, &session.launch_id).or_else(|| {
        // Older peers may lack the projected launch ID. A capable live stream
        // must confirm the exact launch before placement uses its member.
        pump.launch_bindings(host, &[])
            .is_none()
            .then(|| pump.row_named(host, &session.name))
            .flatten()
    });
    let Some(row) = row else {
        return Ok(false);
    };
    let local = pump
        .machine(&ComputerId::local())
        .and_then(|machine| machine.host)
        .unwrap_or_default();
    let project = if projects(organization, &local)
        .iter()
        .any(|project| project.id == requested)
    {
        requested.to_owned()
    } else {
        pump.default_project()
    };
    if flag(operation, "add_folder") && !edits.folder_attempted {
        let path = operation
            .get("folder")
            .and_then(Value::as_str)
            .filter(|folder| !folder.is_empty())
            .unwrap_or_else(|| text(operation, "target"))
            .to_owned();
        let style = paths::of(
            pump.machine(&ComputerId(host.into()))
                .and_then(|machine| machine.platform)
                .as_deref(),
            host.is_empty(),
        );
        let group = project.clone();
        let machine = row.machine.clone();
        let id = edits.folder_id.clone();
        let result = organization.accept(move |_| Intent::AddFolder {
            id,
            project: group,
            machine,
            path,
            name: String::new(),
            style,
        });
        if result.as_ref().is_err_and(|error| error == swarm::STARTING) {
            return Err(swarm::STARTING.into());
        }
        // Any other refusal drops this edit; a known session stays bound.
        edits.folder_attempted = true;
    }
    if !edits.move_attempted {
        let member = swarm::member(&row.machine, &row.name);
        let group = project.clone();
        let result = organization.accept(move |_| Intent::Move {
            members: vec![member],
            project: group,
            before: None,
        });
        if result.as_ref().is_err_and(|error| error == swarm::STARTING) {
            return Err(swarm::STARTING.into());
        }
        edits.move_attempted = true;
    }
    pump.set_collapsed(&project, false);
    Ok(true)
}

fn remember(settings: &zerus_client_core::settings::Settings, choices: &Remember) {
    let _ = settings.set("workspace/launchAgent", json!(choices.agent));
    let _ = settings.set("workspace/launchOpenTerminal", json!(choices.terminal));
    if !choices.account.is_empty() {
        let mut accounts =
            serde_json::from_str::<Value>(&settings.text("workspace/launchAccounts"))
                .unwrap_or_else(|_| json!({}));
        launch::remember_account(
            &mut accounts,
            &choices.host,
            &choices.agent,
            &choices.account,
        );
        let _ = settings.set("workspace/launchAccounts", json!(accounts.to_string()));
    }
}

fn launch_invocation(operation: &Value) -> zerus_client_core::Invocation {
    let computer = ComputerId(text(operation, "host").into());
    let launch = Launch {
        agent: text(operation, "cmd").into(),
        target: text(operation, "target").into(),
        name: text(operation, "tag").into(),
        account: text(operation, "account").into(),
        launch_id: text(operation, "launch_id").into(),
        model: text(operation, "model").into(),
        effort: text(operation, "effort").into(),
    };
    let mut invocation =
        launch::launch_invocation(&computer, &launch, text(operation, "expected_machine"));
    if flag(operation, "terminal") {
        // Remove the option by value, preserving option values named -d.
        let mut value = false;
        invocation.args.retain(|argument| {
            if value {
                value = false;
                return true;
            }
            value = matches!(
                argument.as_str(),
                "-n" | "--launch-id" | "--account" | "--model" | "--effort" | "--expect-machine"
            );
            argument != "-d"
        });
    }
    invocation
}

fn detached(hgs: &Path, invocation: &zerus_client_core::Invocation) -> Result<(), String> {
    let exit = zerus_client_core::worktrees::run_guarded(hgs, invocation, |hgs, invocation| {
        zerus_client_core::run_limited(hgs, invocation, &[], zerus_client_core::reads::READ_LIMIT)
            .unwrap_or_else(|error| zerus_client_core::Exit::Code {
                code: 1,
                stdout: Vec::new(),
                stderr: interrupted(&format!("{error:?}")),
            })
    })?;
    launch::launched(exit)
}

/// The app's host: settings, the one organization Controller, real guarded
/// calls and the same terminal launcher Qt's New session uses.
pub fn start(app: &AppHandle, dir: &Path, replay: bool, allowed: bool) -> CreationHost {
    let clone_app = app.clone();
    let worktree_app = app.clone();
    // Dispatch and cancellation must use the same service and receipt.
    let service_worktree =
        crate::desktop_service::mode().then(|| {
            Arc::new(
                move |id: &str,
                      operation: &Value,
                      fresh: bool,
                      wait: bool,
                      shutdown: &AtomicBool| {
                    crate::desktop_service::creation_worktree::call(
                        worktree_app
                            .state::<crate::commands::AppState>()
                            .desktop_service(),
                        id,
                        operation,
                        fresh,
                        wait,
                        shutdown,
                    )
                },
            ) as ServiceClone
        });
    let cancel_app = app.clone();
    let service_worktree_cancel = crate::desktop_service::mode()
        .then(|| {
            Arc::new(
                move |id: &str, operation: &Value, _: bool, _: bool, shutdown: &AtomicBool| {
                    crate::desktop_service::creation_worktree::cancel(
                        cancel_app
                            .state::<crate::commands::AppState>()
                            .desktop_service(),
                        id,
                        operation,
                        shutdown,
                    )
                },
            ) as ServiceClone
        });
    let launch_app = app.clone();
    let service_launch = crate::desktop_service::mode().then(|| {
        Arc::new(
            move |id: &str, operation: &Value, fresh: bool, shutdown: &AtomicBool| {
                crate::desktop_service::creation_launch::call(
                    launch_app
                        .state::<crate::commands::AppState>()
                        .desktop_service(),
                    id,
                    operation,
                    fresh,
                    shutdown,
                )
            },
        ) as ServiceLaunch
    });
    let lookup_app = app.clone();
    let service_launch_lookup = crate::desktop_service::mode().then(|| {
        Arc::new(move |id: &str, operation: &Value, shutdown: &AtomicBool| {
            crate::desktop_service::creation_launch::lookup(
                lookup_app
                    .state::<crate::commands::AppState>()
                    .desktop_service(),
                id,
                operation,
                shutdown,
            )
        }) as ServiceLaunchLookup
    });
    let service_clone = crate::desktop_service::mode().then(|| {
        Arc::new(
            move |id: &str, operation: &Value, fresh: bool, wait: bool, shutdown: &AtomicBool| {
                crate::desktop_service::creation_clone::call(
                    clone_app
                        .state::<crate::commands::AppState>()
                        .desktop_service(),
                    id,
                    operation,
                    fresh,
                    wait,
                    shutdown,
                )
            },
        ) as ServiceClone
    });
    let hgs = zerus_client_core::default_hgs();
    let call_hgs = hgs.clone();
    let recover_hgs = hgs.clone();
    let binding_hgs = hgs.clone();
    let organization = app
        .state::<crate::organization::Organization>()
        .inner()
        .clone();
    let placement = organization.clone();
    let readiness = organization.clone();
    let pump = app.state::<crate::commands::AppState>().pump();
    let placement_pump = pump.clone();
    let remembered = app.state::<crate::settings::Store>().0.clone();
    let online_pump = pump.clone();
    let watch_pump = pump.clone();
    let emit = app.clone();
    let notify_app = app.clone();
    let terminal_dir = dir.to_path_buf();
    let launcher = Arc::new(Mutex::new(
        zerus_client_core::terminal_launch::Launcher::new(Default::default()),
    ));
    let capture = app.state::<crate::commands::AppState>().creation_capture();
    let construct = |file, services| match capture {
        Some(capture) => CreationHost::new_with_capture(file, services, Some(capture)),
        None => CreationHost::new(file, services),
    };
    construct(
        dir.join(if replay {
            "creations-replay.json"
        } else {
            "creations.json"
        }),
        Services {
            allowed,
            clock: Arc::new(seconds),
            ids: Arc::new(|| uuid::Uuid::new_v4().to_string()),
            write: Arc::new(|file, bytes| {
                zerus_client_core::fsx::write_private_atomic(file, bytes, true).is_ok()
            }),
            call: Arc::new(move |call| creation::run_call(&call_hgs, call)),
            recover: Arc::new(move |target| {
                let invocation =
                    worktrees::recover_invocation(&target.computer, &target.expected_machine);
                worktrees::run_guarded(&recover_hgs, &invocation, |hgs, invocation| {
                    zerus_client_core::run_limited(hgs, invocation, &[], 4096).unwrap_or(
                        zerus_client_core::Exit::Code {
                            code: 0,
                            stdout: Vec::new(),
                            stderr: String::new(),
                        },
                    )
                })
                .and_then(worktrees::recovered)
            }),
            recovery_mac: cfg!(target_os = "macos"),
            service_clone,
            service_worktree,
            service_worktree_cancel,
            service_launch,
            service_launch_lookup,
            binding: Arc::new(move |computer| {
                creation::binding_listing(
                    zerus_client_core::run_limited(
                        &binding_hgs,
                        &creation::binding_invocation(computer),
                        &[],
                        zerus_client_core::reads::READ_LIMIT,
                    )
                    .map_err(|error| format!("{error:?}"))?,
                )
            }),
            watch: Arc::new(move |computer, launches| watched(&watch_pump, computer, launches)),
            online: Arc::new(move |host| online_pump.online(host)),
            resolve: Arc::new(move |plan, evidence| {
                let local = placement_pump
                    .machine(&ComputerId::local())
                    .and_then(|machine| machine.host)
                    .unwrap_or_default();
                resolve(&placement, &local, plan, evidence)
            }),
            bind: Arc::new(move |operation, session, edits| {
                bind(&organization, &pump, operation, session, edits)
            }),
            readiness: Arc::new(move || readiness.creation_refusal()),
            remember: Arc::new(move |choices| remember(&remembered, choices)),
            emit: Arc::new(move |value| {
                let _ = emit.emit("creations", value);
                if let Some(tasks) = emit.try_state::<crate::task_executor::TaskExecutors>() {
                    tasks.changed();
                }
            }),
            spawn: Arc::new(|job| {
                tauri::async_runtime::spawn_blocking(job);
            }),
            launch: Arc::new(move |operation| {
                let invocation = launch_invocation(operation);
                if flag(operation, "terminal") {
                    let mut terminal = lock(&launcher);
                    terminal.set_settings(crate::desk::terminal_settings(&terminal_dir));
                    let command = zerus_client_core::shell::command(
                        &hgs.to_string_lossy(),
                        &invocation.args,
                        zerus_client_core::terminal_launch::Platform::current().shell(),
                    );
                    match terminal.open_new_session(&hgs.to_string_lossy(), &invocation.args) {
                        Ok(advisory) => {
                            if let Some(advisory) = advisory {
                                crate::desk::tray_notify(
                                    &notify_app,
                                    zerus_client_core::terminal_launch::ADVISORY_TITLE,
                                    &advisory,
                                );
                            }
                            Ok(())
                        }
                        Err(error) => {
                            crate::desk::tray_notify(
                                &notify_app,
                                "Zerus: the terminal did not open",
                                &format!("{error}\n\n{command}"),
                            );
                            Err(error)
                        }
                    }
                } else {
                    detached(&hgs, &invocation)
                }
            }),
        },
    )
}

pub fn flush_on_exit(app: &AppHandle) {
    let started = Instant::now();
    if let Some(host) = app.try_state::<CreationHost>() {
        host.flush(FLUSH);
    }
    if let Some(settings) = app.try_state::<crate::settings::Store>() {
        settings
            .0
            .flush_within(FLUSH.saturating_sub(started.elapsed()));
    }
}

#[tauri::command]
pub async fn creation_submit(
    state: State<'_, CreationHost>,
    plan: Value,
) -> Result<Admission, String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || host.submit(plan))
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command]
pub fn creations_view(state: State<'_, CreationHost>) -> Vec<CreationCard> {
    state.view()
}

#[tauri::command]
pub fn creation_details(state: State<'_, CreationHost>, id: String) -> Option<String> {
    state.details(&id)
}

#[tauri::command]
pub async fn creation_action(
    state: State<'_, CreationHost>,
    id: String,
    action: CreationAction,
) -> Result<(), String> {
    let host = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || host.action(id, action))
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command]
pub fn creation_plan(state: State<'_, CreationHost>, id: String) -> Option<Value> {
    state.plan(&id)
}

fn recovery_confirmation(
    host: &CreationHost,
    id: &str,
    confirm: impl FnOnce(&RecoveryTarget) -> Result<bool, String>,
) -> Result<Option<RecoveryTarget>, String> {
    let target = host.recovery_operation(id)?;
    if !confirm(&target)? {
        return Ok(None);
    }
    if host.recovery_operation(id)? != target {
        return Err(RECOVERY_UNAVAILABLE.into());
    }
    Ok(Some(target))
}

#[tauri::command]
pub async fn creation_recover_receipts(
    app: AppHandle,
    state: State<'_, CreationHost>,
    id: String,
) -> Result<(), String> {
    let host = state.inner().clone();
    let confirmed = recovery_confirmation(&host, &id, |target| {
        let window = crate::main_window(&app).ok_or("The main window is unavailable.")?;
        let text = |message: zerus_client_core::text::Text| crate::native_text::render(&message);
        let title = text(zerus_client_core::text!("Open a separate store"));
        let message = match target.computer.alias() {
            Some(alias) => text(zerus_client_core::text!("Open a separate worktree receipt store on %1 for new requests? The original records will be kept. Earlier results stay unconfirmed. This will not start a session.", alias)),
            None => text(zerus_client_core::text!("Zerus will run the displayed command on this Mac. The clone is kept. Worktree creation did not start, and earlier results stay unconfirmed. The original receipt store is not changed. Check any earlier destination and branch before creating again.")),
        };
        Ok(app
            .dialog()
            .message(message)
            .title(title.clone())
            .parent(&window)
            .kind(MessageDialogKind::Warning)
            .buttons(MessageDialogButtons::OkCancelCustom(
                title,
                text(zerus_client_core::text!("Cancel")),
            ))
            .blocking_show())
    })?;
    let Some(target) = confirmed else {
        return Ok(());
    };
    tauri::async_runtime::spawn_blocking(move || host.recover(id, target))
        .await
        .map_err(|error| error.to_string())?
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::sync::Condvar;
    use zerus_client_core::launch::Choices;

    const MACHINE: &str = "11111111-2222-4333-8444-555555555555";
    static NEXT: AtomicUsize = AtomicUsize::new(1);

    #[derive(Default)]
    struct Probe {
        listing: Mutex<BindingListing>,
        watched: Mutex<Option<BindingListing>>,
        events: Mutex<Vec<Value>>,
        remembered: Mutex<Vec<Remember>>,
        placements: Mutex<Vec<creation::Placed>>,
        projects: Mutex<Vec<Project>>,
        bound: Mutex<Vec<String>>,
        jobs: Mutex<Vec<std::thread::JoinHandle<()>>>,
        reads: AtomicUsize,
        watch_reads: AtomicUsize,
        fail_writes: AtomicUsize,
    }

    struct Fake {
        dir: PathBuf,
        hgs: PathBuf,
        probe: Arc<Probe>,
        _tree: std::sync::RwLockReadGuard<'static, ()>,
    }

    fn wait(what: &str, done: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < deadline, "timed out: {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn choices() -> Choices {
        Choices {
            machine: "workstation".into(),
            agent: "codex".into(),
            name: "created".into(),
            project: "p".into(),
            project_name: "Project".into(),
            path: "/srv/repo".into(),
            branch: "work-1".into(),
            listed_folder: true,
            ..Choices::default()
        }
    }

    fn plan() -> Value {
        serde_json::to_value(launch::plan(&choices())).unwrap()
    }

    /// The automatic checkout of a new branch: a receipt-backed worktree.
    fn worktree_plan() -> Value {
        serde_json::to_value(launch::plan(&Choices {
            auto_preferred: true,
            automatic_available: true,
            ..choices()
        }))
        .unwrap()
    }

    #[test]
    fn cards_show_bounded_recent_stages_without_repeating_the_current_stage() {
        let op = serde_json::json!({
            "state": "launching", "new_project": true, "project_name": "demo",
            "destination": "/fixture/demo-a", "branch": "work-a",
            "history": [
                {"at": 1, "state": "saving"}, {"at": 2, "state": "queued"},
                {"at": 3, "state": "checking"}, {"at": 4, "state": "verifying"},
                {"at": 5, "state": "worktree"}, {"at": 6, "state": "verifying"},
                {"at": 7, "state": "verifying"}, {"at": 8, "state": "launching"}
            ]
        });
        let card = CreationCard::of("example", &op, false, false);
        assert_eq!(card.project, "demo");
        assert_eq!(card.destination, "/fixture/demo-a");
        assert_eq!(card.branch, "work-a");
        assert_eq!(card.previous_steps.len(), 5);
        assert_eq!(card.previous_steps[0].caption, "Queued");
        assert_eq!(card.previous_steps[4].at, 7);
        assert_eq!(card.previous_steps[4].caption, "Verifying checkout…");
        assert_eq!(op["history"].as_array().unwrap().len(), 8);
    }

    #[test]
    fn cards_carry_the_stage_clock_without_retiming_visibility_or_legacy_records() {
        let clock = Arc::new(std::sync::atomic::AtomicI64::new(1_000));
        let source = Arc::clone(&clock);
        let mut queue = Creations::new(
            move || source.load(Ordering::SeqCst),
            || "00000000-0000-4000-8000-000000000123".into(),
        );
        queue.load(Journal::Missing);
        let (id, effects) = queue.submit(plan());
        let id = id.unwrap();
        let write = effects
            .iter()
            .find_map(|effect| match effect {
                Effect::Write { write, .. } => Some(*write),
                _ => None,
            })
            .unwrap();
        clock.store(2_000, Ordering::SeqCst);
        queue.written(write, false);
        let value = serde_json::to_value(CreationCard::of(
            &id,
            queue.operation(&id).unwrap(),
            false,
            false,
        ))
        .unwrap();
        assert_eq!(value["created"], 1_000);
        assert_eq!(value["updated"], 2_000);
        assert_eq!(value["state"], "storage_error");
        clock.store(3_000, Ordering::SeqCst);
        queue.hide(&id);
        queue.show(&id);
        let operation = queue.operation(&id).unwrap();
        assert_eq!(
            CreationCard::of(&id, operation, false, false).updated,
            2_000
        );
        let mut legacy = operation.clone();
        legacy.as_object_mut().unwrap().remove("updated");
        assert_eq!(CreationCard::of(&id, &legacy, false, false).updated, 1_000);
    }

    impl Fake {
        fn new() -> Self {
            let tree = crate::PROCESS_TREE
                .read()
                .unwrap_or_else(PoisonError::into_inner);
            let dir = std::env::temp_dir().join(format!(
                "zerus-creation-host-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&dir).unwrap();
            let hgs = dir.join("hgs");
            std::os::unix::fs::symlink(
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../core/tests/support/fake_hgs_creation.py"),
                &hgs,
            )
            .unwrap();
            let config = json!({"help": "guarded-create-v1 repository-clone-v1", "replies": {
                "dirs": {"stdout": {"path": "/srv/repo", "directories": [],
                    "creation_identity_v1": true, "computer_id": MACHINE}, "echo": {"path": "--creation"}},
                "codex": {"exit": 0},
                "worktrees --creation": {"stdout": {"state": "ok", "common_dir": "/srv/repo/.git",
                    "selected_root": "/srv/repo", "worktrees": [{"path": "/srv/repo-work-1", "branch": "work-1", "available": true}], "creation_receipts_v1": true}},
                "worktrees create": {"stdout": {"status": "created", "common_dir": "/srv/repo/.git"},
                    "echo": {"request_id": "--request-id", "branch": "--branch", "path": "--destination"}},
                "worktrees status": {"stdout": {"schema": 1, "status": "created", "path": "/srv/repo-work-1", "branch": "work-1", "common_dir": "/srv/repo/.git"}, "echo": {"request_id": "--request-id"}},
                "repository check": {"stdout": {"status": "ready", "name": "repo", "parent": "/srv", "path": "/srv/repo"}},
                "repository clone": {"stdout": {"status": "cloned", "parent": "/srv", "path": "/srv/repo"},
                    "echo": {"request_id": "--request-id"}}
            }});
            std::fs::write(dir.join("config.json"), config.to_string()).unwrap();
            Self {
                dir,
                hgs,
                probe: Arc::new(Probe::default()),
                _tree: tree,
            }
        }

        fn services(&self) -> Services {
            let call = self.hgs.clone();
            let launch = self.hgs.clone();
            let p = Arc::clone(&self.probe);
            let write_probe = Arc::clone(&p);
            let binding = Arc::clone(&p);
            let watch = Arc::clone(&p);
            let remember = Arc::clone(&p);
            let resolve = Arc::clone(&p);
            let bind = Arc::clone(&p);
            let emit = Arc::clone(&p);
            let ids = AtomicUsize::new(1);
            Services {
                allowed: true,
                clock: Arc::new(|| 1_000),
                ids: Arc::new(move || {
                    format!(
                        "00000000-0000-4000-8000-{:012x}",
                        ids.fetch_add(1, Ordering::SeqCst)
                    )
                }),
                write: Arc::new(move |file, bytes| {
                    if write_probe.fail_writes.load(Ordering::SeqCst) > 0 {
                        write_probe.fail_writes.fetch_sub(1, Ordering::SeqCst);
                        return false;
                    }
                    zerus_client_core::fsx::write_private_atomic(file, bytes, true).is_ok()
                }),
                call: Arc::new(move |step| creation::run_call(&call, step)),
                recover: Arc::new(|_| {
                    Ok(json!({"schema":1,"status":"fresh_ready","past_outcome":"unknown"}))
                }),
                recovery_mac: false,
                service_clone: None,
                service_worktree: None,
                service_worktree_cancel: None,
                service_launch: None,
                service_launch_lookup: None,
                launch: Arc::new(move |operation| detached(&launch, &launch_invocation(operation))),
                binding: Arc::new(move |_| {
                    binding.reads.fetch_add(1, Ordering::SeqCst);
                    Ok(lock(&binding.listing).clone())
                }),
                watch: Arc::new(move |_, _| {
                    watch.watch_reads.fetch_add(1, Ordering::SeqCst);
                    lock(&watch.watched).clone()
                }),
                online: Arc::new(|_| true),
                resolve: Arc::new(move |operation, evidence| {
                    let mut projects = lock(&resolve.projects);
                    if projects.is_empty() {
                        projects.push(Project {
                            id: "p".into(),
                            name: "Project".into(),
                            folders: Vec::new(),
                        });
                    }
                    let placed = creation::place(operation, evidence, &projects)?;
                    if let Some((id, name)) = &placed.create {
                        projects.push(Project {
                            id: id.clone(),
                            name: name.clone(),
                            folders: Vec::new(),
                        });
                    }
                    lock(&resolve.placements).push(placed);
                    Ok(())
                }),
                bind: Arc::new(move |_, session, _| {
                    lock(&bind.bound).push(session.name.clone());
                    Ok(true)
                }),
                readiness: Arc::new(|| None),
                remember: Arc::new(move |value| {
                    lock(&remember.remembered).push(value.clone());
                }),
                emit: Arc::new(move |value| {
                    lock(&emit.events).push(value);
                }),
                spawn: Arc::new(move |job| {
                    lock(&p.jobs).push(std::thread::spawn(job));
                }),
            }
        }

        fn host(&self) -> CreationHost {
            CreationHost::new(self.dir.join("creations.json"), self.services())
        }

        fn log(&self) -> Vec<Vec<String>> {
            std::fs::read_to_string(self.dir.join("log.ndjson"))
                .unwrap_or_default()
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect()
        }

        fn stop(&self, host: CreationHost) {
            assert!(host.flush(Duration::from_secs(2)));
            let worker = Arc::downgrade(&host.0.cache);
            drop(host);
            wait("the queue worker to end", || worker.strong_count() == 0);
            for job in lock(&self.probe.jobs).drain(..) {
                job.join().unwrap();
            }
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn admitted(host: &CreationHost, plan: Value) -> String {
        match host.submit(plan).unwrap() {
            Admission::Admitted { admitted } => admitted,
            other => panic!("refused: {other:?}"),
        }
    }

    fn operation(host: &CreationHost, id: &str) -> Value {
        lock(&host.0.cache)
            .operations
            .get(id)
            .cloned()
            .unwrap_or(Value::Null)
    }

    fn state(host: &CreationHost, id: &str, expected: &str) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while text(&operation(host, id), "state") != expected {
            assert!(
                Instant::now() < deadline,
                "expected {expected}, got {}",
                operation(host, id)
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn session(launch: &str) -> BindingSession {
        BindingSession {
            launch_id: launch.into(),
            cmd: "codex".into(),
            name: "codex/repo/created".into(),
            state: "running".into(),
        }
    }

    fn check(host: &CreationHost, fake: &Fake, id: &str, listing: BindingListing) {
        let reads = fake.probe.reads.load(Ordering::SeqCst);
        *lock(&fake.probe.listing) = listing;
        host.action(id.into(), CreationAction::Check).unwrap();
        wait("the forced listing read", || {
            fake.probe.reads.load(Ordering::SeqCst) > reads
        });
        for job in lock(&fake.probe.jobs).drain(..) {
            job.join().unwrap();
        }
        // The completion is now queued. Two worker inputs bracket the drain
        // and reconciliation even if it was already waiting for an input.
        let _ = host.action(id.into(), CreationAction::Show);
        let _ = host.action(id.into(), CreationAction::Show);
    }

    fn refused_host(fake: &Fake, recover: Recover) -> (CreationHost, String) {
        refused_on(fake, recover, "")
    }

    fn refused_on(fake: &Fake, recover: Recover, peer: &str) -> (CreationHost, String) {
        let mut config: Value =
            serde_json::from_str(&std::fs::read_to_string(fake.dir.join("config.json")).unwrap())
                .unwrap();
        config["replies"]["worktrees create"] = json!({
            "exit":1,
            "stdout":{"schema":1,"status":"refused","refusal":"receipt_store_identity",
                "effects_started":false,"past_outcome":"unknown","request_id":""},
            "echo":{"request_id":"--request-id"}
        });
        std::fs::write(fake.dir.join("config.json"), config.to_string()).unwrap();
        let mut services = fake.services();
        services.recover = recover;
        services.recovery_mac = peer.is_empty();
        let host = CreationHost::new(fake.dir.join("creations.json"), services);
        let mut plan = worktree_plan();
        plan["host"] = json!(peer);
        let id = admitted(&host, plan);
        state(&host, &id, "failed");
        (host, id)
    }

    #[test]
    fn peer_receipt_recovery_binds_the_confirmed_mac_and_exact_refusal() {
        let fake = Fake::new();
        let (tx, rx) = mpsc::channel();
        let (host, id) = refused_on(
            &fake,
            Arc::new(move |target| {
                tx.send(target.clone()).unwrap();
                Ok(json!({"schema":1,"status":"fresh_ready","past_outcome":"unknown"}))
            }),
            "studio",
        );
        let before = operation(&host, &id);
        assert!(CreationCard::of(&id, &before, true, false).worktree_recovery);
        for key in ["host", "expected_machine", "worktree_refusal_id"] {
            let stale = recovery_confirmation(&host, &id, |target| {
                assert_eq!(target.computer.alias(), Some("studio"));
                assert_eq!(target.expected_machine, MACHINE);
                let changed = if key == "host" {
                    "other"
                } else {
                    "77777777-7777-4777-8777-777777777777"
                };
                lock(&host.0.cache).operations.get_mut(&id).unwrap()[key] = json!(changed);
                Ok(true)
            });
            assert!(stale.is_err());
            lock(&host.0.cache).operations.get_mut(&id).unwrap()[key] = before[key].clone();
        }
        assert!(rx.try_recv().is_err());
        let target = recovery_confirmation(&host, &id, |_| Ok(true))
            .unwrap()
            .unwrap();
        host.recover(id.clone(), target.clone()).unwrap();
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), target);
        state(&host, &id, "store_ready");
        assert!(host.recover(id.clone(), target).is_err());
        assert!(rx.try_recv().is_err());
        fake.stop(host);
    }

    #[test]
    fn receipt_recovery_cancel_and_wrong_cards_never_call_or_write() {
        let fake = Fake::new();
        let calls = Arc::new(AtomicUsize::new(0));
        let confirmations = Arc::new(AtomicUsize::new(0));
        let recovery_calls = Arc::clone(&calls);
        let (host, id) = refused_host(
            &fake,
            Arc::new(move |_| {
                recovery_calls.fetch_add(1, Ordering::SeqCst);
                Ok(json!({"schema":1,"status":"fresh_ready","past_outcome":"unknown"}))
            }),
        );
        // The cache can show the refusal while its journal write is pending.
        // Fence the ordered writer on both sides of each no-change check.
        let snapshot = || {
            assert!(host.flush_journal_for_test());
            std::fs::read(fake.dir.join("creations.json")).unwrap()
        };
        let before = operation(&host, &id);
        let journal = snapshot();
        assert_eq!(
            serde_json::from_slice::<Value>(&journal).unwrap()["operations"][&id],
            before
        );
        let confirmed = Arc::clone(&confirmations);
        assert!(recovery_confirmation(&host, &id, move |_| {
            confirmed.fetch_add(1, Ordering::SeqCst);
            Ok(false)
        })
        .unwrap()
        .is_none());
        assert_eq!(confirmations.load(Ordering::SeqCst), 1);
        assert_eq!(operation(&host, &id), before);
        assert_eq!(snapshot(), journal);

        for (key, value) in [
            ("host", "-invalid"),
            ("expected_machine", ""),
            ("error", "Another refusal"),
        ] {
            lock(&host.0.cache).operations.get_mut(&id).unwrap()[key] = json!(value);
            assert!(recovery_confirmation(&host, &id, |_| {
                confirmations.fetch_add(1, Ordering::SeqCst);
                Ok(true)
            })
            .is_err());
            lock(&host.0.cache).operations.get_mut(&id).unwrap()[key] = before[key].clone();
        }
        assert!(recovery_confirmation(&host, "missing", |_| {
            confirmations.fetch_add(1, Ordering::SeqCst);
            Ok(true)
        })
        .is_err());
        assert_eq!(confirmations.load(Ordering::SeqCst), 1);
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert_eq!(operation(&host, &id), before);
        assert_eq!(snapshot(), journal);
        fake.stop(host);
    }

    #[test]
    fn receipt_recovery_confirm_preserves_originals_and_reopens_ready_or_refused() {
        for succeed in [false, true] {
            let fake = Fake::new();
            let old = fake.dir.join("worktree-requests");
            std::fs::create_dir(&old).unwrap();
            let anchor = fake.dir.join("worktree-requests.identity.json");
            std::fs::write(old.join("receipt.json"), b"original receipt").unwrap();
            std::fs::write(&anchor, b"original anchor").unwrap();
            let original = [
                std::fs::read(old.join("receipt.json")).unwrap(),
                std::fs::read(&anchor).unwrap(),
            ];
            let times = [
                std::fs::metadata(&old).unwrap().modified().unwrap(),
                std::fs::metadata(old.join("receipt.json"))
                    .unwrap()
                    .modified()
                    .unwrap(),
                std::fs::metadata(&anchor).unwrap().modified().unwrap(),
            ];
            let root = fake.dir.clone();
            let fence = root.join("worktree-requests.fresh-only");
            let recovery_fence = fence.clone();
            let recovery = move |target: &RecoveryTarget| {
                assert!(target.computer.is_local());
                assert_eq!(target.expected_machine, MACHINE);
                if !succeed {
                    return Err("Synthetic SSH refusal".into());
                }
                std::fs::write(&recovery_fence, b"fresh-worktree-receipts-v1").unwrap();
                std::fs::create_dir(root.join("worktree-requests-fresh")).unwrap();
                Ok(json!({"schema":1,"status":"fresh_ready","past_outcome":"unknown"}))
            };
            let (host, id) = refused_host(&fake, Arc::new(recovery));
            let target = recovery_confirmation(&host, &id, |_| Ok(true))
                .unwrap()
                .unwrap();
            host.recover(id.clone(), target).unwrap();
            if succeed {
                state(&host, &id, "store_ready");
            } else {
                wait("the recovery refusal", || {
                    !text(&operation(&host, &id), "worktree_recovery_error").is_empty()
                });
            }
            let card = host.view().into_iter().find(|card| card.id == id).unwrap();
            if succeed {
                assert!(card.worktree_store_ready && !card.worktree_recovery);
                assert!(card.can_edit && !card.can_resume);
                assert!(host.plan(&id).is_some());
                assert!(fence.exists());
            } else {
                assert_eq!(card.error, creation::WORKTREE_STORE_REFUSED);
                assert_eq!(
                    card.worktree_recovery_error.as_deref(),
                    Some("Synthetic SSH refusal")
                );
                assert!(card.worktree_recovery && !card.worktree_store_ready);
                assert!(!card.can_resume);
                assert!(!fence.exists());
            }
            assert_eq!(
                std::fs::read(old.join("receipt.json")).unwrap(),
                original[0]
            );
            assert_eq!(std::fs::read(&anchor).unwrap(), original[1]);
            assert_eq!(
                std::fs::metadata(&old).unwrap().modified().unwrap(),
                times[0]
            );
            assert_eq!(
                std::fs::metadata(old.join("receipt.json"))
                    .unwrap()
                    .modified()
                    .unwrap(),
                times[1]
            );
            assert_eq!(
                std::fs::metadata(&anchor).unwrap().modified().unwrap(),
                times[2]
            );
            assert!(host.flush_journal_for_test());
            fake.stop(host);

            let mut services = fake.services();
            services.recovery_mac = true;
            let reopened = CreationHost::new(fake.dir.join("creations.json"), services);
            wait("the reopened recovery card", || {
                reopened.view().iter().any(|card| card.id == id)
            });
            let card = reopened
                .view()
                .into_iter()
                .find(|card| card.id == id)
                .unwrap();
            assert_eq!(card.state, if succeed { "store_ready" } else { "failed" });
            assert_eq!(card.worktree_store_ready, succeed);
            assert!(!card.can_resume);
            fake.stop(reopened);
        }
    }

    #[test]
    fn receipt_recovery_failed_write_hide_and_stale_stop_keep_the_journal_readable() {
        let fake = Fake::new();
        let (host, id) = refused_host(
            &fake,
            Arc::new(|_| Ok(json!({"schema":1,"status":"fresh_ready","past_outcome":"unknown"}))),
        );
        let unrelated = admitted(&host, plan());
        state(&host, &unrelated, "confirming");
        // Finish the unrelated admission before failing the recovery write.
        assert!(host.flush_journal_for_test());
        fake.probe.fail_writes.store(1, Ordering::SeqCst);
        host.recover(id.clone(), host.recovery_operation(&id).unwrap())
            .unwrap();
        state(&host, &id, "storage_error");
        let failed = operation(&host, &id);
        assert!(flag(&failed, "worktree_store_ready"));
        host.action(id.clone(), CreationAction::Stop).unwrap();
        assert_eq!(operation(&host, &id), failed);
        host.action(id.clone(), CreationAction::Hide).unwrap();
        assert!(host.flush_journal_for_test());
        assert!(!flag(&operation(&host, &id), "show_pending"));
        fake.stop(host);

        let mut services = fake.services();
        services.recovery_mac = true;
        let reopened = CreationHost::new(fake.dir.join("creations.json"), services);
        wait("both creations after the failed recovery write", || {
            reopened.view().iter().any(|card| card.id == id)
                && reopened.view().iter().any(|card| card.id == unrelated)
        });
        let recovered = operation(&reopened, &id);
        assert_eq!(recovered["state"], "storage_error");
        assert!(flag(&recovered, "worktree_store_ready"));
        assert!(!creation::can_resume(&recovered));
        let card = reopened
            .view()
            .into_iter()
            .find(|card| card.id == id)
            .unwrap();
        assert!(card.can_edit && card.worktree_store_ready && !card.can_resume);
        let recipe = reopened
            .plan(&id)
            .expect("Recreate needs the original recipe");
        assert_eq!(recipe["id"], id);
        reopened.action(id.clone(), CreationAction::Resume).unwrap();
        reopened.action(id.clone(), CreationAction::Stop).unwrap();
        assert_eq!(operation(&reopened, &id), recovered);
        assert_eq!(operation(&reopened, &unrelated)["state"], "recover");
        let intact: Value =
            serde_json::from_slice(&std::fs::read(fake.dir.join("creations.json")).unwrap())
                .unwrap();
        fake.stop(reopened);

        for invalid in [false, true] {
            let mut damaged = intact.clone();
            if invalid {
                damaged["operations"][id.as_str()]["worktree_refusal_id"] = json!("not-a-uuid");
            } else {
                damaged["operations"][id.as_str()]
                    .as_object_mut()
                    .unwrap()
                    .remove("worktree_refusal_id");
            }
            let bytes = serde_json::to_vec(&damaged).unwrap();
            std::fs::write(fake.dir.join("creations.json"), &bytes).unwrap();
            let calls = fake.log().len();
            let mut services = fake.services();
            services.recovery_mac = true;
            let host = CreationHost::new(fake.dir.join("creations.json"), services);
            assert!(host.flush_journal_for_test());
            assert!(host.plan(&id).is_none());
            for action in [
                CreationAction::Resume,
                CreationAction::Check,
                CreationAction::Stop,
                CreationAction::Hide,
                CreationAction::Show,
            ] {
                assert!(host.action(id.clone(), action).is_err());
            }
            assert_eq!(
                std::fs::read(fake.dir.join("creations.json")).unwrap(),
                bytes
            );
            assert_eq!(fake.log().len(), calls);
            fake.stop(host);
        }
    }

    #[test]
    fn an_ordinary_folder_launch_is_guarded_and_waits_for_binding() {
        let fake = Fake::new();
        let host = fake.host();
        let id = admitted(&host, plan());
        state(&host, &id, "confirming");
        let operation = operation(&host, &id);
        let commands = fake.log();
        let dirs = commands
            .iter()
            .position(|args| args.first().is_some_and(|arg| arg == "dirs"))
            .unwrap();
        let launch = commands
            .iter()
            .position(|args| args.contains(&"codex".into()))
            .unwrap();
        assert!(dirs < launch);
        assert!(!commands
            .iter()
            .any(|args| args.contains(&"worktrees".into())));
        assert_eq!(
            &commands[launch][..3],
            ["--expect-machine", MACHINE, "codex"]
        );
        assert!(commands[launch].contains(&"-d".into()));
        assert!(lock(&fake.probe.bound).is_empty());
        assert!(!lock(&fake.probe.remembered).is_empty());
        let launch_id = text(&operation, "launch_id");
        check(
            &host,
            &fake,
            &id,
            BindingListing {
                online: true,
                sessions: vec![session(launch_id)],
                ended_launches: Vec::new(),
            },
        );
        state(&host, &id, "bound");
        assert!(host.view().is_empty());
        assert_eq!(lock(&fake.probe.bound).as_slice(), ["codex/repo/created"]);
        assert!(host.plan(&id).is_none());
        assert!(host.action(id, CreationAction::Resume).is_err());
        fake.stop(host);
    }

    #[test]
    fn auto_verifies_then_creates_once_and_launches_in_the_receipted_checkout() {
        let fake = Fake::new();
        let host = fake.host();
        let mut choices = choices();
        choices.auto_preferred = true;
        choices.automatic_available = true;
        let id = admitted(&host, serde_json::to_value(launch::plan(&choices)).unwrap());
        state(&host, &id, "confirming");
        let commands = fake.log();
        let catalog = commands
            .iter()
            .position(|args| {
                args.contains(&"--creation".into()) && args.contains(&"worktrees".into())
            })
            .unwrap();
        let create = commands
            .iter()
            .position(|args| args.contains(&"create".into()))
            .unwrap();
        let launch = commands
            .iter()
            .position(|args| args.contains(&"codex".into()))
            .unwrap();
        assert!(catalog < create && create < launch);
        assert_eq!(
            commands
                .iter()
                .filter(|args| args.contains(&"create".into()))
                .count(),
            1
        );
        assert!(commands[create].contains(&"--receipt".into()));
        assert!(commands[launch].contains(&"/srv/repo-work-1".into()));
        assert!(flag(&operation(&host, &id), "worktree_done"));
        fake.stop(host);
    }

    #[test]
    fn a_repository_is_checked_then_cloned_before_project_placement() {
        let fake = Fake::new();
        let host = fake.host();
        let mut choices = choices();
        choices.project.clear();
        choices.repository = Some(launch::RepositoryChoice {
            url: "https://example.com/repo.git".into(),
            parent: "/srv".into(),
            name: "repo".into(),
            destination: "/srv/repo".into(),
            new_project: true,
            project_name: "Repository".into(),
            ..Default::default()
        });
        let id = admitted(&host, serde_json::to_value(launch::plan(&choices)).unwrap());
        state(&host, &id, "confirming");
        let commands = fake.log();
        let check = commands
            .iter()
            .position(|args| args.contains(&"check".into()))
            .unwrap();
        let clone = commands
            .iter()
            .position(|args| args.contains(&"clone".into()))
            .unwrap();
        let launch = commands
            .iter()
            .position(|args| args.contains(&"codex".into()))
            .unwrap();
        assert!(check < clone && clone < launch);
        let placements = lock(&fake.probe.placements);
        assert!(placements
            .iter()
            .any(|placed| placed.create.is_some() && placed.add_folder.is_some()));
        drop(placements);
        fake.stop(host);
    }

    fn repository_plan() -> Value {
        let mut selected = choices();
        selected.project.clear();
        selected.repository = Some(launch::RepositoryChoice {
            url: "https://example.invalid/repo.git".into(),
            parent: "/srv".into(),
            name: "repo".into(),
            destination: "/srv/repo".into(),
            new_project: true,
            project_name: "Repository".into(),
            ..Default::default()
        });
        serde_json::to_value(launch::plan(&selected)).unwrap()
    }
    fn service_clone_probe(fake: &Fake, calls: Arc<Mutex<Vec<bool>>>) -> Services {
        let mut services = fake.services();
        let journal = fake.dir.join("creations.json");
        services.service_clone = Some(Arc::new(move |id, operation, fresh, _, _| {
            // The exact reducer checkpoint is durable before the original
            // service intent. Presentation/recovery never supplies fresh Start.
            let saved: Value = serde_json::from_slice(&std::fs::read(&journal).unwrap()).unwrap();
            if fresh {
                assert_eq!(saved["operations"][id], *operation);
            } else {
                assert_eq!(saved["operations"][id]["clone_id"], operation["clone_id"]);
            }
            assert_eq!(
                operation["repository_action"],
                if fresh { "clone" } else { "status" }
            );
            lock(&calls).push(fresh);
            Some(creation::Answer {
                ok: false,
                data: Value::Null,
                error: zerus_client_core::repository::UNCONFIRMED_OPERATION.into(),
            })
        }));
        services
    }
    #[test]
    fn service_clone_uses_only_direct_start_once_after_durable_checkpoint_and_checks_without_replay(
    ) {
        let fake = Fake::new();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let host = CreationHost::new(
            fake.dir.join("creations.json"),
            service_clone_probe(&fake, calls.clone()),
        );
        let id = admitted(&host, repository_plan());
        state(&host, &id, "unknown");
        assert_eq!(*lock(&calls), [true]);
        host.action(id.clone(), CreationAction::Check).unwrap();
        wait("service clone lookup", || lock(&calls).len() == 2);
        state(&host, &id, "unknown");
        assert_eq!(*lock(&calls), [true, false]);
        assert!(!fake
            .log()
            .iter()
            .any(|args| args.first().is_some_and(|v| v == "repository")
                && args
                    .get(1)
                    .is_some_and(|v| matches!(v.as_str(), "clone" | "status"))));
        fake.stop(host);
        let host = CreationHost::new(
            fake.dir.join("creations.json"),
            service_clone_probe(&fake, calls.clone()),
        );
        state(&host, &id, "recover");
        host.action(id.clone(), CreationAction::Resume).unwrap();
        assert!(host.flush_journal_for_test());
        assert_eq!(
            lock(&calls).len(),
            2,
            "Resume cannot restart an unknown clone"
        );
        host.action(id.clone(), CreationAction::Check).unwrap();
        wait("recovered service clone lookup", || lock(&calls).len() == 3);
        state(&host, &id, "unknown");
        assert_eq!(*lock(&calls), [true, false, false]);
        fake.stop(host);
    }
    #[test]
    fn remote_repository_clone_and_status_use_the_peer_route_not_the_local_callback() {
        let fake = Fake::new();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let host = CreationHost::new(
            fake.dir.join("creations.json"),
            service_clone_probe(&fake, calls.clone()),
        );
        // A remote destination must not reach the local desktop-service clone
        // callback; it keeps the guarded native repository route.
        let mut remote = repository_plan();
        remote["host"] = serde_json::json!("mac");
        let id = admitted(&host, remote);
        wait("remote clone peer route", || {
            fake.log()
                .iter()
                .any(|args| args.iter().any(|v| v == "repository"))
        });
        host.action(id.clone(), CreationAction::Check).unwrap();
        wait("remote status peer route", || {
            fake.log()
                .iter()
                .filter(|args| args.iter().any(|v| v == "repository"))
                .count()
                >= 2
        });
        assert!(
            lock(&calls).is_empty(),
            "a remote clone or status used the local service callback"
        );
        fake.stop(host);
    }

    #[test]
    fn a_definitely_unsent_service_clone_fails_and_frees_its_request() {
        let fake = Fake::new();
        let mut services = fake.services();
        services.service_clone = Some(Arc::new(|_, operation, fresh, _, _| {
            assert!(fresh);
            crate::desktop_service::creation_clone::unsent(operation)
        }));
        let host = CreationHost::new(fake.dir.join("creations.json"), services);
        let id = admitted(&host, repository_plan());
        state(&host, &id, "failed");
        let value = operation(&host, &id);
        assert_eq!(value["failed_stage"], "cloning");
        assert_eq!(
            value["error"],
            crate::desktop_service::creation_clone::NOT_SENT
        );
        // The never-sent request is retired, so Continue can try again.
        assert!(value.get("clone_id").is_none(), "{value}");
        assert_eq!(value["clone_previous"].as_array().unwrap().len(), 1);
        assert!(creation::can_resume(&value));
        fake.stop(host);
    }

    fn service_worktree_probe(fake: &Fake, calls: Arc<Mutex<Vec<(bool, bool)>>>) -> Services {
        let mut services = fake.services();
        let journal = fake.dir.join("creations.json");
        services.service_worktree = Some(Arc::new(move |id, operation, fresh, wait, _| {
            // The exact reducer checkpoint is durable before the original
            // service intent. Presentation/recovery never supplies fresh Start.
            let saved: Value = serde_json::from_slice(&std::fs::read(&journal).unwrap()).unwrap();
            if fresh {
                assert_eq!(saved["operations"][id], *operation);
                assert!(wait);
            } else {
                assert_eq!(
                    saved["operations"][id]["worktree_id"],
                    operation["worktree_id"]
                );
            }
            lock(&calls).push((fresh, wait));
            Some(creation::Answer {
                ok: false,
                data: Value::Null,
                error: zerus_client_core::repository::UNCONFIRMED_OPERATION.into(),
            })
        }));
        services
    }
    #[test]
    fn service_worktree_uses_only_direct_start_once_after_durable_checkpoint_and_checks_without_replay(
    ) {
        let fake = Fake::new();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let host = CreationHost::new(
            fake.dir.join("creations.json"),
            service_worktree_probe(&fake, calls.clone()),
        );
        let id = admitted(&host, worktree_plan());
        state(&host, &id, "unknown");
        assert_eq!(*lock(&calls), [(true, true)]);
        let original = operation(&host, &id)["worktree_id"].clone();
        host.action(id.clone(), CreationAction::Check).unwrap();
        wait("service worktree lookup", || lock(&calls).len() == 2);
        state(&host, &id, "unknown");
        assert_eq!(*lock(&calls), [(true, true), (false, false)]);
        assert_eq!(
            operation(&host, &id)["worktree_id"],
            original,
            "never a new UUID"
        );
        // Neither the original create nor its receipt went to the direct CLI.
        assert!(!fake.log().iter().any(|args| {
            args.iter().any(|v| v == "worktrees")
                && args.iter().any(|v| v == "create" || v == "status")
        }));
        fake.stop(host);
        let host = CreationHost::new(
            fake.dir.join("creations.json"),
            service_worktree_probe(&fake, calls.clone()),
        );
        state(&host, &id, "recover");
        host.action(id.clone(), CreationAction::Resume).unwrap();
        assert!(host.flush_journal_for_test());
        assert_eq!(
            lock(&calls).len(),
            2,
            "Resume cannot restart an unknown worktree"
        );
        host.action(id.clone(), CreationAction::Check).unwrap();
        wait("recovered service worktree lookup", || {
            lock(&calls).len() == 3
        });
        state(&host, &id, "unknown");
        assert_eq!(
            *lock(&calls),
            [(true, true), (false, false), (false, false)]
        );
        fake.stop(host);
    }
    /// A service stand-in with the transport's own checks: the fresh intent
    /// is verified and its original stored once; every read derives the plan
    /// from the current operation, and only a lookup of the exact admitted
    /// plan answers, through the transport's `settled`.
    struct Original {
        /// Each fresh create's outcome in order; "created" once they run out.
        statuses: Mutex<std::collections::VecDeque<&'static str>>,
        /// Cleared: the selected service lacks the worktree kind (an older
        /// CLI), so the transport routes every call to the direct path.
        supported: AtomicBool,
        /// Set: status reads wait until the host shuts down, then go
        /// unanswered.
        hold_reads: AtomicBool,
        /// Call indexes whose replies are lost.
        lost: Vec<usize>,
        receipt: Mutex<Option<zerus_client_core::desktop::creation_worktree::Receipt>>,
        calls: Mutex<Vec<(bool, bool)>>,
    }
    fn faithful_service(fake: &Fake, original: Arc<Original>) -> Services {
        use zerus_client_core::desktop::creation_worktree as wire;
        const EPOCH: &str = "33333333-3333-4333-8333-333333333333";
        let mut services = fake.services();
        services.service_worktree = Some(Arc::new(move |id, operation, fresh, wait, shutdown| {
            let index = {
                let mut calls = lock(&original.calls);
                calls.push((fresh, wait));
                calls.len() - 1
            };
            let unconfirmed = creation::Answer {
                ok: false,
                data: Value::Null,
                error: zerus_client_core::repository::UNCONFIRMED_OPERATION.into(),
            };
            if !wait && original.hold_reads.load(Ordering::Acquire) {
                while !shutdown.load(Ordering::Acquire) {
                    std::thread::sleep(Duration::from_millis(5));
                }
                return Some(unconfirmed);
            }
            // The transport's routing: a completed probe without the kind
            // goes direct; a create without fresh consent is never sent.
            if !original.supported.load(Ordering::Acquire) {
                return None;
            }
            if wait && !fresh {
                return Some(
                    crate::desktop_service::creation_worktree::unsent(operation)
                        .unwrap_or(unconfirmed),
                );
            }
            let scope = wire::Scope {
                configuration: "a".repeat(64),
                service_epoch: EPOCH.into(),
            };
            let Some(plan) = wire::Plan::from_operation(id, operation) else {
                return Some(unconfirmed);
            };
            if fresh {
                let status = lock(&original.statuses).pop_front().unwrap_or("created");
                let verified = wire::Intent {
                    scope: scope.clone(),
                    creation_id: id.into(),
                    worktree_request_id: plan.worktree_request_id.clone(),
                    revision: operation["revision"].as_u64().unwrap(),
                    original: operation.to_string(),
                }
                .verify()
                .unwrap();
                let created = status == "created";
                let mut receipt = json!({"schema":1,"request_id":plan.worktree_request_id,
                    "fingerprint":plan.request_fingerprint().unwrap(),"status":status,
                    "path":plan.destination,"common_dir":plan.common_dir,"branch":plan.branch,
                    "effects_started":created});
                if !created {
                    receipt["detail"] = json!("The destination already exists.");
                }
                *lock(&original.receipt) = Some(wire::Receipt {
                    binding: verified.binding,
                    admission_epoch: EPOCH.into(),
                    revision: 3,
                    phase: if created {
                        wire::Phase::Created
                    } else {
                        wire::Phase::Failed
                    },
                    drained: true,
                    code: String::new(),
                    worktree: wire::project(&receipt),
                });
            }
            if original.lost.contains(&index) {
                return Some(unconfirmed);
            }
            let query = wire::Query::for_plan(scope.clone(), id.into(), &plan).unwrap();
            let receipt = lock(&original.receipt).clone();
            let lookup = wire::Lookup {
                abi: wire::ABI.into(),
                request_id: query.request_id.clone(),
                scope,
                read_only: true,
                found: receipt.is_some(),
                receipt,
            };
            if !lookup.matches(&query) {
                return Some(unconfirmed);
            }
            Some(
                lookup
                    .receipt
                    .and_then(|r| {
                        crate::desktop_service::creation_worktree::settled(&r, &plan, wait)
                    })
                    .unwrap_or(unconfirmed),
            )
        }));
        services
    }
    fn original(status: &'static str, lost: &[usize]) -> Arc<Original> {
        Arc::new(Original {
            statuses: Mutex::new([status].into()),
            supported: AtomicBool::new(true),
            hold_reads: AtomicBool::new(false),
            lost: lost.to_vec(),
            receipt: Mutex::new(None),
            calls: Mutex::new(Vec::new()),
        })
    }
    fn launched_in_checkout(fake: &Fake) {
        let commands = fake.log();
        assert!(commands.iter().any(
            |args| args.contains(&"codex".into()) && args.contains(&"/srv/repo-work-1".into())
        ));
        // Neither the original create nor its receipt went to the direct CLI.
        assert!(!commands.iter().any(|args| {
            args.iter().any(|v| v == "worktrees")
                && args.iter().any(|v| v == "create" || v == "status")
        }));
    }
    #[test]
    fn a_created_service_worktree_verifies_its_exact_original_and_launches_in_the_checkout() {
        let fake = Fake::new();
        let original = original("created", &[]);
        let host = CreationHost::new(
            fake.dir.join("creations.json"),
            faithful_service(&fake, original.clone()),
        );
        let id = admitted(&host, worktree_plan());
        state(&host, &id, "confirming");
        // The original create, then the final status read after preparation
        // moved the target: both bound to the one admitted plan.
        assert_eq!(*lock(&original.calls), [(true, true), (false, false)]);
        let value = operation(&host, &id);
        assert!(flag(&value, "worktree_done"));
        assert_eq!(value["worktree_source"], json!("/srv/repo"));
        assert_eq!(value["target"], json!("/srv/repo-work-1"));
        launched_in_checkout(&fake);
        fake.stop(host);
    }
    #[test]
    fn a_prepared_service_worktree_resumes_after_restart_through_its_exact_original() {
        let fake = Fake::new();
        // The final status read's reply is lost once.
        let original = original("created", &[1]);
        let host = CreationHost::new(
            fake.dir.join("creations.json"),
            faithful_service(&fake, original.clone()),
        );
        let id = admitted(&host, worktree_plan());
        state(&host, &id, "unknown");
        assert!(flag(&operation(&host, &id), "worktree_done"));
        fake.stop(host);
        let host = CreationHost::new(
            fake.dir.join("creations.json"),
            faithful_service(&fake, original.clone()),
        );
        state(&host, &id, "recover");
        host.action(id.clone(), CreationAction::Resume).unwrap();
        state(&host, &id, "confirming");
        assert_eq!(
            *lock(&original.calls),
            [(true, true), (false, false), (false, false)],
            "one original create; recovery only reads it"
        );
        launched_in_checkout(&fake);
        fake.stop(host);
    }
    #[test]
    fn a_lost_reply_then_check_records_a_definite_failure_and_frees_its_request() {
        let fake = Fake::new();
        // The original failed before any effect; its admission reply is lost.
        let original = original("failed", &[0]);
        let host = CreationHost::new(
            fake.dir.join("creations.json"),
            faithful_service(&fake, original.clone()),
        );
        let id = admitted(&host, worktree_plan());
        state(&host, &id, "unknown");
        let request = operation(&host, &id)["worktree_id"].clone();
        // An Unknown original is never resumed: Continue grants nothing, and
        // its only service contact stays a read of that original.
        let _ = host.action(id.clone(), CreationAction::Resume);
        host.action(id.clone(), CreationAction::Check).unwrap();
        state(&host, &id, "failed");
        assert_eq!(*lock(&original.calls), [(true, true), (false, false)]);
        let value = operation(&host, &id);
        assert!(value.get("worktree_id").is_none(), "{value}");
        assert!(value["worktree_previous"]
            .as_array()
            .unwrap()
            .contains(&request));
        fake.stop(host);
    }
    /// A launch service stand-in: it records each call, checks that a fresh
    /// intent carries the exact durable checkpoint, and answers as told,
    /// with the transport's own routing: a service without the kind (`Direct`)
    /// answers so for any call, and a launch without fresh consent is never
    /// sent.
    fn service_launch_probe(
        fake: &Fake,
        calls: Arc<Mutex<Vec<bool>>>,
        answer: fn() -> crate::desktop_service::creation_launch::LaunchAnswer,
    ) -> Services {
        with_launch_probe(fake.services(), fake, calls, answer)
    }
    fn with_launch_probe(
        mut services: Services,
        fake: &Fake,
        calls: Arc<Mutex<Vec<bool>>>,
        answer: fn() -> crate::desktop_service::creation_launch::LaunchAnswer,
    ) -> Services {
        use crate::desktop_service::creation_launch::{LaunchAnswer, NOT_SENT};
        let journal = fake.dir.join("creations.json");
        services.service_launch = Some(Arc::new(move |id, operation, fresh, _| {
            let saved: Value = serde_json::from_slice(&std::fs::read(&journal).unwrap()).unwrap();
            if fresh {
                assert_eq!(saved["operations"][id], *operation, "durable checkpoint");
                assert_eq!(text(operation, "state"), "launching");
                assert!(flag(operation, "launch_dispatched"));
            }
            lock(&calls).push(fresh);
            match answer() {
                LaunchAnswer::Direct => LaunchAnswer::Direct,
                _ if !fresh => LaunchAnswer::Unsent(NOT_SENT.into()),
                answer => answer,
            }
        }));
        services
    }
    fn launched_directly(fake: &Fake) -> bool {
        fake.log().iter().any(|args| {
            args.iter().any(|v| v == "--new") && args.iter().any(|v| v == "--launch-id")
        })
    }
    #[test]
    fn a_fresh_service_launch_runs_once_after_its_durable_checkpoint() {
        use crate::desktop_service::creation_launch::LaunchAnswer;
        let fake = Fake::new();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let host = CreationHost::new(
            fake.dir.join("creations.json"),
            service_launch_probe(&fake, calls.clone(), || LaunchAnswer::Launched),
        );
        let id = admitted(&host, plan());
        state(&host, &id, "confirming");
        assert_eq!(*lock(&calls), [true]);
        assert!(
            !launched_directly(&fake),
            "the GUI never launches it itself"
        );
        fake.stop(host);
    }
    #[test]
    fn a_known_service_launch_failure_can_edit_but_never_dispatches_its_original_again() {
        use crate::desktop_service::creation_launch::LaunchAnswer;
        let fake = Fake::new();
        let calls = Arc::new(AtomicUsize::new(0));
        let seen = calls.clone();
        let mut services = fake.services();
        services.service_launch = Some(Arc::new(move |_, _, _, _| {
            seen.fetch_add(1, Ordering::SeqCst);
            LaunchAnswer::Failed("This session already has an account.".into())
        }));
        let host = CreationHost::new(fake.dir.join("creations.json"), services);
        let id = admitted(&host, plan());
        state(&host, &id, "failed");
        let original = operation(&host, &id)["launch_id"].clone();
        assert!(host.plan(&id).is_some());
        assert!(host.view()[0].can_edit && !host.view()[0].can_resume);
        host.action(id.clone(), CreationAction::Resume).unwrap();
        assert!(host.arrange_for_test(|| {}));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(operation(&host, &id)["launch_id"], original);
        assert!(flag(&operation(&host, &id), "launch_dispatched"));
        assert!(!launched_directly(&fake));
        fake.stop(host);
    }

    #[test]
    fn explicit_check_reads_only_the_original_failure_and_missing_evidence_stays_unknown() {
        use crate::desktop_service::creation_launch::LaunchAnswer;
        for found in [false, true] {
            let fake = Fake::new();
            let sends = Arc::new(AtomicUsize::new(0));
            let sent = sends.clone();
            let reads = Arc::new(AtomicUsize::new(0));
            let read = reads.clone();
            let mut services = fake.services();
            services.service_launch = Some(Arc::new(move |_, _, _, _| {
                sent.fetch_add(1, Ordering::SeqCst);
                LaunchAnswer::Unconfirmed("lost reply".into())
            }));
            services.service_launch_lookup = Some(Arc::new(move |_, _, _| {
                read.fetch_add(1, Ordering::SeqCst);
                found.then(|| LaunchAnswer::Failed("The existing name was refused.".into()))
            }));
            let host = CreationHost::new(fake.dir.join("creations.json"), services);
            let id = admitted(&host, plan());
            state(&host, &id, "unknown");
            let original = operation(&host, &id)["launch_id"].clone();
            host.action(id.clone(), CreationAction::Check).unwrap();
            wait("original lookup", || reads.load(Ordering::SeqCst) == 1);
            if found {
                state(&host, &id, "failed");
                assert!(host.plan(&id).is_some());
            } else {
                assert!(host.arrange_for_test(|| {}));
                assert_eq!(text(&operation(&host, &id), "state"), "unknown");
                assert!(host.plan(&id).is_none());
            }
            host.action(id.clone(), CreationAction::Resume).unwrap();
            assert!(host.arrange_for_test(|| {}));
            assert_eq!(sends.load(Ordering::SeqCst), 1);
            assert_eq!(operation(&host, &id)["launch_id"], original);
            assert!(flag(&operation(&host, &id), "launch_dispatched"));
            assert!(!launched_directly(&fake));
            fake.stop(host);
        }
    }

    #[test]
    fn continue_after_a_definitely_unsent_submit_has_fresh_consent_for_the_reserved_launch() {
        use crate::desktop_service::creation_launch::{self, LaunchAnswer};
        let fake = Fake::new();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let seen = calls.clone();
        let mut services = fake.services();
        services.service_launch = Some(Arc::new(move |id, operation, fresh, shutdown| {
            let mut calls = lock(&seen);
            calls.push((text(operation, "launch_id").to_owned(), fresh));
            if calls.len() == 1 {
                return creation_launch::call(None, id, operation, fresh, shutdown);
            }
            if fresh {
                LaunchAnswer::Launched
            } else {
                LaunchAnswer::Unsent(creation_launch::NOT_SENT.into())
            }
        }));
        let host = CreationHost::new(fake.dir.join("creations.json"), services);
        let id = admitted(&host, plan());
        state(&host, &id, "failed");
        let replacement = operation(&host, &id)["launch_id"].clone();
        assert_eq!(lock(&calls).len(), 1);
        assert!(lock(&calls)[0].1);
        assert!(!flag(&operation(&host, &id), "launch_dispatched"));
        assert_ne!(replacement, lock(&calls)[0].0);
        host.action(id.clone(), CreationAction::Resume).unwrap();
        state(&host, &id, "confirming");
        assert_eq!(lock(&calls).len(), 2);
        assert!(lock(&calls)[1].1);
        assert_eq!(replacement, lock(&calls)[1].0);
        host.action(id.clone(), CreationAction::Resume).unwrap();
        assert!(host.arrange_for_test(|| {}));
        assert_eq!(
            lock(&calls).len(),
            2,
            "no regrant for an already dispatched launch"
        );
        assert!(!launched_directly(&fake));
        fake.stop(host);
    }
    #[test]
    fn a_service_without_launch_support_launches_on_the_direct_path() {
        use crate::desktop_service::creation_launch::LaunchAnswer;
        let fake = Fake::new();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let host = CreationHost::new(
            fake.dir.join("creations.json"),
            service_launch_probe(&fake, calls.clone(), || LaunchAnswer::Direct),
        );
        let id = admitted(&host, plan());
        state(&host, &id, "confirming");
        // The completed probe found no launch kind: nothing reached the
        // service, and the unchanged direct path launched it once.
        assert_eq!(*lock(&calls), [true]);
        assert!(launched_directly(&fake));
        assert_eq!(operation(&host, &id)["launch_id"], json!(id));
        fake.stop(host);
    }
    #[test]
    fn an_unconfirmed_service_launch_is_unknown_and_never_sent_again() {
        use crate::desktop_service::creation_launch::LaunchAnswer;
        let fake = Fake::new();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let host = CreationHost::new(
            fake.dir.join("creations.json"),
            service_launch_probe(&fake, calls.clone(), || {
                LaunchAnswer::Unconfirmed(
                    zerus_client_core::repository::UNCONFIRMED_OPERATION.into(),
                )
            }),
        );
        let id = admitted(&host, plan());
        state(&host, &id, "unknown");
        let original = operation(&host, &id)["launch_id"].clone();
        host.action(id.clone(), CreationAction::Check).unwrap();
        assert!(host.flush_journal_for_test());
        assert_eq!(*lock(&calls), [true], "Check never starts it again");
        assert_eq!(operation(&host, &id)["launch_id"], original);
        assert!(!launched_directly(&fake));
        fake.stop(host);
    }
    #[test]
    fn other_agents_launch_directly_and_a_task_started_local_session_launches_in_service_mode() {
        use crate::desktop_service::creation_launch::LaunchAnswer;
        // OpenCode is outside the closed detached agent set: the direct path.
        let fake = Fake::new();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let host = CreationHost::new(
            fake.dir.join("creations.json"),
            service_launch_probe(&fake, calls.clone(), || LaunchAnswer::Launched),
        );
        let mut opencode = plan();
        opencode["cmd"] = json!("opencode");
        let id = admitted(&host, opencode);
        // The fake CLI has no OpenCode reply, so its direct launch ends unknown.
        state(&host, &id, "unknown");
        assert!(lock(&calls).is_empty(), "never the service");
        assert!(launched_directly(&fake), "the direct launch ran");
        fake.stop(host);
        // The task executor's Start (the same New session button, with a
        // reserved identity) is a fresh Submit: one service launch.
        let fake = Fake::new();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let host = CreationHost::new(
            fake.dir.join("creations.json"),
            service_launch_probe(&fake, calls.clone(), || LaunchAnswer::Launched),
        );
        let reserved = "33333333-3333-4333-8333-333333333333".to_string();
        match host.submit_reserved(plan(), reserved.clone()).unwrap() {
            Admission::Admitted { admitted } => assert_eq!(admitted, reserved),
            other => panic!("refused: {other:?}"),
        }
        state(&host, &reserved, "confirming");
        assert_eq!(*lock(&calls), [true], "one fresh service launch");
        assert!(!launched_directly(&fake));
        fake.stop(host);
    }
    /// A host whose worktree service is `original` and whose launch service
    /// answers `launch`, with its launch calls.
    fn chain_host(
        fake: &Fake,
        original: &Arc<Original>,
        launch: fn() -> crate::desktop_service::creation_launch::LaunchAnswer,
    ) -> (CreationHost, Arc<Mutex<Vec<bool>>>) {
        let launches = Arc::new(Mutex::new(Vec::new()));
        let host = CreationHost::new(
            fake.dir.join("creations.json"),
            with_launch_probe(
                faithful_service(fake, original.clone()),
                fake,
                launches.clone(),
                launch,
            ),
        );
        (host, launches)
    }
    #[test]
    fn one_continue_chains_the_remaining_worktree_and_launch() {
        use crate::desktop_service::creation_launch::LaunchAnswer;
        let fake = Fake::new();
        // The first worktree original fails before any effect.
        let original = originals(&["failed"]);
        let (host, launches) = chain_host(&fake, &original, || LaunchAnswer::Launched);
        let id = admitted(&host, worktree_plan());
        state(&host, &id, "failed");
        // The failed Submit's unused launch consent is gone with it.
        assert!(lock(&launches).is_empty());
        host.action(id.clone(), CreationAction::Resume).unwrap();
        state(&host, &id, "confirming");
        // One fresh create, its final read, then one fresh launch: each step
        // consumed its own binding of the same Continue, in order.
        assert_eq!(
            *lock(&original.calls),
            [(true, true), (true, true), (false, false)]
        );
        assert_eq!(*lock(&launches), [true]);
        assert!(!launched_directly(&fake));
        fake.stop(host);
    }
    #[test]
    fn a_chain_stops_at_a_failed_step_and_another_continue_starts_anew() {
        use crate::desktop_service::creation_launch::LaunchAnswer;
        let fake = Fake::new();
        let original = originals(&["failed", "failed"]);
        let (host, launches) = chain_host(&fake, &original, || LaunchAnswer::Launched);
        let id = admitted(&host, worktree_plan());
        state(&host, &id, "failed");
        host.action(id.clone(), CreationAction::Resume).unwrap();
        wait("the chained create fails again", || {
            lock(&original.calls).len() == 2 && text(&operation(&host, &id), "state") == "failed"
        });
        // The failed step ends the chain: nothing after it is sent.
        assert!(host.arrange_for_test(|| {}));
        assert!(lock(&launches).is_empty());
        host.action(id.clone(), CreationAction::Resume).unwrap();
        state(&host, &id, "confirming");
        assert_eq!(
            *lock(&original.calls),
            [(true, true), (true, true), (true, true), (false, false)]
        );
        assert_eq!(*lock(&launches), [true]);
        fake.stop(host);
    }
    #[test]
    fn a_chain_stops_at_an_unknown_step_which_stays_lookup_only() {
        use crate::desktop_service::creation_launch::LaunchAnswer;
        let fake = Fake::new();
        // The chained create's reply is lost; its original was created.
        let original = original("failed", &[1]);
        let (host, launches) = chain_host(&fake, &original, || LaunchAnswer::Launched);
        let id = admitted(&host, worktree_plan());
        state(&host, &id, "failed");
        host.action(id.clone(), CreationAction::Resume).unwrap();
        state(&host, &id, "unknown");
        // Unknown refuses Continue and is only read; nothing is resent.
        let _ = host.action(id.clone(), CreationAction::Resume);
        host.action(id.clone(), CreationAction::Check).unwrap();
        state(&host, &id, "recover");
        assert!(lock(&launches).is_empty());
        assert_eq!(
            *lock(&original.calls),
            [(true, true), (true, true), (false, false)]
        );
        // A new Continue: its chain covers only what remains, the launch.
        host.action(id.clone(), CreationAction::Resume).unwrap();
        state(&host, &id, "confirming");
        assert_eq!(*lock(&launches), [true]);
        assert_eq!(lock(&original.calls).len(), 4, "only another read");
        fake.stop(host);
    }
    #[test]
    fn a_cancelled_chain_runs_no_later_step() {
        use crate::desktop_service::creation_launch::LaunchAnswer;
        let fake = Fake::new();
        let original = originals(&["failed"]);
        let (host, launches) = chain_host(&fake, &original, || LaunchAnswer::Launched);
        let id = admitted(&host, worktree_plan());
        state(&host, &id, "failed");
        host.action(id.clone(), CreationAction::Resume).unwrap();
        host.action(id.clone(), CreationAction::Stop).unwrap();
        state(&host, &id, "stopped");
        assert!(host.arrange_for_test(|| {}));
        assert_eq!(*lock(&original.calls), [(true, true)]);
        assert!(lock(&launches).is_empty());
        fake.stop(host);
    }
    #[test]
    fn a_chain_ends_with_its_host() {
        use crate::desktop_service::creation_launch::LaunchAnswer;
        let fake = Fake::new();
        let original = originals(&["failed"]);
        let (host, launches) = chain_host(&fake, &original, || LaunchAnswer::Launched);
        let id = admitted(&host, worktree_plan());
        state(&host, &id, "failed");
        // The chained create succeeds; the host is lost during its final read.
        original.hold_reads.store(true, Ordering::Release);
        host.action(id.clone(), CreationAction::Resume).unwrap();
        wait("the held final read", || lock(&original.calls).len() == 3);
        fake.stop(host);
        original.hold_reads.store(false, Ordering::Release);
        assert!(lock(&launches).is_empty());
        // The next host recovers the creation, but no chain: the launch waits
        // for its own explicit Continue.
        let (host, launches) = chain_host(&fake, &original, || LaunchAnswer::Launched);
        state(&host, &id, "recover");
        assert!(host.arrange_for_test(|| {}));
        assert!(lock(&launches).is_empty());
        host.action(id.clone(), CreationAction::Resume).unwrap();
        state(&host, &id, "confirming");
        assert_eq!(*lock(&launches), [true]);
        assert_eq!(
            lock(&original.calls)
                .iter()
                .filter(|(_, wait)| *wait)
                .count(),
            2,
            "no other create"
        );
        fake.stop(host);
    }
    #[test]
    fn each_chained_step_uses_the_service_current_at_that_step() {
        use crate::desktop_service::creation_launch::LaunchAnswer;
        // By the launch, the selected service no longer offers the kind: the
        // consented launch takes the direct path.
        let fake = Fake::new();
        let original = originals(&["failed"]);
        let (host, launches) = chain_host(&fake, &original, || LaunchAnswer::Direct);
        let id = admitted(&host, worktree_plan());
        state(&host, &id, "failed");
        host.action(id.clone(), CreationAction::Resume).unwrap();
        state(&host, &id, "confirming");
        assert_eq!(*lock(&launches), [true]);
        assert!(launched_directly(&fake));
        fake.stop(host);
        // The launch's service is no longer current mid-flight: unconfirmed,
        // never sent again, and the chain ends there.
        let fake = Fake::new();
        let original = originals(&["failed"]);
        let (host, launches) = chain_host(&fake, &original, || {
            LaunchAnswer::Unconfirmed(zerus_client_core::repository::UNCONFIRMED_OPERATION.into())
        });
        let id = admitted(&host, worktree_plan());
        state(&host, &id, "failed");
        host.action(id.clone(), CreationAction::Resume).unwrap();
        state(&host, &id, "unknown");
        let _ = host.action(id.clone(), CreationAction::Resume);
        host.action(id.clone(), CreationAction::Check).unwrap();
        assert!(host.flush_journal_for_test());
        assert_eq!(*lock(&launches), [true]);
        assert!(!launched_directly(&fake));
        fake.stop(host);
    }
    #[test]
    fn one_continue_chains_a_never_sent_clone_and_the_launch() {
        use crate::desktop_service::creation_launch::LaunchAnswer;
        let fake = Fake::new();
        let clones = Arc::new(Mutex::new(Vec::new()));
        let launches = Arc::new(Mutex::new(Vec::new()));
        let mut services = fake.services();
        let seen = clones.clone();
        services.service_clone = Some(Arc::new(move |_, operation, fresh, wait, _| {
            lock(&seen).push((fresh, wait));
            let attempts = lock(&seen).iter().filter(|(fresh, _)| *fresh).count();
            // The transport's rules: never sent without consent; the first
            // fresh clone stops before its admission request.
            if !wait || !fresh || attempts == 1 {
                return crate::desktop_service::creation_clone::unsent(operation);
            }
            Some(creation::Answer {
                ok: true,
                error: String::new(),
                data: json!({"status":"cloned", "request_id":operation["clone_id"],
                    "path":operation["target"], "parent":"/srv", "name":"repo"}),
            })
        }));
        let host = CreationHost::new(
            fake.dir.join("creations.json"),
            with_launch_probe(services, &fake, launches.clone(), || LaunchAnswer::Launched),
        );
        let id = admitted(&host, repository_plan());
        state(&host, &id, "failed");
        let value = operation(&host, &id);
        assert_eq!(
            value["error"],
            crate::desktop_service::creation_clone::NOT_SENT
        );
        assert!(lock(&launches).is_empty());
        host.action(id.clone(), CreationAction::Resume).unwrap();
        state(&host, &id, "confirming");
        assert_eq!(*lock(&clones), [(true, true), (true, true)]);
        assert_eq!(*lock(&launches), [true]);
        let value = operation(&host, &id);
        assert!(flag(&value, "clone_done"));
        assert_eq!(value["clone_previous"].as_array().unwrap().len(), 1);
        fake.stop(host);
    }
    #[test]
    fn explicit_stop_of_a_service_unknown_uses_its_native_lane_without_direct_fallback() {
        let fake = Fake::new();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let mut services = service_worktree_probe(&fake, calls.clone());
        let stops = Arc::new(Mutex::new(Vec::new()));
        let observed = stops.clone();
        services.service_worktree_cancel = Some(Arc::new(move |id, operation, fresh, wait, _| {
            assert!(!fresh && !wait);
            assert_eq!(operation["stop_requested"], true);
            let plan =
                zerus_client_core::desktop::creation_worktree::Plan::from_operation(id, operation)
                    .unwrap();
            lock(&observed).push(plan.worktree_request_id.clone());
            Some(creation::Answer {
                ok: true,
                data: json!({"schema":1,"request_id":plan.worktree_request_id,
                "fingerprint":plan.request_fingerprint().unwrap(),"status":"fenced","future_starts_fenced":true,"past_outcome":"unknown"}),
                error: String::new(),
            })
        }));
        let host = CreationHost::new(fake.dir.join("creations.json"), services);
        let id = admitted(&host, worktree_plan());
        state(&host, &id, "unknown");
        let original = operation(&host, &id)["worktree_id"]
            .as_str()
            .unwrap()
            .to_owned();
        host.action(id.clone(), CreationAction::Stop).unwrap();
        state(&host, &id, "stopped");
        let card = host.view().into_iter().find(|c| c.id == id).unwrap();
        assert!(card.worktree_fenced && card.worktree_pending && card.can_edit);
        assert!(!card.can_resume);
        assert!(card.error.contains("outcome is unknown"));
        assert_eq!(operation(&host, &id)["worktree_id"], original);
        assert_eq!(*lock(&stops), [original]);
        assert!(
            fake.log()
                .iter()
                .all(|args| !args.iter().any(|a| a == "cancel")),
            "a sent service request never falls back to default_hgs cancel"
        );
        host.action(id.clone(), CreationAction::Resume).unwrap();
        assert!(host.arrange_for_test(|| {}));
        assert_eq!(calls.lock().unwrap().len(), 1);
        host.action(id.clone(), CreationAction::Hide).unwrap();
        assert!(!operation(&host, &id)["show_pending"].as_bool().unwrap());
        fake.stop(host);
    }

    #[test]
    fn a_definitely_unsent_service_worktree_fails_and_frees_its_request() {
        let fake = Fake::new();
        let mut services = fake.services();
        services.service_worktree = Some(Arc::new(|_, operation, fresh, _, _| {
            assert!(fresh);
            crate::desktop_service::creation_worktree::unsent(operation)
        }));
        let host = CreationHost::new(fake.dir.join("creations.json"), services);
        let id = admitted(&host, worktree_plan());
        state(&host, &id, "failed");
        let value = operation(&host, &id);
        assert_eq!(value["failed_stage"], "worktree");
        assert_eq!(
            value["error"],
            crate::desktop_service::creation_worktree::NOT_SENT
        );
        // Only a definitely effect-free original is retired for a later retry.
        assert!(value.get("worktree_id").is_none());
        assert_eq!(value["worktree_previous"].as_array().unwrap().len(), 1);
        fake.stop(host);
    }

    fn originals(statuses: &[&'static str]) -> Arc<Original> {
        let original = original("created", &[]);
        *lock(&original.statuses) = statuses.iter().copied().collect();
        original
    }
    /// The direct CLI's own worktree `create` and `status` calls.
    fn direct_worktree_calls(fake: &Fake) -> (usize, usize) {
        let log = fake.log();
        let count = |verb: &str| {
            log.iter()
                .filter(|args| {
                    args.iter().any(|v| v == "worktrees") && args.iter().any(|v| v == verb)
                })
                .count()
        };
        (count("create"), count("status"))
    }
    #[test]
    fn continue_after_a_definite_service_failure_sends_one_fresh_create() {
        let fake = Fake::new();
        // The first original fails before any effect; the next is created.
        let original = originals(&["failed"]);
        let host = CreationHost::new(
            fake.dir.join("creations.json"),
            faithful_service(&fake, original.clone()),
        );
        let id = admitted(&host, worktree_plan());
        state(&host, &id, "failed");
        let retired = operation(&host, &id)["worktree_previous"][0].clone();
        assert_eq!(*lock(&original.calls), [(true, true)]);
        // The explicit Continue grants one fresh consent for the next step:
        // one create of a new request, then only its final read.
        host.action(id.clone(), CreationAction::Resume).unwrap();
        state(&host, &id, "confirming");
        assert_eq!(
            *lock(&original.calls),
            [(true, true), (true, true), (false, false)]
        );
        let value = operation(&host, &id);
        assert!(flag(&value, "worktree_done"));
        assert_ne!(value["worktree_id"], retired);
        launched_in_checkout(&fake);
        // A replayed Continue is refused and sends nothing.
        let _ = host.action(id.clone(), CreationAction::Resume);
        assert!(host.arrange_for_test(|| {}));
        assert_eq!(lock(&original.calls).len(), 3);
        fake.stop(host);
    }
    #[test]
    fn an_older_service_sends_every_worktree_call_down_the_direct_path() {
        let fake = Fake::new();
        let original = original("created", &[]);
        original.supported.store(false, Ordering::Release);
        let host = CreationHost::new(
            fake.dir.join("creations.json"),
            faithful_service(&fake, original.clone()),
        );
        let id = admitted(&host, worktree_plan());
        state(&host, &id, "confirming");
        // Both the probe-refused create and its final read ran directly, as
        // before the service; nothing became Unknown.
        assert_eq!(*lock(&original.calls), [(true, true), (false, false)]);
        assert_eq!(direct_worktree_calls(&fake), (1, 1));
        assert!(flag(&operation(&host, &id), "worktree_done"));
        fake.stop(host);
    }
    #[test]
    fn continue_after_the_service_lost_the_kind_retries_on_the_direct_path() {
        let fake = Fake::new();
        let original = originals(&["failed"]);
        let host = CreationHost::new(
            fake.dir.join("creations.json"),
            faithful_service(&fake, original.clone()),
        );
        let id = admitted(&host, worktree_plan());
        state(&host, &id, "failed");
        // The selected service no longer offers the kind (an older CLI).
        original.supported.store(false, Ordering::Release);
        host.action(id.clone(), CreationAction::Resume).unwrap();
        state(&host, &id, "confirming");
        assert_eq!(
            *lock(&original.calls),
            [(true, true), (true, true), (false, false)]
        );
        assert_eq!(direct_worktree_calls(&fake), (1, 1));
        fake.stop(host);
    }
    #[test]
    fn a_task_started_local_worktree_sends_one_fresh_intent() {
        let fake = Fake::new();
        let original = original("created", &[]);
        let host = CreationHost::new(
            fake.dir.join("creations.json"),
            faithful_service(&fake, original.clone()),
        );
        // The task executor's Start: the same explicit native Submit with a
        // reserved identity.
        let id = "99999999-9999-4999-8999-999999999999".to_owned();
        assert!(matches!(
            host.submit_reserved(worktree_plan(), id.clone()).unwrap(),
            Admission::Admitted { .. }
        ));
        state(&host, &id, "confirming");
        assert_eq!(*lock(&original.calls), [(true, true), (false, false)]);
        launched_in_checkout(&fake);
        fake.stop(host);
    }
    /// A creation at the Continue: revision 4, a retired clone and worktree
    /// (no open request), and the launch ID reserved before it.
    fn chained() -> (BTreeMap<String, Chain>, Value) {
        let operation = json!({"revision": 4, "cmd": "codex", "source": "/srv/repo",
            "launch_id": "launch"});
        let mut chains = BTreeMap::new();
        chains.insert("c".to_owned(), Chain::new(&operation));
        (chains, operation)
    }
    fn later(operation: &Value, fields: Value) -> Value {
        let mut next = operation.clone();
        next["revision"] = json!(9);
        for (key, value) in fields.as_object().unwrap() {
            next[key] = value.clone();
        }
        next
    }
    #[test]
    fn a_continue_chain_authorizes_each_remaining_step_once_in_order() {
        let (mut chains, operation) = chained();
        let step = |chains: &mut BTreeMap<String, Chain>, kind, fields, request: &str| {
            chain_step(chains, "c", kind, &later(&operation, fields), request)
        };
        assert!(step(&mut chains, Step::Clone, json!({}), "clone-2"));
        // The worktree only after the clone's definite success.
        assert!(step(
            &mut chains,
            Step::Worktree,
            json!({"clone_done": true}),
            "tree-2"
        ));
        assert!(step(
            &mut chains,
            Step::Launch,
            json!({"clone_done": true, "worktree_done": true}),
            "launch"
        ));
        // Each binding is consumed once, and the chain only moves forward.
        assert!(!step(&mut chains, Step::Launch, json!({}), "launch"));
        assert!(chains.is_empty());
        // Another creation has no chain.
        let (mut chains, _) = chained();
        assert!(!chain_step(
            &mut chains,
            "other",
            Step::Clone,
            &later(&operation, json!({})),
            "clone-2"
        ));
    }
    #[test]
    fn a_continue_chain_stops_on_any_unproven_step() {
        let operation = chained().1;
        for (name, kind, fields, request) in [
            (
                "same revision",
                Step::Worktree,
                json!({"revision": 4}),
                "tree-2",
            ),
            (
                "another plan",
                Step::Worktree,
                json!({"cmd": "claude"}),
                "tree-2",
            ),
            (
                "another source",
                Step::Worktree,
                json!({"source": "/srv/other"}),
                "tree-2",
            ),
            ("no request", Step::Worktree, json!({}), ""),
            ("another launch", Step::Launch, json!({}), "launch-2"),
        ] {
            let (mut chains, _) = chained();
            let mut next = later(&operation, fields);
            if name == "same revision" {
                next["revision"] = json!(4);
            }
            assert!(
                !chain_step(&mut chains, "c", kind, &next, request),
                "{name}"
            );
            assert!(chains.is_empty(), "{name}: the remainder is discarded");
        }
        // A step whose predecessor in this chain has not definitely
        // succeeded ends the chain.
        let (mut chains, _) = chained();
        assert!(chain_step(
            &mut chains,
            "c",
            Step::Worktree,
            &later(&operation, json!({})),
            "tree-2"
        ));
        assert!(!chain_step(
            &mut chains,
            "c",
            Step::Launch,
            &later(&operation, json!({})),
            "launch"
        ));
        assert!(chains.is_empty());
        // A request found at the Continue is never consented again.
        let found = json!({"revision": 4, "worktree_id": "tree-1"});
        let mut chains = BTreeMap::from([("c".to_owned(), Chain::new(&found))]);
        assert!(!chain_step(
            &mut chains,
            "c",
            Step::Worktree,
            &later(&found, json!({})),
            "tree-1"
        ));
    }

    #[test]
    fn a_task_started_clone_sends_one_fresh_intent() {
        let fake = Fake::new();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let host = CreationHost::new(
            fake.dir.join("creations.json"),
            service_clone_probe(&fake, calls.clone()),
        );
        // The task executor's Start (the same New session button, with a
        // reserved identity) is a fresh Submit: one fresh clone intent, from
        // the exact durable checkpoint. The stand-in leaves it unconfirmed.
        let id = "88888888-8888-4888-8888-888888888888".to_owned();
        assert!(matches!(
            host.submit_reserved(repository_plan(), id.clone()).unwrap(),
            Admission::Admitted { .. }
        ));
        state(&host, &id, "unknown");
        assert_eq!(*lock(&calls), [true]);
        assert!(!fake
            .log()
            .iter()
            .any(|args| args.first().is_some_and(|v| v == "repository")
                && args
                    .get(1)
                    .is_some_and(|v| matches!(v.as_str(), "clone" | "status"))));
        fake.stop(host);
    }

    #[test]
    fn a_failed_journal_write_sends_no_call_and_keeps_the_save_failure_text() {
        let fake = Fake::new();
        let mut services = fake.services();
        services.write = Arc::new(|_, _| false);
        let host = CreationHost::new(fake.dir.join("creations.json"), services);
        let id = admitted(&host, plan());
        state(&host, &id, "storage_error");
        assert_eq!(
            operation(&host, &id)["error"],
            "Could not save creation progress. No further setup step was sent."
        );
        assert!(fake.log().is_empty());
        assert!(lock(&fake.probe.remembered).is_empty());
        assert_eq!(fake.probe.reads.load(Ordering::SeqCst), 0);
        fake.stop(host);
    }

    fn saved_creation(fake: &Fake) -> (String, Vec<u8>) {
        let mut services = fake.services();
        services.spawn = Arc::new(|_| {});
        let host = CreationHost::new(fake.dir.join("creations.json"), services);
        let id = admitted(&host, plan());
        state(&host, &id, "checking");
        fake.stop(host);
        (id, std::fs::read(fake.dir.join("creations.json")).unwrap())
    }

    #[test]
    fn capture_and_legacy_load_and_writes_keep_the_original_canonical_data_folder() {
        use std::os::unix::fs::symlink;
        let fake = Fake::new();
        let (id, original) = saved_creation(&fake);
        let alias = fake.dir.join("data-alias");
        symlink(&fake.dir, &alias).unwrap();
        let other = fake.dir.join("other");
        std::fs::create_dir(&other).unwrap();
        let other_bytes = br#"{"schema":1,"operations":{}}"#;
        zerus_client_core::fsx::write_private_durable(&other.join("creations.json"), other_bytes)
            .unwrap();
        let capture = zerus_client_core::migration::preload::Capture::new(alias.clone());
        let (entered, answer) = mpsc::sync_channel(1);
        let (release, resume) = mpsc::sync_channel(1);
        let resume = Mutex::new(resume);
        capture.hook(Arc::new(move || {
            entered.send(()).unwrap();
            lock(&resume).recv().unwrap();
        }));
        let mut services = fake.services();
        services.allowed = false;
        let expected = fake.dir.canonicalize().unwrap().join("creations.json");
        let writes = Arc::new(AtomicUsize::new(0));
        let count = writes.clone();
        services.write = Arc::new(move |path, bytes| {
            assert_eq!(path, expected);
            count.fetch_add(1, Ordering::SeqCst);
            zerus_client_core::fsx::write_private_atomic(path, bytes, true).is_ok()
        });
        let host =
            CreationHost::new_with_capture(alias.join("creations.json"), services, Some(capture));
        answer.recv_timeout(Duration::from_secs(2)).unwrap();
        std::fs::remove_file(&alias).unwrap();
        symlink(&other, &alias).unwrap();
        release.send(()).unwrap();
        state(&host, &id, "recover");
        host.action(id, CreationAction::Hide).unwrap();
        assert!(host.flush_journal_for_test());
        assert!(writes.load(Ordering::SeqCst) > 0);
        assert_eq!(
            std::fs::read(other.join("creations.json")).unwrap(),
            other_bytes
        );
        assert_eq!(
            std::fs::read(fake.dir.join("creation-preload-v1/original.bin")).unwrap(),
            original
        );
        fake.stop(host);
    }

    #[test]
    fn original_preload_capture_precedes_recovery_and_every_later_journal_write() {
        let fake = Fake::new();
        let (id, original) = saved_creation(&fake);
        let capture =
            zerus_client_core::migration::preload::Capture::new(fake.dir.canonicalize().unwrap());
        let mut services = fake.services();
        services.allowed = false;
        let captured_path = fake.dir.join("creation-preload-v1/original.bin");
        let expected = original.clone();
        let writes = Arc::new(AtomicUsize::new(0));
        let count = writes.clone();
        services.write = Arc::new(move |file, bytes| {
            assert_eq!(std::fs::read(&captured_path).unwrap(), expected);
            count.fetch_add(1, Ordering::SeqCst);
            zerus_client_core::fsx::write_private_atomic(file, bytes, true).is_ok()
        });
        let host = CreationHost::new_with_capture(
            fake.dir.join("creations.json"),
            services,
            Some(capture.clone()),
        );
        state(&host, &id, "recover");
        assert!(!capture.status().paused);
        host.action(id, CreationAction::Hide).unwrap();
        assert!(host.flush_journal_for_test());
        assert!(writes.load(Ordering::SeqCst) > 0);
        let zerus_client_core::migration::preload::Prepared::Snapshot(snapshot) =
            capture.prepare().unwrap()
        else {
            panic!("missing original")
        };
        assert_eq!(snapshot.bytes().unwrap(), original);
        assert!(fake.log().is_empty());
        fake.stop(host);
    }

    #[test]
    fn creation_submit_is_admitted_after_a_preload_device_number_change() {
        use zerus_client_core::migration::preload::{Capture, Prepared};

        let fake = Fake::new();
        let (_, original) = saved_creation(&fake);
        let data = fake.dir.canonicalize().unwrap();
        let Prepared::Snapshot(first) = Capture::new(data.clone()).prepare().unwrap() else {
            panic!("missing original");
        };
        assert_eq!(first.bytes().unwrap(), original);
        let archive = data.join("creation-preload-v1");
        let receipt_path = archive.join("receipt.json");
        let mut receipt: Value =
            serde_json::from_slice(&std::fs::read(&receipt_path).unwrap()).unwrap();
        for device in ["/snapshot/object/0", "/plan/source/object/0"] {
            let field = receipt.pointer_mut(device).unwrap();
            *field = json!(field.as_u64().unwrap() ^ 1);
        }
        let plan_bytes = serde_json::to_vec(&receipt["plan"]).unwrap();
        let receipt_bytes = serde_json::to_vec(&receipt).unwrap();
        std::fs::write(archive.join("source.json"), &plan_bytes).unwrap();
        std::fs::write(&receipt_path, &receipt_bytes).unwrap();

        let capture = Capture::new(data.clone());
        let mut services = fake.services();
        services.spawn = Arc::new(|_| {});
        let host = CreationHost::new_with_capture(
            data.join("creations.json"),
            services,
            Some(capture.clone()),
        );
        assert!(host.flush_journal_for_test());
        let id = admitted(&host, plan());
        state(&host, &id, "checking");
        let Prepared::Snapshot(reopened) = capture.retained().unwrap() else {
            panic!("missing retained original");
        };
        assert_eq!(reopened.capture_id(), first.capture_id());
        assert_eq!(reopened.bytes().unwrap(), original);
        assert_eq!(std::fs::read(receipt_path).unwrap(), receipt_bytes);
        assert_eq!(
            std::fs::read(archive.join("source.json")).unwrap(),
            plan_bytes
        );
        fake.stop(host);
    }

    #[test]
    fn failed_original_capture_fences_all_mutating_inputs_and_retry_keeps_its_identity() {
        use std::os::unix::fs::PermissionsExt;
        let fake = Fake::new();
        let (id, original) = saved_creation(&fake);
        let path = fake.dir.join("creations.json");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let capture =
            zerus_client_core::migration::preload::Capture::new(fake.dir.canonicalize().unwrap());
        let mut services = fake.services();
        services.allowed = true;
        services.spawn = Arc::new(|_| {});
        let writes = Arc::new(AtomicUsize::new(0));
        let count = writes.clone();
        services.write = Arc::new(move |_, _| {
            count.fetch_add(1, Ordering::SeqCst);
            false
        });
        let host = CreationHost::new_with_capture(path.clone(), services, Some(capture.clone()));
        assert!(host.flush_journal_for_test());
        assert!(capture.status().paused);
        let capture_id = capture.status().capture_id.unwrap();
        for action in [
            CreationAction::Hide,
            CreationAction::Show,
            CreationAction::Stop,
            CreationAction::Resume,
            CreationAction::Check,
        ] {
            assert!(host
                .action(id.clone(), action)
                .unwrap_err()
                .contains("paused"));
        }
        assert!(
            matches!(host.submit(plan()).unwrap(),Admission::Refused{refused} if refused.contains("paused"))
        );
        host.catalog_changed();
        assert!(host.flush_journal_for_test());
        assert!(host.view().is_empty());
        assert_eq!(writes.load(Ordering::SeqCst), 0);
        assert_eq!(std::fs::read(&path).unwrap(), original);
        assert!(fake.log().is_empty());
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        capture.request_retry();
        host.catalog_changed();
        state(&host, &id, "recover");
        assert!(!capture.status().paused);
        assert_eq!(
            capture.status().capture_id.as_deref(),
            Some(capture_id.as_str())
        );
        assert_eq!(writes.load(Ordering::SeqCst), 0);
        fake.stop(host);
    }

    #[test]
    fn quit_during_the_original_capture_never_loads_or_writes_after_completion() {
        let fake = Fake::new();
        let (_, original) = saved_creation(&fake);
        let capture =
            zerus_client_core::migration::preload::Capture::new(fake.dir.canonicalize().unwrap());
        let (entered, answer) = mpsc::sync_channel(1);
        let (release, resume) = mpsc::sync_channel(1);
        let resume = Mutex::new(resume);
        capture.hook(Arc::new(move || {
            entered.send(()).unwrap();
            lock(&resume).recv().unwrap();
        }));
        // Existing fixture events belong to the earlier native-mode load.
        lock(&fake.probe.events).clear();
        let mut services = fake.services();
        services.write = Arc::new(|_, _| panic!("quitting source wrote"));
        let host = CreationHost::new_with_capture(
            fake.dir.join("creations.json"),
            services,
            Some(capture),
        );
        answer.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(!host.flush(Duration::from_millis(1)));
        release.send(()).unwrap();
        fake.stop(host);
        assert_eq!(
            std::fs::read(fake.dir.join("creations.json")).unwrap(),
            original
        );
        assert!(fake.log().is_empty());
        assert!(
            lock(&fake.probe.events).is_empty(),
            "late load emitted a recovered creation"
        );
    }

    #[test]
    fn unsupported_capture_is_visible_and_quit_keeps_original_bytes_without_a_write() {
        let fake = Fake::new();
        let path = fake.dir.join("creations.json");
        let original = br#"{"schema":999,"operations":{}}"#;
        zerus_client_core::fsx::write_private_durable(&path, original).unwrap();
        let capture =
            zerus_client_core::migration::preload::Capture::new(fake.dir.canonicalize().unwrap());
        let mut services = fake.services();
        services.write = Arc::new(|_, _| panic!("paused capture wrote a journal"));
        let host = CreationHost::new_with_capture(path.clone(), services, Some(capture.clone()));
        assert!(host.flush_journal_for_test());
        assert_eq!(capture.status().code, "creation_source_unsupported");
        fake.stop(host);
        assert_eq!(std::fs::read(path).unwrap(), original);
        assert_eq!(
            std::fs::read(fake.dir.join("creation-preload-v1/original.bin")).unwrap(),
            original
        );
        assert!(fake.log().is_empty());
    }

    #[test]
    fn restart_recovers_without_calls_and_only_resume_continues_setup() {
        let fake = Fake::new();
        let mut services = fake.services();
        services.spawn = Arc::new(|_| {});
        let host = CreationHost::new(fake.dir.join("creations.json"), services);
        let id = admitted(&host, plan());
        state(&host, &id, "checking");
        fake.stop(host);
        let host = fake.host();
        state(&host, &id, "recover");
        assert!(fake.log().is_empty());
        assert_eq!(fake.probe.reads.load(Ordering::SeqCst), 0);
        host.action(id.clone(), CreationAction::Resume).unwrap();
        state(&host, &id, "confirming");
        fake.stop(host);
    }

    #[test]
    fn replay_recovery_and_admission_cannot_run_the_cli() {
        let fake = Fake::new();
        let mut services = fake.services();
        services.spawn = Arc::new(|_| {});
        let host = CreationHost::new(fake.dir.join("creations.json"), services);
        let id = admitted(&host, plan());
        state(&host, &id, "checking");
        fake.stop(host);
        let mut services = fake.services();
        services.allowed = false;
        let host = CreationHost::new(fake.dir.join("creations.json"), services);
        state(&host, &id, "recover");
        assert_eq!(
            host.submit(plan()).unwrap(),
            Admission::Refused {
                refused: crate::newsession::REPLAY_NEEDS_HGS.into()
            }
        );
        for action in [CreationAction::Resume, CreationAction::Check] {
            assert_eq!(
                host.action(id.clone(), action),
                Err(crate::newsession::REPLAY_NEEDS_HGS.into())
            );
        }
        assert!(fake.log().is_empty());
        fake.stop(host);
    }

    #[test]
    fn mismatched_offline_archived_or_missing_rows_do_not_bind_or_relaunch() {
        let fake = Fake::new();
        let host = fake.host();
        let id = admitted(&host, plan());
        state(&host, &id, "confirming");
        let launch = text(&operation(&host, &id), "launch_id").to_owned();
        let original_launches = fake
            .log()
            .iter()
            .filter(|args| args.contains(&"codex".into()))
            .count();
        let mut wrong_agent = session(&launch);
        wrong_agent.cmd = "claude".into();
        let mut wrong_tag = session(&launch);
        wrong_tag.name = "codex/repo/other".into();
        let mut archived = session(&launch);
        archived.state = "archived".into();
        for listing in [
            BindingListing {
                online: true,
                sessions: vec![session("another-launch"), wrong_agent, wrong_tag, archived],
                ..Default::default()
            },
            BindingListing {
                online: false,
                sessions: vec![session(&launch)],
                ..Default::default()
            },
            BindingListing {
                online: true,
                ..Default::default()
            },
        ] {
            check(&host, &fake, &id, listing);
        }
        assert_eq!(text(&operation(&host, &id), "state"), "confirming");
        assert!(lock(&fake.probe.bound).is_empty());
        assert_eq!(
            fake.log()
                .iter()
                .filter(|args| args.contains(&"codex".into()))
                .count(),
            original_launches
        );
        fake.stop(host);
    }

    #[test]
    fn a_missing_supervisor_report_is_explained_without_inventing_code_or_output() {
        let fake = Fake::new();
        let host = fake.host();
        let id = admitted(&host, plan());
        state(&host, &id, "confirming");
        let launch = text(&operation(&host, &id), "launch_id").to_owned();
        check(
            &host,
            &fake,
            &id,
            BindingListing {
                online: true,
                sessions: Vec::new(),
                ended_launches: vec![creation::EndedLaunch {
                    launch_id: launch.clone(),
                    diagnostic_code: creation::SUPERVISOR_REPORT_MISSING.into(),
                    ..Default::default()
                }],
            },
        );
        state(&host, &id, "failed");
        let value = operation(&host, &id);
        let error = text(&value, "error");
        assert!(error.contains(creation::SUPERVISOR_REPORT_MISSING_DETAIL));
        assert!(!error.contains("exit code"));
        assert_eq!(
            value["previous_launches"]
                .as_array()
                .unwrap()
                .last()
                .unwrap(),
            &json!(launch)
        );
        assert_eq!(value["launch_dispatched"], false);
        fake.stop(host);
    }

    #[test]
    fn a_retired_launch_cannot_bind_the_retried_creation() {
        let fake = Fake::new();
        let host = fake.host();
        let id = admitted(&host, plan());
        state(&host, &id, "confirming");
        let old = text(&operation(&host, &id), "launch_id").to_owned();
        check(
            &host,
            &fake,
            &id,
            BindingListing {
                online: true,
                sessions: Vec::new(),
                ended_launches: vec![creation::EndedLaunch {
                    launch_id: old.clone(),
                    ..Default::default()
                }],
            },
        );
        state(&host, &id, "failed");
        host.action(id.clone(), CreationAction::Resume).unwrap();
        state(&host, &id, "confirming");
        check(
            &host,
            &fake,
            &id,
            BindingListing {
                online: true,
                sessions: vec![session(&old)],
                ended_launches: Vec::new(),
            },
        );
        assert_eq!(text(&operation(&host, &id), "state"), "confirming");
        assert!(lock(&fake.probe.bound).is_empty());
        fake.stop(host);
    }

    #[test]
    fn an_ended_launch_without_a_row_uses_qts_text_and_bounded_output() {
        for code in [None, Some(7)] {
            let fake = Fake::new();
            let host = fake.host();
            let id = admitted(&host, plan());
            state(&host, &id, "confirming");
            let launch = text(&operation(&host, &id), "launch_id").to_owned();
            let ended = creation::EndedLaunch {
                launch_id: launch,
                name: "codex/repo/created".into(),
                code,
                output: "é".repeat(4001),
                diagnostic_code: String::new(),
            };
            check(
                &host,
                &fake,
                &id,
                BindingListing {
                    online: true,
                    sessions: Vec::new(),
                    ended_launches: vec![ended],
                },
            );
            state(&host, &id, "failed");
            let suffix = code.map_or(String::new(), |code| format!(" (exit code {code})"));
            let operation = operation(&host, &id);
            let error = text(&operation, "error");
            let prefix = format!("Session created ended before it appeared{suffix}.\n");
            assert!(error.starts_with(&prefix));
            let output = error.strip_prefix(&prefix).unwrap();
            assert!(!output.is_empty() && output.chars().count() <= 4000);
            assert!(output.chars().all(|character| character == 'é'));
            // The core also bounds the entire sanitized diagnostic to 4000.
            assert_eq!(error.chars().count(), 4000);
            assert!(host.plan(&id).is_some());
            fake.stop(host);
        }
    }

    #[test]
    fn a_held_journal_does_not_stall_catalog_observation_or_exit() {
        let fake = Fake::new();
        let held = Arc::new((Mutex::new(false), Condvar::new()));
        let gate = Arc::clone(&held);
        let entered = Arc::new(AtomicBool::new(false));
        let writing = Arc::clone(&entered);
        let mut services = fake.services();
        let write = services.write.clone();
        services.write = Arc::new(move |file, bytes| {
            writing.store(true, Ordering::Release);
            let (lock_gate, wake) = &*gate;
            let _guard = wake
                .wait_while(lock(lock_gate), |released| !*released)
                .unwrap();
            write(file, bytes)
        });
        let host = CreationHost::new(fake.dir.join("creations.json"), services);
        admitted(&host, plan());
        wait("the held journal", || entered.load(Ordering::Acquire));
        let start = Instant::now();
        for _ in 0..10_000 {
            host.observe(&Change::Remove {
                computer: ComputerId::local(),
                key: "gone".into(),
                reason: None,
            });
        }
        assert!(start.elapsed() < Duration::from_secs(1));
        assert!(!host.flush(Duration::from_millis(20)));
        *lock(&held.0) = true;
        held.1.notify_all();
        fake.stop(host);
        assert!(
            fake.log().is_empty(),
            "a late write acknowledgement cannot start setup after exit"
        );
    }

    #[test]
    fn admission_reports_refusals_at_the_unsettled_bound() {
        let fake = Fake::new();
        let mut services = fake.services();
        services.spawn = Arc::new(|_| {});
        let host = CreationHost::new(fake.dir.join("creations.json"), services);
        for n in 0..creation::UNSETTLED {
            let mut plan = plan();
            plan["tag"] = json!(format!("pending-{n}"));
            admitted(&host, plan);
        }
        let refusal = host.submit(plan()).unwrap();
        assert!(matches!(refusal, Admission::Refused { .. }));
        assert!(serde_json::to_value(refusal).unwrap()["refused"]
            .as_str()
            .unwrap()
            .contains("32"));
        assert_eq!(fake.probe.reads.load(Ordering::SeqCst), 0);
        assert!(host.view().len() <= 128);
        fake.stop(host);
    }

    #[test]
    fn the_source_drain_flows_while_the_creation_worker_is_blocked() {
        let fake = Fake::new();
        let held = Arc::new((Mutex::new(false), Condvar::new()));
        let gate = Arc::clone(&held);
        let entered = Arc::new(AtomicBool::new(false));
        let placing = Arc::clone(&entered);
        let mut services = fake.services();
        let resolve = services.resolve.clone();
        services.resolve = Arc::new(move |plan, evidence| {
            placing.store(true, Ordering::Release);
            let (gate, wake) = &*gate;
            let _guard = wake.wait_while(lock(gate), |released| !*released).unwrap();
            resolve(plan, evidence)
        });
        let host = CreationHost::new(fake.dir.join("creations.json"), services);
        admitted(&host, plan());
        wait("the blocked creation worker", || {
            entered.load(Ordering::Acquire)
        });
        let pump = crate::pump::Pump::default();
        let (send, receive) = mpsc::channel();
        let observing = host.clone();
        pump.drain_with_after(receive, CreationHost::observes, move || {
            observing.catalog_changed();
        });
        for _ in 0..10_000 {
            send.send(Change::Upsert {
                computer: ComputerId::local(),
                key: "flowing".into(),
                row: zerus_client_core::ViewRow {
                    name: "codex/repo/flowing".into(),
                    ..Default::default()
                },
            })
            .unwrap();
        }
        drop(send);
        let deadline = Instant::now() + Duration::from_secs(2);
        while pump.row_named("", "codex/repo/flowing").is_none() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        let flowed = pump.row_named("", "codex/repo/flowing").is_some();
        *lock(&held.0) = true;
        held.1.notify_all();
        fake.stop(host);
        assert!(flowed, "the drain waited for the creation worker");
    }

    #[test]
    fn work_reserved_before_exit_cannot_start_from_a_delayed_executor() {
        let fake = Fake::new();
        let jobs = Arc::new(Mutex::new(Vec::<Job>::new()));
        let executor = Arc::clone(&jobs);
        let mut services = fake.services();
        services.spawn = Arc::new(move |job| lock(&executor).push(job));
        let host = CreationHost::new(fake.dir.join("creations.json"), services);
        admitted(&host, plan());
        wait("the reserved setup call", || !lock(&jobs).is_empty());
        assert!(host.flush(Duration::from_secs(2)));
        for job in lock(&jobs).drain(..) {
            job();
        }
        assert!(fake.log().is_empty());
        fake.stop(host);
    }

    #[test]
    fn remembered_choices_keep_other_computers_and_only_replace_invalid_text_on_a_choice() {
        let fake = Fake::new();
        let settings =
            zerus_client_core::settings::Settings::open(fake.dir.join("settings.json"), None);
        settings
            .set("workspace/launchAccounts", json!("invalid JSON"))
            .unwrap();
        let mut choice = Remember {
            host: "studio".into(),
            agent: "codex".into(),
            account: String::new(),
            terminal: true,
        };
        remember(&settings, &choice);
        assert_eq!(settings.text("workspace/launchAccounts"), "invalid JSON");
        assert_eq!(settings.text("workspace/launchAgent"), "codex");
        assert!(settings.flag("workspace/launchOpenTerminal"));
        choice.account = "remote".into();
        remember(&settings, &choice);
        choice.host.clear();
        choice.agent = "claude".into();
        choice.account = "local".into();
        remember(&settings, &choice);
        let accounts: Value =
            serde_json::from_str(&settings.text("workspace/launchAccounts")).unwrap();
        assert_eq!(
            accounts,
            json!({"studio": {"codex": "remote"}, "": {"claude": "local"}})
        );
        assert!(settings.flush_within(Duration::from_secs(2)));
    }

    #[test]
    fn catalog_arrival_binds_a_waiting_creation_in_service_and_native_modes() {
        for service_mode in [true, false] {
            let fake = Fake::new();
            let live = crate::commands::TestLive::default();
            let pump = live.pump.clone();
            let mut services = fake.services();
            let watch = pump.clone();
            services.watch =
                Arc::new(move |computer, launches| watched(&watch, computer, launches));
            pump.push(Change::Computer {
                computer: ComputerId::local(),
                status: zerus_client_core::ComputerStatus::Live,
            });
            pump.push(Change::Machine {
                computer: ComputerId::local(),
                machine: zerus_client_core::MachineMeta::project(
                    &json!({"ok":true,"host":"workstation","ended_launches":[]}),
                ),
            });
            let host = CreationHost::new(fake.dir.join("creations.json"), services);
            assert!(live.creations.set(host.clone()).is_ok());
            let id = admitted(&host, plan());
            state(&host, &id, "confirming");
            // Finish launch completion and its initial empty-watch read before
            // publishing the row. Otherwise that first read can mask a missing
            // catalog wake by racing the fixture's publication.
            assert!(host.flush_journal_for_test());
            let launch = text(&operation(&host, &id), "launch_id").to_owned();
            assert_eq!(host.view()[0].launch_id, launch);
            let mut row = zerus_client_core::view::row(&json!({"name":"codex/repo/created",
                "cmd":"codex","launch_id":launch,"state":"running"}));
            row.machine = "workstation".into();
            let change = Change::Upsert {
                computer: ComputerId::local(),
                key: "run:created".into(),
                row,
            };
            if service_mode {
                let (send, receive) = mpsc::sync_channel(8);
                let drain = live.service_drain(receive);
                send.send(crate::desktop_service::Data::Change(Box::new(change)))
                    .unwrap();
                drop(send);
                drain.join().unwrap();
            } else {
                let (send, receive) = mpsc::channel();
                let observing = host.clone();
                pump.drain_with_after(receive, CreationHost::observes, move || {
                    observing.catalog_changed()
                });
                send.send(change).unwrap();
                drop(send);
            }
            state(&host, &id, "bound");
            assert!(host.view().is_empty());
            assert_eq!(
                fake.probe.reads.load(Ordering::SeqCst),
                0,
                "the capable watch must bind without Check or fallback polling"
            );
            wait("the bound placement", || {
                !lock(&fake.probe.bound).is_empty()
            });
            assert_eq!(*lock(&fake.probe.bound), ["codex/repo/created"]);
            drop(live);
            fake.stop(host);
        }
    }

    #[test]
    fn a_capable_watch_completes_the_creation_without_a_binding_cli_read() {
        let fake = Fake::new();
        *lock(&fake.probe.watched) = Some(BindingListing {
            online: true,
            ..Default::default()
        });
        let host = fake.host();
        let id = admitted(&host, plan());
        state(&host, &id, "confirming");
        assert_eq!(
            fake.probe.reads.load(Ordering::SeqCst),
            0,
            "Some([]) is supported"
        );
        let launch = text(&operation(&host, &id), "launch_id").to_owned();
        lock(&fake.probe.watched)
            .as_mut()
            .unwrap()
            .sessions
            .push(session(&launch));
        host.observe(&Change::Machine {
            computer: ComputerId::local(),
            machine: Default::default(),
        });
        state(&host, &id, "bound");
        assert_eq!(fake.probe.reads.load(Ordering::SeqCst), 0);
        fake.stop(host);
    }

    #[test]
    fn an_idle_creation_worker_does_not_copy_the_watch_snapshot() {
        let fake = Fake::new();
        *lock(&fake.probe.watched) = Some(BindingListing {
            online: true,
            ..Default::default()
        });
        let host = fake.host();
        let id = admitted(&host, plan());
        state(&host, &id, "confirming");
        for job in std::mem::take(&mut *lock(&fake.probe.jobs)) {
            job.join().unwrap();
        }
        assert!(host.flush_journal_for_test());
        assert!(host.flush_journal_for_test());
        let reads = fake.probe.watch_reads.load(Ordering::SeqCst);
        for _ in 0..4 {
            assert!(host.flush_journal_for_test());
        }
        assert_eq!(fake.probe.watch_reads.load(Ordering::SeqCst), reads);
        assert_eq!(fake.probe.reads.load(Ordering::SeqCst), 0);
        host.action(id, CreationAction::Check).unwrap();
        assert!(host.flush_journal_for_test());
        assert!(fake.probe.watch_reads.load(Ordering::SeqCst) > reads);
        fake.stop(host);
    }

    #[test]
    fn a_downgraded_peer_resumes_the_binding_poll() {
        let fake = Fake::new();
        *lock(&fake.probe.watched) = Some(BindingListing {
            online: true,
            ..Default::default()
        });
        let host = fake.host();
        let id = admitted(&host, plan());
        state(&host, &id, "confirming");
        assert_eq!(fake.probe.reads.load(Ordering::SeqCst), 0);
        *lock(&fake.probe.watched) = None;
        host.observe(&Change::Machine {
            computer: ComputerId::local(),
            machine: Default::default(),
        });
        wait("the older peer's binding poll", || {
            fake.probe.reads.load(Ordering::SeqCst) > 0
        });
        fake.stop(host);
    }

    #[test]
    fn a_late_cli_listing_yields_to_the_capable_watch_snapshot() {
        let fake = Fake::new();
        let held = Arc::new((Mutex::new(false), Condvar::new()));
        let gate = Arc::clone(&held);
        let entered = Arc::new(AtomicBool::new(false));
        let reading = Arc::clone(&entered);
        let mut services = fake.services();
        let binding = services.binding.clone();
        services.binding = Arc::new(move |computer| {
            reading.store(true, Ordering::Release);
            let (gate, wake) = &*gate;
            let _guard = wake.wait_while(lock(gate), |released| !*released).unwrap();
            binding(computer)
        });
        let host = CreationHost::new(fake.dir.join("creations.json"), services);
        let id = admitted(&host, plan());
        state(&host, &id, "confirming");
        wait("the old binding read", || entered.load(Ordering::Acquire));
        let launch = text(&operation(&host, &id), "launch_id").to_owned();
        *lock(&fake.probe.listing) = BindingListing {
            online: true,
            sessions: vec![session(&launch)],
            ..Default::default()
        };
        *lock(&fake.probe.watched) = Some(BindingListing {
            online: true,
            ..Default::default()
        });
        host.catalog_changed();
        assert!(host.flush_journal_for_test());
        *lock(&held.0) = true;
        held.1.notify_all();
        for job in std::mem::take(&mut *lock(&fake.probe.jobs)) {
            job.join().unwrap();
        }
        assert!(host.flush_journal_for_test());
        assert!(host.flush_journal_for_test());
        assert_eq!(text(&operation(&host, &id), "state"), "confirming");
        assert_eq!(fake.probe.reads.load(Ordering::SeqCst), 1);
        lock(&fake.probe.watched)
            .as_mut()
            .unwrap()
            .sessions
            .push(session(&launch));
        host.catalog_changed();
        state(&host, &id, "bound");
        fake.stop(host);
    }

    #[test]
    fn a_capable_binding_requires_the_exact_launch_row_before_moving_it() {
        let fake = Fake::new();
        let pump = crate::pump::Pump::default();
        let organization = organization_fixture(&fake, &pump, true);
        ready_organization(&organization);
        pump.push(Change::Computer {
            computer: ComputerId::local(),
            status: zerus_client_core::ComputerStatus::Live,
        });
        pump.push(Change::Machine {
            computer: ComputerId::local(),
            machine: zerus_client_core::MachineMeta::project(
                &json!({"ok": true, "ended_launches": []}),
            ),
        });
        let mut change = row_for_binding(&pump);
        let mut edits = BoundEdits {
            folder_id: "folder".into(),
            ..Default::default()
        };
        assert!(!bind(
            &organization,
            &pump,
            &plan(),
            &session("launch"),
            &mut edits
        )
        .unwrap());
        if let Change::Upsert { row, .. } = &mut change {
            row.launch_id = Some("another-launch".into());
        }
        pump.push(change.clone());
        assert!(!bind(
            &organization,
            &pump,
            &plan(),
            &session("launch"),
            &mut edits
        )
        .unwrap());
        if let Change::Upsert { row, .. } = &mut change {
            row.launch_id = Some("launch".into());
        }
        pump.push(change);
        assert!(bind(
            &organization,
            &pump,
            &plan(),
            &session("launch"),
            &mut edits
        )
        .unwrap());
        assert!(pump
            .members_of("p")
            .iter()
            .any(|(member, _)| member == "workstation\ncodex/repo/created"));
    }

    #[test]
    fn launch_bindings_use_only_live_watch_data_and_requested_launches() {
        let pump = crate::pump::Pump::default();
        let computer = ComputerId::local();
        pump.push(Change::Machine {
            computer: computer.clone(),
            machine: zerus_client_core::MachineMeta::project(
                &json!({"ok": true, "ended_launches": []}),
            ),
        });
        for status in [
            zerus_client_core::ComputerStatus::Polled,
            zerus_client_core::ComputerStatus::Reconnecting { attempt: 1 },
        ] {
            pump.push(Change::Computer {
                computer: computer.clone(),
                status,
            });
            assert!(watched(&pump, &computer, &[]).is_none());
        }
        pump.push(Change::Computer {
            computer: computer.clone(),
            status: zerus_client_core::ComputerStatus::Live,
        });
        for (key, launch) in [("run:a", "a"), ("run:b", "b")] {
            pump.push(Change::Upsert {
                computer: computer.clone(),
                key: key.into(),
                row: zerus_client_core::ViewRow {
                    launch_id: Some(launch.into()),
                    notify: zerus_client_core::view::NotifyFacts {
                        cmd: "codex".into(),
                        ..Default::default()
                    },
                    name: format!("codex/p/{launch}"),
                    state: "running".into(),
                    ..Default::default()
                },
            });
        }
        let listing = watched(&pump, &computer, &["b".into()]).unwrap();
        assert!(listing.online && listing.ended_launches.is_empty());
        assert_eq!(
            listing.sessions,
            [BindingSession {
                launch_id: "b".into(),
                cmd: "codex".into(),
                name: "codex/p/b".into(),
                state: "running".into()
            }]
        );
        pump.push(Change::Upsert {
            computer: computer.clone(),
            key: "run:alias".into(),
            row: zerus_client_core::view::row(
                &json!({"name": "dsh/p/tag", "cmd": "dsh", "launch_id": "alias"}),
            ),
        });
        assert_eq!(
            watched(&pump, &computer, &["alias".into()])
                .unwrap()
                .sessions[0]
                .cmd,
            "dsh"
        );
        pump.push(Change::Machine {
            computer: computer.clone(),
            machine: Default::default(),
        });
        assert!(watched(&pump, &computer, &[]).is_none());
    }

    #[test]
    fn terminal_launch_removes_only_the_detached_option() {
        for host in ["", "studio"] {
            let mut operation = plan();
            operation["terminal"] = json!(true);
            operation["host"] = json!(host);
            operation["tag"] = json!("-d");
            operation["account"] = json!("-d");
            for machine in ["", MACHINE] {
                operation["expected_machine"] = json!(machine);
                let invocation = launch_invocation(&operation);
                assert_eq!(invocation.args.iter().filter(|arg| *arg == "-d").count(), 2);
                assert_eq!(
                    invocation
                        .args
                        .windows(2)
                        .any(|pair| pair == ["--expect-machine", machine]),
                    !machine.is_empty()
                );
                operation["terminal"] = json!(false);
                assert_eq!(
                    launch_invocation(&operation)
                        .args
                        .iter()
                        .filter(|arg| *arg == "-d")
                        .count(),
                    3
                );
                operation["terminal"] = json!(true);
            }
        }
    }

    fn organization_fixture(
        fake: &Fake,
        pump: &crate::pump::Pump,
        allowed: bool,
    ) -> crate::organization::Organization {
        crate::organization::Organization::new(
            pump.clone(),
            fake.hgs.clone(),
            allowed,
            fake.dir.join("layout.json"),
            fake.dir.join("organization-draft.json"),
            true,
        )
    }

    fn ready_organization(organization: &crate::organization::Organization) -> Change {
        let catalog = json!({"version": 2, "default_project": "ungrouped", "projects": [
            {"id": "p", "name": "Project", "sessions": [], "folders": []},
            {"id": "ungrouped", "name": "Inbox", "sessions": [], "folders": []}
        ]});
        let snapshot = zerus_client_core::OrganizationSnapshot {
            digest: "fixture-digest".into(),
            base: catalog.clone(),
            versions: json!({}),
            ..Default::default()
        };
        organization.set_source(Arc::new(move || Some(snapshot.clone())));
        let change = Change::Organization {
            computer: ComputerId::local(),
            update: zerus_client_core::OrganizationUpdate::State {
                digest: "fixture-digest".into(),
                value: Arc::new(
                    json!({"schema": 1, "digest": "fixture-digest", "initialized": true,
                    "organization": catalog}),
                ),
                membership: Arc::default(),
            },
        };
        organization.observe(&change);
        change
    }

    fn row_for_binding(pump: &crate::pump::Pump) -> Change {
        let change = Change::Upsert {
            computer: ComputerId::local(),
            key: "run:bound-run".into(),
            row: zerus_client_core::ViewRow {
                machine: "workstation".into(),
                name: "codex/repo/created".into(),
                state: "running".into(),
                ..Default::default()
            },
        };
        pump.push(change.clone());
        change
    }

    fn real_binding_services(
        fake: &Fake,
        organization: &crate::organization::Organization,
        pump: &crate::pump::Pump,
    ) -> Services {
        let mut services = fake.services();
        let org = organization.clone();
        let catalog = pump.clone();
        services.bind = Arc::new(move |operation, session, edits| {
            bind(&org, &catalog, operation, session, edits)
        });
        let org = organization.clone();
        services.readiness = Arc::new(move || org.creation_refusal());
        services
    }

    #[test]
    fn real_placement_creates_and_adds_the_reserved_folder_only_after_ready() {
        let fake = Fake::new();
        let pump = crate::pump::Pump::default();
        let organization = organization_fixture(&fake, &pump, true);
        let original = json!({"group": "", "new_project": true, "reserved_project": "reserved",
            "project_name": "Repository", "machine": "workstation"});
        let evidence = json!({"cloned": true, "path": "/srv/repo"});
        assert_eq!(
            resolve(
                &organization,
                "workstation",
                &mut original.clone(),
                &evidence
            ),
            Err(swarm::STARTING.into())
        );
        assert!(projects(&organization, "workstation").is_empty());
        ready_organization(&organization);
        let mut plan = original;
        resolve(&organization, "workstation", &mut plan, &evidence).unwrap();
        let catalog = projects(&organization, "workstation");
        let created = catalog
            .iter()
            .find(|project| project.id == "reserved")
            .unwrap();
        assert_eq!(created.name, "Repository");
        assert_eq!(created.folders.len(), 1);
        assert_eq!(
            created.folders[0].machine, "",
            "local computer maps to the launch alias"
        );
        assert_eq!(created.folders[0].path, "/srv/repo");
        resolve(&organization, "workstation", &mut plan, &evidence).unwrap();
        assert_eq!(
            projects(&organization, "workstation")
                .iter()
                .find(|p| p.id == "reserved")
                .unwrap()
                .folders
                .len(),
            1
        );
    }

    #[test]
    fn real_binding_keeps_implicit_inbox_and_uses_default_folder_fallback_and_exact_member() {
        let fake = Fake::new();
        let pump = crate::pump::Pump::default();
        let organization = organization_fixture(&fake, &pump, true);
        ready_organization(&organization);
        let mut implicit = plan();
        implicit["group"] = json!(swarm::INBOX);
        implicit["implicit_inbox"] = json!(true);
        assert!(bind(
            &organization,
            &pump,
            &implicit,
            &session("launch"),
            &mut BoundEdits::default()
        )
        .unwrap());
        assert!(
            pump.members_of("p").is_empty(),
            "an implicit Inbox needs no member yet and never moves"
        );
        row_for_binding(&pump);
        let edits_seen = Arc::new(AtomicUsize::new(0));
        let observed = Arc::clone(&edits_seen);
        organization.set_presented(Arc::new(move |_, _, _| {
            observed.fetch_add(1, Ordering::SeqCst);
        }));
        for (folder, target, expected) in [
            ("/srv/source", "/srv/target", "/srv/source"),
            ("", "/srv/target", "/srv/target"),
        ] {
            let mut operation = plan();
            operation["group"] = json!("deleted-project");
            operation["implicit_inbox"] = json!(false);
            operation["add_folder"] = json!(true);
            operation["folder"] = json!(folder);
            operation["target"] = json!(target);
            let mut edits = BoundEdits {
                folder_id: format!("folder-{expected}"),
                ..Default::default()
            };
            assert!(bind(
                &organization,
                &pump,
                &operation,
                &session("launch"),
                &mut edits
            )
            .unwrap());
            let catalog = projects(&organization, "workstation");
            let inbox = catalog.iter().find(|p| p.id == swarm::INBOX).unwrap();
            assert!(inbox.folders.iter().any(|f| f.path == expected));
            assert_eq!(
                pump.members_of(swarm::INBOX)
                    .iter()
                    .map(|(id, _)| id.as_str())
                    .collect::<Vec<_>>(),
                ["workstation\ncodex/repo/created"]
            );
            assert!(edits.folder_attempted && edits.move_attempted);
            let before = edits_seen.load(Ordering::SeqCst);
            assert!(bind(
                &organization,
                &pump,
                &operation,
                &session("launch"),
                &mut edits
            )
            .unwrap());
            assert_eq!(
                edits_seen.load(Ordering::SeqCst),
                before,
                "each accepted edit is sent only once"
            );
        }
    }

    #[test]
    fn bound_edits_wait_once_for_readiness_then_once_for_the_member_without_journal_or_notice() {
        bound_edits_phases(true);
    }

    #[test]
    fn bound_edits_coalesce_readiness_and_member_arrival_without_a_second_retry() {
        bound_edits_phases(false);
    }

    fn bound_edits_phases(separate_member: bool) {
        let fake = Fake::new();
        let pump = crate::pump::Pump::default();
        let organization = organization_fixture(&fake, &pump, true);
        let mut services = real_binding_services(&fake, &organization, &pump);
        let attempts = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&attempts);
        let real = services.bind.clone();
        services.bind = Arc::new(move |operation, session, edits| {
            counted.fetch_add(1, Ordering::SeqCst);
            real(operation, session, edits)
        });
        let writes = Arc::new(AtomicUsize::new(0));
        let written = Arc::clone(&writes);
        let write = services.write.clone();
        services.write = Arc::new(move |file, bytes| {
            written.fetch_add(1, Ordering::SeqCst);
            write(file, bytes)
        });
        let host = CreationHost::new(fake.dir.join("creations.json"), services);
        let mut request = plan();
        request["add_folder"] = json!(true);
        request["folder"] = json!("/srv/source");
        let id = admitted(&host, request);
        state(&host, &id, "confirming");
        let launch = text(&operation(&host, &id), "launch_id").to_owned();
        check(
            &host,
            &fake,
            &id,
            BindingListing {
                online: true,
                sessions: vec![session(&launch)],
                ..Default::default()
            },
        );
        state(&host, &id, "bound");
        assert!(host.flush_journal_for_test());
        assert_eq!(attempts.load(Ordering::SeqCst), 1);
        let before = writes.load(Ordering::SeqCst);
        assert!(lock(&fake.probe.events).iter().any(
            |event| event["state"] == "bound" && event["bound_session"] == "codex/repo/created"
        ));
        assert_eq!(text(&operation(&host, &id), "error"), "");
        for _ in 0..20 {
            host.observe(&Change::Remove {
                computer: ComputerId::local(),
                key: "unrelated".into(),
                reason: None,
            });
        }
        // Drain the complete unchanged-readiness pass, rather than treating
        // an Action reply (sent before reconciliation) as its completion.
        assert!(host.flush_journal_for_test());
        assert_eq!(attempts.load(Ordering::SeqCst), 1);
        let org = organization.clone();
        let rows = pump.clone();
        let wake = host.clone();
        assert!(host.arrange_for_test(move || {
            let change = ready_organization(&org);
            wake.observe(&change);
            if !separate_member {
                let change = row_for_binding(&rows);
                wake.observe(&change);
            }
        }));
        assert_eq!(attempts.load(Ordering::SeqCst), 2);
        if separate_member {
            let rows = pump.clone();
            let wake = host.clone();
            assert!(host.arrange_for_test(move || {
                let change = row_for_binding(&rows);
                wake.observe(&change);
            }));
        }
        wait("the exact member moved", || {
            !pump.members_of("p").is_empty()
        });
        let settled = attempts.load(Ordering::SeqCst);
        assert_eq!(
            settled,
            if separate_member { 3 } else { 2 },
            "one attempt per explicitly completed fixture phase"
        );
        assert!(host.flush_journal_for_test());
        assert_eq!(
            attempts.load(Ordering::SeqCst),
            settled,
            "no retry after the held edits settle"
        );
        assert_eq!(pump.members_of("p")[0].0, "workstation\ncodex/repo/created");
        assert_eq!(
            projects(&organization, "workstation")
                .iter()
                .find(|p| p.id == "p")
                .unwrap()
                .folders
                .len(),
            1
        );
        assert_eq!(
            writes.load(Ordering::SeqCst),
            before,
            "placement writes no creation journal"
        );
        assert_eq!(text(&operation(&host, &id), "state"), "bound");
        fake.stop(host);
        let again = fake.host();
        wait("the recovered bound identity", || {
            operation(&again, &id)["bound_session"] == "codex/repo/created"
        });
        fake.stop(again);
    }

    #[test]
    fn a_refused_after_bind_edit_leaves_a_bound_session_and_no_creation_notice() {
        let fake = Fake::new();
        let pump = crate::pump::Pump::default();
        row_for_binding(&pump);
        let organization = organization_fixture(&fake, &pump, false);
        ready_organization(&organization);
        let services = real_binding_services(&fake, &organization, &pump);
        let host = CreationHost::new(fake.dir.join("creations.json"), services);
        let mut request = plan();
        request["add_folder"] = json!(true);
        let id = admitted(&host, request);
        state(&host, &id, "confirming");
        let launch = text(&operation(&host, &id), "launch_id").to_owned();
        check(
            &host,
            &fake,
            &id,
            BindingListing {
                online: true,
                sessions: vec![session(&launch)],
                ..Default::default()
            },
        );
        state(&host, &id, "bound");
        assert!(host.flush_journal_for_test());
        assert_eq!(text(&operation(&host, &id), "error"), "");
        assert!(lock(&fake.probe.events)
            .iter()
            .filter(|event| event["state"] == "bound")
            .all(|event| event["error"] == ""));
        assert!(projects(&organization, "workstation")
            .iter()
            .find(|p| p.id == "p")
            .unwrap()
            .folders
            .is_empty());
        fake.stop(host);
    }

    #[test]
    fn a_real_placement_refusal_before_launch_fails_the_queue_with_its_detail() {
        let fake = Fake::new();
        let pump = crate::pump::Pump::default();
        let organization = organization_fixture(&fake, &pump, false);
        ready_organization(&organization);
        let mut services = fake.services();
        let org = organization.clone();
        services.resolve =
            Arc::new(move |plan, evidence| resolve(&org, "workstation", plan, evidence));
        let host = CreationHost::new(fake.dir.join("creations.json"), services);
        let mut c = choices();
        c.project.clear();
        c.repository = Some(launch::RepositoryChoice {
            url: "https://example.com/repo.git".into(),
            parent: "/srv".into(),
            name: "repo".into(),
            destination: "/srv/repo".into(),
            new_project: true,
            project_name: "Repository".into(),
            ..Default::default()
        });
        let id = admitted(&host, serde_json::to_value(launch::plan(&c)).unwrap());
        state(&host, &id, "failed");
        assert_eq!(
            operation(&host, &id)["error"],
            crate::actions::REPLAY_NEEDS_HGS
        );
        assert!(!fake.log().iter().any(|args| args.contains(&"codex".into())));
        fake.stop(host);
    }

    #[test]
    fn a_terminal_success_keeps_starting_until_bound_but_detached_success_confirms() {
        for (terminal, result, expected) in [
            (true, Ok(()), "launching"),
            (false, Ok(()), "confirming"),
            (true, Err("Fixture terminal refused.".into()), "unknown"),
        ] {
            let fake = Fake::new();
            let mut services = fake.services();
            let launched = Arc::new(AtomicBool::new(false));
            let completed = Arc::clone(&launched);
            services.launch = Arc::new(move |_| {
                completed.store(true, Ordering::Release);
                result.clone()
            });
            let host = CreationHost::new(fake.dir.join("creations.json"), services);
            let mut request = plan();
            request["terminal"] = json!(terminal);
            let id = admitted(&host, request);
            wait("the launch job", || launched.load(Ordering::Acquire));
            for job in lock(&fake.probe.jobs).drain(..) {
                job.join().unwrap();
            }
            // The result is queued. Two actor inputs bracket its drain, so a
            // transient launching state before Done::Launched cannot pass.
            let _ = host.action(id.clone(), CreationAction::Show);
            let _ = host.action(id.clone(), CreationAction::Show);
            assert_eq!(text(&operation(&host, &id), "state"), expected);
            fake.stop(host);
        }
    }

    #[test]
    fn an_unknown_dispatched_launch_is_polled_and_binds_without_check() {
        let fake = Fake::new();
        let mut services = fake.services();
        services.launch = Arc::new(|_| Err("Fixture uncertain launch.".into()));
        let host = CreationHost::new(fake.dir.join("creations.json"), services);
        let id = admitted(&host, plan());
        state(&host, &id, "unknown");
        wait("the initial forced read", || {
            fake.probe.reads.load(Ordering::SeqCst) > 0
        });
        for job in lock(&fake.probe.jobs).drain(..) {
            job.join().unwrap();
        }
        let _ = host.action(id.clone(), CreationAction::Show);
        let _ = host.action(id.clone(), CreationAction::Show);
        let launch = text(&operation(&host, &id), "launch_id").to_owned();
        *lock(&fake.probe.listing) = BindingListing {
            online: true,
            sessions: vec![session(&launch)],
            ..Default::default()
        };
        state(&host, &id, "bound");
        fake.stop(host);
    }

    #[test]
    fn a_computer_without_waiting_work_is_not_polled_by_the_real_executor() {
        let fake = Fake::new();
        let host = fake.host();
        host.observe(&Change::Remove {
            computer: ComputerId::local(),
            key: "unrelated".into(),
            reason: None,
        });
        assert!(matches!(
            host.submit(Value::Null).unwrap(),
            Admission::Refused { .. }
        ));
        assert!(matches!(
            host.submit(Value::Null).unwrap(),
            Admission::Refused { .. }
        ));
        // flush is ordered after a complete worker pass, and joins every spawned job.
        fake.stop(host);
        assert_eq!(fake.probe.reads.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn every_check_reads_even_before_a_launch_was_dispatched() {
        let fake = Fake::new();
        let mut services = fake.services();
        services.write = Arc::new(|_, _| false);
        let host = CreationHost::new(fake.dir.join("creations.json"), services);
        let id = admitted(&host, plan());
        state(&host, &id, "storage_error");
        assert!(!flag(&operation(&host, &id), "launch_dispatched"));
        for _ in 0..2 {
            check(&host, &fake, &id, BindingListing::default());
        }
        assert!(fake.probe.reads.load(Ordering::SeqCst) >= 2);
        fake.stop(host);
    }

    #[test]
    fn an_ended_launch_uses_box_ok_even_when_the_pump_is_offline() {
        let fake = Fake::new();
        let mut services = fake.services();
        services.online = Arc::new(|_| false);
        let host = CreationHost::new(fake.dir.join("creations.json"), services);
        let id = admitted(&host, plan());
        state(&host, &id, "confirming");
        let launch = text(&operation(&host, &id), "launch_id").to_owned();
        check(
            &host,
            &fake,
            &id,
            BindingListing {
                online: true,
                ended_launches: vec![creation::EndedLaunch {
                    launch_id: launch,
                    code: Some(2),
                    ..Default::default()
                }],
                ..Default::default()
            },
        );
        state(&host, &id, "failed");
        assert!(text(&operation(&host, &id), "error")
            .starts_with("Session created ended before it appeared (exit code 2)."));
        fake.stop(host);
    }

    #[test]
    fn quitting_drops_held_bound_edits_without_waiting_for_readiness() {
        let fake = Fake::new();
        let pump = crate::pump::Pump::default();
        row_for_binding(&pump);
        let organization = organization_fixture(&fake, &pump, true);
        let services = real_binding_services(&fake, &organization, &pump);
        let host = CreationHost::new(fake.dir.join("creations.json"), services);
        let mut request = plan();
        request["add_folder"] = json!(true);
        let id = admitted(&host, request);
        state(&host, &id, "confirming");
        let launch = text(&operation(&host, &id), "launch_id").to_owned();
        check(
            &host,
            &fake,
            &id,
            BindingListing {
                online: true,
                sessions: vec![session(&launch)],
                ..Default::default()
            },
        );
        state(&host, &id, "bound");
        fake.stop(host);
        ready_organization(&organization);
        assert!(pump.members_of("p").is_empty());
        assert!(projects(&organization, "workstation")
            .iter()
            .find(|p| p.id == "p")
            .unwrap()
            .folders
            .is_empty());
    }

    #[test]
    fn real_no_op_folders_do_not_edit_the_controller_but_its_refusals_still_fail() {
        let fake = Fake::new();
        let pump = crate::pump::Pump::default();
        let organization = organization_fixture(&fake, &pump, true);
        let folder = || Intent::AddFolder {
            id: "folder".into(),
            project: "p".into(),
            machine: "".into(),
            path: "relative".into(),
            name: "".into(),
            style: Style::Posix,
        };
        assert_eq!(
            organization.accept(|_| folder()),
            Err(swarm::STARTING.into())
        );
        ready_organization(&organization);
        let announced = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&announced);
        organization.set_presented(Arc::new(move |_, _, _| {
            count.fetch_add(1, Ordering::SeqCst);
        }));
        let before = announced.load(Ordering::SeqCst);
        organization.accept(|_| folder()).unwrap();
        assert_eq!(announced.load(Ordering::SeqCst), before);
        assert!(projects(&organization, "workstation")
            .iter()
            .find(|p| p.id == "p")
            .unwrap()
            .folders
            .is_empty());
    }
}
