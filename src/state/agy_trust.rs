//! Google Antigravity (`agy`) workspace trust prompt detector and TUI driver.
//!
//! Matches `agy`'s startup trust screen (`Do you trust the contents of this project?`
//! with `> Yes, I trust this folder` / `No, exit`) and drives it via `Up`/`Down` + `Enter`.
use super::*;
use sha2::{Digest, Sha256};

const ACCESSING: &str = "Accessing workspace:";
const TITLE: &str = "Do you trust the contents of this project?";
const LABELS: [&str; 2] = ["Yes, I trust this folder", "No, exit"];

pub(super) const SOURCE: &str = "agy_trust";

#[derive(Debug, PartialEq, Eq)]
struct Panel {
    folder: String,
    disclosure: String,
    selected: usize,
}

fn choice(row: &str, label: &str, selected: &mut Option<usize>, index: usize) -> bool {
    if let Some(shown) = row.strip_prefix("> ").or_else(|| row.strip_prefix("❯ ")) {
        shown.trim() == label && selected.replace(index).is_none()
    } else {
        row == label
    }
}

fn parse(screen: &str) -> Option<Panel> {
    let rows: Vec<&str> = screen.lines().map(str::trim).collect();
    let title_idx = rows.iter().position(|r| *r == TITLE)?;
    let access_idx = rows[..title_idx].iter().rposition(|r| *r == ACCESSING)?;
    let folder = rows[access_idx + 1..title_idx]
        .iter()
        .copied()
        .find(|r| !r.is_empty())?
        .to_owned();
    if !shown_path::absolute(&folder) {
        return None;
    }
    let after = &rows[title_idx + 1..];
    let mut selected = None;
    let opt0 = after
        .iter()
        .position(|row| choice(row, LABELS[0], &mut selected, 0))?;
    let opt1 = after.get(opt0 + 1)?;
    if !choice(opt1, LABELS[1], &mut selected, 1) {
        return None;
    }
    let selected = selected?;
    let has_nav = after[opt0 + 2..]
        .iter()
        .any(|row| row.contains("Navigate") && row.contains("Confirm"));
    if !has_nav {
        return None;
    }
    let disclosure = after[..opt0]
        .iter()
        .copied()
        .filter(|r| !r.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    Some(Panel {
        folder,
        disclosure,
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
    let launch_dir = string(record, "launch_dir");
    if !launch_dir.is_empty() && !shown_path::same(&panel.folder, launch_dir) {
        return None;
    }
    let identity = json!([
        record["run_id"],
        record["pane"],
        record["pid"],
        record["process_start"],
        panel.folder,
        panel.disclosure,
        LABELS
    ]);
    let hash = format!("{:x}", Sha256::digest(identity.to_string()));
    let body = if panel.disclosure.is_empty() {
        panel.folder.clone()
    } else {
        format!("{}\n\n{}", panel.folder, panel.disclosure)
    };
    let options: Vec<Value> = LABELS
        .iter()
        .enumerate()
        .map(|(i, label)| json!({"id": format!("trust_{i}"), "label": label}))
        .collect();
    Some(json!({
        "question_id": format!("agy-trust:{hash}"),
        "question_hash": hash,
        "tool_call_id": SOURCE,
        "agent_id": "main",
        "run_id": record["run_id"],
        "conversation_id": record["conversation_id"],
        "created_at": 0,
        "source": SOURCE,
        "can_answer": true,
        "answer_transport": "kimi_tui",
        "answer_unavailable_reason": "",
        "questions": [{
            "id": "trust",
            "header": "Folder trust",
            "question": TITLE,
            "body": body,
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
        return Err("Antigravity's folder trust request changed; nothing was sent".into());
    }
    Ok(())
}

pub(super) fn answer(record: &Value, question: &Value, answers: &Value) -> Result<()> {
    let chosen = match answers[0]["selected_option_ids"][0].as_str() {
        Some("trust_0") => 0,
        Some("trust_1") => 1,
        _ => return Err("Choose whether to trust this folder".into()),
    };
    kimi_tui_choice::answer(
        record,
        question,
        chosen,
        2,
        snapshot,
        |screen| !screen.trim().is_empty() && !screen.contains(TITLE),
        chosen == 1,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const TRUST_SCREEN: &str = "\
Accessing workspace:

/work/example

Do you trust the contents of this project?

Antigravity CLI requires permission to read, edit, and execute files here.

> Yes, I trust this folder
  No, exit

  ↑/↓ Navigate · enter Confirm
";

    #[test]
    fn parses_agy_trust_prompt_and_builds_card() {
        let panel = parse(TRUST_SCREEN).unwrap();
        assert_eq!(panel.folder, "/work/example");
        assert_eq!(panel.selected, 0);
        let record = json!({
            "agent": "agy",
            "run_id": "run-1",
            "run_identity_version": 1,
            "supervisor": {},
            "launch_dir": "/work/example",
        });
        let q = card(&record, &panel).unwrap();
        assert_eq!(q["source"], SOURCE);
        assert!(q["question_id"].as_str().unwrap().starts_with("agy-trust:"));
        assert_eq!(q["questions"][0]["options"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn rejects_incomplete_or_mismatched_trust_screen() {
        assert!(parse(TRUST_SCREEN.replace("No, exit", "Other").as_str()).is_none());
        assert!(parse(
            TRUST_SCREEN
                .replace("↑/↓ Navigate · enter Confirm", "")
                .as_str()
        )
        .is_none());
    }
}
