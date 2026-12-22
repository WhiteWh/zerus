//! Deliberate, identity-checked input to an existing interactive agent.
//! A receipt acknowledges submission to a native input route, never a model response.
//! Once input may have reached that route we retain its request ID and never retry.
//! Codex's one-line status footer names its folder as `/…` or `~/…`, and with a
//! Windows platform home also as a drive path or `~\…`. Under inbox ConPTY the
//! hidden Claude and Kimi cursor stays at the end of the last painted row, so
//! their empty-composer checks fail closed there (spike S3).
use super::*;
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::time::Duration;
use zerus_client_core::attachments::{
    MAX_ATTACHMENTS, MAX_ATTACHMENT_BYTES as MAX_FILE, MAX_TOTAL_BYTES as MAX_TOTAL,
};

pub(super) const SEND_TARGET_CHANGED: &str = "session identity changed; refresh before sending";

pub(in crate::state) mod acceptance;
mod codex_queue;
pub(crate) mod composer;
mod diagnostic;
pub(in crate::state) mod outcome;
mod refusal;
pub(super) mod qwen;
pub(crate) mod settle;
pub(crate) mod task_refusal;

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(in crate::state) mod native_send;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) mod native_readiness;

/// Only this module's public dispatch constructs this provenance. Internal
/// submit* callers, including those using Origin::Person, cannot mint it.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(in crate::state) struct PublicSend(());

const MAX_TEXT: usize = 64 * 1024;
const MAX_JSON: usize = 29 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Attachment {
    name: String,
    mime: String,
    data_base64: String,
    #[serde(default)]
    reference: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    request_id: String,
    text: String,
    expected_run_id: String,
    #[serde(default)]
    expected_conversation_id: String,
    #[serde(default)]
    attachments: Vec<Attachment>,
    #[serde(default)]
    expected_compaction_id: String,
    /// U35: hold the message in hgs while the previous input is unconfirmed
    /// (clients that read `input_hold_supported`); otherwise it is refused.
    #[serde(default)]
    queue_when_unconfirmed: bool,
    #[serde(default)]
    only_when_idle: bool,
}

fn validate(request: &Request) -> Result<Vec<Vec<u8>>> {
    uuid::Uuid::parse_str(&request.request_id).map_err(|_| "request_id must be a UUID")?;
    if request.expected_run_id.is_empty() || request.expected_run_id.len() > 128 {
        return Err("expected_run_id is required; refresh the session first".into());
    }
    if request.text.len() > MAX_TEXT {
        return Err("message exceeds 64 KiB".into());
    }
    if request
        .text
        .chars()
        .any(|c| c.is_control() && c != '\n' && c != '\t')
    {
        return Err("message contains terminal control characters".into());
    }
    if zerus_client_core::send::is_terminal_command(&request.text) {
        return Err("use Terminal for slash commands and shell commands".into());
    }
    if request.attachments.len() > MAX_ATTACHMENTS {
        return Err(format!("at most {MAX_ATTACHMENTS} attachments are allowed"));
    }
    if request.text.trim().is_empty() && request.attachments.is_empty() {
        return Err("message is empty".into());
    }
    let mut total = 0;
    attachments::validate_references(
        &request
            .attachments
            .iter()
            .map(|f| f.reference.as_str())
            .collect::<Vec<_>>(),
    )?;
    request
        .attachments
        .iter()
        .map(|attachment| {
            if attachment.name.is_empty()
                || attachment.name.len() > 255
                || attachment.name.chars().any(char::is_control)
                || attachment.mime.len() > 100
                || attachment.mime.chars().any(char::is_control)
            {
                return Err("invalid attachment metadata".into());
            }
            if attachment.data_base64.len() > MAX_FILE.div_ceil(3) * 4 {
                return Err("attachment exceeds 10 MiB".into());
            }
            let bytes = STANDARD
                .decode(&attachment.data_base64)
                .map_err(|_| "invalid attachment base64")?;
            if bytes.is_empty() || bytes.len() > MAX_FILE {
                return Err("attachments must be nonempty and at most 10 MiB".into());
            }
            total += bytes.len();
            if total > MAX_TOTAL {
                return Err("attachments exceed 20 MiB in total".into());
            }
            Ok(bytes)
        })
        .collect()
}

pub(super) fn validate_launch_prompt(text: &str) -> Result<()> {
    validate(&Request {
        request_id: uuid::Uuid::new_v4().to_string(), text: text.into(),
        expected_run_id: "launch".into(), expected_conversation_id: String::new(),
        attachments: Vec::new(), expected_compaction_id: String::new(), queue_when_unconfirmed: false, only_when_idle: false,
    }).map(|_| ())
}

/// Provider TUIs can defer SessionStart until their first submitted turn.
/// Only supervised fresh runs or verifiable native Codex forks are candidates;
/// checked_input separately proves a fork's owned child history before delivery.
pub(super) fn first_message_candidate(record: &Value) -> bool {
    record["run_identity_version"] == 1
        && record["supervisor"].is_object()
        && AGENTS.contains(&string(record, "agent"))
        && !string(record, "run_id").is_empty()
        && string(record, "conversation_id").is_empty()
        && string(record, "expected_id").is_empty()
        && string(record, "requested_id").is_empty()
        && (string(record, "fork_parent_id").is_empty() || resume_input::fork_pending(record))
        && string(record, "error").is_empty()
        && record.get("session_end").is_none()
        && record["last_event_at"].as_f64().unwrap_or(0.0) == 0.0
        && record["input_pending_at"].as_f64().unwrap_or(0.0) == 0.0
        && ["", "unknown", "idle"].contains(&string(record, "activity"))
        && ["", "unknown", "idle"].contains(&string(record, "phase"))
        && record["startup_kind"] != "resume"
}

pub(super) fn first_message_summary(record: &Value, live_pane: bool) -> Value {
    if !string(record, "conversation_id").is_empty() {
        return json!({"first_message_can_send":false});
    }
    let reason = if record["input_pending_at"].as_f64().unwrap_or(0.0) > 0.0 {
        "Your first message was sent. Waiting for the agent to confirm this conversation."
            .to_owned()
    } else if !first_message_candidate(record) {
        "Waiting for the agent to confirm the requested conversation. Open Terminal to finish startup.".to_owned()
    } else if !live_pane {
        "The agent is not running. Open Terminal to finish startup.".to_owned()
    } else {
        checked_input(string(record, "name"), string(record, "run_id"), "", InputAdmission::Working)
            .and_then(|r| checked_terminal(&r, true))
            .err()
            .unwrap_or_default()
    };
    json!({"first_message_can_send":reason.is_empty(),"first_message_reason":reason})
}

/// The record's checks before a task input, with their typed refusal
/// (zerus-63rru.79).
fn checked_record_gate(
    name: &str, request: &Request, process: &mut ProcessCheck, mode: SendMode,
) -> std::result::Result<Value, Gate> {
    let mut record = checked_input_gate(
        name,
        &request.expected_run_id,
        &request.expected_conversation_id,
        InputAdmission::Working,
        process,
    )?;
    if !process.fresh_clear() && clear_context::send::fenced(&record)? {
        if !clear_context::send::pending(&record) {
            clear_context::observe_terminal(&mut record)?;
        }
        return Err(Gate::Waiting { reason: clear_context::send::WAIT.into(), dialog: None });
    }
    if matches!(process, ProcessCheck::Namespace(..)) {
        namespace_ordinary_input(&record)?;
    }
    compact_context::check_continuation(&record, &request.expected_compaction_id)?;
    if mode == SendMode::DesktopNativeAccept && !supports_native_accept(&record) {
        return Err("This session does not support guarded native terminal Send".into());
    }
    if request.only_when_idle {
        if !mode.idle_input_ready(&record)
            || (mode != SendMode::DesktopNativeAccept && record["agent"] == "claude"
                && input_queue::claude_waiting(&record).unwrap_or(true))
        {
            return Err(Gate::NotIdle);
        }
        // Owner, 2026-12-14: a person's queued message drops a Claude settings
        // change the agent never confirmed, instead of waiting for Terminal.
        if mode == SendMode::DesktopNativeAccept {
            record = effort::drop_interrupted_pending(record).map_err(Gate::Other)?;
        }
        if effort::pending_applies(&record) {
            if mode == SendMode::DesktopNativeAccept {
                return Err("Apply the pending model or effort settings before sending a queued message".into());
            }
            return Err(Gate::Other("The agent is not idle; the team reminder was not sent.".into()));
        }
    }
    Ok(record)
}

fn idle_reminder_ready(record: &Value) -> bool {
    record["activity"] == "idle" && record["phase"] == "idle"
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SendMode {
    Ordinary,
    TerminalOutcome,
    DesktopOutbox,
    CodexQueue,
    CodexOrderedTurn,
    DesktopNativeAccept,
}

// A Windows Codex launcher can be node.exe. The exact ConPTY session is
// the delivery target; the launcher is not a native thread queue endpoint.
#[cfg(windows)]
fn single_codex_terminal(record: &Value) -> bool {
    record["agent"] == "codex"
        && !string(record, "conversation_id").is_empty()
        && !string(record, "run_id").is_empty()
        && !codex_tasks::multiple(record)
}

pub(super) fn supports_native_accept(record: &Value) -> bool {
    #[cfg(windows)]
    if single_codex_terminal(record) {
        return true;
    }
    match string(record, "agent") {
        "claude" => true,
        // Kimi Code uses ordered session wires. Older Python kimi-cli
        // bindings keep the existing idle-only command.
        "kimi" => string(record, "conversation_id").strip_prefix("session_")
            .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok()),
        _ => false,
    }
}

impl SendMode {
    // A queued message may lose the race with a Team notification after
    // the desktop checked readiness. Keep only a proven pre-input refusal
    // waiting. The next offer still checks the previous input's receipt.
    fn waits_for_previous_input(self, name: &str, gate: &Gate) -> bool {
        matches!(gate, Gate::PendingInput(_))
            && (self == Self::DesktopNativeAccept
                || (name.starts_with("codex/")
                    && matches!(self, Self::DesktopOutbox | Self::CodexQueue | Self::CodexOrderedTurn)))
    }

    fn check_send_gate(self, record: &Value) -> std::result::Result<(), Gate> {
        // The native queue never types into the composer's current draft or dialog.
        if self == Self::CodexQueue {
            return Ok(());
        }
        if self == Self::DesktopNativeAccept && record["agent"] == "kimi" {
            // Kimi gives a turn ID only after dequeue. An older native queue
            // could otherwise prove a newer equal-text input as its first turn.
            let terminal = backend::current();
            let until = std::time::Instant::now() + Duration::from_millis(600);
            return terminal_gate_with_capture(record, true, true, terminal, &|pane| {
                terminal.capture_until(pane, backend::Capture::Styled, until, 512 * 1024)
            }, true);
        }
        if cfg!(windows) && matches!(self, Self::DesktopOutbox | Self::DesktopNativeAccept)
            && record["agent"] == "codex"
            && !codex_tasks::multiple(record)
        {
            match input_queue::codex_waiting(record) {
                Ok(false) => {}
                Ok(true) => {
                    return Err(Gate::Waiting {
                        reason: "Codex has an earlier native message waiting to start".into(),
                        dialog: None,
                    });
                }
                Err(reason) => return Err(Gate::Waiting { reason, dialog: None }),
            }
        }
        checked_send_gate(record)
    }

    fn idle_input_ready(self, record: &Value) -> bool {
        if matches!(self, Self::CodexQueue | Self::CodexOrderedTurn) {
            let busy = record["activity"] == "busy"
                && matches!(record["phase"].as_str(), Some("working" | "tool" | "compacting"));
            return record["agent"] == "codex" && (busy || idle_reminder_ready(record))
                && !codex_tasks::unresolved(record)
                && codex_questions::outbox_questions_clear(record, read_marks::question_budget()) == Ok(true)
                && input_queue::codex_waiting(record) == Ok(false);
        }
        if self == Self::DesktopNativeAccept {
            #[cfg(windows)]
            if record["agent"] == "codex" {
                return single_codex_terminal(record)
                    && (idle_reminder_ready(record)
                        || record["activity"] == "busy"
                            && matches!(record["phase"].as_str(), Some("working" | "tool")))
                    && codex_questions::outbox_questions_clear(record, read_marks::question_budget()) == Ok(true);
            }
            return supports_native_accept(record);
        }
        if idle_reminder_ready(record) {
            return true;
        }
        self == Self::DesktopOutbox
            && record["agent"] == "codex"
            && record["phase"] == "interrupted"
            && record["activity"] == "unknown"
            && !telemetry::work_remains(record)
            && !codex_tasks::multiple(record)
            && codex_questions::outbox_questions_clear(record, read_marks::question_budget()) == Ok(true)
            && input_queue::codex_waiting(record) == Ok(false)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum InputAdmission {
    Working,
    Ready,
    Fork,
}

pub(super) fn checked_ready(name: &str, run_id: &str, conversation_id: &str) -> Result<Value> {
    checked_input(name, run_id, conversation_id, InputAdmission::Ready)
}

pub(super) fn checked_fork(name: &str, run_id: &str, conversation_id: &str) -> Result<Value> {
    checked_input(name, run_id, conversation_id, InputAdmission::Fork)
}

/// Apply the same receipt and terminal gates to the caller's selected source
/// without persisting acceptance during a read-only preflight.
pub(super) fn observe_fork(record: &Value) -> Result<Value> {
    observe_fork_input(record, InputAdmission::Fork)
}

/// The caller must independently verify the exact archive restore. The
/// pending-resume branch in the input gate runs the native readiness proof.
pub(super) fn observe_restored_switch(record: &Value) -> Result<Value> {
    if !resume_input::pending(record) {
        return Err("The restored conversation is no longer waiting for confirmation".into());
    }
    observe_fork_input(record, InputAdmission::Working)
}

fn observe_fork_input(record: &Value, admission: InputAdmission) -> Result<Value> {
    let mut observed = record.clone();
    acceptance::reconcile_observed(&mut observed)?;
    checked_bound_record_gate(
        observed,
        string(record, "run_id"),
        string(record, "conversation_id"),
        admission,
        &mut ProcessCheck::Legacy,
    )
    .map_err(Gate::reason)
}

pub(super) fn launch_ready(name: &str, run_id: &str, conversation_id: &str) -> Result<()> {
    checked_terminal(&checked_input(name, run_id, conversation_id, InputAdmission::Working)?, true)
}

/// A resume before its deferred SessionStart, verified as for its first message.
pub(super) fn checked_resumed(name: &str, run_id: &str, conversation_id: &str) -> Result<Value> {
    let record = checked_input(name, run_id, conversation_id, InputAdmission::Working)?;
    if !clear_context::resume_clearable(&record) {
        return Err("The agent is no longer waiting for its resumed conversation; refresh".into());
    }
    Ok(record)
}

/// A Claude turn stopped with Esc, whose prompt may take /clear before Ready.
pub(super) fn checked_interrupted(name: &str, run_id: &str, conversation_id: &str) -> Result<Value> {
    let record = checked_input(name, run_id, conversation_id, InputAdmission::Working)?;
    if !clear_context::stopped(&record) {
        return Err("The session is no longer interrupted; refresh before clearing".into());
    }
    Ok(record)
}

/// Explicit reset after a typed native failed-turn completion. This checks the
/// same live identity again immediately before the sole /clear submission.
pub(super) fn checked_failed(name: &str, run_id: &str, conversation_id: &str) -> Result<Value> {
    let record = checked_input(name, run_id, conversation_id, InputAdmission::Working)?;
    if !clear_context::failed_turn(&record) {
        return Err("The failed native turn is no longer settled; refresh before clearing".into());
    }
    Ok(record)
}

/// Session settings may precede the first user message, when Codex/Kimi have
/// not created a conversation yet. Other idle-only actions keep checked_ready.
pub(super) fn checked_settings(name: &str, run_id: &str, conversation_id: &str) -> Result<Value> {
    if !conversation_id.is_empty() { return checked_ready(name, run_id, conversation_id); }
    let record = checked_input(name, run_id, conversation_id, InputAdmission::Working)?;
    if !first_message_ready(&record) {
        return Err("The new session is not ready for model settings; refresh or open Terminal".into());
    }
    Ok(record)
}

/// A new session waiting at its first prompt with no work remaining, as the
/// listing reports it; its settings may change before the first message.
pub(crate) fn first_message_ready(record: &Value) -> bool {
    first_message_candidate(record) && !telemetry::work_remains(record)
}

fn idle_only(record: &Value, admission: InputAdmission) -> Result<()> {
    let settled = match admission {
        InputAdmission::Working => return Ok(()),
        InputAdmission::Ready => telemetry::settled(record),
        InputAdmission::Fork => telemetry::fork_settled(record),
    };
    if settled {
        return Ok(());
    }
    Err("agent is busy or waiting for approval; wait for Ready or use Terminal".into())
}

/// Failed and interrupted turns may already accept another message at the native
/// composer. Verify readiness without clearing their recorded outcome.
pub(super) fn attention_message_summary(record: &Value, output: &mut Value, live_pane: bool) {
    let prefix = if output["phase"] == "error" && output["provider_error"].is_object() {
        "error"
    } else if output["phase"] == "interrupted" {
        "interrupted"
    } else {
        return;
    };
    let result = if live_pane {
        checked_input(
            string(record, "name"),
            string(record, "run_id"),
            string(record, "conversation_id"),
            InputAdmission::Working,
        )
        .and_then(|current| {
            checked_terminal(&current, true).map_err(|error| {
                // Stop returns ordinary Codex follow-ups to its input as one draft.
                if prefix == "interrupted" && error == DRAFT && input_queue::returned_by_stop(&current) {
                    RETURNED_FOLLOW_UPS.into()
                } else {
                    error
                }
            })
        })
    } else {
        Err("The agent is not running. Resume it before sending.".into())
    };
    output[format!("{prefix}_message_can_send")] = json!(result.is_ok());
    output[format!("{prefix}_message_reason")] = json!(result.err().unwrap_or_default());
}

/// What a resumed session's record says about a send to it now
/// (zerus-5wmh.66.4.9): the record gates of `hgs send` that change while a
/// resumed Claude or Kimi agent starts, read without any effect (no terminal
/// query, lock or write; its processes from /proc only). A continuation
/// condition only: `hgs send` checks every gate again under its input lock,
/// the panels shown only on the terminal included. A Codex resume pending its
/// first message shows its readiness only on its terminal, so it is never
/// ready here: the service asks `hgs send <session> --observe --json` for it
/// (zerus-5wmh.66.4.10).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Readiness {
    /// The record shows the agent takes a message now.
    Ready,
    /// Still starting, busy or not yet confirmed: read again.
    Starting,
    /// The resumed session failed, ends or left its conversation: no send.
    Ended,
}
pub(crate) fn resumed_readiness(record: &Value) -> Readiness {
    if terminating::check_mutation(record).is_err()
        || !string(record, "error").is_empty()
        || !string(record, "archive_id").is_empty()
        || string(record, "conversation_id").is_empty()
    {
        return Readiness::Ended;
    }
    let unconfirmed = input_unconfirmed(record);
    if resume_input::pending(record)
        || !string(record, "expected_id").is_empty()
        || string(record, "activity") != "idle"
        || string(record, "phase") != "idle"
        || unconfirmed
        || settings_unconfirmed(record)
        || pause_active(record)
        || !process_alive(record)
    {
        return Readiness::Starting;
    }
    Readiness::Ready
}

/// A resumed run's supervisor as its record names it, by its pid and start,
/// with the kernel birth of the process once seen with that start
/// (zerus-5sl7r). The recorded start is wall-clock text: Linux derives it from
/// the boot wall time, which moves when the clock is set, so the same live
/// process can show another start later. A different start alone therefore
/// proves nothing; only the kernel birth (start ticks on Linux, the stored
/// start on macOS) tells another process at the pid from the same one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ResumedSupervisor {
    pid: u32,
    start: String,
    birth: Option<String>,
}

impl ResumedSupervisor {
    /// The supervisor `record` names, when it names both its pid and start.
    pub(crate) fn of(record: &Value) -> Option<Self> {
        let supervisor = &record["supervisor"];
        let start = string(supervisor, "start");
        let pid = supervisor["pid"]
            .as_u64()
            .and_then(|pid| u32::try_from(pid).ok())
            .unwrap_or(0);
        (pid > 0 && !start.is_empty()).then(|| Self {
            pid,
            start: start.to_owned(),
            birth: None,
        })
    }

    /// This supervisor with the birth `known` pinned, when `known` names the
    /// same pid and start.
    pub(crate) fn keeping(mut self, known: Option<&Self>) -> Self {
        if let Some(known) =
            known.filter(|known| (known.pid, &known.start) == (self.pid, &self.start))
        {
            self.birth.clone_from(&known.birth);
        }
        self
    }

    /// Whether it exactly exited: no process has its pid (or only its zombie
    /// does), or the process there has another kernel birth than the one
    /// pinned. A live process at its pid whose birth was never pinned, or
    /// whose start cannot be read, proves nothing. A live process whose start
    /// matches the record has its birth pinned, read before and after the
    /// start so that both describe one process.
    #[cfg(windows)]
    pub(crate) fn exited(&mut self) -> bool {
        // The Windows record stores the kernel birth itself, in 100 ns ticks.
        // A missing process returns an empty start, access denial returns None.
        crate::platform::process_start_time(self.pid).is_some_and(|start| start != self.start)
    }

    #[cfg(unix)]
    pub(crate) fn exited(&mut self) -> bool {
        self.exited_by(
            |pid, birth| crate::platform::process_state(pid, birth).ok(),
            |pid| crate::platform::process_identity(pid).map(|identity| identity.birth),
            crate::platform::process_start_time,
        )
    }

    /// [`Self::exited`] by `state` (the pid's state against a birth),
    /// `birth` (the pid's kernel birth) and `start` (its wall-clock start).
    #[cfg(unix)]
    fn exited_by(
        &mut self,
        state: impl Fn(u32, Option<&str>) -> Option<crate::platform::ProcessState>,
        birth: impl Fn(u32) -> Option<String>,
        start: impl Fn(u32) -> Option<String>,
    ) -> bool {
        use crate::platform::ProcessState::Exited;
        if let Some(pinned) = &self.birth {
            return state(self.pid, Some(pinned)) == Some(Exited);
        }
        if state(self.pid, None) == Some(Exited) {
            return true;
        }
        let before = birth(self.pid);
        if before.is_some()
            && start(self.pid).as_deref() == Some(self.start.as_str())
            && birth(self.pid) == before
        {
            self.birth = before;
        }
        false
    }
}

/// Whether the previous ordinary input is still being entered or awaits acceptance.
pub(super) fn previous_message_pending(record: &Value) -> bool {
    ordinary_typing(record).is_some() || input_unconfirmed(record)
}

/// Whether the agent has not confirmed the last input hgs typed (zerus-iitw8).
/// Only an input-acceptance event (UserPromptSubmit, a queued prompt, a turn or
/// task start) or hgs's own native proof sets `input_seen_at`; a busy agent's
/// later tool events never do. A record written before this rule has no
/// `input_seen_at` and keeps the event rule it was written under.
pub(crate) fn input_unconfirmed(record: &Value) -> bool {
    let seen = if record.get("input_seen_at").is_some() { "input_seen_at" } else { "last_event_at" };
    record["input_pending_at"].as_f64().is_some_and(|pending| {
        record[seen].as_f64().unwrap_or(0.0) <= pending
            && !terminal::acknowledgment::matches(record)
            // The person cleared the composer since (Terminal's Clear input,
            // zerus-wkj9l): what was typed is gone from it, by their choice.
            && record["input_cleared_at"].as_f64().unwrap_or(0.0) <= pending
    })
}

/// How long after `input_pending_at` a send may still hold its proof window:
/// the paste, `settle::WINDOW` and the wait for the lock to record its outcome.
/// An `in_progress` receipt older than this belongs to a sender that ended
/// without recording one; its input is stuck, and the person may clear it.
pub(crate) const PROOF_LIMIT: Duration = Duration::from_secs(40);

/// Whether a send to this run, from any client, is still in its proof window
/// (zerus-wkj9l.1): its input is unconfirmed, recent, and its receipt is
/// `in_progress` with no delivery outcome yet. Clear input refuses then: the
/// message being delivered may sit in the composer, and clearing it would
/// discard it and settle the send's pending gate. A send that ended uncertain
/// (its receipt names a `delivery`), was submitted or is older than
/// [`PROOF_LIMIT`] never blocks: an uncertain or stuck input stays clearable.
///
/// The window is measured on the wall clock (`now()` against
/// `input_pending_at`); the record keeps no monotonic or boot-time stamp of
/// its input. A backward clock step therefore keeps a crashed sender's
/// `in_progress` receipt in flight for longer, until the clock passes
/// `input_pending_at` + [`PROOF_LIMIT`] again: by at most the size of the
/// step, and only for a sender that never recorded an outcome. That errs
/// toward refusing Clear input, never toward discarding a message being
/// delivered (zerus-wkj9l.5 item 3).
pub(crate) fn send_in_flight(record: &Value) -> bool {
    let root = storage::existing_absolute_root().ok();
    in_flight(record, now(), |request| {
        let path = root.as_ref()?.join("input_receipts").join(format!("{request}.json"));
        // Unavailable evidence keeps the recent proof closed, without following
        // a link or waiting on a special file before the recovery read.
        let bytes = labels::read_file(&path, 256 * 1024).ok()??;
        serde_json::from_slice(&bytes).ok()
    })
}

fn in_flight(record: &Value, at: f64, receipt: impl FnOnce(&str) -> Option<Value>) -> bool {
    if !input_unconfirmed(record) {
        return false;
    }
    let pending = record["input_pending_at"].as_f64().unwrap_or(0.0);
    if at - pending > PROOF_LIMIT.as_secs_f64() {
        return false;
    }
    let request = string(record, "input_pending_request");
    // A send recorded before this field names no receipt: its recent pending
    // input decides, as does a receipt that cannot be read yet.
    let Some(request) = uuid::Uuid::parse_str(request).ok().map(|id| id.to_string()).filter(|id| id == request) else {
        return true;
    };
    match receipt(&request) {
        // The named receipt decides only when it is this pending input's own:
        // submit_core writes its `submitted_at` as `input_pending_at`. Another
        // writer of `input_pending_at` (the ready-send keeper's `mark_input`)
        // leaves an earlier send's request beside a newer time; that receipt
        // says nothing about this input, so the recent pending input decides,
        // as for a receipt that cannot be read (zerus-wkj9l.5 item 2).
        Some(receipt) if receipt["submitted_at"].as_f64() == Some(pending) => {
            receipt["status"] == "in_progress"
                && receipt.get("delivery").is_none_or(Value::is_null)
                && string(&receipt, "run_id") == string(record, "run_id")
        }
        _ => true,
    }
}

/// The distinct local CLI command establishes its launch proof once. Later
/// checks must keep that proof for the same request.
enum ProcessCheck {
    Legacy,
    Namespace(dsh::PidNamespace, Option<(u32, String)>),
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    Verify,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    Pinned(Box<native_readiness::Witness>),
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    Fresh(Box<FreshInput>),
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
struct FreshInput {
    clear: zerus_client_core::desktop::verified_send::Clear,
    pid: u32,
    process: crate::platform::ProcessIdentity,
    pane: String,
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
impl FreshInput {
    fn new(record: &Value, clear: &zerus_client_core::desktop::verified_send::Clear) -> Option<Self> {
        let pid = u32::try_from(resume_input::checked_process(record).ok()?).ok()?;
        let input = Self {
            clear: clear.clone(),
            pid,
            process: crate::platform::process_identity(pid)?,
            pane: string(record, "pane").to_owned(),
        };
        (input.matches(record) && clear_context::send::reserved(record, &clear.id).is_none())
            .then_some(input)
    }

    fn matches(&self, record: &Value) -> bool {
        clear_context::send::fresh_matches(record, &self.clear)
            && record["pane"] == self.pane
            && hook_caller::native_alive(record)
            && resume_input::checked_process(record) == Ok(u64::from(self.pid))
            && crate::platform::process_identity(self.pid).as_ref() == Some(&self.process)
    }

    fn ready(&self, record: &Value) -> bool {
        self.matches(record)
            && !effort::pending_applies(record)
            && !codex_tasks::multiple(record)
            && !codex_tasks::unresolved(record)
            && input_queue::codex_waiting(record) == Ok(false)
            && clear_context::send::reset_frame(record) == Ok(true)
    }
}

impl ProcessCheck {
    fn fresh_clear(&self) -> bool {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        { matches!(self, Self::Fresh(_)) }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        { false }
    }

    fn admit(&mut self, record: &Value) -> bool {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if let Self::Fresh(input) = self {
            return input.ready(record);
        }
        if let Self::Namespace(namespace, pin @ None) = self {
            *pin = Self::namespace_process(*namespace, record);
            return pin.is_some();
        }
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if matches!(self, Self::Verify) {
            let Some(witness) = native_readiness::witness(record) else {
                return false;
            };
            *self = Self::Pinned(Box::new(witness));
            return true;
        }
        self.recheck(record)
    }

    fn recheck(&self, record: &Value) -> bool {
        match self {
            Self::Legacy => process_alive(record),
            Self::Namespace(namespace, pin) => {
                pin.is_some()
                    && Self::namespace_process(*namespace, record).as_ref() == pin.as_ref()
            }
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            Self::Verify => false,
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            Self::Pinned(witness) => native_readiness::witness(record).as_ref() == Some(witness.as_ref()),
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            Self::Fresh(input) => input.matches(record),
        }
    }

    fn namespace_process(namespace: dsh::PidNamespace, record: &Value) -> Option<(u32, String)> {
        if !matches!(string(record, "agent"), "claude" | "codex" | "kimi" | "agy")
            || record["state"] == "archived"
            || effort::pending_applies(record)
        {
            return None;
        }
        let pid = u32::try_from(record["pid"].as_u64()?).ok()?;
        let identity = crate::platform::process_identity(pid)?;
        if !namespace.contains(pid)
            || !hook_caller::native_alive(record)
            || crate::platform::process_identity(pid).as_ref() != Some(&identity)
        {
            return None;
        }
        Some((pid, identity.birth))
    }

