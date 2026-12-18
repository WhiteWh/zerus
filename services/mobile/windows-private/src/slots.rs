//! Exclusive creation and exact deletion under a pinned private Windows folder.
//! A held input permits no concurrent writer. Only a separate, verified handle
//! on that very object may remove its name.
use super::{directory, refused, verify, DirectoryGuard, READ_CONTROL};
use std::{
    fs::{self, File, OpenOptions},
    io, mem,
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    path::{Component, Path, PathBuf, Prefix},
};
use windows_sys::Win32::Storage::FileSystem::*;

// Only a single, unnamed data stream is covered by the byte count.
// A larger reply or any other stream requires manual review.
pub fn check_streams(file: &File, directory: bool) -> io::Result<()> {
    let mut buf = [0u64; 64];
    // SAFETY: aligned, writable buffer, live handle. All indices below are
    // fixed and bounded by the buffer independently of the reported length.
    if unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileStreamInfo,
            buf.as_mut_ptr().cast(),
            mem::size_of_val(&buf) as u32,
        )
    } == 0
    {
        let error = io::Error::last_os_error();
        if directory
            && error.raw_os_error() == Some(windows_sys::Win32::Foundation::ERROR_HANDLE_EOF as i32)
        {
            return Ok(());
        }
        return Err(error);
    }
    // A directory has no unnamed stream. A successful stream query means
    // someone attached data to the directory itself.
    if directory {
        return Err(refused());
    }
    // SAFETY: the aligned buffer contains the fixed header and enough
    // trailing storage for the seven UTF-16 units of the default name.
    let stream = unsafe { &*buf.as_ptr().cast::<FILE_STREAM_INFO>() };
    let default = [58u16, 58, 36, 68, 65, 84, 65]; // ::$DATA
    let name = unsafe {
        buf.as_ptr()
            .cast::<u8>()
            .add(mem::offset_of!(FILE_STREAM_INFO, StreamName))
            .cast::<[u16; 7]>()
            .read_unaligned()
    };
    if stream.NextEntryOffset != 0 || stream.StreamNameLength != 14 || name != default {
        return Err(refused());
    }
    Ok(())
}

pub type Identity = (u64, u64);

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Version {
    pub identity: Identity,
    pub size: u64,
    pub mode: u32,
    pub links: u64,
    pub modified: (i64, i64),
    pub changed: (i64, i64),
}

// FILETIME counts 100 ns from 1601.
fn time(ticks: i64) -> (i64, i64) {
    (
        ticks.div_euclid(10_000_000) - 11_644_473_600,
        ticks.rem_euclid(10_000_000) * 100,
    )
}

pub fn version(file: &File, folder: bool) -> io::Result<Version> {
    verify(file, folder)?;
    check_streams(file, folder)?;
    let handle = file.as_raw_handle();
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    let mut basic = FILE_BASIC_INFO::default();
    // SAFETY: the live file outlives both calls and both outputs are typed.
    if unsafe { GetFileInformationByHandle(handle, &mut info) } == 0
        || unsafe {
            GetFileInformationByHandleEx(
                handle,
                FileBasicInfo,
                (&mut basic as *mut FILE_BASIC_INFO).cast(),
                mem::size_of_val(&basic) as u32,
            )
        } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(Version {
        identity: (
            u64::from(info.dwVolumeSerialNumber),
            u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow),
        ),
        size: u64::from(info.nFileSizeHigh) << 32 | u64::from(info.nFileSizeLow),
        mode: basic.FileAttributes,
        links: u64::from(info.nNumberOfLinks),
        modified: time(basic.LastWriteTime),
        changed: time(basic.ChangeTime),
    })
}

pub struct Folder {
    _guard: DirectoryGuard,
    file: File,
    path: PathBuf,
}

impl Folder {
    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn open(path: &Path, create: bool) -> io::Result<Self> {
        let Some(Component::Prefix(prefix)) = path.components().next() else {
            return Err(refused());
        };
        let (Prefix::Disk(letter) | Prefix::VerbatimDisk(letter)) = prefix.kind() else {
            return Err(refused());
        };
        let drive = [u16::from(letter), 58, 92, 0];
        // SAFETY: NUL terminated drive root. No mapped network drives.
        if unsafe { GetDriveTypeW(drive.as_ptr()) } != 3 {
            return Err(refused());
        }
        let guard = directory(path, create)?;
        let file = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        version(&file, true)?;
        Ok(Self {
            _guard: guard,
            file,
            path: path.into(),
        })
    }
    pub fn version(&self) -> io::Result<Version> {
        version(&self.file, true)
    }
    fn child(&self, name: &str) -> io::Result<PathBuf> {
        // Only UUIDs and SHA-256 names from the closed protocol are eligible.
        if !matches!(name.len(), 36 | 64)
            || !name.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
        {
            return Err(refused());
        }
        Ok(self.path.join(name))
    }
    pub fn folder(&self, name: &str, create_new: bool) -> io::Result<Self> {
        let path = self.child(name)?;
        if create_new {
            fs::create_dir(&path)?;
        }
        Self::open(&path, false)
    }
    pub fn create(&self, name: &str) -> io::Result<File> {
        let file = OpenOptions::new()
            .create_new(true)
            .read(true)
            .write(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_WRITE_THROUGH)
            .open(self.child(name)?)?;
        verify(&file, false)?;
        Ok(file)
    }
    pub fn read(&self, name: &str) -> io::Result<File> {
        let file = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(self.child(name)?)?;
        version(&file, false)?;
        Ok(file)
    }
    /// A client must keep a witness while the service opens the copy for
    /// reading. This handle has no data access so it won't block that open.
    pub fn witness(&self, name: &str, writer: &File) -> io::Result<File> {
        let file = OpenOptions::new()
            .access_mode(READ_CONTROL | FILE_READ_ATTRIBUTES)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(self.child(name)?)?;
        if version(&file, false)?.identity != version(writer, false)?.identity {
            return Err(refused());
        }
        Ok(file)
    }
    /// Pin the current entry without delete sharing before the final
    /// deadline and lease check. The caller must compare the version first.
    pub fn deletion(&self, name: &str, folder: bool) -> io::Result<Deletion> {
        let file = OpenOptions::new()
            .access_mode(READ_CONTROL | FILE_READ_ATTRIBUTES | DELETE)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
            .open(self.child(name)?)?;
        let observed = version(&file, folder)?;
        Ok(Deletion { file, observed })
    }
    pub fn remove(&self, name: &str, held: &File) -> io::Result<()> {
        let entry = self.deletion(name, false)?;
        if entry.observed != version(held, false)? {
            return Err(refused());
        }
        entry.unlink()
    }
    pub fn remove_empty(&self, name: &str, identity: Identity) -> io::Result<()> {
        let entry = self.deletion(name, true)?;
        if entry.observed.identity != identity {
            return Err(refused());
        }
        entry.unlink()
    }
}

pub struct Deletion {
    file: File,
    pub observed: Version,
}
impl Deletion {
    /// Remove the name on closing this handle even if a read witness
    /// remains open. Never retry by pathname if the filesystem refuses.
    pub fn unlink(self) -> io::Result<()> {
        let info = FILE_DISPOSITION_INFO_EX {
            Flags: FILE_DISPOSITION_FLAG_DELETE | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS,
        };
        // SAFETY: the file is live and info is exactly the required type.
        if unsafe {
            SetFileInformationByHandle(
                self.file.as_raw_handle(),
                FileDispositionInfoEx,
                (&info as *const FILE_DISPOSITION_INFO_EX).cast(),
                mem::size_of_val(&info) as u32,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}
