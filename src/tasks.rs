//! `hgs task`: the project task tracker on this computer. Tasks are Loro
//! documents kept by `zerus-replica` below `<state dir>/replica`; every
//! command prints JSON. See docs/superpowers/specs/2026-10-13-project-task-queue-design.md
//! and docs/superpowers/specs/2026-10-18-task-replication-loro-design.md.
//!
//! Lock order: catalog lookups (project, machine identity) happen before the
//! project store is opened, and stdin is read before it too; the hgs state lock
//! (taken when pasting) is only ever taken while holding the project lock.
use crate::cli::{Error, Result};
use crate::config::Config;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::Read;
use std::time::{SystemTime, UNIX_EPOCH};
use zerus_replica::{
    cancel_message, execution::ReportKind, task_dispatch_content, Actor, Position, ProjectStore,
    ReviewAssignment, ReviewOwner, SessionKey, Settings, Stage, Target, TaskAttachment, TaskDoc,
    Tools, MAX_TEXT,
};

mod answers;
pub(crate) mod advisor;
mod cancel_attempt;
mod reports;
pub(crate) mod controls;
pub(crate) mod attempts;
mod cancellation;
mod recovery;
mod cutover;
mod copy_review;
mod dispatch;
mod mobile;
mod mobile_edits;
mod phone;
mod sessions;
mod messages;
mod history;
mod quick_review;
pub(crate) mod technical_review;
mod index;
mod teams;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) mod person;
mod team_deliver;
#[cfg(all(test, unix))]
pub(crate) use team_deliver::planned::write as create_planned_task_for_test;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) use team_deliver::{PROJECT_LIMIT, TERMINAL_WAITING};
#[cfg(all(test, unix))]
pub(crate) use team_deliver::{blocked_handout, waiting_handout, Blocked, RealHandout};
#[cfg(test)]
#[allow(unused_imports)] // The Teams actor's isolated CLI fixture supplies native input.
pub(crate) use team_deliver::FIXTURE_NATIVE_INPUT;
#[cfg(all(test, unix))]
pub(crate) use team_deliver::fixture_delivery;

pub(crate) mod native_team;

pub(crate) fn mobile_digests(config: &Config) -> Result<Value> {
    phone::digests(config)
}

/// A send that pasted the prompt but could not record it: its outcome is
/// uncertain, and the phone's receipt says so.
const SENT_UNRECORDED: &str = "the prompt was sent, but the task could not record it";

// The Teams actor's measurement of a removed reviewer's stage (zerus-63rru.77).
#[cfg(all(test, unix))]
pub(crate) use team_deliver::{
    fence_delivery_cycle, removed_stage_cancel, with_legacy_cancel, RealCancel,
};

/// Whether a failed send may have pasted its prompt: it was sent but not
/// recorded, or its delivery is uncertain (the paste began, Enter or the
/// receipt did not follow). Never "nothing was sent" then.
fn paste_uncertain(message: &str) -> bool {
    message.starts_with(SENT_UNRECORDED) || message.starts_with("delivery uncertain")
}

const USAGE: &str = "usage: hgs task list --project P [--stage S] | list --project P --stage S --limit 1..200 [--after CURSOR|--before CURSOR] [--if-revision R] [--session ID [--host ALIAS]] [--query TEXT] [--review-lane all|person|technical|triage|team] [--quick-review work|all|ready|check|rework|parked|unclassified|unresolved] | get REF [--history-limit 1..80 [--history-before CURSOR] [--attachments metadata]] | attachment REF --file N [--entry ID] | add|add-reviewed --project P [--backlog] [--start] [--team TEAM [--role ROLE] [--pipeline PIPELINE]] [--target SESSION|any [--host ALIAS]] [--title TITLE [--request-id UUID]] [--position N] | add-technical --start --criterion TEXT [--project P] [--title TITLE [--request-id UUID]] | edit REF | review-owner REF person|technical|unspecified [--expect-revision R] | quick-review REF --json (guard JSON on stdin) | rename REF | move REF --top|--before REF|--after REF|--position N | stage REF backlog|todo|done | target REF SESSION|any|new-session|subagent|team TEAM [--role ROLE] [--pipeline PIPELINE] [--retain-review REV [--team-reviewer MEMBER]] [--parent SESSION] [--host ALIAS] | send REF [--session SESSION [--host ALIAS]] | team-deliver REF --json [--recover-only] | team-done REF --json | team-clear REF --json | team-cancel REF --json | team-stage --json | team-planned --json | start-plan REF --json | start-deliver REF --json [--recover-only] | cancel REF [--reason TEXT] | cancel-attempt REF --attempt UUID [--reason TEXT] | cancel-execution REF --json (guard JSON on stdin) | recover-execution REF --json (person decision on stdin) | handoff REF --session SESSION [--host ALIAS] | start REF | report REF [--progress|--ready|--blocked] [--considered REV] | report-attempt REF --attempt UUID [--progress|--ready|--blocked] [--considered REV] | comment REF [--content-json] | message REF --request-id UUID --mode queue|send|reopen|note [--expect-dispatch ID] [--content-json] | message-reviewed REF --request-id UUID --mode reopen --expect-dispatch ID --expect-history-revision REV --expect-report-id ID [--content-json] | worker REF --subagent ID --request-id REQUEST | settings --project P [--set] | advisor-binding --json | advisor REF --attempt UUID [--project P] --json | review-copy --project P --uuid UUID [--confirm FINGERPRINT] --json | cutover --project P [--hold on|off [--confirm]] | digests --json | exchange --json | mobile-send|mobile-cancel|mobile-done --json
  REF is T-xxxxxx with --project P, or PROJECT/T-xxxxxx; texts and --set settings are read from stdin;
  a change an agent makes prints one line, and --json prints the task";

/// What Claude Code and Codex sessions read about the project's tasks each time
/// their SessionStart hooks run (spec "Instructions at session start").
const AGENT_INSTRUCTIONS: &str = concat!(
    "Zerus tasks are this project's shared task list. Run `hgs task` in your shell: it acts as your session, on your session's project; `hgs guide tasks` lists the commands. Texts go on stdin, for example hgs task report <ref> <<'EOF' ... EOF.\n\n",
    "Filing. When the person says \"поставь таск\", \"добавь задачу\", \"запиши задачу\", \"в очередь\", \"на потом\", \"file a task\", \"add to the queue\" or \"for later\", file it with `hgs task add`. Never put these into TodoWrite or your own plan. For work you are already doing, use `hgs task add --start` or `hgs task start <ref>`; this records In progress without sending a duplicate message. Plain add only queues later work. New tasks go to the end of To do unless the person names a place (--backlog, --position N).\n\n",
    "Working. A message starting \"[Zerus task <ref>]\" is a task for you; do it like any request from the person. When the prompt says the task was sent before, read its history with `hgs task get <ref>` before you start. Acknowledge a dispatched task with the `hgs task start` command its prompt pins before working; this does not send it again. For a subagent plan, register the native worker first. If you need the person, ask in this conversation as usual. When the work is done, or you find that it cannot be done, report with the command supplied for that execution: pinned `hgs task report-attempt <ref> --attempt UUID` for managed work, or `hgs task report <ref>` for explicitly legacy work. Say what you changed, how you checked it, and what is left undone or why it cannot be done. A successful final report closes ordinary tasks unless review was requested. Add --blocked when you cannot complete the work. Add --progress to that same command for an update while work continues; it keeps the task In progress. Keep the original attempt UUID from the task prompt or start acknowledgement; never substitute the latest attempt ID. An explicit legacy start prints the ordinary report command. A history-only report succeeded as a history write and did not move the task; do not retry that duplicate.\n\n",
    "Cancelled. \"[Zerus task <ref> cancelled]\" means stop that task now and follow the message.\n\n",
    "Managing. `hgs task list` and `hgs task get` show tasks and their history; move, stage, target, edit, send and cancel change them as the person can. Accept a task (`hgs task stage <ref> done`) only when the person asks you to.\n\n",
    "Comments. `hgs task comment <ref>` adds a note for people and agents; it is never pasted into a session."
);

/// The SessionStart hook output that gives a session of `agent` the task
/// instructions; other agents get them once their hooks are reviewed.
pub(crate) fn session_context(agent: &str) -> Option<Value> {
    matches!(agent, "claude" | "codex").then(|| {
        let instructions = controls::session_instructions(AGENT_INSTRUCTIONS);
        json!({"hookSpecificOutput": {"hookEventName": "SessionStart", "additionalContext": instructions}})
    })
}

