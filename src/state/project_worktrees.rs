//! Checkout identities used to grant project tools from one registered Git
//! folder. Git reads run on the project computer.
use super::{labels, worktree_lifecycle, worktrees};
use crate::platform;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    time::Instant,
};
use uuid::Uuid;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Directory {
    path: PathBuf,
    device: u64,
    inode: u64,
}

impl Directory {
    fn open(path: &Path) -> Option<Self> {
        let resolved = platform::canonical(path).ok()?;
        if resolved != path || !resolved.is_dir() {
            return None;
        }
        let id = platform::file_identity(&resolved)?;
        Some(Self {
            path: resolved,
            device: id.device,
            inode: id.inode,
        })
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Checkout {
    root: Directory,
    common: Directory,
    metadata: Directory,
    owner: Option<Uuid>,
}

#[derive(Serialize)]
pub(crate) struct Choice {
    pub(crate) id: String,
    pub(crate) checkout: PathBuf,
    pub(crate) branch: Option<String>,
    #[serde(skip)]
    main: bool,
}

fn fingerprint(value: impl Serialize) -> Option<String> {
    Some(format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&value).ok()?)
    ))
}

fn git_directories(root: &Path, deadline: Instant) -> Option<(PathBuf, PathBuf)> {
    let bytes = worktrees::git(
        root,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--show-toplevel",
            "--git-common-dir",
            "--absolute-git-dir",
            "--is-inside-work-tree",
        ],
        deadline,
    )
    .ok()?;
    let text = std::str::from_utf8(&bytes).ok()?;
    let fields: Vec<_> = text.lines().collect();
    let [top, common, metadata, "true"] = fields.as_slice() else {
        return None;
    };
    if platform::canonical(top).ok()? != root {
        return None;
    }
    Some((
        platform::canonical(common).ok()?,
        platform::canonical(metadata).ok()?,
    ))
}

fn listed(anchor: &Path, deadline: Instant) -> Option<(Directory, Vec<Choice>)> {
    let (common, _) = git_directories(anchor, deadline)?;
    let common = Directory::open(&common)?;
    let (rows, partial) = worktrees::list(anchor, &common.path, deadline).ok()?;
    if partial {
        return None;
    }
    let mut choices = Vec::new();
    for row in rows {
        if Instant::now() >= deadline {
            return None;
        }
        if row["available"] != true
            || row["prunable"] == true
            || !matches!(row["kind"].as_str(), Some("main" | "linked"))
        {
            continue;
        }
        let Some(root) = row["path"]
            .as_str()
            .and_then(|path| Directory::open(Path::new(path)))
            .filter(|root| root.path != anchor)
        else {
            continue;
        };
        let id = fingerprint((&common, &root))?;
        let branch = row["branch"]
            .as_str()
            .filter(|branch| !branch.is_empty())
            .map(str::to_owned);
        choices.push(Choice {
            id,
            checkout: root.path,
            branch,
            main: row["kind"] == "main",
        });
    }
    Some((common, choices))
}

pub(crate) fn choices(anchor: &Path, deadline: Instant) -> Vec<Choice> {
    verified_catalog(anchor, deadline).unwrap_or_default()
}

pub(crate) fn verified_catalog(anchor: &Path, deadline: Instant) -> Option<Vec<Choice>> {
    listed(anchor, deadline).map(|(_, choices)| choices)
}

/// The selector names a current catalog entry. Capture its full identity
/// and ownership for the owner review.
pub(crate) fn select(
    state: &Path,
    anchor: &Path,
    selector: &str,
    deadline: Instant,
) -> Option<Checkout> {
    let (common, choices) = listed(anchor, deadline)?;
    let mut matches = choices.into_iter().filter(|entry| entry.id == selector);
    let choice = matches.next()?;
    if matches.next().is_some() {
        return None;
    }
    let checkout = Checkout::capture(state, &choice.checkout, &common, deadline)?;
    (choice.main == (checkout.metadata == checkout.common)
        && fingerprint((&checkout.common, &checkout.root))?.as_str() == selector)
        .then_some(checkout)
}

pub(crate) fn select_created(
    state: &Path,
    anchor: &Path,
    path: &Path,
    branch: &str,
    deadline: Instant,
) -> Option<Checkout> {
    let (common, choices) = listed(anchor, deadline)?;
    let path = platform::canonical(path).ok()?;
    let choice = choices.iter().find(|entry| entry.checkout == path
        && !entry.main && entry.branch.as_deref() == Some(branch))?;
    let checkout = Checkout::capture(state, &choice.checkout, &common, deadline)?;
    checkout.owned().then_some(checkout)
}

impl Checkout {
    fn capture(state: &Path, path: &Path, common: &Directory, deadline: Instant) -> Option<Self> {
        let root = Directory::open(path)?;
        let (repository, metadata) = git_directories(path, deadline)?;
        if repository != common.path || Directory::open(&repository).as_ref() != Some(common) {
            return None;
        }
        if metadata != repository {
            if metadata.parent()? != repository.join("worktrees")
                || !path.join(".git").symlink_metadata().ok()?.is_file()
            {
                return None;
            }
            let bytes = labels::read_file(&metadata.join("gitdir"), 16_384).ok()??;
            let gitfile = Path::new(
                std::str::from_utf8(&bytes)
                    .ok()?
                    .trim_end_matches(['\r', '\n']),
            );
            if platform::canonical(metadata.join(gitfile)).ok()? != path.join(".git") {
                return None;
            }
        }
        let owner =
            worktree_lifecycle::workspace_owner(state, &repository, path, &metadata).ok()?;
        if Directory::open(path).as_ref() != Some(&root) {
            return None;
        }
        Some(Self {
            root,
            common: Directory::open(&repository)?,
            metadata: Directory::open(&metadata)?,
            owner,
        })
    }

    pub(crate) fn review_id(&self) -> Option<String> {
        fingerprint(self)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.root.path
    }

    pub(crate) fn directory_id(&self) -> (u64, u64) {
        (self.root.device, self.root.inode)
    }

    pub(crate) fn owned(&self) -> bool {
        self.owner.is_some()
    }

    pub(crate) fn verify(&self, state: &Path, anchor: &Path, deadline: Instant) -> bool {
        let Some((common, _)) = git_directories(anchor, deadline) else {
            return false;
        };
        common == self.common.path
            && Self::capture(state, self.path(), &self.common, deadline).as_ref() == Some(self)
    }
}

#[cfg(all(test, windows))]
pub(crate) fn fixture_owner(state: &Path, path: &Path, branch: &str, head: &str) -> PathBuf {
    let (common, metadata) =
        git_directories(path, Instant::now() + worktrees::read_window(3)).unwrap();
    super::with_test_state_root(state, || {
        worktree_lifecycle::created(&common, path, branch, head)
    })
    .unwrap();
    metadata.join("zerus-owner.json")
}
