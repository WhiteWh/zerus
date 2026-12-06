//! The gateway credential is handed only to a pinned native installation.
use super::{error, Result};
use std::process::Command;

#[cfg(target_os = "linux")]
use std::{
    fs::{self, File, Metadata, OpenOptions},
    io::Read,
    os::{
        fd::AsRawFd,
        unix::{
            fs::{MetadataExt, OpenOptionsExt},
            process::CommandExt,
        },
    },
    path::{Path, PathBuf},
};

const UNVERIFIED: &str =
    "This computer has no verified native Claude Code installation for OmniRoute";
#[cfg(target_os = "linux")]
const CHANGED: &str = "The verified Claude Code installation changed before launch";

pub(super) struct Claude {
    #[cfg(target_os = "linux")]
    image: PathBuf,
    #[cfg(target_os = "linux")]
    file: File,
    #[cfg(target_os = "linux")]
    stamp: Stamp,
}

#[cfg(target_os = "linux")]
#[derive(PartialEq, Eq)]
struct Stamp {
    device: u64,
    inode: u64,
    mode: u32,
    owner: u32,
    len: u64,
    changed: (i64, i64),
}

#[cfg(target_os = "linux")]
impl Stamp {
    fn of(metadata: &Metadata) -> Self {
        Self {
            device: metadata.dev(),
            inode: metadata.ino(),
            mode: metadata.mode(),
            owner: metadata.uid(),
            len: metadata.len(),
            changed: (metadata.ctime(), metadata.ctime_nsec()),
        }
    }
}

impl Claude {
    pub(super) fn discover() -> Result<Self> {
        #[cfg(target_os = "linux")]
        {
            // The Accounts catalog has no executable identity. The Arch
            // package record already owns this exact native image, whereas
            // the bin entry is a shell wrapper. No PATH is consulted.
            let image = Path::new("/opt/claude-code/bin/claude");
            if trusted_system_path(image)
                && trusted_system_path(Path::new("/usr/bin/pacman"))
                && crate::accounts::owns_packaged_claude(image)
            {
                let approved = Self::open(image)?;
                if approved.stamp.owner == 0 && approved.stamp.mode & 0o022 == 0 {
                    return Ok(approved);
                }
            }
        }
        Err(error(UNVERIFIED))
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(super) fn fixture(image: &Path) -> Result<Self> {
        Self::open(image)
    }

    #[cfg(target_os = "linux")]
    fn open(image: &Path) -> Result<Self> {
        if !image.is_absolute() || image.canonicalize().as_deref().ok() != Some(image) {
            return Err(error(UNVERIFIED));
        }
        let mut file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(image)
            .map_err(|_| error(UNVERIFIED))?;
        let meta = file.metadata().map_err(|_| error(UNVERIFIED))?;
        let mut magic = [0; 4];
        if !meta.is_file()
            || meta.mode() & 0o111 == 0
            || meta.mode() & 0o6000 != 0
            || file.read_exact(&mut magic).is_err()
            || &magic != b"\x7fELF"
        {
            return Err(error(UNVERIFIED));
        }
        let stamp = Stamp::of(&meta);
        Ok(Self {
            image: image.into(),
            file,
            stamp,
        })
    }

    pub(super) fn command(&self) -> Result<Command> {
        #[cfg(target_os = "linux")]
        {
            let current = |meta: std::io::Result<Metadata>| {
                meta.is_ok_and(|meta| Stamp::of(&meta) == self.stamp)
            };
            if !current(self.file.metadata()) || !current(fs::symlink_metadata(&self.image)) {
                return Err(error(CHANGED));
            }
            // Linux opens this native ELF before closing the descriptor at
            // exec. The source pathname is never looked up to execute it.
            let mut command = Command::new(format!("/proc/self/fd/{}", self.file.as_raw_fd()));
            command.arg0(&self.image);
            Ok(command)
        }
        #[cfg(not(target_os = "linux"))]
        {
            Err(error(UNVERIFIED))
        }
    }
}

#[cfg(target_os = "linux")]
fn trusted_system_path(image: &Path) -> bool {
    fs::symlink_metadata(image).is_ok_and(|metadata| {
        metadata.is_file() && metadata.uid() == 0 && metadata.mode() & 0o022 == 0
    }) && image.ancestors().skip(1).all(|directory| {
        fs::symlink_metadata(directory).is_ok_and(|metadata| {
            metadata.is_dir() && metadata.uid() == 0 && metadata.mode() & 0o022 == 0
        })
    })
}
