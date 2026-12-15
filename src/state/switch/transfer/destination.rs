//! Destination operations stay below the originally opened directory.
use super::*;
use crate::state::repositories::directory::Directory;
use std::fs::File;

#[cfg(windows)]
pub(super) use crate::state::repositories::directory::WindowsStaging as Staging;

pub(super) struct Destination {
    anchor: Directory,
    selected: PathBuf,
    missing: Vec<String>,
}
impl std::fmt::Debug for Destination {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Destination")
            .field("selected", &self.selected)
            .finish_non_exhaustive()
    }
}
impl Destination {
    /// Read-only preflight pins the deepest existing ancestor. Missing child
    /// directories are created only after the explicit Switch reaches copying.
    pub(super) fn pin(parent: &Path) -> Result<Self> {
        let mut selected = parent.to_path_buf();
        let mut missing = Vec::new();
        loop {
            match std::fs::symlink_metadata(&selected) {
                Ok(_) => break,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    let leaf = selected
                        .file_name()
                        .and_then(|s| s.to_str())
                        .ok_or("Invalid conversation directory")?
                        .to_owned();
                    missing.push(leaf);
                    if !selected.pop() {
                        return Err("Missing conversation directory ancestor".into());
                    }
                }
                Err(e) => return Err(e.to_string()),
            }
        }
        missing.reverse();
        let path = crate::platform::canonical(&selected).map_err(|e| e.to_string())?;
        let anchor = Directory::open(&path)?;
        let pinned = Self {
            anchor,
            selected,
            missing,
        };
        pinned.verify()?;
        Ok(pinned)
    }
    pub(super) fn verify(&self) -> Result<()> {
        self.anchor.verify()?;
        let current = crate::platform::canonical(&self.selected).map_err(|e| e.to_string())?;
        if Directory::open(&current)?.object()? != self.anchor.object()? {
            return Err("The conversation destination directory changed".into());
        }
        Ok(())
    }
    pub(super) fn anchor(&self) -> &Directory {
        &self.anchor
    }
    pub(super) fn open(&self) -> Result<Vec<Directory>> {
        self.open_after(|| Ok(()))
    }
    fn open_after(&self, after_verify: impl FnOnce() -> Result<()>) -> Result<Vec<Directory>> {
        self.verify()?;
        after_verify()?;
        let mut held = Vec::new();
        let opened = self.create_missing(&mut held);
        #[cfg(unix)]
        let opened = opened.map_err(|error| self.rollback(&held, error));
        opened?;
        Ok(held)
    }

    fn create_missing(&self, held: &mut Vec<Directory>) -> Result<()> {
        for name in &self.missing {
            // This name was absent at admission. Never adopt a directory
            // that arrived while the original session was being paused.
            let parent: &Directory = held.last().unwrap_or(&self.anchor);
            let staging = format!(".zerus-dir-{}", uuid::Uuid::new_v4());
            #[cfg(unix)]
            let next = parent.create_history(name, &staging)?;
            #[cfg(windows)]
            let next = parent.create(name, &staging)?;
            held.push(next);
        }
        self.verify()?;
        for directory in held {
            directory.verify()?;
        }
        Ok(())
    }
}

#[cfg(unix)]
impl Destination {
    pub(super) fn rollback(&self, held: &[Directory], error: String) -> String {
        match self.remove_created(held) {
            Ok(()) => error,
            Err(retained) => format!("{error}; {retained}"),
        }
    }

    /// Removes only the provider-history directories this attempt created,
    /// deepest first. A pre-existing anchor is never removed, and the walk
    /// stops at the first directory that is non-empty or whose identity
    /// changed. No fallback and no recursion. The error is propagated so the
    /// Switch caller learns any retained private-name path.
    fn remove_created(&self, held: &[Directory]) -> Result<()> {
        for index in (0..held.len()).rev() {
            let parent = if index == 0 {
                &self.anchor
            } else {
                &held[index - 1]
            };
            held[index].remove_own(parent)?;
        }
        Ok(())
    }
}

