use super::*;
use sha2::{Digest, Sha256};
use zerus_client_core::operation_recovery::deferred_input::{self as checkpoint, Checkpoint};


const SESSION: &str = "claude/private-send";
const EPOCH: &str = "33333333-3333-4333-8333-333333333333";

fn scope() -> wire::Scope {
    wire::Scope {
        configuration: "a".repeat(64),
        service_epoch: EPOCH.into(),
    }
}
/// A Send's checkpoint and its exact stdin, as the composer builds them.
pub(super) fn original(text: &str) -> (Checkpoint, Vec<u8>) {
    let checkpoint = Checkpoint::reserve(checkpoint::Intent {
        kind: checkpoint::Kind::Send,
        draft_revision: 2,
        message_sha256: checkpoint::message_sha256(text, Vec::<(&str, &str, &str, &[u8])>::new()),
        run_id: "run-1".into(),
        conversation_id: "conversation-1".into(),
        question: None,
        start: None,
        retry_of: None,
        consent: false,
    });
    let target = zerus_client_core::Target {
        computer: String::new(),
        name: SESSION.into(),
        run_id: "run-1".into(),
        conversation_id: "conversation-1".into(),
    };
    let stdin = zerus_client_core::actions::send_input(
        &target,
        text,
        &[],
        None,
        None,
        &checkpoint.request_id,
    )
    .unwrap();
    (checkpoint, stdin)
}
fn verified_of(checkpoint: &Checkpoint, stdin: &[u8]) -> wire::Verified {
    intent(&scope(), SESSION, checkpoint, stdin)
        .unwrap()
        .verify()
        .unwrap()
}
fn verified() -> wire::Verified {
    let (checkpoint, stdin) = original("hello");
    verified_of(&checkpoint, &stdin)
}

fn vendored_files(at: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
    let mut entries = std::fs::read_dir(at).unwrap().map(|entry| entry.unwrap().path()).collect::<Vec<_>>();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            vendored_files(&path, out);
        } else {
            out.push(path);
        }
    }
}

fn frozen_path(path: &std::path::Path) -> std::path::PathBuf {
    if path == std::path::Path::new("client/core/src/text.rs.vendored") {
        std::path::PathBuf::from("client/core/src/text.rs")
    } else {
        path.to_path_buf()
    }
}

fn frozen_verify(inputs: &[String]) -> Vec<String> {
    let manifest = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let snapshot = manifest.join("src/desktop_service/deferred_send/tests/previous-main-97faada3");
    let temp = tempfile::tempdir().unwrap();
    let frozen = temp.path().to_path_buf();
    let mut files = Vec::new();
    vendored_files(&snapshot, &mut files);
    for file in files {
        let relative = file.strip_prefix(&snapshot).unwrap();
        let destination = frozen.join(frozen_path(relative));
        std::fs::create_dir_all(destination.parent().unwrap()).unwrap();
        std::fs::copy(file, destination).unwrap();
    }
    std::fs::create_dir_all(frozen.join("client/core/examples")).unwrap();
    std::fs::write(frozen.join("client/core/examples/verify.rs"), r#"
use std::io::Read;
fn main() {
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input).unwrap();
    for line in input.lines() {
        let intent: zerus_client_core::desktop::deferred_send::Intent = serde_json::from_str(line).unwrap();
        match intent.verify() {
            Ok(verified) => println!("ok:{}:{}:{}:{}", verified.intent.request_id,
                verified.plan.request_id, verified.binding.request_id,
                verified.plan.fingerprint().unwrap()),
            Err(error) => println!("err:{error}"),
        }
    }
}
"#).unwrap();
    let mut child = std::process::Command::new("cargo")
        .args(["run", "--locked", "--quiet", "--manifest-path"])
        .arg(frozen.join("client/core/Cargo.toml"))
        .args(["--example", "verify"])
        .env("CARGO_TARGET_DIR", temp.path().join("target"))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    use std::io::Write;
    child.stdin.take().unwrap().write_all(inputs.join("\n").as_bytes()).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "frozen verifier: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap().lines().map(str::to_owned).collect()
}
fn receipt(
    verified: &wire::Verified,
    phase: wire::Phase,
    drained: bool,
    code: &str,
) -> wire::Receipt {
    wire::Receipt {
        binding: verified.binding.clone(),
        admission_epoch: EPOCH.into(),
        revision: 3,
        phase,
        drained,
        code: code.into(),
        cli_exit: None,
        refusal: None,
        outcome: (phase == wire::Phase::Recorded).then(|| wire::Outcome {
            request_id: verified.plan.request_id.clone(),
            status: wire::SUBMITTED.into(),
            input_sha256: verified.plan.input_sha256.clone(),
            claude_native_input: None,
        }),
    }
}

