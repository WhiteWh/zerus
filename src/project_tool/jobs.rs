//! Paired project job recipes and durable, exact-run job receipts.
use super::*;
use serde_json::json;

pub(in crate::project_tool) mod ledger;
mod recipe;
pub(crate) mod review;
#[cfg(test)]
mod tests;
pub(crate) use ledger::Worker;
pub(super) use recipe::Recipe;
pub(crate) use recipe::{batch_path, LaunchKind, Plan};

pub(super) const START: &str = "job_start";
const LIST: &str = "job_list";
const STATUS: &str = "job_status";
const CANCEL: &str = "job_cancel";
pub(super) const TOOL_COUNT: usize = 4;

pub(super) fn is_tool(name: &str) -> bool {
    matches!(name, LIST | START | STATUS | CANCEL)
}

pub(super) fn mutates(name: &str) -> bool {
    matches!(name, START | CANCEL)
}

pub(super) fn request_id(value: &Value) -> Decision<Uuid> {
    let text = value.as_str().ok_or(Refusal::InvalidRequest)?;
    Uuid::parse_str(text)
        .ok()
        .filter(|id| !id.is_nil() && id.to_string() == text)
        .ok_or(Refusal::InvalidRequest)
}

pub(super) fn descriptors<'a>(
    recipes: impl Iterator<Item = (&'a String, &'a Recipe)>,
) -> Vec<registration::Tool> {
    let names: Vec<_> = recipes.map(|(name, _)| name).collect();
    let id = json!({"type":"string","format":"uuid"});
    let lookup = json!({"type":"object","properties":{"job_id":id,"request_id":id},
        "oneOf":[{"required":["job_id"]},{"required":["request_id"]}],"additionalProperties":false});
    let mut tools = Vec::new();
    if !names.is_empty() {
        tools.push(registration::Tool::new(
            LIST,
            "List registered jobs, typed arguments, and declared artifact paths.",
            json!({"type":"object","properties":{"after":{"type":"string"}},"additionalProperties":false}),
        ));
        tools.push(registration::Tool::new(START, "Start a registered job. Reuse the request UUID to recover the original job.",
            json!({"type":"object","properties":{"job":{"type":"string","enum":names},
                "request_id":id,"args":{"type":"object"}},"required":["job","request_id","args"],"additionalProperties":false})));
    }
    tools.push(registration::Tool::new(
        STATUS,
        "Read the original job's status, bounded log, result and checked artifacts.",
        lookup.clone(),
    ));
    tools.push(registration::Tool::new(
        CANCEL,
        "Request cancellation of the job owned by this exact run.",
        lookup,
    ));
    tools
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Start {
    job: String,
    request_id: String,
    args: Value,
}

impl Start {
    fn digest(&self) -> String {
        let mut envelope = json!([self.job, self.args]);
        envelope.sort_all_objects();
        format!(
            "{:x}",
            <Sha256 as sha2::Digest>::digest(envelope.to_string().as_bytes())
        )
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Page {
    after: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Target {
    job_id: Option<String>,
    request_id: Option<String>,
}

pub(super) fn execute(
    config: &Config,
    stored: &profile::Stored,
    call: ApprovedCall<'_>,
) -> Decision<Value> {
    let mut db = ledger::open(&config.state)?;
    match call.tool {
        LIST => {
            let page: Page = serde_json::from_value(call.arguments.clone())
                .map_err(|_| Refusal::InvalidRequest)?;
            if page
                .after
                .as_deref()
                .is_some_and(|name| !registration::valid_name(name))
            {
                return Err(Refusal::InvalidRequest);
            }
            stored.describe_jobs(page.after.as_deref(), call.max_bytes)
        }
        START => {
            let command: Start = serde_json::from_value(call.arguments.clone())
                .map_err(|_| Refusal::InvalidRequest)?;
            let id = request_id(&json!(command.request_id))?;
            if id != call.request_id {
                return Err(Refusal::InvalidRequest);
            }
            let digest = command.digest();
            if let Some(job) = ledger::owned(&db, &call, id, true)? {
                return if job.digest == digest {
                    job.status(&db)
                } else {
                    Err(Refusal::DuplicateRequest)
                };
            }
            let binding = activity::for_call(config, &call)?;
            if stored.unavailable().jobs.contains(&command.job) {
                let reason = if stored.unavailable().inline_python.contains(&command.job) {
                    "Standalone inline Python is available only in the original project checkout"
                } else {
                    "The registration cannot be resolved in this worktree"
                };
                activity::observe(config, binding.as_ref(), call.request_id, &command.job, "blocked", reason, activity::Observation::RegisteredJob);
                if stored.unavailable().inline_python.contains(&command.job) {
                    return Ok(json!({"job":command.job,"status":"configuration_unavailable",
                        "code":"inline_python_worktree",
                        "error":"Standalone inline Python is available only in the original project checkout"}));
                }
                return Ok(json!({"job":command.job,"status":"configuration_unavailable",
                    "error":"The registration cannot be resolved in this worktree"}));
            }
            let recipe = stored
                .job_recipe(&command.job)
                .ok_or(Refusal::ToolNotGranted)?;
            let (path, identity) = stored.job_root(&recipe.root)?;
            let plan = recipe.plan(path, identity, &command.args)?;
            activity::observe(config, binding.as_ref(), call.request_id, &command.job, "cleared", "", activity::Observation::RegisteredJob);
            let (job, first) =
                ledger::admit(&mut db, &call, &command.job, &digest, plan.timeout_seconds, binding)?;
            if first {
                let session = json!({"name":call.session.name,"run_id":call.session.run_id,
                    "conversation_id":call.session.conversation_id,"machine_id":call.session.machine_id});
                if let Err(_error) = state::builds::start_registered(
                    &config.state,
                    job.id,
                    &command.job,
                    session,
                    &plan,
                ) {
                    #[cfg(test)]
                    eprintln!("Registered fixture runner launch: {_error}");
                    // Admission is durable. An uncertain worker launch can
                    // never authorize another start with this request ID.
                    let _ = ledger::finish(
                        &db,
                        &job.id.to_string(),
                        &json!({"status":"unknown","error":"The detached job could not be confirmed"}),
                    );
                }
            }
            ledger::owned(&db, &call, job.id, false)?
                .ok_or(Refusal::OutcomeUnknown)?
                .status(&db)
        }
        STATUS | CANCEL => {
            let target: Target = serde_json::from_value(call.arguments.clone())
                .map_err(|_| Refusal::InvalidRequest)?;
            let (value, by_request) = match (target.job_id, target.request_id) {
                (Some(value), None) => (value, false),
                (None, Some(value)) => (value, true),
                _ => return Err(Refusal::InvalidRequest),
            };
            let id = request_id(&json!(value))?;
            let job = ledger::owned(&db, &call, id, by_request)?.ok_or(Refusal::ToolNotGranted)?;
            if call.tool == CANCEL {
                job.cancel(&db)?;
                return ledger::owned(&db, &call, id, by_request)?
                    .ok_or(Refusal::LocalUnavailable)?
                    .status(&db);
            }
            job.status(&db)
        }
        _ => Err(Refusal::InvalidRequest),
    }
}