pub(super) fn open(directory: &Directory, name: &str, create: bool) -> Result<File> {
    if name.is_empty() || name.contains(['/', '\\', ':']) || name == "." || name == ".." {
        return Err("Invalid conversation filename".into());
    }
    #[cfg(unix)]
    {
        use std::os::fd::FromRawFd;
        let name = std::ffi::CString::new(name).map_err(|e| e.to_string())?;
        let flags = if create {
            libc::O_RDWR | libc::O_CREAT | libc::O_EXCL
        } else {
            libc::O_RDONLY
        };
        // SAFETY: one checked component relative to the retained parent.
        let fd = unsafe {
            libc::openat(
                directory.descriptor(),
                name.as_ptr(),
                flags | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC,
                0o600 as libc::c_uint,
            )
        };
        if fd < 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        Ok(unsafe { File::from_raw_fd(fd) })
    }
    #[cfg(windows)]
    {
        // Directory retains every ancestor without write/delete sharing on
        // Windows, so this path cannot be redirected while it is held.
        let mut options = std::fs::OpenOptions::new();
        options.read(true).write(create).create_new(create);
        crate::platform::no_follow(&mut options)
            .open(directory.path.join(name))
            .map_err(|e| e.to_string())
    }
}

#[cfg(windows)]
pub(super) fn open_for_removal(directory: &Directory, name: &str) -> Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        DELETE, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_READ, READ_CONTROL,
        SYNCHRONIZE,
    };

    if name.is_empty() || name.contains(['/', '\\', ':']) || name == "." || name == ".." {
        return Err("Invalid conversation filename".into());
    }
    directory.verify()?;
    // Deny concurrent writers and deleters from the verification through
    // disposition. As with ordinary destination opens, the parent stays pinned.
    std::fs::OpenOptions::new()
        .access_mode(DELETE | FILE_READ_ATTRIBUTES | READ_CONTROL | SYNCHRONIZE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .share_mode(FILE_SHARE_READ)
        .open(directory.path.join(name))
        .map_err(|e| e.to_string())
}

#[cfg(windows)]
pub(super) fn remove(file: File) -> Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FileDispositionInfo, SetFileInformationByHandle, FILE_DISPOSITION_INFO,
    };

    let info = FILE_DISPOSITION_INFO { DeleteFile: true };
    // SAFETY: the caller verified this open DELETE-capable file. Windows
    // applies disposition through that handle and removes it on close.
    if unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            (&info as *const FILE_DISPOSITION_INFO).cast(),
            std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    } == 0
    {
        return Err(std::io::Error::last_os_error().to_string());
    }
    Ok(())
}

pub(super) fn exists(directory: &Directory, name: &str) -> Result<bool> {
    #[cfg(unix)]
    {
        let name = std::ffi::CString::new(name).map_err(|e| e.to_string())?;
        let mut metadata: libc::stat = unsafe { std::mem::zeroed() };
        if unsafe {
            libc::fstatat(
                directory.descriptor(),
                name.as_ptr(),
                &mut metadata,
                libc::AT_SYMLINK_NOFOLLOW,
            )
        } == 0
        {
            return Ok(true);
        }
        let e = std::io::Error::last_os_error();
        if e.kind() == std::io::ErrorKind::NotFound {
            Ok(false)
        } else {
            Err(e.to_string())
        }
    }
    #[cfg(windows)]
    {
        match std::fs::symlink_metadata(directory.path.join(name)) {
            Ok(_) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e.to_string()),
        }
    }
}

// This field drops after the staged file handle. On Windows an unlinked
// open file can stay delete-pending until that handle closes.
#[cfg(unix)]
struct PrivateStage<'a> {
    original: Option<Directory>,
    parent: &'a Directory,
    name: String,
    retire: bool,
}
#[cfg(unix)]
impl Drop for PrivateStage<'_> {
    fn drop(&mut self) {
        if !self.retire {
            return;
        }
        let Some(original) = self.original.as_ref() else {
            return;
        };
        if original.verify().is_err() {
            return;
        }
        let path = self.parent.path.join(&self.name);
        if original.path != path {
            return;
        }
        drop(self.original.take());
        #[cfg(unix)]
        {
            let name = std::ffi::CString::new(self.name.as_str()).expect("generated name");
            // Only the checked empty private staging directory; never recursive.
            unsafe { libc::unlinkat(self.parent.descriptor(), name.as_ptr(), libc::AT_REMOVEDIR) };
            let _ = path;
        }
        #[cfg(windows)]
        {
            let _ = std::fs::remove_dir(path);
        }
    }
}

