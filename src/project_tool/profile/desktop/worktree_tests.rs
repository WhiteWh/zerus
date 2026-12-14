use super::*;
use crate::{peer_channel, project_tool::files::tests::Fixture};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};

/// Listing worktrees runs git for each checkout. A parallel test run on a
/// loaded Windows computer took longer than the desktop's 3 s, which left
/// the fixture's checkout out and failed the tests that select it.
const CHOICES_DEADLINE: Duration = Duration::from_secs(30);

#[path = "workspace_tests.rs"]
mod runtime;

#[path = "team_workspace_tests.rs"]
mod team_runtime;

// Readiness scans every process with the registered basename before launch.
// Keep the application distinct from concurrent Python jobs and probes. Both
// worktrees in one fixture still share the image and must match by binding.
fn application_python(fixture: &Fixture, python: &Path) -> PathBuf {
    let directory = fixture.root.parent().unwrap().join("fixture-runtime");
    fs::create_dir(&directory).unwrap();
    let image = directory.join(format!("fixture-app-{}.exe", Uuid::new_v4()));
    // The executable lives outside the checkout. Stage its DLLs here so the
    // configured application's PATH need not contain the Python installation.
    let staged = Command::new(python)
        .args(["-I", "-B", "-c", include_str!("stage_application_fixture.py")])
        .arg(&image)
        .output()
        .unwrap();
    assert!(staged.status.success(), "{}", String::from_utf8_lossy(&staged.stderr));
    image
}

struct StopTeamApplication<'a>(&'a Path);

impl Drop for StopTeamApplication<'_> {
    fn drop(&mut self) {
        let ready = self.0.join("activity-ready.json");
        let pid = fs::read(&ready)
            .ok()
            .and_then(|data| serde_json::from_slice::<Value>(&data).ok())
            .and_then(|data| u32::try_from(data["pid"].as_u64()?).ok());
        let _ = fs::write(self.0.join("exit-fixture"), "");
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && pid.is_some_and(platform::process_alive) {
            std::thread::sleep(Duration::from_millis(25));
        }
    }
}

fn git(root: &Path, args: &[&str]) -> String {
    let mut command = platform::git_command();
    command.arg("-C").arg(root).args(args);
    for name in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
        "GIT_CONFIG_COUNT",
    ] {
        command.env_remove(name);
    }
    let result = command.output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    String::from_utf8(result.stdout).unwrap().trim_end().into()
}

fn repository(root: &Path, text: &str) -> String {
    git(root, &["init", "--quiet", "-b", "main"]);
    fs::write(root.join("specimen.txt"), text).unwrap();
    git(root, &["add", "--", "specimen.txt"]);
    git(
        root,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--quiet",
            "--no-verify",
            "-m",
            "Fixture",
        ],
    );
    git(root, &["rev-parse", "HEAD"])
}

fn linked(anchor: &Path, path: &Path, branch: &str) -> PathBuf {
    git(
        anchor,
        &[
            "worktree",
            "add",
            "--quiet",
            "-b",
            branch,
            "--",
            path.to_str().unwrap(),
            "HEAD",
        ],
    );
    platform::canonical(path).unwrap()
}

#[test]
fn project_tool_worktree_grants_isolate_two_exact_runs_on_one_connection() {
    exercise_worktree_grants(None, false);
}

#[test]
fn project_tool_resolves_workspace_tools_and_application_instances() {
    exercise_worktree_grants(None, true);
}

#[test]
#[ignore = "requires the verified archived R6 Windows CLI"]
fn project_tool_worktree_grants_keep_defaults_available_through_r6_rollback() {
    let image = std::env::var_os("HGS_WORKTREE_R6_ARCHIVE")
        .map(PathBuf::from)
        .expect("set HGS_WORKTREE_R6_ARCHIVE to the verified R6 CLI");
    assert!(image.is_file());
    exercise_worktree_grants(Some(&image), false);
}

