use super::*;
use crate::state::teams::{
    merge_queue,
    model::{
        BranchPerTask, Dependency, DependencyKind, PipelineRun, PipelineStage, Task, TaskStatus,
    },
    ops, outbox, pipeline, stages, templates, test_queue,
};
use std::collections::BTreeSet;

const CHECK: &str = r#"
version = 1
[[template]]
id = "verify-workspace"
summary = "Verify the checkout marker"
program = "python"
args = ["-I", "-B", "verify-workspace.py", "{expected}"]
timeout_secs = 15
[[template.params]]
name = "expected"
kind = "identifier"
required = true
"#;

fn source(path: &Path, label: &str) {
    fs::create_dir_all(path.join(".zerus")).unwrap();
    fs::write(path.join(".zerus/tests.toml"), CHECK).unwrap();
    fs::write(path.join("scope-probe.txt"), label).unwrap();
    fs::write(
        path.join("verify-workspace.py"),
        r#"import sys
from pathlib import Path
value = Path("scope-probe.txt").read_text().strip()
assert value == sys.argv[1], value
print("verified workspace " + value)
"#,
    )
    .unwrap();
}

pub(super) fn mutate(store: &mut Store, team_id: &str, op: &str, body: Value, actor: Actor) -> Value {
    let saved = store.load(team_id).unwrap().unwrap();
    dispatcher::with_git_answers(
        || ops::prefetch_git(&saved, op, &body, &actor),
        || {
            store.mutate(None, team_id, None, |team, events| {
                ops::apply(team, op, &body, &actor, &BTreeSet::new(), events)
            })
        },
    )
    .unwrap()
}

pub(super) fn attempt(
    store: &mut Store,
    team_id: &str,
    task: u32,
    member: &str,
) -> crate::state::teams::model::Attempt {
    let team = store.load(team_id).unwrap().unwrap();
    dispatcher::run_step_fixture(
        store,
        &team,
        &Step::HandOut {
            task,
            member: member.into(),
        },
    )
    .unwrap();
    store.end_batch().unwrap();
    let saved = store.load(team_id).unwrap().unwrap();
    let row = saved.task(task).unwrap();
    row.open_attempt()
        .unwrap_or_else(|| panic!("task {task} did not start: {:?}", row.waits))
        .clone()
}

fn run_pending(store: &mut Store, team_id: &str, seen: &[Seen]) {
    let team = store.load(team_id).unwrap().unwrap();
    dispatcher::execute_team_requests_fixture(store, &team, seen).unwrap();
    store.end_batch().unwrap();
}

fn integrate(store: &mut Store, team_id: &str, task: u32) {
    let database = test_queue::TestStore::open(false).unwrap();
    let at = state::now();
    let mut team = store.load(team_id).unwrap().unwrap();
    let mut events = Vec::new();
    let original = team
        .task(task)
        .unwrap()
        .merge
        .as_ref()
        .expect("accepted work entered the merge queue")
        .commit
        .clone();
    assert!(merge_queue::step(&mut team, &database, at, &mut events, &[], &[]).unwrap());
    assert!(
        merge_queue::landed(&team, &original),
        "ordinary queue did not land {original}"
    );
    store
        .mutate(None, team_id, None, |saved, _| {
            *saved = team;
            Ok(Value::Null)
        })
        .unwrap();
}

fn review(store: &mut Store, team_id: &str, worktree: &Path, revision: &str, verdict: &str) {
    let saved = store.load(team_id).unwrap().unwrap();
    let prepared = stages::prepare(&saved, 2).unwrap();
    assert_eq!(Path::new(&prepared.folder), worktree);
    assert_eq!(prepared.commit, revision);
    let granted = store
        .mutate(None, team_id, None, |team, _| {
            Ok(json!(pipeline::give_stage(team, 2, "local")?))
        })
        .unwrap();
    mutate(
        store,
        team_id,
        "report",
        json!({"task":2,"attempt":granted,"verdict":verdict,
        "text":if verdict == "return" { "Revise the workspace fixture" } else { "Exact revision checked" }}),
        Actor::Member("local".into()),
    );
}

