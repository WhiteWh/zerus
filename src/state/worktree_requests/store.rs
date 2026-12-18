//! The original receipt directory and ID lock, shared by every creator and
//! explicit Stop. A new fence records future exclusion, never historical absence.
use super::*;
use crate::platform::FileIdentity;
use crate::state::repositories::directory::Directory;
use std::io::{Read, Seek};
#[cfg(all(test, target_os = "macos"))]
mod macos_tests;
#[cfg(target_os = "macos")]
mod stable_identity;

const ANCHOR: &str = "worktree-requests.identity.json";
const STABLE_ANCHOR: &str = "worktree-requests.apfs-identity.json";
const RECOVERY_FENCE: &str = "worktree-requests.fresh-only";
const RECOVERY_BYTES: &[u8] = b"fresh-worktree-receipts-v1";
const STORE_LOCK: &str = "worktree-requests.identity.lock";
const LIMIT: usize = 32768;
pub(super) const IDENTITY_UNCONFIRMED: &str =
    "Zerus could not verify the worktree receipt store. Earlier results stay unconfirmed.";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Lane {
    Original,
    Fresh,
}
impl Lane {
    fn names(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::Original => ("worktree-requests", ANCHOR, STABLE_ANCHOR),
            Self::Fresh => (
                "worktree-requests-fresh",
                "worktree-requests-fresh.identity.json",
                "worktree-requests-fresh.apfs-identity.json",
            ),
        }
    }
}

pub(super) struct Store {
    root: Arc<Directory>,
    directory: Directory,
    anchors: Vec<Pin>,
    lane: Lane,
}
fn same_named(directory: &Directory, name: &str, file: &File) -> Result<()> {
    let named = directory.read_private(name)?;
    let a = FileIdentity::of(file).map_err(|e| e.to_string())?;
    let b = FileIdentity::of(&named).map_err(|e| e.to_string())?;
    if a != b {
        return Err("Worktree receipt object changed".into());
    }
    directory.verify()
}
fn same_named_lock(
    directory: &Directory,
    name: &str,
    guard: &crate::platform::FileLock,
) -> Result<()> {
    let named = directory.read_private(name)?;
    let original = guard.identity().map_err(|e| e.to_string())?;
    let current = FileIdentity::of(&named).map_err(|e| e.to_string())?;
    if original != current {
        return Err("Worktree receipt object changed".into());
    }
    directory.verify()
}

