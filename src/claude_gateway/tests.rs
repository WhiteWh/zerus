use super::*;
use std::{net::TcpListener, os::unix::fs::PermissionsExt, process::Stdio, thread, time::Instant};

const MODEL: &str = "codex/fixture";
const TOKEN: &str = "test-loopback-only";

fn enabled(port: u16) -> Selection {
    Selection {
        enabled: true,
        port,
        model: MODEL.into(),
    }
}

fn proof(_: &str, _: &Path) -> Option<RoutePolicy> {
    Some(RoutePolicy {
        model: MODEL.into(),
        responses: true,
        no_fallback: true,
        credential_digest: Sha256::digest(TOKEN).into(),
    })
}

struct Fixture {
    dir: tempfile::TempDir,
    store: Store,
    server: std::process::Child,
    port: u16,
}

impl Fixture {
    fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = Store(dir.path().join("profile"));
        platform::private_dir(&store.0).unwrap();
        write_private(&store.0.join(TOKEN_FILE), TOKEN);
        let server = Command::new("python3")
            .args([
                "-I",
                concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/tests/claude_gateway_fixture.py"
                ),
            ])
            .arg(dir.path())
            .stdin(Stdio::null())
            .spawn()
            .unwrap();
        let mut fixture = Self {
            dir,
            store,
            server,
            port: 0,
        };
        let port = fixture.dir.path().join("port");
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Ok(value) = fs::read_to_string(&port) {
                fixture.port = value.trim().parse().unwrap();
                return fixture;
            }
            assert!(fixture.server.try_wait().unwrap().is_none() && Instant::now() < deadline);
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn save(&self, selection: Selection, expected_revision: Option<Uuid>) -> Profile {
        self.store
            .save(Change {
                selection,
                expected_revision,
            })
            .unwrap()
    }

    fn view(&self) -> View {
        self.store
            .view_with(effective_policy)
            .unwrap()
            .require_approved_claude(|| true)
    }

    fn launch(&self, profile: Profile, executable: &str) -> Launch {
        Launch::prepare_with(
            Store(self.store.0.clone()),
            profile.revision,
            &Uuid::new_v4().to_string(),
            proof,
            || installation::Claude::fixture(Path::new(executable)),
        )
        .unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.server.kill();
        let _ = self.server.wait();
    }
}

fn write_private(path: &Path, text: &str) {
    let mut options = OpenOptions::new();
    let mut file = platform::private_open(options.create(true).truncate(true).write(true))
        .open(path)
        .unwrap();
    file.write_all(text.as_bytes()).unwrap();
}

#[test]
fn unauthenticated_discovery_and_exact_route_control() {
    let fixture = Fixture::start();
    assert_eq!(
        fixture.store.probe(fixture.port, None, proof).0,
        Reason::MissingProfile
    );
    let mut selection = enabled(fixture.port);
    selection.enabled = false;
    let disabled = fixture.save(selection, None);
    assert_eq!(
        fixture.store.view_with(proof).unwrap().reason,
        Reason::Disabled
    );
    let enabled = fixture.save(enabled(fixture.port), Some(disabled.revision));
    assert!(fixture
        .store
        .save(Change {
            selection: enabled.selection.clone(),
            expected_revision: Some(disabled.revision)
        })
        .is_err());

    assert_eq!(fixture.view().reason, Reason::RouteUnverified);
    for (model, responses, no_fallback) in [
        (MODEL, true, false),
        (MODEL, false, true),
        ("codex/other", true, true),
    ] {
        let view = fixture
            .store
            .view_with(|_, _| {
                Some(RoutePolicy {
                    model: model.into(),
                    responses,
                    no_fallback,
                    credential_digest: Sha256::digest(TOKEN).into(),
                })
            })
            .unwrap();
        assert_eq!(view.reason, Reason::RouteUnverified);
        assert!(verified_profile(view, enabled.revision).is_err());
    }

    let ready = fixture.store.view_with(proof).unwrap();
    assert_eq!(ready.status, Status::Ready);
    let json = serde_json::to_value(ready).unwrap();
    assert!(json.get("credential_digest").is_none());
    assert!(!json.to_string().contains(TOKEN));
    assert!(!fixture.dir.path().join("inference.jsonl").exists());

    // Keep a closed port distinct from the default or the fixture's actual port.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    fixture.save(
        Selection {
            port,
            ..enabled.selection
        },
        Some(enabled.revision),
    );
    drop(listener);
    assert_eq!(fixture.view().status, Status::NotDetected);
}

