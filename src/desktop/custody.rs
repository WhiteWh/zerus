//! Private inherited-lock custody. All file/kernel I/O runs in a bounded worker;
//! the actor alone commits its exact terminal ticket's resource release.
use super::store::Location;
use crate::platform;
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    sync::Arc,
};
use zerus_desktop_ledger::operations::{
    custody::{Birth, FileIdentity, Prepared, Record},
    Ticket,
};

#[cfg(any(target_os = "linux", target_os = "macos"))]
use {std::os::unix::fs::MetadataExt, zerus_client_core::run::custody::InheritedLock};

const DIRECTORY: &str = "operation-custody";

#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows::inspect;
#[cfg(windows)]
pub(super) use windows::prepare;
#[cfg(windows)]
use zerus_client_core::run::custody::InheritedLock;

#[cfg(unix)]
fn local(file: &fs::File) -> Result<()> {
    use std::os::fd::AsRawFd;
    let mut info = std::mem::MaybeUninit::<libc::statfs>::uninit();
    ensure!(
        unsafe { libc::fstatfs(file.as_raw_fd(), info.as_mut_ptr()) } == 0,
        "custody filesystem unavailable"
    );
    let info = unsafe { info.assume_init() };
    #[cfg(target_os = "linux")]
    let supported = [
        libc::EXT4_SUPER_MAGIC,
        libc::BTRFS_SUPER_MAGIC,
        libc::XFS_SUPER_MAGIC,
        libc::TMPFS_MAGIC,
        libc::OVERLAYFS_SUPER_MAGIC,
    ]
    .contains(&info.f_type);
    #[cfg(target_os = "macos")]
    let supported = info.f_flags & libc::MNT_LOCAL as u32 != 0;
    ensure!(
        supported,
        "custody needs a supported local flock filesystem"
    );
    Ok(())
}
#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Header {
    version: u32,
    configuration: String,
    ticket_sha256: String,
    attempt_id: String,
    service_epoch: String,
}
fn header(location: &Location, ticket: &Ticket) -> Result<Vec<u8>> {
    Ok(serde_json::to_vec(&Header {
        version: 1,
        configuration: location.configuration.clone(),
        ticket_sha256: ticket.fingerprint()?,
        attempt_id: ticket.attempt_id.clone(),
        service_epoch: ticket.service_epoch.clone(),
    })?)
}
fn directory(location: &Location) -> Result<std::path::PathBuf> {
    location.check_existing()?;
    ensure!(
        platform::verify_private(&location.root, platform::Private::Directory)?,
        "custody state is unavailable"
    );
    Ok(location.root.join(DIRECTORY))
}
fn filename(ticket: &Ticket) -> Result<String> {
    ticket.fingerprint()?; // validates canonical attempt and all other identities
    Ok(format!("{}.lock", ticket.attempt_id))
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn identity(file: &fs::File, bytes: &[u8]) -> Result<FileIdentity> {
    ensure!(
        platform::verify_private_file(file)?,
        "custody file is not private"
    );
    let metadata = file.metadata()?;
    ensure!(
        metadata.len() == bytes.len() as u64 && bytes.len() <= 4096,
        "custody file changed"
    );
    Ok(FileIdentity {
        device: metadata.dev(),
        inode: metadata.ino(),
        changed: metadata.ctime(),
        changed_ns: metadata.ctime_nsec(),
        bytes: metadata.len(),
        sha256: format!("{:x}", Sha256::digest(bytes)),
    })
}

/// Future admitted worker preparation only; no executable API calls this yet.
/// The resulting record must be committed atomically with reservation before
/// spawning. An uncommitted file is left private and is never reused or deleted.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn prepare(
    location: &Location,
    ticket: &Ticket,
) -> Result<(Prepared, Arc<InheritedLock>)> {
    let dir = directory(location)?;
    // Owner-only at creation, and an existing owned folder that only inherits
    // a wider ACL is made private in place (#569).
    platform::owner_only_dir(&dir)?;
    ensure!(
        crate::private_stores::ensure(&dir, platform::Private::Directory)?,
        "custody folder is not private"
    );
    local(&fs::File::open(&dir)?)?;
    let mut options = fs::OpenOptions::new();
    platform::private_open(options.read(true).write(true).create_new(true));
    platform::no_follow(&mut options);
    let mut file = options.open(dir.join(filename(ticket)?))?;
    let lock = InheritedLock::try_lock(file.try_clone()?)?;
    let bytes = header(location, ticket)?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    platform::sync_dir(&dir)?;
    platform::sync_dir(&location.root)?;
    let pid = std::process::id();
    let service = platform::process_identity(pid).context("service birth unavailable")?;
    let prepared = Prepared {
        version: 1,
        configuration: location.configuration.clone(),
        ticket: ticket.clone(),
        boot: boot()?,
        service: Birth {
            pid,
            birth: service.birth,
        },
        file: identity(&file, &bytes)?,
    };
    prepared.validate()?;
    Ok((prepared, lock))
}

