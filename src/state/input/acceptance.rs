//! Repair a missed acceptance hook from the exact native main-user input.
//! No receipt is replayed, and completion/absence alone never proves delivery.
use super::*;
use sha2::{Digest, Sha256};
use std::io::{Read, Seek, SeekFrom};

mod advisor_codex;
use advisor_codex::codex_active_boundary;
pub(in crate::state) use advisor_codex::advisor_codex_composer;
mod bootstrap;
pub(super) mod codex_terminal;
pub(in crate::state) use codex_terminal::{BusyAppend, DEFERRED_WINDOW};
mod kimi_order;
mod uncertainty;
pub(in crate::state) use kimi_order::{
    bind as bind_native_context, first_context as first_native_context,
    record_hook as record_native_context,
};
pub(in crate::state) use uncertainty::remember_unknown;

const BYTES: u64 = 16 << 20;
const HEADER: u64 = 64 << 10;
const ROWS: usize = 16_384;

struct Source {
    rows: Vec<Value>,
    header: Option<Value>,
    path: PathBuf,
    held: fs::File,
    stamp: (u64, u64, u64, std::time::SystemTime),
}

impl Source {
    fn current(&self) -> bool {
        stamp(&self.held) == Some(self.stamp)
            && crate::platform::no_follow(fs::OpenOptions::new().read(true))
                .open(&self.path)
                .ok()
                .and_then(|file| stamp(&file))
                == Some(self.stamp)
    }
}

fn stamp(file: &fs::File) -> Option<(u64, u64, u64, std::time::SystemTime)> {
    let (id, meta) = crate::platform::FileIdentity::with_metadata(file).ok()?;
    (meta.is_file() && id.inode != 0).then_some((
        id.device,
        id.inode,
        meta.len(),
        meta.modified().ok()?,
    ))
}

// A held regular file, bounded header and window. First sends need the start
// of the transcript, even after the first turn has aged out of its tail.
fn source(path: &Path, conversation: Option<&str>, from_start: bool) -> Option<Source> {
    // Codex tool-result rows can exceed 1MiB. They still share the SAME
    // 16MiB aggregate tail and row count; parse them rather than treating
    // unrelated tool output as lost exact-user evidence. Kimi is unchanged.
    let row_bytes = if conversation.is_some() {
        BYTES as usize
    } else {
        1 << 20
    };
    source_bounded(path, conversation, from_start, row_bytes)
}

/// [`source`] with an explicit bound on one row.
fn source_bounded(path: &Path, conversation: Option<&str>, from_start: bool, row_bytes: usize) -> Option<Source> {
    if !path.is_absolute() {
        return None;
    }
    let open = || {
        crate::platform::no_follow(fs::OpenOptions::new().read(true))
            .open(path)
            .ok()
    };
    let mut file = open()?;
    let before = stamp(&file)?;
    let mut native_header = None;
    if let Some(id) = conversation {
        native_header = Some(codex_header(&mut file, id)?);
    }
    let start = if from_start {
        0
    } else {
        before.2.saturating_sub(BYTES)
    };
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = Vec::new();
    let limit = if from_start { BYTES } else { BYTES + 1 };
    (&mut file).take(limit).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > BYTES || stamp(&file)? != before || stamp(&open()?)? != before {
        return None;
    }
    if from_start && before.2 > BYTES {
        bytes.truncate(bytes.iter().rposition(|&byte| byte == b'\n')? + 1);
    }
    let mut rows = Vec::new();
    for (index, line) in bytes.split_inclusive(|byte| *byte == b'\n').enumerate() {
        if start > 0 && index == 0 {
            continue;
        }
        if !line.ends_with(b"\n") || line.len() > row_bytes || rows.len() == ROWS {
            return None;
        }
        let row: Value = serde_json::from_slice(line).ok()?;
        if matches!(row["type"].as_str(), Some("gap" | "wire.gap")) {
            return None;
        }
        rows.push(row);
    }
    Some(Source {
        rows,
        header: native_header,
        path: path.into(),
        held: file,
        stamp: before,
    })
}

fn codex_header(file: &mut fs::File, conversation: &str) -> Option<Value> {
    let mut header = Vec::new();
    file.take(HEADER).read_to_end(&mut header).ok()?;
    let end = header.iter().position(|byte| *byte == b'\n')?;
    let row: Value = serde_json::from_slice(&header[..end]).ok()?;
    (row["type"] == "session_meta" && row["payload"]["id"] == conversation).then_some(row)
}

fn kimi(record: &Value) -> Option<Source> {
    // Presentation discovery canonicalizes paths and truncates its roster.
    // Acceptance needs the complete bounded roster and the original final
    // component, so a link or an unseen second match remains unknown.
    let conversation = string(record, "conversation_id");
    if !questions::token(conversation) {
        return None;
    }
    let root = crate::platform::canonical(questions::kimi_home(record).join("sessions")).ok()?;
    let mut selected = None;
    for (index, entry) in fs::read_dir(&root).ok()?.enumerate() {
        if index == 2000 {
            return None;
        }
        let entry = entry.ok()?;
        let path = entry
            .path()
            .join(conversation)
            .join("agents/main/wire.jsonl");
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return None,
        };
        if !metadata.is_file()
            || !crate::platform::canonical(&path).ok()?.starts_with(&root)
            || selected.replace(path).is_some()
        {
            return None;
        }
    }
    let path = selected?;
    let state = path.parent()?.parent()?.parent()?.join("state.json");
    let bytes = labels::read_file(&state, 64 << 10).ok()??;
    let state: Value = serde_json::from_slice(&bytes).ok()?;
    if state["id"] != record["conversation_id"] || state["version"] != 2 {
        return None;
    }
    source(&path, None, false)
}

