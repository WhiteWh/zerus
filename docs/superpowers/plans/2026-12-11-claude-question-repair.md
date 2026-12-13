# Claude's question panel on 2.1.341 (D1b, part 2) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `tests/test_claude_questions_native.py` passes on official Claude Code 2.1.341 again, so a question answered from Activity reaches the panel as keys, and it keeps passing on the pinned 2.1.296 and 2.1.314.

**Architecture:** Claude Code 2.1.341 kept the question panel's request, options, commit marks and caret cell and changed its frame (spec 7b). `src/state/claude_question.rs` learns the second frame where it reads the top row, the legend, the Other hint, the review and the focus under Other; everything else, the guards and the keys, is shared. The engine gains one step: one multi-select question has no review on 2.1.341, so Enter goes from the page's `Submit` row after that page is read again.

**Tech Stack:** Rust (`hgs` bin crate, toolchain `+1.100.1`, `--locked`), Python `unittest` native fixtures with a real Claude Code against a localhost API fixture in a private HOME and tmux socket.

**Spec:** `docs/superpowers/specs/2026-12-11-universal-native-prompts-design.md` (sections 7b, 8.2 and 11). Task card `zerus/T-604w0p`.

## Global Constraints

- The reviewed parser keeps its request, its guards and its keys. Nothing here widens who may answer or which option is sent (spec 7b).
- A recorded question panel is never answered by the universal card (spec 8.6, 11).
- Key hints are read only with the grammar of `src/state/key_hint.rs` (spec 8.2).
- Toolchain `+1.100.1`, `--locked`. Unit tests: `cargo +1.100.1 test --locked --bin hgs <filter> -- --test-threads=4` (the default thread count fails one load-bound listing test on this machine).
- Native suites run from `tests/` with `env -u HGS_SESSION -u HGS_RUN_ID HGS_TEST_BIN=<worktree>/target/debug/hgs HGS_CLAUDE_TEST_BIN=<claude>`, against the official 2.1.341 (`/opt/claude-code/bin/claude`) and the pinned 2.1.314 and 2.1.296 (`/tmp/cc-pinned/<version>/claude`; a new clone fetches them with `install_native` in `scripts/ci/agent-compatibility.py`).
- Fixtures are real captures from 2.1.341. A capture is written to a fixture with no trailing spaces, no trailing blank rows and the suite's private directory replaced by `/work/example`. They contain no account, key, identifier or personal path. The existing fixtures stay and keep passing.
- Only tmux servers started for a capture or a suite are used, by their private sockets. No live agent, session or socket is touched.
- No commit or push until the owner authorizes them.
- The repository language is English.

## Review Focus

1. A question, an option label or an Other draft that itself looks like a tab row (`Ask …`), a review row (`Header:  answer`) or a legend on the 2.1.341 frame: the page is read as the question it is, or refused, never as a review. (Tasks 2 and 3.)
2. An Other draft drawn in Claude's secondary style, or spelled like a hint: it is a draft; a paste into it is refused by the paste check, and nothing is submitted. (Task 2.)
3. A 2.1.341 panel clipped by a short pane, with the fold row `↑ N more lines`: no key is sent; an unviewed pane grows until the panel is complete. (Tasks 1 and 2.)
4. One multi-select question on 2.1.341: when Enter is about to be sent, a check that is not wanted, a changed editor or the focus elsewhere sends nothing. (Task 4.)
5. A review whose controls are missing, changed or not right before the legend, and a tab row without its rule: refused. (Tasks 1 and 3.)

## Captures

Every fixture below was captured on 2026-12-11 from 2.1.341 through the repository's native fixture: a scratch subclass of `NativeClaudeQuestions` (from `tests/`, private HOME and tmux socket, localhost API), the keys of the table sent with `tmux send-keys`, then `tmux capture-pane -p -J`. "Four questions" is `ITEMS`, "one question" `ITEMS[:1]`, "three questions" `ITEMS[:3]`, "the wrapped questions" `WRAPPED_ITEMS`, "one multi-select question" is `Which release should we prepare?` with `Stable` and `Preview` and `multiSelect: true`, unless a table says otherwise. The pane is 120x45 unless the name says otherwise. A fixture keeps Claude's blank rows; it has no styling, so a test adds SGR codes where it reads a style (as the tests of the 2.1.289 frame do).

---

### Task 1: The frame — top row, legend, complete and clipped

**Files:**
- Create: `tests/fixtures/claude-question-tabs-single-2.1.341.txt`, `tests/fixtures/claude-question-tabs-one-2.1.341.txt`, `tests/fixtures/claude-question-tabs-multi-2.1.341.txt`, `tests/fixtures/claude-question-tabs-review-2.1.341.txt`, `tests/fixtures/claude-question-tabs-80x24-other-2.1.341.txt`, `tests/fixtures/claude-question-tabs-clipped-80x24-2.1.341.txt`
- Modify: `src/state/claude_question.rs` (`panel_top`, `panel_bottom`; new `Layout`, `tab_row`, `legend`)
- Test: `src/state/claude_question.rs` (tests module)

**Interfaces:**
- Produces: `enum Layout { Classic, Tabs }`; `fn tab_row(row: &str, single_header: Option<&str>) -> Option<Layout>`; `fn legend(rows: &[String]) -> Option<usize>`, the index of the legend's first row. Tasks 2, 3 and 4 consume them.

| Fixture | Questions | Keys before the capture | What it shows |
|---|---|---|---|
| `tabs-single` | four | none | tab 1, `❯ 1. Stable` |
| `tabs-one` | one | none | ` Ask · Release`, `❯ 1. Stable` |
| `tabs-multi` | four | `Tab`, `Space` | tab 2, `❯ 1. [✔] Unit` |
| `tabs-review` | three | `2`, `1`, `3`, `Tab`, `Down`, `Down`, bracketed paste `Привет from Zerus`, `Enter` | the review: Preview, Unit, UI, Привет from Zerus |
| `tabs-80x24-other` | one, 80x24 | `Down`, `Down` | Other focused; the legend without `↑/↓ to navigate ·` |
| `tabs-clipped-80x24` | one multi-select question with four options whose descriptions are `Свой совместимый адрес локальной модели и корпоративного прокси: ` repeated to 330 characters, 80x24 | none, before any inspection | the top off screen, `↑ 12 more lines` directly above the legend |

- [x] **Step 1: Write the six fixtures** with the rule of Global Constraints.

- [x] **Step 2: Write the failing tests** at the end of the `tests` module

