//! The staging and input-custody directories of reference originals, and the
//! one preparation that turns staged attachments into an exact input
//! (zerus-5wmh.66.4.4.2, under G1's boundary).
//!
//! Both directories live under this service's own desktop state root and are
//! held open from startup. Every open, create and delete is anchored on a held
//! directory, with `O_NOFOLLOW|O_NONBLOCK|O_CLOEXEC` at open, never a later
//! fixup on Unix. Windows uses pinned private directories and deletes by
//! verified handle. Unix requires a directory `0700` of this user,
//! a regular file `0600` of this user with exactly one link. A replaced
//! directory, an unsafe mode, another owner, a special file or a hard link is
//! refused, never followed or repaired.
//!
//! Staged attachments are disposable COPIES: the client's draft keeps the
//! original attachments, so removing a staged copy never loses user data. The
//! custody input is the exact stdin of one admitted original. It is created
//! once (`O_EXCL`), synced, then read only through the handle kept here; it is
//! never reopened by name for execution and never overwritten.
// Preparation runs on a bounded worker and its caller lands with the runtime
// integration; until then only the tests use it.
#![cfg_attr(not(test), allow(dead_code))]
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows::*;
#[cfg(windows)]
pub(super) use windows::{Roots, remove_staged};
#[cfg(unix)]
type Folder = File;
use crate::platform;
use sha2::{Digest, Sha256};
#[cfg(unix)]
use std::ffi::CString;
use std::fs::File;
use std::io::{self, Read, Write};
#[cfg(unix)]
use std::os::fd::{AsRawFd, FromRawFd};
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
#[cfg(unix)]
use std::path::{Path, PathBuf};
use std::time::Instant;
use zerus_client_core::desktop::task_message::Verified;

/// The staging directory's name under the service's desktop state root.
pub(super) const STAGING: &str = "task-message-staging";
/// The input-custody directory's name under the same root.
pub(super) const INPUTS: &str = "task-message-inputs";

/// The staged attachments are missing, unsafe or not this request's.
pub(super) const UNAVAILABLE: &str = "task_message_staging_unavailable";
/// A staged attachment or the rebuilt input is not the original's.
pub(super) const MISMATCH: &str = "task_message_reference_mismatch";
/// The custody input already exists: it is never overwritten.
pub(super) const EXISTS: &str = "task_message_input_exists";
/// Preparation ran past its deadline.
pub(super) const EXPIRED: &str = "task_message_preparation_expired";

/// Test-only preparation delays, by request ID: a permit can then expire, or a
/// writer be revoked, while preparation runs.
#[cfg(all(test, unix))]
pub(super) static DELAYS: std::sync::Mutex<Vec<(String, std::time::Duration)>> =
    std::sync::Mutex::new(Vec::new());

/// Test-only faults after the custody input was published, by request ID.
#[cfg(all(test, unix))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Fault {
    /// Its identity cannot be read: the new file stays.
    Identity,
    /// Its write fails and so does its removal: the new file stays.
    Removal,
    /// The preparing thread panics: the new file stays.
    Panic,
}
#[cfg(all(test, unix))]
pub(super) static FAULTS: std::sync::Mutex<Vec<(String, Fault)>> =
    std::sync::Mutex::new(Vec::new());

/// Test-only points inside one preparation on this thread.
#[cfg(all(test, unix))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Point {
    /// Right before the custody input is created.
    BeforeCreate,
    /// Right after the custody input was written and synced.
    AfterWrite,
}
#[cfg(all(test, unix))]
type Hook = Box<dyn FnOnce()>;
#[cfg(all(test, unix))]
thread_local! {
    pub(super) static HOOKS: std::cell::RefCell<Vec<(Point, Hook)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}
#[cfg(all(test, unix))]
fn hook(point: Point) {
    let hook = HOOKS.with(|hooks| {
        let mut hooks = hooks.borrow_mut();
        let found = hooks.iter().position(|(at, _)| *at == point);
        found.map(|n| hooks.remove(n).1)
    });
    if let Some(hook) = hook {
        hook();
    }
}

/// A device and inode: what a name must still denote.
pub(super) type Identity = (u64, u64);

#[cfg(unix)]
fn identity(file: &File) -> io::Result<Identity> {
    let metadata = file.metadata()?;
    Ok((metadata.dev(), metadata.ino()))
}