// The native wire also contains prompts entered directly in the terminal.
pub(super) fn kimi_outbox_floor(record: &Value) -> Option<u64> {
    let wire = kimi(record)?;
    let latest = wire.rows.iter().rev().find(|row|
        row["type"] == "turn.prompt" && row["agentId"] == "main"
            && row["origin"]["kind"] == "user")?;
    let at = latest["time"].as_f64()? / 1000.0;
    if !(at > 0.0 && at <= now()) || !wire.current() {
        return None;
    }
    native_turn("kimi", latest)?.as_u64()
}

fn text<'a>(parts: &'a Value, kind: &str) -> Option<&'a str> {
    let parts = parts.as_array()?;
    let [part] = parts.as_slice() else {
        return None;
    };
    (part["type"] == kind)
        .then(|| part["text"].as_str())
        .flatten()
}

/// Kimi inserts UserPromptSubmit results as separate, prefixed native parts.
/// The last text part is the submitted prompt. Ordinary extra text, images
/// or malformed hook frames still make the input ambiguous.
fn kimi_prompt_text(parts: &Value) -> Option<&str> {
    let parts = parts.as_array()?.as_slice();
    let (prompt, context) = parts.split_last()?;
    let framed = |part: &Value| {
        part["type"] == "text" && part["text"].as_str().is_some_and(|text| {
            text.strip_prefix("<hook_result hook_event=\"UserPromptSubmit\">\n")
                .is_some_and(|body| body.ends_with("\n</hook_result>"))
        })
    };
    (parts.len() <= 64 && prompt["type"] == "text" && context.iter().all(framed))
        .then(|| prompt["text"].as_str()).flatten()
}

pub(in crate::state) fn hook_text<'a>(agent: &str, event: &'a Value) -> Option<&'a str> {
    event["prompt"].as_str().or_else(|| {
        (agent == "kimi")
            .then(|| {
                if event["hook_event_name"] == "TurnStarted" {
                    kimi_prompt_text(&event["prompt"])
                } else {
                    text(&event["prompt"], "text")
                }
            })
            .flatten()
    })
}

fn timestamp(row: &Value) -> Option<f64> {
    let at = chrono::DateTime::parse_from_rfc3339(row["timestamp"].as_str()?)
        .ok()?
        .timestamp_micros() as f64
        / 1_000_000.0;
    (at.is_finite() && at > 0.0 && at <= now()).then_some(at)
}

fn consumed(
    rows: &[Value],
    agent: &str,
    pending: f64,
    submitted: &str,
    after: Option<u64>,
) -> Option<(f64, Option<u64>)> {
    scan(rows, agent, pending, after, |input, _| input == submitted)
        .map(|(at, native)| (at, native.and_then(|id| id.as_u64())))
}

/// The first main user input of `rows` after `pending` that `pick` takes,
/// given its text and its native identity (Codex's turn, Kimi's turn): its
/// time and that identity.
fn scan(
    rows: &[Value],
    agent: &str,
    pending: f64,
    after: Option<u64>,
    mut pick: impl FnMut(&str, Option<&Value>) -> bool,
) -> Option<(f64, Option<Value>)> {
    let mut turn = None;
    for row in rows {
        let (at, input, native_id) = if agent == "codex" {
            let payload = &row["payload"];
            if row["type"] == "event_msg" {
                match string(payload, "type") {
                    "task_started" | "turn_started" => {
                        // UserPromptSubmit can finish before its user row is
                        // written. A later row of that old turn cannot credit
                        // a newer send. No in-turn steer inference.
                        turn = timestamp(row).zip(native_turn(agent, payload));
                    }
                    "task_complete" | "turn_complete" | "turn_aborted" => turn = None,
                    _ => {}
                }
                continue;
            }
            if row["type"] != "response_item"
                || payload["type"] != "message"
                || payload["role"] != "user"
            {
                continue;
            }
            let Some(at) = timestamp(row) else {
                continue;
            };
            let Some((started, id)) = &turn else {
                continue;
            };
            if *started <= pending || *started > at {
                continue;
            }
            let Some(input) = text(&payload["content"], "input_text") else {
                continue;
            };
            (at, input, Some(id.clone()))
        } else {
            if row["type"] != "turn.prompt"
                || row["agentId"] != "main"
                || row["origin"]["kind"] != "user"
                || native_turn(agent, row).is_none()
            {
                continue;
            }
            let (Some(at), Some(input)) = (row["time"].as_f64(), kimi_prompt_text(&row["input"]))
            else {
                continue;
            };
            let id = row["turnId"].as_u64()?;
            if after.is_some_and(|floor| id <= floor) {
                continue;
            }
            (at / 1000.0, input, Some(Value::from(id)))
        };
        if at.is_finite() && at > pending && at <= now() && pick(input, native_id.as_ref()) {
            return Some((at, native_id));
        }
    }
    None
}

fn stored_receipt(record: &Value) -> Option<Value> {
    let id = string(record, "input_pending_request");
    if !zerus_client_core::input_acknowledgment::canonical(id) {
        return None;
    }
    let bytes = labels::read_file(
        &root().join("input_receipts").join(format!("{id}.json")),
        256 << 10,
    )
    .ok()??;
    let receipt: Value = serde_json::from_slice(&bytes).ok()?;
    let digest = string(&receipt, "digest");
    if receipt["request_id"] != id
        || receipt["name"] != record["name"]
        || receipt["run_id"] != record["run_id"]
        || receipt["submitted_at"] != record["input_pending_at"]
        || !(receipt["transport"] == "terminal"
            || (record["agent"] == "codex"
                && receipt["transport"] == "codex_queue"
                && uuid::Uuid::parse_str(string(&receipt, "native_queued_message_id")).is_ok_and(
                    |id| {
                        !id.is_nil()
                            && id.to_string() == string(&receipt, "native_queued_message_id")
                    },
                )))
        || string(&receipt, "submitted_text").is_empty()
        || digest.len() != 64
        || !digest.bytes().all(|byte| byte.is_ascii_hexdigit())
        || record
            .get("input_pending_digest")
            .is_some_and(|value| value != digest)
        || record
            .get("input_pending_text_sha256")
            .is_some_and(|value| {
                value
                    != &json!(format!(
                        "{:x}",
                        Sha256::digest(string(&receipt, "submitted_text").as_bytes())
                    ))
            })
    {
        return None;
    }
    Some(receipt)
}

