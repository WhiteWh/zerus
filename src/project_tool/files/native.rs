//! Handle-relative working-file operations under a pinned parent.
use crate::{platform, state::repositories::directory::Directory};
use std::{fs::File, io};

pub(super) struct Entry {
    pub name: String,
    pub directory: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Access {
    Read,
    #[cfg(windows)]
    Pin,
    #[cfg(unix)]
    Replace,
    Move,
}

impl Access {
    pub(super) fn edit() -> Self {
        #[cfg(windows)]
        return Self::Move;
        #[cfg(unix)]
        return Self::Replace;
    }
}

#[cfg(windows)]
#[path = "windows.rs"]
mod os;
#[cfg(unix)]
#[path = "unix.rs"]
mod os;

pub(super) use os::{dispose, entries, missing, open, preserve_access, publish, stage};

pub(super) fn identity(file: &File) -> io::Result<platform::FileIdentity> {
    platform::FileIdentity::of(file)
}

pub(super) fn sync(parent: &Directory) -> super::Decision<()> {
    #[cfg(unix)]
    parent.sync().map_err(|_| super::Refusal::OutcomeUnknown)?;
    #[cfg(windows)]
    parent
        .verify()
        .map_err(|_| super::Refusal::OutcomeUnknown)?;
    Ok(())
}