#[test]
fn the_composers_exact_stdin_verifies_and_its_plan_is_found_again_after_a_reload() {
    let (checkpoint, stdin) = original("hello");
    let verified = verified_of(&checkpoint, &stdin);
    // The one call's stdin, byte for byte, is the original.
    assert_eq!(verified.intent.original.as_bytes(), stdin.as_slice());
    assert_eq!(
        plan(SESSION, &checkpoint, &stdin).as_ref(),
        Some(&verified.plan)
    );
    // Another draft under the same checkpoint is never this original's plan.
    let target = zerus_client_core::Target {
        computer: String::new(),
        name: SESSION.into(),
        run_id: "run-1".into(),
        conversation_id: "conversation-1".into(),
    };
    let other = zerus_client_core::actions::send_input(
        &target,
        "hello!",
        &[],
        None,
        None,
        &checkpoint.request_id,
    )
    .unwrap();
    assert_eq!(plan(SESSION, &checkpoint, &other), None);
    // A DeepSeek or OpenCode session is never this kind's.
    assert_eq!(plan("dsh/example", &checkpoint, &stdin), None);
}

#[test]
fn only_the_exact_drained_receipt_settles_and_a_drained_unknown_is_unconfirmed() {
    let verified = verified();
    let plan = &verified.plan;
    match settled(&receipt(&verified, wire::Phase::Recorded, true, ""), plan) {
        Some(SendAnswer::Recorded(outcome)) => assert!(outcome.matches(plan)),
        other => panic!("{other:?}"),
    }
    assert_eq!(
        settled(
            &receipt(&verified, wire::Phase::Failed, true, wire::NOT_STARTED),
            plan
        ),
        Some(SendAnswer::Unsent(NOT_STARTED.into()))
    );
    assert_eq!(
        settled(
            &receipt(
                &verified,
                wire::Phase::Unknown,
                true,
                "deferred_send_receipt_missing"
            ),
            plan
        ),
        Some(SendAnswer::Unconfirmed(UNCONFIRMED.into()))
    );
    // Queued, Running and an undrained Unknown never settle.
    for (phase, code) in [
        (wire::Phase::Queued, ""),
        (wire::Phase::Running, ""),
        (wire::Phase::Unknown, "awaiting_resource_drain"),
    ] {
        assert_eq!(settled(&receipt(&verified, phase, false, code), plan), None);
    }
    // Another original's receipt never settles this one.
    let (checkpoint, stdin) = original("other");
    let other = intent(&scope(), SESSION, &checkpoint, &stdin)
        .unwrap()
        .verify()
        .unwrap();
    assert_eq!(
        settled(
            &receipt(&verified, wire::Phase::Recorded, true, ""),
            &other.plan
        ),
        None
    );
}

#[test]
fn without_a_live_service_a_send_stays_direct_and_a_check_knows_nothing() {
    let (checkpoint, stdin) = original("hello");
    assert_eq!(
        call(None, SESSION, &checkpoint, &stdin, &AtomicBool::new(false)),
        SendAnswer::Direct
    );
    assert_eq!(check(None, &verified().plan), Checked::Unavailable);
}