```rust
    // Claude Code 2.1.341: a tab row under a rule, a legend of key hints, no closing rule.
    const TABS_SINGLE: &str = include_str!("../../tests/fixtures/claude-question-tabs-single-2.1.341.txt");
    const TABS_ONE: &str = include_str!("../../tests/fixtures/claude-question-tabs-one-2.1.341.txt");
    const TABS_MULTI: &str = include_str!("../../tests/fixtures/claude-question-tabs-multi-2.1.341.txt");
    const TABS_REVIEW: &str = include_str!("../../tests/fixtures/claude-question-tabs-review-2.1.341.txt");
    const TABS_80_OTHER: &str = include_str!("../../tests/fixtures/claude-question-tabs-80x24-other-2.1.341.txt");
    const TABS_CLIPPED: &str = include_str!("../../tests/fixtures/claude-question-tabs-clipped-80x24-2.1.341.txt");
    #[test]
    fn the_2_1_341_frame_runs_from_its_rule_to_its_legend() {
        for screen in [TABS_SINGLE, TABS_ONE, TABS_MULTI, TABS_REVIEW, TABS_80_OTHER] {
            assert!(complete(screen), "{screen}");
            assert!(!clipped(screen), "{screen}");
        }
        // Taller than its pane: the legend shows and the tab row does not.
        assert!(clipped(TABS_CLIPPED));
        assert!(!complete(TABS_CLIPPED));
        // The tab row without the rule above it is clipped as well.
        let unruled: String = TABS_SINGLE.lines().filter(|row| !divider(row.trim())).map(|row| format!("{row}\n")).collect();
        assert!(clipped(&unruled));
        assert!(!complete(&unruled));
        // A legend without a tab row, a rule without a tab row and an empty screen are no panel.
        for screen in ["", "❯ Ask questions with the tool now.\n", " esc to cancel\n",
            format!("{}\n esc to cancel", "─".repeat(80)), format!("{}\nAsk questions with the tool now.\n\n1. Yes", "─".repeat(80))] {
            assert!(!clipped(screen) && !complete(screen), "{screen}");
        }
        // On a narrow row the legend loses its leading binding and still ends the panel.
        assert!(TABS_80_OTHER.contains("enter to submit · ctrl+g to edit in VS Code · esc to cancel"));
    }
    #[test]
    fn a_tab_row_and_a_legend_are_known_by_their_shape() {
        for (row, header, layout) in [("←  ☐ Release  ☐ Checks  ✔ Submit  →", None, Some(Layout::Classic)),
            ("☐ Release", Some("Release"), Some(Layout::Classic)), ("☒ Release", Some("Release"), Some(Layout::Classic)),
            ("☐ Release", Some("Checks"), None), ("☐ Release", None, None)] {
            assert_eq!(tab_row(row, header), layout, "{row} {header:?}");
        }
        for row in ["Ask", "Ask · Release", "Ask  Release   Checks ✔   Notes   Submit", "Ask · Provider and release channel settings"] {
            assert_eq!(tab_row(row, None), Some(Layout::Tabs), "{row}");
            assert_eq!(tab_row(&format!("  {row}  "), None), Some(Layout::Tabs), "{row}");
        }
        for row in ["", "Ask questions with the tool now.", "❯ Ask questions with the tool now.",
            "   Notes   Extras   Submit", "Asking  for more", "AskMe  something", "Ask·Release"] {
            assert_eq!(tab_row(row, None), None, "{row}");
        }
        let rows = |screen: &str| screen.trim().lines().map(|row| row.trim().to_owned()).collect::<Vec<_>>();
        // One block after a blank row, wrapped anywhere, or with leading bindings dropped.
        for legend_text in ["↑/↓ to navigate · enter to select · esc to cancel",
            "enter to submit · ctrl+g to edit in VS Code · esc to\ncancel",
            "enter to confirm · ctrl+g\nto edit in VS Code · esc\nto cancel"] {
            let screen = format!("{} \n Ask · Release\n\n Question?\n\n❯ 1. Yes\n 2. No\n\n{legend_text}", "─".repeat(30));
            let rows = rows(&screen);
            assert_eq!(legend(&rows), Some(rows.len() - legend_text.lines().count()), "{legend_text}");
            assert!(panel_bottom(&rows), "{legend_text}");
        }
        // No legend: another text, a hint without Esc, or a status row after the panel across a blank row.
        for tail in ["Ready to submit your answers?", "enter to select · tab to amend", "esc to cancel\n\n✻ Waiting for 5s"] {
            let screen = format!("{} \n Ask · Release\n\n Question?\n\n❯ 1. Yes\n 2. No\n\n{tail}", "─".repeat(30));
            assert_eq!(legend(&rows(&screen)), None, "{tail}");
            assert!(!panel_bottom(&rows(&screen)), "{tail}");
        }
    }
```

- [x] **Step 3: Run them to see them fail**

Run: `cargo +1.100.1 test --locked --bin hgs state::claude_question::tests::the_2_1_341_frame state::claude_question::tests::a_tab_row -- --test-threads=4`
Expected: does not compile (`Layout`, `tab_row` and `legend` not found). Add `#[derive(Clone, Copy, Debug, PartialEq, Eq)] enum Layout { Classic, Tabs }`, `fn tab_row(_: &str, _: Option<&str>) -> Option<Layout> { None }` and `fn legend(_: &[String]) -> Option<usize> { None }` as stubs and run again.
Expected: `a_tab_row_and_a_legend_…` fails on the first `Tabs` row; `the_2_1_341_frame_…` fails on `complete(TABS_SINGLE)`.

- [x] **Step 4: Find the frame**

- `tab_row(row, single_header)`: the classic frame is the row `parse` looks for today (`← … →` with `✔ Submit`, or, only when `single_header` is given, `☐ <header>` or `☒ <header>`). The 2.1.341 frame is a trimmed row that is `Ask`, or continues with ` · ` or with two spaces (tab names three spaces apart, the last one `Submit`). Its names may wrap onto the next rows and are not read.
- `legend(rows)`: the rows after the last empty row, joined with one space, are one key hint with an `esc` binding, and the function gives their first index. When that block holds other rows above the legend (a folded panel prints `↑ 12 more lines` where the blank row was), the shortest tail of up to six rows that is such a hint gives the index instead.
- `panel_top`: the row after a divider is a tab row of either frame (`single_header` is `None` there). Keep its lenient `☐ `/`☒ ` check for the classic single-question row.
- `panel_bottom`: also true when `legend(rows)` is some.

- [x] **Step 5: Run them to see them pass, with the module's other tests**

Run: `cargo +1.100.1 test --locked --bin hgs state::claude_question`
Expected: the two new tests and every older test pass.

- [x] **Step 6: Commit** (made on 2026-12-12 as one commit per delivery; see As executed)

```bash
git add src/state/claude_question.rs tests/fixtures/claude-question-tabs-single-2.1.341.txt tests/fixtures/claude-question-tabs-one-2.1.341.txt tests/fixtures/claude-question-tabs-multi-2.1.341.txt tests/fixtures/claude-question-tabs-review-2.1.341.txt tests/fixtures/claude-question-tabs-80x24-other-2.1.341.txt tests/fixtures/claude-question-tabs-clipped-80x24-2.1.341.txt
git commit -m "Find the frame of Claude Code 2.1.341's question panel"
```

---

### Task 2: The question page

**Files:**
- Create: `tests/fixtures/claude-question-tabs-other-2.1.341.txt`, `tests/fixtures/claude-question-tabs-other-filled-2.1.341.txt`, `tests/fixtures/claude-question-tabs-committed-2.1.341.txt`, `tests/fixtures/claude-question-tabs-next-2.1.341.txt`, `tests/fixtures/claude-question-tabs-60-2.1.341.txt`, `tests/fixtures/claude-question-tabs-30-2.1.341.txt`, `tests/fixtures/claude-question-tabs-gutter-2.1.341.txt`, `tests/fixtures/claude-question-tabs-80-other-2.1.341.txt`
- Modify: `src/state/claude_question.rs` (`parse`, `empty_hint`; new `action`, `hint_styled`)
- Test: `src/state/claude_question.rs` (tests module)

**Interfaces:**
- Consumes: `Layout`, `tab_row`, `legend` (Task 1).
- Produces: `fn action(row: &str) -> Option<bool>` (the `Next` or `Submit` row under Other, and whether it has the focus); `fn hint_styled(row: &[(char, OtherStyle)]) -> bool`. In the 2.1.341 frame `parse` gives `focused == options.len() + 1` when that row has the focus (Task 4).

| Fixture | Questions | Keys before the capture | What it shows |
|---|---|---|---|
| `tabs-other` | one | `Down`, `Down` | Other focused: `❯ 3. Type something else` |
| `tabs-other-filled` | four | `Down`, `Down`, `hello` | `❯ 3. hello` |
| `tabs-committed` | four | `1`, `Left` | tab 1 revisited: `❯ 1. Stable ✔` |
| `tabs-next` | four | `Tab`, `Down` ×4 | tab 2: `❯    Next` has the focus |
| `tabs-60` | four, 60x45 | `Tab`, `Down` ×3 | tab 2 with Other focused; the legend on two rows |
| `tabs-30` | four, 30x45 | `Tab`, `Down` ×3 | the tab row on two rows, a gutter before the question, the legend on three rows |
| `tabs-gutter` | the wrapped questions, 87x45 | `1`, `2`, `Tab` | tab 3: a gutter before each row of the long question |
| `tabs-80-other` | four, 80x45 | `Tab`, `Down` ×3, a draft of 100 `x` | tab 2: `❯ 4. [✔]` and the draft wrapped under the text column |

- [x] **Step 1: Write the eight fixtures** with the rule of Global Constraints.

- [x] **Step 2: Write the failing tests**

