//! Codex's startup trust panel precedes SessionStart and has no conversation ID.
//! Only a complete panel in a supervised startup run can be answered. Its path
//! and full permission disclosure are part of the identity, never an implicit approval.
//! The frame (title, folder, exact choices and hint) must match; the disclosure
//! between them is shown verbatim, so a new native note cannot hide the request.
//! On Windows the folder is a drive path compared without case (`shown_path`),
//! and Codex 0.162 adds its Git root note with the root lower-cased even when
//! the folder is that root: there a note naming the folder names no other root.
//! A root in another form than the folder (`/c/…` for a drive folder) is
//! unfamiliar text, so the panel keeps only the native wording.
//! A long folder wraps without a marker: Codex 0.167 breaks a generated
//! member's 89-character worktree at 76 columns of an 80-column pane and
//! starts the rest on the next row. The folder is every row up to the first
//! blank one, joined as wrapped, within FOLDER_ROWS and FOLDER_BYTES; a
//! wrapped folder is accepted only when it is exactly the session's.
use super::*;
use sha2::{Digest, Sha256};

const TITLE: &str = "Folder access";
#[cfg(test)]
const HINT: &str = "enter continue · esc quit";
const EXPLANATION: &str = "Trust this folder? Codex can read, edit, and run files here, subject to your permission settings. Folder settings can run code automatically, even without a model request. Continue only if you trust these files. Your trust decision will be saved.";
const GIT_ROOT: &str = "Note: You’re in a subdirectory of a Git project. Trusting will apply to the repository root:";
const LABELS: [&str; 2] = ["Trust and continue", "Quit"];
const DESCRIPTIONS: [&str; 2] = ["Trust this folder and remember the decision.", "Exit without trusting this folder."];
const FOLDER_ROWS: usize = 8;
const FOLDER_BYTES: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cancel {
    Quit,
    Overview,
}
impl Cancel {
    // Ctrl+C is a separate shortcut in newer Codex releases. It neither
    // changes the Back option into Quit nor authorizes sending Ctrl+C.
    fn from_hint(row: &str) -> Option<Self> {
        if row.contains('…') || row.split('·').any(|part| part.trim().is_empty()) {
            return None;
        }
        let hint = key_hint::parse(row)?;
        let enter = ("enter", "continue");
        let back = ("esc", "back");
        if hint.matches_exactly(&[enter, ("esc", "quit")]) {
            Some(Self::Quit)
        } else if hint.matches_exactly(&[enter, back])
            || hint.matches_exactly(&[enter, back, ("ctrl+c", "quit")])
        {
            Some(Self::Overview)
        } else {
            None
        }
    }
    fn labels(self) -> [&'static str; 2] {
        match self {
            Self::Quit => LABELS,
            Self::Overview => ["Trust and continue", "Back to Agent Command Center"],
        }
    }
    fn description(self, repository: bool) -> &'static str {
        match (self, repository) {
            (Self::Quit, false) => DESCRIPTIONS[1],
            (Self::Quit, true) => "Exit without trusting this repository.",
            (Self::Overview, _) => "Return to Agent Command Center without trusting or opening this folder.",
        }
    }
}

struct Panel {
    folder: String,
    // The rows the folder was shown on; more than one is a wrapped folder.
    folder_rows: usize,
    disclosure: String,
    // Codex trusts this repository root instead of the launch folder.
    root: Option<String>,
    // Every paragraph is reviewed native text, so our paraphrases are accurate.
    known: bool,
    selected: usize,
    cancel: Cancel,
}

