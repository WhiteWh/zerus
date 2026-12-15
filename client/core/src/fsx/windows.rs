//! Shared Windows managed-file primitives extracted from the read-marks checkpoint.
//! Local no-reparse parent pins, private ACL, single-link exclusive original handles.

use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Seek, Write},
    os::windows::{
        ffi::OsStrExt,
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Component, Path, PathBuf, Prefix},
};
use windows_sys::Win32::{
    Foundation::{
        LocalFree, ERROR_ALREADY_EXISTS, ERROR_SUCCESS, GENERIC_ALL, GENERIC_READ, GENERIC_WRITE,
        HANDLE, INVALID_HANDLE_VALUE,
    },
    Security::{
        AclSizeInformation,
        Authorization::{
            ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
            GetSecurityInfo, SE_FILE_OBJECT,
        },
        DeleteAce, GetAce, GetAclInformation, GetLengthSid, GetSecurityDescriptorControl,
        GetTokenInformation, InitializeSecurityDescriptor, IsWellKnownSid, SetKernelObjectSecurity,
        SetSecurityDescriptorControl, SetSecurityDescriptorDacl, TokenUser,
        WinBuiltinAdministratorsSid, WinCreatorOwnerRightsSid, WinLocalSystemSid,
        ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, ACL_SIZE_INFORMATION, DACL_SECURITY_INFORMATION,
        INHERITED_ACE, INHERIT_ONLY_ACE, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
        SECURITY_ATTRIBUTES, SECURITY_DESCRIPTOR, SE_DACL_PROTECTED, TOKEN_QUERY, TOKEN_USER,
    },
    Storage::FileSystem::*,
    System::Threading::{GetCurrentProcess, OpenProcessToken},
};
use zerus_desktop_migration::sha256;

pub(crate) const READ_CONTROL: u32 = 0x0002_0000;
const DELETE: u32 = 0x0001_0000;
const WRITE_DAC: u32 = 0x0004_0000;
const WRITE_OWNER: u32 = 0x0008_0000;

