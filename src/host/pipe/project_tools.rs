//! Same-user verification of the dedicated, local project-tool pipe object.
use super::{io, PipeStream, SecurityDescriptor, Token};
use crate::host::token::Sid;
use std::{
    mem::{offset_of, size_of},
    ptr,
};
use windows_sys::Win32::{
    Foundation::{ERROR_SUCCESS, GENERIC_ALL},
    Security::{
        Authorization::{GetSecurityInfo, SE_KERNEL_OBJECT},
        GetAce, GetSecurityDescriptorControl, IsValidSid, ACCESS_ALLOWED_ACE, ACE_HEADER, ACL,
        DACL_SECURITY_INFORMATION, LABEL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION,
        SE_DACL_PROTECTED,
    },
    Storage::FileSystem::FILE_ALL_ACCESS,
};

const ACCESS_ALLOWED: u8 = 0;
const MANDATORY_LABEL: u8 = 0x11;
const NO_WRITE_UP_OR_READ_UP: u32 = 3;
const MEDIUM_LABEL: &str = "S-1-16-8192";

pub(super) fn verify(stream: &PipeStream) -> io::Result<()> {
    verify_owner(stream, &Token::current()?.user()?)
}

pub(super) fn verify_owner(stream: &PipeStream, user: &Sid) -> io::Result<()> {
    let mut owner = ptr::null_mut();
    let mut access = ptr::null_mut();
    let mut label = ptr::null_mut();
    let mut descriptor = ptr::null_mut();
    // SAFETY: this is the handle opened by the caller; Windows fills the
    // outputs with pointers into the returned descriptor.
    let status = unsafe {
        GetSecurityInfo(
            stream.raw(),
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION | LABEL_SECURITY_INFORMATION,
            &mut owner,
            ptr::null_mut(),
            &mut access,
            &mut label,
            &mut descriptor,
        )
    };
    if status != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(status as i32));
    }
    let descriptor = SecurityDescriptor(descriptor);
    if owner.is_null() || unsafe { IsValidSid(owner) } == 0 || &unsafe { Sid::copy(owner) } != user
    {
        return Err(refused("the pipe owner is not the current user"));
    }
    let (mut control, mut revision) = (0, 0);
    // SAFETY: the descriptor is still owned here; the outputs are local.
    if unsafe { GetSecurityDescriptorControl(descriptor.0, &mut control, &mut revision) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: both ACL pointers belong to the retained descriptor.
    let access = unsafe { single_ace(access, ACCESS_ALLOWED) };
    if control & SE_DACL_PROTECTED == 0
        || !access.is_some_and(|(mask, sid)| {
            (mask == GENERIC_ALL || mask == FILE_ALL_ACCESS) && &sid == user
        })
    {
        return Err(refused(
            "the pipe access list is not protected and owner-only",
        ));
    }
    // SAFETY: the mandatory ACL pointer belongs to the retained descriptor.
    let label = unsafe { single_ace(label, MANDATORY_LABEL) };
    if !matches!(label, Some((NO_WRITE_UP_OR_READ_UP, sid)) if sid.text().is_ok_and(|text| text == MEDIUM_LABEL))
    {
        return Err(refused(
            "the pipe lacks the required Medium integrity label",
        ));
    }
    Ok(())
}

fn refused(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, reason)
}

/// Read one non-inherited ACE. The caller keeps the kernel descriptor alive.
unsafe fn single_ace(acl: *mut ACL, kind: u8) -> Option<(u32, Sid)> {
    let table = unsafe { acl.as_ref() }?;
    if table.AceCount != 1 {
        return None;
    }
    let mut ace = ptr::null_mut();
    if unsafe { GetAce(acl, 0, &mut ace) } == 0 || ace.is_null() {
        return None;
    }
    let offset = (ace as usize).checked_sub(acl as usize)?;
    let available = usize::from(table.AclSize).checked_sub(offset)?;
    if available < size_of::<ACE_HEADER>() {
        return None;
    }
    let header = unsafe { &*ace.cast::<ACE_HEADER>() };
    let size = usize::from(header.AceSize);
    // ACCESS_ALLOWED_ACE and SYSTEM_MANDATORY_LABEL_ACE share this layout.
    let sid_offset = offset_of!(ACCESS_ALLOWED_ACE, SidStart);
    if header.AceType != kind || header.AceFlags != 0 || size > available || size < sid_offset + 8 {
        return None;
    }
    let sid = unsafe { ace.cast::<u8>().add(sid_offset) };
    let subauthorities = unsafe { *sid.add(1) };
    if size - sid_offset != 8 + usize::from(subauthorities) * 4
        || unsafe { IsValidSid(sid.cast()) } == 0
    {
        return None;
    }
    let mask = unsafe { (*ace.cast::<ACCESS_ALLOWED_ACE>()).Mask };
    Some((mask, unsafe { Sid::copy(sid.cast()) }))
}
