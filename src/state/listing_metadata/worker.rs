//! One certificate-aware worker per root. An older resident worker may own
//! the original lease and publish to the compatibility index independently.
use super::*;
use super::accounting::Accounting;
use fs2::FileExt;
use std::{
    process::{Command, Stdio},
    thread,
};

const LEGACY_LEASE: &str = "worker.lock";
const COVERAGE_LEASE: &str = "certified-worker.lock";
const ATTEMPT: &str = "certified-attempt.json";
const CENSUS_BURST: Duration = Duration::from_millis(12);

fn directory(root: &Path) -> anyhow::Result<Directory> {
    let parent = checked(Directory::open(&crate::platform::canonical(root)?))?;
    let dir = checked(parent.child("listing-metadata"))?;
    checked(parent.verify())?;
    Ok(dir)
}
fn take(directory: &Directory, name: &str) -> anyhow::Result<Option<storage::Guard>> {
    let file = checked(directory.open_private_lock(name))?;
    match file.try_lock_exclusive() {
        Ok(()) => Ok(Some(storage::Guard::held(file))),
        Err(e) if crate::platform::lock_contended(&e) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

// Both status and launch probes briefly take the worker's lease. A child
// racing one of them must still be able to start. Only the detached worker
// waits, on the same validated file. All callers keep their nonblocking probes.
fn claim_lease(coverage: &Directory, until: Instant) -> anyhow::Result<Option<storage::Guard>> {
    let file = checked(coverage.open_private_lock(COVERAGE_LEASE))?;
    checked(storage::lock_open_until(file, until))
}

pub(super) fn running(root: &Path) -> bool {
    let inspect = || -> anyhow::Result<bool> {
        let root = checked(Directory::open(&crate::platform::canonical(root)?))?;
        let dir = coverage::directory(&root, false)?;
        let Some(file) = checked(dir.read_private_optional(COVERAGE_LEASE))? else {
            return Ok(false);
        };
        match file.try_lock_exclusive() {
            Ok(()) => Ok(false),
            Err(e) if crate::platform::lock_contended(&e) => Ok(true),
            Err(e) => Err(e.into()),
        }
    };
    inspect().unwrap_or(false)
}
pub(in crate::state) fn request(root: &Path) {
    if !changes::qualified() || !enabled(root) {
        return;
    }
    let launch = || -> anyhow::Result<()> {
        let root = checked(Directory::open(&crate::platform::canonical(root)?))?;
        let dir = coverage::directory(&root, true)?;
        let Some(_launch) = take(&dir, "launch.lock")? else {
            return Ok(());
        };
        let attempt = checked(dir.read_private_optional(ATTEMPT))?;
        if let Some(file) = attempt {
            use std::io::Read;
            let mut bytes = Vec::new();
            file.take(4097).read_to_end(&mut bytes)?;
            if let Ok(value) = serde_json::from_slice::<Value>(&bytes) {
                let age = now() - value["at"].as_f64().unwrap_or(0.0);
                if (0.0..2.0).contains(&age) {
                    return Ok(());
                }
            }
        }
        // A recent request has already started a child. Probing the lease
        // before that child takes it can make the child lose admission.
        let Some(probe) = take(&dir, COVERAGE_LEASE)? else {
            return Ok(());
        };
        checked(dir.replace_file(ATTEMPT, format!("{{\"at\":{}}}\n", now()).as_bytes()))?;
        checked(root.verify())?;
        let mut command = Command::new(std::env::current_exe()?);
        for (key, _) in
            std::env::vars_os().filter(|(key, _)| key.to_string_lossy().starts_with("HGS_"))
        {
            command.env_remove(key);
        }
        command
            .args(["__state", "listing-metadata-worker"])
            .env("HGS_STATE_DIR", &root.path)
            .current_dir(&root.path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        drop(probe);
        let mut child = crate::platform::spawn_detached(&mut command)?;
        thread::spawn(move || {
            let _ = child.wait();
        });
        Ok(())
    };
    let _ = launch();
}

/// Keep the common mutation fence usable when no older publisher is present.
/// Legacy discovery is only needed to settle abandoned advisory intents.
/// A verified empty cache can also spare the census a second open.
fn maintain_shared(
    root: &Path,
    work: &mut Option<repair::Background>,
    #[cfg(target_os = "macos")] idle: &mut Option<Connection>,
) -> anyhow::Result<bool> {
    let read = Store::read(root).and_then(|store| {
        let flags = store.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM intents), NOT EXISTS(SELECT 1 FROM sources)",
            [], |row| Ok((row.get::<_, bool>(0)?, row.get::<_, bool>(1)?)),
        )?;
        // On Darwin, closing the last connection between hooks repeatedly
        // checkpoints and recreates the shared WAL under the writer gate.
        // Hand off to each fresh verified reader only after ending its
        // transaction. Never reuse this handle for reads or hold a snapshot.
        #[cfg(target_os = "macos")]
        {
            *idle = (store.db.execute_batch("ROLLBACK").is_ok() && store.db.is_autocommit())
                .then_some(store.db);
        }
        Ok(flags)
    });
    #[cfg(target_os = "macos")]
    if read.is_err() {
        *idle = None;
    }
    if let Ok((false, empty)) = read {
        *work = None;
        return Ok(empty);
    }
    let Some(_legacy) = take(&directory(root)?, LEGACY_LEASE)? else {
        *work = None;
        return Ok(false);
    };
    match read {
        Err(error) if error.is::<PublicationPending>() => {
            if let Err(error) = Store::open(root) {
                Store::recover(root, store::Index::Shared, &error)?;
            }
        }
        Ok((true, _)) | Err(_) => {
            repair::settle_abandoned(root, work)?;
        }
        Ok((false, _)) => (),
    }
    Ok(false)
}
fn status(root: &Path, index: store::Index, state: &str, reason: &str, accounting: &Accounting) {
    let write = || -> anyhow::Result<()> {
        let dir = index.directory(directory(root)?)?;
        let mut value = json!({
            "version":1, "state":state, "reason":reason.chars().take(512).collect::<String>(),
            "at":now(), "accounting":accounting,
        });
        let mut bytes = format!("{value}\n");
        if bytes.len() > 4096 {
            // Escaping a long error can exhaust the status reader's budget.
            value.as_object_mut().unwrap().remove("accounting");
            bytes = format!("{value}\n");
        }
        checked(dir.replace_file("worker-status.json", bytes.as_bytes()))
    };
    let _ = write();
}

fn reconcile_ready(root: &Path, reconciliation: &mut reconcile::Reconcile) {
    if let Ok(Some(_legacy)) = directory(root).and_then(|dir| take(&dir, LEGACY_LEASE)) {
        // This optional work owns no display transaction or gate.
        let _ = reconciliation.step(root);
    }
}

pub(in crate::state) fn entry() -> Result<i32> {
    let run = || -> anyhow::Result<i32> {
        anyhow::ensure!(
            changes::qualified(),
            "Indexed session listing is not qualified on this platform"
        );
        let selected = root();
        let root = checked(Directory::open(&crate::platform::canonical(&selected)?))?;
        let coverage = coverage::directory(&root, true)?;
        let until = Instant::now() + Duration::from_millis(250);
        let Some(_lease) = claim_lease(&coverage, until)? else {
            return Ok(0);
        };
        let executable = std::env::current_exe()?;
        let binary = crate::platform::FileIdentity::at(&executable)
            .ok()
            .map(|v| v.0);
        if binary.is_none() {
            return Ok(0);
        }
        let index = store::Index::Certified;
        let mut work: Option<repair::Background> = None;
        #[cfg(target_os = "macos")]
        let mut idle = None;
        #[cfg(target_os = "macos")]
        let mut active = Instant::now();
        let mut compatibility = None;
        #[cfg(target_os = "macos")]
        let mut shared_reader = None;
        let mut reconciliation = reconcile::Reconcile::default();
        let mut census_pause = Instant::now();
        let mut empty_cache = false;
        let mut last_state = String::new();
        let mut accounting = Accounting::new();
        let mut dirty = false;
        let mut last_status = Instant::now();
        let profile = std::env::var_os("ZERUS_WATCH_PROFILE").is_some();
        if profile {
            accounting.profile(None);
        }
        loop {
            checked(root.verify())?;
            checked(coverage.verify())?;
            if crate::platform::canonical(&selected).ok().as_ref() != Some(&root.path)
                || !enabled(&root.path)
                || crate::platform::FileIdentity::at(&executable)
                    .ok()
                    .map(|v| v.0)
                    != binary
            {
                return Ok(0);
            }
            // Reuse a negative hint only between productive slices of the
            // same short burst. A new writer then costs a raw binding read.
            // Publication still checks the current canonical mutation fence.
            let shared = if empty_cache && census_pause.elapsed() < CENSUS_BURST {
                Ok(true)
            } else {
                maintain_shared(
                    &root.path, &mut compatibility,
                    #[cfg(target_os = "macos")]
                    &mut shared_reader,
                )
            };
            #[cfg(target_os = "macos")]
            let observation = {
                let previous = idle.take();
                let quiet = work.as_ref().filter(|w| !empty_cache && shared.is_ok()
                    && compatibility.is_none() && w.quiet());
                let sample = quiet.and_then(|_| IdlePublication::after_activity(&root.path, active, Instant::now()));
                if let Some((background, old)) = quiet.zip(previous)
                    .filter(|(_, old)| sample.as_ref().is_some_and(|new| new.quiet_since(old)))
                {
                    // Skip only the certified writer. No event was consumed.
                    // Continue compatibility, reconciliation and native waits.
                    idle = Some(old);
                    reconcile_ready(&root.path, &mut reconciliation);
                    background.wait_for_activity();
                    census_pause = Instant::now();
                    continue;
                }
                sample
            };
            let skip_seeds = shared.unwrap_or(false);
            empty_cache = false;
            match repair::background_with_hint(&root.path, index, &mut work, skip_seeds) {
                Ok(stats) => {
                    #[cfg(target_os = "macos")]
                    if !stats.complete || stats.published_cut.is_some() || stats.wal_busy {
                        active = Instant::now();
                    }
                    anyhow::ensure!(
                        stats.entries <= 256
                            && stats.rows <= 128
                            && stats.bytes <= 16 << 20
                            && stats.seed_bytes <= 512 << 10,
                        "Metadata worker step exceeded its bound"
                    );
                    if stats.continuing {
                        // This was an incomplete native drain. No new
                        // publication or census has started.
                        thread::yield_now();
                        continue;
                    }
                    dirty |= stats.started.is_some() || stats.cloned_rows != 0;
                    accounting.record(&stats);
                    if profile && stats.published_cut.is_some() {
                        accounting.profile(stats.published_cut.as_ref());
                    }
                    let state = if stats.complete {
                        "ready"
                    } else if stats.done {
                        "unavailable"
                    } else {
                        "building"
                    };
                    // A small generation can complete in one ready -> ready
                    // slice. Coalesce those samples without writing per event.
                    if last_state != state || (dirty && last_status.elapsed() >= Duration::from_secs(30)) {
                        status(&root.path, index, state, "", &accounting);
                        last_status = Instant::now();
                        dirty = false;
                        last_state = state.into();
                    }
                    if stats.complete {
                        #[cfg(target_os = "macos")]
                        if stats.done && !stats.wal_busy && stats.published_cut.is_none()
                            && stats.entries == 0 && work.as_ref().is_some_and(repair::Background::quiet)
                        {
                            idle = observation;
                        }
                        reconcile_ready(&root.path, &mut reconciliation);
                    }
                    // A resident stream closes its gap before each new cut.
                    // Idle polling is fixed-size native metadata, never a census.
                    if !stats.done && !stats.complete && stats.entries != 0
                        && census_pause.elapsed() < CENSUS_BURST
                    {
                        // The slice already committed and released its writer
                        // gate. Yield between short productive slices. Empty
                        // slices (including contention) always back off.
                        empty_cache = skip_seeds;
                        thread::yield_now();
                        continue;
                    }
                    if let Some(background) = work.as_ref().filter(|_| stats.complete && !stats.wal_busy) {
                        background.wait_for_activity();
                    } else {
                        thread::sleep(Duration::from_millis(if stats.wal_busy {
                            50
                        } else if stats.done {
                            2000
                        } else {
                            1
                        }));
                    }
                    census_pause = Instant::now();
                }
                Err(error) => {
                    // The writer gate can clear after maintain_shared tried
                    // it, leaving the first Certified step waiting on Shared.
                    let pending = publication_pending(&error);
                    if last_state != "unavailable" || !pending {
                        let _ = gap_at(&root.path, index);
                        status(&root.path, index, "unavailable", &public_index_error(&error), &accounting);
                    }
                    last_state = "unavailable".into();
                    work = None;
                    thread::sleep(Duration::from_millis(if pending { 20 } else { 2000 }));
                }
            }
        }
    };
    run().map_err(|e| e.to_string())
}

#[cfg(all(test, target_os = "macos"))]
#[test]
fn shared_reader_keeps_the_wal_without_pinning_a_snapshot_or_writer() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let dir = checked(Directory::open(&root)).unwrap();
    let cache = checked(dir.ensure_child("listing-metadata")).unwrap();
    cache.replace_file("enabled", b"1\n").unwrap();
    drop(Store::open(&root).unwrap());
    let mut work = None;
    let mut idle = None;
    for _ in 0..2 {
        assert!(maintain_shared(&root, &mut work, &mut idle).unwrap());
        assert!(idle.as_ref().unwrap().is_autocommit());
        let writer = Store::open(&root).unwrap();
        assert!(writer.checkpoint().unwrap());
        writer.db.execute("UPDATE meta SET serial=serial+1 WHERE id=1", []).unwrap();
        drop(writer);
        assert!(cache.path.join("index.sqlite3-wal").metadata().unwrap().len() > 0);
    }
    // Refuse the next read while another worker owns recovery.
    let _legacy = take(&cache, LEGACY_LEASE).unwrap().unwrap();
    cache.replace_file("disabled", b"1\n").unwrap();
    assert!(!maintain_shared(&root, &mut work, &mut idle).unwrap());
    assert!(idle.is_none());
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn a_status_probe_does_not_cost_the_worker_its_only_launch() {
    let temp = tempfile::tempdir().unwrap();
    let root = Directory::open(&temp.path().canonicalize().unwrap()).unwrap();
    let coverage = coverage::directory(&root, true).unwrap();
    drop(coverage.open_private_lock(COVERAGE_LEASE).unwrap());
    // Match running(): a read-only descriptor briefly owns the exclusive lock.
    let probe = coverage.read_private(COVERAGE_LEASE).unwrap();
    probe.try_lock_exclusive().unwrap();
    assert!(claim_lease(&coverage, Instant::now()).unwrap().is_none());
    let release = thread::spawn(move || {
        thread::sleep(Duration::from_millis(30));
        FileExt::unlock(&probe).unwrap();
    });
    let lease = claim_lease(&coverage, Instant::now() + Duration::from_secs(2)).unwrap();
    release.join().unwrap();
    let _worker = lease.expect("the first worker must survive a short status probe");
    assert!(running(&root.path));
    assert!(claim_lease(&coverage, Instant::now()).unwrap().is_none());
}
