//! Who a process or pipe client is (spec D4, D5): the user SID and integrity level
//! of an access token, this process's Windows session and job placement.
//!
//! `platform::windows` keeps similar token code private to its process helpers;
//! the host needs SID strings and integrity levels as well.
use super::protocol::Integrity;
use std::{
    io,
    mem::size_of,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr,
};
use windows_sys::Win32::{
    Foundation::{LocalFree, ERROR_NO_TOKEN, HANDLE},
    Security::{
        Authorization::ConvertSidToStringSidW, GetLengthSid, GetSidSubAuthority,
        GetSidSubAuthorityCount, GetTokenInformation, TokenIntegrityLevel, TokenOwner, TokenUser,
        PSID, TOKEN_INFORMATION_CLASS, TOKEN_MANDATORY_LABEL, TOKEN_OWNER, TOKEN_QUERY, TOKEN_USER,
    },
    System::{
        JobObjects::IsProcessInJob,
        RemoteDesktop::*,
        StationsAndDesktops::*,
        Threading::{
            GetCurrentProcess, GetCurrentProcessId, GetCurrentThread, GetCurrentThreadId,
            OpenProcessToken, OpenThreadToken,
        },
    },
};

pub(crate) mod private_creation;

/// A security identifier in its binary form.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sid(Vec<u8>);

impl Sid {
    /// # Safety
    /// `sid` points to a valid SID.
    pub(super) unsafe fn copy(sid: PSID) -> Self {
        // SAFETY: the caller guarantees a valid SID, which is GetLengthSid bytes long.
        Self(
            unsafe { std::slice::from_raw_parts(sid as *const u8, GetLengthSid(sid) as usize) }
                .to_vec(),
        )
    }

    /// LocalSystem (`S-1-5-18`), a SID no test process runs as.
    #[cfg(test)]
    pub(super) fn local_system() -> Self {
        Self(vec![1, 1, 0, 0, 0, 0, 0, 5, 18, 0, 0, 0])
    }

    /// The string form, `S-1-5-21-…` for a local account.
    pub fn text(&self) -> io::Result<String> {
        // A copy in u32 units: a SID's sub-authorities need 4-byte alignment.
        let mut aligned = vec![0u32; self.0.len().div_ceil(4)];
        // SAFETY: `aligned` holds at least `self.0.len()` bytes and does not overlap it.
        unsafe {
            std::ptr::copy_nonoverlapping(
                self.0.as_ptr(),
                aligned.as_mut_ptr().cast(),
                self.0.len(),
            )
        };
        let mut text = std::ptr::null_mut();
        // SAFETY: `aligned` holds a valid SID copied from a token; `text` receives a
        // LocalAlloc string that is freed below.
        if unsafe { ConvertSidToStringSidW(aligned.as_mut_ptr().cast(), &mut text) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: on success `text` is a NUL-terminated wide string.
        let length = (0..).take_while(|&i| unsafe { *text.add(i) } != 0).count();
        // SAFETY: `text` holds `length` initialized units before its terminator.
        let result = String::from_utf16(unsafe { std::slice::from_raw_parts(text, length) })
            .map_err(io::Error::other);
        // SAFETY: `text` was allocated by ConvertSidToStringSidW and is not used again.
        unsafe { LocalFree(text.cast()) };
        result
    }
}

/// An access token opened for queries.
pub struct Token(OwnedHandle);

impl Token {
    /// The primary token of `process`, a handle with query access.
    pub fn of_process(process: HANDLE) -> io::Result<Self> {
        let mut token = std::ptr::null_mut();
        // SAFETY: `process` is a process handle the caller keeps open for the call;
        // `token` receives a new handle on success.
        if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: OpenProcessToken returned a handle that nothing else owns.
        Ok(Self(unsafe { OwnedHandle::from_raw_handle(token) }))
    }

    /// This process's primary token.
    pub fn current() -> io::Result<Self> {
        // SAFETY: GetCurrentProcess returns a pseudo handle that needs no closing.
        Self::of_process(unsafe { GetCurrentProcess() })
    }