```rust
    // One question, with or without multi-select.
    fn one(multi: bool) -> Value {
        let mut item = json!({"question":"Which release should we prepare?","header":"Release","options":[
            {"label":"Stable","description":"Use stable build"},{"label":"Preview","description":"Use preview build"}]});
        if multi { item["multiSelect"] = json!(true); }
        json!({"questions":questions::normalize(&json!([item])).unwrap(),"tool_call_id":"toolu_native_fixture"})
    }
    // Four questions, the third one long, as the wrapped native fixture.
    fn four() -> Value {
        json!({"questions":questions::normalize(&json!([items()[0], items()[1],
            {"question":"What else should we know? Compare /work/example/projects/a-really-long-directory-name/contracts/template-with-a-long-name.html after step 1. review.",
             "header":"Notes","options":[{"label":"Nothing","description":"No extra notes"},{"label":"Later","description":"Discuss later"}]},
            {"question":"Which extra checks should we include?","header":"Extras","multiSelect":true,
             "options":[{"label":"Mac","description":"Check macOS"},{"label":"Linux","description":"Check Linux"}"}])).unwrap(),
            "tool_call_id":"toolu_native_fixture"})
    }
    const TABS_OTHER: &str = include_str!("../../tests/fixtures/claude-question-tabs-other-2.1.341.txt");
    const TABS_OTHER_FILLED: &str = include_str!("../../tests/fixtures/claude-question-tabs-other-filled-2.1.341.txt");
    const TABS_COMMITTED: &str = include_str!("../../tests/fixtures/claude-question-tabs-committed-2.1.341.txt");
    const TABS_NEXT: &str = include_str!("../../tests/fixtures/claude-question-tabs-next-2.1.341.txt");
    const TABS_60: &str = include_str!("../../tests/fixtures/claude-question-tabs-60-2.1.341.txt");
    const TABS_30: &str = include_str!("../../tests/fixtures/claude-question-tabs-30-2.1.341.txt");
    const TABS_GUTTER: &str = include_str!("../../tests/fixtures/claude-question-tabs-gutter-2.1.341.txt");
    const TABS_80_OTHER_TEXT: &str = include_str!("../../tests/fixtures/claude-question-tabs-80-other-2.1.341.txt");
    #[test]
    fn recognizes_2_1_341_question_pages() {
        let card = card();
        // A committed capture has no styling: its hint is text, as on the 2.1.289 frame.
        assert!(matches!(parse(TABS_SINGLE, &card).unwrap(), Panel::Question { index: 0, focused: 0, checked, other, empty_other: false, caret: None }
            if checked.is_empty() && other == "Type something else"));
        assert!(matches!(parse(TABS_ONE, &one(false)).unwrap(), Panel::Question { index: 0, focused: 0, empty_other: false, .. }));
        assert!(matches!(parse(TABS_MULTI, &card).unwrap(), Panel::Question { index: 1, focused: 0, checked, .. } if checked == BTreeSet::from([0])));
        assert!(matches!(parse(TABS_OTHER, &one(false)).unwrap(), Panel::Question { index: 0, focused: 2, other, empty_other: false, caret: None }
            if other == "Type something else"));
        assert!(matches!(parse(TABS_OTHER_FILLED, &card).unwrap(), Panel::Question { index: 0, focused: 2, other, empty_other: false, .. } if other == "hello"));
        assert!(matches!(parse(TABS_COMMITTED, &card).unwrap(), Panel::Question { index: 0, focused: 0, checked, .. } if checked == BTreeSet::from([0])));
        assert!(!same_panel(TABS_SINGLE, TABS_COMMITTED, &card));
        // The same page at 60 and 30 columns, with the tab row and the legend wrapped.
        for screen in [TABS_60, TABS_30] {
            assert!(matches!(parse(screen, &card).unwrap(), Panel::Question { index: 1, focused: 3, checked, other, .. }
                if checked.is_empty() && other == "Type something else"), "{screen}");
            assert!(complete(screen) && !clipped(screen), "{screen}");
        }
        // A gutter before each row of a long question is decoration only.
        assert!(matches!(parse(TABS_GUTTER, &four()).unwrap(), Panel::Question { index: 2, focused: 0, empty_other: false, .. }));
        // A draft wrapped under the editor's text column keeps both rows and its indentation.
        assert!(matches!(parse(TABS_80_OTHER_TEXT, &card).unwrap(), Panel::Question { index: 1, focused: 3, checked, other, .. }
            if checked == BTreeSet::from([3]) && other.lines().count() == 2 && other.starts_with("xxxx") && other.contains('\n')));
        for (from, to) in [("Compare", "Compare now"), ("template-with-a-long-name.html", "template-with-a-long-name.htm"), ("Discuss later", "Later")] {
            assert!(parse(&TABS_GUTTER.replace(from, to), &four()).is_err(), "{from}");
        }
    }
    #[test]
    fn refuses_changed_clipped_or_unfocused_2_1_341_question_pages() {
        let card = card();
        for changed in [
            TABS_SINGLE.replace("Which release should we prepare?", "Another question?"),
            TABS_SINGLE.replace("Use preview build", "Different description"),
            TABS_SINGLE.replace("2. Preview", "2. Other choice"),
            TABS_SINGLE.replace("❯ 1.", "  1."),
            TABS_SINGLE.replace(" esc to cancel", " esc to leave"),
            TABS_SINGLE.replace("    3. Type something else\n", ""),
            TABS_SINGLE.replace("    3. Type something else\n", "    3. Type something else\n  unexpected row\n"),
            TABS_MULTI.replace("❯ 1. [ ] Unit", "❯ 1. [x] Unit"),
            TABS_30.replace("❯ 4. [ ] Type something else", "    4. [ ] Type something else"),
            // The tab row without its rule is no panel.
            TABS_SINGLE.lines().filter(|row| !divider(row.trim())).map(|row| format!("{row}\n")).collect::<String>(),
        ] {
            assert!(parse(&changed, &card).is_err(), "{changed}");
        }
        // Clipped by a short pane: its top is off screen and nothing is sent.
        assert_eq!(parse(TABS_CLIPPED, &one(true)).unwrap_err(), "Claude's question is not fully visible. Open Terminal to check it.");
        // The focus on the row under Other is no option focus.
        assert_eq!(parse(TABS_NEXT, &card).unwrap_err(), "Select an answer option in Terminal first");
    }
    #[test]
    fn an_empty_editor_is_known_by_its_styling_not_its_words() {
        let card = card();
        // The caret on the first letter; unfocused, secondary gray; a committed answer, its mark removed first.
        for hint in ["\x1b[7mT\x1b[0;2mype something else\x1b[0m", "\x1b[38;5;246mType something else\x1b[39m",
            "\x1b[2mWrite your own answer\x1b[0m", "\x1b[38;5;246mWrite your own answer \x1b[38;5;114m✔\x1b[39m"] {
            let screen = TABS_OTHER_FILLED.replace("hello", hint);
            assert!(matches!(parse(&screen, &card).unwrap(), Panel::Question { index: 0, focused: 2, empty_other: true, .. }), "{hint:?}");
        }
        // A draft is not empty, whatever it spells: typed text has no secondary style.
        for draft in ["Type something else", "Type something", "Write your own answer", "x\x1b[7m \x1b[0m",
            "\x1b[7mT\x1b[0mype something else", "Type something.\x1b[7m \x1b[0m"] {
            let screen = TABS_OTHER_FILLED.replace("hello", draft);
            assert!(matches!(parse(&screen, &card).unwrap(), Panel::Question { empty_other: false, .. }), "{draft:?}");
            // A paste into it never shows the pasted text alone.
            assert!(!pasted_projection(draft, "GUI   authoritative answer"), "{draft:?}");
        }
        // A committed single answer: the caret sits before the green mark.
        let committed = TABS_OTHER_FILLED.replace("hello", "hello\x1b[7m \x1b[0m \x1b[38;5;114m✔\x1b[39m");
        assert!(matches!(parse(&committed, &card).unwrap(), Panel::Question { focused: 2, other, checked, empty_other: false, caret }
            if other == "hello" && checked == BTreeSet::from([2]) && caret == Some(Caret { row: 0, column: 5, line_end: true })));
        // The same text without that style is a literal draft.
        assert!(matches!(parse(&TABS_OTHER_FILLED.replace("hello", "hello \x1b[38;5;114m✔"), &card).unwrap(),
            Panel::Question { other, checked, .. } if other == "hello ✔" && checked.is_empty()));
    }
```

- [x] **Step 3: Run them to see them fail**