fn fail(message: impl std::fmt::Display) -> Error {
    Error::new(1, message.to_string())
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

fn stdin_text(what: &str) -> Result<String> {
    let mut bytes = Vec::new();
    std::io::stdin()
        .take(MAX_TEXT as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(fail)?;
    if bytes.len() > MAX_TEXT {
        return Err(fail(format!("the {what} is longer than 64 KiB")));
    }
    String::from_utf8(bytes).map_err(|_| fail(format!("the {what} is not UTF-8")))
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Content {
    text: String,
    #[serde(default)]
    attachments: Option<Vec<TaskAttachment>>,
}

fn stdin_content(args: &[String]) -> Result<Content> {
    if !flag(args, "--content-json") { return Ok(Content { text: stdin_text("prompt")?, attachments: None }); }
    let mut bytes = Vec::new();
    std::io::stdin().take(29 * 1024 * 1024 + 1).read_to_end(&mut bytes).map_err(fail)?;
    if bytes.len() > 29 * 1024 * 1024 { return Err(fail("task content exceeds 29 MiB")); }
    serde_json::from_slice(crate::state::without_bom(&bytes)).map_err(fail)
}

/// Refuses an agent's empty text with where it goes: agents tend to pass texts
/// as arguments. The person's tools validate first and read the task's own
/// refusal.
fn agent_text(text: &str, action: &str, who: &Actor) -> Result<()> {
    if !matches!(who, Actor::Agent(_)) || !text.trim().is_empty() {
        return Ok(());
    }
    let (what, example) = match action {
        "add" => ("prompt", "add"),
        "edit" => ("prompt", "edit REF"),
        "rename" => ("title", "rename REF"),
        "comment" => ("comment", "comment REF"),
        _ => ("report", "report REF"),
    };
    Err(fail(format!(
        "the {what} is empty; give it on stdin, for example: hgs task {example} <<'EOF'"
    )))
}

fn option<'a>(args: &'a [String], name: &str) -> Result<Option<&'a str>> {
    match args.iter().position(|a| a == name) {
        Some(i) => args
            .get(i + 1)
            .map(|v| Some(v.as_str()))
            .ok_or_else(|| fail(format!("{name} needs a value"))),
        None => Ok(None),
    }
}

fn flag(args: &[String], name: &str) -> bool {
    args.iter().any(|a| a == name)
}

/// The project's catalog ID and current name, by ID or name.
fn project(config: &Config, wanted: &str) -> Result<(String, String)> {
    project_in(&crate::swarm::projects(config).map_err(fail)?, wanted)
}

/// The project `wanted` (an ID, or a name only one project has) names among
/// `projects`.
fn project_in(projects: &[(String, String)], wanted: &str) -> Result<(String, String)> {
    if let Some(found) = projects.iter().find(|(id, _)| id == wanted) {
        return Ok(found.clone());
    }
    let named: Vec<_> = projects.iter().filter(|(_, name)| name == wanted).collect();
    match named.as_slice() {
        [one] => Ok((*one).clone()),
        [] => Err(fail(format!("no project {wanted:?} in the catalog"))),
        _ => Err(fail(format!(
            "{wanted:?} names more than one project; use its ID"
        ))),
    }
}

/// The project a command works on when it names none: the calling agent's
/// session's catalog project. The person is told `missing`.
fn own_project(config: &Config, who: &Actor, missing: &str) -> Result<(String, String)> {
    let Actor::Agent(own) = who else {
        return Err(fail(missing));
    };
    if let Some(found) = crate::swarm::session_project(config, &own.session).map_err(fail)? {
        return Ok(found);
    }
    // P4: a team member's worktree is not a catalog session. The team names
    // the project (project_id, label or team folder), and a member worktree in
    // a project folder infers it from the folder itself.
    if let Some((id, label, folder)) = crate::state::teams::project_for_session(&own.session) {
        for wanted in [id, label] {
            if wanted.trim().is_empty() {
                continue;
            }
            if let Ok(found) = project(config, &wanted) {
                return Ok(found);
            }
        }
        if !folder.trim().is_empty() {
            if let Some(found) = project_from_directory(config, std::path::Path::new(&folder)) {
                return Ok(found);
            }
        }
        // Only a team member may infer its project from the process folder;
        // other sessions keep the old refusal.
        if let Ok(current) = std::env::current_dir() {
            if let Some(found) = project_from_directory(config, &current) {
                return Ok(found);
            }
        }
    }
    Err(fail(format!(
        "{} belongs to no project; name one: PROJECT/T-xxxxxx or --project P",
        own.session
    )))
}

/// The catalog project a folder belongs to, as the initial grouping reads it.
fn project_from_directory(config: &Config, folder: &std::path::Path) -> Option<(String, String)> {
    let value = crate::swarm::directory_project(config, folder)?;
    let id = value["project_id"].as_str()?;
    project(config, id).ok()
}

/// `--project P`, or the calling agent's own project.
fn project_arg(config: &Config, args: &[String], who: &Actor) -> Result<(String, String)> {
    match option(args, "--project")? {
        Some(wanted) => project(config, wanted),
        None => own_project(config, who, USAGE),
    }
}

/// A task reference: `PROJECT/T-xxxxxx`, or `T-xxxxxx` (or a UUID) with
/// `--project`, or of the calling agent's own project.
struct Reference {
    project: (String, String),
    task: String,
}

fn reference(config: &Config, args: &[String], who: &Actor) -> Result<Reference> {
    reference_by(config, args, who, None)
}

/// `reference`, its catalog reads within `entry` when given: the machines'
/// identity and projects read there, and the agent's own project read by
/// then (#1519 review: an attempt's whole entry counts against its budget).
fn reference_by(
    config: &Config,
    args: &[String],
    who: &Actor,
    entry: Option<(&[(String, String)], std::time::Instant)>,
) -> Result<Reference> {
    let value = args.first().ok_or_else(|| fail(USAGE))?;
    let (project_name, task) = match value.rsplit_once('/') {
        Some((project, task)) => (Some(project), task),
        None => (option(args, "--project")?, value.as_str()),
    };
    let missing = "name the project: PROJECT/T-xxxxxx or --project P";
    let found = match (project_name, entry) {
        (Some(name), None) => project(config, name)?,
        (Some(name), Some((projects, _))) => project_in(projects, name)?,
        (None, None) => own_project(config, who, missing)?,
        (None, Some((_, deadline))) => {
            let Actor::Agent(own) = who else {
                return Err(fail(missing));
            };
            crate::swarm::session_project_until(config, &own.session, deadline)
                .map_err(fail)?
                .ok_or_else(|| fail(BUSY))?
                .ok_or_else(|| {
                    fail(format!(
                        "{} belongs to no project; name one: PROJECT/T-xxxxxx or --project P",
                        own.session
                    ))
                })?
        }
    };
    Ok(Reference {
        project: found,
        task: task.to_owned(),
    })
}

/// New replica subfolders inherit this root's private Windows ACL.
pub(crate) fn replica_root(config: &Config) -> std::io::Result<std::path::PathBuf> {
    let root = config.state.join("replica");
    #[cfg(windows)]
    crate::platform::private_dir(&root)?;
    Ok(root)
}

/// An attempt command's entry, refused past its budget: nothing was sent.
const BUSY: &str = "the project's tasks are busy past this command's budget; nothing was sent";

/// This computer's machines and the catalog's projects, read in one catalog
/// admission no later than `deadline`.
fn entry_until(
    config: &Config,
    deadline: std::time::Instant,
) -> Result<(Machines, Vec<(String, String)>)> {
    let (here, projects) = crate::swarm::identity_and_projects_until(config, deadline)
        .map_err(fail)?
        .ok_or_else(|| fail(BUSY))?;
    Ok((machines_for(config, here)?, projects))
}

/// The project's store, its lock waited for no later than `deadline`.
fn store_until(
    config: &Config,
    project_id: &str,
    deadline: std::time::Instant,
) -> Result<ProjectStore> {
    let wait = deadline.saturating_duration_since(std::time::Instant::now());
    ProjectStore::open_within(&replica_root(config).map_err(fail)?, project_id, wait)
        .map_err(fail)?
        .filter(|_| std::time::Instant::now() < deadline)
        .ok_or_else(|| fail(BUSY))
}

fn store(config: &Config, project_id: &str) -> Result<ProjectStore> {
    ProjectStore::open(&replica_root(config).map_err(fail)?, project_id).map_err(fail)
}

/// This computer and the swarm members it verified itself, by SSH alias.
struct Machines {
    here: String,
    /// This computer's own names (`HGS_SELF`, else its hostname), which
    /// `hgs machine ls` reports as local and never lists as a peer.
    selves: Vec<String>,
    peers: BTreeMap<String, String>,
    bindings: Vec<Value>,
    bindings_complete: bool,
}

fn machines(config: &Config) -> Result<Machines> {
    machines_for(config, crate::swarm::local_node_id(config).map_err(fail)?)
}

fn machines_for(config: &Config, here: String) -> Result<Machines> {
    let mut machines = machine_routes(config, here);
    let inventory = crate::state::task_bindings().map_err(fail)?;
    machines.bindings = inventory.rows;
    machines.bindings_complete = inventory.complete;
    Ok(machines)
}

/// Machine names need no session inventory. List admission and paging happen
/// before the selected rows ask for their local routing metadata.
fn machine_routes(config: &Config, here: String) -> Machines {
    #[cfg(unix)]
    let peers = crate::swarm::verified_bindings(config, &here);
    #[cfg(not(unix))]
    let peers = BTreeMap::new();
    Machines {
        here,
        selves: config.selves.clone(),
        peers,
        bindings: Vec::new(),
        bindings_complete: false,
    }
}

impl Machines {
    /// The computer `--host ALIAS` names, or this one without it or by one
    /// of its own names.
    fn node(&self, host: Option<&str>) -> Result<String> {
        match host.filter(|h| !h.is_empty()) {
            None => Ok(self.here.clone()),
            Some(alias) if self.selves.iter().any(|name| name == alias) => Ok(self.here.clone()),
            Some(alias) => self.peers.get(alias).cloned().ok_or_else(|| {
                fail(format!("{alias} is not a verified computer of this swarm; omit --host for this computer"))
            }),
        }
    }

    /// The alias of a verified member by its node.
    fn alias(&self, node: &str) -> Option<String> {
        self.peers.iter().find(|(_, id)| id.as_str() == node).map(|(alias, _)| alias.clone())
    }

    /// How callers name a computer: "" for this one, a verified member's
    /// alias, or null when this computer does not know it.
    fn host(&self, node: &str) -> Value {
        if node == self.here {
            return json!("");
        }
        self.peers
            .iter()
            .find(|(_, id)| id.as_str() == node)
            .map_or(Value::Null, |(alias, _)| json!(alias))
    }
}

/// What an agent needs for an action reserved to the person: the person's own
/// request in its own conversation (zerus-46l1q). `None` for the person; a
/// refusal names `rule` and how to ask. The writer records the request's
/// identity with the action and checks it again before it writes.
pub(super) fn person_request_for(
    who: &Actor,
    rule: &str,
) -> Result<Option<crate::caller::PersonRequest>> {
    let Actor::Agent(own) = who else {
        return Ok(None);
    };
    let request = crate::caller::person_request().map_err(|why| fail(format!("{rule}: {why}")))?;
    if !request.is_of(own) {
        return Err(fail(format!(
            "{rule}: the person's request belongs to another session; {}",
            crate::caller::ASK
        )));
    }
    Ok(Some(request))
}

/// Checks `request` again just before its writer writes.
pub(super) fn recheck(request: Option<&crate::caller::PersonRequest>) -> Result<()> {
    request.map_or(Ok(()), |request| request.recheck().map_err(fail))
}

/// The final recheck of the person's request `request` under the one
/// person-authority serialization point (zerus-46l1q, review D3): the guard
/// it returns is held through the commit that follows, so a revocation
/// either comes first (refused here) or after that commit. A debug test may
/// hold the command right after it (`person_commit`). Without a request
/// nothing is taken. The guard is never held across an input delivery.
pub(super) fn recheck_held(
    request: Option<&crate::caller::PersonRequest>,
    task: &str,
    deadline: std::time::Instant,
) -> Result<Option<crate::state::PersonAuthority>> {
    let Some(request) = request else {
        return Ok(None);
    };
    // Bounded by the command's deadline: a busy state lock is a refusal to
    // retry, never a wait that holds the project's locks (review R3-2).
    let authority = crate::state::person_authority_until(deadline).map_err(fail)?;
    request.recheck().map_err(fail)?;
    attempts::pause_at(task, "person_commit");
    Ok(Some(authority))
}

/// The deadline of a writer's person-authority wait, when the command has
/// no attempt deadline of its own.
pub(super) fn person_deadline() -> std::time::Instant {
    std::time::Instant::now() + attempts::BUDGET
}

/// The refusal for a resident DeepSeek host's tool call (`HGS_AGENT=dsh`)
/// whose session cannot be proven.
const UNPROVEN_HOSTED_AGENT: &str = "a DeepSeek agent's tool call (HGS_AGENT=dsh) never acts as the person, and its session cannot be proven here; run person actions from a terminal outside the DeepSeek host";

/// The agent of the session that runs this command, or the person. A command
/// whose environment names a session (`HGS_SESSION`, `HGS_RUN_ID`) acts as its
/// agent only when it proves it as `hgs self` does: the run is live on this
/// computer and the command descends from its agent; the proof follows a rename
/// to the session's current name. A send or cancel another computer forwards
/// (`forwardable`) names its agent with `--agent NODE/SESSION`.
fn actor(here: &str, args: &[String], forwardable: bool) -> Result<Actor> {
    if let Some(reason) = crate::state::dsh::host_check().ancestry_refusal() {
        return Err(fail(reason));
    }
    let var = |name| std::env::var(name).ok().filter(|v| !v.is_empty());
    if let Some(agent) = option(args, "--agent")? {
        if !forwardable {
            return Err(fail("only send and cancel take --agent"));
        }
        if var("HGS_SESSION").is_some() && var("HGS_RUN_ID").is_some()
            || crate::state::session_graph::hosted_agent_call()
        {
            return Err(fail(
                "--agent is for commands another computer forwards; an agent acts as its own session",
            ));
        }
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            if let Some(refusal) = crate::state::dsh::host_refusal() {
                return Err(fail(refusal));
            }
            person::check()?;
        }
        let (machine, session) = agent
            .split_once('/')
            .filter(|(machine, session)| {
                uuid::Uuid::parse_str(machine).is_ok() && !session.is_empty()
            })
            .ok_or_else(|| fail("--agent is NODE/SESSION, NODE being a computer's identity"))?;
        return Ok(Actor::Agent(SessionKey {
            machine: machine.to_owned(),
            session: session.to_owned(),
            session_id: option(args, "--agent-session-id")?
                .unwrap_or_default()
                .into(),
        }));
    }
    // A resident DeepSeek host's tool call is an agent's even without markers
    // it can prove (zerus-ppd26): it never acts as the person.
    let hosted = crate::state::session_graph::hosted_agent_call();
    // Under a recorded DeepSeek host a command is never the person and never
    // another agent's session: the process tree and the host records decide
    // (zerus-ppd26.15). A call that carries the marker keeps its own wording.
    let (Some(claimed), Some(_)) = (var("HGS_SESSION"), var("HGS_RUN_ID")) else {
        if hosted {
            return Err(fail(UNPROVEN_HOSTED_AGENT));
        }
        if let Some(refusal) = crate::state::dsh::host_refusal() {
            return Err(fail(refusal));
        }
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        person::check()?;
        return Ok(Actor::Person);
    };
    let record = crate::state::session_graph::caller_record().ok_or_else(|| {
        if hosted {
            return fail(format!(
                "this command names the DeepSeek session {claimed}, but this computer cannot prove that this tool call belongs to it; {UNPROVEN_HOSTED_AGENT}"
            ));
        }
        if let Some(refusal) = crate::state::dsh::host_refusal() {
            return fail(format!("this command names the agent session {claimed}, but it cannot be proven: {refusal}"));
        }
        let guidance = if cfg!(any(target_os = "linux", target_os = "macos")) {
            "person actions require a terminal outside the agent's process tree"
        } else {
            "or unset HGS_SESSION and HGS_RUN_ID to act as yourself"
        };
        fail(format!(
            "this command names the agent session {claimed}, but that run is not live on this computer or does not run it; run hgs task from the agent's own shell, {guidance}"
        ))
    })?;
    Ok(Actor::Agent(SessionKey {
        machine: here.to_owned(),
        session: record["name"].as_str().unwrap_or(&claimed).to_owned(),
        session_id: sessions::identity(&record),
    }))
}

fn view(task: &TaskDoc, project_name: &str, with_log: bool, machines: &Machines) -> Result<Value> {
    let mut task_view = task.view().map_err(fail)?;
    if !with_log {
        return label_view(row(task_view, task.revision())?, project_name, false, &[], machines);
    }
    let (dispatch_id, lane, editable) =
        (task_view.execution_id(), task_view.review_lane(), task_view.review_editable());
    quick_review::scope_reports(&mut task_view);
    let mut value = serde_json::to_value(task_view).map_err(fail)?;
    set_review_projection(&mut value, lane, editable, task.revision());
    value["dispatch_id"] = json!(dispatch_id);
    label_view(value, project_name, true, &[], machines)
}

/// A task's list row before its session references are named: no history,
/// attachment metadata only, its dispatch ID and its history revision. The
/// task index keeps these rows, so a listed row is the same either way.
fn row(mut task_view: zerus_replica::TaskView, history_revision: String) -> Result<Value> {
    let files = std::mem::take(&mut task_view.attachments).iter().map(TaskAttachment::metadata)
        .collect::<std::result::Result<Vec<_>, _>>().map_err(fail)?;
    let (dispatch_id, lane, editable) =
        (task_view.execution_id(), task_view.review_lane(), task_view.review_editable());
    task_view.log.clear();
    quick_review::scope_reports(&mut task_view);
    let mut value = serde_json::to_value(task_view).map_err(fail)?;
    value.as_object_mut().expect("a task view is an object").remove("log");
    value["dispatch_id"] = json!(dispatch_id);
    // A note or receipt changes no other list field. Its clock must change
    // the tasks-topic digest so the selected inspector can refresh.
    set_review_projection(&mut value, lane, editable, history_revision);
    if !files.is_empty() { value["attachments"] = json!(files); }
    Ok(value)
}

fn set_review_projection(value: &mut Value, lane: Option<&str>, editable: bool, revision: String) {
    value["history_revision"] = json!(revision);
    if let Some(lane) = lane {
        value["review_lane"] = json!(lane);
        value["review_editable"] = json!(editable);
    }
}

fn label_view(mut value: Value, project_name: &str, with_log: bool, files: &[Value], machines: &Machines) -> Result<Value> {
    if !value.is_object() {
        return Err(fail("a task view is not an object"));
    }
    value["ref"] = json!(format!("{project_name}/{}", value["id"].as_str().unwrap_or_default()));
    // Every session reference names its computer: the task's target, session,
    // author and current executor, and each history entry's session and actor.
    let name = |reference: &mut Value| {
        if let Some(machine) = reference["machine"].as_str().map(str::to_owned) {
            reference["host"] = machines.host(&machine);
            if let Ok(key) = serde_json::from_value::<SessionKey>(reference.clone()) {
                match machines.resolve(&key) {
                    Some(current) => {
                        reference["session"] = json!(current.session);
                        if !current.session_id.is_empty() { reference["session_id"] = json!(current.session_id); }
                    }
                    None => reference["resolved"] = json!(false),
                }
            }
        }
    };
    let assignee_name = value.as_object_mut().expect("task view is an object")
        .remove("quick_review_assignee_name").unwrap_or_else(|| json!(""));
    if let Some(assignee) = value.get_mut("quick_review").and_then(|review| review.get_mut("assignee")) {
        assignee["session"] = assignee_name;
        name(assignee);
    }
    for key in ["target", "session", "author"] { name(&mut value[key]); }
    if value["target"]["parent"].is_object() { name(&mut value["target"]["parent"]); }
    if value["worker"]["parent"].is_object() { name(&mut value["worker"]["parent"]); }
    if value["execution"]["current"]["executor"].is_object() { name(&mut value["execution"]["current"]["executor"]); }
    if let Some(log) = value["log"].as_array_mut() {
        for entry in log {
            name(&mut entry["session"]);
            name(&mut entry["actor"]);
        }
    }
    if !with_log {
        value.as_object_mut().expect("object").remove("log");
        if !files.is_empty() { value["attachments"] = json!(files); }
    }
    Ok(value)
}

/// The place of `task` in its list, counting from 1.
/// Runs a write that places a task with the task index as its placement
/// (zerus-cg5h.24); the index closes before the caller saves.
fn placed<T>(store: &ProjectStore, write: impl FnOnce(Option<&dyn zerus_replica::Placement>) -> Result<T>) -> Result<T> {
    let mut index = index::Index::open(store);
    // Every task file is checked first, for writers without the journal; an
    // index that cannot check them does not place.
    if let Some(failure) = index.as_mut().and_then(|i| i.check_files().err()) {
        if let Some(index) = index.take() {
            index.discard(&failure);
        }
    }
    let placement = index.as_ref().map(index::IndexPlacement::new);
    write(placement.as_ref().map(|p| p as &dyn zerus_replica::Placement))
}