/// The CLI's own receipt of the record's pending request, checked against
/// the record as the acceptance rule checks it; the person turn binds only
/// such a receipt (zerus-46l1q).
pub(in crate::state) fn pending_receipt_of(record: &Value) -> Option<Value> {
    stored_receipt(record)
}

/// Join a confirmed terminal submission to the native turn witnessed by
/// Send while it still held the input lock. This is Activity
/// provenance only. It does not settle unknown input or change a receipt.
pub(in crate::state) fn codex_terminal_prompt(
    record: &Value,
    event: &Value,
    previously_seen: &Value,
) -> Option<String> {
    let submitted = record["input_pending_at"].as_f64()?;
    if record["agent"] != "codex"
        || event["hook_event_name"] != "UserPromptSubmit"
        || event["session_id"] != record["conversation_id"]
        || string(record, "conversation_id").is_empty()
        || !string(event, "agent_id").is_empty()
        || !string(event, "keep_warm").is_empty()
        || !previously_seen.as_f64().is_some_and(|at| at < submitted)
        || !record["input_seen_at"].as_f64().is_some_and(|at| at > submitted)
    {
        return None;
    }
    let turn = codex_turn(event)?;
    let receipt = stored_receipt(record)?;
    (receipt["status"] == "submitted"
        && receipt["transport"] == "terminal"
        && receipt["codex_terminal_turn_id"] == turn
        && receipt.get("origin").is_none()
        && receipt["conversation_id"] == record["conversation_id"]
        && hook_text("codex", event) == receipt["submitted_text"].as_str())
    .then(|| string(&receipt, "request_id").to_owned())
}

pub(in crate::state) fn agy_terminal_prompt(
    record: &Value,
    event: &Value,
    previously_seen: &Value,
) -> Option<String> {
    let submitted = record["input_pending_at"].as_f64()?;
    if record["agent"] != "agy"
        || event["hook_event_name"] != "UserPromptSubmit"
        || event["session_id"] != record["conversation_id"]
        || string(record, "conversation_id").is_empty()
        || !string(event, "agent_id").is_empty()
        || !string(event, "keep_warm").is_empty()
        || previously_seen.as_f64().unwrap_or(0.0) >= submitted
        || !record["input_seen_at"].as_f64().is_some_and(|at| at > submitted)
    {
        return None;
    }
    let receipt = stored_receipt(record)?;
    (receipt["status"] == "submitted"
        && receipt["transport"] == "terminal"
        && receipt.get("origin").is_none()
        && (string(&receipt, "conversation_id").is_empty()
            || receipt["conversation_id"] == record["conversation_id"])
        && hook_text("agy", event) == receipt["submitted_text"].as_str())
    .then(|| string(&receipt, "request_id").to_owned())
}

/// Claim the first matching native hook while this exact guarded request
/// still owns Terminal's input. A queued hook can reuse the current turn's
/// Claude prompt ID, so that ID alone cannot identify the Activity row.
pub(in crate::state) fn claim_claude_outbox_hook(
    record: &mut Value,
    event: &Value,
    previously_seen: &Value,
) -> Option<String> {
    let request = super::input_typing(record)?;
    let pending = record["input_pending_at"].as_f64()?;
    let before = previously_seen.as_f64()?;
    let after = record["input_seen_at"].as_f64()?;
    if record["agent"] != "claude"
        || event["hook_event_name"] != "UserPromptSubmit"
        || event["session_id"] != record["conversation_id"]
        || !string(event, "agent_id").is_empty()
        || !receipt_index::claude_prompt_uuid(string(event, "prompt_id"))
        || record["claude_outbox_hook_request"] == request
        || before >= pending
        || after <= pending
    {
        return None;
    }
    let receipt = pending_receipt_of(record)?;
    if receipt["request_id"] != request
        || receipt["claude_outbox"] != true
        || receipt["status"] != "in_progress"
        || receipt["conversation_id"] != record["conversation_id"]
        || !event["prompt"].as_str().is_some_and(|prompt| {
            super::settle::same(string(&receipt, "submitted_text"), &journal::pasted_text(prompt))
        })
    {
        return None;
    }
    let request = request.to_owned();
    record["claude_outbox_hook_request"] = json!(request);
    Some(request)
}

/// The latest unaccepted Zerus submission, independent of Terminal's queue.
/// The exact pending request locates its durable guarded-send receipt. A
/// sender envelope is a declaration inside that receipt's original input.
pub(in crate::state) fn pending_zerus_submission(record: &Value) -> Option<Value> {
    if string(record, "input_pending_digest").is_empty()
        || string(record, "input_pending_text_sha256").is_empty()
    {
        return None;
    }
    let receipt = pending_receipt_of(record)?;
    if receipt["status"] != "submitted"
        || !receipt["delivery"].is_null()
        || receipt["conversation_id"] != record["conversation_id"]
        || receipt["first_message"] != false
        || !receipt["origin"].is_null()
    {
        return None;
    }
    let at = receipt["submitted_at"].as_f64()?;
    if !(at > 0.0 && at <= 8.64e12) {
        return None;
    }
    let text = receipt["text"].as_str()?;
    let (sender, _, _) = crate::session_reference::sender_message(text)?;
    let files = receipt["attachments"].as_array()?;
    if files.len() > attachments::MAX_ATTACHMENTS
        || attachments::terminal_text(text, files) != receipt["submitted_text"]
    {
        return None;
    }
    Some(json!({"request_id":receipt["request_id"],"run_id":receipt["run_id"],
        "conversation_id":receipt["conversation_id"],"submitted_at":at,"sender":sender}))
}

