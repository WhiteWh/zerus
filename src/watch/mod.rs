//! `hgs [@host] watch --json`: one long-lived NDJSON event stream per computer
//! (ABI `watch-v1`, frames in `crates/watch-protocol`). The catalog topic
//! carries the rows of `hgs ls --json --local --no-archives`; Activity carries
//! what `hgs inspect` returns for subscribed sessions, and git what `hgs
//! git-status --json` returns for subscribed checkout folders. Change detection
//! is a 250 ms pulse over cheap stamps, the journal's data version and, where
//! qualified, bounded metadata revisions, on `std::thread` only. A changed
//! binding or journal row derives only its
//! session's row again; a 5 s probe watches what no file shows and the whole
//! live listing runs every 5 s. See "Event stream" in docs/reference.md.
mod activity;
mod catalog;
mod dashboard;
mod git;
mod live_walk;
mod live_profile;
mod processes;
mod stamps;
mod startup;
pub(crate) use startup::{Prefix, Startup};
mod organization;
mod tasks;
mod workspaces;
mod writer;

use crate::cli::{Error, Result};
use crate::config::Config;
use crate::state::watch_source::{self as source, LIVE_REFRESH_LIMIT};
use activity::Subscription;
use catalog::{Digest32, Packed, Sent};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::io::BufRead;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};
use writer::{Item, Writer};
use zerus_watch_protocol::{self as protocol, reason, topic, Body, Control};

/// How often sources are checked.
const PULSE: Duration = Duration::from_millis(250);
/// Coalesce listings and bulk changes after a pulse.
const DEBOUNCE: Duration = Duration::from_millis(150);
/// Minimum spacing for listings and ordinary row refreshes.
const LISTING_GAP: Duration = Duration::from_millis(500);
/// macOS can still be draining file events a pulse after the hook. Start
/// the bounded live read then, retaining ordinary spacing between reads.
const LIVE_PROBE_DELAY: Duration = if cfg!(target_os = "macos") { PULSE } else { LISTING_GAP };
/// What no file shows is probed this often: a session that starts, ends, is
/// killed, renamed, attached or detached, an exited agent process, ended
/// background work, a session that has not reported a hook event yet
/// (startup choosers) and DeepSeek and OpenCode hosts.
const PROBE: Duration = Duration::from_secs(5);
/// How often the stream looks for a replaced executable; a replacement must
/// read the same twice in a row, so the stream ends 5 to 10 s after it.
const REPLACEMENT_CHECK: Duration = PROBE;
/// How long an ending stream waits for its last frames to be written.
const END_DRAIN: Duration = Duration::from_secs(2);
/// The whole listing runs at least this often, for what neither a file nor
/// the probe shows: terminal choosers and status lines of sessions that have
/// reported hooks, and native transcripts between hook events. 15 s would
/// cut the watcher's CPU on a busy computer but show such a chooser up to 15 s
/// late; the owner chose 5 s (2026-10-27, zerus-604d).
const FULL: Duration = Duration::from_secs(5);
/// `catalog.meta` with only fresh metrics or presence goes out this rarely.
const META_INTERVAL: Duration = Duration::from_secs(10);
/// Includes slow workers whose subscriptions were dropped or replaced.
const MAX_INSPECTIONS: usize = 4;
/// A changed session's summary is re-inspected at most this often.
const STATE_GAP: Duration = Duration::from_millis(500);
/// Unchanged summaries are re-inspected after this long: provider messages
/// between tools exist only in native transcripts.
const BUSY_REFRESH: Duration = Duration::from_secs(2);
const IDLE_REFRESH: Duration = Duration::from_secs(15);
/// DeepSeek and OpenCode answer from their own hosts.
const NATIVE_REFRESH: Duration = Duration::from_secs(2);
/// How often a subscription without a followed transcript looks for one.
const TRANSCRIPT_RETRY: Duration = Duration::from_secs(2);
/// With more than this queued, catalog changes wait and coalesce.
const DEFER_BYTES: usize = protocol::QUEUE_BYTES / 4;
/// A repeated source failure is reported at most this often.
const ERROR_REPEAT: Duration = Duration::from_secs(60);
/// The largest page of catalog items.
const PAGE_LIMIT: usize = protocol::PAGE_BYTES - 4096;

enum Input {
    Metrics(Option<Value>),
    Listed(Box<anyhow::Result<Listing>>, u32),
    WalkRows(live_walk::Sample),
    Scanned(Box<anyhow::Result<LegacyScan>>),
    #[cfg(target_os = "linux")]
    Progress(Option<Box<crate::state::SavedProgress>>),
    Refreshed(RefreshResult, source::deferred::Requests),
    Line(String),
    TooLong,
    /// Control lines arrived faster than they were handled; some were dropped.
    Dropped,
    /// A git status check finished on a worker.
    Git(git::Done),
    Workspace(workspaces::Done),
    WarmFolder(String, source::deferred::Target),
    /// A process inventory read finished on a worker.
    Processes(processes::Done),
    /// A task list read finished on a worker.
    Tasks(tasks::Done),
    /// An organization read finished on its worker.
    Organization(organization::Done),
    DriveFolders(organization::Done),
    /// A subscription's summary was inspected again on a thread.
    Inspected(InspectDone),
    End,
}

/// What a summary refresh reads: the inspection and, for a journal session,
/// its timeline (journal name and conversation).
type Inspection = std::result::Result<(Value, Option<source::Timeline>), String>;

/// How a summary refresh reads a session; tests use a slow fake.
type InspectFn = fn(name: &str, after: i64, native: bool) -> Inspection;

fn inspect_session(name: &str, after: i64, native: bool) -> Inspection {
    let inspection = source::inspect(name, after).map_err(|error| error.to_string())?;
    let timeline = if native { None } else { source::timeline(name).ok().flatten() };
    Ok((inspection, timeline))
}

/// A summary refresh that ran on its own thread. It applies only to the
/// subscription that asked for it (`key` and `token`) under the name it was
/// read for; a result for an ended, replaced or restarted subscription is
/// dropped.
struct InspectDone {
    key: String,
    token: u64,
    name: String,
    result: Inspection,
}

/// Control lines read but not yet handled; beyond it lines are dropped, so a
/// client that only writes cannot grow this process.
const PENDING_CONTROLS: usize = 256;

pub(crate) fn run(config: &Config, args: &[String], dry: bool) -> Result<i32> {
    if dry || args != ["--json"] {
        return Err(Error::new(1, "usage: hgs [@host] watch --json   (NDJSON frames on stdout, control operations on stdin)"));
    }
    let (inputs, received) = mpsc::channel();
    let closed = inputs.clone();
    let checks = inputs.clone();
    let writer = Writer::spawn(
        std::io::stdout(),
        protocol::QUEUE_BYTES,
        Duration::from_millis(protocol::HEARTBEAT_MS),
        move || {
            let _ = closed.send(Input::End);
        },
    );
    let pending = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&pending);
    let halt = writer.clone();
    std::thread::Builder::new()
        .name("hgs-watch-control".into())
        // EOF stops the writer at once, so a wait for queue room ends too.
        .spawn(move || read_controls(std::io::stdin().lock(), inputs, &counted, move || halt.halt()))
        .map_err(|error| Error::new(1, format!("cannot read control operations: {error}")))?;
    let mut watch = Watch::new(config, writer, checks);
    watch.hello();
    watch.list(Instant::now());
    watch.emit_catalog();
    let mut next_pulse = Instant::now() + PULSE;
    loop {
        let now = Instant::now();
        let catalog_due = if watch.catalog_job.is_some() {
            None
        } else if watch.snapshot_page.is_some() {
            let delay = if watch.out.writer.backlog() > DEFER_BYTES { Duration::from_millis(5) } else { Duration::ZERO };
            Some(now + delay)
        } else {
            watch.listing_due.into_iter().chain(watch.refresh_deadline()).chain(watch.recheck_due()).min()
        };
        let deadline = [catalog_due, watch.workspace_due(now), Some(watch.replacement_due)]
            .into_iter()
            .flatten()
            .fold(next_pulse, Instant::min);
        let input = received.recv_timeout(deadline.saturating_duration_since(now));
        if matches!(input, Ok(Input::Line(_) | Input::TooLong)) {
            pending.fetch_sub(1, Ordering::SeqCst);
        }
        if watch.out.writer.stopped() {
            return Ok(0);
        }
        match input {
            Ok(Input::Line(text)) => watch.control(&text),
            Ok(Input::TooLong) => watch.out.error(
                "bad_request",
                &format!("control operations are at most {} bytes", protocol::CONTROL_LINE_BYTES),
                None,
                None,
            ),
            Ok(Input::Dropped) => watch.out.error(
                "bad_request",
                &format!("more than {PENDING_CONTROLS} control operations were waiting; later ones were dropped"),
                None,
                None,
            ),
            #[cfg(target_os = "linux")]
            Ok(Input::Progress(result)) => {
                watch.catalog_job = None;
                if let Some(progress) = result {
                    let _ = watch.apply_progress(*progress);
                }
            }
            Ok(Input::Scanned(result)) => watch.finish_scan(*result),
            Ok(Input::Listed(result, pages)) => watch.settle_listing(*result, pages),
            Ok(Input::WalkRows(sample)) => watch.finish_walk_rows(sample),
            Ok(Input::Refreshed(result, requests)) => watch.finish_refresh(result, requests),
            Ok(Input::Metrics(result)) => watch.finish_metrics(result),
            Ok(Input::Inspected(done)) => watch.inspected(done),
            Ok(Input::Git(done)) => watch.git_done(done),
            Ok(Input::Workspace(done)) => watch.workspaces.done(done),
            Ok(Input::WarmFolder(cwd, target)) => watch.workspaces.warm(cwd, target),
            Ok(Input::Processes(done)) => watch.processes_done(done),
            Ok(Input::Tasks(done)) => watch.tasks_done(done),
            Ok(Input::Organization(done)) => watch.organization_done(done),
            Ok(Input::DriveFolders(done)) => watch.drive_folders_done(done),
            Ok(Input::End) | Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(0),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        if watch.out.writer.stopped() {
            return Ok(0);
        }
        let now = Instant::now();
        if now >= next_pulse {
            next_pulse = now + PULSE;
            watch.pulse(now);
        } else if watch.recheck_due().is_some_and(|due| now >= due) {
            // Only retry the retained interval. Leave the journal cursor,
            // subscription invalidations and Git writers for the next pulse.
            watch.update_mode(now);
            if watch.revision_retry.is_some() {
                watch.check_publication(now, Journal::Unchanged);
            }
        }
        if watch.catalog_idle() && watch.listing_due.is_some_and(|due| now >= due) {
            watch.list(now);
        }
        if watch.catalog_idle() && watch.refresh_deadline().is_some_and(|due| now >= due) {
            watch.refresh_rows(now);
        }
        if now >= watch.replacement_due && watch.replaced(now) {
            watch.end_replaced();
            return Ok(0);
        }
        watch.emit_catalog();
        watch.resync_activity();
        watch.flush_git();
        watch.flush_processes();
        watch.flush_tasks();
        watch.flush_organization();
        watch.flush_drive_folders();
        watch.service_workspaces();
    }
}

/// Reads control lines until EOF, then runs `ended`. A line longer than the
/// limit is skipped and reported, never buffered whole; so are lines beyond
/// `PENDING_CONTROLS` not yet handled.
fn read_controls<R: BufRead>(mut input: R, inputs: mpsc::Sender<Input>, pending: &AtomicUsize, ended: impl FnOnce()) {
    let mut line = Vec::new();
    let mut too_long = false;
    let mut dropping = false;
    loop {
        let buffer = match input.fill_buf() {
            Ok(buffer) => buffer,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        if buffer.is_empty() {
            break;
        }
        let newline = buffer.iter().position(|byte| *byte == b'\n');
        let chunk = &buffer[..newline.unwrap_or(buffer.len())];
        if !too_long && line.len() + chunk.len() > protocol::CONTROL_LINE_BYTES {
            too_long = true;
            line.clear();
        }
        if !too_long {
            line.extend_from_slice(chunk);
        }
        let used = chunk.len() + usize::from(newline.is_some());
        input.consume(used);
        if newline.is_some() {
            let message = if too_long {
                Input::TooLong
            } else {
                Input::Line(String::from_utf8_lossy(&line).into_owned())
            };
            line.clear();
            too_long = false;
            if pending.load(Ordering::SeqCst) >= PENDING_CONTROLS {
                if !dropping && inputs.send(Input::Dropped).is_err() {
                    break;
                }
                dropping = true;
                continue;
            }
            dropping = false;
            pending.fetch_add(1, Ordering::SeqCst);
            if inputs.send(message).is_err() {
                break;
            }
        }
    }
    if !line.is_empty() && !too_long && pending.load(Ordering::SeqCst) < PENDING_CONTROLS {
        pending.fetch_add(1, Ordering::SeqCst);
        let _ = inputs.send(Input::Line(String::from_utf8_lossy(&line).into_owned()));
    }
    ended();
    let _ = inputs.send(Input::End);
}

/// Sessions whose new journal rows record a finished file-changing tool.
#[derive(Default)]
enum Writers {
    #[default]
    None,
    /// Rows of these journal names, with the latest one's time.
    Names(Vec<(String, Option<f64>)>),
    /// Too many rows to tell.
    All,
}

/// What changed in the Activity journal since the previous pulse.
enum Journal {
    Unchanged,
    /// Rows of these journal names were added.
    Names(BTreeSet<String>),
    /// Rows were added or the journal was replaced, for names not known.
    Unknown,
}

/// The activity cursor advances independently. Preserve its invalidations
/// while a committed revision is waiting for its publication witness.
struct RevisionRetry {
    since: Instant,
    last: Instant,
    journals: BTreeSet<String>,
}

impl RevisionRetry {
    fn transient(cause: &str) -> bool {
        matches!(cause, "index_pending" | "revision_pending" | "revision_unready" | "revision_stamp" | "journal_pending")
    }

    fn first_live_probe(&self, now: Instant) -> bool {
        let threshold = self.since + LIVE_PROBE_DELAY;
        self.last < threshold && now >= threshold
    }

    fn recheck_due(&self) -> Option<Instant> {
        // A live hook often races the worker's 60 ms coalescing window.
        // Try once between pulses, with no change to the overall deadline.
        (self.since == self.last && !self.journals.is_empty())
            .then(|| self.since + Duration::from_millis(100))
    }

    fn merge(self, journal: Journal) -> Journal {
        match journal {
            Journal::Unknown => Journal::Unknown,
            Journal::Unchanged if self.journals.is_empty() => Journal::Unchanged,
            Journal::Unchanged => Journal::Names(self.journals),
            Journal::Names(mut names) => {
                names.extend(self.journals);
                Journal::Names(names)
            }
        }
    }

    fn keep(since: Instant, now: Instant, journal: Journal, live_budget: Duration) -> Option<Self> {
        // Only a known live invalidation can wait longer than three pulses.
        // Never spend more than one probe interval on this recovery.
        // The deadline is anchored to the original failure.
        let limit = if matches!(&journal, Journal::Names(names) if !names.is_empty()) {
            live_budget.min(PROBE)
        } else {
            Duration::ZERO
        };
        if now.saturating_duration_since(since) >= limit.max(PULSE * 3) {
            return None;
        }
        let journals = match journal {
            Journal::Unchanged => BTreeSet::new(),
            Journal::Names(names) if names.len() <= 128 && names.iter().all(|n| n.len() <= 512) => names,
            _ => return None,
        };
        Some(Self { since, last: now, journals })
    }
}

/// Frames out, with repeated source failures limited.
struct Out {
    writer: Writer,
    reported: BTreeMap<String, Instant>,
}

impl Out {
    fn encode(body: &Body) -> Option<String> {
        protocol::encode_body(body).ok()
    }

    /// Queues a frame unless the client fell behind (false).
    fn offer(&self, body: &Body, coalesce: Option<String>) -> bool {
        match Self::encode(body) {
            Some(body) => self.writer.offer(Item { coalesce, body }),
            None => false,
        }
    }

    fn offer_provider_message(&self, sub: &mut Subscription, mut message: Value) -> bool {
        let id = activity::message_id(&message);
        let Some(rev) = sub.message_rev(&id, &message) else {
            return true;
        };
        activity::shrink_event(&mut message, activity::PAYLOAD_LIMIT);
        let coalesce = format!("event|{}|{}|{id}", topic::ACTIVITY, sub.key);
        let body = Body::Event(protocol::EventUpdate {
            topic: topic::ACTIVITY.into(),
            key: sub.key.clone(),
            id,
            rev,
            event: message,
        });
        self.offer(&body, Some(coalesce))
    }

    /// Queues a frame, waiting for room.
    fn put(&self, body: &Body) -> bool {
        match Self::encode(body) {
            Some(body) => self.writer.put(Item { coalesce: None, body }),
            None => false,
        }
    }

    /// Writes the stream's last frame within `limit`, or halts the stream.
    fn finish(&self, body: &Body, limit: Duration) -> bool {
        match Self::encode(body) {
            Some(body) => self.writer.finish(Item { coalesce: None, body }, limit),
            None => {
                self.writer.halt();
                false
            }
        }
    }

    fn error(&mut self, code: &str, message: &str, topic: Option<&str>, key: Option<&str>) {
        let body = Body::Error(protocol::ErrorFrame {
            code: code.into(),
            message: message.chars().take(2048).collect(),
            topic: topic.map(str::to_owned),
            key: key.map(str::to_owned),
            fatal: false,
        });
        self.put(&body);
    }

    /// An error of a source that is retried: once per minute per message.
    fn failure(&mut self, code: &str, message: &str, topic: Option<&str>, key: Option<&str>) {
        let id = format!("{code}\n{}\n{message}", key.unwrap_or(""));
        let now = Instant::now();
        if self.reported.get(&id).is_some_and(|at| now.duration_since(*at) < ERROR_REPEAT) {
            return;
        }
        self.reported.retain(|_, at| now.duration_since(*at) < ERROR_REPEAT);
        self.reported.insert(id, now);
        self.error(code, message, topic, key);
    }
}

#[derive(Default, serde::Serialize)]
struct ListingCounters {
    full_walks: u64,
    packed_rows: usize,
    saved_sources: usize,
    eligible_walks: u64,
    publication_retries: u64,
    revision_batches: u64,
    revision_retries: u64,
    row_refreshes: u64,
    walk_reads: u64,
    walk_updates: u64,
    walk_confirmations: u64,
    point_upserts: u64,
    saved_progress: u64,
    point_retries: u64,
    #[cfg(target_os = "macos")]
    quiet_polls: u64,
    scheduled: BTreeMap<&'static str, u64>,
    coalesced: BTreeMap<&'static str, u64>,
    #[serde(skip)]
    timing: ListingTiming,
    #[serde(skip)]
    last: RefreshProfile,
    #[serde(skip)]
    focus: Option<Box<live_profile::Focus>>,
    #[serde(skip)]
    queued: Option<WalkProfile>,
    #[serde(skip)]
    walk: WalkProfile,
}

// Keep the request and its dispatch together even if another reason
// arrives while the worker is busy. No paths or journal names.
#[derive(Default, serde::Serialize)]
struct WalkProfile {
    cause: &'static str,
    source_revision: i64,
    journal_seq: i64,
    queued_us: u128,
    start_us: u128,
    finish_us: u128,
    accepted: bool,
}

// One sample in the private counter stream. The driver accepts it only
// when one journal observation and one complete read fit the timed group.
#[derive(Default, serde::Serialize)]
struct RefreshProfile {
    observations: u64,
    journal_seq: i64,
    seen_us: u128,
    start_us: u128,
    finish_us: u128,
}

fn profile_micros() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_micros()
}

