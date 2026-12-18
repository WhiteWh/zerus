//! Windows leftovers require one private local tree, pinned in full.
//! Review and deletion perform the same bounded walk. Only the exact
//! handles in the confirmed second manifest can receive delete disposition.
use super::{fingerprint, reason, LeftoverScan, RootIdentity};
use crate::state::repositories::directory::Directory;
use serde_json::json;
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io, mem,
    os::windows::{fs::MetadataExt, io::AsRawHandle},
    path::{Path, PathBuf},
    time::Instant,
};
use windows_sys::{Wdk::Storage::FileSystem::FILE_OPEN, Win32::Storage::FileSystem::*};

// All outstanding handles are retained, so cap them separately from the
// generic inventory. A wider tree stays available for manual review.
const MAX_HANDLES: usize = 4096;

fn refused() -> io::Error {
    io::Error::other("The remaining folder changed or contains an unverified entry")
}

struct Tree {
    _parent: Directory,
    files: Vec<File>,
    root: RootIdentity,
    bytes: u64,
}

use zerus_windows_private::slots::check_streams;

fn inspect(root: &Path, deadline: Instant, limit: usize) -> io::Result<Tree> {
    let limit = limit.min(MAX_HANDLES);
    let drive = root.to_str().ok_or_else(refused)?.as_bytes();
    if !root.is_absolute()
        || drive.get(1) != Some(&b':')
        || drive[2..].contains(&b':')
        || limit == 0
    {
        return Err(refused());
    }
    let volume = [drive[0] as u16, 58, 92, 0];
    // SAFETY: NUL-terminated drive root, no network/redirected drives.
    if unsafe { GetDriveTypeW(volume.as_ptr()) } != 3 {
        return Err(refused());
    }
    let parent = Directory::open(root.parent().ok_or_else(refused)?).map_err(io::Error::other)?;
    let mut files = Vec::new();
    let mut manifest = BTreeMap::new();
    let mut pending: Vec<(PathBuf, Option<usize>)> = vec![(root.to_owned(), None)];
    let mut bytes = 0u64;
    let mut identity = None;
    while let Some((path, index)) = pending.pop() {
        if Instant::now() >= deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(refused)?;
        if name.eq_ignore_ascii_case(".git") || name.ends_with(['.', ' ']) || name.contains(':') {
            return Err(refused());
        }
        let dir = index.map_or(parent.identity_file(), |i| &files[i]);
        let file = crate::platform::open_relative(
            dir,
            name.as_ref(),
            FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES | READ_CONTROL | DELETE,
            FILE_OPEN,
            0,
        )?;
        let meta = file.metadata()?;
        if meta.file_attributes()
            & (FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_READONLY | FILE_ATTRIBUTE_OFFLINE)
            != 0
            || (!meta.is_file() && !meta.is_dir())
            || (index.is_none() && !meta.is_dir())
        {
            return Err(refused());
        }
        zerus_windows_private::verify(&file, meta.is_dir())?;
        check_streams(&file, meta.is_dir())?;
        let (volume, id) = zerus_client_core::desktop::windows::image::file_id(&file)?;
        let root_id = identity.get_or_insert((volume, id));
        if volume != root_id.0 {
            return Err(refused());
        }
        let mut basic = FILE_BASIC_INFO::default();
        // SAFETY: file is live and the output has the exact ABI size.
        if unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FileBasicInfo,
                (&mut basic as *mut FILE_BASIC_INFO).cast(),
                mem::size_of_val(&basic) as u32,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        let key = path.to_str().ok_or_else(refused)?.to_owned();
        if manifest
            .insert(
                key,
                json!([
                    id.to_string(),
                    meta.is_dir(),
                    meta.len(),
                    meta.creation_time(),
                    meta.last_write_time(),
                    basic.ChangeTime,
                    meta.file_attributes()
                ]),
            )
            .is_some()
        {
            return Err(refused());
        }
        if meta.is_dir() {
            for entry in fs::read_dir(&path)? {
                if files.len() + pending.len() + 1 >= limit || Instant::now() >= deadline {
                    return Err(refused());
                }
                pending.push((entry?.path(), Some(files.len())));
            }
        } else {
            bytes = bytes.checked_add(meta.len()).ok_or_else(refused)?;
        }
        files.push(file);
    }
    let (dev, id) = identity.ok_or_else(refused)?;
    // The full 128-bit file IDs, names, birth and change stamps are in the
    // digest, including the root. Replacing a child invalidates consent too.
    let root = RootIdentity {
        dev,
        ino: id as u64,
        mount: fingerprint(json!(manifest)),
    };
    Ok(Tree {
        _parent: parent,
        files,
        root,
        bytes,
    })
}

