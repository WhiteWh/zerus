//! The native Zerus advisor pilot. Each requester can bind one owner-selected
//! advisor session, with the identity verified at selection time. This module
//! records each consultation as an advisory
//! fact on the requester's managed task. The private wait journal stays
//! transport evidence; these records are the authoritative consultation
//! metadata. Advisory only: a record changes no stage, settles no wait and
//! satisfies no verdict. See
//! docs/superpowers/specs/2026-12-08-advisor-design.md.
use super::*;
use crate::state::advisor_settings;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::OpenOptions,
    io::Read,
    path::Path,
};
use zerus_replica::advisor::{consultation_message, Consultation, Outcome};
use zerus_replica::execution::{CurrentAttempt, ManagedIdentity, Phase};

const LOCK: &str = "advisor-binding.lock";
const LIMIT: u64 = 16 * 1024;
/// An 8,000-scalar summary can use 96,000 bytes as JSON surrogate pairs.
pub(crate) const CONSULT_JSON_LIMIT: u64 = 128 * 1024;
/// The pilot's per-field cap on a consultation summary: 8,000 characters.
const SUMMARY_CHARS: usize = 8_000;
/// The bound on the checkpoint name and the wait ID.
const NAME_BOUND: usize = 128;
/// The pilot deadline: 30 minutes to a first verdict, after which the manual
/// continuation path applies. An open wait past it is no longer consulting
/// evidence. The reservation persists this bound with the wait so the wait
/// journal's own settlement (`hgs wait finish`) enforces it: a result after the
/// deadline is a late fact, never a clean settlement.
pub(crate) const CONSULTING_DEADLINE_SECS: f64 = 30.0 * 60.0;
pub(crate) const TURN_LABEL: &str = "advisor session-turn";
pub(crate) const TURN_DEADLINE_SECS: f64 = 120.0;
const ASK_WHEN_USEFUL: &str = "Seek an independent opinion for a consequential decision, genuine uncertainty, or a review that could change the result. Skip routine work and any request for advice received from another session. Share only a short question and the minimum relevant context, without credentials or raw transcripts. Review the reply critically and keep ownership of the work.";
/// The bound on one waiter's open-wait read.
const CONSULTING_BOUND: i64 = 32;
const SUPPORTED: bool = cfg!(any(target_os = "linux", target_os = "macos"));

/// The advisor identity as verified when the binding was selected. A
/// consultation record keeps this exact identity; a later reselection or a
/// rename never rewrites history.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Advisor {
    name: String,
    #[serde(skip)]
    journal_name: String,
    session_id: String,
    agent: String,
    account: String,
    run: String,
    conversation: String,
    /// The `zerus://session?...` reference of this exact binding, kept so the
    /// interface can show and resolve the connection it named.
    #[serde(default)]
    reference: String,
}

/// The immutable selection for one requesting session. Local configuration.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    id: String,
    machine: String,
    at: i64,
    authorized_by: Actor,
    advisor: Advisor,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Configure {
    Status { requester: Option<String> },
    Prepare,
    /// Read-only: verify a reference and report the advisor identity with its
    /// live state, without writing the binding. The bounded resolution the
    /// interface uses on selection and on display.
    Resolve { reference: String },
    /// Read-only: the in-flight consultation evidence of one waiter — the
    /// open waits of the journal for that exact waiter, bounded, each with
    /// its state, acknowledgement, label and producer. The Advisor field
    /// restores `consulting` from this, never from a generic acknowledgement.
    Consulting { requester: String, run: String, conversation: String },
    Select { requester: String, reference: String },
    Clear { requester: String },
    Replace { advisor: String, reference: String, revision: String },
}

/// One consultation's request, read from stdin. The summary is the intended
/// consultation input; the record keeps only its immutable digest, never the
/// body. The outcome is the fact of what happened to the consultation.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConsultRequest {
    checkpoint: String,
    #[serde(default)]
    summary: String,
    wait_id: String,
    outcome: String,
    #[serde(default)]
    delivery_request_id: Option<String>,
}

fn bounded(reader: impl Read, limit: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(fail)?;
    if bytes.len() as u64 > limit {
        return Err(fail("The advisor request exceeds its byte limit."));
    }
    Ok(bytes)
}

fn one_line(value: &str, what: &str) -> Result<()> {
    if value.trim().is_empty() {
        return Err(fail(format!("the {what} is empty")));
    }
    if value.chars().count() > NAME_BOUND || value.chars().any(char::is_control) {
        return Err(fail(format!("the {what} exceeds its bound")));
    }
    Ok(())
}

fn require_session_id(id: &str) -> Result<&str> {
    if !crate::state::session_id::canonical(id) {
        return Err(fail("An advisor setting requires a durable session ID."));
    }
    Ok(id)
}

fn binding(settings: &advisor_settings::Store, requester: &str) -> Result<Option<Binding>> {
    let Some(value) = settings.binding(require_session_id(requester)?).map_err(fail)? else {
        return Ok(None);
    };
    parse_binding(&value).map(Some)
}

fn parse_binding(value: &str) -> Result<Binding> {
    if value.len() as u64 > LIMIT {
        return Err(fail("The advisor binding exceeds its byte limit."));
    }
    let parsed: Binding = serde_json::from_str(value).map_err(fail)?;
    if !zerus_replica::ids::is_uuid(&parsed.id)
        || !zerus_replica::ids::is_uuid(&parsed.machine)
        || parsed.at <= 0
        || !crate::state::session_id::canonical(&parsed.advisor.session_id)
        || parsed.advisor.name.trim().is_empty()
        || parsed.advisor.agent.trim().is_empty()
    {
        return Err(fail("Invalid advisor binding."));
    }
    Ok(parsed)
}

fn with_lock<T>(config: &Config, action: impl FnOnce() -> Result<T>) -> Result<T> {
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(config.state.join(LOCK))
        .map_err(fail)?;
    let _lock = crate::platform::FileLock::exclusive(lock).map_err(fail)?;
    action()
}

fn parse_outcome(value: &str) -> Result<Outcome> {
    Ok(match value {
        "consulted" => Outcome::Consulted,
        "unavailable" => Outcome::Unavailable,
        "cancelled" => Outcome::Cancelled,
        "late" => Outcome::Late,
        _ => return Err(fail("the outcome must be consulted, unavailable, cancelled or late")),
    })
}

/// The immutable digest of one consultation input: SHA-256 of its exact
/// summary text, as the native receipts digest their requests. Crate-visible so
/// the wait journal compares a retried reservation against the input the
/// original admission committed to, without re-admitting the operation.
pub(crate) fn input_digest(summary: &str) -> String {
    format!("{:x}", Sha256::digest(summary.as_bytes()))
}

/// The current time in the seconds the wait journal's `created_at` carries.
fn now_secs() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

/// The session Activity projection of one recorded consultation: the notice
/// the CLI writes into the requester's own activity journal, naming both sides
/// with their exact identity — the requesting session and the advisor session.
/// The managed task record stays the authoritative consultation metadata; this
/// is its Activity projection, so it is advisory only, best-effort, and changes
/// no stage or settles no wait. The notice identity is stable for this exact
/// consultation fact, so a repeated projection of the same fact never reads as
/// a second one. Extracted so its wire format — the seconds `at` the transcript
/// multiplies by 1,000, the bare outcome word the shared label switch matches,
/// and both identities — is tested from the production constructor, and
/// crate-visible so the Activity read-path fixtures build their notice through
/// this constructor rather than a hand-written shape.
pub(crate) fn consultation_notice(consultation: &Consultation, caller: &Value, at_secs: f64) -> Value {
    let outcome = consultation.outcome.as_str();
    let requester_name = caller["name"].as_str().unwrap_or_default();
    let notice_id = {
        let digest = Sha256::digest(
            json!([
                "advisor-consultation-notice-v1",
                consultation.task_ref.clone(),
                consultation.attempt.clone(),
                consultation.wait_id.clone(),
                outcome,
                consultation.delivery_request_id.clone(),
            ])
            .to_string(),
        );
        format!("{digest:x}")
    };
    json!({
        "type": "Notification",
        "source": "zerus_advisor",
        "origin": "task_notification",
        "at": at_secs,
        "agent_id": "",
        "run_id": caller["run_id"],
        "message_id": notice_id,
        "detail": format!(
            "Advisor consultation {} by {} with {} ({}) at checkpoint {}.",
            outcome,
            requester_name,
            consultation.advisor_name,
            consultation.advisor_agent,
            consultation.checkpoint
        ),
        "advisor_consultation": {
            "outcome": outcome,
            "requester_name": requester_name,
            "requester_reference": consultation.requester_reference.clone(),
            "advisor_name": consultation.advisor_name.clone(),
            "advisor_reference": consultation.advisor_reference.clone(),
            "advisor_agent": consultation.advisor_agent.clone(),
            "advisor_account": consultation.advisor_account.clone(),
            "checkpoint": consultation.checkpoint.clone(),
            "wait_id": consultation.wait_id.clone(),
        },
    })
}

fn eligible_attempt(task: ManagedIdentity) -> Option<CurrentAttempt> {
    if task.stage != Stage::Active || task.cancelled || !task.managed || !task.writable {
        return None;
    }
    task.execution.filter(|execution| !execution.conflict)?.current
        .filter(|attempt| !attempt.legacy && attempt.phase == Phase::Running)
}

