use super::*;
use crate::{peer_channel, project_tool::files::tests::Fixture};
use std::io::{BufRead, BufReader};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};

fn receiver(fixture: &Fixture, root: &Path, session_id: &str) -> Config {
    let mut config = fixture.config.clone();
    config.dir = root.join("agent-config");
    config.state = root.join("agent-state");
    config.peers.clear();
    config.selves = vec!["agent".into()];
    platform::owner_only_dir(&config.dir).unwrap();
    let project = &fixture.signer.project.id;
    swarm::fixture_project(&config, &fixture.session.machine_id.to_string(), project);
    swarm::fixture_project_binding(&config, &fixture.session.name, session_id, project);
    config
}

fn save_receiver_pair(fixture: &Fixture, config: &Config) {
    let signer = &fixture.signer;
    let data = json!({"schema":SCHEMA,"outbound":[{
        "peer_alias":"","peer_machine_id":signer.peer_machine_id,"project":signer.wire_project(),
        "key":signer.key,"managed":true,
    }]});
    write_pair_fixture(config, &serde_json::to_vec(&data).unwrap());
}

fn write_pair_fixture(config: &Config, data: &[u8]) {
    let mut file = platform::private_open(fs::OpenOptions::new().create_new(true).write(true))
        .open(config.dir.join(CONFIG_FILE))
        .unwrap();
    file.write_all(data).unwrap();
}

fn discovery(fixture: &Fixture) -> Call {
    let mut session = fixture.session.clone();
    session.conversation_id.clear();
    Call {
        schema: SCHEMA,
        request_id: Uuid::new_v4(),
        project: fixture.signer.wire_project(),
        session,
        operation: crate::project_tool::Operation::Mcp,
        tool: "tools/list".into(),
        arguments: json!({}),
        limits: Limits {
            timeout_ms: 10000,
            max_bytes: MAX_MCP_RESULT,
        },
    }
}

#[test]
fn project_tool_refresh_admits_changed_pairing_on_an_open_windows_connection() {
    let fixture = Fixture::new();
    let temp = tempfile::tempdir().unwrap();
    let session_id = Uuid::new_v4().to_string();
    let agent = receiver(&fixture, temp.path(), &session_id);
    let exe = temp.path().join("session.cmd");
    fs::write(
        &exe,
        b"@echo off\r\nif \"%~1\"==\"ls\" echo active fixture session\r\n",
    )
    .unwrap();
    let prior = fs::read(fixture.config.dir.join(CONFIG_FILE)).unwrap();
    fs::remove_file(fixture.config.dir.join(CONFIG_FILE)).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut link = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    link.set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let remote = agent.clone();
    let worker = std::thread::spawn(move || {
        let (link, _) = listener.accept().unwrap();
        peer_channel::serve_fixture(exe, remote, link.try_clone().unwrap(), link)
    });
    let greeting = peer_channel::read_frame(&mut link).unwrap().unwrap();
    assert_eq!(greeting["project_tools_refresh"], 1);
    let hello: channel::Hello = serde_json::from_value(greeting["project_tools"].clone()).unwrap();
    let lane = channel::Executor::new(&fixture.config, "agent", &hello).unwrap();
    let mut last = lane.initial_offer(&hello);
    assert!(last.is_none());
    peer_channel::write_frame(&mut link, &json!({"id":1,"args":["ls","--json"]})).unwrap();
    let before = peer_channel::read_frame(&mut link).unwrap().unwrap();
    assert_eq!(before["id"], 1);
    assert_eq!(before["code"], 0);
    assert!(peer_channel::open_project_tools(
        &agent,
        fixture.signer.peer_machine_id,
        Instant::now() + Duration::from_millis(150)
    )
    .is_err());

    save_receiver_pair(&fixture, &agent);
    write_pair_fixture(&fixture.config, &prior);
    let stale_pipe = peer_channel::fixture_hold_reverse(&agent, fixture.signer.peer_machine_id);
    let offer = peer_channel::fixture_offer_change(&lane, &hello, &mut last).unwrap();
    peer_channel::write_frame(&mut link, &offer).unwrap();
    assert!(peer_channel::fixture_offer_change(&lane, &hello, &mut last).is_none());
    peer_channel::write_frame(&mut link, &json!({"id":2,"args":["ls","--json"]})).unwrap();
    assert_eq!(
        peer_channel::read_frame(&mut link).unwrap().unwrap()["id"],
        2
    );
    drop(stale_pipe);

    let call = discovery(&fixture);
    let later = discovery(&fixture);
    std::thread::scope(|scope| {
        let client = scope.spawn(|| {
            crate::host::pipe::with_denied_server_process_for_test(|| {
                transport::connect_with_proof(&agent, &call, &fixture.signer, || Ok(()))
            })
        });
        let request = peer_channel::read_frame(&mut link).unwrap().unwrap();
        assert_eq!(
            request["body"]["call"]["request_id"],
            call.request_id.to_string()
        );
        let result = lane.answer(request["body"].clone()).unwrap();
        peer_channel::write_frame(&mut link, &result).unwrap();
        assert!(matches!(
            client.join().unwrap().unwrap().outcome,
            Outcome::Ok { .. }
        ));

        let submitted = scope.spawn(|| {
            crate::host::pipe::with_denied_server_process_for_test(|| {
                transport::connect_with_proof(&agent, &later, &fixture.signer, || Ok(()))
            })
        });
        let request = peer_channel::read_frame(&mut link).unwrap().unwrap();
        assert_eq!(
            request["body"]["call"]["request_id"],
            later.request_id.to_string()
        );
        link.shutdown(Shutdown::Both).unwrap();
        assert!(matches!(
            submitted.join().unwrap(),
            Err(Refusal::OutcomeUnknown)
        ));
    });
    let _ = worker.join().unwrap();
}