#[cfg(target_os = "linux")]
#[cfg_attr(not(test), allow(dead_code))]
fn boot() -> Result<String> {
    let mut bytes = Vec::new();
    fs::File::open("/proc/sys/kernel/random/boot_id")?
        .take(129)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= 128, "boot identity unavailable");
    let value = std::str::from_utf8(&bytes)?.trim();
    ensure!(
        uuid::Uuid::parse_str(value)?.to_string() == value,
        "boot identity unavailable"
    );
    Ok(value.into())
}
#[cfg(target_os = "macos")]
#[cfg_attr(not(test), allow(dead_code))]
fn boot() -> Result<String> {
    let mut bytes = [0u8; 129];
    let mut size = bytes.len();
    ensure!(
        unsafe {
            libc::sysctlbyname(
                c"kern.bootsessionuuid".as_ptr(),
                bytes.as_mut_ptr().cast(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        } == 0
            && size > 0
            && size <= 128,
        "boot identity unavailable"
    );
    let value = std::str::from_utf8(&bytes[..size])?.trim_end_matches('\0');
    uuid::Uuid::parse_str(value)?;
    Ok(value.into())
}

pub(super) enum Observation {
    Released {
        record: Box<Record>,
        // Held through the actor's exact drain commit, never serialized.
        _lock: Arc<InheritedLock>,
    },
    Held,
    Unavailable,
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn inspect(location: &Location, record: &Record) -> Result<Observation> {
    record.prepared.validate()?;
    ensure!(
        record.prepared.configuration == location.configuration,
        "custody configuration changed"
    );
    let dir = directory(location)?;
    ensure!(
        platform::verify_private(&dir, platform::Private::Directory)?,
        "custody folder is unavailable"
    );
    let path = dir.join(filename(&record.prepared.ticket)?);
    let mut options = fs::OpenOptions::new();
    platform::no_follow(options.read(true));
    let mut file = options.open(&path)?;
    local(&file)?;
    ensure!(
        platform::verify_private_file(&file)?,
        "custody file is unavailable"
    );
    let before = file.metadata()?;
    ensure!(before.len() <= 4096, "custody file exceeds bound");
    let mut bytes = Vec::new();
    (&mut file).take(4097).read_to_end(&mut bytes)?;
    ensure!(
        identity(&file, &bytes)? == record.prepared.file
            && bytes == header(location, &record.prepared.ticket)?,
        "custody file changed"
    );
    let lock = match InheritedLock::try_lock(file) {
        Ok(lock) => lock,
        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
            return Ok(Observation::Held)
        }
        Err(error) => return Err(error.into()),
    };
    let now = fs::symlink_metadata(path)?;
    ensure!(
        now.dev() == before.dev()
            && now.ino() == before.ino()
            && now.ctime() == before.ctime()
            && now.ctime_nsec() == before.ctime_nsec(),
        "custody path changed"
    );
    Ok(Observation::Released {
        record: Box::new(record.clone()),
        _lock: lock,
    })
}

/// No file is created, repaired, renamed, unlocked or deleted by inspection.
/// Boot/PID diagnostics never substitute for an acquired exact existing lock.
pub(super) fn probe(location: &Location, record: &Record) -> Observation {
    inspect(location, record).unwrap_or(Observation::Unavailable)
}

use std::{
    sync::mpsc,
    time::{Duration, Instant},
};
use zerus_desktop_ledger::operations;

pub(super) struct Recovery {
    #[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
    probe_worker: Option<std::thread::JoinHandle<()>>,
    pending: Option<(Ticket, mpsc::Receiver<(Observation, &'static str)>)>,
    next: Instant,
    status: serde_json::Value,
}
impl Default for Recovery {
    fn default() -> Self {
        Self {
            #[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
            probe_worker: None,
            pending: None,
            next: Instant::now(),
            status: serde_json::json!({"supported":true,"state":"idle"}),
        }
    }
}
impl Recovery {
    #[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
    pub fn retry_now(&mut self) {
        self.next = Instant::now();
    }
    #[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
    pub fn probe_finished(&self) -> bool {
        self.pending.is_some()
            && self
                .probe_worker
                .as_ref()
                .is_some_and(|worker| worker.is_finished())
    }
    pub fn status(&self) -> serde_json::Value {
        self.status.clone()
    }
    pub fn tick(&mut self, location: &Location, db: &mut rusqlite::Connection) -> Result<()> {
        if let Some((ticket, receiver)) = &self.pending {
            let result = match receiver.try_recv() {
                Ok(value) => value,
                Err(mpsc::TryRecvError::Empty) => return Ok(()),
                Err(mpsc::TryRecvError::Disconnected) => (Observation::Unavailable, "unavailable"),
            };
            self.status["helper_state"] = result.1.into();
            self.status["state"] = match &result.0 {
                Observation::Released { record, .. } => {
                    let current = operations::custody::record(db, ticket)?;
                    ensure!(
                        current.as_ref() == Some(record.as_ref()),
                        "custody recovery binding changed"
                    );
                    operations::drained(
                        db,
                        ticket,
                        operations::VerifiedDrain::from_owned_resources(true, true, true, true)?,
                    )?;
                    "released"
                }
                Observation::Held => "held",
                Observation::Unavailable => "unavailable",
            }
            .into();
            // The acquired proof guard stays live through the exact SQL update.
            drop(result);
            self.pending = None;
            self.next = Instant::now() + Duration::from_secs(10);
        }
        if Instant::now() < self.next {
            return Ok(());
        }
        self.next = Instant::now() + Duration::from_secs(10);
        let Some((attempt, record)) = operations::custody::pending(db)? else {
            return Ok(());
        };
        self.status = serde_json::json!({"supported":true,"state":"unavailable","attempt_id":attempt.ticket.attempt_id,
            "helper_pid":record.as_ref().and_then(|r|r.helper.as_ref().map(|h|h.pid)),"helper_state":"unavailable"});
        // Never free a current worker or infer no child from a missing record.
        if attempt.state == "reserved" {
            return Ok(());
        }
        let Some(record) = record else { return Ok(()) };
        let location = Location {
            root: location.root.clone(),
            configuration: location.configuration.clone(),
        };
        let (send, receive) = mpsc::sync_channel(1);
        let _worker = std::thread::Builder::new()
            .name("desktop-custody".into())
            .spawn(move || {
                #[cfg(unix)]
                let state = record
                    .helper
                    .as_ref()
                    .and_then(|h| platform::process_state(h.pid, Some(&h.birth)).ok());
                #[cfg(unix)]
                let state = match state {
                    Some(platform::ProcessState::Running | platform::ProcessState::Stopped) => {
                        "running"
                    }
                    Some(platform::ProcessState::Exited) => "exited",
                    None => "unavailable",
                };
                #[cfg(windows)]
                let state = match record.helper.as_ref() {
                    Some(helper) => match platform::process_start_time(helper.pid) {
                        Some(start) if start == helper.birth => "running",
                        Some(_) => "exited",
                        None => "unavailable",
                    },
                    None => "unavailable",
                };
                let _ = send.send((probe(&location, &record), state));
            })?;
        #[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
        {
            self.probe_worker = Some(_worker);
        }
        self.pending = Some((attempt.ticket, receive));
        self.status["state"] = "probing".into();
        Ok(())
    }
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
pub(super) fn observe_test_release(
    location: &Location,
    record: &Record,
    held: Arc<InheritedLock>,
    delayed_release: bool,
    check_held: impl Fn(),
) -> Observation {
    use std::os::fd::{AsRawFd, FromRawFd};

    // An unrelated fork can retain the same open-file description until
    // exec closes it, even after the parent's only Arc has been dropped.
    // Duplicate only this fd so the control cannot hold another test's
    // descriptors. Its worker closes it only after a real Held probe.
    let inherited = delayed_release.then(|| {
        let fd = unsafe { libc::fcntl(held.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 3) };
        assert!(
            fd >= 0,
            "duplicate custody: {}",
            std::io::Error::last_os_error()
        );
        // SAFETY: fcntl returned a new descriptor owned by this control.
        unsafe { std::fs::File::from_raw_fd(fd) }
    });
    let references = std::sync::Arc::strong_count(&held);
    let descriptor = held.as_raw_fd();
    assert_eq!(references, 1);
    drop(held);
    std::thread::scope(|scope| {
        let (release, gate) = std::sync::mpsc::sync_channel(1);
        let worker = inherited.map(|file| {
            scope.spawn(move || {
                // A failed assertion must still let the scoped worker join.
                let _ = gate.recv_timeout(Duration::from_secs(8));
                drop(file);
            })
        });
        let mut release = worker.as_ref().map(|_| release);
        let until = Instant::now() + Duration::from_secs(8);
        let observed = loop {
            let observed = probe(location, record);
            match &observed {
                Observation::Released { record: released, .. } => {
                    assert_eq!(released.as_ref(), record);
                    break observed;
                }
                Observation::Held => {
                    check_held();
                    assert!(Instant::now() < until,
                        "after drop: observation=Held; original_holder={record:?}; parent_references={references}; dropped_fd={descriptor}");
                    if let Some(release) = release.take() {
                        release.send(()).unwrap();
                    }
                    std::thread::sleep(Duration::from_millis(2));
                }
                Observation::Unavailable => panic!(
                    "after drop: observation=Unavailable; original_holder={record:?}; parent_references={references}; dropped_fd={descriptor}"),
            }
        };
        assert!(
            release.is_none(),
            "an inherited descriptor must keep custody Held"
        );
        if let Some(worker) = worker {
            worker.join().unwrap();
        }
        observed
    })
}

#[cfg(all(test, unix))]
mod tests;

/// Give a real child its own copy so actor tests observe kernel release after
/// the executor has returned, even when the GUI has already disconnected.
#[cfg(all(test, windows))]
pub(super) fn test_holder(lock: &InheritedLock, release: &std::path::Path) -> std::process::Child {
    use std::process::{Command, Stdio};
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "desktop::custody::wait_for_release", "--ignored"])
        .env("ZERUS_TEST_CUSTODY_RELEASE", release)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    if let Err(error) = lock.duplicate_into(&child) {
        let _ = child.kill();
        let _ = child.wait();
        panic!("test custody transfer failed: {error}");
    }
    child
}

#[cfg(all(test, windows))]
#[test]
#[ignore = "isolated test holder only"]
fn wait_for_release() {
    use std::time::{Duration, Instant};
    let release = std::path::PathBuf::from(std::env::var_os("ZERUS_TEST_CUSTODY_RELEASE").unwrap());
    let until = Instant::now() + Duration::from_secs(15);
    while !release.exists() {
        assert!(Instant::now() < until, "test holder was never released");
        std::thread::sleep(Duration::from_millis(10));
    }
}
