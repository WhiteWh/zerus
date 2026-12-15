use super::*;
use serde_json::json;
use std::process::Stdio;

pub(crate) struct Fixture {
    _root: tempfile::TempDir,
    pub state: PathBuf,
    pub repo: Repo,
    pub worktree: PathBuf,
    pub member: Member,
    pub source: Source,
}
impl Fixture {
    pub(crate) fn git(&self, path: &Path, args: &[&str]) -> String {
        let output = Command::new("/usr/bin/git")
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", self._root.path())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_AUTHOR_NAME", "Fixture")
            .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
            .env("GIT_COMMITTER_NAME", "Fixture")
            .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
            .env("GIT_AUTHOR_DATE", "2026-01-01T00:00:00Z")
            .env("GIT_COMMITTER_DATE", "2026-01-01T00:00:00Z")
            .args([
                "-C",
                path.to_str().unwrap(),
                "-c",
                "commit.gpgSign=false",
                "-c",
                "core.hooksPath=/dev/null",
            ])
            .args(args)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().into()
    }
    pub(crate) fn new(state: &Path) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = crate::platform::canonical(temp.path()).unwrap();
        let source = root.join("repository");
        std::fs::create_dir(&source).unwrap();
        let worktree = root.join("member");
        let mut member = crate::teams::ops::tests::fixture()
            .members
            .into_iter()
            .find(|m| m.id == "m3")
            .unwrap();
        member.worktree = worktree.to_str().unwrap().into();
        member.ownership_nonce = uuid::Uuid::new_v4().to_string();
        let mut f = Self {
            _root: temp,
            state: crate::platform::canonical(state).unwrap(),
            repo: Repo {
                git_dir: source.join(".git"),
            },
            worktree,
            member,
            source: Source {
                reported_commit: String::new(),
                qualified_commit: String::new(),
                main_ref: "refs/heads/main".into(),
                main_base: String::new(),
            },
        };
        f.git(&source, &["init", "-q", "-b", "main"]);
        f.git(&source, &["commit", "-q", "--allow-empty", "-m", "base"]);
        let base = f.git(&source, &["rev-parse", "HEAD"]);
        f.git(
            &source,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "member",
                f.worktree.to_str().unwrap(),
            ],
        );
        f.git(
            &f.worktree,
            &["commit", "-q", "--allow-empty", "-m", "qualified source"],
        );
        let qualified = f.git(&f.worktree, &["rev-parse", "HEAD"]);
        let metadata = PathBuf::from(f.git(&f.worktree, &["rev-parse", "--absolute-git-dir"]));
        let owner = json!({"version":1,"id":f.member.ownership_nonce,"common_dir":f.repo.git_dir,
            "path":f.worktree,"metadata":metadata,"branch":"member","head":qualified,"created_at":1});
        crate::platform::private_dir(&f.state.join("worktree-cache")).unwrap();
        std::fs::write(metadata.join("zerus-owner.json"), owner.to_string()).unwrap();
        std::fs::write(
            crate::state::team_worktree_receipt_path(&f.state, &f.repo.git_dir, &f.worktree),
            owner.to_string(),
        )
        .unwrap();
        f.source = Source {
            reported_commit: base.clone(),
            qualified_commit: qualified,
            main_ref: "refs/heads/main".into(),
            main_base: base,
        };
        f
    }
    pub(crate) fn read(&self) -> Result<Read, Problem> {
        Read::capture(
            &self.state,
            &self.repo,
            &self.member,
            &self.source,
            Instant::now() + Duration::from_secs(10),
        )
    }
    pub(crate) fn refs(&self) -> String {
        self.git(self.repo.git_dir.parent().unwrap(), &["show-ref"])
    }
    pub(crate) fn advance_main(&self) {
        self.git(
            self.repo.git_dir.parent().unwrap(),
            &["commit", "-q", "--allow-empty", "-m", "new main"],
        );
    }
}

