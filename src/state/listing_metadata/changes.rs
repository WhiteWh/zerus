//! Bounded namespace hints, never proof that a source is present or absent.
//! Native versions from the census remain the evidence for every row.
use super::*;

pub(super) struct Batch {
    pub entries: usize,
    pub keys: Vec<Key>,
    pub caught_up: bool,
    pub restart: bool,
    pub rename: bool,
}

pub(super) fn qualified() -> bool {
    cfg!(any(target_os = "linux", target_os = "macos"))
}

#[cfg(target_os = "linux")]
pub(super) use linux::Changes;

// Repair can run with a pre-existing activation marker even on an unqualified
// computer. A marker alone never enables native coverage.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(super) struct Changes;
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
impl Changes {
    pub fn new(_: &Path) -> anyhow::Result<Option<Self>> {
        Ok(None)
    }
    pub fn drain(&mut self, _: usize) -> anyhow::Result<Batch> {
        unreachable!("no native change feed on an unqualified platform")
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use std::{
        collections::{BTreeMap, BTreeSet},
        ffi::{CString, OsStr},
        fs, io,
        os::{
            fd::{AsRawFd, FromRawFd, OwnedFd},
            unix::ffi::OsStrExt,
        },
    };

    const BUFFER: usize = 64 << 10;
    const MASK: u32 = libc::IN_CREATE
        | libc::IN_DELETE
        | libc::IN_MOVED_FROM
        | libc::IN_MOVED_TO
        | libc::IN_MODIFY
        | libc::IN_CLOSE_WRITE
        | libc::IN_ATTRIB
        | libc::IN_DELETE_SELF
        | libc::IN_MOVE_SELF
        | libc::IN_ONLYDIR
        | libc::IN_DONT_FOLLOW;

    pub(in crate::state::listing_metadata) struct Changes {
        fd: OwnedFd,
        root: PathBuf,
        watches: BTreeMap<i32, PathBuf>,
        namespaces: BTreeSet<PathBuf>,
        buffer: Vec<u8>,
        offset: usize,
        length: usize,
    }
    fn unavailable(error: impl std::fmt::Display) -> anyhow::Error {
        anyhow::anyhow!("Session display change coverage is unavailable: {error}")
    }
    impl Changes {
        pub fn new(root: &Path) -> anyhow::Result<Option<Self>> {
            Self::install(root, |fd, name, mask| {
                let result = unsafe { libc::inotify_add_watch(fd, name.as_ptr(), mask) };
                if result < 0 {
                    Err(io::Error::last_os_error())
                } else {
                    Ok(result)
                }
            })
        }
        fn install(
            root: &Path,
            mut watch: impl FnMut(i32, &CString, u32) -> io::Result<i32>,
        ) -> anyhow::Result<Option<Self>> {
            let raw = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
            if raw < 0 {
                return Err(unavailable(io::Error::last_os_error()));
            }
            let fd = unsafe { OwnedFd::from_raw_fd(raw) };
            let mut namespaces = BTreeSet::new();
            namespaces.insert(root.to_path_buf());
            for folder in
                storage::BINDING_DIRS
                    .into_iter()
                    .chain(["renames", "name_routes", "labels"])
            {
                let mut path = root.to_path_buf();
                for part in Path::new(folder).components() {
                    path.push(part);
                    namespaces.insert(path.clone());
                }
            }
            // Only the fixed namespace directories and their containers are
            // watched. Native quotas are never evaded with per-file watches.
            anyhow::ensure!(
                namespaces.len() <= 16,
                "Display watch namespace exceeds its bound"
            );
            let mut watches = BTreeMap::new();
            for path in &namespaces {
                match fs::symlink_metadata(path) {
                    Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                    Err(e) => return Err(unavailable(e)),
                    Ok(m) => anyhow::ensure!(
                        m.is_dir() && !m.file_type().is_symlink(),
                        "Unverified display watch namespace"
                    ),
                }
                let name = CString::new(path.as_os_str().as_bytes())?;
                let wd = watch(fd.as_raw_fd(), &name, MASK).map_err(|error| {
                    if error.raw_os_error() == Some(libc::ENOSPC) {
                        unavailable("the native inotify watch limit is exhausted")
                    } else {
                        unavailable(error)
                    }
                })?;
                watches.insert(wd, path.clone());
            }
            Ok(Some(Self {
                fd,
                root: root.to_path_buf(),
                watches,
                namespaces,
                buffer: vec![0; BUFFER],
                offset: 0,
                length: 0,
            }))
        }
        /// Only a wake-up hint. Leave every event, including overflow, for
        /// the next guarded drain. Interruptions just end the idle wait.
        pub fn wait_for_activity(&self, millis: i32) {
            if self.offset == self.length {
                let mut event = libc::pollfd { fd: self.fd.as_raw_fd(), events: libc::POLLIN, revents: 0 };
                // SAFETY: the owned descriptor and single pollfd live across poll.
                unsafe { libc::poll(&mut event, 1, millis) };
            }
        }

        pub fn drain(&mut self, limit: usize) -> anyhow::Result<Batch> {
            let mut batch = Batch {
                entries: 0,
                keys: Vec::new(),
                caught_up: false,
                restart: false,
                rename: false,
            };
            let mut keys = BTreeSet::new();
            while batch.entries < limit {
                if self.offset == self.length {
                    let read = unsafe {
                        libc::read(self.fd.as_raw_fd(), self.buffer.as_mut_ptr().cast(), BUFFER)
                    };
                    if read < 0 {
                        let error = io::Error::last_os_error();
                        if error.kind() == io::ErrorKind::WouldBlock {
                            batch.caught_up = true;
                            break;
                        }
                        return Err(unavailable(error));
                    }
                    anyhow::ensure!(read > 0, "Display change feed ended");
                    self.offset = 0;
                    self.length = read as usize;
                }
                let size = std::mem::size_of::<libc::inotify_event>();
                anyhow::ensure!(
                    self.length - self.offset >= size,
                    "Truncated display change event"
                );
                let event = unsafe {
                    std::ptr::read_unaligned(
                        self.buffer
                            .as_ptr()
                            .add(self.offset)
                            .cast::<libc::inotify_event>(),
                    )
                };
                let end = self
                    .offset
                    .checked_add(size)
                    .and_then(|n| n.checked_add(event.len as usize))
                    .filter(|n| *n <= self.length)
                    .ok_or_else(|| unavailable("invalid event length"))?;
                let name = &self.buffer[self.offset + size..end];
                let name = &name[..name.iter().position(|b| *b == 0).unwrap_or(name.len())];
                self.offset = end;
                batch.entries += 1;
                if event.mask
                    & (libc::IN_Q_OVERFLOW
                        | libc::IN_UNMOUNT
                        | libc::IN_IGNORED
                        | libc::IN_MOVE_SELF
                        | libc::IN_DELETE_SELF)
                    != 0
                {
                    batch.restart = true;
                    break;
                }
                let parent = self
                    .watches
                    .get(&event.wd)
                    .ok_or_else(|| unavailable("unknown native watch"))?;
                let path = if name.is_empty() {
                    parent.clone()
                } else {
                    parent.join(OsStr::from_bytes(name))
                };
                let rename = path.starts_with(self.root.join("renames"));
                let control = rename
                    || ["name_routes", "labels"]
                        .iter()
                        .any(|p| path.starts_with(self.root.join(p)));
                let namespace_change = event.mask
                    & (libc::IN_CREATE | libc::IN_DELETE | libc::IN_MOVED_FROM | libc::IN_MOVED_TO)
                    != 0;
                if (control && !name.is_empty())
                    || (event.mask & libc::IN_ISDIR != 0
                        && namespace_change
                        && self.namespaces.contains(&path))
                {
                    batch.rename = rename;
                    batch.restart = true;
                    break;
                }
                if let Some(key) = Key::at(&self.root, &path) {
                    keys.insert(key.0);
                }
            }
            batch.keys = keys.into_iter().map(Key).collect();
            Ok(batch)
        }
    }
    #[cfg(test)]
    mod tests;
}

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub(super) use macos::Changes;
