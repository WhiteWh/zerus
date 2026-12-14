//! Scoped Team requests arrive over the verified Project Tools connection.
use super::{
    dispatcher,
    model::{Attempt, AttemptState, Member, MemberState, Report, Task, Team, TeamStatus},
    ops::Actor,
    outbox, project_workspace,
    store::{Store, canonical_uuid},
};
use crate::{config::Config, state::project_worktrees::Checkout};
use anyhow::{Context, Result, anyhow, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use uuid::Uuid;

pub(super) fn queue_at(state: &Path, team: &Team, member: &Member) -> PathBuf {
    queue_by_id(state, &team.id, &member.id)
}

pub(crate) fn queue_by_id(state: &Path, team: &str, member: &str) -> PathBuf {
    let key = Sha256::digest(format!("{team}\n{member}"));
    state
        .join("teams")
        .join("workspace-outbox")
        .join(format!("{key:x}"))
}

pub(super) fn queue_for(team: &Team, member: &Member) -> Option<PathBuf> {
    member
        .project_tools
        .as_ref()
        .map(|_| queue_at(&super::super::state_root(), team, member))
}

pub(super) fn local_team(id: &str) -> bool {
    Store::open(false)
        .and_then(|store| store.load(id))
        .is_ok_and(|team| team.is_some())
}

// Stored atomically with the report in the normal operations ledger. No
// report body, physical checkout path or peer credentials enter the proof.
fn report_scope(team: &Team, member: &Member, attempt: &Attempt) -> Result<String> {
    let approval = member.project_tools_approval.as_ref().context("Missing worktree approval")?;
    let Some(project_workspace::RunReceipt::Granted { run }) = &member.project_tools_run else {
        return Err(anyhow!("The Team run has no verified grant"));
    };
    let work = attempt.workspace.as_ref().context("Missing report workspace")?;
    ensure!(attempt.member == member.id && approval.checkout.as_ref() == Some(&work.checkout),
        "The report worktree changed");
    let workspace = work.checkout.review_id().context("The report worktree is unavailable")?;
    Ok(super::store::digest(&json!(["team-report-v1", team.id, team.project_id,
        member.id, approval.selection.peer, run, workspace, attempt.id])))
}

fn report_revision(report: &Report) -> String {
    super::store::digest(&json!([report.at, report.text, report.structured, report.captured]))
}

fn reported_attempt<'a>(team: &'a Team, member: &Member, id: &str) -> Option<(&'a Task, &'a Attempt)> {
    team.tasks.iter().find_map(|task| {
        let latest = task.attempts.last()?;
        (task.assignee == member.id && latest.id == id && latest.member == member.id
            && latest.state == AttemptState::Reported && latest.report.is_some())
            .then_some((task, latest))
    })
}

fn check_report_edit(task: &Task, member: &Member, attempt: &str, input: &Value) -> Result<()> {
    let row = task.attempts.last().filter(|row| row.id == attempt && row.member == member.id)
        .context("The current Team attempt changed")?;
    if row.state.open() {
        ensure!(input.get("replace_report").is_none(), "There is no report to replace");
        return Ok(());
    }
    ensure!(task.status.reported() && row.state == AttemptState::Reported,
        "The report can no longer be edited");
    let report = row.report.as_ref().context("The current report is unavailable")?;
    ensure!((report.captured && input.get("replace_report").is_none())
        || input["replace_report"] == report_revision(report),
        "A report is already stored. Check team current and use its report_revision as replace_report for an intentional edit.");
    Ok(())
}

pub(super) fn recover(
    config: &Config, team: &Team, member: &Member, task: &super::model::Task,
    open: &super::model::Attempt, input: &Value,
) -> Result<Value> {
    project_workspace::active_folder(team, member, open)?;
    let binding = crate::project_tool::activity::Binding::new(config, team, member, task.id, open)
        .context("This Team attempt has no exact worktree binding")?;
    let original = input["original_request_id"].as_str().filter(|id| canonical_uuid(id))
        .context("The request needs the original request UUID")?;
    if original == open.id {
        return Ok(json!({"request_id":original,"status":match open.state {
            super::model::AttemptState::Delivered => "completed",
            _ => "unknown",
        },"task":task.id,"attempt":open.id,"delivery":open.state}));
    }
    crate::project_tool::activity::evidence(config, &binding, Uuid::parse_str(original)?)
}

