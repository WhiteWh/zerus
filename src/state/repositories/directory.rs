//! Pinned acquisition directories. No cleanup follows a mutable pathname.
use super::*;
use std::fs::{File, OpenOptions};

#[cfg(windows)]
#[path = "directory/windows_publication.rs"]
mod windows_publication;

#[cfg(windows)]
pub(in crate::state) use windows_publication::Staged as WindowsStaging;

#[cfg(windows)]
#[path = "directory/stop_capture.rs"]
pub(in crate::state) mod stop_capture;

pub(crate) struct Directory {
    pub path: PathBuf,
    file: File,
    #[cfg(windows)]
    _ancestors: Vec<File>,
}

#[cfg(unix)]
#[derive(Clone, Copy, PartialEq, Eq)]
enum Creation {
    Exclusive,
    History,
    Listing,
}

#[cfg(unix)]
enum FileEntry<'a> {
    New(&'a str),
    Replace(&'a str),
    #[cfg(target_os = "macos")]
    ListingBarrier,
}

// Per-thread, exact-private-directory fault injection at the publication sync
// boundary. It cannot affect a concurrent test or any production build.
#[cfg(all(test, unix))]
thread_local! { static SYNC_FAILURE: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) }; }
// Its callers are the fence probe (Linux) and the task refusal tests (Unix).
#[cfg(all(test, unix))]
pub(in crate::state) fn fail_publication_sync(path: Option<PathBuf>) {
    // Fixtures can use macOS's /var or /tmp aliases; Directory holds canonical paths.
    // An absent boundary is a fixture error, never a silently unarmed fault.
    let path = path.map(|path| {
        crate::platform::canonical(path).expect("fixture sync directory must already exist")
    });
    SYNC_FAILURE.with(|slot| *slot.borrow_mut() = path);
}