fn place(store: &ProjectStore, task: &TaskDoc) -> Result<usize> {
    if let Some(Ok(Some(at))) = index::Index::open(store).map(|index| index.place(task.uuid())) {
        return Ok(at);
    }
    let stage = task.stage().map_err(fail)?;
    let (tasks, _) = store.listing().map_err(fail)?;
    Ok(tasks
        .iter()
        .filter(|t| t.stage().ok() == Some(stage))
        .position(|t| t.uuid() == task.uuid())
        .map_or(0, |i| i + 1))
}

/// `out` with the line an agent reads (`answer`), for a change an agent made.
fn with_answer(who: &Actor, action: &str, mut out: Value, place: usize, destination: &str) -> Value {
    if let Actor::Agent(own) = who {
        let mut answer = if out["report_hint"].is_string() { out["report_hint"].as_str().unwrap().to_owned() }
            else { answers::answer(action, &out, place, &own.session, destination) };
        if let Some(command) = out["report_command"].as_str() {
            if out["reporting"] == "legacy" { answer.push_str(" This is a legacy execution; no attempt UUID was created."); }
            answer.push_str(&format!(" Report with `{command}`."));
        }
        if let Some(advisor) = out["advisor_instruction"].as_str() {
            answer.push(' ');
            answer.push_str(advisor);
        }
        out["answer"] = json!(answer);
    }
    out
}

/// A task by its UUID or short ID. A short ID is looked up in the task
/// index rather than by reading every task; the messages are the store's.
fn find(store: &ProjectStore, reference: &str) -> Result<TaskDoc> {
    if zerus_replica::ids::is_short_id(reference) {
        let found = index::Index::open(store).and_then(|index| {
            let (uuids, _) = index.short_id(reference).ok()?;
            let damaged = index.damaged().ok()?.1;
            Some((uuids, damaged))
        });
        match found {
            Some((uuids, _)) if uuids.len() > 1 => {
                return Err(fail(format!("{reference} names more than one task; use its UUID")))
            }
            Some((uuids, damaged)) if uuids.is_empty() => {
                return Err(fail(match damaged {
                    0 => format!("no task {reference} in this project"),
                    1 => format!("no task {reference} in this project; 1 task file could not be read"),
                    n => format!("no task {reference} in this project; {n} task files could not be read"),
                }))
            }
            Some((uuids, _)) => {
                if let Ok(task) = store.load(&uuids[0]) {
                    if task.id() == reference {
                        return Ok(task);
                    }
                }
            }
            None => (),
        }
    }
    store.find(reference).map_err(fail)
}

/// How many tasks agents started since `since` (Unix milliseconds), from the
/// task index when it can answer.
pub(super) fn agent_starts_since(
    store: &ProjectStore,
    since: i64,
    deadline: std::time::Instant,
) -> Result<usize> {
    // Every quota decision, legacy route included, counts the tasks as
    // saved, reservations included, never the index's sent history alone;
    // bounded, and failing closed (#1519 R2).
    let mut admitted = store.admit_until(deadline).ok_or_else(|| fail(BUSY))?;
    admitted.agent_starts_since(since, deadline).map_err(|error| {
        fail(format!(
            "this project's agent starts in the last hour cannot be counted ({error}); nothing was sent"
        ))
    })
}

pub fn dispatch(config: &Config, args: &[String], dry: bool) -> Result<i32> {
    if dry {
        return Err(fail("task commands do not support --dry-run"));
    }
    if args.first().is_some_and(|action| action == "team-planned") {
        return team_deliver::planned::dispatch(config, &args[1..]);
    }
    if args.first().is_some_and(|action| action == "team-stage") {
        return team_deliver::stage::dispatch(config, &args[1..]);
    }
    if args.first().is_some_and(|action| matches!(action.as_str(), "team-done" | "team-clear" | "team-cancel")) {
        return team_deliver::completion::dispatch(config, &args[0], &args[1..]);
    }
    if args.first().is_some_and(|action| action == "team-deliver") {
        return team_deliver::dispatch(config, &args[1..]);
    }
    if args.first().is_some_and(|action| matches!(action.as_str(), "control" | "begin-attempt")) {
        return controls::dispatch(config, args);
    }
    // The phone's commands refuse in JSON, which the connector passes on.
    let phone = [
        "exchange",
        "mobile-edit",
        "mobile-send",
        "mobile-cancel",
        "mobile-done",
    ];
    if args.first().is_some_and(|action| phone.contains(&action.as_str())) && flag(args, "--json") {
        return Ok(match execute(config, args) {
            Ok(out) => {
                println!("{out}");
                0
            }
            Err(error) => {
                println!("{}", refusal(&error.message));
                1
            }
        });
    }
    let out = execute(config, args)?;
    // An agent reads one line saying what happened; --json prints the task.
    match out.get("answer").and_then(Value::as_str) {
        Some(line) if !flag(args, "--json") => println!("{line}"),
        _ => println!("{out}"),
    }
    Ok(0)
}

/// A phone command's refusal, which the connector passes on: `uncertain`
/// when the prompt may be in the session already.
fn refusal(message: &str) -> Value {
    let mut refusal = json!({"schema": 1, "ok": false, "error": message});
    if paste_uncertain(message) {
        refusal["uncertain"] = json!(true);
    }
    refusal
}

/// `hgs task list --project PROJECT --json`, for `hgs watch`.
pub(crate) fn listing(config: &Config, project: &str) -> Result<Value> {
    list(config, &["--project".to_owned(), project.to_owned()])
}

/// Derived cursor only; a cached row is never cutover/adoption authority.
pub(crate) fn cutover_candidate(store:&ProjectStore)->Option<String> {
    let mut index=index::Index::open(store)?;
    match index.cutover_candidate() {
        Ok(candidate)=>candidate,
        Err(error)=>{index.discard(&error);None},
    }
}

/// The folder whose files hold a project's tasks: a change below it changes
/// the project's listing.
pub(crate) fn store_dir(config: &Config, project_id: &str) -> std::path::PathBuf {
    use sha2::Digest;
    config.state.join("replica").join(format!("{:x}", sha2::Sha256::digest(project_id.as_bytes())))
}

/// Runs one task command and returns its JSON.
fn execute(config: &Config, args: &[String]) -> Result<Value> {
    let Some((action, args)) = args.split_first() else {
        return Err(fail(USAGE));
    };
    match action.as_str() {
        "list" => list(config, args),
        "get" => {
            let machines = machines(config)?;
            let who = actor(&machines.here, args, false)?;
            let r = reference(config, args, &who)?;
            let limit = history::limit(args)?;
            let store = store(config, &r.project.0)?;
            let value = if let Some(limit) = limit {
                let uuid = if zerus_replica::ids::is_uuid(&r.task) { r.task.clone() }
                    else { find(&store, &r.task)?.uuid().to_owned() };
                let task = history::page(&store, &uuid, limit, option(args, "--history-before")?,
                    history::summary(args)?)?;
                label_view(task, &r.project.1, true, &[], &machines)?
            } else {
                view(&find(&store, &r.task)?, &r.project.1, true, &machines)?
            };
            Ok(json!({"project": {"id": r.project.0, "name": r.project.1}, "task": value}))
        }
        "add" => add(config, args, None),
        "add-reviewed" => {
            let review = ReviewAssignment::new(ReviewOwner::Person, "Review the result before closing.".into()).map_err(fail)?;
            add(config, args, Some(&review))
        }
        "add-technical" => add_technical(config, args),
        "attachment" => history::attachment(config, args),
        "message" | "message-reviewed" => messages::execute(config, args, action == "message-reviewed"),
        "report-attempt" => reports::execute(config, args),
        "cancel-attempt" => cancel_attempt::execute(config, args),
        "cancel-execution" => {
            let guard = cancellation::read()?;
            change_guarded(config, "cancel", args, None, Some(&guard))
        }
        "start-plan" | "start-deliver" => dispatch::execute(config, action, args),
        "edit" | "rename" | "move" | "stage" | "target" | "comment" | "report" | "start" | "send" | "handoff" | "cancel" | "worker" | "review-owner" | "quick-review" | "recover-execution" => {
            change(config, action, args)
        }
        "settings" => settings(config, args),
        "technical-review-policy" => technical_review::configure(config, args),
        "advisor-binding" => advisor::configure(config, args),
        "advisor" => advisor::consult(config, args),
        "cutover" => cutover::cutover(config, args),
        "review-copy" => copy_review::execute(config, args),
        // The phone's exchange through the relay; both take exactly --json.
        "digests" | "exchange" if args.len() == 1 && args[0] == "--json" => {
            if action == "digests" {
                phone::digests(config)
            } else {
                phone::exchange(config)
            }
        }
        "mobile-edit" if args.len() == 1 && args[0] == "--json" => mobile_edits::entry(config),
        // The phone's Send now, Cancel and Done list; each takes exactly --json.
        "mobile-send" | "mobile-cancel" | "mobile-done" if args.len() == 1 && args[0] == "--json" => {
            match action.as_str() {
                "mobile-send" => mobile::send(config),
                "mobile-cancel" => mobile::cancel(config),
                _ => mobile::done(config),
            }
        }
        _ => Err(fail(USAGE)),
    }
}

fn list(config: &Config, args: &[String]) -> Result<Value> {
    let here = crate::swarm::local_node_id(config).map_err(fail)?;
    let who = actor(&here, args, false)?;
    let mut machines = machine_routes(config, here);
    let (id, name) = project_arg(config, args, &who)?;
    let only = option(args, "--stage")?
        .map(Stage::parse)
        .transpose()
        .map_err(fail)?;
    if let Some(limit) = option(args, "--limit")? {
        let stage = only.ok_or_else(|| fail("--limit needs --stage"))?;
        return paged(config, args, (&id, &name), stage, limit, &mut machines);
    }
    for paging in [
        "--after",
        "--before",
        "--if-revision",
        "--session",
        "--query",
        "--review-lane",
        "--quick-review",
    ] {
        if option(args, paging)?.is_some() {
            return Err(fail(format!("{paging} needs --stage and --limit")));
        }
    }
    // One load of the project; each stage is then a filter of the sorted list.
    let (tasks, damaged) = store(config, &id)?.listing().map_err(fail)?;
    let mut out = Vec::new();
    for stage in [
        Stage::Review,
        Stage::Active,
        Stage::Todo,
        Stage::Backlog,
        Stage::Done,
    ] {
        if only.is_some_and(|s| s != stage) {
            continue;
        }
        for task in tasks.iter().filter(|t| t.stage().ok() == Some(stage)) {
            out.push(row(task.view().map_err(fail)?, task.revision())?);
        }
    }
    sessions::for_rows(config, &mut machines, &out)?;
    for value in &mut out {
        *value = label_view(std::mem::take(value), &name, false, &[], &machines)?;
    }
    Ok(json!({"project": {"id": id, "name": name}, "tasks": out, "damaged": damaged}))
}

/// `task list --stage S --limit N`: one page of a stage, from the task index
/// or, when it cannot answer, from the documents, in the same form.
fn paged(
    config: &Config,
    args: &[String],
    project: (&str, &str),
    stage: Stage,
    limit: &str,
    machines: &mut Machines,
) -> Result<Value> {
    let (id, name) = project;
    let limit = limit
        .parse::<usize>()
        .ok()
        .filter(|n| (1..=index::MAX_LIMIT).contains(n))
        .ok_or_else(|| {
            fail(format!(
                "--limit must be between 1 and {}",
                index::MAX_LIMIT
            ))
        })?;
    let wanted = option(args, "--if-revision")?;
    // One session's view, by its identity (zerus-cg5h.26): never its name.
    let session = match (option(args, "--session")?, option(args, "--host")?) {
        (Some(session_id), host) => {
            if session_id.is_empty() || session_id.len() > 256 || session_id.chars().any(char::is_control)
                || !(session_id.starts_with("launch_id:") || session_id.starts_with("run_id:"))
            {
                return Err(fail("--session needs a session ID (launch_id:... or run_id:...)"));
            }
            let machine = machines.node(host)?;
            Some((index::Scope::new(&machine, session_id), json!({"host": host.unwrap_or(""), "session_id": session_id})))
        }
        (None, Some(_)) => return Err(fail("--host needs --session")),
        (None, None) => None,
    };
    let query = option(args, "--query")?
        .map(str::trim)
        .filter(|q| !q.is_empty());
    if query.is_some_and(|q| q.len() > 1024 || q.chars().any(char::is_control)) {
        return Err(fail(
            "--query must be at most 1024 bytes without control characters",
        ));
    }
    let searched = query.map(|query| {
        index::Scope::searched(
            session.as_ref().map(|(scope, _)| scope.clone()),
            query,
            name,
        )
    });
    let filter = searched
        .as_ref()
        .or_else(|| session.as_ref().map(|(scope, _)| scope));
    let review_lane = option(args, "--review-lane")?
        .map(index::ReviewLane::parse).transpose()?;
    let quick_review_lane = option(args, "--quick-review")?
        .map(index::QuickReviewLane::parse).transpose()?;
    if review_lane.is_some() && quick_review_lane.is_some() {
        return Err(fail("Choose either --review-lane or --quick-review."));
    }
    if (review_lane.is_some() || quick_review_lane.is_some()) && stage != Stage::Review {
        return Err(fail("Review queues need --stage review."));
    }
    let review_scope = review_lane.map(|lane| index::Scope::review(filter.cloned(), lane))
        .or_else(|| quick_review_lane.map(|lane| index::Scope::quick_review(filter.cloned(), lane)));
    let filter = review_scope.as_ref().or(filter);
    let cursor_project = filter.map_or_else(|| id.to_owned(), |scope| scope.cursor_project(id));
    let anchor = match (option(args, "--after")?, option(args, "--before")?) {
        (Some(_), Some(_)) => return Err(fail("use --after or --before, not both")),
        (Some(cursor), None) => {
            let (rank, uuid) = index::parse_cursor(&cursor_project, stage, cursor)?;
            index::Anchor::After(rank, uuid)
        }
        (None, Some(cursor)) => {
            let (rank, uuid) = index::parse_cursor(&cursor_project, stage, cursor)?;
            index::Anchor::Before(rank, uuid)
        }
        (None, None) => index::Anchor::Start,
    };
    let store = store(config, id)?;
    let indexed = index::Index::open(&store).and_then(|mut index| {
        match indexed_page_in(&mut index, stage, limit, &anchor, wanted, filter) {
            Ok(out) => Some(out),
            Err(failure) => {
                index.discard(&failure);
                None
            }
        }
    });
    let mut out = match indexed {
        Some(out) => out,
        None if review_lane.is_some() || quick_review_lane.is_some() => return Err(fail("The review queues are temporarily unavailable.")),
        None => documents_page_in(&store, stage, limit, &anchor, wanted, filter)?,
    };
    if let Some((_, echo)) = session {
        if out.get("unchanged").is_none() {
            out["session"] = echo;
        }
    }
    if let Some(query) = query {
        out["query"] = json!(query);
    }
    if let Some(rows) = out.get_mut("tasks").and_then(Value::as_array_mut) {
        sessions::for_rows(config, machines, rows)?;
        for row in rows {
            *row = label_view(std::mem::take(row), name, false, &[], machines)?;
        }
    }
    out["project"] = json!({"id": id, "name": name});
    Ok(out)
}