fn bound_receipt(record: &Value, bootstrap: bool) -> Option<Value> {
    let receipt = stored_receipt(record)?;
    (receipt["conversation_id"] == record["conversation_id"]
        || (receipt["transport"] == "terminal"
            && codex_tasks::recovered_pending(record)
            && receipt["conversation_id"] == record["codex_binding_recovery"]["from"])
        || (bootstrap
            && receipt["first_message"] == true
            && receipt["conversation_id"].as_str() == Some("")))
    .then_some(receipt)
}

fn pending_receipt(record: &Value) -> Option<Value> {
    bound_receipt(record, false)
}

fn receipt(record: &Value) -> Option<Value> {
    // A historical Codex context is only a candidate here. It must pass the
    // launch-start or original-main/closed-child proof below, plus the SAME
    // held native source that proves its exact input. Other callers stay bound.
    let receipt = if record["agent"] == "codex" {
        stored_receipt(record)?
    } else {
        pending_receipt(record)?
    };
    (matches!(receipt["status"].as_str(), Some("submitted" | "uncertain"))
        && receipt["attachments"].as_array().is_some_and(Vec::is_empty))
    .then_some(receipt)
}

/// The first terminal send can predate Codex's own conversation ID. Only a
/// main SessionStart observed for this run after the send can explain that
/// empty binding. The transcript must still prove the first turn took it.
fn first_codex_receipt(record: &Value, receipt: &Value) -> bool {
    let observation = &record["hook_observation"];
    let start = &observation["events"]["SessionStart"];
    record["agent"] == "codex"
        && receipt["transport"] == "terminal"
        && receipt["first_message"] == true
        && receipt["conversation_id"] == ""
        && observation["run_id"] == record["run_id"]
        && observation["conversation_id"] == record["conversation_id"]
        && start["count"] == 1
        && start["last_at"].as_f64().is_some_and(|at| {
            at >= record["input_pending_at"].as_f64().unwrap_or(f64::INFINITY) && at <= now()
        })
}

/// A later turn or replacement conversation cannot credit the first send,
/// even if the person enters identical text there.
fn first_codex_turn<'a>(record: &Value, source: &'a Source) -> Option<&'a [Value]> {
    let meta = &source.header.as_ref()?["payload"];
    let launched = record["created"].as_f64()?;
    let pending = record["input_pending_at"].as_f64()?;
    if meta["source"] != "cli" || !(launched - 1.0..=pending).contains(&timestamp(meta)?) {
        return None;
    }
    first_turn(&source.rows)
}

/// A native clear can show its empty prompt before Codex opens the successor
/// transcript on the first submission. In that interval, a terminal receipt
/// still names the prior conversation. Only the recorded same-run clear and
/// the successor's first native turn can confirm that receipt.
fn cleared_codex_start(record: &Value, receipt: &Value) -> Option<f64> {
    let clear = &record["session_clear"];
    let observation = &record["hook_observation"];
    let start = &observation["events"]["SessionStart"];
    let pending = record["input_pending_at"].as_f64()?;
    let at = start["last_at"].as_f64()?;
    let canonical = zerus_client_core::input_acknowledgment::canonical;
    (record["agent"] == "codex"
        && receipt["transport"] == "terminal"
        && record["conversation_id"] != receipt["conversation_id"]
        && canonical(string(record, "conversation_id"))
        && canonical(string(receipt, "conversation_id"))
        && clear["source"] == "native_hook"
        && clear["run_id"] == record["run_id"]
        && clear["conversation_id"] == record["conversation_id"]
        && clear["previous_conversation_id"] == receipt["conversation_id"]
        && clear["at"]
            .as_f64()
            .is_some_and(|clear_at| clear_at > 0.0 && clear_at <= at)
        && observation["run_id"] == record["run_id"]
        && observation["conversation_id"] == record["conversation_id"]
        && start["count"] == 1
        && (pending..=pending + PROOF_LIMIT.as_secs_f64()).contains(&at)
        && at <= now())
    .then_some(at)
}

fn cleared_codex_turn(source: &Source, pending: f64, started: f64) -> Option<&[Value]> {
    let header = source.header.as_ref()?;
    let meta = &header["payload"];
    // The payload dates the conversation created by /clear. The enclosing
    // row dates the transcript that Codex opened when the input arrived.
    let written = timestamp(header)?;
    if meta["source"] != "cli"
        || !meta["forked_from_id"].is_null()
        || !meta["parent_thread_id"].is_null()
        || timestamp(meta)? > written
        || !(pending..=started).contains(&written)
    {
        return None;
    }
    first_turn(&source.rows)
}

fn first_turn(rows: &[Value]) -> Option<&[Value]> {
    let mut turns = rows.split(|row| {
        row["type"] == "event_msg"
            && matches!(
                string(&row["payload"], "type"),
                "task_started" | "turn_started"
            )
    });
    // Keep the first start row so the ordinary exact-input check still verifies
    // the turn identity and ordering.
    let start = turns.next()?.len();
    let body = turns.next()?;
    Some(&rows[start..start + 1 + body.len()])
}

pub(in crate::state) fn allows_pending(record: &Value) -> bool {
    if !input_unconfirmed(record) {
        return true;
    }
    let state = uncertainty::load(record);
    !state.uncertain()
        || pending_receipt(record)
            .is_some_and(|receipt| !state.blocks(string(&receipt, "submitted_text")))
}

