use super::*;
use serde_json::json;
use std::{
    collections::BTreeMap,
    io::{BufReader, Write},
    net::{TcpListener, TcpStream},
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};

struct Fixture {
    _temp: tempfile::TempDir,
    config: Config,
    call: Call,
    client_grant: Grant,
}

fn fixture() -> Fixture {
    let temp = tempfile::tempdir().unwrap();
    let canonical = platform::canonical(temp.path()).unwrap();
    let config_dir = canonical.join("config");
    platform::owner_only_dir(&config_dir).unwrap();
    let config = Config {
        home: String::new(),
        dir: config_dir,
        state: canonical.join("sessions"),
        selves: vec!["executor".into()],
        peers: vec!["caller".into(), "executor".into()],
        base_peers: vec![],
        peers_from_environment: false,
        machines: BTreeMap::new(),
        tab: false,
        tab_colors: String::new(),
    };
    let root = temp.path().join("project");
    fs::create_dir(&root).unwrap();
    let root = platform::canonical(&root).unwrap();
    let caller = Uuid::new_v4();
    let executor = Uuid::new_v4();
    let call = Call {
        schema: 1,
        request_id: Uuid::new_v4(),
        session: SessionRef {
            name: "codex/example/main".into(),
            run_id: "run-one".into(),
            conversation_id: "conversation-one".into(),
            machine_id: caller,
        },
        project: Project {
            id: "fixture-project".into(),
            root: root.into_os_string().into_string().unwrap(),
        },
        operation: Operation::Call,
        tool: "read_sample".into(),
        arguments: json!({"path":"fixtures/example.txt"}),
        limits: Limits {
            timeout_ms: 1_000,
            max_bytes: 512,
        },
    };
    let key = STANDARD.encode([91; 32]);
    let mut file = platform::private_open(fs::OpenOptions::new().create_new(true).write(true))
        .open(config.dir.join(CONFIG_FILE))
        .unwrap();
    serde_json::to_writer(
        &mut file,
        &json!({
            "schema":1,
            "inbound":[{
                "peer_alias":"caller", "peer_machine_id":caller, "project":call.project,
                "tools":[call.tool], "key":key
            }]
        }),
    )
    .unwrap();
    drop(file);
    let client_grant = Grant {
        peer_alias: "executor".into(),
        peer_machine_id: executor,
        project: call.project.clone(),
        tools: vec![call.tool.clone()],
        managed: false,
        key,
    };
    Fixture {
        _temp: temp,
        config,
        call,
        client_grant,
    }
}

fn loopback(
    fixture: &Fixture,
    call: &Call,
    prove_live: impl FnOnce() -> Decision<()>,
    receive: impl FnOnce(&Challenge, &SignedCall) -> Decision<Value> + Send,
) -> Reply {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let machine = fixture.client_grant.peer_machine_id;
    std::thread::scope(|scope| {
        let server = scope.spawn(|| {
            let (peer, _) = listener.accept().unwrap();
            let result = transport::serve(BufReader::new(&peer), &peer, machine, receive);
            if let Err(error) = result {
                assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
            }
        });
        let peer = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let sent = AtomicBool::new(false);
        let reply = transport::exchange(
            BufReader::new(&peer),
            &peer,
            call,
            &fixture.client_grant,
            &sent,
            prove_live,
        )
        .unwrap();
        drop(peer);
        server.join().unwrap();
        reply
    })
}

fn assert_refused(reply: Reply, code: Refusal) {
    assert_eq!(reply.exit_code(), 2);
    assert!(matches!(reply.outcome, Outcome::Refused { error } if error.code == code));
}

