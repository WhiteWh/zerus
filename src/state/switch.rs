//! `hgs switch`: the work of a session continues in a new session with
//! another agent or account. Another account of the same Claude or Codex
//! session continues the very conversation: a copy in that account's profile,
//! forked natively there. Otherwise the ordinary launch starts it in the same
//! folder, and its first message tells it to study what the previous agent
//! did. A continued Linux Codex Switch can archive the source after target readiness.
//! See docs/superpowers/specs/2026-11-28-session-switch-design.md.
use super::*;
use std::process::Command;

pub(super) mod transfer;
#[cfg(target_os = "linux")]
pub(super) mod startup;
#[cfg(target_os = "linux")]
pub(super) mod handoff;

const USAGE: &str =
    "usage: hgs switch <session> --agent claude|codex|kimi [--account ID] [-n TAG] [--keep] [--expected-run-id RUN] [--expected-conversation-id ID]";

pub(super) fn stale_guard(name: &str, mismatch: GuardMismatch) -> String {
    let subject = match mismatch {
        GuardMismatch::Run => "session",
        GuardMismatch::Conversation => "conversation",
    };
    format!("{name}: the {subject} changed; refresh before switching")
}

#[derive(Debug, Default, PartialEq)]
struct Request {
    name: String,
    agent: String,
    account: Option<String>,
    tag: Option<String>,
    keep: bool,
    expected_run: Option<String>,
    expected_conversation: Option<String>,
    dry: bool,
}

fn parse(args: &[String], dry: bool) -> Result<Request> {
    let Some((name, rest)) = args.split_first() else { return Err(USAGE.into()) };
    let mut request = Request { name: name.clone(), dry, ..Default::default() };
    let mut rest = rest.iter();
    while let Some(flag) = rest.next() {
        let mut value = |slot: &mut Option<String>| -> Result<()> {
            let value = rest.next().filter(|value| !value.is_empty()).ok_or(USAGE)?;
            match slot.replace(value.clone()) {
                Some(_) => Err(USAGE.into()),
                None => Ok(()),
            }
        };
        match flag.as_str() {
            "--agent" if request.agent.is_empty() => {
                let mut agent = None;
                value(&mut agent)?;
                request.agent = agent.unwrap();
            }
            "--account" => value(&mut request.account)?,
            "-n" => value(&mut request.tag)?,
            "--expected-run-id" => value(&mut request.expected_run)?,
            "--expected-conversation-id" => value(&mut request.expected_conversation)?,
            "--keep" => request.keep = true,
            "--dry-run" => request.dry = true,
            _ => return Err(USAGE.into()),
        }
    }
    if request.agent.is_empty() {
        return Err(USAGE.into());
    }
    if !matches!(request.agent.as_str(), "claude" | "codex" | "kimi") {
        return Err("a session can switch to Claude, Codex or Kimi".into());
    }
    Ok(request)
}

fn agent_label(agent: &str) -> &str {
    match agent {
        "claude" => "Claude",
        "codex" => "Codex",
        "kimi" => "Kimi",
        other => other,
    }
}

/// A name as one shell word inside the prompt's command.
fn quoted(name: &str) -> String {
    format!("'{}'", name.replace('\'', "'\\''"))
}

/// The new agent's first message: who worked before it and where to read
/// what that agent did.
pub(super) fn prompt(record: &Value, account: &str, archive: Option<&str>) -> String {
    let name = string(record, "name");
    let model = string(record, "model");
    let who = if model.is_empty() {
        format!("{} (account {account})", agent_label(string(record, "agent")))
    } else {
        format!("{} (account {account}, model {model})", agent_label(string(record, "agent")))
    };
    let archived = archive.map(|id| format!(" --archive {id}")).unwrap_or_default();
    let mut text = format!(
        "You continue the work of the Zerus session {name}, where {who} worked before you. First study what it did:\n\
         - its last messages and replies: hgs inspect {}{archived} | jq '.message_events[] | {{type, detail}}'\n",
        quoted(name)
    );
    let transcript = string(record, "transcript");
    if !transcript.is_empty() {
        text.push_str(&format!("- its full conversation: {transcript}\n"));
    }
    text.push_str(
        "- the shared folder: git status and git log\n\
         Then summarise briefly what you understand the current state to be, and continue the work.\n",
    );
    text
}