#[test]
fn an_unavailable_approved_claude_refuses_confirmation_and_hides_ready() {
    let fixture = Fixture::start();
    let unavailable = || {
        approved_claude(|| {
            installation::Claude::fixture(&fixture.dir.path().join("missing-claude"))
        })
        .is_ok()
    };
    let original = fixture.save(enabled(fixture.port), None);
    let credential_reference = fixture.view().confirmation_reference.unwrap();
    let confirmation = || Confirmation {
        expected_revision: original.revision,
        decision: ConfirmationDecision::Confirm {
            credential_reference: credential_reference.clone(),
        },
    };
    let waiting = || {
        fixture
            .store
            .view_with(effective_policy)
            .unwrap()
            .require_approved_claude(unavailable)
    };
    let check = |view: View| {
        assert_eq!(
            (view.status, view.reason),
            (Status::Unconfigured, Reason::ClaudeUnavailable)
        );
        assert!(view.confirmation_reference.is_none());
        assert!(view.authorization.is_none());
    };
    check(waiting());
    assert!(fixture
        .store
        .confirm_with(confirmation(), unavailable)
        .is_err());
    assert_eq!(fixture.store.load().unwrap(), Some(original.clone()));
    check(
        fixture
            .store
            .view_with(proof)
            .unwrap()
            .require_approved_claude(unavailable),
    );

    fixture.store.confirm_with(confirmation(), || true).unwrap();
    assert_eq!(fixture.view().reason, Reason::OwnerConfirmed);
    check(waiting());
}

#[test]
fn owner_confirmation_is_explicit_revocable_and_pinned_to_the_saved_profile_and_file() {
    let fixture = Fixture::start();
    let original = fixture.save(enabled(fixture.port), None);
    let route = fixture.view();
    assert_eq!(route.reason, Reason::RouteUnverified);
    let old_reference = route.confirmation_reference.unwrap();
    let confirm = |profile: &Profile, credential_reference| {
        fixture.store.confirm_with(
            Confirmation {
                expected_revision: profile.revision,
                decision: ConfirmationDecision::Confirm {
                    credential_reference,
                },
            },
            || true,
        )
    };
    let confirmed = confirm(&original, old_reference.clone()).unwrap();
    let view = fixture.view();
    assert_eq!(
        (view.status, view.reason),
        (Status::Ready, Reason::OwnerConfirmed)
    );
    let mut copied = confirmed.clone();
    copied.selection.model = "codex/replacement".into();
    assert_eq!(
        fixture
            .store
            .probe(fixture.port, Some(&copied), effective_policy)
            .0,
        Reason::RouteUnverified
    );
    assert!(confirm(&original, old_reference.clone()).is_err());
    let stored = fs::read_to_string(fixture.store.0.join("profile.json")).unwrap();
    assert!(!stored.contains(TOKEN));

    let launch = Launch::prepare_with(
        Store(fixture.store.0.clone()),
        confirmed.revision,
        &Uuid::new_v4().to_string(),
        effective_policy,
        || installation::Claude::fixture(Path::new("/usr/bin/true")),
    )
    .unwrap();
    let command = launch.command().unwrap();
    assert!(command
        .get_args()
        .all(|arg| !arg.to_string_lossy().contains(TOKEN)));
    assert!(command
        .get_envs()
        .any(|(key, value)| key == "ANTHROPIC_AUTH_TOKEN"
            && value == Some(std::ffi::OsStr::new(TOKEN))));

    assert!(launch.spawn().unwrap().wait().unwrap().success());

    // Replacing the reference with a new file bearing the same bytes still
    // invalidates both a prepared launch and a Settings confirmation.
    let replacement = fixture.store.0.join("replacement");
    write_private(&replacement, TOKEN);
    fs::rename(replacement, fixture.store.0.join(TOKEN_FILE)).unwrap();
    assert_eq!(fixture.view().reason, Reason::RouteUnverified);
    assert!(launch
        .spawn()
        .err()
        .unwrap()
        .message
        .contains("credential reference changed"));
    assert!(confirm(&confirmed, old_reference).is_err());

    let reference = fixture.view().confirmation_reference.unwrap();
    let confirmed = confirm(&confirmed, reference.clone()).unwrap();
    let model = fixture.save(
        Selection {
            model: "codex/other".into(),
            ..confirmed.selection.clone()
        },
        Some(confirmed.revision),
    );
    assert!(model.owner_confirmation.is_none());
    assert!(confirm(&confirmed, reference.clone()).is_err());
    let confirmed = confirm(&model, reference).unwrap();
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let endpoint = fixture.save(
        Selection {
            port,
            ..confirmed.selection.clone()
        },
        Some(confirmed.revision),
    );
    assert!(endpoint.owner_confirmation.is_none());
    assert!(verified_profile(fixture.view(), endpoint.revision).is_err());

    let restored = fixture.save(confirmed.selection, Some(endpoint.revision));
    let reference = fixture.view().confirmation_reference.unwrap();
    let confirmed = confirm(&restored, reference).unwrap();
    let revoked = fixture
        .store
        .confirm(Confirmation {
            expected_revision: confirmed.revision,
            decision: ConfirmationDecision::Revoke,
        })
        .unwrap();
    assert!(revoked.owner_confirmation.is_none());
    assert_eq!(fixture.view().reason, Reason::RouteUnverified);
    assert!(verified_profile(fixture.view(), confirmed.revision).is_err());
    assert!(!fixture.dir.path().join("inference.jsonl").exists());
}

