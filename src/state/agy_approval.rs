//! Google Antigravity (`agy`) interactive tool approval detector and TUI driver.
//!
//! Matches `agy`'s numbered approval selector (`Requesting permission for:` +
//! `> 1. Yes, ...` .. `N. No, cancel`) corroborated by `statusLine`
//! `tool_confirmation_pending`, and drives `Up`/`Down` + `Enter`.
use super::*;
use sha2::{Digest, Sha256};

const HEADER: &str = "Requesting permission for:";
pub(super) const SOURCE: &str = "agy_tool_approval";

#[derive(Debug, PartialEq, Eq)]
struct Panel {
    detail: String,
    question: String,
    options: Vec<String>,
    selected: usize,
}

fn parse_numbered_option(row: &str, expected_num: usize) -> Option<(bool, String)> {
    let (selected, rest) =
        if let Some(tail) = row.strip_prefix("> ").or_else(|| row.strip_prefix("❯ ")) {
            (true, tail.trim_start())
        } else {
            (false, row)
        };
    let prefix = format!("{expected_num}. ");
    let label = rest.strip_prefix(&prefix)?.trim();
    if label.is_empty() {
        return None;
    }
    Some((selected, label.to_owned()))
}

fn parse(screen: &str) -> Option<Panel> {
    let rows: Vec<&str> = screen.lines().map(str::trim).collect();
    let header_idx = rows.iter().rposition(|r| *r == HEADER)?;
    let after = &rows[header_idx + 1..];

    let mut first_opt = None;
    let mut selected = None;
    for (idx, row) in after.iter().enumerate() {
        if let Some((is_sel, _)) = parse_numbered_option(row, 1) {
            first_opt = Some(idx);
            if is_sel {
                selected = Some(0);
            }
            break;
        }
    }
    let first_opt = first_opt?;
    let mut options = Vec::new();
    let mut cursor = first_opt;
    while let Some(row) = after.get(cursor) {
        let num = options.len() + 1;
        let Some((is_sel, label)) = parse_numbered_option(row, num) else {
            break;
        };
        if is_sel {
            if num > 1 && selected.replace(num - 1).is_some() {
                return None;
            } else if num == 1 {
                selected = Some(0);
            }
        }
        options.push(label);
        cursor += 1;
    }
    if options.len() < 2 {
        return None;
    }
    let selected = selected?;
    let has_nav = after[cursor..].iter().any(|row| row.contains("Navigate"));
    if !has_nav {
        return None;
    }

    let pre: Vec<&str> = after[..first_opt]
        .iter()
        .copied()
        .filter(|r| !r.is_empty())
        .collect();
    let (detail_lines, question) = if pre.last().is_some_and(|line| line.ends_with('?')) {
        (&pre[..pre.len() - 1], pre[pre.len() - 1].to_owned())
    } else {
        (pre.as_slice(), "Approve this action?".to_owned())
    };
    let detail = detail_lines.join("\n");
    Some(Panel {
        detail,
        question,
        options,
        selected,
    })
}

fn eligible(record: &Value) -> bool {
    string(record, "agent") == "agy"
        && record["run_identity_version"] == 1
        && record["supervisor"].is_object()
        && !string(record, "run_id").is_empty()
        && string(record, "error").is_empty()
        && !pause_active(record)
        && record.get("session_end").is_none()
}

fn card(record: &Value, panel: &Panel) -> Option<Value> {
    if !eligible(record) {
        return None;
    }
    let identity = json!([
        record["run_id"],
        record["conversation_id"],
        record["pane"],
        record["pid"],
        record["process_start"],
        panel.detail,
        panel.question,
        panel.options
    ]);
    let hash = format!("{:x}", Sha256::digest(identity.to_string()));
    let options: Vec<Value> = panel
        .options
        .iter()
        .enumerate()
        .map(|(i, label)| {
            let lower = label.to_ascii_lowercase();
            let scope = if lower.contains("always allow") || lower.contains("persist") {
                "broader"
            } else {
                "once"
            };
            json!({"id": format!("choice_{i}"), "label": label, "scope": scope})
        })
        .collect();
    Some(json!({
        "question_id": format!("agy-approval:{hash}"),
        "question_hash": hash,
        "tool_call_id": SOURCE,
        "agent_id": "main",
        "run_id": record["run_id"],
        "conversation_id": record["conversation_id"],
        "created_at": 0,
        "source": SOURCE,
        "approval": true,
        "approval_choices": true,
        "can_answer": true,
        "answer_transport": "kimi_tui",
        "answer_unavailable_reason": "",
        "questions": [{
            "id": "approval",
            "header": "Tool approval",
            "question": panel.question,
            "body": panel.detail,
            "multi_select": false,
            "allow_other": false,
            "options": options,
        }],
    }))
}

