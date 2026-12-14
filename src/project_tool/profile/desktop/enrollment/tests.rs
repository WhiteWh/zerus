use super::*;
use crate::peer_channel::{self, DeadlineStream};
use std::{
    io::{BufRead, BufReader},
    net::{Shutdown, TcpListener, TcpStream},
    process::{Child, Command, Stdio},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
};

fn owner_value(config: &Config, binding: &Value, operation: Value) -> Decision<Value> {
    owner_reply(
        config,
        &serde_json::to_vec(&json!({"binding":binding,"action":operation})).unwrap(),
        || true,
    )
    .map_err(|(_, reason)| reason)
}

struct Process(Child);
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn project_tool_clean_enrollment_uses_one_connection_for_owner_confirmation_and_provider_reads() {
    let fixture = crate::project_tool::files::tests::Fixture::new();
    let directory = tempfile::tempdir().unwrap();
    let build_config = |suffix: &str, aliases: Vec<String>| {
        let mut config = fixture.config.clone();
        config.dir = directory.path().join(format!("{suffix}-config"));
        config.state = directory.path().join(format!("{suffix}-state"));
        config.selves = vec![suffix.into()];
        config.peers = aliases;
        platform::owner_only_dir(&config.dir).unwrap();
        config
    };
    let project = "clean-fixture";
    let executor = Uuid::new_v4();
    let receiver = Uuid::new_v4();
    let project_config = build_config("executor", vec!["agent".into()]);
    let agent_config = build_config("agent", vec![]);
    swarm::fixture_project(&project_config, &executor.to_string(), project);
    swarm::fixture_project(&agent_config, &receiver.to_string(), project);
    swarm::fixture_tool_desktop(
        &project_config,
        project,
        &executor.to_string(),
        &receiver.to_string(),
        &fixture.root,
    );
    swarm::fixture_tool_remote_checkout(
        &agent_config,
        project,
        &executor.to_string(),
        &fixture.root,
    );
    assert!(swarm::project_tool_peers(&agent_config).unwrap().is_empty());
    for config in [&project_config, &agent_config] {
        assert!(!config.dir.join(CONFIG_FILE).exists());
        assert!(!config.dir.join(BOOK).exists());
    }

    let session_id = Uuid::new_v4().to_string();
    let name = "qwen/fixture/clean";
    let run = "fixture-current-run";
    swarm::fixture_project_binding(&agent_config, name, &session_id, project);

    let python = platform::which("python").unwrap();
    let script = directory.path().join("provider.py");
    fs::write(&script, include_str!("../../../providers/fixture.py")).unwrap();
    let mut http = Process(
        Command::new(&python)
            .args(["-I", "-B", "-u"])
            .arg(&script)
            .arg("http")
            .arg(directory.path())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut port = String::new();
    BufReader::new(http.0.stdout.take().unwrap())
        .read_line(&mut port)
        .unwrap();
    let port: u16 = port.trim().parse().unwrap();
    let binding = json!({"project_id":project,"folder_id":"desktop-folder","machine_id":executor});
    let target = json!({"alias":"agent","machine_id":receiver});
    let invoke = |action| owner_value(&project_config, &binding, action);
    let profile = json!({"project_id":project,"checkout":fixture.root,"primary_root":fixture.root,
        "mcp":{
            "stdio":{"root":"primary","transport":{"kind":"stdio","command":python,
                "args":["-I","-B","-u",script,"stdio",directory.path()]}},
            "http":{"root":"primary","transport":{"kind":"streamable_http","url":format!("http://127.0.0.1:{port}/mcp"),
                "headers":{"X-Mcp-Fixture":"synthetic"}}}
        }
    });
    let reviewed = invoke(json!({"operation":"review_import","profile":profile})).unwrap();
    let registered = invoke(
        json!({"operation":"import","revision":reviewed["expected_revision"],"profile":profile}),
    )
    .unwrap();
    let revision = &registered["revision"];
    let inaccessible = serde_json::to_vec(&json!({"binding":binding,"action":{
        "operation":"pair","revision":revision,"peer":target}}))
    .unwrap();
    let (error, refusal) = owner_reply(&project_config, &inaccessible, || false).unwrap_err();
    assert_eq!(refusal, Refusal::PairingDesktopRequired);
    assert!(error.get("pending_pairing").is_none());
    let pair = || invoke(json!({"operation":"pair","revision":revision,"peer":target}));
    let program = directory.path().join("session-fixture.cmd");
    fs::write(
        &program,
        b"@echo off\r\nif \"%~1\"==\"ls\" echo session fixture\r\n",
    )
    .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut link = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    link.set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    link.set_write_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let agent_peer = agent_config.clone();
    let peer = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        peer_channel::serve_fixture(program, agent_peer, stream.try_clone().unwrap(), stream)
    });
    let greeting = peer_channel::read_frame(&mut link).unwrap().unwrap();
    assert_eq!(greeting["project_tools_enrollment"], 1);
    let hello: channel::Hello = serde_json::from_value(greeting["project_tools"].clone()).unwrap();
    assert_eq!(hello.machine_id, receiver);
    let lane = Arc::new(channel::Executor::new(&project_config, "agent", &hello).unwrap());
    assert!(lane.initial_offer(&hello).is_none());
    let link = Arc::new(Mutex::new(link));
    let broker_link = link.clone();
    let broker_config = project_config.clone();
    let broker_agent = agent_config.clone();
    let live_session_id = session_id.clone();
    let broker_lane = lane.clone();
    let counter = AtomicU64::new(10);
    let drop_commit_ack = AtomicBool::new(true);
    let broker = peer_channel::desktop_fixture_peer(&project_config, "agent", 9, move |frame| {
        let bytes = STANDARD.decode(frame["stdin"].as_str().unwrap()).unwrap();
        if frame["args"] == json!([COMMAND]) {
            let wire = wire(&broker_config, "agent", &hello, &broker_lane, &bytes).unwrap();
            let commit = wire.phase == Phase::Commit;
            let id = counter.fetch_add(1, Ordering::Relaxed);
            let mut link = broker_link.lock().unwrap();
            peer_channel::write_frame(
                &mut *link,
                &json!({"id":id,"project_tools":"enroll","body":wire}),
            )
            .unwrap();
            let answer = peer_channel::read_frame(&mut *link).unwrap().unwrap();
            assert_eq!(answer["id"], id);
            if commit && drop_commit_ack.swap(false, Ordering::AcqRel) {
                return json!({"error":"fixture lost the commit reply"});
            }
            answer
        } else {
            assert_eq!(frame["args"][1], receiver.to_string());
            let reply = crate::state::with_test_state_root(&broker_agent.state, || {
                crate::state::session_graph::fixture_project_tool_run(name, &live_session_id, run);
                pairing::answer(&broker_agent, request(&bytes).unwrap())
                    .unwrap_or_else(|reason| json!({"machine_id":receiver,"refusal":reason}))
            });
            json!({"code":0,"stdout":STANDARD.encode(reply.to_string()),"stderr":""})
        }
    });

    let pending = pair().unwrap();
    let code = pending["pending_pairing"]["verification_code"]
        .as_str()
        .unwrap();
    assert_eq!(pending["peers"][0]["paired"], false);
    assert!(!agent_config.dir.join(CONFIG_FILE).exists());
    let incoming = inbox(
        &agent_config,
        InboxRequest::List {
            project: project.into(),
        },
    )
    .unwrap();
    assert!(!incoming.to_string().contains(code));
    let request = &incoming["requests"][0];
    let attempt: Uuid = serde_json::from_value(request["attempt"].clone()).unwrap();
    assert_eq!(request["executor"], executor.to_string());
    assert_eq!(request["checkout"], json!(fixture.root));
    assert_eq!(
        inbox(
            &agent_config,
            InboxRequest::Approve {
                project: project.into(),
                attempt,
                code: "0".repeat(32)
            }
        ),
        Err(Refusal::PairingVerification)
    );
    let approve = || {
        inbox(
            &agent_config,
            InboxRequest::Approve {
                project: project.into(),
                attempt,
                code: code.into(),
            },
        )
    };
    assert_eq!(approve().unwrap(), json!({"status":"approved"}));
    assert_eq!(approve().unwrap(), json!({"status":"approved"}));
    assert!(!agent_config.dir.join(CONFIG_FILE).exists());
    assert!(!agent_config.dir.join(RECEIPTS).exists());
    assert_eq!(pair(), Err(Refusal::OutcomeUnknown));
    let earlier = fs::read(agent_config.dir.join(CONFIG_FILE)).unwrap();
    assert!(Book::read(&agent_config).unwrap().received.is_empty());
    let completed = Receipts::read(&agent_config).unwrap();
    assert_eq!(completed.0[project].attempt, attempt);
    let mut pending = Book::read(&project_config).unwrap();
    let uncertain = pending.sent[0].clone();
    assert_eq!(uncertain.attempt.id, attempt);
    assert!(uncertain.commit_started);
    for index in 0..ATTEMPTS {
        let mut abandoned = uncertain.clone();
        abandoned.attempt.id = Uuid::new_v4();
        abandoned.attempt.issued -= LIFETIME;
        abandoned.attempt.scope.project = format!("abandoned-{index}");
        abandoned.commit_started = false;
        pending.sent.push(abandoned);
    }
    pending.save(&project_config).unwrap();
    let mut aged = Book::read(&project_config).unwrap();
    assert!(aged.expire_sent(uncertain.attempt.expires()));
    assert_eq!(aged.sent.len(), 1);
    assert_eq!(aged.sent[0].attempt.id, uncertain.attempt.id);
    assert_eq!(
        invoke(
            json!({"operation":"cancel_pair","revision":revision,"peer":target,"attempt":attempt})
        ),
        Err(Refusal::PairingAlreadyCommitted),
    );
    let paired = pair().unwrap();
    assert_eq!(paired["peers"][0]["paired"], true);
    assert!(Book::read(&project_config).unwrap().sent.is_empty());
    assert_eq!(
        fs::read(agent_config.dir.join(CONFIG_FILE)).unwrap(),
        earlier
    );
    let origin = Grants::load(&agent_config).unwrap().outbound.remove(0);
    assert!(origin.peer_alias.is_empty() && origin.managed);

    let ordinary = |id| {
        let mut link = link.lock().unwrap();
        peer_channel::write_frame(&mut *link, &json!({"id":id,"args":["ls","--json"]})).unwrap();
        let reply = peer_channel::read_frame(&mut *link).unwrap().unwrap();
        assert_eq!(reply["id"], id);
        assert!(
            String::from_utf8(STANDARD.decode(reply["stdout"].as_str().unwrap()).unwrap())
                .unwrap()
                .contains("session fixture")
        );
    };
    ordinary(100);
    let tool = |method: &str, params: Value, invokes: bool| {
        let call = Call {
            schema: SCHEMA,
            request_id: Uuid::new_v4(),
            project: origin.wire_project(),
            session: SessionRef {
                machine_id: receiver,
                name: name.into(),
                run_id: run.into(),
                conversation_id: if invokes {
                    "fixture-conversation".into()
                } else {
                    String::new()
                },
            },
            operation: crate::project_tool::Operation::Mcp,
            tool: method.into(),
            arguments: params,
            limits: Limits {
                timeout_ms: 5000,
                max_bytes: MAX_MCP_RESULT,
            },
        };
        std::thread::scope(|scope| {
            let turn = scope.spawn(|| {
                let mut link = link.lock().unwrap();
                let request = peer_channel::read_frame(&mut *link).unwrap().unwrap();
                assert_eq!(request["project_tools"], "request");
                let reply = lane.answer(request["body"].clone()).unwrap();
                peer_channel::write_frame(&mut *link, &reply).unwrap();
            });
            let deadline = Instant::now() + Duration::from_secs(8);
            let mut input = crate::host::pipe::with_denied_server_process_for_test(|| {
                peer_channel::open_project_tools(&agent_config, executor, deadline)
            })
            .unwrap();
            let mut output = input.try_clone().unwrap();
            let reply = transport::exchange(
                BufReader::new(DeadlineStream {
                    stream: &mut input,
                    deadline,
                }),
                DeadlineStream {
                    stream: &mut output,
                    deadline,
                },
                &call,
                &origin,
                &std::sync::atomic::AtomicBool::new(false),
                || Ok(()),
            )
            .unwrap();
            turn.join().unwrap();
            reply.outcome
        })
    };
    assert!(
        matches!(tool("tools/list",json!({}),false), Outcome::Refused {error} if error.code==Refusal::ToolNotGranted)
    );
    let session = |run| json!({"peer":target,"session_id":session_id,"name":name,"run_id":run});
    let review = |run| {
        invoke(json!({"operation":"review_grant","revision":revision,"session":session(run)}))
    };
    assert_eq!(review("old-run"), Err(Refusal::StaleSession));
    assert_eq!(review(run).unwrap()["session"]["run_id"], run);
    let granted =
        invoke(json!({"operation":"grant","revision":revision,"session":session(run)})).unwrap();
    broker.join().unwrap();
    let Outcome::Ok { result } = tool("tools/list", json!({}), false) else {
        panic!("tool discovery refused")
    };
    let names = result["result"]["tools"].as_array().unwrap();
    assert!(names
        .iter()
        .any(|entry| entry["name"] == "mcp_5_stdio_r_sample"));
    assert!(names
        .iter()
        .any(|entry| entry["name"] == "mcp_4_http_r_sample"));
    let Outcome::Ok { result } = tool("resources/list", json!({}), false) else {
        panic!("discovery refused")
    };
    let resources = result["result"]["resources"].as_array().unwrap();
    for server in ["stdio", "http"] {
        let uri = format!("zerus-mcp://{server}/file:///fixture/sample");
        assert!(resources.iter().any(|entry| entry["uri"] == uri));
        let Outcome::Ok { result } = tool("resources/read", json!({"uri":uri}), true) else {
            panic!("read refused")
        };
        assert_eq!(result["result"]["contents"][0]["text"], "selected resource");
    }
    ordinary(101);
    invoke(json!({"operation":"revoke","revision":granted["revision"],
        "session":{"machine_id":receiver,"name":name,"run_id":run}}))
    .unwrap();
    assert!(
        matches!(tool("resources/read",json!({"uri":"zerus-mcp://stdio/file:///fixture/sample"}),true),
        Outcome::Refused {error} if error.code==Refusal::ToolNotGranted)
    );
    link.lock().unwrap().shutdown(Shutdown::Both).unwrap();
    peer.join().unwrap().unwrap();
}

