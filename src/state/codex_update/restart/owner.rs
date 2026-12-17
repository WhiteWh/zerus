//! Unix tmux keeps the pane alive while the supervisor owns it. Decide only
//! after the child has been reaped. The host-backed console drains later.
use super::*;
use crate::platform::ExitInfo;
use std::process::ExitStatus;

const RESTART_NOTICE: &str = "hgs: Restarting Codex in this session.";
const SUCCESS: &str = "🎉 Update ran successfully! Please restart Codex.";

fn fresh(record: &Value) -> bool {
    record["agent"] == "codex"
        && lifecycle::unconfirmed_fresh(record)
        && record["transcript"].is_null()
        && ![
            "restore_archive_id",
            "pausing",
            "original_owner",
            "launch_prompt",
            "exit_code",
        ]
        .iter()
        .any(|key| record.get(*key).is_some_and(|v| !v.is_null()))
        && record["paused"] != true
        && !terminating::pending(record)
        && !telemetry::work_remains(record)
        && !input::send_in_flight(record)
}

/// Only a supervisor running this protocol advertises the capability. False
/// means the automatic attempt was consumed, manual restart is still possible.
pub(in crate::state) fn prepare(record: &mut Value) {
    if fresh(record) && record.get("codex_update_restart").is_none() {
        record["codex_update_restart"] = json!(true);
    }
}

fn confirmed(screen: &str, command: &str, success: bool) -> bool {
    // A clipped or quoted line is insufficient. Support wrapped native output.
    let Some((before, footer)) = screen.rsplit_once('🎉') else {
        return false;
    };
    success
        && before
            .rsplit('\n')
            .next()
            .is_some_and(|line| line.trim().is_empty())
        && compact(footer) == compact(SUCCESS.trim_start_matches('🎉'))
        && installing(before, command)
}

fn same_launch(original: &Value, current: &Value) -> bool {
    [
        "agent",
        "session_id",
        "launch_id",
        "run_id",
        "pane",
        "supervisor",
        "startup_kind",
        "account_id",
        "agent_home",
        "launch_dir",
        "base",
        "worktree_owner",
        "codex_update_restart",
    ]
    .iter()
    .all(|key| original[*key] == current[*key])
}

fn check(original: &Value, current: &Value, wait: Option<&str>) -> Result<()> {
    let mut launch = current.clone();
    if let Some(nonce) = wait {
        if current["codex_update_wait"]["nonce"] != nonce
            || current["pid"] != original["supervisor"]["pid"]
            || current["process_start"] != original["supervisor"]["start"]
        {
            return Err("Codex restart choice changed".into());
        }
        // While awaiting a choice the supervisor is the only live owner.
        launch["pid"] = original["pid"].clone();
        launch["process_start"] = original["process_start"].clone();
    } else if current.get("codex_update_wait").is_some() {
        return Err("Codex restart already pending".into());
    }
    if supervisor::shutdown_requested()
        || !same_launch(original, current)
        || launch["pid"] != original["pid"]
        || launch["process_start"] != original["process_start"]
        || !fresh(&launch)
        || !matches(current, panes_of(&live()?, current))
        || std::env::current_dir().ok().as_deref()
            != Some(std::path::Path::new(string(current, "launch_dir")))
    {
        return Err("Session changed before Codex could restart".into());
    }
    Ok(())
}

enum Action {
    End,
    Restart(u64),
    Wait(String),
}

fn observe(original: &Value, status: ExitStatus) -> Result<Action> {
    let run = string(original, "run_id");
    // A very fast installer may finish while the answer command is still
    // recording its receipt. Use the same lock order as hgs answer.
    let _answers = lock(Some(&questions::answer_lock(run)?))?;
    let _guard = lock(None)?;
    let Some(mut current) = read_own_run(string(original, "name"), run)? else {
        return Ok(Action::End);
    };
    if !fresh(&current) || ExitInfo::of(status).signal.is_some() || supervisor::shutdown_requested()
    {
        return Ok(Action::End);
    }
    check(original, &current, None)?;
    let command = current["codex_installer"]
        .as_u64()
        .and_then(|i| COMMANDS.get(i as usize).map(|command| (i, *command)));
    let capture = kimi_tui_choice::capture(&current).unwrap_or_default();
    let screen = capture.rsplit(RESTART_NOTICE).next().unwrap_or_default();
    // A user can also attach to tmux directly. Without a verified selection,
    // offer a choice only; a line of terminal output alone never starts a child.
    if command.is_none() && !COMMANDS.iter().any(|c| installing(screen, c)) {
        return Ok(Action::End);
    }
    let verified = command.filter(|(_, c)| confirmed(screen, c, status.success()));
    if let Some((index, _)) = verified.filter(|_| original["codex_update_restart"] == true) {
        return Ok(Action::Restart(index));
    }
    let nonce = uuid::Uuid::new_v4().to_string();
    current["codex_update_wait"] = json!({"nonce":nonce,"at":now(),"confirmed":verified.is_some()});
    current["pid"] = current["supervisor"]["pid"].clone();
    current["process_start"] = current["supervisor"]["start"].clone();
    current.as_object_mut().unwrap().remove("process_index_pin");
    write(&mut current)?;
    Ok(Action::Wait(nonce))
}

