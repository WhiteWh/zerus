//! Advisory card inputs, never action, process or absence authority.
//! An internal cache accelerates qualified Linux ls and watch; authority stays canonical.
use super::*;
use repositories::directory::Directory;
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use std::{
    fs::File,
    time::{Duration, Instant},
};
mod accounting;
mod changes;
pub(super) mod control;
mod coverage;
#[cfg(all(unix, any(test, target_os = "macos")))]
mod idle;
#[cfg(target_os = "macos")]
pub(crate) use idle::IdlePublication;
mod damage;
pub(in crate::state) use damage::Capture as DisplayIssueCapture;
pub(crate) use damage::LIMIT as DISPLAY_ISSUE_LIMIT;
pub(super) mod listing;
mod model;
mod point;
pub(super) mod preview;
mod publication;
mod publisher_trace;
mod reconcile;
mod repair;
mod store;
mod watch;
pub(super) mod worker;
// Store-side helpers also remain available to private repair controls.
#[allow(dead_code)]
mod pages;
pub(crate) use pages::{Reader as ListingReader, RevisionGap};
#[cfg(target_os = "linux")]
pub(crate) use watch::SavedProgress;
pub(crate) use watch::{SavedChange, WatchCut, WatchIndexDisabled, WatchWalk};
#[cfg(test)]
pub(crate) use watch::pause as pause_watch_paging;
use model::{Key, Seed};
pub(super) use publication::Publication;
#[cfg(any(test, not(any(target_os = "linux", target_os = "macos"))))]
pub(super) use repair::background_at;
use store::Store;

