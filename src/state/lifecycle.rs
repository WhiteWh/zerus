use super::*;
use crate::platform::ExitInfo;
use std::time::{Duration, Instant};

mod archive_source;
#[cfg(target_os = "linux")]
pub(super) mod native;

fn required_env(name: &str) -> Result<String> {
    nonempty_env(name).ok_or_else(|| format!("missing {name} in tracked agent launch"))
}

/// Whether a tracked Codex launch passes `--no-daemon`. Older Codex already
/// runs in-process and rejects this newer flag, so the native CLI is asked.
/// A project launcher such as `run_codex.sh` runs only under supervision: it
/// may prompt, unlock secrets or exit before this run is recorded. It receives
/// the flag that reviewed Codex releases require; `--bare` selects the native
/// CLI for an older Codex.
fn codex_daemon_flag(executable: &str) -> Result<bool> {
    if executable != "codex" {
        return Ok(true);
    }
    codex_supports_no_daemon(executable)
}

fn codex_supports_no_daemon(executable: &str) -> Result<bool> {
    Ok(agent_help(executable)?.split_whitespace().any(|word| word == "--no-daemon"))
}

/// Qwen Code's default "virtualized history" draws the whole screen on every frame and turns on mouse tracking.
/// In a Zerus terminal a wheel scroll then moved both views, and a frame that
/// came out a few rows taller than the pane scrolled it each time: the whole
/// terminal shook. Its sessions start with Qwen Code's own scrollback
/// rendering instead, as a default in `QWEN_CODE_SYSTEM_DEFAULTS_PATH`, which
/// the user's own settings still override. A path the user set is kept.
///
/// Qwen Code starts a subagent without asking (its agent
/// tool is allowed by default). The defaults add a bare `Agent` ask rule, which
/// matches every launch whatever its description or type; Qwen Code unions ask
/// rules across settings files, and YOLO still runs without asking.
fn qwen_defaults() -> Result<()> {
    // Qwen also derives its defaults path from the system settings path.
    if nonempty_env("QWEN_CODE_SYSTEM_DEFAULTS_PATH").is_some()
        || nonempty_env("QWEN_CODE_SYSTEM_SETTINGS_PATH").is_some()
    {
        return Ok(());
    }
    // Keep administrator defaults in their original location. A malformed
    // or inaccessible document must never cause a policy override.
    let system = if cfg!(windows) {
        PathBuf::from(r"C:\ProgramData\qwen-code\system-defaults.json")
    } else if cfg!(target_os = "macos") {
        PathBuf::from("/Library/Application Support/QwenCode/system-defaults.json")
    } else {
        PathBuf::from("/etc/qwen-code/system-defaults.json")
    };
    if system.try_exists().unwrap_or(true) {
        return Ok(());
    }
    let mut defaults = json!({});
    qwen_default_settings(&mut defaults);
    let path = absolute_root()?.join("qwen-defaults.json");
    let wanted = format!("{defaults}\n");
    if hook_health::read_bounded(&path, 8192)?.as_deref() != Some(wanted.as_bytes()) {
        atomic(&path, &wanted)?;
    }
    std::env::set_var("QWEN_CODE_SYSTEM_DEFAULTS_PATH", &path);
    Ok(())
}

/// The settings Zerus adds to Qwen Code's defaults, keeping the administrator's.
fn qwen_default_settings(defaults: &mut Value) {
    if !defaults["ui"].is_object() {
        defaults["ui"] = json!({});
    }
    if defaults["ui"].get("useTerminalBuffer").is_none() {
        defaults["ui"]["useTerminalBuffer"] = json!(false);
    }
    if !defaults["permissions"].is_object() {
        defaults["permissions"] = json!({});
    }
    if !defaults["permissions"]["ask"].is_array() {
        defaults["permissions"]["ask"] = json!([]);
    }
    let ask = defaults["permissions"]["ask"].as_array_mut().expect("ask is an array");
    if !ask.iter().any(|rule| rule == "Agent") {
        ask.push(json!("Agent"));
    }
}

#[cfg(test)]
mod qwen_default_tests {
    use super::*;

    #[test]
    fn qwen_defaults_ask_before_every_subagent_and_keep_the_administrators_rules() {
        let mut empty = json!({});
        qwen_default_settings(&mut empty);
        assert_eq!(empty, json!({"ui": {"useTerminalBuffer": false}, "permissions": {"ask": ["Agent"]}}));
        let mut admin = json!({"ui": {"useTerminalBuffer": true}, "permissions": {"ask": ["Bash(rm *)"], "deny": ["WebFetch"]}});
        qwen_default_settings(&mut admin);
        assert_eq!(admin["ui"]["useTerminalBuffer"], true);
        assert_eq!(admin["permissions"]["ask"], json!(["Bash(rm *)", "Agent"]));
        assert_eq!(admin["permissions"]["deny"], json!(["WebFetch"]));
        qwen_default_settings(&mut admin);
        assert_eq!(admin["permissions"]["ask"], json!(["Bash(rm *)", "Agent"]), "added once");
    }
}

