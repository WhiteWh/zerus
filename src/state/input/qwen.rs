//! Qwen accepts a message at its authenticated UserPromptSubmit hook.
//! A composer repaint or a successful terminal write cannot acknowledge it.
use super::*;
use std::time::Instant;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

pub(in crate::state) const WAITING: &str =
    "Qwen has an outstanding Zerus paste. Inspect Terminal and finish the exact existing draft.";
pub(super) const UNCERTAIN: &str =
    "Qwen has not recorded acceptance of this request";

// Digest of the attribution following the clipboard block in Qwen Code
// 0.27.4 and 0.29.1. Compare the entire wrapped input, including its suffix.
const ATTRIBUTION: &str = "c1b5edeac91cdb627faaa758fbf6c68559f91a4ac931a2b51dba57139590ba91";

pub(super) fn binding(record: &Value) -> Value {
    json!({
        "pane":record["pane"], "pid":record["pid"], "process_start":record["process_start"],
        "supervisor":record["supervisor"], "conversation_id":record["conversation_id"],
    })
}

pub(super) fn focus_eligible(record: &Value) -> bool {
    record["agent"] == "qwen" && idle_reminder_ready(record) && telemetry::settled(record)
        && !string(record, "conversation_id").is_empty() && !string(record, "run_id").is_empty()
        && record["pid"].as_u64().is_some_and(|pid| pid > 0)
        && !string(record, "process_start").is_empty()
        && record["unsent_paste"].is_null() && !effort::pending_applies(record)
        && (record["pending_questions"].is_null()
            || record["pending_questions"].as_object().is_some_and(|items| items.is_empty()))
}

// Qwen Code 0.29.9 on Windows moves the native cursor onto the blank
// line directly below its two footer rows on focus loss. Only the known
// inactive borders and a literal, entirely secondary placeholder qualify.
fn inactive_row(screen: &str, x: usize, y: usize, width: usize) -> Option<usize> {
    if x != 0 || !(16..=1000).contains(&width) {
        return None;
    }
    let start = y.checked_sub(5)?;
    let mut lines = screen.split('\n').skip(start);
    let border = format!("  \x1b[38;2;68;68;75m{}\x1b[39m", "─".repeat(width - 4));
    let top = lines.next()?;
    if top.strip_prefix("\x1b[39m").unwrap_or(top) != border {
        return None;
    }
    let placeholder = lines.next()?
        .strip_prefix("  \x1b[38;2;139;58;74m* \x1b[38;2;146;146;155m  ")?
        .strip_suffix("\x1b[39m")?;
    if !QWEN_PLACEHOLDERS.contains(&placeholder) || lines.next()? != border {
        return None;
    }
    let status = settle::plain(lines.next()?);
    let (folder, model) = status.strip_prefix("  ➜ ")?.split_once(" · ")?;
    let mode = settle::plain(lines.next()?);
    if folder.trim().is_empty() || model.trim().is_empty()
        || !matches!(mode.as_str(), "  YOLO mode (tab to cycle)" | "  Режим YOLO (Tab для переключения)")
        || !lines.next()?.is_empty() || lines.any(|row| !row.is_empty())
    {
        return None;
    }
    Some(start + 1)
}

pub(super) fn unfocused_prompt(record: &Value, terminal: &dyn backend::TerminalBackend) -> Option<usize> {
    if !focus_eligible(record) {
        return None;
    }
    let claim = backend::InputClaim {
        pane: string(record, "pane"),
        name: terminal_name(record),
        run_id: string(record, "run_id"),
        agent: "qwen",
        pid: record["pid"].as_u64(),
    };
    let info = terminal.pane_info(backend::Target::Pane(claim.pane), &[backend::PaneField::Width]).ok()?;
    let width = info.fields().first()?.parse().ok()?;
    let first = terminal.input_state(&claim).ok()?;
    let (state, screen) = stable_frame(terminal, &claim, first, &|pane| {
        terminal.capture(pane, backend::Capture::Styled)
    }).ok()?;
    inactive_row(&screen, state.cursor_x.parse().ok()?, state.cursor_y.parse().ok()?, width)
}