pub(super) fn client(operation: &str, input: &Value, wait: bool) -> Option<Result<Value>> {
    let id = input["team"].as_str()?;
    if !matches!(operation, "run" | "commit" | "report" | "recover" | "result" | "current")
        || (operation == "current" && input.get("attempt").is_none())
        || local_team(id)
    {
        return None;
    }
    let config = Config::load().ok()?;
    let project = crate::project_tool::team_project(&config)?;
    Some((|| -> Result<Value> {
        let until = Instant::now() + Duration::from_secs(75);
        loop {
            let reply = crate::project_tool::team_request(&config, &project, operation, input)
                .map_err(|error| anyhow!(error.message))?;
            if reply["status"] == "refused" {
                return Err(anyhow!(
                    "{}",
                    reply["error"].as_str().unwrap_or("Team request refused")
                ));
            }
            if matches!(operation, "recover" | "result" | "current" | "report") || !(wait || operation == "commit")
                || !matches!(reply["status"].as_str(), Some("queued" | "running"))
                || Instant::now() >= until
            {
                return Ok(reply);
            }
            std::thread::sleep(Duration::from_secs(1));
        }
    })())
}

pub(crate) fn receive(
    config: &Config,
    project: &str,
    machine: Uuid,
    name: &str,
    run: &str,
    conversation: &str,
    checkout: &Checkout,
    operation: &str,
    input: &Value,
) -> Value {
    let result = (|| -> Result<Value> {
        let id = input["team"]
            .as_str()
            .filter(|id| canonical_uuid(id))
            .context("The request needs a Team ID")?;
        // As in local current, a read need not supply a write request ID.
        let generated;
        let request = if operation == "current" && input.get("request_id").is_none() {
            generated = Uuid::new_v4().to_string();
            generated.as_str()
        } else {
            input["request_id"].as_str().filter(|id| canonical_uuid(id))
                .context("The request needs a canonical request UUID")?
        };
        let attempt = input["attempt"]
            .as_str()
            .filter(|id| canonical_uuid(id))
            .context("The request needs an attempt ID")?;
        ensure!(
            input.get("by").is_none(),
            "Team requests act as their verified member"
        );
        let mut store = Store::open(false)?;
        let team = store.load(id)?.context("Unknown Team")?;
        ensure!(
            team.project_id == project
                && matches!(team.status, TeamStatus::Running | TeamStatus::Paused),
            "The Team is unavailable for this project"
        );
        let mut members = team.members.iter().filter(|member| {
            (operation == "result" || member.id != team.lead) && member.state != super::model::MemberState::Removed
                && member.session.as_ref().is_some_and(|session| {
                    session.name == name && session.run_id == run && session.conversation_id == conversation
                })
                && member.project_tools_approval.as_ref().is_some_and(|approval| {
                    approval.project() == project && approval.selection.peer == machine
                        && approval.checkout.as_ref() == Some(checkout)
                })
                && matches!(&member.project_tools_run,
                    Some(project_workspace::RunReceipt::Granted {run: bound})
                        if bound.name == name && bound.run_id == run && bound.conversation_id == conversation)
        });
        let member = members
            .next()
            .context("This run has no verified Team worktree access")?;
        ensure!(
            members.next().is_none(),
            "The run matches more than one Team member"
        );
        if operation == "result" {
            return super::review_results::read(&store, &team, &Actor::Member(member.id.clone()), input);
        }
        let queue = queue_at(&config.state, &team, member);
        let task = team.tasks.iter().find(|task| {
            task.open_attempt()
                .is_some_and(|found| found.id == attempt && found.member == member.id)
        });
        let reported = reported_attempt(&team, member, attempt);
        if operation == "current" {
            ensure!(input.as_object().is_some_and(|fields| fields.keys().all(|key| {
                matches!(key.as_str(), "team" | "attempt" | "request_id" | "peek")
            })) && input.get("peek").is_none_or(Value::is_boolean), "Unexpected Team current arguments");
            ensure!(team.status == TeamStatus::Running
                && member.state == MemberState::Active, "The Team handout is no longer active");
            if let Some((task, row)) = reported {
                let report = row.report.as_ref().context("Missing Team report")?;
                report_scope(&team, member, row)?;
                return Ok(json!({"status":"reported","team":id,"member":member.id,"task":task.id,
                    "attempt":attempt,"task_status":task.status,"captured":report.captured,
                    "report_revision":report_revision(report)}));
            }
            let task = task.filter(|task| task.assignee == member.id)
                .context("This run has no matching current attempt")?;
            let open = task.open_attempt().context("No open handout")?;
            project_workspace::active_folder(&team, member, open)?;
            return current_handout(&team, member, task, open, request, input);
        }
        if operation == "recover" {
            let original = input["original_request_id"].as_str().filter(|id| canonical_uuid(id))
                .context("The request needs the original request UUID")?;
            if let Some((task, row)) = reported {
                let scope = report_scope(&team, member, row)?;
                let found = store.stored_receipt(original)?.is_some_and(|receipt| {
                    receipt["request_id"] == original && receipt["team"] == id
                        && receipt["task"] == task.id && receipt["report_scope"] == scope
                });
                return Ok(if found {
                    json!({"request_id":original,"status":"completed","operation":"report",
                        "team":id,"task":task.id,"attempt":attempt})
                } else {
                    json!({"request_id":original,"status":"unknown"})
                });
            }
            let task = task.context("This run has no matching open attempt")?;
            return recover(config, &team, member, task, task.open_attempt().unwrap(), input);
        }
        if operation == "report" {
            let selected = task.or_else(|| reported.map(|(task, _)| task))
                .filter(|task| input["task"] == task.id)
                .context("This run has no matching current attempt to report")?;
            let row = selected.attempts.last().filter(|row| row.id == attempt)
                .context("The current Team attempt changed")?;
            let scope = report_scope(&team, member, row)?;
            if let Some(receipt) = store.receipt(request, input)? {
                ensure!(receipt["team"] == id && receipt["task"] == selected.id
                    && receipt.get("report_scope").is_none_or(|saved| saved == &scope),
                    "The original report belongs to another Team run");
                return Ok(receipt);
            }
            check_report_edit(selected, member, attempt, input)?;
            if input["interim"] != true {
                ensure!(
                    outbox::running_all(&queue)
                        .iter()
                        .all(|(_, claim)| claim["attempt"] != attempt)
                        && outbox::queued_runs(&queue, &member.id)
                            .iter()
                            .all(|(entry, _)| entry["attempt"] != attempt),
                    "Wait for this attempt's Team runs before reporting"
                );
            }
            let actor = Actor::Member(member.id.clone());
            store = Store::open(true)?;
            return dispatcher::with_git_answers(
                || super::ops::prefetch_git(&team, "report", input, &actor),
                || {
                    store.mutate(Some((request, input)), &team.id, None, |current, events| {
                        let fresh = current.member(&member.id).context("The Team member changed")?;
                        ensure!(matches!(current.status, TeamStatus::Running | TeamStatus::Paused)
                            && fresh.state == member.state && fresh.session == member.session
                            && fresh.project_tools_run == member.project_tools_run
                            && fresh.project_tools_approval == member.project_tools_approval
                            && fresh.project_tools == member.project_tools
                            && current.project_id == team.project_id,
                            "The Team report binding changed");
                        let task = current.task(selected.id).context("The Team task changed")?;
                        check_report_edit(task, fresh, attempt, input)?;
                        ensure!(task.attempts.last().and_then(|last| last.workspace.as_ref()) == row.workspace.as_ref(),
                            "The Team report worktree changed");
                        let mut receipt = super::ops::apply(
                            current,
                            "report",
                            input,
                            &actor,
                            &Default::default(),
                            events,
                        )?;
                        if input["interim"] != true && receipt["status"] != "stale" {
                            receipt["report_scope"] = json!(scope);
                        }
                        Ok(receipt)
                    })
                },
            );
        }
        let (template, args) = match operation {
            "run" => (
                input["template"]
                    .as_str()
                    .context("The request needs a Team template")?,
                input["args"].clone(),
            ),
            "commit" => (
                "git-commit",
                json!({"message":input["message"],"paths":input["paths"]}),
            ),
            _ => return Err(anyhow!("Unsupported Team operation")),
        };
        let envelope = json!({"op":"run","request_id":request,"team":team.id,"member":member.id,
            "attempt":attempt,"template":template,"args":args,
            "run":run,"workspace":checkout.review_id()});
        if let Some(existing) = result(&queue, request, &envelope)? {
            return Ok(existing);
        }
        let task = task.context("This run has no matching open attempt")?;
        let open = task.open_attempt().unwrap();
        ensure!(team.status == TeamStatus::Running, "The Team is paused");
        let folder = project_workspace::active_folder(&team, member, open)?;
        let folder = Path::new(&folder);
        let binding = crate::project_tool::activity::Binding::new(config, &team, member, task.id, open)
            .context("This scoped Team run has no exact attempt binding")?;
        let request_id = Uuid::parse_str(request)?;
        if let Err(error) = super::templates::plan(template, &args, folder) {
            crate::project_tool::activity::observe(config, Some(&binding), request_id, template,
                "blocked", &error.to_string(), crate::project_tool::activity::Observation::TeamTemplate);
            return Err(error);
        }
        crate::project_tool::activity::observe(config, Some(&binding), request_id, template, "cleared", "", crate::project_tool::activity::Observation::TeamTemplate);
        // Use the same full-test gate as the local Team path. The normal
        // checkout configuration controls which templates and args are valid.
        let consume = super::commands::full_test_run(template, &args)
            && super::commands::check_full_run(&team, folder)?;
        if consume {
            super::commands::consume_full_run(&team)?;
        }
        let mut request_body = envelope.clone();
        request_body["task"] = json!(task.id);
        enqueue(&queue, request, &envelope, &request_body, || {
            crate::project_tool::activity::admit_template(&config.state, &binding, request_id, template)
        })?;
        Ok(
            json!({"status":"queued","request_id":request,"note":"Ask again with the same request_id to read the result"}),
        )
    })();
    result.unwrap_or_else(|error| json!({"status":"refused","request_id":input["request_id"],"error":format!("{error:#}")}))
}

