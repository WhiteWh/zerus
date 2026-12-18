//! A close-only Windows operation pin. The service opens this file with
//! exclusive sharing. A second handle in the original child keeps the same
//! share restriction even after an abrupt service exit.
use std::{fs::File, io, os::windows::io::AsRawHandle, process::Child, sync::Arc};
use windows_sys::Win32::{
    Foundation::{DuplicateHandle, DUPLICATE_SAME_ACCESS},
    System::Threading::GetCurrentProcess,
};

pub struct InheritedLock(File);

impl InheritedLock {
    /// The caller verifies the private object and opens it with no sharing.
    pub fn from_exclusive(file: File) -> Arc<Self> {
        Arc::new(Self(file))
    }

    /// The child must be suspended or awaiting admission through its own
    /// stdin. No other child inherits this handle and no numeric handle is
    /// accepted from the environment. The kernel closes it at process exit.
    pub fn duplicate_into(&self, child: &Child) -> io::Result<()> {
        let mut remote = std::ptr::null_mut();
        // SAFETY: both original handles are live throughout the call. The
        // returned handle belongs exclusively to the target process.
        if unsafe {
            DuplicateHandle(
                GetCurrentProcess(),
                self.0.as_raw_handle(),
                child.as_raw_handle(),
                &mut remote,
                0,
                0,
                DUPLICATE_SAME_ACCESS,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}
