//! A path rename reopens the destination directory for writing. Some
//! long-lived directory pins intentionally deny that share, including on
//! the session state directory. Use the original file and a basename.
use std::{
    fs::File,
    io::{self, Write},
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    path::Path,
};
use windows_sys::{
    Wdk::Storage::FileSystem::{
        FileRenameInformation, NtSetInformationFile, FILE_RENAME_INFORMATION,
    },
    Win32::{
        Foundation::{RtlNtStatusToDosError, GENERIC_WRITE},
        Storage::FileSystem::{DELETE, SYNCHRONIZE},
        System::IO::IO_STATUS_BLOCK,
    },
};

pub(crate) fn write_json(root: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    let mut temporary = tempfile::Builder::new().make_in(root, |path| {
        super::refuse_link(
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .access_mode(GENERIC_WRITE | DELETE | SYNCHRONIZE)
                .share_mode(0),
        )
        .open(path)
    })?;
    temporary.write_all(bytes)?;
    temporary.as_file().sync_all()?;
    super::persist_with(temporary, |mut file| {
        // SAFETY: the original synchronous CREATE_NEW handle above has
        // DELETE access and remains exclusive across any sharing retries.
        if let Err(error) = unsafe { replace_json_sibling(file.as_file(), name) } {
            return Err(tempfile::PersistError { file, error });
        }
        // The temporary name is free again. Never unlink a new occupant.
        file.disable_cleanup(true);
        Ok(file.into_file())
    })
    .map(drop)
    .map_err(|error| error.error)
}

/// # Safety
/// The caller must own the synchronous, exclusive CREATE_NEW handle with
/// DELETE access throughout publication. Never pass an overlapped handle.
pub(crate) unsafe fn replace_json_sibling(file: &File, name: &str) -> io::Result<()> {
    if !name.strip_suffix(".json").is_some_and(|stem| {
        (1..=128).contains(&stem.len())
            && stem
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    }) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let name = name.encode_utf16().chain(Some(0)).collect::<Vec<_>>();
    let bytes = std::mem::size_of::<FILE_RENAME_INFORMATION>() + name.len() * 2;
    let mut storage = vec![0u64; bytes.div_ceil(8)];
    let info = storage.as_mut_ptr().cast::<FILE_RENAME_INFORMATION>();
    let mut status = IO_STATUS_BLOCK::default();
    // SAFETY: aligned initialized storage holds the full header and UTF-16
    // basename. The caller's CREATE_NEW handle is synchronous (no OVERLAPPED),
    // has DELETE access, and remains exclusively owned through this call.
    // RootDirectory=NULL plus a simple name is the native same-directory form:
    // no ambient cwd, directory reopen, or pathname-selected source file.
    // https://learn.microsoft.com/windows-hardware/drivers/ddi/ntifs/ns-ntifs-_file_rename_information
    let result = unsafe {
        (*info).Anonymous.ReplaceIfExists = true;
        (*info).RootDirectory = std::ptr::null_mut();
        (*info).FileNameLength = ((name.len() - 1) * 2) as u32;
        std::ptr::copy_nonoverlapping(
            name.as_ptr(),
            std::ptr::addr_of_mut!((*info).FileName).cast::<u16>(),
            name.len(),
        );
        NtSetInformationFile(
            file.as_raw_handle(),
            &mut status,
            info.cast(),
            bytes as u32,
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
