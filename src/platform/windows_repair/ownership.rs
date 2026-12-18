//! Explicit recovery for folders created by an old elevated process. Ordinary
//! private-state checks and automatic ACL repair must never adopt these.
use super::*;
use anyhow::{ensure, Context, Result};
use sha2::{Digest, Sha256};
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use windows_sys::Win32::{
    Security::{SetSecurityDescriptorOwner, TOKEN_QUERY},
    Storage::FileSystem::FILE_ALL_ACCESS,
    System::Threading::{GetCurrentProcess, OpenProcessToken},
    UI::Shell::GetUserProfileDirectoryW,
};

const STATE: &str = r".local\state\hgs\sessions";
const TARGETS: [&str; 3] = [
    STATE,
    r".local\state\hgs\sessions\desktop",
    r".local\share\hgs\host",
];

// HOME and USERPROFILE are configuration inputs, not authority to change an
// owner. Only consider the actual Windows profile of this process token.
fn profile() -> io::Result<PathBuf> {
    let mut token = std::ptr::null_mut();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let token = super::super::process::Owned(token);
    let mut buffer = vec![0u16; 32768];
    let mut size = buffer.len() as u32;
    if unsafe { GetUserProfileDirectoryW(token.0, buffer.as_mut_ptr(), &mut size) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(std::ffi::OsString::from_wide(&buffer[..size as usize - 1]).into())
}

impl EntrySecurity {
    // An Administrators owner alone is insufficient. Require a real full
    // grant to this user, with only ordinary user, system or admin grants.
    fn legacy(&self, user: &[u8]) -> io::Result<bool> {
        let Some(owner) = &self.owner else {
            return Ok(false);
        };
        if self.dacl.is_null()
            || unsafe { IsWellKnownSid(owner.as_ptr() as PSID, WinBuiltinAdministratorsSid) } == 0
        {
            return Ok(false);
        }
        let mut full = false;
        // GetSecurityInfo owns the valid descriptor and ACEs through self.
        unsafe {
            for index in 0..u32::from((*self.dacl).AceCount) {
                let mut ace = std::ptr::null_mut();
                if GetAce(self.dacl, index, &mut ace) == 0 {
                    return Err(io::Error::last_os_error());
                }
                if (*ace.cast::<ACE_HEADER>()).AceType != ACCESS_ALLOWED_ACE_TYPE {
                    return Ok(false);
                }
                let allowed = &*ace.cast::<ACCESS_ALLOWED_ACE>();
                let sid = std::ptr::addr_of!(allowed.SidStart) as PSID;
                if sid_bytes(sid) == user {
                    full |= allowed.Mask == FILE_ALL_ACCESS
                        && u32::from(allowed.Header.AceFlags) & INHERIT_ONLY_ACE == 0;
                } else if IsWellKnownSid(sid, WinLocalSystemSid) == 0
                    && IsWellKnownSid(sid, WinBuiltinAdministratorsSid) == 0
                {
                    return Ok(false);
                }
            }
        }
        Ok(full)
    }
}

struct Folder {
    path: PathBuf,
    parents: Vec<fs::File>,
    depth: usize,
    file: fs::File,
}

impl Folder {
    fn open(home: &Path, relative: &str) -> io::Result<Self> {
        let path = home.join(relative);
        let parents = pin_parent(&path)?;
        let file = open_relative(
            parents.last().unwrap(),
            path.file_name().unwrap(),
            READ_CONTROL | FILE_READ_ATTRIBUTES,
            FILE_OPEN,
            FILE_DIRECTORY_FILE,
        )?;
        check_ancestor(&file)?;
        // pin_parent has also rejected links above the profile. The volume
        // root and Users directory need not themselves be user-controlled.
        let depth = Path::new(relative).components().count();
        Ok(Self {
            path,
            parents,
            depth,
            file,
        })
    }

    fn snapshot(&self, user: &[u8]) -> Result<EntrySecurity> {
        for parent in self.parents.iter().rev().take(self.depth) {
            ensure!(
                verify_guarded_directory(parent)?,
                "Unsafe Windows profile or parent folder"
            );
        }
        check_ancestor(&self.file)?;
        let entry = security(&self.file)?;
        ensure!(
            entry.legacy(user)?,
            "Folder ownership cannot be recovered safely"
        );
        Ok(entry)
    }
}

fn set_owner(file: &fs::File, user: &[u8]) -> io::Result<()> {
    let mut descriptor = SECURITY_DESCRIPTOR::default();
    let descriptor = std::ptr::addr_of_mut!(descriptor).cast();
    // Only the owner on this exact handle. Never propagate an ACL to children.
    let code = unsafe {
        if InitializeSecurityDescriptor(descriptor, 1) == 0
            || SetSecurityDescriptorOwner(descriptor, user.as_ptr() as PSID, 0) == 0
        {
            return Err(io::Error::last_os_error());
        }
        NtSetSecurityObject(file.as_raw_handle(), OWNER_SECURITY_INFORMATION, descriptor)
    };
    if code < 0 {
        return Err(io::Error::from_raw_os_error(
            unsafe { RtlNtStatusToDosError(code) } as i32,
        ));
    }
    Ok(())
}

pub(crate) struct Review {
    folders: Vec<Folder>,
    user: &'static [u8],
    configuration: String,
}

impl Review {
    pub(crate) fn inspect(config: &crate::config::Config, configuration: &str) -> Result<Self> {
        let home = profile()?;
        ensure!(
            matches!(home.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
                && home.is_absolute()
                && home == Path::new(&config.home)
                && config.state == home.join(STATE)
                && config.dir == home.join(r".config\hgs"),
            "Folder recovery requires the default Windows profile and configuration"
        );
        Self::scan(&home, configuration)
    }

    fn scan(home: &Path, configuration: &str) -> Result<Self> {
        let user = current_user().context("Windows account is unavailable")?;
        let mut folders = Vec::new();
        for relative in TARGETS {
            let folder = match Folder::open(home, relative) {
                Ok(folder) => folder,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error.into()),
            };
            if verify_private_directory(&folder.file)? {
                continue;
            }
            folder.snapshot(user)?;
            folders.push(folder);
        }
        Ok(Self {
            folders,
            user,
            configuration: configuration.into(),
        })
    }

    // Bind confirmation to the account, configuration, folder names, native
    // object identities and permissions. Never accept a path from the renderer.
    fn snapshot(&self) -> Result<(String, Vec<EntrySecurity>)> {
        let mut entries = Vec::new();
        let mut hash = Sha256::new();
        hash.update(self.configuration.as_bytes());
        hash.update(self.user);
        for folder in &self.folders {
            let entry = folder.snapshot(self.user)?;
            let info = file_information(folder.file.as_handle())?;
            hash.update(
                folder
                    .path
                    .to_str()
                    .context("Invalid Windows path")?
                    .as_bytes(),
            );
            hash.update([0]);
            hash.update(info.dwVolumeSerialNumber.to_le_bytes());
            hash.update(info.nFileIndexHigh.to_le_bytes());
            hash.update(info.nFileIndexLow.to_le_bytes());
            hash.update([entry.dacl_is_protected()? as u8]);
            hash.update(Sha256::digest(entry.ace_bytes()?));
            entries.push(entry);
        }
        Ok((format!("{:x}", hash.finalize()), entries))
    }

    fn digest(&self) -> Result<String> {
        Ok(self.snapshot()?.0)
    }

    pub(crate) fn status(&self) -> Result<serde_json::Value> {
        let paths: Vec<_> = self.folders.iter().map(|f| &f.path).collect();
        Ok(
            serde_json::json!({"schema":1,"configuration":self.configuration,"folders":paths,"review":self.digest()?}),
        )
    }

    pub(crate) fn apply(&mut self, review: &str, check: impl Fn() -> Result<()>) -> Result<()> {
        ensure!(
            !self.folders.is_empty() && self.digest()? == review,
            "Review Windows folders again"
        );
        // Preflight every write handle before changing any owner. The originals
        // stay pinned without delete sharing, including the parent directories.
        for folder in &mut self.folders {
            folder.file = open_relative(
                folder.parents.last().unwrap(),
                folder.path.file_name().unwrap(),
                READ_CONTROL | FILE_READ_ATTRIBUTES | WRITE_OWNER,
                FILE_OPEN,
                FILE_DIRECTORY_FILE,
            )?;
        }
        let (current_review, entries) = self.snapshot()?;
        ensure!(
            current_review == review,
            "Windows folders changed during review"
        );
        for (folder, before) in self.folders.iter().zip(entries) {
            let file = &folder.file;
            check()?;
            let current = folder.snapshot(self.user)?;
            ensure!(
                current.ace_bytes()? == before.ace_bytes()?
                    && current.dacl_is_protected()? == before.dacl_is_protected()?,
                "Folder permissions changed"
            );
            set_owner(file, self.user)?;
            let after = security(file)?;
            ensure!(
                verify_private_directory(file)?
                    && !after.dacl.is_null()
                    && after.ace_bytes()? == before.ace_bytes()?
                    && after.dacl_is_protected()? == before.dacl_is_protected()?,
                "Could not verify the new folder owner and permissions"
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{icacls, open_for_acl};
    use super::*;

    fn fixture() -> tempfile::TempDir {
        let home = tempfile::tempdir().unwrap();
        let user = sid_string(current_user().unwrap());
        icacls(
            home.path(),
            &[
                "/inheritance:r",
                "/grant:r",
                &format!("*{user}:(OI)(CI)F"),
                "*S-1-5-18:(OI)(CI)F",
                "*S-1-5-32-544:(OI)(CI)F",
            ],
        );
        home
    }

    fn legacy(path: &Path) -> bool {
        fs::create_dir_all(path).unwrap();
        let result = std::process::Command::new("icacls")
            .arg(path)
            .args(["/setowner", "*S-1-5-32-544"])
            .output()
            .unwrap();
        if !result.status.success() {
            eprintln!("skipping: fixture cannot assign Administrators ownership");
            return false;
        }
        true
    }

    fn snapshot(path: &Path) -> (Vec<u8>, Vec<u8>) {
        let file = open_for_acl(path);
        (
            security(&file).unwrap().owner.unwrap(),
            dacl_bytes(&file).unwrap(),
        )
    }

    #[test]
    fn exact_folders_only_with_private_readback_and_no_replay() {
        let home = fixture();
        let paths = TARGETS.map(|name| home.path().join(name));
        for path in &paths {
            if !legacy(path) {
                return;
            }
        }
        let file = paths[1].join("sample.bin");
        fs::write(&file, b"unchanged").unwrap();
        let child = snapshot(&file);
        let before = paths.each_ref().map(|path| snapshot(path));
        let mut plan = Review::scan(home.path(), "test").unwrap();
        assert_eq!(plan.status().unwrap()["folders"], serde_json::json!(paths));
        let review = plan.digest().unwrap();
        assert!(plan.apply("stale", || panic!("stale")).is_err());
        assert!(plan
            .apply(&review, || anyhow::bail!("lost caller"))
            .is_err());
        assert_eq!(before, paths.each_ref().map(|path| snapshot(path)));
        plan.apply(&review, || Ok(())).unwrap();
        for (path, old) in paths.iter().zip(before) {
            assert_eq!(snapshot(path), (current_user().unwrap().to_vec(), old.1));
            assert!(verify_private_directory(&open_for_acl(path)).unwrap());
        }
        assert_eq!(snapshot(&file), child);
        assert_eq!(fs::read(file).unwrap(), b"unchanged");
        let mut done = Review::scan(home.path(), "test").unwrap();
        assert!(done.folders.is_empty());
        assert!(done.apply(&review, || panic!("replay")).is_err());
    }

    #[test]
    fn replacement_and_foreign_grants_invalidate_review() {
        let home = fixture();
        let state = home.path().join(STATE);
        if !legacy(&state) {
            return;
        }
        let old = Review::scan(home.path(), "test").unwrap().digest().unwrap();
        fs::rename(&state, home.path().join("original")).unwrap();
        assert!(legacy(&state));
        let mut plan = Review::scan(home.path(), "test").unwrap();
        assert!(plan.apply(&old, || panic!("replacement")).is_err());
        let review = plan.digest().unwrap();
        icacls(&state, &["/grant", "*S-1-5-32-545:RX"]);
        let unsafe_acl = snapshot(&state);
        assert!(plan.apply(&review, || panic!("changed ACL")).is_err());
        assert!(Review::scan(home.path(), "test").is_err());
        assert_eq!(unsafe_acl, snapshot(&state));
    }

    #[test]
    fn lost_caller_leaves_only_the_remaining_folder_for_fresh_review() {
        let home = fixture();
        let state = home.path().join(STATE);
        let host = home.path().join(TARGETS[2]);
        if !legacy(&state) || !legacy(&host) {
            return;
        }
        let mut plan = Review::scan(home.path(), "test").unwrap();
        let review = plan.digest().unwrap();
        let first = std::cell::Cell::new(true);
        assert!(plan
            .apply(&review, || {
                ensure!(first.replace(false), "caller disappeared");
                Ok(())
            })
            .is_err());
        assert!(verify_private_directory(&open_for_acl(&state)).unwrap());
        let mut remaining = Review::scan(home.path(), "test").unwrap();
        assert_eq!(
            remaining.status().unwrap()["folders"],
            serde_json::json!([host])
        );
        assert!(remaining.apply(&review, || panic!("stale")).is_err());
    }

    #[test]
    fn an_admin_grant_cannot_substitute_for_the_users_full_control() {
        let home = fixture();
        let state = home.path().join(STATE);
        if !legacy(&state) {
            return;
        }
        let user = sid_string(current_user().unwrap());
        icacls(
            &state,
            &[
                "/inheritance:r",
                "/grant:r",
                &format!("*{user}:RX"),
                "*S-1-5-32-544:F",
            ],
        );
        let before = snapshot(&state);
        assert!(Review::scan(home.path(), "test").is_err());
        assert_eq!(snapshot(&state), before);
        icacls(&state, &["/grant:r", &format!("*{user}:F")]);
    }

    #[test]
    fn missing_folders_stay_missing_and_a_link_is_refused() {
        let home = fixture();
        let plan = Review::scan(home.path(), "test").unwrap();
        assert!(plan.folders.is_empty());
        let local = home.path().join(".local");
        assert!(!local.exists());
        let elsewhere = tempfile::tempdir().unwrap();
        std::os::windows::fs::symlink_dir(elsewhere.path(), &local).unwrap();
        assert!(Review::scan(home.path(), "test").is_err());
    }
}