// Only collected in profile mode. Report cumulative microseconds so a
// harness can subtract startup and sample individual rounds without
// retaining a log or including session identities.
#[derive(Default, serde::Serialize)]
struct ListingTiming {
    #[serde(skip)]
    queued_walk: Option<Instant>,
    #[serde(skip)]
    queued_refresh: Option<Instant>,
    walk_queue: u128,
    walk_work: u128,
    refresh_queue: u128,
    refresh_work: u128,
    refresh_lock_wait: u128,
    publication_wait: u128,
}

/// Permit one prompt recovery from a slow indexed walk. Charge it on
/// actual dispatch, never on a coalesced request. Sustained invalidations
/// stay paced until a full extra quiet interval has elapsed.
#[derive(Default)]
struct ListingPace {
    cost: Duration,
    spent: bool,
}

/// One small live batch may follow a slow successful read after a quiet
/// pulse. Keep the original deadline until dispatch in case the batch grows.
#[derive(Default)]
struct RefreshRecovery {
    spent: bool,
    after: Option<Instant>,
    requested: bool,
}

impl RefreshRecovery {
    fn dispatch(&mut self, now: Instant, previous: Option<Instant>, cost: Duration, early: bool) {
        if early {
            self.spent = true;
        } else if previous.is_some_and(|at| now >= at + LISTING_GAP.max(cost * 4) * 2) {
            self.spent = false;
        }
        self.after = None;
        self.requested = false;
    }

    fn completed(&mut self, now: Instant, cost: Duration) {
        if !self.spent && cost >= PULSE {
            self.after = Some(now + PULSE);
        }
    }
}

impl ListingPace {
    fn interval(&self) -> Duration {
        LISTING_GAP.max(self.cost * 4)
    }

    fn due(&self, started: Instant, at: Instant, indexed: bool, cause: &str) -> Instant {
        let urgent = indexed && !self.spent && self.cost >= Duration::from_secs(1)
            && matches!(cause, "global_inputs" | "point_interval" | "point_slot" | "point_pending"
                | "revision_tombstone" | "revision_gap" | "row_refresh_unavailable"
                | "publication_pending");
        let gap = if urgent { LISTING_GAP } else { self.interval() };
        at.max(started + gap)
    }

    fn dispatch(&mut self, previous: Instant, now: Instant) {
        let gap = self.interval();
        if now < previous + gap {
            self.spent = true;
        } else if now >= previous + gap * 2 {
            self.spent = false;
        }
    }
}

fn same_saved_row(old: &Value, next: &Value) -> bool {
    let stable = [
        "name",
        "state",
        "process_state",
        "session_id",
        "conversation_id",
        "launch_id",
        "parent",
    ];
    old["cwd_source"] == "saved"
        && !old["parent"].is_object()
        && stable.iter().all(|field| old[*field] == next[*field])
}

struct Listing {
    staged: BTreeMap<String, Sent>,
    workspaces: workspaces::Plan,
    rows: Vec<(String, Value)>,
    packed: Vec<Option<Packed>>,
    digests: Vec<Digest32>,
    slots: BTreeMap<String, catalog::Slot>,
    meta: Value,
    cut: Option<crate::state::WatchCut>,
    structure: Option<u64>,
    live_subset: Option<catalog::LiveSubset>,
    by_name: BTreeMap<String, Vec<usize>>,
    parents: bool,
}

impl Listing {
    fn read(
        config: &Config,
        indexed: bool,
        initial: bool,
        startup: &Startup,
        prefix: &mut Prefix,
    ) -> anyhow::Result<Self> {
        let structure = source::structure_now().ok();
        let (listing, cut, changes, saved_checks) = if indexed {
            let crate::cli::IndexedListing { listing, cut, changes, saved_checks } =
                crate::cli::local_indexed_listing(config, initial, startup, prefix)?;
            (listing, Some(cut), changes, saved_checks)
        } else {
            (crate::cli::local_listing(config)?, None, Vec::new(), Default::default())
        };
        let assembled = Instant::now();
        let (mut rows, meta) = catalog::split(listing);
        let mut saved = prefix.finish_saved()?;
        // The builder sorts pages together. Bind bodies by source before
        // slots removes the private marker and disables duplicate keys.
        let mut packed: Vec<_> = rows
            .iter()
            .map(|(_, row)| {
                row[crate::state::WATCH_SAVED_SOURCE]
                    .as_str()
                    .and_then(|key| saved.remove(key))
                    .flatten()
            })
            .collect();
        anyhow::ensure!(saved.is_empty(), "Missing saved listing source");
        let slots = catalog::slots(&mut rows);
        for (source, mut row) in changes {
            let Some(slot) = slots.get(&catalog::key(&row)) else {
                return Err(crate::state::WatchCut::retry_listing());
            };
            if slot.saved_source.as_ref() != Some(&source)
                || packed[slot.index].is_none()
                || !same_saved_row(&rows[slot.index].1, &row)
            {
                return Err(crate::state::WatchCut::retry_listing());
            }
            packed[slot.index] = Packed::new(&mut row);
            rows[slot.index].1 = row;
        }
        let mut by_name = BTreeMap::<String, Vec<usize>>::new();
        for (index, (_, row)) in rows.iter().enumerate() {
            if let Some(name) = row["name"].as_str() {
                by_name.entry(name.to_owned()).or_default().push(index);
            }
        }
        let live_subset = catalog::live_subset(&rows, &slots, &by_name, saved_checks);
        let parents = rows.iter().any(|(_, row)| row["parent"].is_object());
        let digests: Vec<_> = rows.iter().zip(&packed).map(|((_, row), body)| {
            body.as_ref().map_or_else(|| catalog::row_digest(row), |body| body.digest)
        }).collect();
        let confirmation = Instant::now();
        let staged_rows = prefix.confirm(&rows, &packed);
        // Build the matching sent state on the listing thread. The control
        // loop only installs it after accepting this exact initial walk.
        let confirmed = Instant::now();
        let mut staged = BTreeMap::new();
        for (index, (key, row)) in rows.iter().take(staged_rows).enumerate() {
            staged.insert(key.clone(), Sent::of(row, digests[index]));
        }
        anyhow::ensure!(staged.len() == staged_rows, "Duplicate staged key");
        if initial && indexed && std::env::var_os("ZERUS_WATCH_PROFILE").is_some() {
            eprintln!("ZERUS_WATCH_STAGE={}", json!({
                "rows": staged_rows, "pages": prefix.pages(),
                "prepare_ms": confirmation.duration_since(assembled).as_millis(),
                "confirm_ms": confirmed.duration_since(confirmation).as_millis(),
                "sent_ms": confirmed.elapsed().as_millis(),
            }));
        }
        Ok(Self { staged, rows, packed, digests, slots, meta, cut, structure, live_subset, by_name, parents, workspaces: Default::default() })
    }
}

#[derive(PartialEq)]
enum CatalogJob {
    #[cfg(target_os = "linux")]
    Progress,
    Scan,
    List,
    Refresh,
}

enum Probe {
    All,
    Checked(Vec<usize>, Arc<crate::state::SavedChecks>),
    Structure,
}

type RefreshResult = std::result::Result<Option<(Vec<Value>, Duration)>, String>;

fn small_live_batch(names: &BTreeSet<String>, by_name: &BTreeMap<String, Vec<usize>>, rows: &[(String, Value)]) -> bool {
    (1..=LIVE_REFRESH_LIMIT).contains(&names.len()) && names.iter().all(|name| {
        let Some([index]) = by_name.get(name).map(Vec::as_slice) else { return false };
        rows.get(*index).is_some_and(|(_, row)| catalog::refreshable(row))
    })
}

/// Runs on the single catalog worker. The controller retains read access to
/// the last complete rows for subscriptions until this job returns.
fn read_refresh(
    mut wanted: BTreeSet<String>,
    mut native: bool,
    structure: Option<u64>,
    probe: Option<Probe>,
    roster: &[(String, Value)],
) -> RefreshResult {
    #[cfg(test)]
    crate::state::pause_watch_paging("refresh", None).map_err(|error| error.to_string())?;
    match probe {
        Some(Probe::All | Probe::Checked(..)) => {
            let refs: Vec<_> = if let Some(Probe::Checked(indices, checks)) = probe {
                if !checks.unchanged(|index, row| roster.get(index).is_some_and(|(key, old)| {
                    *key == catalog::key(row) && catalog::row_digest(old) == catalog::row_digest(row)
                })) {
                    return Ok(None);
                }
                indices.iter().map(|&i| &roster[i].1).collect()
            } else {
                roster.iter().map(|(_, row)| row).collect()
            };
            let Ok(probe) = source::probe(&refs) else { return Ok(None) };
            if Some(probe.structure) != structure {
                return Ok(None);
            }
            wanted.extend(probe.stale);
            native |= refs.iter().any(|row| row["name"].as_str().is_some_and(source::native));
        }
        Some(Probe::Structure) if wanted.is_empty()
            && (structure.is_none() || source::structure_now().ok() != structure) => return Ok(None),
        _ => {}
    }
    let mut wait = Duration::ZERO;
    let mut rows = Vec::new();
    if !wanted.is_empty() {
        let Some((derived, observed, blocked)) = source::rows(&wanted)? else { return Ok(None) };
        if Some(observed) != structure {
            return Ok(None);
        }
        rows = derived;
        wait = blocked;
    }
    if native {
        let derived = source::native_rows()?;
        let mut listed: BTreeSet<&str> = roster.iter()
            .filter(|(_, row)| row["name"].as_str().is_some_and(source::native))
            .map(|(key, _)| key.as_str())
            .collect();
        if derived.len() != listed.len() || derived.iter().any(|row| !listed.remove(catalog::key(row).as_str())) {
            return Ok(None);
        }
        rows.extend(derived);
    }
    Ok(Some((rows, wait)))
}

type Identities = BTreeMap<PathBuf, Option<(String, String)>>;

struct LegacyScan {
    scan: stamps::Scan,
    identities: Identities,
    whole: Option<&'static str>,
    names: BTreeSet<String>,
}

impl LegacyScan {
    fn read(root: &std::path::Path, config: &std::path::Path, before: stamps::Scan,
        mut identities: Identities) -> anyhow::Result<Self> {
        #[cfg(test)]
        crate::state::pause_watch_paging("legacy-scan", None)?;
        let scan = stamps::scan(root, config);
        let (changed, removed) = scan.changed_bindings(&before);
        let mut whole = (scan.global != before.global).then_some("global_inputs");
        if removed {
            whole.get_or_insert("binding_removed");
            identities.retain(|path, _| scan.bindings.contains_key(path));
        }
        let mut names = BTreeSet::new();
        for path in changed {
            let identity = source::binding_identity(&path);
            match &identity {
                Some((name, _)) if identities.get(&path) == Some(&identity) => {
                    names.insert(name.clone());
                }
                _ => { whole.get_or_insert("binding_changed"); }
            }
            identities.insert(path, identity);
        }
        Ok(Self { scan, identities, whole, names })
    }
}

struct Watch<'a> {
    config: &'a Config,
    out: Out,
    root: PathBuf,
    // The latest listing, and what the client holds of it.
    rows: Arc<Vec<(String, Value)>>,
    packed: Vec<Option<Packed>>,
    digests: Vec<Digest32>,
    slots: BTreeMap<String, catalog::Slot>,
    changed_slots: Option<BTreeSet<usize>>,
    meta: Value,
    listed: bool,
    pending: bool,
    sent: BTreeMap<String, Sent>,
    revision: i64,
    snapshot_sent: bool,
    snapshot_page: Option<(usize, u32)>,
    catalog_resync: bool,
    meta_sent: Option<(Digest32, Digest32, Instant)>,
    dashboard: dashboard::Dashboard,
    // Listing schedule.
    scan: stamps::Scan,
    indexed: bool,
    source_revision: i64,
    revision_retry: Option<RevisionRetry>,
    /// Legacy mode: each binding file's session and journal names (None: no binding).
    identities: Identities,
    legacy_observed: bool,
    /// The terminal's structure when the rows were derived.
    structure: Option<u64>,
    listing_due: Option<Instant>,
    catalog_job: Option<CatalogJob>,
    walk_live: live_walk::Progress,
    probe_due: Option<Probe>,
    live_subset: Option<catalog::LiveSubset>,
    by_name: BTreeMap<String, Vec<usize>>,
    parents: bool,
    listed_at: Option<Instant>,
    listing_pace: ListingPace,
    full_emit_pending: bool,
    full_observed_at: Option<Instant>,
    listing_counters: Option<ListingCounters>,
    // The catalog's applied cut, independent of the revision poll cursor.
    applied_cut: Option<crate::state::WatchCut>,
    point_clean: bool,
    point_pending_since: Option<Instant>,
    #[cfg(target_os = "macos")]
    idle_publication: Option<crate::state::IdlePublication>,
    #[cfg(target_os = "macos")]
    publication_activity: Instant,
    #[cfg(target_os = "linux")]
    progress_revision: i64,
    // Only a failed publication on its own can yield to active writers.
    publication_retry_until: Option<Instant>,
    // Row refreshes between listings.
    stale: BTreeSet<String>,
    stale_native: bool,
    refresh_due: Option<Instant>,
    refreshed_at: Option<Instant>,
    refresh_cost: Duration,
    recovery: RefreshRecovery,
    probed_at: Option<Instant>,
    // Activity.
    journal: Option<rusqlite::Connection>,
    data_version: Option<i64>,
    journal_max: i64,
    subs: Vec<Subscription>,
    /// Summary refreshes run on threads through this; each gets a new token
    /// from `inspect_tokens`.
    inspect: InspectFn,
    inspect_tokens: u64,
    outstanding: BTreeSet<u64>,
    inspect_cursor: usize,
    // Git.
    git: git::Git,
    workspaces: workspaces::Workspaces,
    /// Started with the first check; its results return as `Input::Git`.
    git_pool: Option<git::Pool>,
    startup: Startup,
    git_results: mpsc::Sender<Input>,
    processes: processes::Processes,
    processes_pool: Option<processes::Pool>,
    tasks: tasks::Tasks,
    tasks_pool: Option<tasks::Pool>,
    organization: organization::Organization,
    organization_pool: Option<organization::Pool>,
    drive_folders: organization::Organization,
    drive_folders_pool: Option<organization::Pool>,
    writers: Writers,
    /// The file this stream started from (zerus-5wmh.66.2.46), the last
    /// replacement seen at its path, and when to look again.
    executable: Option<crate::swarm::Executable>,
    replacement: Option<crate::swarm::Replacement>,
    replacement_due: Instant,
}

impl<'a> Watch<'a> {
    fn new(config: &'a Config, writer: Writer, git_results: mpsc::Sender<Input>) -> Self {
        Self::with_root(config, writer, git_results, source::state_root())
    }

    fn with_root(config: &'a Config, writer: Writer, git_results: mpsc::Sender<Input>, root: PathBuf) -> Self {
        // Stamps are taken before the first listing: a change during it lists again.
        let indexed = crate::state::listing_watch_enabled(&root);
        let scan = if indexed {
            source::prepare_listing_paths(&root);
            stamps::global(&root, &config.dir)
        } else {
            stamps::Scan::default()
        };
        Self {
            config,
            out: Out { writer, reported: BTreeMap::new() },
            root,
            rows: Arc::default(),
            packed: Vec::new(),
            digests: Vec::new(),
            slots: BTreeMap::new(),
            changed_slots: None,
            meta: json!({}),
            listed: false,
            pending: false,
            sent: BTreeMap::new(),
            revision: 0,
            snapshot_sent: false,
            snapshot_page: None,
            catalog_resync: false,
            meta_sent: None,
            dashboard: dashboard::Dashboard::default(),
            scan,
            indexed,
            source_revision: 0,
            revision_retry: None,
            identities: Identities::new(),
            legacy_observed: false,
            structure: None,
            listing_due: None,
            catalog_job: None,
            walk_live: Default::default(),
            probe_due: None,
            live_subset: None,
            by_name: BTreeMap::new(),
            parents: false,
            listed_at: None,
            listing_pace: ListingPace::default(),
            full_emit_pending: false,
            full_observed_at: None,
            listing_counters: std::env::var_os("ZERUS_WATCH_PROFILE").map(|_| ListingCounters {
                focus: live_profile::Focus::configured(),
                ..Default::default()
            }),
            applied_cut: None,
            point_clean: false,
            point_pending_since: None,
            #[cfg(target_os = "macos")]
            idle_publication: None,
            #[cfg(target_os = "macos")]
            publication_activity: Instant::now(),
            #[cfg(target_os = "linux")]
            progress_revision: 0,
            publication_retry_until: None,
            stale: BTreeSet::new(),
            stale_native: false,
            refresh_due: None,
            refreshed_at: None,
            refresh_cost: Duration::ZERO,
            recovery: RefreshRecovery::default(),
            probed_at: None,
            journal: None,
            data_version: None,
            journal_max: 0,
            subs: Vec::new(),
            inspect: inspect_session,
            inspect_tokens: 0,
            outstanding: BTreeSet::new(),
            inspect_cursor: 0,
            git: git::Git::new(),
            workspaces: Default::default(),
            git_pool: None,
            startup: Startup::default(),
            git_results,
            processes: processes::Processes::new(),
            processes_pool: None,
            tasks: tasks::Tasks::new(),
            tasks_pool: None,
            organization: organization::Organization::new(),
            organization_pool: None,
            drive_folders: organization::Organization::new_drive(),
            drive_folders_pool: None,
            writers: Writers::None,
            executable: crate::swarm::Executable::current(),
            replacement: None,
            replacement_due: Instant::now() + REPLACEMENT_CHECK,
        }
    }

    /// An update put another ready executable at this stream's path, and
    /// the next look found the same file: a file still being written, a
    /// missing path or one not yet executable never ends the stream.
    fn replaced(&mut self, now: Instant) -> bool {
        self.replacement_due = now + REPLACEMENT_CHECK;
        let seen = self.executable.as_ref().and_then(crate::swarm::Executable::replacement);
        let settled = seen.is_some() && seen == self.replacement;
        self.replacement = seen;
        settled
    }

