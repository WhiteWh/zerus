use super::*;
use crate::state::kimi_tui_choice;
const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");
const RULE: &str = "────────────────────────────────────────────────────";
/// A committed screen without its color escapes: the parser reads plain text.
fn fixture(name: &str) -> String {
    unstyled(&std::fs::read_to_string(format!("{FIXTURES}/{name}")).unwrap())
}
fn unstyled(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('\x1b') {
        out.push_str(&rest[..at]);
        rest = &rest[at + 1..];
        // A CSI sequence runs from `[` to its final byte, `@` to `~`.
        let Some(sequence) = rest.strip_prefix('[') else { break };
        match sequence.find(|c: char| ('@'..='~').contains(&c)) {
            Some(end) => rest = &sequence[end + 1..],
            None => break,
        }
    }
    out.push_str(rest);
    out
}
fn lines(text: &str) -> Vec<String> { text.lines().map(String::from).collect() }
fn labels(frame: &Frame) -> Vec<String> { frame.options.iter().map(|option| option.label.clone()).collect() }

/// What a rule test compares in a frame.
#[derive(Debug, PartialEq)]
struct Shape {
    kind: Kind,
    title: String,
    body: Vec<String>,
    labels: Vec<String>,
    selected: Option<usize>,
    hint: Option<String>,   // canonical bindings
    multi: bool,
    editor: bool,
    sectioned: bool,
}
fn shape(frame: &Frame) -> Shape {
    Shape {
        kind: frame.kind,
        title: frame.title.clone(),
        body: frame.body.clone(),
        labels: frame.options.iter().map(|option| option.label.clone()).collect(),
        selected: frame.selected,
        hint: frame.hint.as_ref().map(|hint| hint.canonical()),
        multi: frame.multi,
        editor: frame.editor,
        sectioned: frame.sectioned,
    }
}
fn choice(title: &str, body: &str, labels: &str, selected: usize, hint: &str) -> Shape {
    Shape {
        kind: Kind::Choice,
        title: title.into(),
        body: lines(body),
        labels: lines(labels),
        selected: Some(selected),
        hint: (!hint.is_empty()).then(|| hint.to_owned()),
        multi: false,
        editor: false,
        sectioned: false,
    }
}

const LIMITS: &str = "claude-usage-limit-2.1.341.txt";
const LIMITS_LABELS: &str = "Ask your admin for more usage
Stop and wait for limit to reset
Wait here, then continue automatically at Dec 16, 12:44am";

#[test]
fn a_numbered_choice_under_its_rule_is_a_complete_frame() {
    let frame = parse("claude", &fixture(LIMITS)).unwrap();
    assert_eq!(shape(&frame), choice("What do you want to do?", "", LIMITS_LABELS, 0, "enter:confirm · esc:cancel"));
    assert!(frame.complete);
    assert_eq!(frame.options[0].description, Vec::<String>::new());
    assert_eq!(frame.options[1].description, Vec::<String>::new());
}
#[test]
fn the_frame_starts_at_the_nearest_rule_above_the_options() {
    // Startup notices and launcher output stand above the rule: none of them is the frame.
    let frame = parse("claude", &fixture(LIMITS)).unwrap();
    assert_eq!((frame.title.as_str(), frame.body.len()), ("What do you want to do?", 0));
    // A status label printed inside the rule does not hide it.
    let labelled = fixture(LIMITS).replacen(&"▔".repeat(40), &format!("{}  retrying ▔{}", "▔".repeat(20), "▔".repeat(20)), 1);
    assert_eq!(shape(&parse("claude", &labelled).unwrap()), shape(&frame));
}
#[test]
fn a_screen_with_a_control_character_or_over_the_bound_is_no_frame() {
    let screen = fixture(LIMITS);
    assert!(parse("claude", &format!("\x1b[2J{screen}")).is_none());
    assert!(parse("claude", &format!("{screen}\x1b[2J")).is_none());
    assert!(parse("claude", &"a".repeat(kimi_tui_choice::PLAIN_SCREEN_LIMIT + 1)).is_none());
    assert_eq!(shape(&parse("claude", &format!("{screen}\t")).unwrap()), shape(&parse("claude", &screen).unwrap()));
}
#[test]
fn claude_panels_do_not_cross_agent_boundaries() {
    for agent in ["codex", "kimi", ""] {
        assert!(parse(agent, &fixture(LIMITS)).is_none());
    }
}
const PAUSED: &str = "⏺ Opus 5.5's safeguards stopped the response above · continuing once with that noted\n\n────────────────────────────────────────────────────────────\n Session paused\n\n  Opus 5.5's safeguards flagged this session. Edit and retry, or\n  continue with Opus 4.8.\n\n  Details: `[cyber]`\n\n  ❯ 1. Switch to Opus 4.8\n    2. Edit prompt and retry with Opus 5.5\n\n✻ Waiting for API response · will retry in 2m 40s · check your network\n";
const IDLE: &str = "⏺ Done.\n\n────────────────────────────────────────────────────────────\n❯ 1. first draft item\n  2. second draft item\n────────────────────────────────────────────────────────────\n  ⏵⏵ bypass permissions on\n";
fn hinted(hint: &str) -> String { fixture(LIMITS).replace("  enter to confirm · esc to cancel", hint) }
fn plain() -> Shape { choice("What do you want to do?", "", LIMITS_LABELS, 0, "enter:confirm · esc:cancel") }

#[test]
fn a_hint_wrapped_onto_three_rows_is_one_hint() {
    for hint in ["  enter to confirm · esc\n  to cancel", "  enter to confirm ·\n  esc to cancel",
        "  enter to confirm · esc\n  to\n  cancel", "  enter to confirm   esc to cancel"] {
        let frame = parse("claude", &hinted(hint)).unwrap_or_else(|| panic!("{hint}"));
        assert_eq!(shape(&frame), plain(), "{hint}");
    }
}
#[test]
fn one_status_row_may_follow_the_hint_or_the_options_across_a_blank_row() {
    let screen = fixture(LIMITS);
    assert_eq!(shape(&parse("claude", &format!("{screen}\n\n Retry in 4s 12:03:02")).unwrap()), plain());
    // A status row after the options of a frame that prints no hint.
    let nudged = fixture("claude-auto-mode.txt");
    assert_eq!(shape(&parse("claude", &format!("{nudged}\n\n Retry in 4s 12:03:02")).unwrap()), shape(&parse("claude", &nudged).unwrap()));
    let paused = parse("claude", PAUSED).unwrap();
    assert_eq!(shape(&paused), Shape { title: "Session paused".into(), body: lines("Opus 5.5's safeguards flagged this session. Edit and retry, or\ncontinue with Opus 4.8.\n\nDetails: `[cyber]`"), labels: lines("Switch to Opus 4.8\nEdit prompt and retry with Opus 5.5"), hint: None, ..plain() });
}
#[test]
fn a_status_row_is_never_a_rule_marker_number_or_hint_row() {
    let screen = fixture(LIMITS);
    for tail in ["\n\n Retry in 4s\n more", "\n\n❯ 1. Yes", "\n\n  2. No", "\n\n────────────────────────────────────────────────", "\n\n esc to cancel"] {
        assert!(parse("claude", &format!("{screen}{tail}")).is_none(), "{tail}");
    }
}
#[test]
fn a_frame_that_prints_no_hint_needs_a_title_or_a_body_row_above_its_options() {
    let mut expected = plain();
    expected.hint = None;
    assert_eq!(shape(&parse("claude", &hinted("")).unwrap()), expected);
    assert!(parse("claude", &format!("{RULE}\n❯ 1. Yes\n  2. No\n")).is_none());
    // Before the first conversation a hinted frame may begin directly under its boundary.
    let bare = parse("claude", &format!("{RULE}\n❯ 1. Yes\n  2. No\n\n enter to confirm · esc to cancel\n")).unwrap();
    assert_eq!((bare.title.as_str(), bare.body.len(), labels(&bare)), ("", 0, vec!["Yes".to_owned(), "No".to_owned()]));
    assert_eq!(bare.hint.as_ref().map(|h| h.canonical()), Some("enter:confirm · esc:cancel".into()));
}
#[test]
fn a_screen_that_ends_with_the_composer_is_no_frame() {
    let composer = format!("\n{RULE}\n❯\u{a0}\n{RULE}\n  ? for shortcuts\n");
    assert!(parse("claude", &format!("{}{composer}", fixture(LIMITS))).is_none());
    assert!(parse("claude", IDLE).is_none());
    assert!(parse("claude", "").is_none());
    assert!(parse("claude", " \n\n").is_none());
}