fn exercise_worktree_grants(archive: Option<&Path>, resolve_runtime: bool) {
    let fixture = Fixture::new();
    let directory = tempfile::tempdir().unwrap();
    let head = repository(&fixture.root, "Original checkout");
    let alpha = linked(
        &fixture.root,
        &directory.path().join("alpha"),
        "fixture-alpha",
    );
    let beta = linked(
        &fixture.root,
        &directory.path().join("beta"),
        "fixture-beta",
    );
    fs::write(alpha.join("specimen.txt"), "Alpha checkout").unwrap();
    fs::write(beta.join("specimen.txt"), "Beta checkout").unwrap();
    let owner_marker = state::project_worktrees::fixture_owner(
        &fixture.config.state,
        &beta,
        "fixture-beta",
        &head,
    );
    let foreign = directory.path().join("foreign");
    fs::create_dir(&foreign).unwrap();
    let foreign = platform::canonical(&foreign).unwrap();
    repository(&foreign, "Unrelated checkout");
    let foreign_link = linked(
        &foreign,
        &directory.path().join("foreign-linked"),
        "fixture-foreign",
    );
    let foreign_choice =
        state::project_worktrees::choices(&foreign, Instant::now() + CHOICES_DEADLINE)
            .into_iter()
            .find(|choice| choice.checkout == foreign_link)
            .unwrap();

    let project = &fixture.signer.project.id;
    let executor = fixture.signer.peer_machine_id;
    let receiver = fixture.session.machine_id;
    let mut peer = fixture.config.clone();
    peer.dir = directory.path().join("agent-config");
    peer.state = directory.path().join("agent-state");
    peer.selves = vec!["agent".into()];
    peer.peers.clear();
    platform::owner_only_dir(&peer.dir).unwrap();
    swarm::fixture_project(&peer, &receiver.to_string(), project);
    swarm::fixture_tool_desktop(
        &fixture.config,
        project,
        &executor.to_string(),
        &receiver.to_string(),
        &fixture.root,
    );
    pairing::write_private(
        &peer,
        CONFIG_FILE,
        &json!({
            "schema": SCHEMA,
            "outbound": [{
                "managed":true, "key":fixture.signer.key, "peer_alias":"",
                "peer_machine_id":executor, "project":fixture.signer.wire_project(),
            }]
        }),
    )
    .unwrap();

    let runs = [
        (
            fixture.session.name.as_str(),
            fixture.session.run_id.as_str(),
        ),
        ("qwen/fixture/alpha", "alpha-run"),
        ("qwen/fixture/beta", "beta-run"),
        ("qwen/fixture/missing", "missing-run"),
    ];
    let ids = runs.map(|_| Uuid::new_v4().to_string());
    state::with_test_state_root(&peer.state, || {
        for ((name, run), id) in runs.iter().zip(&ids) {
            state::session_graph::fixture_project_tool_run(name, id, run);
            swarm::fixture_project_binding(&peer, name, id, project);
        }
    });
    let binding = json!({"project_id":project,"folder_id":"desktop-folder","machine_id":executor});
    let native = |operation| {
        owner_reply(
            &fixture.config,
            &serde_json::to_vec(&json!({"binding":binding,"action":operation})).unwrap(),
            || true,
        )
        .map_err(|(diagnostic, why)| {
            if resolve_runtime {
                eprintln!("workspace owner reply: {diagnostic}");
            }
            why
        })
    };
    let view = native(json!({"operation":"show"})).unwrap();
    let revision = &view["revision"];
    let profile_path = fixture.config.dir.join(filename(project, "json"));
    let before: Value = serde_json::from_slice(&fs::read(&profile_path).unwrap()).unwrap();
    let pairing_bytes = fs::read(fixture.config.dir.join(CONFIG_FILE)).unwrap();
    let default_grant = json!({"machine_id":receiver,"name":runs[0].0,"run_id":runs[0].1});
    assert_eq!(before["grants"], json!([default_grant]));
    let worktrees = native(json!({"operation":"worktrees","revision":revision})).unwrap();
    let choice = |path: &Path| {
        worktrees["worktrees"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["checkout"] == json!(path))
            .unwrap()["id"]
            .as_str()
            .unwrap()
    };
    assert_eq!(worktrees["worktrees"].as_array().unwrap().len(), 2);
    let session = |index| {
        let (name, run_id) = runs[index];
        json!({"peer":{"alias":"agent","machine_id":receiver},"name":name,"run_id":run_id,"session_id":ids[index]})
    };
    let remote = peer.clone();
    let broker = peer_channel::desktop_fixture_peer(&fixture.config, "agent", 7, move |frame| {
        assert_eq!(frame["args"][1], receiver.to_string());
        let body = STANDARD.decode(frame["stdin"].as_str().unwrap()).unwrap();
        let result = state::with_test_state_root(&remote.state, || {
            pairing::answer(&remote, request(&body).unwrap())
                .unwrap_or_else(|why| json!({"machine_id":receiver,"refusal":why}))
        });
        json!({"code":0,"stdout":STANDARD.encode(result.to_string()),"stderr":""})
    });
    let review = |index, selected: &str| {
        native(json!({
            "operation":"review_grant", "revision":revision,"session":session(index),"worktree":selected,
        }))
    };
    let grant = |index, selected: &str, reviewed: &Value| {
        native(json!({
            "operation":"grant","revision":revision,"session":session(index),"worktree":selected,
            "worktree_review":reviewed["worktree_review"],
        }))
    };
    assert_eq!(
        review(1, foreign_choice.id.as_str()),
        Err(Refusal::WorktreeUnverified)
    );
    assert_eq!(
        review(1, beta.to_str().unwrap()),
        Err(Refusal::WorktreeUnverified)
    );
    let first = review(1, choice(&alpha)).unwrap();
    assert_eq!(first["worktree"], json!({"checkout":alpha,"owned":false}));
    let second = review(2, choice(&beta)).unwrap();
    assert_eq!(second["worktree"], json!({"checkout":beta,"owned":true}));
    assert_eq!(
        grant(1, choice(&alpha), &second),
        Err(Refusal::WorktreeUnverified)
    );
    grant(1, choice(&alpha), &first).unwrap();
    let stored = grant(2, choice(&beta), &second).unwrap();
    assert_eq!(stored["grants"].as_array().unwrap().len(), 3);
    assert_eq!(stored["grants"][0], default_grant);
    broker.join().unwrap();
    let after: Value = serde_json::from_slice(&fs::read(&profile_path).unwrap()).unwrap();
    assert_eq!(before["profile"], after["profile"]);
    assert_eq!(after["grants"], json!([default_grant]));
    assert_eq!(
        fs::read(fixture.config.dir.join(CONFIG_FILE)).unwrap(),
        pairing_bytes
    );
    let alpha_access = Access {
        machine_id: receiver,
        name: runs[1].0.into(),
        run_id: runs[1].1.into(),
    };
    let beta_access = Access {
        machine_id: receiver,
        name: runs[2].0.into(),
        run_id: runs[2].1.into(),
    };
    interrupted_reassignment(
        &fixture.config,
        project,
        &alpha_access,
        &beta_access,
        &default_grant,
    );

    let program = directory.path().join("session-fixture.cmd");
    fs::write(&program, b"@echo off\r\necho session fixture\r\n").unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut link = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    link.set_read_timeout(Some(Duration::from_secs(15)))
        .unwrap();
    let agent = peer.clone();
    let receiver_worker = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        peer_channel::serve_fixture(program, agent, stream.try_clone().unwrap(), stream)
    });
    let greeting = peer_channel::read_frame(&mut link).unwrap().unwrap();
    let (lane, offer) =
        channel::offer(&fixture.config, "agent", &greeting["project_tools"]).unwrap();
    peer_channel::write_frame(&mut link, &offer).unwrap();
    peer_channel::write_frame(&mut link, &json!({"id":1,"args":["ls","--json"]})).unwrap();
    assert_eq!(
        peer_channel::read_frame(&mut link).unwrap().unwrap()["id"],
        1
    );

    let mut call = |index: usize, method: &str, parameters: Value| {
        let call = make_call(&fixture, runs[index], method, parameters);
        std::thread::scope(|scope| {
            let client = scope.spawn(|| connect_run(&peer, &fixture, &call, &ids[index]));
            let frame = peer_channel::read_frame(&mut link).unwrap().unwrap();
            assert_eq!(frame["project_tools"], "request");
            assert_eq!(
                frame["body"]["call"]["project"],
                json!(fixture.signer.wire_project())
            );
            let reply = lane.answer(frame["body"].clone()).unwrap();
            peer_channel::write_frame(&mut link, &reply).unwrap();
            client.join().unwrap().unwrap().outcome
        })
    };
    let read = |path: &str| json!({"name":"file_read","arguments":{"root":"primary","path":path}});
    for (index, text) in ["Original checkout", "Alpha checkout", "Beta checkout"]
        .into_iter()
        .enumerate()
    {
        let Outcome::Ok { result } = call(index, "tools/call", read("specimen.txt")) else {
            panic!("read refused")
        };
        let result = result.to_string();
        assert!(result.contains(text), "{result}");
        assert!(!result.contains(&alpha.to_string_lossy().replace('\\', "\\\\")));
        assert!(!result.contains(&beta.to_string_lossy().replace('\\', "\\\\")));
    }
    let Outcome::Ok { result } = call(1, "tools/list", json!({})) else {
        panic!("discovery refused")
    };
    let tools = result["result"]["tools"].as_array().unwrap();
    assert!(tools.iter().any(|tool| tool["name"] == "file_read"));
    assert!(tools.iter().any(|tool| tool["name"] == "file_list"));
    if resolve_runtime {
        runtime::qualify(&fixture, directory.path(), &alpha, &beta, &native, &mut call);
    }
    assert!(
        matches!(call(3, "tools/call", read("specimen.txt")), Outcome::Refused {error} if error.code == Refusal::ToolNotGranted)
    );
    assert!(matches!(
        call(
            1,
            "tools/call",
            read(beta.join("specimen.txt").to_str().unwrap())
        ),
        Outcome::Refused { .. }
    ));
    assert!(matches!(
        call(1, "tools/call", read("../beta/specimen.txt")),
        Outcome::Refused { .. }
    ));
    assert!(matches!(call(1, "tools/call", json!({"name":"file_list","arguments":{"root":"primary","path":"."}})), Outcome::Ok { .. }));

    let marker = fs::read(&owner_marker).unwrap();
    fs::remove_file(&owner_marker).unwrap();
    assert!(
        matches!(call(2, "tools/call", read("specimen.txt")), Outcome::Refused {error} if error.code == Refusal::WorktreeUnverified)
    );
    fs::write(&owner_marker, marker).unwrap();
    let alpha_aside = directory.path().join("alpha-aside");
    fs::rename(&alpha, &alpha_aside).unwrap();
    assert!(
        matches!(call(1, "tools/call", read("specimen.txt")), Outcome::Refused {error} if error.code == Refusal::WorktreeUnverified)
    );
    fs::create_dir(&alpha).unwrap();
    fs::copy(alpha_aside.join(".git"), alpha.join(".git")).unwrap();
    fs::write(alpha.join("specimen.txt"), "Substituted checkout").unwrap();
    assert!(
        matches!(call(1, "tools/call", read("specimen.txt")), Outcome::Refused {error} if error.code == Refusal::WorktreeUnverified)
    );

    let lost_revoke =
        storage::fixture_interrupt_after_one_write(&fixture.config, project, |previous| {
            let mut stored = previous.unwrap();
            stored
                .scoped_grants
                .retain(|scope| scope.session != beta_access);
            Ok(stored)
        });
    assert!(matches!(lost_revoke, Err(why) if why.reason == Refusal::OutcomeUnknown));
    assert!(
        matches!(call(2, "tools/call", read("specimen.txt")), Outcome::Refused {error} if error.code == Refusal::ToolNotGranted)
    );
    let latest = native(json!({"operation":"show"})).unwrap();
    let revoked = native(json!({"operation":"revoke","revision":latest["revision"],
        "session":{"machine_id":receiver,"name":runs[2].0,"run_id":runs[2].1}}))
    .unwrap();
    assert_eq!(revoked["grants"].as_array().unwrap().len(), 2);
    assert!(
        matches!(call(2, "tools/call", read("specimen.txt")), Outcome::Refused {error} if error.code == Refusal::ToolNotGranted)
    );
    let Outcome::Ok { result } = call(0, "tools/call", read("specimen.txt")) else {
        panic!("default checkout refused")
    };
    assert!(result.to_string().contains("Original checkout"));
    drop(call);
    link.shutdown(Shutdown::Both).unwrap();
    receiver_worker.join().unwrap().unwrap();

    if let Some(archive) = archive {
        fs::rename(&alpha, directory.path().join("alpha-substitute")).unwrap();
        fs::rename(&alpha_aside, &alpha).unwrap();
        check_rollback(
            archive,
            directory.path(),
            &fixture,
            &peer,
            &runs[..2],
            &ids[..2],
            &default_grant,
        );
    }
}

