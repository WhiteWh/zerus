//! Read-only Team report evidence. The producer's checkout and job identity
//! come from its receipts. The reviewer supplies only result identifiers.
use super::{
    model::{Attempt, StageState, Task, Team},
    ops::Actor,
    store::{canonical_uuid, Store},
};
use crate::project_tool::jobs::review;
use anyhow::{anyhow, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::Path;
use uuid::Uuid;

const DIFF_BYTES: usize = 64 * 1024;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub(crate) struct ReportResult {
    pub(crate) id: String,
    revision: String,
    base: String,
    branch: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    diff_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    job: Option<Job>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
struct Job {
    id: Uuid,
    root: String,
    artifacts: Vec<review::Artifact>,
}

fn diff(folder: &str, base: &str, head: &str) -> Option<String> {
    if !super::project_workspace::revision(base) || !super::project_workspace::revision(head) {
        return None;
    }
    super::dispatcher::bounded_git_text(
        folder,
        &["diff", "--no-ext-diff", "--no-textconv", "--no-color", "--no-renames",
            "--src-prefix=a/", "--dst-prefix=b/", base, head, "--"],
        DIFF_BYTES,
    )
}

pub(super) fn prefetch_diff(team: &Team, task: u32, attempt: &str, head: &str) {
    if let Some(work) = team.task(task)
        .and_then(|task| task.attempts.iter().find(|row| row.id == attempt))
        .and_then(|attempt| attempt.workspace.as_ref())
    {
        if let Some(folder) = work.checkout.path().to_str() {
            let _ = diff(folder, &work.starting_commit, head);
        }
    }
}

fn registered_job(
    team: &Team,
    task: u32,
    attempt: &Attempt,
    id: Uuid,
) -> Result<(review::JobResult, String)> {
    let work = attempt
        .workspace
        .as_ref()
        .context("This attempt has no verified worktree")?;
    let workspace = work
        .checkout
        .review_id()
        .context("The worktree receipt is unavailable")?;
    review::receipt(
        &crate::state::state_root(),
        id,
        &team.id,
        task,
        &attempt.member,
        &attempt.id,
        &team.project_id,
        &workspace,
        work.checkout.path(),
    )
}

pub(super) fn attach(
    team: &Team,
    task: u32,
    attempt: &str,
    head: &str,
    input: &Value,
) -> Result<Option<ReportResult>> {
    let selected_job = input
        .get("result_job")
        .map(|job| {
            job.as_str()
                .filter(|id| canonical_uuid(id))
                .context("Result job needs a registered job UUID")
                .and_then(|id| Uuid::parse_str(id).map_err(Into::into))
        })
        .transpose()?;
    let found = team
        .task(task)
        .and_then(|task| task.attempts.iter().find(|row| row.id == attempt));
    let Some((attempt, work)) =
        found.and_then(|attempt| Some((attempt, attempt.workspace.as_ref()?)))
    else {
        ensure!(
            selected_job.is_none(),
            "Result jobs require a verified Team worktree"
        );
        return Ok(None);
    };
    let id = input["request_id"].as_str().filter(|id| canonical_uuid(id));
    if head.is_empty() || id.is_none() {
        ensure!(
            selected_job.is_none(),
            "A result job needs an exact report revision and request ID"
        );
        return Ok(None);
    }
    let job = selected_job
        .map(|id| -> Result<Job> {
            let (proof, _) = registered_job(team, task, attempt, id)?;
            ensure!(
                proof.revision == head,
                "The registered job used a different revision from this report"
            );
            Ok(Job {
                id,
                root: proof.root,
                artifacts: proof.artifacts,
            })
        })
        .transpose()?;
    Ok(Some(ReportResult {
        id: id.unwrap().into(),
        revision: head.into(),
        base: work.starting_commit.clone(),
        branch: work.branch.clone(),
        diff_sha256: work.checkout.path().to_str()
            .and_then(|folder| diff(folder, &work.starting_commit, head))
            .map(|text| format!("{:x}", Sha256::digest(text.as_bytes()))),
        job,
    }))
}

fn may_read(
    team: &Team,
    task: &Task,
    attempt: &Attempt,
    result: &ReportResult,
    actor: &Actor,
) -> bool {
    if actor.reviews(team, &attempt.member) {
        return true;
    }
    let Actor::Member(id) = actor else {
        return false;
    };
    team.member(id)
        .is_some_and(|member| member.state != super::model::MemberState::Removed)
        && attempt
            .report
            .as_ref()
            .and_then(|report| report.result.as_ref())
            == Some(result)
        && task
            .pipeline_run
            .as_ref()
            .and_then(|pipeline| pipeline.open_run())
            .is_some_and(|run| {
                run.state == StageState::Delivered && run.member == *id && run.attempt == attempt.n
            })
}

pub(super) fn read(store: &Store, team: &Team, actor: &Actor, input: &Value) -> Result<Value> {
    let task_id = input["task"]
        .as_u64()
        .and_then(|id| u32::try_from(id).ok())
        .context("The result needs a task ID")?;
    let attempt_id = input["attempt"]
        .as_str()
        .filter(|id| canonical_uuid(id))
        .context("The result needs an attempt UUID")?;
    let wanted = input["result"]
        .as_str()
        .filter(|id| canonical_uuid(id))
        .context("The result needs its report UUID")?;
    let task: Task = serde_json::from_value(store.task(&team.id, task_id)?)?;
    let attempt = task
        .attempts
        .iter()
        .find(|attempt| attempt.id == attempt_id)
        .context("The original Team attempt is unavailable")?;
    let report = attempt
        .report
        .as_ref()
        .context("This attempt has no report")?;
    let found = report
        .result
        .iter()
        .chain(report.replaced.iter().filter_map(|old| old.result.as_ref()))
        .find(|evidence| evidence.id == wanted)
        .context("The original report result is unavailable")?;
    ensure!(
        may_read(team, &task, attempt, found, actor),
        "This session is not authorized to review the result"
    );
    let work = attempt
        .workspace
        .as_ref()
        .context("This attempt has no verified worktree")?;
    let folder = work.historical_folder(&team.folder)?;
    let envelope = json!({"status":"ok","team":team.id,"task":task_id,"attempt":attempt.id,
        "result":found.id,"revision":found.revision,"base":found.base});
    let mut response = envelope;
    match input["kind"].as_str() {
        Some("diff") => {
            let expected = found.diff_sha256.as_ref().context("The original diff could not be recorded within the review limit")?;
            let text = diff(&folder, &found.base, &found.revision).context("The original diff is unavailable")?;
            ensure!(format!("{:x}", Sha256::digest(text.as_bytes())) == *expected,
                "The diff no longer matches the original report");
            response["text"] = json!(text);
        }
        Some("log" | "artifact") => {
            let job = found
                .job
                .as_ref()
                .context("No registered job is attached to this report")?;
            let (proof, log) = registered_job(team, task_id, attempt, job.id)?;
            ensure!(
                proof.revision == found.revision
                    && proof.root == job.root
                    && proof.artifacts == job.artifacts,
                "The original registered job receipt changed"
            );
            if input["kind"] == "log" {
                response["text"] = json!(log);
            } else {
                let path = input["artifact"]
                    .as_str()
                    .context("Choose a declared artifact")?;
                let artifact = job
                    .artifacts
                    .iter()
                    .find(|artifact| artifact.path == path)
                    .context("This artifact is not attached to the report")?;
                let bytes = proof.artifact(Path::new(&folder), artifact)?;
                response["artifact"] = json!(artifact);
                response["data_base64"] = json!(STANDARD.encode(bytes));
            }
        }
        _ => return Err(anyhow!("Choose diff, log or artifact")),
    }
    Ok(response)
}