const LIST_STAGES: [Stage; 5] = [Stage::Review, Stage::Active, Stage::Todo, Stage::Backlog, Stage::Done];

/// A page reply: the rows, the first damaged tasks, every stage's count and
/// the revision a later `--if-revision` compares.
#[allow(clippy::too_many_arguments)]
fn page_reply(stage: Stage, limit: usize, rows: Vec<Value>, position: usize, next: Option<String>, previous: Option<String>,
    counts: &BTreeMap<String, usize>, damaged: (Vec<Value>, usize), revision: String) -> Value {
    let counts: serde_json::Map<String, Value> = LIST_STAGES
        .iter()
        .map(|s| (s.as_str().to_owned(), json!(counts.get(s.as_str()).copied().unwrap_or(0))))
        .collect();
    let total = counts[stage.as_str()].clone();
    json!({
        "tasks": rows,
        "damaged": damaged.0,
        "damaged_total": damaged.1,
        "counts": counts,
        "revision": revision,
        "page": {"schema": 1, "stage": stage.as_str(), "limit": limit, "position": position,
                 "total": total, "next": next, "previous": previous},
    })
}

fn indexed_page(index: &mut index::Index, stage: Stage, limit: usize, anchor: &index::Anchor, wanted: Option<&str>) -> std::result::Result<Value, index::Failure> {
    indexed_page_in(index, stage, limit, anchor, wanted, None)
}

fn indexed_page_in(index: &mut index::Index, stage: Stage, limit: usize, anchor: &index::Anchor, wanted: Option<&str>, filter: Option<&index::Scope>) -> std::result::Result<Value, index::Failure> {
    // The page's rows are checked against their files first, so an unchanged
    // revision means this page is unchanged too.
    let page = index.page_in(stage, limit, anchor, filter)?;
    let revision = index.revision()?;
    let review = filter.and_then(|scope| scope.review_lane().map(|lane| (scope, lane)));
    let quick_lane = filter.and_then(index::Scope::quick_review_lane);
    let revision = match filter {
        Some(scope) if review.is_some() || quick_lane.is_some() => scope.review_revision(&revision),
        _ => revision,
    };
    if wanted == Some(revision.as_str()) {
        return Ok(json!({"unchanged": true, "revision": revision}));
    }
    let mut counts = index.counts_in(filter)?;
    let damaged = index.damaged()?;
    let quick_counts = if stage == Stage::Review {
        let project = index::Scope::project();
        let lanes = index.quick_review_counts(filter.unwrap_or(&project))?;
        if lanes["all"] + lanes["team"] != counts.get("review").copied().unwrap_or_default() {
            return Err(index::Failure::Damaged);
        }
        if let Some(lane) = quick_lane {
            counts.insert("review".into(), lanes[lane.as_str()]);
        }
        Some(lanes)
    } else {
        None
    };
    let review_counts = match review {
        Some((scope, lane)) => {
            let lanes = index.review_counts(scope)?;
            if lanes.values().sum::<usize>() != counts.get("review").copied().unwrap_or(0) {
                return Err(index::Failure::Damaged);
            }
            if lane != index::ReviewLane::All {
                counts.insert("review".into(), lanes[lane.as_str()]);
            }
            Some((lane, lanes))
        }
        None => None,
    };
    let mut reply = page_reply(stage, limit, page.rows, page.position, page.next, page.previous,
        &counts, damaged, revision);
    if let Some((lane, lanes)) = review_counts {
        reply["review_lane"] = json!(lane.as_str());
        reply["review_counts"] = json!(lanes);
    }
    if let Some(lanes) = quick_counts {
        reply["quick_review_counts"] = json!(lanes);
        if let Some(lane) = quick_lane {
            reply["quick_review_lane"] = json!(lane.as_str());
        }
    }
    Ok(reply)
}

/// The same page read from every document, for when the index cannot answer.
#[cfg(test)]
fn documents_page(store: &ProjectStore, stage: Stage, limit: usize, anchor: &index::Anchor, wanted: Option<&str>) -> Result<Value> {
    documents_page_in(store, stage, limit, anchor, wanted, None)
}

/// `documents_page`, of one session's view when `filter` is set.
fn documents_page_in(store: &ProjectStore, stage: Stage, limit: usize, anchor: &index::Anchor, wanted: Option<&str>, filter: Option<&index::Scope>) -> Result<Value> {
    let docs = documents_in(store, filter)?;
    let project = filter.map_or_else(
        || store.project_id().to_owned(),
        |s| s.cursor_project(store.project_id()),
    );
    Ok(page_of(&docs, &project, stage, limit, anchor, wanted))
}

/// Every task document read once, for pages built without the index: each
/// stage's rows in order, the counts, the damaged tasks and a revision.
struct Documents {
    rows: BTreeMap<&'static str, Vec<(String, String, Value)>>,
    counts: BTreeMap<String, usize>,
    damaged: Vec<zerus_replica::Damaged>,
    revision: String,
}

fn documents(store: &ProjectStore) -> Result<Documents> {
    documents_in(store, None)
}

fn documents_in(store: &ProjectStore, filter: Option<&index::Scope>) -> Result<Documents> {
    use sha2::Digest;
    let (tasks, damaged) = store.listing().map_err(fail)?;
    let mut hash = sha2::Sha256::new();
    let mut counts = BTreeMap::new();
    let mut rows: BTreeMap<&'static str, Vec<(String, String, Value)>> = BTreeMap::new();
    for task in &tasks {
        let view = task.view().map_err(fail)?;
        let (this, rank, uuid) = (view.stage, view.rank.clone(), view.uuid.clone());
        let listed = row(view, task.revision())?;
        let included = filter.is_none_or(|scope| scope.includes(&listed));
        let listed = index::capped(listed);
        hash.update(listed.to_string());
        if !included {
            continue;
        }
        *counts.entry(this.as_str().to_owned()).or_insert(0) += 1;
        rows.entry(this.as_str()).or_default().push((rank, uuid, listed));
    }
    for damaged in &damaged {
        hash.update(format!("{}\n{}", damaged.uuid, damaged.error));
        hash.update(serde_json::to_vec(damaged).unwrap_or_default());
    }
    let revision = format!("documents-{:x}", hash.finalize());
    Ok(Documents { rows, counts, damaged, revision })
}

/// One page of `stage` from documents read once, in the index's form.
fn page_of(docs: &Documents, project: &str, stage: Stage, limit: usize, anchor: &index::Anchor, wanted: Option<&str>) -> Value {
    if wanted == Some(docs.revision.as_str()) {
        return json!({"unchanged": true, "revision": docs.revision});
    }
    let rows: &[(String, String, Value)] = docs.rows.get(stage.as_str()).map_or(&[], Vec::as_slice);
    let below = |rank: &str, uuid: &str| rows.partition_point(|r| (r.0.as_str(), r.1.as_str()) < (rank, uuid));
    let through = |rank: &str, uuid: &str| rows.partition_point(|r| (r.0.as_str(), r.1.as_str()) <= (rank, uuid));
    let (mut start, mut end) = match anchor {
        index::Anchor::Start => (0, limit.min(rows.len())),
        index::Anchor::After(rank, uuid) => {
            let start = through(rank, uuid);
            (start, (start + limit).min(rows.len()))
        }
        index::Anchor::Before(rank, uuid) => {
            let end = below(rank, uuid);
            (end.saturating_sub(limit), end)
        }
        index::Anchor::End => (rows.len().saturating_sub(limit), rows.len()),
    };
    // A page past either end is the nearest whole page, as from the index.
    if start == end && !rows.is_empty() {
        (start, end) = match anchor {
            index::Anchor::Before(..) => (0, limit.min(rows.len())),
            _ => (rows.len().saturating_sub(limit), rows.len()),
        };
    }
    let (next, previous) = if start < end {
        let (first, last) = (&rows[start], &rows[end - 1]);
        (
            (end < rows.len()).then(|| index::cursor(project, stage, &last.0, &last.1)),
            (start > 0).then(|| index::cursor(project, stage, &first.0, &first.1)),
        )
    } else {
        (None, None)
    };
    let page: Vec<Value> = rows[start..end].iter().map(|r| r.2.clone()).collect();
    let shown = docs
        .damaged
        .iter()
        .take(index::DAMAGED_SHOWN)
        .map(index::damaged_row)
        .collect();
    page_reply(stage, limit, page, start, next, previous, &docs.counts, (shown, docs.damaged.len()), docs.revision.clone())
}

/// Reads of the five indexed pages before a window is read from the documents.
const WINDOW_ATTEMPTS: usize = 4;

/// The pages of one `pass` that all have the same revision. Each page checks
/// its rows against their files, so a later page can find a change an earlier
/// page could not see, such as a task an older hgs moved to an earlier stage
/// without a journal note; such a window is read again, at most
/// `WINDOW_ATTEMPTS` times. `None` when no pass was coherent; a failed pass
/// is returned at once.
fn coherent_window<E>(
    mut pass: impl FnMut() -> std::result::Result<Vec<Value>, E>,
) -> std::result::Result<Option<Vec<Value>>, E> {
    for _ in 0..WINDOW_ATTEMPTS {
        let pages = pass()?;
        if pages.iter().all(|page| page["revision"] == pages[0]["revision"]) {
            return Ok(Some(pages));
        }
    }
    Ok(None)
}

/// The first page of each stage in `LIST_STAGES` order, all of one revision:
/// from the task index, or from the documents read once when the index
/// cannot answer or keeps changing. That fallback reads every task document
/// of the project, as the index's first build does, and keeps only each
/// stage's first `limit` rows.
fn window_pages(store: &ProjectStore, limit: usize) -> Result<Vec<Value>> {
    let indexed = index::Index::open(store).and_then(|mut index| {
        let read = coherent_window(|| {
            LIST_STAGES
                .iter()
                .map(|stage| indexed_page(&mut index, *stage, limit, &index::Anchor::Start, None))
                .collect::<std::result::Result<Vec<_>, _>>()
        });
        match read {
            Ok(pages) => pages,
            Err(failure) => {
                index.discard(&failure);
                None
            }
        }
    });
    match indexed {
        Some(pages) => Ok(pages),
        None => {
            let docs = documents(store)?;
            let project = store.project_id();
            Ok(LIST_STAGES.iter().map(|stage| page_of(&docs, project, *stage, limit, &index::Anchor::Start, None)).collect())
        }
    }
}

/// The first `limit` rows of every stage, for the `hgs watch` tasks window:
/// the rows in stage order, each stage's total and the cursor of its next
/// page, the counts, the first damaged tasks and the revision. From the task
/// index, or from the documents read once when it cannot answer.
pub(crate) fn window(config: &Config, wanted: &str, limit: usize) -> Result<Value> {
    if !(1..=index::MAX_LIMIT).contains(&limit) {
        return Err(fail(format!("a tasks window is between 1 and {}", index::MAX_LIMIT)));
    }
    let (id, name) = project(config, wanted)?;
    let pages = window_pages(&store(config, &id)?, limit)?;
    let mut machines = machine_routes(config, crate::swarm::local_node_id(config).map_err(fail)?);
    // Every page has the same revision, counts and damaged tasks.
    let last = pages.last().cloned().unwrap_or_default();
    let mut tasks = Vec::new();
    let mut stages = serde_json::Map::new();
    for (stage, page) in LIST_STAGES.iter().zip(&pages) {
        for row in page["tasks"].as_array().cloned().unwrap_or_default() {
            tasks.push(row);
        }
        stages.insert(
            stage.as_str().to_owned(),
            json!({"total": last["counts"][stage.as_str()], "next": page["page"]["next"]}),
        );
    }
    sessions::for_rows(config, &mut machines, &tasks)?;
    for row in &mut tasks {
        *row = label_view(std::mem::take(row), &name, false, &[], &machines)?;
    }
    Ok(json!({
        "project": {"id": id, "name": name},
        "tasks": tasks,
        "damaged": last["damaged"],
        "damaged_total": last["damaged_total"],
        "counts": last["counts"],
        "revision": last["revision"],
        "window": {"schema": 1, "limit": limit, "stages": stages},
    }))
}

/// `--position N`, counting from 1, as a list index.
fn position_index(args: &[String]) -> Result<Option<usize>> {
    option(args, "--position")?
        .map(|p| {
            p.parse::<usize>()
                .ok()
                .filter(|p| *p >= 1)
                .map(|p| p - 1)
                .ok_or_else(|| fail("--position is a number from 1"))
        })
        .transpose()
}

/// A separate verb makes older helpers refuse before creating a plain task.
fn add_technical(config: &Config, args: &[String]) -> Result<Value> {
    const USAGE: &str = "usage: hgs task add-technical --start --criterion TEXT [--project P] [--title TITLE [--request-id UUID]] [--json] [--content-json]";
    let mut seen = std::collections::BTreeSet::new();
    let mut ordinary = Vec::with_capacity(args.len());
    let mut review = None;
    let mut args = args.iter();
    while let Some(argument) = args.next() {
        if !seen.insert(argument.as_str()) {
            return Err(fail(USAGE));
        }
        match argument.as_str() {
            "--start" | "--json" | "--content-json" => ordinary.push(argument.clone()),
            "--project" | "--title" | "--request-id" | "--criterion" => {
                let value = args
                    .next()
                    .filter(|value| !value.starts_with("--"))
                    .ok_or_else(|| fail(USAGE))?;
                if argument == "--criterion" {
                    review = Some(
                        ReviewAssignment::new(ReviewOwner::Technical, value.trim().into())
                            .map_err(fail)?,
                    );
                } else {
                    ordinary.push(argument.clone());
                    ordinary.push(value.clone());
                }
            }
            _ => return Err(fail(USAGE)),
        }
    }
    let review = review
        .filter(|_| seen.contains("--start"))
        .ok_or_else(|| fail(USAGE))?;
    add(config, &ordinary, Some(&review))
}

