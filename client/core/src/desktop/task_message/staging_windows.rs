//! Windows reference attachments. The parent stays pinned through creation
//! and cleanup. Read-only witnesses keep the original file IDs in use while
//! allowing the service to take over and dispose of its copies.
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{self, Write},
    path::Path,
};
use zerus_windows_private::slots::{Folder, Identity};

pub const UNAVAILABLE: &str = "task_message_staging_unavailable";
pub struct Staged {
    root: Folder,
    request: String,
    identity: Identity,
    files: Vec<(String, File)>,
}

impl Staged {
    pub fn remove(self) -> io::Result<()> {
        let dir = self.root.folder(&self.request, false)?;
        if dir.version()?.identity != self.identity {
            return Err(io::ErrorKind::InvalidData.into());
        }
        for (name, file) in &self.files {
            match dir.remove(name, file) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                other => other?,
            }
        }
        drop(dir);
        self.root.remove_empty(&self.request, self.identity)
    }
}

pub fn stage(root: &Path, request: &str, blobs: &[&[u8]]) -> Result<Staged, &'static str> {
    if !super::uuid(request) {
        return Err(UNAVAILABLE);
    }
    let root = Folder::open(root, false).map_err(|_| UNAVAILABLE)?;
    let dir = root.folder(request, true).map_err(|_| UNAVAILABLE)?;
    let mut staged = Staged {
        root,
        request: request.into(),
        identity: dir.version().map_err(|_| UNAVAILABLE)?.identity,
        files: Vec::new(),
    };
    let written = (|| -> io::Result<()> {
        for blob in blobs {
            let name = format!("{:x}", Sha256::digest(blob));
            if staged.files.iter().any(|(held, _)| *held == name) {
                continue;
            }
            let mut writer = dir.create(&name)?;
            let result = writer
                .write_all(blob)
                .and_then(|_| writer.sync_all())
                .and_then(|_| dir.witness(&name, &writer));
            match result {
                Ok(held) => staged.files.push((name, held)),
                Err(error) => {
                    let _ = dir.remove(&name, &writer);
                    return Err(error);
                }
            }
        }
        Ok(())
    })();
    drop(dir);
    if written.is_err() {
        let _ = staged.remove();
        return Err(UNAVAILABLE);
    }
    Ok(staged)
}