pub(crate) struct Allocation(pub(crate) PSECURITY_DESCRIPTOR);
impl Drop for Allocation {
    fn drop(&mut self) {
        unsafe {
            LocalFree(self.0);
        }
    }
}
fn owned(raw: HANDLE) -> io::Result<OwnedHandle> {
    if raw.is_null() || raw == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a successful call transfers its one new native handle.
    Ok(unsafe { OwnedHandle::from_raw_handle(raw) })
}
fn user() -> io::Result<Vec<u8>> {
    let mut raw = std::ptr::null_mut();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let token = owned(raw)?;
    let mut size = 0;
    unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            std::ptr::null_mut(),
            0,
            &mut size,
        );
    }
    if size == 0 || size > 64 << 10 {
        return Err(refused("checkpoint user is unavailable"));
    }
    let mut data = vec![0u64; (size as usize).div_ceil(8)];
    if unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            data.as_mut_ptr().cast(),
            size,
            &mut size,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: TOKEN_USER and SID occupy this aligned initialized native output.
    let sid = unsafe { (*(data.as_ptr().cast::<TOKEN_USER>())).User.Sid };
    Ok(unsafe { sid_bytes(sid) }.to_vec())
}
unsafe fn sid_bytes<'a>(sid: PSID) -> &'a [u8] {
    // SAFETY: caller supplies a SID from a successful native security query.
    unsafe { std::slice::from_raw_parts(sid.cast(), GetLengthSid(sid) as usize) }
}
pub(super) fn user_sid_string() -> io::Result<String> {
    let sid = user()?;
    let mut text = std::ptr::null_mut();
    if unsafe { ConvertSidToStringSidW(sid.as_ptr() as PSID, &mut text) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let _text = Allocation(text.cast());
    let mut length = 0;
    while length < 256 && unsafe { *text.add(length) } != 0 {
        length += 1;
    }
    if length == 256 {
        return Err(refused("checkpoint SID exceeds bound"));
    }
    String::from_utf16(unsafe { std::slice::from_raw_parts(text, length) })
        .map_err(|_| refused("checkpoint SID is invalid"))
}
fn descriptor(directory: bool) -> io::Result<Allocation> {
    let sid = user_sid_string()?;
    // New directories protect and inherit the same user/SYSTEM/Admin policy as
    // managed Windows state. Files inherit that validated ACL, with explicit
    // individual ownership even when created by an elevated token.
    let sddl = if directory {
        format!("O:{sid}D:P(A;OICI;FA;;;{sid})(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)")
    } else {
        format!("O:{sid}")
    };
    let wide: Vec<u16> = sddl.encode_utf16().chain(Some(0)).collect();
    let mut raw = std::ptr::null_mut();
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            wide.as_ptr(),
            1,
            &mut raw,
            std::ptr::null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(Allocation(raw))
}
fn wide(path: &Path) -> io::Result<Vec<u16>> {
    let wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    if wide.is_empty() || wide.len() > 32767 || wide.contains(&0) {
        return Err(refused("checkpoint path exceeds bound"));
    }
    Ok(wide.into_iter().chain(Some(0)).collect())
}
pub(crate) fn info(file: &File) -> io::Result<BY_HANDLE_FILE_INFORMATION> {
    let mut value = BY_HANDLE_FILE_INFORMATION::default();
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut value) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(value)
}
pub(crate) fn verify(file: &File, directory: bool) -> io::Result<()> {
    let value = info(file)?;
    if value.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || (value.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0) != directory
        || (!directory && value.nNumberOfLinks != 1)
    {
        return Err(refused("checkpoint reparse, kind or link count refused"));
    }
    let mut owner = std::ptr::null_mut();
    let mut acl: *mut ACL = std::ptr::null_mut();
    let mut raw = std::ptr::null_mut();
    let code = unsafe {
        GetSecurityInfo(
            file.as_raw_handle(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            std::ptr::null_mut(),
            &mut acl,
            std::ptr::null_mut(),
            &mut raw,
        )
    };
    if code != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(code as i32));
    }
    let _descriptor = Allocation(raw);
    let sid = user()?;
    if owner.is_null() || acl.is_null() || unsafe { sid_bytes(owner) } != sid {
        return Err(refused("checkpoint source owner or ACL refused"));
    }
    for index in 0..u32::from(unsafe { (*acl).AceCount }) {
        let mut ace = std::ptr::null_mut();
        if unsafe { GetAce(acl, index, &mut ace) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let header = unsafe { &*(ace as *const ACE_HEADER) };
        if (!directory && u32::from(header.AceFlags) & INHERIT_ONLY_ACE != 0) || header.AceType == 1
        {
            continue;
        }
        if header.AceType != 0 {
            return Err(refused("checkpoint ACL kind refused"));
        }
        let recipient =
            unsafe { std::ptr::addr_of!((*(ace as *const ACCESS_ALLOWED_ACE)).SidStart) } as PSID;
        if !unsafe {
            sid_bytes(recipient) == sid
                || IsWellKnownSid(recipient, WinLocalSystemSid) != 0
                || IsWellKnownSid(recipient, WinBuiltinAdministratorsSid) != 0
                || IsWellKnownSid(recipient, WinCreatorOwnerRightsSid) != 0
        } {
            return Err(refused("checkpoint ACL is not private"));
        }
    }
    Ok(())
}