fn saved_binding(root: &Path, requester: &str) -> Option<Binding> {
    binding(&advisor_settings::Store::open(root, false).ok()?, requester).ok()?
}

/// Safe to emit on the native prompt path. The indexed settings lookup does
/// not inspect the advisor's history or take the project/catalog writer lock.
pub(crate) struct AdvisorContext {
    pub text: String,
    pub marker: Value,
}

pub(crate) fn turn_context(root: &Path, record: &Value) -> Option<AdvisorContext> {
    context_from_snapshot(record, context_snapshot(root, record)?, false)
}

fn context_snapshot(root: &Path, record: &Value) -> Option<advisor_settings::Snapshot> {
    let requester = require_session_id(record["session_id"].as_str()?).ok()?;
    advisor_settings::Store::open(root, false).ok()?.snapshot(requester).ok()
}

/// OpenCode rebuilds the system context for each model request. The live
/// snapshot includes removals, and never needs a hook delivery cursor.
pub(crate) fn opencode_context(root: &Path, record: &Value) -> Option<String> {
    context_from_snapshot(record, context_snapshot(root, record)?, true).map(|context| context.text)
}

fn context_from_snapshot(record: &Value, snapshot: advisor_settings::Snapshot, opencode: bool) -> Option<AdvisorContext> {
    let bound = snapshot.binding.as_deref().map(parse_binding).transpose().ok()?;
    let version = snapshot.version;
    let scope = json!({"run_id":record["run_id"],"conversation_id":record["conversation_id"],
        "version":version,"binding":bound.as_ref().map(|binding| &binding.id)});
    if !opencode && scope == record["advisor_context"] || bound.is_none() && version == 0 {
        return None;
    }
    let context = match bound {
        Some(bound) => {
            let advisor = json!(bound.advisor.name);
            let prepare = if opencode { "`zerus_advisor` with operation `prepare`" } else { "prepare" };
            format!("Zerus Advisor setting, version {version}. The selected session is {advisor}. The latest setting supersedes earlier versions. {ASK_WHEN_USEFUL} For an eligible consultation, read `hgs guide advisor` and verify the current selection with {prepare} before using binding {}. Continue independently if a consultation is unavailable.", bound.id)
        }
        None => format!("Zerus Advisor setting, version {version}. This session has no assigned Advisor. The latest setting supersedes earlier versions. Read the current setting with `hgs task advisor-binding --json` and op `status` if needed."),
    };
    Some(AdvisorContext { text: context, marker: scope })
}

fn assignment_notice(run: &str, previous: Option<&Binding>, next: Option<&Binding>) -> Value {
    let (change, name, detail) = match (previous, next) {
        (None, Some(bound)) => ("assigned", &bound.advisor.name, format!("Advisor assigned to {}", bound.advisor.name)),
        (Some(_), Some(bound)) => ("changed", &bound.advisor.name, format!("Advisor changed to {}", bound.advisor.name)),
        (Some(bound), None) => ("removed", &bound.advisor.name, format!("Advisor removed from this session ({})", bound.advisor.name)),
        (None, None) => unreachable!("an unchanged assignment has no notice"),
    };
    json!({"type":"Notification","source":"zerus_advisor","origin":"task_notification",
        "message_id":format!("advisor-setting-{}", uuid::Uuid::new_v4()), "at":now_secs(),
        "agent_id":"", "run_id":run,"detail":detail,
        "advisor_assignment":{"change":change,"advisor_name":name,
            "advisor_reference":next.or(previous).map(|bound| &bound.advisor.reference)}})
}

pub(super) fn started_context(config: &Config, who: &Actor, out: &Value) -> Option<String> {
    if !matches!(who, Actor::Agent(_)) || out["reporting"] != "attempt" {
        return None;
    }
    let caller = crate::state::session_graph::caller_record()?;
    let bound = saved_binding(&config.state, caller["session_id"].as_str()?)?;
    Some(format!("Zerus Advisor is assigned for this managed attempt. {ASK_WHEN_USEFUL} Use `hgs guide advisor` and binding {} for the original attempt. Continue independently if the advisor is unavailable or the consultation would hold up the report.", bound.id))
}

pub(crate) fn prepare(config: &Config, here: &str) -> Result<Value> {
    let caller = crate::state::session_graph::caller_record()
        .ok_or_else(|| fail("Run Advisor prepare from your own live session."))?;
    let requester = caller["session_id"].as_str().unwrap_or_default();
    let settings = advisor_settings::Store::open(&config.state, false).map_err(fail)?;
    let Some(bound) = binding(&settings, requester)?.filter(|bound| bound.machine == here) else {
        return Ok(json!({"status":"not_configured"}));
    };
    let candidate = (|| -> Result<Advisor> {
        let advisor = resolve_advisor(config, here, &bound.advisor.session_id)?;
        if advisor.conversation.is_empty() || advisor.conversation != bound.advisor.conversation
            || advisor.account != bound.advisor.account {
            return Err(fail("The selected Advisor conversation or account changed. Select it again to share a consultation."));
        }
        let live = crate::state::reference_details(&advisor.name, "", "").map_err(fail)?;
        verify_live_identity(&advisor.session_id, &advisor.conversation, &live)?;
        if advisor.run.is_empty() || live["run_id"] != advisor.run
            || live["process_state"] != "running" || live["activity"] != "idle" {
            return Err(fail("The selected Advisor is not available for a new consultation."));
        }
        check_producer(&advisor.agent, &advisor.name, &advisor.run, &advisor.conversation)?;
        Ok(advisor)
    })();
    Ok(match candidate {
        Ok(advisor) => json!({"status":"ready", "advisor":advisor.name,
            "producer_reference":advisor.reference,"advisor_binding_id":bound.id,
            "session_turn_ready":crate::state::advisor_turn(config, &caller).is_some()}),
        Err(reason) => json!({"status":"unavailable","reason":reason.to_string()}),
    })
}

fn check_producer(agent: &str, name: &str, run: &str, conversation: &str) -> Result<()> {
    if !crate::state::advisor_producer_ready(agent, name, run, conversation) {
        return Err(fail("The selected Advisor needs an OpenCode service with the Zerus Advisor tool and a verified session binding."));
    }
    Ok(())
}

fn selection(machine: &str, who: &Actor, advisor: Advisor) -> Binding {
    Binding {
        id: uuid::Uuid::new_v4().to_string(),
        machine: machine.to_owned(),
        at: now(),
        authorized_by: who.clone(),
        advisor,
    }
}

/// Keep old binding IDs immutable for open waits and their delivery receipts.
/// Each requester receives its own new ID, version and Activity notice.
fn replace_assignments(
    settings: &mut advisor_settings::Store,
    machine: &str,
    who: &Actor,
    source: &str,
    target: &Advisor,
    revision: &str,
    resolve: impl Fn(&str) -> crate::state::Result<Option<advisor_settings::Requester>>,
) -> Result<usize> {
    if source == target.session_id {
        return Err(fail("Choose a different advisor."));
    }
    settings.replace(machine, source, revision, |id, raw| {
        if id == target.session_id {
            return Err("The replacement uses this advisor. Clear its assignment first.".into());
        }
        let Some(requester) = resolve(id)? else { return Ok(None) };
        let previous = parse_binding(raw).map_err(|e| e.to_string())?;
        let selected = selection(machine, who, target.clone());
        let data = serde_json::to_string(&selected).map_err(|e| e.to_string())?;
        if data.len() as u64 > LIMIT {
            return Err("The advisor binding exceeds its byte limit.".into());
        }
        let event = assignment_notice(&requester.run, Some(&previous), Some(&selected));
        Ok(Some(advisor_settings::Replacement {
            binding: data,
            event,
            journal_name: requester.journal_name,
            conversation: requester.conversation,
        }))
    }).map_err(fail)
}