    fn pinned(&self) -> bool {
        match self {
            Self::Legacy => false,
            Self::Namespace(..) => true,
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            Self::Verify => false,
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            Self::Pinned(_) => true,
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            Self::Fresh(_) => true,
        }
    }
}

pub(super) fn checked_input(
    name: &str,
    run_id: &str,
    conversation_id: &str,
    admission: InputAdmission,
) -> Result<Value> {
    checked_input_gate(name, run_id, conversation_id, admission, &mut ProcessCheck::Legacy)
        .map_err(Gate::reason)
}

/// `checked_input` with its typed refusal (zerus-63rru.79): a record whose
/// agent waits for a question's answer or an approval (its phase) is
/// `Gate::Waiting`; every other refusal is `Gate::Other`, the dialogs that
/// their own detectors read from the screen among them.
fn checked_input_gate(
    name: &str,
    run_id: &str,
    conversation_id: &str,
    admission: InputAdmission,
    process: &mut ProcessCheck,
) -> std::result::Result<Value, Gate> {
    // zerus-ucck P3c: the request's identities select among sessions that
    // share the label.
    expect_or(name, run_id, conversation_id, SEND_TARGET_CHANGED)?;
    let mut record = read(name)?;
    acceptance::reconcile_locked(&mut record)?;
    checked_bound_record_gate(record, run_id, conversation_id, admission, process)
}

/// The keeper already holds the exact record, Root and SID. Reuse the native
/// gates without selecting a label, repairing an index or reacquiring input.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(in crate::state) fn checked_bound_record(
    record: Value, run_id: &str, conversation_id: &str, allow_working: bool,
) -> Result<Value> {
    let admission = if allow_working { InputAdmission::Working } else { InputAdmission::Ready };
    checked_bound_record_gate(record, run_id, conversation_id, admission, &mut ProcessCheck::Legacy)
        .map_err(Gate::reason)
}

fn checked_bound_record_gate(
    record: Value, run_id: &str, conversation_id: &str, admission: InputAdmission,
    process: &mut ProcessCheck,
) -> std::result::Result<Value, Gate> {
    terminating::check_mutation(&record)?;
    if kimi_expiry::active(&record).is_some() && !kimi_expiry::owned(&record) {
        return Err("A message is waiting for pre-send compaction; wait for its delivery receipt".into());
    }
    if string(&record, "run_id") != run_id || string(&record, "conversation_id") != conversation_id
    {
        return Err(SEND_TARGET_CHANGED.into());
    }
    if !matches(&record, panes_of(&live()?, &record)) || !process.admit(&record) {
        return Err("the exact agent process is no longer running; resume it explicitly".into());
    }
    if claude_approval::current(&record).is_some() {
        return Err(Gate::Waiting { reason: "Claude is waiting for tool or safety approval. Review the request in Activity or Terminal before sending a message.".into(), dialog: Some(Dialog::ClaudeApproval) });
    }
    if claude_resume::current(&record).is_some() {
        return Err(Gate::Waiting { reason: "Claude is waiting for a conversation resume choice. Choose an option in Activity or Terminal before sending a message.".into(), dialog: Some(Dialog::ClaudeResume) });
    }
    if claude_usage_limit::current(&record).is_some() {
        return Err(Gate::Waiting { reason: "Claude is waiting for a usage-limit choice. Choose an option in Activity or Terminal before sending a message.".into(), dialog: Some(Dialog::ClaudeUsageLimit) });
    }
    if claude_permission::current(&record).is_some() {
        return Err("Claude is waiting for a permission mode choice. Choose an option in Activity or Terminal before sending a message.".into());
    }
    if claude_trust::current(&record).is_some() {
        return Err(Gate::Waiting { reason: "Claude is waiting for folder trust approval. Choose an option in Activity or Terminal before sending a message.".into(), dialog: Some(Dialog::ClaudeTrust) });
    }
    if codex_sandbox::current(&record).is_some() {
        return Err(Gate::Waiting { reason: "Codex is waiting for your sandbox setup choice. Choose an option in Activity or Terminal before sending a message.".into(), dialog: None });
    }
    // A message typed now would go into the chooser.
    if claude_approval::idle_choice(&record).is_some() {
        return Err("Claude is waiting for a choice in Terminal. Answer it there before sending a message.".into());
    }
    if codex_trust::current(&record).is_some() {
        return Err(Gate::Waiting { reason: "Codex is waiting for folder trust approval. Choose an option in Activity or Terminal before sending a message.".into(), dialog: Some(Dialog::CodexTrust) });
    }
    if codex_hooks_trust::current(&record).is_some() {
        return Err(Gate::Waiting { reason: "Codex is waiting for hook trust review. Choose an option in Activity or Terminal before sending a message.".into(), dialog: Some(Dialog::CodexHooksTrust) });
    }
    if codex_update::updating(&record) {
        return Err(Gate::Waiting { reason: codex_update::INSTALLING.into(), dialog: Some(Dialog::CodexUpdate) });
    }
    if codex_update::current(&record).is_some() {
        return Err(Gate::Waiting { reason: "Codex is waiting for an update choice. Choose an option in Activity or Terminal before sending a message.".into(), dialog: Some(Dialog::CodexUpdate) });
    }
    if codex_rate_limit::current(&record).is_some() {
        return Err(Gate::Waiting { reason: codex_rate_limit::WAIT.into(), dialog: Some(Dialog::CodexRateLimit) });
    }
    if codex_goal_resume::current(&record).is_some() {
        return Err(Gate::Waiting { reason: codex_goal_resume::WAIT.into(), dialog: Some(Dialog::CodexGoalResume) });
    }
    if kimi_trust::current(&record).is_some() {
        return Err(Gate::Waiting { reason: "Kimi is waiting for folder trust approval. Choose an option in Activity or Terminal before sending a message.".into(), dialog: Some(Dialog::KimiTrust) });
    }
    if agy_onboarding::current(&record).is_some() {
        return Err(Gate::Waiting { reason: "Finish Antigravity setup in Terminal before sending a message.".into(), dialog: None });
    }
    if agy_trust::current(&record).is_some() {
        return Err(Gate::Waiting { reason: "Antigravity is waiting for folder trust approval. Choose an option in Activity or Terminal before sending a message.".into(), dialog: Some(Dialog::AgyTrust) });
    }
    if agy_approval::current(&record).is_some() {
        return Err(Gate::Waiting { reason: "Antigravity is waiting for your tool approval. Choose an option in Activity or Terminal before sending a message.".into(), dialog: Some(Dialog::AgyApproval) });
    }
    if string(&record, "agent") == "agy" && admission != InputAdmission::Working && agy_statusline::is_busy(&record) {
        return Err(Gate::Other("Antigravity is currently busy; wait for it to finish before running this action.".into()));
    }
    let allow_working = admission == InputAdmission::Working;
    let first_message =
        allow_working && conversation_id.is_empty() && first_message_candidate(&record);
    if first_message && !string(&record, "fork_parent_id").is_empty() {
        resume_input::fork_ready(&record)?;
    }
    let resumed_message = allow_working && resume_input::pending(&record);
    if resumed_message {
        resume_input::ready(&record)?;
    }
    if (string(&record, "conversation_id").is_empty() && !first_message)
        || (!string(&record, "expected_id").is_empty() && !resumed_message)
        || !string(&record, "error").is_empty()
        || pause_active(&record)
    {
        return Err(
            "agent identity is unconfirmed or the session is pausing; open Terminal".into(),
        );
    }
    if kimi_cache_hint::current(&record).is_some() {
        return Err("Kimi is waiting for your context choice. Choose an option in Activity or Terminal before sending another message.".into());
    }
    let ready = string(&record, "activity") == "idle" && string(&record, "phase") == "idle";
    let working = string(&record, "activity") == "busy"
        && ["idle", "working", "tool", "compacting"].contains(&string(&record, "phase"));
    let provider_failed = record["phase"] == "error" && record["provider_error"].is_object();
    let interrupted = record["phase"] == "interrupted";
    if allow_working && !ready && !working && !provider_failed && !interrupted && !first_message && !resumed_message
    {
        let reason = "agent is waiting for input, approval, or has an unknown state; open Terminal";
        // A question or an approval waits for a person; an unknown state
        // does not say so.
        return Err(
            if matches!(string(&record, "phase"), "input" | "approval") {
                Gate::Waiting {
                    reason: reason.into(),
                    dialog: None,
                }
            } else {
                Gate::Other(reason.into())
            },
        );
    }
    // Text can be submitted to a working agent's native composer. The terminal
    // checks below still require an empty recognized prompt, never a dialog.
    idle_only(&record, admission)?;
    // zerus-iitw8.5: another send is still entering its message.
    if ordinary_typing(&record).is_some() {
        return Err(Gate::PendingInput(TYPING_REFUSAL.into()));
    }
    if !input_confirmed(&record) {
        return Err(Gate::PendingInput(UNCONFIRMED.into()));
    }
    // Task #7: checked again on every send. The agent's own evidence (its
    // empty prompt showing the requested model and effort) confirms the
    // change; `hgs settings --check --accept` settles it on the person's
    // explicit confirmation, at an empty prompt only.
    if settings_unconfirmed(&record) && !effort::settings_evidence(&record).confirmed {
        return Err(SETTINGS_UNCONFIRMED.into());
    }
    Ok(record)
}

pub(super) const UNCONFIRMED: &str = "previous input has not been confirmed by the agent; inspect Terminal before sending again";

/// zerus-iitw8.5: another send's `input_typing` marker still holds the session.
pub(super) const TYPING_REFUSAL: &str = "previous input has not been confirmed yet: another message is being entered into this session; try again in a few seconds";

/// U35: the agent has taken the previous input. An input-acceptance event after
/// it confirms it (`input_unconfirmed`, zerus-iitw8): UserPromptSubmit at once for an
/// idle Claude or Codex, Kimi's UserPromptQueued while it works (dsh confirms in
/// its own RPC). A working
/// Claude or Codex queues the text in its TUI and reports UserPromptSubmit only
/// when that turn ends, so there the text shown in its queue panel confirms it.
fn input_confirmed(record: &Value) -> bool {
    if !input_unconfirmed(record) {
        return true;
    }
    if !["claude", "codex"].contains(&string(record, "agent")) {
        return false;
    }
    let request = string(record, "input_pending_request");
    if uuid::Uuid::parse_str(request).is_err() {
        return false;
    }
    let Ok(contents) = absolute_root().and_then(|root| {
        fs::read_to_string(root.join("input_receipts").join(format!("{request}.json"))).map_err(|e| e.to_string())
    }) else {
        return false;
    };
    let receipt: Value = serde_json::from_str(&contents).unwrap_or_default();
    receipt["status"] == "submitted"
        && kimi_tui_choice::capture(record)
            .is_ok_and(|screen| queued_on_screen(string(record, "agent"), &screen, string(&receipt, "submitted_text")))
}

/// Whether `screen` shows `text` in the agent's own queue panel.
fn queued_on_screen(agent: &str, screen: &str, text: &str) -> bool {
    !text.trim().is_empty() && input_queue::panel_text(agent, screen).is_some_and(|panel| paste_shown(&panel, text))
}

/// Keys of a model or effort change the agent may not have read yet. Unlike
/// sent text it is not a first message, so a new session keeps its first
/// message state; a later native event settles it.
pub(super) fn settings_unconfirmed(record: &Value) -> bool {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if effort::picker_entered() {
        match effort::picker_own_marker(record) {
            Ok(true) => return false,
            Err(_) => return true,
            Ok(false) => {},
        }
    }
    settings_unconfirmed_metadata(record)
}

pub(super) fn settings_unconfirmed_metadata(record: &Value) -> bool {
    record["settings_unconfirmed_at"]
        .as_f64()
        .is_some_and(|at| record["last_event_at"].as_f64().unwrap_or(0.0) <= at)
}

/// Task #7: the refusal names what gets through: the agent showing the change
/// (checked on every send, by Check again and by each inspection), or Continue
/// anyway once Terminal shows its empty prompt.
const SETTINGS_UNCONFIRMED: &str = "the agent has not shown the last model or effort change yet; use Check again once it shows the new model and effort, or Continue anyway when Terminal shows its empty prompt";

/// Capture ANSI attributes so a faint Codex placeholder is distinguishable from
/// a user's existing draft. Never clear/edit the terminal's current draft.
/// Reverse video marks the caret Claude draws itself (`claude_caret_placeholder`).
#[derive(Clone, Copy, Default)]
pub(super) struct TerminalStyle {
    pub(super) dim: bool,
    pub(super) muted_fg: bool,
    background: bool,
    pub(super) inverse: bool,
    /// Underlined, as Qwen Code draws its caret.
    underline: bool,
    /// A foreground colour other than the default.
    foreground: bool,
    /// The secondary Ink color observed on Qwen's Windows placeholder.
    qwen_secondary: bool,
    qwen_padded_secondary: bool,
    /// Italic, as Hermes draws its empty prompt's placeholder.
    italic: bool,
}

pub(super) fn styled_cells(row: &str, style: &mut TerminalStyle) -> Vec<(char, TerminalStyle)> {
    let mut chars = row.chars().peekable();
    let mut result = Vec::new();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' && chars.peek() == Some(&'[') {
            chars.next();
            let mut code = String::new();
            for ch in chars.by_ref() {
                if ch.is_ascii_alphabetic() {
                    if ch == 'm' {
                        // Extended color components are data, not SGR instructions.
                        let parameters: Vec<_> = code.split(';').collect();
                        let mut i = 0;
                        while i < parameters.len() {
                            match parameters[i] {
                                "" | "0" => *style = TerminalStyle::default(),
                                "22" => style.dim = false,
                                "2" => style.dim = true,
                                "3" => style.italic = true,
                                "23" => style.italic = false,
                                "7" => style.inverse = true,
                                "27" => style.inverse = false,
                                "39" => {
                                    style.foreground = false;
                                    style.muted_fg = false;
                                }
                                "49" => style.background = false,
                                // tmux prints a styled underline as `4:N`.
                                "4" => style.underline = true,
                                "24" | "4:0" => style.underline = false,
                                code if code.starts_with("4:") => style.underline = true,
                                "39" => {
                                    style.foreground = false;
                                    style.qwen_secondary = false;
                                    style.qwen_padded_secondary = false;
                                }
                                "38" | "48" | "58" => {
                                    if parameters[i] == "48" {
                                        style.background = true;
                                    } else if parameters[i] == "38" {
                                        style.muted_fg =
                                            is_muted_extended_fg(&parameters[i + 1..]);
                                        style.foreground = true;
                                    }
                                    if parameters[i] == "38" {
                                        style.foreground = true;
                                        style.qwen_secondary = parameters.get(i + 1..i + 5)
                                            == Some(&["2", "108", "112", "134"][..]);
                                        style.qwen_padded_secondary = parameters.get(i + 1..i + 5)
                                            == Some(&["2", "146", "146", "155"][..]);
                                    }
                                    i += if parameters.get(i + 1) == Some(&"2") {
                                        4
                                    } else {
                                        2
                                    };
                                }
                                code if code.starts_with("38:") => {
                                    let sub: Vec<_> = code.split(':').skip(1).collect();
                                    style.foreground = true;
                                    style.muted_fg = match sub.as_slice() {
                                        ["5", n] => n
                                            .parse::<u8>()
                                            .ok()
                                            .is_some_and(is_muted_256_color),
                                        ["2", r, g, b] | ["2", _, r, g, b] => {
                                            match (
                                                r.parse::<u8>(),
                                                g.parse::<u8>(),
                                                b.parse::<u8>(),
                                            ) {
                                                (Ok(r), Ok(g), Ok(b)) => is_muted_rgb(r, g, b),
                                                _ => false,
                                            }
                                        }
                                        _ => false,
                                    };
                                }
                                code if code.parse::<u8>().is_ok_and(|code| {
                                    (30..=37).contains(&code) || (90..=97).contains(&code)
                                }) =>
                                {
                                    style.foreground = true;
                                    style.muted_fg = code == "90";
                                }
                                code if code.parse::<u8>().is_ok_and(|code| {
                                    (40..=47).contains(&code) || (100..=107).contains(&code)
                                }) =>
                                {
                                    style.background = true
                                }
                                code if code.parse::<u8>().is_ok_and(|code| {
                                    (30..=37).contains(&code) || (90..=97).contains(&code)
                                }) =>
                                {
                                    style.foreground = true;
                                    style.qwen_secondary = false;
                                    style.qwen_padded_secondary = false;
                                }
                                _ => {}
                            }
                            i += 1;
                        }
                    }
                    break;
                }
                code.push(ch);
            }
        } else {
            result.push((ch, *style));
        }
    }
    result
}

fn is_muted_extended_fg(params: &[&str]) -> bool {
    match params.first().copied() {
        Some("5") => params
            .get(1)
            .and_then(|value| value.parse::<u8>().ok())
            .is_some_and(is_muted_256_color),
        Some("2") => match (
            params.get(1).and_then(|value| value.parse::<u8>().ok()),
            params.get(2).and_then(|value| value.parse::<u8>().ok()),
            params.get(3).and_then(|value| value.parse::<u8>().ok()),
        ) {
            (Some(r), Some(g), Some(b)) => is_muted_rgb(r, g, b),
            _ => false,
        },
        _ => false,
    }
}

fn is_muted_256_color(code: u8) -> bool {
    match code {
        // Bright black (dark gray).
        8 => true,
        // 6x6x6 color cube: check low-chroma mid-tone gray/slate (e.g. agy's
        // 38;5;103 first-turn placeholder #8787af).
        16..=231 => {
            const LEVELS: [u8; 6] = [0x00, 0x5f, 0x87, 0xaf, 0xd7, 0xff];
            let index = code - 16;
            let r = LEVELS[(index / 36) as usize];
            let g = LEVELS[((index / 6) % 6) as usize];
            let b = LEVELS[(index % 6) as usize];
            is_muted_rgb(r, g, b)
        }
        // 24-step grayscale ramp (0x08..=0xee).
        232..=255 => {
            let v = 8 + 10 * (code - 232);
            is_muted_rgb(v, v, v)
        }
        _ => false,
    }
}

fn is_muted_rgb(r: u8, g: u8, b: u8) -> bool {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    // Low-chroma mid-tone gray/slate: excludes dark text on light themes,
    // bright/white text on dark themes, and saturated syntax-highlighted text.
    (60..=195).contains(&max) && max - min <= 48
}

fn styled_row(row: &str) -> Vec<(char, bool)> {
    styled_cells(row, &mut TerminalStyle::default())
        .into_iter()
        .map(|(ch, style)| (ch, style.dim))
        .collect()
}

/// Claude paints its own caret in reverse video over the first letter of a dim
/// placeholder in its empty composer, such as "Press up to edit queued
/// messages" while a message is queued or an idle suggestion. Accept exactly
/// that shape from the cursor column: one non-blank reverse cell, immediately
/// followed by dim text (possibly a space after a one-letter word), then only
/// blank or dim cells without reverse video, with visible dim continuation.
/// The caret on a draft's first letter is followed by normal text, and a lone
/// reverse character has no dim continuation; both remain drafts.
fn claude_caret_placeholder(cells: &[(char, TerminalStyle)]) -> bool {
    let [(caret, caret_style), rest @ ..] = cells else {
        return false;
    };
    caret_style.inverse
        && !caret.is_whitespace()
        && rest.first().is_some_and(|(_, style)| style.dim)
        && rest
            .iter()
            .any(|(ch, style)| style.dim && !ch.is_whitespace())
        && rest
            .iter()
            .all(|(ch, style)| !style.inverse && (style.dim || ch.is_whitespace()))
}

/// Released Codex uses a double chevron for Ultra's live composer. This is
/// only its prefix; callers still verify the cursor, styles and full input
/// boundary, or an exact command/draft under the usual native identity guards.
pub(super) fn codex_prompt(row: &str) -> Option<&str> {
    row.strip_prefix('›').or_else(|| row.strip_prefix('»'))
}

fn prompt_empty(agent: &str, row: &str, previous: &str, screen: &str, cursor: usize) -> bool {
    let styled = styled_row(row);
    let plain: String = styled.iter().map(|(ch, _)| ch).collect();
    let previous: String = styled_row(previous).iter().map(|(ch, _)| ch).collect();
    match agent {
        "codex" => {
            cursor == 2
                && codex_prompt(&plain).is_some_and(|tail| tail.is_empty() || tail.starts_with(' '))
                && styled
                    .iter()
                    .skip(2)
                    .all(|(ch, dim)| ch.is_whitespace() || *dim)
        }
        "claude" => {
            // Native Claude uses a non-breaking space after its prompt glyph.
            let mut chars = plain.chars();
            cursor == 2
                && matches!(chars.next(), Some('❯' | '>'))
                && chars.next().is_none_or(char::is_whitespace)
                && (styled
                    .iter()
                    .skip(2)
                    .all(|(ch, dim)| ch.is_whitespace() || *dim)
                    || styled_cells(row, &mut TerminalStyle::default())
                        .get(2..)
                        .is_some_and(claude_caret_placeholder))
        }
        "kimi" => {
            // kimi-code 2.x uses a boxed > prompt; its shell mode uses !.
            if cursor == 5
                && plain.starts_with(" │ > ")
                && previous.trim_start().starts_with('╭')
                && plain.chars().skip(5).collect::<String>().trim() == "│"
            {
                return true;
            }
            let recent: Vec<_> = screen.lines().rev().take(5).collect();
            let agent_mode = recent.iter().any(|line| {
                let plain: String = styled_row(line).iter().map(|(ch, _)| ch).collect();
                let words: Vec<_> = plain.split_whitespace().collect();
                words.iter().take(4).any(|word| *word == "agent")
                    && !words.iter().take(4).any(|word| *word == "shell")
            });
            // The older Python kimi-cli uses an unboxed panel and mode footer.
            agent_mode && (cursor == 1 && plain.trim().is_empty() && previous.contains(" input "))
        }
        "agy" => {
            let cells = styled_cells(row, &mut TerminalStyle::default());
            let prev_trimmed = previous.trim();
            let top_rule = prev_trimmed.chars().count() >= 12
                && prev_trimmed.chars().all(|ch| "─━╌".contains(ch));
            cursor == 2
                && top_rule
                && (plain.starts_with("> ") || plain == ">")
                && cells
                    .iter()
                    .skip(2)
                    .all(|(ch, style)| ch.is_whitespace() || style.dim || style.muted_fg)
        }
        "qwen" => qwen_prompt_empty(row, &previous, cursor),
        "hermes" => hermes_prompt_empty(row, &previous, cursor),
        _ => false,
    }
}

/// Qwen Code 0.27.4's composer: a full-width rule, then the mode glyph at the
/// left edge (`>` default, `*` YOLO; `!` shell mode is refused) and a space, its caret an
/// underlined cell at column 2 and, when empty, only its placeholder after it
/// ("Type your message or @path/to/file"), drawn in a set colour. A draft is in
/// the default colour and moves the caret past its text.
/// A Hermes rule: full width, possibly titled (`──── reply preview ─`).
fn hermes_rule(row: &str) -> bool {
    row.starts_with('─') && row.trim_end().ends_with('─') && row.chars().filter(|ch| *ch == '─').count() >= 12
}

/// Hermes Agent's empty prompt (0.23.2): `❯ ` below its rule with the caret
/// after it and only an italic placeholder beyond. A busy turn's `☤ ❯` and an
/// approval's `⚠ ❯` are never ready: Enter would redirect or answer them.
fn hermes_prompt_empty(row: &str, previous: &str, cursor: usize) -> bool {
    let cells = styled_cells(row, &mut TerminalStyle::default());
    cursor == 2
        && hermes_rule(previous)
        && matches!(cells.first(), Some(('❯', _)))
        && cells.get(1).is_some_and(|(ch, _)| *ch == ' ')
        && cells.iter().skip(2).all(|(ch, style)| ch.is_whitespace() || style.italic)
}