fn interrupted_reassignment(
    config: &Config,
    project: &str,
    alpha: &Access,
    beta: &Access,
    default: &Value,
) {
    let stored = load(config, project).unwrap().unwrap();
    let verified = stored
        .scoped_grants
        .iter()
        .find(|scope| &scope.session == alpha)
        .unwrap()
        .worktree
        .clone();
    let assign = |current: Option<Stored>, scope: Option<Checkout>| {
        let mut stored = current.unwrap();
        apply_access(config, project, &mut stored, alpha.clone(), scope)?;
        Ok(stored)
    };
    let gap = || {
        let stored = load(config, project).unwrap().unwrap();
        assert_eq!(json!(stored.grants), json!([default]));
        assert!(stored.accesses().all(|(session, _)| session != alpha));
        assert!(stored
            .accesses()
            .any(|(session, scope)| session == beta && scope.is_some()));
    };
    let result = storage::fixture_interrupt_after_one_write(config, project, |current| {
        assign(current, None)
    });
    assert!(matches!(result, Err(why) if why.reason == Refusal::LocalUnavailable));
    gap();
    let defaulted = change_checked(config, project, |current| assign(current, None)).unwrap();
    assert!(defaulted.grants.contains(alpha));
    let result = storage::fixture_interrupt_after_one_write(config, project, |current| {
        assign(current, Some(verified.clone()))
    });
    assert!(matches!(result, Err(why) if why.reason == Refusal::LocalUnavailable));
    gap();
    let scoped =
        change_checked(config, project, |current| assign(current, Some(verified))).unwrap();
    assert!(scoped
        .accesses()
        .any(|(session, scope)| session == alpha && scope.is_some()));
}