fn add(config: &Config, args: &[String], review: Option<&ReviewAssignment>) -> Result<Value> {
    let team = teams::add(config, args)?;
    let content = stdin_content(args)?;
    let text = content.text;
    let machines = machines(config)?;
    let author = teams::actor(config, &machines, args, false, team.is_some())?;
    if review.is_some() && team.is_some() {
        return Err(fail("use the team's review policy for a team task"));
    }
    if review.is_some_and(|r| r.owner == ReviewOwner::Technical) && !matches!(&author, Actor::Agent(_)) {
        return Err(fail("start is for an agent working in its own session"));
    }
    let title = option(args, "--title")?;
    if title.is_none() { agent_text(&text, "add", &author)?; }
    let (id, name) = project_arg(config, args, &author)?;
    if let Some(team) = &team { teams::destination(config, &machines, &id, team, args)?; }
    let stage = if flag(args, "--backlog") {
        Stage::Backlog
    } else {
        Stage::Todo
    };
    // A task an agent files is always pinned to that agent's session.
    if option(args, "--host")?.is_some() && matches!(option(args, "--target")?, None | Some("any")) {
        return Err(fail("--host needs a --target session"));
    }
    // ... unless the person asked the agent for it in its own conversation
    // (zerus-46l1q), which the new task's history records.
    let mut filed_for = None;
    let target = if team.is_some() { Target::Any } else { match (&author, option(args, "--target")?) {
        (Actor::Agent(_), Some(session)) => {
            filed_for = person_request_for(
                &author,
                "a task an agent files is pinned to its own session; --target is for people, or for an agent the person asked in its own conversation",
            )?;
            if session == "any" {
                Target::Any
            } else {
                Target::Session(machines.target(machines.node(option(args, "--host")?)?, session, args)?)
            }
        }
        (Actor::Agent(own), None) => Target::Session(own.clone()),
        (Actor::Person, None | Some("any")) => Target::Any,
        (Actor::Person, Some(session)) => Target::Session(machines.target(machines.node(option(args, "--host")?)?, session, args)?),
    }};
    let position = position_index(args)?.map_or(Position::End, Position::Index);
    let store = store(config, &id)?;
    // Checked again before the first durable write (placement may renumber
    // and save other tasks) and held through the card's save (review R3-3).
    let authority = recheck_held(filed_for.as_ref(), &id, person_deadline())?;
    let request = option(args, "--request-id")?;
    let (mut task, created) = placed(&store, |placement| if let Some(title) = title {
        store.new_named_task_placed(
            placement,
            title,
            &text,
            content.attachments.as_deref().unwrap_or_default(),
            stage,
            target,
            author.clone(),
            &position,
            &name,
            now(),
            request,
            flag(args, "--start"),
            review,
        ).map_err(fail)
    } else {
        if request.is_some() { return Err(fail("--request-id requires --title")); }
        let mut task = store.new_task_placed(placement, &text, stage, target, author.clone(), &position, &name, now()).map_err(fail)?;
        if let Some(files) = &content.attachments { task.set_attachments(files, &author, now()).map_err(fail)?; }
        if let Some(review) = review {
            task.set_review_assignment(Some(review), &author, now()).map_err(fail)?;
        }
        Ok((task, true))
    })?;
    if created {
        if title.is_none() && flag(args, "--start") { task.record_start(&author, now()).map_err(fail)?; }
        if let Some(person) = &filed_for {
            task.at_request(Some(person.reference()));
            task.record_at_request(&author, "Filed for another session at the person's request", now()).map_err(fail)?;
        }
        store.save(&mut task).map_err(fail)?;
    }
    drop(authority);
    let (store, task, team_reply) = if let Some(team) = &team {
        let task_ref = zerus_team_plan::model::TaskRef { project:id.clone(), uuid:task.uuid().into() };
        drop(store);
        let team_reply = teams::send(config, &machines, &task_ref, team, args)?;
        let store = self::store(config, &id)?;
        let task = store.load(&task_ref.uuid).map_err(fail)?;
        (store, task, team_reply)
    } else { (store, task, json!({})) };
    let at = place(&store, &task)?;
    let mut out = team_reply;
    out["task"] = view(&task, &name, true, &machines)?;
    if created && flag(args, "--start") { reports::started(&mut out, &task, &name)?; }
    Ok(teams::annotate(with_answer(&author, "add", out, at, "")))
}

/// A separate command lets older readers refuse rather than ignore a new
/// option on an existing assignment command.
fn review_assignment(
    args: &[String],
    read_criterion: impl FnOnce() -> Result<String>,
) -> Result<Option<ReviewAssignment>> {
    const USAGE: &str = "review-owner needs REF person|technical|unspecified; give the criterion on stdin for person or technical";
    let [reference, owner, options @ ..] = args else {
        return Err(fail(USAGE));
    };
    if reference.is_empty() || reference.starts_with('-') {
        return Err(fail(USAGE));
    }
    match options {
        [] => (),
        [json] if json == "--json" => (),
        [project, value] | [project, value, _]
            if project == "--project"
                && !value.is_empty()
                && !value.starts_with('-')
                && options.get(2).is_none_or(|arg| arg == "--json") => (),
        _ => return Err(fail(USAGE)),
    }
    let owner = match owner.as_str() {
        "person" => ReviewOwner::Person,
        "technical" => ReviewOwner::Technical,
        "unspecified" => return Ok(None),
        _ => return Err(fail(USAGE)),
    };
    let criterion = read_criterion()?.trim().to_owned();
    ReviewAssignment::new(owner, criterion).map(Some).map_err(fail)
}

fn change(config: &Config, action: &str, args: &[String]) -> Result<Value> {
    change_within(config, action, args, None)
}

/// `change`, waiting at most `wait` for a project another command holds:
/// the phone's Send now and Cancel are refused as busy before anything happens.
fn change_within(config: &Config, action: &str, args: &[String], wait: Option<std::time::Duration>) -> Result<Value> {
    change_guarded(config, action, args, wait, None)
}