// Claude Code 2.1.296 at 92 columns, below assistant output (committed in `claude_approval.rs`).
const MODEL_SWITCH: &str = "⏺ Checking the panel:\n\n────────────────────────────────────────────────────────────\n ☐ Model switch\n\n│ Switch models and keep going whenever this happens?\n\n❯ 1. Switch automatically\n     Continue on the other model now\n  2. Stay\n     Stop here without switching\n  3. Type something.\n────────────────────────────────────────────────────────────\n  4. Chat about this\n\nEnter to select · ↑/↓ to navigate · Esc to cancel\n\n✻ Waiting for API response · will retry in 0s · check your network\n";
// Claude Code 2.1.341 at 80x24: a rule-topped panel with unnumbered options (isolated capture).
const CUSTOM_KEY: &str = "Welcome to Claude Code v2.1.341\n\n\n────────────────────────────────────────────────────────────\n  Detected a custom API key in your environment\n\n  ANTHROPIC_API_KEY: sk-ant-...fixture\n\n  Do you want to use this API key?\n\n    Yes\n  ❯ No (recommended)\n\n  enter to confirm · esc to cancel\n\n";
// Claude Code 2.1.341 at 60x18 without credentials: no rule, no key hint.
const LOGIN: &str = "Welcome to Claude Code v2.1.341\n\n Claude Code can be used with your Claude subscription or\n billed based on API usage through your Console account.\n\n Select login method:\n\n ❯ 1. Claude account with subscription · Individual, Team,\n      or Enterprise\n   2. Anthropic Console account · API usage billing\n   3. 3rd-party platform · Bedrock, Microsoft Foundry,\n      Google Vertex AI\n\n\n\n\n";
const SINGLE: &str = "claude-question-single.txt";

#[test]
fn an_unnumbered_list_is_the_rows_at_the_marked_row_s_label_column() {
    let frame = parse("claude", CUSTOM_KEY).unwrap();
    assert_eq!(shape(&frame), choice("Detected a custom API key in your environment",
        "ANTHROPIC_API_KEY: sk-ant-...fixture\n\nDo you want to use this API key?", "Yes\nNo (recommended)", 1, "enter:confirm · esc:cancel"));
    assert_eq!(frame.options[1].description, Vec::<String>::new());
    let trust = parse("claude", &fixture("claude-folder-trust-2.1.341-compact.txt")).unwrap();
    assert_eq!((trust.title.as_str(), labels(&trust), trust.selected),
        ("Accessing workspace:", vec!["No, exit".to_owned(), "Yes, I trust this folder".to_owned()], Some(0)));
    assert_eq!(trust.body.last().unwrap(), "Security guide");
}
#[test]
fn a_wrapped_label_stays_with_its_option() {
    let login = parse("claude", LOGIN).unwrap();
    assert_eq!(shape(&login), Shape { kind: Kind::Choice,
        title: "Claude Code can be used with your Claude subscription or".into(),
        body: lines("billed based on API usage through your Console account.\n\nSelect login method:"),
        labels: lines("Claude account with subscription · Individual, Team,\nAnthropic Console account · API usage billing\n3rd-party platform · Bedrock, Microsoft Foundry,"),
        selected: Some(0), hint: None, multi: false, editor: false, sectioned: false });
    let described = |frame: &Frame| frame.options.iter().map(|o| (o.label.clone(), o.description.clone())).collect::<Vec<_>>();
    assert_eq!(described(&login), [
        ("Claude account with subscription · Individual, Team,".to_owned(), vec!["or Enterprise".to_owned()]),
        ("Anthropic Console account · API usage billing".to_owned(), vec![]),
        ("3rd-party platform · Bedrock, Microsoft Foundry,".to_owned(), vec!["Google Vertex AI".to_owned()]),
    ]);
}
#[test]
fn a_row_under_an_option_is_its_description_at_any_indentation() {
    let frame = parse("claude", &fixture(SINGLE)).unwrap();
    let described = |frame: &Frame| frame.options.iter().map(|o| (o.label.clone(), o.description.clone())).collect::<Vec<_>>();
    assert_eq!(described(&frame), [
        ("Stable".to_owned(), vec!["Use stable build".to_owned()]),
        ("Preview".to_owned(), vec!["Use preview build".to_owned()]),
        ("Type something.".to_owned(), vec![]),
        ("Chat about this".to_owned(), vec![]),
    ]);
    // A status row after the hint and a rule inside the options: every option is read.
    let switched = parse("claude", MODEL_SWITCH).unwrap();
    assert_eq!(shape(&switched), Shape { title: "☐ Model switch".into(),
        body: lines("│ Switch models and keep going whenever this happens?"),
        labels: lines("Switch automatically\nStay\nType something.\nChat about this"),
        hint: Some("enter:select · up/down:navigate · esc:cancel".into()), sectioned: true, ..choice("", "", "", 0, "") });
    assert_eq!(described(&switched), [
        ("Switch automatically".to_owned(), vec!["Continue on the other model now".to_owned()]),
        ("Stay".to_owned(), vec!["Stop here without switching".to_owned()]),
        ("Type something.".to_owned(), vec![]),
        ("Chat about this".to_owned(), vec![]),
    ]);
    // A label that wraps in an unnumbered list continues at the label column. To a reader of layout alone that is another option row (see WRAPPED_OFFER).
    let wrapped = CUSTOM_KEY.replace("  ❯ No (recommended)", "  ❯ No\n    (recommended)");
    assert_eq!(described(&parse("claude", &wrapped).unwrap()), [
        ("Yes".to_owned(), vec![]), ("No".to_owned(), vec![]), ("(recommended)".to_owned(), vec![])]);
}
#[test]
fn a_blank_row_or_a_rule_inside_a_numbered_list_is_crossed_only_to_the_next_option() {
    let frame = parse("claude", &fixture(SINGLE)).unwrap();
    assert!(frame.sectioned);
    assert_eq!(frame.options.len(), 4);
    assert_eq!(frame.options[3].label, "Chat about this");
    // A rule or a blank row that is not followed by the next option ends the list before the frame's bottom.
    let screen = fixture(SINGLE);
    assert!(parse("claude", &screen.replace("  4. Chat about this", "  5. Chat about this")).is_none());
    // Rows after the options across a blank row belong to no option: they end the body.
    let last = "  3. Wait here, then continue automatically at Dec 16, 12:44am\n\n";
    let footer = fixture(LIMITS).replace(last, "  3. Wait here, then continue automatically at Dec 16, 12:44am\n\n Notes apply\n See the guide\n");
    let frame = parse("claude", &footer).unwrap();
    assert_eq!(frame.body, ["Notes apply".to_owned(), "See the guide".to_owned()]);
    assert_eq!(frame.options[2].description, Vec::<String>::new());
    // A frame that prints no hint takes one status row after its options, and nothing more.
    let two = PAUSED.replace("\n\n✻ Waiting for API response · will retry in 2m 40s · check your network\n", "\n\n Notes apply\n See the guide\n");
    assert!(parse("claude", &two).is_none());
}
#[test]
fn a_wrong_number_a_second_marker_or_a_missing_highlight_is_no_frame() {
    let screen = fixture(LIMITS);
    for changed in [screen.replace("  2. Stop", "  3. Stop"), screen.replace("  2. Stop", "❯ 2. Stop"),
        screen.replace("❯ 1. Ask", "  1. Ask"), screen.replace("  3. Wait", "❯ 3. Wait")] {
        assert!(parse("claude", &changed).is_none(), "{changed}");
    }
}
#[test]
fn a_frame_has_between_two_and_thirty_options() {
    let panel = |count: usize| {
        let options = (1..=count)
            .map(|n| if n == 1 { format!("❯ {n}. Option {n}") } else { format!("  {n}. Option {n}") })
            .collect::<Vec<_>>().join("\n");
        format!("{RULE}\n Choose\n\n{options}\n\n enter to select · esc to cancel\n")
    };
    assert!(parse("claude", &panel(1)).is_none());
    assert_eq!(parse("claude", &panel(2)).unwrap().options.len(), 2);
    assert_eq!(parse("claude", &panel(30)).unwrap().options.len(), 30);
    assert!(parse("claude", &panel(31)).is_none());
}
#[test]
fn a_hint_directly_under_the_last_option_is_the_hint() {
    let screen = fixture(LIMITS).replace("  3. Wait here, then continue automatically at Dec 16, 12:44am\n\n", "  3. Wait here, then continue automatically at Dec 16, 12:44am\n");
    assert_eq!(shape(&parse("claude", &screen).unwrap()), plain());
}

