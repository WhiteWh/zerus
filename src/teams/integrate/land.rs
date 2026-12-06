//! Read-only source qualification below the original member/repository pins.
//! Never fetch, checkout, create a commit, write an index or update a ref.
use super::*;
use crate::state::repositories::directory::Directory;
use crate::teams::store::land::RepositoryWitness;
use sha2::{Digest, Sha256};
use zerus_team_plan::{land::Source, Member};

fn invalid(message: &str) -> Problem {
    Problem::new(code::INVALID_STATE, message)
}
fn time_left(deadline: Instant) -> Result<(), Problem> {
    if Instant::now() >= deadline {
        Err(unavailable(
            "Land source observation exceeded its original deadline.",
        ))
    } else {
        Ok(())
    }
}
fn same_path(value: &[u8], expected: &Path) -> Result<(), Problem> {
    let value = std::str::from_utf8(value)
        .map_err(|_| invalid("Git returned a non-UTF-8 repository identity."))?;
    if crate::platform::canonical(Path::new(value.trim_end_matches(['\n', '\r'])))
        .map_err(|e| unavailable(e.to_string()))?
        != expected
    {
        return Err(invalid("The Land checkout or common repository changed."));
    }
    Ok(())
}

/// Independently select installed Git before ANY repository discovery. Never
/// execute PATH tooling from the checkout whose contents are being attested.
fn trusted_git(worktree: &Path, common: &Path) -> Result<PathBuf, Problem> {
    let mut candidates = Vec::new();
    #[cfg(unix)]
    candidates.extend([
        PathBuf::from("/usr/bin/git"),
        PathBuf::from("/usr/local/bin/git"),
        PathBuf::from("/opt/homebrew/bin/git"),
    ]);
    #[cfg(windows)]
    for key in ["ProgramFiles", "ProgramFiles(x86)"] {
        if let Some(root) = std::env::var_os(key) {
            candidates.push(PathBuf::from(root).join("Git/cmd/git.exe"));
        }
    }
    let parent = common.parent().unwrap_or(common);
    for candidate in candidates {
        let Ok(path) = crate::platform::canonical(&candidate) else {
            continue;
        };
        if path.is_absolute()
            && path.is_file()
            && !path.starts_with(worktree)
            && !path.starts_with(common)
            && !path.starts_with(parent)
        {
            return Ok(path);
        }
    }
    Err(unavailable("Land needs an installed Git outside the selected repository; no candidate PATH executable is run."))
}

pub(crate) struct Read {
    worktree: Directory,
    common: Directory,
    metadata: Directory,
    git: Git,
    main: Git,
    selected_common: PathBuf,
    state: PathBuf,
    member: Member,
    witness: RepositoryWitness,
    deadline: Instant,
    observed_at: std::cell::Cell<i64>,
}