fn make_call(fixture: &Fixture, run: (&str, &str), method: &str, arguments: Value) -> Call {
    let request = (method == "tools/call" && matches!(arguments["name"].as_str(), Some("job_start" | "app_start")))
        .then(|| arguments["arguments"]["request_id"].as_str().and_then(|id| Uuid::parse_str(id).ok()))
        .flatten()
        .unwrap_or_else(Uuid::new_v4);
    Call {
        schema: SCHEMA,
        request_id: request,
        project: fixture.signer.wire_project(),
        session: SessionRef {
            machine_id: fixture.session.machine_id,
            name: run.0.into(),
            run_id: run.1.into(),
            conversation_id: if method == "tools/call" {
                "example-conversation".into()
            } else {
                String::new()
            },
        },
        operation: crate::project_tool::Operation::Mcp,
        tool: method.into(),
        arguments,
        limits: Limits {
            timeout_ms: 5000,
            max_bytes: MAX_MCP_RESULT,
        },
    }
}

fn connect_run(peer: &Config, fixture: &Fixture, call: &Call, session_id: &str) -> Decision<Reply> {
    crate::host::pipe::with_denied_server_process_for_test(|| {
        transport::connect_with_proof(peer, call, &fixture.signer, || {
            let session = &call.session;
            state::with_test_state_root(&peer.state, || {
                state::session_graph::indexed_project_tool_record(
                    session_id,
                    &session.name,
                    &session.run_id,
                )
                .ok_or(Refusal::StaleSession)
                .map(|_| ())
            })?;
            match swarm::project_tool_membership(
                peer,
                &session.machine_id.to_string(),
                &session.name,
                session_id,
                true,
                &call.project.id,
            ) {
                Ok(Some(true)) => Ok(()),
                _ => Err(Refusal::WrongProject),
            }
        })
    })
}