// Claude Code 2.1.346 at 46 columns (isolated capture): an unnumbered label wraps onto
// the row under it, at the label column.
const WRAPPED_OFFER: &str = include_str!("../../../tests/fixtures/claude-auto-mode-wrapped-46-2.1.346.txt");

#[test]
fn a_wrapped_label_of_an_unnumbered_option_reads_as_another_option() {
    // Layout alone cannot tell the continuation from an option: both start at
    // the label column. The card lists the fragment as its own option; the
    // native highlight skips it, so a choice of it is never confirmed.
    let frame = parse("claude", WRAPPED_OFFER).unwrap();
    assert_eq!(shape(&frame), Shape { title: "Make auto mode your default permission".into(),
        body: lines("mode?\n\nAuto mode lets Claude handle permission\nprompts automatically. Claude checks each\ntool call for risky actions and prompt\ninjection before executing, runs the ones\nit assesses as lower-risk, and blocks the\nrest.\n"),
        labels: lines("Yes, set auto mode as my default\npermission mode\nNo, keep manual mode\n"), selected: Some(0), hint: Some("enter:confirm · esc:decline".into()), ..choice("", "", "", 0, "") });
}

const NOTICE: &str = "claude-security-notes-first-run.txt";
const NOTICE_BODY: &str = "1. Claude can make mistakes.
You're responsible for Claude's actions and should always
review them, especially when running code.
2. Due to prompt injection risks, only use it with code you trust
Learn more: https://code.claude.com/docs/en/security";

#[test]
fn a_notice_is_the_welcome_header_a_title_and_press_enter() {
    let frame = parse("claude", &fixture(NOTICE)).unwrap();
    assert_eq!(shape(&frame), Shape { kind: Kind::Notice, title: "Security notes:".into(), body: lines(NOTICE_BODY),
        labels: vec![], selected: None, hint: Some("enter:continue".into()), multi: false, editor: false, sectioned: false });
    assert!(frame.complete);
}
#[test]
fn a_notice_under_a_rule_is_complete_and_keeps_its_paragraphs() {
    let frame = parse("claude", &format!("{RULE}\n\n Security notes:\n\n {NOTICE_BODY}\n\n Press Enter to continue\n\n")).unwrap();
    assert_eq!(shape(&frame), shape(&parse("claude", &fixture(NOTICE)).unwrap()));
}
#[test]
fn a_notice_without_its_header_or_rule_on_screen_is_no_frame() {
    // The same notice in a pane of ten rows.
    let clipped = format!("\n {NOTICE_BODY}\n\n Press Enter to continue\n\n");
    assert!(parse("claude", &clipped).is_none());
    assert!(parse("claude", &format!("launcher output\n{}", fixture(NOTICE))).is_none());
}
#[test]
fn a_notice_whose_enter_does_not_continue_is_read_only() {
    for (hint, action) in [("Press Enter to open settings", "open settings"), ("press enter to ACCEPT", "accept"),
        ("Press Enter to exit", "exit"), ("Press Enter to save", "save")] {
        let frame = parse("claude", &fixture(NOTICE).replace("Press Enter to continue", hint)).unwrap();
        assert_eq!((frame.kind, frame.confirm(), frame.answerable()), (Kind::Notice, action, false), "{hint}");
    }
    assert!(parse("claude", &fixture(NOTICE).replace("Press Enter to continue", "press ENTER to Continue")).unwrap().answerable());
}
#[test]
fn a_hint_that_is_not_press_with_one_binding_is_no_notice() {
    for hint in ["Press Enter to continue · Esc to quit", "Enter to continue", "Press to continue", ""] {
        assert!(parse("claude", &fixture(NOTICE).replace("Press Enter to continue", hint)).is_none(), "{hint}");
    }
}
#[test]
fn an_embedded_notice_above_a_composer_or_a_rule_is_not_a_frame() {
    let notice = fixture(NOTICE);
    assert!(parse("claude", &format!("{notice}\n{RULE}\n❯\u{a0}\n{RULE}\n  ? for shortcuts\n")).is_none());
    assert_eq!(parse("claude", &format!("{notice}\n{}", fixture(LIMITS))).unwrap().title, "What do you want to do?");
}