fn words(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn parse(screen: &str) -> Option<Panel> {
    let rows: Vec<_> = screen.trim().lines().map(str::trim).collect();
    let filled: Vec<_> = (0..rows.len()).filter(|&i| !rows[i].is_empty()).collect();
    if filled.len()<6 || rows[0]!=TITLE || !shown_path::absolute(rows[1]) {
        return None;
    }
    // Each reviewed cancel action has its own exact label/footer pair. In
    // 0.167 Back leaves the process running; it is not the older Quit action.
    let cancel = Cancel::from_hint(rows.last()?)?;
    let options=filled.len()-3;
    // The folder ends at its first blank row, before any choice.
    let end=1+rows[1..].iter().position(|row| row.is_empty())?;
    if end-1>FOLDER_ROWS || end>=filled[options] {return None;}
    let folder=rows[1..end].concat();
    if folder.len()>FOLDER_BYTES {return None;}
    let mut selected=None;
    for i in 0..2 {
        let row=rows[filled[options+i]];
        let label=if let Some(label)=row.strip_prefix("› ") {
            if selected.replace(i).is_some(){return None;} label
        } else {row};
        if label!=format!("{}. {}",i+1,cancel.labels()[i]) {return None;}
    }
    // Wrapped rows are rejoined per paragraph; a clipped disclosure is incomplete.
    let paragraphs: Vec<_> = rows[end..filled[options]].split(|r| r.is_empty()).filter(|p| !p.is_empty()).collect();
    if paragraphs.is_empty() || paragraphs.concat().iter().any(|r| r.contains('…')) {return None;}
    // The root has the folder's own form: a Unix path, or a Windows drive path.
    let windows=shown_path::drive(rows[1]);
    let note = |p: &[&str]| {
        let start = p.iter().position(|row| if windows { shown_path::drive(row) } else { row.starts_with('/') })?;
        let (text, rows) = p.split_at(start);
        if words(&text.join(" ")) != GIT_ROOT || rows.len() > FOLDER_ROWS {
            return None;
        }
        let path = rows.concat();
        // A wrapped root must be a complete path component prefix of the
        // folder. Never turn an extra line of disclosure into a guessed path.
        if rows.len() > 1 && !shown_path::strip_prefix(&folder, &path, windows)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(if windows { '\\' } else { '/' }))
        {
            return None;
        }
        Some((path, text.join(" ")))
    };
    let mut disclosure = Vec::new();
    let (mut root, mut noted, mut explained, mut known)=(None, false, false, true);
    for p in &paragraphs {
        if !explained && words(&p.join(" "))==EXPLANATION {explained=true;}
        else if let Some((path, text))=note(p).filter(|_| !noted) {
            noted=true;
            disclosure.push(format!("{text} {path}"));
            // Only Windows Codex names the folder itself (lower-cased) as root.
            if !(windows && shown_path::same(&path, &folder)) {root=Some(path);}
            continue;
        }
        else {known=false;}
        disclosure.push(p.join(" "));
    }
    let disclosure=disclosure.join("\n\n");
    Some(Panel{folder,folder_rows:end-1,disclosure,root,known:known&&explained,selected:selected?,cancel})
}

// Unreviewed text keeps the native labels and verbatim disclosure only.
fn wording(panel: &Panel) -> (&'static str, [String; 2]) {
    match (&panel.root, panel.known) {
        (_, false) => ("Allow Codex folder access?", [String::new(), String::new()]),
        (None, true) => ("Trust this folder?", [DESCRIPTIONS[0].into(), panel.cancel.description(false).into()]),
        (Some(root), true) => ("Trust this Git repository?", [
            format!("Trust the repository root {root} and remember the decision."),
            panel.cancel.description(true).into(),
        ]),
    }
}