/// Hermes Agent's draft: the rows between its two rules around the cursor,
/// the first after `❯ `, the others after their two-column indent. None for
/// its empty prompt and outside that frame.
pub(super) fn hermes_draft(screen: &str, cursor_y: usize) -> Option<String> {
    let rows: Vec<String> = screen.lines().map(|row| styled_row(row).iter().map(|(ch, _)| ch).collect()).collect();
    let cursor = cursor_y.min(rows.len().checked_sub(1)?);
    let start = (1..=cursor).rev().take_while(|&index| !hermes_rule(&rows[index])).find(|&index| hermes_rule(&rows[index - 1]) && rows[index].starts_with("❯ "))?;
    if composer_empty("hermes", screen, 2, start) {
        return None;
    }
    let mut lines = vec![rows[start].strip_prefix("❯ ")?.trim_end().to_owned()];
    for row in &rows[start + 1..] {
        if hermes_rule(row) {
            let text = lines.join("
").trim_end().to_owned();
            return (!text.trim().is_empty()).then_some(text);
        }
        lines.push(row.strip_prefix("  ").unwrap_or(row).trim_end().to_owned());
    }
    None
}

const QWEN_PLACEHOLDERS: [&str; 4] = [
    "Type your message or @path/to/file", "Введите сообщение или @путь/к/файлу",
    "Enter a prompt or /usage", "Введите запрос или /usage",
];

fn qwen_prompt_empty(row: &str, previous: &str, cursor: usize) -> bool {
    let cells = styled_cells(row, &mut TerminalStyle::default());
    let Some(margin) = qwen_margin(previous) else { return false };
    let Some([('>' | '*', _), (' ', _), (first, caret), rest @ ..]) = cells.get(margin..) else { return false };
    if cursor != margin + 2 || !cells[..margin].iter().all(|(ch, _)| *ch == ' ')
        || !(caret.underline || caret.inverse) {
        return false;
    }
    let tail: String = rest.iter().map(|(ch, _)| ch).collect();
    let secondary = |style: &TerminalStyle| {
        (style.qwen_secondary || (margin == 2 && style.qwen_padded_secondary))
            && !style.underline && !style.inverse && !style.background
    };
    if *first == ' ' {
        return tail.trim().is_empty()
            || (QWEN_PLACEHOLDERS.contains(&tail.trim())
                && rest.iter().all(|(ch, style)| ch.is_whitespace() || secondary(style) || style.dim));
    }
    // Ink 0.29.1 draws the first suggestion character under its default-color
    // caret and the rest in the secondary color. A colored draft or a caret
    // without visible secondary text is insufficient.
    !first.is_whitespace() && !first.is_control()
        && caret.underline && !caret.inverse && !caret.foreground && !caret.dim && !caret.background
        && !tail.trim().is_empty()
        && rest.iter().all(|(ch, style)| ch.is_whitespace() || secondary(style))
}

// Ink 0.29.9 insets both borders and the prompt by two cells. Never trim
// arbitrary whitespace: both borders and every input row must agree.
fn qwen_margin(row: &str) -> Option<usize> {
    let margin = if row.starts_with("  ") { 2 } else { 0 };
    qwen_rule(&row[margin..]).then_some(margin)
}

fn qwen_rule(row: &str) -> bool {
    row.chars().count() >= 12 && row.chars().all(|ch| "─━".contains(ch))
}

/// Kimi's startup progress frame: its spinner-led preparation banner is the
/// first non-blank row and the rest of the frame holds only the bordered
/// progress box. A live session has content above its composer and its status
/// footer below the box, so a transcript row that quotes the banner cannot
/// make the session look like it is still preparing.
fn kimi_preparing(screen: &str) -> bool {
    let rows: Vec<String> = screen
        .lines()
        .map(|row| styled_row(row).iter().map(|(ch, _)| ch).collect())
        .collect();
    let Some(first) = rows.iter().position(|row| !row.trim().is_empty()) else {
        return false;
    };
    spinner_banner(&rows[first])
        && rows[first + 1..].iter().all(|row| {
            let row = row.trim();
            row.is_empty() || progress_box_row(row)
        })
}

/// The preparation banner's own row: a spinner cell, then its progress line.
fn spinner_banner(row: &str) -> bool {
    let row = row.trim();
    let mut chars = row.chars();
    matches!(chars.next(), Some(ch) if ('\u{2800}'..='\u{28ff}').contains(&ch))
        && chars.as_str().trim_start().starts_with("Preparing Kimi Code")
}

/// A row of the startup progress box: its borders and the bordered `> ` row.
fn progress_box_row(row: &str) -> bool {
    row.starts_with(['╭', '│', '╰'])
        && row.chars().all(|ch| ch.is_whitespace() || "╭╮╰╯─│>".contains(ch))
}

/// Cursor at the start is not evidence that the entire composer is empty: a
/// multiline draft can continue underneath it. Scan until the provider's input
/// boundary, preserving ANSI state across rows as tmux capture-pane does.
pub(super) fn composer_empty(agent: &str, screen: &str, cursor_x: usize, cursor_y: usize) -> bool {
    composer_empty_for_model(agent, screen, cursor_x, cursor_y, None)
}

/// Claude Code 2.1.312 draws the input as `rule, ❯, rule, footer` with an effort
/// line above the top rule ("● high · /effort"), and parks its idle caret on
/// any of those rows. The empty prompt row makes the frame unambiguous: a draft
/// fills that row and this never accepts it. Older layouts keep their own
/// prompt-row check; this only answers where the caret sits.
fn claude_input_frame_empty(screen: &str, cursor_y: usize) -> bool {
    let lines: Vec<&str> = screen.lines().collect();
    let plain = |index: usize| -> Option<String> {
        lines.get(index).map(|row| styled_row(row).iter().map(|(ch, _)| ch).collect())
    };
    let empty_prompt = |index: usize| {
        plain(index).is_some_and(|text| {
            let mut chars = text.chars();
            matches!(chars.next(), Some('❯' | '>')) && chars.all(char::is_whitespace)
        })
    };
    let rule = |index: usize| {
        plain(index).is_some_and(|text| {
            !text.starts_with(char::is_whitespace)
                && text.chars().count() >= 12
                && text.chars().all(|ch| "─━╌".contains(ch))
        })
    };
    let effort = |index: usize| {
        plain(index).is_some_and(|text| {
            let text = text.trim();
            text.starts_with('●') && text.contains("/effort")
        })
    };
    for composer in 0..lines.len() {
        if !empty_prompt(composer) || !rule(composer + 1) {
            continue;
        }
        // Only the 2.1.312 frame: the effort line, the top rule, the composer,
        // the bottom rule and its footer. An older layout with the effort on
        // the footer keeps its fail-closed caret handling.
        if composer < 2 || !rule(composer - 1) || !effort(composer - 2) {
            continue;
        }
        // The caret may rest anywhere around this frame: on it, above it, or on
        // a blank row below it. Text below the footer (a dialog) means the
        // screen is not a plain empty input.
        let footer = composer + 2;
        let blank = |index: usize| {
            lines.get(index).is_none_or(|row| styled_row(row).iter().all(|(ch, _)| ch.is_whitespace()))
        };
        if cursor_y <= footer || ((footer + 1)..=cursor_y).all(blank) {
            return true;
        }
    }
    false
}

fn codex_rule_width(row: &str) -> Option<usize> {
    let cells = styled_cells(row, &mut TerminalStyle::default());
    cells.iter().all(|(ch, cell)| *ch == '─' && !cell.background && !cell.inverse && !cell.dim)
        .then_some(cells.len())
}

/// Codex draws a full-width rule above and below the composer when its theme
/// does not shade the input. Adjacent, matching rules enclose only the empty
/// placeholder, so the status area can wrap or disappear independently.
fn codex_empty_between_rules(above: &str, prompt: &str, below: &str) -> bool {
    const PLACEHOLDER: &str = "Ask Codex to do anything";
    let Some(width) = codex_rule_width(above) else { return false; };
    // Codex leaves two cells at the left of the textarea and one at the right.
    let available = width.saturating_sub(3);
    if available < "Ask Codex".len() || codex_rule_width(below) != Some(width) {
        return false;
    }
    let cells = styled_cells(prompt, &mut TerminalStyle::default());
    let [(marker, style), (' ', _), text @ ..] = cells.as_slice() else { return false; };
    if !matches!(marker, '›' | '»') || style.dim || style.inverse
        || text.iter().any(|(ch, cell)| cell.inverse || (!ch.is_whitespace() && !cell.dim))
    {
        return false;
    }
    let visible: String = text.iter().map(|(ch, _)| ch).collect();
    visible.trim_end() == PLACEHOLDER[..available.min(PLACEHOLDER.len())].trim_end()
}

// A local model has no GPT prefix. Accept its native footer only when the
// model/effort label matches this exact session's confirmed or launch model.
fn codex_model_footer(footer: &str, model: Option<&str>) -> bool {
    let Some(model) = model.filter(|model| !model.is_empty()) else { return false; };
    let label = footer.trim_start().split(" · ").next().unwrap_or("");
    let mut words = label.split_whitespace();
    words.next().is_some_and(|word| word.eq_ignore_ascii_case(model))
        && words.next().is_some_and(|effort| {
            ["default", "none", "minimal", "low", "medium", "high", "xhigh", "max", "ultra"].contains(&effort)
        })
        && words.next().is_none()
}

/// Codex's one-line model/folder status: this session's exact model or a GPT
/// label, then a folder.
fn codex_status_row(plain: &str, model: Option<&str>) -> bool {
    codex_draft_status(plain, model, false)
}

fn codex_draft_status(plain: &str, model: Option<&str>, allow_home: bool) -> bool {
    let footer = plain.to_ascii_lowercase();
    (codex_model_footer(plain, model) || footer.trim_start().starts_with("gpt-"))
        && footer.split_once(" · ").is_some_and(|(_, path)| {
            (allow_home && path.split(" · ").next() == Some("~"))
                || shown_path::status_folder(path, crate::platform::home().as_deref())
        })
}

fn codex_warning_footer(row: &str) -> bool {
    let plain: String = styled_row(row).iter().map(|(ch, _)| ch).collect();
    let Some(rest) = plain.trim().strip_prefix("⚠ ") else { return false; };
    let (count, tail) = rest.split_once(' ').unwrap_or((rest, ""));
    !count.is_empty() && count.len() <= 9 && count.bytes().all(|ch| ch.is_ascii_digit())
        && count.parse::<u32>().is_ok_and(|value| value > 0)
        && matches!(tail, "" | "warning · f2 to view" | "warnings · f2 to view" | "· f2")
}

// The live goal indicator uses a compact descending duration, e.g. 0s or 11h 51m.
fn codex_active_goal(status: &str) -> bool {
    let Some(elapsed) = status.strip_prefix("Pursuing goal (").and_then(|s| s.strip_suffix(')')) else {
        return false;
    };
    let mut previous = 4;
    elapsed.split(' ').all(|part| {
        let Some((unit, digits)) = part.as_bytes().split_last() else { return false; };
        let Some(rank) = b"smhd".iter().position(|u| u == unit) else { return false; };
        let valid = rank < previous && !digits.is_empty()
            && digits.len() <= 9 && digits.iter().all(u8::is_ascii_digit);
        previous = rank;
        valid
    })
}

/// Native 0.167 adds an agent-picker hint; 0.169 uses a return-to-latest
/// hint while its transcript is scrolled above the live composer. Accept only
/// these fixed rows and the native goal and warning indicators.
fn codex_shortcuts_footer(plain: &str) -> bool {
    let plain = plain.trim();
    if plain.starts_with("? for shortcuts") {
        return true;
    }
    let Some(tail) = [
        "← for agents · ? for shortcuts",
        "← for agents",
        "enter/esc latest · ? shortcuts",
    ]
    .iter()
    .find_map(|prefix| plain.strip_prefix(prefix)) else {
        return false;
    };
    if tail.is_empty() {
        return true;
    }
    if !tail.starts_with(' ') {
        return false;
    }
    let status = tail.trim_start();
    if codex_warning_footer(status) {
        return true;
    }
    let (goal, warning) = status.split_once(" · ").map_or((status, None), |(goal, tail)| (goal, Some(tail)));
    (goal == "Goal paused (/goal resume)" || codex_active_goal(goal))
        && warning.is_none_or(codex_warning_footer)
}


/// Codex 0.172 can shorten the navigation hints to make room for this
/// passive goal state. It describes an earlier provider refusal and is not
/// the native rate-limit or goal-resume choice dialog.
fn codex_usage_limited_goal_footer(plain: &str) -> bool {
    let Some(tail) = plain.strip_prefix("  ← for agents") else {
        return false;
    };
    let tail = tail.strip_prefix(" · ? for shortcuts").unwrap_or(tail);
    let Some(tail) = tail.strip_prefix(' ') else {
        return false;
    };
    let Some(warning) = tail
        .trim_start_matches(' ')
        .strip_prefix("Goal hit usage limits (/goal resume)")
    else {
        return false;
    };
    warning.is_empty()
        || warning
            .strip_prefix(" · ")
            .is_some_and(codex_warning_footer)
}


/// A read-only hint for the additional native width read. It grants no input:
/// the caller must match the footer again against that backend's actual width.
pub(super) fn codex_wrapped_columns(record: &Value, screen: &str, x: usize, y: usize) -> Option<usize> {
    use unicode_width::UnicodeWidthStr;
    if record["agent"] != "codex" { return None; }
    // History can contain OSC hyperlink targets, which are not display cells.
    // Only the live composer/footer can hint at its wrapping; the selected
    // backend must still supply the authoritative width before input is allowed.
    let columns = screen
        .lines()
        .skip(y)
        .map(|line| {
            styled_row(line)
                .iter()
                .map(|(ch, _)| ch)
                .collect::<String>()
                .width()
        })
        .max()?;
    codex_wrapped_empty(record, screen, x, y, columns).then_some(columns)
}

/// A hard-wrapped native model/path footer, with this run's exact folder.
/// Rejoin the exact model/folder, or a bounded title continuation after them.
/// Native word and hyphen wraps need not fill a folder row; title continuations
/// require one necessary word wrap. The native width bounds every row.
pub(super) fn codex_wrapped_empty(
    record: &Value,
    screen: &str,
    x: usize,
    y: usize,
    columns: usize,
) -> bool {
    use unicode_width::UnicodeWidthStr;
    if string(record, "agent") != "codex" || columns <= 2 || string(record, "cwd").is_empty() {
        return false;
    }
    let lines: Vec<_> = screen.lines().collect();
    let Some(input) = lines.get(y) else {
        return false;
    };
    if !styled_row(input)
        .iter()
        .skip(x)
        .any(|(ch, dim)| !ch.is_whitespace() && *dim)
    {
        return false;
    }
    let mut style = TerminalStyle::default();
    let rows: Vec<_> = lines
        .iter()
        .map(|line| {
            let cells = styled_cells(line, &mut style);
            let plain: String = cells.iter().map(|(ch, _)| ch).collect();
            let unshaded = cells
                .iter()
                .filter(|(ch, _)| !ch.is_whitespace())
                .all(|(_, cell)| !cell.background && !cell.inverse);
            let unfaded = cells
                .iter()
                .filter(|(ch, _)| !ch.is_whitespace())
                .all(|(_, cell)| !cell.dim);
            (plain, unshaded, unfaded)
        })
        .collect();
    let Some(first) = (y + 1..rows.len()).find(|&i| !rows[i].0.trim().is_empty()) else {
        return false;
    };
    if first + 2 >= rows.len() {
        return false;
    }
    let last = rows.len() - 1;
    let shortcuts = &rows[last].0;
    if !shortcuts.trim_start().starts_with("← for agents")
        || !codex_shortcuts_footer(shortcuts)
        || !rows[first..].iter().all(|r| r.1)
    {
        return false;
    }
    let model = codex_footer_model(record);
    let first_row = &rows[first].0;
    let Some(label_model) = first_row.split_whitespace().next() else {
        return false;
    };
    if !first_row.starts_with("  ")
        || first_row[2..].starts_with(char::is_whitespace)
        || !codex_status_row(first_row, model)
        || !codex_model_footer(first_row, model.or(Some(label_model)))
    {
        return false;
    }
    let Some((label, path)) = first_row.split_once(" · ") else {
        return false;
    };
    let prefix = format!("{label} · ");
    if rows[first..=last]
        .iter()
        .any(|(row, _, _)| row.width() > columns)
    {
        return false;
    }
    let cwd = string(record, "cwd");
    let home_alias = crate::platform::home().and_then(|home| shown_path::home_alias(cwd, &home));
    let Some(folder) = std::iter::once(cwd)
        .chain(home_alias.as_deref())
        .find(|folder| {
            // Two cells are the native left margin on every physical footer row.
            // Permit no more rows than this exact footer needs at the fresh width.
            let needed = (prefix.width() + folder.width() - 2).div_ceil(columns - 2);
            if last - first != needed {
                return false;
            }
            let windows = shown_path::drive(cwd);
            let Some(mut remaining) = shown_path::strip_prefix(folder, path, windows) else {
                return false;
            };
            for (row, _, _) in &rows[first + 1..last] {
                let Some(part) = row.strip_prefix("  ").filter(|s| !s.trim().is_empty()) else {
                    return false;
                };
                // A native word wrap may consume exactly one separating space.
                // Hyphens and every other character must remain in the capture.
                let rest = shown_path::strip_prefix(remaining, part, windows).or_else(|| {
                    shown_path::strip_prefix(remaining.strip_prefix(' ')?, part, windows)
                });
                let Some(rest) = rest else {
                    return false;
                };
                remaining = rest;
            }
            remaining.is_empty()
        })
        .or_else(|| {
            // A named thread can wrap its title after a complete model/cwd row.
            // The title is decoration, never an identity or input-authority source.
            if model.is_none() || last - first != 2 || !rows[first..last].iter().all(|row| row.2)
                || !shortcuts.trim_start().starts_with("← for agents · ? for shortcuts")
            {
                return None;
            }
            std::iter::once(cwd)
                .chain(home_alias.as_deref())
                .find(|folder| {
                    wrapped_title::matches(
                        folder,
                        first_row,
                        &rows[first + 1].0,
                        columns,
                        shown_path::drive(cwd),
                    )
                })
        })
    else {
        return false;
    };
    // Folding footer rows does not move the cursor or alter the composer.
    // Reuse its existing cursor, placeholder and input-boundary checks.
    let folded = format!(
        "{}\n\x1b[0m{prefix}{folder}\n{}",
        lines[..first].join("\n"),
        lines[last]
    );
    composer_empty_for_model("codex", &folded, x, y, model)
}

pub(super) fn codex_footer_model(record: &Value) -> Option<&str> {
    if let Some(model) = record["model"].as_str().filter(|model| !model.is_empty()) {
        return Some(model);
    }
    // SessionStart can be deferred until the first turn. In that case the
    // saved native launch argv, not an unrelated account/model, is evidence.
    let args = record["base"].as_array()?;
    let mut model = None;
    for (index, arg) in args.iter().enumerate() {
        let Some(arg) = arg.as_str() else { continue; };
        if arg == "--" { break; }
        if ["-m", "--model"].contains(&arg) {
            model = args.get(index + 1).and_then(Value::as_str);
        } else if let Some(value) = arg.strip_prefix("--model=") {
            model = Some(value);
        }
    }
    model
}

fn composer_empty_for_model(agent: &str, screen: &str, cursor_x: usize, cursor_y: usize, model: Option<&str>) -> bool {
    // Kimi's startup progress screen draws its own bordered `> ` box before
    // the TUI opens a session (zerus-vg4mm). Its row and borders match the
    // boxed composer below, but nothing can be typed into it: the launch
    // prompt would be sent into a frame that is about to be replaced.
    if agent == "kimi" && kimi_preparing(screen) {
        return false;
    }
    let lines: Vec<_> = screen.lines().collect();
    let Some(row) = lines.get(cursor_y) else {
        return false;
    };
    let previous = cursor_y
        .checked_sub(1)
        .and_then(|y| lines.get(y))
        .copied()
        .unwrap_or("");
    if !prompt_empty(agent, row, previous, screen, cursor_x) {
        // Claude Code 2.1.312 frames the composer with an unindented rule above
        // and below and can leave its idle caret outside the prompt row (on the
        // rule or the footer) with the effort line above it. The empty frame is
        // the evidence then; a draft fills the prompt row and is refused here.
        if agent == "claude" && claude_input_frame_empty(screen, cursor_y) {
            return true;
        }
        return false;
    }
    if agent == "codex" && lines.get(cursor_y + 1).is_some_and(|below| {
        codex_empty_between_rules(previous, row, below)
    }) {
        // Keep the native border proof for clipped and wrapped layouts.
        // Check a complete model + shortcuts footer for an overlay.
        if let [_, status, shortcuts, ..] = &lines[cursor_y + 1..] {
            if codex_status_row(&settle::plain(status), model) && !settle::plain(shortcuts).trim().is_empty() {
                // Codex 0.174 wraps a long status row (its title) onto indented
                // continuation rows at a narrow width; the footer follows them.
                let mut footer = cursor_y + 3;
                while !codex_framed_footer(&lines[footer..])
                    && footer < cursor_y + 5
                    && lines.get(footer).is_some_and(|row| {
                        let plain = settle::plain(row);
                        plain.starts_with("  ") && !plain.trim().is_empty()
                    })
                {
                    footer += 1;
                }
                return codex_framed_footer(&lines[footer.min(lines.len())..]);
            }
        }
        return true;
    }
    if agent == "agy" {
        let mut style = TerminalStyle::default();
        for row in lines.iter().take(cursor_y + 1) {
            styled_cells(row, &mut style);
        }
        for (offset, row) in lines.iter().enumerate().skip(cursor_y + 1) {
            let cells = styled_cells(row, &mut style);
            let plain: String = cells.iter().map(|(ch, _)| ch).collect();
            let trimmed = plain.trim();
            if trimmed.is_empty() {
                continue;
            }
            if !plain.starts_with(char::is_whitespace)
                && trimmed.chars().count() >= 12
                && trimmed.chars().all(|ch| "─━╌".contains(ch))
            {
                let footer = lines
                    .iter()
                    .skip(offset + 1)
                    .map(|line| {
                        styled_row(line)
                            .iter()
                            .map(|(ch, _)| ch)
                            .collect::<String>()
                    })
                    .find(|line| !line.trim().is_empty())
                    .unwrap_or_default();
                return !footer.trim_start().to_ascii_lowercase().starts_with("esc to cancel");
            }
            if !cells
                .iter()
                .all(|(ch, cell)| ch.is_whitespace() || cell.dim || cell.muted_fg)
            {
                return false;
            }
        }
        return false;
    }
    if agent == "qwen" {
        // A focused empty Qwen composer has exactly one row between its
        // rules. Even a blank continuation can belong to a multiline draft.
        return lines.get(cursor_y + 1).is_some_and(|bottom| {
            let bottom = settle::plain(bottom);
            let top = settle::plain(previous);
            qwen_margin(&bottom) == qwen_margin(&top) && bottom.chars().count() == top.chars().count()
        });
    }
    let prompt_cells = styled_row(row);
    let placeholder = prompt_cells
        .iter()
        .skip(cursor_x)
        .any(|(ch, dim)| !ch.is_whitespace() && *dim);
    let mut style = TerminalStyle::default();
    let mut input_background = false;
    for (index, row) in lines.iter().enumerate().take(cursor_y + 1) {
        let cells = styled_cells(row, &mut style);
        if index == cursor_y {
            input_background =
                style.background || cells.iter().skip(cursor_x).any(|(_, cell)| cell.background);
        }
    }
    let boxed_kimi = agent == "kimi" && cursor_x == 5;
    let mut previous_blank = false;
    for (index, row) in lines.iter().enumerate().skip(cursor_y + 1) {
        let cells = styled_cells(row, &mut style);
        let plain: String = cells.iter().map(|(ch, _)| ch).collect();
        if boxed_kimi {
            // Input text always stays inside │…│; the separate bottom border
            // cannot be confused with a continuation beginning with spaces.
            if plain.starts_with(" ╰")
                && plain.trim_end().ends_with('╯')
                && plain
                    .chars()
                    .all(|ch| ch.is_whitespace() || "╰╯─".contains(ch))
            {
                return true;
            }
            if !plain.starts_with(" │") || plain.chars().skip(2).collect::<String>().trim() != "│"
            {
                return false;
            }
            continue;
        }
        if plain.trim().is_empty() {
            previous_blank = true;
            continue;
        }
        // Claude and Python kimi-cli terminate the input with an unindented
        // full-width separator. Draft continuation lines have an input indent.
        if (matches!(agent, "claude" | "kimi" | "qwen")
            && !plain.starts_with(char::is_whitespace)
            && plain.chars().count() >= 12
            && plain.chars().all(|ch| "─━╌".contains(ch)))
            || (agent == "hermes" && hermes_rule(&plain))
        {
            return true;
        }
        if agent == "codex"
            && (input_background || placeholder)
            && previous_blank
            && cells
                .iter()
                .filter(|(ch, _)| !ch.is_whitespace())
                .all(|(_, cell)| !cell.background)
            && index + 2 >= lines.len()
        {
            // Codex's shaded composer ends at its unshaded model/help footer.
            // Unknown layouts fail closed instead of treating arbitrary text
            // as status. A configured footer can always use the Terminal tab.
            let footer = plain.to_ascii_lowercase();
            let exact_model = codex_model_footer(&plain, model);
            if exact_model || ["gpt-", "context", "tokens", "? for shortcuts", "%"]
                .iter()
                .any(|token| footer.contains(token))
            {
                // Codex can render its composer without a shaded background
                // (for example an unfocused pane or a terminal theme). A dim
                // placeholder plus the actual shortcuts footer identifies this
                // layout; an arbitrary blank first line of a draft does not.
                // Codex 0.153 can show only its model/path footer, without
                // shortcuts. Require the dim placeholder and exact one-line
                // model/path shape; drafts never retain that placeholder.
                // Windows Codex prints `~\…` or a drive path (`shown_path`).
                let single_line_footer = placeholder
                    && lines[index + 1..].iter().all(|line| line.trim().is_empty() || codex_warning_footer(line))
                    && codex_status_row(&plain, model);
                return input_background || single_line_footer
                    || lines.last().is_some_and(|line| {
                        let footer: String = styled_row(line).iter().map(|(ch, _)| ch).collect();
                        codex_shortcuts_footer(&footer)
                            || (index == cursor_y + 2
                                && index + 2 == lines.len()
                                && exact_model
                                && codex_status_row(&plain, model)
                                && codex_usage_limited_goal_footer(&footer)
                                && prompt_cells
                                    .iter()
                                    .skip(cursor_x)
                                    .map(|(ch, _)| *ch)
                                    .collect::<String>()
                                    .trim_end()
                                    == "Ask Codex to do anything"
                                && styled_cells(line, &mut style)
                                    .iter()
                                    .all(|(ch, cell)| {
                                        ch.is_whitespace() || (!cell.background && !cell.inverse)
                                    }))
                    });
            }
        }
        return false;
    }
    !boxed_kimi
}

fn codex_framed_footer(following: &[&str]) -> bool {
    let [shortcuts, rest @ ..] = following else { return false; };
    if !rest.iter().all(|row| settle::plain(row).trim().is_empty()) {
        return false;
    }
    let mut style = TerminalStyle::default();
    let shortcuts = styled_cells(shortcuts, &mut style);
    if shortcuts.iter().any(|(ch, cell)| {
        !ch.is_whitespace() && (cell.background || cell.inverse)
    }) {
        return false;
    }
    let shortcuts: String = shortcuts.iter().map(|(ch, _)| ch).collect();
    let shortcuts = shortcuts.trim();
    codex_warning_footer(shortcuts)
        || match shortcuts.strip_prefix("? for shortcuts") {
            Some("") => true,
            Some(tail) => tail.starts_with(' ') && codex_warning_footer(tail),
            None => codex_shortcuts_footer(shortcuts),
        }
}

pub(super) fn checked_terminal(record: &Value, empty: bool) -> Result<()> {
    if record["agent"] == "cursor" { return cursor::ready(record, empty); }
    terminal_check(record, empty, false)
}

/// Use the native queue's bounded screen read for its empty-composer check.
pub(super) fn checked_queue_terminal(
    record: &Value,
    capture: impl Fn(&str) -> Result<Vec<u8>>,
) -> Result<()> {
    if codex_tasks::multiple(record) {
        return Err("Codex has separate native tasks; this Terminal action cannot verify the selected conversation".into());
    }
    terminal_gate_with_capture(record, true, false, backend::current(), &capture, false).map_err(Gate::reason)
}

/// The gate before a task input's first byte, with its typed refusal.
fn checked_send_gate(record: &Value) -> std::result::Result<(), Gate> {
    terminal_gate_on(record, true, true, backend::current())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(in crate::state) fn checked_send_terminal(record: &Value) -> Result<()> {
    if codex_tasks::multiple(record) {
        return Err("Codex task settings cannot verify the selected native conversation".into());
    }
    terminal_check(record, true, true)
}

fn terminal_check(record: &Value, empty: bool, sending: bool) -> Result<()> {
    terminal_check_on(record, empty, sending, backend::current())
}

/// The same native floor using this operation's explicit owned backend.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) fn checked_terminal_on(record: &Value, empty: bool, terminal: &dyn backend::TerminalBackend) -> Result<()> {
    terminal_check_on(record, empty, false, terminal)
}

fn terminal_check_on(
    record: &Value,
    empty: bool,
    sending: bool,
    terminal: &dyn backend::TerminalBackend,
) -> Result<()> {
    if codex_tasks::multiple(record) && !sending {
        return Err("Codex has separate native tasks; this Terminal action cannot verify the selected conversation".into());
    }
    terminal_gate_on(record, empty, sending, terminal).map_err(Gate::reason)
}

/// Why a task input was refused before its first byte (zerus-63rru.79): its
/// sentence, and whether the session waits for a person. `Waiting` is set
/// only where the check finds that: the record's phase says the agent waits
/// for a question's answer or an approval, or the terminal's composer is not
/// an empty agent prompt (a question, a dialog or an unsent draft, or a
/// prompt queued while the agent works). Every other refusal is `Other`.
/// Nothing reads the cause from a sentence.
///
/// A dialog its own detector read from the live screen waits for a person
/// too (zerus-63rru.83), and `Waiting` then carries which one: the typed
/// name the task command's answer gives the actor, and the clause a card's
/// sentence names. The name is the detector's typed result, never read from
/// a sentence.
#[derive(Debug)]
pub(crate) enum Gate {
    Waiting {
        reason: String,
        dialog: Option<Dialog>,
    },
    Other(String),
    PendingInput(String),
    NotIdle,
}
impl Gate {
    pub(crate) fn reason(self) -> String {
        match self {
            Gate::Waiting { reason, .. } | Gate::Other(reason) | Gate::PendingInput(reason) => reason,
            Gate::NotIdle => "The agent is not idle; the team reminder was not sent.".into(),
        }
    }
    pub(crate) fn dialog(&self) -> Option<Dialog> {
        match self {
            Gate::Waiting { dialog, .. } => *dialog,
            Gate::Other(_) | Gate::PendingInput(_) | Gate::NotIdle => None,
        }
    }
}

/// The dialogs a waiting terminal shows, with a witness fixture for each
/// (zerus-63rru.83). The ones without a fixture stay ordinary refusals and
/// are listed in the report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Dialog {
    ClaudeApproval,
    ClaudeResume,
    ClaudeUsageLimit,
    ClaudeTrust,
    CodexTrust,
    CodexHooksTrust,
    CodexUpdate,
    CodexRateLimit,
    CodexGoalResume,
    KimiTrust,
    AgyTrust,
    AgyApproval,
}
impl Dialog {
    /// The typed name the task command's answer carries.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Dialog::ClaudeApproval => "claude_approval",
            Dialog::ClaudeResume => "claude_resume",
            Dialog::ClaudeUsageLimit => "claude_usage_limit",
            Dialog::ClaudeTrust => "claude_trust",
            Dialog::CodexTrust => "codex_trust",
            Dialog::CodexHooksTrust => "codex_hooks_trust",
            Dialog::CodexUpdate => "codex_update",
            Dialog::CodexRateLimit => "codex_rate_limit",
            Dialog::CodexGoalResume => "codex_goal_resume",
            Dialog::KimiTrust => "kimi_trust",
            Dialog::AgyTrust => "agy_trust",
            Dialog::AgyApproval => "agy_approval",
        }
    }
    /// The clause a card's sentence names, for a typed name.
    pub(crate) fn clause(self) -> &'static str {
        match self {
            Dialog::ClaudeApproval => "a tool or safety approval",
            Dialog::ClaudeResume => "a conversation resume choice",
            Dialog::ClaudeUsageLimit => "a usage-limit choice",
            Dialog::ClaudeTrust => "a folder trust approval",
            Dialog::CodexTrust => "a folder trust approval",
            Dialog::CodexHooksTrust => "a hook trust review",
            Dialog::CodexUpdate => "an update choice",
            Dialog::CodexRateLimit => "a rate limit choice",
            Dialog::CodexGoalResume => "a goal resume choice",
            Dialog::KimiTrust => "a folder trust approval",
            Dialog::AgyTrust => "a folder trust approval",
            Dialog::AgyApproval => "a tool approval",
        }
    }
}

/// The clause a known dialog's typed name says, for the actor's card
/// sentence (zerus-63rru.83). Nothing parses a sentence.
pub(crate) fn dialog_clause(name: &str) -> Option<&'static str> {
    match name {
        "claude_approval" => Some(Dialog::ClaudeApproval.clause()),
        "claude_resume" => Some(Dialog::ClaudeResume.clause()),
        "claude_usage_limit" => Some(Dialog::ClaudeUsageLimit.clause()),
        "claude_trust" => Some(Dialog::ClaudeTrust.clause()),
        "codex_trust" => Some(Dialog::CodexTrust.clause()),
        "codex_hooks_trust" => Some(Dialog::CodexHooksTrust.clause()),
        "codex_update" => Some(Dialog::CodexUpdate.clause()),
        "codex_rate_limit" => Some(Dialog::CodexRateLimit.clause()),
        "codex_goal_resume" => Some(Dialog::CodexGoalResume.clause()),
        "kimi_trust" => Some(Dialog::KimiTrust.clause()),
        "agy_trust" => Some(Dialog::AgyTrust.clause()),
        "agy_approval" => Some(Dialog::AgyApproval.clause()),
        _ => None,
    }
}
impl From<String> for Gate {
    fn from(reason: String) -> Self {
        Gate::Other(reason)
    }
}
impl From<&str> for Gate {
    fn from(reason: &str) -> Self {
        Gate::Other(reason.to_owned())
    }
}

fn terminal_gate_on(
    record: &Value,
    empty: bool,
    sending: bool,
    terminal: &dyn backend::TerminalBackend,
) -> std::result::Result<(), Gate> {
    terminal_gate_with_capture(record, empty, sending, terminal, &|pane| {
        terminal.capture(pane, backend::Capture::Styled)
    }, false)
}

fn terminal_gate_with_capture(
    record: &Value,
    empty: bool,
    sending: bool,
    terminal: &dyn backend::TerminalBackend,
    capture: &dyn Fn(&str) -> Result<Vec<u8>>,
    require_empty_queue: bool,
) -> std::result::Result<(), Gate> {
    terminating::check_mutation(record)?;
    let pane = string(record, "pane");
    if !pane
        .strip_prefix('%')
        .is_some_and(|s| !s.is_empty() && s.chars().all(|ch| ch.is_ascii_digit()))
    {
        return Err("invalid tracked pane".into());
    }
    let claim = backend::InputClaim {
        pane,
        // The pane's session is the record's own terminal (P3b).
        name: terminal_name(record),
        run_id: string(record, "run_id"),
        agent: string(record, "agent"),
        pid: record["pid"].as_u64(),
    };
    let state = terminal.input_state(&claim)?;
    if empty {
        // Kimi replaces its progress screen with the session while the launch
        // prompt waits, so its decision frame must be one read (zerus-vg4mm).
        // Claude and Codex redraw their footer and status rows while idle
        // (background shells, timers): a cursor read before the capture can
        // belong to another frame and point at a row that is not the prompt.
        // Read the cursor on both sides of the capture until they agree; a
        // screen that keeps moving is judged as one unstable frame.
        let (state, screen, settled) = match string(record, "agent") {
            "kimi" | "qwen" => {
                let (state, screen) = stable_frame(terminal, &claim, state, capture)?;
                (state, screen, true)
            }
            "codex" | "claude" => settled_frame(terminal, &claim, state, capture)?,
            _ => {
                let screen = capture(pane)?;
                (state, String::from_utf8_lossy(&screen).into_owned(), true)
            }
        };
        let screen = screen.as_str();
        if !settled && claim.agent == "kimi" {
            return Err("the terminal redrew while its prompt was read; nothing was submitted".into());
        }
        let cursor_y: usize = state
            .cursor_y
            .parse()
            .map_err(|_| "invalid terminal cursor")?;
        let cursor_x: usize = state
            .cursor_x
            .parse()
            .map_err(|_| "invalid terminal cursor")?;
        // Queue and settings preflights also rely on an empty composer.
        // Never interpret a torn frame, even when this check will not type.
        if !settled {
            if sending {
                diagnostic::save(record, screen, cursor_x, cursor_y, false);
            }
            return Err(Gate::Waiting { reason: REDRAWING.into(), dialog: None });
        }
        let mut empty_composer = composer_empty_for_model(
            string(record, "agent"), screen, cursor_x, cursor_y, codex_footer_model(record),
        );
        if !empty_composer && codex_wrapped_columns(record, screen, cursor_x, cursor_y).is_some() {
            let info = terminal.pane_info(backend::Target::Pane(pane), &[backend::PaneField::Width]).ok();
            let columns = info.as_ref().and_then(|info| info.fields().first().and_then(|field| field.parse().ok()));
            empty_composer = columns.is_some_and(|columns| {
                codex_wrapped_empty(record, screen, cursor_x, cursor_y, columns)
            });
        }
        // A native redraw may move the composer between cursor and screen
        // reads. Never type using coordinates from a different frame.
        let stable = !sending || settled;
        if !stable || !empty_composer {
            if sending {
                diagnostic::save(record, screen, cursor_x, cursor_y, true);
                if string(record, "agent") == "claude"
                    && matches!(composer::read(record, screen, cursor_x, cursor_y), composer::Composer::Text(_))
                    && screen.lines().nth(cursor_y).is_some_and(|row| {
                        !styled_cells(row, &mut TerminalStyle::default()).iter().any(|(_, style)| style.dim)
                    })
                    && diagnostic::no_color(record)
                {
                    return Err(Gate::Waiting {
                        reason: zerus_client_core::send::NO_COLOR.into(),
                        dialog: None,
                    });
                }
                if matches!(string(record, "agent"), "codex" | "claude")
                    && string(record, "activity") == "busy"
                    && matches!(string(record, "phase"), "idle" | "working" | "tool" | "compacting")
                {
                    return Err(Gate::Waiting {
                        reason: "agent busy: terminal queue prompt is unrecognized or contains a draft; wait for the agent or open Terminal; nothing was submitted".into(),
                        dialog: None,
                    });
                }
            }
            // U53 diagnostics: one native run prints which check refused and
            // where the caret and its row are, behind a flag only a test sets.
            if nonempty_env("HGS_INPUT_TRACE").is_some() {
                let agent = string(record, "agent");
                let lines: Vec<&str> = screen.lines().collect();
                let row = lines.get(cursor_y).copied().unwrap_or("");
                let previous = cursor_y
                    .checked_sub(1)
                    .and_then(|y| lines.get(y))
                    .copied()
                    .unwrap_or("");
                let prompt = prompt_empty(agent, row, previous, &screen, cursor_x);
                return Err(Gate::Waiting {
                    reason: format!("{DRAFT} [trace: agent={agent} cursor=({cursor_x},{cursor_y}) prompt_empty={prompt} row={row:?}]"),
                    dialog: None,
                });
            }
            // A screen that kept moving was never read as one frame: say so
            // instead of claiming a draft the person cannot find.
            return Err(Gate::Waiting {
                reason: if stable { DRAFT } else { REDRAWING }.into(),
                dialog: None,
            });
        }
        if require_empty_queue {
            if cursor_x != 5 {
                return Err(Gate::Waiting {
                    reason: "This Kimi terminal does not expose its busy input queue".into(),
                    dialog: None,
                });
            }
            // The boxed Kimi Code input row follows its top border. Only
            // the hint directly above that border belongs to its queue.
            if cursor_x == 5 && cursor_y.checked_sub(2)
                .and_then(|index| screen.lines().nth(index))
                .is_some_and(|row| input_queue::kimi_queue_hint(&settle::plain(row)))
            {
                return Err(Gate::Waiting {
                    reason: "Kimi has an earlier native message waiting to start".into(),
                    dialog: None,
                });
            }
        }
        // zerus-oz7cz: a pane too short for Claude's closing rule hides its
        // composer's rows under the prompt; no paste there can be proved.
        if sending && settle::cut(string(record, "agent"), screen, cursor_y) {
            return Err(Gate::Other(settle::SHORT.into()));
        }
    }
    Ok(())
}

/// Reuse the initial claim check and each post-capture read as the
/// next cursor sample. The final unsettled screen is for diagnostics only.
fn stable_frame(
    terminal: &dyn backend::TerminalBackend,
    claim: &backend::InputClaim,
    first: backend::InputState,
    capture: &dyn Fn(&str) -> Result<Vec<u8>>,
) -> Result<(backend::InputState, String)> {
    match settled_frame(terminal, claim, first, capture)? {
        (state, screen, true) => Ok((state, screen)),
        _ => Err("the terminal redrew while its prompt was read; nothing was submitted".into()),
    }
}

/// A frame whose cursor did not move across its capture (true), or the last
/// read when the screen kept redrawing through every attempt (false).
fn settled_frame(
    terminal: &dyn backend::TerminalBackend,
    claim: &backend::InputClaim,
    first: backend::InputState,
    capture: &dyn Fn(&str) -> Result<Vec<u8>>,
) -> Result<(backend::InputState, String, bool)> {
    const ATTEMPTS: usize = 5;
    let mut before = first;
    for attempt in 1..=ATTEMPTS {
        let screen = String::from_utf8_lossy(&capture(claim.pane)?).into_owned();
        let after = terminal.input_state(claim)?;
        if before.cursor_x == after.cursor_x && before.cursor_y == after.cursor_y {
            return Ok((before, screen, true));
        }
        if attempt == ATTEMPTS {
            return Ok((after, screen, false));
        }
        before = after;
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    unreachable!("the last attempt returns")
}

/// The refusal when the agent kept redrawing its screen through every read.
pub(crate) const REDRAWING: &str = "the terminal kept redrawing while its prompt was read; nothing was submitted; send again in a moment";
pub(crate) const DRAFT: &str = "terminal has a draft, dialog, or unrecognized prompt; open Terminal and return to an empty agent prompt";
/// The send-block reason while Codex's input holds exactly the follow-ups Stop returned.
const RETURNED_FOLLOW_UPS: &str =
    "The queued follow-ups are back in Codex's input as an unsent draft. Submit or clear them in Terminal.";

pub(super) enum CodexRead {
    Listing,
    AfterStop,
    Interactive(usize),
}

/// Plain captures used for listing and recognizing follow-ups returned by Stop.
/// The interactive reader separately checks the original terminal styles.
pub(super) fn codex_draft(record: &Value, screen: &str, cursor_y: usize, mode: CodexRead) -> Option<String> {
    codex_blank_draft(record, screen, cursor_y)
        .or_else(|| composer::codex_bordered_text(record, screen, mode, cursor_y))
}

/// The whole draft in Codex's input: its composer and indented continuation rows,
/// then a blank row before the model/folder status row of its footer in the last
/// two screen rows. The cursor must be above that blank row; any other layout is unread.
fn codex_blank_draft(record: &Value, screen: &str, cursor_y: usize) -> Option<String> {
    let lines: Vec<&str> = screen.lines().map(str::trim_end).collect();
    let model = codex_footer_model(record);
    let footer = (lines.len().saturating_sub(2)..lines.len())
        .find(|&index| codex_status_row(lines[index], model))?;
    let (start, first) = lines[..footer]
        .iter()
        .enumerate()
        .rev()
        .find_map(|(index, row)| Some((index, codex_prompt(row)?)))?;
    let rows = &lines[start + 1..footer];
    if !(start..footer - 1).contains(&cursor_y)
        || rows.last().is_none_or(|row| !row.is_empty())
        || rows.iter().any(|row| !row.is_empty() && !row.starts_with("  "))
    {
        return None;
    }
    let first = first.strip_prefix(' ').unwrap_or(first);
    let rows = rows.iter().map(|row| row.get(2..).unwrap_or(""));
    Some(std::iter::once(first).chain(rows).collect::<Vec<_>>().join("\n").trim_end().to_owned())
}

/// The whole draft in Claude's input: the prompt row right under its upper
/// separator, then indented rows up to the lower separator. The cursor must
/// stand inside it, so a dialog or the transcript's own prompt rows never
/// count; dim placeholder text is not a draft. `screen` is the styled capture.
pub(super) fn claude_draft(screen: &str, cursor_y: usize) -> Option<String> {
    let mut style = TerminalStyle::default();
    let rows: Vec<String> = screen
        .lines()
        .map(|row| styled_cells(row, &mut style).into_iter().map(|(ch, cell)| if cell.dim { ' ' } else { ch }).collect())
        .collect();
    let separator = |row: &str| {
        let row = row.trim_end();
        !row.starts_with(char::is_whitespace) && row.chars().count() >= 12 && row.chars().all(|ch| "─━╌".contains(ch))
    };
    let tail = |row: &str| -> Option<String> {
        let mut chars = row.strip_prefix('❯').or_else(|| row.strip_prefix('>'))?.chars();
        match chars.next() {
            None => Some(String::new()),
            // Native Claude uses a non-breaking space after its prompt glyph.
            Some(ch) if ch.is_whitespace() => Some(chars.collect()),
            _ => None,
        }
    };
    let start = (1..=cursor_y.min(rows.len().checked_sub(1)?)).rev().find(|&i| tail(&rows[i]).is_some())?;
    if !separator(&rows[start - 1]) {
        return None;
    }
    let end = (start + 1..rows.len().min(start + 400)).find(|&i| separator(&rows[i]))?;
    if !(start..end).contains(&cursor_y) {
        return None;
    }
    let first = tail(&rows[start])?;
    let rest = rows[start + 1..end].iter().map(|row| row.strip_prefix("  ").unwrap_or(row.trim_start()));
    let text = std::iter::once(first.as_str()).chain(rest).map(str::trim_end).collect::<Vec<_>>().join("\n");
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

/// Task 121: the draft in Kimi's input, from a recorded Kimi screen. Two
/// layouts speak: Kimi 2.5.x draws the composer as a `│…│` box closed by a
/// `╰…╯` border; older ones write a `>` prompt row with indented continuation
/// rows ended by a full-width rule. The box's rows are read up from the border
/// under the cursor; the plain prompt row is the last `>` row. A dialog or a
/// trust panel has neither and reads as no draft.
pub(super) fn kimi_draft(screen: &str, cursor_y: usize) -> Option<String> {
    let lines: Vec<&str> = screen.lines().map(str::trim_end).collect();
    let border = (cursor_y + 1..lines.len()).find(|&index| {
        let row = lines[index].trim_start();
        row.starts_with('╰') && row.ends_with('╯') && row.chars().all(|ch| "╰─╯".contains(ch))
    });
    if let Some(border) = border {
        let mut rows: Vec<&str> = Vec::new();
        for row in lines[..border].iter().rev() {
            let Some(inner) = row
                .strip_prefix(' ')
                .and_then(|row| row.strip_prefix('│'))
                .and_then(|row| row.strip_suffix('│'))
            else {
                break;
            };
            rows.push(inner.trim_end());
        }
        rows.reverse();
        let text = rows.join("\n");
        let text = text.trim_start();
        let text = text.strip_prefix('>').unwrap_or(text).trim_start().trim_end();
        return (!text.is_empty()).then(|| text.to_owned());
    }
    let prompt = lines.iter().rposition(|row| {
        let row = row.trim_start();
        row.starts_with('>') && !row.starts_with(">>")
    })?;
    let mut rows = vec![lines[prompt].trim_start().trim_start_matches('>').trim_start()];
    for row in &lines[prompt + 1..] {
        let trimmed = row.trim();
        if trimmed.is_empty() {
            break;
        }
        if trimmed.chars().count() >= 12 && trimmed.chars().all(|ch| "─━╌".contains(ch)) {
            break;
        }
        if !row.starts_with(char::is_whitespace) {
            break;
        }
        rows.push(row.trim_start());
    }
    let text = rows.join("\n");
    let text = text.trim_end();
    (!text.trim().is_empty()).then(|| text.to_owned())
}

/// The draft in the native composer, for the owner to see and submit from any
/// window (owner, 2026-10-28: text left in Terminal blocked every send).
/// Claude reads the styled capture, Codex the plain one, Kimi the plain one
/// (both its box and its plain prompt row); other agents none.
pub(super) fn native_draft(record: &Value, styled: &str, plain: &str, cursor_y: usize) -> Option<String> {
    match string(record, "agent") {
        "claude" => claude_draft(styled, cursor_y),
        "codex" => codex_draft(record, plain, cursor_y, CodexRead::Listing)
            .filter(|draft| !draft.trim().is_empty() && !codex_placeholder_only(styled, draft)),
        "kimi" => kimi_draft(plain, cursor_y),
        "qwen" => qwen_draft(styled, cursor_y),
        "hermes" => hermes_draft(styled, cursor_y),
        _ => None,
    }
}

/// Whether Codex's composer shows only its dim placeholder ("Ask Codex to do
/// anything"), which the plain capture cannot tell from a one-line draft: the
/// last prompt row of the styled capture holds exactly `draft`, and every
/// visible cell after its glyph is dim. A typed draft is never dim.
fn codex_placeholder_only(styled: &str, draft: &str) -> bool {
    if draft.contains('\n') {
        return false;
    }
    let Some(cells) = styled.lines().rev().find_map(|row| {
        let cells = styled_cells(row, &mut TerminalStyle::default());
        let plain: String = cells.iter().map(|(ch, _)| ch).collect();
        codex_prompt(&plain).map(|_| cells)
    }) else {
        return false;
    };
    let rest: Vec<_> = cells.iter().skip(1).filter(|(ch, _)| !ch.is_whitespace()).collect();
    let text: String = rest.iter().map(|(ch, _)| ch).collect();
    !rest.is_empty()
        && rest.iter().all(|(_, style)| style.dim)
        && text == draft.chars().filter(|ch| !ch.is_whitespace()).collect::<String>()
}

/// Qwen Code's draft (0.27.4): the rows between its two full-width rules
/// around the cursor, the first after its mode glyph (`> `, `* ` or `! `) and
/// the others after their two-column indent. None outside that frame, and for
/// its empty prompt, whose placeholder is no draft.
pub(super) fn qwen_draft(screen: &str, cursor_y: usize) -> Option<String> {
    qwen_composer(screen, cursor_y).map(|composer| composer.rows.join("\n"))
}

struct QwenComposer {
    margin: usize,
    agent_mode: bool,
    last_row: usize,
    columns: usize,
    rows: Vec<String>,
}

fn qwen_composer(screen: &str, cursor_y: usize) -> Option<QwenComposer> {
    let rows: Vec<String> = screen.lines().map(settle::plain).collect();
    if cursor_y >= rows.len() {
        return None;
    }
    let glyph = |row: &str| ["> ", "* ", "! "].iter()
        .find_map(|glyph| row.strip_prefix(glyph)).map(str::to_owned);
    let start = (1..=cursor_y).rev().take_while(|&index| qwen_margin(&rows[index]).is_none())
        .find(|&index| qwen_margin(&rows[index - 1]).is_some())?;
    let margin = qwen_margin(&rows[start - 1])?;
    let prompt = rows[start].strip_prefix(&"  "[..margin])?;
    if composer_empty("qwen", screen, 2 + margin, start) {
        return None;
    }
    // Ink appends one zero-width padding cell after its end-of-line caret.
    let clean = |row: &str| {
        let row = row.trim_end_matches(' ');
        row.strip_suffix('\u{200b}').unwrap_or(row).trim_end_matches(' ').to_owned()
    };
    let mut lines = vec![clean(&glyph(prompt)?)];
    for (index, row) in rows.iter().enumerate().skip(start + 1) {
        if let Some(bottom_margin) = qwen_margin(row) {
            let columns = row.chars().count() - bottom_margin;
            return (index > cursor_y && bottom_margin == margin
                && columns + margin == rows[start - 1].chars().count()
                && lines.iter().any(|line| !line.trim().is_empty())).then(|| QwenComposer {
                    margin,
                    agent_mode: !prompt.starts_with('!'),
                    last_row: index - 1,
                    columns,
                    rows: lines,
                });
        }
        lines.push(clean(row.strip_prefix(&"    "[..margin + 2]).or_else(|| row.is_empty().then_some(""))?));
    }
    None
}

pub(super) fn safe_filename(name: &str, index: usize) -> String {
    let name: String = name
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ['.', '_', '-'].contains(&ch) {
                ch
            } else {
                '_'
            }
        })
        .take(100)
        .collect();
    format!("{:02}-{}", index + 1, name)
}

