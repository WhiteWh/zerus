use super::*;
use std::sync::Mutex;
use unicode_width::UnicodeWidthStr;

const NAME: &str = "qwen/fixture/input";
const RUN: &str = "fixture-run";
const CONVERSATION: &str = "fixture-conversation";
const SUGGESTION: &str = "> \x1b[4m\x1b[39mF\x1b[0m\x1b[38;2;108;112;134mollow up on the test\x1b[39m";
const RUSSIAN_PROMPT: &str =
    "\x1b[38;2;137;180;250m> \x1b[39m\x1b[4m \x1b[24m\x1b[38;2;108;112;134m Введите запрос или /usage\x1b[39m";

fn frame(row: &str) -> String {
    frame_at_width(row, 100)
}

fn frame_at_width(row: &str, columns: usize) -> String {
    let rule = "─".repeat(columns);
    format!("{rule}\n{row}\n{rule}\n  ➜ fixture · qwen\n")
}

#[test]
fn qwen_windows_0291_requires_the_measured_ghost_style_and_complete_prompt() {
    assert!(composer_empty("qwen", &frame(SUGGESTION), 2, 1));
    assert_eq!(qwen_draft(&frame(SUGGESTION), 1), None);
    assert!(!composer_empty("qwen", &frame(SUGGESTION), 0, 3));
    let unfocused = "> \x1b[38;2;108;112;134m  Enter a prompt or /usage\x1b[39m";
    assert!(!composer_empty("qwen", &frame(unfocused), 0, 3));
    assert!(!composer_empty("qwen", &frame(unfocused), 2, 1));
    assert!(composer_empty("qwen", &frame(&unfocused.replace("  Enter", "\x1b[4m \x1b[24m Enter")), 2, 1));
    let russian = format!("{}{screen}", "\n".repeat(32), screen = frame_at_width(RUSSIAN_PROMPT, 105));
    assert!(composer_empty("qwen", &russian, 2, 33));
    assert_eq!(qwen_draft(&russian, 33), None);
    assert!(!composer_empty("qwen", &russian, 0, 37));
    for draft in [
        "> \x1b[4mF\x1b[24mollow up on the test",
        "> \x1b[38;2;108;112;134m\x1b[4mF\x1b[24mollow up on the test",
        "> \x1b[4mF\x1b[24m\x1b[31mollow up on the test",
        "> \x1b[4m \x1b[24m\x1b[38;2;108;112;134mactual draft",
        &format!("{SUGGESTION}\n  draft on the next line"),
        &SUGGESTION.replacen('>', "!", 1),
    ] {
        assert!(!composer_empty("qwen", &frame(draft), 2, 1));
    }
}

struct Screen {
    columns: usize,
    row: String,
    x: usize,
    y: usize,
    text: String,
    pastes: usize,
    pasted_at: Option<Instant>,
    enters: usize,
    hold_enters: usize,
    collapse: bool,
    rendered_paste: Option<String>,
    rebind_after_paste: bool,
    focus_frame: Option<String>,
    ends: usize,
    focus_result: Option<String>,
    rebind_after_end: bool,
}

struct Receiver {
    root: PathBuf,
    screen: Mutex<Screen>,
}

impl backend::TerminalBackend for Receiver {
    fn panes(&self) -> Result<Vec<backend::PaneRow>> {
        let screen = self.screen.lock().unwrap();
        let changed = screen.pastes > 0 && screen.rebind_after_paste
            || screen.ends > 0 && screen.rebind_after_end;
        Ok(vec![backend::PaneRow { session: NAME.into(), session_id: "$1".into(), pane: "%1".into(),
            dead: "0".into(), run_marker: if changed { "different-run" } else { RUN }.into() }])
    }

    fn input_state(&self, claim: &backend::InputClaim) -> Result<backend::InputState> {
        if claim.name != NAME || claim.run_id != RUN || claim.agent != "qwen" || claim.pane != "%1" {
            return Err("fixture binding changed".into());
        }
        let screen = self.screen.lock().unwrap();
        Ok(backend::InputState { cursor_x: screen.x.to_string(), cursor_y: screen.y.to_string() })
    }