#[test]
fn land_observes_the_exact_owned_source_without_writing_refs() {
    let state = tempfile::tempdir().unwrap();
    let f = Fixture::new(state.path());
    let before = f.refs();
    let read = f.read().unwrap();
    read.verify(&f.source).unwrap();
    assert_eq!(read.witness().ownership_nonce, f.member.ownership_nonce);
    assert_eq!(read.witness().worktree, f.member.worktree);
    assert!(read.observed_at_ms() > 0);
    assert_eq!(f.refs(), before);
}
#[test]
fn a_main_advance_after_the_first_read_invalidates_land() {
    let state = tempfile::tempdir().unwrap();
    let f = Fixture::new(state.path());
    let read = f.read().unwrap();
    f.advance_main();
    let before = f.refs();
    let error = read.verify(&f.source).unwrap_err();
    assert!(error.message.contains("local main changed"), "{error:?}");
    assert_eq!(f.refs(), before);
}
#[test]
fn a_changed_qualified_head_or_owned_worktree_refuses() {
    for change in ["head", "owner", "directory"] {
        let state = tempfile::tempdir().unwrap();
        let f = Fixture::new(state.path());
        let read = f.read().unwrap();
        match change {
            "head" => {
                f.git(
                    &f.worktree,
                    &["commit", "-q", "--allow-empty", "-m", "changed head"],
                );
            }
            "owner" => {
                let metadata =
                    PathBuf::from(f.git(&f.worktree, &["rev-parse", "--absolute-git-dir"]));
                std::fs::write(metadata.join("zerus-owner.json"), "{}").unwrap();
            }
            "directory" => {
                std::fs::rename(&f.worktree, f.worktree.with_extension("retained")).unwrap();
                std::fs::create_dir(&f.worktree).unwrap();
            }
            _ => unreachable!(),
        }
        let before = f.refs();
        assert!(read.verify(&f.source).is_err(), "{change}");
        assert_eq!(f.refs(), before);
    }
}

#[test]
fn a_retargeted_selected_alias_refuses_even_with_both_original_directories_intact() {
    for selected in ["worktree", "common"] {
        let state = tempfile::tempdir().unwrap();
        let mut f = Fixture::new(state.path());
        let alias = f._root.path().join("selected-alias");
        let original = if selected == "worktree" {
            f.worktree.clone()
        } else {
            f.repo.git_dir.clone()
        };
        std::os::unix::fs::symlink(&original, &alias).unwrap();
        if selected == "worktree" {
            f.member.worktree = alias.to_str().unwrap().into();
        } else {
            f.repo.git_dir = alias.clone();
        }
        let read = f.read().unwrap();
        let replacement = f._root.path().join("other-directory");
        std::fs::create_dir(&replacement).unwrap();
        std::fs::remove_file(&alias).unwrap();
        std::os::unix::fs::symlink(&replacement, &alias).unwrap();
        assert!(original.is_dir() && replacement.is_dir());
        let error = read.verify(&f.source).unwrap_err();
        assert!(
            error.message.contains("selected Land repository"),
            "{selected}: {error:?}"
        );
    }
}

#[test]
fn candidate_path_tooling_is_never_used_for_discovery_or_ownership() {
    use std::os::unix::fs::PermissionsExt;
    let state = tempfile::tempdir().unwrap();
    let f = Fixture::new(state.path());
    let bin = f.worktree.join("candidate-bin");
    std::fs::create_dir(&bin).unwrap();
    let fake = bin.join("git");
    std::fs::write(
        &fake,
        "#!/bin/sh\nprintf candidate-ran > \"$ZERUS_LAND_TOOL_MARKER\"\nexit 97\n",
    )
    .unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o700)).unwrap();
    let manifest = f._root.path().join("scope.json");
    std::fs::write(
        &manifest,
        serde_json::to_vec(
            &json!({"state":f.state,"git_dir":f.repo.git_dir,"member":f.member,"source":f.source}),
        )
        .unwrap(),
    )
    .unwrap();
    let marker = f._root.path().join("tool-ran");
    let output = Command::new(std::env::current_exe().unwrap())
        .env_clear()
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .env("HOME", f._root.path())
        .env("TMPDIR", f._root.path())
        .env("ZERUS_LAND_TOOL_SCOPE", manifest)
        .env("ZERUS_LAND_TOOL_MARKER", &marker)
        .args([
            "--ignored",
            "--exact",
            "teams::integrate::land::tests::private_trusted_git_child",
            "--test-threads=1",
            "--nocapture",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        !marker.exists(),
        "candidate Git must never start, including the ownership query"
    );
}

#[test]
#[ignore = "private exact-image child of candidate_path_tooling_is_never_used_for_discovery_or_ownership"]
fn private_trusted_git_child() {
    let scope = std::path::PathBuf::from(std::env::var_os("ZERUS_LAND_TOOL_SCOPE").unwrap());
    let value: serde_json::Value = serde_json::from_slice(&std::fs::read(scope).unwrap()).unwrap();
    let state = std::path::Path::new(value["state"].as_str().unwrap());
    let member: Member = serde_json::from_value(value["member"].clone()).unwrap();
    let source: Source = serde_json::from_value(value["source"].clone()).unwrap();
    let repo = Repo {
        git_dir: std::path::PathBuf::from(value["git_dir"].as_str().unwrap()),
    };
    let read = Read::capture(
        state,
        &repo,
        &member,
        &source,
        Instant::now() + Duration::from_secs(10),
    )
    .unwrap();
    read.verify(&source).unwrap();
}