#[test]
fn project_tool_enrollment_refuses_unproved_changed_expired_cancelled_and_locked_attempts() {
    let fixture = crate::project_tool::files::tests::Fixture::new();
    let directory = tempfile::tempdir().unwrap();
    let fresh_config = |suffix: &str, peers| {
        let mut config = fixture.config.clone();
        config.dir = directory.path().join(format!("{suffix}-config"));
        config.state = directory.path().join(format!("{suffix}-state"));
        config.selves = vec![suffix.into()];
        config.peers = peers;
        platform::owner_only_dir(&config.dir).unwrap();
        config
    };
    let sender = fresh_config("executor", vec!["agent".into()]);
    let receiver = fresh_config("agent", vec![]);
    let executor = Uuid::new_v4();
    let agent = Uuid::new_v4();
    let project = "enrollment-refusals";
    swarm::fixture_project(&sender, &executor.to_string(), project);
    swarm::fixture_project(&receiver, &agent.to_string(), project);
    swarm::fixture_tool_desktop(
        &sender,
        project,
        &executor.to_string(),
        &agent.to_string(),
        &fixture.root,
    );
    swarm::fixture_tool_remote_checkout(&receiver, project, &executor.to_string(), &fixture.root);
    let hello = channel::hello(&receiver).unwrap();
    let executor_lane = channel::Executor::new(&sender, "agent", &hello).unwrap();
    let binding = Binding {
        machine_id: executor,
        project_id: project.into(),
        folder_id: "desktop-folder".into(),
    };
    let peer = pairing::Peer {
        alias: "agent".into(),
        machine_id: agent,
    };
    let exact_scope = scope(&binding, &binding.verify(&sender).unwrap(), &peer).unwrap();
    let key = STANDARD.encode([7_u8; 32]);
    let send = |attempt: &Attempt, phase| {
        let offer = (phase == Phase::Commit).then(|| {
            executor_lane
                .enrollment_offer(&hello, project, &key)
                .unwrap()
        });
        let proof = seal(mac(&key, "wire-request", (phase, attempt, &hello, &offer)).unwrap());
        Wire {
            attempt: attempt.clone(),
            phase,
            key: key.clone(),
            proof,
            offer,
        }
    };
    let transmit = |attempt: &Attempt, phase| {
        receive(&receiver, &hello, send(attempt, phase)).map(|(ack, _)| ack.status)
    };
    let attempt = || Attempt {
        id: Uuid::new_v4(),
        issued: now().unwrap(),
        scope: exact_scope.clone(),
    };
    let approve = |attempt: &Attempt, code: String| {
        inbox(
            &receiver,
            InboxRequest::Approve {
                project: project.into(),
                attempt: attempt.id,
                code,
            },
        )
    };

    let locked = attempt();
    let mut altered = send(&locked, Phase::Prepare);
    altered.proof = STANDARD.encode([0_u8; 32]);
    assert_eq!(
        receive(&receiver, &hello, altered).err(),
        Some(Refusal::PeerMismatch)
    );
    let another_connection = channel::hello(&receiver).unwrap();
    assert_eq!(
        receive(
            &receiver,
            &another_connection,
            send(&locked, Phase::Prepare)
        )
        .err(),
        Some(Refusal::PeerMismatch)
    );
    let mut wrong = locked.clone();
    wrong.scope.agent = Uuid::new_v4();
    assert!(matches!(
        transmit(&wrong, Phase::Prepare),
        Err(Refusal::PeerMismatch)
    ));
    for scope in [
        Scope {
            executor: Uuid::new_v4(),
            ..exact_scope.clone()
        },
        Scope {
            project: "unknown-project".into(),
            ..exact_scope.clone()
        },
        Scope {
            folder: "unknown-folder".into(),
            ..exact_scope.clone()
        },
        Scope {
            checkout: "wrong-checkout".into(),
            ..exact_scope.clone()
        },
    ] {
        wrong.scope = scope;
        assert!(matches!(
            transmit(&wrong, Phase::Prepare),
            Err(Refusal::PairingScopeChanged)
        ));
    }
    assert!(matches!(
        transmit(&locked, Phase::Commit),
        Err(Refusal::PairingVerification)
    ));
    let wrong_code = code(&key, &attempt()).unwrap();
    for _ in 0..GUESSES {
        assert!(matches!(
            transmit(&locked, Phase::Prepare),
            Ok(Status::Pending)
        ));
        assert_eq!(
            approve(&locked, wrong_code.clone()),
            Err(Refusal::PairingVerification)
        );
    }
    assert!(matches!(
        transmit(&locked, Phase::Prepare),
        Ok(Status::Cancelled)
    ));
    assert_eq!(
        approve(&locked, code(&key, &locked).unwrap()),
        Err(Refusal::PairingExpired)
    );
    assert!(matches!(
        transmit(&locked, Phase::Commit),
        Err(Refusal::PairingVerification)
    ));

    let cancelled = attempt();
    assert!(matches!(
        transmit(&cancelled, Phase::Prepare),
        Ok(Status::Pending)
    ));
    assert_eq!(
        approve(&cancelled, code(&key, &cancelled).unwrap()).unwrap(),
        json!({"status":"approved"})
    );
    assert!(matches!(
        transmit(&cancelled, Phase::Cancel),
        Ok(Status::Cancelled)
    ));
    assert!(matches!(
        transmit(&cancelled, Phase::Commit),
        Err(Refusal::PairingVerification)
    ));

    let expired = Attempt {
        issued: now().unwrap() - LIFETIME,
        ..attempt()
    };
    assert!(matches!(
        transmit(&expired, Phase::Prepare),
        Ok(Status::Expired)
    ));
    assert!(matches!(
        transmit(&expired, Phase::Commit),
        Err(Refusal::PairingExpired)
    ));

    let changed = attempt();
    assert!(matches!(
        transmit(&changed, Phase::Prepare),
        Ok(Status::Pending)
    ));
    let relocated = directory.path().join("relocated");
    swarm::fixture_tool_remote_checkout(&receiver, project, &executor.to_string(), &relocated);
    assert_eq!(
        approve(&changed, code(&key, &changed).unwrap()),
        Err(Refusal::PairingScopeChanged)
    );
    swarm::fixture_tool_remote_checkout(&receiver, project, &executor.to_string(), &fixture.root);
    assert!(matches!(
        transmit(&changed, Phase::Prepare),
        Ok(Status::Cancelled)
    ));
    assert!(!receiver.dir.join(CONFIG_FILE).exists());
}