    fn capture(&self, _pane: &str, kind: backend::Capture) -> Result<Vec<u8>> {
        let state = self.screen.lock().unwrap();
        let screen = state.focus_frame.clone().unwrap_or_else(|| frame_at_width(&state.row, state.columns));
        Ok(if matches!(kind, backend::Capture::Plain) {
            screen.lines().map(settle::plain).collect::<Vec<_>>().join("\n").into_bytes()
        } else { screen.into_bytes() })
    }

    fn pane_info(&self, _target: backend::Target, fields: &[backend::PaneField]) -> Result<backend::PaneInfo> {
        use backend::PaneField::*;
        let screen = self.screen.lock().unwrap();
        let pid = std::process::id().to_string();
        let values = fields.iter().map(|field| match field {
            SessionId => "$1".into(),
            PaneId => "%1".into(),
            ServerPid | PanePid => pid.clone(),
            Width => screen.columns.to_string(),
            Height => "100".into(),
            CursorX => screen.x.to_string(),
            CursorY => screen.y.to_string(),
            InMode | Dead => "0".into(),
            RunMarker => RUN.into(),
            SessionName => NAME.into(),
            BracketedPaste => "1".into(),
            Tty => "fixture-tty".into(),
            _ => String::new(),
        }).collect::<Vec<String>>();
        Ok(backend::PaneInfo::new(values.join("\t")))
    }

    fn on_terminal(&self, _pid: &str, tty: &str) -> Result<bool> {
        Ok(tty == "fixture-tty")
    }

    fn stage(&self, _buffer: &str, text: &[u8], _errors: backend::StageErrors) -> Result<bool> {
        self.screen.lock().unwrap().text = String::from_utf8(text.to_vec()).unwrap();
        Ok(true)
    }

    fn paste(&self, _buffer: &str, _pane: &str, mode: backend::Paste) -> Result<()> {
        assert!(matches!(mode, backend::Paste::Composer));
        let mut screen = self.screen.lock().unwrap();
        screen.pastes += 1;
        screen.focus_frame = None;
        screen.pasted_at = Some(Instant::now());
        let visible = if screen.collapse {
            format!("[Pasted Content {} chars]", screen.text.chars().count())
        } else {
            screen.rendered_paste.as_ref().unwrap_or(&screen.text).clone()
        };
        screen.y = visible.lines().count();
        screen.x = 2 + visible.lines().last().unwrap().width();
        screen.row = format!("> {}\u{200b}", visible.replace('\n', "\n  "));
        Ok(())
    }

    fn send(&self, _pane: &str, keys: &[backend::Key]) -> Result<()> {
        let mut screen = self.screen.lock().unwrap();
        if matches!(keys, [backend::Key::Named("End")]) {
            screen.ends += 1;
            if let Some(frame) = screen.focus_result.take() {
                screen.focus_frame = Some(frame);
                (screen.x, screen.y) = (4, 34);
            }
            return Ok(());
        }
        assert!(matches!(keys, [backend::Key::Named("Enter")]));
        screen.enters += 1;
        // Reproduce Qwen's Windows paste workaround. Dropped Enter must
        // never be compensated by submitting the same draft a second time.
        if cfg!(windows) && screen.pasted_at.unwrap().elapsed() < Duration::from_millis(500) {
            return Ok(());
        }
        if screen.enters <= screen.hold_enters {
            return Ok(());
        }
        let root = self.root.clone();
        let text = screen.text.clone();
        let rendered = screen.rendered_paste.clone();
        screen.row = SUGGESTION.into();
        (screen.x, screen.y) = (2, 1);
        std::thread::spawn(move || {
            crate::state::with_test_state_root(&root, || {
                let _guard = lock(None).unwrap();
                if let Some(rendered) = rendered.filter(|rendered| rendered != &text) {
                    assert!(!prove(&rendered).unwrap());
                }
                assert!(prove(&text).unwrap());
            });
        });
        Ok(())
    }
}