struct Process(Child);

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct ReplacementBroker(platform::PinnedProcess);

impl Drop for ReplacementBroker {
    fn drop(&mut self) {
        let _ = self.0.kill();
    }
}

fn wait_for<T>(mut read: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if let Some(value) = read() {
            return value;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for a broker fixture observation"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

struct NativeMcp {
    child: Process,
    input: std::process::ChildStdin,
    replies: std::sync::mpsc::Receiver<String>,
    reader: std::thread::JoinHandle<()>,
}

impl NativeMcp {
    fn start(
        image: &Path,
        home: &Path,
        config: &Config,
        fixture: &Fixture,
        session_id: &str,
    ) -> Self {
        let mut child = Process(
            Command::new(image)
                .args(["project-tool", "mcp", &fixture.signer.project.id])
                .env("HGS_CONFIG_DIR", &config.dir)
                .env("HGS_STATE_DIR", &config.state)
                .env("HGS_SELF", "agent")
                .env("HGS_PEERS", "")
                .env("HOME", home)
                .env("USERPROFILE", home)
                .env("HGS_SESSION", &fixture.session.name)
                .env("HGS_SESSION_ID", session_id)
                .env("HGS_RUN_ID", &fixture.session.run_id)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        let input = child.0.stdin.take().unwrap();
        let output = child.0.stdout.take().unwrap();
        let (lines, replies) = std::sync::mpsc::sync_channel(8);
        let reader = std::thread::spawn(move || {
            for line in BufReader::new(output).lines() {
                if lines.send(line.unwrap()).is_err() {
                    break;
                }
            }
        });

        Self {
            child,
            input,
            replies,
            reader,
        }
    }

    fn request(&mut self, id: u64, method: &str, params: Value) -> Value {
        writeln!(
            self.input,
            "{}",
            json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
        )
        .unwrap();
        loop {
            let reply: Value =
                serde_json::from_str(&self.replies.recv_timeout(Duration::from_secs(15)).unwrap())
                    .unwrap();
            if reply["id"] == id {
                return reply;
            }
        }
    }

    fn finish(self) {
        let Self {
            mut child,
            input,
            replies: _,
            reader,
        } = self;
        drop(input);
        assert!(child.0.wait().unwrap().success());
        reader.join().unwrap();
    }
}

#[test]
#[ignore = "runs archived and candidate Windows CLI images via a disposable loopback SSH fixture"]
fn project_tool_windows_portable_broker_upgrade_smoke() {
    let previous = PathBuf::from(std::env::var_os("HGS_REFRESH_SMOKE_PREVIOUS").unwrap());
    let candidate = PathBuf::from(std::env::var_os("HGS_REFRESH_SMOKE_CANDIDATE").unwrap());
    assert!(previous.is_file() && candidate.is_file() && previous != candidate);
    let fixture = Fixture::new();
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let native_id = Uuid::new_v4().to_string();
    let agent = receiver(&fixture, root, &native_id);
    let project_id = &fixture.signer.project.id;
    swarm::fixture_tool_desktop(
        &fixture.config,
        project_id,
        &fixture.signer.peer_machine_id.to_string(),
        &fixture.session.machine_id.to_string(),
        &fixture.root,
    );
    crate::windows_peer::record(&fixture.config, "agent", true).unwrap();
    let config = &fixture.config;
    fs::write(
        fixture.root.join("fixture.txt"),
        "Registered fixture contents\n",
    )
    .unwrap();
    let old_cli = root.join("hgs.exe");
    fs::copy(previous, &old_cli).unwrap();
    let remote_bin = root.join("agent-home").join(".local").join("bin");
    fs::create_dir_all(&remote_bin).unwrap();
    fs::copy(&candidate, remote_bin.join("hgs.exe")).unwrap();
    let adapter = root.join("existing-mcp.exe");
    fs::copy(&old_cli, &adapter).unwrap();

    let python = platform::which("python").unwrap();
    let wrapper = root.join("ssh-fixture.cmd");
    fs::write(
        root.join("loopback.py"),
        include_str!("refresh_ssh_fixture.py"),
    )
    .unwrap();
    fs::write(
        &wrapper,
        format!(
            "@echo off\r\n\"{}\" -I -B \"{}\" %*\r\n",
            python.display(),
            root.join("loopback.py").display()
        ),
    )
    .unwrap();

    let input = json!({"request_id":Uuid::new_v4(),"session_id":native_id,
        "run_id":fixture.session.run_id,"conversation_id":"example-conversation",
        "text":"Unsubmitted fixture input"});
    let profile_bytes = fs::read(config.dir.join(CONFIG_FILE)).unwrap();
    fs::remove_file(config.dir.join(CONFIG_FILE)).unwrap();
    crate::state::with_test_state_root(&agent.state, || {
        crate::state::session_graph::fixture_project_tool_run(
            &fixture.session.name,
            &native_id,
            &fixture.session.run_id,
        );
    });
    let state_record = agent
        .state
        .join("sessions")
        .join(format!("{native_id}.json"));
    let original_record = fs::read(&state_record).unwrap();
    let original: Value = serde_json::from_slice(&original_record).unwrap();
    assert_eq!(original["session_id"], input["session_id"]);
    assert_eq!(original["run_id"], input["run_id"]);
    assert_eq!(original["conversation_id"], input["conversation_id"]);
    let live_birth = platform::process_birth(std::process::id()).unwrap();
    save_receiver_pair(&fixture, &agent);
    let mut mcp = NativeMcp::start(
        &adapter,
        &root.join("agent-home"),
        &agent,
        &fixture,
        &native_id,
    );
    let mcp_pid = mcp.child.0.id();
    let mcp_birth = platform::process_birth(mcp_pid).unwrap();
    let initialized = mcp.request(1, "initialize",
        json!({"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"Fixture","version":"1"}}));
    assert!(initialized["result"].is_object(), "{initialized}");

    let draft = root.join("native-input.fixture");
    fs::write(&draft, input.to_string()).unwrap();
    let make_command = |image: &Path| {
        let mut child = Command::new(image);
        child
            .current_dir(root)
            .env("HOME", root)
            .env("USERPROFILE", root)
            .env("HGS_SELF", "executor")
            .env("HGS_PEERS", "agent")
            .env("HGS_CONFIG_DIR", &config.dir)
            .env("HGS_STATE_DIR", &config.state)
            .env("HGS_SSH", &wrapper)
            .env("HGS_REFRESH_SMOKE_ROOT", root)
            .env_remove("HGS_PEER_CHANNEL")
            .env_remove("HGS_SESSION")
            .env_remove("HGS_RUN_ID")
            .stdin(Stdio::null());
        child
    };
    let mut old = Process(
        make_command(&old_cli)
            .args(["__peer", "broker", "agent"])
            .spawn()
            .unwrap(),
    );
    let pipe_name = peer_channel::fixture_pipe_name(config, "agent");
    let mut pending = wait_for(|| {
        crate::host::pipe::connect(&pipe_name, Instant::now() + Duration::from_millis(200)).ok()
    });
    assert_eq!(pending.server_pid().unwrap(), old.0.id());
    pending
        .set_read_timeout(Some(Duration::from_secs(15)))
        .unwrap();
    peer_channel::write_frame(
        &mut pending,
        &json!({"args":["send","--json"],
        "stdin":STANDARD.encode(input.to_string())}),
    )
    .unwrap();
    let pending_path = root.join("pending");
    let receipt = wait_for(|| fs::read_to_string(&pending_path).ok());
    assert_eq!(
        serde_json::from_str::<Value>(receipt.trim()).unwrap(),
        input
    );
    assert!(peer_channel::open_project_tools(
        &agent,
        fixture.signer.peer_machine_id,
        Instant::now() + Duration::from_millis(150)
    )
    .is_err());

    write_pair_fixture(config, &profile_bytes);
    let staged = crate::host::staging::stage_cli(&candidate, &old_cli).unwrap();
    assert!(staged.changed && staged.kept.len() == 1);
    // Both callers arrive before the slow replacement greeting. The second
    // joins after the replacement has claimed the local named pipe.
    fs::write(root.join("delay-greeting"), b"3.5").unwrap();
    std::thread::scope(|scope| {
        let first = scope.spawn(|| {
            make_command(&old_cli)
                .args(["@agent", "ls", "--json"])
                .output()
                .unwrap()
        });
        wait_for(|| {
            let connections = fs::read_to_string(root.join("connections")).ok()?;
            (connections.lines().count() == 2).then_some(())
        });
        let second = make_command(&old_cli)
            .args(["@agent", "ls", "--json"])
            .output()
            .unwrap();
        for output in [first.join().unwrap(), second] {
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
    });
    assert!(old.0.try_wait().unwrap().is_some());
    assert!(peer_channel::read_frame(&mut pending).unwrap().is_none());
    let active =
        crate::host::pipe::connect(&pipe_name, Instant::now() + Duration::from_secs(3)).unwrap();
    let pid = active.server_pid().unwrap();
    assert_ne!(pid, old.0.id());
    let _replacement = ReplacementBroker(
        platform::PinnedProcess::pin(pid, &platform::process_birth(pid).unwrap()).unwrap(),
    );
    drop(active);

    let portable = root.join("portable").join("hgs.exe");
    fs::create_dir(portable.parent().unwrap()).unwrap();
    fs::copy(&old_cli, &portable).unwrap();
    assert_ne!(
        platform::file_identity(&old_cli).unwrap(),
        platform::file_identity(&portable).unwrap()
    );
    let output = make_command(&portable)
        .args(["@agent", "ls", "--json"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let active =
        crate::host::pipe::connect(&pipe_name, Instant::now() + Duration::from_secs(3)).unwrap();
    assert_eq!(active.server_pid().unwrap(), pid);
    drop(active);
    assert!(!root.join("unexpected-ssh").exists());
    let lists = fs::read_to_string(root.join("broker-lists")).unwrap();
    let requests: Vec<_> = lists.lines().collect();
    assert_eq!(requests.len(), 3);
    assert!(requests.iter().all(|request| *request == requests[0]));

    let listed = mcp.request(2, "tools/list", json!({}));
    assert!(
        listed["result"]["tools"]
            .as_array()
            .is_some_and(|tools| tools.iter().any(|tool| tool["name"] == "file_read")),
        "{listed}"
    );
    let read = mcp.request(
        3,
        "tools/call",
        json!({"name":"file_read","arguments":{"root":"primary","path":"fixture.txt"}}),
    );
    assert!(
        read.to_string().contains("Registered fixture contents"),
        "{read}"
    );
    assert_eq!(
        platform::process_birth(mcp_pid).as_deref(),
        Some(mcp_birth.as_str())
    );
    mcp.finish();
    assert_eq!(fs::read_to_string(&pending_path).unwrap(), receipt);
    assert_eq!(
        serde_json::from_str::<Value>(&fs::read_to_string(&draft).unwrap()).unwrap(),
        input
    );
    assert_eq!(
        fs::read_to_string(root.join("connections"))
            .unwrap()
            .lines()
            .count(),
        2
    );
    assert_eq!(fs::read(&state_record).unwrap(), original_record);
    assert_eq!(
        platform::process_birth(std::process::id()).as_deref(),
        Some(live_birth.as_str())
    );
    println!(
        "portable smoke verified one delayed replacement, shared routing from two CLI copies, exact native fixture identity and pending input, and resumed signed discovery"
    );
}
