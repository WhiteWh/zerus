use super::*;
use std::{
    fs::{self, OpenOptions},
    os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::{AsRawHandle, FromRawHandle},
    },
};
use windows_sys::{
    Wdk::{
        Foundation::OBJECT_ATTRIBUTES,
        Storage::FileSystem::{
            FileRenameInformation, NtCreateFile, NtSetInformationFile, FILE_NON_DIRECTORY_FILE,
            FILE_OPEN, FILE_OPEN_REPARSE_POINT, FILE_RENAME_INFORMATION,
            FILE_SYNCHRONOUS_IO_NONALERT,
        },
    },
    Win32::{
        Foundation::{
            LocalFree, RtlNtStatusToDosError, GENERIC_READ, GENERIC_WRITE, HANDLE, UNICODE_STRING,
        },
        Security::{
            Authorization::{GetSecurityInfo, SE_FILE_OBJECT},
            GetSecurityDescriptorLength, DACL_SECURITY_INFORMATION, GROUP_SECURITY_INFORMATION,
            OWNER_SECURITY_INFORMATION,
        },
        Storage::FileSystem::*,
        System::IO::IO_STATUS_BLOCK,
    },
};

pub(in super::super) fn open(parent: &Directory, name: &str, mode: Access) -> io::Result<File> {
    let mutation = mode == Access::Move;
    let access = GENERIC_READ | if mutation { DELETE } else { 0 };
    // A mutation owns DELETE access and excludes competing writes and renames
    // until this handle is released, including after it moves to a new name.
    let share = if mode != Access::Read {
        FILE_SHARE_READ
    } else {
        FILE_SHARE_READ | FILE_SHARE_DELETE
    };
    let mut name: Vec<u16> = name.encode_utf16().collect();
    let string = UNICODE_STRING {
        Length: (name.len() * 2) as u16,
        MaximumLength: (name.len() * 2) as u16,
        Buffer: name.as_mut_ptr(),
    };
    let attributes = OBJECT_ATTRIBUTES {
        Length: std::mem::size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: parent.identity_file().as_raw_handle(),
        ObjectName: &string,
        Attributes: 0x40 | 0x1000, // OBJ_CASE_INSENSITIVE | OBJ_DONT_REPARSE
        SecurityDescriptor: std::ptr::null_mut(),
        SecurityQualityOfService: std::ptr::null_mut(),
    };
    let mut handle: HANDLE = std::ptr::null_mut();
    let mut status = IO_STATUS_BLOCK::default();
    // SAFETY: name is one validated component. The pinned parent, input
    // buffers and outputs remain alive for this synchronous relative open.
    let opened = unsafe {
        NtCreateFile(
            &mut handle,
            access | SYNCHRONIZE,
            &attributes,
            &mut status,
            std::ptr::null(),
            FILE_ATTRIBUTE_NORMAL,
            share,
            FILE_OPEN,
            FILE_OPEN_REPARSE_POINT | FILE_NON_DIRECTORY_FILE | FILE_SYNCHRONOUS_IO_NONALERT,
            std::ptr::null(),
            0,
        )
    };
    if opened < 0 {
        return Err(io::Error::from_raw_os_error(
            unsafe { RtlNtStatusToDosError(opened) } as i32,
        ));
    }
    let file = unsafe { File::from_raw_handle(handle) };
    let meta = file.metadata()?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: file stays open and the output is a local initialized structure.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if !meta.is_file()
        || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || info.nNumberOfLinks != 1
        || mutation && meta.permissions().readonly()
    {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(file)
}

pub(in super::super) fn stage(parent: &Directory, name: &str) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .access_mode(GENERIC_READ | GENERIC_WRITE | DELETE | SYNCHRONIZE)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_WRITE_THROUGH)
        .open(parent.path.join(name))
}

pub(in super::super) fn publish(
    file: &File,
    source: &Directory,
    _from: &str,
    destination: &Directory,
    to: &str,
    replace: bool,
) -> io::Result<()> {
    // The Windows edit path escrows the exact original by handle first.
    // Every rename then fails if another process has claimed its destination.
    if replace {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let name: Vec<u16> = to.encode_utf16().collect();
    let length = std::mem::size_of::<FILE_RENAME_INFORMATION>() + name.len() * 2;
    let mut bytes = vec![0u64; length.div_ceil(8)];
    let info = bytes.as_mut_ptr().cast::<FILE_RENAME_INFORMATION>();
    let mut status = IO_STATUS_BLOCK::default();
    // SAFETY: the aligned initialized buffer contains an exact component, and
    // both the original file and destination directory handles stay pinned.
    let result = unsafe {
        (*info).Anonymous.ReplaceIfExists = false;
        (*info).RootDirectory = if source.path == destination.path {
            std::ptr::null_mut()
        } else {
            destination.identity_file().as_raw_handle()
        };
        (*info).FileNameLength = (name.len() * 2) as u32;
        std::ptr::copy_nonoverlapping(
            name.as_ptr(),
            std::ptr::addr_of_mut!((*info).FileName).cast::<u16>(),
            name.len(),
        );
        NtSetInformationFile(
            file.as_raw_handle(),
            &mut status,
            info.cast(),
            length as u32,
            FileRenameInformation,
        )
    };
    if result < 0 {
        return Err(io::Error::from_raw_os_error(
            unsafe { RtlNtStatusToDosError(result) } as i32,
        ));
    }
    Ok(())
}

pub(in super::super) fn dispose(file: &File, _: &Directory, _: &str) -> io::Result<()> {
    let info = FILE_DISPOSITION_INFO_EX {
        Flags: FILE_DISPOSITION_FLAG_DELETE | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS,
    };
    // SAFETY: the original opened file has DELETE access; the structure lives
    // through this synchronous operation.
    if unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfoEx,
            (&info as *const FILE_DISPOSITION_INFO_EX).cast(),
            std::mem::size_of_val(&info) as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub(in super::super) fn preserve_access(new: &File, original: &File) -> io::Result<()> {
    if security(new)? != security(original)? {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(())
}

pub(in super::super) fn missing(parent: &Directory, name: &str) -> bool {
    matches!(open(parent, name, Access::Read), Err(error) if error.kind() == io::ErrorKind::NotFound)
}

fn security(file: &File) -> io::Result<Vec<u8>> {
    let mut descriptor = std::ptr::null_mut();
    // SAFETY: the handle stays open; the returned descriptor is LocalAlloc memory.
    let code = unsafe {
        GetSecurityInfo(
            file.as_raw_handle(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | OWNER_SECURITY_INFORMATION | GROUP_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut descriptor,
        )
    };
    if code != 0 {
        return Err(io::Error::from_raw_os_error(code as i32));
    }
    // SAFETY: Windows returned a self-relative descriptor of the reported size.
    unsafe {
        let length = GetSecurityDescriptorLength(descriptor) as usize;
        let bytes = std::slice::from_raw_parts(descriptor.cast::<u8>(), length).to_vec();
        LocalFree(descriptor.cast());
        Ok(bytes)
    }
}

pub(in super::super) fn entries(dir: &Directory, limit: usize) -> io::Result<(Vec<Entry>, bool)> {
    let mut files = Vec::new();
    for (index, entry) in fs::read_dir(&dir.path)?.enumerate() {
        if index == limit {
            return Ok((files, true));
        }
        let entry = entry?;
        let meta = fs::symlink_metadata(entry.path())?;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
            && (meta.is_file() || meta.is_dir())
        {
            if let Ok(name) = entry.file_name().into_string() {
                files.push(Entry {
                    name,
                    directory: meta.is_dir(),
                });
            }
        }
    }
    Ok((files, false))
}