#[test]
fn a_refusal_is_visible_only_on_the_exact_drained_unknown_and_never_means_unsent() {
    let v = verified();
    let mut r = receipt(
        &v,
        wire::Phase::Unknown,
        true,
        "deferred_send_receipt_missing",
    );
    r.cli_exit = Some(wire::CliExit::new(
        1,
        "hgs: agent busy: real draft\nnot retained",
    ));
    assert_eq!(
        settled(&r, &v.plan),
        Some(SendAnswer::Unconfirmed(format!(
            "{UNCONFIRMED}\nhgs send (1): hgs: agent busy: real draft"
        )))
    );
    r.drained = false;
    assert_eq!(settled(&r, &v.plan), None);
    r.drained = true;
    let mut other = v.plan.clone();
    other.run_id = "another-run".into();
    assert_eq!(settled(&r, &other), None);
    r.phase = wire::Phase::Recorded;
    r.outcome = Some(wire::Outcome {
        request_id: v.plan.request_id.clone(),
        status: wire::SUBMITTED.into(),
        input_sha256: v.plan.input_sha256.clone(),
        claude_native_input: None,
    });
    assert_eq!(
        settled(&r, &v.plan),
        Some(SendAnswer::Recorded(r.outcome.unwrap()))
    );
}

#[test]
fn a_retained_preinput_refusal_shows_its_reason_without_submission_or_replay_authority() {
    let v = verified();
    let mut r = receipt(&v, wire::Phase::Unknown, true, wire::refusal::CODE);
    let reason = "terminal has a draft, dialog, or unrecognized prompt; open Terminal and return to an empty agent prompt";
    r.refusal = wire::Refusal::new(
        &v.plan.request_id,
        &v.plan.session,
        &v.plan.run_id,
        &v.plan.conversation_id,
        &v.plan.input_sha256,
        reason,
    );
    let detail = format!("{UNCONFIRMED}\n{reason}");
    assert_eq!(settled(&r, &v.plan), Some(SendAnswer::Unconfirmed(detail)));
    assert_eq!(r.result(&v.plan), None);
    assert!(!r.not_started(&v.plan));
    r.drained = false;
    assert_eq!(settled(&r, &v.plan), None);
    r.drained = true;
    let mut other = v.plan.clone();
    other.run_id = "other-run".into();
    assert_eq!(settled(&r, &other), None);
    r.refusal.as_mut().unwrap().conversation_id = "other-conversation".into();
    assert_eq!(settled(&r, &v.plan), None);
}

#[test]
fn reviewer_v1_wire_omits_the_local_clear_marker_and_reloads_it() {
    let (mut checkpoint, stdin) = original("fresh send");
    checkpoint.fresh_clear_id = Some("11111111-1111-4111-8111-111111111111".into());
    let offered = intent(&scope(), SESSION, &checkpoint, &stdin).unwrap();
    let mut unmarked = checkpoint.clone();
    unmarked.fresh_clear_id = None;
    assert_eq!(offered.checkpoint, serde_json::to_string(&unmarked).unwrap());
    let mut leaked = offered.clone();
    leaked.checkpoint = serde_json::to_string(&checkpoint).unwrap();
    let mut nonhex = offered.clone();
    nonhex.scope.configuration = "g".repeat(64);
    let outcomes = frozen_verify(&[
        serde_json::to_string(&offered).unwrap(),
        serde_json::to_string(&leaked).unwrap(),
        serde_json::to_string(&nonhex).unwrap(),
    ]);
    let accepted = outcomes[0].strip_prefix("ok:").unwrap();
    let identities = accepted.split(':').collect::<Vec<_>>();
    assert_eq!(&identities[..3], &[checkpoint.request_id.as_str(); 3]);
    assert!(!identities[3].is_empty());
    assert_eq!(outcomes[1], "err:invalid_deferred_send_checkpoint");
    assert_eq!(outcomes[2], "err:invalid_deferred_send_intent");

    let root = tempfile::tempdir().unwrap();
    let store = zerus_client_core::drafts::DraftStore::open(root.path().join("drafts"));
    store.save_durable("private", zerus_client_core::drafts::StoredDraft {
        checkpoint: Some(Box::new(checkpoint.clone())), ..Default::default()
    }, |_| {});
    store.flush();
    let reloaded = zerus_client_core::drafts::read_draft(&root.path().join("drafts"), "private");
    assert_eq!(reloaded.draft.checkpoint.as_deref(), Some(&checkpoint));
}