/// Only the immutable handout stored under this attempt, never the whole
/// inbox. A read receipt is independent of the native delivery receipt.
fn current_handout(
    team: &Team, member: &Member, task: &super::model::Task, open: &super::model::Attempt,
    request: &str, input: &Value,
) -> Result<Value> {
    use super::{commands, working};
    let peek = input["peek"] == true;
    let scope = open.workspace.as_ref().context("Missing handout workspace")?;
    let mut store = Store::open(!peek)?;
    let read = |db: &rusqlite::Connection, current: &Team| -> Result<Value> {
        let row = current.member(&member.id).context("Member no longer present")?;
        ensure!(current.status == TeamStatus::Running && current.project_id == team.project_id
            && row.state == member.state && row.session == member.session
            && row.project_tools_approval == member.project_tools_approval
            && row.project_tools_run == member.project_tools_run
            && row.project_tools == member.project_tools
            && current.task(task.id).is_some_and(|candidate| {
                candidate.assignee == member.id && candidate.open_attempt().is_some_and(|active| {
                    active.id == open.id && active.member == member.id && active.workspace == open.workspace
                })
            }), "The active worktree assignment changed");
        let message = working::by_request(db, &open.id)?
            .filter(|m| m.team == team.id && m.to == member.id && m.kind == "hand_out"
                && m.expires > super::super::now() && m.text.len() <= working::TEXT_LIMIT)
            .context("The original Team handout is unavailable")?;
        let mut view = commands::current_view(current, &member.id)?;
        ensure!(view["attempt"] == open.id && view["task"] == task.id, "The current attempt changed");
        view["member"] = json!(member.id);
        view["starting_commit"] = json!(scope.starting_commit);
        view["branch"] = json!(scope.branch);
        view["messages"] = json!([message.value()]);
        view["read"] = Value::Null;
        Ok(view)
    };
    if peek {
        let snapshot = store.load(&team.id)?.context("Unknown Team")?;
        return read(store.connection(), &snapshot);
    }
    store.mutate_working(&team.id, |tx, current, events| {
        let mut view = read(tx, current)?;
        let id = view["messages"][0]["id"].as_str().context("Missing handout identity")?.to_owned();
        let marked = commands::read_messages(tx, current, &member.id, &[id], "current", request, events)?;
        if !marked.is_empty() {
            working::refresh(tx, current, &member.id, super::super::now())?;
        }
        view["read"] = json!({"read":marked, "request_id":request, "via":"current"});
        Ok(view)
    })
}

