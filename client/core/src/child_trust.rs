//! Computer-local startup delegation. The desktop obtains paths from a native
//! picker. A launch must match the same directory object, including its path.
use serde::{Deserialize, Serialize};
use std::io::{self, Read};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

const LIMIT: u64 = 128 * 1024;
pub const MAX_FOLDERS: usize = 64;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Manual,
    Folders,
    Startup,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Folder {
    pub path: String,
    device: String,
    inode: String,
}

impl Folder {
    pub fn pick(path: &Path) -> Option<Self> {
        let path = path.canonicalize().ok()?;
        let meta = path.symlink_metadata().ok()?;
        let path = path.to_str()?;
        if !meta.is_dir() || path == "/" || path.chars().any(char::is_control) {
            return None;
        }
        Some(Self {
            path: path.into(),
            device: meta.dev().to_string(),
            inode: meta.ino().to_string(),
        })
    }

    pub fn matches(&self) -> bool {
        Self::pick(Path::new(&self.path)).as_ref() == Some(self)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    pub revision: String,
    pub mode: Mode,
    pub folders: Vec<Folder>,
}

pub fn path(state: &Path) -> PathBuf {
    state.join("child-startup-trust-v1.json")
}

impl Policy {
    pub fn load(state: &Path) -> io::Result<Self> {
        let file = match std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path(state))
        {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            result => result?,
        };
        let meta = file.metadata()?;
        if !meta.is_file()
            || meta.len() > LIMIT
            || meta.uid() != unsafe { libc::geteuid() }
            || meta.mode() & 0o077 != 0
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut bytes = vec![];
        file.take(LIMIT + 1).read_to_end(&mut bytes)?;
        let policy: Self = serde_json::from_slice(&bytes)?;
        policy.validate(bytes.len())?;
        Ok(policy)
    }

    fn validate(&self, len: usize) -> io::Result<()> {
        if len as u64 > LIMIT
            || uuid::Uuid::parse_str(&self.revision).is_err()
            || self.folders.len() > MAX_FOLDERS
            || self.folders.iter().enumerate().any(|(i, f)| {
                !Path::new(&f.path).is_absolute()
                    || f.path == "/"
                    || f.path.chars().any(char::is_control)
                    || f.device.parse::<u64>().is_err()
                    || f.inode.parse::<u64>().is_err()
                    || self.folders[..i].iter().any(|other| other.path == f.path)
            })
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(())
    }

    pub fn encode(&mut self) -> io::Result<Vec<u8>> {
        self.revision = uuid::Uuid::new_v4().to_string();
        let bytes = serde_json::to_vec(self)?;
        self.validate(bytes.len())?;
        Ok(bytes)
    }

    pub fn permits(&self, folder: &str) -> bool {
        self.mode != Mode::Manual && self.folders.iter().any(|f| f.path == folder && f.matches())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt};

    #[test]
    fn exact_private_opt_in_and_replacement() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir(&dir).unwrap();
        let dir = dir.canonicalize().unwrap();
        let project = dir.join("checkout");
        std::fs::create_dir_all(project.join("sub")).unwrap();
        let name = project.to_str().unwrap();
        let mut policy = Policy::load(&dir).unwrap();
        policy.folders.push(Folder::pick(&project).unwrap());
        assert!(!policy.permits(name));
        policy.mode = Mode::Folders;
        let file = path(&dir);
        std::fs::write(&file, policy.encode().unwrap()).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(Policy::load(&dir).unwrap(), policy);
        assert!(policy.permits(name));
        assert!(!policy.permits(project.join("sub").to_str().unwrap()));
        std::fs::rename(&project, dir.join("old")).unwrap();
        std::fs::create_dir(&project).unwrap();
        assert!(!policy.permits(name));
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(Policy::load(&dir).is_err());
        std::fs::rename(&file, dir.join("backup")).unwrap();
        symlink(dir.join("backup"), &file).unwrap();
        assert!(Policy::load(&dir).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