Run: `cargo +1.100.1 test --locked --bin hgs state::claude_question`
Expected: the three new tests fail on `parse(TABS_SINGLE, &card).unwrap()` and `parse(TABS_OTHER_FILLED, &card).unwrap()` with `Claude's question is not fully visible. Open Terminal to check it.`; `refuses_…` fails on its first `is_err()` assertion only because `parse` errors for the unchanged page as well, which its `TABS_30` and `TABS_NEXT` lines make plain; the older tests pass.

- [x] **Step 4: Read the question page of both frames**

- In `parse` the top row is the last row for which `tab_row(row, (items.len() == 1).then_some(single_header))` is some and a divider stands above it; it gives the `Layout`. In the 2.1.341 frame the rows up to the first empty row after it are the rest of a wrapped tab row and are skipped with it.
- The review of the classic frame (`Review your answers`) stays where it is; the 2.1.341 review is Task 3.
- The legend: the classic frame keeps its three tokens. The 2.1.341 frame needs `legend(rows)`, with the error of the classic tokens when there is none, and its options end at the empty row before the legend (at the legend when that row is not empty) instead of at the next divider.
- `action(row)` reads the row under Other, `Next` or `Submit`, with or without `❯` and with any number of spaces. It ends the editor rows as before. In the 2.1.341 frame it may have the focus: then no numbered row has it and `focused` is `options.len() + 1`. In the classic frame, and whenever no row has the focus, the error stays `Select an answer option in Terminal first`.
- `empty_hint` keeps its shape (one row, the commit mark removed first) and drops its two texts: the editor is empty when `hint_styled` holds. `hint_styled` is the per-letter test `empty_hint` applies today: every letter dim or gray (246), and only the first may carry the caret.
- Nothing else changes: the question and option matching, the wrapped rows, the caret, the checkbox prefixes and the commit marks are shared.

- [x] **Step 5: Run them to see them pass, with the module's other tests**

Run: `cargo +1.100.1 test --locked --bin hgs state::claude_question`
Expected: all tests pass.

- [x] **Step 6: Add the wrapped-pages test of the 2.1.341 frame**, next to `recognizes_panels_wrapped_at_any_terminal_width`

```rust
    // Claude wraps the tab row by tab names and drops leading legend bindings
    // on a narrow row. From 82 columns both keep one row, so only the text rows
    // are re-wrapped here.
    fn rewrap_tabs(screen: &str, width: usize) -> String {
        let mut out = Vec::new();
        for row in screen.lines() {
            if divider(row.trim()) || tab_row(row, Some("")).is_some() || action(row).is_some()
                || key_hint::parse(row.trim()).is_some() || row.chars().count() <= width {
                out.push(row.to_owned());
                continue;
            }
            // As `rewrap`: the row keeps its marker column and wraps its text.
            let chars: Vec<char> = row.chars().collect();
            let column = chars.iter().take_while(|c| c.is_whitespace() || "❯│●[]✔.0123456789".contains(**c)).count();
            let head: String = chars[..column].iter().collect();
            let next: String = head.chars().map(|c| if c == '│' { c } else { ' ' }).collect();
            let text: String = chars[column..].iter().collect();
            for (i, part) in ink_wrap(text.trim_end(), width - column).into_iter().enumerate() {
                out.push(format!("{}{part}", if i == 0 { &head } else { &next }));
            }
        }
        out.join("\n") + "\n"
    }
    #[test]
    fn recognizes_2_1_341_pages_wrapped_at_any_terminal_width() {
        let card = json!({"questions":questions::normalize(&serde_json::from_str::<Value>(&widen(&items().to_string())).unwrap()).unwrap(),"tool_call_id":"toolu_native_fixture"});
        for fixture in [TABS_SINGLE, TABS_MULTI, TABS_OTHER, TABS_OTHER_FILLED] {
            let screen = widen(fixture);
            let expected = parse(&screen, &card).unwrap();
            for width in 82..=160 {
                let wrapped = rewrap_tabs(&screen, width);
                assert_eq!(parse(&wrapped, &card).unwrap(), expected, "{width}\n{wrapped}");
            }
        }
        let four = four();
        let screen = widen(TABS_GUTTER).replace("we publish before the candidate is verified and published?", "we know? Compare /work/example/projects/a-really-long-directory-name/contracts/template-with-a-long-name.html after step 1. review.");
        let expected = parse(&screen, &four).unwrap();
        for width in 82..=160 {
            let wrapped = rewrap_tabs(&screen, width);
            assert_eq!(parse(&wrapped, &four).unwrap(), expected, "{width}\n{wrapped}");
        }
        // Wrapping never hides a changed option, question or editor text.
        let screen = widen(TABS_SINGLE);
        for (from, to) in [("template.html", "template.htm"), ("1. Stable", "1. Stable build"), ("step 2.", "step 3.")] {
            assert!(parse(&rewrap_tabs(&screen.replace(from, to), 82), &card).is_err(), "{from}");
        }
        assert!(parse(&rewrap_tabs(&widen(TABS_OTHER_FILLED).replace("hello", "hellx"), 82), &card).is_err());
    }
```

`widen` and `ink_wrap` are the helpers of `recognizes_panels_wrapped_at_any_terminal_width`; move `widen` and its `long` table next to them so both tests share them, unchanged.

- [x] **Step 6a: See it fail.** With `fn rewrap_tabs(screen: &str, _: usize) -> String { screen.to_owned() }` as a stub, add one assertion at the top of the test's first loop: `assert!(rewrap_tabs(&screen, 82).lines().count() > screen.lines().count(), "{fixture}");`.

Run: `cargo +1.100.1 test --locked --bin hgs state::claude_question::tests::recognizes_2_1_341_pages_wrapped -- --test-threads=4`
Expected: fails on that assertion for `TABS_SINGLE` (its widened rows are longer than 82 columns and the stub wraps nothing).

- [x] **Step 6b: Write `rewrap_tabs`** with the body above.

Run: the same command.
Expected: passes.

- [x] **Step 7: Commit** (made on 2026-12-12 as one commit per delivery; see As executed)

```bash
git add src/state/claude_question.rs tests/fixtures/claude-question-tabs-other-2.1.341.txt tests/fixtures/claude-question-tabs-other-filled-2.1.341.txt tests/fixtures/claude-question-tabs-committed-2.1.341.txt tests/fixtures/claude-question-tabs-next-2.1.341.txt tests/fixtures/claude-question-tabs-60-2.1.341.txt tests/fixtures/claude-question-tabs-30-2.1.341.txt tests/fixtures/claude-question-tabs-gutter-2.1.341.txt tests/fixtures/claude-question-tabs-80-other-2.1.341.txt
git commit -m "Read the question page of Claude Code 2.1.341"
```

---

### Task 3: The review page

**Files:**
- Create: `tests/fixtures/claude-question-tabs-review-unanswered-2.1.341.txt`, `tests/fixtures/claude-question-tabs-review-long-2.1.341.txt`
- Modify: `src/state/claude_question.rs` (`parse`; new `tab_name`, `tabs_review`)
- Test: `src/state/claude_question.rs` (tests module)

**Interfaces:**
- Consumes: `Layout`, `legend` (Task 1), `hint_styled` (Task 2).
- Produces: `fn tab_name(item: &Value, index: usize) -> String` (the header, or `Q<n>` for the nth question when it has none); `fn tabs_review(rows: &[String], styled: &[Vec<(char, OtherStyle)>], items: &[Value], title: usize) -> Result<Panel>`.

| Fixture | Questions | Keys before the capture | What it shows |
|---|---|---|---|
| `tabs-review-unanswered` | three | `Tab` ×3 | every row `Not answered` |
| `tabs-review-long` | four | `Down`, `Down`, a draft of 60 `x`, a space and 60 `y`, `Enter`, `Tab` ×2 | the first answer wrapped under the answer column, the others `Not answered` |

- [x] **Step 1: Write the two fixtures** with the rule of Global Constraints.

- [x] **Step 2: Write the failing tests**

