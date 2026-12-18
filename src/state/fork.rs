//! A provider-native branch creates a different conversation and a different
//! tmux binding. No input, resume, termination, or rename touches the source.
use super::*;

pub(super) const SOURCE_CHANGED: &str = "source session changed; refresh before forking";
use std::process::Command;
use std::time::Duration;

mod source;

pub(super) fn confirmed_conversation(record: &Value, live_pane: bool) -> bool {
    let conversation = string(record, "conversation_id");
    let expected = string(record, "expected_id");
    !conversation.is_empty() && (expected.is_empty()
        // A stopped resume can retain the ID it was trying to reopen. Its
        // saved history still belongs to the already confirmed conversation.
        || (!live_pane && expected == conversation
            && matches!(string(record, "agent"), "claude" | "codex")
            && !process_alive(record) && recipes::conversation_persisted(record)))
}

fn unavailable(record: &Value, live_pane: bool) -> Option<&'static str> {
    if !AGENTS.contains(&string(record, "agent")) || matches!(string(record, "agent"), "qwen" | "hermes" | "cursor") {
        return Some("This provider does not support session forks");
    }
    if string(record, "agent") == "agy" {
        return Some("Forking is not yet supported for Google Antigravity");
    }
    if !confirmed_conversation(record, live_pane) || !string(record, "error").is_empty() {
        return Some("Wait for a confirmed conversation before forking");
    }
    if live_pane && (!telemetry::fork_settled(record) || pause_active(record)) {
        return Some("Wait for Ready before forking the saved context");
    }
    // Kimi's external fork utility requires the source instance lock closed;
    // Ready only means the turn finished. Pause remains a separate user action.
    if live_pane && string(record, "agent") == "kimi" {
        return Some("Pause or close this Kimi session before forking its saved context");
    }
    if record.get("model_server").is_some() {
        return Some("Start a new session from Model servers instead of forking this preview session");
    }
    if record.get("claude_gateway").is_some() {
        return Some("Start a new OmniRoute test session from Settings");
    }
    if record["base"].as_array().is_none() {
        return Some("Saved launch arguments are unavailable");
    }
    None
}

fn check_source(
    record: &Value,
    snapshot: &Snapshot,
    live_pane: bool,
    observe: bool,
) -> Result<Option<Value>> {
    if live_pane && (!matches(record, panes_of(snapshot, record)) || !process_alive(record)) {
        return Err("source process no longer matches its tracked session".into());
    }
    if let Some(reason) = unavailable(record, live_pane) {
        return Err(reason.into());
    }
    if !live_pane {
        return Ok(None);
    }
    if observe {
        return input::observe_fork(record).map(Some);
    }
    input::checked_fork(string(record, "name"), string(record, "run_id"),
                        string(record, "conversation_id")).map(Some)
}

fn check_background_work(live_source: Option<&Value>) -> Result<()> {
    if live_source.is_some_and(|current| processes::any_live(current, None)) {
        return Err("Wait for background work to finish before forking the saved context".into());
    }
    Ok(())
}

/// A live, native Codex restore may wait for its first turn before emitting
/// SessionStart. Only a continued Keep Switch can use this proof.
pub(super) struct RestoredSource {
    archive: Value,
}

impl RestoredSource {
    pub(super) fn capture(record: &Value, selected: &Value) -> Result<Self> {
        if record["restore_archive_id"] != selected["restore_archive_id"]
            || record["transcript"] != selected["transcript"]
        {
            return Err("archive restore source changed; refresh before switching".into());
        }
        Ok(Self { archive: Self::archive(record)? })
    }

    fn archive(record: &Value) -> Result<Value> {
        if !resume_input::pending(record) {
            return Err("wait for a confirmed conversation before switching".into());
        }
        // Clear can release Root after Enter and keep the original archive
        // binding until its successor is confirmed. An empty prompt in that
        // interval cannot identify the original conversation for Switch.
        if record.get("clear_context_request").is_some()
            || clear_context::awaiting_start(record)
            || clear_context::cleanup_pending(record)
        {
            return Err("Wait for the outstanding Clear to settle before switching".into());
        }
        let archive = archive::restore_source(record)
            .map_err(|_| "archive restore source is unavailable or changed; refresh before switching")?;
        if archive["transcript"] != record["transcript"]
            || archive["session_id"] != record["session_id"]
            || archive["run_id"] == record["run_id"]
        {
            return Err("archive restore source changed; refresh before switching".into());
        }
        Ok(archive)
    }