fn wait_for_choice(original: &Value, nonce: &str) -> Result<bool> {
    eprintln!("hgs: Codex exited after an update. Choose Start again or Close in Activity.");
    loop {
        if supervisor::shutdown_requested() {
            return Ok(false);
        }
        std::thread::sleep(Duration::from_millis(450));
        let Some(current) = read_own_run(string(original, "name"), string(original, "run_id"))?
        else {
            return Ok(false);
        };
        if current["codex_update_wait"]["nonce"] != nonce || terminating::pending(&current) {
            return Ok(false);
        }
        if let Some(choice) = current["codex_update_wait"]["choice"].as_str() {
            return Ok(choice == "restart");
        }
    }
}

pub(in crate::state) fn after_exit(
    mut original: Value,
    mut status: ExitStatus,
    argv: &[String],
) -> Result<i32> {
    let name = string(&original, "name").to_owned();
    let run = string(&original, "run_id").to_owned();
    loop {
        let mut pid = original["pid"].as_u64().unwrap() as u32;
        let action = observe(&original, status).unwrap_or_else(|error| {
            eprintln!("hgs: Cannot verify Codex update: {error}");
            Action::End
        });
        let restart = match &action {
            Action::End => false,
            Action::Restart(_) => true,
            Action::Wait(nonce) => {
                pid = std::process::id();
                wait_for_choice(&original, nonce).unwrap_or(false)
            }
        };
        if !restart {
            supervisor::finish(&name, &run, pid, status)?;
            return Ok(ExitInfo::of(status).exit_code());
        }
        let attempt = supervisor::spawn_checked(argv, &name, &run, None, |record| {
            let wait = match &action {
                Action::Wait(nonce) if record["codex_update_wait"]["choice"] == "restart" => {
                    Some(nonce.as_str())
                }
                Action::Restart(command)
                    if record["codex_update_restart"] == true
                        && record["codex_installer"] == *command =>
                {
                    None
                }
                _ => return Err("Codex restart is no longer available".into()),
            };
            check(&original, record, wait)?;
            record["codex_update_restart"] = json!(false);
            for key in ["codex_update_wait", "codex_installer"] {
                record.as_object_mut().unwrap().remove(key);
            }
            eprintln!("{RESTART_NOTICE}");
            Ok(())
        });
        let mut spawned = match attempt {
            Ok(child) => child,
            Err(error) => {
                supervisor::finish(&name, &run, pid, status)?;
                return Err(error);
            }
        };
        original = spawned.record;
        let _policy = parent_link::policy_activity::start(&run, spawned.child.id());
        status = supervisor::wait(&mut spawned.child)?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_complete_matching_update_can_restart() {
        let start = format!("Updating Codex via `{}`...\n", COMMANDS[0]);
        let good = format!("{start}installer output\n{SUCCESS}\n");
        assert!(confirmed(&good, COMMANDS[0], true));
        assert!(confirmed(
            &good.replace("successfully", "succes\nsfully"),
            COMMANDS[0],
            true
        ));
        assert!(!confirmed(&good, COMMANDS[0], false));
        assert!(!confirmed(&good, COMMANDS[1], true));
        assert!(!confirmed(&start, COMMANDS[0], true));
        assert!(!confirmed(SUCCESS, COMMANDS[0], true));
        assert!(!confirmed(
            &format!("{start}example: {SUCCESS}"),
            COMMANDS[0],
            true
        ));
        assert!(!confirmed(&format!("{good}failed"), COMMANDS[0], true));
    }
}