fn prove(text: &str) -> Result<bool> {
    let mut record = read(NAME)?;
    let event = json!({"hook_event_name":"UserPromptSubmit","session_id":CONVERSATION,"prompt":text});
    if observe(&mut record, &event, true)? != Some(true) {
        return Ok(false);
    }
    journal::update_activity(&mut record, &event);
    write(&mut record)?;
    Ok(true)
}

fn fixture(hold_enters: usize, collapse: bool, run: impl FnOnce(&Receiver)) {
    let directory = tempfile::tempdir().unwrap();
    let receiver = Box::leak(Box::new(Receiver { root: directory.path().to_owned(), screen: Mutex::new(Screen {
        columns: 100, row: SUGGESTION.into(), x: 2, y: 1, text: String::new(), pastes: 0, pasted_at: None, enters: 0,
        hold_enters, collapse, rendered_paste: None, rebind_after_paste: false,
        focus_frame: None, ends: 0, focus_result: None, rebind_after_end: false,
    }) }));
    crate::state::with_test_state_root(directory.path(), || backend::with_fake(receiver, || {
        let pid = std::process::id();
        write(&mut json!({"version":1,"name":NAME,"run_id":RUN,"conversation_id":CONVERSATION,
            "agent":"qwen","pane":"%1","pid":pid,"process_start":process_start(pid),
            "cwd":directory.path(),"activity":"idle","phase":"idle"})).unwrap();
        run(receiver);
    }));
}

fn inset_frame(focused: bool) -> String {
    let border = if focused { "139;58;74" } else { "68;68;75" };
    let rule = format!("  \x1b[38;2;{border}m{}\x1b[39m", "─".repeat(101));
    let caret = if focused { "\x1b[4m\x1b[39m \x1b[0m\x1b[38;2;146;146;155m " }
        else { "\x1b[38;2;146;146;155m  " };
    let prompt = format!("  \x1b[38;2;139;58;74m* {caret}Введите запрос или /usage\x1b[39m");
    format!("{}\x1b[39m{rule}\n{prompt}\n{rule}\n  ➜ fixture · model medium · 1.0m Context 1.5% used\n  Режим YOLO (Tab для переключения)\n\n\n", "\n".repeat(33))
}

#[test]
fn qwen_unfocused_frame_needs_exact_inactive_style_and_an_idle_footer() {
    let frame = inset_frame(false);
    assert_eq!(inactive_row(&frame, 0, 38, 105), Some(34));
    assert_eq!(inactive_row(&frame, 0, 37, 105), None);
    assert_eq!(inactive_row(&frame, 1, 38, 105), None);
    assert_eq!(inactive_row(&frame, 0, 38, 104), None);
    let english = frame.replace("Введите запрос или /usage", "Type your message or @path/to/file")
        .replace("Режим YOLO (Tab для переключения)", "YOLO mode (tab to cycle)");
    assert_eq!(inactive_row(&english, 0, 38, 105), Some(34));
    for bad in [
        frame.replace("68;68;75", "139;58;74"),
        frame.replace("146;146;155", "146;146;154"),
        frame.replace("Введите запрос или /usage", "Typed or suggested text"),
        frame.replace("* ", "! "),
        frame.replace("➜", "Approve"),
        frame.replace("Режим YOLO", "Enter to steer · Режим YOLO"),
        frame.replace("Введите", "\x1b[4mВведите"),
        frame.replace("Введите", "\n    Введите"),
        format!("{frame}Approval or dialog"),
    ] {
        assert!(inactive_row(&bad, 0, 38, 105).is_none());
    }
}