    /// Ends the stream so that its client starts the new executable: a
    /// stream left running would keep the old code's summaries beside the
    /// new CLI's commands. Clients keep their rows across the restart.
    /// One deadline covers the frame's room in the queue and its write; past
    /// it the stream halts and the process ends, closing stdout (EOF).
    fn end_replaced(&mut self) {
        self.out.finish(
            &Body::Error(protocol::ErrorFrame {
                code: protocol::code::HGS_REPLACED.into(),
                message: "the hgs executable was replaced; start the stream again to run the new version".into(),
                topic: None,
                key: None,
                fatal: true,
            }),
            END_DRAIN,
        );
    }

    fn hello(&mut self) {
        let hello = protocol::Hello {
            machine_id: crate::swarm::local_node_id(self.config).ok(),
            host: self.config.host().into(),
            hgs_version: env!("CARGO_PKG_VERSION").into(),
            stream: uuid::Uuid::new_v4().to_string(),
            heartbeat_ms: protocol::HEARTBEAT_MS,
            max_frame_bytes: protocol::MAX_FRAME_BYTES,
            topics: [topic::CATALOG, topic::CATALOG_PREVIEW, topic::CATALOG_META, topic::ACTIVITY, topic::GIT, topic::PROCESSES, topic::TASKS, topic::ORGANIZATION, topic::DRIVE_FOLDERS, topic::CATALOG_LZ4]
                .map(str::to_owned)
                .to_vec(),
            limits: protocol::Limits::default(),
        };
        self.out.put(&Body::Hello(hello));
        self.open_journal();
    }

    // ---- Catalog -----------------------------------------------------------

    // An Activity subscription can reopen the journal and schedule a new
    // listing while the current one is still on the worker. Leave that
    // request queued until both the worker and any snapshot have finished.
    fn catalog_idle(&self) -> bool {
        self.catalog_job.is_none() && self.snapshot_page.is_none()
    }

    fn schedule(&mut self, at: Instant, cause: &'static str) {
        self.point_clean = false;
        #[cfg(target_os = "macos")]
        { self.idle_publication = None; }
        if let Some(counters) = &mut self.listing_counters {
            counters.timing.queued_walk.get_or_insert_with(Instant::now);
            counters.queued.get_or_insert_with(|| WalkProfile {
                cause,
                source_revision: self.source_revision,
                journal_seq: self.journal_max,
                queued_us: profile_micros(),
                ..WalkProfile::default()
            });
            let counts = if self.listing_due.is_some() {
                &mut counters.coalesced
            } else {
                &mut counters.scheduled
            };
            let count = counts.entry(cause).or_default();
            *count = count.saturating_add(1);
        }
        if self.publication_retry_until.is_some() && self.listing_due.is_some()
            && self.can_defer_publication() && (RevisionRetry::transient(cause) || cause == "revision_gap")
        {
            // A gap cannot heal until this replacement succeeds. Repeating
            // that observation on each pulse must not restart the retry.
            return;
        }
        self.publication_retry_until = None;
        let due = self.listed_at.map_or(at, |started| {
            self.listing_pace.due(started, at, self.indexed, cause)
        });
        self.listing_due = Some(self.listing_due.map_or(due, |current| current.min(due)));
    }

    fn schedule_refresh(&mut self, at: Instant, spacing: Duration) {
        if let Some(counters) = &mut self.listing_counters {
            counters.timing.queued_refresh.get_or_insert_with(Instant::now);
        }
        let gap = spacing.max(self.refresh_cost * 4);
        let due = self.refreshed_at.map_or(at, |started| at.max(started + gap));
        self.refresh_due = Some(self.refresh_due.map_or(due, |current| current.min(due)));
    }

    fn refresh_deadline(&self) -> Option<Instant> {
        let due = self.refresh_due?;
        if self.recovery.requested && self.indexed && self.snapshot_sent && !self.pending
            && !self.catalog_resync && self.listing_due.is_none() && self.probe_due.is_none()
            && !self.stale_native && self.out.writer.backlog() <= DEFER_BYTES
            && (self.stale.len() == 1 || self.live_subset.is_some())
            && small_live_batch(&self.stale, &self.by_name, &self.rows)
        {
            return Some(self.recovery.after.map_or(due, |at| due.min(at)));
        }
        Some(due)
    }