fn fixture_registration(fixture: &Fixture, mode: &str) -> Value {
    let root = Path::new(&fixture.call.project.root);
    let script = root.join("fixture_mcp.py");
    fs::write(&script, r#"
import json
import sys
import time

mode = sys.argv[1]
with open("provider-starts", "a", encoding="utf-8") as log:
    log.write("start\n")
for line in sys.stdin:
    message = json.loads(line)
    if "id" not in message:
        continue
    method = message["method"]
    if method == "initialize":
        answer = {"protocolVersion":"2025-06-18","capabilities":{"tools":{}}}
    elif method == "tools/list":
        answer = {"tools":[
            {"name":"read_internal","inputSchema":{"type":"object"}},
            {"name":"ungranted_internal","inputSchema":{"type":"object"}}
        ]}
    elif method == "tools/call":
        assert message["params"] == {"name":"read_internal","arguments":{"path":"fixtures/example.txt"}}
        if mode == "timeout":
            time.sleep(60)
        answer = {"structuredContent":{"value":"fixture","provider_private":"ignore"}}
    else:
        raise AssertionError(method)
    print(json.dumps({"jsonrpc":"2.0","id":message["id"],"result":answer}), flush=True)
"#).unwrap();
    let python = platform::which(if cfg!(windows) { "python" } else { "python3" })
        .expect("Python 3 for the registered MCP fixture");
    let tool = json!({
        "name":"read_sample",
        "description":"Read the scoped sample file.",
        "inputSchema":{
            "type":"object",
            "properties":{"path":{"type":"string", "const":"fixtures/example.txt"}},
            "required":["path"],
            "additionalProperties":false
        }
    });
    let mut file = platform::private_open(
        fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true),
    )
    .open(fixture.config.dir.join(registration::FILE))
    .unwrap();
    serde_json::to_writer(
        &mut file,
        &json!({"schema":1, "registrations":[{
            "project":fixture.call.project,
            "command":python, "args":["-B", "-u", script.to_str().unwrap(), mode],
            "provider_tool":"read_internal", "tool":tool,
            "allowed_arguments":fixture.call.arguments, "result_fields":["value"]
        }]}),
    )
    .unwrap();
    tool
}

fn registry_round_trip(fixture: &Fixture, call: &Call) -> Reply {
    loopback(
        fixture,
        call,
        || Ok(()),
        |challenge, signed| {
            authorize_and_dispatch(&fixture.config, "caller", challenge, signed, |approved| {
                registration::execute(&fixture.config, approved)
            })
        },
    )
}

#[test]
fn project_tool_registered_mcp_round_trip_and_revocation() {
    let mut fixture = fixture();
    // This success path exercises Windows Python startup under the production
    // deadline. The stalled-provider fixture sets its own short timeout.
    fixture.call.limits.timeout_ms = MAX_TIMEOUT_MS;
    let tool = fixture_registration(&fixture, "normal");
    let mut probe = fixture.call.clone();
    probe.operation = Operation::Discover;
    probe.session.conversation_id.clear();
    probe.request_id = Uuid::new_v4();
    probe.tool.clear();
    probe.arguments = json!({});
    assert!(probe.validate().is_ok());

    let reply = registry_round_trip(&fixture, &probe);
    let Outcome::Ok { result } = reply.outcome else {
        panic!("{reply:?}");
    };
    assert_eq!(result, json!({"tools":[tool]}));
    let listing = mcp::handle(
        &json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
        |op, _, _| {
            assert_eq!(op, Operation::Discover);
            mcp::visible_tools(&result, &fixture.client_grant.tools, false)
        },
    )
    .unwrap();
    assert_eq!(
        listing["result"]["tools"][0]["inputSchema"],
        tool["inputSchema"]
    );
    assert_eq!(
        listing["result"]["tools"][0]["annotations"]["readOnlyHint"],
        true
    );
    assert!(!fixture
        .config
        .state
        .join("project-tools/calls.sqlite3")
        .exists());

    let reply = registry_round_trip(&fixture, &fixture.call);
    assert!(
        matches!(reply.outcome, Outcome::Ok { result } if result == json!({"value":"fixture"}))
    );
    let mut refused = fixture.call.clone();
    refused.request_id = Uuid::new_v4();
    refused.arguments = json!({"path":"fixtures/other.txt"});
    assert_refused(
        registry_round_trip(&fixture, &refused),
        Refusal::ArgumentsNotGranted,
    );
    refused.request_id = Uuid::new_v4();
    refused.tool = "ungranted_internal".into();
    assert_refused(
        registry_round_trip(&fixture, &refused),
        Refusal::ToolNotGranted,
    );

    fs::remove_file(fixture.config.dir.join(registration::FILE)).unwrap();
    assert_refused(
        registry_round_trip(&fixture, &probe),
        Refusal::ToolNotGranted,
    );
    let starts = Path::new(&fixture.call.project.root).join("provider-starts");
    assert_eq!(fs::read_to_string(starts).unwrap().lines().count(), 2);
}