#[cfg(windows)]
#[test]
fn qwen_unfocused_send_refocuses_once_and_requires_the_original_empty_composer() {
    for case in ["accepted", "draft", "busy", "question", "stale", "refused", "opaque"] {
        fixture(0, false, |receiver| {
            {
                let mut s = receiver.screen.lock().unwrap();
                s.columns = 105;
                (s.x, s.y) = (0, 38);
                s.focus_frame = Some(if case == "opaque" {
                    inset_frame(false).replace("Введите запрос или /usage", "[Pasted Content 300 chars]")
                } else {
                    inset_frame(false)
                });
                s.rebind_after_end = case == "stale";
                s.focus_result = match case {
                    "draft" => Some(inset_frame(true).replace("Введите запрос или /usage", "existing draft")),
                    "refused" => None,
                    _ => Some(inset_frame(true)),
                };
            }
            let mut record = read(NAME).unwrap();
            if case == "busy" { record["activity"] = json!("busy"); }
            if case == "question" { record["pending_questions"] = json!({"question":{}}); }
            write(&mut record).unwrap();
            assert!(checked_terminal(&record, true).is_err());
            assert_eq!(receiver.screen.lock().unwrap().ends, 0, "read-only probe");
            let (_, payload) = request("fixture");
            let result = submit(NAME, &payload, None);
            if case == "accepted" {
                assert_eq!(result.unwrap()["native"], "qwen_prompt_hook");
                assert!(submit(NAME, &payload, None).is_ok());
            } else {
                assert!(result.is_err(), "{case}: {result:?}");
            }
            let s = receiver.screen.lock().unwrap();
            let expected = match case {
                "accepted" => (1, 1, 1),
                "draft" | "stale" | "refused" => (1, 0, 0),
                _ => (0, 0, 0),
            };
            assert_eq!((s.ends, s.pastes, s.enters), expected, "{case}");
        });
    }
}

fn request(text: &str) -> (String, Vec<u8>) {
    let id = uuid::Uuid::new_v4().to_string();
    let payload = json!({"request_id":id,"expected_run_id":RUN,"expected_conversation_id":CONVERSATION,"text":text});
    (id, serde_json::to_vec(&payload).unwrap())
}

#[derive(serde::Deserialize)]
struct WrappedRemote {
    columns: usize,
    payload: String,
    rows: Vec<String>,
}

fn wrapped_remote() -> WrappedRemote {
    let sample: WrappedRemote = serde_json::from_str(include_str!(
        "../../../../tests/fixtures/qwen-0.29.1-wrapped-remote.json"
    )).unwrap();
    assert_eq!(sample.payload.chars().count(), 486);
    assert!(sample.payload.len() > 486, "the fixture keeps the captured locale");
    assert_eq!(sample.columns, 105);
    assert!(sample.rows.len() > sample.payload.lines().count());
    assert!(crate::session_reference::sender_message(&sample.payload).is_some());
    sample
}

#[test]
fn qwen_wrapped_remote_send_matches_the_complete_view_and_keeps_the_native_bytes() {
    let sample = wrapped_remote();
    let visible = sample.rows.join("\n");
    let row = format!("> {}\u{200b}", visible.replace('\n', "\n  "));
    let (x, y) = (2 + sample.rows.last().unwrap().width(), sample.rows.len());
    let frame = frame_at_width(&row, sample.columns);
    assert!(paste_matches(&frame, x, y, &sample.payload));
    assert!(!composer_matches(&frame, x, y, &sample.payload, false));
    assert!(!paste_matches(&frame_at_width(&row, 104), x, y, &sample.payload));
    fixture(0, false, |receiver| {
        let mut screen = receiver.screen.lock().unwrap();
        screen.columns = sample.columns;
        screen.rendered_paste = Some(visible);
        drop(screen);
        let (id, payload) = request(&sample.payload);
        let receipt = submit(NAME, &payload, None).unwrap();
        assert_eq!(receipt["request_id"], id);
        assert_eq!(receipt["submitted_text"], sample.payload);
        assert_eq!(receipt["native"], "qwen_prompt_hook");
        assert_eq!(submit(NAME, &payload, None).unwrap(), receipt);
        let screen = receiver.screen.lock().unwrap();
        assert_eq!((screen.pastes, screen.enters, screen.text.as_str()), (1, 1, sample.payload.as_str()));
    });
}