#[test]
fn previous_main_snapshot_matches_every_git_blob_and_uses_the_locked_base64() {
    const COMMIT: &str = "97faada3a4f0f1c81b234970c4909c29d5bc1c7c";
    const PATHS: &[&str] = &[
        "client/core/src", "client/core/Cargo.toml", "client/core/Cargo.lock", "client/core/tests/support/fake_hgs_launcher.rs",
        "crates/desktop-read-policy/src", "crates/desktop-read-policy/Cargo.toml",
        "crates/watch-protocol/src", "crates/watch-protocol/Cargo.toml",
        "crates/desktop-migration/src", "crates/desktop-migration/Cargo.toml",
        "crates/team-plan/src", "crates/team-plan/Cargo.toml",
        "crates/file-lock/src", "crates/file-lock/Cargo.toml",
    ];
    let manifest = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let snapshot = manifest.join("src/desktop_service/deferred_send/tests/previous-main-97faada3");
    let repository = std::process::Command::new("git").args(["rev-parse", "--show-toplevel"]).current_dir(&manifest).output().unwrap();
    let repository = String::from_utf8(repository.stdout).unwrap().trim().to_owned();
    let git = |args: &[&str]| {
        let output = std::process::Command::new("git").args(args).current_dir(&repository).output().unwrap();
        assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
        output.stdout
    };
    let available = std::process::Command::new("git")
        .args(["cat-file", "-e", &format!("{COMMIT}^{{commit}}")])
        .current_dir(&repository).output().unwrap();
    if !available.status.success() {
        // Depth-one CI checkouts need exactly the pinned commit and its tree.
        // A missing object or failed fetch is a failed provenance control.
        git(&["fetch", "--depth=1", "--no-tags", "origin", COMMIT]);
    }
    let mut list_args = vec!["ls-tree", "-r", "--name-only", COMMIT, "--"];
    list_args.extend(PATHS);
    let listed = git(&list_args);
    let expected = String::from_utf8(listed).unwrap().lines().map(str::to_owned).collect::<Vec<_>>();
    let mut vendored = Vec::new();
    vendored_files(&snapshot, &mut vendored);
    vendored.sort();
    let mut actual = vendored.iter().map(|path| {
        frozen_path(path.strip_prefix(&snapshot).unwrap()).components()
            .map(|part| part.as_os_str().to_str().unwrap()).collect::<Vec<_>>().join("/")
    }).collect::<Vec<_>>();
    actual.sort();
    assert_eq!(actual, expected);
    for original in &actual {
        let vendored = if original == "client/core/src/text.rs" { "client/core/src/text.rs.vendored" } else { original };
        let bytes = std::fs::read(snapshot.join(vendored)).unwrap();
        let blob = git(&["cat-file", "blob", &format!("{COMMIT}:{original}")]);
        assert_eq!(Sha256::digest(&bytes), Sha256::digest(&blob), "{original}");
    }
    let lock = std::fs::read_to_string(manifest.join("Cargo.lock")).unwrap();
    assert!(lock.contains("name = \"base64\"\nversion = \"0.22.1\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\nchecksum = \"72b3254f16251a8381aa12e40e3c4d2f0199f8c6508fbecb9d91f575e0fbb8c6\""));
}