    /// The token this thread impersonates, None while it impersonates nobody.
    /// It is opened with this process's own rights: an identification-level
    /// client token cannot be opened under itself.
    pub fn of_thread() -> io::Result<Option<Self>> {
        let mut token = std::ptr::null_mut();
        // SAFETY: GetCurrentThread is a pseudo handle; `token` receives a new handle
        // on success.
        if unsafe { OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &mut token) } == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(ERROR_NO_TOKEN as i32) {
                return Ok(None);
            }
            return Err(error);
        }
        // SAFETY: OpenThreadToken returned a handle that nothing else owns.
        Ok(Some(Self(unsafe { OwnedHandle::from_raw_handle(token) })))
    }

    /// The token information of `class`, in a buffer aligned for its structures.
    fn information(&self, class: TOKEN_INFORMATION_CLASS) -> io::Result<Vec<u64>> {
        let handle = self.0.as_raw_handle() as HANDLE;
        let mut size = 0;
        // SAFETY: a size query with no buffer; it fails and reports the size needed.
        unsafe { GetTokenInformation(handle, class, std::ptr::null_mut(), 0, &mut size) };
        if size == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
        // SAFETY: `buffer` holds at least `size` writable bytes.
        if unsafe {
            GetTokenInformation(handle, class, buffer.as_mut_ptr().cast(), size, &mut size)
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(buffer)
    }

    pub fn user(&self) -> io::Result<Sid> {
        let buffer = self.information(TokenUser)?;
        // SAFETY: GetTokenInformation(TokenUser) filled `buffer`, aligned for it, with
        // a TOKEN_USER whose SID points into the same buffer.
        Ok(unsafe { Sid::copy((*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid) })
    }

    /// Diagnostic default owner for newly created objects, not user identity
    /// or permission to change an existing object's owner.
    pub(crate) fn default_owner(&self) -> io::Result<Sid> {
        let buffer = self.information(TokenOwner)?;
        // SAFETY: GetTokenInformation(TokenOwner) supplied this aligned header
        // and its valid SID, which is copied before the buffer is released.
        Ok(unsafe { Sid::copy((*buffer.as_ptr().cast::<TOKEN_OWNER>()).Owner) })
    }

    pub fn integrity(&self) -> io::Result<Integrity> {
        let buffer = self.information(TokenIntegrityLevel)?;
        // SAFETY: GetTokenInformation(TokenIntegrityLevel) filled `buffer` with a
        // TOKEN_MANDATORY_LABEL whose SID points into the same buffer.
        let sid = unsafe { (*buffer.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid };
        // SAFETY: `sid` is the valid label SID of the token.
        let count = unsafe { *GetSidSubAuthorityCount(sid) };
        if count == 0 {
            return Err(io::Error::other("the integrity label has no level"));
        }
        // SAFETY: the level is the label's last sub-authority, which exists.
        Ok(Integrity::from_rid(unsafe {
            *GetSidSubAuthority(sid, u32::from(count) - 1)
        }))
    }

    pub fn identity(&self) -> io::Result<Identity> {
        Ok(Identity {
            user: self.user()?,
            integrity: self.integrity()?,
        })
    }
}

/// Task #28: whether this process runs below Medium integrity, as a
/// sandboxed agent's shell does (DeepSeek's confined pwsh runs at Low). Such a
/// process reads Zerus state but may not write it, and the session host keeps
/// it out; an unreadable token counts as not sandboxed, so nothing changes.
pub fn below_medium() -> bool {
    Token::current()
        .and_then(|token| token.integrity())
        .is_ok_and(|level| level.rid < Integrity::MEDIUM)
}

/// Task #28: lowers this process's own primary token to Low integrity, the
/// level a sandboxed member's shell runs at; what it starts afterwards
/// inherits it. Windows lets a process lower its own level, never raise it.
pub fn lower_current_to_low() -> io::Result<()> {
    use windows_sys::Win32::Security::{
        Authorization::ConvertStringSidToSidW, SetTokenInformation, SID_AND_ATTRIBUTES,
        TOKEN_ADJUST_DEFAULT,
    };
    let mut token = std::ptr::null_mut();
    // SAFETY: the current-process pseudo handle; `token` receives a new handle.
    if unsafe {
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ADJUST_DEFAULT | TOKEN_QUERY,
            &mut token,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: OpenProcessToken returned a handle that nothing else owns.
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    let low: Vec<u16> = "S-1-16-4096\0".encode_utf16().collect();
    let mut sid: PSID = std::ptr::null_mut();
    // SAFETY: `low` is NUL-terminated; `sid` receives a LocalAlloc'd SID.
    if unsafe { ConvertStringSidToSidW(low.as_ptr(), &mut sid) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SE_GROUP_INTEGRITY
    let label = TOKEN_MANDATORY_LABEL {
        Label: SID_AND_ATTRIBUTES {
            Sid: sid,
            Attributes: 0x20,
        },
    };
    // SAFETY: `sid` is the valid SID converted above.
    let size = std::mem::size_of::<TOKEN_MANDATORY_LABEL>() as u32 + unsafe { GetLengthSid(sid) };
    // SAFETY: `label` and the SID it points to outlive the call; the token has
    // TOKEN_ADJUST_DEFAULT.
    let done = unsafe {
        SetTokenInformation(
            token.as_raw_handle() as HANDLE,
            TokenIntegrityLevel,
            (&label as *const TOKEN_MANDATORY_LABEL).cast(),
            size,
        )
    };
    let error = io::Error::last_os_error();
    // SAFETY: ConvertStringSidToSidW allocated `sid` with LocalAlloc.
    unsafe { LocalFree(sid.cast()) };
    if done == 0 {
        return Err(error);
    }
    Ok(())
}

/// A token's user and integrity level: what the host compares clients against.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    pub user: Sid,
    pub integrity: Integrity,
}

impl Identity {
    /// This process's.
    pub fn current() -> io::Result<Self> {
        Token::current()?.identity()
    }
}

/// This process's user SID in its string form, as the pipe name hashes it.
pub fn user_sid() -> io::Result<String> {
    Token::current()?.user()?.text()
}

/// The Windows session this process runs in.
pub fn windows_session() -> io::Result<u32> {
    let mut session = 0;
    // SAFETY: plain call with an out pointer to a local.
    if unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut session) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(session)
}

/// Only the active interactive window station and its default desktop can
/// start a GUI for this Windows logon. An SSH or service desktop cannot.
fn object_name(handle: HANDLE) -> Option<String> {
    let mut name = [0u16; 128];
    let mut bytes = 0;
    if handle.is_null()
        || unsafe {
            GetUserObjectInformationW(handle, UOI_NAME, name.as_mut_ptr().cast(), 256, &mut bytes)
        } == 0
        || !(2..=256).contains(&bytes)
        || !bytes.is_multiple_of(2)
    {
        return None;
    }
    let name = &name[..bytes as usize / 2];
    if name.last() != Some(&0) {
        return None;
    }
    String::from_utf16(&name[..name.len() - 1]).ok()
}
pub(crate) fn interactive_desktop_session() -> Option<u32> {
    let id = windows_session().ok()?;
    if id == 0 {
        return None;
    }
    let (mut data, mut bytes) = (ptr::null_mut(), 0);
    if unsafe {
        WTSQuerySessionInformationW(
            WTS_CURRENT_SERVER_HANDLE,
            id,
            WTSConnectState,
            &mut data,
            &mut bytes,
        )
    } == 0
    {
        return None;
    }
    let state = if !data.is_null() && bytes as usize == size_of::<WTS_CONNECTSTATE_CLASS>() {
        Some(unsafe { ptr::read_unaligned(data.cast::<WTS_CONNECTSTATE_CLASS>()) })
    } else {
        None
    };
    if !data.is_null() {
        unsafe { WTSFreeMemory(data.cast()) };
    }
    if state != Some(WTSActive)
        || object_name(unsafe { GetProcessWindowStation() })?.as_str() != "WinSta0"
        || object_name(unsafe { GetThreadDesktop(GetCurrentThreadId()) })?.as_str() != "Default"
    {
        return None;
    }
    Some(id)
}
/// The normal interactive desktop must also be receiving input. A locked
/// session can still be reported as active by Remote Desktop Services.
pub(crate) fn active_desktop_session() -> Option<u32> {
    let session = interactive_desktop_session()?;
    let mut input = 0i32;
    let mut bytes = 0;
    // SAFETY: the current thread desktop is borrowed. UOI_IO writes a BOOL
    // into this four-byte buffer and returns its length separately.
    let ok = unsafe {
        GetUserObjectInformationW(
            GetThreadDesktop(GetCurrentThreadId()),
            UOI_IO,
            (&mut input as *mut i32).cast(),
            size_of::<i32>() as u32,
            &mut bytes,
        )
    };
    (ok != 0 && bytes as usize == size_of::<i32>() && input != 0).then_some(session)
}

pub(crate) fn process_session(pid: u32) -> io::Result<u32> {
    let mut session = 0;
    // SAFETY: the kernel writes the session ID into this local value.
    if unsafe { ProcessIdToSessionId(pid, &mut session) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(session)
}

/// Whether this process is inside any job (D4). A host checks it before it
/// creates its own job.
pub fn in_job() -> io::Result<bool> {
    let mut inside = 0;
    // SAFETY: the pseudo handle of this process, no job (any job counts) and an out
    // pointer to a local.
    if unsafe { IsProcessInJob(GetCurrentProcess(), std::ptr::null_mut(), &mut inside) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(inside != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_process_has_a_user_level_session_and_job_placement() {
        let identity = Identity::current().unwrap();
        let text = identity.user.text().unwrap();
        // Local and Microsoft accounts are S-1-5-21-…, Entra ID accounts S-1-12-1-….
        assert!(text.starts_with("S-1-"), "{text}");
        assert_eq!(user_sid().unwrap(), text);
        assert_eq!(Sid::local_system().text().unwrap(), "S-1-5-18");
        assert_ne!(identity.user, Sid::local_system());
        assert_eq!(identity, Token::current().unwrap().identity().unwrap());
        // A user process runs at least at low integrity; the name follows the RID.
        assert!(identity.integrity.rid >= Integrity::LOW);
        assert_eq!(
            identity.integrity,
            Integrity::from_rid(identity.integrity.rid)
        );
        windows_session().unwrap();
        // CI runners may start tests inside a job; only the call is checked.
        in_job().unwrap();
        // This thread impersonates nobody.
        assert!(Token::of_thread().unwrap().is_none());
    }
}