    /// Re-runs the `ls --json --local --no-archives` builder, paged when indexed.
    fn list(&mut self, now: Instant) {
        if !self.indexed && !self.legacy_observed {
            self.start_scan();
            return;
        }
        // A refresh can finish in the very iteration that dispatches the
        // replacement. Send its verified delta before freezing the roster.
        if self.indexed && self.snapshot_sent && self.pending && !self.catalog_resync {
            self.emit_catalog();
        }
        self.point_clean = false;
        self.point_pending_since = None;
        self.publication_retry_until = None;
        if let Some(counters) = &mut self.listing_counters {
            counters.full_walks = counters.full_walks.saturating_add(1);
            counters.walk = counters.queued.take().unwrap_or_default();
            counters.walk.start_us = profile_micros();
            if let Some(queued) = counters.timing.queued_walk.take() {
                counters.timing.walk_queue += now.saturating_duration_since(queued).as_micros();
            }
            counters.timing.queued_refresh = None;
        }
        self.revision_retry = None;
        self.listing_due = None;
        if let Some(previous) = self.listed_at {
            self.listing_pace.dispatch(previous, now);
        }
        self.listed_at = Some(now);
        // The listing covers every row refresh and probe asked for so far.
        self.probed_at = Some(now);
        self.stale.clear();
        self.stale_native = false;
        self.refresh_due = None;
        self.probe_due = None;
        self.recovery.requested = false;
        self.recovery.after = None;
        self.catalog_job = Some(CatalogJob::List);
        self.walk_live.begin();
        let config = self.config.clone();
        let indexed = self.indexed;
        let initial = !self.listed;
        let startup = self.startup.clone();
        let mut prefix = Prefix::new(self.out.writer.clone(), self.revision == 0);
        let sender = self.git_results.clone();
        if let Err(error) = std::thread::Builder::new().name("hgs-watch-list".into()).spawn(move || {
            crate::state::watch_source::enter_listing_worker();
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let (listing, requests) = workspaces::capture(initial && indexed, &sender, || {
                    Listing::read(&config, indexed, initial, &startup, &mut prefix)
                });
                let mut listing = listing?;
                listing.workspaces = workspaces::Plan::from_rows(&listing.rows, &listing.packed, &requests);
                Ok(listing)
            }))
                .unwrap_or_else(|_| Err(anyhow::anyhow!("Listing worker stopped")));
            let _ = sender.send(Input::Listed(Box::new(result), prefix.pages()));
        }) {
            self.settle_listing(Err(error.into()), 0);
        }
    }

    fn finish_listing(&mut self, result: anyhow::Result<Listing>, pages: u32) {
        self.workspaces.end_listing();
        self.catalog_job = None;
        let now = self.listed_at.expect("listing start");
        if let Some(counters) = &mut self.listing_counters {
            counters.timing.walk_work += now.elapsed().as_micros();
            counters.walk.finish_us = profile_micros();
        }
        let mode_changed = self.indexed != crate::state::listing_watch_enabled(&self.root);
        if pages > 0 {
            // Cursor one was reserved by the initial listing worker. Even a
            // rejected walk must retire it before a replacement page zero.
            debug_assert_eq!(self.revision, 0);
            self.revision += 1;
            if mode_changed || !self.indexed || !result.as_ref().is_ok_and(|listing| !listing.staged.is_empty()) {
                self.out.put(&Body::Gap(protocol::Gap {
                    topic: topic::CATALOG.into(), key: None, reason: reason::RESET.into(),
                }));
            }
        }
        if mode_changed {
            self.update_mode(Instant::now());
            return;
        }
        match result {
            Ok(Listing { staged, rows, packed, digests, slots, meta, cut, structure, live_subset, by_name, parents, workspaces }) => {
                if self.indexed && !staged.is_empty() {
                    self.snapshot_page = Some((staged.len(), pages));
                    self.sent = staged;
                }
                self.workspaces.plan = workspaces;
                if let Some(counters) = &mut self.listing_counters {
                    counters.walk.accepted = true;
                    counters.packed_rows = packed.iter().flatten().count();
                    counters.eligible_walks += u64::from(matches!(&live_subset, Some(catalog::LiveSubset::Complete(_))));
                    counters.saved_sources = slots.values().filter(|s| s.saved_source.is_some()).count();
                }
                self.packed = packed;
                self.structure = structure;
                self.live_subset = live_subset;
                self.by_name = by_name;
                self.parents = parents;
                self.slots = slots;
                self.digests = digests;
                self.rows = Arc::new(rows);
                let mut meta = meta;
                // A slow listing may have started before the latest live sample.
                if self.meta["metrics"]["sampled_at"].as_f64() > meta["metrics"]["sampled_at"].as_f64() {
                    meta["metrics"] = self.meta["metrics"].take();
                }
                self.meta = meta;
                self.listed = true;
                self.pending = true;
                self.full_emit_pending = true;
                if let Some(cut) = &cut {
                    self.source_revision = cut.revision();
                }
                self.point_clean = cut.is_some();
                self.applied_cut = cut;
                #[cfg(target_os = "linux")]
                { self.progress_revision = self.source_revision; }
                self.changed_slots = None;
                self.point_pending_since = None;
            }
            Err(error) if self.indexed && (
                error.is::<crate::state::WatchIndexDisabled>()
                    || crate::state::WatchIndexDisabled::observed(&self.root)
            ) => {
                // Disable can arrive during the bounded canonical writer wait.
                self.listing_pace.cost = now.elapsed();
                self.update_mode(now);
                self.schedule(now + DEBOUNCE, "index_disabled");
                return;
            }
            Err(error) if (self.indexed && crate::state::listing_publication_pending(&error))
                || crate::state::canonical_publication_pending(&error) => {
                // Retry a fresh observation while preserving the last complete catalog.
                if self.indexed {
                    crate::state::repair_listing_watch(&self.root);
                }
                if let Some(counters) = &mut self.listing_counters {
                    counters.publication_retries = counters.publication_retries.saturating_add(1);
                }
                // Before the first catalog, charge actual work and retain the
                // minimum interval. Sleeping for publication is not work that
                // should multiply the delay before the next admission.
                let idle = crate::state::WatchWalk::admission_sleep(&error);
                self.listing_pace.cost = now.elapsed().saturating_sub(idle);
                let retry_only = self.listing_due.is_none() && self.indexed;
                self.schedule(now + DEBOUNCE, "publication_pending");
                if retry_only {
                    self.publication_retry_until = Some(now + FULL);
                }
                return;
            }
            Err(error) => {
                let message = crate::state::listing_public_error(&error);
                self.out.failure("listing_failed", &message, Some(topic::CATALOG), None);
            }
        }
        self.listing_pace.cost = now.elapsed();
        self.full_observed_at = Some(Instant::now());
    }

    /// Derives again the rows whose inputs changed since they were listed; a
    /// whole listing follows when only it can tell.
    fn refresh_rows(&mut self, now: Instant) {
        self.recovery.dispatch(now, self.refreshed_at, self.refresh_cost,
                               self.refresh_due.is_some_and(|due| now < due));
        if let Some(counters) = &mut self.listing_counters {
            counters.row_refreshes = counters.row_refreshes.saturating_add(1);
            counters.last.start_us = profile_micros();
            counters.last.finish_us = 0;
            if let Some(queued) = counters.timing.queued_refresh.take() {
                counters.timing.refresh_queue += now.saturating_duration_since(queued).as_micros();
            }
        }
        self.refresh_due = None;
        self.refreshed_at = Some(now);
        let wanted = std::mem::take(&mut self.stale);
        let native = std::mem::take(&mut self.stale_native);
        let probe = self.probe_due.take();
        let roster = Arc::clone(&self.rows);
        let structure = self.structure;
        let sender = self.git_results.clone();
        self.catalog_job = Some(CatalogJob::Refresh);
        if let Err(error) = std::thread::Builder::new().name("hgs-watch-refresh".into()).spawn(move || {
            let (result, requests) = source::deferred::capture(|| {
                std::panic::catch_unwind(move || read_refresh(wanted, native, structure, probe, &roster))
                    .unwrap_or_else(|_| Err("Catalog refresh worker stopped".into()))
            });
            // The read lease must be released before notifying the controller.
            let _ = sender.send(Input::Refreshed(result, requests));
        }) {
            self.finish_refresh(Err(error.to_string()), Default::default());
        }
    }

    fn finish_refresh(&mut self, result: RefreshResult, requests: source::deferred::Requests) {
        self.catalog_job = None;
        let started = self.refreshed_at.expect("refresh start");
        if self.indexed != crate::state::listing_watch_enabled(&self.root) {
            self.update_mode(Instant::now());
            return;
        }
        let mut successful = false;
        let wait = match result {
            Ok(rows) => {
                let wait = rows.and_then(|(rows, wait)| self.apply_refresh(rows, &requests).then_some(wait));
                successful = wait.is_some();
                wait.unwrap_or_else(|| {
                    self.schedule(started, "row_refresh_unavailable");
                    Duration::ZERO
                })
            }
            Err(error) => {
                self.out.failure("listing_failed", &error, Some(topic::CATALOG), None);
                self.schedule(started, "row_refresh_failed");
                Duration::ZERO
            }
        };
        if let Some(counters) = &mut self.listing_counters {
            counters.last.finish_us = profile_micros();
            if let Some(focus) = &mut counters.focus {
                focus.finished(counters.row_refreshes, &counters.last, wait);
            }
        }
        self.record_refresh_cost(started, started.elapsed(), wait);
        if successful {
            self.recovery.completed(Instant::now(), self.refresh_cost);
        }
    }

    fn record_refresh_cost(&mut self, started: Instant, elapsed: Duration, wait: Duration) {
        // A writer can hold the state lock through an entire burst. Pay
        // for its wait once, then pace actual work at the usual 4x rate.
        // Keep the full minimum spacing after admission.
        let wait = wait.min(elapsed);
        self.refreshed_at = Some(started + wait);
        self.refresh_cost = elapsed - wait;
        if let Some(counters) = &mut self.listing_counters {
            counters.timing.refresh_work += elapsed.as_micros();
            counters.timing.refresh_lock_wait += wait.as_micros();
        }
    }

    /// Check every key and name before replacing any row. A rename or
    /// membership change requires a complete listing.
    fn apply_refresh(&mut self, rows: Vec<Value>, requests: &source::deferred::Requests) -> bool {
        let mut updates = Vec::with_capacity(rows.len());
        for row in rows {
            let key = catalog::key(&row);
            let Some(index) = self.slots.get(&key).map(|slot| slot.index) else { return false };
            if self.rows[index].1["name"] != row["name"] {
                return false;
            }
            updates.push((index, row));
        }
        let roster = Arc::get_mut(&mut self.rows).expect("catalog worker has finished");
        let mut updated = BTreeSet::new();
        for (index, row) in updates {
            if let Some(counters) = &mut self.listing_counters {
                if let Some(focus) = &mut counters.focus {
                    focus.applied(counters.row_refreshes, &roster[index].1, &row);
                }
            }
            self.workspaces.plan.replace(index, &roster[index].1, &row, requests);
            self.packed[index] = None;
            roster[index].1 = row;
            updated.insert(index);
        }
        if !updated.is_empty() {
            if self.live_subset.as_ref().is_some_and(|live| updated.iter().any(|i| {
                live.indices().binary_search(i).is_err() || !catalog::refreshable(&roster[*i].1)
            })) {
                self.live_subset = None;
            }
            if !matches!(&self.live_subset, Some(catalog::LiveSubset::Complete(_))) {
                self.point_clean = false;
            }
            self.parents |= updated.iter().any(|&i| roster[i].1["parent"].is_object());
            if self.parents {
                catalog::redecorate(roster, &mut self.digests, &updated);
                self.changed_slots = None;
            } else {
                for &index in &updated {
                    self.digests[index] = catalog::row_digest(&self.rows[index].1);
                }
                if !self.pending {
                    self.changed_slots = Some(updated);
                } else if let Some(slots) = &mut self.changed_slots {
                    slots.extend(updated);
                }
            }
        }
        self.pending = true;
        true
    }

    /// What no file shows: the terminal's structure, agent processes and
    /// their work, sessions without a hook event yet and DeepSeek and
    /// OpenCode hosts. The listing's metrics and presence are refreshed too.
    fn probe(&mut self, now: Instant) {
        self.probed_at = Some(now);
        if !self.listed {
            // The last listing failed: try again.
            self.schedule(now, "catalog_unavailable");
            return;
        }
        match self.live_subset.as_ref() {
            // Derivation already checks the full terminal structure. Read
            // live rows once, including choosers without a hook event.
            Some(catalog::LiveSubset::Complete(live)) if !live.is_empty() => {
                self.stale.extend(live.iter().filter_map(|&i| self.rows[i].1["name"].as_str().map(str::to_owned)));
            }
            Some(catalog::LiveSubset::Complete(_)) => self.probe_due = Some(Probe::Structure),
            Some(catalog::LiveSubset::Checked(live, checks)) => {
                self.probe_due = Some(Probe::Checked(live.clone(), Arc::clone(checks)));
            }
            _ => self.probe_due = Some(Probe::All),
        }
        self.schedule_refresh(now, LISTING_GAP);
        // `metrics` and `desktop_presence` as the listing reports them now.
        if !self.dashboard.active(now) {
            self.meta["metrics"] = crate::metrics::snapshot(&self.config.state);
        }
        match crate::presence::listing(&self.config.state, crate::presence::now()) {
            Some(presence) => self.meta["desktop_presence"] = presence,
            None => {
                if let Some(meta) = self.meta.as_object_mut() {
                    meta.remove("desktop_presence");
                }
            }
        }
        if !self.pending {
            self.changed_slots = Some(BTreeSet::new());
        }
        self.pending = true;
    }

    // Sample independently of catalog walks and row probes. Never queue
    // another sample behind a slow device or a backed-up writer.
    fn metrics_ready(&self) -> bool {
        self.listed && self.snapshot_sent && self.snapshot_page.is_none() && !self.catalog_resync
            && self.out.writer.backlog() <= DEFER_BYTES
    }

    fn sample_metrics(&mut self, now: Instant) {
        if !self.dashboard.active(now) || !self.metrics_ready() || !self.dashboard.start(now) {
            return;
        }
        let sender = self.git_results.clone();
        let root = self.config.state.clone();
        if std::thread::Builder::new().name("hgs-watch-metrics".into()).spawn(move || {
            let sample = std::panic::catch_unwind(|| crate::metrics::snapshot(&root)).ok();
            let _ = sender.send(Input::Metrics(sample));
        }).is_err() {
            self.dashboard.finish();
        }
    }

    fn finish_metrics(&mut self, result: Option<Value>) {
        self.dashboard.finish();
        let Some(mut sample) = result else { return };
        if !self.dashboard.active(Instant::now()) || !self.metrics_ready() {
            return;
        }
        if sample["sampled_at"].as_f64() >= self.meta["metrics"]["sampled_at"].as_f64() {
            sample["dashboard_interval_ms"] = json!(protocol::DASHBOARD_INTERVAL_MS);
            self.meta["metrics"] = sample;
        }
        self.send_meta(true);
    }

    /// Sends what changed since the client's copy, unless the client is
    /// behind: then the latest listing waits, so changes coalesce per key.
    fn emit_catalog(&mut self) {
        if self.catalog_job.is_some() || !self.listed || !(self.pending || self.catalog_resync) || self.out.writer.backlog() > DEFER_BYTES {
            return;
        }
        let mut removed = BTreeMap::new();
        if self.snapshot_page.is_some() || self.catalog_resync || !self.snapshot_sent {
            if self.catalog_resync {
                self.out.put(&Body::Gap(protocol::Gap { topic: topic::CATALOG.into(), key: None, reason: reason::OVERFLOW.into() }));
            }
            self.catalog_resync = false;
            if !self.snapshot() {
                return;
            }
            self.snapshot_sent = true;
        } else {
            let change = if let Some(indices) = &self.changed_slots {
                let mut change = catalog::Change::default();
                for &index in indices {
                    if self.sent.get(&self.rows[index].0).is_none_or(|old| old.digest != self.digests[index]) {
                        change.upsert.push(index);
                    }
                }
                change
            } else {
                catalog::diff(&self.sent, &self.rows, &self.digests)
            };
            if !change.is_empty() {
                removed = self.delta(change);
            }
            self.send_meta(false);
        }
        self.pending = false;
        self.changed_slots = None;
        self.follow_catalog(&removed);
        if std::mem::take(&mut self.full_emit_pending) {
            // Frame assembly is part of the full observation. On a large
            // catalog it can outlast the safety interval by itself.
            self.full_observed_at = Some(Instant::now());
        }
    }

    fn public_row(&self, index: usize) -> Value {
        self.packed[index].as_ref().map_or_else(|| self.rows[index].1.clone(), Packed::expand)
    }

    fn item(&self, index: usize) -> Value {
        let mut item = json!({"key": self.rows[index].0});
        item["row"] = self.public_row(index);
        item
    }

    /// Rows too large for any frame are left out with an error: read them
    /// with `hgs ls --json --local`.
    fn oversized(&mut self, index: usize, size: usize) -> bool {
        if size <= activity::PAYLOAD_LIMIT {
            return false;
        }
        let key = self.rows[index].0.clone();
        self.out.failure(
            "row_too_large",
            &format!("catalog row exceeds the frame limit ({size} bytes); read it with hgs ls --json --local"),
            Some(topic::CATALOG),
            Some(&key),
        );
        true
    }

    /// One page per turn. Keep the roster frozen until the final page,
    /// but let control traffic and independent topics run between pages.
    fn snapshot(&mut self) -> bool {
        let (mut index, page) = self.snapshot_page.take().unwrap_or_else(|| {
            self.revision += 1;
            self.sent.clear();
            (0, 0)
        });
        let mut items = Vec::new();
        let mut bytes = 0;
        let mut reader = catalog::Reader::default();
        while index < self.rows.len() {
            let (key, row) = &self.rows[index];
            let Ok(item) = reader.item(key, row, self.packed[index].as_ref()) else {
                return false;
            };
            let size = item.get().len();
            if !self.oversized(index, size) {
                if !items.is_empty() && bytes + size + 1 > PAGE_LIMIT {
                    break;
                }
                bytes += size + 1;
                items.push(item);
            }
            let (key, row) = &self.rows[index];
            self.sent.insert(key.clone(), Sent::of(row, self.digests[index]));
            index += 1;
        }
        let last = index == self.rows.len();
        let Ok(body) = protocol::encode_catalog_snapshot(&items, page, last, self.revision) else {
            return false;
        };
        if !self.out.writer.put(Item { coalesce: None, body }) {
            return false;
        }
        if !last {
            self.snapshot_page = Some((index, page + 1));
            return false;
        }
        self.send_meta(true);
        true
    }

    /// Sends a delta; returns the removed keys with their reasons.
    fn delta(&mut self, change: catalog::Change) -> BTreeMap<String, &'static str> {
        /// One entry of a delta: a removal with its reason, or a row.
        enum Entry {
            Remove(String, &'static str),
            Upsert(usize),
        }
        let listed: BTreeSet<&str> = if change.remove.is_empty() { BTreeSet::new() } else {
            self.rows.iter().filter_map(|(_, row)| row["name"].as_str()).collect()
        };
        let mut entries = Vec::new();
        let mut removed = BTreeMap::new();
        for key in change.remove {
            let Some(old) = self.sent.get(&key) else { continue };
            let why = catalog::removal_reason(old, &listed, source::archived, source::saved);
            removed.insert(key.clone(), why);
            entries.push((Entry::Remove(key.clone(), why), key.len() + 48));
        }
        for index in change.upsert {
            let size = self.item(index).to_string().len();
            if self.oversized(index, size) {
                let (key, row) = &self.rows[index];
                self.sent.insert(key.clone(), Sent::of(row, self.digests[index]));
            } else {
                entries.push((Entry::Upsert(index), size));
            }
        }
        for page in catalog::pages(entries, |(_, size)| *size, PAGE_LIMIT) {
            if page.is_empty() {
                continue;
            }
            let mut upsert = Vec::new();
            let mut remove = Vec::new();
            for (entry, _) in &page {
                match entry {
                    Entry::Remove(key, why) => remove.push(protocol::Removal { key: key.clone(), reason: Some((*why).into()) }),
                    Entry::Upsert(index) => upsert.push(protocol::CatalogItem {
                        key: self.rows[*index].0.clone(),
                        row: self.public_row(*index),
                    }),
                }
            }
            self.revision += 1;
            let body = Body::Delta(protocol::Delta { topic: topic::CATALOG.into(), upsert, remove, cursor: self.revision });
            if !self.out.offer(&body, None) {
                self.catalog_resync = true;
                return removed;
            }
            for (entry, _) in page {
                match entry {
                    Entry::Remove(key, _) => {
                        self.sent.remove(&key);
                    }
                    Entry::Upsert(index) => {
                        let (key, row) = &self.rows[index];
                        self.sent.insert(key.clone(), Sent::of(row, self.digests[index]));
                    }
                }
            }
        }
        removed
    }

    /// `catalog.meta`: at once when a lasting field changed, at most every
    /// 10 s when only metrics or presence did.
    fn send_meta(&mut self, force: bool) {
        let lasting = catalog::digest(&catalog::masked(&self.meta, &catalog::VOLATILE_META));
        let full = catalog::digest(&self.meta);
        let due = match self.meta_sent {
            None => true,
            Some((sent_lasting, sent_full, at)) => {
                sent_lasting != lasting || (sent_full != full && at.elapsed() >= META_INTERVAL)
            }
        };
        if !(force || due) {
            return;
        }
        let size = self.meta.to_string().len();
        if size > activity::PAYLOAD_LIMIT {
            // Never expected; a resync would only meet the same limit again.
            self.out.failure(
                "meta_too_large",
                &format!("catalog.meta exceeds the frame limit ({size} bytes); read it with hgs ls --json --local"),
                Some(topic::CATALOG_META),
                None,
            );
            self.meta_sent = Some((lasting, full, Instant::now()));
            return;
        }
        let body = Body::Snapshot(protocol::Snapshot {
            topic: topic::CATALOG_META.into(),
            key: None,
            items: None,
            value: Some(self.meta.clone()),
            page: 0,
            last: true,
            cursor: self.revision,
        });
        if self.out.offer(&body, Some(format!("snapshot|{}", topic::CATALOG_META))) {
            self.meta_sent = Some((lasting, full, Instant::now()));
        } else {
            self.catalog_resync = true;
        }
    }

    /// Activity subscriptions follow their catalog rows: a rename changes the
    /// name, a changed row refreshes the summary, a removed row ends them.
    fn follow_catalog(&mut self, removed: &BTreeMap<String, &'static str>) {
        let mut ended = Vec::new();
        for (position, sub) in self.subs.iter_mut().enumerate() {
            match self.slots.get(sub.key.as_str()) {
                Some(slot) => {
                    let index = slot.index;
                    let row = &self.rows[index].1;
                    sub.listed = true;
                    if let Some(name) = row["name"].as_str().filter(|name| *name != sub.name) {
                        sub.name = name.to_owned();
                        sub.dirty = true;
                        // A journal notification may have been consumed while
                        // the old label no longer resolved. Keep the cursor.
                        sub.more = !sub.native;
                    }
                    if sub.row != Some(self.digests[index]) {
                        sub.row = Some(self.digests[index]);
                        sub.dirty = true;
                    }
                    sub.busy = activity::busy(row);
                }
                None if sub.listed => ended.push((position, removed.get(&sub.key).copied().unwrap_or(reason::ENDED))),
                None => {}
            }
        }
        for (position, why) in ended.into_iter().rev() {
            let sub = self.subs.remove(position);
            self.out.error(
                "subscription_ended",
                &format!("{} left the catalog ({why})", sub.name),
                Some(topic::ACTIVITY),
                Some(&sub.key),
            );
        }
        // A subscription opened mid-rename has no initial window yet. Only
        // retry after a listing that could have observed the move.
        if self.full_emit_pending {
            for index in (0..self.subs.len()).rev() {
                let sub = &self.subs[index];
                let Some((after, resumed)) = sub.pending_start else { continue };
                if self.listed_at.is_some_and(|at| at < sub.refreshed) && !sub.dirty {
                    self.schedule(Instant::now(), "activity_binding");
                    continue;
                }
                if !self.start(index, after, resumed) {
                    self.subs.remove(index);
                }
            }
        }
        // Processes subscriptions follow their rows the same way; a changed
        // row reads the session again.
        if !self.processes.is_empty() {
            for (key, name) in self.processes.follow(|key| {
                let slot = self.slots.get(key)?;
                Some((self.rows[slot.index].1["name"].as_str().unwrap_or_default().to_owned(), self.digests[slot.index]))
            }, Instant::now()) {
                let why = removed.get(&key).copied().unwrap_or(reason::ENDED);
                self.out.error("subscription_ended", &format!("{name} left the catalog ({why})"), Some(topic::PROCESSES), Some(&key));
            }
        }
    }

    fn update_mode(&mut self, now: Instant) {
        let indexed = crate::state::listing_watch_enabled(&self.root);
        if indexed == self.indexed {
            return;
        }
        self.indexed = indexed;
        self.live_subset = None;
        self.source_revision = 0;
        self.revision_retry = None;
        self.applied_cut = None;
        self.point_clean = false;
        self.point_pending_since = None;
        self.scan = if indexed {
            stamps::global(&self.root, &self.config.dir)
        } else {
            stamps::Scan::default()
        };
        self.legacy_observed = false;
        self.identities.clear();
        self.schedule(now, "index_mode_changed");
    }

    fn indexed_changes(&mut self, journal: &Journal, names: &mut BTreeSet<String>) -> Option<&'static str> {
        let reader = match crate::state::ListingReader::open_certified(&self.root) {
            Ok(reader) => reader,
            Err(error) => {
                crate::state::repair_listing_watch(&self.root);
                return Some(if crate::state::listing_publication_pending(&error) {
                    "index_pending"
                } else {
                    "index_open_failed"
                });
            }
        };
        let mut whole = None;
        let mut cursor = None;
        let through = loop {
            match reader.revisions(self.source_revision, cursor.as_ref()) {
                Ok(page) if page.invalidations_fresh => {
                    for item in page.items {
                        if item.tombstone {
                            whole.get_or_insert("revision_tombstone");
                            continue;
                        }
                        if let Some(value) = item.value {
                            if value.get("damaged").is_some() {
                                whole.get_or_insert("revision_damage");
                            } else {
                                names.insert(crate::state::display_name(&value["record"]).to_owned());
                            }
                        } else {
                            whole.get_or_insert("revision_missing_value");
                        }
                    }
                    cursor = page.next;
                    if cursor.is_none() {
                        break page.through;
                    }
                }
                Ok(page) => {
                    crate::state::repair_listing_watch(&self.root);
                    return Some(if page.publication_current { "revision_stamp" } else { "revision_unready" });
                }
                Err(error) => {
                    if error.is::<crate::state::RevisionGap>() {
                        return Some("revision_gap");
                    }
                    crate::state::repair_listing_watch(&self.root);
                    return Some(if crate::state::listing_publication_pending(&error) {
                        "revision_pending"
                    } else {
                        "revision_read_failed"
                    });
                }
            }
        };
        // A hook can replace a binding between the revision page and the
        // journal lookup. Keep the entire revision interval until all names
        // resolve, including changes with no corresponding journal entry.
        if whole.is_some() {
            return whole;
        }
        if let Journal::Names(journals) = journal {
            for journal in journals {
                match reader.journal_identities(journal) {
                    Ok(found) => names.extend(found),
                    Err(error) if crate::state::listing_publication_pending(&error) => {
                        crate::state::repair_listing_watch(&self.root);
                        return Some("journal_pending");
                    }
                    Err(_) => return Some("journal_lookup_failed"),
                }
            }
        }
        self.commit_interval(through);
        None
    }

    fn commit_interval(&mut self, through: i64) {
        // A certified interval closes a previous empty-poll failure too.
        // Otherwise unrelated short publication races separated by many
        // successful journal refreshes can look like a single long outage.
        if self.point_clean && self.listing_due.is_none() {
            self.point_pending_since = None;
        }
        if through > self.source_revision {
            if let Some(counters) = &mut self.listing_counters {
                counters.revision_batches = counters.revision_batches.saturating_add(1);
            }
        }
        self.source_revision = through;
    }

    // ---- Pulse -------------------------------------------------------------

    fn apply_saved_change(&mut self, scan: &stamps::Scan, names: &mut BTreeSet<String>) -> anyhow::Result<Option<&'static str>> {
        use crate::state::WatchSavedChange;
        let applied = self.applied_cut.as_ref().expect("point changes need an applied cut");
        let (replacement, requests) = source::deferred::capture(|| applied.saved_change_since(&self.root, self.source_revision));
        let replacement = match replacement? {
            WatchSavedChange::Unchanged => return Ok(None),
            WatchSavedChange::Regular => return Ok(self.indexed_changes(&Journal::Unchanged, names)),
            WatchSavedChange::Rebuild => return Ok(Some("point_interval")),
            WatchSavedChange::Replace(replacement) => replacement,
        };
        let mut indices = BTreeSet::new();
        for change in &replacement.rows {
            let key = catalog::key(&change.row);
            let Some(slot) = self.slots.get(&key) else { return Ok(Some("point_slot")) };
            let old = &self.rows[slot.index].1;
            if !indices.insert(slot.index)
                || slot.saved_source.as_deref() != Some(&change.source)
                || !same_saved_row(old, &change.row)
            {
                return Ok(Some("point_slot"));
            }
        }
        #[cfg(test)]
        crate::state::pause_watch_paging("point-final", Some(replacement.cut.revision()))?;
        let journal_changed = self.journal.as_ref().map_or_else(
            || self.root.join("events.sqlite3").exists(),
            |db| source::data_version(db).ok() != self.data_version,
        );
        if self.structure.is_none() || source::structure_now().ok() != self.structure
            || stamps::global(&self.root, &self.config.dir).global != scan.global || journal_changed
        {
            return Ok(Some("point_inputs"));
        }
        replacement.verify(&self.root)?;
        let roster = Arc::get_mut(&mut self.rows).expect("catalog worker has finished");
        for change in replacement.rows {
            let index = self.slots[&catalog::key(&change.row)].index;
            let mut row = change.row;
            self.workspaces.plan.replace(index, &roster[index].1, &row, &requests);
            self.packed[index] = Packed::new(&mut row);
            self.digests[index] = self.packed[index].as_ref().map_or_else(|| catalog::row_digest(&row), |body| body.digest);
            roster[index].1 = row;
        }
        self.source_revision = replacement.cut.revision();
        self.applied_cut = Some(replacement.cut);
        if let Some(counters) = &mut self.listing_counters {
            counters.point_upserts = counters.point_upserts.saturating_add(indices.len() as u64);
        }
        self.changed_slots = Some(indices);
        self.pending = true;
        Ok(None)
    }

    // Let already listed, unambiguous saved sessions show their latest
    // witnessed prompt while a full reconciliation remains due. Never
    // change the order, identity, status, selection or the applied cut.
    #[cfg(target_os = "linux")]
    fn start_progress(&mut self) {
        let Some(applied) = self.applied_cut.clone() else { return };
        let root = self.root.clone();
        let after = self.progress_revision;
        let sender = self.git_results.clone();
        if std::thread::Builder::new().name("hgs-watch-progress".into()).spawn(move || {
            let progress = std::panic::catch_unwind(|| source::deferred::capture(|| applied.saved_progress(&root, after)).0)
                .ok().and_then(|result| result.ok()).flatten().map(Box::new);
            let _ = sender.send(Input::Progress(progress));
        }).is_ok() {
            self.catalog_job = Some(CatalogJob::Progress);
        }
    }

    #[cfg(target_os = "linux")]
    fn apply_progress(&mut self, progress: crate::state::SavedProgress) -> anyhow::Result<()> {
        if self.pending || self.catalog_resync || self.out.writer.backlog() > DEFER_BYTES {
            return Ok(());
        }
        let mut updates = Vec::new();
        for change in &progress.rows {
            let key = catalog::key(&change.row);
            let Some(slot) = self.slots.get(&key) else { continue };
            let Some(old) = &self.packed[slot.index] else { continue };
            if slot.saved_source.as_ref() != Some(&change.source) || !key.starts_with("run:") {
                continue;
            }
            let mut row = old.expand();
            if row["prompt"] == change.row["prompt"] { continue; }
            row["prompt"] = change.row["prompt"].clone();
            if row != change.row && catalog::row_digest(&row) != catalog::row_digest(&change.row) {
                continue;
            }
            if let Some(body) = Packed::new(&mut row) {
                updates.push((slot.index, body));
            }
        }
        if !updates.is_empty() {
            if self.structure.is_none() || source::structure_now().ok() != self.structure
                || stamps::global(&self.root, &self.config.dir).global != self.scan.global
                || self.journal.as_ref().map_or_else(|| self.root.join("events.sqlite3").exists(),
                    |db| source::data_version(db).ok() != self.data_version)
            {
                return Ok(());
            }
            progress.verify(&self.root)?;
            let mut changed = BTreeSet::new();
            for (index, body) in updates {
                self.digests[index] = body.digest;
                self.packed[index] = Some(body);
                changed.insert(index);
            }
            if let Some(counters) = &mut self.listing_counters {
                counters.saved_progress += changed.len() as u64;
            }
            self.changed_slots = Some(changed);
            self.pending = true;
            self.emit_catalog();
            // While a saved-only walk keeps being superseded, give active
            // writers two quiet pulses before retrying. No other request
            // can be deferred and the original five-second ceiling holds.
            if self.complete_live_subset().is_some_and(|live| live.is_empty()) {
                if let (Some(until), Some(due)) = (self.publication_retry_until, &mut self.listing_due) {
                    *due = (*due).max(until.min(Instant::now() + 2 * PULSE));
                }
            }
        }
        self.progress_revision = progress.through;
        Ok(())
    }

    // On hosts without a qualified index, observe bindings before the
    // initial list and again after it. Use the same single-flight slot as
    // listings and row refreshes. The controller remains free to answer.
    fn start_scan(&mut self) {
        self.catalog_job = Some(CatalogJob::Scan);
        let root = self.root.clone();
        let config = self.config.dir.clone();
        let before = std::mem::take(&mut self.scan);
        let identities = std::mem::take(&mut self.identities);
        let sender = self.git_results.clone();
        if let Err(error) = std::thread::Builder::new().name("hgs-watch-scan".into()).spawn(move || {
            let result = std::panic::catch_unwind(move || LegacyScan::read(&root, &config, before, identities))
                .unwrap_or_else(|_| Err(anyhow::anyhow!("Binding scan worker stopped")));
            let _ = sender.send(Input::Scanned(Box::new(result)));
        }) {
            self.finish_scan(Err(error.into()));
        }
    }

    fn finish_scan(&mut self, result: anyhow::Result<LegacyScan>) {
        self.catalog_job = None;
        let now = Instant::now();
        self.update_mode(now);
        if self.indexed { return; }
        let LegacyScan { scan, identities, mut whole, mut names } = match result {
            Ok(observed) => observed,
            Err(error) => {
                self.legacy_observed = false;
                self.refresh_due = None;
                self.out.failure("listing_failed", &error.to_string(), Some(topic::CATALOG), None);
                self.listing_due = Some(now + LISTING_GAP);
                return;
            }
        };
        self.scan = scan;
        self.identities = identities;
        if !self.legacy_observed {
            self.legacy_observed = true;
            self.list(now);
            return;
        }
        match self.poll_journal() {
            Journal::Unknown => { whole.get_or_insert("journal_unknown"); }
            Journal::Names(journals) => {
                for (name, journal) in self.identities.values().flatten() {
                    if journals.contains(journal) {
                        names.insert(name.clone());
                    }
                }
            }
            Journal::Unchanged => {}
        }
        self.pulse_git(now);
        self.finish_catalog_pulse(now, whole, names);
    }

    fn recheck_due(&self) -> Option<Instant> {
        if !self.catalog_idle() || self.listing_due.is_some() || self.refresh_due.is_some() {
            return None;
        }
        self.revision_retry.as_ref()?.recheck_due()
    }

    fn pulse_catalog(&mut self, now: Instant) {
        self.update_mode(now);
        if !self.indexed {
            // A due job wins even when a scan takes longer than one pulse.
            if self.listing_due.is_none_or(|at| at > now) && self.refresh_due.is_none_or(|at| at > now)
                && self.legacy_observed
            {
                self.start_scan();
            }
            return;
        }
        let previous = self.journal_max;
        let journal = self.poll_journal();
        if let Some(counters) = &mut self.listing_counters {
            if matches!(&journal, Journal::Names(names) if !names.is_empty()) {
                counters.last.observations = counters.last.observations.saturating_add(1);
                counters.last.journal_seq = self.journal_max;
                counters.last.seen_us = profile_micros();
                if let Some(focus) = &mut counters.focus {
                    focus.polled(previous, self.journal_max, counters.last.seen_us);
                }
            }
        }
        // Until the first successful listing there is no revision to
        // advance. An already scheduled walk includes all intervening writes.
        if !self.listed && self.listing_due.is_some() {
            return;
        }
        self.check_publication(now, journal);
    }

    fn check_publication(&mut self, now: Instant, journal: Journal) {
        #[cfg(target_os = "macos")]
        let previous = {
            if self.revision_retry.is_some() || !matches!(journal, Journal::Unchanged) {
                self.publication_activity = now;
            }
            self.idle_publication.take()
        };
        let new_activity = matches!(&journal, Journal::Names(names) if !names.is_empty());
        let first_overrun = self.revision_retry.as_ref().is_some_and(|retry| retry.first_live_probe(now));
        let (since, journal) = match self.revision_retry.take() {
            Some(retry) => {
                if let Some(counters) = &mut self.listing_counters {
                    counters.timing.publication_wait += now.saturating_duration_since(retry.last).as_micros();
                }
                (retry.since, retry.merge(journal))
            }
            None => (now, journal),
        };
        let scan = stamps::global(&self.root, &self.config.dir);
        let mut whole = if scan.global != self.scan.global {
            Some("global_inputs")
        } else if matches!(journal, Journal::Unknown) {
            Some("journal_unknown")
        } else {
            None
        };
        let mut names = BTreeSet::new();
        if whole.is_none() && matches!(journal, Journal::Unchanged)
            && self.point_clean && self.listing_due.is_none() && self.refresh_due.is_none()
            && !self.pending && !self.catalog_resync
        {
            #[cfg(target_os = "macos")]
            let observation = crate::state::IdlePublication::after_activity(&self.root, self.publication_activity, now);
            #[cfg(target_os = "macos")]
            if observation.as_ref().zip(previous.as_ref()).is_some_and(|(current, old)| current.quiet_since(old)) {
                // Preserve the original deadline. Terminal probes and the
                // periodic whole-catalog check still run on this pulse.
                self.idle_publication = previous;
                if let Some(counters) = &mut self.listing_counters {
                    counters.quiet_polls = counters.quiet_polls.saturating_add(1);
                }
                self.scan = scan;
                self.finish_catalog_pulse(now, None, names);
                return;
            }
            #[cfg(target_os = "macos")]
            let revision = self.source_revision;
            match self.apply_saved_change(&scan, &mut names) {
                Ok(cause) => {
                    #[cfg(target_os = "macos")]
                    if cause.is_none() && names.is_empty() && revision == self.source_revision && !self.pending {
                        self.idle_publication = observation;
                    } else {
                        self.publication_activity = now;
                    }
                    self.point_pending_since = (cause == Some("point_interval")).then_some(now);
                    whole = cause;
                }
                Err(error) if error.is::<crate::state::WatchIndexDisabled>()
                    || crate::state::WatchIndexDisabled::observed(&self.root) => {
                    self.update_mode(now);
                    return;
                }
                Err(error) if crate::state::listing_publication_pending(&error) => {
                    crate::state::repair_listing_watch(&self.root);
                    let started = *self.point_pending_since.get_or_insert(now);
                    if now.duration_since(started) >= Duration::from_secs(1) {
                        whole = Some("point_pending");
                    }
                    if let Some(counters) = &mut self.listing_counters {
                        counters.point_retries = counters.point_retries.saturating_add(1);
                    }
                }
                Err(_) => whole = Some("point_read_failed"),
            }
        } else if self.listing_due.is_none() || !matches!(journal, Journal::Unchanged) {
            // A pending walk already covers the complete interval. Keep
            // the revision cursor in place until it succeeds. Changed
            // journal names still need their own live row refresh.
            whole = whole.or_else(|| self.indexed_changes(&journal, &mut names));
        }
        self.scan = scan;
        // A retention gap still requires the whole listing. Until then the
        // missing interval cannot resolve even a new journal event. Derive
        // the verified live roster independently, leaving the cursor pinned.
        if whole == Some("revision_gap") && new_activity && self.applied_cut.is_some() {
            self.probe_small_live_subset(now);
        }
        if self.applied_cut.is_some() && whole.is_some_and(RevisionRetry::transient) {
            // After the grace period, use the same small set as an
            // in-flight walk. A journal name is never a row identity.
            // This does not certify the interval or cancel a required walk.
            if (first_overrun || new_activity && (self.listing_due.is_some() || now >= since + LIVE_PROBE_DELAY))
                && matches!(&journal, Journal::Names(names) if !names.is_empty())
            {
                self.probe_small_live_subset(now);
            }
            // While the index itself is behind, a walk can wait on that
            // same admission and then block the live worker for seconds.
            // A current page with unmatched stamps gets no extra time.
            let live_budget = if !matches!(whole, Some("revision_stamp" | "journal_pending")) && self.can_defer_publication() {
                // A burst of serialized hooks can span several publications
                // on Mac. A short failed admission is a poor estimate of the
                // next full walk. Keep the original probe deadline fixed.
                if cfg!(target_os = "macos") { PROBE } else { self.listing_pace.cost }
            } else {
                Duration::ZERO
            };
            if let Some(retry) = RevisionRetry::keep(since, now, journal, live_budget)
                .filter(|_| self.listing_due.is_none())
            {
                // No cursor has advanced. Discard partial pages, retry the same
                // interval, and still run the independent 5 s terminal check.
                self.revision_retry = Some(retry);
                names.clear();
                whole = None;
                if let Some(counters) = &mut self.listing_counters {
                    counters.revision_retries = counters.revision_retries.saturating_add(1);
                }
            }
        }
        self.finish_catalog_pulse(now, whole, names);
        if new_activity {
            self.defer_live_retry(now);
        }
    }

    fn defer_live_retry(&mut self, now: Instant) {
        if self.can_defer_publication() && self.snapshot_sent && !self.catalog_resync {
            if let (Some(until), Some(due)) = (self.publication_retry_until, &mut self.listing_due) {
                // Leave up to three quiet pulses for the index to catch up.
                // Never shorten cost pacing or move the five-second ceiling.
                *due = (*due).max(until.min(now + 3 * PULSE));
            }
        }
    }

    fn complete_live_subset(&self) -> Option<&[usize]> {
        self.live_subset.as_ref()?.complete()
    }

    // macOS can keep sampling a small live roster while its file events
    // drain. The independent saved probe still runs and can demand a walk.
    // This never authorizes a saved point update or advances the cursor.
    fn can_defer_publication(&self) -> bool {
        let covered = self.complete_live_subset().is_some()
            || cfg!(target_os = "macos") && matches!(self.live_subset, Some(catalog::LiveSubset::Checked(..)));
        covered && self.sample_targets().is_some()
    }

    fn probe_small_live_subset(&mut self, now: Instant) {
        let Some(live) = self.sample_targets() else { return };
        if self.refresh_due.is_some()
            || self.stale_native || self.probe_due.is_some() || !self.stale.is_empty()
            || !self.snapshot_sent || self.catalog_resync || self.pending || self.out.writer.backlog() > DEFER_BYTES
        {
            return;
        }
        let names = live.iter().filter_map(|&i| self.rows[i].1["name"].as_str().map(str::to_owned))
            .collect::<BTreeSet<_>>();
        if names.len() == live.len() && small_live_batch(&names, &self.by_name, &self.rows) {
            self.stale = names;
            self.schedule_refresh(now, PULSE);
        }
    }

    fn finish_catalog_pulse(&mut self, now: Instant, whole: Option<&'static str>, names: BTreeSet<String>) {
        if let Some(cause) = whole {
            self.schedule(now + DEBOUNCE, cause);
        } else if !names.is_empty() {
            self.stale.extend(names);
            // A pulse already coalesced these events. Only accelerate a
            // bounded set of unambiguous live rows, never a scan or probe.
            if self.refresh_due.is_none() && (self.listing_due.is_none() || self.publication_retry_until.is_some())
                && !self.stale_native && self.probe_due.is_none()
                && (self.stale.len() == 1 || self.indexed && self.live_subset.is_some())
                && small_live_batch(&self.stale, &self.by_name, &self.rows)
            {
                self.schedule_refresh(now, PULSE);
                self.recovery.requested = self.recovery.after.is_some();
            } else {
                self.schedule_refresh(now + DEBOUNCE, LISTING_GAP);
            }
        }
        if self.probed_at.is_none_or(|at| now >= at + PROBE) {
            self.probe(now);
        }
        // Certified saved bindings have no live chooser or terminal. Keep
        // probing the terminal structure every five seconds in both modes.
        let covered = matches!(self.live_subset, Some(catalog::LiveSubset::Complete(_) | catalog::LiveSubset::Checked(..)));
        let interval = if covered && self.indexed { Duration::from_secs(300) } else { FULL };
        if !self.full_emit_pending && self.full_observed_at.or(self.listed_at).is_none_or(|at| now >= at + interval) {
            self.schedule(now, "safety_interval");
        }
        // Individually verified prompts can also bridge the first wait
        // for a point publication or its replacement walk. Only a failed
        // publication retry may move the deadline in apply_progress.
        #[cfg(target_os = "linux")]
        if (self.point_pending_since.is_some() || self.publication_retry_until.is_some())
            && self.listing_due.is_none_or(|due| due > now) && self.refresh_due.is_none()
            && self.snapshot_sent && !self.pending && !self.catalog_resync
            && self.out.writer.backlog() <= DEFER_BYTES
        {
            self.start_progress();
        }
    }

    fn pulse(&mut self, now: Instant) {
        self.sample_metrics(now);
        // Leave the journal and directory cursors untouched while a worker
        // is reading. The next pulse coalesces all intervening changes.
        if self.catalog_idle() {
            self.pulse_catalog(now);
        } else if self.catalog_job == Some(CatalogJob::List) {
            self.sample_walk_rows(now);
        }
        self.activity(now);
        self.pulse_git(now);
        if !self.processes.is_empty() {
            let jobs = self.processes.pulse(now);
            self.run_processes(jobs);
        }
        if !self.tasks.is_empty() {
            let jobs = self.tasks.pulse(now, stamps::files);
            self.run_tasks(jobs);
        }
        if let Some(job) = self.organization.pulse(now, stamps::files) {
            self.run_organization(job);
        }
        if let Some(job) = self.drive_folders.pulse(now, stamps::files) {
            self.run_drive_folders(job);
        }
    }

    fn open_journal(&mut self) {
        if self.journal.is_some() {
            return;
        }
        self.journal = source::journal();
        if let Some(db) = &self.journal {
            self.data_version = source::data_version(db).ok();
            self.journal_max = source::bounds(db).map_or(0, |(_, max)| max);
            // The initial cursor already includes rows committed before this
            // open. A catalog published without this reader can have missed
            // those replies, even if data_version never changes again.
            if self.listed || self.catalog_job.is_some() {
                self.schedule(Instant::now(), "journal_reopened");
            }
            // A newly available or reopened journal may already contain a
            // file-changing call missed while it was unavailable. Recheck
            // only the existing Git subscriptions, without replaying history.
            if !self.git.is_empty() {
                self.writers = Writers::All;
            }
            // Rows written before this connection opened: read after each cursor.
            for sub in self.subs.iter_mut().filter(|sub| !sub.native) {
                sub.more = true;
            }
        }
    }

    /// The journal names with new rows. Subscriptions with new rows read them.
    fn poll_journal(&mut self) -> Journal {
        self.open_journal();
        let Some(db) = &self.journal else { return Journal::Unchanged };
        let version = match source::data_version(db) {
            Ok(version) => version,
            Err(_) => {
                self.journal = None;
                return Journal::Unchanged;
            }
        };
        if Some(version) == self.data_version {
            return Journal::Unchanged;
        }
        let Ok((_, max)) = source::bounds(db) else { return Journal::Unknown };
        // A busy bounds read must retry this version on the next pulse.
        self.data_version = Some(version);
        if max < self.journal_max {
            // A replaced journal: every cursor is meaningless now.
            for sub in self.subs.iter_mut().filter(|sub| !sub.native) {
                sub.resync = Some(reason::RESET);
            }
            self.journal_max = max;
            return Journal::Unknown;
        }
        if max == self.journal_max {
            return Journal::Unchanged;
        }
        const SCAN: usize = 10_000;
        let names: Option<BTreeSet<String>> = if max - self.journal_max > SCAN as i64 {
            None
        } else {
            source::changed_names(db, self.journal_max, SCAN).ok().map(|names| names.into_iter().collect())
        };
        if !self.git.is_empty() {
            self.writers = match names.is_some().then(|| source::writing_names(db, self.journal_max, SCAN)) {
                Some(Ok(writers)) if writers.is_empty() => Writers::None,
                Some(Ok(writers)) => Writers::Names(writers),
                _ => Writers::All,
            };
        }
        for sub in self.subs.iter_mut().filter(|sub| !sub.native) {
            let touched = match (&names, &sub.journal) {
                (Some(names), Some(journal)) => names.contains(journal),
                _ => true,
            };
            if touched {
                sub.more = true;
            }
        }
        self.journal_max = max;
        names.map_or(Journal::Unknown, Journal::Names)
    }

    fn activity(&mut self, now: Instant) {
        let mut available = !self.subs.iter().any(|s| s.backfill.as_ref().is_some_and(activity::Backfill::running));
        // Start after the last admitted worker so long-running subscriptions
        // cannot starve the rest. Journal reads continue even at capacity.
        let start = self.inspect_cursor;
        for offset in 0..self.subs.len() {
            let index = (start + offset) % self.subs.len();
            if self.subs[index].pending_start.is_some() {
                continue;
            }
            activity::Backfill::poll(&mut self.subs[index], &mut available);
            if self.subs[index].resync.is_some() {
                continue;
            }
            if self.subs[index].more {
                self.read_events(index);
            }
            self.read_transcript(index, now);
            if self.subs[index].resync.is_some() {
                continue;
            }
            let sub = &self.subs[index];
            // One refresh per subscription at a time. A change seen
            // meanwhile keeps `dirty`, so one more follows the result.
            if sub.inspecting.is_some() {
                continue;
            }
            let interval = if sub.native {
                NATIVE_REFRESH
            } else if sub.busy {
                BUSY_REFRESH
            } else {
                IDLE_REFRESH
            };
            let since = now.saturating_duration_since(sub.refreshed);
            if (sub.dirty && since >= STATE_GAP) || since >= interval {
                self.refresh(index);
            }
        }
    }

    /// Journal rows after the subscription's cursor, as `inspect` shapes them.
    fn read_events(&mut self, index: usize) {
        let Some(db) = &self.journal else { return };
        let sub = &mut self.subs[index];
        sub.more = false;
        let timeline = match source::timeline(&sub.name) {
            Ok(Some(timeline)) => timeline,
            Ok(None) => return,
            Err(error) => {
                self.out.failure("inspect_failed", &error, Some(topic::ACTIVITY), Some(&sub.key));
                return;
            }
        };
        if sub.run_id.as_deref().is_some_and(|run| run != timeline.run_id()) {
            // The name now holds another run; the catalog removes or renames ours.
            sub.dirty = true;
            return;
        }
        sub.journal = Some(timeline.journal().to_owned());
        follow_conversation(sub, &timeline);
        let events = match timeline.events(db, sub.cursor, protocol::ACTIVITY_READ, false) {
            Ok(events) => events,
            Err(error) => {
                self.out.failure("journal_failed", &error, Some(topic::ACTIVITY), Some(&sub.key));
                return;
            }
        };
        sub.more = events.len() == protocol::ACTIVITY_READ;
        if events.is_empty() {
            return;
        }
        sub.dirty = true;
        for page in activity::event_pages(events, activity::PAYLOAD_LIMIT) {
            let cursor = page.last().and_then(|event| event["seq"].as_i64()).unwrap_or(sub.cursor);
            let body = Body::Events(protocol::Events {
                topic: topic::ACTIVITY.into(),
                key: sub.key.clone(),
                events: page,
                cursor,
            });
            if !self.out.offer(&body, None) {
                sub.resync = Some(reason::OVERFLOW);
                sub.more = false;
                return;
            }
            sub.cursor = cursor;
        }
    }

    /// Messages between tools from the followed Codex or Claude transcript,
    /// each as an `event` frame; a later revision of a queued one replaces it.
    fn read_transcript(&mut self, index: usize, now: Instant) {
        let sub = &mut self.subs[index];
        if sub.native {
            return;
        }
        let Some(tail) = sub.transcript.as_mut() else {
            if now < sub.transcript_at {
                return;
            }
            sub.transcript_at = now + TRANSCRIPT_RETRY;
            let Ok(Some(timeline)) = source::timeline(&sub.name) else { return };
            if sub.run_id.as_deref().is_none_or(|run| run == timeline.run_id()) {
                sub.transcript = timeline.transcript();
                // Followed from its end: the next summary carries what came before.
                sub.dirty |= sub.transcript.is_some();
            }
            return;
        };
        let messages = match tail.read() {
            source::TailRead::Messages(messages) => messages,
            source::TailRead::Ended => {
                sub.transcript = None;
                sub.transcript_at = now;
                return;
            }
        };
        for message in messages {
            if !self.out.offer_provider_message(sub, message) {
                sub.resync = Some(reason::OVERFLOW);
                return;
            }
        }
    }

    /// Re-inspects one session on a thread: an inspection takes seconds for a
    /// large transcript, and on the loop every control, pulse and frame of
    /// the stream waited for it. The result arrives as [`Input::Inspected`].
    fn refresh(&mut self, index: usize) {
        if self.outstanding.len() >= MAX_INSPECTIONS || self.subs[index].inspecting.is_some() {
            return;
        }
        self.inspect_cursor = index + 1;
        let after = if self.subs[index].native { 0 } else { self.journal_max.max(self.subs[index].cursor) };
        self.inspect_tokens += 1;
        let token = self.inspect_tokens;
        self.outstanding.insert(token);
        let sub = &mut self.subs[index];
        sub.refreshed = Instant::now();
        sub.dirty = false;
        sub.inspecting = Some(token);
        let (key, name, native) = (sub.key.clone(), sub.name.clone(), sub.native);
        let inspect = self.inspect;
        let results = self.git_results.clone();
        let (thread_key, thread_name) = (key.clone(), name.clone());
        let spawned = std::thread::Builder::new().name("hgs-watch-inspect".into()).spawn(move || {
            let result = inspect(&thread_name, after, native);
            let _ = results.send(Input::Inspected(InspectDone { key: thread_key, token, name: thread_name, result }));
        });
        if let Err(error) = spawned {
            self.inspected(InspectDone { key, token, name, result: Err(format!("cannot start the inspection: {error}")) });
        }
    }

    /// Applies a refresh: sends `state` when the summary changed, and for
    /// DeepSeek and OpenCode a replacement of their event window. A result
    /// whose subscription ended, was replaced or restarted, or was renamed
    /// meanwhile is dropped; a renamed one is read again.
    fn inspected(&mut self, done: InspectDone) {
        if !self.outstanding.remove(&done.token) {
            return;
        }
        let Some(sub) = self.subs.iter_mut().find(|sub| sub.key == done.key && sub.inspecting == Some(done.token)) else {
            return;
        };
        sub.inspecting = None;
        if sub.name != done.name {
            sub.dirty = true;
            return;
        }
        let (inspection, timeline) = match done.result {
            Ok(read) => read,
            Err(error) => {
                self.out.failure("inspect_failed", &error, Some(topic::ACTIVITY), Some(&sub.key));
                return;
            }
        };
        // The binding moves before the catalog worker finishes. An untracked
        // result for the old label is never a state of the pinned run.
        if sub.run_id.as_deref().is_some_and(|wanted| inspection["run_id"].as_str() != Some(wanted)) {
            return;
        }
        if !sub.native {
            if let Some(timeline) = timeline {
                // Inspect and timeline are separate reads. A name can be
                // reassigned between them while the worker is off the loop.
                if sub.run_id.as_deref().is_some_and(|run| run != timeline.run_id()) {
                    sub.dirty = true;
                    return;
                }
                sub.journal = Some(timeline.journal().to_owned());
                follow_conversation(sub, &timeline);
            }
        } else {
            let events = inspection["events"].as_array().cloned().unwrap_or_default();
            let digest = catalog::digest(&Value::Array(events.clone()));
            if sub.events != Some(digest) && send_window(&self.out, sub, events, 0) {
                sub.events = Some(digest);
            }
        }
        send_state(&self.out, sub, &inspection);
    }

    /// Topics the client fell behind on: `gap`, then a tail snapshot.
    fn resync_activity(&mut self) {
        for index in 0..self.subs.len() {
            let Some(why) = self.subs[index].resync else { continue };
            if self.out.writer.backlog() > DEFER_BYTES {
                return;
            }
            self.out.put(&Body::Gap(protocol::Gap {
                topic: topic::ACTIVITY.into(),
                key: Some(self.subs[index].key.clone()),
                reason: why.into(),
            }));
            self.subs[index].resync = None;
            self.subs[index].state = None;
            self.subs[index].events = None;
            self.start(index, 0, true);
        }
    }

    // ---- Git ---------------------------------------------------------------

    fn subscribe_git(&mut self, path: Option<&str>) {
        let Some(path) = path else {
            self.out.error("bad_request", "a git subscription names its folder as path", Some(topic::GIT), None);
            return;
        };
        match self.git.subscribe(path, Instant::now()) {
            Ok(job) => self.run_git(job),
            Err(git::Refusal::BadRequest(message)) => self.out.error("bad_request", message, Some(topic::GIT), Some(path)),
            Err(git::Refusal::TooMany) => self.out.error(
                "too_many_subscriptions",
                &format!("a stream follows at most {} git folders", protocol::GIT_SUBSCRIPTIONS),
                Some(topic::GIT),
                Some(path),
            ),
        }
    }

    /// Hands checks to the git workers, started with the first one.
    fn run_git(&mut self, jobs: impl IntoIterator<Item = git::Job>) {
        for job in jobs {
            let pool = self.git_pool.get_or_insert_with(|| {
                let results = self.git_results.clone();
                git::Pool::spawn(git::WORKERS, Some(source::state_root().join("watch-git")), move |done| {
                    let _ = results.send(Input::Git(done));
                })
            });
            pool.run(job);
        }
    }

    /// Sessions that finished a file-changing tool, then stat changes and
    /// checks whose time came.
    fn pulse_git(&mut self, now: Instant) {
        match std::mem::take(&mut self.writers) {
            Writers::None => {}
            Writers::All => self.git.touch_all(now),
            Writers::Names(journals) => {
                let mut names = BTreeMap::new();
                let mut all = false;
                if self.indexed {
                    match crate::state::ListingReader::open_certified(&self.root) {
                        Ok(reader) => {
                            for (journal, at) in &journals {
                                match reader.journal_identities(journal) {
                                    Ok(found) => {
                                        for name in found {
                                            names.insert(name, *at);
                                        }
                                    }
                                    Err(_) => {
                                        all = true;
                                        break;
                                    }
                                }
                            }
                        }
                        Err(_) => all = true,
                    }
                } else {
                    let journals: BTreeMap<&str, Option<f64>> = journals.iter().map(|(journal, at)| (journal.as_str(), *at)).collect();
                    names = self
                        .identities
                        .values()
                        .flatten()
                        .filter_map(|(name, journal)| Some((name.clone(), *journals.get(journal.as_str())?)))
                        .collect();
                }
                if all {
                    self.git.touch_all(now);
                } else {
                    for (name, at) in &names {
                        let Some(indices) = self.by_name.get(name) else { continue };
                        for &index in indices {
                            let row = &self.rows[index].1;
                            let dirs: Vec<PathBuf> = ["cwd", "cwd_canonical", "git_root"]
                                .iter()
                                .filter_map(|field| row[*field].as_str().filter(|dir| !dir.is_empty()))
                                .map(PathBuf::from)
                                .collect();
                            self.git.touch(&dirs, *at, now);
                        }
                    }
                }
            }
        }
        if self.git.is_empty() {
            return;
        }
        let jobs = self.git.pulse(now, stamps::files);
        self.run_git(jobs);
    }

    fn git_done(&mut self, done: git::Done) {
        let key = done.path.clone();
        if let Some(error) = self.git.done(done, Instant::now()) {
            self.out.failure("git_status_failed", &error, Some(topic::GIT), Some(&key));
        }
    }

    /// Sends changed git states unless the client is behind; they wait and
    /// the latest of each folder goes out once it catches up.
    fn flush_git(&mut self) {
        if !self.git.pending() || self.out.writer.backlog() > DEFER_BYTES {
            return;
        }
        let out = &mut self.out;
        self.git.flush(|key, value, rev| {
            let body = Body::State(protocol::State { topic: topic::GIT.into(), key: key.into(), value: value.clone(), rev });
            match Out::encode(&body) {
                Some(body) => out.writer.offer(Item { coalesce: Some(format!("state|{}|{key}", topic::GIT)), body }),
                None => {
                    // Never expected: a git-status object is a few hundred bytes.
                    out.failure("state_too_large", "git status exceeds the frame limit; read it with hgs git-status", Some(topic::GIT), Some(key));
                    true
                }
            }
        });
    }

    // ---- Processes ---------------------------------------------------------

    fn subscribe_processes(&mut self, session: Option<protocol::SessionRef>, interval_ms: Option<u64>, refresh: bool) {
        let Some(session) = session
            .filter(|session| !session.name.is_empty() && session.name.len() <= 1024 && !session.name.chars().any(char::is_control))
        else {
            self.out.error("bad_request", "a processes subscription names its session", Some(topic::PROCESSES), None);
            return;
        };
        let key = session.key();
        if !self.processes.contains(&key) && self.processes.len() >= protocol::PROCESSES_SUBSCRIPTIONS {
            self.out.error(
                "too_many_subscriptions",
                &format!("a stream follows the processes of at most {} sessions", protocol::PROCESSES_SUBSCRIPTIONS),
                Some(topic::PROCESSES),
                Some(&key),
            );
            return;
        }
        // Additive options change scheduling without dropping the inventory
        // or cancelling its read. An older client's plain resubscribe still
        // replaces the subscription and sends its first state as before.
        let now = Instant::now();
        if (interval_ms.is_some() || refresh) && self.processes.configure(&key, interval_ms, refresh, now) {
            return;
        }
        // A renamed session keeps its run key; follow its current name.
        let row = self.slots.get(&key).map(|slot| slot.index);
        let name = row.and_then(|index| self.rows[index].1["name"].as_str()).unwrap_or(&session.name).to_owned();
        let digest = row.map(|index| self.digests[index]);
        let job = initial_process_subscription(&mut self.processes, &key, &name,
            session.run_id.filter(|run| !run.is_empty()), digest, interval_ms, now);
        self.run_processes([job]);
    }

    /// Hands reads to the processes workers, started with the first one.
    fn run_processes(&mut self, jobs: impl IntoIterator<Item = processes::Job>) {
        for job in jobs {
            let pool = self.processes_pool.get_or_insert_with(|| {
                let results = self.git_results.clone();
                processes::Pool::spawn(processes::WORKERS, move |done| {
                    let _ = results.send(Input::Processes(done));
                })
            });
            match pool.run(job) {
                Ok(()) => {}
                Err(mpsc::TrySendError::Full(job)) => self.processes.defer(job, Instant::now()),
                Err(mpsc::TrySendError::Disconnected(job)) => {
                    self.processes_done(processes::Done { token: job.token, key: job.key, value: Some(Err("Process inventory worker is unavailable".into())) });
                }
            }
        }
    }

    fn processes_done(&mut self, done: processes::Done) {
        let key = done.key.clone();
        if let processes::Outcome::Failed(error) = self.processes.done(done) {
            self.out.failure("inspect_failed", &error, Some(topic::PROCESSES), Some(&key));
        }
    }

    /// Sends changed inventories unless the client is behind; they wait and
    /// the latest of each session goes out once it catches up.
    fn flush_processes(&mut self) {
        if !self.processes.pending() || self.out.writer.backlog() > DEFER_BYTES {
            return;
        }
        let out = &mut self.out;
        self.processes.flush(|key, value, rev| {
            let mut value = value.clone();
            activity::shrink_state(&mut value, activity::PAYLOAD_LIMIT);
            let body = Body::State(protocol::State { topic: topic::PROCESSES.into(), key: key.into(), value, rev });
            match Out::encode(&body) {
                Some(body) => out.writer.offer(Item { coalesce: Some(format!("state|{}|{key}", topic::PROCESSES)), body }),
                None => true,
            }
        });
    }

    // ---- Tasks -------------------------------------------------------------

    fn subscribe_tasks(&mut self, project: Option<&str>, window: Option<u32>) {
        let Some(project) = project.filter(|project| {
            !project.is_empty() && project.len() <= tasks::PROJECT_BYTES && !project.chars().any(char::is_control)
        }) else {
            self.out.error("bad_request", "a tasks subscription names its project ID", Some(topic::TASKS), None);
            return;
        };
        if window.is_some_and(|rows| rows == 0 || rows as usize > protocol::TASKS_WINDOW) {
            self.out.error(
                "bad_request",
                &format!("a tasks window is between 1 and {} rows of each stage", protocol::TASKS_WINDOW),
                Some(topic::TASKS),
                Some(project),
            );
            return;
        }
        if !self.tasks.contains(project) && self.tasks.len() >= protocol::TASKS_SUBSCRIPTIONS {
            self.out.error(
                "too_many_subscriptions",
                &format!("a stream follows the tasks of at most {} projects", protocol::TASKS_SUBSCRIPTIONS),
                Some(topic::TASKS),
                Some(project),
            );
            return;
        }
        let job = self.tasks.subscribe(project, window, Instant::now());
        self.run_tasks([job]);
    }

    /// Hands reads to the task list worker, started with the first one.
    fn run_tasks(&mut self, jobs: impl IntoIterator<Item = tasks::Job>) {
        for job in jobs {
            let pool = self.tasks_pool.get_or_insert_with(|| {
                let results = self.git_results.clone();
                tasks::Pool::spawn(tasks::WORKERS, move |done| {
                    let _ = results.send(Input::Tasks(done));
                })
            });
            match pool.run(job) {
                Ok(()) => {}
                Err(mpsc::TrySendError::Full(job)) => self.tasks.defer(job, Instant::now()),
                Err(mpsc::TrySendError::Disconnected(job)) => {
                    let tasks::Job { token, key, .. } = job;
                    self.tasks_done(tasks::Done { token, key, value: Some(Err("Task list worker is unavailable".into())) });
                }
            }
        }
    }

    fn tasks_done(&mut self, done: tasks::Done) {
        let key = done.key.clone();
        let config = self.config;
        let store = |id: &str| {
            let dir = crate::tasks::store_dir(config, id);
            vec![dir.join("tasks"), dir]
        };
        if let Some(error) = self.tasks.done(done, store) {
            self.out.failure("tasks_failed", &error, Some(topic::TASKS), Some(&key));
        }
    }

    /// Sends changed task lists as paged snapshots unless the client is
    /// behind; the latest of each project goes out once it catches up.
    fn flush_tasks(&mut self) {
        if !self.tasks.pending() || self.out.writer.backlog() > DEFER_BYTES {
            return;
        }
        let out = &mut self.out;
        self.tasks.flush(|key, listing, digest| {
            let items = listing["tasks"].as_array().cloned().unwrap_or_default();
            let mut pages = activity::event_pages(items, PAGE_LIMIT);
            if pages.is_empty() {
                pages.push(Vec::new());
            }
            let count = pages.len();
            for (page, items) in pages.into_iter().enumerate() {
                let last = page + 1 == count;
                let body = Body::Snapshot(protocol::Snapshot {
                    topic: topic::TASKS.into(),
                    key: Some(key.into()),
                    items: Some(items),
                    value: last.then(|| tasks::summary(listing, digest)),
                    page: page as u32,
                    last,
                    cursor: 0,
                });
                if !out.put(&body) {
                    return false;
                }
            }
            true
        });
    }

    // ---- Organization ------------------------------------------------------

    fn subscribe_organization(&mut self) {
        let files = crate::swarm::organization_files(self.config);
        let stamp = stamps::files(&files);
        let job = self.organization.subscribe(files, stamp, Instant::now());
        self.run_organization(job);
    }

    /// Hands a read to the organization worker, started with the first one.
    fn run_organization(&mut self, job: organization::Job) {
        let pool = self.organization_pool.get_or_insert_with(|| {
            let results = self.git_results.clone();
            organization::Pool::spawn(move |done| {
                let _ = results.send(Input::Organization(done));
            })
        });
        match pool.run(job) {
            Ok(()) => {}
            Err(mpsc::TrySendError::Full(job)) => self.organization.defer(job, Instant::now()),
            Err(mpsc::TrySendError::Disconnected(job)) => {
                self.organization_done(organization::Done { token: job.token, value: Some(Err("Organization worker is unavailable".into())) });
            }
        }
    }

    fn organization_done(&mut self, done: organization::Done) {
        if let Some(error) = self.organization.done(done) {
            self.out.failure("organization_failed", &error, Some(topic::ORGANIZATION), None);
        }
    }

    /// Sends the organization's changed rows unless the client is behind:
    /// the first rows as a paged snapshot, later ones as one delta.
    fn flush_organization(&mut self) {
        if self.out.writer.backlog() > DEFER_BYTES {
            return;
        }
        let Some(plan) = self.organization.plan(PAGE_LIMIT) else { return };
        let cursor = self.organization.next_rev();
        let item = |(key, row): (String, Value)| json!({"key": key, "row": row});
        let delivered = match plan {
            organization::Plan::Snapshot(pages) => {
                let count = pages.len();
                pages.into_iter().enumerate().all(|(page, rows)| {
                    self.out.put(&Body::Snapshot(protocol::Snapshot {
                        topic: topic::ORGANIZATION.into(),
                        key: None,
                        items: Some(rows.into_iter().map(item).collect()),
                        value: None,
                        page: page as u32,
                        last: page + 1 == count,
                        cursor,
                    }))
                })
            }
            organization::Plan::Delta { upsert, remove } => self.out.put(&Body::Delta(protocol::Delta {
                topic: topic::ORGANIZATION.into(),
                upsert: upsert.into_iter().map(|(key, row)| protocol::CatalogItem { key, row }).collect(),
                remove: remove.into_iter().map(|key| protocol::Removal { key, reason: None }).collect(),
                cursor,
            })),
        };
        if delivered {
            self.organization.sent();
        } else {
            self.organization.resend();
        }
    }

    fn subscribe_drive_folders(&mut self) {
        let files = crate::swarm::drive_folders::watch_files(self.config);
        let stamp = stamps::files(&files);
        let job = self.drive_folders.subscribe(files, stamp, Instant::now());
        self.run_drive_folders(job);
    }

    fn run_drive_folders(&mut self, job: organization::Job) {
        let pool = self.drive_folders_pool.get_or_insert_with(|| {
            let results = self.git_results.clone();
            organization::Pool::spawn_drive(move |done| {
                let _ = results.send(Input::DriveFolders(done));
            })
        });
        match pool.run(job) {
            Ok(()) => {}
            Err(mpsc::TrySendError::Full(job)) => self.drive_folders.defer(job, Instant::now()),
            Err(mpsc::TrySendError::Disconnected(job)) => {
                self.drive_folders_done(organization::Done { token: job.token, value: Some(Err("Drive-folder worker is unavailable".into())) });
            }
        }
    }

    fn drive_folders_done(&mut self, done: organization::Done) {
        if let Some(error) = self.drive_folders.done(done) {
            self.out.failure("drive_folders_failed", &error, Some(topic::DRIVE_FOLDERS), None);
        }
    }

    fn flush_drive_folders(&mut self) {
        if self.out.writer.backlog() > DEFER_BYTES {
            return;
        }
        let Some(plan) = self.drive_folders.plan(PAGE_LIMIT) else { return };
        let cursor = self.drive_folders.next_rev();
        let item = |(key, row): (String, Value)| json!({"key": key, "row": row});
        let delivered = match plan {
            organization::Plan::Snapshot(pages) => {
                let count = pages.len();
                pages.into_iter().enumerate().all(|(page, rows)| {
                    self.out.put(&Body::Snapshot(protocol::Snapshot {
                        topic: topic::DRIVE_FOLDERS.into(),
                        key: None,
                        items: Some(rows.into_iter().map(item).collect()),
                        value: None,
                        page: page as u32,
                        last: page + 1 == count,
                        cursor,
                    }))
                })
            }
            organization::Plan::Delta { upsert, remove } => self.out.put(&Body::Delta(protocol::Delta {
                topic: topic::DRIVE_FOLDERS.into(),
                upsert: upsert.into_iter().map(|(key, row)| protocol::CatalogItem { key, row }).collect(),
                remove: remove.into_iter().map(|key| protocol::Removal { key, reason: None }).collect(),
                cursor,
            })),
        };
        if delivered {
            self.drive_folders.sent();
        } else {
            self.drive_folders.resend();
        }
    }

    // ---- Control -----------------------------------------------------------

    fn control(&mut self, text: &str) {
        if text.trim().is_empty() {
            return;
        }
        let operation = match protocol::decode_control(text) {
            Ok(operation) => operation,
            Err(error) => {
                self.out.error("bad_request", &format!("invalid control operation: {error}"), None, None);
                return;
            }
        };
        match operation {
            Control::Ping(ping) => {
                if let Some(counters) = &self.listing_counters {
                    let cut = self.applied_cut.as_ref().map(crate::state::WatchCut::profile);
                    eprintln!("ZERUS_WATCH_COUNTERS={}", json!({"indexed": self.indexed, "counts": counters, "cut": cut,
                        "timing_us": counters.timing, "last_refresh": counters.last, "walk": counters.walk,
                        "focus": counters.focus}));
                }
                self.out.put(&Body::Pong(protocol::Pong { id: ping.id }));
            }
            Control::Subscribe(subscription) => self.subscribe(subscription),
            Control::Unsubscribe(subscription) => {
                if subscription.topic == topic::CATALOG_LZ4 {
                    self.out.writer.compact_catalog(false);
                } else if subscription.topic == topic::CATALOG_PREVIEW {
                    self.startup.subscribe(false);
                } else if subscription.topic == topic::CATALOG_META
                    && subscription.interval_ms == Some(protocol::DASHBOARD_INTERVAL_MS)
                {
                    self.dashboard.release();
                } else if subscription.topic == topic::GIT {
                    if let Some(path) = &subscription.path {
                        self.git.unsubscribe(path);
                    }
                } else if subscription.topic == topic::TASKS {
                    if let Some(project) = &subscription.project {
                        self.tasks.unsubscribe(project);
                    }
                } else if subscription.topic == topic::ORGANIZATION {
                    self.organization.unsubscribe();
                } else if subscription.topic == topic::DRIVE_FOLDERS {
                    self.drive_folders.unsubscribe();
                } else if let Some(session) = subscription.session.as_ref().filter(|_| subscription.topic == topic::PROCESSES) {
                    self.processes.unsubscribe(&session.key());
                } else if let Some(session) = subscription.session.filter(|_| subscription.topic == topic::ACTIVITY) {
                    let key = session.key();
                    self.subs.retain(|sub| sub.key != key);
                }
            }
        }
    }

    fn subscribe(&mut self, request: protocol::Subscription) {
        match request.topic.as_str() {
            topic::CATALOG_META if request.interval_ms == Some(protocol::DASHBOARD_INTERVAL_MS) => {
                let now = Instant::now();
                if self.dashboard.renew(now, request.refresh == Some(true)) {
                    self.schedule(now, "dashboard_refresh");
                }
                return;
            }
            topic::CATALOG_LZ4 => return self.out.writer.compact_catalog(true),
            topic::CATALOG_PREVIEW => return self.startup.subscribe(!self.listed && self.indexed),
            topic::CATALOG | topic::CATALOG_META => return,
            topic::GIT => return self.subscribe_git(request.path.as_deref()),
            topic::PROCESSES => return self.subscribe_processes(request.session, request.interval_ms, request.refresh == Some(true)),
            topic::TASKS => return self.subscribe_tasks(request.project.as_deref(), request.window),
            topic::ORGANIZATION => return self.subscribe_organization(),
            topic::DRIVE_FOLDERS => return self.subscribe_drive_folders(),
            topic::ACTIVITY => {}
            other => {
                self.out.error(
                    "unsupported_topic",
                    &format!("watch-v1 does not stream {other}; keep reading it with its command"),
                    Some(other),
                    None,
                );
                return;
            }
        }
        let Some(session) = request
            .session
            .filter(|session| !session.name.is_empty() && session.name.len() <= 1024 && !session.name.chars().any(char::is_control))
        else {
            self.out.error("bad_request", "an Activity subscription names its session", Some(topic::ACTIVITY), None);
            return;
        };
        let after = request.after.unwrap_or(0);
        if after < 0 {
            self.out.error("bad_request", "after must be nonnegative", Some(topic::ACTIVITY), None);
            return;
        }
        let key = session.key();
        self.subs.retain(|sub| sub.key != key);
        if self.subs.len() >= protocol::ACTIVITY_SUBSCRIPTIONS {
            self.out.error(
                "too_many_subscriptions",
                &format!("a stream follows at most {} sessions", protocol::ACTIVITY_SUBSCRIPTIONS),
                Some(topic::ACTIVITY),
                Some(&key),
            );
            return;
        }
        // A renamed session keeps its run key; follow its current name.
        let row = self.slots.get(&key).map(|slot| slot.index);
        let name = row
            .and_then(|index| self.rows[index].1["name"].as_str())
            .unwrap_or(&session.name)
            .to_owned();
        let tail = request.tail.map_or(protocol::ACTIVITY_TAIL, |tail| (tail as usize).min(protocol::ACTIVITY_TAIL));
        let mut sub = Subscription::new(key, name.clone(), session.run_id.filter(|run| !run.is_empty()), source::replaces_history(&name), tail);
        if let Some(index) = row {
            sub.listed = true;
            sub.row = Some(self.digests[index]);
            sub.busy = activity::busy(&self.rows[index].1);
        }
        self.subs.push(sub);
        let index = self.subs.len() - 1;
        self.open_journal();
        if !self.start(index, after, false) {
            self.subs.pop();
        }
    }

    /// The first frames of a subscription, or its resumption after a gap.
    /// False when it cannot follow the requested session.
    fn start(&mut self, index: usize, after: i64, resumed: bool) -> bool {
        let (minimum, maximum) = self.journal.as_ref().and_then(|db| source::bounds(db).ok()).unwrap_or((0, 0));
        let sub = &mut self.subs[index];
        // A refresh still running read before these first frames.
        sub.inspecting = None;
        let gap = if resumed || after == 0 || sub.native {
            None
        } else if after > maximum {
            Some(reason::RESET)
        } else if after < minimum - 1 {
            Some(reason::RETENTION)
        } else {
            None
        };
        // The transcript is followed from before the first summary is read, so
        // no message falls between them; one in both is the same `event` ID.
        if !sub.native && sub.transcript.is_none() {
            if let Ok(Some(timeline)) = source::timeline(&sub.name) {
                if sub.run_id.as_deref().is_none_or(|run| run == timeline.run_id()) {
                    sub.transcript = timeline.transcript();
                }
            }
            sub.transcript_at = Instant::now() + TRANSCRIPT_RETRY;
        }
        let inspection = match source::inspect(&sub.name, if gap.is_some() { 0 } else { after }) {
            Ok(inspection) => inspection,
            Err(error) => {
                self.out.error("inspect_failed", &error, Some(topic::ACTIVITY), Some(&sub.key));
                return false;
            }
        };
        if let Some(wanted) = sub.run_id.as_deref() {
            if inspection["run_id"].as_str() != Some(wanted) {
                if sub.listed && sub.pending_start.is_none() {
                    // Do not publish an empty window or follow a reuser of the
                    // old name. Recheck once against the same catalog key.
                    sub.pending_start = Some((after, resumed));
                    sub.refreshed = Instant::now();
                    if self.catalog_job != Some(CatalogJob::List) {
                        self.schedule(Instant::now(), "activity_binding");
                    }
                    return true;
                }
                self.out.error(
                    "session_changed",
                    &format!("{} no longer runs {wanted}", sub.name),
                    Some(topic::ACTIVITY),
                    Some(&sub.key),
                );
                return false;
            }
        }
        sub.pending_start = None;
        sub.refreshed = Instant::now();
        let mut events = inspection["events"].as_array().cloned().unwrap_or_default();
        if !sub.native {
            if let Ok(Some(timeline)) = source::timeline(&sub.name) {
                sub.journal = Some(timeline.journal().to_owned());
            }
        }
        if sub.native {
            sub.events = Some(catalog::digest(&Value::Array(events.clone())));
            send_window(&self.out, sub, events, 0);
        } else {
            let cursor = inspection["cursor"].as_i64().unwrap_or(after);
            if gap.is_some() || resumed || after == 0 {
                events.drain(..events.len().saturating_sub(sub.tail));
            }
            if let Some(why) = gap {
                self.out.put(&Body::Gap(protocol::Gap { topic: topic::ACTIVITY.into(), key: Some(sub.key.clone()), reason: why.into() }));
            }
            sub.more = after > 0 && gap.is_none() && events.len() >= protocol::ACTIVITY_READ;
            if gap.is_some() || resumed {
                send_window(&self.out, sub, events, cursor);
            } else {
                for page in activity::event_pages(events, activity::PAYLOAD_LIMIT) {
                    let page_cursor = page.last().and_then(|event| event["seq"].as_i64()).unwrap_or(cursor);
                    self.out.put(&Body::Events(protocol::Events {
                        topic: topic::ACTIVITY.into(),
                        key: sub.key.clone(),
                        events: page,
                        cursor: page_cursor,
                    }));
                }
            }
            sub.cursor = cursor;
        }
        send_state(&self.out, sub, &inspection);
        true
    }
}

