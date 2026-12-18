//! Darwin has no directory traversal through /dev/fd/N. Split the operation
//! by write target. Each Git process gets exactly one writable working
//! directory through fchdir. The linkage is published through openat on held
//! objects. Never run reset --hard via a re-resolved gitfile.
use super::{owned_metadata, Owned, Result};
use crate::state::repositories::directory::Directory;
use std::path::Path;
use std::time::Instant;

const UNSUPPORTED: &str = "This Git layout requires an existing checkout. Background creation needs files refs and supported checkout settings.";

pub(super) fn check(
    read: &dyn Fn(&[&str]) -> Result<String>,
    destination: &Path,
) -> Result<String> {
    // Older Git echoes an unknown rev-parse option. Accept exactly the
    // files backend. The relativeWorktrees extension also accepts absolute
    // links, which the owned path always writes and rechecks byte-for-byte.
    if read(&["rev-parse", "--show-ref-format"])? != "files" {
        return Err(UNSUPPORTED.into());
    }
    let keys = read(&["config", "--name-only", "--list", "-z"])?;
    let has = |name: &str| keys.split('\0').any(|k| k.eq_ignore_ascii_case(name));
    if has("core.sparsecheckout")
        && read(&["config", "--bool", "--get", "core.sparseCheckout"])? != "false"
    {
        return Err(UNSUPPORTED.into());
    }
    let mut config = String::new();
    if has("extensions.worktreeconfig")
        && read(&["config", "--bool", "--get", "extensions.worktreeConfig"])? == "true"
    {
        // Copy only checkout semantics with closed, canonical values. Never
        // propagate paths, hooks, includes, filters or a source worktree.
        let local = read(&["config", "--worktree", "--no-includes", "--null", "--list"])?;
        for pair in local.split_terminator('\0') {
            let (key, value) = pair.split_once('\n').unwrap_or((pair, "true"));
            let key = key.to_ascii_lowercase();
            let value = value.to_ascii_lowercase();
            let valid = match key.as_str() {
                "core.bare" | "core.worktree" => continue,
                "core.sparsecheckout" => value == "false",
                "core.autocrlf" => matches!(value.as_str(), "true" | "false" | "input"),
                "core.eol" => matches!(value.as_str(), "lf" | "crlf" | "native"),
                "core.filemode"
                | "core.symlinks"
                | "core.ignorecase"
                | "core.precomposeunicode"
                | "core.sparsecheckoutcone"
                | "index.sparse" => matches!(value.as_str(), "true" | "false"),
                _ => false,
            };
            if !valid || config.len() > 4096 {
                return Err(UNSUPPORTED.into());
            }
            let (section, name) = key.split_once('.').ok_or(UNSUPPORTED)?;
            config.push_str(&format!("[{section}]\n\t{name} = {value}\n"));
        }
    }
    // A missing directory can still have a live or locked registration.
    let trees = read(&["worktree", "list", "--porcelain", "-z"])?;
    if trees
        .split('\0')
        .filter_map(|line| line.strip_prefix("worktree "))
        .any(|path| Path::new(path) == destination)
    {
        return Err(
            "Git already has a registration for this folder. Review its worktrees first.".into(),
        );
    }
    Ok(config)
}

pub(super) fn checkout(
    owned: &Owned<'_>,
    destination: &Directory,
    common: &Directory,
    branch: &str,
    head: &str,
    deadline: Instant,
    config: &str,
) -> Result<Option<Directory>> {
    let left = || {
        deadline
            .saturating_duration_since(Instant::now())
            .as_secs()
            .max(1)
    };
    let verify = || -> Result<()> {
        common.verify()?;
        destination.verify()?;
        owned.source.verify()?;
        owned.parent.verify()?;
        if owned
            .control
            .cancelled
            .load(std::sync::atomic::Ordering::Acquire)
        {
            return Err("Worktree creation stopped".into());
        }
        Ok(())
    };
    verify()?;
    #[cfg(test)]
    super::hook(&super::BEFORE_OWNED_CHECKOUT);
    // Git owns ref creation and collision checks. Only the pinned common
    // directory can receive this write. A subsequent error keeps the branch.
    owned.git(
        common,
        &["--git-dir=.", "branch", "--no-track", branch, head],
        left(),
    )?;
    verify()?;
    let worktrees = common.ensure_child("worktrees")?;
    let id = match std::fs::symlink_metadata(worktrees.path.join("-")) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => "-".to_owned(),
        _ => format!("zerus-{}", uuid::Uuid::new_v4()),
    };
    let entry = worktrees.create(&id, &format!(".zerus-entry-{}", uuid::Uuid::new_v4()))?;
    verify()?;
    // Only new names are published. Keep every partial result for review.
    entry.write_new(
        "gitdir",
        format!("{}\n", destination.path.join(".git").display()).as_bytes(),
    )?;
    entry.write_new("commondir", b"../..\n")?;
    if !config.is_empty() {
        entry.write_new("config.worktree", config.as_bytes())?;
    }
    entry.write_new("HEAD", format!("ref: refs/heads/{branch}\n").as_bytes())?;
    destination.write_new(
        ".git",
        format!("gitdir: {}\n", entry.path.display()).as_bytes(),
    )?;
    verify()?;
    let verify_links = || -> Result<()> {
        verify()?;
        entry.verify()?;
        if !config.is_empty() && entry.read_file("config.worktree", 8192)? != config.as_bytes() {
            return Err("Worktree settings changed during creation".into());
        }
        if owned_metadata(destination, common, branch)?.object()? != entry.object()? {
            return Err("Worktree entry changed during creation".into());
        }
        Ok(())
    };
    verify_links()?;

    // read-tree without -u writes only ./index inside the held entry. In
    // particular it cannot write an index to a replacement at entry.path.
    owned.git(
        &entry,
        &[
            "--git-dir=.",
            "--work-tree=.",
            "read-tree",
            "--reset",
            "--no-recurse-submodules",
            head,
        ],
        left(),
    )?;
    verify()?;
    entry.verify()?;
    #[cfg(test)]
    super::hook(&super::BEFORE_OWNED_TREE);
    let zero = "0".repeat(head.len());
    for args in [
        &["--work-tree=.", "checkout-index", "--all"][..],
        &[
            "--work-tree=.",
            "hook",
            "run",
            "--ignore-missing",
            "post-checkout",
            "--",
            &zero,
            head,
            "1",
        ][..],
    ] {
        // checkout-index without -u reads the index but never updates it.
        // Changes to the working tree are relative to the pinned destination.
        verify_links()?;
        owned.git(destination, args, left())?;
        verify_links()?;
    }
    if owned.git(destination, &["rev-parse", "--verify", "HEAD"], 5)?
        != format!("{head}\n").as_bytes()
    {
        return Err("The worktree branch changed during checkout".into());
    }
    verify_links()?;
    Ok(Some(entry))
}
