//! The core's whole-file writes: the read marks ([`crate::readmarks`]), the
//! attention marks ([`crate::marks`]), the organization's pending edits
//! ([`crate::swarm::draft`]) and the files the app saves for its owner.
pub(crate) mod checkpoint;
pub(crate) mod preload;
#[cfg(windows)]
pub(crate) mod windows;

use std::fs::{File, OpenOptions};
use std::hash::{BuildHasher, Hasher};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Prepare the managed client data directory before opening its stores.
///
/// On Windows this creates missing directories with a protected private DACL
/// (`D:P` for this user, SYSTEM and Administrators). Existing directories
/// owned by this user are protected against future inheritance and any
/// repairable foreign grants inherited from e.g. `%APPDATA%` are removed.
pub fn ensure_private_dir(path: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        windows::ensure_private_dir(path)
    }
    #[cfg(not(windows))]
    {
        std::fs::create_dir_all(path)
    }
}

/// Native managed metadata only. Reuse the checkpoint reader's bounded,
/// no-follow/private/single-link checks; this selects no path or permission.
pub fn read_private_bounded(path: &Path, limit: usize) -> io::Result<Option<Vec<u8>>> {
    if limit == 0 || limit > 16 << 20 {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    #[cfg(windows)]
    {
        let Some(mut source) = windows::capture(path, limit)? else {
            return Ok(None);
        };
        source.unchanged_bytes(path, limit).map(Some)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (path, limit);
        Err(io::ErrorKind::Unsupported.into())
    }
    #[cfg(unix)]
    {
        use std::io::{Read, Seek};
        let Some(mut source) = checkpoint::current(path, limit)? else {
            return Ok(None);
        };
        source.file.rewind()?;
        let mut bytes = Vec::with_capacity(source.bytes);
        source.file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
        if bytes.len() != source.bytes || zerus_desktop_migration::sha256(&bytes) != source.hash {
            return Err(io::Error::other("private source changed during capture"));
        }
        Ok(Some(bytes))
    }
}

/// The existing atomic private writer with its parent-directory durability
/// barrier. Native callers retain uncertainty if either sync fails.
pub fn write_private_durable(path: &Path, bytes: &[u8]) -> io::Result<()> {
    #[cfg(unix)]
    {
        write_private_atomic(path, bytes, true)?;
        checkpoint::sync_parent(path)
    }
    #[cfg(windows)]
    {
        let limit = 16 << 20;
        let old = windows::current(path, limit)?;
        windows::publish(path, bytes, old, limit)
            .map(|_| ())
            .map_err(|failure| match failure {
                windows::PublicationFailure::Before(e) => e,
                windows::PublicationFailure::Unknown(e) => {
                    io::Error::other(format!("private publication outcome unknown: {e}"))
                }
            })
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (path, bytes);
        Err(io::ErrorKind::Unsupported.into())
    }
}

/// How many random names a write tries before it gives up.
const ATTEMPTS: u32 = 16;

/// A random temporary name beside `path`: `<path>.<16 hex digits>.tmp`, as
/// hgs's `NamedTempFile` names one in the target's folder. The digits come
/// from the standard library's randomly keyed hasher over a counter, the
/// process and the time.
pub(crate) fn temporary(path: &Path) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
    hasher.write_u32(std::process::id());
    if let Ok(time) = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        hasher.write_u128(time.as_nanos());
    }
    let mut name = path.as_os_str().to_owned();
    name.push(format!(".{:016x}.tmp", hasher.finish()));
    PathBuf::from(name)
}

