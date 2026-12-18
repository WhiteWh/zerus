use super::*;
use std::os::windows::fs::OpenOptionsExt;
use std::process::Command;

const PROBE: &str = "state::worktree_requests::windows_tests::owned_probe";

#[test]
fn windows_service_creation_owns_the_checkout_and_fences_replay() {
    let scratch = tempfile::tempdir().unwrap();
    let path = scratch.path().join("home");
    drop(zerus_windows_private::directory(&path, true).unwrap());
    let mut cmd = Command::new(std::env::current_exe().unwrap());
    cmd.env_clear();
    for key in [
        "SystemRoot",
        "WINDIR",
        "SystemDrive",
        "ComSpec",
        "PATH",
        "PATHEXT",
        "USERNAME",
        "USERDOMAIN",
        "ProgramFiles",
        "ProgramW6432",
        "PROGRAMDATA",
    ] {
        if let Some(value) = std::env::var_os(key) {
            cmd.env(key, value);
        }
    }
    for key in [
        "TEMP",
        "TMP",
        "HOME",
        "USERPROFILE",
        "LOCALAPPDATA",
        "APPDATA",
    ] {
        cmd.env(key, &path);
    }
    let output = cmd
        .args(["--exact", PROBE, "--ignored", "--nocapture"])
        .current_dir(&path)
        .env("HGS_WINDOWS_WORKTREE_TEST", PROBE)
        .env("HGS_STATE_DIR", path.join("state"))
        .env("HGS_CONFIG_DIR", path.join("config"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_ALLOW_PROTOCOL", "file")
        .env("GIT_CONFIG_GLOBAL", path.join(".gitconfig"))
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
}

#[test]
#[ignore = "exact isolated subprocess only"]
fn owned_probe() {
    assert_eq!(
        std::env::var("HGS_WINDOWS_WORKTREE_TEST").as_deref(),
        Ok(PROBE)
    );
    zerus_windows_private::own_new_files().unwrap();
    let work = std::env::current_dir().unwrap();
    assert_eq!(root(), work.join("state"));
    drop(zerus_windows_private::directory(&root(), true).unwrap());
    let repository = work.join("repo");
    let destination = work.join("new folder");
    std::fs::create_dir(&repository).unwrap();
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .current_dir(&repository)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    };
    git(&["init", "-b", "main"]);
    std::fs::write(repository.join("tracked"), b"contents").unwrap();
    git(&["add", "tracked"]);
    git(&[
        "-c",
        "user.name=Test",
        "-c",
        "user.email=test@example.invalid",
        "commit",
        "-m",
        "fixture",
    ]);
    git(&["config", "branch.main.remote", "origin"]);
    git(&["config", "branch.main.merge", "refs/heads/main"]);
    let lock = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .share_mode(0)
        .open(work.join("custody"))
        .unwrap();
    let custody = zerus_client_core::run::custody::InheritedLock::from_exclusive(lock);
    // Git uses only the isolated repository even though the request must
    // have a supported remote URL. Every other protocol is disabled.
    let url = "https://example.invalid/fixture.git";
    git(&[
        "config",
        "--global",
        &format!(
            "url.{}.insteadOf",
            repository.display().to_string().replace('\\', "/")
        ),
        url,
    ]);
    let steps = RefCell::new(Vec::new());
    let clone_control = super::super::repositories::Control {
        before: &|step| {
            steps.borrow_mut().push(step.ordinal());
            Ok(())
        },
        custody: &custody,
        cancelled: &std::sync::atomic::AtomicBool::new(false),
    };
    let id = uuid::Uuid::new_v4().to_string();
    let clone = || {
        super::super::repositories::clone_owned(
            &root(),
            &id,
            url,
            work.to_str().unwrap(),
            "clone folder",
            &clone_control,
        )
        .unwrap()
    };
    let receipt = clone();
    assert_eq!(receipt["status"], "cloned", "{receipt}");
    assert_eq!(
        std::fs::read(work.join("clone folder/tracked")).unwrap(),
        b"contents"
    );
    assert_eq!(steps.take(), [0, 1, 2, 3]);
    assert_eq!(clone(), receipt);
    assert_eq!(steps.take(), [0]);
    let control = super::super::worktrees::Control {
        before: &|step| {
            steps.borrow_mut().push(step.ordinal());
            Ok(())
        },
        custody: &custody,
        cancelled: &std::sync::atomic::AtomicBool::new(false),
    };
    let plan = zerus_client_core::desktop::creation_worktree::Plan {
        worktree_request_id: uuid::Uuid::new_v4().to_string(),
        expected_machine: uuid::Uuid::new_v4().to_string(),
        branch: "test-win".to_owned(),
        path: repository.to_str().unwrap().into(),
        destination: destination.to_str().unwrap().into(),
        common_dir: repository.join(".git").to_str().unwrap().into(),
    };
    assert!(plan.valid());
    let args = plan.arguments();
    let receipt = create_owned(&args, &control).unwrap();
    assert_eq!(receipt["status"], "created", "{receipt}");
    assert!(receipt["creation_owner"].is_object(), "{receipt}");
    assert_eq!(
        std::fs::read(destination.join("tracked")).unwrap(),
        b"contents"
    );
    assert_eq!(steps.take(), [0, 1, 2, 3, 4, 5]);
    assert_eq!(create_owned(&args, &control).unwrap(), receipt);
    assert_eq!(steps.take(), [0]);
}