pub(super) fn dispatch(args: &[String]) -> Result<i32> {
    if args.len() == 4 && args[1] == "--confirm" && args[3] == "--json" {
        println!("{}", confirm_late(&args[0], &args[2])?);
        return Ok(0);
    }
    dispatch_with(args, ProcessCheck::Legacy)
}

pub(super) fn dispatch_in_namespace(args: &[String], namespace: dsh::PidNamespace) -> Result<i32> {
    dispatch_with(args, ProcessCheck::Namespace(namespace, None))
}

fn dispatch_with(args: &[String], process: ProcessCheck) -> Result<i32> {
    let mode = match args {
        [_, json] if json == "--json" => SendMode::Ordinary,
        [_, outcome, json] if outcome == "--delivery-outcome-v2" && json == "--json" => SendMode::TerminalOutcome,
        [_, idle, json] if idle == "--when-idle" && json == "--json" => SendMode::DesktopOutbox,
        [name, order, json] if name.starts_with("codex/") && order == "--codex-ordered-turn" && json == "--json" => SendMode::CodexOrderedTurn,
        [name, queue, json] if name.starts_with("codex/") && queue == "--codex-queue" && json == "--json" => SendMode::CodexQueue,
        [_, native, json] if native == "--when-native-accepts" && json == "--json" => SendMode::DesktopNativeAccept,
        _ => return Err("usage: hgs send <session> --json (JSON from stdin), or hgs send <session> --confirm <request-id> --json".into()),
    };
    if matches!(process, ProcessCheck::Namespace(..))
        && !matches!(mode, SendMode::Ordinary | SendMode::TerminalOutcome)
    {
        return Err(dsh::NAMESPACE_REFUSAL.into());
    }
    dispatch_send(&args[0], mode, process)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) fn dispatch_verified(
    _entry: &crate::cli::VerifiedCodexInput, name: &str, observe: bool,
) -> Result<i32> {
    if observe {
        observe_dispatch_with(name, ProcessCheck::Verify)
    } else {
        // Selection remains read-only until the ordinary send owns Root.
        super::resolve_label_unrepaired(name)?;
        dispatch_send(name, SendMode::Ordinary, ProcessCheck::Verify)
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) fn send_desktop_verified(permit: &crate::desktop::verified_send::Permit)
    -> Result<zerus_client_core::desktop::verified_send::Reply>
{
    use zerus_client_core::desktop::verified_send::{Outcome, Reply};
    let intent = permit.intent()?;
    let plan = intent.verify().map_err(str::to_owned)?;
    let named = exact_verified_send_record(&plan.session, &plan.run_id, &plan.conversation_id);
    let outcome = match named {
        Ok(record) if record["session_id"] == intent.session_id => {
            session_id::select_guarded_route(&plan.session, &intent.session_id, &plan.run_id,
                &plan.conversation_id, storage::in_id_layout(&record));
            let process = if let Some(clear) = &intent.clear {
                FreshInput::new(&record, clear).map(|p| ProcessCheck::Fresh(Box::new(p)))
            } else {
                #[cfg(target_os = "linux")]
                { Some(ProcessCheck::Verify) }
                #[cfg(target_os = "macos")]
                { None }
            };
            match process.map(|process| submit_core(&plan.session, intent.send.original.as_bytes(),
                Origin::Person, true, SendMode::Ordinary, Some(&|| permit.intent().map(|_| ())), process))
            {
                Some(Ok(receipt)) => {
                    if let Some(clear) = &intent.clear {
                        match finish_fresh_send(clear, &plan.request_id, receipt) {
                            Ok(true) => Outcome::Submitted,
                            Ok(false) | Err(_) => Outcome::Unknown,
                        }
                    } else { Outcome::Submitted }
                }
                Some(Err(Failure::NotOffered(witness))) => Outcome::Refused {
                    reason: witness.reason.chars().take(MAX_OBSERVE_REASON).collect(),
                },
                Some(Err(Failure::Unknown(_) | Failure::TerminalRefusal(_))) => Outcome::Unknown,
                None => Outcome::Refused { reason: clear_context::send::WAIT.into() },
            }
        }
        _ => Outcome::Refused { reason: SEND_TARGET_CHANGED.into() },
    };
    Ok(Reply { request_id: plan.request_id, run_id: plan.run_id, conversation_id: plan.conversation_id, outcome })
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn exact_verified_send_record(name: &str, run: &str, conversation: &str) -> Result<Value> {
    let candidates = labels::candidates_metadata(name)?;
    let first = candidates.first
        .then(|| storage::read_metadata_at(&storage::label_record_path(name), name))
        .transpose()?;
    let mut matching = first.into_iter().chain(candidates.by_id).filter(|record| {
        string(record, "run_id") == run && string(record, "conversation_id") == conversation
    });
    let record = matching.next().ok_or(SEND_TARGET_CHANGED)?;
    if matching.next().is_some() {
        return Err("more than one session has this run and conversation; open Terminal".into());
    }
    Ok(record)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn finish_fresh_send(
    clear: &zerus_client_core::desktop::verified_send::Clear, id: &str, receipt: Value,
) -> Result<bool> {
    if receipt["request_id"] != id || receipt["fresh_clear_id"] != clear.id
        || receipt["fresh_clear_entered"] != true
    {
        return Ok(false);
    }
    let until = std::time::Instant::now() + Duration::from_secs(3);
    loop {
        {
            let Some(_guard) = writer_until(until)? else { return Ok(false) };
            let Some(record) = read_run(&clear.name, &clear.run_id)? else { return Ok(false) };
            let proof = clear_context::send::proof(&record);
            if record["session_id"] != clear.session_id
                || clear_context::send::reserved(&record, &clear.id) != Some(id)
                || proof.is_none_or(|fence| fence["id"] != clear.id)
            {
                return Ok(false);
            }
            if proof.is_some_and(|fence| fence["successor"] == record["conversation_id"]) {
                return clear_context::send::settle_fresh_receipt(&record);
            }
        }
        if std::time::Instant::now() >= until { return Ok(false); }
        std::thread::sleep(Duration::from_millis(30));
    }
}

fn dispatch_send(
    name: &str, mode: SendMode, process: ProcessCheck,
) -> Result<i32> {
    let mut input = Vec::new();
    io::stdin()
        .take((MAX_JSON + 1) as u64)
        .read_to_end(&mut input)
        .map_err(|e| e.to_string())?;
    if input.len() > MAX_JSON {
        return Err("message payload exceeds 29 MiB".into());
    }
    // Normalize the wire prefix once before choosing a route or hashing a receipt.
    let input = crate::state::without_bom(&input);
    // Task 161: the lead's message telling a member to wait is a park instead.
    // Task 156: the lead's decision for a member is recorded with hgs team
    // decide, never only messaged.
    // Task 173: a team lead's message to its member naming a task is bound to
    // that task's attempt, or refused with the hand-out to use instead.
    let parsed = serde_json::from_slice::<Value>(&input).ok();
    let text = parsed.as_ref().and_then(|value| value["text"].as_str().map(str::to_owned)).unwrap_or_default();
    // Task #30 (team ede724c4): a "task" names the task the message is for;
    // a task the text only mentions is a reference.
    let task = parsed.as_ref().and_then(|value| value["task"].as_u64()).and_then(|id| u32::try_from(id).ok());
    super::teams::wait_loops::lead_send_check(name, &text).map_err(|error| error.to_string())?;
    super::teams::decisions::lead_send_check(name, &text).map_err(|error| error.to_string())?;
    let check = super::teams::shadow::lead_send(name, &text, task).map_err(|error| error.to_string())?;
    if matches!(mode, SendMode::DesktopOutbox | SendMode::CodexQueue | SendMode::CodexOrderedTurn | SendMode::DesktopNativeAccept) {
        let request: Request = serde_json::from_slice(input).map_err(|error| error.to_string())?;
        if !request.only_when_idle || request.expected_conversation_id.is_empty() {
            return Err("Automatic Send requires an exact conversation and the original outbox request".into());
        }
        let receipt = match submit_core(name, input, Origin::Person, true, mode, None, process) {
            Ok(receipt) => receipt,
            Err(Failure::NotOffered(witness)) => {
                let status = if witness.waits_for_idle_send() {
                    "waiting_for_idle"
                } else if mode == SendMode::DesktopNativeAccept || name.starts_with("codex/") || name.starts_with("kimi/") {
                    "not_offered"
                } else {
                    return Err(witness.reason);
                };
                json!({"schema": 1, "status": status, "proof": "native_input_lock", "transport": "terminal",
                    "request_id": witness.request_id, "name": witness.name, "run_id": witness.run_id,
                    "conversation_id": witness.conversation_id, "input_sha256": witness.digest, "reason": witness.reason})
            }
            Err(Failure::Unknown(error)) => return Err(error),
            Err(Failure::TerminalRefusal(_)) => return Err("Unexpected Send outcome".into()),
        };
        println!("{receipt}");
        return Ok(0);
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if matches!(process, ProcessCheck::Legacy) {
        if let Some(result) = native_send::front(&PublicSend(()), name, input) {
            println!("{}", result?);
            return Ok(0);
        }
    }
    let origin = if matches!(process, ProcessCheck::Namespace(..)) {
        Origin::NamespaceLocal
    } else {
        Origin::Person
    };
    match submit_core(name, input, origin, true, mode, None, process) {
        Ok(receipt) => {
            super::teams::shadow::record(&check.bindings, &text, "hgs send");
            if let Some(note) = super::teams::shadow::reference_note(&check.references) {
                eprintln!("hgs: {note}");
            }
            println!("{receipt}");
            Ok(0)
        }
        Err(Failure::TerminalRefusal(value)) => {
            println!("{value}");
            eprintln!("hgs: Message was not sent: {}", string(&value, "reason"));
            Ok(1)
        }
        Err(Failure::NotOffered(witness)) => Err(witness.reason),
        Err(Failure::Unknown(error)) => Err(error),
    }
}

/// The refusal while a late check finds no proof.
const LATE_UNCERTAIN: &str =
    "delivery uncertain: Claude's transcript does not record this message; inspect Terminal before retrying";
/// The largest receipt a late check reads.
const LATE_RECEIPT_BYTES: u64 = 4 << 20;

/// WhiteWh fork (owner, 2026-11-13): `hgs send <session> --confirm <request>
/// --json`. A Claude delivery left uncertain, its proof missing when the
/// settle window closed, is submitted once Claude's transcript records it
/// after all: the window's own proof (a user row or queue entry carrying the
/// message, stamped after the receipt), read later. Nothing is typed or sent.
/// It prints the receipt once it is submitted, and refuses while the
/// transcript shows nothing, for another session, run or conversation, and
/// for a request that never reached the terminal.
fn confirm_late(name: &str, request_id: &str) -> Result<Value> {
    let request_id = uuid::Uuid::parse_str(request_id)
        .map_err(|_| "request ID must be a UUID")?
        .to_string();
    let path = absolute_root()?
        .join("input_receipts")
        .join(format!("{request_id}.json"));
    // The transcript is read without the input lock; the receipt is read again
    // under it before it changes.
    let receipt = late_receipt(&path, name, &request_id)?;
    if receipt["status"] == "submitted" {
        return Ok(receipt);
    }
    let record = read(name)?;
    if record["agent"] == "qwen" {
        return Err(qwen::UNCERTAIN.into());
    }
    if !settle::applies(string(&record, "agent"))
        || string(&record, "run_id") != string(&receipt, "run_id")
        || string(&record, "conversation_id") != string(&receipt, "conversation_id")
    {
        return Err(LATE_UNCERTAIN.into());
    }
    let transcript = PathBuf::from(string(&record, "transcript"));
    let message = receipt["submitted_text"].as_str().or(receipt["text"].as_str()).unwrap_or("").to_owned();
    let since = receipt["submitted_at"].as_f64().unwrap_or(f64::MAX);
    let offset = receipt["transcript_offset"].as_u64().unwrap_or(0);
    if !transcript.is_absolute() || message.trim().is_empty() {
        return Err(LATE_UNCERTAIN.into());
    }
    let proof = settle::late_proof(&transcript, offset, &message, since).ok_or(LATE_UNCERTAIN)?;
    let _guard = lock(None)?;
    let mut current = late_receipt(&path, name, &request_id)?;
    if current["status"] == "submitted" {
        return Ok(current);
    }
    if current != receipt {
        return Err(LATE_UNCERTAIN.into());
    }
    current["status"] = json!("submitted");
    current["delivery"] = json!("late");
    current["native"] = json!(proof.name());
    current["confirmed_at"] = json!(now());
    receipt_index::persist(&path, &current)?;
    Ok(current)
}

/// The receipt of `request_id` when it is this session's and either
/// submitted or a terminal delivery left uncertain.
fn late_receipt(path: &Path, name: &str, request_id: &str) -> Result<Value> {
    let size = fs::metadata(path).map_err(|_| "no delivery of this request is known")?.len();
    if size > LATE_RECEIPT_BYTES {
        return Err("the delivery receipt is too large to read".into());
    }
    let receipt: Value = serde_json::from_slice(&fs::read(path).map_err(|e| e.to_string())?)
        .map_err(|e| format!("the delivery receipt cannot be read: {e}"))?;
    if string(&receipt, "request_id") != request_id || string(&receipt, "name") != name {
        return Err("this request was not sent to this session".into());
    }
    match string(&receipt, "status") {
        "submitted" => Ok(receipt),
        "in_progress" if receipt["delivery"] == "uncertain" && string(&receipt, "transport") == "terminal" => Ok(receipt),
        "in_progress" => Err("the request is still being delivered".into()),
        status => Err(format!("the request was not delivered ({status})")),
    }
}

/// The observation's stdin: one exact run and conversation of the session
/// (zerus-5wmh.66.4.10).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ObserveRequest {
    expected_run_id: String,
    #[serde(default)]
    expected_conversation_id: String,
}
/// The observation's largest stdin.
const MAX_OBSERVE_INPUT: u64 = 8 << 10;
/// The longest refusal an observation reply carries, in characters.
const MAX_OBSERVE_REASON: usize = 1024;

/// `hgs send <session> --observe --json`: whether `hgs send` would take a
/// message for this exact run and conversation now, by its own gates (the
/// record, the exact live process, a pending resume's own verification and
/// the empty native composer), read without any effect. It takes no input
/// lock, types nothing (pending settings included), and writes no receipt,
/// attachment, diagnostic capture, record, attention or read mark. A
/// continuation condition only (zerus-5wmh.66.4.10): `hgs send` checks every
/// gate again under its input lock before its first byte. Only a Codex
/// session, whose readiness only its terminal shows, is observed; the CLI's
/// first disposition (`cli::observe_gate`) is the only caller.
pub(super) fn observe_dispatch(name: &str) -> Result<i32> {
    observe_dispatch_with(name, ProcessCheck::Legacy)
}

fn observe_dispatch_with(name: &str, process: ProcessCheck) -> Result<i32> {
    if !zerus_client_core::desktop::session_resume::observed(name) || name.contains('@') {
        return Err("hgs send --observe reads a local Codex session only".into());
    }
    let mut input = Vec::new();
    io::stdin()
        .take(MAX_OBSERVE_INPUT + 1)
        .read_to_end(&mut input)
        .map_err(|e| e.to_string())?;
    if input.len() as u64 > MAX_OBSERVE_INPUT {
        return Err("observation payload exceeds 8 KiB".into());
    }
    let request: ObserveRequest =
        serde_json::from_slice(crate::state::without_bom(&input)).map_err(|e| format!("invalid observation payload: {e}"))?;
    if request.expected_run_id.is_empty()
        || request.expected_run_id.len() > 128
        || request.expected_conversation_id.len() > 128
    {
        return Err("expected_run_id is required; refresh the session first".into());
    }
    // Among sessions that share the label, the request's own identities
    // select, as for a send, but read only: no index repair.
    let (ready, reason) =
        match observe(name, &request, process) {
            Ok(()) => (true, String::new()),
            Err(error) => (false, error.chars().take(MAX_OBSERVE_REASON).collect()),
        };
    println!("{}", json!({"ready": ready, "reason": reason}));
    Ok(0)
}

/// The send's own gates before its lock, read only: the record and its
/// process ([`checked_input`], which verifies a pending resume), then the
/// empty composer without the send's diagnostic capture.
fn observe(name: &str, request: &ObserveRequest, mut process: ProcessCheck) -> Result<()> {
    let run = &request.expected_run_id;
    let conversation = &request.expected_conversation_id;
    let mut record = observe_record(name, run, conversation, &process)?;
    acceptance::reconcile_observed(&mut record)?;
    let record = checked_bound_record_gate(record, run, conversation, InputAdmission::Working, &mut process)
        .map_err(Gate::reason)?;
    checked_terminal(&record, true)?;
    if process.pinned() && !process.recheck(&record) {
        return Err("the exact agent process is no longer running; resume it explicitly".into());
    }
    Ok(())
}

fn observe_record(name: &str, run: &str, conversation: &str, process: &ProcessCheck) -> Result<Value> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if matches!(process, ProcessCheck::Verify) {
        return exact_verified_send_record(name, run, conversation);
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let _ = process;
    super::resolve_label_unrepaired(name)?;
    expect_or(name, run, conversation, SEND_TARGET_CHANGED)?;
    read(name)
}

/// Plain text for the session's current run and conversation (task prompts).
pub(super) fn submit_task(session: &zerus_replica::SessionKey, text: &str, attachments: &[Value]) -> Result<Value> {
    let name = session.session.as_str();
    let record = read(name)?;
    if !session.session_id.is_empty() {
        let key = if string(&record, "launch_id").is_empty() { "run_id" } else { "launch_id" };
        if session.session_id != format!("{key}:{}", string(&record, key)) {
            return Err("task session identity changed; refresh the task".into());
        }
    }
    let request = json!({"request_id": uuid::Uuid::new_v4().to_string(), "text": text,
        "expected_run_id": string(&record, "run_id"),
        "expected_conversation_id": string(&record, "conversation_id"), "attachments": attachments});
    submit(name, request.to_string().as_bytes(), None)
}

/// [`submit_task`] whose `admit` check runs under Root right before the
/// first effect; see [`super::submit_task_message_admitted`].
pub(super) fn submit_task_admitted(
    session: &zerus_replica::SessionKey,
    text: &str,
    attachments: &[Value],
    admit: &dyn Fn() -> std::result::Result<(), String>,
) -> Result<Value> {
    let name = session.session.as_str();
    let record = read(name)?;
    if !session.session_id.is_empty() {
        let key = if string(&record, "launch_id").is_empty() {
            "run_id"
        } else {
            "launch_id"
        };
        if session.session_id != format!("{key}:{}", string(&record, key)) {
            return Err("task session identity changed; refresh the task".into());
        }
    }
    let request = json!({"request_id": uuid::Uuid::new_v4().to_string(), "text": text,
        "expected_run_id": string(&record, "run_id"),
        "expected_conversation_id": string(&record, "conversation_id"), "attachments": attachments});
    submit_admitted(
        name,
        request.to_string().as_bytes(),
        Origin::Person,
        false,
        Some(admit),
    )
}

/// How a task input is bound to the task's original dispatch when it
/// continues that dispatch, as a reopen does (zerus-63rru.64).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Continuation {
    /// The dispatch's run, and its conversation when the receipt records one:
    /// a task's session outside a team.
    SameRun,
    /// A team member, whose launch identity is checked first: the
    /// dispatch's conversation. A resumed member keeps its launch and its
    /// conversation, so a new run is no change; a dispatch receipt without a
    /// conversation still needs the same run, the only thing that binds it.
    SameConversation,
}
/// The team route's refusal when the member's session no longer has the
/// conversation the task was dispatched to: a clear or a replacement.
pub(crate) const CONVERSATION_GONE: &str =
    "the member's session no longer has the conversation this task was dispatched to";

pub(super) fn task_reply(
    session: &zerus_replica::SessionKey,
    dispatch: &str,
    id: &str,
    text: &str,
    attachments: &[Value],
    continuation: Continuation,
) -> Result<Value> {
    let hosted = session.session.starts_with("dsh/");
    if hosted && continuation == Continuation::SameRun {
        return Err("Hosted task inputs require the team's retained witnessed route".into());
    }
    let record = if hosted { super::dsh::binding(&session.session)? } else { read(&session.session)? };
    let key = if string(&record, "launch_id").is_empty() { "run_id" } else { "launch_id" };
    if session.session_id.is_empty() || session.session_id != format!("{key}:{}", string(&record, key)) {
        return Err("task execution identity changed; refresh before sending".into());
    }
    if let Ok(dispatch) = uuid::Uuid::parse_str(dispatch) {
        let bytes = fs::read(absolute_root()?.join(if hosted { "dsh/receipts" } else { "input_receipts" }).join(format!("{dispatch}.json")))
            .map_err(|_| "the task dispatch receipt is unavailable; delivery is not authorized")?;
        let receipt: Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        let changed = || {
            "the task's dispatched run or conversation changed; refresh or hand off the task explicitly".to_owned()
        };
        let same_run = string(&receipt, "run_id") == string(&record, "run_id");
        let recorded = !string(&receipt, "conversation_id").is_empty();
        let same_conversation =
            !recorded || receipt["conversation_id"] == record["conversation_id"];
        if receipt["status"] != "submitted" {
            return Err(changed());
        }
        match continuation {
            Continuation::SameRun if !same_run || !same_conversation => return Err(changed()),
            Continuation::SameConversation if !same_conversation => {
                return Err(CONVERSATION_GONE.into())
            }
            Continuation::SameConversation if !recorded && !same_run => return Err(changed()),
            _ => {}
        }
    }
    let request = json!({"request_id":id,"text":text,"attachments":attachments,
        "expected_run_id":string(&record,"run_id"),"expected_conversation_id":string(&record,"conversation_id")});
    let parsed: Request = serde_json::from_value(request.clone()).map_err(|e| e.to_string())?;
    validate(&parsed)?;
    Ok(request)
}

/// Recovery is read-only, even when no receipt exists. Absence after a crash
/// does not authorize another terminal submission.
pub(super) fn task_reply_receipt(name: &str, request: &Value) -> Result<Option<Value>> {
    match task_reply_lookup(name, request)? {
        Lookup::Absent => Ok(None),
        Lookup::Found(receipt) => Ok(Some(receipt)),
        Lookup::Other => Err("message receipt identity or content does not match".into()),
    }
}

/// What the receipt store holds for a request, read only (#1519 R2). A
/// receipt that cannot be read or parsed is an error: after a possible
/// delivery it is unknown, never "nothing was sent".
pub(crate) enum Lookup {
    Absent,
    /// This exact request's receipt (its digest and name).
    Found(Value),
    /// A readable receipt of other content or for another session under the
    /// same ID: this request was not the one it records.
    Other,
}

pub(super) fn task_reply_lookup(name: &str, request: &Value) -> Result<Lookup> {
    let parsed: Request = serde_json::from_value(request.clone()).map_err(|e| e.to_string())?;
    // The submission names its receipt by the canonical form of the ID.
    let request_id = uuid::Uuid::parse_str(&parsed.request_id)
        .map_err(|_| "invalid message identity")?
        .to_string();
    let digest = format!("{:x}", Sha256::digest(request.to_string().as_bytes()));
    lookup(name, &request_id, &digest)
}

fn lookup(name: &str, request_id: &str, digest: &str) -> Result<Lookup> {
    let path = absolute_root()?
        .join("input_receipts")
        .join(format!("{request_id}.json"));
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Lookup::Absent),
        Err(e) => return Err(e.to_string()),
    };
    let receipt: Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    // Only a receipt that decodes whole into the schema this writes can tell
    // another request apart; anything else is unknown evidence (#1519 R3).
    let stored: Stored = serde_json::from_value(receipt.clone())
        .map_err(|e| format!("the receipt is malformed: {e}"))?;
    let hex = |s: &str| {
        s.len() == 64
            && s.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    };
    if stored.request_id != request_id
        || stored.name.is_empty()
        || !hex(&stored.digest)
        || !matches!(stored.status.as_str(), "in_progress" | "submitted")
    {
        return Err("the receipt is malformed".into());
    }
    let _ = (
        &stored.run_id,
        &stored.conversation_id,
        stored.first_message,
    );
    if stored.digest != digest || stored.name != name {
        return Ok(Lookup::Other);
    }
    Ok(Lookup::Found(receipt))
}

/// The fields every input receipt holds, as `submit_core` writes them.
#[derive(Deserialize)]
struct Stored {
    request_id: String,
    name: String,
    run_id: String,
    conversation_id: String,
    first_message: bool,
    digest: String,
    status: String,
}

/// The receipt of request `request_id` to `name` whose exact bytes hashed to
/// `digest`, read only: an attempt's retained delivery binding recovers it
/// without the original request (C3 A3), typed as `task_reply_lookup`.
pub(super) fn task_reply_receipt_bound(
    name: &str,
    request_id: &str,
    digest: &str,
) -> Result<Lookup> {
    let request_id = uuid::Uuid::parse_str(request_id)
        .map_err(|_| "invalid message identity")?
        .to_string();
    lookup(name, &request_id, digest)
}

pub(super) fn submit(name: &str, input: &[u8], recovery_id: Option<&str>) -> Result<Value> {
    submit_with(name, input, recovery_id.map_or(Origin::Person, Origin::Recovery), false)
}

/// A held message, by its deliverer, through the same checks as any send.
pub(super) fn submit_held(name: &str, input: &[u8]) -> Result<Value> {
    submit_with(name, input, Origin::Held, false)
}