/// A new temporary file beside `path`, readable and writable by this user
/// only on Unix (mode 0600 from its creation). `create_new` never opens an
/// existing file or follows a link in its place; a name that exists is
/// skipped for another.
fn private_file(path: &Path) -> io::Result<(PathBuf, File)> {
    let mut last = None;
    for _ in 0..ATTEMPTS {
        let name = temporary(path);
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        match options.open(&name) {
            Ok(file) => return Ok((name, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => last = Some(error),
            Err(error) => return Err(error),
        }
    }
    Err(last.unwrap_or_else(|| io::Error::from(io::ErrorKind::AlreadyExists)))
}

/// Replaces `path` with `bytes` as one change. They go to a new temporary
/// file with a random name beside it ([`temporary`]) that only this user
/// may read (0600 on Unix: read marks and drafts hold session and project
/// names), and the file is renamed over the target. A reader sees the old
/// file or the new one, never a part of either; a failure keeps the old file
/// and removes the temporary one. A missing folder is created. `durable`
/// flushes the temporary file to disk before the rename, as Qt's `QSaveFile`
/// commits its settings; the read and attention marks skip it, as they did
/// before this writer.
pub fn write_private_atomic(path: &Path, bytes: &[u8], durable: bool) -> io::Result<()> {
    if let Some(folder) = path
        .parent()
        .filter(|folder| !folder.as_os_str().is_empty())
    {
        std::fs::create_dir_all(folder)?;
    }
    let (temporary, mut file) = private_file(path)?;
    let written = file
        .write_all(bytes)
        .and_then(|()| if durable { file.sync_all() } else { Ok(()) })
        .and_then(|()| {
            drop(file);
            std::fs::rename(&temporary, path)
        });
    if written.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("zerus-fsx-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn names(dir: &Path) -> Vec<std::ffi::OsString> {
        let mut names: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_write_replaces_the_file_whole_and_creates_its_folder() {
        let dir = scratch("replace");
        let path = dir.join("nested").join("state.json");
        write_private_atomic(&path, b"first", true).unwrap();
        write_private_atomic(&path, b"second", false).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"second");
        assert_eq!(
            names(&dir.join("nested")),
            ["state.json"],
            "no temporary file is left"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_rename_keeps_the_target_and_removes_the_temporary_file() {
        let dir = scratch("failed");
        // A folder where the file should go: the rename over it fails.
        let path = dir.join("state.json");
        std::fs::create_dir_all(path.join("kept")).unwrap();
        assert!(write_private_atomic(&path, b"bytes", true).is_err());
        assert!(path.join("kept").is_dir());
        assert_eq!(names(&dir), ["state.json"], "no temporary file is left");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // A random name in the target's folder, and a file that happens to have
    // such a name is never touched.
    #[test]
    fn temporary_names_are_random_beside_the_target_and_other_files_stay() {
        let dir = scratch("names");
        let path = dir.join("state.json");
        let (first, second) = (temporary(&path), temporary(&path));
        assert_ne!(first, second);
        for name in [&first, &second] {
            assert_eq!(name.parent(), Some(dir.as_path()));
            let name = name.file_name().unwrap().to_str().unwrap();
            assert!(name.starts_with("state.json.") && name.ends_with(".tmp") && name.len() == 31);
        }
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&first, b"someone else's").unwrap();
        write_private_atomic(&path, b"new", true).unwrap();
        assert_eq!(std::fs::read(&first).unwrap(), b"someone else's");
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // Read marks and drafts hold session and project names, so only this
    // user may read them.
    #[cfg(unix)]
    #[test]
    fn the_file_is_this_user_s_alone_also_when_it_replaces_a_readable_one() {
        use std::os::unix::fs::PermissionsExt;
        let dir = scratch("private");
        let path = dir.join("state.json");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, b"old").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        for durable in [true, false] {
            write_private_atomic(&path, b"new", durable).unwrap();
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "durable {durable}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    mod windows_private_dir_tests {
        use super::*;
        use std::os::windows::fs::OpenOptionsExt;

        fn icacls(path: &Path, args: &[&str]) {
            let output = std::process::Command::new("icacls")
                .arg(path)
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }

        fn user_account() -> String {
            // USERDOMAIN may be a workgroup when tests run over Windows SSH.
            format!("*{}", windows::user_sid_string().unwrap())
        }

        fn private_parent(name: &str) -> PathBuf {
            let dir = scratch(name);
            std::fs::create_dir_all(&dir).unwrap();
            icacls(
                &dir,
                &[
                    "/inheritance:r",
                    "/grant:r",
                    &format!("{}:(OI)(CI)F", user_account()),
                    "*S-1-5-18:(OI)(CI)F",
                    "*S-1-5-32-544:(OI)(CI)F",
                ],
            );
            dir
        }

        fn create_inheriting(path: &Path) {
            std::fs::create_dir(path).unwrap();
            // An elevated shell may default new objects to Administrators.
            // These fixtures exercise the user-owned repair path.
            icacls(path, &["/setowner", &user_account()]);
        }

        fn dacl(path: &Path) -> (Vec<u8>, bool) {
            use windows_sys::Win32::Storage::FileSystem::{
                FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE,
                FILE_SHARE_READ, FILE_SHARE_WRITE,
            };
            let file = OpenOptions::new()
                .access_mode(windows::READ_CONTROL)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .open(path)
                .unwrap();
            windows::dacl_for_test(&file).unwrap()
        }

        #[test]
        fn creates_a_protected_private_directory_even_under_a_foreign_writable_parent() {
            let parent = private_parent("create-under-open-parent");
            // Simulate %APPDATA% carrying an inheritable foreign Modify grant.
            icacls(&parent, &["/grant", "*S-1-5-32-545:(OI)(CI)M"]);
            let data = parent.join("app-data");
            ensure_private_dir(&data).unwrap();
            assert!(dacl(&data).1);
            let checkpoint = data.join("organization-drive-draft.json");
            assert_eq!(read_private_bounded(&checkpoint, 1024).unwrap(), None);
            write_private_durable(&checkpoint, b"{\"ok\":true}").unwrap();
            assert_eq!(
                read_private_bounded(&checkpoint, 1024).unwrap().as_deref(),
                Some(b"{\"ok\":true}".as_slice())
            );
            let _ = std::fs::remove_dir_all(&parent);
        }

        #[test]
        fn protects_a_private_inheriting_directory_before_a_parent_grant_changes() {
            let parent = private_parent("protect-private-inherited");
            let data = parent.join("app-data");
            create_inheriting(&data);
            assert!(!dacl(&data).1);
            let checkpoint = data.join("organization-drive-draft.json");
            assert_eq!(read_private_bounded(&checkpoint, 1024).unwrap(), None);

            ensure_private_dir(&data).unwrap();
            let protected = dacl(&data);
            assert!(protected.1);
            icacls(&parent, &["/grant", "*S-1-5-32-545:(OI)(CI)M"]);
            assert_eq!(dacl(&data), protected);
            write_private_durable(&checkpoint, b"saved").unwrap();
            assert_eq!(
                read_private_bounded(&checkpoint, 1024).unwrap().as_deref(),
                Some(b"saved".as_slice())
            );
            ensure_private_dir(&data).unwrap();
            assert_eq!(dacl(&data), protected);
            let _ = std::fs::remove_dir_all(&parent);
        }

        #[test]
        fn repairs_an_existing_directory_that_inherited_foreign_grants_without_touching_children() {
            let parent = private_parent("repair-inherited-data-dir");
            icacls(&parent, &["/grant", "*S-1-5-32-545:(OI)(CI)M"]);
            let data = parent.join("app-data");
            // Created unprotected, inheriting the parent's foreign Modify grant.
            create_inheriting(&data);
            let existing_child = data.join("existing.json");
            std::fs::write(&existing_child, b"kept").unwrap();
            let child_dacl_before = dacl(&existing_child);

            let checkpoint = data.join("organization-drive-draft.json");
            assert!(
                read_private_bounded(&checkpoint, 1024).is_err(),
                "inherited foreign grant must fail private read before repair"
            );

            ensure_private_dir(&data).unwrap();
            // Idempotent once protected and private.
            ensure_private_dir(&data).unwrap();
            assert_eq!(read_private_bounded(&checkpoint, 1024).unwrap(), None);
            write_private_durable(&checkpoint, b"{\"repaired\":true}").unwrap();
            assert_eq!(
                read_private_bounded(&checkpoint, 1024).unwrap().as_deref(),
                Some(b"{\"repaired\":true}".as_slice())
            );
            // Leaf-only repair must not rewrite pre-existing children's DACLs.
            assert_eq!(dacl(&existing_child), child_dacl_before);
            assert_eq!(std::fs::read(&existing_child).unwrap(), b"kept");
            let _ = std::fs::remove_dir_all(&parent);
        }

        #[test]
        fn refuses_an_explicit_foreign_grant_and_an_inherited_security_writer_untouched() {
            let parent = private_parent("refuse-explicit-and-writer");
            let explicit = parent.join("explicit");
            create_inheriting(&explicit);
            icacls(&explicit, &["/grant", "*S-1-5-32-545:(OI)(CI)RX"]);
            let before = dacl(&explicit);
            assert!(ensure_private_dir(&explicit).is_err());
            assert_eq!(dacl(&explicit), before);

            // Inherited FullControl includes WRITE_DAC / WRITE_OWNER.
            icacls(&parent, &["/grant", "*S-1-5-32-545:(OI)(CI)F"]);
            let writer = parent.join("inherited-writer");
            create_inheriting(&writer);
            let writer_before = dacl(&writer);
            assert!(ensure_private_dir(&writer).is_err());
            assert_eq!(dacl(&writer), writer_before);
            let _ = std::fs::remove_dir_all(&parent);
        }
    }
}
