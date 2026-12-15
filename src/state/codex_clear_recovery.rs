//! Recover a missing Codex binding only from a real main hook and the
//! original supervised Codex's actually open native rollout. Never replay input
//! or fabricate a missing SessionStart event.
use super::*;
use crate::platform;
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader};
use std::time::{Duration, Instant};

pub(super) const MISMATCH: &str = "agent resumed a different conversation";

pub(super) struct Rollout {
    pub transcript: PathBuf,
    _header: File,
}

/// Codex can defer SessionStart until the first prompt, yet emit SessionEnd
/// with the original thread's rollout when the person quits an empty TUI.
/// Apply the same native ownership proof as a clear, without recording a start.
pub(super) fn first_end(record: &Value, event: &Value) -> Option<Rollout> {
    if event["hook_event_name"] != "SessionEnd"
        || event["reason"] != "other"
        || !string(event, "agent_id").is_empty()
        || record["agent"] != "codex"
        || terminating::pending(record)
        || record.get("pausing").is_some()
        || !lifecycle::unconfirmed_fresh(record)
        || !record["transcript"].is_null()
        || !external_agents::main_codex_hook(record)
        || !external_agents::main_start(record, event)
    {
        return None;
    }
    prove(
        record,
        event,
        record["created"].as_f64().filter(|at| *at > 0.0)?,
    )
}

pub(super) fn observe(record: &Value, event: &Value) -> Option<Rollout> {
    // Stop/PostToolUse are completion observations admitted during Terminate,
    // but must not turn into a successor's main-start binding transition.
    if terminating::pending(record)
        || !clear_context::recovering_resume(record)
        || !string(event, "agent_id").is_empty()
        || ![
            "SessionStart",
            "UserPromptSubmit",
            "PreToolUse",
            "PostToolUse",
            "Stop",
        ]
        .contains(&string(event, "hook_event_name"))
        || (event["hook_event_name"] == "SessionStart" && event["source"] != "clear")
        || !external_agents::main_codex_hook(record)
    {
        return None;
    }
    prove(
        record,
        event,
        record["clear_context_request"]["at"].as_f64()?,
    )
}

/// A fresh, unrequested Terminal clear is separate from recovery of an old
/// refusal. It needs the exact native end binding, the original open rollout,
/// and a genuine clear SessionStart. Never synthesize a request for this path.
pub(super) fn terminal_start(record: &Value, event: &Value) -> Option<Rollout> {
    if terminating::pending(record)
        || !clear_context::ended_terminal_resume(record)
        || event["hook_event_name"] != "SessionStart"
        || event["source"] != "clear"
        || !string(event, "agent_id").is_empty()
        || !external_agents::main_codex_hook(record)
        || resume_input::owned(record).is_err()
    {
        return None;
    }
    // Native creation can precede the main end, so bind it to the original run
    // rather than the later receipt time of that end.
    let created = record["created"].as_f64().filter(|at| *at > 0.0)?;
    prove(record, event, created)
}

fn exact_id(id: &str) -> bool {
    uuid::Uuid::parse_str(id).is_ok_and(|value| !value.is_nil() && value.to_string() == id)
}

fn ended_binding(record: &Value, event: &Value) -> bool {
    let end = &record["session_end"];
    let request = &record["clear_context_request"];
    let old = string(record, "conversation_id");
    let next = string(event, "session_id");
    let (Some(created), Some(requested), Some(ended), Some(last)) = (
        record["created"].as_f64(),
        request["at"].as_f64(),
        end["at"].as_f64(),
        record["last_event_at"].as_f64(),
    ) else {
        return false;
    };
    record["agent"] == "codex"
        && record["conversation_state"] == "ended"
        && end["reason"] == "other"
        && end["conversation_id"] == old
        && end["run_id"] == record["run_id"]
        && exact_id(string(record, "run_id"))
        && exact_id(old)
        && exact_id(next)
        && next != old
        && !string(event, "cwd").is_empty()
        && string(event, "agent_id").is_empty()
        && string(record, "expected_id").is_empty()
        && string(record, "error").is_empty()
        && string(record, "restore_archive_id").is_empty()
        && string(record, "fork_parent_id") != next
        && string(&record["fresh_from"], "conversation_id") != next
        && request["run_id"] == record["run_id"]
        && request["conversation_id"] == old
        && exact_id(string(request, "request_id"))
        && request.get("restore_archive_id").is_none()
        && request.get("background_clear").is_none()
        && end
            .get("clear_request_id")
            .is_none_or(|id| *id == request["request_id"])
        && record.get("compact_context_request").is_none()
        && record.get("pausing").is_none()
        && !record["pending_settings"].is_object()
        && !clear_context::cleanup_pending(record)
        && !clear_context::awaiting_start(record)
        && !terminating::pending(record)
        && !codex_tasks::multiple(record)
        && record["subagents"].get(next).is_none()
        && !record["subagents"].as_object().is_some_and(|children| {
            children
                .values()
                .any(|child| child["conversation_id"] == next)
        })
        && !record["cleared_conversations"]
            .as_array()
            .is_some_and(|ids| ids.iter().any(|id| id == next))
        && created > 0.0
        && created <= requested
        && requested <= ended
        && ended <= last
        && last <= now()
}

