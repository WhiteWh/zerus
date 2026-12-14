use super::*;
use crate::state::teams::{
    commands,
    dispatcher::{self, Seen, Step},
    model::{Attempt, Member, MemberFolder, MemberState, SessionRef as TeamSession, Task, TaskStatus, Team, TeamStatus},
    ops::{self, Actor},
    project_workspace::{self, RunReceipt},
    store::Store,
};
use std::{cell::RefCell, rc::Rc};

#[path = "team_execution_tests.rs"]
mod execution;
#[path = "team_activity_tests.rs"]
mod activity_cases;
#[path = "team_recovery_tests.rs"]
mod recovery;
#[path = "team_review_results_tests.rs"]
mod review_cases;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Qualification { Launch, Execution, Activity, Recovery, Results }

fn seen(id: &str, alias: &str, name: &str, run: &str, folder: &Path, launch: &str) -> Seen {
    Seen {
        host: alias.into(),
        name: name.into(),
        run_id: run.into(),
        session_id: id.into(),
        conversation_id: "example-conversation".into(),
        cwd: folder.to_str().unwrap().into(),
        launch_dir: folder.to_str().unwrap().into(),
        launch_id: launch.into(),
        agent: "qwen".into(),
        live: true,
        free: true,
        ..Seen::default()
    }
}

fn team_session(native: &Seen) -> TeamSession {
    TeamSession {
        host: native.host.clone(),
        name: native.name.clone(),
        run_id: native.run_id.clone(),
        conversation_id: native.conversation_id.clone(),
    }
}

fn seed_native(peer: &Config, project: &str, native: &Seen, prepared: bool) {
    state::with_test_state_root(&peer.state, || {
        swarm::place_team_project_tools(peer, &native.name, &native.session_id, project).unwrap();
        let mut base = vec!["qwen".into()];
        let mut resume = Vec::new();
        let config = crate::project_tool::mcp::prepare_native_with_image(
            peer,
            "qwen",
            &native.name,
            &native.session_id,
            &native.run_id,
            true,
            &mut base,
            &mut resume,
            std::env::current_exe,
        )
        .unwrap()
        .unwrap();
        let path: &Path = config.as_ref();
        let generated: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        assert_eq!(
            generated["mcpServers"]["zerus_project"]["args"],
            json!(["project-tool", "mcp", project])
        );
        assert!(base.iter().any(|arg| arg == "--mcp-config"));
        state::session_graph::fixture_project_tool_run_with(
            &native.name,
            &native.session_id,
            &native.run_id,
            json!({"launch_id":native.launch_id,"launch_dir":native.launch_dir,
                "project_tools_native":if prepared { json!(config.managed_binding) } else { Value::Null }}),
        );
    });
}

#[test]
fn project_tool_team_launch_and_attach_verify_exact_worktrees_without_replaying() {
    exercise_team_workspace(Qualification::Launch);
}

#[test]
fn project_tool_team_uses_verified_worktrees_for_branches_checks_and_landing() {
    exercise_team_workspace(Qualification::Execution);
}

#[test]
fn project_tool_team_activity_tracks_registered_jobs_and_native_owner_confirmation() {
    exercise_team_workspace(Qualification::Activity);
}

#[test]
fn project_tool_team_recovers_original_receipts_after_disconnect_and_replacement() {
    exercise_team_workspace(Qualification::Recovery);
}

#[test]
fn project_tool_team_review_reads_exact_revision_log_and_declared_artifact() {
    exercise_team_workspace(Qualification::Results);
}