```rust
    // Claude prints `Not answered` in its secondary gray; a committed capture has no styling.
    fn gray(screen: &str) -> String { screen.replace("Not answered", "\x1b[38;5;246mNot answered\x1b[39m") }
    const TABS_REVIEW_UNANSWERED: &str = include_str!("../../tests/fixtures/claude-question-tabs-review-unanswered-2.1.341.txt");
    const TABS_REVIEW_LONG: &str = include_str!("../../tests/fixtures/claude-question-tabs-review-long-2.1.341.txt");
    #[test]
    fn recognizes_2_1_341_reviews() {
        let card = card();
        assert_eq!(parse(TABS_REVIEW, &card).unwrap(), Panel::Review { answers: vec!["Preview".into(), "Unit, UI".into(), "Привет from Zerus".into()], focused: 0 });
        // A question without an answer is no answer; the placeholder words alone are text.
        assert_eq!(parse(&gray(TABS_REVIEW_UNANSWERED), &card).unwrap(), Panel::Review { answers: vec![String::new(); 3], focused: 0 });
        assert_eq!(parse(TABS_REVIEW_UNANSWERED, &card).unwrap(), Panel::Review { answers: vec!["Not answered".into(); 3], focused: 0 });
        assert!(matches!(parse(&TABS_REVIEW.replace("❯ 1. Submit answers\n    2. Cancel", "    1. Submit answers\n❯ 2. Cancel"), &card).unwrap(), Panel::Review { focused: 1, .. }));
        // A long answer keeps its wrapped rows.
        let long = parse(&gray(TABS_REVIEW_LONG), &four()).unwrap();
        let Panel::Review { answers, focused } = &long else { panic!("{long:?}") };
        assert_eq!((answers.len(), *focused), (4, 0));
        assert!(answers[1..].iter().all(String::is_empty));
        assert!(review_shows(answers, &[format!("{} {}", "x".repeat(60), "y".repeat(60)), String::new(), String::new(), String::new()]));
        assert!(!review_shows(answers, &[format!("{} {}", "x".repeat(60), "z".repeat(60)), String::new(), String::new(), String::new()]));
        assert!(!review_shows(answers, &["Not answered".to_owned(), String::new(), String::new(), String::new()]));
    }
    #[test]
    fn refuses_changed_missing_or_unfocused_2_1_341_reviews() {
        let card = card();
        let cancel = "❯ 1. Submit answers\n    2. Cancel";
        for changed in [
            TABS_REVIEW.replace("Preview", "Stable"),
            TABS_REVIEW.replace("Release:", "Releases:"),
            TABS_REVIEW.replace("Checks:   Unit, UI\n", ""),
            TABS_REVIEW.replace("    2. Cancel\n", ""),
            TABS_REVIEW.replace("❯ 1. Submit answers", "  1. Submit answers"),
            TABS_REVIEW.replace(cancel, "    1. Submit answers\n❯ 2. Cancel\n❯ 1. Submit answers"),
            TABS_REVIEW.replace("Submit answers", "Send answers"),
            format!("{TABS_REVIEW}  2. Cancel\n"),
            TABS_REVIEW.replace(cancel, "❯ 1. Submit answers\n    2. Cancel\n  later row"),
        ] {
            assert!(parse(&changed, &card).is_err(), "{changed}");
        }
        // Without its legend the review's bottom is not on screen.
        let cut = TABS_REVIEW.replace("  ↑/↓ to navigate · ←/→ to switch · enter to select · esc to cancel\n", "");
        assert!(parse(&cut, &card).is_err());
        assert!(!clipped(&cut) && !complete(&cut));
        // The rule without the tab row is clipped: nothing is answered from it.
        let unruled: String = TABS_REVIEW.lines().filter(|row| !divider(row.trim())).map(|row| format!("{row}\n")).collect();
        assert!(clipped(&unruled) && parse(&unruled, &card).is_err());
        // Nothing reaches Enter from a review that shows another answer.
        let mut io = ClearingFixture::new(TABS_REVIEW.replace("Preview", "Stable"), vec![]);
        assert!(submit_review(&mut io, &card, &["Stable".into(), "Unit, UI".into(), "Привет from Zerus".into()]).is_ok());
        let mut io = ClearingFixture::new(TABS_REVIEW.replace("Preview", "Stable"), vec![]);
        assert!(submit_review(&mut io, &card, &["Preview".into(), "Unit, UI".into(), "Привет from Zerus".into()]).is_err());
        assert!(io.keys.is_empty());
        // The focus on Cancel moves up first, as on the classic review.
        let mut io = ClearingFixture::new(TABS_REVIEW.replace(cancel, "    1. Submit answers\n❯ 2. Cancel"), vec![("Up", TABS_REVIEW.to_owned())]);
        submit_review(&mut io, &card, &["Preview".into(), "Unit, UI".into(), "Привет from Zerus".into()]).unwrap();
        assert_eq!(io.keys, ["Up", "Enter"]);
    }
    #[test]
    fn a_review_is_known_by_its_controls_and_the_placeholder_by_its_style() {
        // An option spelled like the placeholder is an answer when it is not in the placeholder style.
        let mut literal = card();
        literal["questions"][0]["options"][0]["label"] = json!("Not answered");
        let shown = TABS_REVIEW.replace("  Release:  Preview", "  Release:  Not answered");
        assert_eq!(parse(&shown, &literal).unwrap(), Panel::Review { answers: vec!["Not answered".into(), "Unit, UI".into(), "Привет from Zerus".into()], focused: 0 });
        // In that style it is no answer, and the review differs from the request.
        assert_eq!(parse(&gray(&shown), &literal).unwrap(), Panel::Review { answers: vec![String::new(), "Unit, UI".into(), "Привет from Zerus".into()], focused: 0 });
        // A question page whose question begins like a review row is a question page.
        let mut asks = card();
        asks["questions"][0]["question"] = json!("Release: which one should we prepare?");
        assert!(matches!(parse(&TABS_SINGLE.replace("Which release should we prepare?", "Release: which one should we prepare?"), &asks).unwrap(), Panel::Question { index: 0, .. }));
        // An empty header is `Q<n>`.
        let mut unnamed = card();
        unnamed["questions"][0]["header"] = json!("");
        let renamed = TABS_REVIEW.replace("Release:", "Q1:");
        assert!(matches!(parse(&renamed, &unnamed).unwrap(), Panel::Review { answers, .. } if answers[0] == "Preview"));
        assert!(parse(&renamed, &card).is_err());
    }
```

- [x] **Step 3: Run them to see them fail**

Run: `cargo +1.100.1 test --locked --bin hgs state::claude_question`
Expected: `recognizes_2_1_341_reviews` fails on `parse(TABS_REVIEW, &card).unwrap()`; `refuses_…` fails on `submit_review(..).is_ok()` (the page is not read yet); `a_review_is_known_…` fails on its first `unwrap()`; the older tests pass.

- [x] **Step 4: Read the review of 2.1.341**

- In `parse`, the page is a review of the 2.1.341 frame when there is more than one question, the first text row starts with `<tab_name of the first question>:`, and `review_controls` holds for the rows before the legend. Any other page is read as a question page.
- `tabs_review`: for each question in order, a row `<tab_name>:` and then the answer; the rows up to the next question's `<tab_name>:` or to the controls belong to a wrapped answer and are kept as the classic review keeps them. `Not answered` whose letters are `hint_styled` is no answer (`""`), as an unanswered question of the classic review has no answer row. The controls and their focus come from `review_controls` on the rows before the legend; a row between the last answer and the controls is an error (`Unrecognized Claude review controls`).
- `tab_name`: the question's header, or `Q<n>` for the nth question when it has none. `single_header` is `tab_name(&items[0], 0)`.

- [x] **Step 5: Run them to see them pass, with the module's other tests**

Run: `cargo +1.100.1 test --locked --bin hgs state::claude_question`
Expected: all tests pass.

- [x] **Step 6: Commit** (made on 2026-12-12 as one commit per delivery; see As executed)

```bash
git add src/state/claude_question.rs tests/fixtures/claude-question-tabs-review-unanswered-2.1.341.txt tests/fixtures/claude-question-tabs-review-long-2.1.341.txt
git commit -m "Read the review step of Claude Code 2.1.341's question panel"
```

---

### Task 4: One multi-select question, and the focus under Other

**Files:**
- Create: `tests/fixtures/claude-question-tabs-one-multi-2.1.341.txt`
- Modify: `src/state/claude_question.rs` (`drive`, `goto`, `available`; new `page_shows_answer`, `submit_single_multi`)
- Test: `src/state/claude_question.rs` (tests module)