/// A new interactive thread can start before the previous thread's shutdown
/// has finished. Only a fresh main turn can recover a missed start, never a
/// delayed completion, a child event, or an inherited token alone.
pub(super) fn observe_ended_hook(record: &Value, event: &Value) -> Option<Rollout> {
    if record["conversation_state"] != "ended"
        || event["session_id"] == record["conversation_id"]
        || event["hook_event_name"] != "UserPromptSubmit"
        || string(event, "prompt").is_empty()
    {
        return None;
    }
    ended_successor(record, event, external_agents::codex_hook_pid(record)?)
}

/// The caller must provide a unique candidate, from the actual prompt's
/// ancestry or a separately verified owner repair. Both require the same
/// closed old history and open native successor inside this exact run.
pub(super) fn ended_successor(record: &Value, event: &Value, native_pid: u32) -> Option<Rollout> {
    // Hosts with the native clear-send fence still need their real clear
    // SessionStart. A later prompt must not release that separate fence.
    if !ended_binding(record, event)
        || clear_context::send::pending(record)
        || external_agents::supervised_codex(record)? != native_pid
    {
        return None;
    }
    let original = platform::process_identity(native_pid)?;
    let account = codex_tasks::history::HistoryRoot::open(record).ok()?;
    let old = account
        .resolve_transcript(Path::new(string(record, "transcript")))
        .ok()?;
    let new = account
        .resolve_transcript(Path::new(string(event, "transcript_path")))
        .ok()?;
    let valid_name = |path: &Path, id: &str| {
        path.file_name()
            .and_then(|f| f.to_str())
            .is_some_and(|name| {
                name.starts_with("rollout-") && name.ends_with(&format!("-{id}.jsonl"))
            })
    };
    if !valid_name(&old, string(record, "conversation_id"))
        || !valid_name(&new, string(event, "session_id"))
        || original.started > record["clear_context_request"]["at"].as_f64()?
        || !matches(record, panes_of(&live().ok()?, record))
        || platform::holds_open(native_pid, &old).ok()? != platform::OpenFiles::NotHeld
    {
        return None;
    }
    let since = record["clear_context_request"]["at"]
        .as_f64()?
        .max(original.started);
    let proof = prove_native(record, event, since, native_pid, true)?;
    account.verify().ok()?;
    (proof.transcript == new && platform::process_identity(native_pid)? == original)
        .then_some(proof)
}

fn prove(record: &Value, event: &Value, since: f64) -> Option<Rollout> {
    let pid = u32::try_from(resume_input::checked_process(record).ok()?).ok()?;
    prove_native(record, event, since, pid, false)
}