pub(super) fn restore_focus(record: &Value, terminal: &dyn backend::TerminalBackend, row: usize) -> Result<()> {
    // One navigation key, never a submission or a paste. A late repaint is
    // observed only while the exact same inactive frame is still present.
    let pane = string(record, "pane");
    terminal.send(pane, &[backend::Key::Named("End")])?;
    let until = Instant::now() + Duration::from_millis(300);
    while Instant::now() < until {
        if let Some((screen, x, y)) = draft_frame(record, terminal) {
            if x == 4 && y == row && composer_empty("qwen", &screen, x, y) {
                return Ok(());
            }
            if x != 0 || y != row + 4 {
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Err("Qwen did not return to its empty prompt. Nothing was pasted.".into())
}

fn lf(text: &str) -> std::borrow::Cow<'_, str> {
    if text.contains('\r') { text.replace("\r\n", "\n").into() } else { text.into() }
}

pub(super) fn same_prompt(expected: &str, actual: &str) -> bool {
    let expected = lf(expected);
    let actual = lf(actual);
    if expected == actual {
        return true;
    }
    let Some((body, suffix)) = actual.strip_prefix("<clipboard-paste>\n")
        .and_then(|rest| rest.split_once("\n</clipboard-paste>")) else { return false };
    let attribution = suffix.strip_prefix(['\n', ' ']);
    if !suffix.is_empty() && !attribution.is_some_and(|text| format!("{:x}", Sha256::digest(text)) == ATTRIBUTION) {
        return false;
    }
    let escaped = expected.replace('\\', "\\\\")
        .replace("<clipboard-paste>", "<\\clipboard-paste>")
        .replace("</clipboard-paste>", "<\\/clipboard-paste>");
    body == escaped
}

pub(super) fn paste_matches(screen: &str, x: usize, y: usize, expected: &str) -> bool {
    composer_matches(screen, x, y, expected, true)
}

fn composer_matches(screen: &str, x: usize, y: usize, expected: &str, fresh_paste: bool) -> bool {
    let Some(composer) = qwen_composer(screen, y) else { return false };
    if !composer.agent_mode || composer.last_row != y || opaque(expected)
        || composer.rows.iter().any(|row| opaque(row))
    {
        return false;
    }
    let expected = lf(expected);
    let Some(visual) = visual_rows(&expected, composer.columns, composer.margin) else { return false };
    // Ink can scroll a ten-row viewport. An end caret and borders alone do
    // not reveal whether rows above that viewport belong to the draft.
    visual.len() < 10
        && visual.last().is_some_and(|row| x == composer.margin + 2 + row.width())
        && visual.iter().map(|row| row.trim_end_matches(' ')).eq(composer.rows.iter().map(String::as_str))
        // An older draft cannot be recovered by treating a possible hard
        // newline as a soft wrap. This projection is for our fresh paste.
        && (fresh_paste || expected.split('\n').eq(visual.iter().copied()))
}

/// The older layout wraps at 90% minus six cells. In the inset layout the
/// measured border already excludes both margins; only the prompt remains.
fn visual_rows(text: &str, columns: usize, margin: usize) -> Option<Vec<&str>> {
    if !(12..=1000).contains(&columns) {
        return None;
    }
    let width = if margin == 2 { columns - 2 } else { (columns * 9 / 10).saturating_sub(6).max(2) };
    let mut rows = Vec::new();
    for mut line in text.split('\n') {
        loop {
            let mut cells = 0;
            let mut last_space = None;
            let mut end = line.len();
            for (offset, ch) in line.char_indices() {
                let advance = ch.width().filter(|width| *width > 0)?;
                if cells + advance > width {
                    end = last_space.unwrap_or(offset);
                    break;
                }
                cells += advance;
                if ch == ' ' && offset > 0 {
                    last_space = Some(offset);
                }
            }
            rows.push(&line[..end]);
            if end == line.len() {
                break;
            }
            let rest = &line[end..];
            line = rest.strip_prefix(' ').unwrap_or(rest);
            if line.is_empty() {
                break;
            }
        }
    }
    Some(rows)
}

fn opaque(text: &str) -> bool {
    // The collapsed marker has a length, not an identity. A numbered
    // marker is just as opaque, including when it appears inside a draft.
    text.contains("[Pasted Content ")
}

fn draft_frame(record: &Value, terminal: &dyn backend::TerminalBackend) -> Option<(String, usize, usize)> {
    let claim = backend::InputClaim {
        pane: string(record, "pane"),
        name: terminal_name(record),
        run_id: string(record, "run_id"),
        agent: "qwen",
        pid: record["pid"].as_u64(),
    };
    settle::frame(terminal, &claim)
}

pub(super) fn still_pasted(record: &Value, terminal: &dyn backend::TerminalBackend, expected: &str) -> bool {
    draft_frame(record, terminal).is_some_and(|(screen, x, y)| paste_matches(&screen, x, y, expected))
}

pub(in crate::state) fn exact_draft(record: &Value, terminal: &dyn backend::TerminalBackend, expected: &str) -> bool {
    draft_frame(record, terminal).is_some_and(|(screen, x, y)| composer_matches(&screen, x, y, expected, false))
}

pub(super) fn remaining_draft(name: &str, receipt: &Value, terminal: &dyn backend::TerminalBackend, expected: &str) -> Option<String> {
    let current = read(name).ok()?;
    if current["run_id"] != receipt["run_id"]
        || current["input_pending_request"] != receipt["request_id"]
        || binding(&current) != receipt["qwen_binding"]
        || !process_alive(&current) || !matches(&current, panes_of(&live().ok()?, &current))
        || !exact_draft(&current, terminal, expected)
    {
        return None;
    }
    super::super::terminal::read_draft(&current).ok().map(|(_, hash)| hash)
}

/// Under Root, after normal hook caller and conversation admission. Other
/// hooks cannot unblock a proof-bearing Qwen send merely by reporting activity.
pub(in crate::state) fn observe(
    record: &mut Value,
    event: &Value,
    allowed: bool,
) -> Result<Option<bool>> {
    if record["agent"] != "qwen" || record["qwen_input_request"] != record["input_pending_request"]
        || !record["qwen_input_request"].is_string()
    {
        return Ok(None);
    }
    let Some(mut receipt) = acceptance::pending_receipt_of(record) else { return Ok(Some(false)) };
    if receipt["status"] == "submitted" && receipt["native"] == "qwen_prompt_hook" {
        return Ok(None);
    }
    if !allowed || !accepts(record, &receipt, event) {
        return Ok(Some(false));
    }
    let id = string(&receipt, "request_id").to_owned();
    let path = input_receipt(&id)?;
    receipt["status"] = json!("submitted");
    receipt["native"] = json!("qwen_prompt_hook");
    receipt["confirmed_at"] = json!(now());
    if receipt["qwen_recovery"].is_string() {
        receipt["finished_by"] = receipt["qwen_recovery"].clone();
    }
    receipt_index::persist(&path, &receipt)?;
    if record["unsent_paste"]["request_id"] == id {
        record.as_object_mut().map(|fields| fields.remove("unsent_paste"));
    }
    Ok(Some(true))
}

fn accepts(record: &Value, receipt: &Value, event: &Value) -> bool {
    let conversation = string(record, "conversation_id");
    receipt["status"] == "in_progress"
        && receipt["qwen_pasted_at"].as_f64().is_some_and(|at| at > 0.0)
        && (receipt["qwen_enter_at"].is_number() || receipt["delivery"] == "uncertain")
        && !conversation.is_empty()
        && receipt["conversation_id"] == conversation
        && receipt["qwen_binding"] == binding(record)
        && event["hook_event_name"] == "UserPromptSubmit"
        && event["session_id"] == conversation
        && ["", "main"].contains(&string(event, "agent_id"))
        && event["prompt"].as_str().is_some_and(|prompt| same_prompt(string(receipt, "submitted_text"), prompt))
}

pub(in crate::state) fn input_receipt(id: &str) -> Result<PathBuf> {
    if !zerus_client_core::input_acknowledgment::canonical(id) {
        return Err("invalid Qwen input request identity".into());
    }
    Ok(absolute_root()?.join("input_receipts").join(format!("{id}.json")))
}

pub(in crate::state) fn submitted(path: &Path) -> Option<Value> {
    let bytes = labels::read_file(path, LATE_RECEIPT_BYTES).ok()??;
    let receipt: Value = serde_json::from_slice(&bytes).ok()?;
    (receipt["status"] == "submitted" && receipt["native"] == "qwen_prompt_hook").then_some(receipt)
}

pub(in crate::state) fn wait(path: &Path, deadline: Instant) {
    while Instant::now() < deadline && submitted(path).is_none() {
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// An explicit completion consumes the one durable right to press Enter
/// again. A changed run, pane, draft or preceding receipt cannot use it.
pub(in crate::state) fn claim_completion(
    record: &mut Value,
    delivery: &str,
    recovery_id: &str,
) -> Result<PathBuf> {
    let mut original = acceptance::pending_receipt_of(record).ok_or(WAITING)?;
    if original["request_id"] != delivery || original["status"] != "in_progress"
        || original["delivery"] != "uncertain" || original["qwen_recovery"].is_string()
        || original["qwen_binding"] != binding(record)
        || original["qwen_pasted_at"].as_f64().is_none()
    {
        return Err(WAITING.into());
    }
    checked_terminal(record, false)?;
    if !exact_draft(record, backend::current(), string(&original, "submitted_text")) {
        return Err(super::super::terminal::NOT_OWN_PASTE.into());
    }
    let path = input_receipt(delivery)?;
    original["qwen_recovery"] = json!(recovery_id);
    receipt_index::persist(&path, &original)?;
    if let Some(fields) = record.as_object_mut() {
        fields.remove("unsent_paste");
    }
    write(record)?;
    Ok(path)
}

#[cfg(test)]
mod tests;
