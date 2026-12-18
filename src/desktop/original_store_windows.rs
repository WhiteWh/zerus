//! Hold the private state tree without delete sharing. A pinned directory
//! cannot be renamed out from under a receipt or a session lookup.
use sha2::{Digest, Sha256};
use std::{
    fs::{File, OpenOptions},
    io::{self, Read},
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};
use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ};
use zerus_client_core::desktop::creation_launch::AGENTS;
use zerus_windows_private::{directory, DirectoryGuard};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::desktop) enum Failure {
    Missing,
    Unavailable,
    Changed,
}

#[derive(Default)]
pub(in crate::desktop) struct Evidence {
    file: Option<File>,
    folder: Option<DirectoryGuard>,
}

pub(in crate::desktop) struct Roots {
    path: PathBuf,
    name: &'static str,
    _root: DirectoryGuard,
    _folder: Option<DirectoryGuard>,
}

fn component(name: &str) -> io::Result<&str> {
    if name.is_empty() || name.contains(['/', '\\', ':']) || name.ends_with(['.', ' ']) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(name)
}

impl Roots {
    pub(in crate::desktop) fn open(path: &Path, name: &'static str) -> io::Result<Self> {
        let root = directory(path, false)?;
        let folder = match directory(&path.join(component(name)?), false) {
            Ok(folder) => Some(folder),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        Ok(Self {
            path: path.to_owned(),
            name,
            _root: root,
            _folder: folder,
        })
    }
    pub(in crate::desktop) fn sibling(&self, name: &'static str) -> io::Result<Self> {
        Self::open(&self.path, name)
    }
    pub(in crate::desktop) fn root_current(&self) -> bool {
        directory(&self.path, false).is_ok()
    }
    fn parent(&self, path: &[&str]) -> io::Result<(DirectoryGuard, PathBuf)> {
        let (last, dirs) = path.split_last().ok_or(io::ErrorKind::InvalidInput)?;
        let mut parent = self.path.clone();
        for dir in dirs {
            parent.push(component(dir)?);
        }
        Ok((directory(&parent, false)?, parent.join(component(last)?)))
    }
    pub(in crate::desktop) fn absent(&self, path: &[&str]) -> io::Result<bool> {
        match self
            .parent(path)
            .and_then(|(_guard, name)| std::fs::symlink_metadata(name))
        {
            Ok(_) => Ok(false),
            Err(e) if e.kind() == io::ErrorKind::NotFound && self.root_current() => Ok(true),
            Err(e) => Err(e),
        }
    }
    pub(in crate::desktop) fn open_file(&self, path: &[&str]) -> io::Result<File> {
        let (_guard, name) = self.parent(path)?;
        let file = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(name)?;
        zerus_windows_private::verify(&file, false)?;
        Ok(file)
    }
}

pub(in crate::desktop) fn read(
    roots: &Roots,
    request: &uuid::Uuid,
    limit: usize,
    between: &dyn Fn(),
) -> (Result<Vec<u8>, Failure>, Evidence) {
    let mut held = Evidence::default();
    let failure = |e: io::Error| {
        if e.kind() == io::ErrorKind::NotFound && roots.root_current() {
            Failure::Missing
        } else {
            Failure::Unavailable
        }
    };
    let observed = (|| {
        held.folder = Some(directory(&roots.path.join(roots.name), false).map_err(failure)?);
        // No sharing for writes or deletes from open through settlement.
        let file = held.file.insert(
            roots
                .open_file(&[roots.name, &format!("{request}.json")])
                .map_err(failure)?,
        );
        let before = file.metadata().map_err(|_| Failure::Unavailable)?;
        if before.len() > limit as u64 {
            return Err(Failure::Unavailable);
        }
        let mut bytes = Vec::new();
        (&*file)
            .take(limit as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| Failure::Unavailable)?;
        between();
        if bytes.len() as u64 != before.len()
            || !roots.root_current()
            || zerus_windows_private::verify(file, false).is_err()
        {
            return Err(Failure::Changed);
        }
        Ok(bytes)
    })();
    (observed, held)
}

include!("original_store_session.rs");