fn prove_native(
    record: &Value,
    event: &Value,
    since: f64,
    pid: u32,
    ended: bool,
) -> Option<Rollout> {
    let id = string(event, "session_id");
    if uuid::Uuid::parse_str(id).is_err() || id == string(record, "conversation_id") {
        return None;
    }
    let until = Instant::now() + Duration::from_secs(2);
    let original = platform::process_identity(pid)?;
    let account = if string(record, "agent_home").is_empty() {
        home().join(".codex")
    } else {
        PathBuf::from(string(record, "agent_home"))
    };
    let sessions = platform::canonical(account.join("sessions")).ok()?;
    let path = platform::canonical(string(event, "transcript_path")).ok()?;
    if !path.starts_with(sessions)
        || !path
            .file_name()?
            .to_str()?
            .ends_with(&format!("{id}.jsonl"))
    {
        return None;
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    platform::no_follow(&mut options);
    #[cfg(windows)]
    platform::refuse_link(&mut options);
    let mut file = options.open(&path).ok()?;
    let (identity, metadata) = platform::FileIdentity::with_metadata(&file).ok()?;
    if !metadata.is_file() {
        return None;
    }
    let mut first = Vec::new();
    BufReader::new((&mut file).take(256 * 1024 + 1))
        .read_until(b'\n', &mut first)
        .ok()?;
    if first.len() > 256 * 1024 || !first.ends_with(b"\n") {
        return None;
    }
    let header: Value = serde_json::from_slice(&first).ok()?;
    let meta = &header["payload"];
    let created = chrono::DateTime::parse_from_rfc3339(string(meta, "timestamp"))
        .ok()?
        .timestamp_millis() as f64
        / 1000.0;
    let cwd = platform::canonical(string(record, "cwd")).ok()?;
    if header["type"] != "session_meta"
        || meta["id"] != id
        || meta["source"] != "cli"
        || (ended
            && (meta["originator"] != "codex-tui"
                || meta["thread_source"] != "user"
                || meta["session_id"] != id))
        || meta.get("forked_from_id").is_some_and(|v| !v.is_null())
        || meta.get("parent_thread_id").is_some_and(|v| !v.is_null())
        || platform::canonical(string(meta, "cwd")).ok()? != cwd
        || (!string(event, "cwd").is_empty()
            && platform::canonical(string(event, "cwd")).ok()? != cwd)
        || created < since
        || created > now() + 1.0
        || platform::holds_open(pid, &path).ok()? != platform::OpenFiles::Held
    {
        return None;
    }
    let current = platform::file_identity(&path)?;
    if (identity.device, identity.inode) != (current.device, current.inode)
        || (ended
            && (external_agents::supervised_codex(record)? != pid
                || !matches(record, panes_of(&live().ok()?, record))))
        || (!ended && resume_input::checked_process(record).ok()? != u64::from(pid))
        || platform::process_identity(pid)? != original
        || Instant::now() >= until
    {
        return None;
    }
    Some(Rollout {
        transcript: path,
        _header: file,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (Value, Value) {
        let id = || uuid::Uuid::new_v4().to_string();
        let old = id();
        let run = id();
        let record = json!({
            "agent":"codex","run_id":run,"conversation_id":old,"conversation_state":"ended",
            "created":1.0,"last_event_at":85.1,
            "clear_context_request":{"request_id":id(),"conversation_id":old,"run_id":run,"at":20.0},
            "session_end":{"reason":"other","run_id":run,"conversation_id":old,"at":85.0}
        });
        (record, json!({"session_id":id(),"cwd":"/work"}))
    }

    #[test]
    fn ended_successor_needs_the_exact_clear_and_end_without_a_competing_task() {
        let (record, event) = fixture();
        assert!(ended_binding(&record, &event));
        for (pointer, value) in [
            ("/clear_context_request", Value::Null),
            ("/clear_context_request/at", json!(86.0)),
            ("/clear_context_request/request_id", json!("invalid")),
            ("/clear_context_request/run_id", json!("another")),
            (
                "/clear_context_request/conversation_id",
                event["session_id"].clone(),
            ),
            ("/session_end/run_id", json!("another")),
            ("/session_end/conversation_id", event["session_id"].clone()),
            ("/session_end/reason", json!("logout")),
            ("/last_event_at", json!(19.0)),
        ] {
            let mut invalid = record.clone();
            *invalid.pointer_mut(pointer).unwrap() = value;
            assert!(!ended_binding(&invalid, &event), "{pointer}");
        }
        for key in ["pausing", "pending_settings", "compact_context_request"] {
            let mut busy = record.clone();
            busy[key] = json!({});
            assert!(!ended_binding(&busy, &event), "{key}");
        }
        let mut child = event.clone();
        child["agent_id"] = json!("child");
        assert!(!ended_binding(&record, &child));
        let mut busy = record.clone();
        busy["codex_native_tasks"] = json!({"parent":record["conversation_id"],
            "run":record["run_id"],"pending":{"tool":true}});
        assert!(!ended_binding(&busy, &event));
    }

    #[test]
    fn ended_transition_keeps_the_previous_history_and_does_not_credit_input() {
        let (mut record, event) = fixture();
        let previous = record["conversation_id"].clone();
        let proof = Rollout {
            transcript: PathBuf::from("rollout-example.jsonl"),
            _header: tempfile::tempfile().unwrap(),
        };
        record["input_pending_request"] = json!("old");
        record["input_pending_at"] = json!(19.0);
        record["input_seen_at"] = json!(0.0);
        record["prompt"] = json!("old prompt");
        record["cleared_conversations"] = json!(["earlier"]);
        hooks::apply_ended_successor(&mut record, &event, &proof);
        assert_eq!(record["conversation_id"], event["session_id"]);
        assert_eq!(record["conversation_state"], "active");
        assert_eq!(record["transcript"], json!(proof.transcript));
        assert_eq!(
            record["cleared_conversations"],
            json!(["earlier", previous])
        );
        assert_eq!(
            record["session_clear"]["previous_conversation_id"],
            previous
        );
        assert_eq!(record["session_clear"]["at"], 20.0);
        assert_eq!(record["input_pending_request"], "old");
        assert_eq!(record["input_seen_at"], 0.0);
        for key in [
            "prompt",
            "session_end",
            "clear_context_request",
            "codex_binding_recovery",
        ] {
            assert!(record.get(key).is_none(), "{key}");
        }
    }
}
