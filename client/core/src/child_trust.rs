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
    Manual,
    Folders,
    Startup,
    #[default]
    All,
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

    /// Pin the actual launch directory even when no picker entry is required.
    pub fn bind(&self, folder: &str) -> Option<Folder> {
        match self.mode {
            Mode::Manual => None,
            Mode::All => Folder::pick(Path::new(folder)).filter(|f| f.path == folder),
            Mode::Folders | Mode::Startup => self
                .folders
                .iter()
                .find(|f| f.path == folder && f.matches())
                .cloned(),
        }
    }

    pub fn expands_access_from(&self, previous: &Self) -> bool {
        if self.mode == Mode::All || previous.mode == Mode::All {
            return self.mode > previous.mode;
        }
        self.mode != Mode::Manual
            && !self.folders.is_empty()
            && (self.mode > previous.mode
                || self.folders.iter().any(|f| !previous.folders.contains(f)))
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
        assert_eq!(policy.mode, Mode::All);
        let bound = policy.bind(name).unwrap();
        assert!(policy.bind(project.join("sub").to_str().unwrap()).is_some());
        policy.mode = Mode::Startup;
        assert!(policy.bind(name).is_none());
        let empty = policy.clone();
        policy.folders.push(Folder::pick(&project).unwrap());
        assert!(policy.expands_access_from(&empty));
        assert!(policy.bind(name).is_some());
        let file = path(&dir);
        std::fs::write(&file, policy.encode().unwrap()).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(Policy::load(&dir).unwrap(), policy);
        policy.mode = Mode::Manual;
        assert!(policy.bind(name).is_none());
        std::fs::write(&file, policy.encode().unwrap()).unwrap();
        assert_eq!(Policy::load(&dir).unwrap(), policy);
        policy.mode = Mode::Folders;
        std::fs::write(&file, policy.encode().unwrap()).unwrap();
        assert_eq!(Policy::load(&dir).unwrap(), policy);
        assert!(policy.bind(name).is_some());
        assert!(policy.bind(project.join("sub").to_str().unwrap()).is_none());
        std::fs::rename(&project, dir.join("old")).unwrap();
        std::fs::create_dir(&project).unwrap();
        assert!(policy.bind(name).is_none());
        assert!(!bound.matches());
        let mut replacement = policy.clone();
        replacement.folders[0] = Folder::pick(&project).unwrap();
        assert!(replacement.expands_access_from(&policy));
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(Policy::load(&dir).is_err());
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::fs::write(&file, b"{}").unwrap();
        assert!(Policy::load(&dir).is_err());
        std::fs::rename(&file, dir.join("backup")).unwrap();
        symlink(dir.join("backup"), &file).unwrap();
        assert!(Policy::load(&dir).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn changes_only_require_confirmation_when_they_grant_access() {
        let mut manual = Policy {
            mode: Mode::Manual,
            ..Policy::default()
        };
        let all = Policy::default();
        let mut startup = Policy {
            mode: Mode::Startup,
            ..Policy::default()
        };
        assert!(all.expands_access_from(&manual));
        assert!(all.expands_access_from(&startup));
        assert!(!startup.expands_access_from(&manual));
        let folder = Folder::pick(&std::env::temp_dir()).unwrap();
        manual.folders.push(folder.clone());
        assert!(!manual.expands_access_from(&Policy::default()));
        startup.folders.push(folder);
        let folders = Policy {
            mode: Mode::Folders,
            ..startup.clone()
        };
        assert!(folders.expands_access_from(&manual));
        assert!(startup.expands_access_from(&folders));
        assert!(!folders.expands_access_from(&startup));
        assert!(!startup.expands_access_from(&all));
        assert!(all.expands_access_from(&folders));
        startup.folders.clear();
        assert!(!startup.expands_access_from(&folders));
    }
}