/// A delayed old callback is not evidence for a newer pending request. Once an
/// unknown input exists, only an unambiguous complete prompt can open its gate.
pub(in crate::state) fn allows_hook(record: &Value, event: &Value) -> bool {
    if input_unconfirmed(record)
        && (codex_tasks::recovered_pending(record)
            || (record["agent"] == "codex"
                && stored_receipt(record).is_some_and(|receipt| {
                    receipt["conversation_id"] != record["conversation_id"]
                        && !bootstrap::hook(record, &receipt, event)
                })))
    {
        return false;
    }
    if !matches!(
        string(event, "hook_event_name"),
        "UserPromptSubmit" | "UserPromptQueued" | "TurnStarted" | "TaskStarted"
    ) {
        return true;
    }
    // Kimi may deliver the previous prompt's callback after Terminal accepts
    // the next paste. Only the ordered native turn can confirm this original.
    if record["agent"] == "kimi" && input_unconfirmed(record)
        && record["input_pending_kimi_outbox"].is_string()
        && record["input_pending_kimi_outbox"] == record["input_pending_request"]
        && matches!(string(event, "hook_event_name"), "UserPromptSubmit" | "UserPromptQueued")
    {
        return false;
    }
    if string(record, "agent") == "kimi"
        && matches!(
            string(event, "hook_event_name"),
            "TurnStarted" | "TaskStarted"
        )
    {
        let Some(after) = kimi_order::pending(record) else {
            return false;
        };
        let Some(id) = event["turn_id"]
            .as_u64()
            .filter(|id| *id <= i64::MAX as u64)
        else {
            return false;
        };
        if after.is_some_and(|floor| id <= floor) {
            return false;
        }
        let Some(receipt) = pending_receipt(record) else {
            return false;
        };
        if event["origin_kind"] != "user"
            || hook_text(string(record, "agent"), event) != receipt["submitted_text"].as_str()
        {
            return false;
        }
    }
    if !input_unconfirmed(record) {
        return true;
    }
    let state = uncertainty::load(record);
    if !state.uncertain() {
        return true;
    }
    let Some(receipt) = pending_receipt(record) else {
        return false;
    };
    !state.blocks(string(&receipt, "submitted_text"))
        && matches!(
            string(event, "hook_event_name"),
            "UserPromptSubmit" | "UserPromptQueued" | "TurnStarted"
        )
        && if record["agent"] == "qwen" && receipt["qwen_binding"].is_object() {
            event["prompt"].as_str()
                .is_some_and(|prompt| super::qwen::same_prompt(string(&receipt, "submitted_text"), prompt))
        } else {
            hook_text(string(record, "agent"), event) == receipt["submitted_text"].as_str()
        }
}

/// The caller holds Root and the selected record. Only acceptance changes;
/// original delivery/unknown receipts, clearing and person audits stay intact.
pub(in crate::state) fn reconcile_locked(record: &mut Value) -> Result<()> {
    reconcile(record, true)
}

/// Read through the same receipt gates without publishing the evidence.
pub(in crate::state) fn reconcile_observed(record: &mut Value) -> Result<()> {
    reconcile(record, false)
}

fn reconcile(record: &mut Value, publish: bool) -> Result<()> {
    let agent = string(record, "agent");
    if !matches!(agent, "codex" | "kimi")
        || !input_unconfirmed(record)
        || terminating::pending(record)
        || string(record, "run_id").is_empty()
        || string(record, "conversation_id").is_empty()
        || !string(record, "expected_id").is_empty()
        || record["conversation_state"] == "unknown"
        || input_typing(record).is_some()
        || send_in_flight(record)
    {
        return Ok(());
    }
    // A native queue acknowledgement proves this exact registered input was
    // accepted into the original thread, including its staged file references.
    // It does not prove that the model has consumed or answered it.
    if agent == "codex" {
        if let Some(queued) = pending_receipt(record).filter(|original|
            original["codex_outbox"] == true && original["transport"] == "codex_queue"
                && original["status"] == "submitted" && original["conversation_id"] == record["conversation_id"]
                && original["digest"] == record["input_pending_digest"])
        {
            let seen = now();
            if seen > queued["submitted_at"].as_f64().unwrap_or(f64::INFINITY) {
                record["input_seen_at"] = json!(seen);
                if publish { write(record)?; }
            }
            return Ok(());
        }
    }
    let Some(receipt) = receipt(record) else {
        return Ok(());
    };
    // A terminal receipt could name the old mistaken binding while input
    // reached the original TUI. A native queue UUID instead names its actual
    // recipient; neither a binding repair nor parent text can rehome it.
    if receipt["conversation_id"] != record["conversation_id"] && receipt["transport"] != "terminal"
    {
        return Ok(());
    }
    if uncertainty::load(record).blocks(string(&receipt, "submitted_text")) {
        return Ok(());
    }
    let after = if agent == "kimi" {
        let Some(after) = kimi_order::pending(record) else {
            return Ok(());
        };
        after
    } else {
        None
    };
    let first = first_codex_receipt(record, &receipt);
    let cleared_start = cleared_codex_start(record, &receipt);
    let source = if agent == "codex" {
        source(
            Path::new(string(record, "transcript")),
            Some(string(record, "conversation_id")),
            first || cleared_start.is_some(),
        )
    } else {
        kimi(record)
    };
    let Some(source) = source else {
        return Ok(());
    };
    if agent == "codex"
        && receipt["conversation_id"] != record["conversation_id"]
        && !first
        && cleared_start.is_none()
        && !(codex_tasks::recovered_pending(record)
            && receipt["conversation_id"] == record["codex_binding_recovery"]["from"])
        && !bootstrap::receipt(record, &receipt)
        && !source.header.as_ref().is_some_and(|header| {
            codex_tasks::original_main_receipt(
                record,
                &source.path,
                &source.held,
                header,
                &source.rows,
                string(&receipt, "conversation_id"),
            )
        })
    {
        return Ok(());
    }
    let pending = record["input_pending_at"].as_f64().unwrap_or(f64::INFINITY);
    let rows = if first {
        let Some(rows) = first_codex_turn(record, &source) else {
            return Ok(());
        };
        rows
    } else if let Some(started) = cleared_start {
        let Some(rows) = cleared_codex_turn(&source, pending, started) else {
            return Ok(());
        };
        rows
    } else {
        &source.rows
    };
    let Some((at, native_id)) = consumed(
        rows,
        agent,
        pending,
        string(&receipt, "submitted_text"),
        after,
    ) else {
        return Ok(());
    };
    if (cleared_start.is_some() && at > pending + PROOF_LIMIT.as_secs_f64()) || !source.current() {
        return Ok(());
    }
    record["input_seen_at"] = json!(at);
    record["input_acceptance"] = json!({"source":"native_user_input", "request_id":receipt["request_id"],
        "run_id":record["run_id"],"conversation_id":record["conversation_id"],"pending_at":record["input_pending_at"],
        "native_turn_id":native_id,"digest":receipt["digest"],"text_sha256":format!("{:x}",Sha256::digest(string(&receipt,"submitted_text").as_bytes())),"at":at});
    if receipt["conversation_id"] != record["conversation_id"] {
        record["input_acceptance"]["receipt_conversation_id"] = receipt["conversation_id"].clone();
    }
    if publish { write(record) } else { Ok(()) }
}

