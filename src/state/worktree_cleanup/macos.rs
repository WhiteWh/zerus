//! XNU may unlink arbitrary ._* files after rmdir encounters a nonempty
//! directory. The rmdir process must have no authority to unlink a file,
//! even during that kernel retry. Only the original CLI removes reviewed
//! non-directories, one name at a time through the pinned parent.
use std::ffi::{CStr, OsStr};
use std::fs;
use std::io::{Error, Result};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::time::{Duration, Instant};

const SANDBOX: &str = "/usr/bin/sandbox-exec";
const RMDIR: &str = "/bin/rmdir";
const PROFILE: &str = "(version 1)(allow default)(deny file-write-unlink)(allow file-write-unlink (vnode-type DIRECTORY))";

pub(super) fn available() -> bool {
    [SANDBOX, RMDIR]
        .iter()
        .all(|path| std::path::Path::new(path).is_file())
}

/// Test the actual tools and kernel on synthetic data before consuming the
/// confirmation. A missing tool, a non-enforcing profile or any other
/// inconclusive result leaves the user's folder and permissions untouched.
pub(super) fn qualify() -> Result<()> {
    let probe = tempfile::Builder::new().prefix("zerus-rmdir-").tempdir()?;
    let parent = fs::File::open(probe.path())?;
    let empty = probe.path().join("empty");
    fs::create_dir(&empty)?;
    remove(parent.as_raw_fd(), c"empty")?;
    if empty.try_exists()? {
        return Err(Error::other("The empty directory was not removed"));
    }
    let protected = probe.path().join("protected");
    fs::create_dir(&protected)?;
    let payload = protected.join("._payload");
    fs::write(&payload, b"preserve")?;
    if !matches!(invoke(parent.as_raw_fd(), c"protected")?, Outcome::NotEmpty)
        || fs::read(&payload)? != b"preserve"
    {
        return Err(Error::other("AppleDouble protection unavailable"));
    }
    Ok(())
}

enum Outcome {
    Removed,
    NotEmpty,
}

pub(super) fn remove(parent: RawFd, name: &CStr) -> Result<()> {
    match invoke(parent, name)? {
        Outcome::Removed => Ok(()),
        Outcome::NotEmpty => Err(Error::other("The directory is no longer empty")),
    }
}

fn invoke(parent: RawFd, name: &CStr) -> Result<Outcome> {
    let name = name.to_bytes();
    if name.is_empty() || name.contains(&b'/') || name == b"." || name == b".." {
        return Err(Error::other("Invalid directory name"));
    }
    let mut command = Command::new(SANDBOX);
    command
        .env_clear()
        .env("LC_ALL", "C")
        .args(["-p", PROFILE, RMDIR])
        .arg(std::path::Path::new(".").join(OsStr::from_bytes(name)));
    // SAFETY: parent is held across spawn. fchdir neither resolves the
    // parent's name nor transfers an open descriptor to the utility.
    unsafe {
        command.pre_exec(move || {
            if libc::fchdir(parent) != 0 {
                return Err(Error::last_os_error());
            }
            Ok(())
        });
    }
    let (status, _, stderr) = crate::platform::run_bounded(
        &mut command,
        [1024, 4096],
        Instant::now() + Duration::from_secs(3),
        &|| false,
    )
    .map_err(|_| Error::other("The protected directory removal could not be verified"))?;
    if status.success() {
        Ok(Outcome::Removed)
    } else if status.code() == Some(1) && stderr.ends_with(b"Directory not empty\n") {
        Ok(Outcome::NotEmpty)
    } else {
        Err(Error::other("Protected directory removal failed"))
    }
}
