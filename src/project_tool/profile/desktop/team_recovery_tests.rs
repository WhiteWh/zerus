use super::*;
use crate::project_tool::{activity, channel::Executor, files};
use crate::state::teams::{
    model::{MemberSeen, Task, TaskStatus},
    templates,
};

pub(super) struct Link {
    connection: TcpStream,
    executor: Executor,
    worker: std::thread::JoinHandle<std::io::Result<()>>,
}

impl Link {
    pub(super) fn open(fixture: &Fixture, peer: &Config, program: &Path) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut connection = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        connection
            .set_read_timeout(Some(Duration::from_secs(15)))
            .unwrap();
        let peer = peer.clone();
        let program = program.to_owned();
        let worker = std::thread::spawn(move || {
            let (stream, _) = listener.accept()?;
            peer_channel::serve_fixture(program, peer, stream.try_clone()?, stream)
        });
        let hello = peer_channel::read_frame(&mut connection).unwrap().unwrap();
        let (executor, offer) =
            channel::offer(&fixture.config, "agent", &hello["project_tools"]).unwrap();
        peer_channel::write_frame(&mut connection, &offer).unwrap();
        Self {
            connection,
            executor,
            worker,
        }
    }

    pub(super) fn call(
        &mut self,
        fixture: &Fixture,
        peer: &Config,
        native: &Seen,
        call: &Call,
        lose: bool,
    ) -> Decision<Reply> {
        std::thread::scope(|scope| {
            let origin = scope.spawn(|| connect_run(peer, fixture, call, &native.session_id));
            let frame = peer_channel::read_frame(&mut self.connection)
                .unwrap()
                .unwrap();
            let reply = self.executor.answer(frame["body"].clone()).unwrap();
            if lose {
                assert_eq!(reply["body"]["status"], "ok", "{reply}");
                self.connection.shutdown(Shutdown::Both).unwrap();
            } else {
                peer_channel::write_frame(&mut self.connection, &reply).unwrap();
            }
            origin.join().unwrap()
        })
    }

    pub(super) fn close(self) {
        let _ = self.connection.shutdown(Shutdown::Both);
        self.worker.join().unwrap().unwrap();
    }
}

pub(super) fn ok(reply: Decision<Reply>) -> Value {
    match reply.unwrap().outcome {
        Outcome::Ok { result } => result,
        Outcome::Refused { error } => panic!("Refused exact request: {:?}", error.code),
    }
}

fn refusal(reply: Decision<Reply>, expected: Refusal) {
    let Outcome::Refused { error } = reply.unwrap().outcome else {
        panic!("A request that should have been refused was admitted");
    };
    assert_eq!(error.code, expected);
}

pub(super) fn tool(fixture: &Fixture, native: &Seen, name: &str, arguments: Value) -> Call {
    let id = arguments["request_id"]
        .as_str()
        .and_then(|id| Uuid::parse_str(id).ok());
    let mut call = make_call(
        fixture,
        (&native.name, &native.run_id),
        "tools/call",
        json!({"name":name,"arguments":arguments}),
    );
    if let Some(id) = id {
        call.request_id = id;
    }
    call
}

pub(super) fn team_call(fixture: &Fixture, native: &Seen, command: &str, arguments: Value) -> Call {
    let mut call = make_call(
        fixture,
        (&native.name, &native.run_id),
        "tools/call",
        arguments,
    );
    call.operation = crate::project_tool::Operation::Team;
    call.tool = command.into();
    call
}

fn fixture_files(folder: &Path) {
    fs::write(
        folder.join("team_activity_fixture.py"),
        include_str!("team_activity_fixture.py")
            .replace(
                "until(\"finish-template\", 10)",
                "until(\"finish-template\", 30)",
            )
            .replace("until(\"finish-build\", 35)", "until(\"finish-build\", 90)"),
    )
    .unwrap();
    fs::write(folder.join("Fixture.project"), "fixture").unwrap();
}

pub(super) fn prepare_profile(fixture: &Fixture) {
    let project = &fixture.signer.project.id;
    let python = platform::canonical(platform::which("python").unwrap()).unwrap();
    let application = application_python(fixture, &python);
    let image = application.file_name().unwrap().to_str().unwrap();
    let program = fixture.root.join("team_activity_fixture.py");
    let binding = fixture.root.join("Fixture.project");
    fixture_files(&fixture.root);
    change_checked(&fixture.config, project, |current| {
        let stored = current.unwrap();
        let mut profile = json!(stored.profile);
        profile["file_access"]["primary"] = json!({"read":true,"write":true});
        profile["cli"]["compile"] = json!({"root":"primary","executable":python,
            "args":["-I","-B","-u",program,"run"],"timeout_seconds":100});
        profile["applications"]["workbench"] = json!({"root":"primary","executable":application,
            "args":["-I","-B","-u",program,"application",binding],
            "binding":"Fixture.project","process_name":image,"mode":"headless",
            "probe":{"executable":python,"args":["-I","-B","-u",program,"probe"]}});
        serde_json::from_value::<Profile>(profile)
            .unwrap()
            .prepare_edit(stored.machine_id, stored)
    })
    .unwrap();
}