#[test]
fn option_state_or_a_dashed_rule_marks_a_multi_select_frame() {
    let multi = parse("claude", &fixture("claude-question-multi.txt")).unwrap();
    assert!(multi.multi && multi.sectioned && !multi.answerable());
    let marked = parse("claude", &fixture("claude-question-tabs-multi-2.1.341.txt")).unwrap();
    assert!(marked.multi && !marked.answerable());
    // The same choice with a state glyph on one option.
    let glyph = fixture(LIMITS).replace("❯ 1. Ask", "❯ 1. [ ] Ask");
    let frame = parse("claude", &glyph).unwrap();
    assert!(frame.multi && !frame.answerable());
    assert_eq!(frame.options[0].label, "[ ] Ask your admin for more usage");
    // A dashed separator inside the options divides sections of one multi-select; it is not a full rule.
    let dashed = fixture(LIMITS).replace("    2. Stop", &format!("{}\n    2. Stop", "╌".repeat(20)));
    let frame = parse("claude", &dashed).unwrap();
    assert!(frame.multi && !frame.sectioned && !frame.answerable());
    assert_eq!(frame.options[0].description, vec!["╌".repeat(20)]);
    // A dashed rule in the body, as the fetch approval prints around its request, marks nothing.
    assert!(!parse("claude", &fixture("claude-approval-fetch-2.1.341.txt")).unwrap().multi);
    // The title's own glyph is not an option's.
    assert!(!parse("claude", MODEL_SWITCH).unwrap().multi);
}
#[test]
fn an_edit_binding_marks_an_editor_frame() {
    let editor = parse("claude", &fixture("claude-question-other.txt")).unwrap();
    assert!(editor.editor && !editor.answerable());
    assert_eq!(editor.hint.as_ref().unwrap().canonical(), "enter:select · tab/arrow:keys to navigate · ctrl+g:edit in vs code · esc:cancel");
    let plain = fixture(LIMITS).replace("  enter to confirm · esc to cancel", "  enter to confirm · ctrl+g to edit · esc to cancel");
    assert!(parse("claude", &plain).unwrap().editor);
}
#[test]
fn the_question_panel_is_read_only_however_it_is_divided() {
    for name in ["claude-question-single.txt", "claude-question-single-windows.txt", "claude-question-revisit-committed-windows.txt",
        "claude-question-tabs-single-2.1.341.txt", "claude-question-tabs-one-2.1.341.txt", "claude-question-tabs-next-2.1.341.txt",
        "claude-question-tabs-review-2.1.341.txt", "claude-question-tall-80x30-2.1.346.txt"] {
        let frame = parse("claude", &fixture(name)).unwrap_or_else(|| panic!("{name}"));
        assert!(frame.sectioned && !frame.answerable(), "{name}");
    }
    // The word alone, in a title of its own, is not that row.
    let other = fixture(LIMITS).replace("  What do you want to do?", "  Ask your admin first, then:");
    assert!(parse("claude", &other).unwrap().answerable());
}
#[test]
fn an_option_row_of_the_unnumbered_form_reads_without_its_number() {
    // The marker is on the question panel's Submit row, under numbered options.
    let panel = parse("claude", &fixture("claude-question-tabs-one-multi-2.1.341.txt")).unwrap();
    assert_eq!(labels(&panel), lines("[✔] Stable\n[ ] Preview\n[ ] Type something else\nSubmit"));
    assert!(panel.multi && panel.sectioned && !panel.answerable());
    let next = parse("claude", &fixture("claude-question-tabs-next-2.1.341.txt")).unwrap();
    assert_eq!(labels(&next), lines("[ ] Unit\n[ ] Integration\n[ ] UI\n[ ] Type something else\nNext"));
    assert!(next.multi && !next.answerable());
    // The marked row is the editor of the last option, and its text is a draft:
    // `3.` names no number, because no label follows it.
    let draft = parse("claude", &fixture("claude-question-tabs-blank-lines-2.1.341.txt")).unwrap();
    assert_eq!(labels(&draft), lines("Stable\nPreview\n3."));
    assert!(!draft.multi && draft.editor && !draft.answerable());
    let picker = parse("claude", &fixture("claude-model-picker-padded-expanded-2.1.327.txt")).unwrap();
    assert_eq!(picker.options[1].label, "Fable 5.1 Most capable for your hardest and longest-running tasks");
    assert_eq!(picker.options[6].label, "Opus 4.8 Best for everyday, complex tasks");
}
#[test]
fn a_decimal_number_in_a_row_is_no_option_number() {
    // A number and its label are parted by whitespace.
    assert_eq!(claude::numbered("12) Done"), Some((12, "Done")));
    for row in ["1.Foo", "2.5 GHz is fast", "3."] {
        assert_eq!(claude::numbered(row), None, "{row}");
    }
    // A description that begins with a decimal stays a description.
    let described = fixture(LIMITS).replace("  2. Stop and wait for limit to reset", "  2. Stop and wait for limit to reset\n     2.5 hours at most");
    assert_eq!(parse("claude", &described).unwrap().options[1].description, vec!["2.5 hours at most".to_owned()]);
    // A label of an unnumbered list that begins with a decimal keeps it.
    const COMPACT: &str = "claude-folder-trust-2.1.341-compact.txt";
    let decimal = fixture(COMPACT).replace("No, exit", "2.5 GHz is fast");
    assert_eq!(labels(&parse("claude", &decimal).unwrap()), lines("2.5 GHz is fast\nYes, I trust this folder"));
}
#[test]
fn a_count_row_under_an_option_stays_with_it() {
    let picker = parse("claude", &fixture("claude-model-picker-padded-expanded-2.1.327.txt")).unwrap();
    assert_eq!((picker.options.len(), picker.options[6].description.clone()), (7, vec!["↓ 3 more".to_owned()]));
    assert_eq!(picker.options[0].label, "More models");
    let folded = parse("claude", &fixture("claude-question-folded-80x24-2.1.346.txt")).unwrap();
    assert_eq!((folded.options.len(), folded.options[1].description.last().unwrap().as_str(), folded.sectioned), (2, "↓ 3 more", true));
}
#[test]
fn enter_confirms_by_convention_when_no_hint_names_it() {
    let paused = parse("claude", PAUSED).unwrap();
    assert_eq!((paused.confirm(), paused.answerable()), ("confirm", true));
    // Claude's Bash safety panel prints `Esc to cancel · Tab to amend`; Enter still confirms.
    let safety = parse("claude", &fixture("claude-bash-safety-2.1.341.txt")).unwrap();
    assert_eq!((safety.confirm(), safety.answerable()), ("confirm", true));
    let no_enter = parse("claude", &hinted("  tab to amend · esc to cancel")).unwrap();
    assert_eq!((no_enter.confirm(), no_enter.answerable()), ("confirm", true));
}
#[test]
fn a_hint_that_gives_enter_another_action_keeps_it() {
    for (hint, action) in [("  Enter to exit · Esc to cancel", "exit"), ("  enter to accept · esc to cancel", "accept"),
        ("  ENTER TO SAVE · ESC TO CANCEL", "save"), ("  ↵ to decline · esc to confirm", "decline")] {
        let frame = parse("claude", &hinted(hint)).unwrap();
        assert_eq!((frame.confirm(), frame.answerable()), (action, false), "{hint}");
    }
    for hint in ["  Enter to select · Esc to cancel", "  enter to submit · esc to cancel", "  Enter to choose · esc to cancel"] {
        assert!(parse("claude", &hinted(hint)).unwrap().answerable(), "{hint}");
    }
}

