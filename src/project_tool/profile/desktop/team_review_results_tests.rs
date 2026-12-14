use super::execution::{attempt, mutate};
use super::recovery::{ok, team_call, tool, Link};
use super::*;
use crate::state::teams::{
    model::{MemberSeen, PipelineRun, PipelineStage, Task, TaskStatus},
    pipeline,
};

fn output_folder(checkout: &Path) {
    fs::create_dir_all(checkout.join("exports")).unwrap();
    fs::write(
        checkout.join("review-fixture.py"),
        r#"
from pathlib import Path
value = Path("../review.txt").read_bytes()
Path("review.bin").write_bytes(b"\x00" + value)
print("review worker: " + value.decode(), flush=True)
"#,
    )
    .unwrap();
}

pub(super) fn prepare_profile(fixture: &Fixture) {
    output_folder(&fixture.root);
    let python = platform::canonical(platform::which("python").unwrap()).unwrap();
    change_checked(&fixture.config, &fixture.signer.project.id, |current| {
        let stored = current.unwrap();
        let mut profile = json!(stored.profile);
        profile["extra_roots"]["output"] = json!(fixture.root.join("exports"));
        profile["cli"]["verify-output"] = json!({"root":"output","executable":python,
            "args":["-I","-B","-u",fixture.root.join("review-fixture.py")],
            "timeout_seconds":20,"artifacts":["review.bin"]});
        serde_json::from_value::<Profile>(profile)
            .unwrap()
            .prepare_edit(stored.machine_id, stored)
    })
    .unwrap();
}

fn commit(folder: &Path, text: &str) -> String {
    fs::write(folder.join("review.txt"), text).unwrap();
    git(folder, &["add", "--", "review.txt"]);
    git(
        folder,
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
            "Fixture review",
        ],
    );
    git(folder, &["rev-parse", "HEAD"])
}

fn output_job(link: &mut Link, fixture: &Fixture, peer: &Config, producer: &Seen) -> String {
    let request = Uuid::new_v4();
    let start = tool(
        fixture,
        producer,
        "job_start",
        json!({"job":"verify-output","request_id":request,"args":{}}),
    );
    let _ = ok(link.call(fixture, peer, producer, &start, false));
    let until = Instant::now() + Duration::from_secs(16);
    loop {
        let poll = make_call(
            fixture,
            (&producer.name, &producer.run_id),
            "tools/call",
            json!({"name":"job_status","arguments":{"request_id":request}}),
        );
        let value = ok(link.call(fixture, peer, producer, &poll, false));
        let text = value["result"]["content"][0]["text"].as_str().unwrap();
        let status: Value = serde_json::from_str(text).unwrap();
        if status["status"] == "completed" {
            assert_eq!(status["artifacts"][0]["path"], "review.bin");
            assert!(status.get("team_review").is_none());
            return status["job_id"].as_str().unwrap().to_owned();
        }
        assert!(
            Instant::now() < until
                && matches!(status["status"].as_str(), Some("accepted" | "running")),
            "{status}"
        );
        std::thread::sleep(Duration::from_millis(40));
    }
}