/// Positive native completion is only eligibility for the person's unknown
/// decision. An old completed turn never settles a newer pending input itself.
pub(in crate::state) fn native_idle(record: &Value) -> bool {
    let (source, agent) = match string(record, "agent") {
        "kimi" => (kimi(record), "kimi"),
        "codex" => (
            source(
                Path::new(string(record, "transcript")),
                Some(string(record, "conversation_id")),
                false,
            ),
            "codex",
        ),
        _ => return false,
    };
    let Some(source) = source else {
        return false;
    };
    let mut turn = None;
    let mut started_at = 0.0;
    let mut ended = false;
    for row in &source.rows {
        let at = if agent == "kimi" {
            row["time"].as_f64().map(|at| at / 1000.0)
        } else {
            row["timestamp"]
                .as_str()
                .and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok())
                .map(|at| at.timestamp_micros() as f64 / 1_000_000.0)
        };
        let payload = if agent == "kimi" {
            if row["agentId"] != "main" {
                if matches!(string(row, "type"), "turn.prompt" | "turn.ended")
                    && string(row, "agentId").is_empty()
                {
                    return false;
                }
                continue;
            }
            row.clone()
        } else {
            if row["type"] != "event_msg" {
                continue;
            }
            row["payload"].clone()
        };
        match string(&payload, "type") {
            "turn.prompt" | "task_started" | "turn_started" => {
                let Some(at) = at.filter(|at| at.is_finite() && *at > 0.0 && *at <= now()) else {
                    return false;
                };
                started_at = at;
                let Some(id) = native_turn(agent, &payload) else {
                    return false;
                };
                turn = Some(id);
                ended = false;
            }
            "turn.ended" | "task_complete" | "turn_complete" => {
                let Some(id) = native_turn(agent, &payload) else {
                    return false;
                };
                ended = at.is_some_and(|at| at.is_finite() && at >= started_at && at <= now())
                    && turn.as_ref() == Some(&id)
                    && if agent == "kimi" {
                        payload["reason"] == "completed"
                    } else {
                        payload["error"].is_null()
                    };
            }
            _ => {}
        }
    }
    ended && source.current()
}

/// A Codex hook event's or rollout event's turn ID, as acceptance reads it.
pub(in crate::state) fn codex_turn(payload: &Value) -> Option<Value> {
    native_turn("codex", payload)
}

/// Verify that the marked composer message belongs to the currently active
/// Codex turn. This evidence is scoped to an Advisor consultation.
pub(in crate::state) fn advisor_codex_turn(record: &Value, receipt: &Value, turn: &Value) -> bool {
    let Some(source) = source(Path::new(string(record, "transcript")), Some(string(record, "conversation_id")), false) else {
        return false;
    };
    codex_active_boundary(&source.rows, turn).is_some() && scan(&source.rows, "codex", record["input_pending_at"].as_f64().unwrap_or(f64::INFINITY),
        None, |input, native| native == Some(turn) && input == string(receipt, "submitted_text")).is_some()
        && source.current()
}

/// A typed Kimi prompt and its latest main-turn boundary must agree in the
/// same held wire, even when the hook's last Stop is delayed.
pub(in crate::state) fn advisor_kimi_turn(record: &Value, receipt: &Value, turn: &Value) -> bool {
    let Some(source) = kimi(record) else {
        return false;
    };
    kimi_advisor_input(
        &source.rows,
        record["input_pending_at"].as_f64().unwrap_or(f64::INFINITY),
        string(receipt, "submitted_text"),
        turn,
    ) && source.current()
}

fn kimi_advisor_input(rows: &[Value], pending: f64, submitted: &str, turn: &Value) -> bool {
    rows.iter().rev()
        .find(|row| matches!(string(row, "type"), "turn.prompt" | "turn.ended")
            && matches!(string(row, "agentId"), "main" | ""))
        .is_some_and(|row| row["type"] == "turn.prompt" && row["agentId"] == "main"
            && native_turn("kimi", row).as_ref() == Some(turn))
        && scan(rows, "kimi", pending, None, |input, native| {
            native == Some(turn) && input == submitted
        }).is_some()
}