#[test]
fn the_fingerprint_ignores_what_the_person_does_not_read() {
    let notice = parse("claude", &fixture(NOTICE)).unwrap();
    let redrawn = fixture(NOTICE).replace("█████▓▓░", "░░░░░░")
        .replace("only use it with code you trust", "only use it with\n    code you trust");
    assert_eq!(parse("claude", &redrawn).unwrap().fingerprint, notice.fingerprint);
    let choice = parse("claude", &fixture(LIMITS)).unwrap();
    for changed in [hinted("  ENTER TO CONFIRM · ESC TO CANCEL"), hinted("  enter to confirm   esc to cancel"),
        format!("{}\n\n Retry in 4s 12:03:02", fixture(LIMITS)), fixture(LIMITS).replace("❯ 1. Ask", "  1. Ask").replace("  2. Stop", "❯ 2. Stop")] {
        assert_eq!(parse("claude", &changed).unwrap().fingerprint, choice.fingerprint, "{changed}");
    }
}
#[test]
fn the_fingerprint_changes_with_a_word_or_a_binding() {
    let notice = parse("claude", &fixture(NOTICE)).unwrap();
    assert_ne!(parse("claude", &fixture(NOTICE).replace("Learn more:", "Unrelated:")).unwrap().fingerprint, notice.fingerprint);
    let choice = parse("claude", &fixture(LIMITS)).unwrap();
    for changed in [fixture(LIMITS).replace("Stop and wait", "Stop and waita"), fixture(LIMITS).replace("12:44am", "12:45am"),
        hinted("  Enter to save · Esc to cancel"), hinted("")] {
        assert_ne!(parse("claude", &changed).unwrap().fingerprint, choice.fingerprint, "{changed}");
    }
    assert_ne!(notice.fingerprint, choice.fingerprint);
    // The same panel with another folder is another prompt.
    assert_ne!(parse("claude", &fixture("claude-folder-trust.txt")).unwrap().fingerprint, parse("claude", &fixture("claude-folder-trust-windows.txt")).unwrap().fingerprint);
}
#[test]
fn a_tab_and_a_space_are_one_whitespace_run() {
    let choice = parse("claude", &fixture(LIMITS)).unwrap();
    assert_eq!(parse("claude", &fixture(LIMITS).replace("  What do you want to do?", "\tWhat do you want to do?")).unwrap().fingerprint, choice.fingerprint);
}

const ANSWERABLE: [&str; 36] = [
    "claude-repository-trust-2.1.346.txt", "claude-repository-trust-2.1.353.txt",
    // WhiteWh fork fixtures: the Chrome extension chooser and the Windows
    // read-outside-folders approval (claude_approval).
    "claude-chrome-detected.txt", "claude-read-outside-windows.txt",
    "claude-approval-bash-2.1.341.txt", "claude-approval-denied-nudge.txt", "claude-approval-fetch-2.1.341.txt",
    "claude-approval-read-2.1.341.txt", "claude-auto-mode-2.1.341.txt", "claude-auto-mode-after-reply.txt",
    "claude-auto-mode-home-windows.txt", "claude-auto-mode-home.txt", "claude-auto-mode.txt",
    "claude-bash-safety-2.1.341.txt", "claude-bash-safety.txt", "claude-folder-trust-2.1.341-compact.txt",
    "claude-folder-trust-2.1.341.txt", "claude-folder-trust-windows.txt", "claude-folder-trust.txt",
    "claude-question-review-gutter.txt", "claude-question-review-windows-2.1.332.txt", "claude-question-review.txt",
    "claude-resume-2.1.341.txt", "claude-resume.txt", "claude-safety-workflow-2.1.341.txt",
    "claude-security-notes-first-run.txt", "claude-usage-limit-2.1.341.txt", "claude-usage-limit.txt",
    "claude-security-notes-2.1.346-80x24.txt", "claude-security-notes-2.1.346-80x14.txt", "claude-custom-key-2.1.346-80x24.txt",
    "claude-security-notes-2.1.314-80x24.txt",
    "claude-login-chooser-2.1.346-80x24.txt", "claude-login-chooser-2.1.346-60x18.txt", "claude-folder-trust-2.1.346-80x24.txt",
    "claude-auto-mode-wrapped-46-2.1.346.txt",
];
/// Read-only frames, each with the reason its Enter does not confirm: the flags, and `enter:` plus the action when the hint gives Enter another one.
const READ_ONLY: [(&str, &str); 37] = [
    ("claude-model-picker-2.1.326.txt", "enter:set as default"), ("claude-model-picker-2.1.327.txt", "enter:save"),
    ("claude-model-picker-padded-2.1.327.txt", "enter:save"), ("claude-model-picker-padded-expanded-2.1.327.txt", "enter:collapse"),
    ("claude-model-picker-served-2.1.326.txt", "enter:set as default"), ("claude-model-picker-served-2.1.327.txt", "enter:save"),
    ("claude-model-picker-windows.txt", "enter:set as default"),
    ("claude-question-folded-80x24-2.1.346.txt", "multi sectioned"), ("claude-question-tall-80x30-2.1.346.txt", "multi sectioned"),
    ("claude-question-multi.txt", "multi sectioned"), ("claude-question-multi-windows.txt", "multi sectioned"),
    ("claude-question-multi-selected.txt", "multi sectioned"), ("claude-question-multi-selected-windows.txt", "multi sectioned"),
    ("claude-question-other.txt", "editor sectioned"), ("claude-question-other-windows.txt", "editor sectioned"),
    ("claude-question-other-filled.txt", "editor sectioned"),
    ("claude-question-revisit-committed-windows.txt", "sectioned"), ("claude-question-single.txt", "sectioned"),
    ("claude-question-single-windows.txt", "sectioned"),
    ("claude-question-tabs-30-2.1.341.txt", "multi editor sectioned"), ("claude-question-tabs-60-2.1.341.txt", "multi editor sectioned"),
    ("claude-question-tabs-80-other-2.1.341.txt", "multi editor sectioned"), ("claude-question-tabs-multi-2.1.341.txt", "multi sectioned"),
    ("claude-question-tabs-80x24-other-2.1.341.txt", "editor sectioned"), ("claude-question-tabs-blank-lines-2.1.341.txt", "editor sectioned"),
    ("claude-question-tabs-draft-lines-2.1.341.txt", "editor sectioned"), ("claude-question-tabs-other-2.1.341.txt", "editor sectioned"),
    ("claude-question-tabs-other-filled-2.1.341.txt", "editor sectioned"),
    ("claude-question-tabs-committed-2.1.341.txt", "sectioned"), ("claude-question-tabs-gutter-2.1.341.txt", "sectioned"),
    ("claude-question-tabs-next-2.1.341.txt", "multi sectioned"), ("claude-question-tabs-one-2.1.341.txt", "sectioned"),
    ("claude-question-tabs-one-multi-2.1.341.txt", "multi sectioned"), ("claude-question-tabs-review-2.1.341.txt", "sectioned"),
    ("claude-question-tabs-review-long-2.1.341.txt", "sectioned"), ("claude-question-tabs-review-unanswered-2.1.341.txt", "sectioned"),
    ("claude-question-tabs-single-2.1.341.txt", "sectioned"),
];
const NONE: [&str; 32] = [
    // WhiteWh fork: the Bypass Permissions warning is answered by
    // claude_bypass from its own card, not by this parser (#466).
    "claude-bypass-permissions.txt",
    "claude-approval-denied.txt", "claude-approval-running-tip.txt", "claude-approval-running.txt", "claude-approval-starting.txt",
    "claude-composer-blank-cut-2.1.327.txt", "claude-composer-blank-hidden-below-2.1.327.txt",
    "claude-composer-blank-hidden-below-under-2.1.327.txt", "claude-composer-blank-message.txt", "claude-composer-blank-short-2.1.327.txt",
    "claude-composer-draft-2.1.327.txt", "claude-composer-empty-2.1.327.txt", "claude-composer-empty-7-rows-2.1.327.txt",
    "claude-composer-empty-8-rows-2.1.327.txt", "claude-composer-empty-windows.txt", "claude-composer-hidden-below-2.1.326.txt",
    "claude-composer-pasted-7-rows-2.1.327.txt", "claude-composer-pasted-8-rows-2.1.327.txt", "claude-composer-placeholder-8-rows-2.1.327.txt",
    "claude-composer-scrolled-2.1.326.txt", "claude-composer-scrolled-both-2.1.326.txt", "claude-composer-scrolled-both-2.1.327.txt",
    "claude-composer-scrolled-busy-2.1.326.txt", "claude-composer-scrolled-history-2.1.326.txt", "claude-composer-scrolled-message.txt",
    "claude-composer-scrolled-moved-2.1.326.txt", "claude-composer-scrolled-stop-2.1.326.txt", "claude-effort-panel-2.1.327.txt",
    "claude-question-clipped-80x24.txt", "claude-question-tabs-clipped-80x24-2.1.341.txt", "claude-safety-clipped-2.1.341.txt",
    "claude-theme-first-run.txt",
];
fn reason(frame: &Frame) -> String {
    let mut reason = Vec::new();
    if frame.multi { reason.push("multi".to_owned()); }
    if frame.editor { reason.push("editor".to_owned()); }
    if frame.sectioned { reason.push("sectioned".to_owned()); }
    if frame.kind == Kind::Choice && frame.hint.is_some() && !key_hint::CONFIRMING.contains(&frame.confirm()) {
        reason.push(format!("enter:{}", frame.confirm()));
    }
    reason.join(" ")
}