/// What the launch is given for the session's folder, and the project part
/// of the name the launch then builds: the session's own project alias when
/// that alias is this folder, otherwise the folder itself.
fn launch_folder(config: &crate::config::Config, project: &str, folder: &str) -> (String, String) {
    let same = |dir: &str| {
        std::fs::canonicalize(config.expand_home(dir)).ok() == std::fs::canonicalize(folder).ok()
    };
    if config.projects().is_ok_and(|projects| projects.iter().any(|p| p.name == project && same(&p.dir))) {
        return (project.to_owned(), crate::cli::launch_project(folder, Some(project)));
    }
    (folder.to_owned(), crate::cli::launch_project(folder, None))
}

pub(super) fn run(args: &[String], dry: bool) -> Result<i32> {
    let request = parse(args, dry)?;
    let name = &request.name;
    #[cfg(target_os = "linux")]
    let intent = json!([request.agent, request.account,
        request.tag.as_deref().or_else(|| name.split('/').nth(2)).unwrap_or("session")]);
    #[cfg(target_os = "linux")]
    let mut handoff = if !request.keep && !request.dry && request.agent == "codex" {
        request.expected_run.as_deref().zip(request.expected_conversation.as_deref())
            .map(|(run, conversation)| handoff::Handoff::open(name, run, conversation)).transpose()?
    } else { None };
    #[cfg(target_os = "linux")]
    if let Some(handoff) = &mut handoff {
        if handoff.existing(&intent, true)? {
            return handoff.run();
        }
    }
    if !record_path(name).exists() {
        return Err(format!("{name}: no tracked session with this name"));
    }
    let record = read(name)?;
    if request.expected_run.as_deref().is_some_and(|run| run != string(&record, "run_id")) {
        return Err(stale_guard(name, GuardMismatch::Run));
    }
    if request.expected_conversation.as_deref().is_some_and(|id| id != string(&record, "conversation_id")) {
        return Err(stale_guard(name, GuardMismatch::Conversation));
    }
    let original = session_action::Scope::for_record(&record);
    if !matches!(string(&record, "agent"), "claude" | "codex" | "kimi") {
        return Err(format!("{name}: only Claude, Codex and Kimi sessions can switch"));
    }
    if string(&record, "conversation_id").is_empty() {
        return Err(format!("{name}: wait for a confirmed conversation before switching"));
    }
    let folder = string(&record, "launch_dir");
    if !Path::new(folder).is_dir() {
        return Err(format!("{name}: its folder is missing: {folder}"));
    }
    let config = crate::config::Config::load().map_err(|e| e.to_string())?;
    // What the launch would refuse is refused here, before anything changes.
    if !crate::platform::available(&request.agent) {
        return Err(format!("{} is not installed on this computer", request.agent));
    }
    let account = match &request.account {
        Some(account) => Some(account.clone()),
        None => crate::accounts::default_account(&config, &request.agent).map_err(|e| e.message)?,
    };
    if let Some(account) = &account {
        crate::accounts::check(&config, account, &request.agent).map_err(|e| e.message)?;
    }
    let previous_account = match string(&record, "account_id") {
        "" => format!("native-{}", string(&record, "agent")),
        id => id.to_owned(),
    };
    let chosen = account.clone().unwrap_or_else(|| format!("native-{}", request.agent));
    let same_agent = request.agent == string(&record, "agent");
    if same_agent && chosen == previous_account {
        return Err(format!("{name}: the session already uses this account; choose another account or agent"));
    }
    let parts: Vec<&str> = name.splitn(3, '/').collect();
    let tag = request.tag.clone().unwrap_or_else(|| parts.get(2).copied().unwrap_or("session").to_owned());
    if let Some(problem) = zerus_client_core::actions::tag_problem(&tag) {
        return Err(problem.into());
    }
    let mut unmovable = None;
    // Another account of the same agent continues the conversation itself
    // when its copy can be made; otherwise the new session studies it.
    let moving = if same_agent && transfer::supported(&request.agent) {
        let (home, recorded_home) = crate::accounts::launch_profile(&config, &chosen, &request.agent).map_err(|e| e.message)?;
        match transfer::check(&record, &home) {
            Ok(transfer::Admission::Ready(prepared)) => Some((prepared, fork::Account { id: chosen.clone(), recorded_home })),
            Ok(transfer::Admission::Unavailable(reason)) => {
                unmovable = Some(reason);
                None
            }
            Err(reason) => return Err(reason),
        }
    } else {
        None
    };
    #[cfg(target_os = "linux")]
    if !request.keep && !request.dry && request.agent == "codex" && moving.is_some() && handoff.is_none() {
        let mut selected = handoff::Handoff::open(name, string(&record, "run_id"), string(&record, "conversation_id"))?;
        selected.existing(&intent, false)?;
        handoff = Some(selected);
    }
    let (directory, project) = launch_folder(&config, parts.get(1).copied().unwrap_or(""), folder);
    // A fork is named as `hgs fork` names it, and its rules refuse here,
    // before anything changes.
    let launched = format!("{}/{project}/{tag}", request.agent);
    let target = match moving {
        Some(_) => fork::choose_name(name, Some(&tag), &Default::default())?,
        None => launched.clone(),
    };
    let creation = request.keep && launch_identity::writer_enabled(&config);
    if !creation && target == *name && request.keep {
        return Err(format!("{target}: the kept session already uses this name; choose another name"));
    }
    if !creation
        && target != *name
        && (live()?.contains_key(&target) || storage::label_taken(&target))
    {
        return Err(format!(
            "{target}: a live or saved session already uses this name; choose another name"
        ));
    }
    let restored = {
        let _guard = lock(None)?;
        let current = read(name)?;
        original.check(&current)?;
        #[cfg(unix)]
        if creation {
            storage::owner_transfer::refuse_pending(&current)?;
        }
        // Resume can publish a terminal before its supervisor changes the
        // saved binding. Sample both under the same lock used to launch it.
        let snapshot = live()?;
        let live_pane = terminal_live(&snapshot, &current)?;
        let restored = if fork::confirmed_conversation(&current, live_pane) {
            None
        } else if request.keep && moving.is_some() && live_pane
            && !string(&current, "restore_archive_id").is_empty()
            && resume_input::pending(&current)
        {
            Some(fork::RestoredSource::capture(&current, &record)?)
        } else {
            return Err(format!("{name}: wait for a confirmed conversation before switching"));
        };
        if moving.is_some() {
            fork::switch_preflight(&current, &snapshot, live_pane, restored.as_ref())?;
        }
        if !request.keep {
            if !cfg!(target_os = "linux") || request.agent != "codex" || moving.is_none() {
                return Err("Archive original requires a verified continued Codex launch on Linux. Use Switch with Keep.".into());
            }
            archivable(&current, live_pane)?;
        }
        if !creation
            && target != *name
            && (snapshot.contains_key(&target) || storage::label_taken(&target))
        {
            return Err(format!(
                "{target}: a live or saved session already uses this name; choose another name"
            ));
        }
        restored
    };
    if request.dry {
        println!("hgs: would switch {name} to {target}{}{}", if moving.is_some() { " with its conversation" } else { "" },
                 if request.keep { "" } else { " and archive it" });
        return Ok(0);
    }
    if let Some(reason) = unmovable {
        println!("hgs: the conversation cannot move to the other account ({reason}); the new session studies it instead");
    }
    let (stage_tag, stage) = if !request.keep && target == *name {
        let run = string(&record, "run_id");
        #[cfg(target_os = "linux")]
        let run = handoff.as_ref().and_then(handoff::Handoff::retired_run).unwrap_or(run);
        let tag = format!("switch-{}", storage::label_key(run));
        let stage = fork::choose_name(name, Some(&tag), &Default::default())?;
        (tag, stage)
    } else {
        (tag, target.clone())
    };
    let project_placement =
        crate::swarm::SwitchProject::capture(&config, name, &stage, &record, creation);
    {
        let _guard = lock(None)?;
        let current = read(name)?;
        original.check(&current)?;
        if terminal_live(&live()?, &current)? && processes::any_live(&current, None) {
            return Err(format!(
                "{name}: wait for background work to finish before switching"
            ));
        }
    }
    let fail = |error: String| format!("{stage} did not start: {error}");
    if let Some((prepared, account)) = &moving {
        let started = fork::start_in_account(
            name,
            &stage_tag,
            None,
            string(&record, "run_id"),
            string(&record, "conversation_id"),
            fork::Switch {
                account,
                project: &project_placement,
                transfer: prepared,
                restored: restored.as_ref(),
                creation,
                archive_stage: (!request.keep).then_some((stage.as_str(), &original)),
                #[cfg(target_os = "linux")]
                handoff: handoff.as_mut().map(|handoff| (handoff, &intent, target.as_str())),
            },
        ).map_err(fail)?;
        #[cfg(target_os = "linux")]
        if let Some(mut handoff) = handoff {
            return handoff.run();
        }
        #[cfg(target_os = "linux")]
        if let Some(staged) = started.target {
            match staged.observe() {
                startup::Outcome::Ready(_) => {}
                startup::Outcome::Exited(exit) => {
                    return Err(format!("{} exited before Codex was ready ({exit}); original {name} was kept", staged.name));
                }
                startup::Outcome::Unknown => {
                    eprintln!("hgs: {} startup unconfirmed for run {}; check Terminal before trying again. Original {name} was kept.", staged.name, staged.run);
                    return Ok(zerus_client_core::actions::SWITCH_STARTUP_UNKNOWN);
                }
            }
        }
        println!("hgs: switched {name} to {} with its conversation", started.name);
        return Ok(0);
    }
    let label = crate::accounts::label(&config, &previous_account);
    let text = prompt(&record, &label, None);
    let executable = std::env::current_exe().map_err(|e| fail(e.to_string()))?;
    let mut launch = Command::new(executable);
    // --new: a name held meanwhile refuses; it never attaches or resumes.
    launch.args([request.agent.as_str(), directory.as_str(), "--new", "-n", stage_tag.as_str()]);
    if creation {
        launch.arg("--require-session-creation-v1");
    }
    launch.env(crate::swarm::SWITCH_PROJECT_ENV, project_placement.encode());
    if let Some(account) = &request.account {
        launch.args(["--account", account.as_str()]);
    }
    launch.args(["-d", "--", text.as_str()]);
    let output = launch.output().map_err(|e| fail(e.to_string()))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    print!("{stdout}");
    let started = format!("hgs: started {launched}");
    if !output.status.success() || !stdout.lines().any(|line| line == started) {
        let detail = String::from_utf8_lossy(&output.stderr);
        return Err(fail(detail.trim().to_owned()));
    }
    println!("hgs: switched {name} to {launched}");
    Ok(0)
}