fn native_turn(agent: &str, payload: &Value) -> Option<Value> {
    if agent == "kimi" {
        return payload["turnId"]
            .as_u64()
            .filter(|id| *id <= i64::MAX as u64)
            .map(Value::from);
    }
    payload["turn_id"]
        .as_str()
        .filter(|id| {
            !id.is_empty()
                && id.len() <= 200
                && id
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"_-:".contains(&byte))
        })
        .map(|id| json!(id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn advisor_kimi_proof_requires_the_exact_latest_main_wire_input() {
        let prompt = |id, agent, input| json!({"type":"turn.prompt", "turnId":id, "agentId":agent,
            "time":11_000.0, "origin":{"kind":"user"}, "input":[{"type":"text","text":input}]});
        let started = prompt(17, "main", "review this");
        let child = prompt(18, "child", "different");
        assert!(kimi_advisor_input(&[started.clone(), child], 10.0, "review this", &json!(17)));
        let mut with_context = started.clone();
        let parts = with_context["input"].as_array_mut().unwrap();
        parts.insert(0, json!({"type":"text", "text":"<hook_result hook_event=\"UserPromptSubmit\">\nAdvisor settings\n</hook_result>"}));
        assert!(kimi_advisor_input(std::slice::from_ref(&with_context), 10.0, "review this", &json!(17)));
        with_context["input"][0]["text"] = json!("Unrecognised preamble");
        assert!(!kimi_advisor_input(&[with_context], 10.0, "review this", &json!(17)));
        assert!(!kimi_advisor_input(std::slice::from_ref(&started), 10.0, "another draft", &json!(17)));
        assert!(!kimi_advisor_input(&[started.clone(), prompt(18, "main", "review this")], 10.0, "review this", &json!(17)));
        let ended = json!({"type":"turn.ended", "turnId":17, "agentId":"main"});
        assert!(!kimi_advisor_input(&[started, ended], 10.0, "review this", &json!(17)));
    }

    fn consumed(rows: &[Value], agent: &str, pending: f64, text: &str) -> Option<f64> {
        super::consumed(rows, agent, pending, text, None).map(|(at, _)| at)
    }

    #[test]
    fn first_codex_send_is_reconciled_after_its_conversation_binds() {
        let dir = tempfile::tempdir().unwrap();
        crate::state::with_test_state_root(dir.path(), || {
            let _guard = lock(None).unwrap();
            let name = "codex/example/first-send";
            let run = "private-run";
            let conversation = "private-conversation";
            let request = uuid::Uuid::new_v4().to_string();
            let receipt = json!({"request_id":request,"name":name,"run_id":run,"conversation_id":"",
                "first_message":true,"submitted_at":10.0,"transport":"terminal","status":"submitted",
                "submitted_text":"First input","digest":"a".repeat(64),"attachments":[]});
            let receipt_path = dir
                .path()
                .join("input_receipts")
                .join(format!("{request}.json"));
            let original = receipt.to_string();
            atomic(&receipt_path, &original).unwrap();
            let transcript = dir.path().join("native.jsonl");
            let write_turns = |created: &str, first: &str| {
                let rows = [
                    json!({"type":"session_meta","payload":{"id":conversation,"source":"cli","timestamp":created}}),
                    json!({"type":"event_msg","timestamp":"1970-01-01T00:00:11Z","payload":{"type":"task_started","turn_id":"first"}}),
                    json!({"type":"response_item","timestamp":"1970-01-01T00:00:12Z","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":first}]}}),
                    json!({"type":"event_msg","timestamp":"1970-01-01T00:00:13Z","payload":{"type":"task_started","turn_id":"second"}}),
                    json!({"type":"response_item","timestamp":"1970-01-01T00:00:14Z","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"First input"}]}}),
                ];
                fs::write(&transcript, rows.map(|row| format!("{row}\n")).concat()).unwrap();
            };
            let mut record = json!({"version":1,"name":name,"agent":"codex","created":5.0,"run_id":run,
                "conversation_id":conversation,"transcript":transcript,"input_pending_at":10.0,
                "input_pending_request":request,"input_seen_at":0.0,
                "hook_observation":{"run_id":run,"conversation_id":conversation,
                    "events":{"SessionStart":{"count":1,"last_at":10.5}}}});
            write_turns("1970-01-01T00:00:09Z", "Different input");
            reconcile_locked(&mut record).unwrap();
            assert!(
                input_unconfirmed(&record),
                "a later identical turn is irrelevant"
            );
            write_turns("1970-01-01T00:00:10.800Z", "First input");
            reconcile_locked(&mut record).unwrap();
            assert!(
                input_unconfirmed(&record),
                "a newly opened conversation cannot rehome the send"
            );

            write_turns("1970-01-01T00:00:09Z", "First input");
            let mut other = record.clone();
            other["hook_observation"]["conversation_id"] = json!("another-conversation");
            reconcile_locked(&mut other).unwrap();
            assert!(
                input_unconfirmed(&other),
                "SessionStart must be scoped to this conversation"
            );
            reconcile_locked(&mut record).unwrap();
            assert_eq!(record["input_seen_at"], 12.0);
            assert!(!input_unconfirmed(&record));
            assert_eq!(
                read(name).unwrap()["input_acceptance"]["request_id"],
                request
            );
            assert_eq!(fs::read_to_string(receipt_path).unwrap(), original);
        });
    }

    #[test]
    fn codex_send_after_clear_requires_the_successors_exact_first_turn() {
        let dir = tempfile::tempdir().unwrap();
        crate::state::with_test_state_root(dir.path(), || {
            let _guard = lock(None).unwrap();
            let name = "codex/example/send-after-clear";
            let run = "private-run";
            let previous = "10000000-0000-4000-8000-000000000001";
            let conversation = "10000000-0000-4000-8000-000000000002";
            let request = uuid::Uuid::new_v4().to_string();
            let receipt = json!({"request_id":request,"name":name,"run_id":run,
                "conversation_id":previous,"first_message":false,"submitted_at":10.0,
                "transport":"terminal","status":"submitted","submitted_text":"Owner input",
                "digest":"a".repeat(64),"attachments":[]});
            let receipt_path = dir
                .path()
                .join("input_receipts")
                .join(format!("{request}.json"));
            let original = receipt.to_string();
            atomic(&receipt_path, &original).unwrap();
            let transcript = dir.path().join("native.jsonl");
            let write_turns = |written: &str, first: &str| {
                let rows = [
                    json!({"type":"session_meta","timestamp":written,
                        "payload":{"id":conversation,"source":"cli","timestamp":"1970-01-01T00:00:04Z"}}),
                    json!({"type":"event_msg","timestamp":"1970-01-01T00:00:11Z","payload":{"type":"task_started","turn_id":"first"}}),
                    json!({"type":"response_item","timestamp":"1970-01-01T00:00:12Z","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":first}]}}),
                    json!({"type":"event_msg","timestamp":"1970-01-01T00:00:13Z","payload":{"type":"task_started","turn_id":"second"}}),
                    json!({"type":"response_item","timestamp":"1970-01-01T00:00:14Z","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"Owner input"}]}}),
                ];
                fs::write(&transcript, rows.map(|row| format!("{row}\n")).concat()).unwrap();
            };
            let mut record = json!({"version":1,"name":name,"agent":"codex","run_id":run,
                "conversation_id":conversation,"transcript":transcript,"input_pending_at":10.0,
                "input_pending_request":request,"input_seen_at":0.0,
                "session_clear":{"source":"native_hook","at":5.0,"run_id":run,
                    "previous_conversation_id":previous,"conversation_id":conversation},
                "hook_observation":{"run_id":run,"conversation_id":conversation,
                    "events":{"SessionStart":{"count":1,"last_at":11.5}}}});

            write_turns("1970-01-01T00:00:10.500Z", "Different input");
            reconcile_locked(&mut record).unwrap();
            assert!(
                input_unconfirmed(&record),
                "a later identical input is insufficient"
            );
            write_turns("1970-01-01T00:00:09Z", "Owner input");
            reconcile_locked(&mut record).unwrap();
            assert!(
                input_unconfirmed(&record),
                "the successor existed before the send"
            );
            write_turns("1970-01-01T00:00:10.500Z", "Owner input");
            for field in [
                "previous_conversation_id",
                "conversation_id",
                "run_id",
                "source",
            ] {
                let mut unrelated = record.clone();
                unrelated["session_clear"][field] = json!("unrelated");
                reconcile_locked(&mut unrelated).unwrap();
                assert!(input_unconfirmed(&unrelated), "clear mismatch at {field}");
            }

            reconcile_locked(&mut record).unwrap();
            assert!(!input_unconfirmed(&record));
            assert_eq!(record["input_seen_at"], 12.0);
            let accepted = read(name).unwrap();
            assert_eq!(accepted["input_acceptance"]["request_id"], request);
            assert_eq!(
                accepted["input_acceptance"]["receipt_conversation_id"],
                previous
            );
            assert_eq!(fs::read_to_string(receipt_path).unwrap(), original);
        });
    }

    #[test]
    fn the_scan_yields_each_inputs_own_turn() {
        let rows = vec![
            json!({"type":"turn.prompt","agentId":"main","origin":{"kind":"user"},"turnId":5,"time":11_000.0,"input":[{"type":"text","text":"same words"}]}),
            json!({"type":"turn.prompt","agentId":"main","origin":{"kind":"user"},"turnId":6,"time":12_000.0,"input":[{"type":"text","text":"same words"}]}),
        ];
        let pick = |native: Value| {
            scan(&rows, "kimi", 10.0, None, |input, id| {
                input == "same words" && id == Some(&native)
            })
            .is_some()
        };
        assert!(pick(json!(5)));
        assert!(pick(json!(6)));
        assert!(
            !pick(json!(7)),
            "a turn without its own prompt row is no delivery"
        );
        // Only the later turn when the earlier one is not this send's.
        assert!(scan(&rows[..1], "kimi", 10.0, None, |_, id| id
            == Some(&json!(6)))
        .is_none());
    }

    #[test]
    fn native_hook_text_accepts_only_the_complete_native_input() {
        let kimi = json!({"prompt":[{"type":"text","text":"literal"}]});
        assert_eq!(hook_text("kimi", &kimi), Some("literal"));
        assert_eq!(hook_text("codex", &kimi), None);
        for parts in [
            json!([]),
            json!([{"type":"text","text":"literal"},{"type":"text","text":"extra"}]),
            json!([{"type":"image","text":"literal"}]),
        ] {
            assert_eq!(hook_text("kimi", &json!({"prompt":parts})), None);
        }
    }
    #[test]
    fn native_turn_identity_types_are_closed() {
        for id in [
            Value::Null,
            json!(false),
            json!(true),
            json!({}),
            json!([]),
            json!("0"),
            json!(-1),
            json!(u64::MAX),
        ] {
            assert!(native_turn("kimi", &json!({"turnId":id})).is_none());
        }
        for id in [0, 1, i64::MAX] {
            assert_eq!(native_turn("kimi", &json!({"turnId":id})), Some(json!(id)));
        }
        for id in [
            Value::Null,
            json!(false),
            json!(0),
            json!([]),
            json!(""),
            json!("bad id"),
        ] {
            assert!(native_turn("codex", &json!({"turn_id":id})).is_none());
        }
    }

    #[test]
    fn exact_user_input_only_never_timing_completion_substring_or_peer() {
        let pending = 10.0;
        let good = json!({"timestamp":"1970-01-01T00:00:11Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"exact\ninput"}]}});
        let start = json!({"type":"event_msg","timestamp":"1970-01-01T00:00:10.500Z","payload":{"type":"task_started","turn_id":"native-turn"}});
        assert_eq!(
            consumed(
                &[start.clone(), good.clone()],
                "codex",
                pending,
                "exact\ninput"
            ),
            Some(11.0)
        );
        assert!(consumed(
            &[start.clone(), good.clone()],
            "codex",
            11.0,
            "exact\ninput"
        )
        .is_none());
        for key in ["assistant", "tool", "system"] {
            let mut row = good.clone();
            row["payload"]["role"] = json!(key);
            assert!(consumed(&[start.clone(), row], "codex", pending, "exact\ninput").is_none());
        }
        for text in ["exact", " exact\ninput", "exact\ninput\n"] {
            assert!(consumed(&[start.clone(), good.clone()], "codex", pending, text).is_none());
        }
        let kimi = json!({"type":"turn.prompt","agentId":"main","origin":{"kind":"user"},"turnId":1,"time":11000,"input":[{"type":"text","text":"exact"}]});
        assert_eq!(
            consumed(std::slice::from_ref(&kimi), "kimi", pending, "exact"),
            Some(11.0)
        );
        for (key, value) in [
            ("agentId", json!("child")),
            ("origin", json!({"kind":"task"})),
            (
                "input",
                json!([{"type":"text","text":"prefix"},{"type":"text","text":"exact"}]),
            ),
        ] {
            let mut row = kimi.clone();
            row[key] = value;
            assert!(consumed(&[row], "kimi", pending, "exact").is_none());
        }
    }
}