pub(super) fn scan_leftover_limit(root: &Path, deadline: Instant, limit: usize) -> LeftoverScan {
    match inspect(root,deadline,limit){
        Ok(tree)=>LeftoverScan{bytes:tree.bytes,complete:true,manifest:tree.root.mount.clone(),blockers:vec![],root:Some(tree.root)},
        Err(_)=>LeftoverScan{bytes:0,complete:false,manifest:String::new(),root:None,blockers:vec![reason(
            "windows_leftover_unverified",
            "Windows could not verify every remaining file. Check for open files, links, extra streams or a shared folder. Review manually or keep the folder.",
        )]},
    }
}

pub(super) fn delete_tree(
    path: &Path,
    expected: &RootIdentity,
    deadline: Instant,
) -> io::Result<()> {
    let mut tree = inspect(path, deadline, MAX_HANDLES)?;
    if &tree.root != expected {
        return Err(refused());
    }
    while let Some(file) = tree.files.pop() {
        if Instant::now() >= deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        // Children were opened after their parent. A new, unreviewed entry
        // prevents empty-directory deletion and is never visited.
        let directory = file.metadata()?.is_dir();
        zerus_windows_private::verify(&file, directory)?;
        check_streams(&file, directory)?;
        let info = FILE_DISPOSITION_INFO { DeleteFile: true };
        // SAFETY: the disposition targets this held, reviewed object only.
        if unsafe {
            SetFileInformationByHandle(
                file.as_raw_handle(),
                FileDispositionInfo,
                (&info as *const FILE_DISPOSITION_INFO).cast(),
                mem::size_of_val(&info) as u32,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        drop(file);
    }
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        _ => Err(refused()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn windows_leftovers_reject_changes_links_streams_and_excess_entries() {
        let scratch = tempfile::tempdir().unwrap();
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", PROBE, "--ignored", "--nocapture"])
            .env("ZERUS_LEFTOVER_TEST", PROBE)
            .current_dir(scratch.path())
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
    }

    const PROBE: &str = "state::worktree_cleanup::windows::tests::owned_probe";

    #[test]
    #[ignore = "exact isolated subprocess only"]
    fn owned_probe() {
        assert_eq!(std::env::var("ZERUS_LEFTOVER_TEST").as_deref(), Ok(PROBE));
        zerus_windows_private::own_new_files().unwrap();
        let scratch = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
        let root = scratch.path().join("leftover");
        let nested = root.join("nested");
        let file = nested.join("one");
        let deadline = Instant::now() + Duration::from_secs(30);
        drop(zerus_windows_private::directory(&nested, true).unwrap());
        fs::write(&file, b"test").unwrap();
        let original = inspect(&root, deadline, 3).unwrap();
        assert_eq!(original.bytes, 4);
        let expected = original.root.clone();
        assert!(fs::rename(&root, scratch.path().join("swapped")).is_err());
        drop(original);
        assert!(inspect(&root, deadline, 2).is_err());
        fs::write(&file, b"changes").unwrap();
        assert!(delete_tree(&root, &expected, deadline).is_err());
        assert_eq!(fs::read(&file).unwrap(), b"changes");
        let link = scratch.path().join("other");
        fs::hard_link(&file, &link).unwrap();
        assert!(inspect(&root, deadline, 3).is_err());
        fs::remove_file(link).unwrap();
        fs::write(nested.join("one:extra"), b"extra").unwrap();
        assert!(inspect(&root, deadline, 3).is_err());
        fs::remove_file(&file).unwrap();
        fs::write(&file, b"new").unwrap();
        let extra = root.join("nested:extra");
        fs::write(&extra, b"folder data").unwrap();
        assert!(inspect(&root, deadline, 3).is_err());
        fs::remove_file(extra).unwrap();
        let expected = inspect(&root, deadline, 3).unwrap().root;
        delete_tree(&root, &expected, deadline).unwrap();
        assert!(!root.exists());
    }
}
