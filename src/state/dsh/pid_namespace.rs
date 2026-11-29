//! Kernel evidence for a Linux PID namespace boundary.
use super::PidNamespace;
use std::{
    ffi::{CStr, CString},
    fs::File,
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::fs::{MetadataExt, OpenOptionsExt},
    },
    path::Path,
};

fn fs_type(file: &File) -> Option<i128> {
    let mut stats = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: the descriptor is live and the output points to writable storage.
    if unsafe { libc::fstatfs(file.as_raw_fd(), stats.as_mut_ptr()) } != 0 {
        return None;
    }
    // SAFETY: successful fstatfs initialized the struct.
    Some(i128::from(unsafe { stats.assume_init() }.f_type))
}

fn proc_root(path: &Path) -> Option<File> {
    let file = File::options()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)
        .ok()?;
    (fs_type(&file)? == i128::from(libc::PROC_SUPER_MAGIC) && file.metadata().ok()?.ino() == 1)
        .then_some(file)
}

fn open_at(parent: &File, leaf: &CStr, flags: libc::c_int) -> Option<File> {
    // SAFETY: both the open descriptor and NUL-terminated name live through openat.
    let fd = unsafe { libc::openat(parent.as_raw_fd(), leaf.as_ptr(), flags | libc::O_CLOEXEC) };
    // SAFETY: on success the returned descriptor belongs solely to this call.
    (fd >= 0).then(|| unsafe { File::from_raw_fd(fd) })
}

fn proc_dir(parent: &File, leaf: &CStr) -> Option<File> {
    let file = open_at(parent, leaf, libc::O_NOFOLLOW | libc::O_DIRECTORY)?;
    (fs_type(&file)? == i128::from(libc::PROC_SUPER_MAGIC)
        && file.metadata().ok()?.dev() == parent.metadata().ok()?.dev())
    .then_some(file)
}

/// Follow only the namespace link from the retained proc directory. The
/// comparison is taken from a real kernel nsfs handle of the PID kind.
fn namespace_file(dir: &File, leaf: &CStr) -> Option<PidNamespace> {
    let file = open_at(dir, leaf, libc::O_RDONLY)?;
    if fs_type(&file)? != i128::from(libc::NSFS_MAGIC) {
        return None;
    }
    // SAFETY: NS_GET_NSTYPE takes only this open descriptor and no pointer.
    if unsafe { libc::ioctl(file.as_raw_fd(), libc::NS_GET_NSTYPE) } != libc::CLONE_NEWPID {
        return None;
    }
    let metadata = file.metadata().ok()?;
    Some(PidNamespace(metadata.dev(), metadata.ino()))
}

fn ns_dir(root: &File, pid: u32) -> Option<File> {
    let name = CString::new(pid.to_string()).ok()?;
    proc_dir(&proc_dir(root, &name)?, c"ns")
}

pub(super) fn process(pid: u32) -> Option<PidNamespace> {
    let root = proc_root(Path::new("/proc"))?;
    namespace_file(&ns_dir(&root, pid)?, c"pid")
}

pub(super) fn local_init() -> Option<PidNamespace> {
    let root = proc_root(Path::new("/proc"))?;
    let pid = std::process::id();
    let mut mounted_pid = [0u8; 16];
    // SAFETY: the descriptor and name are valid and the kernel can write at
    // most the buffer length. readlinkat returns the byte count without a NUL.
    let length = unsafe {
        libc::readlinkat(
            root.as_raw_fd(),
            c"self".as_ptr(),
            mounted_pid.as_mut_ptr().cast(),
            mounted_pid.len(),
        )
    };
    let length = usize::try_from(length).ok()?;
    if mounted_pid.get(..length)? != pid.to_string().as_bytes() {
        return None; // An outer procfs mount exposes a different PID view.
    }
    let own = namespace_file(&ns_dir(&root, pid)?, c"pid")?;
    (namespace_file(&ns_dir(&root, 1)?, c"pid")? == own).then_some(own)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn namespace_evidence_rejects_non_procfs_and_non_pid_kernel_objects() {
        let temp = tempfile::tempdir().unwrap();
        assert!(proc_root(temp.path()).is_none());
        let proc = proc_root(Path::new("/proc")).unwrap();
        let dir = ns_dir(&proc, std::process::id()).unwrap();
        let user = open_at(&dir, c"user", libc::O_RDONLY).unwrap();
        assert_eq!(fs_type(&user), Some(i128::from(libc::NSFS_MAGIC)));
        assert!(namespace_file(&dir, c"user").is_none());
        let pid = namespace_file(&dir, c"pid").unwrap();
        assert_eq!(process(std::process::id()), Some(pid));
    }
}