fn bytes(directory: &Directory, name: &str, mut file: &File) -> Result<Vec<u8>> {
    let before = FileIdentity::with_metadata(file).map_err(|e| e.to_string())?;
    if before.1.len() > LIMIT as u64 {
        return Err("Worktree receipt exceeds its limit".into());
    }
    // A newly published anchor retains the actual writer, whose cursor is at
    // the end. Reset it instead of replacing that descriptor with a pathname.
    file.rewind().map_err(|e| e.to_string())?;
    let mut result = Vec::new();
    file.by_ref()
        .take(LIMIT as u64 + 1)
        .read_to_end(&mut result)
        .map_err(|e| e.to_string())?;
    let after = FileIdentity::with_metadata(file).map_err(|e| e.to_string())?;
    if result.len() as u64 != before.1.len()
        || before.0 != after.0
        || before.1.len() != after.1.len()
    {
        return Err("Worktree receipt changed while reading".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if (before.1.ctime(), before.1.ctime_nsec()) != (after.1.ctime(), after.1.ctime_nsec()) {
            return Err("Worktree receipt changed while reading".into());
        }
    }
    same_named(directory, name, file)?;
    Ok(result)
}
#[derive(PartialEq, Eq)]
struct Version {
    identity: FileIdentity,
    len: u64,
    changed: (i64, i64),
}
fn version(file: &File) -> Result<Version> {
    let (identity, metadata) = FileIdentity::with_metadata(file).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    let changed = {
        use std::os::unix::fs::MetadataExt;
        (metadata.ctime(), metadata.ctime_nsec())
    };
    #[cfg(not(unix))]
    let changed = (0, 0);
    Ok(Version {
        identity,
        len: metadata.len(),
        changed,
    })
}
struct Pin {
    name: String,
    file: File,
    version: Version,
}
impl Pin {
    fn new(name: String, file: File) -> Result<Self> {
        Ok(Self {
            name,
            version: version(&file)?,
            file,
        })
    }
    fn verify(&self, directory: &Directory) -> Result<()> {
        if version(&self.file)? != self.version {
            return Err("Original worktree receipt changed".into());
        }
        same_named(directory, &self.name, &self.file)
    }
}

#[cfg(target_os = "macos")]
fn stable_anchor(
    root: &Directory,
    directory: &Directory,
    legacy_file: &File,
    legacy_bytes: &[u8],
) -> Option<Value> {
    let object = stable_identity::observe(directory.identity_file())?;
    let state = stable_identity::observe(root.identity_file())?;
    Some(
        json!({"schema":1,"directory":object,"root":state,"legacy_anchor":stable_identity::observe(legacy_file)?,
        "legacy_sha256":format!("{:x}",Sha256::digest(legacy_bytes))}),
    )
}

#[cfg(not(target_os = "macos"))]
fn stable_anchor(
    _root: &Directory,
    _directory: &Directory,
    _legacy_file: &File,
    _legacy_bytes: &[u8],
) -> Option<Value> {
    None
}

impl Store {
    fn has_recovery_evidence(root: &Directory) -> bool {
        let (directory, anchor, stable) = Lane::Fresh.names();
        // A directory or an unreadable entry also counts. Only exact absence
        // of all recovery evidence permits use of the original lane.
        [RECOVERY_FENCE, directory, anchor, stable]
            .into_iter()
            .any(|name| !matches!(root.read_private_optional(name), Ok(None)))
    }

    #[cfg(target_os = "macos")]
    pub(super) fn fresh_configured(path: &Path) -> Result<bool> {
        Ok(Self::has_recovery_evidence(Self::root_at(path)?.as_ref()))
    }

    pub(super) fn for_request(
        path: &Path,
        id: &str,
        create: bool,
        initialize: bool,
    ) -> Result<Self> {
        if create {
            private_dir(path)?;
        }
        Self::acquire_for(Self::root_at(path)?, id, create, initialize)
    }

    pub(super) fn acquire_for(
        root: Arc<Directory>,
        id: &str,
        create: bool,
        initialize: bool,
    ) -> Result<Self> {
        if Self::has_recovery_evidence(&root) {
            let fresh = Self::acquire_lane(root, false, false, Lane::Fresh)?;
            let name = format!("{id}.issued");
            let file = fresh
                .directory
                .read_private_optional(&name)?
                .ok_or(IDENTITY_UNCONFIRMED)?;
            if bytes(&fresh.directory, &name, &file)? != b"fresh-worktree-request-v1" {
                return Err(IDENTITY_UNCONFIRMED.into());
            }
            fresh.verify()?;
            return Ok(fresh);
        }
        Self::acquire_root(root, create, initialize)
    }

    #[cfg(target_os = "macos")]
    pub(super) fn activate_fresh(path: &Path) -> Result<()> {
        Self::acquire_lane(Self::root_at(path)?, true, true, Lane::Fresh).map(|_| ())
    }

    #[cfg(target_os = "macos")]
    pub(super) fn issue(path: &Path) -> Result<String> {
        let store = Self::acquire_lane(Self::root_at(path)?, false, false, Lane::Fresh)?;
        let id = uuid::Uuid::new_v4().to_string();
        store
            .directory
            .write_new(&format!("{id}.issued"), b"fresh-worktree-request-v1")?;
        store.verify()?;
        Ok(id)
    }

    fn legacy_needs_recovery(root: &Directory) -> Result<()> {
        if root.read_private_optional(STABLE_ANCHOR)?.is_some() {
            return Err(
                "An enrolled worktree receipt store requires its original directory".into(),
            );
        }
        let file = root.read_private(ANCHOR)?;
        let value: Value = serde_json::from_slice(&bytes(root, ANCHOR, &file)?)
            .map_err(|_| "Unreadable worktree receipt store identity")?;
        let (Some(device), Some(inode)) = (
            value["directory_device"].as_u64(),
            value["directory_inode"].as_u64(),
        ) else {
            return Err("Unreadable worktree receipt store identity".into());
        };
        if value != json!({"schema":1,"directory_device":device,"directory_inode":inode}) {
            return Err("Unsupported worktree receipt store identity".into());
        }
        let directory = root.child(Lane::Original.names().0)?;
        if !directory.private()? {
            return Err("Worktree receipt store must be private".into());
        }
        let (live_device, live_inode) = directory.object()?;
        if live_inode != inode {
            return Err("A replaced worktree receipt store requires its original directory".into());
        }
        if live_device == device {
            return Err("The original worktree receipt store is verified; use it normally".into());
        }
        Ok(())
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(super) fn open(path: &Path, create: bool) -> Result<Self> {
        Self::acquire(path, create, true)
    }
    #[cfg(all(test, target_os = "linux"))]
    pub(super) fn observe(path: &Path) -> Result<Self> {
        Self::acquire(path, false, false)
    }
    #[cfg(all(test, target_os = "linux"))]
    fn acquire(path: &Path, create: bool, initialize: bool) -> Result<Self> {
        if create {
            private_dir(path)?;
        }
        Self::acquire_root(Self::root_at(path)?, create, initialize)
    }
    fn root_at(path: &Path) -> Result<Arc<Directory>> {
        // Configured root aliases are resolved once; every component BELOW
        // that trusted root remains no-follow. Both native routes use it.
        let path = crate::platform::canonical(path).map_err(|e| e.to_string())?;
        Ok(Arc::new(Directory::open(&path)?))
    }
    pub(super) fn acquire_root(
        root: Arc<Directory>,
        create: bool,
        initialize: bool,
    ) -> Result<Self> {
        Self::acquire_lane(root, create, initialize, Lane::Original)
    }

    fn acquire_lane(
        root: Arc<Directory>,
        create: bool,
        initialize: bool,
        lane: Lane,
    ) -> Result<Self> {
        root.verify()?;
        if !root.private()? {
            return Err("Worktree receipt root must be private".into());
        }
        // The anchor is OUTSIDE the replaceable receipt namespace. Installing
        // it for a legacy store protects its future incarnation only; it is
        // deliberately never a no-past-effects witness.
        let guard = if initialize {
            let file = root.open_private_lock(STORE_LOCK)?;
            file.try_lock_exclusive()
                .map_err(|_| "Worktree receipt store is busy")?;
            let guard = crate::platform::FileLock::held(file);
            #[cfg(all(test, unix))]
            crate::platform::residual_lock_tests::reached("request-init");
            same_named_lock(&root, STORE_LOCK, &guard)?;
            Some(guard)
        } else {
            None
        };
        let (child, anchor, stable_anchor_name) = lane.names();
        let recovered = Self::has_recovery_evidence(&root);
        // Keep the original lane closed even if the fresh custody files are
        // lost and a later boot reuses the original legacy device number.
        if lane == Lane::Original && recovered {
            return Err(IDENTITY_UNCONFIRMED.into());
        }
        let activating = lane == Lane::Fresh && initialize && !recovered;
        let mut anchors = Vec::new();
        if lane == Lane::Fresh {
            let file = if activating {
                Self::legacy_needs_recovery(&root)?;
                #[cfg(target_os = "macos")]
                if stable_identity::observe(root.identity_file()).is_none() {
                    return Err("A separate receipt store requires verified APFS identity".into());
                }
                // The independent fence reaches disk before the fresh lane
                // exists. An interrupted publication must never reopen or
                // silently initialize either receipt store.
                cut_write()?;
                root.write_new_file(RECOVERY_FENCE, RECOVERY_BYTES)?
            } else {
                root.read_private_optional(RECOVERY_FENCE)?
                    .ok_or(IDENTITY_UNCONFIRMED)?
            };
            let fence = Pin::new(RECOVERY_FENCE.into(), file)?;
            if bytes(&root, RECOVERY_FENCE, &fence.file)? != RECOVERY_BYTES {
                return Err(IDENTITY_UNCONFIRMED.into());
            }
            anchors.push(fence);
        }
        let directory = if activating {
            root.create(child, &format!(".fresh-directory-{}", uuid::Uuid::new_v4()))?
        } else if lane == Lane::Original && create {
            root.ensure_child(child)?
        } else {
            root.child(child)?
        };
        if !directory.private()? {
            return Err("Worktree receipt store must be private".into());
        }
        let object = directory.object()?;
        let expected = json!({"schema":1,"directory_device":object.0,"directory_inode":object.1});
        let stable_file = root.read_private_optional(stable_anchor_name)?;
        if (activating && stable_file.is_some())
            || (lane == Lane::Fresh && !activating && stable_file.is_none())
        {
            return Err(IDENTITY_UNCONFIRMED.into());
        }
        let legacy_file = match root.read_private_optional(anchor)? {
            Some(_) if activating => return Err(IDENTITY_UNCONFIRMED.into()),
            Some(file) => Some(file),
            None if stable_file.is_some() => return Err(IDENTITY_UNCONFIRMED.into()),
            None if initialize => {
                cut_write()?;
                Some(root.write_new_file(anchor, expected.to_string().as_bytes())?)
            }
            None => None,
        };
        if let Some(file) = legacy_file {
            let original = Pin::new(anchor.into(), file)?;
            let original_bytes = bytes(&root, anchor, &original.file)?;
            let actual: Value = serde_json::from_slice(&original_bytes)
                .map_err(|_| "Unreadable worktree receipt store identity")?;
            if let Some(stable_file) = stable_file {
                let stable = Pin::new(stable_anchor_name.into(), stable_file)?;
                let saved: Value =
                    serde_json::from_slice(&bytes(&root, stable_anchor_name, &stable.file)?)
                        .map_err(|_| IDENTITY_UNCONFIRMED)?;
                if stable_anchor(&root, &directory, &original.file, &original_bytes).as_ref()
                    != Some(&saved)
                {
                    return Err(IDENTITY_UNCONFIRMED.into());
                }
                anchors.push(stable);
            } else {
                if actual != expected {
                    return Err(IDENTITY_UNCONFIRMED.into());
                }
                if initialize {
                    if let Some(identity) =
                        stable_anchor(&root, &directory, &original.file, &original_bytes)
                    {
                        original.verify(&root)?;
                        directory.verify()?;
                        cut_write()?;
                        let stable = root
                            .write_new_file(stable_anchor_name, identity.to_string().as_bytes())?;
                        anchors.push(Pin::new(stable_anchor_name.into(), stable)?);
                    }
                }
            }
            anchors.push(original);
        }
        if lane == Lane::Fresh && anchors.len() != 3 {
            return Err(IDENTITY_UNCONFIRMED.into());
        }
        let store = Self {
            root,
            directory,
            anchors,
            lane,
        };
        store.verify()?;
        // Explicit unlock prevents an unrelated fork retaining this lock until
        // exec. It does not unlock any request or release native custody.
        if let Some(guard) = guard {
            same_named_lock(&store.root, STORE_LOCK, &guard)?;
            guard.release().map_err(|e| e.to_string())?;
        }
        Ok(store)
    }
    pub(super) fn verify(&self) -> Result<()> {
        self.root.verify()?;
        self.directory.verify()?;
        if self.lane == Lane::Original && Self::has_recovery_evidence(&self.root) {
            return Err(IDENTITY_UNCONFIRMED.into());
        }
        for anchor in &self.anchors {
            anchor.verify(&self.root)?;
        }
        Ok(())
    }
    pub(super) fn observe_lock(self: &Arc<Self>, id: &str) -> Result<Lock> {
        let file = self.directory.read_private(&format!("{id}.lock"))?;
        self.acquire_lock(id, file)?
            .ok_or_else(|| "Worktree request is still running".into())
    }
    pub(super) fn lock(self: &Arc<Self>, id: &str) -> Result<Lock> {
        self.try_lock(id)?
            .ok_or_else(|| "Worktree request is still running or being reserved".into())
    }
    pub(super) fn try_lock(self: &Arc<Self>, id: &str) -> Result<Option<Lock>> {
        self.verify()?;
        let file = self.directory.open_private_lock(&format!("{id}.lock"))?;
        self.acquire_lock(id, file)
    }
    fn acquire_lock(self: &Arc<Self>, id: &str, file: File) -> Result<Option<Lock>> {
        let name = format!("{id}.lock");
        same_named(&self.directory, &name, &file)?;
        match file.try_lock_exclusive() {
            Ok(()) => (),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                same_named(&self.directory, &name, &file)?;
                self.verify()?;
                return Ok(None);
            }
            Err(error) => return Err(error.to_string()),
        }
        let receipt_name = format!("{id}.json");
        let guard = Lock {
            store: self.clone(),
            name: format!("{id}.lock"),
            file,
            receipt_name: receipt_name.clone(),
            receipt: std::sync::Mutex::new(None),
        };
        let receipt = self
            .directory
            .read_private_optional(&receipt_name)?
            .map(|file| Pin::new(receipt_name, file))
            .transpose()?;
        *guard
            .receipt
            .lock()
            .map_err(|_| "Worktree receipt pin unavailable")? = receipt;
        guard.verify()?;
        Ok(Some(guard))
    }
    pub(super) fn cancel_path(&self, id: &str) -> PathBuf {
        self.directory.path.join(format!("{id}.cancel"))
    }
    pub(super) fn request_cancel(&self, id: &str) -> Result<()> {
        self.verify()?;
        let name = format!("{id}.cancel");
        if let Some(file) = self.directory.read_private_optional(&name)? {
            if bytes(&self.directory, &name, &file)? != b"cancel" {
                return Err("Worktree cancellation marker changed".into());
            }
        } else {
            cut_write()?;
            self.directory.write_new(&name, b"cancel")?;
        }
        self.verify()
    }
    pub(super) fn read(&self, id: &str) -> Result<Option<Value>> {
        self.verify()?;
        let name = format!("{id}.json");
        let result = self
            .directory
            .read_private_optional(&name)?
            .map(|file| -> Result<Value> {
                let value: Value = serde_json::from_slice(&bytes(&self.directory, &name, &file)?)
                    .map_err(|_| "Unreadable worktree receipt")?;
                if value["schema"] != 1 || value["request_id"] != id || !value["status"].is_string()
                {
                    return Err("Unsupported worktree receipt".into());
                }
                Ok(value)
            })
            .transpose()?;
        self.verify()?;
        Ok(result)
    }
}
pub(super) struct Lock {
    pub(super) store: Arc<Store>,
    name: String,
    file: File,
    receipt_name: String,
    receipt: std::sync::Mutex<Option<Pin>>,
}
impl Lock {
    pub(super) fn verify(&self) -> Result<()> {
        self.store.verify()?;
        same_named(&self.store.directory, &self.name, &self.file)?;
        let receipt = self
            .receipt
            .lock()
            .map_err(|_| "Worktree receipt pin unavailable")?;
        if let Some(receipt) = receipt.as_ref() {
            receipt.verify(&self.store.directory)?;
        } else if self
            .store
            .directory
            .read_private_optional(&self.receipt_name)?
            .is_some()
        {
            return Err("Worktree receipt appeared after exclusion".into());
        }
        Ok(())
    }
    pub(super) fn write(&self, id: &str, value: &Value, replace: bool) -> Result<()> {
        self.verify()?;
        let name = format!("{id}.json");
        if name != self.receipt_name {
            return Err("Worktree receipt identity changed".into());
        }
        let data = serde_json::to_vec(value).map_err(|e| e.to_string())?;
        if data.len() > LIMIT {
            return Err("Worktree receipt exceeds its limit".into());
        }
        cut_write()?;
        self.file.sync_all().map_err(|e| e.to_string())?;
        let file = if replace {
            self.store.directory.replace_file_retained(&name, &data)?
        } else {
            self.store.directory.write_new_file(&name, &data)?
        };
        // The Windows publication writer denies all other DELETE handles.
        // Keep the original file pinned across our next receipt replacement
        // through a read handle to that exact object, acquired before the
        // writer closes. Never adopt a replacement by name alone.
        #[cfg(windows)]
        let file = {
            let pinned = self.store.directory.read_private(&name)?;
            if version(&file)? != version(&pinned)? {
                return Err("Worktree receipt changed after publication".into());
            }
            drop(file);
            pinned
        };
        *self
            .receipt
            .lock()
            .map_err(|_| "Worktree receipt pin unavailable")? = Some(Pin::new(name, file)?);
        self.verify()?;
        if self.store.read(id)?.as_ref() != Some(value) {
            return Err("Worktree receipt publication is unconfirmed".into());
        }
        Ok(())
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = FileExt::unlock(&self.file);
    }
}

#[cfg(all(test, unix))]
mod residual_lock_tests;