/// Who a submission comes from. Only the person's own input cancels automatic
/// recovery; question answers and keep-warm pings never type pending settings.
#[derive(Clone, Copy)]
enum Origin<'a> {
    Person,
    /// Exact local terminal input with the caller outside the visible prefix unknown.
    NamespaceLocal,
    Answer,
    /// A queued message (U35), taken by its deliverer; it cancels recovery like the person's.
    Held,
    TechnicalReview,
    Recovery(&'a str),
    KeepWarm(&'a str),
}

/// A keep-warm ping (`keep_warm::TEXT`) for ping `id`. Like a task reply it
/// tells a refusal before any input from a possibly delivered ping.
pub(super) fn submit_keep_warm(name: &str, input: &[u8], id: &str) -> Submission {
    match submit_core(name, input, Origin::KeepWarm(id), false, SendMode::Ordinary, None, ProcessCheck::Legacy) {
        Ok(receipt) => Submission::Receipt(receipt),
        Err(Failure::NotOffered(witness)) => Submission::NotOffered(*witness),
        Err(Failure::Unknown(error)) => Submission::Unknown(error),
        Err(Failure::TerminalRefusal(_)) => Submission::Unknown("Terminal refusal is unavailable to internal callers".into()),
    }
}

/// `submit` for a question's answer: it refuses, before any key, when pending
/// model or effort settings would be typed into the terminal first. Only the
/// answer's own paste may reach the pane, so a refusal proves nothing was
/// sent.
pub(super) fn submit_answer(name: &str, input: &[u8]) -> Result<Value> {
    submit_with(name, input, Origin::Answer, false)
}

pub(super) fn codex_queue_target(record: &Value) -> bool {
    codex_queue::verified_history(record).and_then(|account| account.verify()).is_ok()
}

/// Only the exact question reply can use the native queue while its own
/// question is pending. Ordinary queued messages still wait for it to close.
pub(super) fn queue_answer(name: &str, input: &[u8], check: &dyn Fn() -> Result<()>) -> Result<Value> {
    submit_core(name, input, Origin::Answer, false, SendMode::CodexQueue, Some(check), ProcessCheck::Legacy)
        .map_err(submit_error)
}

fn submit_with(name: &str, input: &[u8], origin: Origin, retain_refusal: bool) -> Result<Value> {
    submit_admitted(name, input, origin, retain_refusal, None)
}

fn submit_admitted(
    name: &str,
    input: &[u8],
    origin: Origin,
    retain_refusal: bool,
    admit: Option<&dyn Fn() -> std::result::Result<(), String>>,
) -> Result<Value> {
    submit_core(name, input, origin, retain_refusal, SendMode::Ordinary, admit, ProcessCheck::Legacy)
        .map_err(submit_error)
}

fn submit_error(failure: Failure) -> String {
    match failure {
        Failure::NotOffered(witness) => witness.reason.clone(),
        Failure::Unknown(error) => error,
        Failure::TerminalRefusal(_) => "Terminal refusal is unavailable to internal callers".into(),
    }
}

/// A live, closed witness that ONE exact request's payload was never offered
/// to its terminal (C3 activation; desktop-u's (a)). Only `submit_core` mints
/// one, inside the exact submission that observed it: under the input lock no
/// receipt existed for the request's ID in this receipt store, and the
/// submission refused before any settings key was typed and before the
/// payload's receipt marker was written. Its fields bind it to that request;
/// nothing reconstructs one from text, an exit status or a missing file.
#[derive(Debug)]
pub(crate) struct NotOffered {
    request_id: String,
    name: String,
    run_id: String,
    conversation_id: String,
    digest: String,
    receipts: PathBuf,
    pub(crate) reason: String,
    /// The terminal gate refused because the terminal holds input
    /// (`Gate::Waiting`; zerus-63rru.79).
    pub(crate) waiting: bool,
    idle_refusal: bool,
    native_accept: bool,
    /// Which dialog the waiting terminal shows, when the refusal is a
    /// dialog's and a witness exists for it (zerus-63rru.83). The typed
    /// name, never read from a sentence.
    pub(crate) dialog: Option<&'static str>,
}

impl NotOffered {
    fn waits_for_idle_send(&self) -> bool {
        self.idle_refusal || (self.waiting && (self.name.starts_with("codex/") || self.name.starts_with("kimi/")))
    }

    /// Whether this witness is for exactly this request, submitted to `name`
    /// with this run, conversation and payload digest.
    pub(crate) fn binds(
        &self,
        request_id: &str,
        name: &str,
        run_id: &str,
        conversation_id: &str,
        digest: &str,
    ) -> bool {
        self.request_id == request_id
            && self.name == name
            && self.run_id == run_id
            && self.conversation_id == conversation_id
            && self.digest == digest
            && self
                .receipts
                .ends_with(format!("input_receipts/{request_id}.json"))
    }
}

/// An automatic review notice only offers its own exact payload. It does
/// not apply settings, cancel recovery or grant person-request authority.
pub(super) fn technical_review_notice(
    name: &str, input: &[u8], admit: &dyn Fn() -> std::result::Result<(), String>,
) -> Submission {
    match submit_core(name, input, Origin::TechnicalReview, false, SendMode::Ordinary, Some(admit), ProcessCheck::Legacy) {
        Ok(receipt) => Submission::Receipt(receipt),
        Err(Failure::NotOffered(witness)) => Submission::NotOffered(*witness),
        Err(Failure::Unknown(error)) => Submission::Unknown(error),
        Err(Failure::TerminalRefusal(_)) => Submission::Unknown("Review notice result unavailable.".into()),
    }
}

/// What one exact task submission came to.
pub(crate) enum Submission {
    /// The request's exact submitted receipt.
    Receipt(Value),
    /// Positively never offered (`NotOffered`).
    NotOffered(NotOffered),
    /// Anything else: the payload may have reached the terminal.
    Unknown(String),
}

/// `submit` for a task reply that must tell a refusal before any input from
/// one that may have delivered it.
pub(super) fn submit_witnessed(name: &str, input: &[u8]) -> Submission {
    match submit_core(name, input, Origin::Person, false, SendMode::Ordinary, None, ProcessCheck::Legacy) {
        Ok(receipt) => Submission::Receipt(receipt),
        Err(Failure::NotOffered(witness)) => Submission::NotOffered(*witness),
        Err(Failure::Unknown(error)) => Submission::Unknown(error),
        Err(Failure::TerminalRefusal(_)) => Submission::Unknown("Terminal refusal is unavailable to internal callers".into()),
    }
}

/// How a submission failed.
enum Failure {
    NotOffered(Box<NotOffered>),
    Unknown(String),
    /// An opted-in, durably spent negative, validated from its original store.
    TerminalRefusal(Value),
}

/// What the receipt store already holds for a request ID, read under the
/// input lock. Public admission additionally checks exact negative evidence;
/// every other existing record continues to decide by itself.
enum Existing {
    Absent,
    /// The exact submitted acknowledgement: replayed as is.
    Submitted(Value),
    /// Possibly delivered before (in progress), unreadable, corrupt, or
    /// another payload under the same ID: never "not offered".
    Unknown(String),
}

#[cfg(test)]
fn existing(receipt_path: &Path, digest: &str, name: &str, held: bool) -> Existing {
    existing_with(receipt_path, |receipt| existing_value_with_route(receipt, digest, name, held, |_| false))
}

fn existing_with(receipt_path: &Path, classify: impl FnOnce(Value) -> Existing) -> Existing {
    match fs::symlink_metadata(receipt_path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Existing::Absent,
        Err(error) => return Existing::Unknown(error.to_string()),
        Ok(_) => {}
    }
    let receipt = match fs::read_to_string(receipt_path)
        .map_err(|e| e.to_string())
        .and_then(|contents| serde_json::from_str::<Value>(&contents).map_err(|e| e.to_string()))
    {
        Ok(receipt) => receipt,
        Err(error) => return Existing::Unknown(error),
    };
    classify(receipt)
}

#[cfg(any(test, target_os = "linux", target_os = "macos"))]
fn existing_value(receipt: Value, digest: &str, name: &str) -> Existing {
    // Callers with only the legacy label and payload cannot return a bound receipt.
    existing_value_with_route(receipt, digest, name, false, |_| false)
}

/// U35: `held` is the held-message deliverer's own read.
fn existing_value_with_route(
    receipt: Value,
    digest: &str,
    name: &str,
    held: bool,
    bound_route: impl FnOnce(&Value) -> bool,
) -> Existing {
    let wrong_payload =
        || Existing::Unknown("request ID was already used for different content".into());
    if string(&receipt, "digest") != digest {
        return wrong_payload();
    }
    let submitted = receipt["status"] == "submitted";
    if submitted && !receipt["delivery_binding"].is_null() {
        if !bound_route(&receipt) {
            return Existing::Unknown("request ID belongs to another session".into());
        }
    } else if string(&receipt, "name") != name {
        return wrong_payload();
    }
    match string(&receipt, "status") {
        // Replay the exact durable acknowledgement. Reformatting parsed
        // floats can round its subsecond timestamp differently.
        "submitted" => Existing::Submitted(receipt),
        // U35: a held message answers with its receipt until its deliverer takes it.
        "queued" if held => Existing::Absent,
        "cancelled" if held => Existing::Unknown(input_hold::CANCELLED.into()),
        "queued" | "cancelled" | "failed" => Existing::Submitted(receipt),
        _ => Existing::Unknown(
            "delivery uncertain: this request may already be in Terminal; do not resend automatically"
                .into(),
        ),
    }
}

/// A refusal before the receipt marker: a witness that nothing was offered,
/// unless pending settings may already have been typed, which leaves it
/// unknown (desktop-u's (a)).
fn before_input(typed: bool, witness: NotOffered) -> Failure {
    if typed {
        // Both ordinary refusals and typed terminal gates retain the original
        // payload and diagnostic after a possible compaction receipt publication.
        Failure::Unknown(kimi_expiry::refused(&witness.receipts, witness.reason))
    } else {
        Failure::NotOffered(Box::new(witness))
    }
}

/// Only the public send retains this negative, while submit_core still owns
/// the input lock. Internal task/answer/keep-warm witnesses keep their contract.
fn remember_before_input(typed: bool, witness: NotOffered, retain: bool) -> Failure {
    let failure = before_input(typed, witness);
    if retain {
        if let Failure::NotOffered(witness) = &failure {
            if let Err(error) = refusal::remember(witness) {
                return Failure::Unknown(format!("could not retain the pre-input refusal: {error}"));
            }
        }
    }
    failure
}

fn remember_send_refusal(typed: bool, witness: NotOffered, retain: bool, terminal: bool) -> Failure {
    if terminal && !typed {
        return match refusal::remember_terminal(&witness) {
            Ok(value) => Failure::TerminalRefusal(value),
            Err(error) => Failure::Unknown(format!("could not retain the terminal pre-input refusal: {error}")),
        };
    }
    remember_before_input(typed, witness, retain)
}

/// zerus-iitw8.5: a Claude send releases the state lock while it waits for its
/// paste to settle and for Claude's proof. Its marker on the record keeps every
/// other input to that session out meanwhile: sends and session actions
/// (`checked_input`), Terminal input and Clear input (`terminal::check_handoff`).
/// It lasts the send's window plus slack, so a crash never blocks for long. The
/// window starts after the paste, and so does the marker's last term
/// (zerus-iitw8.8): slow work before the paste never lets it lapse inside it.
const TYPING: &str = "input_typing";
pub(in crate::state) const TYPING_SECONDS: f64 = settle::WINDOW.as_secs_f64() + 4.0;

/// The request ID of the send typing into this session now, if any.
pub(crate) fn input_typing(record: &Value) -> Option<&str> {
    kimi_expiry::active(record).or_else(|| ordinary_typing(record))
}
fn ordinary_typing(record: &Value) -> Option<&str> {
    let marker = &record[TYPING];
    let left = marker["until"].as_f64()? - now();
    // Expired, or further ahead than any send's window: a clock stepped back.
    (left > 0.0 && left <= TYPING_SECONDS).then(|| marker["request_id"].as_str()).flatten()
}

/// Whether `current` still carries this send's live marker on the same run.
fn typing_ours(current: &Value, request_id: &str, run_id: &str) -> bool {
    string(current, "run_id") == run_id && input_typing(current) == Some(request_id)
}

/// Starts this send's marker term again when its window starts, after the
/// paste (zerus-iitw8.8). The send has held the state lock since it wrote the
/// marker, or since it found the marker still its own after the unlocked wait
/// before the paste (zerus-oz7cz), so the marker is still its own however
/// long the paste took; the term stays one window plus slack.
fn typing_from_paste(name: &str, request_id: &str, run_id: &str) -> Result<()> {
    let mut current = read(name)?;
    if string(&current, "run_id") != run_id || current[TYPING]["request_id"] != request_id {
        return Err("the session changed while the message was pasted; no Enter was pressed".into());
    }
    current[TYPING]["until"] = json!(now() + TYPING_SECONDS);
    write(&mut current)
}

/// Ends this send's marker, under the state lock. Claude's own record of the
/// message, in its transcript or queue, also confirms the input
/// (zerus-iitw8.6): its UserPromptSubmit hook may be missing or late, and a
/// queued prompt has none until it is dequeued. An emptied composer alone
/// never does (zerus-iitw8.8). Only this send's own pending input is
/// confirmed, never a later one.
fn end_typing(name: &str, record: &Value, request_id: &str, submitted_at: f64, recorded: bool) {
    let Ok(mut current) = read(name) else {
        return;
    };
    if string(&current, "run_id") != string(record, "run_id") {
        return;
    }
    let ours = current[TYPING]["request_id"] == request_id;
    if ours {
        if let Some(fields) = current.as_object_mut() {
            fields.remove(TYPING);
        }
    }
    let seen = recorded && current["input_pending_at"].as_f64() == Some(submitted_at);
    if seen {
        current["input_seen_at"] = json!(now());
    }
    if ours || seen {
        let _ = write(&mut current);
    }
}

/// Namespace admission applies before receipt replay as well as before input.
fn check_namespace_request(
    name: &str,
    request: &Request,
    process: &mut ProcessCheck,
) -> Result<()> {
    if !matches!(process, ProcessCheck::Namespace(..)) {
        return Ok(());
    }
    if request.only_when_idle || !request.expected_compaction_id.is_empty() {
        return Err(dsh::NAMESPACE_REFUSAL.into());
    }
    expect_or(
        name,
        &request.expected_run_id,
        &request.expected_conversation_id,
        SEND_TARGET_CHANGED,
    )?;
    let record = read_selected_metadata(name)?;
    // The receipt gate still decides first-message acknowledgement replay
    // after that run binds its conversation. A new offer checks exact equality.
    if string(&record, "run_id") != request.expected_run_id
        || (!request.expected_conversation_id.is_empty()
            && string(&record, "conversation_id") != request.expected_conversation_id)
    {
        return Err(SEND_TARGET_CHANGED.into());
    }
    if effort::pending_applies(&record) {
        return Err("Apply pending model or effort settings in Terminal before sending from this process namespace".into());
    }
    if !process.admit(&record) {
        return Err(
            "Cannot verify the live target in this process namespace; nothing was sent".into(),
        );
    }
    Ok(())
}

fn namespace_ordinary_input(record: &Value) -> Result<()> {
    if recovery::job_active(record) {
        return Err("Automatic recovery owns the next input. Wait for it to finish or stop it in Zerus.".into());
    }
    if kimi_expiry::decision(record).is_some() {
        return Err("Kimi needs pre-send compaction. Open Terminal and compact before sending.".into());
    }
    Ok(())
}

fn recheck_namespace_target(name: &str, request: &Request, process: &ProcessCheck) -> Result<()> {
    if matches!(process, ProcessCheck::Namespace(..)) {
        let record = read_selected_metadata(name)?;
        if string(&record, "run_id") != request.expected_run_id
            || string(&record, "conversation_id") != request.expected_conversation_id
            || !process.recheck(&record)
        {
            return Err("the target changed in this process namespace".into());
        }
        namespace_ordinary_input(&record)?;
    }
    Ok(())
}

fn submit_core(
    name: &str,
    input: &[u8],
    origin: Origin,
    retain_refusal: bool,
    mode: SendMode,
    admit: Option<&dyn Fn() -> std::result::Result<(), String>>,
    mut process: ProcessCheck,
) -> std::result::Result<Value, Failure> {
    let terminal_outcome = mode == SendMode::TerminalOutcome;
    let unknown = Failure::Unknown;
    // N34: a BOM is not part of the request or of its digest.
    let input = crate::state::without_bom(input);
    let request: Request =
        serde_json::from_slice(input).map_err(|e| unknown(format!("invalid send payload: {e}")))?;
    let files = validate(&request).map_err(unknown)?;
    let digest = format!("{:x}", Sha256::digest(input));
    let request_id = uuid::Uuid::parse_str(&request.request_id)
        .unwrap()
        .to_string();
    let root = absolute_root().map_err(unknown)?;
    let receipt_path = root
        .join("input_receipts")
        .join(format!("{request_id}.json"));
    let mut guard = Some(lock(None).map_err(unknown)?);
    check_namespace_request(name, &request, &mut process).map_err(unknown)?;
    if terminal_outcome {
        if let Some(value) = outcome::duplicate(&root, name, &request, &digest) {
            return Err(Failure::TerminalRefusal(value));
        }
    }
    let (existing, prior_refusal) =
        refusal::admit(&receipt_path, &digest, name, &request_id, &request, retain_refusal, matches!(origin, Origin::Held));
    match existing {
        Existing::Absent => {}
        Existing::Submitted(receipt) => return Ok(receipt),
        Existing::Unknown(error) => return Err(unknown(error)),
    }
    // From here no possible-input receipt existed for this ID. A refusal before any settings
    // key and before the receipt marker witnesses that nothing was offered;
    // once pending settings may have been typed, it is unknown.
    let mut typed = false;
    let witness = |reason: String, waiting: bool, dialog: Option<&'static str>| NotOffered {
        request_id: request_id.clone(),
        name: name.to_owned(),
        run_id: request.expected_run_id.clone(),
        conversation_id: request.expected_conversation_id.clone(),
        digest: digest.clone(),
        receipts: receipt_path.clone(),
        reason,
        waiting,
        idle_refusal: false,
        native_accept: mode == SendMode::DesktopNativeAccept,
        dialog,
    };
    let refused = |typed: bool, reason: String| remember_send_refusal(typed, witness(reason, false, None), retain_refusal, terminal_outcome);
    // The terminal gate's own refusal keeps its cause.
    let gated = |typed: bool, gate: Gate| {
        let waiting = matches!(gate, Gate::Waiting { .. });
        let idle_refusal = matches!(gate, Gate::NotIdle);
        let native_wait = (mode == SendMode::DesktopNativeAccept && waiting)
            || mode.waits_for_previous_input(name, &gate);
        let dialog = gate.dialog().map(|d| d.name());
        let mut witness = witness(gate.reason(), waiting, dialog);
        witness.idle_refusal = idle_refusal;
        witness.idle_refusal |= native_wait;
        remember_send_refusal(typed, witness, retain_refusal, terminal_outcome)
    };
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if matches!(process, ProcessCheck::Verify)
        && (request.only_when_idle || !request.expected_compaction_id.is_empty())
    {
        return Err(refused(typed, "Verified send accepts only an ordinary message".into()));
    }
    // Task 121: a delivery whose Enter did not go leaves its own paste in the
    // composer (`unsent_paste`). Before this delivery pastes, that exact paste
    // is finished once, so a Zerus message never stays unsent there; a draft
    // the person changed, another run or another conversation is left alone.
    finish_leftover(name, &request).map_err(|e| refused(typed, e))?;
    // U35: an opted-in message waits behind held ones and while the previous
    // input is unconfirmed; every other refusal stays.
    let opted = request.queue_when_unconfirmed
        && !matches!(origin, Origin::Held | Origin::Recovery(_) | Origin::KeepWarm(_));
    let checked = if opted && !input_hold::items(name).is_empty() {
        Err(Gate::Other(UNCONFIRMED.to_owned()))
    } else {
        checked_record_gate(name, &request, &mut process, mode)
    };
    let holds = |gate: &Gate| match gate {
        Gate::Waiting { reason, .. } | Gate::Other(reason) | Gate::PendingInput(reason) => reason == UNCONFIRMED || reason == TYPING_REFUSAL,
        Gate::NotIdle => false,
    };
    let record = match checked {
        Err(gate) if opted && holds(&gate) => {
            let record = read(name).map_err(|e| refused(typed, e))?;
            if string(&record, "run_id") != request.expected_run_id
                || string(&record, "conversation_id") != request.expected_conversation_id
            {
                return Err(refused(typed, "session identity changed; refresh before sending".into()));
            }
            return input_hold::hold(name, &request_id, &digest, input, &record, request.text.trim()).map_err(unknown);
        }
        checked => checked.map_err(|gate| gated(typed, gate))?,
    };
    let record = checked_record_gate(name, &request, &mut process, mode).map_err(|gate| gated(typed, gate))?;
    // A shared label is resolved by the request's exact identities in the
    // input gate. Probing metadata earlier records a final ambiguity even
    // when the gate can select one holder or return a stale-send receipt.
    // Cursor still rechecks the target under its own lock before enqueueing.
    if record["agent"] == "cursor" {
        drop(guard.take());
        let mut admission = || {
            check_namespace_request(name, &request, &mut process)?;
            let record = checked_record_gate(name, &request, &mut process, mode)
                .map_err(|gate| gate.reason())?;
            match origin {
                Origin::Recovery(id) => recovery::check_submission(&record, id)?,
                Origin::KeepWarm(id) => keep_warm::check_submission(&record, id)?,
                _ => {}
            }
            if let Some(admit) = admit { admit()?; }
            Ok(())
        };
        return cursor::send(name, input, &mut admission).map_err(unknown);
    }
    // A writer acting at the person's request checks it here, under Root and
    // before anything is typed (zerus-46l1q, review D2): every revocation
    // comes before this send's admission (nothing is sent) or after it.
    if let Some(Err(why)) = admit.map(|admit| admit()) {
        return Err(refused(typed, why));
    }
    if codex_tasks::multiple(&record) && effort::pending_applies(&record) {
        return Err(refused(
            typed,
            "Codex task settings need a verified native task; no settings or input were sent"
                .into(),
        ));
    }
    if matches!(origin, Origin::TechnicalReview) && effort::pending_applies(&record) {
        return Err(refused(typed, "Review notice withheld while settings are pending.".into()));
    }
    if matches!(origin, Origin::Answer) && effort::pending_applies(&record) {
        return Err(refused(
            typed,
            "model or effort settings would be typed first; answer this question in Terminal"
                .into(),
        ));
    }
    if matches!(origin, Origin::KeepWarm(_)) && effort::pending_applies(&record) {
        return Err(refused(typed, "model or effort settings are pending; no keep-warm ping was typed".into()));
    }
    // zerus-szz00: Claude's send gate, its short-pane refusal included, comes
    // before any pending settings key too; the gate after them stays.
    if effort::pending_applies(&record) && settle::applies(string(&record, "agent")) {
        mode.check_send_gate(&record).map_err(|gate| gated(typed, gate))?;
    }
    // Pending settings may be typed here, whatever this returns.
    typed = effort::pending_applies(&record);
    if retain_refusal && typed { refusal::prepare(&witness(String::new(), false, None)).map_err(unknown)?; }
    let mut record = effort::apply_pending(name, record).map_err(unknown)?;
    match origin {
        Origin::Recovery(id) => recovery::check_submission(&record, id).map_err(|e| refused(typed, e))?,
        Origin::KeepWarm(id) => keep_warm::check_submission(&record, id).map_err(|e| refused(typed, e))?,
        Origin::Person | Origin::NamespaceLocal | Origin::Answer | Origin::TechnicalReview | Origin::Held => {}
    }
    if let Err(gate) = mode.check_send_gate(&record) {
        // Only an admitted ordinary send may refocus. Readiness probes,
        // terminal actions and approval routing must stay observation-only.
        let restore = cfg!(windows) && mode == SendMode::Ordinary && !typed
            && matches!(origin, Origin::Person | Origin::Held)
            && matches!(gate, Gate::Waiting { dialog: None, .. })
            && record["agent"] == "qwen" && request.expected_compaction_id.is_empty();
        let Some(row) = restore.then(|| qwen::unfocused_prompt(&record, backend::current())).flatten() else {
            return Err(gated(typed, gate));
        };
        if retain_refusal {
            refusal::prepare(&witness(String::new(), false, None)).map_err(unknown)?;
        }
        typed = true;
        qwen::restore_focus(&record, backend::current(), row).map_err(unknown)?;
        let current = checked_record_gate(name, &request, &mut process, mode).map_err(|gate| gated(typed, gate))?;
        if qwen::binding(&current) != qwen::binding(&record) || !qwen::focus_eligible(&current) {
            return Err(unknown("Qwen changed while refocusing. Nothing was pasted.".into()));
        }
        mode.check_send_gate(&current).map_err(|gate| gated(typed, gate))?;
        record = current;
    }
    let attachments_root = root.join("attachments");
    private_dir(&attachments_root).map_err(|e| refused(typed, e))?;
    let attachments = tempfile::Builder::new()
        .prefix("message-")
        .tempdir_in(attachments_root)
        .map_err(|e| refused(typed, e.to_string()))?;
    crate::platform::restrict_dir(attachments.path()).map_err(|e| refused(typed, e.to_string()))?;
    let mut paths = Vec::new();
    for (index, (attachment, bytes)) in request.attachments.iter().zip(files.iter()).enumerate() {
        let path = attachments
            .path()
            .join(safe_filename(&attachment.name, index));
        let mut file =
            crate::platform::private_open(OpenOptions::new().create_new(true).write(true))
                .open(&path)
                .map_err(|e| refused(typed, e.to_string()))?;
        file.write_all(bytes)
            .map_err(|e| refused(typed, e.to_string()))?;
        file.sync_all().map_err(|e| refused(typed, e.to_string()))?;
        paths.push(
            json!({"name":attachment.name,"mime":attachment.mime,"path":path,"bytes":bytes.len(),"reference":attachment.reference}),
        );
    }
    let text = attachments::terminal_text(request.text.trim(), &paths);
    let mut attachments = Some(attachments);
    let mut pre_send_compaction = Value::Null;
    let decision = (!request.only_when_idle && matches!(origin, Origin::Person) && request.expected_compaction_id.is_empty())
        .then(|| kimi_expiry::decision(&record)).flatten();
    if let Some(decision) = decision {
        // Reserve the ORIGINAL request and payload before the first compact
        // byte. A duplicate UUID can only observe this receipt, never re-enter.
        let mut reserved = json!({"request_id":request_id,"name":name,"run_id":request.expected_run_id,
            "conversation_id":record["conversation_id"],"digest":digest,"status":"preparing",
            "prepared_at":now(),"submitted_text":text,"text":request.text.trim(),"attachments":paths,
            "transport":"terminal","pre_send_compaction":decision});
        if let Some(target) = session_graph::target_receipt(&record) {
            delivery::bind(&mut reserved, &record, &target); reserved["graph_target"] = target;
        }
        typed = true; // No NotOffered witness after a possible receipt publication.
        let _ = attachments.take().map(tempfile::TempDir::keep);
        receipt_index::persist(&receipt_path, &reserved).map_err(unknown)?;
        record["last_send_compaction"] = reserved["pre_send_compaction"].clone();
        record["last_send_compaction"]["kept_message"] = json!({"text":request.text.trim(),"attachments":paths,"request_id":request_id});
        kimi_expiry::reserve(&mut record, &request_id).map_err(unknown)?;
        drop(guard.take()); // Kimi's completion hooks must acquire Root.
        let outcome = kimi_expiry::compact(&record, &request_id);
        guard = Some(lock(None).map_err(unknown)?);
        pre_send_compaction = reserved["pre_send_compaction"].clone();
        pre_send_compaction["status"] = outcome["status"].clone();
        pre_send_compaction["outcome"] = outcome;
        reserved["pre_send_compaction"] = pre_send_compaction.clone();
        receipt_index::persist(&receipt_path, &reserved).map_err(unknown)?;
        // Rebind every native field before ordinary delivery. No force-paste,
        // retry Enter, clearing, or automatic replay exists on this path.
        let mut current = kimi_tui_choice::identity(&record).map_err(|e| refused(typed,e))?;
        if !kimi_expiry::same_identity(&record,&current) {
            return Err(refused(typed,"Session identity changed during pre-send compaction".into()));
        }
        kimi_expiry::release(&mut current, &request_id, &pre_send_compaction).map_err(unknown)?;
        record = checked_record_gate(name,&request,&mut process,mode).map_err(|gate| gated(typed,gate))?;
        checked_send_gate(&record).map_err(|gate| gated(typed,gate))?;
    }
    // Claude and Kimi treat a trailing backslash plus the next Enter as line
    // continuation. Paste a final newline with the literal text so our single
    // Enter submits it; never retry Enter, which could answer a subsequently
    // opened dialog. Codex also needs that newline after a trailing @ token:
    // Enter would otherwise select its file/mention completion instead of
    // submitting. A space still has token affinity; a newline moves the cursor
    // off the token. Native submission trims the newline; receipts keep `text`.
    let agent = string(&record, "agent").to_owned();
    let codex = clear_context::send::ENABLED && agent == "codex";
    let pasted = if (matches!(agent.as_str(), "claude" | "kimi") && text.ends_with('\\'))
        || (agent == "codex"
            && text.split_whitespace().next_back().is_some_and(|token| token.starts_with('@')))
    {
        format!("{text}\n")
    } else {
        text.clone()
    };
    let buffer = format!("hgs-input-{request_id}");
    let terminal = backend::current();
    // The original input lock still protects this decision from another
    // Desktop Send. A matching duplicate returned its receipt before here.
    let mode = if mode == SendMode::CodexOrderedTurn {
        if codex_tasks::multiple(&record) {
            return Err(refused(typed, "Codex task bindings changed before the ordered Send".into()));
        }
        match codex_queue::has_earlier(&record) {
            Ok(true) => SendMode::CodexQueue,
            Ok(false) => SendMode::CodexOrderedTurn,
            Err(_) => return Err(gated(typed, Gate::NotIdle)),
        }
    } else { mode };
    let mut queue = if mode == SendMode::CodexQueue || codex_tasks::multiple(&record) {
        let answer = admit.filter(|_| matches!(origin, Origin::Answer) && mode == SendMode::CodexQueue);
        if !matches!(origin, Origin::Person) && answer.is_none() {
            return Err(refused(
                typed,
                "This Codex native-task operation needs its exact native input route".into(),
            ));
        }
        let prepared = codex_queue::Queue::prepare(&record, &text, mode == SendMode::CodexQueue)
            .map_err(|e| if mode == SendMode::CodexQueue && answer.is_none() { gated(typed, Gate::NotIdle) } else { refused(typed, e) })?;
        if let Some(check) = answer {
            check().map_err(|e| refused(typed, e))?;
        }
        Some(prepared)
    } else {
        None
    };
    // A staging error may leave a buffer loaded: unknown, never a witness.
    if queue.is_none()
        && !terminal
            .stage(&buffer, pasted.as_bytes(), backend::StageErrors::Read)
            .map_err(|e| unknown(kimi_expiry::refused(&receipt_path, e)))?
    {
        return Err(refused(
            typed,
            "could not stage terminal input; nothing was submitted".into(),
        ));
    }
    let queued = queue.is_some();
    let cleanup = || {
        if !queued {
            terminal.discard(&buffer);
        }
    };
    // Recheck immediately before the first input byte. All concurrent hgs writes
    // share this lock; a crash/exit can still race the PTY, so receipts are durable.
    if let Err(gate) = checked_record_gate(name, &request, &mut process, mode).and_then(|r| mode.check_send_gate(&r)) {
        cleanup();
        return Err(gated(typed, gate));
    }
    let checked = match origin {
        Origin::Recovery(id) => read(name).and_then(|record| recovery::check_submission(&record, id)),
        Origin::KeepWarm(id) => read(name).and_then(|record| keep_warm::check_submission(&record, id)),
        Origin::Person | Origin::NamespaceLocal | Origin::Answer | Origin::TechnicalReview | Origin::Held => Ok(()),
    };
    if let Err(error) = checked {
        cleanup();
        return Err(refused(typed, error));
    }
    let kimi_turn_floor = if agent == "kimi" && mode == SendMode::DesktopNativeAccept {
        match acceptance::kimi_outbox_floor(&record) {
            Some(floor) => Some(floor),
            None => {
                cleanup();
                return Err(gated(typed, Gate::Waiting {
                    reason: "Kimi's earlier native turn could not be confirmed".into(),
                    dialog: None,
                }));
            }
        }
    } else {
        None
    };
    let submitted_at = now();
    if matches!(origin, Origin::Person | Origin::Answer | Origin::Held) {
        recovery::cancel_for_input(&record).map_err(unknown)?;
    }
    let mut receipt = json!({"request_id":request_id,"name":name,"run_id":request.expected_run_id,
        "conversation_id":string(&record,"conversation_id"),"first_message":string(&record,"conversation_id").is_empty(),"digest":digest,"status":"in_progress",
        "submitted_at":submitted_at,"submitted_text":text,"text":request.text.trim(),"attachments":paths,"transport":"terminal"});
    let qwen_send = agent == "qwen";
    if qwen_send {
        receipt["qwen_binding"] = qwen::binding(&record);
    }
    if queued {
        receipt["transport"] = json!("codex_queue");
        if matches!(origin, Origin::Answer) {
            receipt["codex_answer"] = json!(true);
        }
    }
    if mode == SendMode::CodexQueue { receipt["codex_outbox"] = json!(true); }
    if agent == "claude" && request.only_when_idle {
        receipt["claude_outbox"] = json!(true);
    }
    if prior_refusal && matches!(mode, SendMode::DesktopNativeAccept | SendMode::DesktopOutbox)
        && matches!(agent.as_str(), "claude" | "kimi")
    {
        receipt["terminal_native_after_refusal"] = json!(true);
    }
    if let Some(floor) = kimi_turn_floor {
        receipt["kimi_outbox"] = json!(true);
        receipt["kimi_activity_binding"] = json!(true);
        receipt["kimi_turn_floor"] = json!(floor);
    }
    if pre_send_compaction.is_object() {
        receipt["pre_send_compaction"] = pre_send_compaction;
    }
    #[cfg(any(test, debug_assertions))]
    session_graph::receipt_pause();
    if let Some(target) = (!process.fresh_clear()).then(|| session_graph::target_receipt(&record)).flatten() {
        delivery::bind(&mut receipt, &record, &target);
        receipt["graph_target"] = target;
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if let ProcessCheck::Fresh(input) = &process {
        receipt["fresh_clear_id"] = json!(input.clear.id);
        receipt["conversation_id"] = json!("");
        clear_context::send::reserve(&mut record, &request_id);
    }
    if let Origin::KeepWarm(id) = origin {
        receipt["origin"] = json!("keep_warm");
        record["keep_warm_pending"] = json!({"request_id":request_id,"ping":id,"submitted_at":submitted_at});
    }
    delivery::bind_sender(&mut receipt);
    // The marker may be published even when its write reports an error.
    if let Err(error) = receipt_index::persist(&receipt_path, &receipt) {
        cleanup();
        return Err(unknown(error));
    }
    // Preserve attachments after any possible input: the agent may read them later.
    let _ = attachments.map(tempfile::TempDir::keep);
    acceptance::bind_native_context(&mut record, &receipt);
    // Any input from anyone ends the person turn; the person's own next
    // message starts a new one at its own prompt (zerus-46l1q).
    super::person_turn::end(&mut record);
    let previous_codex_input = journal::codex_busy::previous_input(&record, &receipt);
    record["input_pending_at"] = json!(submitted_at);
    record["input_pending_request"] = json!(request_id);
    if qwen_send {
        record["qwen_input_request"] = json!(request_id);
    }
    // Task 98: the composer was empty, so an earlier delivery's leftover
    // paste is gone.
    if let Some(fields) = record.as_object_mut() {
        fields.remove("unsent_paste");
    }
    if receipt["kimi_outbox"] == true {
        record["input_pending_kimi_outbox"] = json!(request_id);
    }
    record["input_pending_digest"] = receipt["digest"].clone();
    record["input_pending_text_sha256"] = json!(format!("{:x}", Sha256::digest(string(&receipt, "submitted_text").as_bytes())));
    // From this send on the record follows the acceptance rule.
    if record.get("input_seen_at").is_none() {
        record["input_seen_at"] = json!(0.0);
    }
    // zerus-iitw8: Claude needs native proof, and its waits release the state
    // lock (zerus-iitw8.5): this send's marker keeps other input out until then.
    let native = qwen_send || settle::applies(string(&record, "agent"));
    if native {
        record[TYPING] = json!({"request_id": request_id, "until": submitted_at + TYPING_SECONDS});
    }
    if let Err(error) = write(&mut record) {
        cleanup();
        return Err(unknown(error));
    }
    let pane = string(&record, "pane");
    // Task 98: the composer's draft right after our own paste. When the Enter
    // does not go, this hash is how Zerus later knows the leftover is its own.
    let mut pasted_draft: Option<String> = None;
    // Claude's transcript is read from here.
    let mut transcript = (!qwen_send && native).then(|| settle::Transcript::of(&record)).flatten();
    // Where a later proof starts (`confirm_late`).
    let transcript_offset = transcript.as_ref().map(settle::Transcript::position);
    let claim = backend::InputClaim {
        pane,
        name: terminal_name(&record),
        run_id: string(&record, "run_id"),
        agent: string(&record, "agent"),
        pid: record["pid"].as_u64(),
    };
    // One window for the settle and the proof, set once after the paste.
    let mut deadline = std::time::Instant::now() + settle::WINDOW;
    let mut residue: Option<String> = None;
    let mut pasted_at = now();
    let mut codex_append = None;
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let mut claude_outbox_window = None;
    let result: Result<()> = (|| {
        if let Some(queue) = &mut queue {
            if codex {
                clear_context::send::check(&read(name)?)?;
            }
            let id = queue.offer()?;
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            if mode == SendMode::CodexQueue {
                if let Some(client_id) = queue.client_id(&id) { receipt["codex_client_id"] = json!(client_id); }
            }
            receipt["native_queued_message_id"] = json!(id);
            receipt["status"] = json!("submitted");
            receipt_index::persist(&receipt_path, &receipt)?;
            return Ok(());
        }
        // zerus-7cq23: a person can type into the terminal after the gate read
        // the composer empty, and Claude keeps such text out of view above a
        // paste taller than its view. Read it empty again right before the
        // paste. The receipt is published, so this send is then uncertain,
        // with nothing pasted and the person's text left as it is.
        // zerus-oz7cz: a frame that moves while it is read is waited for
        // without the state lock, then read once more under it with this
        // send's marker checked again. A refusal's evidence is its own frame.
        if native {
            let mut before = settle::before_paste(terminal, &claim);
            if matches!(before, settle::Before::Moving) {
                guard = None;
                settle::hold_still(terminal, &claim);
                guard = writer_until(deadline)?;
                if guard.is_none() {
                    return Err("the state lock stayed busy until the window ended; nothing was pasted".into());
                }
                let current = read(name)?;
                if !typing_ours(&current, &request_id, string(&record, "run_id")) {
                    return Err("the session changed right before the paste; nothing was pasted".into());
                }
                terminating::check_mutation(&current)?;
                before = settle::before_paste(terminal, &claim);
            }
            if let Some((error, composer)) = before.refused() {
                if qwen_send {
                    return Err("Qwen's composer could not be verified empty right before the paste".into());
                }
                residue = composer.or_else(|| settle::residue(terminal, &claim));
                return Err(error.into());
            }
        }
        if request.only_when_idle && !mode.idle_input_ready(&read(name)?) {
            return Err("The agent began work before the team reminder could be pasted.".into());
        }
        if process.pinned() {
            checked_terminal(&record, true)?;
            if !process.recheck(&record) {
                return Err("agent changed before paste".into());
            }
        }
        if string(&record, "agent") == "kimi" && mode == SendMode::DesktopNativeAccept {
            mode.check_send_gate(&record).map_err(Gate::reason)?;
        }
        if codex && !process.fresh_clear() {
            clear_context::send::check(&read(name)?)?;
        }
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if let ProcessCheck::Fresh(input) = &process {
            if !input.ready(&read(name)?) || !admit.is_some_and(|check| check().is_ok()) {
                return Err(clear_context::send::WAIT.into());
            }
        }
        recheck_namespace_target(name, &request, &process)?;
        if qwen_send {
            checked_terminal(&record, true)?;
        }
        pasted_at = now();
        terminal.paste(&buffer, pane, backend::Paste::Composer)?;
        if qwen_send {
            receipt["qwen_pasted_at"] = json!(pasted_at);
            receipt_index::persist(&receipt_path, &receipt)?;
        }
        deadline = std::time::Instant::now() + settle::WINDOW;
        if native {
            // Still under the lock: the marker's term starts with the window.
            typing_from_paste(name, &request_id, string(&record, "run_id"))?;
            // Enter only once the composer shows the paste settled: an Enter
            // while Claude still processes pasted images submits nothing. The
            // wait reads only the terminal and holds no lock, so every other
            // session's hooks run meanwhile (zerus-iitw8.5).
            guard = None;
            loop {
                let shown = settle::settle(terminal, &claim, &pasted, deadline).map_err(|composer| {
                    if qwen_send {
                        return "Qwen did not show the complete pasted message; no Enter was pressed".to_string();
                    }
                    residue = composer;
                    "Claude's composer never showed the pasted message settled; no Enter was pressed".to_string()
                })?;
                guard = writer_until(deadline)?;
                if guard.is_none() {
                    return Err("the state lock stayed busy until the window ended; no Enter was pressed".into());
                }
                // Under the lock again: still this send's marker on the same
                // run, and the composer still shows exactly what settled.
                let current = read(name)?;
                if !typing_ours(&current, &request_id, string(&record, "run_id")) {
                    return Err("the session changed while the message settled; no Enter was pressed".into());
                }
                // Root was released during settle: only this fresh record can
                // fence the remaining Enter. Keep the writer through the key.
                terminating::check_mutation(&current)?;
                if settle::still(terminal, &claim, &pasted, &shown) {
                    break;
                }
                // It changed meanwhile: settle again, unlocked, in the same window.
                guard = None;
            }
        } else {
            // Let bracketed-paste handlers finish before Enter.
            std::thread::sleep(Duration::from_millis(180));
        }
        // Never send a second Enter as a retry: that could approve a new
        // dialog or duplicate a turn.
        #[cfg(windows)]
        if string(&record, "agent") == "codex" {
            settle_codex_paste(terminal, pane, &pasted);
        }
        pasted_draft = super::terminal::read_draft(&record)
            .ok()
            .and_then(|(draft, hash)| draft.filter(|draft| !draft.trim().is_empty()).map(|_| hash));
        if !process.recheck(&record) || !matches(&record, panes_of(&live()?, &record)) {
            return Err("agent changed after paste".into());
        }
        checked_terminal(&record, false)?;
        if process.pinned() && !process.recheck(&record) {
            return Err("agent changed after paste".into());
        }
        if request.only_when_idle && !mode.idle_input_ready(&read(name)?) {
            return Err("The agent began work before the team reminder could be submitted.".into());
        }
        if codex && !process.fresh_clear() && clear_context::send::pending(&read(name)?) {
            return Err(clear_context::send::WAIT.into());
        }
        if process.fresh_clear() && !admit.is_some_and(|check| check().is_ok()) {
            return Err("The native desktop fresh-send authority expired before Enter".into());
        }
        recheck_namespace_target(name, &request, &process)?;
        if qwen_send && !qwen::still_pasted(&record, terminal, &pasted) {
            return Err("Qwen's composer changed after the paste; no Enter was pressed".into());
        }
        let codex_activity = (matches!(origin, Origin::Person) && !process.fresh_clear())
            .then(|| acceptance::codex_terminal::BeforeEnter::capture(&record))
            .flatten();
        let cutoff = now();
        let mut deferred = codex_activity.as_ref().and_then(|witness| witness.deferred(cutoff));
        let fenced = string(&record, "agent") == "codex"
            && journal::codex_busy::fence_before_enter(
                &record, &receipt, cutoff, deferred.as_ref(), previous_codex_input.as_ref(),
            )
                .unwrap_or(false);
        let enter_clock = std::time::Instant::now();
        let enter_at = now();
        if qwen_send {
            receipt["qwen_enter_at"] = json!(enter_at);
            receipt_index::persist(&receipt_path, &receipt)?;
        }
        if let Some(witness) = &mut deferred {
            witness.enter_at = enter_at;
        }
        terminal.send(pane, &[backend::Key::Named("Enter")])?;
        // Task 121: Kimi 2.5 may take that Enter as the paste's own confirm
        // step; while the composer still holds exactly our paste, one more
        // Enter submits it. A draft that still shows it afterwards is left
        // recorded as unsent, never pasted again.
        if agent == "kimi" {
            if let Some(hash) = pasted_draft.as_deref() {
                let ours = || {
                    super::terminal::read_draft(&record).ok().is_some_and(|(draft, current)| {
                        draft.is_some_and(|draft| !draft.trim().is_empty()) && current == hash
                    })
                };
                let wait = |limit: Duration| {
                    let deadline = std::time::Instant::now() + limit;
                    while std::time::Instant::now() < deadline {
                        if !ours() { return true; }
                        std::thread::sleep(Duration::from_millis(200));
                    }
                    !ours()
                };
                if !wait(Duration::from_millis(1_500)) {
                    terminal.send(pane, &[backend::Key::Named("Enter")])?;
                    if !wait(Duration::from_millis(1_500)) {
                        return Err("Kimi still shows the pasted message after Enter; nothing was pasted again".into());
                    }
                }
            }
        }
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if receipt["claude_outbox"] == true {
            // Put the existing monotonic proof deadline on Claude's clock
            // using the wall-clock observation taken at this Enter.
            claude_outbox_window = deadline.checked_duration_since(enter_clock)
                .map(|remaining| (enter_at, enter_at + remaining.as_secs_f64()));
        }
        if !native {
            if let Some(mut witness) = codex_activity {
                if let Some(turn) = witness.turn_after(enter_at, enter_clock) {
                    receipt["codex_terminal_turn_id"] = turn;
                } else if let Some(turn) = witness.active_turn().filter(|_| fenced).cloned() {
                    codex_append = Some((witness, turn, enter_at, enter_clock));
                }
            }
            if process.fresh_clear() {
                receipt["fresh_clear_entered"] = json!(true);
            } else {
                receipt["status"] = json!("submitted");
            }
            receipt_index::persist(&receipt_path, &receipt)?;
            if codex_append.is_some() && !deferred.as_ref().is_some_and(|witness| {
                journal::codex_busy::remember(&record, &receipt, witness).unwrap_or(false)
            }) {
                codex_append = None;
            }
        }
        Ok(())
    })();
    cleanup();
    // The receipt and the record are written under the state lock again.
    if result.is_err() && guard.is_none() {
        guard = Some(lock(None).map_err(unknown)?);
    }
    let uncertain = |receipt: &mut Value, error: String, residue: Option<String>| {
        // The receipt stays `in_progress` (never resent) and names why and
        // what the composer held, bounded text only.
        receipt["delivery"] = json!("uncertain");
        receipt["uncertain_reason"] = json!(error);
        receipt["composer"] = json!(residue);
        // Where a later proof starts (`confirm_late`).
        if let Some(offset) = transcript_offset {
            receipt["transcript_offset"] = json!(offset);
        }
        let _ = receipt_index::persist(&receipt_path, receipt);
        if !process.fresh_clear() {
            crate::analytics::adapters::delivery(&root, &record, receipt, crate::analytics::adapters::Delivery::Uncertain);
        }
        let shown = residue
            .map(|text| {
                let short: String = text.chars().take(200).collect();
                format!("; the composer holds: {short}{}", if text.chars().count() > 200 { "…" } else { "" })
            })
            .unwrap_or_default();
        unknown(format!("delivery uncertain: {error}{shown}; inspect Terminal before retrying"))
    };
    if let Err(error) = result {
        if qwen_send {
            if let Some(accepted) = qwen::submitted(&receipt_path) {
                end_typing(name, &record, &request_id, submitted_at, true);
                crate::analytics::adapters::delivery(&root, &record, &accepted, crate::analytics::adapters::Delivery::Submitted);
                return Ok(accepted);
            }
        }
        // Owner, 2026-11-15: a refusal before Enter (Claude's composer never
        // showed the paste settled) returned before the draft was read, so the
        // leftover was nobody's and blocked every later message, a whole team
        // included. The composer was empty before this paste, so a draft now
        // is this paste: record it, and the next delivery finishes it once.
        if !qwen_send && pasted_draft.is_none() && error.contains("no Enter was pressed") {
            // zerus-h45u: under a build's load one read often finds no
            // composer at all and the paste stayed nobody's; read again,
            // bounded, before giving up.
            // The state lock is held here: keep it short.
            let until = std::time::Instant::now() + Duration::from_secs(1);
            loop {
                pasted_draft = super::terminal::read_draft(&record)
                    .ok()
                    .and_then(|(draft, hash)| draft.filter(|draft| !draft.trim().is_empty()).map(|_| hash));
                if pasted_draft.is_some() || std::time::Instant::now() >= until {
                    break;
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        }
        if qwen_send {
            if receipt["qwen_pasted_at"].is_number() {
                if let Some(hash) = qwen::remaining_draft(name, &receipt, terminal, &pasted) {
                    record_unsent_paste(name, &receipt_path, &mut receipt, &request_id, &hash);
                }
            }
        } else if let Some(hash) = &pasted_draft {
            record_unsent_paste(name, &receipt_path, &mut receipt, &request_id, hash);
        } else if error.contains("no Enter was pressed") {
            // A machine under load answered no terminal read for the whole
            // window, so the paste was never seen and stayed nobody's: the
            // next delivery, a team's second ring or the person's own message,
            // waited behind it until a person pressed Enter. Record it by its
            // text; the next delivery finishes it once if the composer shows
            // exactly that text (`terminal::own_paste`).
            record_unread_paste(name, &receipt_path, &mut receipt, &request_id, &text);
        }
        if native {
            end_typing(name, &record, &request_id, submitted_at, false);
        }
        return Err(uncertain(&mut receipt, error, residue));
    }
    if let Some((witness, turn, enter_at, enter_clock)) = codex_append {
        // Codex's prompt hook takes Root before the in-turn user row appears.
        // The submitted receipt is durable. The match only groups Activity.
        drop(guard.take());
        if let Some(append_at) = witness.append_after(&text, enter_at, enter_clock) {
            let _ = journal::codex_busy::record_match(&record, &receipt, &turn, enter_at, append_at);
        }
    }
    if qwen_send {
        drop(guard.take());
        qwen::wait(&receipt_path, deadline);
        let _guard = lock(None).map_err(unknown)?;
        let accepted = qwen::submitted(&receipt_path);
        end_typing(name, &record, &request_id, submitted_at, accepted.is_some());
        if let Some(accepted) = accepted {
            crate::analytics::adapters::delivery(&root, &record, &accepted, crate::analytics::adapters::Delivery::Submitted);
            return Ok(accepted);
        }
        if let Some(hash) = qwen::remaining_draft(name, &receipt, terminal, &pasted) {
            if pasted_draft.as_deref() == Some(hash.as_str()) {
                record_unsent_paste(name, &receipt_path, &mut receipt, &request_id, &hash);
            }
        }
        return Err(uncertain(&mut receipt, qwen::UNCERTAIN.into(), None));
    }
    if native {
        // Claude runs its UserPromptSubmit hook, which takes this lock, before
        // it records the message: wait for the proof without holding it. The
        // typing marker keeps other input out meanwhile.
        drop(guard.take());
        let proof = settle::confirm_witnessed(terminal, &claim, transcript.as_mut(), &text, pasted_at, deadline);
        let _guard = lock(None).map_err(unknown)?;
        end_typing(name, &record, &request_id, submitted_at, matches!(proof, Ok((proof, _)) if proof.recorded()));
        match proof {
            Ok((proof, witnessed)) => {
                receipt["status"] = json!("submitted");
                receipt["native"] = json!(proof.name());
                // The exact native input this send saw (zerus-46l1q, R3-1).
                if !witnessed.is_null() {
                    receipt["native_input"] = witnessed;
                }
                receipt_index::persist(&receipt_path, &receipt).map_err(unknown)?;
            }
            Err(composer) => {
                // zerus-lhkr: the one Enter went but Claude did not take it,
                // and the composer still holds exactly this paste. Record it,
                // so the next delivery finishes it once instead of every
                // later message being refused behind it until a person
                // presses Enter. Anything else (queued, emptied, edited) has
                // another hash and is left alone.
                let current = super::terminal::read_draft(&record).ok();
                if let Some(hash) = leftover_after_enter(pasted_draft.as_deref(), current.as_ref()) {
                    record_unsent_paste(name, &receipt_path, &mut receipt, &request_id, hash);
                }
                #[cfg(any(target_os = "linux", target_os = "macos"))]
                if let Some(anchor) = claude_outbox_window.and_then(|(enter_at, deadline_at)| {
                    transcript.as_ref()?.outbox_anchor(enter_at, deadline_at)
                }) {
                    receipt["claude_outbox_transcript"] = anchor;
                }
                return Err(uncertain(
                    &mut receipt,
                    settle::NO_SUBMISSION.into(),
                    composer,
                ))
            }
        }
    }
    if !process.fresh_clear() {
        crate::analytics::adapters::delivery(&root, &record, &receipt, crate::analytics::adapters::Delivery::Submitted);
    }
    Ok(receipt)
}

/// Task 98: a delivery pasted but its Enter did not go: the receipt and the
/// session record keep the composer's draft hash, so `hgs terminal`'s
/// submit_own_paste can finish exactly this paste once. Best effort: a
/// failure only leaves the leftover for the owner, as before.
fn record_unsent_paste(name: &str, receipt_path: &Path, receipt: &mut Value, request_id: &str, hash: &str) {
    receipt["pasted_draft_hash"] = json!(hash);
    let _ = atomic(receipt_path, &receipt.to_string());
    if let Ok(mut fresh) = read(name) {
        if fresh["run_id"] == receipt["run_id"] && fresh["conversation_id"] == receipt["conversation_id"] {
            fresh["unsent_paste"] = json!({"request_id":request_id,"draft_hash":hash,"run_id":receipt["run_id"],
                "conversation_id":receipt["conversation_id"],"at":now()});
            let _ = write(&mut fresh);
        }
    }
}

/// A paste whose composer was never read: recorded by its text's digest
/// (`terminal::paste_text_digest`) in place of a draft hash.
fn record_unread_paste(name: &str, receipt_path: &Path, receipt: &mut Value, request_id: &str, text: &str) {
    if text.trim().is_empty() {
        return;
    }
    let digest = super::terminal::paste_text_digest(text);
    receipt["pasted_text_digest"] = json!(digest);
    let _ = atomic(receipt_path, &receipt.to_string());
    if let Ok(mut fresh) = read(name) {
        if fresh["run_id"] == receipt["run_id"] && fresh["conversation_id"] == receipt["conversation_id"] {
            fresh["unsent_paste"] = json!({"request_id":request_id,"text_digest":digest,"run_id":receipt["run_id"],
                "conversation_id":receipt["conversation_id"],"at":now()});
            let _ = write(&mut fresh);
        }
    }
}

/// zerus-lhkr: the draft hash to record as this delivery's unsent paste after
/// an Enter Claude did not take: only when the composer now shows a non-empty
/// draft whose hash is exactly the one read right after the paste.
fn leftover_after_enter<'a>(pasted: Option<&'a str>, current: Option<&(Option<String>, String)>) -> Option<&'a str> {
    let pasted = pasted?;
    let (draft, hash) = current?;
    (draft.as_deref().is_some_and(|draft| !draft.trim().is_empty()) && hash == pasted).then_some(pasted)
}

/// Task 121: finishes the delivery's own leftover paste once with Enter before
/// the next delivery. The record's `unsent_paste` and the composer's draft hash
/// must still match exactly (the run, conversation, pane, process and draft);
/// anything else is the owner's and is left. The claim is durable before the
/// Enter, so a second delivery never finishes it again; an Enter that does not
/// go is uncertain and stops the next delivery instead of pasting over it.
fn finish_leftover(name: &str, request: &Request) -> Result<()> {
    let mut record = read(name)?;
    if record["unsent_paste"]["request_id"].as_str().is_none_or(str::is_empty) {
        return Ok(());
    }
    let Ok((draft, hash)) = super::terminal::read_draft(&record) else { return Ok(()); };
    let Ok(delivery) = super::terminal::own_paste(&record, draft.as_deref(), &hash) else { return Ok(()); };
    if record["agent"] == "qwen" {
        return Err(qwen::WAITING.into());
    }
    let pane = string(&record, "pane").to_owned();
    let Some(fields) = record.as_object_mut() else { return Ok(()); };
    fields.remove("unsent_paste");
    write(&mut record)?;
    if let Err(error) = backend::current().send(&pane, &[backend::Key::Named("Enter")]) {
        return Err(format!(
            "delivery uncertain: the leftover paste may have been submitted ({error}); inspect Terminal before retrying"
        ));
    }
    let receipt = absolute_root()?.join("input_receipts").join(format!("{delivery}.json"));
    if let Ok(bytes) = std::fs::read(&receipt) {
        if let Ok(mut original) = serde_json::from_slice::<Value>(&bytes) {
            if original["status"] != "submitted" {
                original["status"] = json!("submitted");
                original["finished_by"] = json!(request.request_id);
                atomic(&receipt, &original.to_string())?;
            }
        }
    }
    Ok(())
}

/// Codex on Windows reads console key events, not VT input, so the pseudoconsole
/// turns a bracketed paste into typed keys, and Codex's paste-burst handling makes
/// an Enter within 120 ms of the last of them a newline. Wait until the composer
/// shows the paste (or Codex's placeholder for a long one), then past that
/// window; when it never shows within the limit, Enter goes as before.
#[cfg(windows)]
fn settle_codex_paste(terminal: &dyn backend::TerminalBackend, pane: &str, pasted: &str) {
    let limit = std::time::Instant::now()
        + Duration::from_millis(2_000 + 4 * pasted.len().min(4_000) as u64);
    while std::time::Instant::now() < limit {
        let shown = terminal
            .capture(pane, backend::Capture::Plain)
            .is_ok_and(|screen| paste_shown(&String::from_utf8_lossy(&screen), pasted));
        if shown {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_millis(200));
}

/// Whether `screen` shows all of `pasted` (wrapping, indentation and borders
/// aside), only its end when it is too long to fit, or Codex's placeholder for a
/// long paste. The whole text counts, as a reply's closing tag repeats its opening.
fn paste_shown(screen: &str, pasted: &str) -> bool {
    let squeeze = |text: &str| -> String {
        text.chars()
            .filter(|ch| !ch.is_whitespace() && !matches!(ch, '│' | '┃' | '|'))
            .collect()
    };
    if screen.contains("[Pasted Content") {
        return true;
    }
    let pasted: Vec<char> = squeeze(pasted).chars().collect();
    let shown: String = pasted[pasted.len().saturating_sub(2_000)..].iter().collect();
    !shown.is_empty() && squeeze(screen).contains(&shown)
}

/// The sends carrying --observe that `state::dispatch` refuses before
/// provider routing (zerus-5wmh.66.4.10.1): a DeepSeek, an OpenCode and a
/// Codex session's, in either flag order. Shared with the Windows
/// control-console probe, which admits them in an isolated profile
/// (zerus-be8zv).
#[cfg(test)]
pub(crate) const OBSERVE_SENDS: [[&str; 4]; 4] = [
    ["send", "dsh/example/session", "--observe", "--json"],
    ["send", "opencode/example/session", "--observe", "--json"],
    ["send", "codex/example/session", "--observe", "--json"],
    ["send", "codex/example/session", "--json", "--observe"],
];

#[cfg(test)]
mod tests {
    use super::*;

    /// zerus-5wmh.66.4.10.1: a send carrying --observe that reaches the state
    /// dispatch by any route but the CLI's first gate (`cli::observe_gate`)
    /// refuses there, before the OpenCode and DeepSeek routing whose own
    /// sends would ignore the flag. Unix always admits local sessions. On
    /// Windows that depends on the profile, so `state`'s control-console
    /// probe checks the same sends in an isolated one (zerus-be8zv).
    #[cfg(unix)]
    #[test]
    fn a_send_with_observe_refuses_before_provider_routing() {
        for args in OBSERVE_SENDS {
            let args: Vec<String> = args.map(str::to_owned).into();
            let refusal = crate::state::dispatch(&args).unwrap_err();
            assert!(refusal.contains("is taken only as"), "{args:?}: {refusal}");
        }
    }

    /// zerus-5sl7r: a recorded supervisor exited only by exact evidence: no
    /// process at its pid (or only its zombie), or another kernel birth than
    /// the one pinned when its start matched. A start that differs while a
    /// process lives (a wall clock set since, as Linux derives the start from
    /// the boot wall time), a start that cannot be read, or a record without
    /// both its pid and start says nothing.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_resumed_supervisor_exited_only_by_exact_evidence() {
        use crate::platform::ProcessState::{Exited, Running};
        let pid = std::process::id();
        let record =
            |supervisor: Value| json!({"name": "claude/resumed", "supervisor": supervisor});
        let named = |start: &str| {
            ResumedSupervisor::of(&record(json!({"pid": pid, "start": start}))).unwrap()
        };
        let own = process_start(pid);
        let mut supervisor = named(&own);
        assert_eq!((supervisor.pid, supervisor.birth.as_deref()), (pid, None));
        // Live with its recorded start: its birth is pinned.
        assert!(!supervisor.exited());
        let birth = crate::platform::process_identity(pid).unwrap().birth;
        assert_eq!(supervisor.birth.as_deref(), Some(birth.as_str()));
        // Live with another start (a clock set since): nothing, nothing pinned.
        let mut shifted = named("Thu Jan  1 00:00:03 1970");
        assert!(!shifted.exited());
        assert_eq!(shifted.birth, None);
        // A pinned birth is kept for the same pid and start only.
        assert_eq!(
            named(&own).keeping(Some(&supervisor)).birth,
            Some(birth.clone())
        );
        assert_eq!(named("other").keeping(Some(&supervisor)).birth, None);
        // Another birth at the pid than the one pinned: another process.
        let mut reused = named(&own);
        reused.birth = Some(format!("{birth}0"));
        assert!(reused.exited());
        // A finished child of this test: no process has its pid any more.
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let start = process_start(child.id());
        let mut gone =
            ResumedSupervisor::of(&record(json!({"pid": child.id(), "start": start}))).unwrap();
        assert!(!start.is_empty());
        assert!(!gone.exited());
        assert!(gone.birth.is_some());
        let mut unpinned =
            ResumedSupervisor::of(&record(json!({"pid": child.id(), "start": "other"}))).unwrap();
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(gone.exited());
        assert!(unpinned.exited());
        // The rule alone: an unreadable state or birth proves nothing.
        let mut any = named("start");
        assert!(!any.exited_by(|_, _| None, |_| None, |_| None));
        assert!(any.exited_by(|_, _| Some(Exited), |_| None, |_| None));
        assert!(!any.exited_by(|_, _| Some(Running), |_| Some("7".into()), |_| None));
        assert!(!any.exited_by(|_, _| Some(Running), |_| None, |_| Some("start".into())));
        assert_eq!(any.birth, None);
        assert!(!any.exited_by(
            |_, _| Some(Running),
            |_| Some("7".into()),
            |_| Some("start".into())
        ));
        assert_eq!(any.birth.as_deref(), Some("7"));
        assert!(any.exited_by(
            |_, birth| (birth == Some("7")).then_some(Exited),
            |_| None,
            |_| None
        ));
        for unknown in [
            json!({}),
            json!(null),
            json!({"pid": pid}),
            json!({"start": "birth"}),
            json!({"pid": 0, "start": "birth"}),
            json!({"pid": pid, "start": ""}),
        ] {
            assert_eq!(
                ResumedSupervisor::of(&record(unknown.clone())),
                None,
                "{unknown}"
            );
        }
    }

    /// zerus-5wmh.66.4.9: a resumed session's record alone, never its
    /// terminal, decides whether a deferred send may start; only a confirmed,
    /// idle, live agent is ready, and a pending Codex resume never is.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_resumed_record_is_ready_only_when_confirmed_idle_and_alive() {
        let pid = std::process::id();
        let ready = json!({"name": "claude/resumed", "agent": "claude", "run_id": "run-2",
            "conversation_id": "conversation-1", "expected_id": "", "activity": "idle",
            "phase": "idle", "error": "", "pid": pid, "process_start": process_start(pid)});
        assert_eq!(resumed_readiness(&ready), Readiness::Ready);
        let with = |change: &dyn Fn(&mut Value)| {
            let mut copy = ready.clone();
            change(&mut copy);
            resumed_readiness(&copy)
        };
        // Still starting: not yet confirmed, busy, unconfirmed input or
        // settings, or no live agent process.
        for (key, value) in [
            ("expected_id", json!("conversation-1")),
            ("activity", json!("busy")),
            ("phase", json!("starting")),
            ("activity", json!("unknown")),
            ("input_pending_at", json!(5.0)),
            ("settings_unconfirmed_at", json!(5.0)),
            ("pid", json!(0)),
            ("process_start", json!("other")),
        ] {
            assert_eq!(
                with(&|r| r[key] = value.clone()),
                Readiness::Starting,
                "{key}"
            );
        }
        // A confirmed later event clears an earlier pending input.
        assert_eq!(
            with(&|r| {
                r["input_pending_at"] = json!(5.0);
                r["last_event_at"] = json!(6.0);
            }),
            Readiness::Ready
        );
        // Ended: the supervisor failed, the session left its conversation,
        // is archived or is being terminated.
        assert_eq!(
            with(&|r| r["error"] = json!("launch failed")),
            Readiness::Ended
        );
        assert_eq!(
            with(&|r| r["conversation_id"] = json!("")),
            Readiness::Ended
        );
        assert_eq!(
            with(&|r| r["archive_id"] = json!("00000000-0000-4000-8000-000000000001")),
            Readiness::Ended
        );
        // A Codex resume pending its first message shows readiness only on
        // its terminal: never ready from its record (zerus-5wmh.66.4.10).
        let codex = with(&|r| {
            r["agent"] = json!("codex");
            r["run_identity_version"] = json!(1);
            r["startup_kind"] = json!("resume");
            r["supervisor"] = json!({"pid": pid, "start": process_start(pid)});
            r["expected_id"] = json!("conversation-1");
            r["activity"] = json!("unknown");
            r["phase"] = json!("unknown");
        });
        assert_eq!(codex, Readiness::Starting);
    }

    /// desktop-u's (a): what the receipt store already holds decides by
    /// itself. Only a positively absent receipt lets a later refusal witness
    /// that nothing was offered; an in-progress, corrupt, unreadable or
    /// mismatched one is unknown, and a submitted one is replayed.
    #[test]
    fn an_existing_receipt_decides_and_never_witnesses_no_input() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("input_receipts").join("id.json");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        assert!(matches!(existing(&path, "d", "n", false), Existing::Absent));
        let write = |receipt: Value| fs::write(&path, receipt.to_string()).unwrap();
        write(json!({"digest": "d", "name": "n", "status": "submitted"}));
        assert!(
            matches!(existing(&path, "d", "n", false), Existing::Submitted(r) if r["status"] == "submitted")
        );
        for (receipt, digest, name) in [
            (
                json!({"digest": "d", "name": "n", "status": "in_progress"}),
                "d",
                "n",
            ),
            (
                json!({"digest": "d", "name": "n", "status": "submitted"}),
                "other",
                "n",
            ),
            (
                json!({"digest": "d", "name": "n", "status": "submitted"}),
                "d",
                "other",
            ),
        ] {
            write(receipt);
            assert!(matches!(
                existing(&path, digest, name, false),
                Existing::Unknown(_)
            ));
        }
        fs::write(&path, b"{corrupt").unwrap();
        assert!(matches!(existing(&path, "d", "n", false), Existing::Unknown(_)));
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        assert!(matches!(existing(&path, "d", "n", false), Existing::Unknown(_)));
        // A store that cannot even be inspected is unknown, never absent.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::remove_dir(&path).unwrap();
            let store = path.parent().unwrap();
            fs::set_permissions(store, fs::Permissions::from_mode(0o000)).unwrap();
            let inspected = existing(&path, "d", "n", false);
            fs::set_permissions(store, fs::Permissions::from_mode(0o700)).unwrap();
            assert!(matches!(inspected, Existing::Unknown(_)));
        }
    }

    /// A refusal before the marker is a witness only while no pending
    /// setting may have been typed; after one may have, it is unknown.
    #[test]
    fn a_refusal_after_a_pending_setting_is_unknown() {
        let witness = || NotOffered {
            request_id: "id".into(),
            name: "n".into(),
            run_id: "r".into(),
            conversation_id: "c".into(),
            digest: "d".into(),
            receipts: PathBuf::from("state/input_receipts/id.json"),
            reason: "refused".into(),
            waiting: false,
            idle_refusal: false,
            native_accept: false,
            dialog: None,
        };
        assert!(
            matches!(before_input(false, witness()), Failure::NotOffered(w) if w.binds("id", "n", "r", "c", "d"))
        );
        assert!(
            matches!(before_input(true, witness()), Failure::Unknown(reason) if reason == "refused")
        );
        let bound = witness();
        for (id, name, run, conversation, digest) in [
            ("other", "n", "r", "c", "d"),
            ("id", "other", "r", "c", "d"),
            ("id", "n", "other", "c", "d"),
            ("id", "n", "r", "other", "d"),
            ("id", "n", "r", "c", "other"),
        ] {
            assert!(!bound.binds(id, name, run, conversation, digest));
        }
    }

    #[test]
    fn a_late_proof_submits_an_uncertain_claude_delivery_once() {
        // WhiteWh fork (owner, 2026-11-13): Claude recorded the message after
        // the settle window closed; nothing is typed again.
        let dir = tempfile::tempdir().unwrap();
        crate::state::with_test_state_root(dir.path(), || {
            const ID: &str = "6b2f385b-126e-4abe-ae7f-1c6425b5575b";
            let transcript = dir.path().join("t.jsonl");
            fs::write(&transcript, "").unwrap();
            let mut record = json!({"version":1,"created":100,"name":"claude/x/lead","agent":"claude","run_id":"run",
                "conversation_id":"conv","transcript":transcript.to_string_lossy()});
            write(&mut record).unwrap();
            let receipts = absolute_root().unwrap().join("input_receipts");
            fs::create_dir_all(&receipts).unwrap();
            let path = receipts.join(format!("{ID}.json"));
            let receipt = json!({"request_id":ID,"name":"claude/x/lead","run_id":"run","conversation_id":"conv",
                "status":"in_progress","delivery":"uncertain","transport":"terminal","submitted_at":1_794_515_751.8,
                "text":"so is svn ready?","submitted_text":"so is svn ready?",
                "uncertain_reason":"Claude recorded no submission of this message"});
            fs::write(&path, receipt.to_string()).unwrap();
            let on_disk = || serde_json::from_slice::<Value>(&fs::read(&path).unwrap()).unwrap();
            assert_eq!(confirm_late("claude/x/lead", ID).unwrap_err(), LATE_UNCERTAIN);
            assert_eq!(on_disk(), receipt, "no proof changes nothing");
            assert!(confirm_late("claude/x/other", ID).is_err(), "another session's request");
            assert!(confirm_late("claude/x/lead", "not-a-request").is_err());
            let row = json!({"type":"user","timestamp":"2026-11-12T20:35:58.505Z","message":{"content":"so is svn ready?"}});
            fs::write(&transcript, format!("{row}\n")).unwrap();
            let done = confirm_late("claude/x/lead", ID).unwrap();
            assert_eq!(
                (string(&done, "status"), string(&done, "delivery"), string(&done, "native")),
                ("submitted", "late", "transcript")
            );
            assert_eq!(on_disk(), done);
            assert_eq!(confirm_late("claude/x/lead", ID).unwrap(), done, "the same receipt again");
            // A moved conversation proves nothing about the old one.
            let other = "11111111-2222-3333-4444-555555555555";
            let mut moved = receipt.clone();
            moved["request_id"] = json!(other);
            moved["conversation_id"] = json!("older");
            fs::write(receipts.join(format!("{other}.json")), moved.to_string()).unwrap();
            assert_eq!(confirm_late("claude/x/lead", other).unwrap_err(), LATE_UNCERTAIN);
        });
    }

    #[test]
    fn previous_input_is_confirmed_by_a_later_event_or_the_native_queue_panel() {
        // Any native event after the input confirms it (UserPromptSubmit,
        // Kimi's UserPromptQueued); one at the same moment does not.
        assert!(input_confirmed(&json!({"agent":"kimi"})));
        assert!(!input_confirmed(&json!({"agent":"kimi","input_pending_at":10.0,"last_event_at":10.0})));
        assert!(input_confirmed(&json!({"agent":"kimi","input_pending_at":10.0,"last_event_at":10.5})));
        // Without a recorded request, a working Claude waits for its next event.
        assert!(!input_confirmed(&json!({"agent":"claude","input_pending_at":10.0,"last_event_at":9.0})));
        // A working Claude or Codex shows the text in its own queue panel.
        let claude = "● Thinking…\n\n❯ please also check the\n  migrations\nctrl+x ctrl+s to send now\n\n❯ \n";
        assert!(queued_on_screen("claude", claude, "please also check the migrations"));
        assert!(!queued_on_screen("claude", claude, "a different message"));
        assert!(!queued_on_screen("claude", "❯ please also check the migrations\n", "please also check the migrations"));
        assert!(!queued_on_screen("claude", claude, "  "));
        let codex = "• Working (4s • esc to interrupt)\n\n• Queued follow-up inputs\n  ↳ run the tests again\n    shift+← edit last queued message\n\n\n› Ask Codex to do anything\n";
        assert!(queued_on_screen("codex", codex, "run the tests again"));
        // Kimi reports the queued prompt as an event instead.
        assert!(!queued_on_screen("kimi", claude, "please also check the migrations"));
    }

    #[test]
    fn post_compaction_refusals_keep_payload_for_plain_and_waiting_witnesses() {
        let private = tempfile::tempdir().unwrap();
        let path = private.path().join("receipt.json");
        let original = json!({"request_id":"id","name":"n","digest":"d",
            "status":"preparing","text":"kept message","attachments":[{"path":"private/file"}],
            "pre_send_compaction":{"status":"completed"}});
        for dialog in [None, Some(Dialog::ClaudeApproval.name())] {
            let witness = || NotOffered {
                request_id: "id".into(), name: "n".into(), run_id: "r".into(),
                conversation_id: "c".into(), digest: "d".into(), receipts: path.clone(),
                reason: "terminal refused".into(), waiting: dialog.is_some(), idle_refusal: false, native_accept: false, dialog,
            };
            fs::write(&path, original.to_string()).unwrap();
            assert!(matches!(before_input(false, witness()), Failure::NotOffered(w)
                if w.waiting == dialog.is_some() && w.dialog == dialog && w.reason == "terminal refused"));
            assert_eq!(fs::read_to_string(&path).unwrap(), original.to_string());
            let Failure::Unknown(reason) = before_input(true, witness()) else {
                panic!("a reserved receipt cannot become an unsent witness");
            };
            let kept: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            assert_eq!(kept["uncertain_reason"], reason);
            assert!(reason.contains("terminal refused"));
            assert_eq!(kept["delivery"], "not_confirmed");
            for key in ["text", "attachments", "status", "pre_send_compaction"] {
                assert_eq!(kept[key], original[key]);
            }
            assert!(matches!(existing(&path, "d", "n", false), Existing::Unknown(_)));
        }
    }

    #[test]
    fn unread_settings_keys_wait_for_a_native_event() {
        let mut record = json!({"settings_unconfirmed_at": 10.0, "last_event_at": 9.0});
        assert!(settings_unconfirmed(&record));
        record["last_event_at"] = json!(10.0);
        assert!(settings_unconfirmed(&record));
        record["last_event_at"] = json!(10.5);
        assert!(!settings_unconfirmed(&record));
        assert!(!settings_unconfirmed(&json!({"last_event_at": 0.0})));
    }

    #[test]
    fn idle_only_dispatch_and_new_session_settings_follow_the_listing() {
        // Clear, compaction and settings dispatch accept the Ready session the
        // listing reports, though a replaced Kimi hook entry still says working.
        let first = |record: &Value| {
            let mut record = record.clone();
            record["conversation_id"] = json!("");
            record["last_event_at"] = json!(0);
            record["run_identity_version"] = json!(1);
            record["supervisor"] = json!({});
            record
        };
        let stale = telemetry::stale_hook_child();
        assert!(idle_only(&stale, InputAdmission::Ready).is_ok());
        assert!(first_message_candidate(&first(&stale)) && first_message_ready(&first(&stale)));
        for (case, record) in telemetry::remaining_work() {
            assert_eq!(idle_only(&record, InputAdmission::Ready).unwrap_err(),
                "agent is busy or waiting for approval; wait for Ready or use Terminal", "{case}");
            assert!(!first_message_ready(&first(&record)), "{case}");
        }
    }
    /// zerus-9a1f: Codex's dim placeholder is no unsent text; a typed draft,
    /// the same words typed included, still is.
    #[test]
    fn codex_dim_placeholder_is_no_draft() {
        let record = json!({"agent":"codex"});
        let footer = "\n\n  \x1b[38;5;223mGPT-6.1-Sol high\x1b[39m · /fixture · Session title\n  \x1b[1m←\x1b[0m for agents · \x1b[1m?\x1b[0m for shortcuts";
        let plain_footer = "\n\n  GPT-6.1-Sol high · /fixture · Session title\n  ← for agents · ? for shortcuts";
        let placeholder = format!("\x1b[1m›\x1b[0m \x1b[2mAsk Codex to do anything\x1b[0m{footer}");
        let plain = format!("› Ask Codex to do anything{plain_footer}");
        assert_eq!(codex_draft(&record, &plain, 0, CodexRead::Listing).as_deref(), Some("Ask Codex to do anything"));
        assert_eq!(native_draft(&record, &placeholder, &plain, 0), None);
        let typed = format!("\x1b[1m›\x1b[0m Ask Codex to do anything{footer}");
        assert_eq!(native_draft(&record, &typed, &plain, 0).as_deref(), Some("Ask Codex to do anything"));
        let partly = format!("\x1b[1m›\x1b[0m Ask \x1b[2mCodex to do anything\x1b[0m{footer}");
        assert_eq!(native_draft(&record, &partly, &plain, 0).as_deref(), Some("Ask Codex to do anything"));
    }

    /// zerus-lhkr: after an Enter Claude did not take, only a composer that
    /// still shows exactly the paste is recorded as this delivery's leftover.
    #[test]
    fn a_leftover_after_enter_needs_the_same_nonempty_draft() {
        let same = (Some("message".to_owned()), "h1".to_owned());
        assert_eq!(leftover_after_enter(Some("h1"), Some(&same)), Some("h1"));
        assert_eq!(leftover_after_enter(None, Some(&same)), None);
        assert_eq!(leftover_after_enter(Some("h1"), None), None);
        assert_eq!(leftover_after_enter(Some("h1"), Some(&(Some("edited".into()), "h2".into()))), None);
        assert_eq!(leftover_after_enter(Some("h1"), Some(&(None, "h1".into()))), None);
        assert_eq!(leftover_after_enter(Some("h1"), Some(&(Some("  ".into()), "h1".into()))), None);
    }

    #[test]
    fn a_paste_shows_by_its_end_through_wrapping_or_as_a_placeholder() {
        let envelope = "<send_user_message_question_reply>\n[{\"answer\":\"Two\",\"question\":\"Which option?\"}]\n</send_user_message_question_reply>";
        // Codex wraps the composer's rows; the end still reads through.
        let screen = "› <send_user_message_question_reply>\n  [{\"answer\":\"Two\",\"quest\n  ion\":\"Which option?\"}]\n  </send_user_message_question_reply>\n\n  GPT default · ~\\project";
        assert!(paste_shown(screen, envelope));
        // Only the start so far: not shown yet.
        assert!(!paste_shown("› <send_user_message_question_reply>\n  [{\"answer\":", envelope));
        assert!(paste_shown("› [Pasted Content 4096 chars]", &"x".repeat(4096)));
        assert!(!paste_shown("› ", ""));
    }
    #[test]
    fn entire_input_region_must_be_empty() {
        assert!(!composer_empty(
            "kimi",
            " ╭────────────╮\n │ > │        │\n ╰────────────╯",
            5,
            1
        ));
        assert!(!composer_empty(
            "kimi",
            " ╭────────────╮\n │ >          │\n │  │         │\n ╰────────────╯",
            5,
            1
        ));
        assert!(!composer_empty(
            "codex",
            "›\n  existing second line\n",
            2,
            0
        ));
        assert!(!composer_empty(
            "claude",
            "❯\n  existing second line\n──────────────\nstatus",
            2,
            0
        ));
        assert!(composer_empty("claude", "❯\n──────────────\nstatus", 2, 0));
        assert!(!composer_empty(
            "kimi",
            " ╭────╮\n │ >  │\n │ old│\n ╰────╯\nstatus",
            5,
            1
        ));
        assert!(composer_empty(
            "kimi",
            "\x1b[38;2;90;90;90m ╭────╮\n │ >  │\n ╰────╯\nstatus",
            5,
            1
        ));
        let codex = "\x1b[48;2;61;64;64m› \x1b[2mAsk anything\x1b[0m\x1b[48;2;61;64;64m\n\n\x1b[49m  gpt-6-astra · 80% context";
        assert!(composer_empty("codex", codex, 2, 0));
        assert!(!composer_empty(
            "codex",
            &codex.replace("\n\n", "\n  existing\n\n"),
            2,
            0
        ));
        // A color component equal to49 must not reset an explicit RGB background.
        let colored_draft = "\x1b[48;2;61;64;64m› \n\n\x1b[38;2;49;49;49m  gpt-6-astra text";
        assert!(!composer_empty("codex", colored_draft, 2, 0));
    }
    #[test]
    fn claude_nonbreaking_prompt_space_is_empty_but_real_drafts_are_not() {
        // Claude 2.1.289 uses NBSP after the native prompt glyph.
        let screen = "Ready\n\x1b[39m❯\u{a0}\n──────────────\n  auto mode on";
        assert!(composer_empty("claude", screen, 2, 1));
        for replacement in ["❯\u{a0}draft", "❯\u{a0}\n  second line", "❯\u{a0}Yes, trust this folder", "$ "] {
            assert!(!composer_empty("claude", &screen.replace("❯\u{a0}", replacement), 2, 1));
        }
        assert!(!composer_empty("claude", screen, 3, 1));
    }
    #[test]
    fn claude_2312_effort_line_and_framed_composer_keep_an_empty_input() {
        // Native 2.1.312 layout: header, a blank body, the effort line, then
        // rule, composer, rule, footer. The caret may rest anywhere in that
        // frame while the composer is empty.
        let rule = "─".repeat(80);
        let mut lines: Vec<String> = vec![
            " ▐▛███▛█   Claude Code v2.1.312".into(),
            "▝▜█████▛▘  Sonnet 4.6 · API Usage Billing".into(),
            " ▝▝   ▝▝   C:\\work\\example".into(),
        ];
        lines.extend(std::iter::repeat_n(String::new(), 8));
        lines.push(format!("{:>62}● high · /effort", ""));
        lines.push(rule.clone());
        lines.push("❯\u{a0}".into());
        lines.push(rule.clone());
        lines.push("  ⏸ manual mode on · ? for shortcuts · ← for agents".into());
        let screen = lines.join("\n");
        let composer = 13;
        for y in [composer - 2, composer - 1, composer, composer + 1, composer + 2] {
            assert!(composer_empty("claude", &screen, 2, y), "caret row {y}");
        }
        // A draft fills the composer row: no frame, whatever the caret row.
        let drafted = screen.replace("❯\u{a0}", "❯ fix the build");
        for y in [composer - 2, composer - 1, composer + 1, composer + 2] {
            assert!(!composer_empty("claude", &drafted, 2, y), "drafted row {y}");
        }
        // A dialog that replaces the composer row is not an empty input.
        let dialog = screen.replace("❯\u{a0}", "╭─ Question ─╮");
        assert!(!composer_empty("claude", &dialog, 2, composer));
        // A hidden caret parked on a blank row below the footer is the same
        // input; text there (a dialog) is never accepted.
        let mut parked = lines.clone();
        parked.extend([String::new(), String::new(), String::new()]);
        assert!(composer_empty("claude", &parked.join("\n"), 0, composer + 4));
        let mut text_below = lines.clone();
        text_below.push("  Approve command?".into());
        assert!(!composer_empty("claude", &text_below.join("\n"), 0, composer + 3));
    }

    #[test]
    fn claude_draft_reads_the_composer_only() {
        let rule = "────────────────────────────────────────";
        let screen = |input: &str| format!("❯ Use the tool now.\n\n● Done.\n\n{rule}\n{input}\n{rule}\n  ⏸ manual mode on · ? for shortcuts\n");
        assert_eq!(claude_draft(&screen("❯\u{a0}fix the build"), 5).as_deref(), Some("fix the build"));
        let multi = screen("❯ first line\n  second line\n    indented");
        assert_eq!(claude_draft(&multi, 7).as_deref(), Some("first line\nsecond line\n  indented"));
        // Empty, a dim placeholder, the cursor outside, or a chooser: no draft.
        assert_eq!(claude_draft(&screen("❯\u{a0}"), 5), None);
        assert_eq!(claude_draft(&screen("❯ \x1b[2mTry \"fix lint errors\"\x1b[0m"), 5), None);
        assert_eq!(claude_draft(&screen("❯ fix the build"), 0), None);
        assert_eq!(claude_draft(&screen("❯ fix the build"), 7), None);
        let chooser = format!("{rule}\n ☐ Model switch\n\n❯ 1. Switch automatically\n  2. Stay\n{rule}\n  3. Chat about this\n");
        assert_eq!(claude_draft(&chooser, 3), None);
        // No lower separator: an unknown layout is unread.
        assert_eq!(claude_draft(&format!("{rule}\n❯ draft\n"), 1), None);
        let record = json!({"agent":"claude"});
        assert_eq!(native_draft(&record, &screen("❯ fix it"), "", 5).as_deref(), Some("fix it"));
        assert_eq!(native_draft(&json!({"agent":"kimi"}), &screen("❯ fix it"), "", 5), None);
    }
    #[test]
    fn qwen_codes_empty_composer_is_its_placeholder_after_the_caret() {
        // Frames of Qwen Code 0.27.4 in a 100-column pseudoconsole (2026-11-16).
        let rule = format!("[38;2;139;58;74m{}[39m", "─".repeat(100));
        let frame = |composer: &str| format!("  Tips: run shell commands with !

{rule}
{composer}
{rule}
  ➜ project · qwen3.8-flash-next
  YOLO mode (Tab to cycle)
");
        let empty = "[38;2;139;58;74m* [39m[4m [24m[38;2;108;112;134m Введите сообщение или @путь/к/файлу[39m";
        assert!(composer_empty("qwen", &frame(empty), 2, 3));
        // The default mode's glyph, and tmux's styled underline.
        assert!(composer_empty("qwen", &frame(&empty.replace("* ", "> ").replace("[4m", "[4:1m")), 2, 3));
        let draft = "[38;2;139;58;74m* [39mReply with the single word PONG[4m [24m";
        assert!(!composer_empty("qwen", &frame(draft), 33, 3));
        // The caret on a draft's first letter, and a draft in the default colour.
        assert!(!composer_empty("qwen", &frame("[38;2;139;58;74m* [39m[4mR[24meply"), 2, 3));
        assert!(!composer_empty("qwen", &frame("[38;2;139;58;74m* [39m[4m [24mtext typed after a space"), 2, 3));
        // A past prompt in the history is no composer: no rule above it.
        let history = format!("  > Reply with the single word PONG
{empty}
{rule}
");
        assert!(!composer_empty("qwen", &history, 2, 1));
        assert!(!composer_empty("claude", &frame(empty), 2, 3));
        // The draft itself, over two rows, and none for the empty prompt.
        assert_eq!(qwen_draft(&frame(draft), 3).as_deref(), Some("Reply with the single word PONG"));
        let two = format!("{draft}
  and then stop");
        assert_eq!(qwen_draft(&frame(&two), 4).as_deref(), Some("Reply with the single word PONG
and then stop"));
        assert_eq!(qwen_draft(&frame(empty), 3), None);
        let record = json!({"agent":"qwen"});
        assert_eq!(composer::read(&record, &frame(draft), 33, 3), composer::Composer::Text("Reply with the single word PONG".into()));
        assert_eq!(composer::read(&record, &frame(empty), 2, 3), composer::Composer::Empty);
    }

    #[test]
    fn hermes_empty_composer_is_its_italic_placeholder_between_rules() {
        // Frames of Hermes Agent 0.23.2 in a 100-column pseudoconsole (2026-11-18).
        let rule = "\x1b[38;2;205;127;50m".to_owned() + &"─".repeat(99) + "\x1b[0m";
        let titled = "\x1b[38;2;205;127;50m".to_owned() + &"─".repeat(84) + " OK from fake ─\x1b[0m";
        let frame = |above: &str, composer: &str| format!("Welcome to Hermes Agent!\n\n{above}\n{composer}\n{rule}\n \u{2624} fake · 13/256K\n");
        let empty = "\x1b[0;38;2;255;248;220m❯ \x1b[0;38;2;184;134;11;3mSummarize what's in this folder\x1b[0m";
        assert!(composer_empty("hermes", &frame(&rule, empty), 2, 3));
        assert!(composer_empty("hermes", &frame(&titled, empty), 2, 3), "a rule titled with the last reply");
        assert!(composer_empty("hermes", &frame(&rule, "\x1b[0;38;2;255;248;220m❯ \x1b[0m"), 2, 3));
        let draft = "\x1b[0;38;2;255;191;0;1m❯\x1b[0m \x1b[0;1mSay hi\x1b[0m";
        assert!(!composer_empty("hermes", &frame(&rule, draft), 8, 3));
        assert!(!composer_empty("hermes", &frame(&rule, draft), 2, 3));
        // A busy turn's redirect prompt and an approval's prompt are never ready.
        assert!(!composer_empty("hermes", &frame(&rule, "\u{2624} ❯ \x1b[3mtype to redirect this turn\x1b[0m"), 4, 3));
        assert!(!composer_empty("hermes", &frame(&rule, "⚠ ❯"), 4, 3));
        assert!(!composer_empty("claude", &frame(&rule, empty), 2, 3));
        assert_eq!(hermes_draft(&frame(&rule, draft), 3).as_deref(), Some("Say hi"));
        let two = format!("{draft}\n  and then stop");
        assert_eq!(hermes_draft(&frame(&rule, &two), 4).as_deref(), Some("Say hi\nand then stop"));
        assert_eq!(hermes_draft(&frame(&rule, empty), 3), None);
        let record = json!({"agent":"hermes"});
        assert_eq!(composer::read(&record, &frame(&rule, draft), 8, 3), composer::Composer::Text("Say hi".into()));
        assert_eq!(composer::read(&record, &frame(&rule, empty), 2, 3), composer::Composer::Empty);
    }

    #[test]
    fn styled_cells_share_foreground_and_reset_across_provider_composers() {
        let cells = styled_cells(
            "\x1b[90ma\x1b[31mb\x1b[39mc\x1b[38:5:245md\x1b[39me",
            &mut TerminalStyle::default(),
        );
        let colors: Vec<_> = cells.iter().map(|(_, s)| (s.foreground, s.muted_fg)).collect();
        assert_eq!(colors, [(true, true), (true, false), (false, false), (true, true), (false, false)]);
    }

    #[test]
    fn styled_cells_track_reverse_video_without_reading_color_data() {
        let cells = styled_cells(
            "\x1b[38;5;7ma\x1b[7mb\x1b[27mc\x1b[7;2md\x1b[0me\x1b[7mf\x1b[me\x1b[48;2;7;7;7mg",
            &mut TerminalStyle::default(),
        );
        let inverse: String = cells
            .iter()
            .map(|(ch, style)| match style.inverse {
                true => ch.to_ascii_uppercase(),
                false => *ch,
            })
            .collect();
        assert_eq!(inverse, "aBcDeFeg");
        assert!(cells[3].1.dim && !cells[4].1.dim && cells[7].1.background);
    }
    #[test]
    fn claude_placeholder_under_its_drawn_caret_is_empty_but_drafts_are_not() {
        // Claude Code 2.1.314 while a message is queued: an empty composer with
        // a dim placeholder whose first letter carries Claude's reverse caret.
        let rule = "─".repeat(40);
        let queued =
            "\x1b[38;5;246m❯ \x1b[7m\x1b[39mP\x1b[0;2mress up to edit queued messages\x1b[0m";
        let screen = |row: &str| {
            format!(
                "  ctrl+x ctrl+s to send now\n\n· Bunning… (2m 34s · ↓ 12.2k tokens)\n  ⎿  Tip: Use /btw to ask a quick side question without interrupting Claude's current work\n\n{rule}\n{row}\n{rule}\n\n  ⏵⏵ bypass permissions on · 1 shell"
            )
        };
        assert!(composer_empty("claude", &screen(queued), 2, 6));
        // Any placeholder drawn this way, such as an idle suggestion after NBSP.
        let suggestion = "\x1b[38;5;246m❯\u{a0}\x1b[7mT\x1b[0;2mry \"fix the failing test\"\x1b[0m";
        assert!(composer_empty("claude", &screen(suggestion), 2, 6));
        // The cursor must be on the caret, and a draft continuing under the
        // placeholder row is still a draft.
        assert!(!composer_empty("claude", &screen(queued), 3, 6));
        let continued = screen(&format!("{queued}\n  second line"));
        assert!(!composer_empty("claude", &continued, 2, 6));
        for draft in [
            // The caret on the first letter of normal text.
            "\x1b[38;5;246m❯ \x1b[7m\x1b[39mP\x1b[0mress up to edit queued messages",
            // A lone reverse character, also before blank space or later dim text.
            "\x1b[38;5;246m❯ \x1b[7m\x1b[39mP\x1b[0m",
            "\x1b[38;5;246m❯ \x1b[7m\x1b[39mP\x1b[0m   ",
            "\x1b[38;5;246m❯ \x1b[7m\x1b[39mP\x1b[0m \x1b[2mress up\x1b[0m",
            // Normal text after the dim run, or reverse video beyond one cell.
            "\x1b[38;5;246m❯ \x1b[7m\x1b[39mP\x1b[0;2mress up\x1b[0m draft",
            "\x1b[38;5;246m❯ \x1b[7m\x1b[39mP\x1b[2mress up\x1b[0m",
            "\x1b[38;5;246m❯ \x1b[7m\x1b[39mP\x1b[0;2mress \x1b[7mu\x1b[27mp\x1b[0m",
            // Reverse video switched off before the letter.
            "\x1b[38;5;246m❯ \x1b[7m\x1b[27mP\x1b[0;2mress up\x1b[0m",
            // Text before the caret.
            "\x1b[38;5;246m❯ x\x1b[7mP\x1b[0;2mress up\x1b[0m",
        ] {
            assert!(!composer_empty("claude", &screen(draft), 2, 6), "{draft:?}");
            assert!(!composer_empty("claude", &screen(draft), 3, 6), "{draft:?}");
        }
        // A question's Other editor draws the same caret, but is never a composer.
        let other = include_str!("../../tests/fixtures/claude-question-other.txt")
            .replace("Type something.", "\x1b[7mT\x1b[0;2mype something.\x1b[0m");
        let y = other.lines().position(|row| row.contains("ype ")).unwrap();
        for x in [2, 5] {
            assert!(!composer_empty("claude", &other, x, y));
        }
        // Codex and Kimi rules are unchanged: a reverse cell is not their placeholder.
        let codex = "\x1b[1m›\x1b[0m \x1b[7mA\x1b[0;2msk anything\x1b[0m";
        assert!(!prompt_empty("codex", codex, "", "", 2));
        let kimi = " │ > \x1b[7mA\x1b[0;2msk\x1b[0m │";
        assert!(!prompt_empty("kimi", kimi, " ╭──────────╮", "", 5));
    }
    #[test]
    fn claude_one_letter_ghost_suggestion_is_empty_only_with_dim_continuation() {
        // Synthetic shape: Claude's inverse caret covers the first letter;
        // the following space and predicted words are faint, not user input.
        let row = "\x1b[39m❯ \x1b[7mI\x1b[0;2m can add a test\x1b[0m";
        let screen = |row: &str| format!("Ready\n──────────────\n{row}\n──────────────\nstatus");
        assert!(composer_empty("claude", &screen(row), 2, 2));
        assert!(!composer_empty("claude", &screen(row), 3, 2));
        for changed in [
            row.replace("0;2m", "0m"),
            row.replace(" can", " \x1b[22mcan\x1b[2m"),
            row.replace(" can", " \x1b[7mcan\x1b[27m"),
            "\x1b[39m❯ \x1b[7mI\x1b[0;2m   \x1b[0m".into(),
            "\x1b[39m❯ \x1b[7mI\x1b[0m \x1b[2mcan add a test\x1b[0m".into(),
            format!("{row}\n  multiline draft"),
        ] {
            assert!(
                !composer_empty("claude", &screen(&changed), 2, 2),
                "{changed:?}"
            );
        }
    }
    #[test]
    fn placeholder_is_not_a_draft_or_dialog() {
        assert!(prompt_empty(
            "codex",
            "\x1b[1m›\x1b[0m \x1b[2mAsk anything\x1b[0m",
            "",
            "",
            2
        ));
        assert!(!prompt_empty("codex", "› do something", "", "", 2));
        assert!(!prompt_empty(
            "codex",
            "› \x1b[38;2;22;2;2mdo something",
            "",
            "",
            2
        ));
        assert!(!prompt_empty("codex", "› approve", "", "", 9));
        assert!(prompt_empty("claude", "❯ ", "", "", 2));
        assert!(!prompt_empty("kimi", "$ ", "", "shell ~/repo", 2));
        assert!(prompt_empty(
            "kimi",
            " ",
            "── input ──",
            "agent (kimi-k2) ~/repo",
            1
        ));
    }
    #[test]
    fn codex_empty_composer_with_a_wrapped_status_folder() {
        // Complete post-trust pane from hosted job 132401169879, Codex 0.169.0.
        // Only the synthetic folder/UUID are substituted, preserving columns.
        let screen = include_str!("../../tests/fixtures/codex-composer-wrapped-status-0169.txt");
        let record = json!({"agent":"codex", "cwd":"/tmp/hgs-tn-fixture1/work/zerus-team-11111111-1111-4111-8111-111111111111"});
        assert!(codex_wrapped_empty(&record, screen, 2, 19, 80));
        // The member's high-effort label leaves three cells before a native
        // hyphen wrap (hosted job 132419071924).
        let high = include_str!("../../tests/fixtures/codex-composer-wrapped-high-0169.txt");
        assert!(codex_wrapped_empty(&record, high, 2, 19, 80));
        assert!(codex_wrapped_columns(&record, high, 2, 19).is_some());
        // Review regressions: a prefix folder, a changed native margin and a
        // different record model are independently refused (N4, N5 and N8).
        let prefix = json!({"agent":"codex", "cwd":format!("{}1",string(&record,"cwd"))});
        assert!(!codex_wrapped_empty(&prefix, screen, 2, 19, 80));
        let margin = high.replace("  \x1b[38;2;246;226;183mGPT-", " \x1b[38;2;246;226;183mGPT-");
        assert!(!codex_wrapped_empty(&record, &margin, 2, 19, 80));
        let model = json!({"agent":"codex", "cwd":record["cwd"], "model":"gpt-5.4"});
        assert!(!codex_wrapped_empty(&model, screen, 2, 19, 80));
        struct Width {
            width: Option<&'static str>,
            reads: std::sync::atomic::AtomicUsize,
        }
        impl backend::TerminalBackend for Width {
            fn input_state(&self, _: &backend::InputClaim) -> Result<backend::InputState> {
                Ok(backend::InputState {cursor_x:"2".into(),cursor_y:"19".into()})
            }
            fn capture(&self, _: &str, _: backend::Capture) -> Result<Vec<u8>> {
                Ok(include_bytes!("../../tests/fixtures/codex-composer-wrapped-status-0169.txt").to_vec())
            }
            fn pane_info(&self, target: backend::Target, fields: &[backend::PaneField]) -> Result<backend::PaneInfo> {
                assert!(matches!(target,backend::Target::Pane("%1")) && matches!(fields,[backend::PaneField::Width]));
                self.reads.fetch_add(1,std::sync::atomic::Ordering::Relaxed);
                self.width.map(|w|backend::PaneInfo::new(format!("{w}\n"))).ok_or("width unavailable".into())
            }
        }
        let pid=std::process::id();
        let gate_record=json!({"name":"codex/fixture/input","agent":"codex","cwd":record["cwd"],
            "run_id":"run","conversation_id":"conversation","pane":"%1","pid":pid,
            "process_start":storage::process_start(pid),"activity":"idle","phase":"idle"});
        // N6/N7: a capture hint never substitutes for the backend's actual
        // width, and an unavailable/malformed width grants no input.
        for width in [Some("80"),Some("70"),Some("76"),Some("200"),Some("abc"),None] {
            for sending in [false,true] {
                let frame=Width {width,reads:std::sync::atomic::AtomicUsize::new(0)};
                assert_eq!(terminal_gate_on(&gate_record,true,sending,&frame).is_ok(),width==Some("80"),"{width:?}");
                assert_eq!(frame.reads.load(std::sync::atomic::Ordering::Relaxed),1);
            }
        }
        let break_at = "4111-\x1b[39m\n  \x1b[38;2;171;223;167m8111";
        for changed in [
            high.replace(break_at, "4111\x1b[39m\n  \x1b[38;2;171;223;167m8111"),
            high.replace(break_at, "4112-\x1b[39m\n  \x1b[38;2;171;223;167m8111"),
            high.replace("8111-111111111111", "8111-\n  111111111111"),
            high.replace("\x1b[2mAsk Codex to do anything\x1b[0m", "retained draft"),
            high.replace("\n\n  \x1b[38;2;246;226;183mGPT-", "\n  Approve this command?\n  \x1b[38;2;246;226;183mGPT-"),
        ] {
            assert!(!codex_wrapped_empty(&record, &changed, 2, 19, 80), "{changed}");
        }
        let space_record = json!({"agent":"codex", "cwd":string(&record, "cwd").replace("4111-8111", "4111 8111")});
        let dropped_space = high.replace(break_at, "4111\x1b[39m\n  \x1b[38;2;171;223;167m8111");
        assert!(codex_wrapped_empty(&space_record, &dropped_space, 2, 19, 80));
        let two_spaces = json!({"agent":"codex", "cwd":string(&record, "cwd").replace("4111-8111", "4111  8111")});
        assert!(!codex_wrapped_empty(&two_spaces, &dropped_space, 2, 19, 80));
        assert!(!codex_wrapped_empty(&record, screen, 3, 19, 80));
        assert!(!codex_wrapped_empty(&record, screen, 2, 19, 79));
        assert!(!codex_wrapped_empty(&json!({"agent":"codex","cwd":"/another/folder"}), screen, 2, 19, 80));
        for changed in [
            screen.replace("\x1b[2mAsk Codex to do anything\x1b[0m", ""),
            screen.replace("\x1b[2mAsk Codex to do anything\x1b[0m", "retained draft"),
            screen.replace("for shortcuts", "Approve command?"),
            screen.replace("\x1b[39m  \x1b[38;2;171;223;167m8111-", "\x1b[39m  \x1b[48;5;1m8111-"),
            screen.replace("\n\n  \x1b[38;2;246;226;183mGPT-", "\n  arbitrary text\n  \x1b[38;2;246;226;183mGPT-"),
            screen.replace("\n\n  \x1b[38;2;246;226;183mGPT-", "\n  Approve this command?\n  \x1b[38;2;246;226;183mGPT-"),
            screen.replace("\x1b[39m  \x1b[38;2;171;223;167m8111-111111111111",
                "\x1b[39m  \x1b[38;2;171;223;167m8111-\n  111111111111"),
            screen.replace("\x1b[39m  \x1b[38;2;171;223;167m8111-111111111111",
                "\x1b[39m  \x1b[38;2;171;223;167marbitrary text"),
            format!("{screen}  draft continuation\n"),
        ] {
            assert!(!codex_wrapped_empty(&record, &changed, 2, 19, 80), "{changed}");
        }
    }

    #[test]
    fn codex_unshaded_composer_with_two_line_status_bar() {
        // Native capture of the unfocused Codex composer; all user content in
        // the status bar is replaced. Colors are optional, not input state.
        let screen = "Working\n\n\x1b[1m›\x1b[0m \x1b[2mAsk Codex to do anything\x1b[0m\n\n  \x1b[38;2;246;226;183mGPT-6-Astra xhigh\x1b[39m · /project · Session title    Pursuing goal (1h)\n  \x1b[1m?\x1b[0m for shortcuts";
        assert!(composer_empty("codex", screen, 2, 2));
        // Real drafts, including a blank first line followed by text resembling
        // a status bar, are still rejected. Never clear or append to them.
        assert!(!composer_empty(
            "codex",
            &screen.replace("\x1b[2mAsk Codex to do anything\x1b[0m", ""),
            2,
            2
        ));
        assert!(!composer_empty(
            "codex",
            &screen.replace("\x1b[2mAsk Codex to do anything\x1b[0m", "a draft"),
            2,
            2
        ));
        assert!(!composer_empty(
            "codex",
            &screen.replace("\n\n  \x1b[38", "\n  draft continuation\n\n  \x1b[38"),
            2,
            2
        ));
        assert!(!composer_empty(
            "codex",
            &screen.replace("?\x1b[0m for shortcuts", "Approve command?"),
            2,
            2
        ));
    }
    #[test]
    fn codex_bordered_composer_proves_its_own_input_boundary() {
        let frame = |width: usize, input: &str, status: &str| {
            let rule = "─".repeat(width);
            format!("\x1b[38;2;128;128;128m{rule}\n\x1b[1m\x1b[39m›\x1b[0m {input}\n\x1b[38;2;128;128;128m{rule}\n{status}")
        };
        let full = "\x1b[2mAsk Codex to do anything\x1b[0m";
        let clipped = "\x1b[2mAsk Codex\x1b[0m";
        let status = "  ~/project with\n  spaces\n  ← for agents       ⚠ 2 · f2";
        assert!(composer_empty("codex", &frame(40, full, status), 2, 1));
        assert!(composer_empty("codex", &frame(40, full, ""), 2, 1));
        assert!(composer_empty("codex", &frame(12, clipped, "  ⚠ 2"), 2, 1));
        assert!(!composer_empty("codex", &frame(40, clipped, status), 2, 1));
        assert!(!composer_empty("codex", &frame(40, full, status), 3, 1));
        for input in [
            "Ask Codex to do anything",
            "\x1b[2mResume paused goal?\x1b[0m",
            "\x1b[2;7mAsk Codex to do anything\x1b[0m",
            "\x1b[2mAsk Codex to do anything\x1b[0m\n  retained draft",
        ] {
            assert!(!composer_empty("codex", &frame(40, input, status), 2, 1), "{input:?}");
        }
        let rules = frame(40, full, status);
        for changed in [
            rules.replacen(&"─".repeat(40), &"─".repeat(39), 1),
            rules.replace("\n\x1b[1m", "\n[Image #1]\n\x1b[1m"),
            rules.replace("\x1b[1m\x1b[39m›", "\x1b[2m\x1b[39m›"),
        ] {
            for y in [1, 2] {
                assert!(!composer_empty("codex", &changed, 2, y), "{changed:?}");
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_codex_outbox_accepts_a_busy_single_terminal_only() {
        let mut record = json!({"agent":"codex","run_id":"run","conversation_id":"thread",
            "activity":"busy","phase":"tool"});
        assert!(supports_native_accept(&record));
        assert!(!SendMode::DesktopOutbox.idle_input_ready(&record));
        record["codex_native_tasks"] = json!({"run":"run","parent":"thread","unresolved":true});
        assert!(!supports_native_accept(&record));
        record["codex_native_tasks"] = json!({"run":"run","parent":"thread","threads":{"other":{}}});
        assert!(!supports_native_accept(&record));
        record["conversation_id"] = json!("");
        assert!(!supports_native_accept(&record));
    }

    #[test]
    fn codex_outbox_waits_for_an_interleaved_previous_input_only_before_typing() {
        let name = "codex/fixture/lead";
        for mode in [SendMode::DesktopOutbox, SendMode::CodexQueue, SendMode::CodexOrderedTurn] {
            for reason in [UNCONFIRMED, TYPING_REFUSAL] {
                let gate = Gate::PendingInput(reason.into());
                assert!(mode.waits_for_previous_input(name, &gate));
                assert!(!mode.waits_for_previous_input("claude/fixture/lead", &gate));
                assert!(!SendMode::Ordinary.waits_for_previous_input(name, &gate));
                assert!(!mode.waits_for_previous_input(name, &Gate::Other(reason.into())));
            }
        }
    }

    #[test]
    fn codex_framed_warning_can_replace_shortcuts_without_admitting_drafts() {
        let rule = "─".repeat(298);
        let prompt = "\x1b[1m›\x1b[0m \x1b[2mAsk Codex to do anything\x1b[0m";
        let cwd = if cfg!(windows) { r"D:\fixture\project" } else { "/fixture/project" };
        let status = format!("  GPT-6.3-Astra xhigh · {cwd} · Example · Main [default]");
        let warning = "⚠ \x1b[38;5;179m5 warnings\x1b[39m · \x1b[1mf2\x1b[0m to view";
        for hint in ["", "? for shortcuts", "← for agents · ? for shortcuts"] {
            let screen = format!("{rule}\n{prompt}\n{rule}\n{status}\n{hint:272}{warning}");
            assert!(composer_empty("codex", &screen, 2, 1));
            for invalid in [
                screen.replace(prompt, "› actual draft"),
                screen.replace("to view", "to approve"),
                screen.replace("5 warnings", "0 warnings"),
                screen.replace(warning, "Confirm input?"),
                screen.replace(warning, &format!("\x1b[7m{warning}")),
                format!("{screen}\n  continued draft"),
            ] {
                assert!(!composer_empty("codex", &invalid, 2, 1));
            }
        }
    }

    #[test]
    fn codex_0167_agents_shortcuts_footer_preserves_the_empty_composer_boundary() {
        let screen = "\n\x1b[1m›\x1b[0m \x1b[2mAsk Codex to do anything\x1b[0m\n\n  GPT-6.1-Sol default · /fixture\n  ← for agents · ? for shortcuts                  ⚠ 4 warnings · f2 to view";
        assert!(composer_empty("codex", screen, 2, 1));
        for footer in ["← for agents · ? for shortcuts", "← for agents · ? for shortcuts   ⚠ 1 warning · f2 to view", "? for shortcuts", "← for agents", "← for agents   ⚠ 2 · f2", "← for agents   ⚠ 2"] {
            assert!(composer_empty("codex", &screen.replace("← for agents · ? for shortcuts                  ⚠ 4 warnings · f2 to view", footer), 2, 1));
        }
        for footer in ["← for agents · ? for shortcuts draft", "← for agents · ? for shortcuts ⚠ 4 warnings · f2 to view draft", "← for agents · ? for shortcuts ⚠ 0 warnings · f2 to view", "← for agents · ? for shortcuts ⚠ 4 warnings · enter to approve", "← for agents · ? for shortcuts\n  more input", "← for agents · Approve command?"] {
            assert!(!composer_empty("codex", &screen.replace("← for agents · ? for shortcuts                  ⚠ 4 warnings · f2 to view", footer), 2, 1), "{footer}");
        }
        for draft in ["", "retained draft", "\n  draft continuation"] {
            assert!(!composer_empty("codex", &screen.replace("\x1b[2mAsk Codex to do anything\x1b[0m", draft), 2, 1));
        }
        assert!(!composer_empty("codex", screen, 3, 1));
    }

    #[test]
    fn codex_active_goal_shortcuts_keep_empty_input_and_protect_drafts() {
        let footer = "← for agents · ? for shortcuts          Pursuing goal (11h 51m) · ⚠ 2 warnings · f2 to view";
        let placeholder = "\x1b[2mAsk Codex to do anything\x1b[0m";
        let screen = format!("Working\n\n› {placeholder}\n\n  GPT-6.2-Astra high · /project · Title · Main [default]\n  {footer}");
        assert!(composer_empty("codex", &screen, 2, 2));
        for elapsed in ["0s", "3s", "2m 7s", "1h", "1d 3h"] {
            let line = format!("← for agents · ? for shortcuts   Pursuing goal ({elapsed})");
            assert!(composer_empty("codex", &screen.replace(footer, &line), 2, 2));
        }
        for draft in ["draft", "\n  more input"] {
            assert!(!composer_empty("codex", &screen.replace(placeholder, draft), 2, 2));
        }
        for change in ["11h 51m) draft", "11h approve", "1m 2h", "1h 2h", ""] {
            assert!(!composer_empty("codex", &screen.replace("11h 51m", change), 2, 2));
        }
        assert!(!composer_empty("codex", &screen.replace("f2 to view", "enter to approve"), 2, 2));
        assert!(!composer_empty("codex", &screen, 3, 2));
    }

    #[test]
    fn codex_usage_limited_goal_footer_keeps_the_native_composer_boundary() {
        // Codex 0.172.0, 94x52, with an unshaded prompt and the passive goal
        // indicator occupying the shortcuts slot. Folder and title are synthetic.
        let placeholder = "\x1b[2mAsk Codex to do anything\x1b[0m";
        let footer = "  \x1b[1m←\x1b[0m for agents               \x1b[38;5;5mGoal hit usage limits (/goal resume)\x1b[39m · ⚠ \x1b[38;2;196;167;103m5 warnings\x1b[39m · \x1b[1mf2\x1b[0m to view";
        let status = "  \x1b[38;2;246;226;183mGPT-6.2-Astra high\x1b[39m · /fixture/project-folder · Synthetic title in one row · Main [default]";
        let screen = format!("{}\x1b[1m›\x1b[0m {placeholder}\n\n{status}\n{footer}", "\n".repeat(48));
        let empty = |screen: &str| composer_empty_for_model("codex", screen, 2, 48, Some("gpt-6.2-astra"));
        assert!(empty(&screen), "the usage-limit summary leaves the native composer empty");
        for nonempty in [
            screen.replace(placeholder, "genuine draft"),
            screen.replace(placeholder, "\n  multiline draft"),
            screen.replace(placeholder, "\x1b[2mResume paused goal?\x1b[0m\n  1. Resume goal\n  2. Leave paused"),
            screen.replace("to view", "to approve"),
            screen.replace("usage limits", "permissions"),
            screen.replace("\x1b[38;5;5mGoal", "\x1b[7mGoal"),
            screen.replace("Ask Codex to do anything", "imitated dim input"),
            screen.replace("/fixture/project-folder", "not a directory"),
        ] {
            assert!(!empty(&nonempty));
        }
        assert!(!composer_empty_for_model("codex", &screen, 3, 48, Some("gpt-6.2-astra")));
        assert!(!composer_empty_for_model("codex", &screen, 2, 48, Some("gpt-6.2-sol")));
    }

    #[test]
    fn codex_scrolled_footer_preserves_the_live_composer_guards() {
        // Native Codex 0.169.0, private Responses stream held open while PageUp
        // and mouse-wheel scrolling change history above the live composer.
        let screen = include_str!("../../tests/fixtures/codex-composer-scrolled-0169.txt");
        assert!(composer_empty("codex", screen, 2, 31));
        let plain = "enter/esc\x1b[0;2m latest\x1b[0m · \x1b[1m?\x1b[0m shortcuts";
        let footer = screen.lines().last().unwrap();
        for suffix in [
            "",
            "   ⚠ 1 warning · f2 to view",
            "   ⚠ 2 warnings · f2 to view",
        ] {
            let changed = screen.replace(footer, &format!("  {plain}{suffix}"));
            assert!(composer_empty("codex", &changed, 2, 31), "{suffix}");
        }
        for footer in [
            "enter/esc latest · ? shortcuts draft",
            "enter/esc latest · ? shortcuts ⚠ 0 warnings · f2 to view",
            "enter/esc latest · ? shortcuts ⚠ 2 warnings · enter to approve",
            "enter/esc latest · ? shortcuts\n  draft",
            "enter/esc latest · Approve command?",
            "enter latest · ? shortcuts",
            "arbitrary footer",
        ] {
            let changed = screen.replace(screen.lines().last().unwrap(), footer);
            assert!(!composer_empty("codex", &changed, 2, 31), "{footer}");
        }
        for draft in [
            "",
            "retained draft",
            "\n  draft continuation",
            "\n  enter/esc latest · ? shortcuts",
        ] {
            let changed = screen.replace("\x1b[2mAsk Codex to do anything\x1b[0m", draft);
            assert!(!composer_empty("codex", &changed, 2, 31), "{draft}");
        }
        assert!(!composer_empty("codex", screen, 3, 31));
        assert!(!composer_empty("codex", screen, 2, 30));
        assert!(!composer_empty("claude", screen, 2, 31));
        assert!(!composer_empty("kimi", screen, 2, 31));
    }

    #[test]
    fn codex_warning_footer_does_not_turn_an_empty_queue_composer_into_a_draft() {
        // Codex 0.166's separate warning row can occupy the shortcuts row.
        let screen = "Working\n\n\x1b[1m›\x1b[0m \x1b[2mAsk Codex to do anything\x1b[0m\n\n  GPT-6.1-Sol default · /fixture\n    ⚠ \x1b[33m2 warnings\x1b[0m · \x1b[1mf2\x1b[0m to view";
        assert!(composer_empty("codex", screen, 2, 2));
        for row in ["⚠ 2 warnings · enter to approve", "⚠ 0 warnings · f2 to view", "⚠ 2 warnings · f2 to view draft", "unknown footer"] {
            assert!(!composer_empty("codex", &screen.replace("    ⚠ \x1b[33m2 warnings\x1b[0m · \x1b[1mf2\x1b[0m to view", row), 2, 2));
        }
        for draft in ["", "my draft", "\n  another draft line"] {
            assert!(!composer_empty("codex", &screen.replace("\x1b[2mAsk Codex to do anything\x1b[0m", draft), 2, 2));
        }
        assert!(!composer_empty("codex", screen, 3, 2));
    }

    #[test]
    fn codex_ultra_composer_keeps_cursor_draft_and_footer_guards() {
        let screen = "\x1b[1m\x1b[38;2;186;130;255m»\x1b[0m \x1b[2mAsk Codex to do anything\x1b[0m\n\n  GPT-6.1-Sol ultra · /fixture\n  ? for shortcuts";
        assert!(composer_empty("codex", screen, 2, 0));
        assert!(!composer_empty("codex", screen, 3, 0));
        for replacement in ["draft", "\n  multiline draft", ""] {
            assert!(!composer_empty("codex", &screen.replace("\x1b[2mAsk Codex to do anything\x1b[0m", replacement), 2, 0));
        }
        assert!(!composer_empty("codex", &screen.replace("? for shortcuts", "Approve command?"), 2, 0));
        assert!(!composer_empty("claude", screen, 2, 0));
        let record = json!({"model":"gpt-6.1-sol"});
        assert_eq!(codex_draft(&record, "» retained draft\n\n  GPT-6.1-Sol ultra · /fixture\n  ? for shortcuts", 0, CodexRead::AfterStop).as_deref(), Some("retained draft"));
    }
    #[test]
    fn codex_unshaded_single_line_model_footer() {
        let screen = "Provider error\n\n\x1b[1m›\x1b[0m \x1b[2mAsk Codex to do anything\x1b[0m\n\n  \x1b[38;2;246;226;183mgpt-5.6-sol default\x1b[2m\x1b[39m · \x1b[0m\x1b[38;2;171;223;167m/private/project\n";
        assert!(composer_empty("codex", screen, 2, 2));
        assert!(composer_empty("codex", &screen.replace("/private/project", "~/project         ⚠ 3 warnings · f2 to view"), 2, 2));
        for replacement in ["", "my draft", "\n  second line"] {
            assert!(!composer_empty("codex", &screen.replace("\x1b[2mAsk Codex to do anything\x1b[0m", replacement), 2, 2));
        }
        assert!(!composer_empty("codex", &screen.replace("gpt-5.6-sol default", "Approve command?"), 2, 2));
        assert!(!composer_empty("codex", &(screen.to_owned() + "  more input"), 2, 2));
    }
    #[test]
    fn codex_local_model_footer_uses_exact_session_model() {
        // Released Codex 0.162.1 with an Ollama model, dim empty placeholder,
        // unshaded composer and its ordinary model/path footer.
        let screen = "Ready\n\n\x1b[1m›\x1b[0m \x1b[2mAsk Codex to do anything\x1b[0m\n\n  \x1b[38;2;246;226;183mqwen3-coder:30b default\x1b[39m · \x1b[38;2;171;223;167m/project\x1b[39m\n  \x1b[1m?\x1b[0m for shortcuts";
        let model = Some("qwen3-coder:30b");
        assert!(composer_empty_for_model("codex", screen, 2, 2, model));
        let single = screen.replace("\n  \x1b[1m?\x1b[0m for shortcuts", "\n");
        assert!(composer_empty_for_model("codex", &single, 2, 2, model));
        assert!(!composer_empty_for_model("codex", screen, 2, 2, None));
        assert!(!composer_empty_for_model("codex", screen, 2, 2, Some("another-model")));
        for replacement in ["", "my draft", "\n  qwen3-coder:30b default · /project"] {
            assert!(!composer_empty_for_model("codex", &screen.replace("\x1b[2mAsk Codex to do anything\x1b[0m", replacement), 2, 2, model));
        }
        for footer in ["Approve command?", "qwen3-coder:30b approve", "qwen3-coder:30b default trailing draft"] {
            assert!(!composer_empty_for_model("codex", &screen.replace("qwen3-coder:30b default", footer), 2, 2, model));
        }
        assert!(!composer_empty_for_model("codex", &single.replace("/project", "arbitrary text"), 2, 2, model));
        assert!(!composer_empty_for_model("codex", &(screen.to_owned() + "\n  more input"), 2, 2, model));
        assert!(!composer_empty_for_model("codex", screen, 3, 2, model));
    }
    #[test]
    fn windows_composers_under_conpty() {
        // Spike S3 (bundled ConPTY): Codex 0.162.0 prints `~\…` in its footer;
        // Claude 2.1.296 draws its normal-screen layout. Inbox ConPTY leaves
        // Claude's hidden cursor at the end of the last row, which fails closed.
        let codex = include_str!("../../tests/fixtures/codex-composer-empty-windows.txt");
        assert!(composer_empty("codex", codex, 2, 36));
        let single = codex.replace("\n  \x1b[1m?\x1b[0m for shortcuts", "\n");
        assert_ne!(single, codex);
        let windows_home = crate::platform::home().is_some_and(|home| shown_path::drive(&home));
        assert_eq!(composer_empty("codex", &single, 2, 36), windows_home);
        assert!(!composer_empty(
            "codex",
            &single.replace(r"~\zerus-dev", r"\\server\zerus-dev"),
            2,
            36
        ));
        let claude = include_str!("../../tests/fixtures/claude-composer-empty-windows.txt");
        assert!(composer_empty("claude", claude, 2, 6));
        assert!(!composer_empty("claude", claude, 118, 8));
    }
    #[test]
    fn codex_footer_model_tracks_native_identity_or_launch_model() {
        assert_eq!(codex_footer_model(&json!({"model":"confirmed", "base":["codex","-m","launch"]})), Some("confirmed"));
        assert_eq!(codex_footer_model(&json!({"base":["codex","--oss","--local-provider","ollama","-m","qwen3-coder:30b"]})), Some("qwen3-coder:30b"));
        assert_eq!(codex_footer_model(&json!({"base":["codex","--model=first","--model","last"]})), Some("last"));
        assert_eq!(codex_footer_model(&json!({"base":["codex","--","--model=prompt"]})), None);
        assert_eq!(codex_footer_model(&json!({"base":["codex","--model"]})), None);
    }
    #[test]
    fn malicious_terminal_input_and_attachment_paths_are_rejected() {
        let mut r = Request {
            request_id: uuid::Uuid::new_v4().to_string(),
            text: "hello".into(),
            expected_run_id: "run".into(),
            expected_conversation_id: String::new(),
            expected_compaction_id: String::new(),
            only_when_idle: false,
            attachments: vec![],
            queue_when_unconfirmed: false,
        };
        assert!(validate(&r).is_ok());
        for text in [
            "hi\x1b[201~", "hello\rbye", " /exit", "/help args", "/help arg/with/slashes",
            "/clear\n/tmp/file", "/", "/ /tmp/file", "!rm test",
        ] {
            r.text = text.into();
            assert!(validate(&r).is_err(), "{text:?}");
        }
        assert_eq!(
            safe_filename("../../bad image.png", 0),
            "01-.._.._bad_image.png"
        );
    }

    #[test]
    fn absolute_paths_are_messages_including_command_named_directories() {
        for text in [
            "/tmp/capture.png What is shown?", " /help/capture.png\nDescribe this.",
            "/tmp/a b.png", "//server/share/file", "C:\\fixture\\capture.png", "The path is /tmp/file",
        ] {
            assert!(validate_launch_prompt(text).is_ok(), "{text:?}");
        }
    }

    // Task 121: a recorded Kimi 2.5.x box (its `│…│` composer) and the older
    // `>` prompt row both read as the draft a delivery left; a dialog does not.
    const KIMI_BOX: &str = include_str!("../../tests/fixtures/kimi-2.5-boxed-paste.txt");
    const KIMI_PLAIN: &str = include_str!("../../tests/fixtures/kimi-2.1-plain-draft.txt");

    #[test]
    fn kimi_composer_drafts_are_read_from_recorded_screens() {
        let rows: Vec<&str> = KIMI_BOX.lines().collect();
        let cursor = rows.iter().position(|row| row.contains("[Zerus team")).unwrap();
        let draft = kimi_draft(KIMI_BOX, cursor).unwrap();
        assert!(draft.starts_with("[Zerus team · from: Zerus · starved] The lead's task got stuck in the"), "{draft}");
        assert!(draft.contains("prompt, and this message waits there until Enter reaches it."), "{draft}");
        // An empty box has nothing to submit.
        let empty = " ╭──────────────────────────────╮\n │ >                            │\n ╰──────────────────────────────╯\n";
        assert!(kimi_draft(empty, 1).is_none(), "{empty}");
        // The plain composer: the prompt row and its continuation line.
        let plain: Vec<&str> = KIMI_PLAIN.lines().collect();
        let plain_cursor = plain.iter().position(|row| row.contains("a typed draft")).unwrap();
        assert_eq!(
            kimi_draft(KIMI_PLAIN, plain_cursor).unwrap(),
            "a typed draft that no event submitted\nwith a continuation line"
        );
        // A folder-trust dialog is no composer.
        assert!(kimi_draft(include_str!("../../tests/fixtures/kimi-folder-trust.txt"), 5).is_none());
    }

    /// zerus-vg4mm: Kimi's startup progress screen draws its own bordered `> `
    /// box that matches the composer. A launch prompt decided from it is sent
    /// into the frame the TUI is already replacing.
    #[test]
    fn kimi_startup_progress_box_is_not_the_prompt() {
        let splash = "\n ⠋ Preparing Kimi Code…\n\n ╭────────────╮\n │ >          │\n ╰────────────╯\n";
        assert!(!composer_empty("kimi", splash, 5, 4));
        // The real capture styles the spinner and the cursor cell.
        let styled = "\n  \x1b[38;2;79;168;255m⠋\x1b[39m Preparing Kimi Code…\n\n ╭────────────╮\n \x1b[38;2;90;90;90m│\x1b[39m > \x1b[7m \x1b[0m          \x1b[38;2;90;90;90m│\x1b[39m\n ╰────────────╯\n";
        assert!(!composer_empty("kimi", styled, 5, 4));
        // The same box is the prompt once the progress screen is gone.
        let settled = "\n\n\n ╭────────────╮\n │ >          │\n ╰────────────╯\n";
        assert!(composer_empty("kimi", settled, 5, 4));
        // A transcript that merely quotes the words is not the progress screen.
        let quoted = " Preparing Kimi Code… was quoted\n\n ╭────────────╮\n │ >          │\n ╰────────────╯\n";
        assert!(composer_empty("kimi", quoted, 5, 3));
        // A transcript row that quotes the spinner banner inside a live session
        // is not the startup frame: content is above it and the status footer
        // is below the composer (zerus-hh0ky).
        let transcript = "\n ╭────────────────────────────╮\n │  Welcome to Kimi Code!     │\n ╰────────────────────────────╯\n   ⠋ Preparing Kimi Code…\n\n ╭────────────╮\n │ >          │\n ╰────────────╯\n Never Ask  fixture  ~/project with spaces\n                          context: 0% (0/32k)\n";
        assert!(composer_empty("kimi", transcript, 5, 7));
        // A session frame that still shows the preparation banner above the
        // composer keeps its status footer, so it is not the startup frame.
        let late_banner = "  ⠋ Preparing Kimi Code…\n\n ╭────────────╮\n │ >          │\n ╰────────────╯\n Never Ask  fixture  ~/project with spaces\n                          context: 0% (0/32k)\n";
        assert!(composer_empty("kimi", late_banner, 5, 3));
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    #[ignore = "run by the private typed-gate deferred-send control"]
    fn no_color_gate_fixture() {
        assert_eq!(std::env::var("ZERUS_TEST_NO_COLOR_GATE").unwrap(), "1");
        assert!(std::env::var_os("NO_COLOR").is_some());
        struct Frame;
        impl backend::TerminalBackend for Frame {
            fn input_state(&self, _: &backend::InputClaim) -> Result<backend::InputState> {
                Ok(backend::InputState { cursor_x: "2".into(), cursor_y: "1".into() })
            }
            fn capture(&self, _: &str, _: backend::Capture) -> Result<Vec<u8>> {
                let border = "─".repeat(40);
                Ok(format!("{border}\n❯\u{a0}Press up to edit queued messages\n{border}").into_bytes())
            }
        }
        let pid = std::process::id();
        let record = json!({"name":"claude/private-send","agent":"claude",
            "run_id":"run-1","conversation_id":"conversation-1","pane":"%1",
            "pid":pid,"process_start":storage::process_start(pid),
            "activity":"busy","phase":"tool"});
        let gate = terminal_gate_on(&record, true, true, &Frame).unwrap_err();
        assert!(matches!(&gate, Gate::Waiting { dialog: None, .. }), "{gate:?}");
        let reason = gate.reason();
        assert_eq!(reason, zerus_client_core::send::NO_COLOR);
        println!("TYPED_GATE_REASON {reason}");
    }

    mod decision_frame {
        use super::*;
        use std::collections::VecDeque;
        use std::sync::Mutex;
        use std::sync::atomic::{AtomicUsize, Ordering};
        struct Frames {
            cursors: Mutex<VecDeque<(&'static str, &'static str)>>,
            screens: Mutex<VecDeque<String>>,
            reads: AtomicUsize,
            captures: AtomicUsize,
        }
        impl Frames {
            fn new(cursors: Vec<(&'static str, &'static str)>, screens: Vec<&str>) -> Self {
                Self {
                    cursors: Mutex::new(VecDeque::from(cursors)),
                    screens: Mutex::new(screens.into_iter().map(str::to_owned).collect()),
                    reads: AtomicUsize::new(0),
                    captures: AtomicUsize::new(0),
                }
            }
            fn counts(&self) -> (usize, usize) {
                (self.reads.load(Ordering::Relaxed), self.captures.load(Ordering::Relaxed))
            }
        }
        impl backend::TerminalBackend for Frames {
            fn input_state(&self, _claim: &backend::InputClaim) -> Result<backend::InputState> {
                self.reads.fetch_add(1, Ordering::Relaxed);
                let (x, y) = self.cursors.lock().unwrap().pop_front().expect("extra cursor read");
                Ok(backend::InputState { cursor_x: x.into(), cursor_y: y.into() })
            }
            fn capture(&self, _pane: &str, _mode: backend::Capture) -> Result<Vec<u8>> {
                self.captures.fetch_add(1, Ordering::Relaxed);
                Ok(self.screens.lock().unwrap().pop_front().expect("extra capture").into_bytes())
            }
        }

        /// zerus-vg4mm: a Kimi decision read must not pair the cursor of one frame
        /// with the screen of another. A real draft and a screen that never settles
        /// are still refused.
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        #[test]
        fn kimi_decision_frame_is_read_until_the_cursor_settles() {
            let empty = " ╭────────────╮\n │ >          │\n ╰────────────╯";
            let draft = " ╭────────────╮\n │ > hello    │\n ╰────────────╯";
            let record = json!({"name": "kimi/p/initial", "agent": "kimi", "run_id": "run-1", "pane": "%1"});
            // The progress screen's cursor row (4) then the session's (1): the
            // first pair is torn, the next agrees, so the launch proceeds.  The
            // check reads the cursor once before the empty branch (reused as the
            // first attempt's before) and once after each capture: 3 reads, 2
            // captures for one retry (zerus-0vjx5).
            let frames = Frames::new(
                vec![("5", "4"), ("5", "1"), ("5", "1")],
                vec![empty, empty],
            );
            terminal_check_on(&record, true, false, &frames).unwrap();
            assert_eq!(frames.counts(), (3, 2), "the first cursor read is reused");
            // A stable draft still refuses with the draft reason: one cursor read
            // before and one after the capture.
            let frames = Frames::new(vec![("5", "1"), ("5", "1")], vec![draft]);
            assert_eq!(terminal_check_on(&record, true, false, &frames).unwrap_err().to_string(), DRAFT);
            assert_eq!(frames.counts(), (2, 1));
            // A screen that never settles is refused after the bounded reads:
            // one cursor read before and one after each of the five captures.
            let frames = Frames::new(
                vec![("5", "1"), ("5", "4"), ("5", "1"), ("5", "4"), ("5", "1"), ("5", "4")],
                vec![empty; 5],
            );
            let refusal = terminal_check_on(&record, true, false, &frames).unwrap_err().to_string();
            assert!(refusal.contains("redrew"), "{refusal}");
            assert_eq!(frames.counts(), (6, 5));
        }

        #[test]
        fn idle_frames_retry_redraws_but_keep_new_drafts_and_require_stable_preflights() {
            let rule = "─".repeat(40);
            let claude = format!("done\n\n{rule}\n❯\u{a0}\n{rule}\n  ⏵⏵ bypass permissions on · 3 shells\n");
            let codex = "done\n\n\n\x1b[1m›\x1b[0m \x1b[2mAsk Codex to do anything\x1b[0m\n\n  GPT-6.1-Sol default · /fixture\n  ? for shortcuts";
            for (agent, empty, draft) in [
                ("claude", claude.as_str(), claude.replace("❯\u{a0}", "❯\u{a0}hello")),
                ("codex", codex, codex.replace("\x1b[2mAsk Codex to do anything", "hello")),
            ] {
                let record = json!({"name":format!("{agent}/p/idle"), "agent":agent, "run_id":"run-1",
                    "pane":"%1", "activity":"idle", "phase":"idle"});
                for sending in [true, false] {
                    let moved = Frames::new(vec![("2","5"), ("2","3"), ("2","3")], vec![&draft, empty]);
                    terminal_gate_on(&record, true, sending, &moved).unwrap();
                    assert_eq!(moved.counts(), (3, 2));
                    let typed = Frames::new(vec![("2","3"), ("7","3"), ("7","3")], vec![empty, &draft]);
                    assert_eq!(terminal_gate_on(&record, true, sending, &typed).unwrap_err().reason(), DRAFT);
                    let restless = Frames::new(
                        vec![("2","5"), ("2","3"), ("2","5"), ("2","3"), ("2","5"), ("2","3")],
                        vec![empty; 5],
                    );
                    let refusal = terminal_gate_on(&record, true, sending, &restless).unwrap_err();
                    assert!(matches!(refusal, Gate::Waiting { dialog: None, .. }));
                    assert_eq!(refusal.reason(), REDRAWING);
                    assert_eq!(restless.counts(), (6, 5));
                }
            }
        }
    }

    /// An idle Claude redraws its footer (background shells, timers) and its
    /// caret can move between the cursor read and the capture. One moved read
    /// is retried instead of being reported as a draft; a real draft keeps the
    /// draft reason, and a screen that never settles says it kept redrawing.
    #[test]
    fn claude_send_rereads_a_frame_whose_cursor_moved() {
        use std::collections::VecDeque;
        use std::sync::Mutex;
        struct Frames {
            cursors: Mutex<VecDeque<(&'static str, &'static str)>>,
            screens: Mutex<VecDeque<String>>,
        }
        impl backend::TerminalBackend for Frames {
            fn input_state(&self, _claim: &backend::InputClaim) -> Result<backend::InputState> {
                let (x, y) = self.cursors.lock().unwrap().pop_front().expect("extra cursor read");
                Ok(backend::InputState { cursor_x: x.into(), cursor_y: y.into() })
            }
            fn capture(&self, _pane: &str, _mode: backend::Capture) -> Result<Vec<u8>> {
                Ok(self.screens.lock().unwrap().pop_front().expect("extra capture").into_bytes())
            }
        }
        let frames = |cursors: Vec<(&'static str, &'static str)>, screens: Vec<String>| Frames {
            cursors: Mutex::new(VecDeque::from(cursors)),
            screens: Mutex::new(VecDeque::from(screens)),
        };
        let rule = "─".repeat(40);
        let empty = format!("done\n\n{rule}\n❯\u{a0}\n{rule}\n  ⏵⏵ bypass permissions on · 3 shells\n");
        let draft = format!("done\n\n{rule}\n❯\u{a0}hello\n{rule}\n  ⏵⏵ bypass permissions on · 3 shells\n");
        let record = json!({"name": "claude/p/idle", "agent": "claude", "run_id": "run-1",
            "pane": "%1", "activity": "idle", "phase": "idle"});
        // The first cursor belongs to the footer redraw (row 5), the next two
        // agree on the prompt row (3): the send proceeds.
        let moved = frames(vec![("2", "5"), ("2", "3"), ("2", "3")], vec![empty.clone(), empty.clone()]);
        terminal_gate_on(&record, true, true, &moved).unwrap();
        // A real draft read from one settled frame is still a draft.
        let typed = frames(vec![("7", "3"), ("7", "3")], vec![draft]);
        assert_eq!(terminal_gate_on(&record, true, true, &typed).unwrap_err().reason(), DRAFT);
        // A caret that moves on every read is not reported as a draft.
        let restless = frames(
            vec![("2", "3"), ("2", "5"), ("2", "3"), ("2", "5"), ("2", "3"), ("2", "5")],
            vec![empty; 5],
        );
        assert_eq!(terminal_gate_on(&record, true, true, &restless).unwrap_err().reason(), REDRAWING);
    }
}

#[cfg(test)]
mod clear_input_tests {
    use super::*;

    /// zerus-wkj9l.4 (M1): the person's Clear input settles exactly the
    /// unconfirmed input typed before it, never a newer one.
    #[test]
    fn a_clear_settles_only_the_input_pending_before_it() {
        let pending = |cleared: Option<f64>| {
            let mut record = json!({"input_pending_at": 10.0, "input_seen_at": 0.0});
            if let Some(at) = cleared {
                record["input_cleared_at"] = json!(at);
            }
            input_unconfirmed(&record)
        };
        assert!(pending(None));
        assert!(!pending(Some(11.0)), "a clear after the input settles it");
        assert!(pending(Some(10.0)), "a clear at the same time does not");
        assert!(pending(Some(9.0)), "an earlier clear never settles a newer input");
    }

    /// zerus-wkj9l.1: only a send whose receipt is still `in_progress` without a
    /// delivery outcome, recent and for this run, holds Clear input back.
    #[test]
    fn only_a_send_still_in_its_proof_window_holds_clear_input_back() {
        let request = "6f9a1b2c-3d4e-4f5a-8b6c-7d8e9f0a1b2c";
        let record = json!({"run_id": "run", "input_pending_at": 100.0, "input_seen_at": 0.0,
            "input_pending_request": request});
        let receipt = |status: &str, delivery: Option<&str>| {
            let mut receipt = json!({"request_id": request, "run_id": "run", "status": status, "submitted_at": 100.0});
            if let Some(delivery) = delivery {
                receipt["delivery"] = json!(delivery);
            }
            receipt
        };
        let at = 105.0;
        let mut asked = Vec::new();
        assert!(in_flight(&record, at, |id| { asked.push(id.to_owned()); Some(receipt("in_progress", None)) }));
        assert_eq!(asked, [request]);
        // Ended uncertain or submitted: the input stays clearable.
        assert!(!in_flight(&record, at, |_| Some(receipt("in_progress", Some("uncertain")))));
        assert!(!in_flight(&record, at, |_| Some(receipt("submitted", None))));
        // Another run's receipt under this ID is not this send.
        assert!(!in_flight(&record, at, |_| Some(json!({"run_id": "other", "status": "in_progress", "submitted_at": 100.0}))));
        // An unreadable receipt within the window holds back, as does a send
        // recorded before the request field; after the limit nothing does.
        assert!(in_flight(&record, at, |_| None));
        let mut older = record.clone();
        older.as_object_mut().unwrap().remove("input_pending_request");
        assert!(in_flight(&older, at, |_| panic!("no receipt is named")));
        let late = 100.0 + PROOF_LIMIT.as_secs_f64() + 1.0;
        assert!(!in_flight(&record, late, |_| Some(receipt("in_progress", None))));
        // A confirmed or cleared input is no longer in flight.
        let mut seen = record.clone();
        seen["input_seen_at"] = json!(101.0);
        assert!(!in_flight(&seen, at, |_| Some(receipt("in_progress", None))));
        let mut cleared = record.clone();
        cleared["input_cleared_at"] = json!(101.0);
        assert!(!in_flight(&cleared, at, |_| Some(receipt("in_progress", None))));
        // A malformed request field never names a path.
        let mut odd = record.clone();
        odd["input_pending_request"] = json!("../../etc/passwd");
        assert!(in_flight(&odd, at, |_| panic!("no path is read for a malformed ID")));
    }

    /// zerus-wkj9l.5 item 2: the ready-send keeper's `mark_input` writes a newer
    /// `input_pending_at` without `input_pending_request`, so an earlier send's
    /// request stays beside it. That earlier receipt, even submitted or ended
    /// uncertain, never settles the newer input's window; only the receipt
    /// whose `submitted_at` is this `input_pending_at` decides.
    #[test]
    fn an_earlier_sends_receipt_never_decides_a_newer_pending_input() {
        let request = "6f9a1b2c-3d4e-4f5a-8b6c-7d8e9f0a1b2c";
        let record = json!({"run_id": "run", "input_pending_at": 200.0, "input_seen_at": 0.0,
            "input_pending_request": request});
        let earlier = |status: &str, delivery: Option<&str>| {
            let mut receipt = json!({"request_id": request, "run_id": "run", "status": status, "submitted_at": 100.0});
            if let Some(delivery) = delivery {
                receipt["delivery"] = json!(delivery);
            }
            receipt
        };
        let at = 205.0;
        assert!(in_flight(&record, at, |_| Some(earlier("submitted", None))));
        assert!(in_flight(&record, at, |_| Some(earlier(
            "in_progress",
            Some("uncertain")
        ))));
        assert!(in_flight(&record, at, |_| Some(
            json!({"run_id": "other", "status": "submitted", "submitted_at": 100.0})
        )));
        // The conservative rule still ends with the window.
        let late = 200.0 + PROOF_LIMIT.as_secs_f64() + 1.0;
        assert!(!in_flight(&record, late, |_| Some(earlier(
            "submitted",
            None
        ))));
        // This input's own receipt still decides.
        let own = json!({"request_id": request, "run_id": "run", "status": "submitted", "submitted_at": 200.0});
        assert!(!in_flight(&record, at, |_| Some(own.clone())));
    }

    /// zerus-wkj9l.5 item 3: the window is on the wall clock. After a backward
    /// step a crashed sender's `in_progress` receipt stays in flight until the
    /// clock passes `input_pending_at` + PROOF_LIMIT again: Clear input is
    /// refused a little longer, never allowed during a send.
    #[test]
    fn a_backward_clock_step_keeps_an_unfinished_send_in_flight_until_the_window_passes_again() {
        let request = "6f9a1b2c-3d4e-4f5a-8b6c-7d8e9f0a1b2c";
        let record = json!({"run_id": "run", "input_pending_at": 1000.0, "input_seen_at": 0.0,
            "input_pending_request": request});
        let crashed = json!({"request_id": request, "run_id": "run", "status": "in_progress", "submitted_at": 1000.0});
        for stepped_back_to in [999.0, 900.0, 1000.0 - 3600.0] {
            assert!(
                in_flight(&record, stepped_back_to, |_| Some(crashed.clone())),
                "{stepped_back_to}"
            );
        }
        assert!(in_flight(
            &record,
            1000.0 + PROOF_LIMIT.as_secs_f64(),
            |_| Some(crashed.clone())
        ));
        assert!(!in_flight(
            &record,
            1000.0 + PROOF_LIMIT.as_secs_f64() + 1.0,
            |_| Some(crashed.clone())
        ));
    }
}

#[cfg(test)]
mod wrapped_title_tests;

mod wrapped_title;