pub(super) fn qualify(
    fixture: &Fixture,
    peer: &Config,
    store: &mut Store,
    id: &str,
    producer_checkout: &Path,
    qa_checkout: &Path,
    producer: &Seen,
    qa: &Seen,
    scratch: &Path,
) {
    git(producer_checkout, &["restore", "--", "specimen.txt"]);
    output_folder(producer_checkout);
    output_folder(qa_checkout);
    fs::write(qa_checkout.join("exports/review.bin"), b"QA shadow").unwrap();
    store
        .mutate(None, id, None, |team, _| {
            team.tasks.push(Task {
                id: 1,
                title: "Review registered output".into(),
                assignee: "new".into(),
                status: TaskStatus::Pending,
                pipeline_run: Some(PipelineRun {
                    id: "fixture-review".into(),
                    name: "Fixture QA".into(),
                    folder: "hold".into(),
                    accept: "lead".into(),
                    stages: vec![PipelineStage {
                        kind: "review".into(),
                        member: "attached".into(),
                        ..PipelineStage::default()
                    }],
                    max_rounds: 3,
                    round: 1,
                    ..PipelineRun::default()
                }),
                ..Task::default()
            });
            for member in &mut team.members {
                member.seen = Some(MemberSeen {
                    live: true,
                    at: state::now(),
                });
                member.seen_activity = "idle".into();
            }
            Ok(Value::Null)
        })
        .unwrap();
    dispatcher::set_fake_hgs(Some(Box::new(|_, args, _| {
        if args == ["--help"] {
            return Ok(dispatcher::fake_output(0, "Native fixture", ""));
        }
        assert_eq!(args[0], "send");
        Ok(dispatcher::fake_output(0, r#"{"status":"submitted"}"#, ""))
    })));
    let launched = attempt(store, id, 1, "new");
    let original = commit(producer_checkout, "first reviewed artifact");
    let program = scratch.join("review-peer.cmd");
    fs::write(&program, "@echo off\r\necho fixture\r\n").unwrap();
    let mut link = Link::open(fixture, peer, &program);
    let job = output_job(&mut link, fixture, peer, producer);
    let result = Uuid::new_v4().to_string();
    let report = |attempt: &str, job: &str, result: &str| {
        team_call(
            fixture,
            producer,
            "report",
            json!({"team":id,"task":1,"attempt":attempt,"request_id":result,"text":"Review the declared artifact","result_job":job}),
        )
    };
    // The executor committed the report, but its reply never reached the
    // reporter. Reconnect and prove the outcome without another submission.
    assert!(link.call(fixture, peer, producer, &report(&launched.id, &job, &result), true).is_err());
    link.close();
    let mut link = Link::open(fixture, peer, &program);
    let recovery = |member: &Seen| team_call(fixture, member, "recover", json!({
        "team":id,"attempt":launched.id,"request_id":Uuid::new_v4(),"original_request_id":result
    }));
    let foreign = ok(link.call(fixture, peer, qa, &recovery(qa), false));
    assert_eq!(foreign["status"], "refused", "{foreign}");
    let reported = ok(link.call(fixture, peer, producer, &recovery(producer), false));
    assert_eq!(reported["status"], "completed", "{reported}");
    assert_eq!(reported["operation"], "report");
    assert_eq!(reported["request_id"], result);

    let select = |attempt: &str, result: &str, kind: &str| {
        let mut input = json!({"team":id,"task":1,"attempt":attempt,"result":result,
            "request_id":Uuid::new_v4(),"kind":kind});
        if kind == "artifact" {
            input["artifact"] = json!("review.bin");
        }
        input
    };
    let read = |link: &mut Link, input: Value| {
        let call = team_call(fixture, qa, "result", input);
        ok(link.call(fixture, peer, qa, &call, false))
    };
    assert_eq!(
        read(&mut link, select(&launched.id, &result, "artifact"))["status"],
        "refused"
    );
    let stage = store
        .mutate(None, id, None, |team, _| {
            Ok(json!(pipeline::give_stage(team, 1, "attached")?))
        })
        .unwrap();
    let owner_diff =
        commands::review_result_fixture(&select(&launched.id, &result, "diff")).unwrap();
    assert_eq!(owner_diff["revision"], original);
    assert!(owner_diff["text"]
        .as_str()
        .unwrap()
        .contains("+first reviewed artifact"));
    let log = read(&mut link, select(&launched.id, &result, "log"));
    assert!(log["text"]
        .as_str()
        .unwrap()
        .contains("review worker: first reviewed artifact"));
    let evidence = read(&mut link, select(&launched.id, &result, "artifact"));
    assert_eq!(
        STANDARD
            .decode(evidence["data_base64"].as_str().unwrap())
            .unwrap(),
        b"\0first reviewed artifact"
    );
    assert_eq!(
        fs::read(qa_checkout.join("exports/review.bin")).unwrap(),
        b"QA shadow"
    );
    let own_write = tool(fixture, qa, "file_create", json!({
        "root":"primary","path":"exports/qa-note.txt","text":"QA checkout only",
    }));
    let _ = ok(link.call(fixture, peer, qa, &own_write, false));
    assert!(!producer_checkout.join("exports/qa-note.txt").exists());
    assert_eq!(fs::read_to_string(qa_checkout.join("exports/qa-note.txt")).unwrap(), "QA checkout only");
    let mut wrong_path = select(&launched.id, &result, "artifact");
    wrong_path["artifact"] = json!("../exports/review.bin");
    assert_eq!(read(&mut link, wrong_path)["status"], "refused");
    assert_eq!(
        read(
            &mut link,
            select(&Uuid::new_v4().to_string(), &result, "artifact")
        )["status"],
        "refused"
    );

    mutate(
        store,
        id,
        "report",
        json!({"task":1,"attempt":stage,"verdict":"return",
        "text":"Revise the fixture artifact"}),
        Actor::Member("attached".into()),
    );
    let rework = attempt(store, id, 1, "new");
    assert_ne!(rework.id, launched.id);
    assert_eq!(
        rework.workspace.as_ref().unwrap().checkout,
        launched.workspace.as_ref().unwrap().checkout
    );
    let revision = commit(producer_checkout, "second reviewed artifact");
    let wrong_report = ok(link.call(
        fixture,
        peer,
        producer,
        &report(&rework.id, &job, &Uuid::new_v4().to_string()),
        false,
    ));
    assert_eq!(wrong_report["status"], "refused", "{wrong_report}");
    let new_job = output_job(&mut link, fixture, peer, producer);
    let stale =
        commands::review_result_fixture(&select(&launched.id, &result, "artifact")).unwrap_err();
    assert!(
        stale
            .to_string()
            .contains("original artifact is unavailable"),
        "{stale}"
    );
    let unchanged =
        commands::review_result_fixture(&select(&launched.id, &result, "diff")).unwrap();
    assert_eq!(unchanged["text"], owner_diff["text"]);
    let new_result = Uuid::new_v4().to_string();
    let _ = ok(link.call(
        fixture,
        peer,
        producer,
        &report(&rework.id, &new_job, &new_result),
        false,
    ));
    let evidence =
        commands::review_result_fixture(&select(&rework.id, &new_result, "artifact")).unwrap();
    assert_eq!(evidence["revision"], revision);
    assert_eq!(
        STANDARD
            .decode(evidence["data_base64"].as_str().unwrap())
            .unwrap(),
        b"\0second reviewed artifact"
    );
    let link_file = producer_checkout.join(".git");
    let displaced = producer_checkout.join("displaced-git-link");
    fs::rename(&link_file, &displaced).unwrap();
    let stale = commands::review_result_fixture(&select(&rework.id, &new_result, "artifact"));
    fs::rename(displaced, link_file).unwrap();
    assert!(stale.unwrap_err().to_string().contains("worktree"));
    link.close();
}
