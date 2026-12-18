//! Windows storage for the shared preparation, review and release protocol.
//! Parent guards deny renames. Reads and deletes use the exact private file,
//! with one ordinary data stream, one link and a native version.
use super::{Identity, Version, INPUTS, STAGING};
use std::{fs::File, io, path::Path, time::Instant};
pub(super) use zerus_windows_private::slots::Folder;
use zerus_windows_private::slots::{version, Version as FileVersion};

pub(in crate::desktop::task_message) struct Held {
    pub(super) file: Folder,
}
impl Held {
    #[cfg(test)]
    pub(in crate::desktop::task_message) fn path(&self) -> &Path {
        self.file.path()
    }
    pub(super) fn sync(&self) -> io::Result<()> {
        // Windows writes through the file handle. Revalidate the held folder
        // after publication or delete disposition.
        self.file.version().map(drop)
    }
}
pub(in crate::desktop::task_message) struct Roots {
    root: Folder,
    pub(in crate::desktop::task_message) staging: Held,
    pub(in crate::desktop::task_message) inputs: Held,
}
impl Roots {
    pub(in crate::desktop::task_message) fn open(root: &Path) -> io::Result<Self> {
        let root = Folder::open(root, false)?;
        let open = |name| Folder::open(&root.path().join(name), true).map(|file| Held { file });
        Ok(Self {
            staging: open(STAGING)?,
            inputs: open(INPUTS)?,
            root,
        })
    }
    pub(in crate::desktop::task_message) fn current(&self) -> bool {
        self.root.version().is_ok()
            && self.staging.file.version().is_ok()
            && self.inputs.file.version().is_ok()
    }
}
pub(super) fn identity(file: &File) -> io::Result<Identity> {
    Ok(file_version(file)?.identity)
}
pub(super) fn file_version(file: &File) -> io::Result<FileVersion> {
    version(file, false)
}
pub(super) fn read_file(folder: &Folder, name: &str) -> io::Result<File> {
    folder.read(name)
}
pub(super) fn remove_held(roots: &Roots, request: &str, held: &File) -> io::Result<()> {
    roots.inputs.file.remove(request, held)
}
pub(in crate::desktop::task_message) fn remove_staged(
    roots: &Roots,
    request: &str,
    staged: &[(String, File)],
) -> io::Result<()> {
    let dir = roots.staging.file.folder(request, false)?;
    let id = dir.version()?.identity;
    for (name, file) in staged {
        match dir.remove(name, file) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            other => other?,
        }
    }
    drop(dir);
    roots.staging.file.remove_empty(request, id)
}
pub(super) fn review_version(v: FileVersion) -> Version {
    Version {
        device: v.identity.0,
        inode: v.identity.1,
        size: v.size,
        mode: v.mode,
        links: v.links,
        modified: v.modified,
        changed: v.changed,
    }
}
pub(super) fn private_version(file: &File) -> Option<Version> {
    file_version(file).ok().map(review_version)
}
pub(super) fn folder_version(folder: &Folder) -> Option<Version> {
    folder.version().ok().map(review_version)
}
pub(super) fn entries(dir: &Folder, limit: usize, deadline: Instant) -> io::Result<Vec<String>> {
    let mut names = Vec::new();
    for entry in std::fs::read_dir(dir.path())?.take(limit + 1) {
        if Instant::now() >= deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        let name = entry?
            .file_name()
            .into_string()
            .map_err(|_| io::ErrorKind::InvalidData)?;
        names.push(name);
    }
    names.sort();
    Ok(names)
}