fn snapshot(record: &Value, screen: &str) -> Option<(Value, usize)> {
    let panel = parse(screen)?;
    Some((
        card(record, &panel)?["question_hash"].clone(),
        panel.selected,
    ))
}

pub(super) fn current(record: &Value) -> Option<Value> {
    if !eligible(record) {
        return None;
    }
    // When statusLine telemetry has reported and explicitly says no confirmation is pending
    // while idle, skip expensive capture.
    if string(record, "activity") == "idle" {
        if let Some(sample) = agy_statusline::latest_sample(string(record, "run_id")) {
            if !agy_statusline::confirmation_pending(record)
                && sample["agent_state"].as_str() == Some("idle")
            {
                return None;
            }
        }
    }
    let panel = parse(&kimi_tui_choice::capture(record).ok()?)?;
    if !process_alive(record) || !matches(record, panes_of(&live().ok()?, record)) {
        return None;
    }
    input::checked_terminal(record, false).ok()?;
    card(record, &panel)
}

pub(super) fn available(record: &Value, question: &Value) -> Result<()> {
    let record = kimi_tui_choice::identity(record)?;
    let screen = kimi_tui_choice::capture(&record)?;
    if snapshot(&record, &screen).map(|s| s.0) != Some(question["question_hash"].clone()) {
        return Err("Antigravity's tool approval request changed; nothing was sent".into());
    }
    Ok(())
}

pub(super) fn answer(record: &Value, question: &Value, answers: &Value) -> Result<()> {
    let count = question["questions"][0]["options"]
        .as_array()
        .map(Vec::len)
        .unwrap_or(0);
    let selected_id = answers[0]["selected_option_ids"][0].as_str().unwrap_or("");
    let chosen = selected_id
        .strip_prefix("choice_")
        .and_then(|n| n.parse::<usize>().ok())
        .filter(|&n| n < count)
        .ok_or("Choose one of the approval options")?;
    kimi_tui_choice::answer(
        record,
        question,
        chosen,
        count,
        snapshot,
        |screen| !screen.trim().is_empty() && !screen.contains(HEADER),
        false,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const APPROVAL_SCREEN: &str = "\
Command
────────────────────────────────────────────────────────────────────────────

Requesting permission for:
   echo EXAMPLE_OK

Run this command?
> 1. Yes, run command
  2. Yes, and always allow in this conversation for commands that start with 'echo EXAMPLE_OK'
  3. Yes, and always allow for commands that start with 'echo EXAMPLE_OK' (Persist to settings.json)
  4. No, cancel

  ↑/↓ Navigate · tab Amend · ctrl+g edit/expand command
esc to cancel                                          accept-edits · Gemini 4 Neon · high
";

    #[test]
    fn parses_agy_tool_approval_selector_and_builds_card() {
        let panel = parse(APPROVAL_SCREEN).unwrap();
        assert_eq!(panel.detail, "echo EXAMPLE_OK");
        assert_eq!(panel.question, "Run this command?");
        assert_eq!(panel.selected, 0);
        assert_eq!(panel.options.len(), 4);
        assert_eq!(panel.options[0], "Yes, run command");
        assert_eq!(panel.options[3], "No, cancel");

        let record = json!({
            "agent": "agy",
            "run_id": "run-1",
            "conversation_id": "11111111-2222-3333-4444-555555555555",
            "run_identity_version": 1,
            "supervisor": {},
        });
        let q = card(&record, &panel).unwrap();
        assert_eq!(q["source"], SOURCE);
        assert_eq!(q["approval"], true);
        assert_eq!(q["approval_choices"], true);
        let opts = q["questions"][0]["options"].as_array().unwrap();
        assert_eq!(opts[0]["scope"], "once");
        assert_eq!(opts[1]["scope"], "broader");
        assert_eq!(opts[2]["scope"], "broader");
        assert_eq!(opts[3]["id"], "choice_3");
        assert_eq!(opts[3]["scope"], "once");
    }

    #[test]
    fn rejects_non_approval_screens() {
        assert!(parse("> Auto mode: edits & safe commands auto-approved").is_none());
    }
}