    fn check(&self, record: &Value, live_pane: bool) -> Result<Value> {
        terminating::check_mutation(record)?;
        if !live_pane || Self::archive(record)? != self.archive {
            return Err("archive restore source changed; refresh before switching".into());
        }
        if telemetry::work_remains(record) {
            return Err("Wait for Ready before switching the saved context".into());
        }
        input::observe_restored_switch(record)
    }
}

/// A continuing Switch uses the same source admission before it changes the binding.
pub(super) fn switch_preflight(
    record: &Value,
    snapshot: &Snapshot,
    live_pane: bool,
    restored: Option<&RestoredSource>,
) -> Result<()> {
    terminating::check_mutation(record)?;
    let live_source = match restored {
        Some(proof) => Some(proof.check(record, live_pane)?),
        None => check_source(record, snapshot, live_pane, true)?,
    };
    check_background_work(live_source.as_ref())?;
    recipes::verify_history(record, false)?;
    fork_argv(record, None)?;
    Ok(())
}

pub(super) fn summary(record: &Value, live_pane: bool) -> Value {
    let reason = unavailable(record, live_pane).unwrap_or("");
    json!({"fork_supported":reason.is_empty(),"fork_reason":reason,
        "fork_parent_id":record.get("fork_parent_id").unwrap_or(&Value::Null),
        "fork_source_name":record.get("fork_source_name").unwrap_or(&Value::Null)})
}

/// A live session's summary while a chooser that only the terminal shows
/// waits for an answer. Its saved record stays idle, but the fork's
/// `input::checked_fork` refuses the chooser, so the fork and the listed fork
/// action wait for it. An earlier reason keeps its precedence.
pub(super) fn wait_for_chooser(output: &mut Value, reason: &str) {
    if output["fork_supported"] != true {
        return;
    }
    output["fork_supported"] = json!(false);
    output["fork_reason"] = json!(reason);
    if let Some(actions) = output["allowed_actions"].as_array_mut() {
        actions.retain(|action| action != "fork");
    }
    if let Some(reasons) = output["action_reasons"].as_object_mut() {
        reasons.insert("fork".into(), json!(reason));
    }
}

/// The session's explicit per-launch permission choice, if any. Account
/// defaults are deliberately absent from this field.
fn permission_override(record: &Value) -> Option<String> {
    record["permission_override"]
        .as_str()
        .filter(|mode| !mode.is_empty())
        .map(str::to_owned)
}

fn fork_argv(record: &Value, new_id: Option<&str>) -> Result<Vec<String>> {
    let agent = string(record, "agent");
    let mut argv = recipes::resume_argv(
        agent,
        &recipes::argv(record)?,
        new_id.unwrap_or_else(|| string(record, "conversation_id")),
    )?;
    match agent {
        "codex" => { let program = crate::project_launcher::program_words(&argv); argv[program] = "fork".into(); },
        "claude" => argv.push("--fork-session".into()),
        "kimi" => {}
        _ => return Err("this provider does not support session forks".into()),
    }
    Ok(argv)
}

fn token(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 200
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
}

fn parse_kimi_id(text: &str, parent: &str) -> Result<String> {
    let values: Vec<_> = text
        .lines()
        .filter_map(|line| line.strip_prefix("Forked to "))
        .filter_map(|line| line.split_whitespace().next())
        .collect();
    match values.as_slice() {
        [id] if token(id) && *id != parent => Ok((*id).into()),
        _ => Err(
            "Kimi did not return a distinct fork ID; inspect its session list before retrying"
                .into(),
        ),
    }
}