fn eligible(record: &Value) -> bool {
    string(record, "agent") == "codex"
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
    let launch = string(record, "launch_dir");
    let shown = if panel.folder_rows == 1 {
        shown_path::same(&panel.folder, launch)
    } else {
        panel.folder == launch
    };
    if !eligible(record) || !shown {
        return None;
    }
    let (question, descriptions) = wording(panel);
    let hash = format!(
        "{:x}",
        Sha256::digest(
            json!([
                record["run_id"],
                record["pane"],
                record["pid"],
                record["process_start"],
                record["expected_id"],
                panel.folder,
                panel.disclosure,
                panel.cancel.labels(),
                descriptions
            ])
            .to_string()
        )
    );
    Some(
        json!({"question_id":format!("codex-trust:{hash}"),"question_hash":hash,
        "tool_call_id":"codex_folder_trust","agent_id":"main","run_id":record["run_id"],
        "conversation_id":record["conversation_id"],"created_at":0,"source":"codex_folder_trust",
        "can_answer":true,"answer_transport":"codex_tui","answer_unavailable_reason":"",
        "questions":[{"id":"trust","header":"Folder trust","question":question,
            "body":format!("{}\n\n{}",panel.folder,panel.disclosure),"multi_select":false,"allow_other":false,
            "options":panel.cancel.labels().iter().enumerate().map(|(i,label)|json!({"id":format!("trust_{i}"),"label":label,"description":descriptions[i]})).collect::<Vec<_>>()}]}),
    )
}

/// The card this producer writes for `record` at `screen`, its startup panel:
/// the route the readers of these cards test with (zerus-63rru.60).
#[cfg(test)]
pub(super) fn produced(record: &Value, screen: &str) -> Option<Value> {
    card(record, &parse(screen)?)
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
        return Err("Codex's folder trust request changed; nothing was sent".into());
    }
    Ok(())
}