**Interfaces:**
- Consumes: `focused == options.len() + 1` (Task 2), `Panel::Review` (Task 3).
- Produces: `fn page_shows_answer(panel: &Panel, card: &Value, index: usize, selected: &BTreeSet<usize>, text: &str) -> bool`; `fn submit_single_multi<T: Transport>(io: &mut T, card: &Value, index: usize, selected: &BTreeSet<usize>, text: &str, wanted: &str) -> Result<()>`.

`tabs-one-multi`: one multi-select question, keys `Space`, `Tab`: `❯ 1. [✔] Stable` and `❯    Submit`.

- [x] **Step 1: Write the fixture** with the rule of Global Constraints.

- [x] **Step 2: Write the failing tests**

```rust
    const TABS_ONE_MULTI: &str = include_str!("../../tests/fixtures/claude-question-tabs-one-multi-2.1.341.txt");
    // The captured page with other checks and the focus on the first option
    // (0), the second (1), Other (2), Submit (3) or nowhere.
    fn one_multi_page(checks: [&str; 2], focus: Option<usize>) -> String {
        let page = TABS_ONE_MULTI.replace("❯ 1. [✔] Stable", &format!("  1. {} Stable", checks[0]))
            .replace("  2. [ ] Preview", &format!("  2. {} Preview", checks[1]))
            .replace("❯    Submit", "       Submit");
        match focus {
            Some(0) => page.replace("  1. ", "❯ 1. "),
            Some(1) => page.replace("  2. ", "❯ 2. "),
            Some(2) => page.replace("  3. [ ] ", "❯ 3. [ ] "),
            Some(_) => page.replace("       Submit", "  ❯    Submit"),
            None => page,
        }
    }
    const GRAY_HINT: &str = "\x1b[38;5;246mType something else\x1b[39m";
    #[test]
    fn one_multi_select_question_is_answered_from_its_page_on_2_1_341() {
        let card = one(true);
        let page = |checks: [&str; 2], focus: Option<usize>| one_multi_page(checks, focus).replace("Type something else", GRAY_HINT);
        let answers = json!([{"question_id":"q_0","selected_option_ids":["opt_0_0","opt_0_1"],"text":""}]);
        // Down to Other proves its editor empty; Up leaves it before the digits; Tab focuses Submit.
        let mut io = ClearingFixture::new(page(["[ ]", "[ ]"], Some(0)), vec![
            ("Down", page(["[ ]", "[ ]"], Some(1))), ("Down", page(["[ ]", "[ ]"], Some(2))), ("Up", page(["[ ]", "[ ]"], Some(1))),
            ("1", page(["[✔]", "[ ]"], Some(1))), ("2", page(["[✔]", "[✔]"], Some(1))), ("Tab", page(["[✔]", "[✔]"], Some(3)))]);
        drive(&mut io, &card, &answers).unwrap();
        assert_eq!(io.keys, ["Down", "Down", "Up", "1", "2", "Tab", "Enter"]);
        assert!(io.pastes.is_empty());
        // Checked already: the two passes switch them off and on again before Tab and Enter.
        let mut io = ClearingFixture::new(page(["[✔]", "[✔]"], Some(0)), vec![
            ("Down", page(["[✔]", "[✔]"], Some(1))), ("Down", page(["[✔]", "[✔]"], Some(2))), ("Up", page(["[✔]", "[✔]"], Some(1))),
            ("1", page(["[ ]", "[✔]"], Some(1))), ("2", page(["[ ]", "[ ]"], Some(1))),
            ("1", page(["[✔]", "[ ]"], Some(1))), ("2", page(["[✔]", "[✔]"], Some(1))), ("Tab", page(["[✔]", "[✔]"], Some(3)))]);
        drive(&mut io, &card, &answers).unwrap();
        assert_eq!(io.keys, ["Down", "Down", "Up", "1", "2", "1", "2", "Tab", "Enter"]);
    }
    #[test]
    fn enter_is_sent_only_from_a_page_that_shows_the_answer() {
        let card = one(true);
        let selected = BTreeSet::from([0]);
        let page = |checks: [&str; 2], focus: Option<usize>| one_multi_page(checks, focus).replace("Type something else", GRAY_HINT);
        let editor = |shown: &str, text: &str| shown.replace(&format!("  3. [ ] {GRAY_HINT}"), &format!("  3. [ ] {text}"));
        let checked_other = |shown: &str| shown.replace("  3. [ ] ", "  3. [✔] ");
        for (shown, text, ready) in [
            (page(["[✔]", "[ ]"], Some(3)), "", true),
            (page(["[✔]", "[ ]"], Some(3)).replace(GRAY_HINT, "\x1b[38;5;246m\x1b[39m"), "", true),
            (page(["[ ]", "[ ]"], Some(3)), "", false),
            (page(["[✔]", "[✔]"], Some(3)), "", false),
            (page(["[✔]", "[ ]"], Some(0)), "", false),
            (editor(&page(["[✔]", "[ ]"], Some(3)), "Type something else"), "", false),
            (editor(&page(["[✔]", "[ ]"], Some(3)), "hello"), "", false),
            (checked_other(&editor(&page(["[✔]", "[ ]"], Some(3)), "hello")), "hello", true),
            (editor(&page(["[✔]", "[ ]"], Some(3)), "hello"), "hello", false),
            (checked_other(&editor(&page(["[ ]", "[ ]"], Some(3)), "hello")), "hello", false),
            (checked_other(&editor(&page(["[✔]", "[ ]"], Some(3)), "hellx")), "hello", false),
        ] {
            assert_eq!(page_shows_answer(&parse(&shown, &card).unwrap(), &card, 0, &selected, text), ready, "{shown:?} {text:?}");
        }
        // From a page that never shows the answer nothing is sent.
        let mut io = ClearingFixture::new(page(["[ ]", "[ ]"], Some(3)), vec![]);
        assert!(submit_single_multi(&mut io, &card, 0, &selected, "", "Stable").is_err());
        assert!(io.keys.is_empty());
    }
    #[test]
    fn one_multi_select_question_keeps_its_review_on_the_older_frame() {
        let card = windows_review_card();
        let screen = include_str!("../../tests/fixtures/claude-question-review-windows-2.1.332.txt");
        let selected = BTreeSet::from([0, 2]);
        let mut io = ClearingFixture::new(screen.into(), vec![]);
        submit_single_multi(&mut io, &card, 0, &selected, "", "API-ключи, Свои адреса").unwrap();
        assert_eq!(io.keys, ["Enter"]);
        let mut io = ClearingFixture::new(screen.replace("API-ключи, Свои адреса", "Вход через браузер"), vec![]);
        assert!(submit_single_multi(&mut io, &card, 0, &selected, "", "API-ключи, Свои адресы").is_err());
        assert!(io.keys.is_empty());
        assert!(!page_shows_answer(&parse(screen, &card).unwrap(), &card, 0, &BTreeSet::from([0]), ""));
    }
    #[test]
    fn the_focus_under_other_sends_no_key() {
        let card = card();
        for screen in [TABS_NEXT, TABS_ONE_MULTI] {
            let mut io = ClearingFixture::new(screen.to_owned(), vec![]);
            assert_eq!(goto(&mut io, &card, 0).unwrap_err(), "Select an answer option in Terminal first");
            assert!(io.keys.is_empty());
        }
    }
```

The second `after_keys` list follows the keys in order: Down, Down, Up, then `1`, `2` (the first pass, off), `1`, `2` (the second pass, on), Tab.

- [x] **Step 3: Run them to see them fail**

Run: `cargo +1.100.1 test --locked --bin hgs state::claude_question`
Expected: does not compile (`page_shows_answer`, `submit_single_multi`). Add stubs (`false`; `Err("stub".into())`) and run again.
Expected: `one_multi_select_question_is_answered_from_its_page_on_2_1_341` fails in `drive` with `Claude did not confirm question navigation` (after `Tab` the engine waits for a review that 2.1.341 does not show); `enter_is_sent_only_…` fails on its first assertion; `…keeps_its_review_on_the_older_frame` fails on `unwrap()`; `the_focus_under_other_sends_no_key` passes already if Task 2 made `parse` refuse that focus with the same text — then it pins that refusal and the ledger says so.

- [x] **Step 4: Send one multi-select question from either frame**