// Per-thread fault injection for the remove_own rename-back, so a test can
// prove the retained private-name path reaches the Switch caller and cleanup
// halts. It cannot affect a concurrent test or any production build.
#[cfg(all(test, unix))]
thread_local! { static FAIL_REMOVE_RESTORE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
#[cfg(all(test, unix))]
pub(in crate::state) fn fail_remove_restore(fail: bool) {
    FAIL_REMOVE_RESTORE.with(|slot| slot.set(fail));
}

// Per-thread fault injection that runs between remove_own's ownership proof
// and its detach, so a test can swap the published name and prove the swapped
// entry is never removed. It cannot affect a concurrent test or any production
// build.
#[cfg(all(test, unix))]
thread_local! {
    static REMOVE_OWN_FAULT: std::cell::RefCell<Option<Box<dyn FnMut()>>> =
        const { std::cell::RefCell::new(None) };
}
#[cfg(all(test, unix))]
pub(in crate::state) fn set_remove_own_fault(fault: Option<Box<dyn FnMut()>>) {
    REMOVE_OWN_FAULT.with(|slot| *slot.borrow_mut() = fault);
}

#[cfg(all(test, windows))]
pub(in crate::state) type FaultMove<'a> = windows_publication::fault_move::Moved<'a>;

impl Directory {
    #[cfg(all(test, windows))]
    pub(in crate::state) fn move_private_for_fault<'a>(
        &'a self,
        reader: &'a File,
        source: &str,
        destination: &str,
    ) -> Result<FaultMove<'a>> {
        windows_publication::fault_move::move_original(self, reader, source, destination)
    }
    /// Namespace durability, rather than the platform's compatibility no-op.
    /// A caller requiring this proof must retain Unknown when unavailable.
    pub(crate) fn sync(&self) -> Result<()> {
        self.verify()?;
        #[cfg(unix)]
        {
            self.file.sync_all().map_err(|e| e.to_string())?;
            #[cfg(test)]
            if SYNC_FAILURE.with(|slot| slot.borrow().as_ref() == Some(&self.path)) {
                return Err("fixture directory sync failure".into());
            }
            self.verify()
        }
        #[cfg(windows)]
        Err("Native namespace durability is unverified on this computer".into())
    }

    /// The native writer already exists. Task-control admission must not
    /// create it or follow an alias while trying to acquire its exclusion.
    pub(in crate::state) fn existing_private_lock(&self, name: &str) -> Result<File> {
        if name.is_empty() || name.contains(['/', '\\', ':']) || name == "." || name == ".." {
            return Err("Invalid existing exclusion filename".into());
        }
        self.verify()?;
        #[cfg(unix)]
        let file = {
            use std::os::fd::{AsRawFd, FromRawFd};
            let name = c_name(std::ffi::OsStr::new(name))?;
            // SAFETY: one fixed component below the held original parent;
            // no create, links, FIFO wait or inherited descriptor.
            let fd = unsafe {
                libc::openat(
                    self.file.as_raw_fd(),
                    name.as_ptr(),
                    libc::O_RDWR
                        | libc::O_NOFOLLOW
                        | libc::O_NONBLOCK
                        | libc::O_NOCTTY
                        | libc::O_CLOEXEC,
                )
            };
            if fd < 0 {
                return Err(std::io::Error::last_os_error().to_string());
            }
            unsafe { File::from_raw_fd(fd) }
        };
        #[cfg(windows)]
        let file = crate::platform::no_follow(OpenOptions::new().read(true).write(true))
            .open(self.path.join(name))
            .map_err(|e| e.to_string())?;
        if !crate::platform::verify_private_file(&file).map_err(|e| e.to_string())?
            || file.metadata().map_err(|e| e.to_string())?.len() != 0
        {
            return Err("The original native exclusion file is unexpected".into());
        }
        self.verify()?;
        Ok(file)
    }

    /// One existing or newly created child under this original directory.
    /// A descendant alias is never resolved before the no-follow open, and
    /// creation uses the held parent rather than a second pathname walk.
    pub(in crate::state) fn ensure_child(&self, name: &str) -> Result<Self> {
        let (child, _) = self.exclusive_child(name)?;
        crate::platform::sync_dir(&self.path).map_err(|e| e.to_string())?;
        Ok(child)
    }

    /// The advisory index can be rebuilt. Reopening its verified directory
    /// does not publish an entry in the parent. Keep exclusive creation and
    /// sync the pinned parent before accepting a new directory.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(in crate::state) fn ensure_process_index(&self) -> Result<Self> {
        let (child, created) = self.exclusive_child("process-index")?;
        if created {
            self.sync()?;
        }
        Ok(child)
    }

    fn exclusive_child(&self, name: &str) -> Result<(Self, bool)> {
        if name.is_empty() || name.contains(['/', '\\', ':']) || name == "." || name == ".." {
            return Err("Invalid directory entry name".into());
        }
        self.verify()?;
        let (child, created) = match std::fs::symlink_metadata(self.path.join(name)) {
            Ok(_) => (self.child(name)?, false),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound =>
                (self.create(name, &format!(".hgs-dir-{}", uuid::Uuid::new_v4()))?, true),
            Err(error) => return Err(error.to_string()),
        };
        self.verify()?;
        child.verify()?;
        Ok((child, created))
    }

    /// Listing metadata may open an existing internal child without another
    /// durable parent write. Creation retains the ordinary sync contract.
    pub(in crate::state) fn ensure_listing_metadata_child(&self, name: &str) -> Result<Self> {
        if name.is_empty() || name.contains(['/', '\\', ':']) || name == "." || name == ".." {
            return Err("Invalid directory entry name".into());
        }
        self.verify()?;
        let (child, created) = match std::fs::symlink_metadata(self.path.join(name)) {
            Ok(metadata) => {
                if !metadata.is_dir() || metadata.file_type().is_symlink() {
                    return Err("Listing metadata child is not a directory".into());
                }
                (self.child(name)?, false)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (
                {
                    let staging = format!(".hgs-dir-{}", uuid::Uuid::new_v4());
                    #[cfg(unix)]
                    let child = self.create_inner(name, &staging, Creation::Listing)?;
                    #[cfg(windows)]
                    let child = self.create(name, &staging)?;
                    child
                },
                true,
            ),
            Err(error) => return Err(error.to_string()),
        };
        self.verify()?;
        child.verify()?;
        if created {
            #[cfg(all(test, unix))]
            if SYNC_FAILURE.with(|slot| slot.borrow().as_ref() == Some(&self.path)) {
                return Err("fixture directory sync failure".into());
            }
            crate::platform::sync_dir(&self.path).map_err(|e| e.to_string())?;
        }
        Ok(child)
    }

    /// Native object identity, for metadata bindings. It is not a resource
    /// retirement, ownership, consent or effect permit.
    pub(crate) fn object(&self) -> Result<(u64, u64)> {
        crate::platform::FileIdentity::of(&self.file)
            .map(|id| (id.device, id.inode)).map_err(|e| e.to_string())
    }

    #[cfg(any(target_os = "macos", windows))]
    pub(crate) fn identity_file(&self) -> &File {
        &self.file
    }

    /// One auxiliary exclusion file in this original directory. Opening it
    /// never follows a link or waits on a FIFO; the caller must try the lock.
    pub(in crate::state) fn open_private_lock(&self, name: &str) -> Result<File> {
        if name.is_empty() || name.contains(['/', '\\', ':']) || name == "." || name == ".." {
            return Err("Invalid private lock filename".into());
        }
        self.verify()?;
        #[cfg(unix)]
        let file = {
            use std::os::fd::{AsRawFd, FromRawFd};
            let name = c_name(std::ffi::OsStr::new(name))?;
            // SAFETY: a single NUL-free entry under this held parent. Opening
            // RDWR is nonblocking even for a FIFO; its kind is then refused.
            let fd = unsafe { libc::openat(self.file.as_raw_fd(), name.as_ptr(),
                libc::O_RDWR | libc::O_CREAT | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY | libc::O_CLOEXEC,
                0o600 as libc::c_uint) };
            if fd < 0 { return Err(std::io::Error::last_os_error().to_string()); }
            // SAFETY: this call exclusively owns the descriptor just returned.
            unsafe { File::from_raw_fd(fd) }
        };
        #[cfg(windows)]
        let file = {
            let open = || crate::platform::no_follow(OpenOptions::new().read(true).write(true))
                .open(self.path.join(name));
            match open() {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    // A Windows token can default ownership to Administrators.
                    // Create privately under the original pinned directory.
                    // Reopen for concurrent lock holders after the exclusive
                    // create handle closes. A racing creator is checked too.
                    match crate::platform::create_private_file_at(&self.file, name.as_ref()) {
                        Ok(created) => drop(created),
                        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                        Err(e) => return Err(e.to_string()),
                    }
                    open()
                }
                result => result,
            }.map_err(|e| e.to_string())?
        };
        if !crate::platform::verify_private_file(&file).map_err(|e|e.to_string())? {
            return Err("The exclusion file must be private, regular and singly linked".into());
        }
        self.verify()?;
        Ok(file)
    }

    /// Existing-directory reads share acquisition's pinned, no-link walk.
    /// No directory, lock or file is created by these methods.
    pub(crate) fn private(&self) -> Result<bool> {
        crate::platform::verify_private_directory(&self.file).map_err(|e| e.to_string())
    }

    /// Advisory worker locks also exist in legacy 0755 state directories.
    /// Require owner-only POSIX write access to their entries without changing
    /// that mode. This is weaker than `private()` and never a native root proof.
    #[cfg(unix)]
    pub(in crate::state) fn owner_controls_entries(&self) -> Result<bool> {
        use std::os::unix::fs::MetadataExt;
        self.verify()?;
        let metadata = self.file.metadata().map_err(|e| e.to_string())?;
        // SAFETY: geteuid only returns this process's effective user ID.
        Ok(metadata.is_dir()
            && metadata.uid() == unsafe { libc::geteuid() }
            && metadata.mode() & 0o022 == 0)
    }

    pub(crate) fn read_private(&self, name: &str) -> Result<File> {
        self.read_private_optional(name)?
            .ok_or_else(|| "Missing private file".into())
    }

    /// Absence is observed relative to this SAME pinned directory. The caller
    /// decides whether absence has any meaning; it never establishes history.
    pub(crate) fn read_private_optional(&self, name: &str) -> Result<Option<File>> {
        let Some(file) = self.open_existing_optional(name)? else {
            return Ok(None);
        };
        if !crate::platform::verify_private_file(&file).map_err(|e| e.to_string())? {
            return Err("The existing file must be private and regular".into());
        }
        Ok(Some(file))
    }

    /// A coverage witness is atomically republished. Losing its name
    /// between openat and fstat means the cut still needs certification.
    pub(in crate::state) fn read_publication(&self, name: &str) -> Result<Option<File>> {
        #[cfg(windows)]
        return self.read_private_optional(name);
        #[cfg(unix)]
        Self::linked_publication(|| self.open_existing_optional(name))
    }

    #[cfg(unix)]
    fn linked_publication(mut open: impl FnMut() -> Result<Option<File>>) -> Result<Option<File>> {
        for _ in 0..2 {
            let Some(file) = open()? else { return Ok(None) };
            if crate::platform::published_file_linked(&file).map_err(|e| e.to_string())? {
                return Ok(Some(file));
            }
        }
        Ok(None)
    }

    /// The caller must check the descriptor type and revalidate the pinned
    /// directory before accepting a read or a batch of listing stamps.
    pub(in crate::state) fn open_existing_optional(&self, name: &str) -> Result<Option<File>> {
        if name.is_empty() || name.contains(['/', '\\', ':']) || name == "." || name == ".." {
            return Err("Invalid existing file name".into());
        }
        #[cfg(unix)]
        let file = {
            use std::os::fd::{AsRawFd, FromRawFd};
            let name = c_name(std::ffi::OsStr::new(name))?;
            // SAFETY: the parent is pinned; name is one NUL-free component.
            let fd = unsafe {
                libc::openat(
                    self.file.as_raw_fd(),
                    name.as_ptr(),
                    libc::O_RDONLY
                        | libc::O_NOFOLLOW
                        | libc::O_NONBLOCK
                        | libc::O_NOCTTY
                        | libc::O_CLOEXEC,
                )
            };
            if fd < 0 {
                let error = std::io::Error::last_os_error();
                if error.kind() == std::io::ErrorKind::NotFound {
                    return Ok(None);
                }
                return Err(error.to_string());
            }
            // SAFETY: this call owns the new descriptor.
            unsafe { File::from_raw_fd(fd) }
        };
        #[cfg(windows)]
        let file = match crate::platform::no_follow(OpenOptions::new().read(true))
            .open(self.path.join(name))
        {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.to_string()),
        };
        Ok(Some(file))
    }

    #[cfg(unix)]
    pub(in crate::state) fn private_file_metadata(
        &self,
        name: &str,
    ) -> Result<Option<(crate::platform::FileIdentity, u64)>> {
        Ok(self.private_file_version(name)?.map(|v| (v.id, v.length)))
    }

    #[cfg(unix)]
    pub(in crate::state) fn private_file_version(
        &self,
        name: &str,
    ) -> Result<Option<crate::platform::PrivateFileVersion>> {
        if name.is_empty() || name.contains(['/', '\\', ':']) || name == "." || name == ".." {
            return Err("Invalid existing file name".into());
        }
        let name = c_name(std::ffi::OsStr::new(name))?;
        match crate::platform::FileIdentity::private_file_at(&self.file, &name) {
            Ok(found) => Ok(Some(found)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.to_string()),
        }
    }

    /// Listing scans pin and recheck the parent of the bindings they read.
    /// Let the kernel walk the entire absolute path without following *any*
    /// symlink in one syscall. Keep the original component walk for other
    /// platforms, unsupported kernels and any unsuccessful fast lookup.
    pub(in crate::state) fn open_listing(path: &Path) -> Result<Self> {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let absolute = path.is_absolute() && path.components().all(|part| {
            matches!(part, std::path::Component::RootDir | std::path::Component::Normal(_))
        });
        #[cfg(target_os = "macos")]
        if absolute {
            use std::os::unix::fs::OpenOptionsExt;
            // Darwin rejects combining O_NOFOLLOW_ANY with O_NOFOLLOW.
            // The former covers every component, including the last one.
            if let Ok(file) = OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW_ANY | libc::O_CLOEXEC)
                .open(path)
            {
                return Ok(Self { path: path.into(), file });
            }
        }
        #[cfg(target_os = "linux")]
        if absolute {
            use std::os::fd::FromRawFd;
            let name = c_name(path.as_os_str())?;
            // SAFETY: open_how is plain integer data, including its zero mode.
            let mut how: libc::open_how = unsafe { std::mem::zeroed() };
            how.flags = (libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC) as u64;
            how.resolve = libc::RESOLVE_NO_SYMLINKS;
            // SAFETY: the absolute name and initialized open_how outlive this
            // call, which retains neither pointer.
            let fd = unsafe {
                libc::syscall(libc::SYS_openat2, libc::AT_FDCWD, name.as_ptr(),
                    &how as *const libc::open_how, std::mem::size_of::<libc::open_how>())
            };
            if fd >= 0 {
                // SAFETY: this is the sole owner of the newly opened descriptor.
                let file = unsafe { File::from_raw_fd(fd as libc::c_int) };
                return Ok(Self { path: path.into(), file });
            }
        }
        Self::open(path)
    }

    pub(in crate::state) fn verify_listing(&self) -> Result<()> {
        self.verify_against(Self::open_listing(&self.path)?)
    }

    pub fn verify(&self) -> Result<()> {
        self.verify_against(Self::open(&self.path)?)
    }

    fn verify_against(&self, current: Self) -> Result<()> {
        if self.object()? != current.object()? {
            return Err("Clone directory identity changed; inspect the retained folders".into());
        }
        Ok(())
    }
}