#[cfg(unix)]
pub(super) struct Staging<'a> {
    directory: &'a Directory,
    pub file: File,
    staging: std::cell::RefCell<PrivateStage<'a>>,
    pending: std::cell::Cell<bool>,
}
#[cfg(unix)]
impl<'a> Staging<'a> {
    pub(super) fn create(directory: &'a Directory) -> Result<Self> {
        let name = format!(".zerus-conversation-{}", uuid::Uuid::new_v4());
        // A Zerus-created 0700 directory keeps random staging names separate
        // from native histories and ordinary concurrent person/agent activity.
        let staging = directory.create(&name, &format!(".zerus-stage-{}", uuid::Uuid::new_v4()))?;
        if !staging.private()? {
            return Err("The conversation staging directory must be private".into());
        }
        let file = open(&staging, "conversation.tmp", true)?;
        Ok(Self {
            directory,
            file,
            staging: std::cell::RefCell::new(PrivateStage {
                original: Some(staging),
                parent: directory,
                name,
                retire: false,
            }),
            pending: std::cell::Cell::new(true),
        })
    }
    fn verify(&self, staging: &Directory) -> Result<()> {
        staging.verify()?;
        let named = open(staging, "conversation.tmp", false)?;
        let original = crate::platform::FileIdentity::of(&self.file).map_err(|e| e.to_string())?;
        let current = crate::platform::FileIdentity::of(&named).map_err(|e| e.to_string())?;
        if original != current {
            return Err("The original conversation staging file changed; retained without publication or cleanup".into());
        }
        Ok(())
    }
    pub(super) fn publish(&self, name: &str) -> Result<()> {
        self.publish_then(name, |_| Ok(()))
    }
    fn publish_then(&self, name: &str, after_link: impl FnOnce(&Self) -> Result<()>) -> Result<()> {
        {
            let held = self.staging.borrow();
            let staging = held
                .original
                .as_ref()
                .ok_or("Missing original staging directory")?;
            // A detected substitution always refuses, even where fd linking
            // could still publish the original. Never unlink the substitute.
            self.verify(staging)?;
            #[cfg(unix)]
            {
                let to = std::ffi::CString::new(name).map_err(|e| e.to_string())?;
                #[cfg(target_os = "linux")]
                let (from_dir, from, flags) = {
                    use std::os::fd::AsRawFd;
                    // proc's descriptor link is bound to the held original;
                    // unlike AT_EMPTY_PATH this needs no DAC capability.
                    (
                        libc::AT_FDCWD,
                        std::ffi::CString::new(format!("/proc/self/fd/{}", self.file.as_raw_fd()))
                            .unwrap(),
                        libc::AT_SYMLINK_FOLLOW,
                    )
                };
                #[cfg(not(target_os = "linux"))]
                let (from_dir, from, flags) =
                    (staging.descriptor(), c"conversation.tmp".to_owned(), 0);
                // Both source custody and the original destination are pinned.
                // Non-Linux Unix checks the private source name immediately
                // before this no-replace link (see the documented threat model).
                if unsafe {
                    libc::linkat(
                        from_dir,
                        from.as_ptr(),
                        self.directory.descriptor(),
                        to.as_ptr(),
                        flags,
                    )
                } != 0
                {
                    return Err(format!(
                        "Cannot publish conversation without replacement: {}",
                        std::io::Error::last_os_error()
                    ));
                }
                if unsafe { libc::fsync(self.directory.descriptor()) } != 0 {
                    return Err(std::io::Error::last_os_error().to_string());
                }
            }
            #[cfg(windows)]
            {
                // Native Directory sharing prevents ancestor replacement.
                // Unsupported hard-link filesystems refuse rather than replace.
                std::fs::hard_link(
                    staging.path.join("conversation.tmp"),
                    self.directory.path.join(name),
                )
                .map_err(|e| e.to_string())?;
            }
        }
        after_link(self)?;
        #[cfg(unix)]
        {
            self.cleanup()
        }
        #[cfg(windows)]
        {
            // Keep the source name until final target verification. Deleting
            // an open Windows link can otherwise obstruct the target read.
            let held = self.staging.borrow();
            self.verify(
                held.original
                    .as_ref()
                    .ok_or("Missing original staging directory")?,
            )
        }
    }
    pub(super) fn cleanup(&self) -> Result<()> {
        if !self.pending.get() {
            return Ok(());
        }
        let mut held = self.staging.borrow_mut();
        let staging = held
            .original
            .as_ref()
            .ok_or("Missing original staging directory")?;
        // The second witness is required independently of publication. If
        // anything changed, leave every name/object in place and refuse.
        self.verify(staging)?;
        #[cfg(unix)]
        if unsafe { libc::unlinkat(staging.descriptor(), c"conversation.tmp".as_ptr(), 0) } != 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        #[cfg(windows)]
        std::fs::remove_file(staging.path.join("conversation.tmp")).map_err(|e| e.to_string())?;
        self.pending.set(false);
        held.retire = true;

        Ok(())
    }
    #[cfg(test)]
    fn private_for_test(&self) -> Result<bool> {
        self.staging.borrow().original.as_ref().unwrap().private()
    }