/// A conversation that changed (cleared context, a resumed run) is followed in
/// its own transcript from the next pulse.
fn follow_conversation(sub: &mut Subscription, timeline: &source::Timeline) {
    if sub.transcript.as_ref().is_some_and(|tail| tail.conversation() != timeline.conversation()) {
        sub.transcript = None;
        sub.transcript_at = Instant::now();
    }
}

/// An Activity event window as a snapshot: a DeepSeek or OpenCode window
/// (cursor 0), or a journal tail after a gap. Pages share the window's cursor.
fn send_window(out: &Out, sub: &mut Subscription, events: Vec<Value>, cursor: i64) -> bool {
    let pages = activity::event_pages(events, activity::PAYLOAD_LIMIT);
    let count = pages.len();
    for (page, items) in pages.into_iter().enumerate() {
        let body = Body::Snapshot(protocol::Snapshot {
            topic: topic::ACTIVITY.into(),
            key: Some(sub.key.clone()),
            items: Some(items),
            value: None,
            page: page as u32,
            last: page + 1 == count,
            cursor,
        });
        if !out.put(&body) {
            return false;
        }
    }
    true
}

/// `state` when the summary changed apart from observation times.
fn send_state(out: &Out, sub: &mut Subscription, inspection: &Value) {
    let mut value = activity::state_value(inspection);
    activity::Backfill::schedule(sub, &value);
    sub.busy = activity::busy(&value);
    let digest = activity::state_digest(&value);
    if sub.state == Some(digest) {
        return;
    }
    activity::shrink_state(&mut value, activity::PAYLOAD_LIMIT);
    sub.rev += 1;
    let body = Body::State(protocol::State { topic: topic::ACTIVITY.into(), key: sub.key.clone(), value, rev: sub.rev });
    if out.offer(&body, Some(format!("state|{}|{}", topic::ACTIVITY, sub.key))) {
        sub.state = Some(digest);
    }
}