- `page_shows_answer(panel, card, index, selected, text)`: `Panel::Review`, or a question page of `index` whose focus is under Other (`focused == options.len() + 1`), whose checked options are `selected` plus Other when `text` is not empty, and whose editor shows `text` (`pasted_projection`) or, without text, the empty hint.
- `submit_single_multi`: wait for a page `page_shows_answer` accepts, read the frame once more, and only then send Enter; a review takes `submit_review(io, card, &[wanted])`. Any other frame is `Claude's final review is missing`.
- `drive`: after the Tab of a multi-select question that is the only question, call `submit_single_multi` instead of waiting for the next page. Both places that send that Tab (without and with Other text) do so; the one with text passes its `desired` set.
- `goto` and `available`: a page whose focus is under Other is refused with `Select an answer option in Terminal first`, before any key.

- [x] **Step 5: Run them to see them pass, with the module's other tests**

Run: `cargo +1.100.1 test --locked --bin hgs state::claude_question`
Expected: all tests pass.

- [x] **Step 6: Commit** (made on 2026-12-12 as one commit per delivery; see As executed)

```bash
git add src/state/claude_question.rs tests/fixtures/claude-question-tabs-one-multi-2.1.341.txt
git commit -m "Answer one multi-select question on Claude Code 2.1.341"
```

---

### Task 5: The native fixture and the official agent

**Files:**
- Modify: `tests/test_claude_questions_native.py` (`ready`, three review waits and one absence check, three panel comparisons, `enable_gutter_capture`, `draft_rows`, `TALL_ITEMS`)

**Interfaces:**
- Produces: `NativeClaudeQuestions.review_shown(screen = None)` and `NativeClaudeQuestions.panel_region(screen = None)`.

- [x] **Step 1: Run the native suite on 2.1.341 and read every failure**

Run (from `tests/`, after `cargo +1.100.1 build --locked`): `env -u HGS_SESSION -u HGS_RUN_ID HGS_TEST_BIN=<worktree>/target/debug/hgs HGS_CLAUDE_TEST_BIN=/opt/claude-code/bin/claude python3 -m unittest test_claude_questions_native > <workspace>/native-341-first.log 2>&1`
Expected: failures in `setUp` (`Native fixture timed out`) for the tall tests, and failures that name `☐`, `←`, `Review your answers` or `Submit` on a focused row. List them in the ledger before Step 2; one that names the parser is a finding for Tasks 1 to 4 (its unit test first).

- [x] **Step 2: Make the fixture frame-independent**