    #[cfg(test)]
    pub(super) fn substitute_for_test(&self) -> PathBuf {
        let held = self.staging.borrow();
        let path = held
            .original
            .as_ref()
            .unwrap()
            .path
            .join("conversation.tmp");
        std::fs::rename(&path, path.with_extension("retained")).unwrap();
        std::fs::write(&path, "foreign staging bytes").unwrap();
        path
    }
}
#[cfg(unix)]
impl Drop for Staging<'_> {
    fn drop(&mut self) {
        let _ = self.cleanup();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn refusing_a_later_component_rolls_back_an_empty_prefix() {
        let root = tempfile::tempdir().unwrap();
        let mut destination = Destination::pin(&root.path().join("created")).unwrap();
        destination.missing.push("a".repeat(4096));
        assert!(destination.open().is_err());
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn an_anchor_swapped_before_child_creation_receives_no_directories() {
        let root = tempfile::tempdir().unwrap();
        let original = root.path().join("anchor");
        let retained = root.path().join("retained");
        std::fs::create_dir(&original).unwrap();
        let destination = Destination::pin(&original.join("missing/child")).unwrap();
        let result = destination.open_after(|| {
            std::fs::rename(&original, &retained).unwrap();
            std::fs::create_dir(&original).unwrap();
            Ok(())
        });
        assert!(result.is_err());
        assert_eq!(std::fs::read_dir(&original).unwrap().count(), 0);
        assert_eq!(std::fs::read_dir(&retained).unwrap().count(), 0);
    }

    #[test]
    fn a_changed_staging_name_refuses_publication_and_drop_never_unlinks_it() {
        let root = tempfile::tempdir().unwrap();
        let parent = Directory::open(&crate::platform::canonical(root.path()).unwrap()).unwrap();
        let mut staging = Staging::create(&parent).unwrap();
        staging.file.write_all(b"original").unwrap();
        staging.file.sync_all().unwrap();
        let foreign = staging.substitute_for_test();
        assert!(staging.publish("target").is_err());
        drop(staging);
        assert!(!root.path().join("target").exists());
        assert_eq!(std::fs::read(&foreign).unwrap(), b"foreign staging bytes");
        assert_eq!(
            std::fs::read(foreign.with_extension("retained")).unwrap(),
            b"original"
        );
    }

    #[test]
    fn a_staging_change_after_publication_refuses_cleanup_and_keeps_both_originals() {
        let root = tempfile::tempdir().unwrap();
        let parent = Directory::open(&crate::platform::canonical(root.path()).unwrap()).unwrap();
        let mut staging = Staging::create(&parent).unwrap();
        staging.file.write_all(b"original").unwrap();
        staging.file.sync_all().unwrap();
        let mut foreign = None;
        let result = staging.publish_then("target", |stage| {
            foreign = Some(stage.substitute_for_test());
            Ok(())
        });
        assert!(result.is_err());
        drop(staging);
        let foreign = foreign.unwrap();
        assert_eq!(
            std::fs::read(root.path().join("target")).unwrap(),
            b"original"
        );
        assert_eq!(std::fs::read(&foreign).unwrap(), b"foreign staging bytes");
        #[cfg(unix)]
        assert_eq!(
            std::fs::read(foreign.with_extension("retained")).unwrap(),
            b"original"
        );
        #[cfg(windows)]
        assert!(!foreign.with_extension("retained").exists(),
            "same-parent publication consumed the original staging name; no fabricated second original");
    }

    #[test]
    fn successful_publication_removes_only_its_own_private_staging() {
        let root = tempfile::tempdir().unwrap();
        let parent = Directory::open(&crate::platform::canonical(root.path()).unwrap()).unwrap();
        let mut staging = Staging::create(&parent).unwrap();
        let private = staging.private_for_test().unwrap();
        assert!(private);
        staging.file.write_all(b"original").unwrap();
        staging.file.sync_all().unwrap();
        staging.publish("target").unwrap();
        drop(staging);
        assert_eq!(
            std::fs::read(root.path().join("target")).unwrap(),
            b"original"
        );
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 1);
    }
}