fn change_guarded(
    config: &Config,
    action: &str,
    args: &[String],
    wait: Option<std::time::Duration>,
    guard: Option<&cancellation::Guard>,
) -> Result<Value> {
    let recovery = (action == "recover-execution").then(recovery::read).transpose()?;
    let quick_review = if action == "quick-review" {
        Some(quick_review::read()?)
    } else {
        None
    };
    let review_revision = if action == "review-owner" {
        option(args, "--expect-revision")?
    } else {
        None
    };
    let review = if action == "review-owner" {
        let mut arguments = args.to_vec();
        if let Some(revision) = review_revision {
            if revision.len() != 64 || !revision.bytes().all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()) {
                return Err(fail("Invalid expected task revision."));
            }
            let start = args.iter().position(|arg| arg == "--expect-revision").expect("recognized option");
            if start < 2 {
                return Err(fail("--expect-revision must follow the reviewer"));
            }
            arguments.drain(start..start + 2);
        }
        review_assignment(&arguments, || stdin_text("review criterion"))?
    } else {
        None
    };
    let team = teams::target(config, action, args)?;
    let content = if action == "edit" || (action == "comment" && flag(args, "--content-json")) {
        Some(stdin_content(args)?)
    } else {
        None
    };
    let text = match action {
        "edit" => Some(content.as_ref().expect("edit content").text.clone()),
        "comment" => Some(match &content {
            Some(content) => content.text.clone(),
            None => stdin_text("comment")?,
        }),
        "report" | "report-attempt" => Some(stdin_text("report")?),
        "rename" => Some(stdin_text("title")?.trim().to_owned()),
        _ => None,
    };
    // The immutable command input is read before its one writer budget.
    let deadline = std::time::Instant::now() + attempts::BUDGET;
    // A send or handoff reads the catalog and waits for the project within
    // its one budget, from here (#1519 review, zerus-9gzdp).
    let attempted = matches!(action, "send" | "handoff");
    let (machines, projects) = if attempted {
        let (machines, projects) = entry_until(config, deadline)?;
        (machines, Some(projects))
    } else {
        (machines(config)?, None)
    };
    let here = machines.here.as_str();
    let mut who = teams::actor(
        config,
        &machines,
        args,
        matches!(action, "send" | "handoff" | "cancel"),
        team.is_some(),
    )?;
    let recovery_request = match &recovery {
        Some(decision) => decision.authorize(&who, &machines)?,
        None => None,
    };
    let assignee_name = quick_review.as_ref()
        .map(|review| review.assignee_name(&machines)).transpose()?.flatten();
    if let Some(text) = &text {
        if action != "edit" || !text.is_empty() {
            agent_text(text, action, &who)?;
        }
    }
    let r = reference_by(
        config,
        args,
        &who,
        projects.as_deref().map(|p| (p, deadline)),
    )?;
    let (project_id, project_name) = (&r.project.0, &r.project.1);
    let mut store = match wait {
        None if attempted => store_until(config, project_id, deadline)?,
        None => store(config, project_id)?,
        Some(wait) => {
            let wait = if attempted {
                wait.min(deadline.saturating_duration_since(std::time::Instant::now()))
            } else {
                wait
            };
            ProjectStore::open_within(&replica_root(config).map_err(fail)?, project_id, wait)
                .map_err(fail)?
                .ok_or_else(|| fail("the project's tasks are busy; try again"))?
        }
    };
    let mut task = find(&store, &r.task)?;
    if let Some(decision) = &recovery { decision.check(&task)?; }
    if let Some(review) = &quick_review {
        review.precheck(&task, project_id)?;
    }
    if let Some(revision) = review_revision {
        if task.revision() != revision {
            return Err(fail("The task changed. Refresh before choosing a reviewer."));
        }
        let view = task.view().map_err(fail)?;
        if !view.review_editable() && !(matches!(&who, Actor::Person)
            && matches!(view.stage, Stage::Todo | Stage::Backlog | Stage::Active)) {
            return Err(fail("Only a settled ordinary task report can be classified."));
        }
    }
    if (!attempted || team.is_some())
        && action != "start"
        && task.cutover_seal().map_err(fail)?.is_none()
    {
        let uuid = task.uuid().to_owned();
        drop(store);
        // The same root migration as Start, before any ordinary edit. No
        // project/catalog lock spans the network; the task is read afresh.
        let migration_deadline = wait.map_or(deadline, |wait| {
            deadline.min(std::time::Instant::now() + wait)
        });
        match crate::swarm::fence::prepare_write(
            config,
            &crate::swarm::fence::Ssh(config),
            project_id,
            &uuid,
            migration_deadline,
        )
        .map_err(fail)?
        {
            Ok(()) => (),
            Err(closed) => {
                return Err(fail(format!(
                    "The task's migration is pending ({}). The edit was not applied.",
                    closed.reason
                )))
            }
        }
        store = store_until(config, project_id, migration_deadline)?;
        task = store.load(&uuid).map_err(fail)?;
    }
    if let Some(actor) = teams::actor_for_marked_task(
        config,
        &machines,
        args,
        matches!(action, "send" | "handoff" | "cancel"),
        &task,
    )? {
        who = actor;
    }
    // An agent reads a refused send as "SESSION cannot take it now: …"; a paste
    // that happened is never reworded. A command another computer forwards
    // (`--agent`) leaves the wording to that computer, where the agent reads it.
    let forwarded_here = option(args, "--agent")?.is_some();
    let refuse = |error: Error, to: &str| -> Error {
        if matches!(who, Actor::Agent(_))
            && !forwarded_here
            && action == "send"
            && !paste_uncertain(&error.message)
        {
            fail(answers::refused(to, &error.message))
        } else {
            error
        }
    };

    if let Some(guard) = guard {
        guard.check(&task)?;
    }
    // The person's request a live team's task needs (zerus-46l1q): this
    // exact request is checked again right before every commit below.
    // Only the linked intake writer may resume its own interrupted send.
    // It re-proves the lead and checks both bindings under the project lock.
    let mut person = if team.is_some()
        && option(args, "--retain-review")?.is_some()
        && task.team_review_link().map_err(fail)?.is_some()
    {
        None
    } else {
        let mut meeting = crate::teams::tasks::Meeting::Projects(&store);
        teams::guard(
            config,
            &machines,
            &mut task,
            if recovery.is_some() { "stage" } else { action },
            args,
            &mut meeting,
            recovery_request.as_ref(),
        )?
    };
    if let Some(request) = recovery_request {
        if !matches!(&who, Actor::Agent(own) if request.is_of(own))
            || !request.continues(person.as_ref())
        {
            return Err(fail("The person request for this task changed."));
        }
        task.at_request(Some(request.reference()));
        person = Some(request);
    }
    if let Some(team) = &team {
        let task_ref = zerus_team_plan::model::TaskRef {
            project: project_id.clone(),
            uuid: task.uuid().into(),
        };
        drop(store);
        let mut reply = teams::send(config, &machines, &task_ref, team, args)?;
        let store = self::store(config, project_id)?;
        let task = store.load(&task_ref.uuid).map_err(fail)?;
        reply["task"] = view(&task, project_name, true, &machines)?;
        return Ok(teams::annotate(with_answer(&who, action, reply, 0, "")));
    }
    // Explicit worker registration inspects the native roster once, after the
    // team guard under the project lock. Normal task listings never query providers for every row.
    let worker_proof = if action == "worker" {
        let Actor::Agent(own) = &who else {
            return Err(fail("worker is for the task's coordinator"));
        };
        let id = option(args, "--subagent")?.ok_or_else(|| fail("worker needs --subagent ID"))?;
        let request = option(args, "--request-id")?
            .ok_or_else(|| fail("worker needs the current --request-id"))?;
        let caller = crate::state::session_graph::caller_record()
            .ok_or_else(|| fail("the coordinator run is no longer live"))?;
        let details = crate::state::reference_details(&own.session, "", "").map_err(fail)?;
        let worker = observed_worker(own, &caller, &details, id, request)?;
        Some(worker)
    } else {
        None
    };
    if action == "edit" && text.as_deref() == Some("") && task.title().is_empty() {
        agent_text("", action, &who)?;
    }
    if let Some(review) = &quick_review {
        let mut admitted = store.admit_until(deadline)
            .ok_or_else(|| fail("The task is currently busy. Refresh its report and try again."))?;
        let mut reported = admitted.load_complete(task.uuid()).map_err(fail)?;
        let (op, report_id) = review.apply(config, &mut reported, &r.project, &who, assignee_name.as_deref())?;
        admitted.save(&mut reported).map_err(fail)?;
        drop(admitted);
        return Ok(json!({
            "op": op, "report_id": report_id, "project_uuid": project_id,
            "task_uuid": reported.uuid(), "task": view(&reported, project_name, false, &machines)?
        }));
    }
    if let Some(revision) = review_revision {
        let mut admitted = store.admit_until(deadline)
            .ok_or_else(|| fail("The task is currently busy. Refresh its report and try again."))?;
        let mut reported = admitted.load_complete(task.uuid()).map_err(fail)?;
        if reported.revision() != revision {
            return Err(fail("The task changed. Refresh before choosing a reviewer."));
        }
        if reported.stage().map_err(fail)? == Stage::Review {
            reported.classify_review(revision, review.as_ref(), &who, now()).map_err(fail)?;
        } else if matches!(&who, Actor::Person) {
            reported.set_review_assignment(review.as_ref(), &who, now()).map_err(fail)?;
        } else {
            return Err(fail("Only a settled ordinary task report can be classified."));
        }
        admitted.save(&mut reported).map_err(fail)?;
        drop(admitted);
        let out = json!({"task": view(&reported, project_name, false, &machines)?});
        return Ok(with_answer(&who, action, out, 0, ""));
    }
    if recovery.is_none() { enrich(&mut task, &machines)?; }
    if let Some(expected) = option(args, "--expect-new-session-parent")? {
        if action != "send"
            || !matches!(task.view().map_err(fail)?.target, Target::NewSession { parent } if format!("{}/{}", parent.machine, parent.session_id) == expected)
        {
            return Err(fail(
                "task assignment changed while the new executor was starting; nothing was sent",
            ));
        }
    }
    // A send or cancel for a session another computer runs happens there.
    let session = match action {
        "handoff" => {
            handoff_check(&task, &who)?;
            let name = option(args, "--session")?
                .ok_or_else(|| fail("handoff needs --session SESSION [--host ALIAS]"))?;
            let to = machines.target(machines.node(option(args, "--host")?)?, name, args)?;
            if task.session().as_ref() == Some(&to) {
                return Err(fail("choose another session for the handoff"));
            }
            Some((to, false))
        }
        "send" => Some(send_session(&task, args, &who, &machines)?),
        // Only a task In progress is cancelled; this computer refuses anything else.
        "cancel" if task.stage().map_err(fail)? == Stage::Active => task
            .view()
            .map_err(fail)?
            .session
            .map(|session| (machines.resolve(&session).unwrap_or(session), false)),
        _ => None,
    };
    if let Some((session, _)) = session
        .as_ref()
        .filter(|(session, _)| session.machine != here)
    {
        // An agent reads the session with its computer: "codex/api on mac".
        let to = match machines.alias(&session.machine) {
            Some(alias) => format!("{} on {alias}", session.session),
            None => session.session.clone(),
        };
        // This computer's copy refuses first: a task it shows In progress, or
        // in a stage that is not sent, never reaches the other computer.
        if action == "send" {
            send_check(&task).map_err(|e| refuse(e, &to))?;
        }
        let uuid = task.uuid().to_owned();
        drop(store);
        let out = match reach(config, &machines, project_id, session) {
            // That computer words its own refusals (see `forwarded`).
            Ok(alias) => forwarded(
                config, &machines, &r.project, &uuid, action, args, session, &alias, &who, guard,
            )?,
            // A cancel goes through while that computer is out of reach: the task
            // moves to In review here and its session is not told.
            Err(reason) if action == "cancel" => cancel_here(
                config,
                &machines,
                &r.project,
                &uuid,
                args,
                &who,
                reason,
                guard,
                person.as_ref(),
            )?,
            Err(reason) => return Err(refuse(fail(reason), &to)),
        };
        return Ok(with_answer(&who, action, out, 0, &to));
    }
    // C3 activation A3: a send or handoff goes through the fence's attempt
    // admission; only its explicit `Legacy` keeps the paste below.
    let (store, mut task) = match session
        .clone()
        .filter(|_| matches!(action, "send" | "handoff"))
    {
        Some((to, pin)) => {
            let handoff = action == "handoff";
            let frozen = attempts::freeze(&store, &task, project_name, &to, pin, &who, handoff)
                .map_err(|e| refuse(e, &to.session))?;
            let uuid = task.uuid().to_owned();
            drop(store);
            let sent = attempts::send(
                config,
                project_id,
                project_name,
                &uuid,
                &frozen,
                &to,
                pin,
                &who,
                handoff,
                &machines,
                args,
                deadline,
                person.as_ref(),
            )
            .map_err(|e| refuse(e, &to.session))?;
            match sent {
                Some(receipt) => {
                    let task = self::store(config, project_id)?.load(&uuid).map_err(fail)?;
                    let out = json!({"task": view(&task, project_name, guard.is_none(), &machines)?, "receipt": receipt});
                    return Ok(with_answer(&who, action, out, 0, &to.session));
                }
                None => {
                    attempts::pause_at(&frozen.id, "legacy_reload");
                    let store = self::store(config, project_id)?;
                    let mut task = store.load(&uuid).map_err(fail)?;
                    let mut meeting = crate::teams::tasks::Meeting::Projects(&store);
                    person = teams::guard(
                        config,
                        &machines,
                        &mut task,
                        action,
                        args,
                        &mut meeting,
                        person.as_ref(),
                    )?;
                    enrich(&mut task, &machines)?;
                    (store, task)
                }
            }
        }
        None => (store, task),
    };
    // A send or a cancel commits its effect under the request itself (the
    // send's admission, the cancel's own save), never under this lock, and
    // keeps that outcome. Every other change is checked again here, at the
    // one serialization point, before its first durable write (a target's
    // Teams observation, a move's or stage's renumbering) and holds it through
    // its last (reviews D3 and R3-3). A debug test may hold the command
    // right before that check.
    let authority = if matches!(action, "send" | "handoff" | "cancel") {
        None
    } else {
        attempts::pause_at(task.uuid(), "person_recheck");
        recheck_held(person.as_ref(), task.uuid(), deadline)?
    };
    let text = text.unwrap_or_default();
    let mut extra = json!({});
    let mut destination = String::new();
    let mut minimal_report_reply = false;
    match action {
        "worker" => {
            task.record_worker(worker_proof.as_ref().expect("worker proof"), &who, now())
                .map_err(fail)?;
            task.record_start(&who, now()).map_err(fail)?;
        }
        "start" => task.record_start(&who, now()).map_err(fail)?,
        "rename" => {
            task.set_title(&text, &who, now()).map_err(fail)?;
            store.check_prompt(&task, project_name).map_err(fail)?;
        }
        "edit" => {
            store
                .edit_task(&mut task, &text, &who, project_name, now())
                .map_err(fail)?;
            if let Some(files) = content.and_then(|content| content.attachments) {
                task.set_attachments(&files, &who, now()).map_err(fail)?;
            }
        }
        "comment" => task
            .comment_with_attachments(
                &text,
                &content
                    .and_then(|content| content.attachments)
                    .unwrap_or_default(),
                &who,
                now(),
            )
            .map_err(fail)?,
        "review-owner" => task
            .set_review_assignment(review.as_ref(), &who, now())
            .map_err(fail)?,
        "report" | "report-attempt" => {
            let progress = flag(args, "--progress");
            let blocked = flag(args, "--blocked");
            if blocked && (progress || flag(args, "--ready")) {
                return Err(fail("choose --blocked, --progress or --ready"));
            }
            if progress && flag(args, "--ready") {
                return Err(fail("choose --progress or --ready"));
            }
            let considered = option(args, "--considered")?
                .map(|value| {
                    value
                        .parse::<u64>()
                        .ok()
                        .filter(|n| *n >= 1)
                        .ok_or_else(|| fail("--considered is a requirement revision from 1"))
                })
                .transpose()?;
            let kind = if progress {
                ReportKind::Progress
            } else if blocked {
                ReportKind::Blocked
            } else {
                ReportKind::Ready
            };
            let origin = if action == "report-attempt" {
                option(args, "--attempt")?
            } else {
                None
            };
            let managed_agent = task.execution_managed() && matches!(&who, Actor::Agent(_));
            let decision = match origin {
                Some(id) => task.report_attempt(id, &text, kind, considered, &who, now()),
                None => task.report(&text, kind, considered, &who, now()),
            }
            .map_err(fail)?;
            let done = decision.moves && !blocked && !progress
                && task.finish_agent_report(&who, now()).map_err(fail)?;
            extra = json!({"moved_to_done": done, "moved_to_review": decision.moves && !done,
                "report": if progress { "progress" } else if blocked { "blocked" } else { "ready" }});
            if let Some(stale) = decision.stale {
                extra["stale"] = json!(stale);
            }
            if managed_agent || origin.is_some() {
                let applied = decision.stale.is_none()
                    && (decision.moves
                        || (progress && task.stage().map_err(fail)? == Stage::Active));
                extra["outcome"] = json!(if applied { "applied" } else { "not_applied" });
                extra["history_saved"] = json!(true);
                if !applied {
                    // A full task view would disclose its latest attempt UUID
                    // in execution/history. The successful history-only reply
                    // deliberately contains no such retargeting information.
                    if decision.stale == Some(zerus_replica::execution::Stale::OtherAttempt) {
                        minimal_report_reply = true;
                        extra["report_hint"] = json!(reports::HISTORY_HINT);
                    }
                }
            }
        }
        "move" => {
            let position = if flag(args, "--top") {
                Position::Top
            } else if let Some(anchor) = option(args, "--before")? {
                Position::Before(anchor.rsplit('/').next().unwrap_or(anchor).to_owned())
            } else if let Some(anchor) = option(args, "--after")? {
                Position::After(anchor.rsplit('/').next().unwrap_or(anchor).to_owned())
            } else if let Some(index) = position_index(args)? {
                Position::Index(index)
            } else {
                return Err(fail(USAGE));
            };
            placed(&store, |placement| {
                store
                    .reorder_placed(placement, &mut task, &position)
                    .map_err(fail)
            })?;
        }
        "recover-execution" => recovery.expect("read before locking").apply(&store, &mut task, &who, &machines)?,
        "stage" => {
            let to = Stage::parse(args.get(1).ok_or_else(|| fail(USAGE))?).map_err(fail)?;
            placed(&store, |placement| {
                store
                    .change_stage_placed(placement, &mut task, to, &who, now())
                    .map_err(fail)
            })?;
        }
        "target" => {
            let value = args.get(1).ok_or_else(|| fail(USAGE))?;
            if value == "any" && option(args, "--host")?.is_some() {
                return Err(fail("--host needs a --target session"));
            }
            let target = if matches!(value.as_str(), "new-session" | "subagent") {
                let parent = option(args, "--parent")?
                    .ok_or_else(|| fail("choose --parent SESSION for a new executor"))?;
                let parent =
                    machines.target(machines.node(option(args, "--host")?)?, parent, args)?;
                if value == "new-session" {
                    Target::NewSession { parent }
                } else {
                    Target::Subagent { parent }
                }
            } else if value == "any" {
                Target::Any
            } else {
                Target::Session(machines.target(
                    machines.node(option(args, "--host")?)?,
                    value,
                    args,
                )?)
            };
            task.set_target(&target, &who, now()).map_err(fail)?;
            teams::clear(config, here, &mut task, &who)?;
        }
        "send" | "handoff" => {
            let (session, pin) = session.expect("a send has its session");
            destination = session.session.clone();
            extra = send(
                &store,
                &mut task,
                project_name,
                session,
                pin,
                &who,
                action == "handoff",
                deadline,
                person.as_ref(),
            )
            .map_err(|e| refuse(e, &destination))?;
        }
        "cancel" => {
            extra = cancel(
                &store,
                &machines,
                &mut task,
                project_name,
                cancellation::reason(args, guard)?,
                &who,
                None,
                person.as_ref(),
            )?
        }
        _ => return Err(fail(USAGE)),
    }
    store.save(&mut task).map_err(|e| {
        // The prompt is in the session already: say so, never "refused".
        if matches!(action, "send" | "handoff") {
            fail(format!("{SENT_UNRECORDED}: {e}"))
        } else {
            fail(e)
        }
    })?;
    drop(authority);
    let at = if action == "move" {
        place(&store, &task)?
    } else {
        0
    };
    let reply_task = if minimal_report_reply {
        json!({"ref":format!("{project_name}/{}",task.id()),"id":task.id(),"uuid":task.uuid(),"stage":task.stage().map_err(fail)?.as_str()})
    } else {
        view(&task, project_name, guard.is_none() && action != "recover-execution", &machines)?
    };
    let mut out = json!({"task": reply_task});
    for (key, value) in extra.as_object().expect("object") {
        out[key] = value.clone();
    }
    if action == "start" {
        reports::started(&mut out, &task, project_name)?;
        if let Some(instruction) = advisor::started_context(config, &who, &out) {
            out["advisor_instruction"] = json!(instruction);
        }
    }
    let out = with_answer(
        &who,
        if action == "report-attempt" {
            "report"
        } else {
            action
        },
        out,
        at,
        &destination,
    );
    drop(store);
    Ok(out)
}

/// Binds the task's target and holder to the verified runs this computer
/// resolves for them before any change. A name-only holder keeps that binding
/// as its execution's evidence (`TaskDoc::bind_session_identity`).
fn enrich(task: &mut TaskDoc, machines: &Machines) -> Result<()> {
    let view = task.view().map_err(fail)?;
    if !view.writable {
        return Ok(());
    }
    let target = match view.target { Target::Session(target) | Target::NewSession { parent: target } | Target::Subagent { parent: target } => Some(target), Target::Any => None };
    for key in target.into_iter().chain(view.session) {
        if let Some(current) = machines.resolve(&key).filter(|current| !current.session_id.is_empty()) {
            task.bind_session_identity(&key, &current).map_err(fail)?;
        }
    }
    Ok(())
}

/// The session a send goes to, and whether it pins the task there: --session
/// (with --host on another computer; an agent's choice also pins the task),
/// the pinned session, or for an Any task the agent's own session.
/// Whether the task could be sent now: a managed task through its next
/// attempt (the legacy guard left out), any other as before.
fn send_check(task: &TaskDoc) -> Result<()> {
    if task.execution_managed() {
        task.check_attempt_send()
    } else {
        task.check_send()
    }
    .map_err(fail)
}

/// Whether `who` could hand the task off now, as `send_check` for a send.
fn handoff_check(task: &TaskDoc, who: &Actor) -> Result<()> {
    if task.execution_managed() {
        task.check_attempt_handoff(who)
    } else {
        task.check_handoff(who)
    }
    .map_err(fail)
}

fn send_session(task: &TaskDoc, args: &[String], who: &Actor, machines: &Machines) -> Result<(SessionKey, bool)> {
    let mut view = task.view().map_err(fail)?;
    if let Target::Session(pinned) = &view.target {
        view.target = Target::Session(machines.resolve(pinned).ok_or_else(|| fail("the task's session no longer exists; choose another session"))?);
    }
    let host = option(args, "--host")?.filter(|host| !host.is_empty());
    let named = |session: &str| -> Result<SessionKey> {
        machines.target(machines.node(host)?, session, args)
    };
    match (option(args, "--session")?, &view.target, who) {
        (None, ..) if host.is_some() => Err(fail("--host needs a --session")),
        (Some(name), Target::Session(pinned), Actor::Person) if *pinned != named(name)? => {
            // The same name on another computer is another session: say whose.
            let whose = if pinned.session == name && pinned.machine != machines.here {
                format!(" on {}", machines.alias(&pinned.machine).unwrap_or_else(|| "another computer".into()))
            } else {
                String::new()
            };
            Err(fail(format!("{} is pinned to {}{whose}; change its session first", task.id(), pinned.session)))
        }
        (Some(name), _, Actor::Person) => Ok((named(name)?, false)),
        (Some(name), _, Actor::Agent(_)) => Ok((named(name)?, true)),
        (None, Target::Session(pinned), _) => Ok((pinned.clone(), false)),
        (None, Target::Any, Actor::Agent(own)) => Ok((own.clone(), false)),
        (None, Target::Any, Actor::Person) => Err(fail("choose the session with --session")),
        (None, Target::NewSession { .. }, _) => Err(fail("start this task in Zerus to configure its new session")),
        (None, Target::Subagent { parent }, _) => {
            Ok((machines.resolve(parent).ok_or_else(|| fail("the coordinator session no longer exists"))?, false))
        }
    }
}

