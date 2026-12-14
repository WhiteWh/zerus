use super::*;
use std::{
    ffi::{CStr, CString},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::fs::MetadataExt,
    },
};

fn basename(name: &str) -> io::Result<CString> {
    CString::new(name).map_err(|_| io::ErrorKind::InvalidInput.into())
}

pub(in super::super) fn open(parent: &Directory, name: &str, mode: Access) -> io::Result<File> {
    let name = basename(name)?;
    // SAFETY: a validated component under the retained directory descriptor.
    let fd = unsafe {
        libc::openat(
            parent.descriptor(),
            name.as_ptr(),
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC | libc::O_NOCTTY,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let file = unsafe { File::from_raw_fd(fd) };
    let meta = file.metadata()?;
    if !meta.is_file()
        || meta.nlink() != 1
        || mode != Access::Read && (meta.permissions().readonly() || meta.mode() & 0o7000 != 0)
    {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(file)
}

pub(in super::super) fn stage(parent: &Directory, name: &str) -> io::Result<File> {
    let name = basename(name)?;
    // SAFETY: a new validated component under the retained directory descriptor.
    let fd = unsafe {
        libc::openat(
            parent.descriptor(),
            name.as_ptr(),
            libc::O_RDWR | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            0o600 as libc::mode_t,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}

fn named(file: &File, parent: &Directory, name: &str) -> io::Result<()> {
    if identity(file)? != identity(&open(parent, name, Access::Read)?)? {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(())
}

pub(in super::super) fn publish(
    file: &File,
    source: &Directory,
    from: &str,
    destination: &Directory,
    to: &str,
    replace: bool,
) -> io::Result<()> {
    named(file, source, from)?;
    let from = basename(from)?;
    let to = basename(to)?;
    #[cfg(target_os = "linux")]
    let status = unsafe {
        libc::renameat2(
            source.descriptor(),
            from.as_ptr(),
            destination.descriptor(),
            to.as_ptr(),
            if replace { 0 } else { libc::RENAME_NOREPLACE },
        )
    };
    #[cfg(target_os = "macos")]
    let status = unsafe {
        libc::renameatx_np(
            source.descriptor(),
            from.as_ptr(),
            destination.descriptor(),
            to.as_ptr(),
            if replace { 0 } else { libc::RENAME_EXCL },
        )
    };
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    return Err(io::ErrorKind::Unsupported.into());
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if status == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

pub(in super::super) fn dispose(file: &File, parent: &Directory, name: &str) -> io::Result<()> {
    named(file, parent, name)?;
    let name = basename(name)?;
    if unsafe { libc::unlinkat(parent.descriptor(), name.as_ptr(), 0) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

pub(in super::super) fn preserve_access(new: &File, original: &File) -> io::Result<()> {
    let original = original.metadata()?;
    let staged = new.metadata()?;
    if original.uid() != staged.uid() || original.gid() != staged.gid() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    use std::os::unix::fs::PermissionsExt;
    new.set_permissions(std::fs::Permissions::from_mode(original.mode() & 0o777))
}

pub(in super::super) fn missing(parent: &Directory, name: &str) -> bool {
    let Ok(name) = basename(name) else {
        return false;
    };
    let mut status = std::mem::MaybeUninit::<libc::stat>::uninit();
    let result = unsafe {
        libc::fstatat(
            parent.descriptor(),
            name.as_ptr(),
            status.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    result < 0 && io::Error::last_os_error().kind() == io::ErrorKind::NotFound
}

pub(in super::super) fn entries(dir: &Directory, limit: usize) -> io::Result<(Vec<Entry>, bool)> {
    // A new description for enumeration keeps the pinned descriptor's offset.
    let fd = unsafe {
        libc::openat(
            dir.descriptor(),
            c".".as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let stream = unsafe { libc::fdopendir(fd) };
    if stream.is_null() {
        let error = io::Error::last_os_error();
        unsafe { libc::close(fd) };
        return Err(error);
    }
    struct Entries(*mut libc::DIR);
    impl Drop for Entries {
        fn drop(&mut self) {
            unsafe { libc::closedir(self.0) };
        }
    }
    let stream = Entries(stream);
    let mut files = Vec::new();
    for index in 0..=limit {
        let row = unsafe { libc::readdir(stream.0) };
        if row.is_null() {
            return Ok((files, false));
        }
        if index == limit {
            return Ok((files, true));
        }
        let name = unsafe { CStr::from_ptr((*row).d_name.as_ptr()) };
        let Ok(text) = name.to_str() else {
            continue;
        };
        let mut status = std::mem::MaybeUninit::<libc::stat>::uninit();
        if unsafe {
            libc::fstatat(
                dir.descriptor(),
                name.as_ptr(),
                status.as_mut_ptr(),
                libc::AT_SYMLINK_NOFOLLOW,
            )
        } != 0
        {
            continue;
        }
        let kind = unsafe { status.assume_init() }.st_mode & libc::S_IFMT;
        if matches!(kind, libc::S_IFREG | libc::S_IFDIR) {
            files.push(Entry {
                name: text.into(),
                directory: kind == libc::S_IFDIR,
            });
        }
    }
    Ok((files, true))
}