fn intent_path(queue: &Path, id: &str) -> PathBuf {
    queue.join(format!("{id}.intent"))
}

pub(super) fn live_tail(queue: &Path, id: &str) -> PathBuf {
    queue.join(format!("{id}.live.json"))
}

pub(crate) fn observation(queue: &Path, id: &str) -> Value {
    if let Some(result) = outbox::read_marker(&outbox::result_path(queue, id)) {
        return result;
    }
    if let Some(marker) = outbox::read_marker(&outbox::running_path(queue, id)) {
        let owner = marker["pid"].as_u64().and_then(|pid| u32::try_from(pid).ok())
            .zip(marker["birth"].as_str());
        let status = match owner {
            Some((pid, birth)) if crate::platform::process_identity(pid).is_some_and(|owner| owner.birth == birth) =>
                "running",
            Some(_) => "unknown",
            None if marker["started"].as_f64().is_some_and(|start| super::super::now() - start < 30.0) =>
                "queued",
            None => "unknown",
        };
        let saved = outbox::read_marker(&live_tail(queue,id)).unwrap_or_default();
        return json!({"status":status, "started":marker["started"], "tail":saved["tail"],"request_id":id});
    }
    if outbox::request(queue, id).is_some() {
        return json!({"status":"queued"});
    }
    json!({"status":"unknown","error":"The Team request has no confirmed outcome"})
}

fn result(queue: &Path, id: &str, envelope: &Value) -> Result<Option<Value>> {
    let path = intent_path(queue, id);
    if !path.try_exists()? {
        return Ok(None);
    }
    let original = outbox::read_marker(&path).context("The Team request receipt is unconfirmed")?;
    ensure!(
        original == *envelope,
        "This Team request UUID belongs to different work"
    );
    let mut observed = observation(queue, id);
    observed["request_id"] = json!(id);
    Ok(Some(observed))
}

fn enqueue(
    queue: &Path, id: &str, envelope: &Value, request: &Value, record: impl FnOnce() -> Result<()>,
) -> Result<()> {
    crate::platform::owner_only_dir(queue)?;
    ensure!(
        crate::platform::verify_private(queue, crate::platform::Private::Directory)?,
        "The scoped Team queue could not be secured"
    );
    let mut intent = crate::platform::no_follow(crate::platform::private_open(
        fs::OpenOptions::new().write(true).create_new(true),
    ))
    .open(intent_path(queue, id))
    .context("This Team request is already reserved")?;
    serde_json::to_writer(&mut intent, envelope)?;
    intent.flush()?;
    intent.sync_all()?;
    record()?;
    outbox::push(queue, request)?;
    Ok(())
}