#[test]
fn every_committed_claude_screen_matches_its_expected_frame() {
    let mut seen = Vec::new();
    for entry in std::fs::read_dir(FIXTURES).unwrap() {
        let name = entry.unwrap().file_name().to_string_lossy().into_owned();
        if !(name.starts_with("claude-") && name.ends_with(".txt")) { continue; }
        let frame = parse("claude", &fixture(&name));
        if ANSWERABLE.contains(&name.as_str()) {
            let frame = frame.unwrap_or_else(|| panic!("{name}: no frame"));
            assert!(frame.complete && frame.answerable(), "{name}");
        } else if let Some((_, why)) = READ_ONLY.iter().find(|(listed, _)| *listed == name) {
            let frame = frame.unwrap_or_else(|| panic!("{name}: no frame"));
            assert!(!frame.answerable(), "{name}");
            assert_eq!(reason(&frame), *why, "{name}");
        } else {
            assert!(NONE.contains(&name.as_str()), "{name} is not listed");
            assert!(frame.is_none(), "{name}: {:?}", frame.map(|f| f.title));
        }
        seen.push(name);
    }
    assert_eq!(seen.len(), ANSWERABLE.len() + READ_ONLY.len() + NONE.len());
    for listed in ANSWERABLE.iter().chain(READ_ONLY.iter().map(|(name, _)| name)).chain(NONE.iter()) {
        assert!(seen.iter().any(|name| name == listed), "{listed} is not a committed fixture");
    }
}

/// Where a screen's frame is: its rows, the frame's top and last row, its
/// hint's rows, its first option row and its marked row.
struct Place {
    rows: Vec<String>,
    top: usize,
    end: usize,
    hint: Option<(usize, usize)>,
    first: Option<usize>,
    marked: Option<usize>,
    limit: usize,
}

fn block_start(rows: &[String], last: usize) -> usize {
    (0..=last).rev().take_while(|&at| !rows[at].is_empty()).last().unwrap_or(last)
}

fn before(rows: &[String], at: usize) -> Option<usize> {
    (0..at).rev().find(|&at| !rows[at].is_empty())
}

/// The first option row of the list around the marked row.
fn first_option(rows: &[String], marked: usize) -> usize {
    let mut first = marked;
    if claude::numbered(&rows[marked]).is_some() {
        while let Some(number) = claude::numbered(&rows[first]).map(|(number, _)| number).filter(|number| *number > 1) {
            let over = first - 1;
            let previous = claude::numbered(&rows[over]).map(|(number, _)| number) == Some(number - 1);
            if previous || (!rows[over].is_empty() && !claude::rule(&rows[over])) {
                first = over;
            } else {
                break;
            }
        }
    } else {
        let label_column = claude::column(&rows[marked]) + 2;
        while first > 0 && !rows[first - 1].is_empty() && claude::column(&rows[first - 1]) >= label_column && !claude::rule(&rows[first - 1]) {
            first -= 1;
        }
    }
    first
}

fn place(screen: &str) -> Option<Place> {
    let rows = claude::rows(screen)?;
    let last = rows.len().checked_sub(1)?;
    let hint_at = |last: usize| claude::hint_suffix(&rows, block_start(&rows, last), last).map(|(start, _)| (start, last));
    let (end, hint) = match hint_at(last) {
        Some(hint) => (last, Some(hint)),
        None => {
            // One plain row across a blank row may be a status row.
            let plain = block_start(&rows, last) == last
                && !claude::rule(&rows[last])
                && !claude::marker(&rows[last])
                && claude::numbered(&rows[last]).is_none()
                && !claude::count(&rows[last])
                && key_hint::parse(&rows[last]).is_none();
            match plain.then(|| before(&rows, last)).flatten().map(|end| (end, hint_at(end))) {
                Some(found) => found,
                None => (last, None),
            }
        }
    };
    let limit = match hint {
        Some((start, _)) => before(&rows, start)?,
        None => end,
    };
    let marked = (0..=limit).rev().find(|&at| claude::marker(&rows[at]));
    let first = marked.map(|marked| first_option(&rows, marked));
    let top = claude::top(&rows, first.or(hint.map(|(start, _)| start))?)?.0;
    Some(Place { rows, top, end, hint, first, marked, limit })
}