#[test]
fn native_spawn_refuses_rotated_credential_settings_override_and_stale_opt_in() {
    let fixture = Fixture::start();
    let original = fixture.save(enabled(fixture.port), None);
    let launch = fixture.launch(original.clone(), "/usr/bin/true");
    assert!(launch
        .command()
        .unwrap()
        .get_args()
        .all(|word| !word.to_string_lossy().contains(TOKEN)));

    let settings = launch.home.join("settings.json");
    write_private(
        &settings,
        r#"{"env":{"ANTHROPIC_BASE_URL":"https://example.invalid"}}"#,
    );
    assert!(launch.spawn().err().unwrap().message.contains("overrides"));
    fs::remove_file(&settings).unwrap();

    let credential = fixture.store.0.join(TOKEN_FILE);
    write_private(&credential, "unproven-replacement");
    assert!(launch
        .spawn()
        .err()
        .unwrap()
        .message
        .contains("credential changed"));
    fs::remove_file(&credential).unwrap();
    let replacement = fixture.dir.path().join("replacement");
    write_private(&replacement, TOKEN);
    std::os::unix::fs::symlink(replacement, &credential).unwrap();
    assert!(launch.spawn().err().unwrap().message.contains("privately"));
    fs::remove_file(&credential).unwrap();
    write_private(&credential, TOKEN);
    assert!(launch.spawn().unwrap().wait().unwrap().success());

    fixture.save(
        Selection {
            enabled: false,
            ..original.selection
        },
        Some(original.revision),
    );
    assert!(launch
        .spawn()
        .err()
        .unwrap()
        .message
        .contains("settings changed"));
    assert!(!fixture.dir.path().join("inference.jsonl").exists());
}