fn exercise_team_workspace(case: Qualification) {
    let execute = case != Qualification::Launch;
    let fixture = Fixture::new();
    let scratch = tempfile::tempdir().unwrap();
    repository(&fixture.root, "Original checkout");
    let prior = linked(&fixture.root, &scratch.path().join("prior"), "prior");
    let local = linked(&fixture.root, &scratch.path().join("local"), "local");
    fs::write(prior.join("specimen.txt"), "Attached checkout").unwrap();
    let project = &fixture.signer.project.id;
    let executor = fixture.signer.peer_machine_id;
    let receiver = fixture.session.machine_id;
    swarm::fixture_tool_desktop(
        &fixture.config,
        project,
        &executor.to_string(),
        &receiver.to_string(),
        &fixture.root,
    );
    if case == Qualification::Recovery {
        recovery::prepare_profile(&fixture);
    }
    if case == Qualification::Results {
        review_cases::prepare_profile(&fixture);
    }
    let mut peer = fixture.config.clone();
    peer.dir = scratch.path().join("peer-config");
    peer.state = scratch.path().join("peer-state");
    peer.selves = vec!["agent".into()];
    peer.peers.clear();
    platform::owner_only_dir(&peer.dir).unwrap();
    swarm::fixture_project(&peer, &receiver.to_string(), project);
    pairing::write_private(
        &peer,
        CONFIG_FILE,
        &json!({"schema":SCHEMA,"outbound":[{
            "managed":true,"key":fixture.signer.key,"peer_alias":"","peer_machine_id":executor,
            "project":fixture.signer.wire_project()
        }]}),
    )
    .unwrap();

    let agent_folder = scratch.path().join("agent-launch");
    let attach_folder = scratch.path().join("agent-attached");
    fs::create_dir(&agent_folder).unwrap();
    fs::create_dir(&attach_folder).unwrap();
    let attach = seen(
        &Uuid::new_v4().to_string(),
        "agent",
        "qwen/fixture/attached",
        "attached-run",
        &attach_folder,
        "",
    );
    let bad = seen(
        &Uuid::new_v4().to_string(),
        "agent",
        "qwen/fixture/ineligible",
        "ineligible-run",
        &attach_folder,
        "",
    );
    seed_native(&peer, project, &attach, true);
    seed_native(&peer, project, &bad, false);
    let remote = peer.clone();
    let exchanges = match case { Qualification::Launch | Qualification::Recovery => 5, _ => 4 };
    let broker = peer_channel::desktop_fixture_peer(&fixture.config, "agent", exchanges, move |frame| {
        assert_eq!(frame["args"][1], receiver.to_string());
        let body = STANDARD.decode(frame["stdin"].as_str().unwrap()).unwrap();
        let reply = state::with_test_state_root(&remote.state, || {
            pairing::answer(&remote, request(&body).unwrap())
                .unwrap_or_else(|why| json!({"machine_id":receiver,"refusal":why}))
        });
        json!({"code":0,"stdout":STANDARD.encode(reply.to_string()),"stderr":""})
    });

    let choices =
        state::project_worktrees::choices(&fixture.root, Instant::now() + CHOICES_DEADLINE);
    let selected = choices
        .iter()
        .find(|entry| entry.checkout == prior)
        .unwrap();
    let remote_member =
        |id: &str, choice: team::Worktree, folder: &Path, session: Option<TeamSession>| Member {
            id: id.into(),
            role: id.into(),
            agent: "qwen".into(),
            computer: "agent".into(),
            directory: folder.to_str().unwrap().into(),
            folder: MemberFolder::Shared,
            project_tools: Some(team::Selection {
                folder_id: "desktop-folder".into(),
                peer: receiver,
                worktree: choice,
            }),
            session,
            ..Member::default()
        };
    let original = Team {
        id: Uuid::new_v4().to_string(),
        name: "Workspace fixture".into(),
        lead: "lead".into(),
        project_id: project.clone(),
        folder: fixture.root.to_str().unwrap().into(),
        status: TeamStatus::Running,
        members: vec![
            Member {
                id: "lead".into(),
                role: "Lead".into(),
                agent: "qwen".into(),
                ..Member::default()
            },
            Member {
                id: "local".into(),
                role: "Local".into(),
                agent: "qwen".into(),
                folder: MemberFolder::Worktree,
                directory: local.to_str().unwrap().into(),
                session: Some(TeamSession {
                    name: "qwen/fixture/local".into(),
                    run_id: "local-run".into(),
                    ..TeamSession::default()
                }),
                state: MemberState::Active,
                ..Member::default()
            },
            remote_member("new", team::Worktree::Create, &agent_folder, None),
            remote_member(
                "attached",
                team::Worktree::Existing {
                    id: selected.id.clone(),
                },
                &attach_folder,
                Some(team_session(&attach)),
            ),
        ],
        ..Team::default()
    };

    let captures = Rc::new(RefCell::new(Vec::<Vec<String>>::new()));
    let commands_seen = captures.clone();
    let creations = Rc::new(std::cell::Cell::new(0));
    let create_count = creations.clone();
    let held_catalog = Rc::new(RefCell::new(None));
    let hold_after_create = held_catalog.clone();
    let catalog_config = fixture.config.clone();
    dispatcher::set_fake_hgs(Some(Box::new(move |host, args, _| {
        if args.starts_with(&["worktrees", "create"]) {
            assert!(host.is_empty());
            create_count.set(create_count.get() + 1);
            let args = args[2..]
                .iter()
                .map(|arg| (*arg).to_owned())
                .collect::<Vec<_>>();
            let result =
                state::fixture_create_worktree(&args).map_err(|error| anyhow::anyhow!(error))?;
            if case == Qualification::Launch {
                *hold_after_create.borrow_mut() = Some(swarm::lock_catalog_for_tests(&catalog_config));
            }
            return Ok(dispatcher::fake_output(0, &result.to_string(), ""));
        }
        assert_eq!(host, "agent");
        assert_eq!(args[0], "qwen");
        commands_seen
            .borrow_mut()
            .push(args.iter().map(|arg| (*arg).to_owned()).collect());
        Err(anyhow::anyhow!("fixture reply lost after native start"))
    })));

    project_workspace::with_test_config(fixture.config.clone(), || {
        commands::live_sessions_override(Some(vec![attach.clone(), bad.clone()]));
        assert!(
            project_workspace::review(
                &original,
                "approve",
                &json!({}),
                &Actor::Member("lead".into())
            )
            .is_err()
        );
        let mut ineligible = original.clone();
        ineligible.members[3].session = Some(team_session(&bad));
        let refused = project_workspace::review(&ineligible, "approve", &json!({}), &Actor::Human)
            .unwrap_err();
        assert!(
            refused
                .to_string()
                .contains("no verified live Zerus Project Tools binding"),
            "{refused:#}"
        );
        let reviews =
            project_workspace::review(&original, "approve", &json!({}), &Actor::Human).unwrap();
        commands::live_sessions_override(None);
        let mut team = original.clone();
        project_workspace::apply_reviews(&mut team, &reviews).unwrap();
        let store_path = if execute { fixture.config.state.join("teams/teams.sqlite3") }
            else { scratch.path().join("teams.sqlite3") };
        let mut store = Store::open_at(&store_path, true).unwrap();
        store
            .create(
                &Uuid::new_v4().to_string(),
                &json!({}),
                team.clone(),
                Vec::new(),
            )
            .unwrap();
        assert!(!project_workspace::eligible(
            team.member("attached").unwrap(),
            &attach
        ));

        if case == Qualification::Launch {
            let lock = swarm::lock_catalog_for_tests(&fixture.config);
            dispatcher::run_step_fixture(&mut store, &team, &Step::Launch { member: "new".into() }).unwrap();
            store.end_batch().unwrap();
            drop(lock);
            let deferred = store.load(&team.id).unwrap().unwrap();
            let member = deferred.member("new").unwrap();
            assert!(member.launch_id.is_empty() && member.error.is_empty());
            assert!(captures.borrow().is_empty());
        }

        // The dispatcher commits its launch reservation before making the
        // worktree or calling the peer. An uncertain result never gets a new ID.
        state::with_test_state_root(&fixture.config.state, || {
            dispatcher::run_step_fixture(
                &mut store,
                &team,
                &Step::Launch {
                    member: "new".into(),
                },
            )
            .unwrap();
        });
        store.end_batch().unwrap();
        if case == Qualification::Launch {
            // The worktree exists, but the catalog was busy before the first
            // peer call. Reload the persisted checkout exactly as after a crash.
            drop(held_catalog.borrow_mut().take().unwrap());
            let prepared = store.load(&team.id).unwrap().unwrap();
            let member = prepared.member("new").unwrap();
            let checkout = member.project_tools_approval.as_ref().unwrap().checkout.as_ref().unwrap();
            assert!(checkout.owned());
            assert!(member.launch_id.is_empty() && member.error.is_empty());
            assert_eq!(creations.get(), 1);
            assert!(captures.borrow().is_empty());
            state::with_test_state_root(&fixture.config.state, || {
                dispatcher::run_step_fixture(&mut store, &prepared,
                    &Step::Launch { member: "new".into() }).unwrap();
            });
            store.end_batch().unwrap();
            assert_eq!(creations.get(), 1, "the retry must reuse the recorded checkout");
            assert_eq!(captures.borrow().len(), 1);
        }
        let after_launch = store.load(&team.id).unwrap().unwrap();
        let launched = after_launch.member("new").unwrap();
        assert!(!launched.launch_id.is_empty());
        assert!(
            launched.error.contains("could not be confirmed"),
            "{}",
            launched.error
        );
        let new_checkout = launched
            .project_tools_approval
            .as_ref()
            .unwrap()
            .checkout
            .as_ref()
            .unwrap();
        assert!(new_checkout.owned());
        let path = new_checkout.path().to_owned();
        assert!(
            !dispatcher::steps(&after_launch, &[], state::now())
                .iter()
                .any(|step| { matches!(step, Step::Launch { member } if member == "new") })
        );
        let mut retry = after_launch.clone();
        assert!(
            crate::state::teams::ops::fresh_session(&mut retry, "new", "retry", &mut Vec::new())
                .is_err()
        );
        let recorded = captures.borrow();
        assert_eq!(recorded.len(), 1);
        let args = &recorded[0];
        assert_eq!(Path::new(&args[1]), agent_folder);
        let at = args
            .iter()
            .position(|arg| arg == "--team-project-tools")
            .unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&args[at + 1]).unwrap(),
            json!([project, executor, receiver])
        );
        drop(recorded);
        assert!(fs::read_dir(&agent_folder).unwrap().next().is_none());
        fs::write(path.join("specimen.txt"), "New Team checkout").unwrap();
        let new = seen(
            &Uuid::new_v4().to_string(),
            "agent",
            "qwen/fixture/new",
            "new-run",
            &agent_folder,
            &launched.launch_id,
        );
        seed_native(&peer, project, &new, true);
        let local_seen = seen(
            "local-id",
            "",
            "qwen/fixture/local",
            "local-run",
            &local,
            "",
        );
        let listing = [local_seen.clone(), attach.clone(), new.clone()];

        if case == Qualification::Launch {
            let step = dispatcher::steps(&after_launch, &listing, state::now())
                .into_iter()
                .find(|step| matches!(step, Step::BindProjectTools { member, .. } if member == "new"))
                .unwrap();
            let lock = swarm::lock_catalog_for_tests(&fixture.config);
            dispatcher::run_step_fixture(&mut store, &after_launch, &step).unwrap();
            store.end_batch().unwrap();
            drop(lock);
            let deferred = store.load(&team.id).unwrap().unwrap();
            let member = deferred.member("new").unwrap();
            let Some(RunReceipt::Blocked { run, retry_at: Some(retry_at) }) = &member.project_tools_run else {
                panic!("a busy catalog blocked the member: {}", member.error);
            };
            assert_eq!(run.run_id, new.run_id);
            assert!(member.error.contains(Refusal::CatalogBusy.message()));
            assert!(!dispatcher::steps(&deferred, &listing, *retry_at as f64 - 1.0).contains(&step));
            assert!(dispatcher::steps(&deferred, &listing, *retry_at as f64).contains(&step));
            assert!(!project_workspace::eligible(member, &new));
            store.mutate(None, &team.id, None, |team, _| {
                let member = team.members.iter_mut().find(|member| member.id == "new").unwrap();
                let Some(RunReceipt::Blocked { retry_at: Some(retry_at), .. }) = &mut member.project_tools_run else {
                    panic!("the deferred run changed");
                };
                *retry_at = 0;
                Ok(Value::Null)
            }).unwrap();
        }

        for id in ["new", "attached"] {
            let stored = store.load(&team.id).unwrap().unwrap();
            let step = dispatcher::steps(&stored, &listing, state::now())
                .into_iter()
                .find(|step| matches!(step, Step::BindProjectTools { member, .. } if member == id))
                .unwrap();
            dispatcher::run_step_fixture(&mut store, &stored, &step).unwrap();
            store.end_batch().unwrap();
        }
        let admitted = store.load(&team.id).unwrap().unwrap();
        if case == Qualification::Launch {
            let mut member = admitted.member("new").unwrap().clone();
            let stage = |m: &Member| project_workspace::status_view(m).unwrap()["stage"].clone();
            assert!(project_workspace::status_view(admitted.member("local").unwrap()).is_none());
            member.seen = Some(crate::state::teams::model::MemberSeen { at: state::now(), live: true });
            assert_eq!(stage(&member), "ready");
            member.seen.as_mut().unwrap().live = false;
            assert_eq!(stage(&member), "stopped");
            member.error = Refusal::CatalogBusy.message().into();
            assert_eq!(stage(&member), "catalog");
            member.state = MemberState::Paused;
            assert_eq!(stage(&member), "paused");
            member.state = MemberState::Active;
            member.error = "The approved Team worktree changed".into();
            assert_eq!(stage(&member), "worktree");
            member.error.clear();
            member.seen = None;
            assert_ne!(stage(&member), "ready");
            member.project_tools_approval = None;
            assert_eq!(stage(&member), "setup");
        }
        assert!(project_workspace::eligible(
            admitted.member("local").unwrap(),
            &local_seen
        ));
        assert!(project_workspace::eligible(
            admitted.member("new").unwrap(),
            &new
        ));
        assert!(project_workspace::eligible(
            admitted.member("attached").unwrap(),
            &attach
        ));
        let mut stale = new.clone();
        stale.run_id = "replacement-run".into();
        assert!(!project_workspace::eligible(
            admitted.member("new").unwrap(),
            &stale
        ));
        assert_eq!(captures.borrow().len(), 1);

        if case == Qualification::Results {
            state::with_test_state_root(&fixture.config.state, || {
                review_cases::qualify(&fixture, &peer, &mut store, &team.id, &path, &prior, &new, &attach, scratch.path());
            });
            return;
        }
        if case == Qualification::Recovery {
            let replacement = seen(
                &Uuid::new_v4().to_string(),
                "agent",
                "qwen/fixture/replacement",
                "replacement-run",
                &agent_folder,
                "",
            );
            seed_native(&peer, project, &replacement, true);
            state::with_test_state_root(&fixture.config.state, || {
                recovery::qualify(&fixture, &peer, &mut store, &team.id, &path, &prior, &replacement, &listing, scratch.path());
            });
            return;
        }
        let program = scratch.path().join("agent-fixture.cmd");
        fs::write(&program, b"@echo off\r\necho fixture\r\n").unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut connection = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        connection
            .set_read_timeout(Some(Duration::from_secs(15)))
            .unwrap();
        let agent = peer.clone();
        let worker = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            peer_channel::serve_fixture(program, agent, stream.try_clone().unwrap(), stream)
        });
        let greeting = peer_channel::read_frame(&mut connection).unwrap().unwrap();
        let (lane, offer) =
            channel::offer(&fixture.config, "agent", &greeting["project_tools"]).unwrap();
        peer_channel::write_frame(&mut connection, &offer).unwrap();
        peer_channel::write_frame(&mut connection, &json!({"id":1,"args":["ls","--json"]}))
            .unwrap();
        assert_eq!(
            peer_channel::read_frame(&mut connection).unwrap().unwrap()["id"],
            1
        );
        for (native, expected) in [(&new, "New Team checkout"), (&attach, "Attached checkout")] {
            let request = make_call(
                &fixture,
                (&native.name, &native.run_id),
                "tools/call",
                json!({"name":"file_read","arguments":{"root":"primary","path":"specimen.txt"}}),
            );
            let outcome = std::thread::scope(|scope| {
                let origin =
                    scope.spawn(|| connect_run(&peer, &fixture, &request, &native.session_id));
                let frame = peer_channel::read_frame(&mut connection).unwrap().unwrap();
                let reply = lane.answer(frame["body"].clone()).unwrap();
                peer_channel::write_frame(&mut connection, &reply).unwrap();
                origin.join().unwrap().unwrap().outcome
            });
            let Outcome::Ok { result } = outcome else {
                panic!("Signed Team file read was refused")
            };
            assert!(result.to_string().contains(expected), "{result}");
        }
        if execute {
            state::with_test_state_root(&fixture.config.state, || {
                let mut exchange = |operation: &str, input: Value| {
                    let mut request = make_call(&fixture, (&new.name, &new.run_id), "tools/call", input);
                    if operation != "tools/call" {
                        request.tool = operation.into();
                        request.operation = crate::project_tool::Operation::Team;
                    }
                    request.limits.timeout_ms = MAX_MCP_TIMEOUT_MS;
                    let outcome = std::thread::scope(|scope| {
                        let origin = scope.spawn(|| connect_run(&peer, &fixture, &request, &new.session_id));
                        let frame = peer_channel::read_frame(&mut connection).unwrap().unwrap();
                        let reply = lane.answer(frame["body"].clone()).unwrap();
                        peer_channel::write_frame(&mut connection, &reply).unwrap();
                        origin.join().unwrap().unwrap().outcome
                    });
                    match outcome {
                        Outcome::Ok { result } => result,
                        Outcome::Refused { error } => panic!("Signed Team call refused: {:?}", error.code),
                    }
                };
                match case {
                    Qualification::Execution => execution::qualify(&mut store, &team.id, &fixture.root, &local, &path,
                        &listing, scratch.path(), &mut exchange),
                    Qualification::Activity => activity_cases::qualify(&fixture, &mut store, &team.id, &path,
                        &listing, scratch.path(), &mut exchange),
                    Qualification::Launch | Qualification::Recovery | Qualification::Results => unreachable!(),
                }
            });
            connection.shutdown(Shutdown::Both).unwrap();
            worker.join().unwrap().unwrap();
            return;
        }
        connection.shutdown(Shutdown::Both).unwrap();
        worker.join().unwrap().unwrap();

        // A reserved grant interrupted before its terminal receipt can only
        // read back access. A revoked or absent grant is never recreated.
        let Some(RunReceipt::Granted { run }) = &admitted.member("new").unwrap().project_tools_run
        else {
            panic!()
        };
        let interrupted = run.clone();
        change_checked(&fixture.config, project, |current| {
            let mut stored = current.unwrap();
            stored
                .scoped_grants
                .retain(|scope| scope.session.run_id != interrupted.run_id);
            Ok(stored)
        })
        .unwrap();
        store
            .mutate(None, &team.id, None, |team, _| {
                team.members
                    .iter_mut()
                    .find(|row| row.id == "new")
                    .unwrap()
                    .project_tools_run = Some(RunReceipt::Intent {
                    run: interrupted.clone(),
                    retry_at: 0,
                });
                Ok(Value::Null)
            })
            .unwrap();
        let stale = store.load(&team.id).unwrap().unwrap();
        let bind_retry = Step::BindProjectTools {
            member: "new".into(),
            run: interrupted.clone(),
        };
        let lock = swarm::lock_catalog_for_tests(&fixture.config);
        dispatcher::run_step_fixture(&mut store, &stale, &bind_retry).unwrap();
        store.end_batch().unwrap();
        drop(lock);
        let deferred = store.load(&team.id).unwrap().unwrap();
        let Some(RunReceipt::Intent { run, retry_at }) = &deferred.member("new").unwrap().project_tools_run else {
            panic!("a busy catalog lost the interrupted grant's read-only intent");
        };
        assert_eq!(run, &interrupted);
        assert!(!dispatcher::steps(&deferred, &listing, *retry_at as f64 - 1.0).contains(&bind_retry));
        store.mutate(None, &team.id, None, |team, _| {
            let member = team.members.iter_mut().find(|member| member.id == "new").unwrap();
            let Some(RunReceipt::Intent { retry_at, .. }) = &mut member.project_tools_run else {
                panic!("the interrupted binding changed");
            };
            *retry_at = 0;
            Ok(Value::Null)
        }).unwrap();
        let stale = store.load(&team.id).unwrap().unwrap();
        dispatcher::run_step_fixture(&mut store, &stale, &bind_retry).unwrap();
        store.end_batch().unwrap();
        let blocked = store.load(&team.id).unwrap().unwrap();
        assert!(!project_workspace::eligible(
            blocked.member("new").unwrap(),
            &new
        ));
        assert!(blocked.member("new").unwrap().error.contains("interrupted"));
        assert_eq!(project_workspace::status_view(blocked.member("new").unwrap()).unwrap()["stage"], "access");
        assert!(matches!(blocked.member("new").unwrap().project_tools_run,
            Some(RunReceipt::Blocked { retry_at: None, .. })));
        assert!(!load(&fixture.config, project).unwrap().unwrap().scoped_grants.iter()
            .any(|scope| scope.session.run_id == interrupted.run_id));
        store.mutate(None, &team.id, None, |team, events| {
            team.tasks.push(Task {
                id: 1,
                assignee: "new".into(),
                status: TaskStatus::Pending,
                ..Task::default()
            });
            let receipt = ops::apply(team, "retry", &json!({"task":1}),
                &Actor::Member("lead".into()), &Default::default(), events)?;
            assert_eq!(receipt["status"], "project_tools_recheck");
            assert!(team.task(1).unwrap().attempts.is_empty());
            Ok(receipt)
        }).unwrap();
        let mut resumed = new.clone();
        resumed.run_id = "resumed-run".into();
        let reviewed = store.load(&team.id).unwrap().unwrap();
        let source = &admitted.member("new").unwrap().project_tools_run;
        let mut paused = reviewed.clone();
        let member = paused.members.iter_mut().find(|member| member.id == "new").unwrap();
        member.project_tools_run = source.clone();
        member.state = MemberState::Paused;
        let retry = |team: &mut Team| {
            ops::apply(team, "retry", &json!({"task":1}), &Actor::Member("lead".into()),
                &Default::default(), &mut Vec::new()).unwrap()
        };
        assert_ne!(retry(&mut paused)["status"], "project_tools_recheck");
        assert_eq!(&paused.member("new").unwrap().project_tools_run, source);
        let mut occupied = paused.clone();
        occupied.tasks.push(Task {
            id: 2, assignee: "new".into(), status: TaskStatus::InProgress,
            attempts: vec![Attempt { member: "new".into(), ..Attempt::default() }],
            ..Task::default()
        });
        let unpause = |team: &mut Team| {
            ops::apply(team, "resume-member", &json!({"member":"new"}), &Actor::Human,
                &Default::default(), &mut Vec::new()).unwrap();
        };
        unpause(&mut occupied);
        assert_ne!(retry(&mut occupied)["status"], "project_tools_recheck");
        assert_eq!(&occupied.member("new").unwrap().project_tools_run, source);
        assert!(occupied.task(2).unwrap().open_attempt().is_some());
        unpause(&mut paused);
        assert!(matches!(&paused.member("new").unwrap().project_tools_run,
            Some(RunReceipt::Intent { run, .. }) if run == &interrupted));
        let mut deferred = reviewed.clone();
        deferred.members.iter_mut().find(|member| member.id == "new").unwrap().project_tools_run =
            Some(RunReceipt::Blocked { run: interrupted.clone(), retry_at: Some(0) });
        assert_eq!(retry(&mut deferred)["status"], "project_tools_recheck");
        for field in ["session", "conversation", "launch", "name"] {
            let mut foreign = resumed.clone();
            match field {
                "session" => foreign.session_id = Uuid::new_v4().to_string(),
                "conversation" => foreign.conversation_id = "other-conversation".into(),
                "launch" => foreign.launch_id = "other-launch".into(),
                _ => foreign.name = "qwen/fixture/unrelated".into(),
            }
            assert!(!dispatcher::steps(&reviewed, &[foreign], state::now()).iter()
                .any(|step| matches!(step, Step::BindProjectTools { member, .. } if member == "new")));
        }
        seed_native(&peer, project, &resumed, true);
        // Resume happened before the owner granted access. A failed check must
        // neither write a grant nor strand the original member on the old run.
        let step = dispatcher::steps(&reviewed, std::slice::from_ref(&resumed), state::now())
            .into_iter()
            .find(|step| matches!(step, Step::BindProjectTools { member, run }
                if member == "new" && run.run_id == resumed.run_id))
            .unwrap();
        dispatcher::run_step_fixture(&mut store, &reviewed, &step).unwrap();
        store.end_batch().unwrap();
        let refused = store.load(&team.id).unwrap().unwrap();
        assert!(matches!(&refused.member("new").unwrap().project_tools_run,
            Some(RunReceipt::Blocked { run, retry_at: None }) if run == &interrupted));
        assert!(!load(&fixture.config, project).unwrap().unwrap().scoped_grants.iter()
            .any(|scope| scope.session.run_id == resumed.run_id));
        assert!(refused.task(1).unwrap().attempts.is_empty());
        let access = Access { machine_id: receiver, name: resumed.name.clone(), run_id: resumed.run_id.clone() };
        let checkout = blocked.member("new").unwrap().project_tools_approval.as_ref().unwrap().checkout.clone();
        change_checked(&fixture.config, project, |current| {
            let mut stored = current.unwrap();
            apply_access(&fixture.config, project, &mut stored, access, checkout)?;
            Ok(stored)
        }).unwrap();
        store.mutate(None, &team.id, None, |team, events| {
            ops::apply(team, "retry", &json!({"task":1}), &Actor::Member("lead".into()),
                &Default::default(), events)
        }).unwrap();
        let reviewed = store.load(&team.id).unwrap().unwrap();
        assert!(dispatcher::steps(&reviewed, std::slice::from_ref(&resumed), state::now()).contains(&step));
        dispatcher::run_step_fixture(&mut store, &reviewed, &step).unwrap();
        store.end_batch().unwrap();
        let settled = store.load(&team.id).unwrap().unwrap();
        assert!(project_workspace::eligible(settled.member("new").unwrap(), &resumed));
        assert!(!project_workspace::eligible(settled.member("new").unwrap(), &new));
        assert!(settled.task(1).unwrap().attempts.is_empty());
        assert_eq!(captures.borrow().len(), 1);
    });
    dispatcher::set_fake_hgs(None);
    broker.join().unwrap();
}