/// One path component, never `.`, `..` or anything with a separator.
#[cfg(unix)]
fn component(name: &str) -> io::Result<CString> {
    if name.is_empty() || name == "." || name == ".." || name.contains('/') {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    CString::new(name).map_err(|_| io::ErrorKind::InvalidInput.into())
}

/// `openat` relative to a held directory, with the flags at open.
#[cfg(unix)]
fn open_at(parent: &File, name: &str, flags: libc::c_int, mode: libc::mode_t) -> io::Result<File> {
    let name = component(name)?;
    // SAFETY: the parent is a held descriptor and the name one NUL-free
    // component; the new descriptor is owned by the returned File.
    let fd = unsafe {
        libc::openat(
            parent.as_raw_fd(),
            name.as_ptr(),
            flags | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC,
            libc::c_uint::from(mode),
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: openat returned a new owned descriptor.
    Ok(unsafe { File::from_raw_fd(fd) })
}

#[cfg(unix)]
fn unlink_at(parent: &File, name: &str, flags: libc::c_int) -> io::Result<()> {
    let name = component(name)?;
    // SAFETY: as in `open_at`; unlinkat creates no descriptor.
    if unsafe { libc::unlinkat(parent.as_raw_fd(), name.as_ptr(), flags) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// A held owner-only directory under the service root.
#[cfg(unix)]
pub(super) struct Held {
    path: PathBuf,
    file: File,
    identity: Identity,
}
#[cfg(unix)]
impl Held {
    /// Creates the directory `0700` if it is missing, then holds it. An
    /// existing one must already be a private directory of this user.
    fn open(root: &File, root_path: &Path, name: &str) -> io::Result<Self> {
        let c = component(name)?;
        // SAFETY: as in `open_at`.
        if unsafe { libc::mkdirat(root.as_raw_fd(), c.as_ptr(), 0o700) } < 0 {
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::AlreadyExists {
                return Err(error);
            }
        }
        let file = open_at(root, name, libc::O_RDONLY | libc::O_DIRECTORY, 0)?;
        if !platform::verify_private_directory(&file)? {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(Self {
            path: root_path.join(name),
            identity: identity(&file)?,
            file,
        })
    }
    pub(super) fn path(&self) -> &Path {
        &self.path
    }
    fn sync(&self) -> io::Result<()> {
        self.file.sync_all()
    }
}

/// The two held directories of this service.
#[cfg(unix)]
pub(super) struct Roots {
    root: File,
    root_path: PathBuf,
    pub(super) staging: Held,
    pub(super) inputs: Held,
}
#[cfg(unix)]
impl Roots {
    /// Holds (creating if missing) both directories under `root`, which must
    /// itself be a private directory of this user.
    pub(super) fn open(root: &Path) -> io::Result<Self> {
        use std::os::unix::fs::OpenOptionsExt;
        let held = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(root)?;
        if !platform::verify_private_directory(&held)? {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let staging = Held::open(&held, root, STAGING)?;
        let inputs = Held::open(&held, root, INPUTS)?;
        held.sync_all()?;
        Ok(Self {
            root: held,
            root_path: root.into(),
            staging,
            inputs,
        })
    }
    /// Whether both names still denote the held, still private directories.
    pub(super) fn current(&self) -> bool {
        [&self.staging, &self.inputs].into_iter().all(|held| {
            let name = held.path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            open_at(&self.root, name, libc::O_RDONLY | libc::O_DIRECTORY, 0)
                .and_then(|file| identity(&file))
                .is_ok_and(|now| now == held.identity)
                && platform::verify_private_directory(&held.file).unwrap_or(false)
        }) && std::fs::symlink_metadata(&self.root_path)
            .is_ok_and(|m| (m.dev(), m.ino()) == identity(&self.root).unwrap_or((0, 0)))
    }
}

/// The exact stdin of one admitted original, held through its own handle,
/// with the one invocation it belongs to.
pub(super) struct Input {
    /// The read-write descriptor that wrote it. It is never handed to a
    /// child: the child's stdin is a pipe, fed through positioned reads.
    pub(super) file: File,
    pub(super) identity: Identity,
    pub(super) bytes: u64,
    pub(super) sha256: String,
    /// The original call's arguments.
    pub(super) args: Vec<String>,
    /// The original call's deadline, as the direct path's.
    pub(super) timeout: std::time::Duration,
}

/// One prepared reference original.
pub(super) struct Prepared {
    pub(super) input: Input,
    /// The staged copies it read, by name, each still open: while a copy is
    /// held its inode cannot be reused, so a recreated file under its name is
    /// never taken for it at removal.
    pub(super) staged: Vec<(String, File)>,
}

#[cfg(unix)]
fn read_file(dir: &File, name: &str) -> io::Result<File> {
    open_at(dir, name, libc::O_RDONLY | libc::O_NOCTTY, 0)
}

/// Reads one staged attachment: a private regular file of exactly `size`
/// bytes whose digest is `sha256`.
fn staged(dir: &Folder, sha256: &str, size: u64) -> Result<(Vec<u8>, File), &'static str> {
    let mut file =
        read_file(dir, sha256).map_err(|_| UNAVAILABLE)?;
    if !platform::verify_private_file(&file).unwrap_or(false) {
        return Err(UNAVAILABLE);
    }
    if file.metadata().map_err(|_| UNAVAILABLE)?.len() != size {
        return Err(MISMATCH);
    }
    let mut bytes = Vec::with_capacity(size as usize);
    (&mut file)
        .take(size + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| UNAVAILABLE)?;
    if bytes.len() as u64 != size || format!("{:x}", Sha256::digest(&bytes)) != sha256 {
        return Err(MISMATCH);
    }
    Ok((bytes, file))
}

/// The one preparation of a reference original: reads its staged copies from
/// `<staging>/<request_id>/<sha256>`, rebuilds the exact call, then creates
/// and syncs `<inputs>/<request_id>` once with the complete stdin. Nothing
/// is admitted here, and no child starts. Any refusal before the custody
/// input exists leaves nothing behind; a refusal after it was created removes
/// exactly that new file.
pub(super) fn prepare(
    roots: &Roots,
    verified: &Verified,
    deadline: Instant,
) -> Result<Prepared, &'static str> {
    let expired = || Instant::now() >= deadline;
    #[cfg(all(test, unix))]
    {
        let delay = DELAYS
            .lock()
            .unwrap()
            .iter()
            .find(|(id, _)| *id == verified.plan.request_id)
            .map(|(_, delay)| *delay);
        if let Some(delay) = delay {
            std::thread::sleep(delay);
        }
    }
    if !roots.current() {
        return Err(UNAVAILABLE);
    }
    let request = &verified.plan.request_id;
    #[cfg(windows)]
    let dir = roots.staging.file.folder(request, false).map_err(|_| UNAVAILABLE)?;
    #[cfg(unix)]
    let dir = open_at(
        &roots.staging.file,
        request,
        libc::O_RDONLY | libc::O_DIRECTORY,
        0,
    )
    .map_err(|_| UNAVAILABLE)?;
    #[cfg(unix)]
    if !platform::verify_private_directory(&dir).unwrap_or(false) {
        return Err(UNAVAILABLE);
    }
    let mut blobs = Vec::with_capacity(verified.references.len());
    let mut copies: Vec<(String, File)> = Vec::new();
    for reference in &verified.references {
        if expired() {
            return Err(EXPIRED);
        }
        let (bytes, file) = staged(&dir, &reference.sha256, reference.size)?;
        if !copies.iter().any(|(name, _)| *name == reference.sha256) {
            copies.push((reference.sha256.clone(), file));
        }
        blobs.push(bytes);
    }
    let views: Vec<&[u8]> = blobs.iter().map(Vec::as_slice).collect();
    let call = verified.rebuild(&views)?;
    drop(blobs);
    if Some(call.input.len() as u64) != verified.input_len()
        || format!("{:x}", Sha256::digest(call.input.as_bytes())) != verified.plan.input_sha256
    {
        return Err(MISMATCH);
    }
    #[cfg(all(test, unix))]
    hook(Point::BeforeCreate);
    if !roots.current() {
        return Err(UNAVAILABLE);
    }
    if expired() {
        return Err(EXPIRED);
    }
    #[cfg(unix)]
    let created = open_at(
        &roots.inputs.file,
        request,
        libc::O_RDWR | libc::O_CREAT | libc::O_EXCL,
        0o600,
    );
    #[cfg(windows)]
    let created = roots.inputs.file.create(request);
    let mut file = created.map_err(|error| {
        if error.kind() == io::ErrorKind::AlreadyExists {
            EXISTS
        } else {
            UNAVAILABLE
        }
    })?;
    // From here on the input may outlive a refusal: the caller keeps its
    // reservation until the file is known to be gone.
    #[cfg(all(test, unix))]
    let fault = FAULTS
        .lock()
        .unwrap()
        .iter()
        .find(|(id, _)| id == request)
        .map(|(_, fault)| *fault);
    #[cfg(all(test, unix))]
    if fault == Some(Fault::Identity) {
        return Err(UNAVAILABLE);
    }
    let created = identity(&file).map_err(|_| UNAVAILABLE)?;
    #[cfg(all(test, unix))]
    if fault == Some(Fault::Panic) {
        panic!("injected preparation panic");
    }
    let written = file
        .write_all(call.input.as_bytes())
        .and_then(|()| file.sync_all())
        .and_then(|()| roots.inputs.sync());
    #[cfg(all(test, unix))]
    hook(Point::AfterWrite);
    #[cfg(all(test, unix))]
    let written = match fault {
        Some(Fault::Removal) => Err(io::ErrorKind::Other.into()),
        _ => written,
    };
    if written.is_err() || expired() {
        // Exactly the file this call created, never another one. A failed
        // removal leaves it to the caller's reservation sweep.
        #[cfg(all(test, unix))]
        if fault == Some(Fault::Removal) {
            return Err(UNAVAILABLE);
        }
        let _ = remove_held(roots, request, &file);
        return Err(if written.is_err() {
            UNAVAILABLE
        } else {
            EXPIRED
        });
    }
    let invocation = call.invocation();
    Ok(Prepared {
        input: Input {
            file,
            identity: created,
            bytes: call.input.len() as u64,
            sha256: verified.plan.input_sha256.clone(),
            args: invocation.args,
            timeout: invocation.timeout,
        },
        staged: copies,
    })
}

/// Removes exactly the staged copies a preparation read, each only while its
/// name still denotes the same object as the copy it still holds, then the
/// request's directory if it is empty. Anything else in it stays.
#[cfg(unix)]
pub(super) fn remove_staged(
    roots: &Roots,
    request: &str,
    staged: &[(String, File)],
) -> io::Result<()> {
    let dir = open_at(
        &roots.staging.file,
        request,
        libc::O_RDONLY | libc::O_DIRECTORY,
        0,
    )?;
    for (name, held) in staged {
        let expected = identity(held)?;
        match read_file(&dir, name) {
            Ok(file) if identity(&file)? == expected => unlink_at(&dir, name, 0)?,
            Ok(_) => return Err(io::ErrorKind::InvalidData.into()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    dir.sync_all()?;
    match unlink_at(&roots.staging.file, request, libc::AT_REMOVEDIR) {
        Err(error) if error.raw_os_error() == Some(libc::ENOTEMPTY) => {}
        other => other?,
    }
    roots.staging.sync()
}

/// The exact custody input a removal expects: its recorded identity and the
/// record's immutable size and digest.
pub(super) struct Expected {
    pub(super) identity: Identity,
    pub(super) bytes: u64,
    pub(super) sha256: String,
}

/// The longest one custody-input removal, its read included, may take. It
/// is never renewed after a slow read.
pub(super) const REMOVAL_TIME: std::time::Duration = std::time::Duration::from_secs(10);

/// Test-only points inside one custody-input removal.
#[cfg(all(test, unix))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RemovalPoint {
    /// After the read, before the opened file is checked again.
    Read,
    /// After every check of the opened file, before the name's last check.
    BeforeName,
    /// After the name's last check, right before the deadline's last check
    /// and the unlink.
    BeforeUnlink,
}
/// Test-only removal hooks, by request ID and point, run on the removal
/// worker.
#[cfg(all(test, unix))]
type RemovalHook = Box<dyn FnOnce() + Send>;
#[cfg(all(test, unix))]
pub(super) static REMOVAL_HOOKS: std::sync::Mutex<Vec<(String, RemovalPoint, RemovalHook)>> =
    std::sync::Mutex::new(Vec::new());
#[cfg(all(test, unix))]
fn removal_hook(request: &str, point: RemovalPoint) {
    let hook = {
        let mut hooks = REMOVAL_HOOKS.lock().unwrap();
        let found = hooks
            .iter()
            .position(|(id, at, _)| id == request && *at == point);
        found.map(|n| hooks.remove(n).2)
    };
    if let Some(hook) = hook {
        hook();
    }
}
/// Test-only removal deadlines, by request ID, in place of [`REMOVAL_TIME`].
#[cfg(all(test, unix))]
pub(super) static REMOVAL_TIMES: std::sync::Mutex<Vec<(String, std::time::Duration)>> =
    std::sync::Mutex::new(Vec::new());

/// The deadline of one removal of `request`, fixed when it starts.
pub(super) fn removal_deadline(request: &str) -> Instant {
    #[cfg(all(test, unix))]
    if let Some((_, time)) = REMOVAL_TIMES
        .lock()
        .unwrap()
        .iter()
        .find(|(id, _)| id == request)
    {
        return Instant::now() + *time;
    }
    let _ = request;
    Instant::now() + REMOVAL_TIME
}

/// A file's exact native version: what must not change across a removal.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg(unix)]
struct FileVersion {
    identity: Identity,
    size: u64,
    mode: u32,
    links: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}
#[cfg(unix)]
fn file_version(file: &File) -> io::Result<FileVersion> {
    let metadata = file.metadata()?;
    Ok(FileVersion {
        identity: (metadata.dev(), metadata.ino()),
        size: metadata.len(),
        mode: metadata.mode(),
        links: metadata.nlink(),
        modified: (metadata.mtime(), metadata.mtime_nsec()),
        changed: (metadata.ctime(), metadata.ctime_nsec()),
    })
}

/// Removes the custody input of `request` only through its original object,
/// `held`: a descriptor this process kept since it created the input, so the
/// object's inode cannot have been reused. A file merely reopened by name is
/// never that witness: without the original, a caller keeps the input
/// charged for explicit review instead.
///
/// The held object must have the recorded identity, be a private regular file
/// of this user with one link, and hold exactly the record's size and SHA-256,
/// read through it. Its version (identity, size, mode, links, modification
/// and status times) must not change across that read. The held folder and
/// the canonical name, never followed, must still denote that same unchanged
/// object, and the deadline, never renewed, is checked once more right before
/// the unlink. Anything else refuses and leaves the input charged.
pub(super) fn remove_input(
    roots: &Roots,
    request: &str,
    expected: &Expected,
    held: &File,
    deadline: Instant,
) -> io::Result<()> {
    let refused = || io::Error::from(io::ErrorKind::InvalidData);
    if !roots.current() {
        return Err(refused());
    }
    let before = file_version(held)?;
    if before.identity != expected.identity
        || before.size != expected.bytes
        || !platform::verify_private_file(held)?
    {
        return Err(refused());
    }
    let digest = content_digest(held, expected.bytes, deadline)?;
    #[cfg(all(test, unix))]
    removal_hook(request, RemovalPoint::Read);
    // Its mode and links are part of the version, so it is still private.
    if file_version(held)? != before || digest.as_deref() != Some(expected.sha256.as_str()) {
        return Err(refused());
    }
    #[cfg(all(test, unix))]
    removal_hook(request, RemovalPoint::BeforeName);
    if !roots.current() {
        return Err(refused());
    }
    // The canonical name still denotes that same held, unchanged object.
    #[cfg(windows)]
    let deletion = roots.inputs.file.deletion(request, false)?;
    #[cfg(windows)]
    let same = deletion.observed == before;
    #[cfg(unix)]
    let same = read_file(&roots.inputs.file, request).and_then(|now| file_version(&now)).ok() == Some(before);
    if !same {
        return Err(refused());
    }
    #[cfg(all(test, unix))]
    removal_hook(request, RemovalPoint::BeforeUnlink);
    if Instant::now() >= deadline {
        return Err(refused());
    }
    #[cfg(unix)]
    unlink_at(&roots.inputs.file, request, 0)?;
    #[cfg(windows)]
    deletion.unlink()?;
    roots.inputs.sync()
}

/// Removes the custody input of `request` only while its name still denotes
/// the object `held` keeps open, whose inode therefore cannot be reused.
#[cfg(unix)]
fn remove_held(roots: &Roots, request: &str, held: &File) -> io::Result<()> {
    let expected = identity(held)?;
    match read_file(&roots.inputs.file, request) {
        Ok(file) if identity(&file)? == expected => unlink_at(&roots.inputs.file, request, 0)?,
        Ok(_) => return Err(io::ErrorKind::InvalidData.into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    roots.inputs.sync()
}

/// The SHA-256 of exactly `size` bytes read through `file` from its start,
/// by position (its offset is untouched), before `deadline`, or `None` when
/// it holds another amount.
fn content_digest(file: &File, size: u64, deadline: Instant) -> io::Result<Option<String>> {
    #[cfg(unix)]
    use std::os::unix::fs::FileExt;
    #[cfg(windows)]
    use std::os::windows::fs::FileExt;
    let mut hasher = Sha256::new();
    let mut read = 0u64;
    let mut buffer = vec![0u8; 64 << 10];
    loop {
        if Instant::now() >= deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        #[cfg(windows)]
        let n = file.seek_read(&mut buffer, read)?;
        #[cfg(unix)]
        let n = file.read_at(&mut buffer, read)?;
        if n == 0 {
            break;
        }
        read += n as u64;
        if read > size {
            return Ok(None);
        }
        hasher.update(&buffer[..n]);
    }
    Ok((read == size).then(|| format!("{:x}", hasher.finalize())))
}

/// Whether `request` has a custody input: what a restart checks for a
/// reservation that never reached admission. It never reads the file.
pub(super) fn input_exists(roots: &Roots, request: &str) -> io::Result<bool> {
    match read_file(&roots.inputs.file, request) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

// The explicit review and release of a charged custody input (zerus-pi2k9).
// Everything here runs off the actor, anchored on the held inputs directory.

use zerus_client_core::desktop::task_message::review::{Observation, Version};

/// The most folder entries one absent-slot scan inspects.
pub(super) const SCAN_ENTRIES: usize = 256;
/// The most bytes one absent-slot scan hashes.
pub(super) const SCAN_BYTES: u64 = 64 << 20;
/// The longest one absent-slot scan runs.
pub(super) const SCAN_TIME: std::time::Duration = std::time::Duration::from_secs(5);

/// The object is not what the review saw: a fresh review decides.
pub(super) const REVIEW_CHANGED: &str = zerus_client_core::desktop::task_message::review::CHANGED;
/// A copy of the same bytes exists under another name: never released.
pub(super) const REVIEW_ELSEWHERE: &str = "task_message_input_elsewhere";
/// Something unsafe or unreadable in the folder: never released.
pub(super) const REVIEW_UNSAFE: &str = "task_message_input_unsafe";
/// A scan bound was reached: never released.
pub(super) const REVIEW_BOUND: &str = "task_message_input_review_bound";
/// A stop, a revoke or a replaced lease came first: nothing was removed.
pub(super) const REVIEW_STOPPED: &str = "task_message_input_review_stopped";
/// The removal happened but the folder could not be synced.
pub(super) const REVIEW_UNSYNCED: &str = "task_message_input_unsynced";

/// What one reviewed release did, observed off the actor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Effect {
    /// The exact reviewed object was removed and the folder synced.
    Removed(Identity),
    /// The slot is still absent and no copy exists elsewhere.
    Gone,
    /// Nothing was changed.
    Kept(&'static str),
    /// The effect could not be observed.
    Unknown(&'static str),
}

/// Test-only points inside one review on its worker thread, by request ID.
#[cfg(all(test, unix))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ReviewPoint {
    /// Before the worker fixes its review deadline (a delayed worker start).
    BeforeDeadline,
    /// After the bytes were read through the held descriptor.
    Hashed,
    /// After the read's checks, before the final name and folder
    /// observations.
    BeforeName,
    /// After every filesystem observation, before the final fence and
    /// deadline, which come right before the unlink or the release.
    BeforeUnlink,
    /// After the absent-slot scan, before its final observations.
    Scanned,
}
/// Test-only review time limits, by request ID.
#[cfg(all(test, unix))]
pub(super) static REVIEW_TIMES: std::sync::Mutex<Vec<(String, std::time::Duration)>> =
    std::sync::Mutex::new(Vec::new());

/// The deadline of one review of `request`, fixed when its worker starts and
/// never renewed: `time` unless a test shortens it.
pub(super) fn review_deadline(request: &str, time: std::time::Duration) -> Instant {
    #[cfg(all(test, unix))]
    review_hook(request, ReviewPoint::BeforeDeadline);
    #[cfg(all(test, unix))]
    if let Some((_, time)) = REVIEW_TIMES
        .lock()
        .unwrap()
        .iter()
        .find(|(id, _)| id == request)
    {
        return Instant::now() + *time;
    }
    let _ = request;
    Instant::now() + time
}
#[cfg(all(test, unix))]
type ReviewHook = Box<dyn FnOnce() + Send>;
#[cfg(all(test, unix))]
pub(super) static REVIEW_HOOKS: std::sync::Mutex<Vec<(String, ReviewPoint, ReviewHook)>> =
    std::sync::Mutex::new(Vec::new());
#[cfg(all(test, unix))]
fn review_hook(request: &str, point: ReviewPoint) {
    let hook = {
        let mut hooks = REVIEW_HOOKS.lock().unwrap();
        let found = hooks
            .iter()
            .position(|(id, at, _)| id == request && *at == point);
        found.map(|n| hooks.remove(n).2)
    };
    if let Some(hook) = hook {
        hook();
    }
}

#[cfg(unix)]
fn version_of(metadata: &std::fs::Metadata) -> Version {
    Version {
        device: metadata.dev(),
        inode: metadata.ino(),
        size: metadata.len(),
        mode: metadata.mode(),
        links: metadata.nlink(),
        modified: (metadata.mtime(), metadata.mtime_nsec()),
        changed: (metadata.ctime(), metadata.ctime_nsec()),
    }
}

/// The exact version of a private regular file of this user with one link,
/// or `None` for anything else.
#[cfg(unix)]
fn private_version(file: &File) -> Option<Version> {
    if !platform::verify_private_file(file).unwrap_or(false) {
        return None;
    }
    file.metadata().ok().map(|metadata| version_of(&metadata))
}

/// Observes `request`'s canonical slot. It never reads the object.
pub(super) fn observe(roots: &Roots, request: &str) -> Observation {
    if !roots.current() {
        return Observation::Unsafe;
    }
    match read_file(&roots.inputs.file, request) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Observation::Absent,
        Err(_) => Observation::Unsafe,
        Ok(file) => match private_version(&file) {
            Some(version) => Observation::Present { version },
            None => Observation::Unsafe,
        },
    }
}

/// The SHA-256 of exactly `size` bytes read through `file`, or `None` when it
/// holds another amount or cannot be read.
fn digest_of(file: &mut File, size: u64, deadline: Instant) -> Option<String> {
    content_digest(file, size, deadline).ok().flatten()
}

/// Removes the reviewed object at `request`'s slot, only while it is still
/// exactly the reviewed private object and its bytes are this request's
/// frozen stdin. `current` is the review's fence (no stop, revoke or lease
/// replacement). It and `deadline`, which is never renewed, are checked
/// after the slow read and again after every final filesystem observation,
/// immediately before the unlink.
pub(super) fn remove_reviewed(
    roots: &Roots,
    request: &str,
    reviewed: Version,
    bytes: u64,
    sha256: &str,
    current: &dyn Fn() -> bool,
    deadline: Instant,
) -> Effect {
    if !roots.current() {
        return Effect::Kept(REVIEW_CHANGED);
    }
    let Ok(mut file) = read_file(&roots.inputs.file, request) else {
        return Effect::Kept(REVIEW_CHANGED);
    };
    // The opened object is the reviewed one, before and after the read.
    if private_version(&file) != Some(reviewed) || reviewed.size != bytes {
        return Effect::Kept(REVIEW_CHANGED);
    }
    let digest = digest_of(&mut file, bytes, deadline);
    #[cfg(all(test, unix))]
    review_hook(request, ReviewPoint::Hashed);
    if private_version(&file) != Some(reviewed) || digest.as_deref() != Some(sha256) {
        return Effect::Kept(REVIEW_CHANGED);
    }
    if !current() {
        return Effect::Kept(REVIEW_STOPPED);
    }
    if Instant::now() >= deadline {
        return Effect::Kept(REVIEW_BOUND);
    }
    #[cfg(all(test, unix))]
    review_hook(request, ReviewPoint::BeforeName);
    // The held folder and the current name still denote that same version.
    #[cfg(windows)]
    let Ok(deletion) = roots.inputs.file.deletion(request, false) else {
        return Effect::Kept(REVIEW_CHANGED);
    };
    #[cfg(windows)]
    let named = Some(review_version(deletion.observed));
    #[cfg(unix)]
    let named = read_file(&roots.inputs.file, request).ok().and_then(|now| private_version(&now));
    if !roots.current() || named != Some(reviewed) {
        return Effect::Kept(REVIEW_CHANGED);
    }
    #[cfg(all(test, unix))]
    review_hook(request, ReviewPoint::BeforeUnlink);
    // The final fence and deadline, after every observation: nothing but
    // the unlink follows.
    if !current() {
        return Effect::Kept(REVIEW_STOPPED);
    }
    if Instant::now() >= deadline {
        return Effect::Kept(REVIEW_BOUND);
    }
    #[cfg(unix)]
    let removed = unlink_at(&roots.inputs.file, request, 0);
    #[cfg(windows)]
    let removed = deletion.unlink();
    if removed.is_err() {
        return Effect::Kept(REVIEW_CHANGED);
    }
    match roots.inputs.sync() {
        Ok(()) => Effect::Removed((reviewed.device, reviewed.inode)),
        Err(_) => Effect::Unknown(REVIEW_UNSYNCED),
    }
}

/// This thread's errno, which readdir sets only on an error.
#[cfg(target_os = "linux")]
unsafe fn errno() -> *mut libc::c_int {
    libc::__errno_location()
}
#[cfg(target_os = "macos")]
unsafe fn errno() -> *mut libc::c_int {
    libc::__error()
}

/// The folder's entry names through the held descriptor, at most `limit + 1`
/// of them (one more proves the bound was reached), sorted. Reaching
/// `deadline` ends the read with `TimedOut`.
#[cfg(unix)]
fn entries(dir: &File, limit: usize, deadline: Instant) -> io::Result<Vec<String>> {
    // SAFETY: dup returns a new descriptor that fdopendir then owns; closedir
    // releases both, and readdir's pointers are used before the next call.
    unsafe {
        let fd = libc::dup(dir.as_raw_fd());
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let stream = libc::fdopendir(fd);
        if stream.is_null() {
            let error = io::Error::last_os_error();
            libc::close(fd);
            return Err(error);
        }
        libc::rewinddir(stream);
        let mut names = Vec::new();
        let result = loop {
            if Instant::now() >= deadline {
                break Err(io::ErrorKind::TimedOut.into());
            }
            *errno() = 0;
            let entry = libc::readdir(stream);
            if entry.is_null() {
                let code = *errno();
                break if code == 0 {
                    Ok(())
                } else {
                    Err(io::Error::from_raw_os_error(code))
                };
            }
            let name = std::ffi::CStr::from_ptr((*entry).d_name.as_ptr());
            let Ok(name) = name.to_str() else {
                break Err(io::ErrorKind::InvalidData.into());
            };
            if name != "." && name != ".." {
                names.push(name.to_owned());
                if names.len() > limit {
                    break Ok(());
                }
            }
        };
        libc::closedir(stream);
        result.map(|()| {
            names.sort_unstable();
            names
        })
    }
}

/// A folder's own version through the held descriptor: any entry added,
/// removed or renamed changes it.
#[cfg(unix)]
fn folder_version(dir: &File) -> Option<Version> {
    dir.metadata().ok().map(|metadata| version_of(&metadata))
}

/// Releases a record whose reviewed slot is absent: only while the slot is
/// still absent, and only when a complete, bounded and error-free scan of the
/// folder finds no copy of exactly these bytes under another name. The scan
/// is a veto, never a proof of absence everywhere; a copy found elsewhere is
/// never touched.
///
/// The scan holds every object it opened. After the scan, the folder's own
/// version, its complete set of names and each held object's version must be
/// unchanged, and each name must still denote its held object; any addition,
/// removal, replacement or in-place change keeps the record. The review's
/// claim excludes this service's only writer of new inputs, preparation, in
/// both directions. `current` and `deadline` are checked again after every
/// final observation, immediately before the release.
pub(super) fn release_reviewed(
    roots: &Roots,
    request: &str,
    bytes: u64,
    sha256: &str,
    current: &dyn Fn() -> bool,
    deadline: Instant,
) -> Effect {
    let absent = || {
        roots.current()
            && matches!(
                read_file(&roots.inputs.file, request),
                Err(ref error) if error.kind() == io::ErrorKind::NotFound
            )
    };
    if !absent() {
        return Effect::Kept(REVIEW_CHANGED);
    }
    let folder = &roots.inputs.file;
    let Some(before) = folder_version(folder) else {
        return Effect::Kept(REVIEW_UNSAFE);
    };
    let listed = |deadline| match entries(folder, SCAN_ENTRIES, deadline) {
        Ok(names) if names.len() > SCAN_ENTRIES => Err(Effect::Kept(REVIEW_BOUND)),
        Ok(names) => Ok(names),
        Err(error) if error.kind() == io::ErrorKind::TimedOut => Err(Effect::Kept(REVIEW_BOUND)),
        Err(_) => Err(Effect::Kept(REVIEW_UNSAFE)),
    };
    let names = match listed(deadline) {
        Ok(names) => names,
        Err(effect) => return effect,
    };
    let mut held = Vec::with_capacity(names.len());
    let mut hashed = 0u64;
    for name in &names {
        if Instant::now() >= deadline {
            return Effect::Kept(REVIEW_BOUND);
        }
        if name == request {
            return Effect::Kept(REVIEW_CHANGED);
        }
        let mut file = match read_file(folder, name) {
            Ok(file) => file,
            // An entry that went away while the folder was read: churn.
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Effect::Kept(REVIEW_CHANGED)
            }
            Err(_) => return Effect::Kept(REVIEW_UNSAFE),
        };
        let Some(version) = private_version(&file) else {
            return Effect::Kept(REVIEW_UNSAFE);
        };
        if version.size == bytes {
            hashed += bytes;
            if hashed > SCAN_BYTES {
                return Effect::Kept(REVIEW_BOUND);
            }
            match digest_of(&mut file, bytes, deadline) {
                Some(digest) if digest == sha256 => return Effect::Kept(REVIEW_ELSEWHERE),
                Some(_) => {}
                None => return Effect::Kept(REVIEW_UNSAFE),
            }
        }
        held.push((file, version));
    }
    #[cfg(all(test, unix))]
    review_hook(request, ReviewPoint::Scanned);
    // The final observations: the same folder version and names, each name
    // still denoting its held object, and no held object changed.
    let after = match listed(deadline) {
        Ok(after) => after,
        Err(effect) => return effect,
    };
    if after != names {
        return Effect::Kept(REVIEW_CHANGED);
    }
    for (name, (file, version)) in names.iter().zip(&held) {
        let named = read_file(folder, name);
        if private_version(file) != Some(*version)
            || named.ok().and_then(|now| private_version(&now)) != Some(*version)
        {
            return Effect::Kept(REVIEW_CHANGED);
        }
    }
    if folder_version(folder) != Some(before) || !absent() {
        return Effect::Kept(REVIEW_CHANGED);
    }
    #[cfg(all(test, unix))]
    review_hook(request, ReviewPoint::BeforeUnlink);
    // The final fence and deadline, after every observation: nothing but
    // the release follows.
    if !current() {
        return Effect::Kept(REVIEW_STOPPED);
    }
    if Instant::now() >= deadline {
        return Effect::Kept(REVIEW_BOUND);
    }
    Effect::Gone
}
