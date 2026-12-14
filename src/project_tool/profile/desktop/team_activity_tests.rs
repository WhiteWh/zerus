use super::*;
use crate::project_tool::activity;
use crate::state::teams::{
    model::{MemberSeen, Task, TaskStatus},
    owner_waiting, templates,
};

fn tool(name: &str, arguments: Value) -> Value {
    json!({"name":name,"arguments":arguments})
}

fn result(wire: Value) -> Value {
    serde_json::from_str(
        wire["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_else(|| panic!("Missing tool result: {wire}")),
    )
    .unwrap()
}

fn wait<T>(mut read: impl FnMut() -> Option<T>) -> T {
    let until = Instant::now() + Duration::from_secs(8);
    loop {
        if let Some(value) = read() {
            return value;
        }
        assert!(
            Instant::now() < until,
            "the scoped project activity did not settle"
        );
        std::thread::sleep(Duration::from_millis(35));
    }
}

pub(super) fn qualify(
    fixture: &Fixture,
    store: &mut Store,
    team_id: &str,
    remote: &Path,
    seen: &[Seen],
    scratch: &Path,
    exchange: &mut (impl FnMut(&str, Value) -> Value + Send),
) {
    let state = &fixture.config.state;
    let project = &fixture.signer.project.id;
    let root = &fixture.root;
    let _stop = StopTeamApplication(remote);
    let python = platform::canonical(platform::which("python").unwrap()).unwrap();
    let application = application_python(fixture, &python);
    let image = application.file_name().unwrap().to_str().unwrap();
    let program = root.join("team_activity_fixture.py");
    let binding = root.join("Fixture.project");
    for dir in [root.as_path(), remote] {
        fs::write(
            dir.join("team_activity_fixture.py"),
            include_str!("team_activity_fixture.py"),
        )
        .unwrap();
        fs::write(dir.join("Fixture.project"), "project fixture").unwrap();
    }
    change_checked(&fixture.config, project, |current| {
        let stored = current.unwrap();
        let mut profile = json!(stored.profile);
        profile["cli"]["compile"] = json!({"root":"primary","executable":python,
            "args":["-I","-B","-u",program,"run"],"timeout_seconds":40});
        profile["mcp"]["lifecycle"] = json!({"root":"primary","transport":{"kind":"stdio",
            "command":python,"args":["-I","-B","-u",program,"provider"]}});
        profile["applications"]["workbench"] = json!({"root":"primary","executable":application,
            "args":["-I","-B","-u",program,"application",binding],
            "binding":"Fixture.project","process_name":image,"mode":"headless",
            "probe":{"executable":python,"args":["-I","-B","-u",program,"probe"]},
            "actions":{"close":{"server":"lifecycle","tool":"close_native"}}});
        let profile: Profile = serde_json::from_value(profile).unwrap();
        profile.prepare_edit(stored.machine_id, stored)
    })
    .unwrap();

    git(remote, &["restore", "--", "specimen.txt"]);
    store
        .mutate(None, team_id, None, |team, _| {
            team.tasks.push(Task {
                id: 1,
                title: "Observe scoped work".into(),
                assignee: "new".into(),
                status: TaskStatus::Pending,
                ..Task::default()
            });
            let member = team
                .members
                .iter_mut()
                .find(|member| member.id == "new")
                .unwrap();
            member.seen = Some(MemberSeen {
                live: true,
                at: state::now(),
            });
            member.seen_activity = "idle".into();
            Ok(Value::Null)
        })
        .unwrap();
    dispatcher::set_fake_hgs(Some(Box::new(|_, args, _| {
        if args == ["--help"] {
            return Ok(dispatcher::fake_output(0, "Fixture native launcher", ""));
        }
        assert_eq!(args[0], "send");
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
    let member = team.member("new").unwrap();
    let attempt = &team.task(1).unwrap().open_attempt().unwrap().id;
    let request = Uuid::new_v4();
    let run = tool(
        "job_start",
        json!({"job":"compile","request_id":request,"args":{}}),
    );
    let accepted = result(exchange("tools/call", run.clone()));
    let id = Uuid::parse_str(accepted["job_id"].as_str().unwrap()).unwrap();
    let view = || activity::view(state, &team).unwrap();
    let running = wait(|| {
        let jobs = view();
        let row = &jobs["jobs"][0];
        (row["status"] == "running"
            && row["tail"]
                .as_str()
                .is_some_and(|line| line.contains("Registered remote build log")))
        .then(|| row.clone())
    });
    assert_eq!(running["attempt"], *attempt);
    assert_eq!(running["run"], member.session.as_ref().unwrap().run_id);
    assert_eq!(running["task"], 1);
    assert_eq!(running["checkout"], json!(remote));
    assert!(running["tail"].as_str().unwrap().len() <= 4000);
    assert_eq!(running["cancellable"], true);

    let builds = activity::builds(state, &team);
    let build = &builds["new"];
    assert_eq!(build["request_id"], request.to_string());
    assert_eq!(build["job_id"], id.to_string());
    assert_eq!(
        state::session_state::member_state_with_project_activity(member, Some(build), None).0,
        "build"
    );
    let mut busy = member.clone();
    busy.seen_activity = "busy".into();
    assert_eq!(
        state::session_state::member_state_with_project_activity(&busy, Some(build), None).0,
        "working"
    );
    assert!(activity::cancel(state, team_id, &Uuid::new_v4().to_string(), id).is_err());
    activity::cancel(state, team_id, attempt, id).unwrap();
    wait(|| {
        let rows = view();
        (rows["jobs"][0]["status"] == "cancelled").then_some(())
    });
    assert!(activity::builds(state, &team).is_empty());
    busy.seen_activity = "idle".into();
    busy.services
        .push(crate::state::teams::model::MemberService {
            name: "fixture service".into(),
            command: "fixture service".into(),
            since: state::now(),
        });
    assert!(matches!(
        state::session_state::member_state_with_project_activity(&busy, None, None).0,
        "cooling" | "cold"
    ));
    let original = result(exchange("tools/call", run));
    assert_eq!(original["job_id"], id.to_string());
    assert_eq!(view()["jobs"].as_array().unwrap().len(), 1);

    fs::create_dir_all(remote.join(".zerus")).unwrap();
    fs::write(
        remote.join(".zerus/tests.toml"),
        r#"
version = 1
[[template]]
id = "check-activity"
summary = "Check the scoped template receipt"
program = "python"
args = ["-I", "-B", "team_activity_fixture.py", "template"]
timeout_secs = 15
"#,
    )
    .unwrap();
    templates::settings_override(Some(scratch.join("activity-templates.json")));
    struct ClearSettings;
    impl Drop for ClearSettings {
        fn drop(&mut self) {
            templates::settings_override(None);
        }
    }
    let _clear = ClearSettings;
    let choices = templates::project_listed(remote).unwrap();
    let unavailable = exchange(
        "run",
        json!({"request_id":Uuid::new_v4(),"team":team_id,"attempt":attempt,
        "template":"check-activity","args":{}}),
    );
    assert_eq!(unavailable["status"], "refused");
    let blockers = view();
    assert_eq!(blockers["blockers"][0]["attempt"], *attempt);
    assert_eq!(blockers["blockers"][0]["status"], "blocked");
    templates::accept_project(&[choices[0]["hash"].as_str().unwrap().into()]).unwrap();
    let queued = exchange(
        "run",
        json!({"request_id":Uuid::new_v4(),"team":team_id,"attempt":attempt,
        "template":"check-activity","args":{}}),
    );
    assert_eq!(queued["status"], "queued", "{queued}");
    std::thread::scope(|scope| {
        let reader = scope.spawn(|| {
            wait(|| {
                let snapshot = activity::view(state, &team).unwrap();
                snapshot["jobs"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|row| {
                        row["kind"] == "template"
                            && row["status"] == "running"
                            && row["tail"]
                                .as_str()
                                .is_some_and(|tail| tail.contains("Scoped Team template log"))
                    })
                    .then_some(())
            });
            fs::write(remote.join("finish-template"), "").unwrap();
        });
        dispatcher::execute_team_requests_fixture(store, &team, seen).unwrap();
        reader.join().unwrap();
    });
    let rows = view();
    let template = rows["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["kind"] == "template")
        .unwrap();
    assert_eq!(template["exit"], 0);
    assert_eq!(template["cancellable"], false);
    assert!(
        template["tail"]
            .as_str()
            .unwrap()
            .contains("Scoped Team template log")
    );

    let start = result(exchange(
        "tools/call",
        tool("app_start", json!({"application":"workbench"})),
    ));
    assert!(
        matches!(start["status"].as_str(), Some("starting" | "ready")),
        "{start}"
    );
    wait(|| {
        let value = result(exchange(
            "tools/call",
            tool("app_status", json!({"application":"workbench"})),
        ));
        (value["ready"] == true).then_some(())
    });
    fs::write(remote.join("wrong-instance"), "").unwrap();
    let wrong = result(exchange(
        "tools/call",
        tool("app_status", json!({"application":"workbench"})),
    ));
    assert_eq!(wrong["status"], "wrong_project");
    let rows = view();
    assert_eq!(rows["blockers"][0]["status"], "blocked");
    assert_eq!(rows["blockers"][0]["attempt"], *attempt);
    assert_eq!(rows["blockers"][0]["reason"], wrong["error"]);
    assert!(
        owner_waiting::items(std::slice::from_ref(&team), state::now())
            .iter()
            .all(|row| row["kind"] != "project_confirmation")
    );
    fs::remove_file(remote.join("wrong-instance")).unwrap();
    assert_eq!(
        result(exchange(
            "tools/call",
            tool("app_status", json!({"application":"workbench"}))
        ))["ready"],
        true
    );
    assert!(view()["blockers"].as_array().unwrap().is_empty());

    std::thread::scope(|scope| {
        let close = scope.spawn(|| {
            exchange(
                "tools/call",
                tool("mcp_9_lifecycle_r_close_native", json!({})),
            )
        });
        wait(|| remote.join("wrong-token-emitted").is_file().then_some(()));
        assert!(view()["blockers"].as_array().unwrap().is_empty());
        fs::write(remote.join("emit-confirmation"), "").unwrap();
        let owner_item = wait(|| {
            owner_waiting::items(std::slice::from_ref(&team), state::now())
                .into_iter()
                .find(|row| row["kind"] == "project_confirmation")
        });
        assert_eq!(owner_item["detail"]["attempt"], *attempt);
        assert_eq!(owner_item["detail"]["checkout"], json!(remote));
        assert_eq!(owner_item["detail"]["label"], "workbench");
        assert_eq!(
            state::session_state::member_state_with_project_activity(
                &busy,
                Some(build),
                Some(&owner_item["detail"])
            )
            .0,
            "user"
        );
        fs::write(remote.join("approval-response"), "fixture owner allowed").unwrap();
        let completed = close.join().unwrap();
        assert!(
            completed["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("confirmation accepted")
        );
    });
    assert!(view()["blockers"].as_array().unwrap().is_empty());
    store
        .mutate(None, team_id, None, |team, _| {
            team.task_mut(1).unwrap().open_attempt_mut().unwrap().state =
                crate::state::teams::model::AttemptState::Revoked;
            Ok(Value::Null)
        })
        .unwrap();
    let closed = store.load(team_id).unwrap().unwrap();
    assert!(activity::builds(state, &closed).is_empty());
    let historical = activity::view(state, &closed).unwrap();
    assert!(
        historical["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .all(|job| job["attempt"] == *attempt)
    );
}