#[test]
fn qwen_guarded_send_refuses_a_changed_wrapped_paste_before_enter() {
    let sample = wrapped_remote();
    let visibly_edited = sample.rows.join("\n").replacen("нужный проект", "другой проект", 1);
    assert_ne!(visibly_edited, sample.rows.join("\n"));
    fixture(0, false, |receiver| {
        let mut screen = receiver.screen.lock().unwrap();
        screen.columns = sample.columns;
        screen.rendered_paste = Some(visibly_edited);
        drop(screen);
        let (id, payload) = request(&sample.payload);
        assert!(submit(NAME, &payload, None).unwrap_err().contains("uncertain"));
        assert!(submitted(&input_receipt(&id).unwrap()).is_none());
        let screen = receiver.screen.lock().unwrap();
        assert_eq!((screen.pastes, screen.enters), (1, 0));
    });
}

#[test]
fn qwen_guarded_send_preserves_cyrillic_and_multiline_text_and_replays_only_the_receipt() {
    for text in ["Привет, проверка.", "Первая строка.\n\nВторая строка."] {
        fixture(0, false, |receiver| {
            let (id, payload) = request(text);
            let receipt = submit(NAME, &payload, None).unwrap();
            assert_eq!(receipt["request_id"], id);
            assert_eq!(receipt["submitted_text"], text);
            assert_eq!(receipt["native"], "qwen_prompt_hook");
            assert_eq!(submit(NAME, &payload, None).unwrap(), receipt);
            let screen = receiver.screen.lock().unwrap();
            assert_eq!((screen.pastes, screen.enters, screen.text.as_str()), (1, 1, text));
        });
    }
}

#[test]
fn qwen_guarded_send_refuses_unknown_or_occupied_composers_and_changed_run() {
    for row in ["> \x1b[4mД\x1b[24mрафт", "! \x1b[4m \x1b[24m",
        "Allow tool? (y/n)", "> unknown frame", "> \x1b[4m \x1b[24m\n  multiline draft"] {
        fixture(0, false, |receiver| {
            receiver.screen.lock().unwrap().row = row.into();
            assert!(submit(NAME, &request("Синтетическое сообщение.").1, None).is_err());
            let screen = receiver.screen.lock().unwrap();
            assert_eq!((screen.pastes, screen.enters), (0, 0));
        });
    }
    fixture(0, false, |receiver| {
        receiver.screen.lock().unwrap().rebind_after_paste = true;
        assert!(submit(NAME, &request("Синтетическое сообщение.").1, None).is_err());
        let screen = receiver.screen.lock().unwrap();
        assert_eq!((screen.pastes, screen.enters), (1, 0));
    });
}

#[test]
fn qwen_visible_unaccepted_paste_can_be_finished_only_once_by_its_original_identity() {
    fixture(1, false, |receiver| {
        let text = "Первая строка\nВторая строка";
        let (id, payload) = request(text);
        assert!(submit(NAME, &payload, None).unwrap_err().contains("uncertain"));
        let path = input_receipt(&id).unwrap();
        assert!(submitted(&path).is_none());
        assert!(submit(NAME, &payload, None).is_err());
        assert_eq!(receiver.screen.lock().unwrap().enters, 1);
        let recovery = uuid::Uuid::new_v4().to_string();
        let action = || json!({"action":"submit_own_paste","request_id":recovery,
            "expected_run_id":RUN,"expected_conversation_id":CONVERSATION});
        {
            receiver.screen.lock().unwrap().row = "> другая строка".into();
            assert!(super::super::super::terminal::fixture_finish_paste(NAME, action()).is_err());
            receiver.screen.lock().unwrap().row = format!("> {}\u{200b}", text.replace('\n', "\n  "));
        }
        let answer = super::super::super::terminal::fixture_finish_paste(NAME, action()).unwrap();
        assert_eq!(answer["status"], "submitted");
        assert_eq!(submitted(&path).unwrap()["finished_by"], recovery);
        assert!(super::super::super::terminal::fixture_finish_paste(NAME, action()).is_err());
        let screen = receiver.screen.lock().unwrap();
        assert_eq!((screen.pastes, screen.enters), (1, 2));
    });
}