/// `hgs task advisor-binding --json`: local per-session assignments.
/// A selection resolves a durable UUID or a Zerus session reference, and
/// persists the exact identity verified at that moment.
pub(super) fn configure(config: &Config, args: &[String]) -> Result<Value> {
    if !SUPPORTED {
        return Err(fail("The advisor binding is available on Linux and macOS."));
    }
    let words = args.iter().map(String::as_str).collect::<Vec<_>>();
    let ["--json"] = words.as_slice() else {
        return Err(fail("usage: hgs task advisor-binding --json"));
    };
    let input = bounded(std::io::stdin().lock(), LIMIT)?;
    let req: Configure = serde_json::from_slice(crate::state::without_bom(&input)).map_err(fail)?;
    let here = crate::swarm::local_node_id(config).map_err(fail)?;
    match req {
        Configure::Status { requester } => {
            let include_usage = requester.is_some();
            let requester = requester.or_else(|| {
                crate::state::session_graph::caller_record()?
                    .get("session_id")?.as_str().map(str::to_owned)
            });
            let Some(requester) = requester else {
                return Ok(json!({"binding": null}));
            };
            let settings = advisor_settings::Store::open(&config.state, false).map_err(fail)?;
            let mut answer = json!({"binding": binding(&settings, &requester)?});
            if include_usage {
                let usage = settings.usage(&here, &requester, |id| {
                    advisor_settings::saved_requester(id).map(|row| row.is_some())
                }).map_err(fail)?;
                answer["usage"] = json!(usage);
            }
            Ok(answer)
        }
        Configure::Prepare => prepare(config, &here),
        Configure::Resolve { reference } => {
            let advisor = resolve_advisor(config, &here, &reference)?;
            let details =
                crate::state::reference_details(&advisor.name, "", "").map_err(fail)?;
            // The live state is read by name; recheck it is the resolved
            // session at the resolved conversation before showing it.
            verify_live_identity(&advisor.session_id, &advisor.conversation, &details)?;
            Ok(json!({
                "advisor": advisor,
                "process_state": details["process_state"],
                "activity": details["activity"],
            }))
        }
        Configure::Consulting { requester, run, conversation } => {
            one_line(&run, "run ID")?;
            one_line(&conversation, "conversation ID")?;
            let settings = advisor_settings::Store::open(&config.state, false).map_err(fail)?;
            let bound = binding(&settings, &requester)?;
            let Some(bound) = bound.filter(|bound| bound.machine == here) else {
                return Ok(json!({"waits": []}));
            };
            let now = now_secs();
            let waits = crate::state::waits::open_waits(&run, &conversation, &bound.id, CONSULTING_BOUND)
                .map_err(fail)?;
            let current_turn = std::cell::OnceCell::new();
            let current_attempt = |reserved: &Value| -> Option<String> {
                let project = store(config, reserved["project"].as_str()?).ok()?;
                let task = project.load(reserved["task"].as_str()?).ok()?.managed_identity().ok()?;
                let current = eligible_attempt(task)?;
                let original: SessionKey = serde_json::from_value(reserved["executor"].clone()).ok()?;
                (current.executor.as_ref() == Some(&original)).then_some(current.id)
            };
            let waits = waits
                .into_iter()
                .map(|wait| {
                    // A wait is consulting evidence only when its label follows
                    // the reservation convention `advisor <task-ref> <attempt>
                    // <checkpoint>`: a generic wait of the same producer is not
                    // a consultation reservation, whatever its state. The label
                    // is parsed into its structured parts, not merely tested.
                    let label = wait["label"].as_str().unwrap_or_default();
                    let parsed = parse_consultation_label(label);
                    let turn = label == TURN_LABEL && wait["advisor_turn"]["turn"].is_string();
                    let scope = if turn { &wait["advisor_turn"] } else { &wait["advisor_task"] };
                    // The producer is the bound advisor, verified against the
                    // reservation's own frozen evidence: the wait must carry the
                    // advisor binding the reservation persisted, and its
                    // producer must name that binding's conversation. A
                    // parseable label and producer metadata alone are not
                    // evidence. The run is the reservation's frozen producer
                    // identity — the advisor's instance the consultation was
                    // reserved against — never the selection-time run, which a
                    // resume between selection and reservation supersedes; the
                    // live re-verification of that run against the advisor's
                    // current instance happens in the interface, which holds the
                    // live row's own run.
                    let advisor_wait = (parsed.is_some() || turn)
                        && scope["session_id"].as_str() == Some(requester.as_str())
                        && wait["advisor_binding"]["id"].as_str() == Some(bound.id.as_str())
                        && wait["producer"]["conversation_id"]
                            .as_str()
                            .is_some_and(|conversation| {
                                conversation == bound.advisor.conversation
                                    && wait["advisor_binding"]["conversation"]
                                        .as_str() == Some(conversation)
                            });
                    let producer_match = advisor_wait
                        && wait["producer"]["run_id"].as_str().is_some_and(|run| !run.is_empty());
                    let binds_current_turn = turn && producer_match && wait["acknowledged"] == true
                        && current_turn.get_or_init(|| {
                            crate::state::current_advisor_turn(&requester, wait["waiter_name"].as_str()?, &run, &conversation)
                        }).as_ref() == Some(&scope["turn"]);
                    // The reservation's attempt is the task's exact current
                    // managed attempt: a superseded attempt is a stale wait, and
                    // a task this read cannot resolve is unknown — neither is
                    // consulting evidence.
                    let (task_ref, attempt, current, binds_current_attempt) =
                        match parsed {
                            Some((task_ref, attempt, _)) => {
                                let current = (producer_match && wait["acknowledged"] == true)
                                    .then(|| current_attempt(&wait["advisor_task"]))
                                    .flatten();
                                let binds = wait["advisor_task"]["attempt"].as_str() == Some(attempt)
                                    && current.as_deref() == Some(attempt);
                                (
                                    Some(task_ref.to_owned()),
                                    Some(attempt.to_owned()),
                                    current,
                                    binds,
                                )
                            }
                            None => (None, None, None, false),
                        };
                    let created = wait["created"].as_f64().unwrap_or_default();
                    let deadline = wait["deadline"].as_f64().unwrap_or(created + CONSULTING_DEADLINE_SECS);
                    let producer_run = wait["producer"]["run_id"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned();
                    json!({
                        "wait_id": wait["wait_id"],
                        "state": wait["state"],
                        "acknowledged": wait["acknowledged"],
                        "label": label,
                        "task_ref": task_ref,
                        "attempt": attempt,
                        "current_attempt": current,
                        "binds_current_attempt": binds_current_attempt,
                        "binds_current_turn": binds_current_turn,
                        "created": created,
                        "deadline": deadline,
                        "overdue": created > 0.0 && deadline < now,
                        "advisor_wait": advisor_wait,
                        "producer_match": producer_match,
                        "producer_run": producer_run,
                    })
                })
                .collect::<Vec<_>>();
            Ok(json!({"binding": bound, "waits": waits}))
        }
        Configure::Select { .. } | Configure::Clear { .. } | Configure::Replace { .. } => {
            let (response, requester) = with_lock(config, || {
                let who = actor(&here, &[], false)?;
                let request = person_request_for(
                    &who,
                    "Only the person, or an agent at the person's own request, can change Advisor settings.",
                )?;
                match req {
                    Configure::Replace { advisor, reference, revision } => {
                        let source = resolve_advisor(config, &here, require_session_id(&advisor)?)?;
                        let target = resolve_advisor(config, &here, &reference)?;
                        let _authority = recheck_held(request.as_ref(), &here, person_deadline())?;
                        let mut settings = advisor_settings::Store::open(&config.state, true).map_err(fail)?;
                        let count = replace_assignments(
                            &mut settings, &here, &who, &source.session_id, &target, &revision,
                            advisor_settings::saved_requester,
                        )?;
                        Ok((json!({"replaced": count}), None))
                    }
                    Configure::Select { requester, reference } => {
                        let requester = resolve_advisor(config, &here, require_session_id(&requester)?)?;
                        let advisor = resolve_advisor(config, &here, &reference)?;
                        if requester.session_id == advisor.session_id {
                            return Err(fail("A session cannot be its own advisor."));
                        }
                        let _authority = recheck_held(request.as_ref(), &here, person_deadline())?;
                        let mut settings = advisor_settings::Store::open(&config.state, true).map_err(fail)?;
                        let previous = binding(&settings, &requester.session_id)?;
                        if let Some(previous) = previous.as_ref().filter(|previous| previous.machine == here
                                && previous.advisor.session_id == advisor.session_id
                                && previous.advisor.conversation == advisor.conversation
                                && previous.advisor.account == advisor.account) {
                            return Ok((json!({"binding": previous}), Some(requester.session_id)));
                        }
                        let selected = selection(&here, &who, advisor);
                        let data = serde_json::to_string(&selected).map_err(fail)?;
                        let event = assignment_notice(&requester.run, previous.as_ref(), Some(&selected));
                        settings.set_binding(&requester.session_id, Some(&data), &requester.journal_name,
                            &requester.conversation, &event).map_err(fail)?;
                        Ok((json!({"binding": selected}), Some(requester.session_id)))
                    }
                    Configure::Clear { requester } => {
                        let requester = resolve_advisor(config, &here, require_session_id(&requester)?)?;
                        let _authority = recheck_held(request.as_ref(), &here, person_deadline())?;
                        let mut settings = advisor_settings::Store::open(&config.state, true).map_err(fail)?;
                        if let Some(previous) = binding(&settings, &requester.session_id)? {
                            let event = assignment_notice(&requester.run, Some(&previous), None);
                            settings.set_binding(&requester.session_id, None, &requester.journal_name,
                                &requester.conversation, &event).map_err(fail)?;
                        }
                        Ok((json!({"binding": null}), Some(requester.session_id)))
                    }
                    _ => unreachable!(),
                }
            })?;
            if let Some(requester) = requester {
                let _ = advisor_settings::Store::project(&config.state, &requester);
            }
            Ok(response)
        }
    }
}

/// Verify one advisor reference against this computer and return its identity
/// as verified now. The machine bound, when the reference names one, must be
/// this computer; the advisor is a session on the owning computer.
fn resolve_advisor(config: &Config, here: &str, reference: &str) -> Result<Advisor> {
    let mut parsed = if crate::state::session_id::canonical(reference) {
        crate::session_reference::Reference {
            machine: here.to_owned(),
            host: config.host().into(),
            session: reference.to_owned(),
            name: String::new(),
            conversation: String::new(),
            run: String::new(),
            archive: String::new(),
            agent: String::new(),
        }
    } else {
        crate::session_reference::Reference::parse(reference).map_err(fail)?
    };
    if !parsed.machine.is_empty() && parsed.machine != here {
        return Err(fail(
            "The advisor must be a session on this computer; the reference names another.",
        ));
    }
    if !parsed.agent.is_empty() {
        return Err(fail(
            "The advisor is a whole session; a reference naming one of its child agents does not select it.",
        ));
    }
    let identity = crate::state::resolve_advisor_reference(&parsed).map_err(fail)?;
    if !zerus_replica::ids::is_uuid(&identity.session_id) {
        return Err(fail("The advisor does not have a verified durable session ID."));
    }
    parsed.name = identity.name.clone();
    parsed.session = identity.session_id.clone();
    parsed.run = identity.run.clone();
    parsed.conversation = identity.conversation.clone();
    Ok(Advisor {
        name: identity.name,
        journal_name: identity.journal_name,
        session_id: identity.session_id,
        agent: identity.agent,
        account: identity.account,
        run: identity.run,
        conversation: identity.conversation,
        reference: parsed.uri(),
    })
}

/// Recheck that a live read taken by name is the resolved advisor's session at
/// the resolved conversation, not a namesake or a session that moved to another
/// conversation. The durable session ID and the conversation are the identity
/// the binding verified at selection; a live read that disagrees with either is
/// not this advisor's state, so the read is refused rather than shown under a
/// false identity. Each part is rechecked only when the resolved identity
/// carries it, so a resolution that never verified a part is not refused for
/// that part.
fn verify_live_identity(session_id: &str, conversation: &str, details: &Value) -> Result<()> {
    if !session_id.is_empty() && details["session_id"].as_str() != Some(session_id) {
        return Err(fail(
            "The advisor's live session no longer matches its resolved identity.",
        ));
    }
    if !conversation.is_empty() && details["conversation_id"].as_str() != Some(conversation) {
        return Err(fail(
            "The advisor's live conversation no longer matches its resolved identity.",
        ));
    }
    Ok(())
}

fn validate_consult(args: &[String]) -> Result<String> {
    if args
        .first()
        .is_none_or(|reference| reference.starts_with('-'))
    {
        return Err(fail(
            "advisor requires a task reference and --attempt UUID",
        ));
    }
    let mut seen = std::collections::BTreeSet::new();
    let mut at = 1;
    while at < args.len() {
        let key = args[at].as_str();
        if !seen.insert(key) {
            return Err(fail("advisor refuses duplicate options"));
        }
        match key {
            "--attempt" | "--project" if at + 1 < args.len() => at += 2,
            "--json" => at += 1,
            _ => return Err(fail("advisor accepts REF --attempt UUID [--project P] --json")),
        }
    }
    if !flag(args, "--json") {
        return Err(fail("advisor requires --json"));
    }
    let attempt = option(args, "--attempt")?
        .filter(|id| zerus_replica::ids::is_uuid(id))
        .ok_or_else(|| fail("advisor requires --attempt with a canonical UUID"))?;
    Ok(attempt.to_owned())
}

/// The pilot's reservation convention: the wait's label names the task, the
/// attempt and the checkpoint it was made for, so the reservation binds this
/// exact consultation — and this exact attempt of the task — and not any
/// other open wait, any other attempt, or any other checkpoint of the
/// session. The task reference and the attempt UUID are fixed-width and
/// whitespace-free; the checkpoint is the remainder and may carry spaces.
/// The requester composes this label when it opens the wait; the tests build
/// it to check the convention both directions.
#[cfg(test)]
fn consultation_label(task_ref: &str, attempt: &str, checkpoint: &str) -> String {
    format!("advisor {task_ref} {attempt} {checkpoint}")
}

/// The structured parts of a reservation label: `advisor <task-ref> <attempt>
/// <checkpoint>`. Returns the task reference, the attempt and the checkpoint,
/// or `None` when the label does not follow the convention.
pub(crate) fn parse_consultation_label(label: &str) -> Option<(&str, &str, String)> {
    let mut parts = label.split_whitespace();
    if parts.next()? != "advisor" {
        return None;
    }
    let task_ref = parts.next()?;
    let attempt = parts.next()?;
    if !zerus_replica::ids::is_uuid(attempt) {
        return None;
    }
    let checkpoint = parts.collect::<Vec<_>>().join(" ");
    if checkpoint.is_empty() {
        return None;
    }
    Some((task_ref, attempt, checkpoint))
}

/// The advisor identity of a binding in the exact shape the wait journal
/// persists with a reservation and the consultation audit reads back: the
/// identity verified at selection time, frozen so a later reselection or
/// rename never rewrites the record.
fn advisor_binding_identity(bound: &Binding) -> Value {
    json!({
        "id": bound.id,
        "name": bound.advisor.name,
        "agent": bound.advisor.agent,
        "account": bound.advisor.account,
        "run": bound.advisor.run,
        "conversation": bound.advisor.conversation,
        "session_id": bound.advisor.session_id,
        "reference": bound.advisor.reference,
    })
}

/// The evidence one advisor reservation persists before sending: the verified
/// binding identity and the immutable input digest. The reservation commits to
/// both before the consultation is sent, so the outcome audit compares against
/// these pinned facts and never resolves the producer's current metadata at
/// audit time — an audit can then only bind the advisor the owner selected,
/// and the digest is evidence of the input the reservation committed to.
pub(crate) struct ReservationEvidence {
    /// The advisor identity as verified when the binding was selected, in the
    /// shape [`advisor_binding_identity`] builds.
    pub advisor_binding: Value,
    /// The digest of the consultation summary the reservation commits to.
    pub input_digest: String,
    pub scope: ReservationScope,
}

pub(crate) enum ReservationScope {
    Task(Value),
    Turn(Value),
}

/// The evidence one `wait begin` persists with an advisor reservation. When
/// the wait's label follows the reservation convention, verify the current
/// binding and that its producer reference names exactly that advisor, and
/// digest the consultation summary the reservation commits to. Returns `None`
/// for a wait that is not an advisor reservation; the caller persists the
/// evidence with the reservation, and the outcome audit reads it back.
pub(crate) fn reservation_evidence(
    config: &Config,
    owner: &Value,
    label: &str,
    producer_reference: &str,
    summary: &str,
    expected_binding: Option<&str>,
) -> Result<Option<ReservationEvidence>> {
    let managed = parse_consultation_label(label);
    if managed.is_none() && label != TURN_LABEL {
        return Ok(None);
    }
    if summary.chars().count() > SUMMARY_CHARS {
        return Err(fail("the consultation summary exceeds 8,000 characters"));
    }
    let requester = crate::state::session_graph::send_origin()
        .filter(|caller| caller["endpoint"] == owner["endpoint"] && caller["run_id"] == owner["run_id"])
        .ok_or_else(|| fail("The requester must reserve an Advisor consultation from its own session."))?;
    let caller = crate::state::session_graph::caller_record()
        .ok_or_else(|| fail("The requester has no verified session."))?;
    let (requester_reference, _) = crate::session_reference::from_record(config, &caller).map_err(fail)?;
    let requester_id = caller["session_id"].as_str().unwrap_or_default();
    let settings = advisor_settings::Store::open(&config.state, false).map_err(fail)?;
    let bound = binding(&settings, requester_id)?
        .filter(|binding| binding.machine == requester_reference.machine)
        .ok_or_else(|| fail("This session has no selected advisor."))?;
    if expected_binding.is_some_and(|id| id != bound.id) || label == TURN_LABEL && expected_binding.is_none() {
        return Err(fail("The Advisor selection changed or is missing. Refresh the selection before preparing a consultation."));
    }
    let scope = if let Some((task_ref, attempt, checkpoint)) = managed {
        if checkpoint != "before-report-attempt" {
            return Err(fail("The Advisor pilot supports the before-report-attempt checkpoint."));
        }
        let Actor::Agent(own) = actor(&bound.machine, &[], false)? else {
            return Err(fail("The requester must be the managed task's current executor."));
        };
        let name = requester["name"].as_str().unwrap_or_default();
        let (project_id, _) = crate::swarm::session_project(config, name)
            .map_err(fail)?
            .ok_or_else(|| fail("The requesting session has no project."))?;
        let project = store(config, &project_id)?;
        let task = find(&project, task_ref)?;
        let current = eligible_attempt(task.managed_identity().map_err(fail)?);
        if !current.is_some_and(|current| current.id == attempt && current.executor.as_ref() == Some(&own)) {
            return Err(fail("The requester must own the task's current running managed attempt."));
        }
        ReservationScope::Task(json!({
            "project": project_id, "task": task.uuid(), "attempt": attempt, "executor": own,
            "session_id": caller["session_id"], "requester_reference": requester_reference.uri(),
        }))
    } else {
        let turn = crate::state::advisor_turn(config, &caller)
            .ok_or_else(|| fail("Advisor consultation requires a supported, confirmed current turn from the Zerus composer."))?;
        ReservationScope::Turn(json!({"turn":turn,"session_id":requester_id,
            "requester_reference":requester_reference.uri(),"journal_name":caller["journal_name"]}))
    };
    let mut producer =
        crate::session_reference::Reference::parse(producer_reference).map_err(fail)?;
    if !producer.archive.is_empty() {
        return Err(fail(
            "an advisor reservation's producer is a saved session, not an archived conversation",
        ));
    }
    if !producer.agent.is_empty() {
        return Err(fail(
            "the advisor is a whole session; a producer reference naming one of its child agents does not reserve it",
        ));
    }
    if producer.machine != bound.machine {
        return Err(fail(
            "the reservation's producer is on another computer than the advisor binding",
        ));
    }
    // The durable session ID and the conversation identify the advisor
    // exactly: a namesake or a replaced session is told apart by the ID, and
    // the conversation is the session's durable identity. The run is the
    // advisor's current instance: it is verified against the advisor's live
    // state below, and the reservation freezes it as the producer identity the
    // wait journal persists (separately from the immutable selection snapshot),
    // so the status and the record bind the run the consultation was actually
    // reserved against, never the stale selection-time run.
    if producer.run.is_empty() {
        return Err(fail(
            "the reservation's producer names no run; the advisor reservation must bind the advisor's current instance",
        ));
    }
    if !producer.session.is_empty() && producer.session != bound.advisor.session_id {
        return Err(fail(
            "the reservation's producer is another session than the bound advisor",
        ));
    }
    if producer.conversation != bound.advisor.conversation {
        return Err(fail(
            "the reservation's producer names another conversation than the bound advisor",
        ));
    }
    // The live producer run: the reference must name the advisor's current
    // instance. A restart between selection and reservation gives the advisor
    // a new run, and the reservation binds that current instance — a reference
    // naming a superseded run is refused here rather than frozen, and the
    // requester refreshes it. The live read is rechecked as the bound advisor's
    // session at its conversation first, so a namesake or a moved session is
    // told apart before its run is compared. The selection-time run in the
    // binding is the immutable snapshot and is never compared here.
    producer.session = bound.advisor.session_id.clone();
    let identity = crate::state::resolve_advisor_reference(&producer).map_err(fail)?;
    // The label may have changed since the caller observed the reference.
    let live = crate::state::reference_details(&identity.name, "", "").map_err(fail)?;
    verify_live_identity(&identity.session_id, &identity.conversation, &live)?;
    if live["process_state"] != "running" || live["run_id"].as_str() != Some(producer.run.as_str()) {
        return Err(fail(
            "The advisor is not running at the producer run in this reference. Refresh its reference.",
        ));
    }
    if live["account_id"].as_str() != Some(bound.advisor.account.as_str()) {
        return Err(fail("The advisor's account changed. Select the advisor again before sharing a consultation."));
    }
    check_producer(&identity.agent, &identity.name, &identity.run, &identity.conversation)?;
    Ok(Some(ReservationEvidence {
        advisor_binding: advisor_binding_identity(&bound),
        input_digest: input_digest(summary),
        scope,
    }))
}

/// The facts the audit binds the journal's evidence to: the original
/// requester's own verified identity — the recording session — and the
/// advisor the record attributes the consultation to. Every journal fact
/// (the reservation label, the waiter, the producer) is checked against these
/// before the record is written, so a claim the journal cannot corroborate
/// never enters the durable task history.
#[derive(Clone)]
pub(crate) struct ConsultFacts {
    pub task_ref: String,
    pub attempt: String,
    pub checkpoint: String,
    pub wait_id: String,
    pub outcome: Outcome,
    pub delivery_request_id: Option<String>,
    /// The recording session's own verified identity: the original requester.
    /// Its durable conversation, session name and provider are bound exactly
    /// against the wait's waiter. The waiter's *run* is not carried here: it is
    /// the opening instance bound in the journal, and the Late audit verifies
    /// the late delivery against that journal run, never against the current
    /// caller's run — so a restart between the wait and the record cannot
    /// re-attribute the delivery to a different instance.
    pub requester_machine: String,
    pub requester_conversation: String,
    pub requester_name: String,
    pub requester_provider: String,
    /// The advisor the record attributes the consultation to, by its durable
    /// identity: the wait's producer's frozen facts for a live outcome, the
    /// original cancelled consultation's frozen identity for a late reply. The
    /// producer is verified by agent, conversation and durable session ID — the
    /// advisor's run is its instance, not a comparison key, so a restart between
    /// selection and reservation does not change which advisor is attributed.
    pub advisor_agent: String,
    pub advisor_conversation: String,
    pub advisor_session_id: String,
}

/// The advisor identity frozen for one record: the advisor binding evidence the
/// reservation persisted for a live outcome, the original cancelled
/// consultation's frozen identity for a late reply. The record keeps this exact
/// identity; a later reselection or rename never rewrites it.
struct AdvisorFacts {
    name: String,
    agent: String,
    account: String,
    run: String,
    conversation: String,
    session_id: String,
    reference: String,
}

/// The advisor identity frozen for one live-outcome record: the evidence the
/// reservation persisted before sending. The advisor's name, agent, account,
/// conversation, session and reference are the identity as verified at
/// selection time; the run is the reservation's frozen producer identity — the
/// advisor's instance the consultation was actually reserved against — which a
/// resume between selection and reservation supersedes the selection-time run.
/// The audit reads these back and never resolves the producer's current
/// metadata, so a reselection or a clear between the wait and the record never
/// rewrites the identity this consultation was made with, and the audit can
/// only bind the advisor the owner selected. The binding's reference names the
/// exact connection; an older binding without one falls back to the producer
/// reference the reservation named, so the record always carries a resolvable
/// reference.
fn frozen_advisor_facts(wait: &Value) -> Result<AdvisorFacts> {
    let persisted = wait["payload"]["advisor_binding"]
        .as_object()
        .ok_or_else(|| fail(
            "the recorded wait carries no advisor reservation evidence; the advisor identity was not verified at reservation",
        ))?;
    let field = |key: &str| persisted[key].as_str().unwrap_or_default().to_owned();
    let name = field("name");
    let agent = field("agent");
    let account = field("account");
    // The record's run is the reservation's frozen producer identity: the
    // advisor's instance the wait journal bound at reservation, persisted
    // separately from the immutable selection snapshot. The audit requires the
    // producer run to be present, so an empty one is refused there, never
    // recorded.
    let run = wait["payload"]["producer"]["run_id"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let conversation = field("conversation");
    let session_id = field("session_id");
    let mut reference = crate::session_reference::Reference::parse(
        wait["payload"]["producer_reference"].as_str().unwrap_or_default(),
    )
    .map_err(fail)?;
    reference.session = session_id.clone();
    reference.run.clone_from(&run);
    if name.is_empty() || agent.is_empty() || conversation.is_empty() {
        return Err(fail(
            "the recorded wait's advisor reservation evidence is incomplete",
        ));
    }
    Ok(AdvisorFacts {
        name,
        agent,
        account,
        run,
        conversation,
        session_id,
        reference: reference.uri(),
    })
}

/// The record's input digest: evidence of the immutable input, never a re-hash
/// of the caller's claim at audit time. For a late reply it is the original
/// cancelled consultation's digest; for a live outcome it is the digest the
/// reservation pinned before sending, and the claimed summary must hash to
/// exactly that — a summary that differs from the reserved input is refused, so
/// the digest attests to the input the reservation committed to and the
/// consultation was made with.
fn recorded_input_digest(
    wait: &Value,
    summary: &str,
    late: bool,
) -> Result<String> {
    let pinned = wait["payload"]["input_digest"]
        .as_str()
        .ok_or_else(|| fail(
            "the recorded wait carries no pinned input digest; the reservation committed to no input",
        ))?;
    if !late && input_digest(summary) != pinned {
        return Err(fail(
            "the consultation summary differs from the input the reservation committed to",
        ));
    }
    Ok(pinned.to_owned())
}

/// Verify the consultation's settled facts against the durable wait journal
/// before the record is written. The wait must be the pilot's reservation for
/// this exact consultation — its label names this task, this attempt and this
/// checkpoint — its waiter must be the original requester on this computer,
/// and its producer must be the attributed advisor with its exact session,
/// run and conversation. The outcome's state must agree with the journal, a
/// claimed Consulted delivery must be the wait's own verified result receipt,
/// and a Late delivery is verified separately against the send's own receipt,
/// at or after the wait's settlement.
pub(crate) fn verify_consult_evidence(facts: &ConsultFacts, wait: &Value) -> Result<()> {
    let state = wait["state"].as_str().unwrap_or_default();
    let updated = wait["updated"].as_f64().unwrap_or_default();
    // The pinned first cancellation time: one boundary of the settlement
    // window a late delivery's receipt is measured against — with the pilot
    // deadline, the earlier of the two closes the window (see the Late
    // outcome). A repeated cancel advances `updated`, never `cancelled_at`, so
    // a valid late delivery is never "too early" on retry.
    let cancelled_at = wait["cancelled_at"].as_f64().unwrap_or(updated);
    let payload = &wait["payload"];
    // The journal entry is this consultation's own wait: its durable ID is
    // the claimed wait ID, so evidence of another wait never enters.
    if payload["id"].as_str() != Some(facts.wait_id.as_str()) {
        return Err(fail(
            "the recorded wait's journal ID differs from the claimed wait ID",
        ));
    }
    // The reservation label binds this task, this attempt and this checkpoint.
    // Two attempts of the same task, or two checkpoints, are different
    // reservations even when the task reference is the same.
    let label = payload["label"].as_str().unwrap_or_default();
    let (task_ref, attempt, checkpoint) = parse_consultation_label(label).ok_or_else(|| fail(
        format!(
            "the recorded wait is not this consultation's reservation: its label {label:?} does not follow the advisor reservation convention"
        ),
    ))?;
    if task_ref != facts.task_ref {
        return Err(fail(format!(
            "the recorded wait's reservation names task {task_ref:?}, not this task {:?}",
            facts.task_ref
        )));
    }
    if attempt != facts.attempt {
        return Err(fail(format!(
            "the recorded wait's reservation names attempt {attempt:?}, not this attempt {:?}",
            facts.attempt
        )));
    }
    if checkpoint != facts.checkpoint {
        return Err(fail(format!(
            "the recorded wait's reservation names checkpoint {checkpoint:?}, not {:?}",
            facts.checkpoint
        )));
    }
    // The waiter is the original requester: this exact session on this
    // computer. Its durable identity (machine, conversation, session name and
    // provider) is bound exactly; its run is the wait's opening instance — an
    // open wait is durable state across a run change, so the run is bound as
    // the opening run's identity, never as proof of the current instance.
    let waiter = &payload["waiter"];
    let endpoint = &waiter["endpoint"];
    if endpoint["machine"].as_str() != Some(facts.requester_machine.as_str()) {
        return Err(fail(
            "the recorded wait belongs to another computer; the consultation is recorded on its own computer",
        ));
    }
    if endpoint["conversation"].as_str().unwrap_or_default() != facts.requester_conversation {
        return Err(fail(
            "the recorded wait's waiter is another conversation; the consultation was not made by this session",
        ));
    }
    if waiter["name"].as_str().unwrap_or_default() != facts.requester_name {
        return Err(fail(
            "the recorded wait's waiter is another session; the consultation was not made by this session",
        ));
    }
    if endpoint["provider"].as_str().unwrap_or_default() != facts.requester_provider {
        return Err(fail(
            "the recorded wait's waiter names another provider; the consultation was not made by this session",
        ));
    }
    if waiter["run_id"].as_str().unwrap_or_default().is_empty() {
        return Err(fail(
            "the recorded wait's waiter carries no run; its opening identity is incomplete",
        ));
    }
    // The producer is the attributed advisor: a session on this computer, at
    // its exact conversation, with its exact durable session when the producer
    // reference names one. The advisor is identified by its durable identity —
    // agent, conversation and session ID — not by its run: the record keeps the
    // binding's verified identity, and a restart between selection and
    // reservation gives the producer a new run of the same advisor session
    // without changing which advisor the reservation named.
    let producer = &payload["producer"];
    if producer["machine"].as_str() != Some(facts.requester_machine.as_str()) {
        return Err(fail(
            "the recorded wait's producer is on another computer; the advisor is a session on the owning computer",
        ));
    }
    let provider = producer["provider"].as_str().unwrap_or_default();
    if provider != facts.advisor_agent {
        return Err(fail(format!(
            "the recorded wait's producer is {provider:?}, not the attributed advisor's agent {:?}",
            facts.advisor_agent
        )));
    }
    let producer_run = producer["run_id"].as_str().unwrap_or_default();
    if producer_run.is_empty() {
        return Err(fail(
            "the recorded wait's producer carries no run; its binding is stale",
        ));
    }
    if producer["conversation_id"].as_str().unwrap_or_default() != facts.advisor_conversation
    {
        return Err(fail(
            "the recorded wait names another conversation as its producer; the consultation's advisor differs from the wait's",
        ));
    }
    // The producer reference names the advisor's exact session when it carries
    // one: a namesake or a replaced session is told apart by its ID.
    let reference = payload["producer_reference"].as_str().unwrap_or_default();
    if !reference.is_empty() {
        let parsed =
            crate::session_reference::Reference::parse(reference).map_err(fail)?;
        if !parsed.session.is_empty()
            && !facts.advisor_session_id.is_empty()
            && parsed.session != facts.advisor_session_id
        {
            return Err(fail(
                "the recorded wait's producer reference names another session than the attributed advisor",
            ));
        }
        if !parsed.conversation.is_empty()
            && parsed.conversation != facts.advisor_conversation
        {
            return Err(fail(
                "the recorded wait's producer reference names another conversation than the attributed advisor",
            ));
        }
    }
    match facts.outcome {
        Outcome::Consulted => {
            let request = facts.delivery_request_id.as_deref().ok_or_else(|| fail(
                "a consulted outcome requires its delivery request ID",
            ))?;
            // The claimed delivery is the wait's own verified result receipt.
            // The settlement stores it only after the guarded send's receipt
            // proves delivery to this exact waiter; a record claiming any
            // other delivery has no receipt the journal holds.
            if payload["advisor_result_request_id"].as_str() != Some(request) {
                return Err(fail("This delivery was not reserved for this advisor consultation."));
            }
            match payload["result_receipt"]["request_id"].as_str() {
                Some(delivered) if delivered == request => {}
                Some(other) => {
                    return Err(fail(format!(
                        "the claimed delivery {request} is not the wait's verified result receipt {other}"
                    )));
                }
                None => {
                    return Err(fail(
                        "The claimed delivery has no verified result receipt in the wait journal.",
                    ));
                }
            }
            if state != "completed" {
                return Err(fail(format!(
                    "the recorded wait is {state}, not completed, for a consulted outcome"
                )));
            }
            if payload["advisor_request_id"].is_string() && !payload["advisor_request_receipt"].is_object() {
                return Err(fail("The Advisor request has no verified outgoing delivery."));
            }
            // The delivery is within the pilot deadline, established at the
            // owning boundary: a result submitted after the deadline is a late
            // fact, never a clean consultation. The settlement refuses a finish
            // past the deadline too; this verifies the recorded delivery against
            // the same bound so the record can only claim a consultation that
            // reached the advisor within its window.
            if let Some(deadline) = payload["deadline"].as_f64().filter(|d| d.is_finite()) {
                let submitted = payload["result_receipt"]["submitted_at"]
                    .as_f64()
                    .unwrap_or_default();
                if submitted > deadline {
                    return Err(fail(
                        "the consultation delivery is after the pilot deadline; it is a late fact, not a clean consultation",
                    ));
                }
            }
        }
        Outcome::Cancelled => {
            if facts.delivery_request_id.is_some() || state != "cancelled" {
                return Err(fail(format!(
                    "A cancelled outcome requires a cancelled wait and no delivery receipt. Wait state is {state}."
                )));
            }
        }
        Outcome::Late => {
            // The late delivery is verified separately from the wait
            // settlement: the late send's own receipt, submitted to the
            // ORIGINAL waiter — the exact run that opened this wait — at or
            // after the cutoff that closed this wait's settlement window, and
            // made by the attributed advisor's own durable session. The late
            // settlement was refused when the wait had already cancelled, so
            // the journal holds no result receipt for it. Verifying against the
            // original waiter's run, not the current caller's run, ties the
            // late send to the same waiter instance that made the reservation,
            // and the receipt's sender ties it to the advisor: a delivery to a
            // restarted run, or an unrelated delivery from any other sender,
            // cannot be correlated with this wait and stays unattributed
            // (ordinary input), never replayed.
            let request = facts.delivery_request_id.as_deref().ok_or_else(|| fail(
                "a late outcome requires the late send's delivery request ID",
            ))?;
            if state != "cancelled" {
                return Err(fail(format!(
                    "the recorded wait is {state}; a late reply follows a cancelled wait"
                )));
            }
            let mut request_receipt = payload["advisor_request_receipt"].clone();
            if payload["advisor_request_id"].is_string() && !request_receipt.is_object() {
                request_receipt = crate::state::advisor_request_delivery(payload).map_err(fail)?;
            }
            // The cutoff that closed the settlement window: the first of the
            // pilot deadline and the cancellation. A reply submitted after a
            // timeout but before the person clicks Cancel is after the deadline
            // and therefore late; a reply to a wait cancelled before its
            // deadline is after the cancellation and therefore late. Using the
            // first event — never the advancing `updated` — keeps the timeout
            // and cancel transition and this audit in agreement, so a late
            // delivery is recordable in both orders.
            let cutoff = payload["deadline"]
                .as_f64()
                .filter(|d| d.is_finite())
                .map_or(cancelled_at, |deadline| cancelled_at.min(deadline))
                .max(request_receipt["submitted_at"].as_f64().unwrap_or_default());
            crate::state::advisor_result(payload, request, cutoff).map_err(fail)?;
        }
        Outcome::Unavailable => {
            if facts.delivery_request_id.is_some() || state != "cancelled" {
                return Err(fail("Cancel the wait before recording the advisor as unavailable. An unavailable outcome has no delivery receipt."));
            }
        }
    }
    Ok(())
}

/// Record a verified outcome of the requester's original reservation.
pub(super) fn consult(config: &Config, args: &[String]) -> Result<Value> {
    if !SUPPORTED {
        return Err(fail("The advisor is available on Linux and macOS."));
    }
    let attempt = validate_consult(args)?;
    let input = bounded(std::io::stdin().lock(), CONSULT_JSON_LIMIT)?;
    let req: ConsultRequest = serde_json::from_slice(crate::state::without_bom(&input)).map_err(fail)?;
    one_line(&req.checkpoint, "checkpoint")?;
    one_line(&req.wait_id, "wait ID")?;
    if req.summary.chars().count() > SUMMARY_CHARS {
        return Err(fail("the consultation summary exceeds 8,000 characters"));
    }
    let outcome = parse_outcome(&req.outcome)?;
    if let Some(request) = &req.delivery_request_id {
        if !zerus_replica::ids::is_uuid(request) {
            return Err(fail("the delivery request is not a UUID"));
        }
    }

    let machines = machines(config)?;
    let who = actor(&machines.here, &[], false)?;
    let Actor::Agent(own) = &who else {
        return Err(fail(
            "an advisor consultation is recorded by its requesting agent session",
        ));
    };
    // The original requester is this session's own verified identity: the
    // authenticated caller of this command, never an assertion of its text.
    let caller = crate::state::session_graph::caller_record().ok_or_else(|| fail(
        "this command names the agent session, but this computer cannot prove that this tool call belongs to it",
    ))?;
    let requester_machine = machines.here.clone();
    let requester_conversation = caller["conversation_id"].as_str().unwrap_or_default().to_owned();
    let requester_provider = caller["agent"]
        .as_str()
        .filter(|agent| !agent.is_empty())
        .or_else(|| caller["backend"].as_str())
        .unwrap_or_default()
        .to_owned();
    let r = reference(config, args, &who)?;
    let store = store(config, &r.project.0)?;
    let uuid = find(&store, &r.task)?.uuid().to_owned();
    let deadline = person_deadline();
    let mut admitted = store
        .admit_until(deadline)
        .ok_or_else(|| fail("The task is busy; refresh its report and try again."))?;
    let mut task = admitted.load_complete(&uuid).map_err(fail)?;
    // The settled facts come from the durable wait journal, read once: the
    // wait must be this consultation's own reservation and its producer the
    // attributed advisor, before the record is written.
    let wait = crate::state::waits::recorded_wait(&req.wait_id)
        .map_err(fail)?
        .ok_or_else(|| fail(
            "The consultation names a wait the journal no longer holds; refresh the wait and retry.",
        ))?;
    let reserved_task = &wait["payload"]["advisor_task"];
    if reserved_task["project"].as_str() != Some(r.project.0.as_str())
        || reserved_task["task"].as_str() != Some(uuid.as_str())
        || reserved_task["attempt"].as_str() != Some(attempt.as_str())
    {
        return Err(fail("The wait was not reserved for this exact task attempt."));
    }

    let executor: SessionKey = serde_json::from_value(reserved_task["executor"].clone()).map_err(fail)?;
    if executor != *own {
        return Err(fail("Only the original requester can record this reservation's outcome."));
    }
    let reserved_session = reserved_task["session_id"].as_str().unwrap_or_default();
    if !reserved_session.is_empty() && caller["session_id"].as_str() != Some(reserved_session) {
        return Err(fail("The requester no longer matches the original reservation."));
    }
    let requester_reference = reserved_task["requester_reference"]
        .as_str().ok_or_else(|| fail("The reservation has no verified requester reference."))?
        .to_owned();
    let advisor = frozen_advisor_facts(&wait)?;
    let facts = ConsultFacts {
        task_ref: r.task.clone(),
        attempt: attempt.clone(),
        checkpoint: req.checkpoint.clone(),
        wait_id: req.wait_id.clone(),
        outcome,
        delivery_request_id: req.delivery_request_id.clone(),
        requester_machine,
        requester_conversation,
        requester_name: wait["payload"]["waiter"]["name"].as_str().unwrap_or_default().to_owned(),
        requester_provider,
        advisor_agent: advisor.agent.clone(),
        advisor_conversation: advisor.conversation.clone(),
        advisor_session_id: advisor.session_id.clone(),
    };
    verify_consult_evidence(&facts, &wait)?;

    let input_digest = recorded_input_digest(&wait, &req.summary, outcome == Outcome::Late)?;

    let consultation = Consultation {
        checkpoint: req.checkpoint,
        task_ref: r.task.clone(),
        attempt: attempt.clone(),
        input_digest,
        wait_id: req.wait_id,
        outcome,
        advisor_name: advisor.name,
        advisor_agent: advisor.agent,
        advisor_account: advisor.account,
        advisor_run: advisor.run,
        advisor_conversation: advisor.conversation,
        advisor_reference: advisor.reference,
        requester_reference,
        delivery_request_id: req.delivery_request_id,
    };
    let history = task.view().map_err(fail)?;
    let initial = history.consultations().find(|entry| {
        entry.wait_id == consultation.wait_id && entry.outcome != Outcome::Late
    });
    let existing = if outcome == Outcome::Late {
        history.consultations().find(|entry| {
            entry.wait_id == consultation.wait_id && entry.outcome == Outcome::Late
        })
    } else {
        initial
    };
    if let Some(existing) = existing {
        if *existing != consultation {
            return Err(fail("This Advisor reservation already has a different recorded outcome."));
        }
        return Ok(json!({
            "project": {"id": r.project.0, "name": r.project.1},
            "consultation": existing,
            "task": view(&task, &r.project.1, true, &machines)?,
        }));
    }
    // The desktop settles the wait separately from the task. Reconcile a
    // missing cancellation from this exact reservation, even after the task
    // moved to a newer attempt. Save both facts in one task write.
    let cancellation = (outcome == Outcome::Late && initial.is_none()).then(|| Consultation {
        outcome: Outcome::Cancelled,
        delivery_request_id: None,
        ..consultation.clone()
    });
    let records = cancellation.iter().chain(std::iter::once(&consultation));
    let at = now();
    for record in records.clone() {
        task.record_consultation(record, own, &consultation_message(record), at).map_err(fail)?;
    }
    admitted.save(&mut task).map_err(fail)?;
    for record in records {
        let notice = consultation_notice(record, &caller, now_secs());
        let _ = crate::state::advisor_consultation_notice(&caller, &notice);
    }
    Ok(json!({
        "project": {"id": r.project.0, "name": r.project.1},
        "consultation": consultation,
        "task": view(&task, &r.project.1, true, &machines)?,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replacement_updates_each_hook_and_refuses_self_assignment_or_changed_membership() {
        let state = tempfile::tempdir().unwrap();
        let mut settings = advisor_settings::Store::open(state.path(), true).unwrap();
        let machine = uuid::Uuid::new_v4().to_string();
        let session = |tag: &str| Advisor {
            session_id: uuid::Uuid::new_v4().to_string(),
            name: format!("codex/example/{tag}"),
            agent: "codex".into(),
            journal_name: format!("codex/example/{tag}"),
            account: "example".into(),
            run: uuid::Uuid::new_v4().to_string(),
            conversation: uuid::Uuid::new_v4().to_string(),
            reference: String::new(),
        };
        let old = session("first");
        let new = session("second");
        let clients = [session("one"), session("two")];
        let resolve = |id: &str| Ok(clients.iter().find(|r| r.session_id == id).map(|row| {
            advisor_settings::Requester {
                run: row.run.clone(), conversation: row.conversation.clone(), journal_name: row.journal_name.clone(),
            }
        }));
        let original = clients.each_ref().map(|client| {
            let selected = selection(&machine, &Actor::Person, old.clone());
            let data = serde_json::to_string(&selected).unwrap();
            settings.set_binding(&client.session_id, Some(&data), &client.journal_name,
                &client.conversation, &json!({})).unwrap();
            selected.id
        });
        let archived = session("archived");
        let retired = serde_json::to_string(&selection(&machine, &Actor::Person, old.clone())).unwrap();
        settings.set_binding(&archived.session_id, Some(&retired), &archived.name, "", &json!({})).unwrap();
        let usage = settings.usage(&machine, &old.session_id, |id| resolve(id).map(|row| row.is_some())).unwrap().unwrap();
        assert_eq!(usage.count, 2);
        let apply = |store: &mut advisor_settings::Store, target: &Advisor| {
            replace_assignments(store, &machine, &Actor::Person, &old.session_id, target, &usage.revision, resolve)
        };
        assert!(apply(&mut settings, &old).is_err());
        assert!(apply(&mut settings, &clients[1]).is_err());
        assert_eq!(apply(&mut settings, &new).unwrap(), 2);
        assert_eq!(settings.binding(&archived.session_id).unwrap().unwrap(), retired);
        assert!(apply(&mut settings, &new).is_err());
        let mut ids = std::collections::HashSet::new();
        for client in clients {
            let bound = binding(&settings, &client.session_id).unwrap().unwrap();
            assert_eq!(bound.advisor.session_id, new.session_id);
            assert!(!original.contains(&bound.id));
            let record = json!({"session_id":client.session_id, "run_id":client.run, "conversation_id":client.conversation});
            let context = turn_context(state.path(), &record).unwrap();
            assert!(context.text.contains(&bound.id) && context.text.contains(&new.name));
            assert!(ids.insert(bound.id));
        }
    }

    #[test]
    fn a_hook_advances_only_to_the_version_it_rendered() {
        let state = tempfile::tempdir().unwrap();
        let mut settings = advisor_settings::Store::open(state.path(), true).unwrap();
        let requester = "3f2a9c1d-0b4e-4d6a-9c1d-2e3f4a5b6c7d";
        let mut record = json!({"session_id":requester,"run_id":"run-one","conversation_id":"conversation-one"});
        let binding = json!({"id":"a4af022c-5027-48aa-b9ab-f58b572ff8fe",
            "machine":"69f0801a-ae80-4c61-8bda-8a271b27399b","at":1,"authorized_by":{"kind":"person"},
            "advisor":{"name":"codex/example/advisor","session_id":"ce9a3225-fa50-489c-abf6-c9c1376d586b",
                "agent":"codex","account":"native-codex","run":"advisor-run","conversation":"advisor-conversation"}});
        settings.set_binding(requester, Some(&binding.to_string()), "codex/example/requester", "conversation-one", &json!({})).unwrap();
        let captured = settings.snapshot(requester).unwrap();
        let old_version = captured.version;
        settings.set_binding(requester, None, "codex/example/requester", "conversation-one", &json!({})).unwrap();
        drop(settings);

        let emitted = context_from_snapshot(&record, captured, false).unwrap();
        assert!(emitted.text.contains("codex/example/advisor"));
        record["advisor_context"] = emitted.marker;
        assert_eq!(record["advisor_context"]["version"], old_version);
        let removal = turn_context(state.path(), &record).unwrap();
        assert!(removal.text.contains("no assigned Advisor"));
        // Rendering alone, like a hook that failed before stdout, does not consume it.
        assert_eq!(turn_context(state.path(), &record).unwrap().marker, removal.marker);
        record["advisor_context"] = removal.marker;
        assert!(record["advisor_context"]["version"].as_i64().unwrap() > old_version);
        assert!(turn_context(state.path(), &record).is_none());
    }

    fn args(tail: &[&str]) -> Vec<String> {
        tail.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn the_outcome_maps_the_four_facts_and_refuses_anything_else() {
        assert_eq!(parse_outcome("consulted").unwrap(), Outcome::Consulted);
        assert_eq!(parse_outcome("unavailable").unwrap(), Outcome::Unavailable);
        assert_eq!(parse_outcome("cancelled").unwrap(), Outcome::Cancelled);
        assert_eq!(parse_outcome("late").unwrap(), Outcome::Late);
        for bad in ["", "CONSULTED", "consulting", "done", "revise"] {
            assert!(parse_outcome(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn the_input_digest_is_bounded_hex_and_changes_with_the_input() {
        let first = input_digest("a plan");
        assert_eq!(first.len(), 64);
        assert!(first.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(first, input_digest("a plan"));
        assert_ne!(first, input_digest("a different plan"));
        assert_eq!(input_digest(""), input_digest(""));
    }

    #[test]
    fn a_one_line_field_rejects_empty_over_bound_and_control_characters() {
        assert!(one_line("before-report-attempt", "checkpoint").is_ok());
        assert!(one_line("", "checkpoint").is_err());
        assert!(one_line("   ", "wait ID").is_err());
        assert!(one_line(&"x".repeat(NAME_BOUND + 1), "checkpoint").is_err());
        assert!(one_line("two\nlines", "checkpoint").is_err());
        assert!(one_line("w\u{0301}ord", "checkpoint").is_ok());
    }

    #[test]
    fn the_consult_command_requires_its_reference_attempt_and_json() {
        let id = "00000000-0000-4000-8000-000000000001";
        assert!(validate_consult(&args(&["orchard/T-234567", "--attempt", id, "--json"])).is_ok());
        assert!(validate_consult(&args(&["--attempt", id, "--json"])).is_err());
        assert!(validate_consult(&args(&["orchard/T-234567", "--json"])).is_err());
        assert!(validate_consult(&args(&["orchard/T-234567", "--attempt", "latest", "--json"])).is_err());
        assert!(validate_consult(&args(&["orchard/T-234567", "--attempt", id])).is_err());
        assert!(validate_consult(&args(&["orchard/T-234567", "--attempt", id, "--attempt", id, "--json"])).is_err());
        assert!(validate_consult(&args(&["orchard/T-234567", "--attempt", id, "--extra"])).is_err());
    }

    #[test]
    fn the_reservation_label_binds_the_task_attempt_and_checkpoint() {
        let attempt = "9d724474-4cf6-4be3-a00a-ae4b6feb064e";
        assert_eq!(
            consultation_label("T-234567", attempt, "before-report-attempt"),
            format!("advisor T-234567 {attempt} before-report-attempt")
        );
        // A different checkpoint, task or attempt is a different reservation:
        // the exact comparison in verify_consult_evidence refuses it,
        // including two attempts of the same task.
        assert_ne!(
            consultation_label("T-234567", attempt, "before-report-attempt"),
            consultation_label("T-234567", attempt, "before-stage-done")
        );
        assert_ne!(
            consultation_label("T-234567", attempt, "before-report-attempt"),
            consultation_label("T-999999", attempt, "before-report-attempt")
        );
        assert_ne!(
            consultation_label("T-234567", attempt, "before-report-attempt"),
            consultation_label(
                "T-234567",
                "11111111-2222-3333-4444-555555555555",
                "before-report-attempt"
            )
        );
        // The convention's parts parse back exactly.
        let label = consultation_label("T-234567", attempt, "before report attempt");
        let (task_ref, parsed_attempt, checkpoint) =
            parse_consultation_label(&label).unwrap();
        assert_eq!(task_ref, "T-234567");
        assert_eq!(parsed_attempt, attempt);
        assert_eq!(checkpoint, "before report attempt");
    }

    /// The Activity projection's wire format, from the production notice
    /// constructor: the seconds `at` the transcript multiplies by 1,000, the
    /// bare outcome word the shared label switch matches, and both sides with
    /// their exact identity. A hand-built client fixture cannot catch these;
    /// they are asserted here where the bytes are written.
    #[test]
    fn the_notice_constructor_writes_the_wire_format_the_transcript_reads() {
        let consultation = Consultation {
            checkpoint: "before-report-attempt".into(),
            task_ref: "T-234567".into(),
            attempt: "9d724474-4cf6-4be3-a00a-ae4b6feb064e".into(),
            input_digest: input_digest("a plan"),
            wait_id: "wa1".into(),
            outcome: Outcome::Consulted,
            advisor_name: "codex/zerus-work-a5495212/advisor-review".into(),
            advisor_agent: "codex".into(),
            advisor_account: "advisor@example.invalid".into(),
            advisor_run: "r1".into(),
            advisor_conversation: "c1".into(),
            advisor_reference:
                "zerus://session?machine=m1&name=codex%2Fexample%2Fadvisor&conversation=c1&run=r1"
                    .into(),
            requester_reference:
                "zerus://session?machine=m1&name=claude%2Fexample%2Frequester&conversation=q1&run=rq1"
                    .into(),
            delivery_request_id: Some("55555555-5555-4555-8555-555555555555".into()),
        };
        let caller =
            json!({"name": "claude/zerus-work-a5495212/advisor", "run_id": "run-one", "conversation_id": "conv-one"});
        let notice = consultation_notice(&consultation, &caller, 1_733_700_000.5);
        // The transcript renders `at` as `new Date(at * 1000)`: the notice
        // carries the seconds the wait journal uses, never the task record's
        // milliseconds.
        assert_eq!(notice["at"].as_f64(), Some(1_733_700_000.5));
        let advisor = &notice["advisor_consultation"];
        // The bare snake_case fact word, never a quoted JSON string, so the
        // shared label switch matches and translates it.
        assert_eq!(advisor["outcome"].as_str(), Some("consulted"));
        // Both sides with their exact identity.
        assert_eq!(
            advisor["requester_name"].as_str(),
            Some("claude/zerus-work-a5495212/advisor")
        );
        assert_eq!(
            advisor["requester_reference"].as_str(),
            Some(consultation.requester_reference.as_str())
        );
        assert_eq!(advisor["advisor_name"].as_str(), Some(consultation.advisor_name.as_str()));
        assert_eq!(advisor["advisor_reference"].as_str(), Some(consultation.advisor_reference.as_str()));
        assert_eq!(advisor["advisor_agent"].as_str(), Some("codex"));
        assert_eq!(advisor["advisor_account"].as_str(), Some("advisor@example.invalid"));
        assert_eq!(notice["source"].as_str(), Some("zerus_advisor"));
        assert_eq!(notice["origin"].as_str(), Some("task_notification"));
        // The notice identity is stable for this exact consultation fact, so a
        // repeated projection never reads as a second one; a different delivery
        // is a different identity.
        let again = consultation_notice(&consultation, &caller, 1_733_700_000.5);
        assert_eq!(notice["message_id"], again["message_id"]);
        let mut other = consultation.clone();
        other.delivery_request_id = Some("66666666-6666-4666-866666666666".into());
        let different = consultation_notice(&other, &caller, 1_733_700_000.5);
        assert_ne!(notice["message_id"], different["message_id"]);
    }

    #[test]
    fn the_live_recheck_confirms_the_resolved_session_and_conversation() {
        let session_id = "3f2a9c1d-0b4e-4d6a-9c1d-2e3f4a5b6c7d";
        let conversation = "advisor-conv";
        // The live read is the resolved session at the resolved conversation.
        let matching = json!({"session_id": session_id, "conversation_id": conversation});
        assert!(verify_live_identity(session_id, conversation, &matching).is_ok());
        // A namesake: the live read carries another session's durable ID, so
        // the session recheck refuses it even though the conversation matches.
        let namesake =
            json!({"session_id": "a1b2c3d4-e5f6-4a7b-8c9d-0e1f2a3b4c5d", "conversation_id": conversation});
        let err = verify_live_identity(session_id, conversation, &namesake).unwrap_err();
        assert!(err.message.contains("live session"), "{err}");
        // A moved conversation: the same session ID now at another conversation,
        // so the conversation recheck refuses it even though the session matches.
        let moved = json!({"session_id": session_id, "conversation_id": "other-conv"});
        let err = verify_live_identity(session_id, conversation, &moved).unwrap_err();
        assert!(err.message.contains("live conversation"), "{err}");
        // A live read carrying neither part is refused for the session it
        // cannot confirm (the session recheck runs first).
        let absent = json!({});
        assert!(verify_live_identity(session_id, conversation, &absent)
            .unwrap_err()
            .message
            .contains("live session"));
        // An empty resolved part is not rechecked: a resolution that never
        // verified it is not refused for it.
        let no_session = json!({"conversation_id": conversation});
        assert!(verify_live_identity("", conversation, &no_session).is_ok());
        let no_conversation = json!({"session_id": session_id});
        assert!(verify_live_identity(session_id, "", &no_conversation).is_ok());
    }
}