fn screen_of(rows: &[String]) -> String {
    let mut screen = rows.join("\n");
    screen.push('\n');
    screen
}

/// The last ASCII letter of the frame's first marker or numbered row becomes `z`.
fn reworded(screen: &str) -> Option<String> {
    let place = place(screen)?;
    let mut rows = place.rows.clone();
    let at = (place.top..rows.len()).find(|&at| claude::marker(&rows[at]) || claude::numbered(&rows[at]).is_some())?;
    let (index, letter) = rows[at].char_indices().rfind(|(_, character)| character.is_ascii_alphabetic())?;
    rows[at] = format!("{}{}{}", &rows[at][..index], if letter == 'z' { 'y' } else { 'z' }, &rows[at][index + 1..]);
    Some(screen_of(&rows))
}

/// The screen with each of its hint's rows changed; `None` when the frame
/// prints no hint.
fn hint_changed(screen: &str, change: impl Fn(&str) -> String) -> Option<String> {
    let place = place(screen)?;
    let (start, end) = place.hint?;
    let mut rows = place.rows.clone();
    for row in &mut rows[start..=end] {
        *row = change(row);
    }
    Some(screen_of(&rows))
}

fn swap_case(character: char) -> char {
    if character.is_ascii_uppercase() {
        character.to_ascii_lowercase()
    } else if character.is_ascii_lowercase() {
        character.to_ascii_uppercase()
    } else {
        character
    }
}

/// Every ASCII letter of the hint's rows swaps its case.
fn hint_recased(screen: &str) -> Option<String> {
    hint_changed(screen, |row| row.chars().map(swap_case).collect())
}

/// Each separator of the hint's rows becomes two spaces.
fn hint_reseparated(screen: &str) -> Option<String> {
    hint_changed(screen, |row| row.replace(" · ", "  "))
}

/// The blank rows inside the frame, above its last row, are dropped.
fn blank_rows_removed(screen: &str) -> Option<String> {
    let place = place(screen)?;
    let stop = place.hint.map_or(place.end, |(_, end)| end);
    let rows = place
        .rows
        .iter()
        .enumerate()
        .filter(|(at, row)| row.is_empty() && *at > place.top && *at < stop)
        .map(|(at, _)| at)
        .collect::<Vec<_>>();
    let mut kept = place.rows.clone();
    for at in rows.iter().rev() {
        kept.remove(*at);
    }
    Some(screen_of(&kept))
}