#[cfg(unix)]
impl Directory {
    pub fn open(path: &Path) -> Result<Self> {
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open("/")
            .map_err(|e| e.to_string())?;
        // Walk from a pinned root; intermediate symlinks cannot redirect opens.
        for component in path.components() {
            match component {
                std::path::Component::RootDir => (),
                std::path::Component::Normal(name) => file = open_at(&file, name)?,
                _ => return Err("Clone directory is not canonical".into()),
            }
        }
        Ok(Self {
            path: path.into(),
            file,
        })
    }

    pub fn create(&self, name: &str, staging: &str) -> Result<Self> {
        self.create_inner(name, staging, Creation::Exclusive)
    }

    /// Switch owns its private, empty staging directory until publication.
    /// Clone operations keep their existing retained-staging policy.
    pub(in crate::state) fn create_history(&self, name: &str, staging: &str) -> Result<Self> {
        self.create_inner(name, staging, Creation::History)
    }

    fn create_inner(&self, name: &str, staging: &str, creation: Creation) -> Result<Self> {
        use std::os::fd::AsRawFd;
        self.verify()?;
        let from = c_name(std::ffi::OsStr::new(staging))?;
        let to = c_name(std::ffi::OsStr::new(name))?;
        // Pin the private, unpredictable staging directory before publishing the
        // selected destination name. A visible destination can never replace the
        // descriptor subsequently inherited by Git. Keep partial staging paths.
        if unsafe { libc::mkdirat(self.file.as_raw_fd(), from.as_ptr(), 0o700) } != 0 {
            return Err(format!(
                "Cannot create clone staging folder: {}",
                std::io::Error::last_os_error()
            ));
        }
        let file = open_at(&self.file, std::ffi::OsStr::new(staging))?;
        use std::os::unix::fs::MetadataExt;
        let metadata = file.metadata().map_err(|e| e.to_string())?;
        if metadata.uid() != unsafe { libc::geteuid() } || metadata.mode() & 0o077 != 0 {
            return Err(
                "Clone staging folder is no longer private; inspect the retained folder".into(),
            );
        }
        #[cfg(target_os = "linux")]
        let rc = unsafe {
            libc::renameat2(
                self.file.as_raw_fd(),
                from.as_ptr(),
                self.file.as_raw_fd(),
                to.as_ptr(),
                libc::RENAME_NOREPLACE,
            )
        };
        #[cfg(target_os = "macos")]
        let rc = unsafe {
            libc::renameatx_np(
                self.file.as_raw_fd(),
                from.as_ptr(),
                self.file.as_raw_fd(),
                to.as_ptr(),
                libc::RENAME_EXCL,
            )
        };
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        let rc = -1; // Refuse publication without an atomic no-replace primitive.
        if rc != 0 {
            let error = std::io::Error::last_os_error();
            // The first Watch reader and the writer can both see a missing
            // metadata directory. Only this idempotent path may reopen the
            // winner. Keep exclusive clone and history publication strict.
            if creation == Creation::Listing && error.kind() == std::io::ErrorKind::AlreadyExists {
                Self { path: self.path.join(staging), file }.remove_own(self)?;
                self.verify()?;
                let child = self.child(name)?;
                child.verify()?;
                return Ok(child);
            }
            if creation == Creation::History {
                let staged = Self {
                    path: self.path.join(staging),
                    file,
                };
                return Err(match staged.remove_own(self) {
                    Ok(()) => format!("Cannot reserve conversation destination: {error}"),
                    Err(retained) => format!("Cannot reserve conversation destination: {error}; {retained}"),
                });
            }
            return Err(format!("Cannot reserve destination; staging folder retained: {error}"));
        }
        let directory = Self {
            path: self.path.join(name),
            file,
        };
        self.verify()?;
        directory.verify()?;
        Ok(directory)
    }