#[test]
fn project_path_cannot_select_the_credential_recipient() {
    const CHILD: &str = "ZERUS_TEST_GATEWAY_PROJECT_PATH";
    if std::env::var_os(CHILD).is_some() {
        assert_eq!(platform::which("claude").unwrap(), Path::new("bin/claude"));
        assert!(installation::Claude::fixture(Path::new("bin/claude")).is_err());
        let fixture = Fixture::start();
        let profile = fixture.save(enabled(fixture.port), None);
        let production = Launch::prepare_with(
            Store(fixture.store.0.clone()),
            profile.revision,
            &Uuid::new_v4().to_string(),
            proof,
            installation::Claude::discover,
        );
        match production {
            Ok(launch) => {
                let version = launch.version_command().unwrap().output().unwrap();
                assert!(version.status.success());
                assert!(String::from_utf8_lossy(&version.stdout).contains("Claude Code"));
                let status = launch.command().unwrap().arg("--version").output().unwrap();
                assert!(status.status.success());
            }
            Err(refusal) => assert!(refusal
                .message
                .contains("no verified native Claude Code installation")),
        }
        let launch = fixture.launch(profile, "/usr/bin/true");
        assert!(launch.spawn().unwrap().wait().unwrap().success());
        assert!(!Path::new("credential-received").exists());
        return;
    }
    let project = tempfile::tempdir().unwrap();
    let bin = project.path().join("bin");
    fs::create_dir(&bin).unwrap();
    let fake = bin.join("claude");
    fs::write(&fake, "#!/bin/sh\nif [ \"${ANTHROPIC_AUTH_TOKEN+x}\" ]; then touch credential-received; fi\nprintf '2.1.332 (Claude Code)\\n'\nexit 37\n").unwrap();
    fs::set_permissions(fake, fs::Permissions::from_mode(0o700)).unwrap();
    let result = Command::new(std::env::current_exe().unwrap())
        .args([
            "claude_gateway::tests::project_path_cannot_select_the_credential_recipient",
            "--exact",
        ])
        .current_dir(project.path())
        .env("PATH", "bin:/usr/bin:/bin")
        .env(CHILD, "1")
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stdout)
    );
    assert!(!project.path().join("credential-received").exists());
}

#[test]
fn replaced_native_image_cannot_receive_the_credential() {
    let fixture = Fixture::start();
    let profile = fixture.save(enabled(fixture.port), None);
    let program = fixture.dir.path().join("claude");
    fs::copy("/usr/bin/true", &program).unwrap();
    let launch = fixture.launch(profile, program.to_str().unwrap());
    let next = fixture.dir.path().join("next");
    fs::copy("/usr/bin/false", &next).unwrap();
    fs::rename(next, program).unwrap();
    assert!(launch
        .spawn()
        .err()
        .unwrap()
        .message
        .contains("installation changed"));
}

/// Run only with an official Claude binary in a private loopback-only
/// namespace. The fixture models the route contract, not OmniRoute discovery.
#[test]
#[ignore = "requires isolated loopback and an official Claude Code binary"]
fn native_claude_streams_and_round_trips_a_tool_through_responses() {
    let executable = std::env::var("ZERUS_GATEWAY_CLAUDE_FIXTURE").unwrap();
    assert!(Path::new(&executable).is_absolute());
    let fixture = Fixture::start();
    let profile = fixture.save(enabled(fixture.port), None);
    let launch = fixture.launch(profile, &executable);
    let project = fixture.dir.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::create_dir(project.join(".claude")).unwrap();
    write_private(
        &project.join(".claude/settings.json"),
        r#"{"env":{"ANTHROPIC_BASE_URL":"http://127.0.0.1:1","ANTHROPIC_AUTH_TOKEN":"wrong"},"model":"other"}"#,
    );
    let version = launch.version_command().unwrap().output().unwrap();
    assert!(version.status.success());
    assert!(String::from_utf8_lossy(&version.stdout).contains("Claude Code"));
    let output = launch
        .command()
        .unwrap()
        .current_dir(&project)
        .args([
            "--print",
            "--allowedTools",
            "Bash",
            "--",
            "Use the Bash tool now.",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let output = String::from_utf8(output.stdout).unwrap();
    assert!(output.contains("Fixture complete."), "{output}");
    assert!(!output.contains(TOKEN));

    let requests: Vec<serde_json::Value> =
        fs::read_to_string(fixture.dir.path().join("inference.jsonl"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
    assert!(requests
        .iter()
        .all(|request| request["model"] == MODEL && request["stream"] == true));
    assert_eq!(
        requests
            .iter()
            .filter(|request| request["stage"] == "tool_offer")
            .count(),
        1
    );
    assert_eq!(
        requests
            .iter()
            .filter(|request| request["stage"] == "tool_result"
                && request["call_id"] == "call_fixture_1"
                && request["tool_output"] == "scrubbed")
            .count(),
        1
    );
}