fn kimi_fork(record: &Value) -> Result<String> {
    // Use the native CLI, not a launcher script whose behavior might wrap an
    // interactive agent. The exact home and source ID bind the source history.
    let mut command = Command::new("kimi");
    command
        .args(["fork", string(record, "conversation_id"), "--yes"])
        .current_dir(string(record, "launch_dir"));
    if string(record, "agent_home").is_empty() {
        command.env_remove("KIMI_CODE_HOME");
    } else {
        command.env("KIMI_CODE_HOME", string(record, "agent_home"));
    }
    for key in [
        "HGS_SESSION",
        "HGS_SESSION_ID",
        launch_identity::DECLARATION,
        "HGS_RESUME_SESSION_ID",
        "HGS_RUN_ID",
        "HGS_AGENT",
        "HGS_REQUESTED_ID",
        "HGS_EXPECTED_ID",
    ] {
        command.env_remove(key);
    }
    let output = recipes::output_timeout(&mut command, Duration::from_secs(30))?;
    if !output.status.success() {
        return Err(format!(
            "Kimi fork failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    parse_kimi_id(
        &String::from_utf8_lossy(&output.stdout),
        string(record, "conversation_id"),
    )
}

pub(super) fn choose_name(
    source: &str,
    tag: Option<&str>,
    occupied: &std::collections::BTreeSet<String>,
) -> Result<String> {
    let parts: Vec<_> = source.splitn(3, '/').collect();
    if parts.len() < 2
        || parts
            .iter()
            .any(|s| s.is_empty() || s.contains([':', '.']) || s.chars().any(char::is_control))
    {
        return Err("source session has an invalid name".into());
    }
    let prefix = format!("{}/{}/", parts[0], parts[1]);
    if let Some(tag) = tag {
        if tag.is_empty()
            || tag.len() > 120
            || tag.trim() != tag
            || tag.contains(['/', ':', '.'])
            || tag.chars().any(char::is_control)
        {
            return Err("fork name must be a nonempty tag without '/', ':', '.', control characters or surrounding whitespace".into());
        }
        if let Some(problem) = zerus_client_core::actions::tag_problem(tag) {
            return Err(problem.into());
        }
        // A name is a label: one a live or saved session uses gets the first
        // free `-2`, `-3`… instead of failing the fork.
        return free(&format!("{prefix}{tag}"), occupied);
    }
    let source_tag = parts.get(2).copied().unwrap_or("session");
    let base = if zerus_client_core::actions::tag_problem(source_tag).is_none() {
        format!("{source_tag}-fork")
    } else {
        "fork".to_owned()
    };
    free(&format!("{prefix}{base}"), occupied)
}

/// `name`, or `name-2`, `name-3`… while a live or saved session uses it.
fn free(name: &str, occupied: &std::collections::BTreeSet<String>) -> Result<String> {
    for suffix in 1..10000 {
        let candidate = if suffix == 1 {
            name.to_owned()
        } else {
            format!("{name}-{suffix}")
        };
        if !occupied.contains(&candidate) {
            return Ok(candidate);
        }
    }
    Err("could not find an unused fork name".into())
}

pub(super) fn start(
    name: &str,
    tag: Option<&str>,
    archive_id: Option<&str>,
    expected_run: Option<&str>,
    expected_conversation: Option<&str>,
    dry: bool,
) -> Result<String> {
    start_scoped(name,tag,archive_id,expected_run,expected_conversation,dry,None)
}

pub(super) fn start_scoped(
    name: &str,
    tag: Option<&str>,
    archive_id: Option<&str>,
    expected_run: Option<&str>,
    expected_conversation: Option<&str>,
    dry: bool,
    scope: Option<&session_action::Scope>,
) -> Result<String> {
    start_in(name, tag, archive_id, expected_run, expected_conversation, dry, scope, None)
        .map(|started| started.name)
}

/// Another account of the session's agent a switch continues the
/// conversation in: its ID, and the home its launch records ("" for the
/// native default). The conversation is already copied into its profile.
pub(super) struct Account {
    pub id: String,
    pub recorded_home: String,
}

pub(super) struct Switch<'a> {
    pub account: &'a Account,
    pub project: &'a crate::swarm::SwitchProject,
    pub transfer: &'a switch::transfer::Prepared,
    pub restored: Option<&'a RestoredSource>,
    pub creation: bool,
    pub archive_stage: Option<(&'a str, &'a session_action::Scope)>,
    #[cfg(target_os = "linux")]
    pub handoff: Option<(&'a mut switch::handoff::Handoff, &'a Value, &'a str)>,
}

pub(super) struct Started {
    pub name: String,
    #[cfg(target_os = "linux")]
    pub target: Option<switch::startup::Target>,
}

/// A switch's native fork of `name`'s conversation `conversation`, started
/// with `account` instead of the source's own; it prints nothing.
pub(super) fn start_in_account(
    name: &str,
    tag: &str,
    archive_id: Option<&str>,
    run: &str,
    conversation: &str,
    switch: Switch<'_>,
) -> Result<Started> {
    let scope = switch.archive_stage.map(|(_, scope)| scope);
    start_in(name, Some(tag), archive_id, Some(run), Some(conversation), false, scope, Some(switch))
}

#[allow(clippy::too_many_arguments)]
fn start_in(
    name: &str,
    tag: Option<&str>,
    archive_id: Option<&str>,
    expected_run: Option<&str>,
    expected_conversation: Option<&str>,
    dry: bool,
    scope: Option<&session_action::Scope>,
    switch: Option<Switch<'_>>,
) -> Result<Started> {
    #[cfg(target_os = "linux")]
    let mut switch = switch;
    let account = switch.as_ref().map(|switch| switch.account);
    if archive_id.is_none() && dsh::exists(name) {
        if account.is_some() {
            return Err("this agent cannot continue its conversation with another account".into());
        }
        return dsh::fork(name, tag, expected_run, expected_conversation, dry, scope).map(|name| Started {
            name,
            #[cfg(target_os = "linux")]
            target: None,
        });
    }
    // Read-only capability I/O stays outside the shared state writer. The
    // resulting mode is frozen for the original operation below.
    let executable = runner_executable()?;
    let creation = switch
        .as_ref()
        .map_or_else(launch_identity::writer_enabled_here, |switch| {
            switch.creation
        });
    if creation && !dry {
        launch_identity::helper::require_creation(&executable)?;
    }
    let helper = if dry || creation {
        None
    } else {
        Some(launch_identity::helper::Observed::probe(&executable))
    };
    let _guard = lock(None)?;
    if creation && !launch_identity::writer_enabled_here() {
        return Err(launch_identity::WRITER_CLOSED.into());
    }
    let source = if archive_id.is_none() { Some(source::Selected::capture(name)?) } else { None };
    let record = if let Some(id) = archive_id {
        archive::read_archive(name, id)?
    } else {
        read(name)?
    };
    terminating::check_mutation(&record)?;
    #[cfg(unix)]
    if creation {
        storage::owner_transfer::refuse_pending(&record)?;
    }
    if let Some(scope)=scope {scope.check(&record)?;}
    if expected_run.is_some_and(|id| id != string(&record, "run_id"))
        || expected_conversation.is_some_and(|id| id != string(&record, "conversation_id"))
    {
        return Err(SOURCE_CHANGED.into());
    }
    let snapshot = live()?;
    let live_pane = archive_id.is_none() && terminal_live(&snapshot, &record)?;
    let restored = switch.as_ref().and_then(|switch| switch.restored);
    let live_source = match restored {
        Some(proof) => Some(proof.check(&record, live_pane)?),
        None => check_source(&record, &snapshot, live_pane, dry || switch.is_some())?,
    };
    // Availability keeps its ordinary current projections. Prepare only from
    // the original raw frame; never fingerprint those derived observations.
    let archived = if source.is_none() { Some(record) } else { drop(record); None };
    let record = source.as_ref().map(source::Selected::record).or(archived.as_ref()).unwrap();
    recipes::verify_history(record, archive_id.is_some())?;
    if !Path::new(string(record, "launch_dir")).is_dir() {
        return Err("the source working directory is missing".into());
    }
    // A switch's fork runs in the target account's profile, with the source's
    // own recipe, so its model, permissions and folder stay as they were.
    let moved;
    let record = match account {
        Some(_) if !matches!(string(record, "agent"), "claude" | "codex") => {
            return Err("this agent cannot continue its conversation with another account".into());
        }
        Some(account) => {
            let mut copy = record.clone();
            copy["account_id"] = json!(account.id);
            copy["agent_home"] = if account.recorded_home.is_empty() { Value::Null } else { json!(account.recorded_home) };
            moved = copy;
            &moved
        }
        None => record,
    };
    // Keep the requested label when its new identity can be published.
    // Otherwise the legacy fork chooses a free suffix among live and saved rows.
    let target = if creation {
        choose_name(name, tag, &Default::default())?
    } else {
        let mut occupied: std::collections::BTreeSet<String> = snapshot.keys().cloned().collect();
        for record in records()? {
            occupied.insert(string(&record, "name").into());
        }
        choose_name(name, tag, &occupied)?
    };
    if switch.as_ref().and_then(|switch| switch.archive_stage)
        .is_some_and(|(expected, _)| target != expected)
    {
        return Err("The Switch staging name is occupied; the original was kept".into());
    }
    // Allocate before either the native Kimi fork or terminal spawn. The
    // launch environment carries this exact identity into its own bootstrap.
    let allocation=launch_identity::Allocation::fresh();
    let observe_startup = cfg!(target_os = "linux") && account.is_some()
        && archive_id.is_none() && record["agent"] == "codex";
    let (terminal, count) = if creation {
        let layout =
            launch_identity::Layout::for_creation(&target, snapshot.contains_key(&target))?;
        let terminal = if layout == launch_identity::Layout::Id {
            launch_identity::terminal_for_id(&target, &allocation, &snapshot)?
        } else {
            target.clone()
        };
        (terminal, layout.count(&allocation))
    } else {
        let count = match &helper {
            Some(helper) if observe_startup => {
                helper.saved_count(allocation.session(), allocation.run())?
            }
            Some(helper) => helper.count(allocation.session(), allocation.run(), 0)?,
            None => "0".into(),
        };
        (target.clone(), count)
    };
    let agent = string(record, "agent").to_owned();
    // Check the saved recipe before the only operation that can create history.
    fork_argv(record, None)?;
    let new_id = if agent == "kimi" {
        if dry {
            Some("NEW_KIMI_FORK_ID".to_owned())
        } else {
            if let Some(source) = &source { source.check(name)?; }
            if let Some(scope)=scope {scope.changing();}
            Some(kimi_fork(record)?)
        }
    } else {
        None
    };
    let kept = |error| source::kept(error, new_id.as_deref().filter(|_| !dry));
    let argv = fork_argv(record, new_id.as_deref()).map_err(kept)?;
    let hint_environment = crate::config::agent_hint_environment(&agent);
    let launch = storage::supervisor_command_with_count(
        record, &executable, argv, &hint_environment, &count,
    );
    let new_run=allocation.run().to_owned();
    let lineage = journal::fork_lineage(record);
    let mut environment = BTreeMap::from([
        ("HGS_SESSION", target.clone()),
        ("HGS_TERMINAL_NAME", terminal.clone()),
        ("HGS_AGENT", agent.clone()),
        (
            "HGS_STATE_DIR",
            absolute_root().map_err(kept)?.to_string_lossy().into_owned(),
        ),
        ("HGS_EXECUTABLE", executable),
        ("HGS_RUN_ID", new_run.clone()),
        ("HGS_RESUME_SESSION_ID", String::new()),
        ("HGS_EXPECTED_ID", String::new()),
        ("HGS_REQUESTED_ID", new_id.clone().unwrap_or_default()),
        ("HGS_ARCHIVE_ID", String::new()),
        ("HGS_FRESH", "1".into()),
        ("HGS_FRESH_REPLACES", String::new()),
        (
            "HGS_FORK_PARENT_ID",
            string(record, "conversation_id").into(),
        ),
        ("HGS_FORK_SOURCE_NAME", name.into()),
        ("HGS_FORK_SOURCE_SESSION_ID", string(record, "session_id").into()),
        // The archived source's own identity, so the fork can inherit its project.
        ("HGS_FORK_SOURCE_ARCHIVE", archive_id.unwrap_or_default().into()),
        // The source history the fork's Activity shows (zerus-b4qk).
        ("HGS_FORK_LINEAGE", lineage.clone()),
        // The labels its sources had, where a journal is not one (P2b).
        (
            "HGS_FORK_LINEAGE_LABELS",
            journal::fork_lineage_labels(record, &lineage),
        ),
        (agent_hint::FORK_REVISION_ENV, agent_hint::fork_revision(record)),
        // A fork an agent runs is also that agent's child (zerus-sa9qn.2).
        (parent_link::ENV, parent_link::launcher_value().map_err(kept)?),
        ("HGS_TRACKING", "1".into()),
        (
            "HGS_CLIENT",
            nonempty_env("HGS_CLIENT").unwrap_or_else(|| "local".into()),
        ),
    ]);
    if let Some(switch) = &switch {
        environment.insert(crate::swarm::SWITCH_PROJECT_ENV, switch.project.encode());
    }
    environment.extend(if creation {
        allocation.environment()
    } else {
        helper.as_ref().map_or_else(
            || allocation.environment(),
            |helper| helper.environment(&allocation),
        )
    });
    for key in ["CLAUDE_CONFIG_DIR", "CODEX_HOME", "KIMI_CODE_HOME", "QWEN_HOME", "HERMES_HOME"] {
        environment.insert(key, String::new());
    }
    // A fork keeps the parent's explicit per-launch permission choice; the
    // account default remains dynamic when no override was stored.
    if let Some(mode) = permission_override(record) {
        environment.insert("HGS_PERMISSION_MODE", mode);
    }
    environment.insert(home_var(&agent).map_err(kept)?, string(record, "agent_home").into());
    let spec = backend::LaunchSpec {
        name: terminal,
        cwd: string(record, "launch_dir").into(),
        env: environment
            .into_iter()
            .map(|(key, value)| format!("{key}={value}"))
            .chain(account_variables(record))
            .chain(hint_environment)
            .collect(),
        command: launch,
        detached: true,
    };
    let parent_conversation = string(record, "conversation_id").to_owned();
    #[cfg(target_os = "linux")]
    let startup_target = account.filter(|_| observe_startup).map(|account| {
        switch::startup::Target {
            name: target.clone(),
            session: allocation.session().to_owned(),
            run: new_run.clone(),
            parent: parent_conversation.clone(),
            account: account.id.clone(),
            home: account.recorded_home.clone(),
        }
    });
    #[cfg(target_os = "linux")]
    if let Some((handoff, intent, final_name)) = switch.as_mut().and_then(|s| s.handoff.as_mut()) {
        let target = startup_target.as_ref().ok_or("Target readiness is unavailable")?;
        handoff.reserve(record, intent, final_name, target)?;
    }
    let source = source.map(source::Selected::into_fence);
    if let Some(source) = &source {
        source.check(name).map_err(kept)?;
    }
    check_background_work(live_source.as_ref())?;
    if dry {
        if agent == "kimi" {
            println!(
                "{}",
                join_command(&[
                    "kimi".into(),
                    "fork".into(),
                    parent_conversation,
                    "--yes".into()
                ])
            );
        }
        println!("{}", backend::current().describe(&backend::DryRun::Start(&spec)));
    } else {
        // A live agent can start a job while history is being staged, even
        // under Root. Refuse while only the private staging file exists.
        let copied = switch.as_ref().map(|switch| {
            switch::transfer::copy(switch.transfer, || {
                if let Some(proof) = restored {
                    if let Some(source) = &source {
                        source.check(name)?;
                    }
                    let current = read(name)?;
                    let live_pane = terminal_live(&live()?, &current)?;
                    let current = proof.check(&current, live_pane)?;
                    return check_background_work(Some(&current));
                }
                check_background_work(live_source.as_ref())
            })
        }).transpose()?;
        #[cfg(target_os = "linux")]
        if let Some((handoff, _, _)) = switch.as_mut().and_then(|s| s.handoff.as_mut()) {
            handoff.admit(copied.as_ref().ok_or("Switch copy proof is unavailable")?)?;
        }
        if let Some(scope)=scope {scope.changing();}
        let launched = backend::current().start(&spec);
        #[cfg(target_os = "linux")]
        if let Some(target) = startup_target {
            // Terminal admission can be indeterminate. Retain the copy and
            // observe this one allocation once the supervisor can take Root.
            return Ok(Started { name: target.name.clone(), target: Some(target) });
        }
        if let Err(error) = launched {
            if let Some(copied) = copied {
                copied.remove_own();
            }
            return Err(kept(error));
        } else if scope.is_none() && account.is_none() {println!("hgs: forked {name} as {target}");}
        if let (Some(scope),Some(id))=(scope,new_id.as_deref()) {scope.result(&target,&new_run,id,None);}
    }
    Ok(Started {
        name: target,
        #[cfg(target_os = "linux")]
        target: None,
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn new_session_tags_reject_shell_syntax() {
        let used = Default::default();
        for tag in ["bad$tag", "bad;tag", "bad\u{200b}tag"] {
            assert!(choose_name("codex/project/old$tag", Some(tag), &used).is_err());
        }
        assert_eq!(choose_name("codex/project/old$tag", Some("safe name"), &used).unwrap(), "codex/project/safe name");
        assert_eq!(choose_name("codex/project/old$tag", None, &used).unwrap(), "codex/project/fork");
    }
    use super::*;
    #[test]
    fn powershell_codex_fork_replaces_the_agent_selector_only() {
        let prefix = [r"C:\PowerShell\pwsh.exe", "-NoLogo", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", r"C:\p\run_codex.ps1"].map(str::to_owned).to_vec();
        let base = [prefix.clone(), vec!["resume".into(), "old".into(), "--model".into(), "model-name".into(), "original prompt".into()]].concat();
        let record = json!({"agent":"codex","base":base,"conversation_id":"parent"});
        let fork = fork_argv(&record, None).unwrap();
        assert_eq!(&fork[..7], prefix.as_slice());
        assert_eq!(&fork[7..], ["fork", "parent", "--model", "model-name"]);
    }
    #[test]
    fn live_forks_keep_ready_and_provider_instance_requirements() {
        let mut stale = telemetry::stale_hook_child();
        stale["base"] = json!(["kimi"]);
        assert_eq!(
            unavailable(&stale, true),
            Some("Pause or close this Kimi session before forking its saved context")
        );
        for (case, mut record) in telemetry::remaining_work() {
            record["base"] = json!(["kimi"]);
            assert_eq!(unavailable(&record, true), Some("Wait for Ready before forking the saved context"), "{case}");
            // A stopped session forks its saved context.
            assert_eq!(unavailable(&record, false), None, "{case}");
        }
    }
    #[test]
    fn a_terminal_chooser_keeps_earlier_fork_reasons() {
        let reason = "Wait until the agent's question is answered";
        let mut stale = telemetry::stale_hook_child();
        stale["base"] = json!(["kimi"]);
        // A supported live provider exercises chooser suppression. Kimi's
        // earlier closed-instance requirement must keep its own reason.
        let mut kimi = summary(&stale, true);
        wait_for_chooser(&mut kimi, reason);
        assert_eq!(kimi, summary(&stale, true));
        stale = json!({
            "agent": "codex",
            "conversation_id": "conversation",
            "base": ["codex"],
            "activity": "idle",
            "phase": "idle",
            "main_done": true
        });
        let mut output = summary(&stale, true);
        output["allowed_actions"] = json!(["rename", "fork"]);
        output["action_reasons"] = json!({});
        wait_for_chooser(&mut output, reason);
        assert_eq!((&output["fork_supported"], &output["fork_reason"]), (&json!(false), &json!(reason)));
        assert_eq!(output["allowed_actions"], json!(["rename"]));
        assert_eq!(output["action_reasons"], json!({"fork": reason}));
        // A trust or update panel before the first message: the conversation
        // is unconfirmed, which stays the reason.
        stale["conversation_id"] = json!("");
        let mut output = summary(&stale, true);
        wait_for_chooser(&mut output, reason);
        assert_eq!(output, summary(&stale, true));
        assert_eq!(output["fork_reason"], "Wait for a confirmed conversation before forking");
    }
    #[test]
    fn forks_keep_only_explicit_permission_overrides() {
        let record = json!({"permission_override":"native:{\"mode\":\"acceptEdits\"}"});
        assert_eq!(permission_override(&record).as_deref(), Some("native:{\"mode\":\"acceptEdits\"}"));
        assert_eq!(permission_override(&json!({})), None);
        assert_eq!(permission_override(&json!({"permission_override":""})), None);
    }

    #[test]
    fn forks_use_exact_parent_and_preserve_safe_launch_options() {
        let record = |agent, base| json!({"agent":agent,"base":base,"conversation_id":"parent"});
        assert_eq!(
            fork_argv(
                &record(
                    "codex",
                    json!([
                        "codex",
                        "resume",
                        "old",
                        "-m",
                        "gpt-6-astra",
                        "prompt must not replay"
                    ])
                ),
                None
            )
            .unwrap(),
            vec!["codex", "fork", "parent", "-m", "gpt-6-astra"]
        );
        assert_eq!(
            fork_argv(
                &record(
                    "claude",
                    json!(["claude", "--resume", "old", "--effort", "high"])
                ),
                None
            )
            .unwrap(),
            vec![
                "claude",
                "--resume",
                "parent",
                "--effort",
                "high",
                "--fork-session"
            ]
        );
        assert_eq!(
            fork_argv(
                &record("kimi", json!(["kimi", "--session", "old", "--plan"])),
                Some("new")
            )
            .unwrap(),
            vec!["kimi", "--session", "new", "--plan"]
        );
    }
    #[test]
    fn unique_names_and_distinct_kimi_ids() {
        let used = [
            "codex/project/work-fork".into(),
            "codex/project/work-fork-2".into(),
        ]
        .into_iter()
        .collect();
        assert_eq!(
            choose_name("codex/project/work", None, &used).unwrap(),
            "codex/project/work-fork-3"
        );
        assert_eq!(
            choose_name("codex/project/work", Some("work-fork"), &used).unwrap(),
            "codex/project/work-fork-3"
        );
        assert_eq!(
            choose_name("codex/project/work", Some("other"), &used).unwrap(),
            "codex/project/other"
        );
        assert!(choose_name("codex/project/work", Some("../bad"), &used).is_err());
        assert_eq!(
            parse_kimi_id(
                "Forked to session_new (\"title\") in 20ms\n",
                "session_parent"
            )
            .unwrap(),
            "session_new"
        );
        assert!(parse_kimi_id("Forked to session_parent in 1ms", "session_parent").is_err());
        assert!(parse_kimi_id("random output", "session_parent").is_err());
    }

    #[test]
    fn a_completed_codex_failure_forks_and_a_busy_turn_does_not() {
        let temp = tempfile::tempdir().unwrap();
        let conversation = uuid::Uuid::new_v4().to_string();
        let path = temp.path().join(format!("rollout-{conversation}.jsonl"));
        let header = json!({"type":"session_meta","payload":{"id":conversation}});
        let failure = json!({"type":"event_msg","timestamp":"1970-01-01T00:01:40Z",
            "payload":{"type":"task_complete","turn_id":"failed-turn","message":"You've hit your usage limit",
                "error":{"message":"You've hit your usage limit"}}});
        std::fs::write(&path, format!("{header}\n{failure}\n")).unwrap();
        let record = json!({"agent":"codex","conversation_id":conversation,"transcript":path,
            "turn_started":90.0,"last_main_progress_at":90.0,"phase":"error","activity":"attention",
            "main_done":true,"active_tools":{},"subagents":{},"base":["codex"],"expected_id":"","error":""});
        // The usage-limit turn forks: neither the confirmed-conversation nor
        // the Ready check refuses.
        assert_eq!(unavailable(&record, true), None);
        // A genuinely busy turn still refuses.
        let mut busy = record.clone();
        busy["phase"] = json!("working");
        busy["activity"] = json!("busy");
        busy["active_tools"] = json!({"a":{"name":"Bash","started":1.0}});
        busy["last_main_progress_at"] = json!(101.0);
        assert_eq!(
            unavailable(&busy, true),
            Some("Wait for Ready before forking the saved context")
        );
    }
}