// A redraw can leave just the shortcut row on screen. Check the same
// bindings here even when the remaining footer is no longer complete.
fn settled(screen: &str) -> bool {
    !screen.trim().is_empty() && !screen.contains(TITLE)
        && !key_hint::shows(screen, "enter continue · esc back")
        && !key_hint::shows(screen, "enter continue · esc quit")
        && !screen.lines().any(|row| key_hint::parse(row).is_some_and(|hint| {
            hint.binds("enter", "continue") && (hint.binds("esc", "back") || hint.binds("esc", "quit"))
        }))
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
        settled,
        // The navigator rechecks the hash, including these exact labels,
        // before every key. Back must observe the SAME live process afterward.
        chosen == 1 && question["questions"][0]["options"][1]["label"] == "Quit",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    const SCREEN: &str = include_str!("../../tests/fixtures/codex-folder-trust.txt");
    const GIT_ROOT_SCREEN: &str = include_str!("../../tests/fixtures/codex-folder-trust-git-root.txt");
    const OVERVIEW: &str = include_str!("../../tests/fixtures/codex-folder-trust-0167.txt");
    const OVERVIEW_GIT: &str = include_str!("../../tests/fixtures/codex-folder-trust-git-root-0167.txt");
    fn record() -> Value {
        json!({"agent":"codex","run_id":"run","run_identity_version":1,"supervisor":{},"launch_dir":"/work/example"})
    }
    #[test]
    fn complete_native_panel_only() {
        assert_eq!(parse(SCREEN).unwrap().selected,0);
        let bare=SCREEN.lines().filter(|row|!row.starts_with("  Trust this")&&!row.starts_with("  settings.")&&!row.starts_with("  Continue only")).collect::<Vec<_>>().join("\n");
        for invalid in [SCREEN.replace(HINT,"enter continue"),SCREEN.replace("  2. Quit","› 2. Quit"),
            SCREEN.replace("Your trust decision will be saved.","…"),format!("Agent said:\n{SCREEN}"),format!("{SCREEN}\n› composer"),format!("{SCREEN}\n›"),format!("{SCREEN}\n› Ask Codex to do anything"),
            SCREEN.replace("  2. Quit","  2. Quit\n  3. Trust parent"),bare] {
            assert!(parse(&invalid).is_none());
        }
    }
    #[test]
    fn overview_cancel_is_a_distinct_complete_native_choice() {
        let panel = parse(OVERVIEW).unwrap();
        assert_eq!((panel.cancel, panel.selected, panel.known), (Cancel::Overview, 0, true));
        let question = card(&record(), &panel).unwrap();
        assert_eq!(question["questions"][0]["options"][1]["label"], "Back to Agent Command Center");
        assert_eq!(question["questions"][0]["options"][1]["description"],
            "Return to Agent Command Center without trusting or opening this folder.");
        // Same disclosure/wrapping with the old action still has a distinct
        // identity. Neither saved choice may be applied to the other panel.
        let old = OVERVIEW.replace("Back to Agent Command Center", "Quit").replace("esc back", "esc quit");
        assert_ne!(snapshot(&record(), OVERVIEW).unwrap().0, snapshot(&record(), &old).unwrap().0);
        // Unknown disclosures have no Zerus descriptions. The labels must
        // still bind which cancel action an explicit answer can take.
        let unknown = |screen: &str| screen.replace("Your trust decision will be saved.", "New native disclosure.");
        assert_ne!(snapshot(&record(), &unknown(OVERVIEW)).unwrap().0, snapshot(&record(), &unknown(&old)).unwrap().0);
        let selected = OVERVIEW.replace("› 1.", "  1.").replace("  2. Back", "› 2. Back");
        assert_eq!(snapshot(&record(), &selected), Some((question["question_hash"].clone(), 1)));
        for bad in [OVERVIEW.replace("esc back", "esc quit"), OVERVIEW.replace("Back to Agent Command Center", "Quit"),
            OVERVIEW.replace("Back to Agent Command Center", "Keep current directory"), OVERVIEW.replace("esc back", "esc cancel"),
            OVERVIEW.replace("  2. Back", "› 2. Back"), OVERVIEW.replace("will be saved.", "…"),
            format!("Quoted dialog:\n{OVERVIEW}"), format!("{OVERVIEW}\n› composer"),
            OVERVIEW.replace("  enter continue", "  3. Trust parent\n  enter continue")] {
            assert!(parse(&bad).is_none(), "{bad}");
        }
    }
    #[test]
    fn folder_access_reads_shortcuts_without_changing_the_back_choice() {
        for (screen, captured, launch) in [
            (OVERVIEW, include_str!("../../tests/fixtures/codex-folder-trust-0174.txt"), "/work/example"),
            (OVERVIEW_GIT, include_str!("../../tests/fixtures/codex-folder-trust-git-root-0174.txt"), "/work/repository/subdir"),
        ] {
            let mut record = record();
            record["launch_dir"] = json!(launch);
            let original = produced(&record, screen).unwrap();
            // The narrower 0.174 disclosure and the separate Ctrl+C shortcut
            // leave the Back choice and its question identity intact.
            assert_eq!(produced(&record, captured).unwrap(), original);
            assert!(!settled(captured));
            assert!(!settled(&captured.replace(TITLE, "Trust this folder?")));
            for footer in [
                "enter continue · esc back · ^c quit",
                "enter continue · esc back · ⌃c quit", // Codex 0.178 on macOS
                "Ctrl+C to quit · Escape to back · Return to continue",
            ] {
                let updated = screen.replace("enter continue · esc back", footer);
                assert_eq!(produced(&record, &updated).unwrap(), original);
                assert!(!settled(footer));
                assert!(!settled(&updated));
            }
        }
        assert!(settled("Agent command center"));
        for footer in [
            "enter continue · esc quit · ^c quit", "enter continue · esc back · ^d quit",
            "enter continue · esc back · ⌃d quit", "enter continue · esc back · ⌃c confirm",
            "enter continue · esc back · ⌘c quit", "enter continue · esc back · ⌃c quit…",
            "enter continue · esc back · enter quit", "enter continue · esc back · esc back",
            "enter continue · esc back · ^c", "enter continue · esc back ·",
            "enter continue · esc back · ^c quit…", "enter/space continue · esc back",
            "enter quit · esc back · ^c quit", "enter continue · ^c quit",
        ] {
            assert!(parse(&OVERVIEW.replace("enter continue · esc back", footer)).is_none(), "{footer}");
        }
    }
    #[test]
    fn wrapped_root_keeps_the_same_disclosure_only_for_a_complete_ancestor() {
        let record = member("/work/repository/subdir");
        let wrap = |end: &str| OVERVIEW_GIT.replace("/work/repository\n", &format!("/work/repo\n  {end}\n"));
        let original = produced(&record, OVERVIEW_GIT).unwrap();
        assert_eq!(produced(&record, &wrap("sitory")).unwrap(), original);
        for end in ["sitor", "sitory-extra", "unknown note"] {
            let other = produced(&record, &wrap(end)).unwrap();
            assert_ne!(other["question_hash"], original["question_hash"]);
            assert_eq!(other["questions"][0]["question"], "Allow Codex folder access?");
        }
    }
    #[test]
    fn overview_git_and_windows_forms_keep_the_original_path_checks() {
        let mut record = record();
        record["launch_dir"] = json!("/work/repository/subdir");
        let panel = parse(OVERVIEW_GIT).unwrap();
        let question = card(&record, &panel).unwrap();
        assert_eq!(panel.root.as_deref(), Some("/work/repository"));
        assert_eq!(question["questions"][0]["question"], "Trust this Git repository?");
        assert!(question["questions"][0]["options"][0]["description"].as_str().unwrap().contains("/work/repository"));
        assert!(!question["questions"][0]["options"][1]["description"].as_str().unwrap().contains("Exit"));
        // Synthetic 0.167 label/footer variants of the real ConPTY fixtures.
        // This exercises drive/root/case guards, not a new Windows capture.
        for screen in [WINDOWS, WINDOWS_GIT_ROOT] {
            let screen = screen.replace("2. Quit", "2. Back to Agent Command Center").replace("esc quit", "esc back");
            let panel = parse(&screen).unwrap();
            assert_eq!(panel.cancel, Cancel::Overview);
            assert!(panel.known);
            assert!(card(&windows_record(&panel.folder.to_uppercase()), &panel).is_some());
            assert!(card(&windows_record(r"D:\other"), &panel).is_none());
            assert!(card(&record, &panel).is_none());
        }
    }
    #[test]
    fn git_root_note_names_the_repository_root() {
        let panel=parse(GIT_ROOT_SCREEN).unwrap();
        assert_eq!(panel.root.as_deref(),Some("/work/repository"));
        let question=card(&record(),&panel).unwrap();
        let body=question["questions"][0]["body"].as_str().unwrap();
        assert!(body.starts_with("/work/example\n\nNote: You’re in a subdirectory of a Git project. Trusting will apply to the repository root: /work/repository\n\nTrust this folder?"));
        assert_eq!(question["questions"][0]["question"],"Trust this Git repository?");
        assert!(question["questions"][0]["options"][0]["description"].as_str().unwrap().contains("/work/repository"));
        assert_ne!(question["question_hash"],card(&record(),&parse(SCREEN).unwrap()).unwrap()["question_hash"]);
        let other=parse(&GIT_ROOT_SCREEN.replace("/work/repository","/work/other")).unwrap();
        assert_ne!(question["question_hash"],card(&record(),&other).unwrap()["question_hash"]);
    }
    #[test]
    fn unfamiliar_text_is_shown_verbatim_with_native_labels_only() {
        let extra=SCREEN.replace("\n  Trust this folder?","\n  Note: A newer Codex explains\n  something else.\n\n  Trust this folder?");
        let reworded=SCREEN.replace("Your trust decision will be saved.","Your decision will be remembered.");
        for screen in [extra,reworded] {
            let panel=parse(&screen).unwrap();
            let question=card(&record(),&panel).unwrap();
            let native=&question["questions"][0];
            assert_eq!(native["question"],"Allow Codex folder access?");
            assert_eq!(native["body"],format!("/work/example\n\n{}",panel.disclosure));
            assert!(native["options"].as_array().unwrap().iter().all(|option|option["description"]==""));
            assert_eq!(native["options"][0]["label"],"Trust and continue");
            assert!(question["can_answer"].as_bool().unwrap());
            assert_ne!(question["question_hash"],card(&record(),&parse(SCREEN).unwrap()).unwrap()["question_hash"]);
        }
        let panel=parse(&SCREEN.replace("\n  Trust this folder?","\n  Note: A newer Codex explains\n  something else.\n\n  Trust this folder?")).unwrap();
        assert!(panel.disclosure.starts_with("Note: A newer Codex explains something else.\n\nTrust this folder?"));
    }
    // Codex 0.162.0 under bundled ConPTY (spike S3); the account folder is the
    // synthetic user01. Codex adds its Git root note, lower-cased, even when
    // the folder is the repository root.
    const WINDOWS: &str = include_str!("../../tests/fixtures/codex-folder-trust-windows.txt");
    const WINDOWS_GIT_ROOT: &str = include_str!("../../tests/fixtures/codex-folder-trust-git-root-windows.txt");
    const WINDOWS_DIR: &str = r"C:\Users\user01\zerus-dev\p2\s3\homes\codex-trust\work";
    fn windows_record(folder: &str) -> Value {
        let mut record = record();
        record["launch_dir"] = json!(folder);
        record
    }
    #[test]
    fn windows_root_note_naming_the_folder_itself_names_no_other_root() {
        let panel = parse(WINDOWS).unwrap();
        assert_eq!((panel.folder.as_str(), panel.root.as_deref(), panel.known), (WINDOWS_DIR, None, true));
        let question = card(&windows_record(WINDOWS_DIR), &panel).unwrap();
        let native = &question["questions"][0];
        assert_eq!(native["question"], "Trust this folder?");
        assert_eq!(native["options"][0]["description"], DESCRIPTIONS[0]);
        // The native note stays visible verbatim in the body.
        assert!(native["body"].as_str().unwrap().starts_with(&format!(
            "{WINDOWS_DIR}\n\nNote: You’re in a subdirectory of a Git project. Trusting will apply to the repository root: {}\n\nTrust this folder?",
            WINDOWS_DIR.to_lowercase())));
        // Windows names ignore case; Unix and other folders do not match.
        assert!(card(&windows_record(&WINDOWS_DIR.to_uppercase()), &panel).is_some());
        for folder in [r"C:\Users\user01\zerus-dev\p2\s3\homes\codex-trust", "/work/example", r"D:\work"] {
            assert!(card(&windows_record(folder), &panel).is_none(), "{folder}");
        }
        // Only one note is reviewed: a second one makes the text unfamiliar.
        let second = WINDOWS.replace("\n\n  Trust this folder?",
            "\n\n  Note: You’re in a subdirectory of a Git project. Trusting will apply to the repository root:\n  c:\\users\\user01\n\n  Trust this folder?");
        let panel = parse(&second).unwrap();
        assert_eq!((panel.root.as_deref(), panel.known), (None, false));
        assert_eq!(card(&windows_record(WINDOWS_DIR), &panel).unwrap()["questions"][0]["question"], "Allow Codex folder access?");
        // Unix notes read as before, even one naming the folder itself.
        for root in ["/WORK/example", "/work/example"] {
            assert_eq!(parse(&GIT_ROOT_SCREEN.replace("/work/repository", root)).unwrap().root.as_deref(), Some(root));
        }
    }
    #[test]
    fn windows_git_root_note_names_the_lower_cased_repository_root() {
        let folder = r"C:\Users\user01\zerus-dev\p2\s3\homes\codex-trust-gitroot\repo\sub";
        let root = r"c:\users\user01\zerus-dev\p2\s3\homes\codex-trust-gitroot\repo";
        let panel = parse(WINDOWS_GIT_ROOT).unwrap();
        assert_eq!((panel.folder.as_str(), panel.root.as_deref(), panel.known), (folder, Some(root), true));
        let question = card(&windows_record(folder), &panel).unwrap();
        assert_eq!(question["questions"][0]["question"], "Trust this Git repository?");
        assert_eq!(question["questions"][0]["options"][0]["description"],
            format!("Trust the repository root {root} and remember the decision."));
        assert!(card(&windows_record(&root.replace(r"\repo", r"\Repo")), &panel).is_none());
        assert!(parse(&WINDOWS_GIT_ROOT.replace(&format!("  {root}\n"), "  \\\\server\\share\\repo\n")).is_some_and(|panel| !panel.known));
        // A root in another path form than the folder is not a reviewed note.
        let msys = parse(&WINDOWS_GIT_ROOT.replace(&format!("  {root}\n"), "  /c/users/user01/repo\n")).unwrap();
        assert_eq!((msys.root, msys.known), (None, false));
        let drive = parse(&GIT_ROOT_SCREEN.replace("/work/repository", r"C:\work\repository")).unwrap();
        assert_eq!((drive.root, drive.known), (None, false));
    }
    // Codex 0.167.2 for a generated member worktree in the 80x24 pane the
    // service launches it in (first real-agent probe), with synthetic paths
    // of the real lengths: the 89-character folder wraps after 76 columns.
    const MEMBER: &str =
        include_str!("../../tests/fixtures/codex-folder-trust-member-0167-80x24.txt");
    const MEMBER_DIR: &str =
        "/work/example-team/fixtures/codex-00001/w/zerus-team-00000000-0000-4000-8000-0000000000c2";
    const MEMBER_ROOT: &str = "/work/example-team/fixtures/codex-00001/w/proj";
    fn member(folder: &str) -> Value {
        let mut record = record();
        record["launch_dir"] = json!(folder);
        record
    }
    /// The member screen with its folder shown on `rows` instead.
    fn shown_on(rows: &[&str]) -> String {
        let shown = rows
            .iter()
            .map(|row| format!("  {row}\n"))
            .collect::<String>();
        MEMBER.replacen(
            &format!("  {}\n  {}\n", &MEMBER_DIR[..76], &MEMBER_DIR[76..]),
            &shown,
            1,
        )
    }
    #[test]
    fn a_wrapped_member_folder_is_read_whole_and_only_as_the_session_folder() {
        assert!(MEMBER.lines().all(|row| row.chars().count() <= 80));
        assert!(MEMBER.contains(&format!(
            "  {}\n  {}\n\n",
            &MEMBER_DIR[..76],
            &MEMBER_DIR[76..]
        )));
        let panel = parse(MEMBER).unwrap();
        assert_eq!(
            (
                panel.folder.as_str(),
                panel.folder_rows,
                panel.root.as_deref(),
                panel.known,
                panel.cancel,
                panel.selected
            ),
            (MEMBER_DIR, 2, Some(MEMBER_ROOT), true, Cancel::Overview, 0)
        );
        let question = card(&member(MEMBER_DIR), &panel).unwrap();
        assert_eq!(
            (
                &question["source"],
                &question["can_answer"],
                &question["answer_transport"]
            ),
            (
                &json!("codex_folder_trust"),
                &json!(true),
                &json!("codex_tui")
            )
        );
        let native = &question["questions"][0];
        assert!(native["body"]
            .as_str()
            .unwrap()
            .starts_with(&format!("{MEMBER_DIR}\n\nNote: You’re in a subdirectory")));
        // Codex trusts the project's repository root for a member worktree.
        assert_eq!(native["question"], "Trust this Git repository?");
        assert_eq!(
            native["options"][0]["description"],
            format!("Trust the repository root {MEMBER_ROOT} and remember the decision.")
        );
        // The navigator's recheck sees the same identity, whichever row is selected.
        let moved = MEMBER
            .replace("› 1.", "  1.")
            .replace("  2. Back", "› 2. Back");
        assert_eq!(
            snapshot(&member(MEMBER_DIR), &moved),
            Some((question["question_hash"].clone(), 1))
        );
        // Joined exactly as wrapped: any other folder, the shown first row
        // alone, an added space or another letter case is not this session's.
        for folder in [
            &MEMBER_DIR[..76],
            &format!("{} {}", &MEMBER_DIR[..76], &MEMBER_DIR[76..]),
            &MEMBER_DIR.to_uppercase(),
            &MEMBER_DIR.replace("c2", "c3"),
            &format!("{MEMBER_DIR}/sub"),
            MEMBER_ROOT,
        ] {
            assert!(card(&member(folder), &panel).is_none(), "{folder}");
        }
        let other = shown_on(&[&MEMBER_DIR[..76], "-0000000000c3"]);
        assert!(card(&member(MEMBER_DIR), &parse(&other).unwrap()).is_none());
        // A wrapped Windows drive folder is exact too, letter case included.
        let drive = r"C:\Users\user01\example-team\fixtures\codex-00001\w\zerus-team-00000000-0000-4000-8000-0000000000c2";
        let panel = parse(&shown_on(&[&drive[..76], &drive[76..]])).unwrap();
        assert_eq!((panel.folder.as_str(), panel.folder_rows), (drive, 2));
        assert!(card(&member(drive), &panel).is_some());
        assert!(card(&member(&drive.to_uppercase()), &panel).is_none());
    }
    #[test]
    fn a_wrapped_folder_is_bounded_in_rows_and_bytes() {
        let rows = |n: usize, width: usize| -> (String, Vec<String>) {
            let folder = format!("/{}", "a".repeat(n * width - 1));
            let shown = folder
                .as_bytes()
                .chunks(width)
                .map(|c| String::from_utf8(c.to_vec()).unwrap())
                .collect();
            (folder, shown)
        };
        for (n, width, recognized) in [
            (FOLDER_ROWS, 20, true),
            (FOLDER_ROWS + 1, 20, false),
            (2, FOLDER_BYTES / 2, true),
            (2, FOLDER_BYTES / 2 + 1, false),
        ] {
            let (folder, shown) = rows(n, width);
            let shown: Vec<&str> = shown.iter().map(String::as_str).collect();
            let panel = parse(&shown_on(&shown));
            assert_eq!(
                panel.as_ref().map(|p| p.folder_rows),
                recognized.then_some(n),
                "{n}x{width}"
            );
            assert_eq!(
                panel.and_then(|p| card(&member(&folder), &p)).is_some(),
                recognized,
                "{n}x{width}"
            );
        }
        // The folder must end in a blank row before the choices.
        let unended = MEMBER.replacen("-0000000000c2\n\n", "-0000000000c2\n", 1);
        assert!(parse(&unended).is_none_or(|panel| card(&member(MEMBER_DIR), &panel).is_none()));
    }
    #[test]
    fn startup_identity_pins_folder_and_run_but_not_highlight() {
        let record=record();
        let question=card(&record,&parse(SCREEN).unwrap()).unwrap();
        assert_eq!(question["questions"][0]["question"],"Trust this folder?");
        assert_eq!(question["questions"][0]["options"][0]["description"],DESCRIPTIONS[0]);
        let moved=SCREEN.replace("› 1.","  1.").replace("  2. Quit","› 2. Quit");
        assert_eq!(question["question_hash"],card(&record,&parse(&moved).unwrap()).unwrap()["question_hash"]);
        let mut other=record.clone();other["run_id"]=json!("other");
        assert_ne!(question["question_hash"],card(&other,&parse(SCREEN).unwrap()).unwrap()["question_hash"]);
        other=record.clone();other["conversation_id"]=json!("already-started");
        assert!(card(&other,&parse(SCREEN).unwrap()).is_none());
        assert!(card(&record,&parse(&SCREEN.replace("/work/example","/other/folder")).unwrap()).is_none());
    }
}
