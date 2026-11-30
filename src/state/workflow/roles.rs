//! Session Workflow roles: who performs each role's steps. A role is
//! performed in one of four ways, chosen per role with the draft and pinned
//! with the revision on Apply:
//!
//! - `chat`: the workflow's own chat, by prompt, in the context it has;
//! - `chat-clean`: the workflow's own chat with its context cleared before
//!   each step of the role (one step at a time, for local models);
//! - `session`: another session on this computer, named;
//! - `new`: a session Zerus starts for the role (agent, account, model,
//!   effort) the first time a step of the role runs, kept for later steps.
//!
//! A role may also carry a persona: who the role is and how it works, put
//! before every step message the role receives.
use std::time::{Duration, Instant};

use super::*;
use super::super::teams::dispatcher;

/// A role's persona and request texts stay small enough for one message.
const PERSONA_LIMIT: usize = 4000;
/// How long a new role session may take to appear and become ready.
const APPEAR: Duration = Duration::from_secs(120);
const READY: Duration = Duration::from_secs(240);
/// How long a cleared context may take to be confirmed.
const CLEARED: Duration = Duration::from_secs(60);
/// The earlier results a step outside the chat's own context is given.
const EARLIER_LIMIT: usize = 3000;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Spec {
    pub agent: String,
    pub account: String,
    pub model: String,
    pub effort: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Mode {
    Chat,
    Clean,
    Session(String),
    New(Spec),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Executor {
    pub mode: Mode,
    pub persona: String,
}

impl Executor {
    /// Whether the step arrives without the chat's own context, so it needs
    /// the request and the earlier results spelled out.
    pub(super) fn outside(&self) -> bool {
        !matches!(self.mode, Mode::Chat)
    }
}

/// One role's binding as saved: an object with a `mode`, or (as first
/// saved) a session name, empty for the chat.
pub(super) fn parse(value: Option<&Value>) -> Executor {
    let text = |value: &Value, key: &str| value.get(key).and_then(Value::as_str).unwrap_or_default().trim().to_owned();
    match value {
        Some(Value::String(name)) if !name.trim().is_empty() => Executor { mode: Mode::Session(name.trim().to_owned()), persona: String::new() },
        Some(value @ Value::Object(_)) => {
            let persona = text(value, "persona");
            let mode = match value.get("mode").and_then(Value::as_str).unwrap_or("chat") {
                "chat-clean" => Mode::Clean,
                "session" if !text(value, "session").is_empty() => Mode::Session(text(value, "session")),
                "new" if !text(value, "agent").is_empty() => Mode::New(Spec {
                    agent: text(value, "agent"),
                    account: text(value, "account"),
                    model: text(value, "model"),
                    effort: text(value, "effort"),
                }),
                _ => Mode::Chat,
            };
            Executor { mode, persona }
        }
        _ => Executor { mode: Mode::Chat, persona: String::new() },
    }
}

/// Refuses a binding that could not be performed or would not fit a message.
pub(super) fn validate(role: &str, value: &Value) -> anyhow::Result<()> {
    if role.trim().is_empty() || role.len() > 64 {
        bail!("A role name is 1 to 64 characters");
    }
    match value {
        Value::String(name) if name.len() <= 400 => Ok(()),
        Value::Object(fields) => {
            for (key, field) in fields {
                let limit = match key.as_str() {
                    "mode" | "agent" => 32,
                    "session" => 400,
                    "account" | "model" | "effort" => 200,
                    "persona" => PERSONA_LIMIT,
                    _ => bail!("Role {role}: unknown field {key}"),
                };
                let Some(text) = field.as_str() else { bail!("Role {role}: {key} is text") };
                if text.chars().count() > limit {
                    bail!("Role {role}: {key} is longer than {limit} characters");
                }
            }
            let mode = fields.get("mode").and_then(Value::as_str).unwrap_or("chat");
            let has = |key: &str| fields.get(key).and_then(Value::as_str).is_some_and(|text| !text.trim().is_empty());
            match mode {
                "chat" | "chat-clean" => Ok(()),
                "session" if has("session") => Ok(()),
                "session" => bail!("Role {role}: choose the session that performs it"),
                "new" if has("agent") => {
                    let agent = fields["agent"].as_str().unwrap_or_default();
                    if !agent.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '-') {
                        bail!("Role {role}: {agent} is not an agent");
                    }
                    Ok(())
                }
                "new" => bail!("Role {role}: choose the agent of its new session"),
                other => bail!("Role {role}: {other} is not a way to perform a role"),
            }
        }
        _ => bail!("Role {role}: a binding is a session name or an object"),
    }
}

/// The binding of `role` in the attached revision.
pub(super) fn of(place: &Place, role: &str) -> anyhow::Result<Executor> {
    let attachment = place.attachment()?.ok_or_else(|| anyhow!("No workflow is attached to this session"))?;
    Ok(parse(attachment.set.get("executors").and_then(|executors| executors.get(role))))
}

/// The session that receives the role's step, made ready for it: the chat
/// (cleared first for `chat-clean`), the named session, or the role's own
/// session, started the first time. An error means nothing reached the agent.
pub(super) fn target(place: &Place, role: &str, executor: &Executor) -> anyhow::Result<Value> {
    match &executor.mode {
        Mode::Chat => Ok(place.record.clone()),
        Mode::Clean => cleared(&place.record),
        Mode::Session(name) if name == string(&place.record, "name") => Ok(place.record.clone()),
        Mode::Session(name) => {
            let record = read(name).map_err(|error| anyhow!("Role {role} is performed by {name}, which cannot be used: {error}"))?;
            if string(&record, "run_id").is_empty() {
                bail!("Role {role} is performed by {name}, which is not running; resume it or choose another way");
            }
            Ok(record)
        }
        Mode::New(spec) => started(place, role, spec),
    }
}

/// The journal key of the session started for `role` of this chat's workflow.
fn key(place: &Place, role: &str) -> String {
    format!("{}/{}", place.session, slug(role))
}

fn spec_json(spec: &Spec) -> Value {
    json!({"agent": spec.agent, "account": spec.account, "model": spec.model, "effort": spec.effort})
}

/// The role's own session: the one started before for the same agent,
/// account, model and effort while it still runs, else a new one.
fn started(place: &Place, role: &str, spec: &Spec) -> anyhow::Result<Value> {
    let key = key(place, role);
    let entry = place.ledger.get("workflow-executor", &key)?;
    if let Some(entry) = &entry {
        if entry.set.get("spec") == Some(&spec_json(spec)) {
            let name = entry.set.get("name").and_then(Value::as_str).unwrap_or_default();
            if !name.is_empty() {
                if let Ok(record) = read(name) {
                    if !string(&record, "run_id").is_empty() {
                        return Ok(record);
                    }
                }
            } else if let Some(launch) = entry.set.get("launch").and_then(Value::as_str).filter(|launch| !launch.is_empty()) {
                // A start that was not seen to finish: adopt it if it appeared.
                if let Some(record) = adopt(place, &key, launch, Duration::from_secs(5))? {
                    return Ok(record);
                }
            }
        }
    }
    let folder = string(&place.record, "cwd");
    if folder.is_empty() {
        bail!("This chat has no folder for the role's session to start in");
    }
    let launch = uuid::Uuid::new_v4().to_string();
    // The start is written before it happens, so a start that may have
    // happened is adopted later instead of started twice.
    let set = object(json!({"session": place.session, "role": role, "name": "", "launch": launch, "spec": spec_json(spec)}));
    let expected = entry.as_ref().map(|entry| entry.heads.clone()).unwrap_or_default();
    written(place.ledger.write("workflow-executor", &key, set, &expected))?;
    let intro = format!(
        "You perform the role {role} in the Session Workflow of the chat {}. Its steps arrive as messages that begin with \
         [Session Workflow]. Until one arrives do nothing and reply only: Ready.",
        string(&place.record, "name")
    );
    let tag = format!("wf-{}", dispatcher::tag(role));
    let args = launch_args(spec, folder, &tag, &launch, &intro);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let output = dispatcher::hgs("", &args, None, Duration::from_secs(120))?;
    if !output.status.success() {
        bail!("The role's session did not start: {}", String::from_utf8_lossy(&output.stderr).trim());
    }
    adopt(place, &key, &launch, APPEAR)?.ok_or_else(|| anyhow!("The role's session started but was not seen within {} s; run the step again", APPEAR.as_secs()))
}

/// Finds the session started with `launch`, records its name and waits for
/// its first turn to end.
fn adopt(place: &Place, key: &str, launch: &str, within: Duration) -> anyhow::Result<Option<Value>> {
    let began = Instant::now();
    let name = loop {
        if let Some(found) = listing()?.into_iter().find(|seen| seen.host.is_empty() && seen.launch_id == launch) {
            break found.name;
        }
        if began.elapsed() > within {
            return Ok(None);
        }
        std::thread::sleep(Duration::from_secs(2));
    };
    if let Some(entry) = place.ledger.get("workflow-executor", key)? {
        let mut set = entry.set.clone();
        set.insert("name".into(), json!(name));
        // The name is a convenience: a lost write is found again by launch.
        let _ = place.ledger.write("workflow-executor", key, set, &entry.heads);
    }
    let began = Instant::now();
    while began.elapsed() < READY {
        if listing()?.into_iter().any(|seen| seen.host.is_empty() && seen.name == name && seen.free) {
            return read(&name).map(Some).map_err(|error| anyhow!("{name}: {error}"));
        }
        std::thread::sleep(Duration::from_secs(3));
    }
    bail!("The role's session {name} is not ready after {} s; run the step again when it is", READY.as_secs())
}

fn listing() -> anyhow::Result<Vec<dispatcher::Seen>> {
    let output = dispatcher::hgs("", &["ls", "--json", "--no-archives"], None, Duration::from_secs(15))?;
    if !output.status.success() {
        bail!("{}", String::from_utf8_lossy(&output.stderr).trim());
    }
    let listing: Value = serde_json::from_slice(&output.stdout).context("hgs ls")?;
    Ok(dispatcher::seen(&listing))
}

/// The `hgs` arguments that start a role's session in `folder`, as a team
/// starts a member's: terminal agents detached with their model and effort
/// after `--` and a first message; OpenCode and DeepSeek take theirs as hgs
/// options.
pub(super) fn launch_args(spec: &Spec, folder: &str, tag: &str, launch: &str, intro: &str) -> Vec<String> {
    let mut args: Vec<String> = vec![spec.agent.clone(), folder.into(), "--new".into(), "-n".into(), tag.into(), "--launch-id".into(), launch.into()];
    let terminal = spec.agent != "dsh" && spec.agent != "opencode";
    if terminal {
        args.push("-d".into());
    }
    if !spec.account.is_empty() {
        args.extend(["--account".into(), spec.account.clone()]);
    }
    if !terminal && !spec.model.is_empty() {
        args.extend(["--model".into(), spec.model.clone()]);
        if !spec.effort.is_empty() {
            args.extend(["--effort".into(), spec.effort.clone()]);
        }
    }
    if terminal {
        args.push("--".into());
        args.extend(dispatcher::agent_args(&spec.agent, &spec.model, &spec.effort));
        args.push(intro.into());
    }
    args
}

/// Clears the chat's context with its agent's own command and waits until
/// the new conversation shows; the record then names it.
fn cleared(record: &Value) -> anyhow::Result<Value> {
    let name = string(record, "name");
    let agent = string(record, "agent");
    if !dispatcher::native_context(agent, "clear") {
        bail!("{agent} has no command that clears its context; perform the role in this chat as it is, or in another session");
    }
    let before = string(record, "conversation_id").to_owned();
    let input = json!({"request_id": uuid::Uuid::new_v4().to_string(), "expected_run_id": string(record, "run_id"),
        "expected_conversation_id": before});
    let output = dispatcher::hgs("", &["clear-context", name, "--json"], Some(&input), Duration::from_secs(120))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!("The context was not cleared: {}", stderr.lines().next().unwrap_or("refused").trim());
    }
    let receipt: Value = serde_json::from_slice(&output.stdout).context("clear-context receipt")?;
    let status = receipt["status"].as_str().unwrap_or_default();
    if !matches!(status, "confirmed" | "submitted" | "in_progress") {
        bail!("The context clear answered {status}; nothing was sent");
    }
    let began = Instant::now();
    loop {
        let now = read(name).map_err(|error| anyhow!("{name}: {error}"))?;
        let conversation = string(&now, "conversation_id");
        // A confirmed clear is proven by the command; a submitted one shows
        // as the new conversation in the record.
        if status == "confirmed" || !conversation.is_empty() && conversation != before {
            return Ok(now);
        }
        if began.elapsed() > CLEARED {
            bail!("The context clear was not confirmed within {} s; nothing was sent", CLEARED.as_secs());
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// What a step message begins with for a role that has a persona.
pub(super) fn persona(role: &str, executor: &Executor) -> String {
    if executor.persona.is_empty() {
        String::new()
    } else {
        format!("\nYou are {role}: {}\n", executor.persona)
    }
}

/// The results earlier steps of the run reported, for a step that arrives
/// without the chat's context: the newest of each step, in the order of the
/// definition, bounded.
pub(super) fn earlier(def: &Definition, results: &Value, node: &str) -> String {
    let mut text = String::new();
    for step in &def.nodes {
        if step.id == node {
            continue;
        }
        let Some(result) = results.get(&step.id).filter(|result| !result.is_null()) else { continue };
        let label = if step.label.trim().is_empty() { step.id.as_str() } else { step.label.trim() };
        let line = format!("- {label}: {}\n", clip(&result.to_string(), 400));
        if text.len() + line.len() > EARLIER_LIMIT {
            text.push_str("- (more results are in the run journal)\n");
            break;
        }
        text.push_str(&line);
    }
    if text.is_empty() { text } else { format!("\nResults so far:\n{text}") }
}

/// The message that asks a role to review the work reported before it.
#[allow(clippy::too_many_arguments)]
pub(super) fn review_message(label: &str, run: &str, role: &str, executor: &Executor, request: &str, reviewed: Option<(String, String, Value)>,
    outcomes: &[String], example: &Value) -> String {
    let mut text = format!("[Session Workflow] Review \"{label}\" of run {run}, as {role}.\n{}\nRequest: {request}\n", persona(role, executor));
    match reviewed {
        Some((step, outcome, result)) => text.push_str(&format!(
            "\nJudge the work of step \"{step}\", which reported {outcome} with:\n{}\n",
            clip(&result.to_string(), 2000)
        )),
        None => text.push_str("\nJudge the work done so far in this run.\n"),
    }
    let first = outcomes.first().cloned().unwrap_or_default();
    text.push_str(&format!(
        "\nGive exactly one verdict ({}). Every verdict other than {first} needs a reason in result.reason; give the reason for {first} too when there is one. \
         Judge only: change nothing yourself.\n\necho '{example}' | hgs project workflow report --json\n",
        outcomes.join(", ")
    ));
    text
}