#[test]
fn project_tool_completed_enrollments_free_capacity_and_replay_after_expiry() {
    let fixture = crate::project_tool::files::tests::Fixture::new();
    let directory = tempfile::tempdir().unwrap();
    let mut receiver = fixture.config.clone();
    receiver.dir = directory.path().join("receiver-config");
    receiver.state = directory.path().join("receiver-state");
    receiver.selves = vec!["agent".into()];
    receiver.peers.clear();
    platform::owner_only_dir(&receiver.dir).unwrap();
    let executor = fixture.signer.peer_machine_id;
    let agent = fixture.session.machine_id;
    let ready_at = now().unwrap();
    let register = |index, issued| {
        let project = format!("registered-project-{index}");
        let folder = format!("registered-checkout-{index}");
        let checkout = directory.path().join(&folder);
        fs::create_dir(&checkout).unwrap();
        swarm::fixture_project(&receiver, &agent.to_string(), &project);
        swarm::fixture_tool_remote_checkout_id(
            &receiver,
            &project,
            &executor.to_string(),
            &folder,
            &checkout,
        );
        Attempt {
            id: Uuid::new_v4(),
            issued,
            scope: Scope {
                executor,
                agent,
                project,
                folder,
                checkout: checkout.to_str().unwrap().into(),
                directory: digest(b"fixture-directory"),
            },
        }
    };
    let mut first = None;
    for index in 0..ATTEMPTS + 4 {
        let attempt = register(index, ready_at);
        let project = attempt.scope.project.clone();
        let key = STANDARD.encode([index as u8; 32]);
        let hello = channel::hello(&receiver).unwrap();
        let lane = channel::Executor::new(&fixture.config, "agent", &hello).unwrap();
        let prepare = envelope(&lane, &hello, &attempt, &key, Phase::Prepare);
        assert!(matches!(
            receive_at(&receiver, &hello, prepare, ready_at)
                .unwrap()
                .0
                .status,
            Status::Pending
        ));
        inbox(
            &receiver,
            InboxRequest::Approve {
                project: project.clone(),
                attempt: attempt.id,
                code: code(&key, &attempt).unwrap(),
            },
        )
        .unwrap();
        if index == 2 {
            // A receipt persisted before its pair is merely prepared.
            let mut prepared = Receipts::read(&receiver).unwrap();
            prepared.remember(&attempt, &key).unwrap();
            prepared.save(&receiver).unwrap();
            let retry = envelope(&lane, &hello, &attempt, &key, Phase::Prepare);
            assert!(matches!(
                receive_at(&receiver, &hello, retry, ready_at)
                    .unwrap()
                    .0
                    .status,
                Status::Approved
            ));
            assert!(!Receipts::read(&receiver).unwrap().0.contains_key(&project));
        }
        let before_commit = Book::read(&receiver).unwrap();
        let commit = envelope(&lane, &hello, &attempt, &key, Phase::Commit);
        let (ack, reverse) = receive_at(&receiver, &hello, commit, ready_at).unwrap();
        assert!(matches!(ack.status, Status::Committed) && reverse.is_some());
        assert!(Book::read(&receiver).unwrap().received.is_empty());
        if index == 0 {
            first = Some((attempt, key));
            // The previous draft left its approved record beside the pair.
            let mut previous = Receipts::read(&receiver).unwrap();
            previous.0.remove(&project);
            previous.save(&receiver).unwrap();
            before_commit.save(&receiver).unwrap();
        } else if index == 1 {
            // Simulate a crash after storing the pair but before removing the
            // approved record. The next enrollment must release that slot too.
            before_commit.save(&receiver).unwrap();
        }
    }

    let (first, key) = first.unwrap();
    let hello = channel::hello(&receiver).unwrap();
    let lane = channel::Executor::new(&fixture.config, "agent", &hello).unwrap();
    for index in 0..=ATTEMPTS {
        let pending = register(index + ATTEMPTS + 4, first.expires());
        let wire = envelope(&lane, &hello, &pending, &key, Phase::Prepare);
        let result = receive_at(&receiver, &hello, wire, first.expires());
        if index < ATTEMPTS {
            assert!(matches!(result.unwrap().0.status, Status::Pending));
        } else {
            assert!(matches!(result, Err(Refusal::PeerMismatch)));
        }
    }
    assert_eq!(Book::read(&receiver).unwrap().received.len(), ATTEMPTS);
    let bytes = fs::read(receiver.dir.join(CONFIG_FILE)).unwrap();
    let receipt_bytes = fs::read(receiver.dir.join(RECEIPTS)).unwrap();
    let grants = Grants::load(&receiver).unwrap();
    assert_eq!(grants.outbound.len(), ATTEMPTS + 4);
    let receipts = Receipts::read(&receiver).unwrap();
    assert_eq!(receipts.0.len(), grants.outbound.len());
    assert!(grants
        .outbound
        .iter()
        .all(|pair| receipts.applied(pair).is_some()));
    let original_schema: Value = serde_json::from_slice(&bytes).unwrap();
    for pair in original_schema["outbound"].as_array().unwrap() {
        let keys: std::collections::BTreeSet<&str> = pair
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            [
                "peer_alias",
                "peer_machine_id",
                "project",
                "tools",
                "managed",
                "key"
            ]
            .into()
        );
    }
    let replay = |attempt: &Attempt, phase| {
        receive_at(
            &receiver,
            &hello,
            envelope(&lane, &hello, attempt, &key, phase),
            first.expires(),
        )
    };
    assert!(matches!(
        replay(&first, Phase::Prepare).unwrap().0.status,
        Status::Committed
    ));
    let (ack, lane) = replay(&first, Phase::Commit).unwrap();
    assert!(matches!(ack.status, Status::Committed) && lane.is_some());
    let other_attempt = Attempt {
        id: Uuid::new_v4(),
        ..first.clone()
    };
    assert!(matches!(
        replay(&other_attempt, Phase::Commit),
        Err(Refusal::PeerMismatch)
    ));
    let other_checkout = Attempt {
        scope: Scope {
            directory: digest(b"other-fixture-directory"),
            ..first.scope.clone()
        },
        ..first.clone()
    };
    assert!(matches!(
        replay(&other_checkout, Phase::Commit),
        Err(Refusal::PeerMismatch)
    ));
    assert_eq!(fs::read(receiver.dir.join(CONFIG_FILE)).unwrap(), bytes);
    assert_eq!(
        fs::read(receiver.dir.join(RECEIPTS)).unwrap(),
        receipt_bytes
    );
}

fn envelope(
    lane: &channel::Executor,
    hello: &channel::Hello,
    attempt: &Attempt,
    key: &str,
    phase: Phase,
) -> Wire {
    let offer = (phase == Phase::Commit).then(|| {
        lane.enrollment_offer(hello, &attempt.scope.project, key)
            .unwrap()
    });
    let proof = seal(mac(key, "wire-request", (phase, attempt, hello, &offer)).unwrap());
    Wire {
        attempt: attempt.clone(),
        phase,
        key: key.into(),
        proof,
        offer,
    }
}