fn wrapped(indent: &str, words: &[&str], width: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in words {
        if !line.is_empty() && indent.len() + line.len() + 1 + word.len() > width {
            lines.push(format!("{indent}{line}"));
            line.clear();
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
    }
    if !line.is_empty() {
        lines.push(format!("{indent}{line}"));
    }
    lines
}

/// Each paragraph of the body is wrapped at `width` columns, with the
/// indentation of its first row. A notice's body ends at its hint.
fn rewrapped(screen: &str, width: usize) -> Option<String> {
    let place = place(screen)?;
    let rows = &place.rows;
    let stop = place.first.or(place.hint.map(|(start, _)| start))?;
    let title = (place.top..stop).find(|&at| !rows[at].is_empty() && !claude::header(&rows[at]) && !claude::decoration(&rows[at]))?;
    let mut out = rows[..=title].to_vec();
    let mut at = title + 1;
    while at < stop {
        if rows[at].is_empty() {
            out.push(String::new());
            at += 1;
            continue;
        }
        let indent = " ".repeat(claude::column(&rows[at]));
        let mut words = Vec::new();
        while at < stop && !rows[at].is_empty() {
            words.extend(rows[at].split_whitespace());
            at += 1;
        }
        out.extend(wrapped(&indent, &words, width));
    }
    out.extend_from_slice(&rows[stop..]);
    Some(screen_of(&out))
}

/// The marker moves to the first other option row, printed two columns
/// further left so that the label stays where it is; the row it leaves gets
/// two spaces instead.
fn highlight_moved(screen: &str) -> Option<String> {
    let place = place(screen)?;
    let marked = place.marked?;
    let rows = &place.rows;
    let label_column = claude::column(&rows[marked]) + 2;
    let is_option = |at: usize| {
        if claude::numbered(&rows[marked]).is_some() {
            claude::numbered(&rows[at]).is_some()
        } else {
            !claude::count(&rows[at]) && claude::column(&rows[at]) + if claude::marker(&rows[at]) { 2 } else { 0 } == label_column
        }
    };
    let other = (place.first?..=place.limit).find(|&at| at != marked && is_option(at))?;
    let indent = claude::column(&rows[other]);
    if indent < 2 {
        return None;
    }
    let unmarked = rows[marked].replacen("❯ ", "  ", 1);
    let mut changed = rows.clone();
    changed[marked] = unmarked;
    changed[other] = format!("{}❯ {}", &rows[other][..indent - 2], &rows[other][indent..]);
    Some(screen_of(&changed))
}

/// The hint's rows and the blank row above them are dropped.
fn hint_removed(screen: &str) -> Option<String> {
    let place = place(screen)?;
    let (start, end) = place.hint?;
    let mut rows = place.rows.clone();
    rows.drain(start..=end);
    if start > 0 && rows.get(start - 1).is_some_and(String::is_empty) {
        rows.remove(start - 1);
    }
    Some(screen_of(&rows))
}

/// The frame prints a hint that gives Enter no action, in place of its own.
fn without_enter(screen: &str) -> Option<String> {
    const OTHER: &str = "  tab to amend · esc to cancel";
    let place = place(screen)?;
    let rows = &place.rows;
    let changed = match place.hint {
        Some((start, end)) => {
            let mut changed = rows[..start].to_vec();
            changed.push(OTHER.to_owned());
            changed.extend_from_slice(&rows[end + 1..]);
            changed
        }
        None => {
            let mut changed = rows.clone();
            changed.push(String::new());
            changed.push(OTHER.to_owned());
            changed
        }
    };
    Some(screen_of(&changed))
}

#[test]
fn mutations_keep_recognition_and_only_words_change_the_fingerprint() {
    const LAYOUT: [&str; 7] =
        ["letter case", "separator", "blank rows", "re-wrapped", "re-wrapped wide", "status row", "highlight"];
    let mut applied = Vec::new();
    for name in ANSWERABLE {
        let screen = fixture(name);
        let frame = parse("claude", &screen).unwrap();
        let class = |changed: &str, what: &str| {
            let other = parse("claude", changed).unwrap_or_else(|| panic!("{name}: {what}"));
            assert_eq!((other.kind, other.answerable()), (frame.kind, frame.answerable()), "{name}: {what}");
            other.fingerprint
        };
        let choice = frame.kind == Kind::Choice;
        let same = vec![
            ("letter case", hint_recased(&screen)),
            ("separator", hint_reseparated(&screen)),
            ("blank rows", blank_rows_removed(&screen)),
            ("re-wrapped", rewrapped(&screen, 40)),
            ("re-wrapped wide", rewrapped(&screen, 200)),
            ("status row", Some(format!("{screen}\n\n Retry in 4s 12:03:02"))),
            ("highlight", if choice { highlight_moved(&screen) } else { None }),
        ];
        for (what, changed) in same.into_iter().filter_map(|(what, changed)| Some((what, changed?))) {
            // A mutation that leaves this screen as it is proves nothing about it.
            if changed == screen {
                continue;
            }
            applied.push(what);
            assert_eq!(class(&changed, what), frame.fingerprint, "{name}: {what}");
        }
        // The hint's bindings are part of what the person reads: a hint that
        // gives Enter no action leaves a choice answerable, by the agent's
        // convention, and changes its identity. A notice is its one `press`
        // binding, so the mutation does not apply to it.
        if choice && frame.hint.as_ref().map(|hint| hint.canonical()).as_deref() != Some("tab:amend · esc:cancel") {
            let other = class(&without_enter(&screen).unwrap(), "no Enter action");
            assert_ne!(other, frame.fingerprint, "{name}: no Enter action");
        }
        assert_ne!(class(&reworded(&screen).unwrap(), "a word"), frame.fingerprint, "{name}: a word");
        if choice && frame.hint.is_some() {
            assert_ne!(class(&hint_removed(&screen).unwrap(), "hint removed"), frame.fingerprint, "{name}: hint removed");
        }
    }
    for what in LAYOUT {
        assert!(applied.contains(&what), "{what} changed no committed screen");
    }
}

#[test]
fn a_prompt_echo_above_the_composer_or_a_fold_indicator_is_no_frame() {
    let panel = fixture(LIMITS);
    let body = panel.trim_end();
    let composer = format!("\n{RULE}\n❯\u{a0}\n{RULE}\n  ? for shortcuts\n");
    for screen in [format!("{body}{composer}"), format!("{body}\n\n─── ↓ 1 more ───\n  context left\n"),
        format!("{}\n\n{body}{composer}", fixture(NOTICE).trim_end())] {
        assert!(parse("claude", &screen).is_none(), "{screen}");
    }
}
#[test]
fn refusing_mutations_give_no_frame() {
    let screen = fixture(LIMITS);
    for (what, changed) in [
        ("clipped top rule", screen.lines().filter(|row| !claude::rule(row)).collect::<Vec<_>>().join("\n")),
        ("two rows after the hint", format!("{screen}\n\n Retry in 4s\n more")),
        ("composer under the panel", format!("{screen}\n{RULE}\n❯\u{a0}\n{RULE}\n  ? for shortcuts\n")),
        ("second marker", screen.replace("  2. Stop", "❯ 2. Stop")),
        ("one option", screen
            .replace("    2. Stop and wait for limit to reset\n", "")
            .replace("    3. Wait here, then continue automatically at Dec 16, 12:44am\n", "")),
        ("gap in the numbering", screen.replace("  2. Stop", "  3. Stop")),
    ] {
        assert!(parse("claude", &changed).is_none(), "{what}");
    }
}

#[test]
fn kimi_choices_preserve_option_groups_and_exclude_the_launcher() {
    let described = include_str!("../../../tests/fixtures/kimi-folder-trust.txt");
    let plain = include_str!("../../../tests/fixtures/kimi-project-trust-2.10.txt");
    let old = parse("kimi", described).unwrap();
    assert_eq!(old.options.len(), 2);
    assert_eq!(old.options[1].description, ["Exit Kimi Code. Asked again next launch."]);
    for (screen, first, last) in [
        (described, "Trust this folder", "Don't trust"),
        (plain, "Trust and continue", "Exit"),
    ] {
        let current = parse("kimi", screen).unwrap();
        assert!(current.answerable());
        assert_eq!(current.confirm(), "select");
        assert_eq!(current.selected, Some(0));
        assert_eq!(current.options[1].label, last);
        let moved = screen.replace(&format!("❯ {first}"), &format!("  {first}"))
            .replace(&format!("     {last}"), &format!("   ❯ {last}"));
        let next = parse("kimi", &format!("launcher text\n{moved}")).unwrap();
        assert_eq!(next.selected, Some(1));
        assert_eq!(next.fingerprint, current.fingerprint);
        let changed = parse("kimi", &screen.replace(first, "Start with new settings")).unwrap();
        assert_ne!(changed.fingerprint, current.fingerprint);
        assert!(changed.answerable());
        assert!(!parse("kimi", &screen.replace("Enter select", "Enter edit")).unwrap().answerable());
    }
}

#[test]
fn only_complete_unambiguous_kimi_panels_are_answerable() {
    let plain = include_str!("../../../tests/fixtures/kimi-project-trust-2.10.txt");
    for screen in [
        include_str!("../../../tests/fixtures/kimi-folder-trust-2.1-clipped-80x24.txt"),
        include_str!("../../../tests/fixtures/kimi-folder-trust-2.2-page-80x16.txt"),
        include_str!("../../../tests/fixtures/kimi-folder-trust-2.2-page-80x12.txt"),
        include_str!("../../../tests/fixtures/kimi-folder-trust-2.2-enlarge-80x8.txt"),
        include_str!("../../../tests/fixtures/kimi-question-clipped-80x24.txt"),
        &plain.replace("     Exit", "   ❯ Exit"),
        &plain.replace("settings.", "setti…"),
        &plain.replace("❯ ", "  "),
        &format!("{plain}\n  › composer"),
    ] {
        assert!(parse("kimi", screen).is_none(), "{screen}");
    }
    let menu = "────────────────────────────\n  Where next?\n\n   → [1] Alpha\n     [2] Beta\n\n  ↑↓ navigate  ↵ choose\n────────────────────────────";
    let frame = parse("kimi", menu).unwrap();
    assert!(frame.answerable());
    assert!(!parse("kimi", &menu.replace("↵ choose", "Space toggle  ↵ choose")).unwrap().answerable());
    assert_eq!(frame.options[0].label, "Alpha");
    assert_eq!(frame.options[1].label, "Beta");
    assert_eq!(parse("kimi", &menu.replace('→', "▶")).unwrap(), frame);
    assert!(!parse("kimi", &menu.replace("Alpha", "[ ] Alpha")).unwrap().answerable());
}

#[test]
fn codex_choices_require_one_numbered_list_at_startup() {
    let screen = include_str!("../../../tests/fixtures/codex-folder-trust-0167.txt");
    let frame = parse("codex", screen).unwrap();
    assert!(frame.answerable());
    assert_eq!(frame.options[1].label, "Back to Agent Command Center");
    let moved = screen.replace("› 1.", "  1.").replace("  2.", "› 2.");
    let other = parse("codex", &moved).unwrap();
    assert_eq!(other.selected, Some(1));
    assert_eq!(frame.fingerprint, other.fingerprint);
    assert!(parse("codex", screen.split("enter continue").next().unwrap()).unwrap().answerable());
    assert!(!parse("codex", &screen.replace("enter continue", "enter expand")).unwrap().answerable());
    for screen in [
        screen.replace("› 1.", "  1."),
        screen.replace("  2.", "› 2."),
        screen.replace("  2.", "  3."),
        format!("› earlier message\n{screen}"),
        format!("• previous reply\n{screen}"),
        format!("{screen}\n› draft"),
    ] {
        assert!(parse("codex", &screen).is_none(), "{screen}");
    }
}