pub(super) fn qualify(
    fixture: &Fixture,
    peer: &Config,
    store: &mut Store,
    team_id: &str,
    remote: &Path,
    sibling: &Path,
    replacement: &Seen,
    listing: &[Seen],
    scratch: &Path,
) {
    let source = &listing[2];
    let state = &fixture.config.state;
    let project = &fixture.signer.project.id;
    fixture_files(remote);
    git(remote, &["restore", "--", "specimen.txt"]);
    store
        .mutate(None, team_id, None, |team, _| {
            team.tasks.push(Task {
                id: 1,
                title: "Recover scope".into(),
                assignee: "new".into(),
                status: TaskStatus::Pending,
                ..Task::default()
            });
            let member = team.members.iter_mut().find(|row| row.id == "new").unwrap();
            member.seen = Some(MemberSeen {
                live: true,
                at: state::now(),
            });
            member.seen_activity = "idle".into();
            Ok(Value::Null)
        })
        .unwrap();
    let deliveries = Rc::new(RefCell::new(0));
    let sent = deliveries.clone();
    dispatcher::set_fake_hgs(Some(Box::new(move |_, args, _| {
        if args == ["--help"] {
            return Ok(dispatcher::fake_output(0, "Native fixture", ""));
        }
        assert_eq!(args[0], "send");
        *sent.borrow_mut() += 1;
        Ok(dispatcher::fake_output(0, r#"{"status":"submitted"}"#, ""))
    })));
    let team = store.load(team_id).unwrap().unwrap();
    dispatcher::run_step_fixture(
        store,
        &team,
        &Step::HandOut {
            task: 1,
            member: "new".into(),
        },
    )
    .unwrap();
    store.end_batch().unwrap();
    let team = store.load(team_id).unwrap().unwrap();
    let original = team.task(1).unwrap().open_attempt().unwrap();
    let attempt = &original.id;
    let original_workspace = original.workspace.clone();
    let recover = |native: &Seen, request: Uuid| {
        team_call(
            fixture,
            native,
            "recover",
            json!({"team":team_id,"attempt":attempt,"request_id":Uuid::new_v4(),"original_request_id":request}),
        )
    };
    let peer_command = scratch.join("peer.cmd");
    fs::write(&peer_command, "@echo off\r\necho fixture\r\n").unwrap();
    let mut link = Link::open(fixture, peer, &peer_command);
    let create = |native: &Seen, path: &str, request: Uuid, text: &str| {
        tool(
            fixture,
            native,
            "file_create",
            json!({"root":"primary","path":path,"text":text,"request_id":request}),
        )
    };
    let file = Uuid::new_v4();
    let written = create(source, "once.txt", file, "original");
    assert!(link.call(fixture, peer, source, &written, true).is_err());
    link.close();
    let mut link = Link::open(fixture, peer, &peer_command);
    let recovered = ok(link.call(fixture, peer, source, &recover(source, file), false));
    assert_eq!(recovered["status"], "completed", "{recovered}");
    refusal(
        link.call(
            fixture,
            peer,
            source,
            &create(source, "once.txt", file, "duplicate"),
            false,
        ),
        Refusal::DuplicateRequest,
    );
    assert_eq!(
        fs::read_to_string(remote.join("once.txt")).unwrap(),
        "original"
    );
    let refused = Uuid::new_v4();
    let _ = link.call(
        fixture,
        peer,
        source,
        &create(source, "once.txt", refused, "refused"),
        false,
    );
    assert_eq!(
        ok(link.call(fixture, peer, source, &recover(source, refused), false))["status"],
        "refused"
    );
    let unknown = Uuid::new_v4();
    files::fail_completion_for_test();
    let _ = link.call(
        fixture,
        peer,
        source,
        &create(source, "unknown.txt", unknown, "once"),
        false,
    );
    assert_eq!(
        fs::read_to_string(remote.join("unknown.txt")).unwrap(),
        "once"
    );
    assert_eq!(
        ok(link.call(fixture, peer, source, &recover(source, unknown), false))["status"],
        "unknown"
    );

    let job = Uuid::new_v4();
    let start = tool(
        fixture,
        source,
        "job_start",
        json!({"job":"compile","request_id":job,"args":{}}),
    );
    let _ = ok(link.call(fixture, peer, source, &start, false));
    let job_receipt = ok(link.call(fixture, peer, source, &recover(source, job), false));
    assert!(
        matches!(job_receipt["status"].as_str(), Some("accepted" | "running")),
        "{job_receipt}"
    );
    let job_id = Uuid::parse_str(job_receipt["job_id"].as_str().unwrap()).unwrap();
    let app = Uuid::new_v4();
    let _stop = StopTeamApplication(remote);
    let start_app = tool(
        fixture,
        source,
        "app_start",
        json!({"application":"workbench","request_id":app}),
    );
    assert!(link.call(fixture, peer, source, &start_app, true).is_err());
    link.close();
    let mut link = Link::open(fixture, peer, &peer_command);
    let app_receipt = ok(link.call(fixture, peer, source, &recover(source, app), false));
    assert!(
        matches!(
            app_receipt["status"].as_str(),
            Some("running" | "completed")
        ),
        "{app_receipt}"
    );

    fs::create_dir_all(remote.join(".zerus")).unwrap();
    fs::write(
        remote.join(".zerus/tests.toml"),
        r#"
version = 1
[[template]]
id = "check-recovery"
summary = "Check replacement recovery"
program = "python"
args = ["-I", "-B", "team_activity_fixture.py", "template"]
timeout_secs = 40
"#,
    )
    .unwrap();
    templates::settings_override(Some(scratch.join("recovery-templates.json")));
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            templates::settings_override(None);
            commands::live_sessions_override(None);
            commands::set_test_caller_identities(None);
        }
    }
    let _reset = Reset;
    let listed = templates::project_listed(remote).unwrap();
    templates::accept_project(&[listed[0]["hash"].as_str().unwrap().into()]).unwrap();
    let template_id = Uuid::new_v4();
    let queued = team_call(
        fixture,
        source,
        "run",
        json!({"team":team_id,"attempt":attempt,
        "request_id":template_id,"template":"check-recovery","args":{}}),
    );
    assert_eq!(
        ok(link.call(fixture, peer, source, &queued, false))["status"],
        "queued"
    );

    let snapshot = store.load(team_id).unwrap().unwrap();
    let (swap, attached) = std::thread::scope(|threads| {
        let runner = threads.spawn(|| {
            state::with_test_state_root(state, || {
                project_workspace::with_test_config(fixture.config.clone(), || {
                    templates::settings_override(Some(scratch.join("recovery-templates.json")));
                    let mut runner_store =
                        Store::open_at(&state.join("teams/teams.sqlite3"), true).unwrap();
                    dispatcher::execute_team_requests_fixture(
                        &mut runner_store,
                        &snapshot,
                        listing,
                    )
                    .unwrap();
                })
            });
        });
        let deadline = Instant::now() + Duration::from_secs(12);
        loop {
            let observed =
                ok(link.call(fixture, peer, source, &recover(source, template_id), false));
            if observed["status"] == "running"
                && observed["tail"]
                    .as_str()
                    .is_some_and(|tail| tail.contains("Scoped Team template log"))
            {
                break;
            }
            assert!(Instant::now() < deadline, "{observed}");
            std::thread::sleep(Duration::from_millis(35));
        }
        store
            .mutate(None, team_id, None, |team, events| {
                crate::state::teams::ops::apply(
                    team,
                    "pause-member",
                    &json!({"member":"new"}),
                    &Actor::Human,
                    &Default::default(),
                    events,
                )
            })
            .unwrap();
        let swap = json!({"team":team_id,"member":"new","request_id":Uuid::new_v4(),
        "session":team_session(replacement),"previous_run_id":source.run_id});
        commands::set_test_caller_identities(Some((None, None, None)));
        commands::live_sessions_override(Some(vec![source.clone(), replacement.clone()]));
        assert!(
            commands::swap_member_fixture(&swap)
                .unwrap_err()
                .to_string()
                .contains("still live")
        );
        commands::live_sessions_override(Some(vec![replacement.clone()]));
        let attached = commands::swap_member_fixture(&swap).unwrap();
        assert_eq!(attached["attempt"], *attempt);
        assert_eq!(commands::swap_member_fixture(&swap).unwrap(), attached);
        let active = store.load(team_id).unwrap().unwrap();
        assert_eq!(
            active.task(1).unwrap().open_attempt().unwrap().workspace,
            original_workspace
        );
        assert_eq!(*deliveries.borrow(), 1);
        refusal(
            link.call(fixture, peer, source, &recover(source, file), false),
            Refusal::ToolNotGranted,
        );
        assert_eq!(
            ok(link.call(
                fixture,
                peer,
                replacement,
                &recover(replacement, file),
                false
            ))["status"],
            "completed"
        );
        assert_eq!(
            ok(link.call(
                fixture,
                peer,
                &listing[1],
                &recover(&listing[1], file),
                false
            ))["status"],
            "refused"
        );
        assert_eq!(
            ok(link.call(
                fixture,
                peer,
                replacement,
                &recover(replacement, template_id),
                false
            ))["status"],
            "running"
        );
        let blocked = create(replacement, "early.txt", Uuid::new_v4(), "blocked");
        refusal(
            link.call(fixture, peer, replacement, &blocked, false),
            Refusal::WorkspaceBusy,
        );
        assert!(!remote.join("early.txt").exists());
        fs::write(remote.join("finish-template"), "").unwrap();
        runner.join().unwrap();
        (swap, attached)
    });
    let finished = ok(link.call(
        fixture,
        peer,
        replacement,
        &recover(replacement, template_id),
        false,
    ));
    assert_eq!(finished["status"], "ran", "{finished}");
    assert_eq!(finished["exit"], 0);
    let read_job = recover(replacement, job);
    let running = ok(link.call(fixture, peer, replacement, &read_job, false));
    assert_eq!(running["status"], "running", "{running}");
    let next_path = "after-retired-job.txt";
    let while_running = create(replacement, next_path, Uuid::new_v4(), "replacement");
    refusal(
        link.call(fixture, peer, replacement, &while_running, false),
        Refusal::WorkspaceBusy,
    );
    assert!(!remote.join(next_path).exists());
    let cancel = tool(fixture, replacement, "job_cancel", json!({"job_id":job_id}));
    refusal(
        link.call(fixture, peer, replacement, &cancel, false),
        Refusal::ToolNotGranted,
    );
    assert_eq!(
        activity::cancel(state, team_id, attempt, job_id).unwrap()["cancel_requested"],
        true
    );
    let deadline = Instant::now() + Duration::from_secs(12);
    loop {
        let status = ok(link.call(
            fixture,
            peer,
            replacement,
            &recover(replacement, job),
            false,
        ));
        assert_eq!(status["job_id"], job_id.to_string());
        assert_eq!(status["cancel_requested"], true);
        if status["status"] == "cancelled" {
            break;
        }
        assert!(
            Instant::now() < deadline && status["status"] == "running",
            "{status}"
        );
        std::thread::sleep(Duration::from_millis(40));
    }
    let after_settlement = create(replacement, next_path, Uuid::new_v4(), "replacement");
    let _ = ok(link.call(fixture, peer, replacement, &after_settlement, false));
    assert_eq!(
        fs::read_to_string(remote.join(next_path)).unwrap(),
        "replacement"
    );
    assert_eq!(
        ok(link.call(
            fixture,
            peer,
            replacement,
            &recover(replacement, app),
            false
        ))["launch_id"],
        app_receipt["launch_id"]
    );
    refusal(
        link.call(
            fixture,
            peer,
            replacement,
            &tool(
                fixture,
                replacement,
                "app_start",
                json!({"application":"workbench","request_id":app}),
            ),
            false,
        ),
        Refusal::DuplicateRequest,
    );
    assert!(!sibling.join("once.txt").exists());
    let git_link = remote.join(".git");
    let displaced = remote.join("fixture-displaced-git-link");
    fs::rename(&git_link, &displaced).unwrap();
    refusal(
        link.call(
            fixture,
            peer,
            replacement,
            &recover(replacement, file),
            false,
        ),
        Refusal::WorktreeUnverified,
    );
    fs::rename(displaced, git_link).unwrap();
    change_checked(&fixture.config, project, |stored| {
        let mut stored = stored.unwrap();
        stored
            .scoped_grants
            .retain(|grant| grant.session.run_id != replacement.run_id);
        Ok(stored)
    })
    .unwrap();
    refusal(
        link.call(
            fixture,
            peer,
            replacement,
            &recover(replacement, file),
            false,
        ),
        Refusal::ToolNotGranted,
    );
    assert_eq!(commands::swap_member_fixture(&swap).unwrap(), attached);
    refusal(
        link.call(
            fixture,
            peer,
            replacement,
            &recover(replacement, file),
            false,
        ),
        Refusal::ToolNotGranted,
    );
    assert_eq!(
        fs::read_to_string(remote.join("once.txt")).unwrap(),
        "original"
    );
    assert_eq!(
        fs::read_to_string(sibling.join("specimen.txt")).unwrap(),
        "Attached checkout"
    );
    link.close();
}