pub(super) fn qualify(
    store: &mut Store,
    team_id: &str,
    integration: &Path,
    local: &Path,
    remote: &Path,
    listing: &[Seen],
    scratch: &Path,
    exchange: &mut impl FnMut(&str, Value) -> Value,
) {
    dispatcher::set_fake_hgs(Some(Box::new(|_, args, _| {
        if args == ["--help"] {
            return Ok(dispatcher::fake_output(0, "Fixture native launcher", ""));
        }
        assert_eq!(args[0], "send");
        Ok(dispatcher::fake_output(0, r#"{"status":"submitted"}"#, ""))
    })));
    git(integration, &["config", "user.name", "Fixture"]);
    git(
        integration,
        &["config", "user.email", "fixture@example.invalid"],
    );
    source(local, "local");
    source(remote, "remote");
    templates::settings_override(Some(scratch.join("approved-templates.json")));
    struct ResetTemplates;
    impl Drop for ResetTemplates {
        fn drop(&mut self) {
            templates::settings_override(None);
        }
    }
    let _reset = ResetTemplates;
    let template = templates::project_listed(local).unwrap();
    templates::accept_project(&[template[0]["hash"].as_str().unwrap().into()]).unwrap();

    store
        .mutate(None, team_id, None, |team, _| {
            team.settings.base_branch = "main".into();
            team.settings.integration_folder = integration.display().to_string();
            team.settings.branch_per_task = Some(BranchPerTask {
                template: "fixture/{team8}/{member}-{id}".into(),
            });
            team.tasks = vec![
                Task {
                    id: 1,
                    title: "Local predecessor".into(),
                    assignee: "local".into(),
                    status: TaskStatus::Pending,
                    ..Task::default()
                },
                Task {
                    id: 2,
                    title: "Scoped remote rework".into(),
                    description: "Read the assigned fixture only. ".repeat(180),
                    assignee: "new".into(),
                    status: TaskStatus::Pending,
                    deps: vec![Dependency {
                        task: 1,
                        kind: DependencyKind::Hard,
                    }],
                    pipeline_run: Some(PipelineRun {
                        id: "fixture-review".into(),
                        name: "Fixture review".into(),
                        stages: vec![PipelineStage {
                            kind: "review".into(),
                            member: "local".into(),
                            ..PipelineStage::default()
                        }],
                        max_rounds: 3,
                        folder: "hold".into(),
                        accept: "lead".into(),
                        round: 1,
                        ..PipelineRun::default()
                    }),
                    ..Task::default()
                },
            ];
            Ok(Value::Null)
        })
        .unwrap();

    let first = attempt(store, team_id, 1, "local");
    fs::write(local.join("predecessor.txt"), "accepted").unwrap();
    let committed = crate::state::teams::commands::commit_in_team(
        &store.load(team_id).unwrap().unwrap(),
        "local",
        &json!({"team":team_id,"attempt":first.id,"request_id":Uuid::new_v4(),
            "message":"Fixture predecessor","paths":["predecessor.txt"]}),
    )
    .unwrap();
    let predecessor = committed["sha"].as_str().unwrap().to_owned();
    let local_check = Uuid::new_v4().to_string();
    outbox::push(
        local,
        &json!({"op":"run","request_id":local_check,"team":team_id,"member":"local",
        "task":1,"attempt":first.id,"template":"verify-workspace","args":{"expected":"local"}}),
    )
    .unwrap();
    run_pending(store, team_id, listing);
    let result = outbox::result(local, &local_check).unwrap();
    assert_eq!(result["exit"], 0, "{result}");
    assert!(
        result["tail"]
            .as_str()
            .unwrap()
            .contains("verified workspace local")
    );
    mutate(
        store,
        team_id,
        "report",
        json!({"task":1,"attempt":first.id,"text":"Local test passed"}),
        Actor::Member("local".into()),
    );
    mutate(store, team_id, "accept", json!({"task":1}), Actor::Human);
    integrate(store, team_id, 1);

    let dirty_path = remote.join("specimen.txt");
    let before = fs::read(&dirty_path).unwrap();
    fs::write(&dirty_path, "dirty fixture").unwrap();
    // This file started as a modified tracked file in the #28 fixture.
    let team = store.load(team_id).unwrap().unwrap();
    let refused = dispatcher::prepare_branch(&team, 2, "new").unwrap();
    assert_eq!(refused.result, "refused", "{refused:?}");
    assert_eq!(fs::read_to_string(&dirty_path).unwrap(), "dirty fixture");
    git(remote, &["restore", "--", "specimen.txt"]);
    assert_ne!(before, fs::read(&dirty_path).unwrap());

    let remote_first = attempt(store, team_id, 2, "new");
    let route = remote_first.workspace.as_ref().unwrap();

    // Follow the same signed peer channel as file_read, with no local Team
    // database on the agent side and no model request.
    use crate::state::teams::working;
    let saved = working::by_request(store.connection(), &remote_first.id).unwrap().unwrap();
    assert!(saved.text.len() > 5208);
    let other = Uuid::new_v4().to_string();
    store.mutate_working(team_id, |tx, _, _| {
        working::post(tx, team_id, &working::NewMessage {
            request_id: &other, by: "lead", to: "new", kind: "message",
            urgency: working::Urgency::Normal, text: "Unrelated queued note",
        }, state::now())?;
        Ok(())
    }).unwrap();
    let lookup = json!({"team":team_id, "attempt":remote_first.id});
    for invalid in [
        json!({"team":team_id,"attempt":first.id}),
        json!({"team":Uuid::new_v4(),"attempt":remote_first.id}),
        json!({"team":team_id,"attempt":remote_first.id,"by":"human"}),
        json!({"team":team_id,"attempt":remote_first.id,"member":"local"}),
        json!({"team":team_id,"attempt":remote_first.id,"peek":"false"}),
        json!({"team":team_id,"attempt":other}),
    ] {
        let denied = exchange("current", invalid);
        assert_eq!(denied["status"], "refused", "{denied}");
        assert!(denied.get("messages").is_none());
    }
    let mut inspect = lookup.clone();
    inspect["peek"] = json!(true);
    let preview = exchange("current", inspect);
    assert_eq!(preview["messages"][0]["text"], saved.text, "{preview}");
    assert!(working::by_request(store.connection(), &remote_first.id).unwrap().unwrap().read_at.is_none());
    for round in 0..2 {
        let view = exchange("current", lookup.clone());
        assert_eq!(view["member"], "new", "{view}");
        assert_eq!(view["task"], 2);
        assert_eq!(view["attempt"], remote_first.id);
        assert_eq!(view["report"]["attempt"], remote_first.id);
        assert_eq!(view["report"]["team"], team_id);
        assert_eq!(view["branch"], route.branch);
        assert_eq!(view["starting_commit"], route.starting_commit);
        assert_eq!(view["messages"].as_array().unwrap().len(), 1);
        assert_eq!(view["messages"][0]["request_id"], remote_first.id);
        assert_eq!(view["messages"][0]["text"], saved.text);
        assert_eq!(view["read"]["read"].as_array().unwrap().len(), 1 - round);
    }
    assert!(working::by_request(store.connection(), &other).unwrap().unwrap().read_at.is_none());
    assert_eq!(route.checkout.path(), remote);
    assert_eq!(
        fs::read_to_string(remote.join("predecessor.txt")).unwrap(),
        "accepted"
    );
    git(
        remote,
        &["merge-base", "--is-ancestor", &predecessor, "HEAD"],
    );
    let run = Uuid::new_v4().to_string();
    let test = json!({"request_id":run,"team":team_id,"attempt":remote_first.id,
        "template":"verify-workspace","args":{"expected":"remote"}});
    assert_eq!(exchange("run", test.clone())["status"], "queued");
    let mut changed = test.clone();
    changed["args"]["expected"] = json!("local");
    assert_eq!(exchange("run", changed)["status"], "refused");
    run_pending(store, team_id, listing);
    let result = exchange("run", test);
    assert_eq!(result["exit"], 0, "{result}");
    assert_eq!(result["workspace_revision"], route.starting_commit);
    assert!(
        result["tail"]
            .as_str()
            .unwrap()
            .contains("verified workspace remote")
    );

    fs::write(remote.join("specimen.txt"), "uncommitted input").unwrap();
    let dirty_check = json!({"request_id":Uuid::new_v4(),"team":team_id,"attempt":remote_first.id,
        "template":"verify-workspace","args":{"expected":"remote"}});
    assert_eq!(exchange("run", dirty_check.clone())["status"], "queued");
    run_pending(store, team_id, listing);
    let result = exchange("run", dirty_check);
    assert_eq!(result["exit"], 0, "{result}");
    assert_eq!(result["workspace_dirty"], true, "{result}");
    assert!(result.get("workspace_revision").is_none(), "{result}");
    git(remote, &["restore", "--", "specimen.txt"]);

    fs::write(remote.join("change.txt"), "first review").unwrap();
    let commit = json!({"request_id":Uuid::new_v4(),"team":team_id,"attempt":remote_first.id,
        "message":"First review revision","paths":["change.txt"]});
    assert_eq!(exchange("commit", commit.clone())["status"], "queued");
    run_pending(store, team_id, listing);
    let committed = exchange("commit", commit);
    assert_eq!(committed["exit"], 0, "{committed}");
    let first_sha = git(remote, &["rev-parse", "HEAD"]);
    let submission = json!({"request_id":Uuid::new_v4(),"team":team_id,"task":2,
        "attempt":remote_first.id,"text":"Remote worktree check passed"});
    let report = exchange("report", submission.clone());
    assert_eq!(report["stage"], "review", "{report}");
    let recover_report = |original: &Value| json!({"request_id":Uuid::new_v4(),"team":team_id,
        "attempt":remote_first.id,"original_request_id":original});
    let observed = exchange("current", lookup.clone());
    assert_eq!(observed["status"], "reported", "{observed}");
    assert_eq!(observed["attempt"], remote_first.id);
    assert_eq!(observed["task_status"], "in_review");
    assert!(observed.get("messages").is_none() && observed.get("report").is_none());
    let recovered = exchange("recover", recover_report(&submission["request_id"]));
    assert_eq!(recovered["status"], "completed", "{recovered}");
    assert_eq!(recovered["operation"], "report");
    assert_eq!(recovered["request_id"], submission["request_id"]);
    assert_eq!(exchange("recover", recover_report(&json!(Uuid::new_v4())))["status"], "unknown");
    assert_eq!(exchange("report", submission.clone()), report);
    let mut edit = submission.clone();
    edit["request_id"] = json!(Uuid::new_v4());
    edit["text"] = json!("Deliberately corrected report");
    assert_eq!(exchange("report", edit.clone())["status"], "refused");
    edit["replace_report"] = observed["report_revision"].clone();
    assert_eq!(exchange("report", edit.clone())["stage"], "review");
    let latest = exchange("current", lookup.clone());
    assert_ne!(latest["report_revision"], observed["report_revision"]);
    edit["request_id"] = json!(Uuid::new_v4());
    assert_eq!(exchange("report", edit)["status"], "refused");
    let saved = store.load(team_id).unwrap().unwrap();
    let saved_report = saved.task(2).unwrap().attempts.last().unwrap().report.as_ref().unwrap();
    assert_eq!(saved_report.text, "Deliberately corrected report");
    assert_eq!(saved_report.replaced.len(), 1);
    review(store, team_id, remote, &first_sha, "return");

    let rework = attempt(store, team_id, 2, "new");
    assert_eq!(exchange("current", lookup)["status"], "refused");
    let updated = exchange("current", json!({"team":team_id,"attempt":rework.id}));
    assert_eq!(updated["messages"][0]["request_id"], rework.id, "{updated}");
    let reopened = rework.workspace.as_ref().unwrap();
    assert_eq!(reopened.checkout, route.checkout);
    assert_eq!(reopened.branch, route.branch);
    assert_eq!(reopened.starting_commit, first_sha);
    let old = git(remote, &["rev-parse", "HEAD"]);
    git(remote, &["switch", "--detach", &old]);
    let wrong = exchange(
        "run",
        json!({"request_id":Uuid::new_v4(),"team":team_id,"attempt":rework.id,
        "template":"verify-workspace","args":{"expected":"remote"}}),
    );
    assert_eq!(wrong["status"], "refused", "{wrong}");
    git(remote, &["switch", &reopened.branch]);

    fs::write(remote.join("change.txt"), "reviewed revision").unwrap();
    let example = json!({"request_id":Uuid::new_v4(),"team":team_id,"attempt":rework.id,
        "message":"Reviewed revision","paths":["change.txt"]});
    assert_eq!(exchange("commit", example.clone())["status"], "queued");
    run_pending(store, team_id, listing);
    assert_eq!(exchange("commit", example)["exit"], 0);
    let final_sha = git(remote, &["rev-parse", "HEAD"]);
    let final_check = json!({"request_id":Uuid::new_v4(),"team":team_id,"attempt":rework.id,
        "template":"verify-workspace","args":{"expected":"remote"}});
    assert_eq!(exchange("run", final_check.clone())["status"], "queued");
    run_pending(store, team_id, listing);
    let result = exchange("run", final_check);
    assert_eq!(result["exit"], 0, "{result}");
    assert_eq!(result["workspace_revision"], final_sha);
    let report = exchange(
        "report",
        json!({"request_id":Uuid::new_v4(),"team":team_id,"task":2,
        "attempt":rework.id,"text":"Rework completed on the same worktree"}),
    );
    assert_eq!(report["stage"], "review", "{report}");
    review(store, team_id, remote, &final_sha, "pass");
    mutate(store, team_id, "accept", json!({"task":2}), Actor::Human);
    integrate(store, team_id, 2);
    assert_eq!(
        fs::read_to_string(integration.join("change.txt")).unwrap(),
        "reviewed revision"
    );
    git(
        integration,
        &["merge-base", "--is-ancestor", &final_sha, "HEAD"],
    );

    let saved = store.load(team_id).unwrap().unwrap();
    let task = saved.task(2).unwrap();
    let receipt = task.attempts.last().unwrap().workspace.clone().unwrap();
    let marker = scratch.join("scope-moved");
    fs::rename(remote, &marker).unwrap();
    fs::create_dir(remote).unwrap();
    let wrong = crate::state::teams::model::MergeEntry {
        workspace: Some(receipt),
        folder: remote.display().to_string(),
        commit: final_sha,
        ..Default::default()
    };
    assert!(
        matches!(merge_queue::merge(integration.to_str().unwrap(),&wrong,"stale fixture",&[]),
        merge_queue::Merged::Failed(error) if error.contains("worktree"))
    );
}