/// The alias of the computer that runs `session`, with this project's tasks
/// exchanged with it, or why it cannot be reached now.
fn reach(config: &Config, machines: &Machines, project: &str, session: &SessionKey) -> std::result::Result<String, String> {
    let alias = machines
        .alias(&session.machine)
        .ok_or_else(|| format!("{} is on a computer this one has not verified", session.session))?;
    crate::swarm::replicate(config, &alias, project).map_err(|e| format!("{e:#}"))?;
    Ok(alias)
}

/// Runs a send or cancel on the computer behind `alias`, which runs `session`
/// and now holds this project's tasks: it checks and records the action in its
/// own copy and pastes in its session; its copy then comes back.
#[allow(clippy::too_many_arguments)]
fn forwarded(
    config: &Config,
    machines: &Machines,
    project: &(String, String),
    uuid: &str,
    action: &str,
    args: &[String],
    session: &SessionKey,
    alias: &str,
    who: &Actor,
    guard: Option<&cancellation::Guard>,
) -> Result<Value> {
    // That computer answers in JSON even for an agent; this one answers the agent.
    let wire_action = if guard.is_some() { "cancel-execution" } else { action };
    let mut remote: Vec<String> = vec!["task".into(), wire_action.into(), uuid.into(), "--project".into(), project.0.clone(), "--json".into()];
    if matches!(action, "send" | "handoff") && option(args, "--session")?.is_some() {
        remote.extend(["--session".into(), session.session.clone()]);
        if !session.session_id.is_empty() { remote.extend(["--session-id".into(), session.session_id.clone()]); }
    }
    if let Some(expected) = option(args, "--expect-new-session-parent")? { remote.extend(["--expect-new-session-parent".into(), expected.into()]); }
    if let Some(reason) = option(args, "--reason")?.filter(|_| action == "cancel") {
        remote.extend(["--reason".into(), reason.into()]);
    }
    if let Actor::Agent(agent) = who {
        remote.extend(["--agent".into(), format!("{}/{}", agent.machine, agent.session)]);
        if !agent.session_id.is_empty() { remote.extend(["--agent-session-id".into(), agent.session_id.clone()]); }
    }
    let reply = match guard {
        Some(guard) => crate::swarm::remote_hgs_input(config, alias, &remote, &serde_json::to_value(guard).map_err(fail)?),
        None => crate::swarm::remote_hgs(config, alias, &remote),
    }.map_err(|e| {
        let message = format!("{e:#}");
        match message.strip_prefix(&format!("{alias}: hgs: ")) {
            // That computer's own refusal: it pasted nothing, and an agent reads
            // it as a send that was not taken.
            Some(refusal)
                if action == "send"
                    && matches!(who, Actor::Agent(_))
                    && !paste_uncertain(refusal) =>
            {
                fail(answers::refused(&format!("{} on {alias}", session.session), refusal))
            }
            Some(refusal) => fail(format!("{alias}: {refusal}")),
            // A connection that failed on the way may have failed after the
            // paste: never say that nothing was sent.
            None => fail(message),
        }
    })?;
    // Its copy comes back now (its identity was checked a moment ago); when
    // that fails the next sync brings it, and `synced` says the copy here is behind.
    let synced = match crate::swarm::exchange_tasks(config, alias, &project.0) {
        Ok(()) => true,
        Err(error) => {
            eprintln!("hgs: {error:#}");
            false
        }
    };
    let task = store(config, &project.0)?.find(uuid).map_err(fail)?;
    let mut out = json!({"task": view(&task, &project.1, guard.is_none(), machines)?, "synced": synced});
    for key in ["receipt", "cancel_message"] {
        if let Some(value) = reply.get(key) {
            out[key] = value.clone();
        }
    }
    Ok(out)
}

/// Cancels here a task whose session's computer cannot be reached: it moves to
/// In review, its session is not told, and that computer's copy follows with
/// the next sync.
#[allow(clippy::too_many_arguments)]
fn cancel_here(
    config: &Config,
    machines: &Machines,
    project: &(String, String),
    uuid: &str,
    args: &[String],
    who: &Actor,
    reason: String,
    guard: Option<&cancellation::Guard>,
    held: Option<&crate::caller::PersonRequest>,
) -> Result<Value> {
    let store = store(config, &project.0)?;
    let mut task = find(&store, uuid)?;
    if let Some(guard) = guard { guard.check(&task)?; }
    let extra = cancel(&store, machines, &mut task, &project.1, cancellation::reason(args, guard)?, who, Some(reason), held)?;
    store.save(&mut task).map_err(fail)?;
    let mut out = json!({"task": view(&task, &project.1, guard.is_none(), machines)?});
    out["cancel_message"] = extra["cancel_message"].clone();
    Ok(out)
}

/// Pastes the task prompt into its session on this computer.
#[allow(clippy::too_many_arguments)]
fn send(
    store: &ProjectStore,
    task: &mut TaskDoc,
    project_name: &str,
    session: SessionKey,
    pin: bool,
    who: &Actor,
    handoff: bool,
    deadline: std::time::Instant,
    held: Option<&crate::caller::PersonRequest>,
) -> Result<Value> {
    // Everything that could stop the send from being recorded is checked
    // before the paste; only I/O can fail after it.
    if handoff { task.check_handoff(who).map_err(fail)?; } else { task.check_send().map_err(fail)?; }
    // At the person's request: checked before counting or rendering, and
    // again by the input writer under Root right before its first effect
    // (review D2). Once that admits the send, its outcome stands, even when
    // the input ends the caller's own request.
    recheck(held)?;
    let view = task.view().map_err(fail)?;
    let settings = store.project().map_err(fail)?.settings();
    // Only an agent's start under a limit is counted.
    let starts = if matches!(who, Actor::Agent(_)) && settings.agent_limit > 0 {
        agent_starts_since(store, now() - 3_600_000, deadline)?
    } else {
        0
    };
    settings
        .check_agent(who, &session, true, starts)
        .map_err(fail)?;
    if pin && view.target != Target::Session(session.clone()) {
        task.set_target(&Target::Session(session.clone()), who, now())
            .map_err(fail)?;
    }
    let (prompt, attachments) = dispatch_content(&settings, &task.view().map_err(fail)?, project_name, matches!(view.target, Target::Subagent { .. }))?;
    let receipt = match held {
        Some(held) => {
            crate::state::submit_task_message_admitted(&session, &prompt, &attachments, &|| {
                held.recheck()
            })
        }
        None => crate::state::submit_task_message(&session, &prompt, &attachments),
    }
    .map_err(fail)?;
    let request_id = receipt["request_id"].as_str().unwrap_or_default().to_owned();
    (if handoff { task.record_handoff(&session, &request_id, who, now()) }
     else { task.record_send(&session, &request_id, who, now()) })
        .map_err(|e| fail(format!("{SENT_UNRECORDED}: {e}")))?;
    task.record_queued_messages(&request_id, who, now()).map_err(|e| fail(format!("{SENT_UNRECORDED}: {e}")))?;
    Ok(json!({"receipt": receipt}))
}

/// The start acknowledgement every dispatched prompt pins: one exact
/// command that names the task as one safe word, like the report-attempt and
/// begin-attempt pins, so no agent composes it from a hostile project name
/// (zerus-sa9qn.42). A managed execution's begin-attempt pin replaces it.
fn pin_start_command(prompt: &mut String, project: &str, task: &str) {
    let reference = zerus_replica::command_reference(project, task);
    prompt.push_str(&format!("\n\n[Zerus task start]\nAcknowledge this task with `hgs task start {reference}` before working; this does not send it again."));
}

fn dispatch_content(settings: &Settings, view: &zerus_replica::TaskView, project_name: &str, subagent: bool) -> Result<(String, Vec<Value>)> {
    let (mut prompt, files) = task_dispatch_content(&settings.task_template, view, project_name, Tools::Cli).map_err(fail)?;
    pin_start_command(&mut prompt, project_name, &view.id);
    if subagent {
        prompt.push_str(&format!("\n\n[Zerus executor: subagent]\nYou are the coordinator for this task. Create a native subagent only now, after this explicit start request, and give it the implementation work. Keep coordination and task reporting in this session. After the native child appears, read `hgs task get {reference}` and register its exact live ID with `hgs task worker {reference} --subagent CHILD_ID --request-id CURRENT_SENT_REQUEST_ID`. Do not claim that the child has started before this registration succeeds; if creation is unavailable, report that limitation. The child must not impersonate the coordinator's CLI identity.\n", reference = zerus_replica::command_reference(project_name, &view.id)));
    }
    let attachments = files.iter().map(serde_json::to_value).collect::<std::result::Result<Vec<_>, _>>().map_err(fail)?;
    Ok((prompt, attachments))
}

/// Moves the task to In review and pastes the cancel message; the turn is not
/// stopped. `undelivered` says why the message cannot reach the session.
#[allow(clippy::too_many_arguments)]
fn cancel(
    store: &ProjectStore,
    machines: &Machines,
    task: &mut TaskDoc,
    project_name: &str,
    reason: &str,
    who: &Actor,
    undelivered: Option<String>,
    held: Option<&crate::caller::PersonRequest>,
) -> Result<Value> {
    let stored_session = task
        .view()
        .map_err(fail)?
        .session
        .ok_or_else(|| fail("only a task In progress can be cancelled"))?;
    let resolved = machines.resolve(&stored_session);
    let session = resolved.as_ref().unwrap_or(&stored_session);
    // A task sent to the agent itself: only at the person's own request
    // (zerus-46l1q), which its history records. A live team's task may
    // already hold the request its guard needed (`held`).
    let own = match who {
        Actor::Agent(own) if own == session => person_request_for(
            who,
            &format!(
                "You cannot cancel {project_name}/{}, a task you were sent, unless the person asks you to in your own conversation. If it cannot be done, report what is left undone",
                task.id()
            ),
        )?,
        _ => None,
    };
    // The request this cancel needs is recorded with it and never cleared
    // by the other rule (review S2-2). A request a live team's guard held is
    // never replaced by a fresh one for the self-cancel rule: both rules
    // stand on the same request, or nothing is written (review D3).
    let person = match (own.as_ref(), held) {
        (Some(own), Some(held)) if !own.same(held) => {
            return Err(fail(format!(
                "the person's request changed during this command; nothing was written; {}",
                crate::caller::ASK
            )))
        }
        (_, Some(held)) => Some(held),
        (own, None) => own,
    };
    let settings = store.project().map_err(fail)?.settings();
    settings
        .check_agent(who, session, false, 0)
        .map_err(fail)?;
    // Checked again and held through this save, which commits the cancel;
    // its notice is delivered only after it (review D3).
    let authority = recheck_held(person, task.uuid(), person_deadline())?;
    if let Some(person) = person {
        task.at_request(Some(person.reference()));
    }
    task.record_cancel(reason, who, now()).map_err(fail)?;
    store.save(task).map_err(fail)?;
    drop(authority);
    cancel_notice(machines, task, project_name, who, &settings, undelivered)
}

/// The existing best-effort cancel notice, shared by person and team writes.
fn cancel_notice(
    machines: &Machines, task: &mut TaskDoc, project_name: &str, who: &Actor,
    settings: &Settings, undelivered: Option<String>,
) -> Result<Value> {
    let stored = task.view().map_err(fail)?.session.ok_or_else(|| fail("Cancelled task has no holder."))?;
    let resolved = machines.resolve(&stored);
    let session = resolved.as_ref().unwrap_or(&stored);
    let message = cancel_message(
        &settings.cancel_template,
        &task.view().map_err(fail)?,
        project_name,
        Tools::Cli,
    )
    .map_err(fail)?;
    let pasted = match undelivered {
        Some(reason) => Err(reason),
        None if resolved.is_none() => Err("the task's session identity is no longer available".into()),
        None => cancel_notice_submit(session, &message),
    };
    Ok(match pasted {
        Ok(receipt) => json!({"cancel_message": {"sent": true, "receipt": receipt}}),
        Err(error) => {
            task.note(&format!("Cancel message not sent: {error}"), who, now())
                .map_err(fail)?;
            json!({"cancel_message": {"sent": false, "error": error}})
        }
    })
}

fn cancel_notice_submit(session: &SessionKey, message: &str) -> std::result::Result<Value, String> {
    #[cfg(test)]
    if let Some(path) = std::env::var_os("HGS_TEST_TASK_CANCEL_NOTICE") {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new().create(true).append(true).open(path).map_err(|e| e.to_string())?;
        writeln!(file, "{}", json!({"session":session,"text":message})).map_err(|e| e.to_string())?;
        return Ok(json!({"status":"submitted","request_id":uuid::Uuid::new_v4().to_string()}));
    }
    crate::state::submit_task_message(session, message, &[]).map_err(|e| e.to_string())
}

fn settings(config: &Config, args: &[String]) -> Result<Value> {
    let invalid = |e: &dyn std::fmt::Display| fail(format!("invalid settings: {e}"));
    let changes = if flag(args, "--set") {
        match serde_json::from_str(&stdin_text("settings")?).map_err(|e| invalid(&e))? {
            Value::Object(changes) => Some(changes),
            _ => return Err(invalid(&"expected a JSON object")),
        }
    } else {
        None
    };
    let who = actor(&machines(config)?.here, args, false)?;
    let (id, name) = project_arg(config, args, &who)?;
    let store = store(config, &id)?;
    let mut doc = store.project().map_err(fail)?;
    if let Some(changes) = changes {
        // Only the fields given change; the others keep their current values.
        let mut merged = serde_json::to_value(doc.settings()).map_err(fail)?;
        for (key, value) in changes {
            if merged.get(&key).is_none() {
                return Err(invalid(&format!("unknown field {key:?}")));
            }
            merged[key] = value;
        }
        let wanted: Settings = serde_json::from_value(merged).map_err(|e| invalid(&e))?;
        doc.set_settings(&wanted).map_err(fail)?;
        store.save_project(&doc).map_err(fail)?;
    }
    Ok(json!({"project": {"id": id, "name": name}, "settings": doc.settings()}))
}