fn archivable(record: &Value, live_pane: bool) -> Result<()> {
    if supervisor::owned_pending(record)
        || record.get("clear_context_request").is_some()
        || clear_context::awaiting_start(record)
        || clear_context::cleanup_pending(record)
    {
        return Err("The original has unfinished native work or Clear. Wait before switching with Archive original.".into());
    }
    if live_pane {
        if codex_tasks::unresolved(record) || input_queue::codex_waiting(record)? {
            return Err("The original has queued or unresolved Codex work. Wait before switching with Archive original.".into());
        }
        input::checked_terminal(record, true)?;
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn finish_archive(attempt: &mut handoff::Attempt, path: &Path) -> Result<()> {
    let name = string(&attempt.source, "name").to_owned();
    let original = session_action::Scope::for_record(&attempt.source);
    let proof = attempt.proof.clone().ok_or("Switch has no Ready proof")?;
    let mut staged = attempt.target.clone();
    let archived = attempt.archived_body()?.is_some_and(|body| original.check_base(&body).is_ok());
    let source = {
        let _guard = lock(None)?;
        let current = storage::current_of(&attempt.source)?
            .filter(|record| record["run_id"] == attempt.source["run_id"]);
        current.map(|record| {
            original.check(&record)?;
            terminal_live(&live()?, &record)
        }).transpose()?
    };
    if let Some(live_source) = source {
        let frontier = attempt.frontier.clone().ok_or("Switch has no copy proof")?;
        let check = |current: &Value| {
            let snapshot = live()?;
            let live_pane = terminal_live(&snapshot, current)?;
            fork::switch_preflight(current, &snapshot, live_pane, None)?;
            frontier.verify(current)?;
            proof.recheck(&staged)?;
            archivable(current, live_pane)
        };
        if live_source {
            if attempt.pausing || archived {
                return Err("Original Pause is unresolved. Pause the original by hand, then recover with the original Switch request.".into());
            }
            attempt.pausing = true;
            lifecycle::pause_scoped_checked(std::slice::from_ref(&name), false, Some(&original), |record| {
                check(record)?;
                attempt.save(path)
            })?;
            println!("hgs: paused {name}");
        }
        let reserved = attempt.archive.clone();
        archive::manual_id(&name, &original, check, &reserved, |id| {
            attempt.archive = id.to_owned();
            attempt.save(path)
        })?;
    } else if !archived {
        return Err("The exact original is unavailable and its archive was not verified".into());
    }
    original.check_base(&archive::read_archive(&name, &attempt.archive)?)?;
    if staged.name != attempt.final_name
        && backend::current().session_name(&proof.terminal)?.as_deref() == Some(&attempt.final_name) {
        staged.name.clone_from(&attempt.final_name);
    }
    if staged.name != attempt.final_name {
        let scope = session_action::Scope::for_record(&proof.recheck(&staged)?);
        rename::dispatch_with_terminal(&[staged.name.clone(), attempt.final_name.clone()],
            false, Some(&scope), Some(&proof.terminal))?;
        staged.name.clone_from(&attempt.final_name);
    }
    proof.recheck(&staged)?;
    attempt.complete = true;
    attempt.save(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_names_history_transcript_and_git() {
        let record = json!({"name":"claude/zerus/it's","agent":"claude","model":"claude-opus-5-5",
            "transcript":"/state/claude/projects/x/c1.jsonl"});
        assert_eq!(prompt(&record, "Claude Routim", Some("a1")),
            "You continue the work of the Zerus session claude/zerus/it's, where Claude (account Claude Routim, model claude-opus-5-5) \
             worked before you. First study what it did:\n\
             - its last messages and replies: hgs inspect 'claude/zerus/it'\\''s' --archive a1 | jq '.message_events[] | {type, detail}'\n\
             - its full conversation: /state/claude/projects/x/c1.jsonl\n\
             - the shared folder: git status and git log\n\
             Then summarise briefly what you understand the current state to be, and continue the work.\n");
        let kept = prompt(&json!({"name":"kimi/p/x","agent":"kimi"}), "native-kimi", None);
        assert!(kept.contains("Kimi (account native-kimi) worked"));
        assert!(kept.contains("hgs inspect 'kimi/p/x' | jq"));
        assert!(!kept.contains("full conversation"));
    }

    #[test]
    fn a_request_names_one_target_agent() {
        let args = |values: &[&str]| values.iter().map(|value| value.to_string()).collect::<Vec<_>>();
        let request = parse(&args(&["claude/p/x", "--agent", "kimi", "-n", "next", "--keep"]), false).unwrap();
        assert_eq!((request.agent.as_str(), request.tag.as_deref(), request.keep), ("kimi", Some("next"), true));
        for bad in [&["claude/p/x"][..], &["claude/p/x", "--agent", "dsh"],
                    &["claude/p/x", "--agent", "qwen"], &["claude/p/x", "--agent", "hermes"], &["claude/p/x", "--agent", "kimi", "--agent", "codex"],
                    &["claude/p/x", "--agent", "kimi", "--fresh"], &[]] {
            assert!(parse(&args(bad), false).is_err(), "{bad:?}");
        }
    }
}