impl Read {
    pub(crate) fn capture(
        state: &Path,
        repo: &Repo,
        member: &Member,
        source: &Source,
        deadline: Instant,
    ) -> Result<Self, Problem> {
        time_left(deadline)?;
        if member.worktree.is_empty() || member.ownership_nonce.is_empty() {
            return Err(invalid(
                "The original member worktree ownership is missing.",
            ));
        }
        let common_path =
            crate::platform::canonical(&repo.git_dir).map_err(|e| unavailable(e.to_string()))?;
        let worktree_path = crate::platform::canonical(Path::new(&member.worktree))
            .map_err(|e| unavailable(e.to_string()))?;
        let program = trusted_git(&worktree_path, &common_path)?;
        let worktree = Directory::open(&worktree_path).map_err(unavailable)?;
        let common = Directory::open(&common_path).map_err(unavailable)?;
        let git = Git::open_with_program(&worktree_path, false, program.clone(), deadline)?;
        let main = Git::open_with_program(&common_path, true, program, deadline)?;
        same_path(
            &git.read(&["rev-parse", "--path-format=absolute", "--show-toplevel"])?,
            &worktree_path,
        )?;
        same_path(
            &git.read(&["rev-parse", "--path-format=absolute", "--git-common-dir"])?,
            &common_path,
        )?;
        let meta = git.read(&["rev-parse", "--absolute-git-dir"])?;
        let meta = std::str::from_utf8(&meta)
            .map_err(|_| invalid("The worktree Git identity is invalid."))?
            .trim_end_matches(['\n', '\r']);
        let metadata = Directory::open(
            &crate::platform::canonical(Path::new(meta)).map_err(|e| unavailable(e.to_string()))?,
        )
        .map_err(unavailable)?;
        let owner = ownership(
            &git,
            state,
            &common_path,
            &worktree_path,
            &member.ownership_nonce,
        )?;
        let branch = owner["branch"]
            .as_str()
            .filter(|v| !v.is_empty())
            .ok_or_else(|| invalid("The original member branch is missing."))?
            .to_owned();
        if git.head_branch()? != branch {
            return Err(invalid("The original member branch changed."));
        }
        let witness = RepositoryWitness {
            worktree: worktree_path
                .to_str()
                .ok_or_else(|| invalid("The member worktree path is invalid."))?
                .into(),
            common: common_path
                .to_str()
                .ok_or_else(|| invalid("The repository path is invalid."))?
                .into(),
            metadata: metadata
                .path
                .to_str()
                .ok_or_else(|| invalid("The member Git metadata path is invalid."))?
                .into(),
            worktree_object: worktree.object().map_err(unavailable)?,
            common_object: common.object().map_err(unavailable)?,
            metadata_object: metadata.object().map_err(unavailable)?,
            ownership_nonce: member.ownership_nonce.clone(),
            ownership_sha256: format!(
                "{:x}",
                Sha256::digest(serde_json::to_vec(&owner).map_err(|e| invalid(&e.to_string()))?)
            ),
            branch,
        };
        let read = Self {
            worktree,
            common,
            metadata,
            git,
            main,
            selected_common: repo.git_dir.clone(),
            state: state.into(),
            member: member.clone(),
            witness,
            deadline,
            observed_at: std::cell::Cell::new(0),
        };
        read.verify(source)?;
        if !base::contains(
            &read.main,
            &source.reported_commit,
            &source.qualified_commit,
        )? || !base::contains(&read.main, &source.main_base, &source.qualified_commit)?
        {
            return Err(invalid("The qualified commit must contain both the original report and the admitted local main."));
        }
        read.verify(source)?;
        Ok(read)
    }
    pub(crate) fn observed_at_ms(&self) -> i64 {
        self.observed_at.get()
    }
    pub(crate) fn witness(&self) -> &RepositoryWitness {
        &self.witness
    }
    pub(crate) fn verify(&self, source: &Source) -> Result<(), Problem> {
        time_left(self.deadline)?;
        if crate::platform::canonical(Path::new(&self.member.worktree))
            .map_err(|e| unavailable(e.to_string()))?
            != self.worktree.path
            || crate::platform::canonical(&self.selected_common)
                .map_err(|e| unavailable(e.to_string()))?
                != self.common.path
        {
            return Err(invalid(
                "The selected Land repository or member worktree changed.",
            ));
        }
        for dir in [&self.worktree, &self.common, &self.metadata] {
            dir.verify().map_err(unavailable)?;
        }
        same_path(
            &self
                .git
                .read(&["rev-parse", "--path-format=absolute", "--show-toplevel"])?,
            &self.worktree.path,
        )?;
        same_path(
            &self
                .git
                .read(&["rev-parse", "--path-format=absolute", "--git-common-dir"])?,
            &self.common.path,
        )?;
        same_path(
            &self.git.read(&["rev-parse", "--absolute-git-dir"])?,
            &self.metadata.path,
        )?;
        let owner = ownership(
            &self.git,
            &self.state,
            &self.common.path,
            &self.worktree.path,
            &self.member.ownership_nonce,
        )?;
        if format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&owner).map_err(|e| invalid(&e.to_string()))?)
        ) != self.witness.ownership_sha256
        {
            return Err(invalid("The original member worktree ownership changed."));
        }
        // These are read-only Git plumbing queries. Do not run status or
        // content filters to promote a member's gate claim into execution
        // proof. Working-copy/test claims remain the member's report.
        if self.git.commit("HEAD")? != source.qualified_commit
            || self.git.head_branch()? != self.witness.branch
        {
            return Err(invalid(
                "Land needs the exact qualified HEAD in the original member branch.",
            ));
        }
        if !base::refs(&self.main)?
            .iter()
            .any(|r| r.reference == source.main_ref && r.commit == source.main_base)
        {
            return Err(invalid(
                "The admitted local main changed; requalify before Land.",
            ));
        }
        self.observed_at.set(super::super::ops::land::local_time()?);
        // Recheck HEAD after the main read too; neither observation promises
        // anything about GitHub or about a later ref update.
        if self.git.commit("HEAD")? != source.qualified_commit {
            return Err(invalid(
                "The qualified HEAD changed during the local main observation.",
            ));
        }
        for dir in [&self.worktree, &self.common, &self.metadata] {
            dir.verify().map_err(unavailable)?;
        }
        time_left(self.deadline)
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn ownership(
    git: &Git,
    state: &Path,
    common: &Path,
    worktree: &Path,
    nonce: &str,
) -> Result<serde_json::Value, Problem> {
    let value = crate::state::team_worktree_ownership_with(state, common, worktree, &|path| {
        if path != git.path {
            return Err(());
        }
        git.read(&["rev-parse", "--absolute-git-dir"])
            .map_err(|_| ())
    })
    .map_err(|_| invalid("The original member ownership is unavailable."))?
    .ok_or_else(|| invalid("The original member ownership is unconfirmed."))?;
    if value["id"].as_str() != Some(nonce) {
        return Err(invalid("The original member worktree ownership changed."));
    }
    Ok(value)
}
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn ownership(_: &Git, _: &Path, _: &Path, _: &Path, _: &str) -> Result<serde_json::Value, Problem> {
    Err(unavailable(
        "Native member worktree ownership is unavailable on this platform; Land is refused.",
    ))
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
pub(crate) mod tests;