    /// Removes this directory, created earlier under `parent`, only when it is
    /// still the same empty directory. Ownership is proven on the original
    /// published name first (openat no-follow + object compare against the
    /// identity recorded at creation); only then is the name atomically
    /// detached to a private name, re-verified, and the empty directory
    /// unlinked with `AT_REMOVEDIR`. If ownership cannot be proven the
    /// published entry is left untouched (no rename). A changed or non-empty
    /// directory is renamed back and kept; a failed rename-back leaves the
    /// entry under the reported private path and never deletes it.
    pub(in crate::state) fn remove_own(&self, parent: &Directory) -> Result<()> {
        let name = self
            .path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or("Created directory has no name")?;
        if parent.path.join(name) != self.path {
            return Err("Created directory is not under its expected parent".into());
        }
        // Avoid even a temporary rename of a known non-empty directory.
        // This is a conservative veto only. The descriptor checks and rmdir
        // below are still required if a writer races this observation.
        parent.verify()?;
        self.verify()?;
        if std::fs::read_dir(&self.path).map_err(|e| e.to_string())?.next().is_some() {
            return Err("Created directory is no longer empty".into());
        }
        // The held descriptor records the created directory's identity even if
        // the published name was later renamed by a concurrent writer.
        let created = self.object()?;
        // Prove ownership on the original published name before detaching it.
        // An unowned name is never renamed.
        let opened = match open_at(&parent.file, std::ffi::OsStr::new(name)) {
            Ok(opened) => opened,
            Err(error) => return Err(format!("Created directory could not be opened: {error}")),
        };
        let object = crate::platform::FileIdentity::of(&opened)
            .map(|id| (id.device, id.inode))
            .map_err(|e| e.to_string())?;
        if object != created {
            return Err("Created directory changed before removal".into());
        }
        #[cfg(test)]
        REMOVE_OWN_FAULT.with(|slot| {
            if let Some(fault) = slot.borrow_mut().as_mut() {
                fault();
            }
        });
        // Ownership proven: atomically detach the name and re-verify the
        // detached entry is still the created object before removing it.
        let private = format!(".zerus-retire-{}", uuid::Uuid::new_v4());
        rename_noreplace(parent, name, &private)?;
        let detached = match open_at(&parent.file, std::ffi::OsStr::new(&private)) {
            Ok(detached) => detached,
            Err(error) => {
                return Err(restore_or_report(
                    parent,
                    &private,
                    name,
                    &format!("Created directory could not be reopened: {error}"),
                ));
            }
        };
        let detached_object = match crate::platform::FileIdentity::of(&detached) {
            Ok(identity) => (identity.device, identity.inode),
            Err(error) => {
                return Err(restore_or_report(
                    parent,
                    &private,
                    name,
                    &format!("Created directory identity could not be read: {error}"),
                ));
            }
        };
        if detached_object != created {
            return Err(restore_or_report(
                parent,
                &private,
                name,
                "Created directory changed during removal",
            ));
        }
        let private_c = c_name(std::ffi::OsStr::new(&private))?;
        // SAFETY: the parent is pinned and `private` is one NUL-free component.
        // AT_REMOVEDIR removes only an empty directory and never follows a link.
        if unsafe { libc::unlinkat(parent.descriptor(), private_c.as_ptr(), libc::AT_REMOVEDIR) }
            != 0
        {
            let error = std::io::Error::last_os_error();
            return Err(restore_or_report(
                parent,
                &private,
                name,
                &format!("Created directory could not be removed: {error}"),
            ));
        }
        Ok(())
    }

    /// An existing child directory, opened relative to this pinned one
    /// without following a link: no pathname is resolved again.
    pub fn child(&self, name: &str) -> Result<Self> {
        if name.is_empty() || name.contains('/') || name == "." || name == ".." {
            return Err("Invalid directory entry name".into());
        }
        Ok(Self {
            path: self.path.join(name),
            file: open_at(&self.file, std::ffi::OsStr::new(name))?,
        })
    }