struct ArchivedBroker(Child);

impl Drop for ArchivedBroker {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn check_rollback(
    archive: &Path,
    root: &Path,
    fixture: &Fixture,
    peer: &Config,
    runs: &[(&str, &str)],
    ids: &[String],
    default: &Value,
) {
    let config = &fixture.config;
    let project = &fixture.signer.project.id;
    let stored = load(config, project).unwrap().unwrap();
    let scoped = &stored.scoped_grants[0];
    assert_eq!(scoped.session.name, runs[1].0);
    assert!(scoped.worktree.verify(
        &config.state,
        &fixture.root,
        Instant::now() + Duration::from_secs(3)
    ));
    crate::windows_peer::record(config, "agent", true).unwrap();
    let agent_bin = root.join("agent-home").join(".local").join("bin");
    fs::create_dir_all(&agent_bin).unwrap();
    fs::copy(archive, agent_bin.join("hgs.exe")).unwrap();
    let python = platform::which("python").unwrap();
    let wrapper = root.join("ssh-fixture.cmd");
    let loopback = root.join("loopback.py");
    fs::write(&loopback, include_str!("refresh_ssh_fixture.py")).unwrap();
    fs::write(
        &wrapper,
        format!(
            "@echo off\r\n\"{}\" -I -B \"{}\" %*\r\n",
            python.display(),
            loopback.display()
        ),
    )
    .unwrap();
    let command = || {
        let mut process = Command::new(archive);
        process
            .current_dir(root)
            .env("HOME", root)
            .env("USERPROFILE", root)
            .env("HGS_CONFIG_DIR", &config.dir)
            .env("HGS_STATE_DIR", &config.state)
            .env("HGS_SELF", "executor")
            .env("HGS_PEERS", "agent")
            .env("HGS_SSH", &wrapper)
            .env("HGS_REFRESH_SMOKE_ROOT", root)
            .env_remove("HGS_PEER_CHANNEL")
            .env_remove("HGS_SESSION")
            .env_remove("HGS_SESSION_ID")
            .env_remove("HGS_RUN_ID")
            .env_remove("HGS_AGENT");
        process
    };
    let mut reader = command()
        .args(["project-tool", "profile", "show", "--json"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut input = reader.stdin.take().unwrap();
        writeln!(input, "{}", json!({"project_id":project})).unwrap();
    }
    let output = reader.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let shown: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(shown["grants"], json!([default]));

    let broker = ArchivedBroker(
        command()
            .args(["__peer", "broker", "agent"])
            .stdin(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let name = peer_channel::fixture_pipe_name(config, "agent");
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut pipe = loop {
        assert!(
            Instant::now() < deadline,
            "Archived R6 broker did not claim its fixture pipe"
        );
        if let Ok(pipe) =
            crate::host::pipe::connect(&name, Instant::now() + Duration::from_millis(200))
        {
            break pipe;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(pipe.server_pid().unwrap(), broker.0.id());
    let mut stream = peer_channel::DeadlineStream {
        stream: &mut pipe,
        deadline,
    };
    peer_channel::write_frame(&mut stream, &json!({"channel":"capabilities"})).unwrap();
    assert_eq!(
        peer_channel::read_frame(&mut stream).unwrap().unwrap()["hello"],
        1
    );
    drop(pipe);
    let read = || json!({"name":"file_read","arguments":{"root":"primary","path":"specimen.txt"}});
    let existing = make_call(fixture, runs[0], "tools/call", read());
    let Outcome::Ok { result } = connect_run(peer, fixture, &existing, &ids[0])
        .unwrap()
        .outcome
    else {
        panic!("R6 refused its default grant")
    };
    assert!(result.to_string().contains("Original checkout"));
    let scoped = make_call(fixture, runs[1], "tools/call", read());
    assert!(
        matches!(connect_run(peer, fixture, &scoped, &ids[1]).unwrap().outcome,
        Outcome::Refused {error} if error.code == Refusal::ToolNotGranted)
    );
    assert_eq!(
        fs::read_to_string(root.join("connections"))
            .unwrap()
            .lines()
            .count(),
        1
    );
    println!("archived R6 read its flat grant and original file, and refused the other run's worktree grant");
}
