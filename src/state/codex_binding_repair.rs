//! Explicit local recovery for an already missed clear hook. No terminal input.
use super::*;

pub(crate) fn command(args: &[String]) -> Result<i32> {
    let [
        mode,
        name,
        session,
        run,
        previous,
        clear,
        pending,
        next,
        path,
    ] = args
    else {
        return Err("Expected --check or --apply, name, session, run, old thread, clear request, pending request, new thread and transcript".into());
    };
    if !matches!(mode.as_str(), "--check" | "--apply")
        || args.iter().any(|s| s.is_empty() || s.len() > 4096)
        || !Path::new(path).is_absolute()
    {
        return Err("Invalid binding repair arguments".into());
    }
    if mode == "--apply"
        && (crate::cli::agent_caller() || backend::host::HOST.caller_session().is_some())
    {
        return Err("Apply from an owner terminal outside the agent".into());
    }
    let _guard = lock(None)?;
    let old = read_bounded(name, 4 << 20)?;
    if old["name"] != *name
        || old["session_id"] != *session
        || old["run_id"] != *run
        || old["conversation_id"] != *previous
        || old["clear_context_request"]["request_id"] != *clear
        || old["input_pending_request"] != *pending
        || !input::input_unconfirmed(&old)
    {
        return Err("Session or pending request changed".into());
    }
    let pid = external_agents::checked_codex(&old)?;
    let event = json!({"session_id":next,"transcript_path":path,"cwd":old["cwd"]});
    let prove = || {
        codex_clear_recovery::ended_successor(&old, &event, pid)
            .ok_or("Cannot prove the native clear transition")
    };
    let proof = prove()?;
    let mut updated = old.clone();
    hooks::apply_ended_successor(&mut updated, &event, &proof);
    input::acceptance::reconcile_observed(&mut updated)?;
    let receipt = &updated["input_acceptance"];
    if updated["conversation_id"] != *next
        || input::input_unconfirmed(&updated)
        || receipt["source"] != "native_user_input"
        || receipt["request_id"] != *pending
        || receipt["run_id"] != *run
        || receipt["conversation_id"] != *next
        || receipt["receipt_conversation_id"] != *previous
        || receipt["digest"] != old["input_pending_digest"]
    {
        return Err("No exact native acknowledgement in successor history".into());
    }
    if mode == "--apply" {
        let dir = root().join("codex-binding-repairs");
        private_dir(&dir)?;
        let audit = dir.join(format!("{}.json", uuid::Uuid::new_v4()));
        atomic_private(&audit, &old.to_string())?;
        prove()?;
        write(&mut updated)?;
        println!(
            "Binding restored without input. Backup: {}",
            audit.display()
        );
    } else {
        println!("Verified native binding and pending receipt. Nothing written.");
    }
    Ok(0)
}