    /// At most `limit` bytes of a regular file in this pinned directory,
    /// opened relative to it without following a link.
    pub fn read_file(&self, name: &str, limit: usize) -> Result<Vec<u8>> {
        use std::io::Read;
        use std::os::fd::{AsRawFd, FromRawFd};
        use std::os::unix::fs::FileTypeExt;
        if name.is_empty() || name.contains('/') || name == "." || name == ".." {
            return Err("Invalid file name".into());
        }
        let name = c_name(std::ffi::OsStr::new(name))?;
        // SAFETY: the parent is pinned; name is one NUL-free component.
        let fd = unsafe {
            libc::openat(
                self.file.as_raw_fd(),
                name.as_ptr(),
                libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        // SAFETY: this call owns the new descriptor.
        let file = unsafe { File::from_raw_fd(fd) };
        let kind = file.metadata().map_err(|e| e.to_string())?.file_type();
        if !kind.is_file() || kind.is_fifo() {
            return Err("Expected a regular file".into());
        }
        let mut bytes = Vec::new();
        file.take(limit as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        if bytes.len() > limit {
            return Err("File is too large".into());
        }
        Ok(bytes)
    }

    /// Publishes a new private file in this pinned directory: written under a
    /// private staging name, synced, then renamed without replacing anything.
    pub fn write_new(&self, name: &str, bytes: &[u8]) -> Result<()> {
        self.write_new_file(name,bytes).map(drop)
    }

    /// The same publication, retaining the exact file created by this call.
    /// A later pathname open cannot stand in for that original object.
    pub fn write_new_file(&self, name: &str, bytes: &[u8]) -> Result<File> {
        self.publish_file(FileEntry::New(name), bytes, None)
    }

    pub(in crate::state) fn write_new_file_observed(
        &self,
        name: &str,
        bytes: &[u8],
        observe: &mut dyn FnMut(&File),
    ) -> Result<File> {
        self.publish_file(FileEntry::New(name), bytes, Some(observe))
    }

    /// Replace metadata under caller-held exclusion, through this original
    /// directory. This does not establish any action or consent authority.
    pub(in crate::state) fn replace_file(&self, name: &str, bytes: &[u8]) -> Result<()> {
        self.replace_file_retained(name, bytes).map(drop)
    }
    pub(in crate::state) fn replace_file_retained(&self, name: &str, bytes: &[u8]) -> Result<File> {
        self.publish_file(FileEntry::Replace(name), bytes, None)
    }

    pub(in crate::state) fn replace_file_observed(
        &self,
        name: &str,
        bytes: &[u8],
        observe: &mut dyn FnMut(&File),
    ) -> Result<File> {
        self.publish_file(FileEntry::Replace(name), bytes, Some(observe))
    }

    #[cfg(target_os = "macos")]
    pub(in crate::state) const LISTING_BARRIER: &str = ".hgs-display-barrier";

    /// Only the rename event matters to the running FSEvents stream.
    /// No reader ever opens this entry or recovers it after a restart.
    #[cfg(target_os = "macos")]
    pub(in crate::state) fn signal_listing_barrier(&self) -> Result<()> {
        self.publish_file(FileEntry::ListingBarrier, &[], None).map(drop)
    }

    fn publish_file(
        &self,
        entry: FileEntry<'_>,
        bytes: &[u8],
        observe: Option<&mut dyn FnMut(&File)>,
    ) -> Result<File> {
        use std::io::Write;
        use std::os::fd::{AsRawFd, FromRawFd};
        let (name, replace, durable) = match entry {
            FileEntry::New(name) => (name, false, true),
            FileEntry::Replace(name) => (name, true, true),
            #[cfg(target_os = "macos")]
            FileEntry::ListingBarrier => (Self::LISTING_BARRIER, true, false),
        };
        if name.is_empty() || name.contains('/') || name == "." || name == ".." {
            return Err("Invalid file name".into());
        }
        let staging = c_name(std::ffi::OsStr::new(&format!(
            ".{name}.{}",
            uuid::Uuid::new_v4()
        )))?;
        let to = c_name(std::ffi::OsStr::new(name))?;
        let dir = self.file.as_raw_fd();
        // SAFETY: the parent is pinned; the staging name is new and NUL-free.
        let fd = unsafe {
            libc::openat(
                dir,
                staging.as_ptr(),
                libc::O_RDWR | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                0o600 as libc::c_uint,
            )
        };
        if fd < 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        // SAFETY: this call owns the new descriptor.
        let mut file = unsafe { File::from_raw_fd(fd) };
        let written = file
            .write_all(bytes)
            .and_then(|()| if durable { file.sync_all() } else { Ok(()) })
            .map_err(|e| e.to_string());
        if let (true, Some(observe)) = (written.is_ok(), observe) {
            observe(&file);
        }
        #[cfg(target_os = "linux")]
        let rc = written.as_ref().map_or(-1, |_| unsafe {
            libc::renameat2(dir, staging.as_ptr(), dir, to.as_ptr(), if replace { 0 } else { libc::RENAME_NOREPLACE })
        });
        #[cfg(target_os = "macos")]
        let rc = written.as_ref().map_or(-1, |_| unsafe {
            libc::renameatx_np(dir, staging.as_ptr(), dir, to.as_ptr(), if replace { 0 } else { libc::RENAME_EXCL })
        });
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        let rc = -1; // Refuse publication without an atomic no-replace primitive.
        if rc != 0 {
            let error = std::io::Error::last_os_error().to_string();
            // SAFETY: removes only this call's own staging name in the pinned parent.
            unsafe { libc::unlinkat(dir, staging.as_ptr(), 0) };
            written?;
            return Err(format!("Cannot publish {}: {error}", to.to_string_lossy()));
        }
        if !durable {
            self.verify()?;
            return Ok(file);
        }
        let synced = self.file.sync_all();
        #[cfg(test)]
        let synced = if SYNC_FAILURE.with(|slot| slot.borrow().as_ref() == Some(&self.path)) {
            Err(std::io::Error::other("fixture directory sync failure"))
        } else { synced };
        synced.map_err(|e| e.to_string())?;
        self.verify()?;
        Ok(file)
    }

    /// This pinned directory's descriptor number in this process.
    pub fn descriptor(&self) -> std::os::fd::RawFd {
        use std::os::fd::AsRawFd;
        self.file.as_raw_fd()
    }

    /// Keeps this descriptor open, at its own number, in the program the
    /// command execs. Register it after any descriptor whitelist.
    pub fn share(&self, command: &mut Command) -> std::os::fd::RawFd {
        use std::os::{fd::AsRawFd, unix::process::CommandExt};
        let fd = self.file.as_raw_fd();
        // SAFETY: only fcntl and errno access run between fork and exec. The
        // pinned file outlives spawn, which returns after exec or its failure.
        unsafe {
            command.pre_exec(move || {
                let flags = libc::fcntl(fd, libc::F_GETFD);
                if flags < 0 || libc::fcntl(fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        fd
    }

    pub fn anchor(&self, command: &mut Command) -> Result<()> {
        use std::os::{fd::AsRawFd, unix::process::CommandExt};
        let fd = self.file.as_raw_fd();
        // Only async-signal-safe work between fork and exec. The owned file is
        // alive until spawn returns; CLOEXEC closes it after fchdir succeeds.
        unsafe {
            command.pre_exec(move || {
                if libc::fchdir(fd) == 0 {
                    Ok(())
                } else {
                    Err(std::io::Error::last_os_error())
                }
            });
        }
        Ok(())
    }
}

#[cfg(unix)]
fn c_name(name: &std::ffi::OsStr) -> Result<std::ffi::CString> {
    use std::os::unix::ffi::OsStrExt;
    std::ffi::CString::new(name.as_bytes()).map_err(|e| e.to_string())
}

#[cfg(unix)]
fn open_at(parent: &File, name: &std::ffi::OsStr) -> Result<File> {
    use std::os::fd::{AsRawFd, FromRawFd};
    let name = c_name(name)?;
    let fd = unsafe {
        libc::openat(
            parent.as_raw_fd(),
            name.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(format!(
            "Cannot pin clone directory: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}

#[cfg(unix)]
fn rename_noreplace(parent: &Directory, from: &str, to: &str) -> Result<()> {
    let from = c_name(std::ffi::OsStr::new(from))?;
    let to = c_name(std::ffi::OsStr::new(to))?;
    #[cfg(target_os = "linux")]
    let rc = unsafe {
        libc::renameat2(
            parent.descriptor(),
            from.as_ptr(),
            parent.descriptor(),
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    #[cfg(target_os = "macos")]
    let rc = unsafe {
        libc::renameatx_np(
            parent.descriptor(),
            from.as_ptr(),
            parent.descriptor(),
            to.as_ptr(),
            libc::RENAME_EXCL,
        )
    };
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let rc = -1; // Refuse the removal without an atomic no-replace primitive.
    if rc != 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    Ok(())
}

#[cfg(unix)]
fn restore_or_report(parent: &Directory, private: &str, name: &str, message: &str) -> String {
    let retained = parent.path.join(private);
    #[cfg(test)]
    if FAIL_REMOVE_RESTORE.with(|slot| slot.get()) {
        return format!(
            "{message}; retained under {}: simulated restore failure",
            retained.display()
        );
    }
    match rename_noreplace(parent, private, name) {
        Ok(()) => message.to_string(),
        Err(error) => format!("{message}; retained under {}: {error}", retained.display()),
    }
}

#[cfg(windows)]
impl Directory {
    pub fn child(&self, name: &str) -> Result<Self> {
        if name.is_empty() || name.contains(['/', '\\', ':']) || name == "." || name == ".." {
            return Err("Invalid directory entry name".into());
        }
        self.verify()?;
        let child=Self::open(&self.path.join(name))?;
        self.verify()?;
        Ok(child)
    }

    /// The retained Windows directory and ancestors prohibit rename/reparse
    /// replacement while this new entry is published without clobbering one.
    pub fn write_new(&self, name: &str, bytes: &[u8]) -> Result<()> {
        self.write_new_file(name,bytes).map(drop)
    }

    /// The same publication, retaining the exact file created by this call.
    /// A later pathname open cannot stand in for that original object.
    pub fn write_new_file(&self, name: &str, bytes: &[u8]) -> Result<File> {
        windows_publication::publish(self, name, bytes, false, None)
    }

    pub(in crate::state) fn write_new_file_observed(
        &self,
        name: &str,
        bytes: &[u8],
        _observe: &mut dyn FnMut(&File),
    ) -> Result<File> {
        // Keep the existing Windows handle-sharing/lifetime contract. Until
        // pre-publication observation is supported here, advisory repair must
        // read the canonical bytes; a pathname stamp is never a substitute.
        self.write_new_file(name, bytes)
    }

    /// Replace metadata under caller-held exclusion, through this original
    /// directory. This does not establish any action or consent authority.
    pub(in crate::state) fn replace_file(&self, name: &str, bytes: &[u8]) -> Result<()> {
        self.replace_file_retained(name, bytes).map(drop)
    }
    pub(in crate::state) fn replace_file_retained(&self, name: &str, bytes: &[u8]) -> Result<File> {
        windows_publication::publish(self, name, bytes, true, None)
    }

    pub(in crate::state) fn replace_file_observed(
        &self,
        name: &str,
        bytes: &[u8],
        observe: &mut dyn FnMut(&File),
    ) -> Result<File> {
        windows_publication::publish(self, name, bytes, true, Some(observe))
    }

    pub fn open(path: &Path) -> Result<Self> {
        use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
        Self::open_windows(path, FILE_SHARE_READ, None)
    }

    /// Git for Windows publishes index.lock and config.lock by opening the
    /// containing Git directory for writing. Keep delete sharing denied and
    /// its regular HEAD pinned, so it cannot become empty or a junction.
    /// The common directory has its own HEAD pin when opening a linked entry.
    pub(in crate::state) fn git_writer(self, common: &Path) -> Result<(Self, File)> {
        use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
        let head = self.hold_file("HEAD")?;
        let writer = Self::open_windows(&self.path, FILE_SHARE_READ, Some(common))?;
        writer.verify_against(self)?;
        Ok((writer, head))
    }

    /// A cross-directory file rename reopens the retained destination for
    /// write access. Keep every ancestor delete-locked, then use the original
    /// directory handles, rather than paths, for all rename I/O.
    pub(crate) fn open_for_project_rename(path: &Path) -> Result<Self> {
        use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};
        Self::open_windows(path, FILE_SHARE_READ | FILE_SHARE_WRITE, None)
    }

    fn open_windows(path: &Path, sharing: u32, common: Option<&Path>) -> Result<Self> {
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        use windows_sys::Win32::Storage::FileSystem::*;
        let mut files = Vec::new();
        // Retain every ancestor without delete sharing and reject reparse
        // points. Ordinary opens also refuse concurrent write handles.
        for ancestor in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
            let share = if common.is_some_and(|git| ancestor == git || ancestor == path) {
                FILE_SHARE_READ | FILE_SHARE_WRITE
            } else {
                sharing
            };
            let file = OpenOptions::new()
                .read(true)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .share_mode(share)
                .open(ancestor)
                .map_err(|e| format!("Cannot pin clone directory: {e}"))?;
            let meta = file.metadata().map_err(|e| e.to_string())?;
            if !meta.is_dir() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                return Err("Clone path changed or contains a reparse point".into());
            }
            files.push(file);
        }
        let file = files.pop().ok_or("Missing clone directory")?;
        Ok(Self {
            path: path.into(),
            file,
            _ancestors: files,
        })
    }

    /// The parent and its ancestors are pinned. Keep the final regular
    /// file without sharing writes or deletes while Git uses the link.
    pub fn hold_file(&self, name: &str) -> Result<File> {
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        use windows_sys::Win32::Storage::FileSystem::*;
        if name.is_empty() || name.contains(['/', '\\', ':']) || name.ends_with(['.', ' ']) {
            return Err("Invalid file name".into());
        }
        self.verify()?;
        let file = OpenOptions::new().read(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .share_mode(FILE_SHARE_READ).open(self.path.join(name)).map_err(|e| e.to_string())?;
        let meta = file.metadata().map_err(|e| e.to_string())?;
        if !meta.is_file() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err("Expected a regular file".into());
        }
        Ok(file)
    }

    pub fn read_file(&self, name: &str, limit: usize) -> Result<Vec<u8>> {
        use std::io::Read;
        let mut bytes = Vec::new();
        self.hold_file(name)?.take(limit as u64 + 1)
            .read_to_end(&mut bytes).map_err(|e| e.to_string())?;
        if bytes.len() > limit { return Err("File is too large".into()); }
        Ok(bytes)
    }

    pub fn create(&self, name: &str, _staging: &str) -> Result<Self> {
        use windows_sys::{
            Wdk::Storage::FileSystem::{FILE_CREATE, FILE_DIRECTORY_FILE},
            Win32::Storage::FileSystem::{
                FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_TRAVERSE, READ_CONTROL,
            },
        };
        self.verify()?;
        // The exclusive creation returns the original pinned directory.
        let file = crate::platform::open_relative(
            &self.file,
            std::ffi::OsStr::new(name),
            FILE_LIST_DIRECTORY | FILE_TRAVERSE | FILE_READ_ATTRIBUTES | READ_CONTROL,
            FILE_CREATE,
            FILE_DIRECTORY_FILE,
        )
        .map_err(|error| format!("Cannot reserve clone directory: {error}"))?;
        let directory = Self {
            path: self.path.join(name),
            file,
            _ancestors: Vec::new(),
        };
        directory.verify()?;
        Ok(directory)
    }

    pub fn anchor(&self, command: &mut Command) -> Result<()> {
        self.verify()?;
        command.current_dir(&self.path);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn retired_witness_requires_a_new_private_descriptor_or_fresh_certification() {
        use std::io::Read;
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let dir = Directory::open(&crate::platform::canonical(temp.path()).unwrap()).unwrap();
        let name = "cut";
        let path = dir.path.join(name);
        dir.write_new_file(name, b"old").unwrap();
        let mut calls = 0;
        let mut result = Directory::linked_publication(|| {
            calls += 1;
            let file = dir.open_existing_optional(name)?;
            if calls == 1 {
                dir.replace_file(name, b"new")?;
            }
            Ok(file)
        })
        .unwrap()
        .unwrap();
        let mut value = String::new();
        result.read_to_string(&mut value).unwrap();
        assert_eq!(value, "new");
        assert_eq!(calls, 2);

        let mut calls = 0;
        let lost = Directory::linked_publication(|| {
            calls += 1;
            assert!(calls <= 2);
            let file = dir.open_existing_optional(name)?;
            dir.replace_file(name, b"later")?;
            Ok(file)
        })
        .unwrap();
        assert!(lost.is_none());
        assert_eq!(calls, 2);

        let second = dir.path.join("second");
        std::fs::hard_link(&path, &second).unwrap();
        assert!(dir.read_publication(name).is_err());
        std::fs::remove_file(second).unwrap();
        assert!(
            Directory::linked_publication(|| {
                let file = dir.open_existing_optional(name)?;
                dir.replace_file(name, b"unsafe")?;
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
                Ok(file)
            })
            .is_err()
        );
        std::fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink("missing", path).unwrap();
        assert!(dir.read_publication(name).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn listing_walk_reopens_a_concurrent_winner_without_following_an_alias() {
        let temp = tempfile::tempdir().unwrap();
        let root = crate::platform::canonical(temp.path()).unwrap();
        let parent = Directory::open(&root).unwrap();
        let winner = parent.ensure_listing_metadata_child("coverage").unwrap();
        let other = parent.create_inner("coverage", ".staging", Creation::Listing).unwrap();
        assert_eq!(winner.object().unwrap(), other.object().unwrap());
        assert!(!root.join(".staging").exists());
        std::os::unix::fs::symlink(root.join("coverage"), root.join("alias")).unwrap();
        assert!(parent.create_inner("alias", ".staging", Creation::Listing).is_err());
        assert!(!root.join(".staging").exists());
        assert!(parent.create("coverage", ".exclusive").is_err());
        assert!(root.join(".exclusive").is_dir());
        winner.verify().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn listing_walk_rejects_redirects_and_replaced_parents() {
        let temp = tempfile::tempdir().unwrap();
        let root = crate::platform::canonical(temp.path()).unwrap();
        let path = root.join("original/child");
        std::fs::create_dir_all(&path).unwrap();
        let held = Directory::open_listing(&path).unwrap();
        held.verify_listing().unwrap();
        std::os::unix::fs::symlink(root.join("original"), root.join("alias")).unwrap();
        assert!(Directory::open_listing(&root.join("alias")).is_err());
        assert!(Directory::open_listing(&root.join("alias/child")).is_err());
        assert!(Directory::open_listing(&path.join("..")).is_err());
        std::fs::rename(root.join("original"), root.join("old")).unwrap();
        std::fs::create_dir_all(&path).unwrap();
        assert!(held.verify_listing().is_err());
        std::fs::remove_dir_all(root.join("original")).unwrap();
        std::os::unix::fs::symlink(root.join("old"), root.join("original")).unwrap();
        assert!(held.verify_listing().is_err());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn only_the_native_listing_signal_skips_publication_sync() {
        let temp = tempfile::tempdir().unwrap();
        let path = crate::platform::canonical(temp.path()).unwrap();
        let dir = Directory::open(&path).unwrap();
        let marker = path.join(Directory::LISTING_BARRIER);
        std::fs::write(&marker, b"old signal").unwrap();
        fail_publication_sync(Some(path.clone()));
        let signal = dir.signal_listing_barrier();
        let ordinary = dir.replace_file("certificate", b"unconfirmed");
        fail_publication_sync(None);
        signal.unwrap();
        assert!(std::fs::read(marker).unwrap().is_empty());
        assert_eq!(ordinary.unwrap_err(), "fixture directory sync failure");
    }

    #[cfg(unix)]
    #[test]
    fn publication_sync_fault_matches_a_private_directory_alias() {
        let temp = tempfile::tempdir().unwrap();
        let path = crate::platform::canonical(temp.path()).unwrap();
        std::fs::create_dir(path.join("original")).unwrap();
        std::fs::create_dir(path.join("unrelated")).unwrap();
        std::os::unix::fs::symlink(path.join("original"), path.join("alias")).unwrap();
        let original = Directory::open(&path.join("original")).unwrap();
        let unrelated = Directory::open(&path.join("unrelated")).unwrap();

        fail_publication_sync(Some(path.join("alias")));
        let other = unrelated.write_new("other", b"unrelated");
        let published = original.write_new("receipt", b"visible but unconfirmed");
        let synced = original.sync();
        fail_publication_sync(None);

        other.unwrap();
        assert_eq!(published.unwrap_err(), "fixture directory sync failure");
        assert_eq!(synced.unwrap_err(), "fixture directory sync failure");
        assert_eq!(
            std::fs::read(path.join("original/receipt")).unwrap(),
            b"visible but unconfirmed"
        );
        original.sync().unwrap();
        original.write_new("after", b"confirmed").unwrap();
    }

    #[test]
    fn existing_destination_is_never_replaced() {
        let temp = tempfile::tempdir().unwrap();
        let path = crate::platform::canonical(temp.path()).unwrap();
        let parent = Directory::open(&path).unwrap();
        std::fs::create_dir(path.join("existing")).unwrap();
        std::fs::write(path.join("existing/foreign"), "retained").unwrap();
        assert!(parent.create("existing", ".staging").is_err());
        assert_eq!(
            std::fs::read_to_string(path.join("existing/foreign")).unwrap(),
            "retained"
        );
    }

    #[cfg(unix)]
    #[test]
    fn parent_replacement_before_creation_refuses_all_mutation() {
        let temp = tempfile::tempdir().unwrap();
        let path = crate::platform::canonical(temp.path()).unwrap();
        std::fs::create_dir(path.join("parent")).unwrap();
        let parent = Directory::open(&path.join("parent")).unwrap();
        std::fs::rename(path.join("parent"), path.join("owned")).unwrap();
        std::fs::create_dir(path.join("parent")).unwrap();
        std::fs::write(path.join("parent/foreign"), "retained").unwrap();
        assert!(parent.create("checkout", ".staging").is_err());
        assert_eq!(std::fs::read_dir(path.join("parent")).unwrap().count(), 1);
        assert_eq!(std::fs::read_dir(path.join("owned")).unwrap().count(), 0);
        // Causal control: the former pathname-based mkdir accepts this replacement.
        std::fs::create_dir(path.join("parent/checkout")).unwrap();
        assert!(path.join("parent/checkout").is_dir());
    }

    #[cfg(unix)]
    #[test]
    fn remove_own_keeps_a_foreign_directory_at_the_pinned_parents_name() {
        let temp = tempfile::tempdir().unwrap();
        let path = crate::platform::canonical(temp.path()).unwrap();
        let parent_path = path.join("parent");
        std::fs::create_dir(&parent_path).unwrap();
        let parent = Directory::open(&parent_path).unwrap();
        let created = parent.create("leaf", ".staging").unwrap();
        let created_object = created.object().unwrap();

        // Replace the pinned parent with a new directory at the same path, move
        // the created leaf into the replacement so `created.path` still resolves
        // to the original object, and leave a FOREIGN empty directory at "leaf"
        // inside the pinned (now detached) parent. A removal that trusts only
        // the pathname would delete the foreign directory, not the created one.
        let detached = path.join("detached");
        std::fs::rename(&parent_path, &detached).unwrap();
        std::fs::create_dir(&parent_path).unwrap();
        std::fs::rename(detached.join("leaf"), parent_path.join("leaf")).unwrap();
        std::fs::create_dir(detached.join("leaf")).unwrap();

        assert!(created.remove_own(&parent).is_err());
        assert!(
            detached.join("leaf").is_dir(),
            "the foreign directory must survive the removal attempt"
        );
        assert_eq!(
            std::fs::read_dir(detached.join("leaf")).unwrap().count(),
            0,
            "the foreign directory must be left intact"
        );
        // Ownership could not be proven on the original name, so no private
        // rename may have occurred: the published name is left untouched.
        assert!(
            std::fs::read_dir(&detached).unwrap().all(|entry| !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".zerus-retire-")),
            "an unowned name must never be renamed to a private name"
        );
        // The created directory, now under the replacement parent, is untouched.
        assert!(parent_path.join("leaf").is_dir());
        assert_eq!(created.object().unwrap(), created_object);
    }

    #[cfg(unix)]
    #[test]
    fn remove_own_restores_a_directory_swapped_in_between_check_and_detach() {
        let temp = tempfile::tempdir().unwrap();
        let path = crate::platform::canonical(temp.path()).unwrap();
        let parent = Directory::open(&path).unwrap();
        let created = parent.create("leaf", ".staging").unwrap();
        let created_object = created.object().unwrap();

        // Swap the published name after the ownership check but before the
        // detach: the created leaf is moved aside and a FOREIGN empty directory
        // takes its name. The removal must not delete the swapped-in entry.
        let fault_path = path.clone();
        set_remove_own_fault(Some(Box::new(move || {
            std::fs::rename(fault_path.join("leaf"), fault_path.join("original-leaf")).unwrap();
            std::fs::create_dir(fault_path.join("leaf")).unwrap();
        })));
        let result = created.remove_own(&parent);
        set_remove_own_fault(None);

        assert!(result.is_err(), "a swapped-in entry must never be removed");
        // The swapped-in (foreign) directory is restored to the published name.
        assert!(path.join("leaf").is_dir(), "the published name must stay intact");
        assert_eq!(
            std::fs::read_dir(path.join("leaf")).unwrap().count(),
            0,
            "the foreign directory must be left intact"
        );
        // The created directory moved aside by the fault survives untouched.
        assert!(path.join("original-leaf").is_dir());
        assert_eq!(created.object().unwrap(), created_object);
        // No private retire name is left behind.
        assert!(
            std::fs::read_dir(&path).unwrap().all(|entry| !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".zerus-retire-")),
            "no private retire name may remain after a restoration"
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_created_directory_handle_can_read_its_original_security() {
        let temp = tempfile::tempdir().unwrap();
        let path = crate::platform::canonical(temp.path()).unwrap();
        let parent = Directory::open(&path).unwrap();
        let created = parent.create("store", "unused").unwrap();
        // Keep the creation handle: reopening first would hide missing rights
        // because Directory::open requests GENERIC_READ (with READ_CONTROL).
        let expected =
            crate::platform::verify_private(&created.path, crate::platform::Private::Directory)
                .unwrap();
        assert_eq!(created.private().unwrap(), expected);
        assert_eq!(
            Directory::open(&created.path).unwrap().private().unwrap(),
            expected
        );
        created.verify().unwrap();
    }

    /// Task #421 (os error 32 of 2026-11-09): a directory pinned by open or
    /// by create accepts a file published into it.
    #[cfg(windows)]
    #[test]
    fn a_pinned_directory_accepts_a_published_file() {
        let temp = tempfile::tempdir().unwrap();
        let path = crate::platform::canonical(temp.path()).unwrap();
        let parent = Directory::open(&path).unwrap();
        parent.write_new("opened.json", b"one").unwrap();
        let created = parent.create("backup", "unused").unwrap();
        created.write_new("created.json", b"two").unwrap();
        created.write_new_file("retained.json", b"three").unwrap();
        assert_eq!(std::fs::read(path.join("opened.json")).unwrap(), b"one");
        assert_eq!(std::fs::read(path.join("backup/created.json")).unwrap(), b"two");
        assert_eq!(std::fs::read(path.join("backup/retained.json")).unwrap(), b"three");
        // Publication never clobbers, and the pins still deny a rename.
        assert!(created.write_new("created.json", b"other").is_err());
        assert!(std::fs::rename(&created.path, path.join("moved")).is_err());
        created.verify().unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn pinned_ancestors_and_destination_deny_replacement() {
        let temp = tempfile::tempdir().unwrap();
        let path = crate::platform::canonical(temp.path()).unwrap();
        std::fs::create_dir(path.join("parent")).unwrap();
        let parent = Directory::open(&path.join("parent")).unwrap();
        let owned = parent.create("checkout", "unused").unwrap();
        assert!(std::fs::rename(&owned.path, path.join("moved-child")).is_err());
        assert!(std::fs::rename(&parent.path, path.join("moved-parent")).is_err());
        owned.verify().unwrap();
        drop(owned);
        drop(parent);
        // Causal control: identical renames succeed after releasing the handles.
        std::fs::rename(path.join("parent/checkout"), path.join("moved-child")).unwrap();
        std::fs::rename(path.join("parent"), path.join("moved-parent")).unwrap();
    }
}
