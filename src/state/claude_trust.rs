//! Claude's workspace trust prompt is shown before SessionStart. Preserve the
//! native disclosure and require a fresh, explicit choice for the pinned run.
//! The frame (rule, title, folder, guide, exact choices and hint) must match;
//! the disclosure is shown verbatim and is the identity by its words, so new
//! native wording stays visible.
//! On Windows the folder row is a drive path (`C:\Users\…`), compared with
//! the launch directory without case (`shown_path`).
use super::*;
use sha2::{Digest, Sha256};

const TITLE: &str = "Accessing workspace:";
const FOLDER_TITLE: &str = "Trust this folder?";
const FOLDER_WARNING: &str = "Files here can run code without asking.";
const PERMISSIONS_LINK: &str = "Learn more: https://code.claude.com/docs/en/permissions";
const HINT: &str = "Enter to confirm · Esc to cancel";
const GUIDE: &str = "Security guide";
const LINKED_GUIDE: &str = "Security guide: https://code.claude.com/docs/en/security";
const LABELS: [&str; 2] = ["No, exit", "Yes, I trust this folder"];

const REPO_TITLE: &str = "Trust this repository?";
const REPO_NOTE: &str = "This folder is part of the repository at:";
const REPO_WARNING: &str = "Saying yes trusts that whole repository, including anything added there later, and its settings can run commands.";
const REPO_LABELS: [&str; 2] = ["No, exit", "Yes, I trust this repository"];
const WORKTREE_LABELS: [&str; 2] = ["No, exit", "Yes, I trust this folder and its repository"];

struct Panel {
    repository: Option<String>,
    /// The rows between the title and the guide, verbatim: the folder and the
    /// disclosure. Claude drops the blank rows between them in a short terminal.
    rows: Vec<String>,
    selected: usize,
    // When the guide fixes the entire warning, rows must name only the folder.
    fixed_warning: Option<&'static str>,
}

// Only an exact, unabbreviated absolute path can be the grant.
fn root_path(path: &str) -> bool {
    path.starts_with('/') && path.len() > 1 && path.trim() == path
        && !path.chars().any(char::is_control) && !path.contains('…')
}

// Long repository disclosures frame every path row with a bar. Keep
// those breaks in the question. Never guess whether a break ate a space.
const FRAME: &str = "│ ";
fn root_rows(scope: &str) -> Option<Vec<String>> {
    if scope.len() > 4096 { return None; }
    if !scope.starts_with(FRAME) {
        return root_path(scope).then(|| vec![scope.to_owned()]);
    }
    let rows: Vec<_> = scope.split('\n').map(|row| {
        let part = row.strip_prefix(FRAME)?;
        (!part.is_empty() && !part.contains('…') && !part.chars().any(char::is_control))
            .then(|| part.to_owned())
    }).collect::<Option<_>>()?;
    (rows.len() <= 16 && rows[0].starts_with('/')).then_some(rows)
}

impl Panel {
    fn labels(&self) -> [&'static str; 2] {
        match (&self.repository, self.fixed_warning) {
            (None, _) => LABELS,
            (Some(_), None) => WORKTREE_LABELS,
            (Some(_), Some(_)) => REPO_LABELS,
        }
    }
}

/// Read the exact scope and affirmative label from the two native worktree
/// disclosures. The launch policy independently verifies the root with Git.
pub(crate) fn repository_choice(item: &Value, checkout: &str) -> Option<&'static str> {
    if item["question"] != "Trust this Git repository?" || !root_path(checkout) { return None; }
    let (_, body) = item["body"].as_str()?.split_once("\n\n")?;
    let (warning, scope) = body.rsplit_once("\n\n")?;
    if warning.is_empty() || warning.contains(REPO_NOTE) { return None; }
    let scope = scope.strip_prefix(REPO_NOTE)?.strip_prefix('\n')?;
    let (root, label) = if let Some(root) = scope.strip_suffix(REPO_WARNING).and_then(|s| s.strip_suffix('\n')) {
        (root, WORKTREE_LABELS[1])
    } else if warning == FOLDER_WARNING {
        (scope, REPO_LABELS[1])
    } else {
        return None;
    };
    shows(&root_rows(root)?, checkout).then_some(label)
}