/// A reader can try a new observation while a publication settles.
#[derive(Debug)]
enum PublicationPending {
    Listing(&'static str),
    ListingDirectoryStamp(&'static str),
    Canonical(&'static str),
    Rebuilding(&'static str),
    SharedFence(&'static str),
}

const SHARED_FENCE_UNAVAILABLE: &str = "Shared listing write fence is unavailable";

impl std::fmt::Display for PublicationPending {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Listing(reason)
            | Self::ListingDirectoryStamp(reason)
            | Self::Canonical(reason)
            | Self::Rebuilding(reason) => f.write_str(reason),
            Self::SharedFence(reason) => write!(f, "{SHARED_FENCE_UNAVAILABLE}: {reason}"),
        }
    }
}

impl std::error::Error for PublicationPending {}

fn sqlite_busy(error: &anyhow::Error) -> bool {
    error.downcast_ref().is_some_and(sqlite_contended)
}

pub(super) fn sqlite_contended(error: &rusqlite::Error) -> bool {
    matches!(
        error,
        rusqlite::Error::SqliteFailure(code, _)
            if matches!(code.code, rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked)
    )
}

pub(super) fn wait_for_publication(until: Instant) -> bool {
    const BACKOFF: Duration = Duration::from_millis(20);
    if Instant::now() + BACKOFF >= until {
        return false;
    }
    std::thread::sleep(BACKOFF);
    Instant::now() < until
}

pub(crate) fn publication_pending(error: &anyhow::Error) -> bool {
    error.is::<PublicationPending>() || sqlite_busy(error)
}

pub(crate) fn canonical_publication_pending(error: &anyhow::Error) -> bool {
    matches!(error.downcast_ref::<PublicationPending>(), Some(PublicationPending::Canonical(_)))
}

pub(super) fn observation_epoch(root: &Path) -> Option<String> {
    if !enabled(root) {
        return None;
    }
    Store::read_index(root, store::Index::Certified)
        .ok()?
        .db
        .query_row("SELECT epoch FROM meta WHERE id=1", [], |row| row.get(0))
        .ok()
}

// Absent opt-in costs one metadata lookup,
// with no directory creation, projection, SQLite, lock or coverage write.
fn enabled(root: &Path) -> bool {
    let marker = root.join("listing-metadata/enabled");
    if !std::fs::symlink_metadata(&marker)
        .is_ok_and(|m| m.is_file() && !m.file_type().is_symlink() && m.len() == 2)
    {
        return false;
    }
    let inspect = || -> anyhow::Result<bool> {
        use std::io::Read;
        let root = checked(Directory::open(&crate::platform::canonical(root)?))?;
        let dir = checked(root.child("listing-metadata"))?;
        match std::fs::symlink_metadata(dir.path.join("disabled")) {
            Ok(_) => return Ok(false),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
            Err(error) => return Err(error.into()),
        }
        let file = checked(dir.read_private("enabled"))?;
        let mut bytes = Vec::new();
        file.take(3).read_to_end(&mut bytes)?;
        checked(dir.verify())?;
        checked(root.verify())?;
        Ok(bytes == b"1\n")
    };
    inspect().unwrap_or(false)
}

pub(crate) fn watch_enabled(root: &Path) -> bool {
    control::automatic(root)
}

pub(crate) fn repair_watch(root: &Path) {
    worker::request(root);
}

fn checked<T>(value: Result<T>) -> anyhow::Result<T> {
    value.map_err(anyhow::Error::msg)
}

pub(crate) fn public_index_error(error: &anyhow::Error) -> String {
    if sqlite_busy(error) {
        "The session listing is busy. Try again shortly.".into()
    } else if error.is::<rusqlite::Error>() {
        "The session listing index cannot be read. Rebuild it and try again.".into()
    } else {
        error.to_string()
    }
}

#[cfg(all(test, target_os = "linux"))]
fn gap(root: &Path) {
    let _ = gap_at(root, store::Index::Shared);
}

fn gap_at(root: &Path, index: store::Index) -> Option<uuid::Uuid> {
    let attempt = || -> anyhow::Result<uuid::Uuid> {
        let root = checked(Directory::open(&crate::platform::canonical(root)?))?;
        let dir = index.directory(checked(root.ensure_child("listing-metadata"))?)?;
        let nonce = uuid::Uuid::new_v4();
        checked(dir.replace_file(
            "coverage-lost.json",
            format!("{{\"version\":1,\"complete\":false,\"nonce\":\"{nonce}\"}}\n").as_bytes(),
        ))?;
        Ok(nonce)
    };
    attempt().ok()
}

/// Canonical I/O runs exactly once even if advisory durability is unavailable.
/// Unknown/failed canonical calls leave pending intents; repair never replays.
pub(super) fn write_at<T>(
    root: &Path,
    path: &Path,
    record: &Value,
    source: impl FnOnce(Option<&mut Publication>) -> Result<T>,
) -> Result<T> {
    let Some(key) = Key::at(root, path) else {
        return source(None);
    };
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if super::effort::picker_entered() {
        return source(None);
    }
    if !enabled(root) {
        return source(None);
    }
    publish(root, &key, Some(record), source)
}
pub(super) fn remove_at<T>(
    root: &Path,
    path: &Path,
    source: impl FnOnce() -> Result<T>,
) -> Result<T> {
    let Some(key) = Key::at(root, path) else {
        return source();
    };
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if super::effort::picker_entered() {
        return source();
    }
    if !enabled(root) {
        return source();
    }
    publish(root, &key, None, |_| source())
}
fn publish<T>(
    root: &Path,
    key: &Key,
    record: Option<&Value>,
    source: impl FnOnce(Option<&mut Publication>) -> Result<T>,
) -> Result<T> {
    let mut retry_wait = None;
    let mut absorbed_wait = None;
    let mut sqlite_retry = false;
    let mut prepare = || -> anyhow::Result<(Store, String, bool)> {
        // An unsupported projection is still a canonical change. Reserve a
        // small unknown intent; never publish it as a display row or absence.
        let (seed, supported) = match record.map(|r| Seed::encode(key, r)).transpose() {
            Ok(seed) => (seed, true),
            Err(_) => (Some("{\"version\":1,\"unavailable\":true}".into()), false),
        };
        // Contention here precedes both the intent and the canonical write.
        let deadline = Instant::now() + Duration::from_millis(50);
        let mut first_busy = None;
        let opened = loop {
            match Store::open(root) {
                Err(error) if error.is::<store::PublisherBusy>() || (!sqlite_retry && sqlite_busy(&error)) => {
                    // Closing the last WAL reader can race the first schema
                    // read. Allow one reopen within the same gate deadline.
                    // Never replay reserve, the source write or settlement.
                    sqlite_retry |= sqlite_busy(&error);
                    let now = Instant::now();
                    first_busy.get_or_insert(now);
                    let remaining = deadline.saturating_duration_since(now);
                    if !remaining.is_zero() {
                        let backoff = remaining.min(Duration::from_millis(2));
                        #[cfg(all(test, unix))]
                        let backoff = tests::publisher_backoff(backoff);
                        std::thread::sleep(backoff);
                    }
                    if Instant::now() >= deadline {
                        break Err(error);
                    }
                }
                result => break result,
            }
        };
        retry_wait = first_busy.map(|started| started.elapsed());
        if opened.is_ok() {
            absorbed_wait = retry_wait;
        }
        let mut store = opened?;
        let id = store.reserve(key, seed.as_deref())?;
        Ok((store, id, supported))
    };
    let prepared = prepare();
    let mut fallback = match &prepared {
        Ok((_, _, true)) => None,
        result => Some(publisher_trace::Gap::mark(
            root,
            store::Index::Shared,
            publisher_trace::Phase::Prepare,
            result.as_ref().err(),
        )),
    };
    let mut publication = Publication::default();
    let witness = (record.is_some() && prepared.as_ref().is_ok_and(|(_, _, supported)| *supported))
        .then_some(&mut publication);
    let result = source(witness);
    if let Ok((mut store, id, supported)) = prepared {
        if result.is_ok() && supported {
            let settled = (|| -> anyhow::Result<()> {
                store.verify()?;
                let stamp = if record.is_some() {
                    Some(publication.prove(&store, key)?)
                } else {
                    let stamp = store.source_stamp(key)?;
                    anyhow::ensure!(stamp.is_none(), "Canonical removal did not settle");
                    None
                };
                store.settle(&id, stamp.as_deref())
            })();
            if let Err(error) = settled {
                fallback = Some(publisher_trace::Gap::mark(
                    root,
                    store::Index::Shared,
                    publisher_trace::Phase::Settle,
                    Some(&error),
                ));
            }
        }
    }
    if let Some(fallback) = fallback {
        fallback.record(root, retry_wait);
    }
    if let Some(wait) = absorbed_wait {
        publisher_trace::absorbed(root, wait, sqlite_retry);
    }
    result
}

// Upstream merge 2026-11-17: the listing index is active on Linux only
// (docs/reference.md: macOS/Windows activation is a separate follow-up).
#[cfg(all(test, not(windows)))]
mod tests;