#[test]
fn qwen_opaque_paste_needs_exact_native_acceptance_instead_of_its_character_count() {
    fixture(0, true, |receiver| {
        let text = "Я".repeat(1212);
        let (id, payload) = request(&text);
        assert!(submit(NAME, &payload, None).unwrap_err().contains("uncertain"));
        let path = input_receipt(&id).unwrap();
        assert!(submitted(&path).is_none());
        let screen = receiver.screen.lock().unwrap();
        assert_eq!((screen.pastes, screen.enters), (1, 0));
        assert!(!paste_matches(&frame(&screen.row), screen.x, screen.y, &text));
        drop(screen);
        assert!(!prove(&"В".repeat(1212)).unwrap());
        assert!(prove(&format!("<clipboard-paste>\n{text}\n</clipboard-paste>")).unwrap());
        assert!(!prove(&text).unwrap());
        assert_eq!(submit(NAME, &payload, None).unwrap()["request_id"], id);
        assert_eq!(receiver.screen.lock().unwrap().enters, 0);
    });
}

#[cfg(windows)]
#[test]
fn qwen_windows_first_enter_survives_the_native_paste_guard() {
    fixture(0, false, |receiver| {
        let (id, payload) = request("[Zerus team] Fetch the assignment");
        let receipt = submit(NAME, &payload, None).unwrap();
        assert_eq!(receipt["request_id"], id);
        assert_eq!(receipt["native"], "qwen_prompt_hook");
        assert_eq!(submit(NAME, &payload, None).unwrap(), receipt);
        let screen = receiver.screen.lock().unwrap();
        assert_eq!((screen.pastes, screen.enters), (1, 1));
    });
}

#[test]
fn qwen_windows_inset_prompt_and_wrapped_draft_require_the_same_geometry() {
    let rule = format!("  \x1b[38;2;139;58;74m{}\x1b[39m", "\u{2500}".repeat(76));
    let prompt = "  \x1b[38;2;139;58;74m* \x1b[4m\x1b[39m \x1b[0m\x1b[38;2;146;146;155m Enter a prompt or /usage\x1b[39m";
    let empty = format!("{rule}\n{prompt}\n{rule}");
    assert!(composer_empty("qwen", &empty, 4, 1));
    assert_eq!(qwen_draft(&empty, 1), None);
    assert!(!composer_empty("qwen", &empty, 2, 1));
    for bad in [
        empty.replace("* ", "! "),
        empty.replace("  * ", " * ").replace("m* ", "m * "),
        empty.replace("146;146;155", "146;146;154"),
        empty.replace("Enter a prompt or /usage", "existing draft"),
        empty.replace("\x1b[4m", ""),
        empty.replacen("  ", "", 1),
        format!("{rule}\n{prompt}\n    extra\n{rule}"),
        format!("{rule}\n{prompt}\n{}", rule.trim_start()),
    ] {
        assert!(!composer_empty("qwen", &bad, 4, 1));
    }
    let text = "ZerusLayoutProbe0123456789".repeat(4);
    let screen = format!("{rule}\n  * {}\n    {} \u{200b}\n{rule}", &text[..74], &text[74..]);
    assert!(paste_matches(&screen, 34, 2, &text));
    assert!(!paste_matches(&screen, 32, 2, &text));
    assert!(!paste_matches(&screen.replace("  * ", "  ! "), 34, 2, &text));
    assert!(!paste_matches(&screen.replace("\n    ", "\n  "), 34, 2, &text));
    assert!(!paste_matches(&screen, 34, 2, &text.replace("0", "1")));
    let words = format!("ZerusLayoutProbe {}END", "0123456789 ".repeat(7));
    let screen = format!("{rule}\n  * {}\n    {} \u{200b}\n{rule}", &words[..71], &words[72..]);
    assert!(paste_matches(&screen, 29, 2, &words));
}