fn normalized(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The last non-blank row before `end`.
fn previous(rows: &[&str], end: usize) -> Option<usize> {
    (0..end).rev().find(|&i| !rows[i].is_empty())
}

fn parse(screen: &str) -> Option<Panel> {
    let all: Vec<_> = screen.trim().lines().map(str::trim).collect();
    let divider = all.iter().position(|row| row.chars().count() >= 40 && row.chars().all(|c| c == '─'))?;
    if divider > 0 {
        // Already-running launchers can leave these exact notices above the
        // native panel. Never skip arbitrary output to find a quoted dialog.
        if !kimi_tui_choice::launcher_notices(&all[..divider], "claude") {
            let prelude = all[..divider].join(" ").split_whitespace().collect::<Vec<_>>().join(" ");
            let prompt = prelude.strip_prefix("hgs: Claude token is in the locked login keychain (ssh context); unlocking it password to unlock ")?;
            if !prompt.starts_with('/') || !prompt.ends_with("/Library/Keychains/login.keychain-db:") { return None; }
        }
    }
    let rows = all.get(divider..)?;
    // Rule, title, folder, guide, two options and the hint.
    if rows.len() < 7 || rows[0].chars().count() < 40 || !rows[0].chars().all(|c| c == '─') || !matches!(rows[1], TITLE | FOLDER_TITLE | REPO_TITLE) {
        return None;
    }
    // From the end: the hint, the two options and the guide. Claude Code 2.1.341
    // prints the hint in lowercase and drops the blank rows in a short terminal,
    // so any number of blank rows may stand between them.
    if !key_hint::same_hint(rows.last()?, HINT) { return None; }
    let second = previous(rows, rows.len() - 1).filter(|&i| i > 2)?;
    let first = second - 1;
    // Reject clipped panels, quoted dialogs and unknown native option variants.
    let mut selected = None;
    let labels = match rows[1] {
        REPO_TITLE => REPO_LABELS,
        TITLE if rows[second].strip_prefix("❯ ").unwrap_or(rows[second]) == WORKTREE_LABELS[1] => WORKTREE_LABELS,
        _ => LABELS,
    };
    for (i, expected) in labels.iter().enumerate() {
        let row = rows[first + i];
        let label = if let Some(label) = row.strip_prefix("❯ ") {
            if selected.replace(i).is_some() { return None; }
            label
        } else { row };
        if label != *expected { return None; }
    }
    let guide = previous(rows, first).filter(|&i| i > 1)?;
    if matches!(rows[1], FOLDER_TITLE | REPO_TITLE) {
        // Claude Code 2.1.353 shows the same warning with an inline link
        // or a separate permissions URL. Never combine this title with the
        // older guide. Keep the warning in the disclosure and its identity.
        let warning = match rows[guide] {
            PERMISSIONS_LINK => previous(rows, guide).filter(|&i| rows[i] == FOLDER_WARNING)?,
            "Files here can run code without asking. Learn more" => guide,
            _ => return None,
        };
        if warning <= 2 || rows[2..warning].iter().all(|row| row.is_empty()) { return None; }
        let mut path: Vec<String> = rows[2..warning].iter().map(|row| row.to_string()).collect();
        let mut repository = None;
        if rows[1] == REPO_TITLE {
            let start = path.iter().position(|row| !row.is_empty())?;
            let framed = path[start].starts_with(FRAME);
            let marker = if framed { "│ Opened from " } else { "Opened from " };
            let end = path.iter().position(|row| row.starts_with(marker))?;
            let root = path.get(start..end)?.join("\n");
            root_rows(&root)?;
            repository = Some(root);
            let opened = path[end].strip_prefix(marker)?;
            if opened.is_empty() { return None; }
            path[end] = opened.to_owned();
            path.drain(..end);
            if framed {
                for row in path.iter_mut().skip(1).take_while(|row| !row.is_empty()) {
                    *row = row.strip_prefix(FRAME)?.to_owned();
                }
            }
        }
        return Some(Panel { rows: path, repository, selected: selected?, fixed_warning: Some(FOLDER_WARNING) });
    }
    // Older Claude shows the Git scope AFTER the security guide.
    let mut repository = None;
    let guide = if labels == WORKTREE_LABELS {
        let note = rows[2..first].iter().position(|row| *row == REPO_NOTE)? + 2;
        let scope = rows.get(note + 1..first)?;
        let count = scope.iter().take_while(|row| row.starts_with(FRAME)).count().max(1);
        let root = scope.get(..count)?.join("\n");
        root_rows(&root)?;
        if normalized(&scope[count..].join(" ")) != REPO_WARNING { return None; }
        repository = Some(root);
        previous(rows, note).filter(|&i| i > 1)?
    } else {
        guide
    };
    if rows[2..guide].contains(&REPO_NOTE) { return None; }
    // The folder and at least one row of disclosure stand under the title.
    if rows[2..guide].iter().filter(|row| !row.is_empty()).count() < 2 { return None; }
    let mut disclosure: Vec<_> = rows[2..guide].iter().map(|row| row.to_string()).collect();
    // Claude Code 2.1.348 prints the guide URL on its own labeled row.
    if !matches!(rows[guide], GUIDE | LINKED_GUIDE) {
        // Claude Code 2.1.347 puts the guide directly after this warning.
        // Keep the warning in both the displayed disclosure and its identity.
        let warning = rows[guide].strip_suffix(GUIDE)?.strip_suffix(' ')?;
        if warning != "Files here can run code and change settings without asking." { return None; }
        disclosure.push(warning.to_owned());
    }
    Some(Panel { rows: disclosure, repository, selected: selected?, fixed_warning: None })
}

/// The disclosure, once the launch directory names the folder. The folder starts
/// at the first row under the title and is the shortest run of consecutive rows
/// that names the launch directory exactly. Every row after it is the
/// disclosure, which must not be empty.
fn disclosure(panel: &Panel, launch_dir: &str) -> Option<String> {
    let rows: Vec<&str> = panel.rows.iter().map(String::as_str).collect();
    let start = rows.iter().position(|row| !row.is_empty())?;
    let run = rows[start..].iter().take_while(|row| !row.is_empty()).count();
    let end = (1..=run).map(|len| start + len).find(|&end| shows(&panel.rows[start..end], launch_dir))?;
    let disclosure = rows[end..].join("\n").trim().to_owned();
    if let Some(warning) = panel.fixed_warning {
        return disclosure.is_empty().then(|| warning.to_owned());
    }
    (!disclosure.is_empty()).then_some(disclosure)
}

/// Whether the wrapped rows show exactly this folder. A wrap may drop the
/// spaces it breaks at; no other difference is accepted, except letter case
/// in a Windows drive path.
fn shows(rows: &[String], folder: &str) -> bool {
    let windows = shown_path::drive(folder);
    let mut rest = folder;
    for (i, row) in rows.iter().enumerate() {
        if i > 0 { rest = rest.trim_start_matches(' '); }
        let Some(after) = shown_path::strip_prefix(rest, row, windows) else { return false };
        rest = after;
    }
    rest.is_empty()
}

fn eligible(record: &Value) -> bool {
    string(record, "agent") == "claude"
        && record["run_identity_version"] == 1
        && record["supervisor"].is_object()
        && !string(record, "run_id").is_empty()
        && string(record, "conversation_id").is_empty()
        && string(record, "error").is_empty()
        && !pause_active(record)
        && record.get("session_end").is_none()
        && record["last_event_at"].as_f64().unwrap_or(0.) == 0.
        && record["input_pending_at"].as_f64().unwrap_or(0.) == 0.
}

fn card(record: &Value, panel: &Panel) -> Option<Value> {
    let folder = string(record, "launch_dir");
    let mut disclosure = disclosure(panel, folder)?;
    if !eligible(record) { return None; }
    let labels = panel.labels();
    let mut title = FOLDER_TITLE;
    if let Some(root) = &panel.repository {
        title = "Trust this Git repository?";
        disclosure.push_str(&format!("\n\n{REPO_NOTE}\n{root}"));
        if panel.fixed_warning.is_none() {
            disclosure.push('\n');
            disclosure.push_str(REPO_WARNING);
        }
    }
    // The same text is one request in a roomy and in a compact terminal: the
    // identity holds the disclosure with its whitespace collapsed.
    let mut identity = json!([
        record["run_id"], record["pane"], record["pid"], record["process_start"],
        record["expected_id"], folder, normalized(&disclosure), labels
    ]);
    if let Some(root) = &panel.repository {
        // Preserve spaces in paths even when disclosure wrapping is normalized.
        identity.as_array_mut()?.push(json!(root));
    }
    let hash = format!("{:x}", Sha256::digest(identity.to_string()));
    Some(json!({"question_id":format!("claude-trust:{hash}"),"question_hash":hash,
        "tool_call_id":"claude_folder_trust","agent_id":"main","run_id":record["run_id"],
        "conversation_id":record["conversation_id"],"created_at":0,"source":"claude_folder_trust",
        "can_answer":true,"answer_transport":"claude_tui","answer_unavailable_reason":"",
        "questions":[{"id":"trust","header":"Folder trust","question":title,
            "body":format!("{}\n\n{}",folder,disclosure),"multi_select":false,"allow_other":false,
            "options":labels.iter().enumerate().map(|(i,label)|json!({"id":format!("trust_{i}"),"label":label})).collect::<Vec<_>>()}]}))
}

/// The card this producer writes for `record` at `screen`, its startup panel:
/// the route the readers of these cards test with (zerus-63rru.60).
#[cfg(test)]
pub(super) fn produced(record: &Value, screen: &str) -> Option<Value> {
    card(record, &parse(screen)?)
}

fn snapshot(record: &Value, screen: &str) -> Option<(Value, usize)> {
    let panel = parse(screen)?;
    Some((card(record, &panel)?["question_hash"].clone(), panel.selected))
}

pub(super) fn current(record: &Value) -> Option<Value> {
    if !eligible(record) { return None; }
    let panel = parse(&kimi_tui_choice::capture(record).ok()?)?;
    if !process_alive(record) || !matches(record, panes_of(&live().ok()?, record)) { return None; }
    input::checked_terminal(record, false).ok()?;
    card(record, &panel)
}

pub(super) fn available(record: &Value, question: &Value) -> Result<()> {
    let record = kimi_tui_choice::identity(record)?;
    let screen = kimi_tui_choice::capture(&record)?;
    if snapshot(&record, &screen).map(|s| s.0) != Some(question["question_hash"].clone()) {
        return Err("Claude's folder trust request changed; nothing was sent".into());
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
        LABELS.len(),
        snapshot,
        acknowledged,
        chosen == 0,
    )
}

/// The panel is gone once neither its title nor its confirming binding shows
/// anywhere. A redraw caught halfway, in any letter case, still counts.
fn acknowledged(screen: &str) -> bool {
    !screen.trim().is_empty()
        && !screen.contains(TITLE)
        && !screen.contains(FOLDER_TITLE)
        && !screen.contains(REPO_TITLE)
        && !key_hint::shows(screen, "Enter to confirm")
}

#[cfg(test)]
mod tests {
    use super::*;
    const SCREEN: &str = include_str!("../../tests/fixtures/claude-folder-trust.txt");
    fn record() -> Value { json!({"agent":"claude","run_id":"run","run_identity_version":1,
        "supervisor":{},"launch_dir":"/work/example"}) }
    #[test]
    fn worktree_trust_binds_both_paths_warning_and_distinct_choice() {
        let old = include_str!("../../tests/fixtures/claude-repository-trust-2.1.346.txt");
        let new = include_str!("../../tests/fixtures/claude-repository-trust-2.1.353.txt");
        let linked = new.replace(" Learn more", &format!("\n {PERMISSIONS_LINK}"));
        for (screen, labels) in [(old, WORKTREE_LABELS), (new, REPO_LABELS), (linked.as_str(), REPO_LABELS)] {
            let question = produced(&record(), screen).unwrap();
            let item = &question["questions"][0];
            assert_eq!(repository_choice(item, "/work/main"), Some(labels[1]));
            assert_eq!(repository_choice(item, "/work/other"), None);
            assert_eq!(item["options"][1]["label"], labels[1]);
            assert_eq!(item["options"][1]["id"], "trust_1");
            assert!(!acknowledged(screen));
            let changed = screen.replace("/work/main", "/work/other");
            assert_ne!(question["question_hash"], produced(&record(), &changed).unwrap()["question_hash"]);
            let selected = screen.replace("❯ No, exit", "  No, exit").replace("  Yes, I trust", "❯ Yes, I trust");
            assert_eq!(snapshot(&record(), &selected), Some((question["question_hash"].clone(), 1)));
            for invalid in [
                screen.replace("/work/example", "/work/another"),
                screen.replace("/work/main", "relative"),
                screen.replace("/work/main", "/work/m…"),
                screen.replace("/work/main", "/work/main\n /second"),
                screen.replace(labels[1], LABELS[1]),
                screen.replace("No, exit", "Always trust"),
                screen.replace("enter to confirm", "enter to exit"),
            ] {
                assert!(produced(&record(), &invalid).is_none(), "{invalid}");
            }
        }
        assert!(produced(&record(), &old.replace("whole repository", "folder")).is_none());
        assert!(produced(&record(), &new.replace("Files here", "Scripts here")).is_none());
        assert!(produced(&record(), &new.replace("Opened from ", "")).is_none());
    }

    #[test]
    fn framed_roots_match_the_verified_checkout_across_native_wraps_only() {
        let old = include_str!("../../tests/fixtures/claude-repository-trust-2.1.346.txt");
        let new = include_str!("../../tests/fixtures/claude-repository-trust-2.1.353.txt");
        for (screen, label) in [(old, WORKTREE_LABELS[1]), (new, REPO_LABELS[1])] {
            let framed = screen.replace("/work/main", "│ /work/ma\n │ in\n │ with spaces")
                .replace("Opened from /work/example", "│ Opened from /work/ex\n │ ample");
            let question = produced(&record(), &framed).unwrap();
            let item = &question["questions"][0];
            assert_eq!(repository_choice(item, "/work/main with spaces"), Some(label));
            for other in ["/work/ma", "/work/main", "/work/main with spaces/other", "/work/maint with spaces"] {
                assert!(repository_choice(item, other).is_none());
            }
            let changed = framed.replace("│ in", "│ it");
            assert_ne!(snapshot(&record(), &framed), snapshot(&record(), &changed));
            for invalid in ["in", "│ …", "│", ""] {
                assert!(produced(&record(), &framed.replace("│ in", invalid)).is_none());
            }
            if screen == new {
                for invalid in ["Opened from ", "│ From ", "│ Opened from /other"] {
                    assert!(produced(&record(), &framed.replace("│ Opened from ", invalid)).is_none());
                }
            }
        }
    }

    // Claude Code 2.1.341 at 80 columns, in 24 rows and in 16 rows where Claude
    // drops the blank rows, with its lowercase key hint.
    const SCREEN_2_1_341: &str = include_str!("../../tests/fixtures/claude-folder-trust-2.1.341.txt");
    const COMPACT: &str = include_str!("../../tests/fixtures/claude-folder-trust-2.1.341-compact.txt");
    #[test]
    fn claude_2_1_341_roomy_and_compact_panels_are_the_reviewed_trust_question() {
        for screen in [SCREEN_2_1_341, COMPACT] {
            let panel = parse(screen).unwrap();
            assert_eq!(panel.selected, 0);
            let question = card(&record(), &panel).unwrap();
            assert_eq!(
                (question["source"].clone(), question["can_answer"].clone()),
                (json!("claude_folder_trust"), json!(true))
            );
            let body = string(&question["questions"][0], "body");
            assert!(body.starts_with("/work/example\n\nQuick safety check"), "{body}");
            let upper = screen
                .replace("enter to confirm", "Enter to confirm")
                .replace("esc to cancel", "Esc to cancel");
            assert_eq!(
                card(&record(), &parse(&upper).unwrap()).unwrap()["question_hash"],
                question["question_hash"]
            );
            let moved = screen
                .replace("❯ No, exit", "  No, exit")
                .replace("  Yes, I trust", "❯ Yes, I trust");
            assert_eq!(
                card(&record(), &parse(&moved).unwrap()).unwrap()["question_hash"],
                question["question_hash"]
            );
            for launch in ["/other", "/work/example/more"] {
                let mut other = record();
                other["launch_dir"] = json!(launch);
                assert!(card(&other, &panel).is_none(), "{launch}");
            }
            for invalid in [
                screen.replace("enter to confirm · esc to cancel", "enter to exit · esc to cancel"),
                screen.replace("enter to confirm · esc to cancel", "enter to confirm"),
                screen.replace("Security guide", "Security"),
                format!("{screen}\n> "),
            ] {
                assert!(parse(&invalid).is_none(), "{invalid}");
            }
        }
        assert!(parse(&SCREEN_2_1_341.replace("Accessing workspace:", "Accessing:")).is_none());
    }
    #[test]
    fn claude_2_1_347_keeps_the_inline_warning_in_the_reviewed_disclosure() {
        let warning = "Files here can run code and change settings without asking.";
        for screen in [SCREEN_2_1_341, COMPACT] {
            let inline = screen.replace(GUIDE, &format!("{warning} {GUIDE}"));
            let wrapped = screen.replace(GUIDE, &format!("{warning}\n {GUIDE}"));
            let card = produced(&record(), &inline).unwrap();
            assert!(string(&card["questions"][0], "body").ends_with(warning));
            assert_eq!(snapshot(&record(), &inline), snapshot(&record(), &wrapped));
            assert_ne!(snapshot(&record(), &inline), snapshot(&record(), screen));
            for invalid in [
                inline.replace(warning, "Unknown warning."),
                inline.replace(GUIDE, "Security"),
                inline.replace("Yes, I trust this folder", "Continue"),
                format!("Quoted text:\n{inline}"),
            ] {
                assert!(parse(&invalid).is_none());
            }
        }
    }

    #[test]
    fn claude_2_1_353_binds_the_exact_folder_and_keeps_the_native_warning() {
        let rule = "─".repeat(80);
        let full = format!(
            "{rule}\n Trust this folder?\n\n /work/example\n\n Files here can run code without asking.\n Learn more: https://code.claude.com/docs/en/permissions\n\n ❯ No, exit\n   Yes, I trust this folder\n\n enter to confirm · esc to cancel\n"
        );
        let inline = full.replace(&format!("\n {PERMISSIONS_LINK}"), " Learn more");
        let question = produced(&record(), &full).unwrap();
        assert_eq!(question["questions"][0]["body"], "/work/example\n\nFiles here can run code without asking.");
        assert_eq!(snapshot(&record(), &full), snapshot(&record(), &inline));
        let compact = inline.replace("\n\n", "\n").replace("/work/example", "/work/\n example");
        assert_eq!(snapshot(&record(), &full), snapshot(&record(), &compact));
        let moved = full.replace("❯ No, exit", "  No, exit").replace("  Yes, I trust", "❯ Yes, I trust");
        assert_eq!(snapshot(&record(), &moved), Some((question["question_hash"].clone(), 1)));
        assert!(!acknowledged("Trust this folder?"));
        for changed in [
            full.replace("/work/example", "/work/other"),
            full.replace("/work/example", "/work/example\n /other"),
            full.replace(PERMISSIONS_LINK, LINKED_GUIDE),
            full.replace("/permissions", "/security"),
            full.replace(FOLDER_TITLE, TITLE),
            full.replace("without asking.", "without asking?"),
            inline.replace("Learn more", "Learn"),
            inline.replace("enter to confirm", "enter to continue"),
            inline.replace("Yes, I trust this folder", "Allow all"),
            inline.replace("❯ No, exit", "  No, exit"),
            format!("Example output\n{full}"),
            format!("{full}\n❯ "),
        ] {
            assert!(produced(&record(), &changed).is_none(), "{changed}");
        }
    }

    #[test]
    fn claude_2_1_348_linked_guide_keeps_the_warning_and_exact_folder() {
        let warning = "Files here can run code and change settings without asking.";
        for screen in [SCREEN_2_1_341, COMPACT] {
            let linked = screen.replace(GUIDE, &format!("{warning}\n {LINKED_GUIDE}"));
            let question = produced(&record(), &linked).unwrap();
            assert_eq!(snapshot(&record(), &linked).unwrap().1, 0);
            assert!(string(&question["questions"][0], "body").ends_with(warning));
            assert_ne!(snapshot(&record(), screen), snapshot(&record(), &linked));
            let mut other = record();
            other["launch_dir"] = json!("/other");
            assert!(produced(&other, &linked).is_none());
            for invalid in [
                linked.replace("code.claude.com", "example.invalid"),
                linked.replace("/security", "/secur"),
                linked.replace("Yes, I trust this folder", "Continue"),
                format!("{linked}\n> "),
            ] {
                assert!(parse(&invalid).is_none());
            }
        }
    }

    #[test]
    fn blank_rows_do_not_change_the_request() {
        let hash = |screen: &str| {
            card(&record(), &parse(screen).unwrap()).unwrap()["question_hash"].clone()
        };
        let compact = SCREEN
            .lines()
            .filter(|line| !line.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(hash(&compact), hash(SCREEN));
        assert_ne!(hash(&SCREEN.replace("17 tool", "18 tool")), hash(SCREEN));
    }
    #[test]
    fn compact_layout_keeps_a_wrapped_folder_whole() {
        let mut record = record();
        record["launch_dir"] = json!("/work/my example");
        for shown in ["/work/my\n example", "/work/\n my example", "/wo\n rk/my\n example"] {
            let screen = COMPACT.replace(" /work/example", &format!(" {shown}"));
            let question = card(&record, &parse(&screen).unwrap()).unwrap();
            let body = string(&question["questions"][0], "body");
            assert!(body.starts_with("/work/my example\n\nQuick safety check"), "{shown}: {body}");
            let mut other = record.clone();
            other["launch_dir"] = json!("/work/example");
            assert!(card(&other, &parse(&screen).unwrap()).is_none(), "{shown}");
        }
        for shown in ["/work/my ex ample", "/work/my\n\n example", "/work/my\n example more"] {
            let screen = COMPACT.replace(" /work/example", &format!(" {shown}"));
            assert!(
                parse(&screen).and_then(|panel| card(&record, &panel)).is_none(),
                "{shown}"
            );
        }
    }
    #[test]
    fn a_short_panel_is_read_and_a_clipped_one_is_not() {
        let rule = "─".repeat(72);
        let short = format!(
            "{rule}\n Accessing workspace:\n\n /work/example\n\n Quick safety check: is this a project you trust?\n\n Security guide\n\n ❯ No, exit\n   Yes, I trust this folder\n\n enter to confirm · esc to cancel\n"
        );
        assert!(card(&record(), &parse(&short).unwrap()).is_some());
        let no_disclosure = format!(
            "{rule}\n Accessing workspace:\n /work/example\n Security guide\n\n ❯ No, exit\n   Yes, I trust this folder\n\n enter to confirm · esc to cancel\n"
        );
        assert!(parse(&no_disclosure).is_none());
        assert!(parse(&COMPACT.replace(" Accessing workspace:\n", "")).is_none());
    }
    #[test]
    fn a_lowercase_footer_still_on_screen_is_not_acknowledged() {
        assert!(!acknowledged(SCREEN_2_1_341));
        assert!(!acknowledged(COMPACT));
        assert!(!acknowledged(" enter to confirm · esc to cancel"));
        // Caught half-drawn: the first binding alone still means the panel is up.
        assert!(!acknowledged(" enter to confirm"));
        assert!(!acknowledged("Enter to confirm"));
        assert!(acknowledged("Welcome to Claude Code v2.1.341\n\n❯ for shortcuts"));
    }
    #[test]
    fn native_panel_preserves_permissions_and_needs_explicit_choice() {
        let panel = parse(SCREEN).unwrap();
        assert_eq!(panel.selected, 0);
        let question = card(&record(), &panel).unwrap();
        assert!(string(&question["questions"][0], "body").contains("17 tool permissions"));
        assert!(string(&question["questions"][0], "body").contains("and 9 more"));
        assert!(question["questions"][0]["options"][0].get("selected").is_none());
        let simple = SCREEN.split(" ⚠").next().unwrap().to_owned() + " Security guide\n\n ❯ No, exit\n   Yes, I trust this folder\n\n Enter to confirm · Esc to cancel\n";
        assert!(parse(&simple).is_some());
        for invalid in [SCREEN.replace(HINT,"Enter to confirm"), SCREEN.replace("Yes, I trust", "❯ Yes, I trust"),
            SCREEN.replace("Security guide", ""), SCREEN.replace("No, exit","No, continue without these permissions"),
            format!("Previous agent said:\n{SCREEN}"), format!("{SCREEN}\n> "),
            SCREEN.split(" Quick safety").next().unwrap().to_owned()+"\n\n\n\n\n\n Security guide\n\n ❯ No, exit\n   Yes, I trust this folder\n\n Enter to confirm · Esc to cancel\n"] {
            assert!(parse(&invalid).is_none());
        }
    }
    #[test]
    fn unfamiliar_disclosure_is_shown_verbatim() {
        let original = card(&record(), &parse(SCREEN).unwrap()).unwrap();
        for screen in [SCREEN.replace("Only proceed if you trust this configuration.", "Only proceed…"),
            SCREEN.replace("Claude Code'll be able to read, edit, and execute files here.", "Claude Code can also run project hooks here.")] {
            let panel = parse(&screen).unwrap();
            let question = card(&record(), &panel).unwrap();
            assert_eq!(
                question["questions"][0]["body"],
                format!("/work/example\n\n{}", disclosure(&panel, "/work/example").unwrap())
            );
            assert!(question["can_answer"].as_bool().unwrap());
            assert_ne!(question["question_hash"], original["question_hash"]);
        }
    }
    #[test]
    fn legacy_keychain_prelude_does_not_hide_the_native_trust_panel() {
        let prefix = "hgs: Claude token is in the locked login keychain (ssh context); unlocking it\npassword to unlock /Users/test/Library/Keychains/login.keychain-db: \n\n";
        let original = card(&record(), &parse(SCREEN).unwrap()).unwrap();
        let prefixed = card(&record(), &parse(&format!("{prefix}{SCREEN}")).unwrap()).unwrap();
        assert_eq!(original["question_hash"], prefixed["question_hash"]);
        assert!(parse(&format!("{prefix}unrelated command output\n{SCREEN}")).is_none());
        assert!(parse(&format!("{prefix}{SCREEN}\nAnother question")).is_none());
    }
    #[test]
    fn bitwarden_launch_notices_preserve_the_exact_native_question() {
        let original = card(&record(), &parse(SCREEN).unwrap()).unwrap();
        for prefix in [
            "Bitwarden master password:\nunlock: SOPS_AGE_KEY loaded for this session.\nrun_claude: secrets unlocked → launching claude\n\n",
            "? Master password: [hidden]\nunlock: SOPS_AGE_KEY loaded for this session.\nrun_claude: secrets unlocked → launching claude\n\n",
            "run_claude: SOPS_AGE_KEY already set — reusing it.\nrun_claude: secrets unlocked → launching claude\n\n",
        ] {
            let screen = format!("{prefix}{SCREEN}");
            let question = card(&record(), &parse(&screen).unwrap()).unwrap();
            assert_eq!(original, question);
            for invalid in [
                format!("Previous agent said:\n{screen}"),
                format!("{prefix}unrelated command output\n{SCREEN}"),
                format!("{screen}\nAnother question"),
                screen.replace("launching claude", "launching codex"),
                screen.replace("secrets unlocked", "secrets unavailable"),
                screen.replace(HINT, "Enter to confirm"),
            ] {
                assert!(parse(&invalid).is_none());
            }
        }
    }
    #[test]
    fn long_folder_wrapped_by_claude_still_names_exactly_the_launch_directory() {
        let original = card(&record(), &parse(SCREEN).unwrap()).unwrap();
        for (launch, shown) in [("/work/example", " /work/exam\n ple"), ("/work/example", " /work/\n example"),
                                ("/work/my example", " /work/my\n example"), ("/work/example", " /wo\n rk/exa\n mple")] {
            let screen = SCREEN.replace(" /work/example\n", &format!("{shown}\n"));
            let mut record = record(); record["launch_dir"] = json!(launch);
            let question = card(&record, &parse(&screen).unwrap()).unwrap();
            assert_eq!(question["questions"][0]["body"].as_str().unwrap().split("\n\n").next(), Some(launch));
            if launch == "/work/example" { assert_eq!(question["question_hash"], original["question_hash"]); }
        }
        for shown in [" /work/exam\n pl", " /work/exam\n plex", " /work/ex ample", " /work/exam\n\n ple"] {
            let screen = SCREEN.replace(" /work/example\n", &format!("{shown}\n"));
            assert!(parse(&screen).and_then(|panel| card(&record(), &panel)).is_none(), "{shown}");
        }
    }
    // Claude Code 2.1.296 under bundled ConPTY (spike S3), in the normal-screen
    // layout; the account folder is the synthetic user01.
    const WINDOWS: &str = include_str!("../../tests/fixtures/claude-folder-trust-windows.txt");
    const WINDOWS_DIR: &str = r"C:\Users\user01\zerus-dev\p2\s3\homes\claude-trust\work";
    #[test]
    fn windows_drive_folder_names_the_launch_directory_in_any_case() {
        let mut record = record();
        record["launch_dir"] = json!(WINDOWS_DIR);
        let panel = parse(WINDOWS).unwrap();
        assert_eq!(panel.selected, 0);
        let question = card(&record, &panel).unwrap();
        let body = string(&question["questions"][0], "body");
        assert!(body.starts_with(&format!("{WINDOWS_DIR}\n\nQuick safety check")), "{body}");
        assert!(body.contains("4 tool permissions"));
        // Windows names ignore case; the identity keeps the exact launch directory.
        let mut other_case = record.clone();
        other_case["launch_dir"] = json!(WINDOWS_DIR.to_lowercase());
        assert!(card(&other_case, &panel).is_some());
        let wrapped = WINDOWS.replace(r" C:\Users\user01\zerus-dev\p2", " c:\\users\\USER01\\zerus-dev\n \\p2");
        assert_eq!(card(&record, &parse(&wrapped).unwrap()).unwrap()["question_hash"], question["question_hash"]);
        for launch in [r"C:\Users\user01\zerus-dev\p2\s3\homes\claude-trust\work2", r"D:\Users\user01\zerus-dev\p2\s3\homes\claude-trust\work", "/work/example"] {
            record["launch_dir"] = json!(launch);
            assert!(card(&record, &panel).is_none(), "{launch}");
        }
        for shown in [r" \\server\share\work", r" ~\zerus-dev\p2\s3\homes\claude-trust\work", " /c/Users/example/work"] {
            assert!(parse(&WINDOWS.replace(&format!(" {WINDOWS_DIR}"), shown)).and_then(|panel| card(&other_case, &panel)).is_none(), "{shown}");
        }
        // A Unix folder still needs its exact letters.
        assert!(card(&json!({"agent":"claude","run_id":"run","run_identity_version":1,"supervisor":{},"launch_dir":"/Work/Example"}),
            &parse(SCREEN).unwrap()).is_none());
    }
    #[test]
    fn binds_folder_run_and_disclosure_independently_of_highlight() {
        let record = record();
        let hash = card(&record,&parse(SCREEN).unwrap()).unwrap()["question_hash"].clone();
        let changed = SCREEN.replace("❯ No, exit", "  No, exit").replace("  Yes, I trust", "❯ Yes, I trust");
        assert_eq!(hash, card(&record,&parse(&changed).unwrap()).unwrap()["question_hash"]);
        assert_ne!(hash, card(&record,&parse(&SCREEN.replace("17 tool", "18 tool")).unwrap()).unwrap()["question_hash"]);
        assert!(card(&record,&parse(&SCREEN.replace("/work/example", "/other")).unwrap()).is_none());
        let mut active = record; active["conversation_id"] = json!("started");
        assert!(card(&active,&parse(SCREEN).unwrap()).is_none());
    }
}
