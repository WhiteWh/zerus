//! `hgs switch`: the work of a session continues in a new session with
//! another agent or account. Another account of the same Claude or Codex
//! session continues the very conversation: a copy in that account's profile,
//! forked natively there. Otherwise the ordinary launch starts it in the same
//! folder, and its first message tells it to study what the previous agent
//! did. The previous session is archived first, unless `--keep`.
//! See docs/superpowers/specs/2026-11-28-session-switch-design.md.
use super::*;
use std::process::Command;

mod transfer;

const USAGE: &str =
    "usage: hgs switch <session> --agent claude|codex|kimi [--account ID] [-n TAG] [--keep] [--expected-run-id RUN] [--expected-conversation-id ID]";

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
    if !AGENTS.contains(&request.agent.as_str()) {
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
    if !record_path(name).exists() {
        return Err(format!("{name}: no tracked session with this name"));
    }
    let record = read(name)?;
    if request.expected_run.as_deref().is_some_and(|run| run != string(&record, "run_id")) {
        return Err(format!("{name}: the session changed; refresh before switching"));
    }
    if request.expected_conversation.as_deref().is_some_and(|id| id != string(&record, "conversation_id")) {
        return Err(format!("{name}: the conversation changed; refresh before switching"));
    }
    let original = session_action::Scope::for_record(&record);
    if !AGENTS.contains(&string(&record, "agent")) {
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
    let unmovable = |reason: String| println!("hgs: the conversation cannot move to the other account ({reason}); the new session studies it instead");
    // Another account of the same agent continues the conversation itself
    // when its copy can be made; otherwise the new session studies it.
    let moving = if same_agent && transfer::supported(&request.agent) {
        let (home, recorded_home) = crate::accounts::launch_profile(&config, &chosen, &request.agent).map_err(|e| e.message)?;
        match transfer::check(&record, &home) {
            Ok(transfer::Admission::Ready(prepared)) => Some((prepared, fork::Account { id: chosen.clone(), recorded_home })),
            Ok(transfer::Admission::Unavailable(reason)) => {
                if !request.dry {
                    unmovable(reason.into());
                }
                None
            }
            Err(reason) => return Err(reason),
        }
    } else {
        None
    };
    let (directory, project) = launch_folder(&config, parts.get(1).copied().unwrap_or(""), folder);
    // A fork is named as `hgs fork` names it, and its rules refuse here,
    // before anything changes.
    let launched = format!("{}/{project}/{tag}", request.agent);
    let target = match moving {
        Some(_) => fork::choose_name(name, Some(&tag), &Default::default())?,
        None => launched.clone(),
    };
    if target == *name && request.keep {
        return Err(format!("{target}: the kept session already uses this name; choose another name"));
    }
    if target != *name && (live()?.contains_key(&target) || storage::label_taken(&target)) {
        return Err(format!("{target}: a live or saved session already uses this name; choose another name"));
    }
    if request.dry {
        println!("hgs: would switch {name} to {target}{}{}", if moving.is_some() { " with its conversation" } else { "" },
                 if request.keep { "" } else { " and archive it" });
        return Ok(0);
    }
    // Archived first: the new session names the archive and may take the
    // same name. A busy agent refuses the ordinary pause and keeps running.
    let archive = if request.keep {
        let _guard = lock(None)?;
        original.check(&read(name)?)?;
        None
    } else {
        if terminal_live(&live()?, &record)? {
            lifecycle::pause_scoped(std::slice::from_ref(name), false, Some(&original))?;
            println!("hgs: paused {name}");
        }
        Some(archive::manual_id(name, &original)?)
    };
    // Every failure from here on names the archive to restore.
    let restore = archive
        .as_ref()
        .map(|id| format!("; {name} is archived as {id}: restore it with hgs resume '{name}' --archive {id}"))
        .unwrap_or_default();
    let fail = |error: String| format!("{target} did not start: {error}{restore}");
    if let Some((prepared, account)) = &moving {
        // Copied after the pause, so the copy holds the conversation's last turn.
        match transfer::copy(prepared) {
            Ok(_) => {
                let conversation = string(&record, "conversation_id");
                let started = fork::start_in_account(name, &tag, archive.as_deref(), string(&record, "run_id"), conversation, account).map_err(fail)?;
                println!("hgs: switched {name} to {started} with its conversation");
                return Ok(0);
            }
            Err(reason) => return Err(fail(reason)),
        }
    }
    let label = crate::accounts::label(&config, &previous_account);
    let text = prompt(&record, &label, archive.as_deref());
    let executable = std::env::current_exe().map_err(|e| fail(e.to_string()))?;
    let mut launch = Command::new(executable);
    // --new: a name held meanwhile refuses; it never attaches or resumes.
    launch.args([request.agent.as_str(), directory.as_str(), "--new", "-n", tag.as_str()]);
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
        for bad in [&["claude/p/x"][..], &["claude/p/x", "--agent", "dsh"], &["claude/p/x", "--agent", "kimi", "--agent", "codex"],
                    &["claude/p/x", "--agent", "kimi", "--fresh"], &[]] {
            assert!(parse(&args(bad), false).is_err(), "{bad:?}");
        }
    }
}