/// The first subscription and every reconnect apply the requested cadence
/// before starting their read. Kept separate from worker dispatch for tests.
fn initial_process_subscription(processes: &mut processes::Processes, key: &str, name: &str,
    run: Option<String>, digest: Option<Digest32>, interval_ms: Option<u64>, now: Instant) -> processes::Job {
    let job = processes.subscribe(key, name, run, digest, now);
    processes.configure(key, interval_ms, false, now);
    job
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slow_indexed_walk_allows_one_urgent_retry_then_requires_quiet() {
        let mut pace = ListingPace { cost: Duration::from_secs(30), spent: false };
        let start = Instant::now();
        let change = start + pace.cost + DEBOUNCE;
        let normal = start + pace.interval();
        assert_eq!(pace.due(start, change, true, "safety_interval"), normal);
        assert_eq!(pace.due(start, change, false, "global_inputs"), normal);
        assert_eq!(pace.due(start, change, true, "point_interval"), change);
        assert_eq!(pace.due(start, change, true, "publication_pending"), change);
        pace.dispatch(start, change);
        let mut prev = change;
        for _ in 0..10 {
            let at = pace.due(prev, prev + pace.cost, true, "global_inputs");
            assert_eq!(at, prev + pace.interval());
            pace.dispatch(prev, at);
            prev = at;
        }
        let next = prev + pace.interval() * 2;
        pace.dispatch(prev, next);
        assert_eq!(pace.due(next, next + pace.cost, true, "point_slot"), next + pace.cost);
        pace.cost = Duration::from_millis(300);
        assert_eq!(pace.due(next, next + pace.cost, true, "point_slot"), next + pace.interval());
    }

    #[test]
    fn a_first_process_subscription_and_reconnect_apply_the_interval() {
        let mut processes = processes::Processes::new();
        for millis in [1_000, 2_500, 600_000] {
            let now = Instant::now();
            let job = initial_process_subscription(&mut processes, "run:r", "codex/p/t",
                Some("r".into()), None, Some(millis), now);
            processes.done(processes::Done { token: job.token, key: job.key, value: Some(Ok(
                json!({"run_id":"r", "processes":{}, "process_work":{}}))) });
            assert!(processes.pulse(now + Duration::from_millis(millis - 1)).is_empty());
            assert_eq!(processes.pulse(now + Duration::from_millis(millis)).len(), 1);
            assert!(processes.unsubscribe("run:r"));
        }
    }

    #[test]
    fn pending_revisions_keep_intervening_journal_names_until_a_bounded_retry() {
        let start = Instant::now();
        let names = |name: &str| Journal::Names(BTreeSet::from([name.to_owned()]));
        let first = RevisionRetry::keep(start, start, names("a"), Duration::ZERO).unwrap();
        assert_eq!(first.recheck_due(), Some(start + Duration::from_millis(100)));
        assert!(RevisionRetry::keep(start, start, Journal::Unchanged, Duration::ZERO).unwrap().recheck_due().is_none());
        let second = RevisionRetry::keep(start, start + PULSE, first.merge(names("b")), Duration::ZERO).unwrap();
        assert!(second.recheck_due().is_none());
        let Journal::Names(merged) = second.merge(Journal::Unchanged) else { panic!() };
        assert_eq!(merged, BTreeSet::from(["a".into(), "b".into()]));
        assert!(RevisionRetry::keep(start, start + PULSE * 3, names("a"), Duration::ZERO).is_none());
        assert!(RevisionRetry::keep(start, start, Journal::Unknown, Duration::ZERO).is_none());
        assert!(RevisionRetry::keep(start, start, names(&"x".repeat(513)), Duration::ZERO).is_none());
        let many = Journal::Names((0..129).map(|i| i.to_string()).collect());
        assert!(RevisionRetry::keep(start, start, many, Duration::ZERO).is_none());
        let retry = RevisionRetry::keep(start, start, names("c"), Duration::ZERO).unwrap();
        assert!(matches!(retry.merge(Journal::Unknown), Journal::Unknown));
    }

    #[test]
    fn a_slow_walk_only_extends_a_known_live_interval_within_the_probe_bound() {
        let start = Instant::now();
        let after = start + PULSE * 3;
        let cost = Duration::from_secs(3);
        let names = || Journal::Names(BTreeSet::from(["a".to_owned()]));
        let retry = RevisionRetry::keep(start, after, names(), cost).unwrap();
        assert_eq!(retry.since, start);
        assert!(retry.recheck_due().is_none());
        assert!(RevisionRetry::keep(start, after, Journal::Unchanged, cost).is_none());
        assert!(RevisionRetry::keep(start, after, Journal::Unknown, cost).is_none());
        assert!(RevisionRetry::keep(start, start + cost, names(), cost).is_none());
        assert!(RevisionRetry::keep(start, start + PROBE, names(), PROBE * 4).is_none());
    }

    #[test]
    fn live_probe_crosses_the_grace_period_only_once_per_retained_interval() {
        let start = Instant::now();
        let due = start + if cfg!(target_os = "macos") { PULSE } else { LISTING_GAP };
        let mut retry = RevisionRetry::keep(start, start, Journal::Unchanged, Duration::ZERO).unwrap();
        assert!(!retry.first_live_probe(start + Duration::from_millis(100)));
        assert!(retry.first_live_probe(due));
        retry.last = due;
        assert!(!retry.first_live_probe(due + PULSE));
    }

    #[test]
    fn active_writers_can_only_defer_a_lone_publication_retry_up_to_its_original_ceiling() {
        let dir = tempfile::tempdir().unwrap();
        let config = test_config(dir.path());
        let writer = Writer::spawn(Sink::default(), protocol::QUEUE_BYTES, Duration::from_secs(3600), || {});
        let (results, _received) = mpsc::channel();
        let mut watch = Watch::with_root(&config, writer, results, dir.path().to_owned());
        let now = Instant::now();
        watch.indexed = true;
        watch.snapshot_sent = true;
        watch.listing_due = Some(now);
        watch.publication_retry_until = Some(now + FULL);
        for live in [None, Some(vec![]), Some((0..=LIVE_REFRESH_LIMIT).collect())] {
            watch.live_subset = live.map(catalog::LiveSubset::Complete);
            watch.defer_live_retry(now);
            assert_eq!(watch.listing_due, Some(now));
        }
        watch.live_subset = Some(catalog::LiveSubset::Complete(vec![0]));
        watch.catalog_resync = true;
        watch.defer_live_retry(now);
        assert_eq!(watch.listing_due, Some(now));
        watch.catalog_resync = false;
        watch.defer_live_retry(now);
        assert_eq!(watch.listing_due, Some(now + 3 * PULSE));
        for i in 1..=24 {
            let at = now + i * PULSE;
            watch.schedule(at, if i % 2 == 0 { "revision_unready" } else { "revision_gap" });
            watch.defer_live_retry(at);
            assert_eq!(watch.listing_due, Some((at + 3 * PULSE).min(now + FULL)));
        }
        // A slower cost-based interval always wins.
        watch.listing_due = Some(now + 2 * FULL);
        watch.defer_live_retry(now);
        assert_eq!(watch.listing_due, Some(now + 2 * FULL));
        for cause in ["revision_tombstone", "journal_unknown", "global_inputs",
                      "row_refresh_unavailable", "index_mode_changed", "safety_interval"] {
            watch.listing_due = Some(now + FULL);
            watch.publication_retry_until = Some(now + FULL);
            watch.schedule(now, cause);
            watch.defer_live_retry(now);
            assert_eq!(watch.listing_due, Some(now), "{cause}");
            assert_eq!(watch.publication_retry_until, None);
        }
    }

    #[test]
    fn late_publication_probe_reads_only_a_small_unique_live_subset_and_preserves_a_walk() {
        let dir = tempfile::tempdir().unwrap();
        let config = test_config(dir.path());
        let writer = Writer::spawn(Sink::default(), protocol::QUEUE_BYTES, Duration::from_secs(3600), || {});
        let (results, _received) = mpsc::channel();
        let mut watch = Watch::with_root(&config, writer, results, dir.path().to_owned());
        let now = Instant::now();
        watch.snapshot_sent = true;
        watch.indexed = true;
        watch.pending = false;
        watch.listing_due = Some(now + PROBE);
        watch.refreshed_at = Some(now);
        watch.source_revision = 42;
        for i in 0..=LIVE_REFRESH_LIMIT {
            let name = format!("live-{i}");
            watch.by_name.insert(name.clone(), vec![i]);
            Arc::make_mut(&mut watch.rows).push((name.clone(),
                json!({"tracked":true,"cwd_source":"tmux","name":name})));
        }
        watch.live_subset = Some(catalog::LiveSubset::Complete((0..=LIVE_REFRESH_LIMIT).collect()));
        watch.probe_small_live_subset(now);
        assert!(watch.refresh_due.is_none());
        watch.live_subset = Some(catalog::LiveSubset::Complete(vec![1, 2]));
        watch.by_name.insert("live-1".into(), vec![1, 3]);
        watch.probe_small_live_subset(now);
        assert!(watch.refresh_due.is_none());
        watch.by_name.insert("live-1".into(), vec![1]);
        watch.probe_small_live_subset(now);
        assert_eq!(watch.refresh_due, Some(now + PULSE));
        assert_eq!(watch.stale, BTreeSet::from(["live-1".into(), "live-2".into()]));
        assert_eq!(watch.source_revision, 42);
        assert_eq!(watch.listing_due, Some(now + PROBE));
    }

    fn read(input: &[u8], pending: usize) -> Vec<String> {
        let (sender, receiver) = mpsc::channel();
        let ended = std::cell::Cell::new(false);
        read_controls(input, sender, &AtomicUsize::new(pending), || ended.set(true));
        assert!(ended.get());
        receiver
            .into_iter()
            .map(|input| match input {
                Input::Line(text) => text,
                Input::TooLong => "<too long>".into(),
                Input::Dropped => "<dropped>".into(),
                Input::Git(done) => format!("<git {}>", done.path),
                Input::Processes(done) => format!("<processes {}>", done.key),
                Input::Tasks(done) => format!("<tasks {}>", done.key),
                Input::Organization(_) => "<organization>".into(),
                Input::DriveFolders(_) => "<drive_folders>".into(),
                Input::Inspected(done) => format!("<inspected {}>", done.key),
                #[cfg(target_os = "linux")]
                Input::Progress(_) => unreachable!(),
                Input::Listed(..)
                | Input::WalkRows(_)
                | Input::Scanned(_)
                | Input::WarmFolder(..)
                | Input::Workspace(_)
                | Input::Refreshed(..)
                | Input::Metrics(_) => unreachable!(),
                Input::End => "<end>".into(),
            })
            .collect()
    }

    /// The stream's stdout in a test.
    #[derive(Clone, Default)]
    pub(super) struct Sink(Arc<std::sync::Mutex<Vec<u8>>>);

    impl std::io::Write for Sink {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl Sink {
        /// Waits up to 5 s for `text` in what was written.
        pub(super) fn shows(&self, text: &str) -> bool {
            let until = Instant::now() + Duration::from_secs(5);
            while Instant::now() < until {
                if String::from_utf8_lossy(&self.0.lock().unwrap()).contains(text) {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            false
        }
    }

    const SLOW_INSPECTION: Duration = Duration::from_millis(800);

    fn slow_inspection(name: &str, _after: i64, _native: bool) -> Inspection {
        std::thread::sleep(SLOW_INSPECTION);
        Ok((json!({"name":name,"run_id":"r","status":"idle"}), None))
    }

    pub(super) fn test_config(dir: &std::path::Path) -> Config {
        Config {
            home: dir.to_string_lossy().into_owned(),
            dir: dir.to_owned(),
            state: dir.to_owned(),
            selves: Vec::new(),
            peers: Vec::new(),
            base_peers: Vec::new(),
            peers_from_environment: false,
            machines: BTreeMap::new(),
            tab: false,
            tab_colors: String::new(),
        }
    }

    fn inspected(received: &mpsc::Receiver<Input>) -> InspectDone {
        match received.recv_timeout(Duration::from_secs(10)) {
            Ok(Input::Inspected(done)) => done,
            _ => panic!("the inspection did not return"),
        }
    }

    #[test]
    fn certified_intervals_separate_point_outages_but_preserve_required_walks() {
        let dir = tempfile::tempdir().unwrap();
        let config = test_config(dir.path());
        let writer = Writer::spawn(Sink::default(), protocol::QUEUE_BYTES, Duration::from_secs(3600), || {});
        let (results, _received) = mpsc::channel();
        let mut watch = Watch::with_root(&config, writer, results, dir.path().to_owned());
        let now = Instant::now();
        watch.listing_counters = Some(ListingCounters::default());
        watch.listing_due = None;
        watch.point_clean = true;
        watch.source_revision = 42;
        for revision in [42, 43] {
            watch.point_pending_since = Some(now - PROBE);
            watch.commit_interval(revision);
            assert_eq!(watch.source_revision, revision);
            assert!(watch.point_pending_since.is_none());
        }

        watch.point_pending_since = Some(now);
        watch.schedule(now, "revision_unready");
        watch.schedule(now, "global_inputs");
        watch.commit_interval(44);
        assert_eq!(watch.point_pending_since, Some(now));
        assert!(watch.listing_due.is_some());
        assert!(!watch.point_clean);
        let counts = watch.listing_counters.as_ref().unwrap();
        let queued = counts.queued.as_ref().unwrap();
        assert_eq!(queued.cause, "revision_unready");
        assert_eq!(queued.source_revision, 43);
        assert_eq!(counts.coalesced["global_inputs"], 1);
        assert_eq!(counts.revision_batches, 2);
    }

    #[test]
    fn slow_refresh_allows_one_early_live_read_and_respects_new_work() {
        let dir = tempfile::tempdir().unwrap();
        let config = test_config(dir.path());
        let writer = Writer::spawn(Sink::default(), protocol::QUEUE_BYTES, Duration::from_secs(3600), || {});
        let (results, _received) = mpsc::channel();
        let mut watch = Watch::with_root(&config, writer, results, dir.path().to_owned());
        let ms = Duration::from_millis;
        let start = Instant::now();
        let cost = ms(350);
        watch.indexed = true;
        watch.snapshot_sent = true;
        watch.listing_due = None;
        watch.probed_at = Some(start);
        watch.full_observed_at = Some(start);
        watch.rows = Arc::new(vec![("a".into(), json!({"tracked":true,"cwd_source":"tmux"}))]);
        watch.by_name.insert("a".into(), vec![0]);
        watch.record_refresh_cost(start, cost, Duration::ZERO);
        watch.recovery.completed(start + cost, cost);
        watch.finish_catalog_pulse(start + cost, None, BTreeSet::from(["a".to_owned()]));
        let regular = start + cost * 4;
        let early = start + cost + PULSE;
        assert_eq!(watch.refresh_due, Some(regular));
        assert_eq!(watch.refresh_deadline(), Some(early));
        watch.probe_due = Some(Probe::All);
        assert_eq!(watch.refresh_deadline(), Some(regular));
        watch.probe_due = None;
        watch.stale.insert("unknown".into());
        assert_eq!(watch.refresh_deadline(), Some(regular));
        watch.stale.remove("unknown");
        watch.listing_due = Some(regular);
        assert_eq!(watch.refresh_deadline(), Some(regular));
        watch.listing_due = None;
        assert_eq!(watch.refresh_deadline(), Some(early));
        // A terminal probe may expand the pending set before dispatch.
        watch.live_subset = Some(catalog::LiveSubset::Complete((0..=LIVE_REFRESH_LIMIT).collect()));
        for i in 1..=LIVE_REFRESH_LIMIT {
            let name = format!("live-{i}");
            watch.by_name.insert(name.clone(), vec![i]);
            Arc::make_mut(&mut watch.rows).push((name.clone(), json!({"tracked":true,"cwd_source":"tmux"})));
            watch.stale.insert(name);
        }
        assert_eq!(watch.refresh_deadline(), Some(regular));
        watch.stale.remove("a");
        assert_eq!(watch.refresh_deadline(), Some(early));
        assert!(!watch.recovery.spent);
        watch.recovery.dispatch(early, Some(start), cost, true);
        let mut at = early;
        for _ in 0..10 {
            watch.recovery.completed(at + cost, cost);
            assert!(watch.recovery.after.is_none());
            watch.recovery.dispatch(at + cost * 4, Some(at), cost, false);
            at += cost * 4;
        }
        let quiet = at + cost * 8;
        watch.recovery.dispatch(quiet, Some(at), cost, false);
        watch.recovery.completed(quiet + cost, ms(100));
        assert!(watch.recovery.after.is_none());
        watch.recovery.completed(quiet + cost, cost);
        assert_eq!(watch.recovery.after, Some(quiet + cost + PULSE));
    }

    #[test]
    fn refresh_spacing_charges_a_blocked_writer_once_and_preserves_work_limits() {
        let dir = tempfile::tempdir().unwrap();
        let config = test_config(dir.path());
        let writer = Writer::spawn(Sink::default(), protocol::QUEUE_BYTES, Duration::from_secs(3600), || {});
        let (results, _received) = mpsc::channel();
        let mut watch = Watch::with_root(&config, writer, results, dir.path().to_owned());
        let start = Instant::now();
        let ms = Duration::from_millis;
        let mut next = |elapsed, wait, spacing| {
            watch.refresh_due = None;
            watch.record_refresh_cost(start, ms(elapsed), ms(wait));
            watch.schedule_refresh(start + ms(elapsed), spacing);
            watch.refresh_due.unwrap().duration_since(start)
        };
        assert_eq!(next(500, 0, PULSE), ms(2000));
        assert_eq!(next(500, 400, PULSE), ms(800));
        assert_eq!(next(500, 400, LISTING_GAP), ms(400) + LISTING_GAP);
        assert_eq!(next(500, 490, PULSE), ms(490) + PULSE);
    }

    #[test]
    fn small_live_batches_use_the_pulse_but_keep_cost_and_bulk_limits() {
        let dir = tempfile::tempdir().unwrap();
        let config = test_config(dir.path());
        let writer = Writer::spawn(Sink::default(), protocol::QUEUE_BYTES, Duration::from_secs(3600), || {});
        let (results, _received) = mpsc::channel();
        let mut watch = Watch::with_root(&config, writer, results, dir.path().to_owned());
        let now = Instant::now();
        watch.probed_at = Some(now);
        watch.listed_at = Some(now);
        watch.rows = Arc::new(vec![
            ("a".into(), json!({"tracked":true,"cwd_source":"tmux"})),
            ("b".into(), json!({"tracked":true,"state":"paused"})),
        ]);
        watch.by_name = BTreeMap::from([
            ("live".into(), vec![0]), ("saved".into(), vec![1]), ("duplicate".into(), vec![0, 1]),
        ]);
        let labels = (0..=LIVE_REFRESH_LIMIT).map(|i| format!("session-{i}")).collect::<Vec<_>>();
        for label in &labels {
            let rows = Arc::make_mut(&mut watch.rows);
            watch.by_name.insert(label.clone(), vec![rows.len()]);
            rows.push((label.clone(), json!({"tracked":true,"cwd_source":"tmux"})));
        }
        watch.indexed = true;
        watch.live_subset = Some(catalog::LiveSubset::Complete(std::iter::once(0).chain(2..watch.rows.len()).collect()));
        let mut due = |names: &[&str], cost: Duration, previous: Option<Instant>| {
            watch.stale.clear();
            watch.refresh_due = None;
            watch.refreshed_at = previous;
            watch.refresh_cost = cost;
            watch.finish_catalog_pulse(now, None, names.iter().map(|s| s.to_string()).collect());
            watch.refresh_due.unwrap()
        };
        assert_eq!(due(&["live"], Duration::ZERO, None), now);
        assert_eq!(due(&["live"], Duration::ZERO, Some(now)), now + PULSE);
        let slow = Duration::from_millis(180);
        assert_eq!(due(&["live"], slow, Some(now)), now + slow * 4);
        let batch = labels.iter().map(String::as_str).collect::<Vec<_>>();
        assert_eq!(due(&batch[..2], Duration::ZERO, None), now);
        assert_eq!(due(&batch[..LIVE_REFRESH_LIMIT], slow, Some(now)), now + slow * 4);
        assert_eq!(due(&batch, Duration::ZERO, None), now + DEBOUNCE);
        for names in [&["live", "saved"][..], &["saved"], &["duplicate"], &["missing"]] {
            assert_eq!(due(names, Duration::ZERO, None), now + DEBOUNCE);
            assert_eq!(due(names, Duration::ZERO, Some(now)), now + LISTING_GAP);
        }
    }

    /// A summary refresh runs on a thread. The loop answers a control
    /// line while a slow inspection runs; the result applies to the
    /// subscription that asked for it, and one for a replaced or renamed
    /// subscription is dropped.
    #[test]
    fn a_slow_inspection_leaves_the_loop_free_and_a_stale_result_is_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let config = test_config(dir.path());
        let sink = Sink::default();
        let writer = Writer::spawn(sink.clone(), protocol::QUEUE_BYTES, Duration::from_secs(3600), || {});
        let (results, received) = mpsc::channel();
        let mut watch = Watch::with_root(&config, writer, results, dir.path().to_owned());
        watch.inspect = slow_inspection;
        let subscription = || Subscription::new("run:r".into(), "claude/p/t".into(), Some("r".into()), false, 10);
        watch.subs.push(subscription());

        let started = Instant::now();
        watch.refresh(0);
        assert!(started.elapsed() < SLOW_INSPECTION / 2, "the refresh is handed off");
        assert!(watch.subs[0].inspecting.is_some());
        watch.control(r#"{"op":"ping","id":7}"#);
        assert!(sink.shows(r#""t":"pong""#), "the ping is answered");
        assert!(started.elapsed() < SLOW_INSPECTION, "while the inspection still runs");
        assert!(matches!(received.try_recv(), Err(mpsc::TryRecvError::Empty)));
        watch.inspected(inspected(&received));
        assert_eq!((watch.subs[0].rev, watch.subs[0].inspecting), (1, None), "its state was sent");
        assert!(sink.shows(r#""t":"state""#));

        // The subscription is replaced (subscribed again) while one runs.
        watch.refresh(0);
        watch.subs[0] = subscription();
        watch.inspected(inspected(&received));
        assert_eq!((watch.subs[0].rev, watch.subs[0].state), (0, None), "a replaced subscription's result is dropped");

        // The session is renamed while one runs: dropped, and read again.
        watch.refresh(0);
        watch.subs[0].name = "claude/p/renamed".into();
        watch.inspected(inspected(&received));
        assert_eq!(watch.subs[0].rev, 0);
        assert!(watch.subs[0].dirty && watch.subs[0].inspecting.is_none(), "a renamed session is read again");

        // Its first frames restart it: a refresh still running is dropped.
        watch.refresh(0);
        watch.subs[0].inspecting = None;
        watch.inspected(inspected(&received));
        assert_eq!(watch.subs[0].rev, 0, "a restarted subscription's result is dropped");
    }

    #[test]
    fn replaced_subscriptions_still_count_towards_the_inspection_limit() {
        let dir = tempfile::tempdir().unwrap();
        let config = test_config(dir.path());
        let writer = Writer::spawn(Sink::default(), protocol::QUEUE_BYTES, Duration::from_secs(3600), || {});
        let (results, received) = mpsc::channel();
        let mut watch = Watch::with_root(&config, writer, results, dir.path().to_owned());
        watch.inspect = |_, _, _| Ok((json!({"run_id":"r"}), None));
        for _ in 0..=MAX_INSPECTIONS {
            watch.subs.clear();
            watch.subs.push(Subscription::new("run:r".into(), "claude/p/t".into(), Some("r".into()), false, 10));
            watch.refresh(0);
        }
        assert_eq!(watch.outstanding.len(), MAX_INSPECTIONS);
        assert!(watch.subs[0].inspecting.is_none());
        watch.inspected(inspected(&received));
        watch.refresh(0);
        assert!(watch.subs[0].inspecting.is_some());
        for _ in 0..MAX_INSPECTIONS {
            watch.inspected(inspected(&received));
        }
        assert!(watch.outstanding.is_empty());
        assert_eq!(watch.subs[0].rev, 1);
    }

    fn lines(input: &[u8]) -> Vec<String> {
        read(input, 0)
    }

    #[test]
    fn control_lines_are_framed_bounded_and_end_at_eof() {
        assert_eq!(lines(b"{\"op\":\"ping\"}\n\n{\"op\":\"ping\",\"id\":2}"), ["{\"op\":\"ping\"}", "", "{\"op\":\"ping\",\"id\":2}", "<end>"]);
        let mut long = vec![b'x'; protocol::CONTROL_LINE_BYTES + 10];
        long.extend_from_slice(b"\nnext\n");
        assert_eq!(lines(&long), ["<too long>", "next", "<end>"]);
        assert_eq!(lines(b""), ["<end>"]);
        // A client that writes faster than lines are handled loses the excess.
        assert_eq!(read(b"a\nb\nc", PENDING_CONTROLS), ["<dropped>", "<end>"]);
    }
}