fn observed_worker(own: &SessionKey, caller: &Value, details: &Value, id: &str, request: &str) -> Result<zerus_replica::TaskWorker> {
    let child = &details["subagents"][id];
    if sessions::identity(caller) != own.session_id || caller["name"].as_str() != Some(own.session.as_str())
        || caller["run_id"].as_str().is_none_or(str::is_empty) || details["run_id"] != caller["run_id"]
        || caller["conversation_id"].as_str().is_none_or(str::is_empty) || details["conversation_id"] != caller["conversation_id"]
        || child.is_null() || child["external"] == true || child["historical"] == true
        || !matches!(child["state"].as_str(), Some("working" | "running" | "waiting")) {
        return Err(fail("choose a confirmed live native subagent of this coordinator's current run and conversation"));
    }
    Ok(zerus_replica::TaskWorker { parent: own.clone(), id: id.into(),
        conversation_id: details["conversation_id"].as_str().unwrap().into(), provider: own.session.split('/').next().unwrap_or("").into(),
        name: child["name"].as_str().filter(|name| !name.is_empty()).unwrap_or(id).into(), request_id: request.into() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_team_members_session_names_its_teams_project() {
        let root = tempfile::tempdir().unwrap();
        crate::state::with_test_state_root(root.path(), || {
            let mut store = crate::state::teams::store::Store::open(true).unwrap();
            let mut team = crate::state::teams::model::Team {
                id: "t".into(),
                name: "Orbit".into(),
                lead: "lead".into(),
                project: "Orbit label".into(),
                project_id: "orbit".into(),
                folder: "C:\\work\\orbit".into(),
                status: crate::state::teams::model::TeamStatus::Running,
                ..Default::default()
            };
            team.members.push(crate::state::teams::model::Member {
                id: "dev".into(),
                role: "Backend".into(),
                agent: "claude".into(),
                session: Some(crate::state::teams::model::SessionRef {
                    name: "claude/Zerus-team/dev".into(),
                    ..Default::default()
                }),
                ..Default::default()
            });
            store
                .create(
                    "11111111-1111-4111-8111-111111111111",
                    &json!({}),
                    team,
                    vec![],
                )
                .unwrap();
            assert_eq!(
                crate::state::teams::project_for_session("claude/Zerus-team/dev"),
                Some(("orbit".into(), "Orbit label".into(), "C:\\work\\orbit".into()))
            );
            assert_eq!(crate::state::teams::project_for_session("claude/other"), None);
        });
    }
    #[test]
    fn worker_registration_requires_the_current_native_roster() {
        let own = SessionKey { machine: "node".into(), session: "codex/coordinator".into(), session_id: "launch_id:parent".into() };
        let caller = json!({"name":own.session,"run_id":"run","launch_id":"parent","conversation_id":"conversation"});
        let details = json!({"run_id":"run","conversation_id":"conversation","subagents":{"child":{"name":"Builder","state":"working"}}});
        let worker = observed_worker(&own, &caller, &details, "child", "receipt").unwrap();
        assert_eq!((worker.id.as_str(), worker.conversation_id.as_str(), worker.name.as_str()), ("child", "conversation", "Builder"));
        for (field, value) in [("run_id", json!("old")), ("conversation_id", json!("old"))] {
            let mut changed = details.clone(); changed[field] = value;
            assert!(observed_worker(&own, &caller, &changed, "child", "receipt").is_err());
        }
        for (field, value) in [("external", json!(true)), ("historical", json!(true)), ("state", json!("completed"))] {
            let mut changed = details.clone(); changed["subagents"]["child"][field] = value;
            assert!(observed_worker(&own, &caller, &changed, "child", "receipt").is_err());
        }
        assert!(observed_worker(&own, &caller, &details, "missing", "receipt").is_err());
    }

    #[test]
    fn a_task_pinned_to_the_same_name_elsewhere_names_that_computer() {
        let task = TaskDoc::create(zerus_replica::NewTask {
            project: "project-1",
            id: "T-a1b2c3",
            text: "Add rate limiting",
            stage: Stage::Todo,
            target: Target::Session(SessionKey { machine: "node-mac".into(), session: "codex/api".into(), ..Default::default()}),
            author: Actor::Person,
            rank: "V",
            now: 1,
        })
        .unwrap();
        let machines = Machines { here: "node-here".into(), selves: vec![], peers: BTreeMap::from([("mac".to_owned(), "node-mac".to_owned())]), bindings: vec![], bindings_complete: true };
        let args = ["--session".to_owned(), "codex/api".to_owned()];
        let error = send_session(&task, &args, &Actor::Person, &machines).unwrap_err().message;
        assert!(error.contains("pinned to codex/api on mac"), "{error}");
        let unknown = Machines { here: "node-here".into(), selves: vec![], peers: BTreeMap::new(), bindings: vec![], bindings_complete: true };
        let error = send_session(&task, &args, &Actor::Person, &unknown).unwrap_err().message;
        assert!(error.contains("pinned to codex/api on another computer"), "{error}");
    }

    #[test]
    fn host_names_this_computer_by_its_own_name() {
        let machines = Machines {
            here: "node-here".into(),
            selves: vec!["arch".into(), "arch-lan".into()],
            peers: BTreeMap::from([("mac".to_owned(), "node-mac".to_owned())]),
            bindings: vec![],
            bindings_complete: true,
        };
        for host in [None, Some(""), Some("arch"), Some("arch-lan")] {
            assert_eq!(machines.node(host).unwrap(), "node-here", "{host:?}");
        }
        assert_eq!(machines.node(Some("mac")).unwrap(), "node-mac");
        let error = machines.node(Some("orchard")).unwrap_err().message;
        assert!(error.contains("orchard is not a verified computer of this swarm; omit --host for this computer"), "{error}");
    }

    /// A saved record, as JSON, at `file` below the state directory `root`.
    fn saved(root: &std::path::Path, file: &str, record: Value) {
        let path = root.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, serde_json::to_vec(&record).unwrap()).unwrap();
    }

    #[test]
    fn enrichment_keeps_a_legacy_executor_s_report_authority_for_its_verified_run_alone() {
        // review-n on #1389: a task an older hgs sent to a name-only session,
        // then the enrichment every change makes before reporting.
        use zerus_replica::{execution::{ReportKind, Stale}, NewTask};
        let state = tempfile::tempdir().unwrap();
        let root = state.path();
        let file = |n: u8| format!("{n:064x}.json");
        saved(root, &file(1), json!({"name":"codex/api","run_id":"run-api","launch_id":"launch-api"}));
        saved(root, &format!("bindings/{}", file(2)), json!({"name":"codex/renamed","run_id":"run-renamed","legacy_shadow":{"name":"codex/older","run_id":"run-renamed"}}));
        let machines = Machines { here: "node-here".into(), selves: vec![], peers: BTreeMap::new(), bindings: crate::state::task_bindings_in(root).unwrap(), bindings_complete: true };
        let legacy = |name: &str| {
            let mut task = TaskDoc::create(NewTask { project: "example", id: "T-abcdef", text: "Description", stage: Stage::Todo, target: Target::Any, author: Actor::Person, rank: "U", now: 1 }).unwrap();
            let key = SessionKey { machine: "node-here".into(), session: name.into(), session_id: String::new() };
            task.record_send(&key, "legacy-send", &Actor::Person, 2).unwrap();
            task
        };
        let agent = |name: &str, id: &str| Actor::Agent(SessionKey { machine: "node-here".into(), session: name.into(), session_id: id.into() });
        for (name, current) in [("codex/api", agent("codex/api", "launch_id:launch-api")), ("codex/older", agent("codex/renamed", "run_id:run-renamed"))] {
            let mut task = legacy(name);
            enrich(&mut task, &machines).unwrap();
            let execution = task.view().unwrap().execution.unwrap();
            assert!(!execution.conflict, "{name}");
            // Another run that holds the name or label is refused.
            let other = agent(name, "launch_id:another-run");
            let refused = task.report("Not mine", ReportKind::Ready, None, &other, 3).unwrap();
            assert_eq!((refused.moves, refused.stale), (false, Some(Stale::OtherExecutor)), "{name}");
            // Enrichment again (the next change) keeps the binding.
            enrich(&mut task, &machines).unwrap();
            let done = task.report("Done", ReportKind::Ready, None, &current, 4).unwrap();
            assert_eq!((done.moves, done.stale), (true, None), "{name}");
            assert_eq!(task.stage().unwrap(), Stage::Review);
        }
    }

    /// zerus-ucck P2b: a session created with an ID journal keeps the label it
    /// was launched with, so a name-only task an older hgs made for that label
    /// still reaches it after a rename.
    #[test]
    fn a_name_only_task_reaches_a_renamed_session_by_its_launch_label() {
        let state = tempfile::tempdir().unwrap();
        let root = state.path();
        let file = |n: u8| format!("{n:064x}.json");
        let journal = "session:3f2a9c1d-0b4e-4d6a-9c1d-2e3f4a5b6c7d";
        let renamed = json!({"version":1,"name":"codex/renamed","run_id":"run-1","launch_id":"launch-1",
            "journal_name":journal,"launch_label":"codex/launched"});
        saved(root, &file(1), renamed);
        let other = json!({"version":1,"name":"codex/other","run_id":"run-2","launch_label":"codex/shared"});
        saved(root, &file(2), other);
        let third = json!({"version":1,"name":"codex/third","run_id":"run-3","launch_label":"codex/shared"});
        saved(root, &file(3), third);
        let machines = Machines {
            here: "node-here".into(),
            selves: vec![],
            peers: BTreeMap::new(),
            bindings: crate::state::task_bindings_in(root).unwrap(),
            bindings_complete: true,
        };
        let routed = |session: &str| {
            let key = SessionKey {
                machine: "node-here".into(),
                session: session.into(),
                session_id: String::new(),
            };
            machines.resolve(&key).map(|key| key.session)
        };
        assert_eq!(routed("codex/launched"), Some("codex/renamed".to_owned()));
        // A label two sessions were launched with stays ambiguous.
        assert_eq!(routed("codex/shared"), None);
        assert_eq!(routed("codex/renamed"), Some("codex/renamed".to_owned()));
    }

    #[test]
    fn a_large_saved_record_still_routes_by_name_and_identity() {
        let state = tempfile::tempdir().unwrap();
        let root = state.path();
        let file = |n: u8| format!("{n:064x}.json");
        // A live run keeps up to 128 shell jobs with their full heredoc commands.
        let jobs: serde_json::Map<String, Value> = (0..128)
            .map(|i| (format!("main:call-{i}"), json!({"command": format!("python3 - <<'PY'\n{}\nPY", "x".repeat(12_000)), "status": "completed"})))
            .collect();
        saved(root, &file(1), json!({"version":1,"name":"codex/big","run_id":"run-big","launch_id":"launch-big","journal_name":"codex/first","shell_jobs":jobs}));
        assert!(std::fs::metadata(root.join(file(1))).unwrap().len() > 1024 * 1024);
        // A renamed run and the shadow its old name leaves, which never routes.
        saved(root, &format!("bindings/{}", file(2)), json!({"name":"codex/renamed","run_id":"run-renamed","legacy_shadow":{"name":"codex/older","run_id":"run-renamed"}}));
        saved(root, &file(3), json!({"name":"codex/older","run_id":"run-renamed","rename_shadow":true}));
        saved(root, &file(4), json!({"name":"codex/twice","run_id":"run-a"}));
        saved(root, &format!("bindings/{}", file(5)), json!({"name":"codex/twice","run_id":"run-b"}));
        saved(root, &file(6), json!({"name":"codex/stopped"}));
        let machines = Machines {
            here: "node-here".into(),
            selves: vec![],
            peers: BTreeMap::new(),
            bindings: crate::state::task_bindings_in(root).unwrap(),
            bindings_complete: true,
        };
        let routed = |session: &str, session_id: &str| {
            let key = SessionKey { machine: "node-here".into(), session: session.into(), session_id: session_id.into() };
            machines.resolve(&key).map(|key| (key.session, key.session_id))
        };
        let big = Some(("codex/big".to_owned(), "launch_id:launch-big".to_owned()));
        assert_eq!(routed("codex/big", ""), big);
        assert_eq!(routed("codex/earlier-label", "launch_id:launch-big"), big);
        assert_eq!(routed("codex/first", ""), big);
        let target = machines.target("node-here".into(), "codex/big", &[]).unwrap();
        assert_eq!((target.session.as_str(), target.session_id.as_str()), ("codex/big", "launch_id:launch-big"));
        assert_eq!(routed("codex/big", "launch_id:gone"), None);
        // The shadow neither routes nor makes its old name ambiguous.
        assert_eq!(routed("codex/older", ""), Some(("codex/renamed".to_owned(), "run_id:run-renamed".to_owned())));
        assert_eq!(routed("codex/twice", ""), None);
        // Without a routable binding, a name stays a name-only legacy hint.
        assert_eq!(routed("codex/stopped", ""), Some(("codex/stopped".to_owned(), String::new())));
    }

    #[test]
    fn phone_refusals_say_when_the_prompt_may_be_in_the_session() {
        let uncertain = |message: &str| refusal(message).get("uncertain").cloned();
        assert_eq!(
            uncertain("delivery uncertain: agent changed after paste; inspect Terminal before retrying"),
            Some(json!(true))
        );
        assert_eq!(uncertain(&format!("{SENT_UNRECORDED}: disk full")), Some(json!(true)));
        assert_eq!(uncertain("no task T-a1b2c3 in this project"), None);
        assert_eq!(refusal("no task")["error"], "no task");
        for reason in [
            "DRAFT",
            "terminal has a draft, dialog, or unrecognized prompt",
            "idle-to-busy drift",
            "Original Root acquisition timed out",
            "Original picker endpoint closed",
            "Original picker deadline expired or invalid",
            "Original Send outcome is truncated",
            "a request ID was already used with different content",
            "Claude is waiting for tool or safety approval. Review the request in Activity or Terminal before sending a message.",
            "Claude is waiting for a conversation resume choice. Choose an option in Activity or Terminal before sending a message.",
            "Claude is waiting for a usage-limit choice. Choose an option in Activity or Terminal before sending a message.",
            "Claude is waiting for a permission mode choice. Choose an option in Activity or Terminal before sending a message.",
            "Claude is waiting for folder trust approval. Choose an option in Activity or Terminal before sending a message.",
            "Codex is waiting for folder trust approval. Choose an option in Activity or Terminal before sending a message.",
            "Codex is waiting for hook trust review. Choose an option in Activity or Terminal before sending a message.",
            "Codex is waiting for an update choice. Choose an option in Activity or Terminal before sending a message.",
            "Codex is waiting for your rate-limit model choice. Choose an option in Activity or open Terminal before sending a message.",
            "Codex is waiting for your paused goal choice. Choose an option in Activity or Terminal before sending a message.",
            "Kimi is waiting for folder trust approval. Choose an option in Activity or Terminal before sending a message.",
            "Kimi is waiting for your context choice. Choose an option in Activity or Terminal before sending another message.",
        ] {
            let message=format!("delivery uncertain: {reason}");
            assert_eq!(uncertain(&message),Some(json!(true)));
            assert_eq!(uncertain(reason),None);
        }
    }

    #[test]
    fn claude_and_codex_read_the_instructions_others_do_not() {
        for agent in ["claude", "codex"] {
            let context = session_context(agent).unwrap();
            assert_eq!(context["hookSpecificOutput"]["hookEventName"], "SessionStart");
            let text = context["hookSpecificOutput"]["additionalContext"].as_str().unwrap();
            for phrase in [
                "Zerus tasks are this project's shared task list.",
                "\"поставь таск\"",
                "hgs task report <ref>",
                "hgs guide tasks",
            ] {
                assert!(text.contains(phrase), "{phrase}");
            }
        }
        assert!(session_context("kimi").is_none());
    }
}