pub(super) fn agent_help(executable: &str) -> Result<String> {
    use std::process::Stdio;
    // Probe capabilities without starting a conversation or inheriting a hook identity.
    let mut output = tempfile::tempfile().map_err(|e| e.to_string())?;
    let mut command = crate::platform::agent_command(&[executable.into(), "--help".into()])
        .map_err(|error| format!("{executable}: {error}"))?;
    let mut child = crate::platform::spawn(
        command
            .env_remove("HGS_RUN_ID")
            .env_remove("HGS_SESSION")
            .env_remove("HGS_SESSION_ID")
            .env("KIMI_CODE_NO_AUTO_UPDATE", "1")
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .stdout(output.try_clone().map_err(|e| e.to_string())?),
    )
    .map_err(|e| e.to_string())?;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(status) = child.try_wait().map_err(|e|e.to_string())? {
            if !status.success() { return Err(format!("Cannot check {executable} launch capabilities (--help failed)")); }
            use std::io::{Read, Seek, SeekFrom};
            output.seek(SeekFrom::Start(0)).map_err(|e|e.to_string())?;
            let mut text=String::new();output.take(128*1024).read_to_string(&mut text).map_err(|e|e.to_string())?;
            return Ok(text);
        }
        if Instant::now()>=deadline {
            let _=child.kill();let _=child.wait();return Err(format!("{executable} capability check timed out"));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

pub(super) fn run(args: &[String], creation: Option<launch_identity::Layout>) -> Result<i32> {
    let first_count: usize = args
        .first()
        .ok_or("missing launch argument count")?
        .parse()
        .map_err(|_| "invalid launch argument count")?;
    if first_count >= args.len() {
        return Err("missing agent command".into());
    }
    let mut first = args[1..=first_count].to_vec();
    let mut base = args[1 + first_count..].to_vec();
    if base.first().map(|arg| arg.is_empty()).unwrap_or(true) {
        return Err("missing agent command".into());
    }
    let mut name = required_env("HGS_SESSION")?;
    let agent = required_env("HGS_AGENT")?;
    if !crate::accounts::enabled(&agent, &root()) && nonempty_env("HGS_EXPECTED_ID").is_none() {
        return Err("Enable the provider preview on this computer first.".into());
    }
    let allocation=launch_identity::Allocation::take()?;
    let creation_config = if creation.is_some() {
        let config = crate::config::Config::load().map_err(|error| error.message)?;
        if !launch_identity::writer_enabled(&config) {
            return Err(launch_identity::WRITER_CLOSED.into());
        }
        if first_count != 0
            || allocation.is_none()
            || !AGENTS.contains(&agent.as_str())
            || [
                "HGS_EXPECTED_ID",
                "HGS_FRESH_REPLACES",
                "HGS_ARCHIVE_ID",
                "HGS_RESUME_SESSION_ID",
            ]
            .iter()
            .any(|key| nonempty_env(key).is_some())
            || (nonempty_env("HGS_REQUESTED_ID").is_some()
                && !(agent == "kimi" && nonempty_env("HGS_FORK_PARENT_ID").is_some()))
            || crate::claude_gateway::is_recipe(&base)
        {
            return Err("The new creation recipe no longer matches its launch".into());
        }
        Some(config)
    } else {
        None
    };
    let switch_project = crate::swarm::SwitchProject::take(&name).filter(|_| allocation.is_some());
    optional_home_var(&agent)?;
    let experimental = crate::claude_gateway::is_recipe(&base);
    let gateway = if experimental {
        if agent != "claude"
            || !first.is_empty()
            || [
                "HGS_EXPECTED_ID",
                "HGS_REQUESTED_ID",
                "HGS_FRESH_REPLACES",
                "HGS_ARCHIVE_ID",
                "HGS_RESUME_SESSION_ID",
                "HGS_FORK_PARENT_ID",
            ]
            .iter()
            .any(|key| nonempty_env(key).is_some())
        {
            return Err("OmniRoute can only start a new disposable Claude Code session".into());
        }
        let session = allocation
            .as_ref()
            .ok_or("Missing new OmniRoute session identity")?
            .session();
        let config = crate::config::Config::load().map_err(|e| e.message)?;
        let launch = crate::claude_gateway::Launch::prepare(&config, &base, session)
            .map_err(|e| e.message)?;
        std::env::set_var("CLAUDE_CONFIG_DIR", &launch.home);
        Some(launch)
    } else {
        None
    };
    // A pane may still hold the context of the agent whose command started
    // its terminal server (zerus-01sz8); no agent starts with another's.
    for key in super::backend::AGENT_COMMAND_CONTEXT {
        std::env::remove_var(key);
    }
    let codex_no_daemon = agent == "codex" && codex_daemon_flag(&base[0])?;
    for key in ["CLAUDE_CONFIG_DIR", "CODEX_HOME", "KIMI_CODE_HOME", "QWEN_HOME", "HERMES_HOME"] {
        if nonempty_env(key).is_none() {
            std::env::remove_var(key);
        }
    }
    // Strip only a capability-verified interactive launch prompt. Never save it
    // in the native resume recipe, where a later resume could replay it.
    let native_kimi = ["kimi", "kimi.exe", "kimi.cmd"].contains(&Path::new(&base[0])
        .file_name().and_then(|name| name.to_str()).unwrap_or(""));
    let launch_prompt = if agent == "kimi" && native_kimi && base.len() > 1 {
        // Resolve after the account's login shell and environment assignments.
        // Probe and spawn the same absolute path, including PATH-local installs
        // and Windows npm shims. A project run_kimi.sh owns its own argv contract
        // and must never run twice just to probe help; --bare selects native Kimi.
        let resolved = crate::platform::which(&base[0]).ok_or("Kimi is not found on the launch PATH")?;
        let resolved = std::path::absolute(resolved).map_err(|e|e.to_string())?.to_string_lossy().into_owned();
        let help = agent_help(&resolved)?;
        let prompt = kimi_launch::take_prompt(&mut base, &help)?;
        if !first.is_empty() {
            let other = kimi_launch::take_prompt(&mut first, &help)?;
            if other != prompt { return Err("Kimi launch prompts do not match".into()); }
        }
        if let Some(text) = &prompt {
            input::validate_launch_prompt(text)?;
            base[0] = resolved.clone();
            if !first.is_empty() { first[0] = resolved; }
        }
        prompt.map(|text| kimi_launch::Prompt::new(text,
            nonempty_env("HGS_EXPECTED_ID").or_else(|| nonempty_env("HGS_REQUESTED_ID")).unwrap_or_default()))
    } else { None };
    if nonempty_env("HGS_ACCOUNT_ID").is_some_and(|id| !id.starts_with("native-")) {
        for key in crate::accounts::AUTH_ENV {
            std::env::remove_var(key);
        }
    }
    // U60 (#658 N3): the model server's secret environment comes from the
    // private file the launch left; it is applied after the account's variables
    // so a managed account cannot strip it, and the file is removed here.
    crate::state::model_servers::apply_session_secrets().map_err(|error| error.message)?;
    if agent == "claude" {
        // The tmux server may predate this SSH connection and still belong to
        // another security session. Join immediately before the native launch.
        let _ = crate::macos_session::join();
        if !experimental {
            crate::accounts::prepare_claude_settings().map_err(|e| e.message)?;
        }
    }
    if !experimental {
        crate::accounts::prepare_mcp_servers(&agent).map_err(|e| e.message)?;
    }
    if agent == "qwen" {
        qwen_defaults()?;
    }
    // A PowerShell interpreter is not an agent version witness. Keep the
    // project script's unknown-version behavior, as for Unix launchers; it is
    // never run again here merely to probe its version.
    if let Some(launch) = &gateway {
        hooks::install_gateway_claude_hooks(
            launch.version_command().map_err(|error| error.message)?,
        )?;
    } else {
        let hook_program = crate::project_launcher::script(&base).unwrap_or(&base[0]);
        hooks::install_hooks(&agent, hook_program)?;
    }
    let requested = nonempty_env("HGS_REQUESTED_ID");
    let expected = nonempty_env("HGS_EXPECTED_ID");
    let fresh = nonempty_env("HGS_FRESH").as_deref() == Some("1");
    // `resume --fresh` names the exact stopped run it replaces.
    let replaces = nonempty_env("HGS_FRESH_REPLACES");
    let requested_permission = nonempty_env("HGS_PERMISSION_MODE");
    std::env::remove_var("HGS_PERMISSION_MODE");
    std::env::remove_var("HGS_REQUESTED_ID");
    std::env::remove_var("HGS_FRESH");
    std::env::remove_var("HGS_FRESH_REPLACES");
    if requested.is_some() && expected.is_some() {
        return Err("requested and saved resume identities cannot be combined".into());
    }
    if replaces.is_some() && (!fresh || requested.is_some() || expected.is_some()) {
        return Err("a fresh start cannot resume a conversation".into());
    }
    if requested
        .as_ref()
        .is_some_and(|id| id.chars().any(char::is_whitespace))
    {
        return Err("requested conversation ID cannot contain whitespace".into());
    }
    let archive_id = nonempty_env("HGS_ARCHIVE_ID");
    std::env::remove_var("HGS_ARCHIVE_ID");
    let resume_session_id = nonempty_env("HGS_RESUME_SESSION_ID").filter(|id| session_id::canonical(id));
    std::env::remove_var("HGS_RESUME_SESSION_ID");
    if allocation.is_some() && (resume_session_id.is_some() || expected.is_some() || replaces.is_some()) {
        return Err("A new launch identity cannot replace a saved resume identity".into());
    }
    let team_project = nonempty_env("HGS_TEAM_PROJECT_TOOLS").map(|value| {
        serde_json::from_str::<(String, uuid::Uuid)>(&value)
            .map_err(|_| "Invalid Team Project Tools binding".to_owned())
    }).transpose()?;
    std::env::remove_var("HGS_TEAM_PROJECT_TOOLS");
    let requested_terminal = nonempty_env("HGS_TERMINAL_NAME");
    std::env::remove_var("HGS_TERMINAL_NAME");
    let fork_hint_revision = nonempty_env(agent_hint::FORK_REVISION_ENV);
    std::env::remove_var(agent_hint::FORK_REVISION_ENV);
    let _signals = crate::platform::ShutdownGuard::install().map_err(|e| e.to_string())?;
    // The session host's channel for pauses and input checks (spec D10, D11).
    #[cfg(windows)]
    crate::host::supervisor::open();
    let token = nonempty_env("HGS_RUN_ID").unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let pane = backend::current().own_pane()?;
    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    let permission_override: Option<String>;
    // The launch's binding is written under the state lock; a fork's inherited
    // project waits until after it.
    let (switch_project, fork_project, child_project, session_id, id_layout) = {
        let _guard = lock(None)?;
        let (terminal, creation_terminal) = if let Some(layout) = creation {
            let config = creation_config
                .as_ref()
                .expect("checked creation configuration");
            if !launch_identity::writer_enabled(config) {
                return Err(launch_identity::WRITER_CLOSED.into());
            }
            let observation = backend::current().pane_info(
                backend::Target::Pane(&pane),
                &[
                    backend::PaneField::SessionName,
                    backend::PaneField::SessionId,
                    backend::PaneField::PanePid,
                ],
            )?;
            let fields = observation.fields();
            let [terminal, session, pid] = fields.as_slice() else {
                return Err("The new launch's terminal is unavailable".into());
            };
            // The Unix launcher execs this supervisor as the pane's root.
            // An inherited TMUX_PANE alone cannot designate another terminal.
            if requested_terminal.as_deref() != Some(*terminal)
                || pid.parse::<u32>().ok() != Some(std::process::id())
            {
                return Err("The new launch's terminal identity changed".into());
            }
            layout.check_terminal(
                &name,
                allocation.as_ref().expect("validated allocation"),
                terminal,
            )?;
            if layout == launch_identity::Layout::First
                && launch_identity::Layout::for_terminal_label(
                    &name,
                    labels::terminal_taken(&name)?,
                ) != layout
            {
                return Err("The newly allocated label is no longer available".into());
            }
            (terminal.to_string(), Some(session.to_string()))
        } else {
            let observation = backend::current().pane_info(
                backend::Target::Pane(&pane),
                &[backend::PaneField::SessionName],
            )?;
            (observation.value().to_owned(), None)
        };
        if terminal.is_empty() {
            return Err("launch pane has no session name".into());
        }
        // The terminal the launch asked for keeps the session's label (P3b).
        // Any other name is adopted as the label, as before, but never one
        // that another session claims as its terminal.
        if creation.is_none() {
            name = launch_label(&name, &terminal, requested_terminal.as_deref(), records)?;
        }
        // The session in the ID layout this run resumes is selected under its
        // label, so every read of that label reaches its own record and
        // verifies its ID (P3a).
        if let Some(id) = resume_session_id.as_deref() {
            session_id::select(&name, id);
        }
        let mut replaced = None;
        if creation.is_none() && expected.is_none() && record_path(&name).exists() {
            let previous = read(&name)?;
            supervisor::check_relaunch(&previous)?;
            if replaces.as_deref().is_some_and(|run| run != string(&previous, "run_id")) {
                return Err(format!("{name}: saved binding changed before a fresh start"));
            }
            refuse_unsettled_clear(&previous)?;
            attempts::prepare_replacement(&previous, &terminal, &pane, &token, fresh, requested.as_deref())?;
            replaced = Some(previous);
        } else if replaces.is_some() {
            return Err(format!("{name}: saved binding disappeared before a fresh start"));
        }
        // Only a retry of an unconfirmed attempt continues that attempt's
        // journal and launch label; a launch that replaces a confirmed
        // conversation (`--fresh`) is a new session (#1408 review).
        let retried = replaced.as_ref().filter(|previous| {
            attempts::retryable(previous, None)
                || requested
                    .as_deref()
                    .is_some_and(|id| attempts::retryable(previous, Some(id)))
        });
        let startup_kind = if expected.is_some() || requested.is_some() || !first.is_empty() {
            "resume"
        } else {
            "new"
        };
        if team_project.is_some()
            && (startup_kind != "new" || replaced.is_some() || allocation.is_none()
                || nonempty_env("HGS_LAUNCH_ID").is_none())
        {
            return Err("Team Project Tools requires a fresh tracked launch".into());
        }
        let switch_project = switch_project.filter(|_| replaced.is_none() && expected.is_none() && requested.is_none());
        let infer_project = team_project.is_none() && startup_kind == "new" && replaced.is_none() && switch_project.is_none()
            && nonempty_env("HGS_FORK_PARENT_ID").is_none();
        let mut record = started_record(Started {
            name: &name,
            agent: &agent,
            run: &token,
            pane: &pane,
            cwd: &cwd,
            // An older helper also refuses resume when no native recipe is
            // available, so it cannot reopen this conversation against a
            // different model account after a downgrade.
            base: if experimental { &[] } else { &base },
            hgs: required_env("HGS_EXECUTABLE")?,
            shell: nonempty_env("SHELL").unwrap_or_else(|| "/bin/bash".into()),
            startup_kind,
            launch: nonempty_env("HGS_LAUNCH_ID"),
            account: nonempty_env("HGS_ACCOUNT_ID"),
            home: optional_home_var(&agent)?.and_then(nonempty_env),
            session: allocation.as_ref().map(|allocation| allocation.session()),
        });
        // U60 (#658 N4): the binding names the model server and model it runs
        // on, so a later resume applies the same provider or refuses.
        if let Some(model_server) = model_server_record() {
            record["model_server"] = model_server;
        }
        if experimental {
            record["claude_gateway"] = json!("omniroute");
        }
        // A session on a model server names the server and model it runs on,
        // so a later resume applies the same provider or refuses.
        if let Some(model_server) = model_server_record() {
            record["model_server"] = model_server;
        }
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if agent == "claude" {
            if let Some(directory) = continuations::launch_registry_home() {
                record["claude_registry_home"] = json!(directory);
            }
        }
        // The live tracked agent that launched this new session, proven by the
        // launching hgs (zerus-sa9qn.2). A resume never adopts its launcher.
        if startup_kind == "new" || nonempty_env("HGS_FORK_PARENT_ID").is_some() {
            if let Some(link) = parent_link::from_env() {
                record["parent"] = link;
            }
        }
        // A fork starts in its source session's project (zerus-zjsj).
        let mut fork_source = None;
        if let Some(parent) = nonempty_env("HGS_FORK_PARENT_ID") {
            record["fork_parent_id"] = json!(parent);
            record.as_object_mut().unwrap().remove("launch_id");
            let source = nonempty_env("HGS_FORK_SOURCE_NAME").unwrap_or_default();
            record["fork_source_name"] = json!(source);
            fork_source = Some((source, nonempty_env("HGS_FORK_SOURCE_ARCHIVE"),
                nonempty_env("HGS_FORK_SOURCE_SESSION_ID")));
            // The source rows its Activity shows, up to where the fork began.
            if let Some(lineage) = nonempty_env("HGS_FORK_LINEAGE")
                .and_then(|lineage| serde_json::from_str::<Value>(&lineage).ok())
                .filter(Value::is_array)
            {
                record["fork_lineage"] = lineage;
            }
            if let Some(labels) = nonempty_env("HGS_FORK_LINEAGE_LABELS")
                .and_then(|labels| serde_json::from_str::<Value>(&labels).ok())
                .filter(|labels| labels.as_object().is_some_and(|labels| !labels.is_empty()))
            {
                record["fork_lineage_labels"] = labels;
            }
        }
        std::env::remove_var("HGS_FORK_PARENT_ID");
        std::env::remove_var("HGS_FORK_SOURCE_NAME");
        std::env::remove_var("HGS_FORK_SOURCE_SESSION_ID");
        std::env::remove_var("HGS_FORK_SOURCE_ARCHIVE");
        std::env::remove_var("HGS_FORK_LINEAGE");
        std::env::remove_var("HGS_FORK_LINEAGE_LABELS");
        agent_hint::inherit_fork(&mut record, fork_hint_revision.as_deref());
        let resumed = expected.is_some();
        if let Some(expected) = expected {
            let previous = read(&name)?;
            supervisor::check_relaunch(&previous)?;
            refuse_unsettled_clear(&previous)?;
            if string(&previous, "conversation_id") != expected
                || string(&previous, "agent") != agent
            {
                return Err(format!("{name}: saved binding changed before agent launch"));
            }
            for key in ["base", "created", "launch_dir"] {
                record[key] = previous
                    .get(key)
                    .ok_or_else(|| format!("{name}: missing saved {key}"))?
                    .clone();
            }
            // Optional on old bindings; never make an existing resume depend
            // on fields introduced by the rules feature.
            for key in ["iron_rules", "iron_rules_revision"] {
                if let Some(value) = previous.get(key) { record[key] = value.clone(); }
            }
            // U60 (#658 N4): a resumed session keeps its model server.
            if let Some(model_server) = previous.get("model_server") {
                record["model_server"] = model_server.clone();
            }
            let restore_id = archive_id
                .clone()
                .or_else(|| nonempty_value(&previous, "restore_archive_id"));
            if let Some(id) = restore_id {
                let archived = archive::read_archive(&name, &id)?;
                if string(&archived, "conversation_id") != expected {
                    return Err("archive resume ID does not match binding".into());
                }
                record["restore_archive_id"] = json!(id);
            }
            record["expected_id"] = json!(expected);
            record["conversation_id"] = json!(expected);
            record["transcript"] = previous["transcript"].clone();
            if let Some(binding) = previous.get("model_server") {
                if ["root", "server", "model"].iter().any(|key| binding[*key] != record["model_server"][*key]) {
                    return Err("The resumed model server no longer matches the original session".into());
                }
            }
            carry_resumed(&previous, &mut record);
            if record["pending_settings"].is_object() {
                record["pending_settings"]["run_id"] = json!(token);
            }
            effort::restore_pending(&mut record)?;
            if string(&record, "agent") == "agy" {
                record.as_object_mut().unwrap().remove("pending_settings");
            }
            if let Some(anchor) = previous.get("journal_name") {
                record["journal_name"] = anchor.clone();
            }
            agent_hint::carry_resume(&previous, &mut record);
        } else if let Some(requested) = requested {
            // The ID is an explicit request, not proof that the provider has
            // opened it. Only a matching SessionStart confirms the binding.
            record["expected_id"] = json!(requested);
            record["requested_id"] = json!(requested);
        } else if let Some(previous) = replaced.as_ref().filter(|_| replaces.is_some()) {
            clear_context::carry_fresh_start(previous, &mut record);
        }
        // A per-launch choice is symbolic and durable: resume revalidates this
        // mode instead of trusting stale concrete flags. Account defaults stay
        // dynamic because they never create this field.
        if let Some(mode) = requested_permission.as_deref() {
            let normalized = crate::accounts::normalize_permission_mode(mode).map_err(|e| e.message)?;
            crate::accounts::validate_permission_mode(&agent, &normalized).map_err(|e| e.message)?;
            record["permission_override"] = json!(normalized);
        }
        permission_override = record["permission_override"]
            .as_str()
            .filter(|mode| !mode.is_empty())
            .map(str::to_owned);
        // A resume and a fresh start carried their journal and launch label.
        if !resumed && replaces.is_none() {
            journal_identity(&mut record, &name, retried);
        }
        record["terminal_name"] = json!(terminal);
        if allocation.as_ref().is_some_and(|allocation| allocation.session()!=string(&record,"session_id")
            || allocation.run()!=string(&record,"run_id")) {
            return Err("The new launch no longer matches its original identity".into());
        }
        if let Some(session) = creation_terminal {
            backend::current().set_creation_run_marker(&session, &token)?;
        } else {
            backend::current().set_run_marker(&terminal, &token)?;
        }
        if let Some(owner)=super::worktree_lifecycle::for_folder(std::path::Path::new(string(&record,"launch_dir"))) {
            record["worktree_owner"]=owner;
        }
        let by_id = creation == Some(launch_identity::Layout::Id);
        if infer_project && !by_id {
            placement::prepare(&mut record, &cwd);
        }
        if let Some(layout) = creation {
            layout.publish(
                &_guard,
                allocation.as_ref().expect("validated allocation"),
                &mut record,
            )?;
            if by_id {
                session_id::select(&name, string(&record, "session_id"));
            }
        } else {
            write(&mut record)?;
        }
        if let Some((project, executor)) = &team_project {
            let config = crate::config::Config::load().map_err(|error| error.message)?;
            crate::project_tool::check_team_peer(&config, project, *executor)
                .map_err(|error| error.message)?;
            crate::swarm::place_team_project_tools(&config, &name, string(&record, "session_id"), project)
                .map_err(|error| error.to_string())?;
        }
        // A launch that replaces a session in the ID layout without keeping
        // its ID (a retry, or a new session over a stopped one) is written at
        // the label's path. The replaced record goes once the new one is
        // durable, so it never stays behind as a twin; a failure leaves both,
        // never neither (P3a). A fresh start keeps the ID and stays in place.
        if let Some(previous) = replaced.as_ref().filter(|previous| {
            storage::in_id_layout(previous) && previous["session_id"] != record["session_id"]
        }) {
            if let Err(error) = storage::remove_record(previous) {
                eprintln!("hgs: {name}: the replaced session stays in the ID layout: {error}");
            }
        }
        // A child its proven parent launched is placed after the state lock
        // is released, like a fork (zerus-d5twt).
        let child_project = (infer_project
            && (by_id || crate::swarm::placing_parent(&record["parent"])))
        .then(|| (record["parent"].clone(), record["conversation_id"].clone()));
        // Keep this exact newly-created binding pinned during optional initial
        // placement. A removal/replacement must not inherit the old folder's
        // inference. The swarm lock is nonblocking and Git shares one 3s cap.
        if infer_project && child_project.is_none() {
            if let Ok(config) = crate::config::Config::load() {
                crate::swarm::infer_new_session(&config, &name, &cwd);
            }
        }
        let fork_project = fork_source
            .filter(|(source, _, _)| switch_project.is_none() && !source.is_empty())
            .map(|(source, archive, id)| (source, archive, id, record["conversation_id"].clone()));
        (
            switch_project.map(|project| (project, record["conversation_id"].clone())),
            fork_project,
            child_project,
            string(&record, "session_id").to_owned(),
            storage::in_id_layout(&record),
        )
    };
    let by_id = creation == Some(launch_identity::Layout::Id);
    if let Some((project, conversation)) = switch_project {
        if let Ok(config) = crate::config::Config::load() {
            if by_id {
                crate::swarm::place_created_id(
                    &config,
                    &name,
                    &session_id,
                    &token,
                    &conversation,
                    crate::swarm::CreatedFrom::Switch(&project),
                );
            } else {
                project.place(&config, &name, &token, &conversation);
            }
        }
    }
    // A child starts in its parent's project, waiting for a busy catalog
    // outside the state lock while this run still holds its binding.
    if let Some((parent, conversation)) = child_project {
        if let Ok(config) = crate::config::Config::load() {
            if by_id {
                crate::swarm::place_created_id(
                    &config,
                    &name,
                    &session_id,
                    &token,
                    &conversation,
                    crate::swarm::CreatedFrom::Directory(&cwd, &parent),
                );
            } else {
                crate::swarm::place_child_session(
                    &config,
                    &name,
                    &cwd,
                    &token,
                    &conversation,
                    &parent,
                );
            }
        }
    }
    // A fork's inherited project waits for a busy catalog outside the state
    // lock, writing only while this run still holds its binding (zerus-wx3k).
    if let Some((source, archive, id, conversation)) = fork_project {
        if let Ok(config) = crate::config::Config::load() {
            if by_id {
                crate::swarm::place_created_id(
                    &config,
                    &name,
                    &session_id,
                    &token,
                    &conversation,
                    crate::swarm::CreatedFrom::Fork {
                        name: &source,
                        archive: archive.as_deref(),
                        id: id.as_deref(),
                    },
                );
            } else {
                crate::swarm::inherit_fork_project(
                    &config,
                    &name,
                    &source,
                    archive.as_deref(),
                    id.as_deref(),
                    &token,
                    &conversation,
                );
            }
        }
    }
    std::env::set_var("HGS_RUN_ID", &token);
    std::env::set_var("HGS_SESSION", &name);
    std::env::set_var("HGS_SESSION_ID", &session_id);
    std::env::set_var("HGS_STATE_DIR", absolute_root()?);
    std::env::remove_var("HGS_EXPECTED_ID");
    let config = crate::config::Config::load().map_err(|e| e.message)?;
    if !experimental {
        let permission_mode = match permission_override.as_deref() {
            Some(mode) => mode.to_owned(),
            None => crate::accounts::permission_mode(&config,
                &nonempty_env("HGS_ACCOUNT_ID").unwrap_or_default(), &agent).map_err(|e|e.message)?,
        };
        // Explicit native flags in the agent's own argv always win. Do not resolve
        // an account default (or a possibly unavailable saved native mode) at all
        // when every argv already decides its own permissions.
        let needs_account_mode = [&base, &first]
            .iter()
            .any(|argv| !argv.is_empty() && !crate::accounts::explicit_permissions(&agent, argv));
        let permission_values = if needs_account_mode {
            crate::accounts::permission_args(&agent, &permission_mode).map_err(|e|e.message)?
        } else {
            Vec::new()
        };
        for argv in [&mut base, &mut first] {
            crate::accounts::apply_permission_values(&agent, &permission_values, argv);
        }
    }
    // A fresh Hermes start names its session for its hooks.
    if agent == hermes::AGENT {
        hermes::name_session(&mut base, &session_id, &token);
    }
    // Claude Code reports its context window only to a status line command.
    // The saved base stays as launched; resume adds the settings again.
    if agent == "claude" && !experimental {
        if let Some(settings) = claude_statusline::launch_settings(&base[0], &cwd, &[&base, &first]) {
            for argv in [&mut base, &mut first] {
                claude_statusline::add_settings(argv, &settings);
            }
        }
    }
    if agent == "agy" && !experimental {
        if let Some(settings) = agy_statusline::launch_settings(&token, &[&base, &first]) {
            for argv in [&mut base, &mut first] {
                agy_statusline::add_settings(argv, &settings);
            }
        }
    }
    if agent == "codex" {
        for argv in [&mut base, &mut first] {
            let delimiter = argv
                .iter()
                .position(|arg| arg == "--")
                .unwrap_or(argv.len());
            if codex_no_daemon && !argv.is_empty() && !argv[..delimiter].iter().any(|arg| arg == "--no-daemon") {
                // Anything after -- is prompt text, never a CLI option.
                argv.insert(delimiter, "--no-daemon".into());
            }
        }
        eprintln!("hgs: tracking needs trusted hooks (review /hooks if prompted)");
    }
    // The native adapter reads this file during launch. Keep the original
    // saved recipe and give a later run its own project-tool binding.
    let _project_tools = match crate::project_tool::prepare_native(
        &config, &agent, &name, &session_id, &token, id_layout, &mut base, &mut first,
    ) {
        Ok(launch) => launch,
        Err(error) if team_project.is_some() => return Err(error.message),
        Err(error) => {
            eprintln!("hgs: project tools unavailable: {}", error.message);
            None
        }
    };
    let native_binding = _project_tools.as_ref().and_then(|launch| launch.managed_binding.as_ref());
    if let Some((project, executor)) = &team_project {
        if !native_binding.is_some_and(|binding| {
            binding["project_id"] == *project && binding["executor"] == json!(executor)
        }) {
            return Err("The Team launch could not prepare its Zerus Project Tools adapter".into());
        }
    }
    if let Some(binding) = native_binding {
        let _guard = lock(None)?;
        let mut record = read_own_run(&name, &token)?.ok_or("session changed while preparing project tools")?;
        record["project_tools_native"] = binding.clone();
        write(&mut record)?;
    }
    let theme = claude_theme::Ticket::new(&agent, &session_id, &token);
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if supervisor::ORIGINAL_OWNER && !experimental {
        return run_agent(supervisor::spawn_owned, first, base, name, token, theme, launch_prompt);
    }
    run_agent(
        |argv, name, run_id| spawn_agent(argv, name, run_id, gateway.as_ref()),
        first,
        base,
        name,
        token,
        theme,
        launch_prompt,
    )
}

// Static dispatch preserves the legacy spawn/wait operations when the gate is off.
fn run_agent<C: supervisor::ChildStatus>(
    spawn: impl Fn(&[String], &str, &str) -> Result<supervisor::Spawned<C>>,
    first: Vec<String>, base: Vec<String>, name: String, token: String,
    mut theme: Option<claude_theme::Ticket>, mut launch_prompt: Option<kimi_launch::Prompt>,
) -> Result<i32> {
    if !first.is_empty() {
        let started = Instant::now();
        let mut spawned = spawn(&first, &name, &token)?;
        let child_id = spawned.child.id();
        let status = if let Some(ticket) = theme.as_mut() {
            claude_theme::wait(&mut spawned, ticket)?
        } else {
            kimi_launch::wait(&mut spawned.child, &name, &token, launch_prompt.as_mut())?
        };
        let confirmed = {
            let _guard = lock(None)?;
            let current =
                read_own_run(&name, &token)?.ok_or("session changed while launching agent")?;
            !string(&current, "conversation_id").is_empty() || current.get("pausing").is_some()
                || terminating::pending(&current) || supervisor::owned_pending(&current)
        };
        let fallback = nonempty_env("HGS_FALLBACK_SECS")
            .unwrap_or_else(|| "5".into())
            .parse::<f64>()
            .map_err(|_| "invalid HGS_FALLBACK_SECS")?;
        if status.success()
            || supervisor::shutdown_requested()
            || ExitInfo::of(status).signal.is_some()
            || confirmed
            || started.elapsed().as_secs_f64() >= fallback
        {
            supervisor::finish(&name, &token, child_id, status)?;
            return Ok(ExitInfo::of(status).exit_code());
        }
        eprintln!("hgs: nothing to resume — starting fresh");
        let fallback_admitted = {
            let _guard = lock(None)?;
            let mut current =
                read_own_run(&name, &token)?.ok_or("session changed while launching agent")?;
            if supervisor::owned_pending(&current) {
                false
            } else {
                terminating::check_mutation(&current)?;
                current["pid"] = json!(std::process::id());
                current["process_start"] = json!(process_start(std::process::id()));
                current["activity"] = json!("unknown");
                current["conversation_id"] = Value::Null;
                current["transcript"] = Value::Null;
                current.as_object_mut().unwrap().remove("cleared_conversations");
                current["startup_kind"] = json!("new");
                write(&mut current)?;
                true
            }
        };
        if !fallback_admitted {
            supervisor::finish(&name, &token, child_id, status)?;
            return Ok(ExitInfo::of(status).exit_code());
        }
    }
    let mut spawned = spawn(&base, &name, &token)?;
    let child_id = spawned.child.id();
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let policy_activity = parent_link::policy_activity::start(&token, child_id);
    // The same in-memory ticket survives a definite early resume failure. Once
    // a submission is attempted, even a refusal can never authorize a replay.
    let status = if let Some(ticket) = theme.as_mut() {
            claude_theme::wait(&mut spawned, ticket)?
        } else {
            kimi_launch::wait(&mut spawned.child, &name, &token, launch_prompt.as_mut())?
        };
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    drop(policy_activity);
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if spawned.record.get("codex_update_restart").is_some() {
        return codex_update::after_exit(spawned.record, status, &base);
    }
    supervisor::finish(&name, &token, child_id, status)?;
    Ok(ExitInfo::of(status).exit_code())
}

fn nonempty_value(record: &Value, key: &str) -> Option<String> {
    record[key]
        .as_str()
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

fn spawn_agent(
    argv: &[String],
    name: &str,
    run_id: &str,
    gateway: Option<&crate::claude_gateway::Launch>,
) -> Result<supervisor::Spawned> {
    match supervisor::spawn(argv, name, run_id, gateway) {
        Ok(child) => Ok(child),
        Err(error) => {
            let _guard = lock(None)?;
            if let Some(mut record) = read_run(name, run_id)? {
                terminating::check_mutation(&record)?;
                record["error"] = json!(error);
                write(&mut record)?;
                archive::failed_restore(&mut record)?;
            }
            Err(error)
        }
    }
}

pub(super) fn safe_to_pause(record: &Value) -> bool {
    pausable(record, || resume_input::idle(record))
}

/// `safe_to_pause` with the verification of a pending resume supplied by the
/// caller; it is asked only when no confirmed idle conversation qualifies.
pub(super) fn pausable(record: &Value, resumed_idle: impl FnOnce() -> bool) -> bool {
    !telemetry::work_remains(record)
        && ((string(record, "activity") == "idle" && string(record, "expected_id").is_empty())
            || unconfirmed_fresh(record)
            // Codex defers SessionStart after resume until the next turn; a
            // verified resume waits at its restored conversation's empty composer.
            || resumed_idle()
            // A turn that ended in a terminal provider failure returns the
            // agent to its idle prompt and is pauseable like an idle turn.
            || telemetry::failed_turn_settled(record))
}

struct PauseTarget {
    record: Value,
    #[cfg(target_os = "linux")]
    witness: Option<super::native_launch::Witness>,
}

fn pause_check(name: &str, snapshot: &Snapshot, _explicit: bool) -> Result<PauseTarget> {
    let record = read(name)?;
    terminating::check_mutation(&record)?;
    if !matches(&record, panes_of(snapshot, &record)) {
        return Err(format!(
            "{name}: live pane does not match its saved binding"
        ));
    }
    if pause_active(&record) {
        return Err(format!("{name}: another pause is already in progress"));
    }
    if !safe_to_pause(&record) {
        return Err(format!(
            "{name}: agent is busy or unconfirmed; wait for its answer before pausing"
        ));
    }
    let legacy_alive = process_alive(&record);
    #[cfg(target_os = "linux")]
    let witness = if !legacy_alive && _explicit {
        native::observe(&record, native::Operation::Pause)
    } else {
        None
    };
    #[cfg(target_os = "linux")]
    let alive = legacy_alive || witness.is_some();
    #[cfg(not(target_os = "linux"))]
    let alive = legacy_alive;
    if !alive {
        return Err(format!("{name}: tracked process is no longer present"));
    }
    #[cfg(target_os = "linux")]
    let owner_birth = witness
        .as_ref()
        .map(|witness| native::birth(witness.originals().0))
        .transpose()?;
    #[cfg(not(target_os = "linux"))]
    let owner_birth: Option<String> = None;
    if processes::any_live(&record, owner_birth.as_deref()) {
        return Err(format!(
            "{name}: wait for background work to finish before pausing"
        ));
    }
    pause_recipe(&record)?;
    Ok(PauseTarget {
        record,
        #[cfg(target_os = "linux")]
        witness,
    })
}

fn pause_recipe(record: &Value) -> Result<()> {
    let argv = recipes::argv(record)?;
    if unconfirmed_fresh(record) && !telemetry::work_remains(record) {
        // No native history exists to verify. Keep the supported fresh recipe;
        // Pause's original pane/process/birth checks still precede every stop.
        recipes::fresh_argv(string(record, "agent"), &argv)?;
    } else {
        recipes::verify_history(record, false)?;
        recipes::resume_argv(
            string(record, "agent"),
            &argv,
            string(record, "conversation_id"),
        )?;
    }
    Ok(())
}

/// Only the supervised, ordinary new launch before any native event/input.
/// An absent binding is distinct from malformed or pending evidence. This is
/// eligibility only; Pause still verifies the original terminal and PID birth.
pub(super) fn unconfirmed_fresh(record: &Value) -> bool {
    input::first_message_candidate(record)
        && record["startup_kind"] == "new"
        // The initial launcher record names the supervisor until spawn has
        // published the actual agent. Never stop that transient custodian.
        && record["pid"].as_u64().is_some_and(|pid| pid > 0 && pid <= u32::MAX as u64
            && record["supervisor"]["pid"].as_u64().is_some_and(|parent| parent > 0 && parent <= u32::MAX as u64 && parent != pid))
        && record["process_start"].as_str().is_some_and(|s| !s.is_empty())
        // A launch prompt is work even before its hook arrives. The supported
        // fresh recipe strips prompts, so equality proves none was supplied.
        && recipes::argv(record).is_ok_and(|argv| {
            recipes::fresh_argv(string(record, "agent"), &argv).is_ok_and(|fresh| fresh == argv)
        })
        && [
            "conversation_id",
            "expected_id",
            "requested_id",
            "fork_parent_id",
            "error",
        ]
        .iter()
        .all(|key| {
            record
                .get(key)
                .is_none_or(|v| v.is_null() || v.as_str() == Some(""))
        })
        && [
            "last_event_at",
            "input_pending_at",
            "settings_unconfirmed_at",
        ]
        .iter()
        .all(|key| {
            record
                .get(key)
                .is_none_or(|v| v.is_null() || v.as_f64() == Some(0.0))
        })
        && ["activity", "phase"].iter().all(|key| {
            record.get(key).is_none_or(|v| {
                v.as_str()
                    .is_some_and(|v| ["", "unknown", "idle"].contains(&v))
            })
        })
}

fn pause_one(target: &mut PauseTarget, scope: Option<&session_action::Scope>) -> Result<()> {
    #[cfg(target_os = "linux")]
    let witness = target.witness.take();
    #[cfg(not(target_os = "linux"))]
    let witness = ();
    pause_record(&target.record, scope, false, witness)
}

/// WhiteWh fork: pause one session without its report, for a caller that
/// prints its own receipt.
pub(super) fn pause_one_quiet(record: &Value, scope: Option<&session_action::Scope>, quiet: bool) -> Result<()> {
    #[cfg(target_os = "linux")]
    let witness = None;
    #[cfg(not(target_os = "linux"))]
    let witness = ();
    pause_record(record, scope, quiet, witness)
}

#[cfg(target_os = "linux")]
type PauseWitness = Option<super::native_launch::Witness>;
#[cfg(not(target_os = "linux"))]
type PauseWitness = ();

fn pause_record(
    record: &Value,
    scope: Option<&session_action::Scope>,
    quiet: bool,
    witness: PauseWitness,
) -> Result<()> {
    #[cfg(target_os = "linux")]
    let original = witness.map(native::Original::pin).transpose()?;
    #[cfg(not(target_os = "linux"))]
    let () = witness;
    let name = string(record, "name");
    {
        let _guard = lock(None)?;
        let current = read(name)?;
        terminating::check_mutation(&current)?;
        if let Some(scope)=scope {scope.check(&current)?;}
        #[cfg(target_os = "linux")]
        let alive = if let Some(original) = &original {
            original.recheck(&current, native::Operation::Pause, Some(&record["pausing"]))?;
            true
        } else {
            process_alive(&current)
        };
        #[cfg(not(target_os = "linux"))]
        let alive = process_alive(&current);
        if current["run_id"] != record["run_id"]
            || !safe_to_pause(&current)
            || !matches(&current, panes_of(&live()?, record))
            || !alive
        {
            return Err("session changed while pausing".into());
        }
        #[cfg(target_os = "linux")]
        let owner_birth = original
            .as_ref()
            .map(native::Original::child_birth)
            .transpose()?;
        #[cfg(not(target_os = "linux"))]
        let owner_birth: Option<String> = None;
        if processes::any_live(&current, owner_birth.as_deref()) {
            return Err("wait for background work to finish before pausing".into());
        }
        let pid = current["pid"]
            .as_u64()
            .and_then(|pid| i32::try_from(pid).ok())
            .filter(|pid| *pid > 0)
            .ok_or("invalid tracked process ID")?;
        // Only signal the exact PID whose start identity was just checked.
        // Never target a process group, terminal input or the tmux server. On
        // Windows the pane's supervisor raises Ctrl+Break for the group it
        // shares with this agent, as spec D11 decides.
        if let Some(scope)=scope {scope.changing();}
        #[cfg(target_os = "linux")]
        if let Some(original) = &original {
            original.check_terminal(crate::platform::ProcessState::Running)?;
            original.request_exit()?;
        } else {
            backend::current().request_exit(string(&current, "pane"), pid as u32)?;
        }
        #[cfg(not(target_os = "linux"))]
        backend::current().request_exit(string(&current, "pane"), pid as u32)?;
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    let remaining = loop {
        let snapshot = live()?;
        // The terminal the pause checked, never another under the label.
        let panes = panes_of(&snapshot, record);
        let terminal_ended = panes.is_none()
            || panes
                .map(|panes| {
                    panes.len() == 1 && panes[0].0 == string(record, "pane") && panes[0].1 == "1"
                })
                .unwrap_or(false);
        #[cfg(target_os = "linux")]
        let exited = original.as_ref().map_or(Ok(true), native::Original::child_exited)?;
        #[cfg(not(target_os = "linux"))]
        let exited = true;
        if terminal_ended && exited {
            break panes.is_some();
        }
        if !terminal_ended && !matches(record, panes) {
            return Err("session changed while pausing".into());
        }
        if Instant::now() >= deadline {
            return Err("agent did not exit after SIGTERM (no forced kill was sent)".into());
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    pause_recipe(&read(name)?)?;
    {
        let _guard = lock(None)?;
        let mut current = read(name)?;
        if let Some(scope)=scope {scope.check(&current)?;}
        if current["run_id"] != record["run_id"] {
            return Err("session changed while pausing".into());
        }
        mark_paused(&mut current);
        write(&mut current)?;
    }
    if remaining {
        let _guard=lock(None)?;
        if let Some(scope)=scope {scope.check(&read(name)?)?;}
        // Revalidate the dead pane before deleting it: tmux may reuse IDs after
        // a server restart while a delayed pause command is still finishing.
        let snapshot = live()?;
        if panes_of(&snapshot, record)
            .map(|panes| {
                panes.len() == 1
                    && panes[0].0 == string(record, "pane")
                    && panes[0].1 == "1"
                    && panes[0].2 == string(record, "run_id")
            })
            .unwrap_or(false)
        {
            let kill_legacy_pane = || backend::current().kill_pane(string(record, "pane"));
            #[cfg(target_os = "linux")]
            match &original {
                Some(original) => original.close_dead_pane(record),
                None => kill_legacy_pane(),
            }?;
            #[cfg(not(target_os = "linux"))]
            kill_legacy_pane()?;
        }
    }
    if let Some(scope)=scope {scope.result(name,string(record,"run_id"),string(record,"conversation_id"),None);} else if !quiet {println!("hgs: paused {name}");}
    Ok(())
}

pub(super) fn pause(names: &[String], dry: bool) -> Result<i32> { pause_scoped(names,dry,None) }

pub(super) fn pause_scoped(names: &[String], dry: bool, scope: Option<&session_action::Scope>) -> Result<i32> {
    pause_scoped_checked(names, dry, scope, |_| Ok(()))
}

pub(super) fn pause_scoped_checked(
    names: &[String], dry: bool, scope: Option<&session_action::Scope>,
    admit: impl Fn(&Value) -> Result<()>,
) -> Result<i32> {
    let snapshot = live()?;
    // Verified Pause requires the initiating run and conversation. An ID-only
    // command could select a newer run after a same-session relaunch.
    let explicit = scope.is_some() && names.len() == 1 && names != ["--all"];
    // `--all` is every session whose own terminal is live (P3b): a terminal
    // with no record is not a session to pause.
    let names: Vec<String> = if names == ["--all"] {
        // In label order, as the terminal names were.
        let mut names: Vec<String> = records()?
            .iter()
            .filter(|record| !retired_agy::identity(record))
            .filter(|record| terminal_live(&snapshot, record).unwrap_or(true))
            .map(|record| string(record, "name").to_owned())
            .collect();
        names.sort();
        distinct_labels(names)?
    } else {
        names.to_vec()
    };
    let mut saved: Vec<PauseTarget> = names
        .iter()
        .map(|name| pause_check(name, &snapshot, explicit))
        .collect::<Result<_>>()?;
    if dry {
        for target in &saved {
            let record = &target.record;
            println!(
                "hgs: would pause {} ({})",
                string(record, "name"),
                string(record, "conversation_id")
            );
        }
        return Ok(0);
    }
    let owner = json!({"pid": std::process::id(), "start": process_start(std::process::id())});
    {
        let _guard = lock(None)?;
        for target in &saved {
            let record = &target.record;
            let current = read(string(record, "name"))?;
            terminating::check_mutation(&current)?;
            if let Some(scope)=scope {scope.check(&current)?;}
            if current["run_id"] != record["run_id"] || current["updated"] != record["updated"] {
                return Err(format!(
                    "{}: activity changed while checking; retry pause",
                    string(record, "name")
                ));
            }
            #[cfg(target_os = "linux")]
            if let Some(witness) = &target.witness {
                if native::observe(&current, native::Operation::Pause).as_ref() != Some(witness) {
                    return Err("Session changed while checking; retry pause".into());
                }
            }
            admit(&current)?;
        }
        for target in &mut saved {
            let record = &mut target.record;
            if let Some(scope)=scope {scope.changing();}
            record["pausing"] = owner.clone();
            write(record)?;
        }
    }
    let mut failures = Vec::new();
    for target in &mut saved {
        let result = pause_one(target, scope);
        let record = &target.record;
        let name = string(record, "name");
        if let Err(error) = result {
            failures.push(format!("{name}: {error}"));
        }
        let cleanup: Result<()> = (|| {
            let _guard = lock(None)?;
            if record_path(name).exists() {
                let mut current = read(name)?;
                if current["run_id"] == record["run_id"] {
                    if let Some(scope)=scope {scope.check(&current)?;}
                    current.as_object_mut().unwrap().remove("pausing");
                    write(&mut current)?;
                }
            }
            Ok(())
        })();
        if let Err(error) = cleanup {
            failures.push(format!("{name}: {error}"));
        }
    }
    if !failures.is_empty() {
        return Err(failures.join("; "));
    }
    Ok(0)
}

/// The launch of a stopped session again: a real one, never a dry inspection.
pub(super) fn resume_spec(
    record: &Value,
    run_id: &str,
    archive_id: Option<&str>,
) -> Result<(backend::LaunchSpec, Vec<String>)> {
    resume_spec_for(record, run_id, archive_id, false)
}

/// `resume_spec`; `dry` marks an inspection that queries no launch helper.
pub(super) fn resume_spec_for(
    record: &Value,
    run_id: &str,
    archive_id: Option<&str>,
    dry: bool,
) -> Result<(backend::LaunchSpec, Vec<String>)> {
    let argv = recipes::resume_argv(
        string(record, "agent"),
        &recipes::argv(record)?,
        string(record, "conversation_id"),
    )?;
    session_spec(
        record,
        effort::resume_argv(record, argv),
        run_id,
        archive_id,
        None,
        dry,
    )
}

/// The labels `--all` acts on, one session each (zerus-ucck P3c). A label
/// that several of those sessions share refuses: `--all` acts on sessions,
/// and a label cannot name one of them; pause or resume each with
/// `--session-id`. `names` is sorted.
fn distinct_labels(names: Vec<String>) -> Result<Vec<String>> {
    if let Some(pair) = names.windows(2).find(|pair| pair[0] == pair[1]) {
        return Err(format!(
            "{}: several sessions share this label; act on each with --session-id",
            pair[0]
        ));
    }
    Ok(names)
}

/// The terminal a launch of `record` takes (zerus-ucck P3b): its label when
/// no terminal session has that name, else the label with `~` and the first
/// 8 characters of its session ID, else with the whole ID. It only mints a
/// free name: an occupied one is never attached to or reused, and when a
/// terminal takes the name before the launch, the launch fails.
pub(super) fn pick_terminal(record: &Value, snapshot: &Snapshot) -> Result<String> {
    let label = string(record, "name");
    let id = string(record, "session_id");
    let mut names = vec![label.to_owned()];
    if session_id::canonical(id) {
        names.push(format!("{label}~{}", &id[..8]));
        names.push(format!("{label}~{id}"));
    }
    names
        .into_iter()
        .find(|name| !snapshot.contains_key(name))
        .ok_or_else(|| format!("{label}: every terminal name this session may take is in use; close one and retry"))
}

/// The label a supervisor keeps (P3b, D4): `name`, from `HGS_SESSION`, when
/// its pane's session is the terminal its launch asked for, or already the
/// label. Any other terminal name is adopted as the label, as before, but
/// never one that another session's record claims as its terminal. The
/// records are read only then.
fn launch_label(
    name: &str,
    terminal: &str,
    requested: Option<&str>,
    records: impl FnOnce() -> Result<Vec<Value>>,
) -> Result<String> {
    if requested == Some(terminal) || name == terminal {
        return Ok(name.to_owned());
    }
    if records()?.iter().any(|record| {
        string(record, "terminal_name") == terminal && string(record, "name") != terminal
    }) {
        return Err(format!(
            "{terminal}: another session's terminal; this launch will not take it"
        ));
    }
    Ok(terminal.to_owned())
}


/// Whether `record` is already live: its own terminal runs it, or a launch
/// of hgs holds that terminal (its own resume, still starting, included). A
/// terminal under that name that hgs never started does not count (P3b): the
/// session then resumes under another terminal name.
/// Whether `record` is already live (#1445 review): its own terminal runs it,
/// or a launch of its label holds its terminal or any name a launch of it
/// could mint, such as its own resume still starting. A terminal another
/// session's launch started, or that hgs never started, does not count. An
/// environment that cannot be read refuses, and nothing is launched.
pub(super) fn already_live(record: &Value, snapshot: &Snapshot) -> Result<bool> {
    if terminal_live(snapshot, record)? {
        return Ok(true);
    }
    let label = string(record, "name");
    let mut names = vec![label.to_owned()];
    let id = string(record, "session_id");
    if session_id::canonical(id) {
        names.push(format!("{label}~{}", &id[..8]));
        names.push(format!("{label}~{id}"));
    }
    for name in names {
        if launched_as(snapshot, &name, record)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The saved recipe relaunched in its own tmux slot. `replaces` starts a new
/// conversation in place of that exact stopped run instead of resuming it.
/// U60 (#709 L1): the saved recipe's spec and its model-server secret lines.
/// The spec names no key file: one is written right before the backend launch
/// (`start_with_secrets`) and removed when that launch fails; `hgs --run`
/// removes the one it reads on success. A dry-run or an already-live session
/// therefore leaves no file behind.
fn session_spec(
    record: &Value,
    argv: Vec<String>,
    run_id: &str,
    archive_id: Option<&str>,
    replaces: Option<&str>,
    dry: bool,
) -> Result<(backend::LaunchSpec, Vec<String>)> {
    let name = string(record, "name");
    let mut argv = argv;
    if !(Path::new(string(record, "launch_dir")).is_dir() || archive_id.is_some() && super::worktree_lifecycle::restorable(record)) {
        return Err(format!(
            "{name}: directory is missing: {}",
            string(record, "launch_dir")
        ));
    }
    let terminal = pick_terminal(record, &live()?)?;
    let executable = runner_executable()?;
    let hint_environment = crate::config::agent_hint_environment(string(record, "agent"));
    // The owner, 2026-11-02: a Claude session behind a gateway started before
    // its launch carried the /model picker; its resume adds it.
    let mut argv = argv;
    if !argv.iter().any(|arg| arg == "--settings") {
        argv.extend(super::model_servers::resume_picker_args(record));
    }
    // This observation precedes the final state writer. Legacy/restore
    // recipes and dry inspection do not query a helper. An ID-only original
    // cannot safely fall back to a helper that reads the label's holder.
    let launch = if cfg!(unix) && !dry && storage::in_id_layout(record) {
        let count = launch_identity::helper::Observed::probe(&executable)
            .saved_count(string(record, "session_id"), run_id)?;
        supervisor_command_with_count(record, &executable, argv, &hint_environment, &count)
    } else {
        supervisor_command(record, &executable, argv, &hint_environment)
    };
    let mut environment = BTreeMap::from([
        ("HGS_SESSION", name.to_owned()),
        ("HGS_SESSION_ID", string(record, "session_id").to_owned()),
        (launch_identity::DECLARATION, String::new()),
        // The terminal this launch asks for; its supervisor keeps the label.
        ("HGS_TERMINAL_NAME", terminal.clone()),
        ("HGS_AGENT", string(record, "agent").to_owned()),
        (
            "HGS_STATE_DIR",
            absolute_root()?.to_string_lossy().into_owned(),
        ),
        ("HGS_EXECUTABLE", executable),
        (
            "HGS_EXPECTED_ID",
            if replaces.is_some() { "" } else { string(record, "conversation_id") }.to_owned(),
        ),
        ("HGS_RUN_ID", run_id.into()),
        ("HGS_ARCHIVE_ID", archive_id.unwrap_or("").into()),
        // A session in the ID layout names itself to its supervisor, which
        // otherwise reads its label's path (zerus-ucck P3a).
        (
            "HGS_RESUME_SESSION_ID",
            if storage::in_id_layout(record) { string(record, "session_id") } else { "" }.to_owned(),
        ),
        ("HGS_REQUESTED_ID", "".into()),
        ("HGS_FRESH", if replaces.is_some() { "1" } else { "0" }.into()),
        ("HGS_FRESH_REPLACES", replaces.unwrap_or("").into()),
        ("HGS_TRACKING", "1".into()),
        (
            "HGS_CLIENT",
            nonempty_env("HGS_CLIENT").unwrap_or_else(|| "local".into()),
        ),
    ]);
    if replaces.is_some() && crate::accounts::preview(string(record, "agent")) {
        environment.insert("HGS_PROVIDER_PREVIEW", string(record, "agent").to_owned());
    }
    if let Some(key) = optional_home_var(string(record, "agent"))? {
        environment.insert(key, string(record, "agent_home").to_owned());
    }
    // U60 (#658 N4): a session started on a model server resumes with the same
    // provider and model; the secret lines come with the spec and are written
    // only right before the backend launch (#709 L1). A server that is gone
    // refuses the resume instead of silently falling back to the cloud account.
    let mut model_server_vars: Vec<String> = Vec::new();
    let mut model_server_secrets: Vec<String> = Vec::new();
    if let Some(model_server) = record["model_server"].as_object() {
        let server = model_server["server"].as_str().unwrap_or_default();
        let model = model_server["model"].as_str().unwrap_or_default();
        let config = crate::config::Config::load().map_err(|error| error.message)?;
        let (env, secrets) = super::model_servers::resume_environment(&config, server, string(record, "agent"), model)
            .map_err(|error| format!("{name}: model server {server} cannot start this session again: {}", error.message))?;
        // model-catalog/2: a variant change since the launch changes the window.
        let window = |lines: &[String]| lines.iter().find_map(|line| line.strip_prefix("HGS_MODEL_SERVER_CONTEXT=").and_then(|tokens| tokens.parse::<u64>().ok()));
        if let (Some(before), Some(now)) = (model_server["context"].as_u64(), window(&env)) {
            if before != now {
                eprintln!("hgs: {name}: model server {server} now runs {model} with a {now}-token context (it started with {before}); the session continues with the new window");
            }
        }
        model_server_vars.extend(env);
        model_server_secrets.extend(secrets);
        environment.insert("HGS_MODEL_SERVER", server.to_owned());
        environment.insert("HGS_MODEL_SERVER_MODEL", model.to_owned());
    }
    Ok((
        backend::LaunchSpec {
            name: terminal,
            cwd: string(record, "launch_dir").to_owned(),
            env: environment
                .into_iter()
                .map(|(key, value)| format!("{key}={value}"))
                .chain(account_variables(record))
                .chain(hint_environment)
                .chain(model_server_vars)
                .collect(),
            command: launch,
            detached: true,
        },
        model_server_secrets,
    ))
}

/// Writes the session's model-server secret file right before the backend
/// launch and removes it if that launch fails (#709 L1); on success the pane's
/// `hgs --run` reads and removes it. No secrets mean no file at all.
pub(super) fn start_with_secrets(spec: &backend::LaunchSpec, secrets: &[String]) -> Result<()> {
    launch_with_secrets(spec, secrets, |spec| backend::current().start(spec))
}

/// The shared launch step: writes the key file right before `start`, removes it
/// when `start` fails, and leaves it for `hgs --run` on success (#709 L1).
fn launch_with_secrets<T>(
    spec: &backend::LaunchSpec,
    secrets: &[String],
    start: impl FnOnce(&backend::LaunchSpec) -> Result<T>,
) -> Result<T> {
    if secrets.is_empty() {
        return start(spec);
    }
    let path = super::model_servers::write_secret_file(&absolute_root()?, secrets).map_err(|error| error.message)?;
    let mut launch = backend::LaunchSpec {
        name: spec.name.clone(),
        cwd: spec.cwd.clone(),
        env: spec.env.clone(),
        command: spec.command.clone(),
        detached: spec.detached,
    };
    launch.env.push(format!("HGS_MODEL_SERVER_ENV={}", path.display()));
    match start(&launch) {
        Ok(value) => Ok(value),
        Err(error) => {
            let _ = std::fs::remove_file(&path);
            Err(error)
        }
    }
}

fn print_resume(spec: &backend::LaunchSpec) {
    println!(
        "{}",
        backend::current().describe(&backend::DryRun::Start(spec))
    );
}

/// Where a launch keeps its history (zerus-ucck P2b). A session this launch
/// creates keeps it under its durable ID, `session:<session_id>`, so its
/// label is free to change or repeat; `launch_label` keeps the label it was
/// created with for name-only tasks. That includes a `--fresh` launch over a
/// confirmed conversation of the label: a new session. Only a retry of an
/// unconfirmed attempt (`retried`; a resume and a fresh start carry both)
/// continues that attempt's journal as before, the label's or its ID journal,
/// and its launch label. hgs v0.47.0 and later read `journal_name` and keep it
/// on resume, rename, Clear, Start fresh and restore.
/// A new run's record as the supervisor first builds it, before anything is
/// carried into it from an earlier record of the session. Also the source of
/// the records that tests of record readers write (zerus-63rru.53).
pub(super) struct Started<'a> {
    pub name: &'a str,
    pub agent: &'a str,
    pub run: &'a str,
    pub pane: &'a str,
    pub cwd: &'a Path,
    pub base: &'a [String],
    pub hgs: String,
    pub shell: String,
    pub startup_kind: &'a str,
    pub launch: Option<String>,
    pub account: Option<String>,
    pub home: Option<String>,
    pub session: Option<&'a str>,
}
pub(super) fn started_record(s: Started<'_>) -> Value {
    let pid = std::process::id();
    let mut record = json!({"version": 1, "run_identity_version": 1, "name": s.name, "agent": s.agent, "run_id": s.run, "pane": s.pane,
        "cwd": s.cwd, "launch_dir": s.cwd, "base": s.base, "hgs": s.hgs,
        "shell": s.shell, "created": now() as i64,
        "activity": "unknown", "phase": "unknown", "conversation_state": "unknown", "conversation_id": null,
        "transcript": null, "startup_kind":s.startup_kind,"launch_id":s.launch, "account_id": s.account, "agent_home": s.home, "pid": pid,
        "process_start": process_start(pid),
        "supervisor": {"pid": pid, "start": process_start(pid)}});
    if let Some(session) = s.session {
        record["session_id"] = json!(session);
    }
    record
}
/// What a resume carries from the record it resumes, beside its transcript,
/// journal and agent hint.
const RESUMED: &[&str] = &[
    "prompt",
    "launch_id",
    "last_message",
    "model",
    "effort",
    "effort_source_path",
    "effort_source_offset",
    "resume_settings",
    "pending_settings",
    "fork_parent_id",
    "fork_source_name",
    "fork_lineage",
    "fork_lineage_labels",
    "cleared_conversations",
    "permission_override",
    "session_id",
    "worktree_protection",
    "layout_transition",
    "launch_label",
    "layout",
    "parent",
    // Keep recorded evidence with its original run; this grants no live control.
    "shell_jobs",
];
/// Carries [`RESUMED`] from `previous`, the record a resume continues.
pub(super) fn carry_resumed(previous: &Value, record: &mut Value) {
    for key in RESUMED {
        if let Some(value) = previous.get(key) {
            record[key] = value.clone();
        }
    }
}
fn journal_identity(record: &mut Value, name: &str, retried: Option<&Value>) {
    match retried {
        None => {
            ensure_session_id(record);
            let journal = format!("session:{}", string(record, "session_id"));
            record["journal_name"] = json!(journal);
            record["launch_label"] = json!(name);
        }
        Some(previous) => {
            let journal = journal::journal_name(previous);
            if journal.starts_with("session:") {
                record["journal_name"] = json!(journal);
            }
            if let Some(label) = previous.get("launch_label") {
                record["launch_label"] = label.clone();
            }
        }
    }
}

// Both Restore admission and standing-resume observation use this predicate.
// The caller holds the state writer lock across a final admission check.
pub(super) fn restore_name_busy(name: &str) -> Result<bool> {
    Ok(live()?.contains_key(name) || storage::label_taken(name))
}

fn check_agy_preview(record: &Value) -> Result<()> {
    if string(record, "agent") == "agy" && !crate::agy_preview::enabled(&root()) {
        return Err(crate::agy_preview::INACTIVE_MESSAGE.into());
    }
    Ok(())
}

fn resume_archive(name: &str, id: &str, dry: bool, scope: Option<&session_action::Scope>) -> Result<i32> {
    // A restore never creates the ID layout in P3a: it is written at its
    // label's path and needs a free label, whatever its archive says.
    let mut archived = archive::read_archive(name, id)?;
    check_agy_preview(&archived)?;
    if archived["backend"] == "dsh" {
        return dsh::retirement::restore(&archived, dry, scope);
    }
    if archived["backend"] == "opencode" {
        return opencode::archives::restore(&archived, dry, scope);
    }
    let source = archive_source::Source::capture(&archived);
    if let Some(fields) = archived.as_object_mut() {
        fields.remove("layout");
        fields.remove("terminal_name");
    }
    refuse_unsettled_clear(&archived)?;
    recipes::verify_history(&archived, true)?;
    if let Some(scope)=scope {scope.check(&archived)?;}
    {
        let _guard = lock(None)?;
        if restore_name_busy(name)? { return Err(format!("{name}: a live or saved session already uses this name; finish or archive it before restoring")); }
        source.check(name, id)?;
    }
    if !dry { super::worktree_lifecycle::restore(&archived)?; }
    let run_id = uuid::Uuid::new_v4().to_string();
    let (spec, secrets) = resume_spec_for(&archived, &run_id, Some(id), dry)?;
    let _guard = lock(None)?;
    if restore_name_busy(name)? {
        return Err(format!("{name}: a live or saved session already uses this name; finish or archive it before restoring"));
    }
    let current_archive = source.check(name, id)?;
    refuse_unsettled_clear(&current_archive)?;
    if let Some(scope)=scope {scope.check(&current_archive)?;}
    if dry {
        print_resume(&spec);
        return Ok(0);
    }
    // Reserve the name while holding the same lock used by hooks and ordinary
    // launch. The original archive remains durable until exact confirmation.
    let mut pending = archived.clone();
    for key in [
        "archive_id",
        "archived_at",
        "state",
        "completion_source",
        "completion_reason",
        "exit_code",
        "termination_signal",
        "exited_at",
        "session_end",
        "paused",
        "error",
        "last_restore_error",
        "pausing",
    ] {
        pending.as_object_mut().unwrap().remove(key);
    }
    pending["run_id"] = json!(run_id);
    pending["restore_archive_id"] = json!(id);
    pending["resume_pending"] = json!(true);
    pending["expected_id"] = pending["conversation_id"].clone();
    pending["activity"] = json!("unknown");
    pending["phase"] = json!("unknown");
    pending["pid"] = json!(0);
    pending["process_start"] = json!("");
    if let Some(scope)=scope {scope.changing();}
    write(&mut pending)?;
    if let Err(error) = start_with_secrets(&spec, &secrets) {
        let mut failed = read(name)?;
        if string(&failed, "run_id") == run_id {
            failed["error"] = json!(error);
            archive::failed_restore(&mut failed)?;
        }
        return Err(error);
    }
    if let Some(scope)=scope {scope.result(name,&run_id,string(&pending,"conversation_id"),None);} else {println!("hgs: restoring {name} from archive {id}");}
    Ok(0)
}

/// U3: the newest user or assistant entry time in the last part of a native
/// transcript, or None when it has none.
pub(super) fn transcript_last_turn(path: &std::path::Path) -> Option<f64> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(path).ok()?;
    let length = file.metadata().ok()?.len();
    file.seek(SeekFrom::Start(length.saturating_sub(256 * 1024))).ok()?;
    let mut text = String::new();
    file.take(256 * 1024).read_to_string(&mut text).ok()?;
    let mut newest = 0.0_f64;
    for line in text.lines() {
        let Ok(event) = serde_json::from_str::<serde_json::Value>(line) else { continue };
        if !matches!(event["type"].as_str(), Some("user") | Some("assistant")) {
            continue;
        }
        if let Some(at) = event["timestamp"]
            .as_str()
            .map(|text| super::search::timestamp(&serde_json::json!(text)))
            .filter(|at| *at > 0.0)
            .or_else(|| event["timestamp"].as_f64())
        {
            newest = newest.max(at);
        }
    }
    (newest > 0.0).then_some(newest)
}

/// U3: how far the transcript is behind the events Zerus recorded; behind by
/// more than two minutes is a silent resume that would drop dialogue.
pub(super) fn transcript_lag(transcript_at: f64, events_at: f64) -> Option<f64> {
    (transcript_at > 0.0 && events_at > 0.0 && events_at - transcript_at > 120.0).then_some(events_at - transcript_at)
}

/// U3: the dialogue Zerus recorded after the transcript's last turn, oldest
/// first, from a sessions events index (read-only, bounded to the newest 4000
/// rows; task notifications are not dialogue). N2: only the session's own
/// conversation counts. N3: the newest 400 entries are kept; the number of
/// older ones left out is returned so the note tells the truth.
pub(super) fn read_events(path: &std::path::Path, journal: &str, conversation: &str, since: f64) -> (Vec<serde_json::Value>, usize) {
    if journal.is_empty() || !path.exists() {
        return (Vec::new(), 0);
    }
    let Ok(db) = rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY) else {
        return (Vec::new(), 0);
    };
    // N2: the conversation column narrows the rows when the record names one;
    // an old record without a conversation id keeps the name-only read.
    let mut found: Vec<serde_json::Value> = if conversation.is_empty() {
        let Ok(mut statement) = db.prepare("SELECT payload FROM events WHERE name = ?1 ORDER BY seq DESC LIMIT 4000") else {
            return (Vec::new(), 0);
        };
        let Ok(rows) = statement.query_map([journal], |row| row.get::<_, String>(0)) else {
            return (Vec::new(), 0);
        };
        rows.flatten().filter_map(|text| serde_json::from_str::<serde_json::Value>(&text).ok()).collect()
    } else {
        let Ok(mut statement) =
            db.prepare("SELECT payload FROM events WHERE name = ?1 AND conversation = ?2 ORDER BY seq DESC LIMIT 4000")
        else {
            return (Vec::new(), 0);
        };
        let Ok(rows) = statement.query_map([journal, conversation], |row| row.get::<_, String>(0)) else {
            return (Vec::new(), 0);
        };
        rows.flatten().filter_map(|text| serde_json::from_str::<serde_json::Value>(&text).ok()).collect()
    };
    found.retain(|payload| {
        matches!(payload["type"].as_str(), Some("UserPromptSubmit") | Some("Stop"))
            && payload["at"].as_f64().unwrap_or(0.0) > since
            && payload["origin"] != "task_notification"
    });
    found.sort_by(|a, b| {
        a["at"].as_f64().unwrap_or(0.0).total_cmp(&b["at"].as_f64().unwrap_or(0.0))
    });
    // N3: keep the newest entries, not the oldest.
    let dropped = found.len().saturating_sub(400);
    if dropped > 0 {
        found.drain(..dropped);
    }
    (found, dropped)
}

/// U3: the state's sessions events index.
fn events_index() -> std::path::PathBuf {
    super::root().join("sessions").join("events.sqlite3")
}

/// U3: writes the lost dialogue to the recovered folder; None when Zerus
/// recorded none. The newest 400 entries / 400 KiB are kept, the oldest cut
/// with a note (N3); the file goes through the state's private storage (N4).
pub(super) fn write_recovery(
    dir: &std::path::Path,
    conversation: &str,
    events: &[serde_json::Value],
    older_cut: usize,
) -> Option<std::path::PathBuf> {
    if events.is_empty() {
        return None;
    }
    let entry_of = |event: &serde_json::Value| {
        format!("## {} {}\n{}\n\n", event["type"].as_str().unwrap_or_default(), event["at"], event["detail"].as_str().unwrap_or_default())
    };
    // N3: fill the 400 KiB budget from the newest entry backwards.
    let mut kept: Vec<&serde_json::Value> = Vec::new();
    let mut used = 0usize;
    for event in events.iter().rev() {
        let size = entry_of(event).len();
        if used + size > 400 * 1024 {
            break;
        }
        used += size;
        kept.push(event);
    }
    kept.reverse();
    let cut = older_cut + (events.len() - kept.len());
    let mut text = String::from("# Dialogue Zerus recorded after the transcript stopped\n\n");
    for event in &kept {
        text.push_str(&entry_of(event));
    }
    if cut > 0 {
        text.push_str(&format!("[cut: the oldest {cut} entries are not shown]\n"));
    }
    let path = dir.join(format!("{conversation}-{}.md", super::now().round() as i64));
    super::atomic(&path, &text).ok()?;
    Some(path)
}

/// N4: the resumed session was not told about the recovered dialogue; the
/// owner gets a warning that names the file and the reason.
pub(super) fn recovery_send_failure(name: &str, path: &std::path::Path, reason: &str) -> String {
    format!(
        "hgs: warning: {name} was resumed but the recovered-dialogue message was not sent ({reason}); \
         read {} and tell the session yourself",
        path.display()
    )
}

/// U3: the message the resumed session reads first.
pub(super) fn recovery_message(transcript_at: f64, path: &std::path::Path) -> String {
    format!(
        "Your transcript stops at {transcript_at:.0} (unix time); Zerus recorded the dialogue after it: {}. Read it before you go on.",
        path.display()
    )
}

pub(super) fn resume(names: &[String], dry: bool) -> Result<i32> { resume_scoped(names,dry,None) }

// A legacy-to-ID move or rename can preserve both run and conversation.
// Keep the prepared recipe bound to the same selected storage and terminal,
// including opaque negative transition evidence. Missing and null differ.
pub(super) fn saved_binding(record: &Value) -> Value {
    json!([
        record["run_id"],
        record["conversation_id"],
        record["session_id"],
        record["layout"],
        record["name"],
        record["terminal_name"],
        record.get("layout_transition").is_some(),
        record["layout_transition"]
    ])
}

pub(super) fn resume_scoped(names: &[String], dry: bool, scope: Option<&session_action::Scope>) -> Result<i32> {
    // U3: the owner may accept a stale transcript explicitly.
    let mut names = names.to_vec();
    let mut accept_stale = false;
    let mut with_lost = false;
    names.retain(|name| {
        let flag = matches!(name.as_str(), "--accept-stale" | "--with-lost-dialogue");
        accept_stale |= flag;
        with_lost |= name == "--with-lost-dialogue";
        !flag
    });
    let names = names.as_slice();
    if scope.is_none() {archive::reconcile()?;}
    if names.len() == 3 && names[1] == "--archive" {
        return resume_archive(&names[0], &names[2], dry, scope);
    }
    if names.iter().any(|name| name == "--archive") {
        return Err("usage: hgs resume <session> --archive ID".into());
    }
    let snapshot = live()?;
    let requested = if scope.is_none() {nonempty_env("HGS_REQUESTED_ID")} else {None};
    let archived = archive::records()?;
    let names = if names == ["--all"] {
        let mut stopped = Vec::new();
        for record in records()? {
            if !retired_agy::identity(&record)
                && !(string(&record, "agent") == "agy" && !crate::agy_preview::enabled(&root()))
                && !string(&record, "conversation_id").is_empty()
                && !archive::equivalent(&record, &archived)
                && !already_live(&record, &snapshot)?
            {
                stopped.push(string(&record, "name").to_owned());
            }
        }
        stopped.sort();
        distinct_labels(stopped)?
    } else {
        names.to_vec()
    };
    let mut recipes = Vec::new();
    let mut recovered: std::collections::BTreeMap<String, (std::path::PathBuf, f64)> = std::collections::BTreeMap::new();
    for name in names {
        if let Some(id) = &requested {
            verify_requested(&read(&name)?, &snapshot, id)?;
        }
        let changed = || format!("{name}: saved source changed or is unavailable; select the session again before resuming");
        let slot = std::path::absolute(storage::record_path(&name)).map_err(|_| changed())?;
        let source = storage::selected_source::Snapshot::capture(&slot, &name).map_err(|_| changed())?;
        let record = source.record();
        check_agy_preview(record)?;
        terminating::check_mutation(record)?;
        if already_live(record, &snapshot)? {
            if scope.is_some() {return Err("Session is already live; no resume was launched".into());}
            continue;
        }
        // U3: compare the native transcript's last turn with the events Zerus
        // recorded; a silent resume would drop the dialogue after it.
        if string(&record, "agent") == "claude" {
            let transcript = string(&record, "transcript");
            let transcript_at = (!transcript.is_empty())
                .then(|| transcript_last_turn(std::path::Path::new(transcript)))
                .flatten();
            if let Some(transcript_at) = transcript_at {
                let journal = string(&record, "journal_name").to_owned();
                let conversation = string(&record, "conversation_id").to_owned();
                let (events, older_cut) = read_events(&events_index(), &journal, &conversation, transcript_at);
                let anchor = events
                    .last()
                    .and_then(|event| event["at"].as_f64())
                    .unwrap_or(record["last_event_at"].as_f64().unwrap_or(0.0));
                if let Some(lag) = transcript_lag(transcript_at, anchor) {
                    if with_lost {
                        if let Some(path) = write_recovery(
                            &super::root().join("sessions").join("recovered"),
                            &conversation,
                            &events,
                            older_cut,
                        ) {
                            recovered.insert(name.clone(), (path, transcript_at));
                        }
                    }
                    if !accept_stale && !with_lost {
                        // The desktop reads the times and the count from the JSON tail.
                        let details = serde_json::json!({"error":"transcript_behind","transcript_at":transcript_at,
                            "events_at":anchor,"missing":events.len() + older_cut});
                        return Err(format!(
                            "{name}: the native transcript stops {lag:.0} s before the events Zerus recorded (transcript_behind); resume with --accept-stale or --with-lost-dialogue {details}"
                        ));
                    }
                }
            }
        }
        if let Some(scope)=scope {scope.check(&record)?;}
        if archive::equivalent(&record, &archived) {
            return Err(format!(
                "{name}: this session is archived; restore it using --archive ID"
            ));
        }
        refuse_unsettled_clear(record)?;
        recipes::verify_history(record, true)?;
        let restore_id = nonempty_value(record, "restore_archive_id");
        let new_run=uuid::Uuid::new_v4().to_string();
        let (spec, secrets) = resume_spec_for(record, &new_run, restore_id.as_deref(), dry)?;
        let binding = saved_binding(record);
        // Batches retain only the original locator/digest, never one full raw
        // Value per prepared recipe. Conversion cannot refresh the source.
        recipes.push((name, spec, secrets, binding, new_run, source.into_fence()));
    }
    let guard = lock(None)?;
    let mut started = None;
    for (name, spec, secrets, original_binding, new_run, source) in recipes {
        let changed = || format!("{name}: saved source changed or is unavailable; select the session again before resuming");
        let current_snapshot = live()?;
        let current = read(&name).map_err(|_| changed())?;
        refuse_unsettled_clear(&current)?;
        if let Some(scope)=scope {scope.check(&current)?;}
        if let Some(id) = &requested {
            verify_requested(&current, &current_snapshot, id)?;
        }
        if already_live(&current, &current_snapshot)? {
            if scope.is_some() {return Err("Session became live before resume; no replacement was launched".into());}
            continue;
        }
        if current_snapshot.contains_key(&spec.name) {
            return Err(format!("{name}: terminal {} was taken before the resume; retry", spec.name));
        }
        source.recheck().map_err(|_| changed())?;
        if saved_binding(&current) != original_binding {
            return Err(format!("{name}: saved binding changed; retry resume"));
        }
        if dry {
            print_resume(&spec);
        } else {
            if let Some(scope) = scope {
                scope.changing();
            }
            if scope.is_some() {
                // The terminal it creates, as its server answered the launch:
                // what the scoped resume observes (zerus-5sl7r).
                let launched = launch_with_secrets(&spec, &secrets, |spec| backend::current().start_observed(spec))?;
                started = Some((
                    name.clone(),
                    spec.name.clone(),
                    launched,
                    new_run.clone(),
                    string(&current, "conversation_id").to_owned(),
                ));
            } else {
                start_with_secrets(&spec, &secrets)?;
            }
            // U3: the resumed session reads the recovered dialogue first.
            if let Some((path, transcript_at)) = recovered.get(&name) {
                let message = recovery_message(*transcript_at, path);
                if let Ok(executable) = std::env::current_exe() {
                    let outcome = std::process::Command::new(executable)
                        .args(["send", &name, &message])
                        .stdout(std::process::Stdio::null())
                        .stderr(std::process::Stdio::null())
                        .status();
                    // N4: a failed send must not leave the file unannounced.
                    match outcome {
                        Ok(status) if status.success() => {}
                        Ok(status) => eprintln!(
                            "{}",
                            recovery_send_failure(&name, path, &format!("hgs send exited with {status}"))
                        ),
                        Err(error) => eprintln!("{}", recovery_send_failure(&name, path, &error.to_string())),
                    }
                } else {
                    eprintln!("{}", recovery_send_failure(&name, path, "the hgs executable is not known"));
                }
            }
            if scope.is_none() {
                println!("hgs: resuming {name}");
            }
        }
    }
    // The supervisor writes its record under this same lock.
    drop(guard);
    if let (Some(scope), Some((name, terminal, launched, run, conversation))) = (scope, started) {
        supervisor_started(
            &name,
            &terminal,
            launched.as_ref(),
            &run,
            scope,
            SUPERVISOR_START_WAIT,
            OBSERVATION_GAP_WAIT,
        )?;
        scope.result(&name, &run, &conversation, None);
    }
    Ok(0)
}

/// U60 (#658 N4): the model server a launch names, for the binding.
fn model_server_record() -> Option<Value> {
    nonempty_env("HGS_MODEL_SERVER").map(|server| {
        let mut binding = json!({"server": server, "model": nonempty_env("HGS_MODEL_SERVER_MODEL").unwrap_or_default()});
        // model-catalog/2: the service, API name, variant and window at launch.
        for (field, var) in [("service", "HGS_MODEL_SERVER_SERVICE"), ("api_model", "HGS_MODEL_SERVER_API_MODEL"), ("variant", "HGS_MODEL_SERVER_VARIANT")] {
            if let Some(value) = nonempty_env(var) {
                binding[field] = json!(value);
            }
        }
        if let Some(tokens) = nonempty_env("HGS_MODEL_SERVER_CONTEXT").and_then(|tokens| tokens.parse::<u64>().ok()) {
            binding["context"] = json!(tokens);
        }
        binding
    })
}

/// How long a scoped resume follows its new run before it reports, well
/// within the 30 s the desktop gives its child (the phone and Teams give
/// 45 s): a run still starting in a terminal positively alive by then is
/// reported, and the caller's own wait follows it (zerus-5sl7r).
const SUPERVISOR_START_WAIT: Duration = Duration::from_secs(10);
/// How much longer it follows a start it saw alive while its terminal
/// cannot be observed at the end of [`SUPERVISOR_START_WAIT`]: a short
/// observation gap, still well within the desktop's 30 s.
const OBSERVATION_GAP_WAIT: Duration = Duration::from_secs(8);
/// The bound of one terminal observation within that wait.
const TERMINAL_PROBE_WAIT: Duration = Duration::from_secs(2);

/// A scoped resume (`hgs session-action`, whose receipt the desktop and the
/// phone act on) follows the exact run it started until that run's
/// supervisor wrote the session's record of it (zerus-5sl7r), and reports
/// only what it observed exactly. It observes the exact terminal it created
/// ([`backend::Launched`]: that server, that pane), never a terminal by name:
/// - the record names the run: completed;
/// - the server that created the pane says, twice in a row, that it has no
///   such pane, while the record still names the stopped run it resumed (the
///   scope's): it started nothing and left nothing, a definite failure;
///   gone with a record that moved on otherwise: uncertain;
/// - its command ended and its dead pane stays, or another process runs in
///   that pane (tmux `respawn-pane`): uncertain. Alive is only the launched
///   process itself, by its pid and kernel birth;
/// - at the end of `wait` a terminal positively alive is a slow start (a
///   login shell, its hooks or the state lock before the first record):
///   completed, as an unscoped resume reports at once, and the caller's
///   readiness wait follows the run. A start seen alive that cannot be
///   observed then is followed for at most `gap` more, until an exact
///   observation decides as above; one never observed exactly is uncertain.
///
/// A failed, refused or late observation, or an answer of another server
/// ([`backend::TerminalState::Unknown`]), is never absence: it only keeps the
/// wait. Each observation is bounded by [`TERMINAL_PROBE_WAIT`] and what is
/// left of the wait. A launch whose server named no terminal is never
/// observed: only its record can complete it.
fn supervisor_started(
    name: &str,
    terminal: &str,
    launched: Option<&backend::Launched>,
    run: &str,
    scope: &session_action::Scope,
    wait: Duration,
    gap: Duration,
) -> Result<()> {
    use backend::TerminalState;
    let recorded = || read(name).is_ok_and(|record| string(&record, "run_id") == run);
    let until = Instant::now() + wait;
    let mut absent_before = false;
    let mut seen_alive = false;
    loop {
        if recorded() {
            return Ok(());
        }
        // Past `wait` only a start seen alive is still followed.
        let end = if seen_alive { until + gap } else { until };
        let left = end.saturating_duration_since(Instant::now());
        let state = launched.map_or(TerminalState::Unknown, |launched| {
            backend::current().terminal_state(
                launched,
                TERMINAL_PROBE_WAIT
                    .min(left)
                    .max(Duration::from_millis(200)),
            )
        });
        // Its record may have landed during the observation.
        if state != TerminalState::Alive && recorded() {
            return Ok(());
        }
        match state {
            TerminalState::Absent if absent_before => {
                if read(name).is_ok_and(|record| scope.check_base(&record).is_ok()) {
                    scope.unchanged();
                    return Err(format!(
                        "{name}: the resumed terminal ended before its supervisor started; nothing was resumed"
                    ));
                }
                return Err(format!(
                    "{name}: the resumed terminal ended and the session's record no longer names the run it resumed; inspect the session"
                ));
            }
            TerminalState::DeadPane => {
                return Err(format!(
                    "{name}: the resumed terminal's command ended before its supervisor started; its dead pane {terminal} remains"
                ));
            }
            TerminalState::Replaced => {
                return Err(format!(
                    "{name}: the resumed terminal's command ended before its supervisor started and another process runs in its pane {terminal}; inspect the session"
                ));
            }
            _ => {}
        }
        absent_before = state == TerminalState::Absent;
        seen_alive |= state == TerminalState::Alive;
        // A first absence is confirmed by one more observation, even at the
        // end: the next one returns either way.
        let now = Instant::now();
        if now >= until && !absent_before {
            match state {
                TerminalState::Alive => return Ok(()),
                // An observation gap after a live start: follow the same
                // launch a little longer.
                _ if seen_alive && now < until + gap => {}
                _ => {
                    return Err(format!(
                        "{name}: the resumed supervisor did not record its start within {} s and its terminal could not be observed; inspect the session",
                        wait.as_secs()
                    ))
                }
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// `hgs resume <session> --fresh`: the stopped session's own launch recipe,
/// account and model with a new conversation, like /clear in a live agent.
/// The earlier conversation stays in native history and above the boundary.
pub(super) fn fresh_guard_changed(name: &str) -> String {
    format!("{name}: saved binding changed; refresh before starting fresh")
}

pub(super) fn fresh(args: &[String], dry: bool) -> Result<i32> {
    let (name, expected_run) = match args {
        [name] => (name, None),
        [name, flag, run] if flag == "--expected-run-id" && !run.is_empty() => (name, Some(run)),
        _ => return Err("usage: hgs resume <session> --fresh [--expected-run-id ID] [-d]".into()),
    };
    archive::reconcile()?;
    let changed = || format!("{name}: saved source changed or is unavailable; select the session again before starting fresh");
    let slot = std::path::absolute(storage::record_path(name)).map_err(|_| changed())?;
    let source = storage::selected_source::Snapshot::capture(&slot, name).map_err(|_| changed())?;
    // Prepare from the exact raw frame that was fingerprinted. Ordinary
    // read() adds native/process projections which are not stored evidence.
    let record = source.record();
    check_agy_preview(record)?;
    refuse_unsettled_clear(record)?;
    if !AGENTS.contains(&string(record, "agent")) {
        return Err(format!("{name}: only Claude, Codex and Kimi sessions can start fresh"));
    }
    if !crate::accounts::enabled(string(record, "agent"), &root()) {
        return Err("Enable the provider preview on this computer before starting fresh.".into());
    }
    let argv = recipes::fresh_argv(string(record, "agent"), &recipes::argv(record)?)?;
    let run_id = uuid::Uuid::new_v4().to_string();
    let (spec, secrets) = session_spec(
        record,
        effort::resume_argv(record, argv),
        &run_id,
        None,
        Some(string(record, "run_id")),
        dry,
    )?;
    let _guard = lock(None)?;
    // Retain today's namespace/identity check as well as the fixed-slot fence:
    // a route may now name another holder while the original slot still exists.
    let current = read(name).map_err(|_| changed())?;
    refuse_unsettled_clear(&current)?;
    let snapshot = live()?;
    if already_live(&current, &snapshot)? {
        return Err(format!("{name}: the session is running; clear its context instead"));
    }
    if snapshot.contains_key(&spec.name) {
        return Err(format!("{name}: terminal {} was taken before the fresh start; retry", spec.name));
    }
    // Keep the original slot even if a label route or holder changes. This
    // adds a source refusal, never a lease or permission to start by itself.
    source.recheck().map_err(|_| changed())?;
    if expected_run.is_some_and(|run| run != string(&current, "run_id"))
        || saved_binding(&current) != saved_binding(record)
    {
        return Err(fresh_guard_changed(name));
    }
    if archive::equivalent(&current, &archive::complete_records()?) {
        return Err(format!(
            "{name}: this session is archived; restore it using --archive ID"
        ));
    }
    if pause_active(&current) || current["resume_pending"] == true {
        return Err(format!("{name}: wait for the current pause or restore to finish"));
    }
    if dry {
        print_resume(&spec);
        return Ok(0);
    }
    start_with_secrets(&spec, &secrets)?;
    println!("hgs: starting {name} with a fresh conversation");
    Ok(0)
}

fn verify_requested(record: &Value, snapshot: &Snapshot, requested: &str) -> Result<()> {
    let name = string(record, "name");
    let agent = string(record, "agent");
    if string(record, "conversation_id") != requested
        || name.split('/').next() != Some(agent)
        || !attempts::agent_home_matches(record, agent)?
        || (terminal_live(snapshot, record)?
            && (!matches(record, panes_of(snapshot, record)) || !string(record, "error").is_empty()))
    {
        return Err(format!(
            "{name}: saved or live binding no longer matches requested conversation {requested}"
        ));
    }
    Ok(())
}

/// What a completed pause records on the session: paused, no longer pausing.
pub(super) fn mark_paused(record: &mut Value) {
    record["paused"] = json!(true);
    if let Some(fields) = record.as_object_mut() {
        fields.remove("pausing");
    }
}

#[cfg(all(test, unix))]
mod tests {
    /// zerus-ucck P3c: `--all` acts on sessions; a label that several of them
    /// share cannot name one, so it refuses.
    #[test]
    fn all_refuses_a_label_several_sessions_share() {
        let names = |names: &[&str]| names.iter().map(|name| name.to_string()).collect::<Vec<_>>();
        assert_eq!(distinct_labels(names(&["a", "b"])).unwrap(), names(&["a", "b"]));
        assert!(distinct_labels(names(&["a", "a", "b"])).unwrap_err().contains("--session-id"));
    }

    /// zerus-ucck P3b (D2): a launch mints the first free name of its label,
    /// `label~<id8>` and `label~<id>`, and refuses when all are taken; it never
    /// takes an occupied one.
    #[test]
    fn a_launch_mints_the_first_free_terminal_name() {
        let id = "3f2a9c1d-0b4e-4d6a-9c1d-2e3f4a5b6c7d";
        let record = json!({"name":"claude/p/one","session_id":id});
        let held = |names: &[&str]| -> Snapshot {
            names.iter().map(|name| (name.to_string(), Vec::new())).collect()
        };
        assert_eq!(pick_terminal(&record, &held(&[])).unwrap(), "claude/p/one");
        assert_eq!(pick_terminal(&record, &held(&["claude/p/one"])).unwrap(), "claude/p/one~3f2a9c1d");
        assert_eq!(
            pick_terminal(&record, &held(&["claude/p/one", "claude/p/one~3f2a9c1d"])).unwrap(),
            format!("claude/p/one~{id}")
        );
        let all = ["claude/p/one".to_owned(), "claude/p/one~3f2a9c1d".to_owned(), format!("claude/p/one~{id}")];
        let all: Vec<&str> = all.iter().map(String::as_str).collect();
        assert!(pick_terminal(&record, &held(&all)).is_err());
        let older = json!({"name":"claude/p/one"});
        assert!(pick_terminal(&older, &held(&["claude/p/one"])).is_err(), "no ID: no suffix");
    }

    /// zerus-ucck P3b (D4): the supervisor keeps its label when its pane's
    /// session is the terminal its launch asked for; another name is adopted
    /// as before, unless another session claims that terminal.
    #[test]
    fn a_supervisor_keeps_its_label_and_never_takes_a_claimed_terminal() {
        let none = || -> Result<Vec<Value>> { panic!("no records are read when the names agree") };
        assert_eq!(launch_label("claude/p/one", "claude/p/one~3f2a9c1d", Some("claude/p/one~3f2a9c1d"), none).unwrap(), "claude/p/one");
        assert_eq!(launch_label("claude/p/one", "claude/p/one", None, none).unwrap(), "claude/p/one");
        let other = json!({"name":"claude/p/two","terminal_name":"claude/p/two~3f2a9c1d"});
        assert_eq!(launch_label("claude/p/one", "claude/p/one_x", None, || Ok(vec![other.clone()])).unwrap(), "claude/p/one_x");
        assert!(launch_label("claude/p/one", "claude/p/two~3f2a9c1d", Some("claude/p/one"), || Ok(vec![other.clone()])).is_err());
    }

    /// zerus-ucck P2b: a session a launch creates keeps its history under its
    /// durable ID and the label it was created with; a replacement keeps the
    /// journal it replaces, as before.
    #[test]
    fn a_new_session_journals_under_its_id_and_a_replacement_continues() {
        let new = || json!({"version":1,"name":"codex/p/one","agent":"codex","run_id":"run-1"});
        let mut created = new();
        super::journal_identity(&mut created, "codex/p/one", None);
        let id = string(&created, "session_id").to_owned();
        assert!(super::session_id::canonical(&id));
        assert_eq!(created["journal_name"], format!("session:{id}"));
        assert_eq!(created["launch_label"], "codex/p/one");
        // A replaced record without an ID journal keeps the label's journal,
        // as every hgs did; one with an ID journal continues it.
        let mut replaced = new();
        super::journal_identity(
            &mut replaced,
            "codex/p/one",
            Some(&json!({"name":"codex/p/one","journal_name":"codex/p/first"})),
        );
        assert!(replaced.get("journal_name").is_none() && replaced.get("launch_label").is_none());
        assert_eq!(super::journal::journal_name(&replaced), "codex/p/one");
        let previous = json!({"name":"codex/p/one","journal_name":format!("session:{id}"),"launch_label":"codex/p/launched"});
        let mut continued = new();
        super::journal_identity(&mut continued, "codex/p/one", Some(&previous));
        assert_eq!(continued["journal_name"], format!("session:{id}"));
        assert_eq!(continued["launch_label"], "codex/p/launched");
        assert!(
            continued.get("session_id").is_none(),
            "the ID is the writer's, never copied here"
        );
    }

    use super::*;

    #[test]
    fn capability_detection_never_runs_a_project_launcher() {
        use std::os::unix::fs::PermissionsExt;
        let folder = tempfile::tempdir().unwrap();
        let marker = folder.path().join("launcher-ran");
        let launcher = folder.path().join("run_codex.sh");
        std::fs::write(&launcher, format!("#!/bin/sh\n: > '{}'\nexit 7\n", marker.display())).unwrap();
        std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(codex_daemon_flag(&launcher.to_string_lossy()), Ok(true));
        assert!(!marker.exists());
    }
}

/// Replacing a binding cannot drop an unfinished archive/Clear or Terminate transaction.
/// A resident old finalizer may have archived the successor with both anchors;
/// current restore/resume/fresh must retain that record until exact settlement.
fn refuse_unsettled_clear(record: &Value) -> Result<()> {
    terminating::check_mutation(record)?;
    if clear_context::cleanup_pending(record) {
        return Err("Restored Clear archive cleanup is unfinished; retain the binding for review".into());
    }
    Ok(())
}

#[cfg(test)]
mod guard_tests {
    use super::*;

    /// U60 (#658 N4): the binding names the model server and model the launch
    /// chose, so a resume can apply them again.
    #[test]
    fn the_record_names_the_model_server_and_model() {
        std::env::set_var("HGS_MODEL_SERVER", "lab");
        std::env::set_var("HGS_MODEL_SERVER_MODEL", "small");
        assert_eq!(model_server_record(), Some(json!({"server":"lab","model":"small"})));
        std::env::remove_var("HGS_MODEL_SERVER");
        std::env::remove_var("HGS_MODEL_SERVER_MODEL");
        assert_eq!(model_server_record(), None);
    }

    /// U60 (#709 L1): the key file is written right before the backend start
    /// and removed when that start fails; a success leaves it for `hgs --run`.
    #[test]
    fn a_launch_writes_its_key_file_right_before_the_start_and_cleans_up_a_failure() {
        let root = tempfile::tempdir().unwrap();
        with_test_state_root(root.path(), || {
            let spec = backend::LaunchSpec {
                name: "claude/p/t".into(),
                cwd: root.path().display().to_string(),
                env: vec!["HGS_SESSION=claude/p/t".into()],
                command: vec!["claude".into()],
                detached: true,
            };
            let seen = std::cell::RefCell::new(None);
            let failed: Result<()> = launch_with_secrets(&spec, &["ANTHROPIC_AUTH_TOKEN=sk-test".into()], |launch| {
                let line = launch
                    .env
                    .iter()
                    .find(|line| line.starts_with("HGS_MODEL_SERVER_ENV="))
                    .expect("the key file path is in the launch environment");
                let path = PathBuf::from(line.trim_start_matches("HGS_MODEL_SERVER_ENV="));
                assert!(path.is_file(), "the key file exists when the backend starts");
                assert!(std::fs::read_to_string(&path).unwrap().contains("sk-test"));
                *seen.borrow_mut() = Some(path);
                Err("the backend refused".to_string())
            });
            assert!(failed.is_err());
            assert!(!seen.borrow().as_ref().unwrap().exists(), "a failed launch removes its key file");
            // A successful start leaves the file for the pane's `hgs --run`.
            let kept: Result<()> = launch_with_secrets(&spec, &["HGS_MODEL_SERVER_KEY=sk".into()], |launch| {
                let line = launch.env.iter().find(|line| line.starts_with("HGS_MODEL_SERVER_ENV=")).unwrap();
                *seen.borrow_mut() = Some(PathBuf::from(line.trim_start_matches("HGS_MODEL_SERVER_ENV=")));
                Ok(())
            });
            assert!(kept.is_ok());
            assert!(seen.borrow().as_ref().unwrap().is_file(), "a successful start leaves the file for hgs --run");
            // No secrets mean no file and the original spec goes through.
            let untouched: Result<()> = launch_with_secrets(&spec, &[], |launch| {
                assert!(!launch.env.iter().any(|line| line.starts_with("HGS_MODEL_SERVER_ENV=")));
                Ok(())
            });
            assert!(untouched.is_ok());
        });
    }

    #[test]
    fn a_transcript_behind_the_events_is_detected() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.jsonl");
        std::fs::write(
            &path,
            concat!(
                "{\"type\":\"user\",\"timestamp\":\"2026-10-26T00:10:00Z\"}\n",
                "{\"type\":\"assistant\",\"timestamp\":\"2026-10-26T00:11:00Z\"}\n",
                "{\"type\":\"system\",\"timestamp\":\"2026-10-26T04:11:00Z\"}\n"
            ),
        )
        .unwrap();
        let at = transcript_last_turn(&path).unwrap();
        let expected = super::super::search::timestamp(&serde_json::json!("2026-10-26T00:11:00Z"));
        assert!((at - expected).abs() < 1.0, "{at} {expected}");
        assert!(transcript_lag(at, expected + 3600.0).is_some());
        assert!(transcript_lag(at, expected + 60.0).is_none());
        assert!(transcript_lag(0.0, expected + 3600.0).is_none());
        assert!(transcript_last_turn(&dir.path().join("missing.jsonl")).is_none());
    }

    #[test]
    fn the_lost_dialogue_comes_from_the_events_index() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("events.sqlite3");
        let connection = rusqlite::Connection::open(&db).unwrap();
        connection
            .execute_batch("CREATE TABLE events (seq INTEGER PRIMARY KEY, name TEXT, conversation TEXT, payload TEXT);")
            .unwrap();
        let insert = |seq: i64, at: f64, kind: &str, detail: &str, origin: &str| {
            let payload = serde_json::json!({"type":kind,"at":at,"detail":detail,"origin":origin}).to_string();
            connection
                .execute(
                    "INSERT INTO events (seq,name,conversation,payload) VALUES (?1,'claude/x/dev','c',?2)",
                    rusqlite::params![seq, payload],
                )
                .unwrap();
        };
        insert(1, 50.0, "UserPromptSubmit", "old", "");
        insert(2, 200.0, "UserPromptSubmit", "keep going", "");
        insert(3, 210.0, "Stop", "done", "");
        insert(4, 220.0, "UserPromptSubmit", "noise", "task_notification");
        insert(5, 230.0, "PreToolUse", "tool", "");
        let (events, cut) = read_events(&db, "claude/x/dev", "c", 100.0);
        assert_eq!((events.len(), cut), (2, 0), "{events:?}");
        assert_eq!((events[0]["detail"].as_str(), events[1]["detail"].as_str()), (Some("keep going"), Some("done")));
        let path = write_recovery(dir.path(), "c", &events, cut).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("keep going") && text.contains("# Dialogue Zerus recorded"), "{text}");
        assert!(recovery_message(120.0, &path).contains("Your transcript stops at 120"), "{}", recovery_message(120.0, &path));
        assert!(read_events(&db, "claude/x/other", "c", 100.0).0.is_empty());
        assert!(read_events(&dir.path().join("missing.sqlite3"), "claude/x/dev", "c", 0.0).0.is_empty());
        // N4: a failed recovery message names the file and the reason.
        let warning = recovery_send_failure("claude/x/dev", &path, "hgs send exited with exit status: 1");
        assert!(warning.contains("claude/x/dev") && warning.contains(&path.display().to_string()), "{warning}");
        assert!(warning.contains("read") && warning.contains("hgs send exited"), "{warning}");
    }

    #[test]
    fn the_lost_dialogue_keeps_the_newest_entries_of_the_right_conversation() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("events.sqlite3");
        let connection = rusqlite::Connection::open(&db).unwrap();
        connection
            .execute_batch("CREATE TABLE events (seq INTEGER PRIMARY KEY, name TEXT, conversation TEXT, payload TEXT);")
            .unwrap();
        let insert = |seq: i64, conversation: &str, at: f64, detail: &str| {
            let payload = serde_json::json!({"type":"UserPromptSubmit","at":at,"detail":detail}).to_string();
            connection
                .execute(
                    "INSERT INTO events (seq,name,conversation,payload) VALUES (?1,'claude/x/dev',?2,?3)",
                    rusqlite::params![seq, conversation, payload],
                )
                .unwrap();
        };
        // N2: the same session name ran another conversation later; its rows
        // must not leak into this conversation's recovery.
        insert(1, "old", 100.0, "ancient");
        insert(2, "current", 200.0, "first");
        insert(3, "other", 300.0, "not mine");
        insert(4, "current", 400.0, "second");
        let (events, cut) = read_events(&db, "claude/x/dev", "current", 50.0);
        assert_eq!(events.iter().map(|event| event["detail"].as_str().unwrap()).collect::<Vec<_>>(), vec!["first", "second"]);
        assert_eq!(cut, 0);
        // An old record without a conversation id keeps the name-only read.
        assert_eq!(read_events(&db, "claude/x/dev", "", 50.0).0.len(), 4);
        // N3: more than 400 entries keep the newest ones, and the note counts
        // the oldest that were left out.
        let db = dir.path().join("many.sqlite3");
        let connection = rusqlite::Connection::open(&db).unwrap();
        connection
            .execute_batch("CREATE TABLE events (seq INTEGER PRIMARY KEY, name TEXT, conversation TEXT, payload TEXT);")
            .unwrap();
        for index in 0..450 {
            let payload = serde_json::json!({"type":"UserPromptSubmit","at":index as f64 + 1.0,"detail":format!("entry {index}")}).to_string();
            connection
                .execute(
                    "INSERT INTO events (seq,name,conversation,payload) VALUES (?1,'claude/x/dev','c',?2)",
                    rusqlite::params![index + 1, payload],
                )
                .unwrap();
        }
        let (events, cut) = read_events(&db, "claude/x/dev", "c", 0.0);
        assert_eq!((events.len(), cut), (400, 50));
        assert_eq!(events.first().map(|event| event["detail"].as_str().unwrap()), Some("entry 50"));
        assert_eq!(events.last().map(|event| event["detail"].as_str().unwrap()), Some("entry 449"));
        let path = write_recovery(dir.path(), "c", &events, cut).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("entry 449") && !text.contains("entry 49\n"), "{text}");
        assert!(text.contains("[cut: the oldest 50 entries are not shown]"), "{text}");
        // The 400 KiB budget also keeps the newest entries and says how many
        // were cut.
        let large: Vec<serde_json::Value> = (0..40)
            .map(|index| serde_json::json!({"type":"Stop","at":index,"detail":"x".repeat(20_000)}))
            .collect();
        let path = write_recovery(&dir.path().join("big"), "c", &large, 0).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.len() <= 400 * 1024 + 200, "{}", text.len());
        assert!(text.contains("[cut: the oldest "), "{text}");
    }
}

#[cfg(test)]
mod fresh_pause_tests {
    use super::*;

    #[test]
    fn a_saved_recipe_binds_transition_evidence_including_its_presence() {
        let record = json!({"run_id":"run", "conversation_id":"conversation", "session_id":"sid",
            "layout":"id", "name":"codex/example/one", "terminal_name":"terminal"});
        let absent = saved_binding(&record);
        for marker in [
            Value::Null,
            json!({"version":1}),
            json!(["invalid"]),
            json!(false),
        ] {
            let mut changed = record.clone();
            changed["layout_transition"] = marker.clone();
            assert_ne!(
                saved_binding(&changed),
                absent,
                "presence is evidence: {marker}"
            );
            let bound = saved_binding(&changed);
            changed["layout_transition"] = json!({"different":marker});
            assert_ne!(saved_binding(&changed), bound, "content is evidence");
        }
    }

    fn fresh() -> Value {
        json!({"run_identity_version":1,"name":"codex/example/fresh","agent":"codex",
            "run_id":"original","pid":43,"process_start":"original-agent-birth","supervisor":{"pid":42,"start":"original-birth"},
            "startup_kind":"new","conversation_id":null,"activity":"unknown","phase":"unknown",
            "base":["codex","--no-alt-screen"],"launch_dir":"/fixture"})
    }

    #[test]
    fn a_supervised_pre_event_launch_may_pause_without_inventing_history() {
        let record = fresh();
        assert!(unconfirmed_fresh(&record));
        assert!(pausable(&record, || false));
        pause_recipe(&record).unwrap();
        assert!(record["conversation_id"].is_null());
        let allowed = session_action::summary(&record, true, &None, None);
        assert!(allowed["allowed_actions"]
            .as_array()
            .unwrap()
            .contains(&json!("pause")));
        assert!(!allowed["allowed_actions"]
            .as_array()
            .unwrap()
            .contains(&json!("resume")));
    }

    #[test]
    fn missing_identity_native_work_and_unconfirmed_input_do_not_get_the_fresh_exception() {
        for (key, value) in [
            ("run_identity_version", json!(0)),
            ("pid", json!(42)),
            ("pid", json!(0)),
            ("process_start", json!("")),
            ("base", json!(["codex", "Original launch prompt"])),
            ("supervisor", Value::Null),
            ("run_id", json!("")),
            ("startup_kind", json!("resume")),
            ("conversation_id", json!("confirmed")),
            ("conversation_id", json!({"invalid":true})),
            ("expected_id", json!("awaited")),
            ("requested_id", json!("requested")),
            ("expected_id", json!(["invalid"])),
            ("fork_parent_id", json!("parent")),
            ("last_event_at", json!(1)),
            ("last_event_at", json!("invalid")),
            ("input_pending_at", json!(1)),
            ("input_pending_at", json!(true)),
            ("settings_unconfirmed_at", json!(1)),
            ("settings_unconfirmed_at", json!([])),
            ("session_end", json!({})),
            ("activity", json!("busy")),
            ("phase", json!("tool")),
            ("error", json!("native failure")),
            ("error", json!({"invalid":true})),
            ("activity", json!(true)),
            ("phase", json!({"invalid":true})),
        ] {
            let mut record = fresh();
            record[key] = value;
            assert!(!unconfirmed_fresh(&record), "{key}: {record}");
            assert!(pause_recipe(&record).is_err(), "no history bypass: {key}");
        }
    }
}
