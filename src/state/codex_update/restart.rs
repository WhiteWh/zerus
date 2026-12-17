//! A startup update consumes its native process before SessionStart. Keep the
//! original supervisor, pane and launch arguments. No second creation request,
//! reconstructed command, watchdog, or restart authority survives that owner.
use super::*;

pub(in crate::state) const INSTALLING: &str = "Updating Codex";

/// Raw Enter in Zerus Terminal has no question receipt. Only arm it when
/// Update now itself is selected on a complete, supported picker.
pub(in crate::state) fn enter(record: &Value) -> Option<&'static str> {
    if !record["codex_update_restart"].is_boolean()
        || !eligible(record)
        || record.get("codex_update_wait").is_some()
    {
        return None;
    }
    let panel = parse(&kimi_tui_choice::capture(record).ok()?)?;
    (panel.selected == 0).then_some(panel.command)
}

/// Caller holds the state lock. Keep only the reviewed command index. Never
/// retain a launcher screen (it may contain a password prompt or other data).
pub(in crate::state) fn remember(record: &Value, command: &str) -> Result<()> {
    let Some(index) = COMMANDS.iter().position(|candidate| *candidate == command) else {
        return Ok(());
    };
    let Some(mut current) = read_run(string(record, "name"), string(record, "run_id"))? else {
        return Ok(());
    };
    if ["session_id", "pid", "process_start", "pane", "supervisor"]
        .iter()
        .all(|k| current[*k] == record[*k])
        && current["codex_update_restart"].is_boolean()
        && eligible(&current)
        && !terminating::pending(&current)
        && current.get("codex_update_wait").is_none()
    {
        current["codex_installer"] = json!(index);
        write(&mut current)?;
    }
    Ok(())
}

pub(in crate::state) fn updating(record: &Value) -> bool {
    eligible(record)
        && record.get("codex_update_wait").is_none()
        && record["codex_installer"].is_u64()
}

pub(super) fn question(record: &Value) -> Option<Value> {
    let wait = record.get("codex_update_wait")?;
    let nonce = wait["nonce"].as_str()?;
    if wait.get("choice").is_some()
        || !eligible(record)
        || record["pid"] != record["supervisor"]["pid"]
        || record["process_start"] != record["supervisor"]["start"]
        || !process_alive(record)
        || !matches(record, panes_of(&live().ok()?, record))
    {
        return None;
    }
    let hash = format!(
        "{:x}",
        Sha256::digest(
            json!([
                "codex-restart",
                record["session_id"],
                record["run_id"],
                record["pane"],
                record["supervisor"],
                record["launch_dir"],
                record["account_id"],
                nonce
            ])
            .to_string()
        )
    );
    let reason = if wait["confirmed"] == true {
        "Codex updated again. Automatic restart has already been used for this launch."
    } else {
        "Zerus could not confirm the update. Check the installer output in Terminal."
    };
    Some(json!({
        "question_id":format!("codex-update:{hash}"),"question_hash":hash,
        "run_id":record["run_id"],"conversation_id":record["conversation_id"],
        "tool_call_id":"codex_update_restart","agent_id":"main","created_at":wait["at"],
        "source":"codex_update","can_answer":true,"answer_transport":"codex_tui","answer_unavailable_reason":"",
        "questions":[{"id":"codex_update","header":"Codex update","question":"Start Codex again?",
            "body":reason,"multi_select":false,"allow_other":false,
            "options":[{"id":"restart","label":"Start again","description":"Keep this session, folder and account. No message will be sent."},
                       {"id":"close","label":"Close","description":"End this launch and keep the working folder."}]}]
    }))
}

pub(super) fn available(record: &Value, asked: &Value) -> Result<()> {
    if question(record).is_some_and(|q| q["question_hash"] == asked["question_hash"]) {
        Ok(())
    } else {
        Err("The Codex restart choice changed. Refresh Activity.".into())
    }
}

pub(super) fn decide(record: &Value, asked: &Value, choice: &str) -> Result<()> {
    if !matches!(choice, "restart" | "close") {
        return Err("Choose whether to start Codex again.".into());
    }
    let _guard = lock(None)?;
    let mut current = kimi_tui_choice::identity_record(record)?;
    available(&current, asked)?;
    current["codex_update_wait"]["choice"] = json!(choice);
    write(&mut current).map_err(|error| format!("delivery uncertain: {error}"))
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod owner;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(in crate::state) use owner::{after_exit, prepare};