#[derive(Debug)]
pub(crate) struct Parents {
    _handles: Vec<File>,
}
impl Parents {
    pub(crate) fn open(path: &Path, create: bool) -> io::Result<Self> {
        Ok(Self {
            _handles: Self::open_handles(path, create, true)?,
        })
    }
    fn open_handles(path: &Path, create: bool, verify_leaf: bool) -> io::Result<Vec<File>> {
        // No UNC/device/remote namespace, ADS, traversal or unbounded walk.
        if !path.is_absolute()
            || !matches!(path.components().next(),Some(Component::Prefix(p)) if matches!(p.kind(),Prefix::Disk(_)|Prefix::VerbatimDisk(_)))
        {
            return Err(refused("local absolute managed checkpoint path required"));
        }
        wide(path)?;
        let mut current = PathBuf::new();
        let mut handles = Vec::new();
        for part in path.components() {
            if handles.len() == 128 || matches!(part, Component::ParentDir | Component::CurDir) {
                return Err(refused("checkpoint parent bound or traversal refused"));
            }
            if let Component::Normal(name) = part {
                let s = name.to_string_lossy();
                if s.contains(':') || s.ends_with(['.', ' ']) {
                    return Err(refused("checkpoint path alias refused"));
                }
            }
            current.push(part);
            if matches!(part, Component::Prefix(_)) || !current.has_root() {
                continue;
            }
            if matches!(part, Component::RootDir)
                && !matches!(unsafe { GetDriveTypeW(wide(&current)?.as_ptr()) }, 2 | 3)
            {
                // DRIVE_REMOVABLE / DRIVE_FIXED only: do not turn a managed
                // local checkpoint into an unbounded remote-drive open.
                return Err(refused("local checkpoint drive required"));
            }
            // Attribute/security-only opens do not enter Windows share-access
            // checks. Directory data access makes the missing SHARE_DELETE
            // protect this ancestor's name; we never enumerate its contents.
            // MS-FSA 2.1.5.1.2.2 (sharing checks for stream/directory opens).
            let open = || {
                OpenOptions::new()
                    .access_mode(READ_CONTROL | FILE_READ_ATTRIBUTES | FILE_LIST_DIRECTORY)
                    .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                    .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                    .open(&current)
            };
            let file = match open() {
                Ok(file) => file,
                Err(e) if create && e.kind() == io::ErrorKind::NotFound => {
                    let sd = descriptor(true)?;
                    let sa = SECURITY_ATTRIBUTES {
                        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                        lpSecurityDescriptor: sd.0,
                        bInheritHandle: 0,
                    };
                    if unsafe { CreateDirectoryW(wide(&current)?.as_ptr(), &sa) } == 0
                        && io::Error::last_os_error().raw_os_error()
                            != Some(ERROR_ALREADY_EXISTS as i32)
                    {
                        return Err(io::Error::last_os_error());
                    }
                    open()?
                }
                Err(e) => return Err(e),
            };
            let value = info(&file)?;
            if value.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
                || value.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY == 0
            {
                return Err(refused(
                    "checkpoint parent is a reparse point or non-directory",
                ));
            }
            if verify_leaf && current == path {
                verify(&file, true)?;
            }
            handles.push(file);
        }
        if handles.is_empty() {
            return Err(refused("checkpoint parent is unavailable"));
        }
        Ok(handles)
    }
}

struct SecuritySnapshot {
    owner: Option<Vec<u8>>,
    dacl: *mut ACL,
    descriptor: Allocation,
}

#[cfg(test)]
pub(super) fn dacl_for_test(file: &File) -> io::Result<(Vec<u8>, bool)> {
    let snapshot = security_snapshot(file)?;
    Ok((
        snapshot.ace_bytes()?.to_vec(),
        snapshot.dacl_is_protected()?,
    ))
}

fn security_snapshot(file: &File) -> io::Result<SecuritySnapshot> {
    let mut owner: PSID = std::ptr::null_mut();
    let mut dacl: *mut ACL = std::ptr::null_mut();
    let mut raw: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    let code = unsafe {
        GetSecurityInfo(
            file.as_raw_handle(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            std::ptr::null_mut(),
            &mut dacl,
            std::ptr::null_mut(),
            &mut raw,
        )
    };
    if code != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(code as i32));
    }
    let descriptor = Allocation(raw);
    let owner = (!owner.is_null()).then(|| unsafe { sid_bytes(owner) }.to_vec());
    Ok(SecuritySnapshot {
        owner,
        dacl,
        descriptor,
    })
}

impl SecuritySnapshot {
    fn dacl_is_protected(&self) -> io::Result<bool> {
        let mut control = 0;
        let mut revision = 0;
        if unsafe { GetSecurityDescriptorControl(self.descriptor.0, &mut control, &mut revision) }
            == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(control & SE_DACL_PROTECTED != 0)
    }