#[test]
fn project_tool_registered_mcp_times_out_a_stalled_provider() {
    let fixture = fixture();
    fixture_registration(&fixture, "timeout");
    let mut call = fixture.call.clone();
    call.limits.timeout_ms = 700;
    let start = Instant::now();
    assert_refused(
        registry_round_trip(&fixture, &call),
        Refusal::DeadlineExceeded,
    );
    assert!(start.elapsed() < Duration::from_secs(4));
}

#[cfg(windows)]
#[test]
fn project_tool_and_session_frames_share_the_project_initiated_peer_connection() {
    use crate::peer_channel::{self, DeadlineStream};
    use std::net::Shutdown;

    let fixture = fixture();
    let public_tool = fixture_registration(&fixture, "normal");
    let mut agent = fixture.config.clone();
    agent.dir = fixture._temp.path().join("agent-config");
    agent.state = fixture._temp.path().join("agent-state");
    agent.selves = vec!["caller".into()];
    agent.peers.clear(); // There is no route from the agent to the executor.
    platform::owner_only_dir(&agent.dir).unwrap();
    let caller = fixture.call.session.machine_id;
    let executor = fixture.client_grant.peer_machine_id;
    for (config, machine) in [(&fixture.config, executor), (&agent, caller)] {
        let swarm = config.dir.join("swarm");
        fs::create_dir(&swarm).unwrap();
        fs::write(
            swarm.join("catalog.json"),
            json!({
                "node_id":machine,"catalog":{"schema":1,"swarm_id":Uuid::new_v4(),"operations":{}}
            })
            .to_string(),
        )
        .unwrap();
    }
    let mut grants = platform::private_open(fs::OpenOptions::new().create_new(true).write(true))
        .open(agent.dir.join(CONFIG_FILE))
        .unwrap();
    serde_json::to_writer(
        &mut grants,
        &json!({"schema":1,"outbound":[{
            "peer_alias":"executor","peer_machine_id":executor,"project":fixture.call.project,
            "tools":fixture.client_grant.tools,"key":fixture.client_grant.key
        }]}),
    )
    .unwrap();
    drop(grants);

    let program = fixture._temp.path().join("session-fixture.cmd");
    fs::write(&program, b"@echo off\r\nif \"%~1\"==\"ls\" echo fixture session\r\nif \"%~1\"==\"send\" echo fixture delivery\r\n").unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let local = |call: &Call| {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut input = loop {
            match crate::host::pipe::with_denied_server_process_for_test(|| {
                peer_channel::open_project_tools(&agent, executor, deadline)
            }) {
                Ok(pipe) => break pipe,
                Err(error) if Instant::now() >= deadline => {
                    panic!("agent never opened a local lane: {error}")
                }
                Err(_) => std::thread::sleep(Duration::from_millis(10)),
            }
        };
        let mut output = input.try_clone().unwrap();
        transport::exchange(
            BufReader::new(DeadlineStream {
                stream: &mut input,
                deadline,
            }),
            DeadlineStream {
                stream: &mut output,
                deadline,
            },
            call,
            &fixture.client_grant,
            &AtomicBool::new(false),
            || Ok(()),
        )
    };

    std::thread::scope(|scope| {
        let agent_config = agent.clone();
        let peer = scope.spawn(move || {
            let (socket, _) = listener.accept().unwrap();
            peer_channel::serve_fixture(program, agent_config, socket.try_clone().unwrap(), socket)
        });
        // This is the test's only network connection. The project endpoint
        // initiates it, and the agent's tool clients use only the named pipe.
        let mut link = TcpStream::connect(address).unwrap();
        link.set_read_timeout(Some(Duration::from_secs(12)))
            .unwrap();
        link.set_write_timeout(Some(Duration::from_secs(12)))
            .unwrap();
        let greeting = peer_channel::read_frame(&mut link).unwrap().unwrap();
        let hello: channel::Hello =
            serde_json::from_value(greeting["project_tools"].clone()).unwrap();
        let (handler, offer) =
            channel::offer(&fixture.config, "caller", &greeting["project_tools"]).unwrap();
        let mut forged = offer["body"].clone();
        forged["grants"][0]["proof"] = json!(STANDARD.encode([0; 32]));
        assert!(channel::admit(&agent, &hello, forged).is_none());
        peer_channel::write_frame(&mut link, &offer).unwrap();

        for (id, verb, args, text) in [
            (
                1,
                "ls",
                json!(["ls", "--local", "--json"]),
                "fixture session",
            ),
            (
                2,
                "send",
                json!(["send", "qwen/fixture/main", "--json"]),
                "fixture delivery",
            ),
        ] {
            let words = args
                .as_array()
                .unwrap()
                .iter()
                .skip(1)
                .map(|word| word.as_str().unwrap().to_owned())
                .collect::<Vec<_>>();
            assert_eq!(peer_channel::routed(verb, &words), Some(verb == "send"));
            let mut request = json!({"id":id,"args":args});
            if verb == "send" {
                request["stdin"] = json!(STANDARD.encode(br#"{"text":"fixture prompt"}"#));
            }
            peer_channel::write_frame(&mut link, &request).unwrap();
            let answer = peer_channel::read_frame(&mut link).unwrap().unwrap();
            assert_eq!(answer["id"], id);
            assert_eq!(answer["code"], 0);
            let stdout = STANDARD.decode(answer["stdout"].as_str().unwrap()).unwrap();
            assert_eq!(String::from_utf8(stdout).unwrap().trim(), text);
        }

        let project = scope.spawn(move || {
            let mut ids = Vec::new();
            for step in 0..3 {
                let request = peer_channel::read_frame(&mut link).unwrap().unwrap();
                assert_eq!(request["project_tools"], "request");
                ids.push(request["body"]["call"]["request_id"].clone());
                if step == 2 {
                    link.shutdown(Shutdown::Both).unwrap();
                } else {
                    let answer = handler.answer(request["body"].clone()).unwrap();
                    peer_channel::write_frame(&mut link, &answer).unwrap();
                }
            }
            ids
        });
        let mut discovery = fixture.call.clone();
        discovery.operation = Operation::Discover;
        discovery.session.conversation_id.clear();
        discovery.request_id = Uuid::new_v4();
        discovery.tool.clear();
        discovery.arguments = json!({});
        discovery.limits.max_bytes = MAX_RESULT;
        discovery.limits.timeout_ms = 5_000;
        assert!(
            matches!(local(&discovery).unwrap().outcome, Outcome::Ok { result } if result == json!({"tools":[public_tool]}))
        );

        let mut read = fixture.call.clone();
        read.limits.timeout_ms = 5_000;
        assert!(
            matches!(local(&read).unwrap().outcome, Outcome::Ok { result } if result == json!({"value":"fixture"}))
        );
        let mut lost = read.clone();
        lost.request_id = Uuid::new_v4();
        assert!(matches!(
            local(&lost),
            Err(transport::LinkFailure::AfterProof)
        ));
        assert_eq!(
            project.join().unwrap(),
            [
                json!(discovery.request_id),
                json!(read.request_id),
                json!(lost.request_id)
            ]
        );
        peer.join().unwrap().unwrap();
        assert!(matches!(
            transport::connect(&agent, &lost, &fixture.client_grant),
            Err(Refusal::ToolUnavailable)
        ));
    });
    let starts = Path::new(&fixture.call.project.root).join("provider-starts");
    assert_eq!(fs::read_to_string(starts).unwrap().lines().count(), 2);
}

#[test]
fn project_tool_membership_waits_for_sync_and_distinguishes_a_busy_catalog() {
    let fixture = fixture();
    let config = &fixture.config;
    let name = &fixture.call.session.name;
    let machine = fixture.call.session.machine_id.to_string();
    let project = &fixture.call.project.id;
    let session = Uuid::new_v4().to_string();
    swarm::fixture_project(config, &machine, project);
    swarm::fixture_project_binding(config, name, &session, project);
    let check = || {
        swarm::project_tool_membership(config, &machine, name, &session, true, project)
            .map_err(catalog_refusal)
    };
    std::thread::scope(|scope| {
        let guard = swarm::lock_catalog_for_tests(config);
        let checking = scope.spawn(check);
        std::thread::sleep(Duration::from_millis(40));
        drop(guard);
        assert_eq!(checking.join().unwrap(), Ok(Some(true)));
    });
    let guard = swarm::lock_catalog_for_tests(config);
    assert_eq!(check(), Err(Refusal::CatalogBusy));
    drop(guard);
    assert_eq!(check(), Ok(Some(true)));
    assert_eq!(catalog_refusal(anyhow::anyhow!("unreadable metadata")), Refusal::LocalUnavailable);
}

#[test]
fn project_tool_round_trip_and_deduplication_with_a_fresh_challenge() {
    let fixture = fixture();
    let executions = AtomicUsize::new(0);
    let receive = |challenge: &Challenge, signed: &SignedCall| {
        authorize_and_dispatch(&fixture.config, "caller", challenge, signed, |approved| {
            executions.fetch_add(1, Ordering::Relaxed);
            assert_eq!(approved.request_id, fixture.call.request_id);
            assert_eq!(approved.root, Path::new(&fixture.call.project.root));
            assert_eq!(approved.tool, "read_sample");
            assert_eq!(approved.arguments, &fixture.call.arguments);
            assert_eq!(approved.max_bytes, 512);
            assert!(approved.deadline > Instant::now());
            Ok(json!({"class":"FixtureClass"}))
        })
    };
    let reply = loopback(&fixture, &fixture.call, || Ok(()), receive);
    assert_eq!(reply.exit_code(), 0);
    assert_eq!(reply.request_id, fixture.call.request_id);
    assert!(matches!(reply.outcome, Outcome::Ok { result } if result["class"] == "FixtureClass"));
    assert_refused(
        loopback(&fixture, &fixture.call, || Ok(()), receive),
        Refusal::DuplicateRequest,
    );
    assert_eq!(executions.load(Ordering::Relaxed), 1);
}

#[test]
fn project_tool_refuses_a_foreign_root_project_peer_and_stale_run() {
    let fixture = fixture();
    let receive = |challenge: &Challenge, signed: &SignedCall| {
        authorize_and_dispatch(&fixture.config, "caller", challenge, signed, |_| {
            panic!("unapproved call reached the executor")
        })
    };
    for (change, code) in [
        ("root", Refusal::WrongProject),
        ("project", Refusal::WrongProject),
        ("machine", Refusal::PeerMismatch),
        ("tool", Refusal::ToolNotGranted),
    ] {
        let mut call = fixture.call.clone();
        match change {
            "root" => call.project.root = "other-root".into(),
            "project" => call.project.id = "other-project".into(),
            "machine" => call.session.machine_id = Uuid::new_v4(),
            _ => call.tool = "write_sample".into(),
        }
        assert_refused(loopback(&fixture, &call, || Ok(()), receive), code);
    }
    assert_refused(
        loopback(
            &fixture,
            &fixture.call,
            || Err(Refusal::StaleSession),
            |_, _| panic!("stale binding signed a call"),
        ),
        Refusal::StaleSession,
    );
    assert!(!fixture.config.state.join("project-tools").exists());
}

#[test]
fn project_tool_proof_is_bound_to_the_challenge_and_exact_request() {
    let fixture = fixture();
    let mut challenge = Challenge {
        schema: SCHEMA,
        machine_id: fixture.client_grant.peer_machine_id,
        nonce: Uuid::new_v4(),
    };
    let proof = fixture
        .client_grant
        .mac(&challenge, &fixture.call)
        .unwrap()
        .finalize();
    let mut signed = SignedCall {
        call: fixture.call.clone(),
        proof: STANDARD.encode(proof.into_bytes()),
    };
    let verify = |challenge: &Challenge, signed: &SignedCall| {
        authorize_and_dispatch(&fixture.config, "caller", challenge, signed, |_| {
            panic!("invalid proof dispatched")
        })
    };
    signed.call.arguments = json!({"path":"fixtures/other.txt"});
    assert_eq!(verify(&challenge, &signed), Err(Refusal::PeerMismatch));
    signed.call = fixture.call.clone();
    challenge.nonce = Uuid::new_v4();
    assert_eq!(verify(&challenge, &signed), Err(Refusal::PeerMismatch));
}

#[test]
fn project_tool_refuses_an_unsupported_hello_without_sending_proof() {
    let fixture = fixture();
    let hello = json!({"schema":2,"machine_id":fixture.client_grant.peer_machine_id,"nonce":Uuid::new_v4()});
    let line = format!("{hello}\n");
    let mut written = Vec::new();
    let sent = AtomicBool::new(false);
    let reply = transport::exchange(
        line.as_bytes(),
        &mut written,
        &fixture.call,
        &fixture.client_grant,
        &sent,
        || panic!("unsupported receiver reached the live check"),
    )
    .unwrap();
    assert_refused(reply, Refusal::UnsupportedPeer);
    assert!(!sent.load(Ordering::Acquire));
    assert!(written.is_empty());
}

#[test]
fn project_tool_link_drop_after_proof_is_uncertain() {
    struct DropReply<'a> {
        peer: &'a TcpStream,
        challenged: bool,
    }
    impl Write for DropReply<'_> {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            if self.challenged {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            self.peer.write(data)
        }

        fn flush(&mut self) -> io::Result<()> {
            self.challenged = true;
            Ok(())
        }
    }

    let fixture = fixture();
    let executions = AtomicUsize::new(0);
    let receive = |challenge: &Challenge, signed: &SignedCall| {
        authorize_and_dispatch(&fixture.config, "caller", challenge, signed, |_| {
            executions.fetch_add(1, Ordering::Relaxed);
            Ok(json!({"class":"FixtureClass"}))
        })
    };
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let (peer, _) = listener.accept().unwrap();
            let error = transport::serve(
                BufReader::new(&peer),
                DropReply {
                    peer: &peer,
                    challenged: false,
                },
                fixture.client_grant.peer_machine_id,
                receive,
            )
            .unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
        });
        let peer = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let sent = AtomicBool::new(false);
        let result = transport::exchange(
            BufReader::new(&peer),
            &peer,
            &fixture.call,
            &fixture.client_grant,
            &sent,
            || Ok(()),
        );
        assert!(matches!(result, Err(transport::LinkFailure::AfterProof)));
        assert!(sent.load(Ordering::Acquire));
    });
    assert_refused(
        loopback(&fixture, &fixture.call, || Ok(()), receive),
        Refusal::DuplicateRequest,
    );
    assert_eq!(executions.load(Ordering::Relaxed), 1);
}

#[test]
fn project_tool_enforces_request_and_result_bounds() {
    assert_eq!(
        read_call(vec![b' '; MAX_CALL + 1].as_slice()).unwrap_err(),
        Refusal::InvalidRequest,
    );
    let fixture = fixture();
    let mut call = fixture.call.clone();
    call.limits.max_bytes = 32;
    let reply = loopback(
        &fixture,
        &call,
        || Ok(()),
        |challenge, signed| {
            authorize_and_dispatch(&fixture.config, "caller", challenge, signed, |_| {
                Ok(json!("x".repeat(64)))
            })
        },
    );
    assert_refused(reply, Refusal::ResultTooLarge);
}