- `ready`: the tall fixture waits for `to cancel` in `self.screen().lower()` instead of `Enter to select` (both frames end the panel with `Esc to cancel`, and a tall panel's top is off screen).
- `review_shown`: `Submit answers` is on screen (the 2.1.341 review has no title). The three waits and the absence check in `test_missing_native_receipt_is_uncertain_and_never_retried` use it.
- `panel_region`: the rows from the panel's first row: the row with `☐`, the row starting with `←`, or the rule directly above a row that is `Ask` or starts with `Ask · ` or `Ask  `. The three comparisons that used `partition('☐')[2]` and `partition('←')[2]` use it. (The logo above the panel animates; the panel does not.)
- `enable_gutter_capture`: the panel starts at the arrow tab row or at such an `Ask` row; a wrapped tab row's later rows are no start. The review is the page with `Submit answers` under it. The 2.1.341 review shows headers, not questions: `changed-review` changes `Release:` to `Releases:` there, and no gutter is added to its rows.
- `draft_rows`: stop at a focused `Next` or `Submit` with any number of spaces.
- `TALL_ITEMS`: the third and fourth descriptions wrap to four rows at 80 columns, so the panel is taller than 24 rows on both frames (the 2.1.341 panel has no blank rows inside it and no `Chat about this` row).
- A new test next to `test_tall_question_grows_its_unviewed_80x24_pane`, because no test sends Other text for one multi-select question and on 2.1.341 that answer leaves from the `Submit` row:

```python
 def test_tall_question_with_other_text_is_sent_from_the_submit_row(self):
  card=self.wait_for(lambda:next((card for card in self.inspect()['pending_questions'] if card['can_answer']),None))
  payload=self.payload(answers=[dict(question_id='q_0',selected_option_ids=[],text='Tall   other answer | Привет')])
  receipt=self.answer(payload);self.assertEqual((receipt['status'],receipt['transport']),('answered','claude_tui'))
  self.assert_native_answer(payload);self.assert_pastes([payload['answers'][0]['text']])
```

- [x] **Step 3: Run the native suite on 2.1.341**

Run: the command of Step 1.
Expected: every test passes.

- [x] **Step 4: Run the native suite on the pinned releases**

Run: the command of Step 1 with `HGS_CLAUDE_TEST_BIN=/tmp/cc-pinned/2.1.314/claude`, then with `/tmp/cc-pinned/2.1.296/claude`.
Expected: every test passes on both.

- [x] **Step 5: Commit** (made on 2026-12-12 as one commit per delivery; see As executed)

```bash
git add tests/test_claude_questions_native.py
git commit -m "Run the Claude question fixture on both panel frames"
```

---

### Task 6: Whole-change checks and report

**Files:** none new.

- [x] **Step 1: Rust checks**

Run: `cargo +1.100.1 clippy --locked --all-targets -- -D warnings` and `cargo +1.100.1 test --locked --bin hgs -- state:: --test-threads=4`
Expected: no warning; the `state::` tests pass.

- [x] **Step 2: Native suites on three releases**

Run (from `tests/`): `env -u HGS_SESSION -u HGS_RUN_ID HGS_TEST_BIN=<worktree>/target/debug/hgs HGS_CLAUDE_TEST_BIN=<claude> python3 -m unittest test_claude_questions_native test_claude_approval_native test_claude_safety_native test_claude_permission_native`, with the official 2.1.341, the pinned 2.1.314 and the pinned 2.1.296.
Expected: all tests pass on each.

- [x] **Step 3: Report**

Report `zerus/T-604w0p`: what changed, the native results on the three releases, the rulings, and that nothing is committed.

## As executed (2026-12-11)

The ledger of the execution is `.superpowers/sdd/2026-12-11-claude-question-repair/progress.md` (not committed). The work was committed on 2026-12-12, when the owner asked for a push, a pull request and the merge: whole files in one commit, so the per-task commit steps above were not made separately. Where the steps above and the code disagree, the code and this section stand:

- Task 1: a legend without the tab row above it is a clipped panel, not "no panel"; `Ready to submit your answers?` stays the bottom of an older review. `legend` takes rows of any string type, and `panel_top` returns the frame.
- Task 2: `parse` reads a focus on the row under Other as `focused == options.len() + 1`; `goto` and `available` refuse it before any key (Task 4). A reworded legend is still a legend: the grammar of its bindings decides. On 2.1.341 a row under Other is the editor's only where it continues under the editor's text. The test code above has slips the execution corrected in the file (missing pattern fields, a stray quote, the checked checkbox row, the editor text that `parse` cannot know, the gutter page re-wrapped from its own capture).
- Task 3: a page whose first row names the first tab is a review only when its two controls stand right before the legend. A changed answer is refused by `submit_review`, never by `parse`. A numbered row is never part of a legend. `complete` needs the legend for a panel of 2.1.341. A blank line of a draft that shows only the caret stays an editor row (fixture `claude-question-tabs-draft-lines-2.1.341.txt`).
- Task 4: for a review `page_shows_answer` compares the answers with the wanted one; the Tab after Other text hands `submit_single_multi` the preset set. An editor without any letter is empty (2.1.341 shows one as its caret alone after one C-u). `goto` refuses a focus under Other at the requested question as well as on the way to it. On a multi-select tab an empty editor can show `3. [ ]` and nothing else.
- Task 5: the options of 2.1.341 end at exactly one blank row before the legend, and every blank row above it is a line of the draft (fixture `claude-question-tabs-blank-lines-2.1.341.txt`; the caret-row rule of Task 3 is replaced). A review whose controls have no blank row above them is refused instead of panicking. `draft_rows` also ends the editor at the first later row that starts left of the editor's text. The last two tall descriptions wrap to five rows. The new tall test installs the transport wrapper that records pastes.
- Native results: `tests/test_claude_questions_native.py` 38 tests OK on 2.1.341, 2.1.314 and 2.1.296; with the approval, safety and permission suites 79 tests OK on each; full `hgs` unit run 7471 passed, 0 failed.

### Rulings, review fixes and deferred minors as recorded

Every line with a decision from the execution ledger, verbatim; the ledger itself is not committed.

- Setup: Ruling: inline execution without a separate plan review — the owner asked for the repair and for a solution that survives wording changes ("чинить… максимально универсальным", "делай!"), the spec's D1b acceptance names this suite, and the first part's ledger has the same grounds — cost if wrong: one redirect from the owner.
- Setup: Ruling: no commits until the owner authorizes them — cost if wrong: a larger uncommitted working tree.
- Task 1: Ruling: the plan's test asked that a legend alone (` esc to cancel`) be neither clipped nor complete; the spec defines the legend only by its `esc` binding, so a legend without the tab row is a clipped panel (its bottom shows, its top does not), the same as the older frame's closing sentence — `clipped` feeds only the bounded growth of an unviewed pane for a pending question — cost if wrong: a pending question card that outlives its panel grows an unviewed pane once for another panel that ends in an `esc` hint.
- Task 1: Ruling: the plan's test asked that `Ready to submit your answers?` make no panel bottom; it is the older review's closing prompt and stays one, so the case asserts only that it is no legend — cost if wrong: none beyond the plan's wording.
- Task 2: Ruling: the plan's test asked `parse` to refuse a focus on the row under Other with `Select an answer option in Terminal first`, while its Interfaces and Task 4 need that page read with `focused == options.len() + 1` — `parse` reads it and the refusal before any key belongs to `goto` and `available` (Task 4) — cost if wrong: none lasting; Task 4's own test is red until it adds that refusal.
- Task 2: Ruling: the plan's test asked that a reworded legend (`esc to leave`) be refused; the spec reads the legend by the grammar of its bindings, so every binding of `esc` ends the page — the refusing case now removes the binding and a positive case pins the reworded legend — cost if wrong: none; this is the owner's requirement that wording changes not break recognition.
- Task 2: Ruling: a row under Other must continue under the editor's text on the 2.1.341 frame; the older frame keeps reading any row there as editor text, because its wrapped drafts on Windows are not verified here — cost if wrong: a foreign row under Other on the older frame still reads as draft text, as on main.
- Task 2: Ruling: on 2.1.341 the options end in front of the blank row above the legend rather than at the first empty row, so blank rows inside a draft stay editor rows as on the older frame — cost if wrong: a blank last line of a draft on the last tab is not told from the separator and is dropped.
- Task 2: Ruling: the empty editor needs at least one styled letter — an editor of spaces only is a draft — cost if wrong: a draft of spaces is cleared first instead of pasted over.
- Task 3: Ruling: a page whose first row names the first tab is a review only when its two controls stand right before the legend (the plan listed the controls as a review condition; without that check a question beginning `Release:` was refused as a broken review) — cost if wrong: none.
- Task 3: Ruling: the plan's test listed a changed answer (`Preview` → `Stable`) among the pages `parse` refuses; the review's answers are free text, compared with the wanted answers by `submit_review` only, as on the older frame — that case is the plan's own later `submit_review` pair — cost if wrong: none.
- Task 3: Ruling: a numbered row is never part of a legend, so a control glued under the legend leaves no legend and the page is refused — cost if wrong: a future legend that prints a numbered key is not read.
- Task 3: Ruling: `complete` needs the legend for a panel whose tab row is of 2.1.341; the older frame keeps its sentence, its review prompt or its controls as bottoms — cost if wrong: none for `fit`, which stops on `complete` and only runs for a pending question.
- Task 4: Ruling: for a review `page_shows_answer` compares the answers with the wanted one, built from the selected options and the text; the plan's Interfaces let any review qualify while its own test asserts that a review showing another answer does not — cost if wrong: none; `submit_review` makes the same comparison before Enter.
- Task 4: Ruling: the Tab after Other text hands `submit_single_multi` the preset set, not the plan's set that already holds Other; `page_shows_answer` adds Other itself when the text is not empty — the same result — cost if wrong: none.
- Task 4: Ruling (reverses Task 2's letter rule): an editor with no letter at all is empty, as the plan's blank-hint case asks; the spec's rule is vacuous there — cost if wrong: a draft made of spaces only is pasted over instead of cleared, and the answer keeps those spaces.
- Task 4: Ruling: `goto` refuses a focus under Other at the requested question as well as on the way to it — no key is sent from that page — cost if wrong: a page whose focus the person moved to `Next` is answered in Terminal only, as the message says.
- Task 5: Ruling: `draft_rows` also ends the editor at the first later row that starts left of the editor's text, which is the legend of 2.1.341, and drops the one blank row in front of that legend; the plan named only a focused `Next`/`Submit` with any number of spaces — without this end the legend's rows joined every draft and no draft could be proven — cost if wrong: a draft whose last line is blank loses that line when the legend has no blank row in front (no fixture draft has one).
- Task 5: Ruling: the last two descriptions of `TALL_ITEMS` wrap to five rows at 80 columns, not the plan's four — four make the 2.1.341 panel 26 rows, only two more than the pane — cost if wrong: none; the hook channel answers the tall question without reading the pane.
- Task 5: Ruling (replaces the caret-row rule of Task 3): on 2.1.341 exactly one blank row parts the options from the legend and every blank row above it is a line of the draft, caret or not — `every_blank_line_of_a_draft_is_read_before_the_legend` RED on the lost third line, then green, with the engine crossing the remaining newline (`C-u`, `Right`, `C-u`) — cost if wrong: a frame that prints two blank rows before its legend makes a text draft read with one empty line more, and clearing it then fails closed with `inspect Terminal`.
- Final review: result Critical 0 / Important 0 / Minor 6, 6 "Declined to judge" lines; ready to merge. Re-graded by effect: every Minor ends in a refusal or in a whitespace difference under an unobserved or pre-existing condition; none enters a fix pass.
- Final: minor (deferred): `legend`'s fallback takes the shortest valid tail, so a legend glued to the options without a blank row (seen only in the joined `-J` form, never in a production capture) that also wraps can be cut too late and the page refused; the reviewer's fix (the longest tail) would take a folded panel's count row into the legend, which the Task 1 test refuses, so it needs its own design with a real capture.
- Final: minor (deferred): a status row under the legend across a blank row leaves no legend and no bottom on the 2.1.341 frame, so the card cannot be answered and an unviewed pane does not grow while that row shows; the older frame has the same limit (its three tokens must be in the last block); no capture of 2026-12-11 shows such a row under a pending question. The frame model of D2 owns a rule for it.
- Final: minor (deferred): `focus_other` returns without keys when the focus sits under Other; its callers still refuse two lines later with a less accurate message (`Claude left the Other editor`).
- Final: minor (deferred): the empty editor is known by style alone, so a draft made only of spaces reads as empty and is pasted over; the answer then carries those spaces and the acknowledgement differs. A letterless row must stay empty because 2.1.341 shows an empty editor as its caret alone after one C-u; telling a spaces-only draft from that would ask for at least one plain cell in front of the caret, which no capture of the multi-select tab proves.
- Final: minor (deferred): a draft line that is exactly `Next` or `Submit` ends the editor early and the page is refused; pre-existing on the older frame.
- Final: minor (deferred): a review answer wrapped onto a row that begins with the next tab's name is cut there and the review is refused as different; no capture shows it.
- Final: Ruling: `src/state/key_hint.rs` and its tests are not judged here — part 1 of D1b reviewed them with its own package — cost if wrong: a grammar defect shows in this part as a missed or false legend.
- Final: Ruling: the other modified tracked files (approval, permission, trust, resume, usage limit, `mod.rs`, `docs/reference.md`) and their tests and fixtures belong to D1 and to part 1 and are not judged again — cost if wrong: none for this package.
- Final: Ruling: the test counts and the 142-capture offline run are the executor's evidence, not re-run by the reviewer; the whole checks of Task 6 run on the final tree — cost if wrong: a count that was taken before the last edit; Task 6 repeats them.
- Final: Ruling: the scratch captures under `/tmp/cc-midsession/` are evidence only and stay out of the repository (private suite directories, runtime data) — cost if wrong: none; the 19 committed fixtures keep the frames.
- Final: Ruling: the added scans are linear in the rows of one pane and keep no state; no performance work — cost if wrong: none at 45 to 192 rows.
- Final: Ruling: the prose of the plan and the spec is not reviewed; section 7b matches the implementation and the plan gets an as-executed note — cost if wrong: a reader meets a plan step the execution ruled differently, with the ledger line in the plan.