    fn ace_bytes(&self) -> io::Result<&[u8]> {
        if self.dacl.is_null() {
            return Err(refused("directory has a missing DACL"));
        }
        let mut size = ACL_SIZE_INFORMATION::default();
        let header = std::mem::size_of::<ACL>();
        if unsafe {
            GetAclInformation(
                self.dacl,
                std::ptr::addr_of_mut!(size).cast(),
                std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32,
                AclSizeInformation,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        let used = size.AclBytesInUse as usize;
        if used < header || used > unsafe { (*self.dacl).AclSize as usize } {
            return Err(refused("directory ACL size is invalid"));
        }
        Ok(
            unsafe {
                std::slice::from_raw_parts(self.dacl.cast::<u8>().add(header), used - header)
            },
        )
    }

    /// Indices of inherited foreign allowing ACEs on a directory owned by `sid`.
    /// Explicit foreign grants, security-writer grants (WRITE_DAC/WRITE_OWNER/
    /// GENERIC_ALL), unknown ACE types, and missing DACLs are refused untouched.
    fn inherited_foreign_grants(&self, sid: &[u8]) -> io::Result<Vec<u32>> {
        if self.dacl.is_null() {
            return Err(refused("directory has a missing DACL"));
        }
        let mut remove = Vec::new();
        for index in 0..u32::from(unsafe { (*self.dacl).AceCount }) {
            let mut ace = std::ptr::null_mut();
            if unsafe { GetAce(self.dacl, index, &mut ace) } == 0 {
                return Err(io::Error::last_os_error());
            }
            let header = unsafe { &*(ace as *const ACE_HEADER) };
            if header.AceType == 1 {
                continue;
            }
            if header.AceType != 0 {
                return Err(refused("directory ACL kind refused"));
            }
            let allowed = unsafe { &*(ace as *const ACCESS_ALLOWED_ACE) };
            let recipient = std::ptr::addr_of!(allowed.SidStart) as PSID;
            let trusted = unsafe {
                sid_bytes(recipient) == sid
                    || IsWellKnownSid(recipient, WinLocalSystemSid) != 0
                    || IsWellKnownSid(recipient, WinBuiltinAdministratorsSid) != 0
                    || IsWellKnownSid(recipient, WinCreatorOwnerRightsSid) != 0
            };
            if !trusted {
                if u32::from(header.AceFlags) & INHERITED_ACE == 0 {
                    return Err(refused("directory has an explicit foreign ACL grant"));
                }
                if allowed.Mask & (WRITE_DAC | WRITE_OWNER | GENERIC_ALL) != 0 {
                    return Err(refused(
                        "directory grants another account ownership or ACL write access",
                    ));
                }
                remove.push(index);
            }
        }
        Ok(remove)
    }
}

fn clear_inherited_flags(dacl: *mut ACL) -> io::Result<()> {
    for index in 0..u32::from(unsafe { (*dacl).AceCount }) {
        let mut ace = std::ptr::null_mut();
        if unsafe { GetAce(dacl, index, &mut ace) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let header = unsafe { &mut *(ace as *mut ACE_HEADER) };
        header.AceFlags &= !(INHERITED_ACE as u8);
    }
    Ok(())
}

fn set_protected_dacl(file: &File, dacl: *mut ACL) -> io::Result<()> {
    let mut sd = SECURITY_DESCRIPTOR::default();
    let sd_ptr: PSECURITY_DESCRIPTOR = std::ptr::addr_of_mut!(sd).cast();
    // SetKernelObjectSecurity updates only this directory handle's DACL without
    // propagating ACL rewrites to existing children.
    let ok = unsafe {
        InitializeSecurityDescriptor(sd_ptr, 1) != 0
            && SetSecurityDescriptorDacl(sd_ptr, 1, dacl, 0) != 0
            && SetSecurityDescriptorControl(sd_ptr, SE_DACL_PROTECTED, SE_DACL_PROTECTED) != 0
            && SetKernelObjectSecurity(file.as_raw_handle(), DACL_SECURITY_INFORMATION, sd_ptr) != 0
    };
    if !ok {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Ensure `path` exists as a private protected directory of this user.
///
/// Missing directories are created directly with a protected private DACL
/// (`D:P` granting only this user, SYSTEM and Administrators). If `path`
/// already exists, is owned by this user, is not a reparse point, and only
/// inherited foreign access rules from a parent such as `%APPDATA%` (for
/// example Codex Windows Sandbox grants on `AppData\Roaming`), those inherited
/// foreign rules are stripped in place on the pinned directory handle and the
/// DACL is marked protected without rewriting existing children.
pub(crate) fn ensure_private_dir(path: &Path) -> io::Result<()> {
    filename(path)?;
    let handles = Parents::open_handles(path, true, false)?;
    let leaf = handles
        .last()
        .ok_or_else(|| refused("checkpoint parent is unavailable"))?;
    let sid = user()?;
    let leaf_info = info(leaf)?;
    let initial = security_snapshot(leaf)?;
    if initial.owner.as_deref() != Some(sid.as_slice()) {
        return Err(refused("directory is not owned by this user"));
    }
    let initial_foreign = initial.inherited_foreign_grants(&sid)?;
    // A private but inheriting ACL can still acquire new grants when a
    // parent changes. Freeze its current safe entries on first use.
    if initial_foreign.is_empty() && initial.dacl_is_protected()? {
        return verify(leaf, true);
    }
    let writer = OpenOptions::new()
        .access_mode(READ_CONTROL | WRITE_DAC | FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let writer_info = info(&writer)?;
    if (
        writer_info.dwVolumeSerialNumber,
        writer_info.nFileIndexHigh,
        writer_info.nFileIndexLow,
    ) != (
        leaf_info.dwVolumeSerialNumber,
        leaf_info.nFileIndexHigh,
        leaf_info.nFileIndexLow,
    ) || writer_info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || writer_info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY == 0
    {
        return Err(refused("directory identity changed during private repair"));
    }
    let current = security_snapshot(&writer)?;
    if current.owner.as_deref() != Some(sid.as_slice()) {
        return Err(refused("directory owner changed during private repair"));
    }
    let remove = current.inherited_foreign_grants(&sid)?;
    if remove.is_empty() && current.dacl_is_protected()? {
        return verify(&writer, true);
    }
    for index in remove.into_iter().rev() {
        if unsafe { DeleteAce(current.dacl, index) } == 0 {
            return Err(io::Error::last_os_error());
        }
    }
    clear_inherited_flags(current.dacl)?;
    let intended = current.ace_bytes()?.to_vec();
    set_protected_dacl(&writer, current.dacl)?;
    verify(&writer, true)?;
    let written = security_snapshot(&writer)?;
    if written.owner.as_deref() != Some(sid.as_slice())
        || written.dacl.is_null()
        || !written.dacl_is_protected()?
        || written.ace_bytes()? != intended.as_slice()
    {
        return Err(refused(
            "directory permissions could not be verified after repair",
        ));
    }
    Ok(())
}
fn filename(path: &Path) -> io::Result<()> {
    let name = path
        .file_name()
        .ok_or_else(|| refused("checkpoint leaf missing"))?
        .to_string_lossy();
    if name.contains(':') || name.ends_with(['.', ' ']) {
        return Err(refused("checkpoint leaf alias refused"));
    }
    Ok(())
}
fn file(path: &Path, create: bool) -> io::Result<File> {
    file_access(path, create, true)
}
fn file_access(path: &Path, create: bool, writable: bool) -> io::Result<File> {
    let sd = if create {
        Some(descriptor(false)?)
    } else {
        None
    };
    let sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd.as_ref().map_or(std::ptr::null_mut(), |v| v.0),
        bInheritHandle: 0,
    };
    let raw = unsafe {
        CreateFileW(
            wide(path)?.as_ptr(),
            GENERIC_READ
                | READ_CONTROL
                | if writable { GENERIC_WRITE } else { 0 }
                | if create { DELETE } else { 0 },
            0,
            if create { &sa } else { std::ptr::null() },
            if create { CREATE_NEW } else { OPEN_EXISTING },
            FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_WRITE_THROUGH,
            std::ptr::null_mut(),
        )
    };
    let raw = owned(raw)?;
    // SAFETY: ownership passes directly from the successful original handle.
    let file = File::from(raw);
    if let Err(error) = verify(&file, false) {
        return Err(if create {
            cleanup_failed_temporary(&file, error)
        } else {
            error
        });
    }
    Ok(file)
}

// The pre-load archive uses CREATE_NEW, never a replacing writer. Its caller
// pins/validates the managed parent and retains partial/unknown files as data.
pub(super) fn preload_file(path: &Path, create: bool) -> io::Result<File> {
    filename(path)?;
    file_access(path, create, true)
}

/// An existing pre-load leaf opened read-only, for its identity alone.
pub(super) fn preload_stat_file(path: &Path) -> io::Result<File> {
    filename(path)?;
    file_access(path, false, false)
}

// Only for an unpublished CREATE_NEW file whose original DELETE-capable
// handle we still own. Never select a cleanup target by a later path lookup.
// https://learn.microsoft.com/windows/win32/api/winbase/ns-winbase-file_disposition_info
pub(crate) fn cleanup_failed_temporary(file: &File, primary: io::Error) -> io::Error {
    let mut disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
    // SAFETY: initialized native input; this synchronous call borrows the
    // original owned handle. The caller closes it after this function returns.
    if unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            (&mut disposition as *mut FILE_DISPOSITION_INFO).cast(),
            std::mem::size_of_val(&disposition) as u32,
        )
    } == 0
    {
        // Keep both failures. A failed cleanup is not retryable sharing
        // contention, and never authorizes another delete or a path fallback.
        io::Error::other(format!(
            "{primary}; owned checkpoint temporary cleanup failed: {}",
            io::Error::last_os_error()
        ))
    } else {
        primary
    }
}
pub(crate) fn bytes(file: &mut File, limit: usize) -> io::Result<Vec<u8>> {
    check_limit(limit)?;
    verify(file, false)?;
    if file.metadata()?.len() > limit as u64 {
        return Err(refused("checkpoint file exceeds its bounds"));
    }
    file.rewind()?;
    let mut data = Vec::new();
    (&mut *file)
        .take((limit + 1) as u64)
        .read_to_end(&mut data)?;
    if data.len() > limit {
        return Err(refused("checkpoint byte limit"));
    }
    verify(file, false)?;
    Ok(data)
}

#[derive(Debug)]
pub(crate) struct Opened {
    pub(crate) file: File,
    _parents: Parents,
    pub(crate) path: PathBuf,
    pub(crate) hash: String,
    pub(crate) bytes: usize,
}
pub(crate) fn current(path: &Path, limit: usize) -> io::Result<Option<Opened>> {
    open_source(path, limit, true)
}

/// Read-only original source, denying all sharing and retaining every parent pin.
pub(crate) fn capture(path: &Path, limit: usize) -> io::Result<Option<Opened>> {
    open_source(path, limit, false)
}
fn open_source(path: &Path, limit: usize, writable: bool) -> io::Result<Option<Opened>> {
    check_limit(limit)?;
    filename(path)?;
    let parent = path
        .parent()
        .ok_or_else(|| refused("checkpoint parent missing"))?;
    let parents = match Parents::open(parent, false) {
        Ok(v) => v,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let mut file = match file_access(path, false, writable) {
        Ok(v) => v,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let data = bytes(&mut file, limit)?;
    Ok(Some(Opened {
        file,
        _parents: parents,
        path: path.into(),
        hash: sha256(&data),
        bytes: data.len(),
    }))
}

// Rename the ORIGINAL owned temporary handle, never a later path-selected file.
// https://learn.microsoft.com/windows/win32/api/winbase/ns-winbase-file_rename_info
fn rename(file: &File, path: &Path, replace: bool) -> io::Result<()> {
    let name = wide(path)?;
    let offset = std::mem::offset_of!(FILE_RENAME_INFO, FileName);
    let size = (offset + name.len() * 2).max(std::mem::size_of::<FILE_RENAME_INFO>());
    let mut storage = vec![0u64; size.div_ceil(8)];
    let data = storage.as_mut_ptr().cast::<FILE_RENAME_INFO>();
    // SAFETY: aligned initialized allocation holds the header and full UTF-16
    // name, including its terminator, for this one synchronous native call.
    unsafe {
        (*data).Anonymous.ReplaceIfExists = replace;
        (*data).RootDirectory = std::ptr::null_mut();
        (*data).FileNameLength = ((name.len() - 1) * 2) as u32;
        std::ptr::copy_nonoverlapping(
            name.as_ptr(),
            std::ptr::addr_of_mut!((*data).FileName).cast::<u16>(),
            name.len(),
        );
        if SetFileInformationByHandle(
            file.as_raw_handle(),
            FileRenameInfo,
            data.cast(),
            size as u32,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}
#[derive(Debug)]
pub(crate) enum PublicationFailure {
    Before(io::Error),
    Unknown(io::Error),
}
impl From<io::Error> for PublicationFailure {
    fn from(error: io::Error) -> Self {
        Self::Before(error)
    }
}
pub(crate) fn publish(
    path: &Path,
    data: &[u8],
    old: Option<Opened>,
    limit: usize,
) -> Result<Opened, PublicationFailure> {
    publish_with(path, data, old, limit, |file, data| {
        file.write_all(data)?;
        file.sync_all()?;
        verify(file, false)
    })
}
pub(crate) fn publish_with(
    path: &Path,
    data: &[u8],
    old: Option<Opened>,
    limit: usize,
    prepare: impl FnOnce(&mut File, &[u8]) -> io::Result<()>,
) -> Result<Opened, PublicationFailure> {
    check_limit(limit)?;
    if data.len() > limit {
        return Err(refused("checkpoint byte limit").into());
    }
    filename(path)?;
    let parents = Parents::open(
        path.parent()
            .ok_or_else(|| refused("checkpoint parent missing"))?,
        true,
    )?;
    let mut created = None;
    for _ in 0..16 {
        let temporary = crate::fsx::temporary(path);
        match file(&temporary, true) {
            Ok(file) => {
                created = Some(file);
                break;
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        }
    }
    let mut file = created.ok_or_else(|| refused("checkpoint temporary-name capacity"))?;
    // Before publication, preserve the primary failure and delete only this
    // newly created temp via its original handle. Once rename is attempted the
    // outcome may be unknown: neither source nor temp may be deleted as recovery.
    if let Err(error) = prepare(&mut file, data) {
        return Err(PublicationFailure::Before(cleanup_failed_temporary(
            &file, error,
        )));
    }
    let replace = old.is_some();
    drop(old);
    rename(&file, path, replace).map_err(PublicationFailure::Unknown)?;
    file.sync_all().map_err(PublicationFailure::Unknown)?;
    let written = bytes(&mut file, limit).map_err(PublicationFailure::Unknown)?;
    if written != data {
        return Err(PublicationFailure::Unknown(refused(
            "checkpoint changed after publication",
        )));
    }
    Ok(Opened {
        file,
        _parents: parents,
        path: path.into(),
        hash: sha256(data),
        bytes: data.len(),
    })
}

fn refused(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
fn check_limit(limit: usize) -> io::Result<()> {
    if limit == 0 || limit > 16 << 20 {
        return Err(refused("checkpoint byte limit"));
    }
    Ok(())
}
impl Opened {
    /// No path reopen: the exclusive leaf and pinned parents remain original.
    pub(crate) fn unchanged_bytes(&mut self, path: &Path, limit: usize) -> io::Result<Vec<u8>> {
        if self.path != path {
            return Err(refused("checkpoint source identity changed"));
        }
        let data = bytes(&mut self.file, limit)?;
        if data.len() != self.bytes || sha256(&data) != self.hash {
            return Err(refused("checkpoint source changed"));
        }
        Ok(data)
    }
}
