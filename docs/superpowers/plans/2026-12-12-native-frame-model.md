# Native frame model (D2, part 1) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** One pure layout parser reads a Claude screen into the frame the agent shows — a notice or a choice with its title, body, options, key bindings, flags and fingerprint — or no frame, proved against every committed Claude screen and the mutation list of the design.

**Architecture:** `src/state/native_frame/` is a new leaf module. `claude.rs` holds Claude's layout, `mod.rs` the shared model (`Frame`, `Kind`, `FrameOption`, the fingerprint) and `parse(agent, screen)`. It reads pane text only, is called by nothing yet, and shares the key-hint grammar with the reviewed parsers through three additions in `src/state/key_hint.rs`. The universal card that consumes it is the second plan, `docs/superpowers/plans/2026-12-12-universal-native-card.md`.

**Tech Stack:** Rust (`hgs` bin crate), hand-written row parsing, `sha2` and `serde_json` for the fingerprint.

**Spec:** `docs/superpowers/specs/2026-12-11-universal-native-prompts-design.md`, sections 8 (the frame model), 14 (fixtures and mutations) and 18 (left to the builder).

## Global Constraints

- `parse` is pure: it reads the pane text only, never the session record. No string in the module is compared with a title, a label or an explanation (spec 8). Two rows are read by their fixed shape, not their meaning: the welcome header `Welcome to Claude Code <version>` and the tab row of the question panel that begins with the word `Ask` (spec 8.3 and 8.6).
- Captures are bounded as today (512 KiB, `kimi_tui_choice::PLAIN_SCREEN_LIMIT`) and refuse control characters other than tab and the line feed (spec 8.1).
- Rows are the pane's plain lines with trailing spaces removed and leading indentation kept. Columns count characters. A marker followed by a plain space (U+0020) occupies two columns. Claude's composer follows the same marker with U+00A0; that row is not a marker row (spec 8.1).
- Key tokens are compared ignoring letter case, through the existing grammar in `src/state/key_hint.rs` (spec 8.2).
- No code outside `src/state/key_hint.rs`, `src/state/mod.rs` and the new module changes. The reviewed parsers keep their code and their behaviour. No native suite is needed: nothing reads a terminal differently after this plan.
- The expected frame of every committed Claude screen is the list in Task 7. It is binding: a list entry changes only with a ledgered ruling.
- Fixture text is synthetic: `/work/example`, reserved example domains, no key material.
- Test command: `cargo +1.100.1 test --locked --bin hgs <filter> -- --test-threads=4`. The machine is shared: run one cargo command at a time.
- Edit with exact-string replacements that assert one match; never a scripted line range.

## Decisions this plan makes

Each is the author's call under spec section 18. The owner can change it at review.

1. **The title is the question.** The row directly above the options stays in the body. It does not read better for every fixture: the folder-trust panel ends its body with the link label `Security guide`, which would become the question.
2. **A Claude frame that lost its rule or header to clipping is no frame.** `parse` returns `None`; every frame it returns is `complete`. The field stays in the model because the Codex and Kimi layouts of D4 show incomplete panels read-only (spec 8.7 and 8.8).
3. **Shown rows are trimmed** (leading and trailing whitespace removed); the body keeps its inner blank rows, so paragraphs survive on the card.
4. **Any modifier combination is the key of an edit binding** (`ctrl+`, `shift+`, `alt+`, `cmd+`, … and `^x`, which the grammar already writes `ctrl+x`). The spec's "control combination" names that whole group in one breath (section 8.2).
5. **A count row inside the options** (`↓ 3 more`, `↑ 2 more`, `▸ 2 more`) is a row of the option above it, never a key hint, although `↓ 3 more` parses as one.
6. **The question panel is read-only by its tab row**: a frame whose first non-blank row under its rule begins with `Ask` followed by two or more spaces, or by ` · ` (the forms `Ask  Release   Checks`, `Ask · Провайдер`), sets `sectioned` (spec 8.6). One space and a word is an ordinary title (`Ask your admin first, then:`), which stays answerable.
7. **A title that wraps differently changes the fingerprint** when a word moves between the title and the body. A resize then redraws the card under a new id, which is harmless; keeping the title apart keeps the question's words significant on their own.
8. **The fingerprint joins the words of the body, and of each option's description, with single spaces.** Blank rows and wrapping are not part of it (spec 8.9).

## Review Focus

Five inputs the tasks below do not exercise directly. Each has its test in the task that owns the code.

1. A key hint wrapped inside a binding onto three rows, and a legend printed directly under the last option with no blank row between them (Task 3 `a_hint_wrapped_onto_three_rows_is_one_hint`, Task 4 `a_hint_directly_under_the_last_option_is_the_hint`).
2. A copy of a prompt in the transcript: above the composer, or in a scrolled view above a fold indicator (Task 7 `a_prompt_echo_above_the_composer_or_a_fold_indicator_is_no_frame`).
3. A pane so narrow that an option label wraps under its own row, and a description row that itself looks like a key hint or a count row (Task 4 `a_wrapped_label_stays_with_its_option`, Task 6 `a_count_row_under_an_option_stays_with_it`).
4. A screen with an escape sequence left in it, a tab inside a row, or a capture over the bound (Task 2 `a_screen_with_a_control_character_or_over_the_bound_is_no_frame`, Task 7 `a_tab_and_a_space_are_one_whitespace_run`).
5. A list of exactly 30 options and one of 31 (Task 4 `a_frame_has_between_two_and_thirty_options`).

---

### Task 1: Three facts from a key hint

**Files:**
- Modify: `src/state/key_hint.rs` (after `impl Hint`, before `fn named`)
- Test: `src/state/key_hint.rs` (its `tests` module)

**Interfaces:**
- Consumes: `key_hint::parse`, `key_hint::Hint`, `key_hint::Binding`.
- Produces: `pub(super) fn cut(row: &str) -> bool`; `Hint::edits(&self) -> bool`; `Hint::canonical(&self) -> String`.

- [x] **Step 1: Write the failing tests**

```rust
#[test]
fn a_row_that_ends_inside_a_binding_is_cut() {
    // Ink wraps a hint after the separator, after a key, or after "to" or "for".
    for row in ["enter to", "esc", "tab to amend ·", "tab to amend · esc to", "tab to amend · esc",
        "tab to amend · for", "·", "enter to confirm · ↑/↓", "to", "for", "esc to", "↑/↓ for"] {
        assert!(cut(row), "{row}");
    }
    for row in ["", "   ", "enter to confirm", "tab to amend · esc to cancel", "❯ 1. Yes",
        "Do you want to proceed?", "to cancel", "ctrl+ to cancel", "Notes to", "first for"] {
        assert!(!cut(row), "{row}");
    }
}
#[test]
fn an_edit_binding_names_a_modified_key_and_an_edit_action() {
    let legend = parse("↑/↓ to navigate · enter to select · ctrl+g to edit in VS Code · esc to cancel").unwrap();
    assert!(legend.edits());
    assert!(parse("^g to edit · Return to save").unwrap().edits());
    assert!(parse("shift+tab to edit the answer · esc to cancel").unwrap().edits());
    assert!(!parse("enter to edit the command · esc to cancel").unwrap().edits());
    assert!(!parse("ctrl+g to open settings · esc to cancel").unwrap().edits());
}
#[test]
fn the_canonical_form_joins_the_keys_and_the_action_of_each_binding() {
    let hint = parse("Enter to Confirm · ESC to cancel").unwrap();
    assert_eq!(hint.canonical(), "enter:confirm · esc:cancel");
    assert_eq!(parse("↑/↓ to navigate").unwrap().canonical(), "up/down:navigate");
    assert_eq!(parse("Press Enter to continue").unwrap().canonical(), "enter:continue");
    assert_eq!(parse("Tab/Arrow keys to navigate").unwrap().canonical(), "tab/arrow:keys to navigate");
}
```

- [x] **Step 2: Run them to verify they fail**

Run: `cargo +1.100.1 test --locked --bin hgs state::key_hint -- --test-threads=4`
Expected: 3 failures (`cannot find function cut`, no method `edits`, no method `canonical`); the 8 existing tests pass.

- [x] **Step 3: Implement**

`cut(row)` says whether the row ends inside a binding, so the row under it continues the hint (spec 8.2: after `·`, after a key token, or after `to` or `for`). The trimmed row ends with `·`; or its last `·`-separated segment is empty, is key tokens only, or ends with `to` or `for` (case-insensitive) behind zero or more key tokens. It uses the private `key`.

`edits()` is true when a binding has a key containing `+` and an action that starts with `edit`.

`canonical()` is each binding's keys joined by `/`, a colon, its action, joined by ` · `.

- [x] **Step 4: Run them to verify they pass**

Run: `cargo +1.100.1 test --locked --bin hgs state::key_hint -- --test-threads=4`
Expected: `test result: ok. 11 passed; 0 failed`.

- [x] **Step 5: Commit**

```bash
git add src/state/key_hint.rs
git commit -m "Read three more facts from a key hint"
```

---

### Task 2: The model and a choice under its rule

**Files:**
- Modify: `src/state/mod.rs` (add `mod native_frame;` next to `mod key_hint;`)
- Create: `src/state/native_frame/mod.rs`
- Create: `src/state/native_frame/claude.rs`
- Create: `src/state/native_frame/tests.rs`

**Interfaces:**
- Consumes: Task 1 (`key_hint::cut`, `Hint::canonical`), `key_hint::parse`, `kimi_tui_choice::PLAIN_SCREEN_LIMIT`.
- Produces (`pub(super)` unless noted):
  - `enum Kind { Notice, Choice }` (`Debug, Clone, Copy, PartialEq, Eq`)
  - `struct FrameOption { label: String, description: Vec<String> }`
  - `struct Frame { kind: Kind, title: String, body: Vec<String>, options: Vec<FrameOption>, selected: Option<usize>, hint: Option<key_hint::Hint>, complete: bool, multi: bool, editor: bool, sectioned: bool, fingerprint: String }` (`Debug, Clone, PartialEq, Eq`)
  - `fn parse(agent: &str, screen: &str) -> Option<Frame>` — `claude::parse` for `claude`, `None` for every other agent
  - `fn fingerprint(agent: &str, frame: &Frame) -> String` (private to `mod.rs`; Task 7 fills it)
  - in `claude.rs`: `fn parse(screen: &str) -> Option<Frame>`; helpers `rows`, `rule`, `dashed`, `header`, `decoration`, `marker`, `numbered`, `count`, `column`, `state`, `hint`, `hint_suffix`, `top`, `list` (`struct List { first: usize, options: Vec<FrameOption>, selected: Option<usize>, sectioned: bool, footer: Vec<String> }`), all `pub(super)` so `tests.rs` can use them.

- [x] **Step 1: Create the module and the test helpers**

`mod.rs`: the module doc (`//! One layout parser per agent reads a pane's text into the frame the agent shows. It reads layout only: no title, label or explanation is compared here.`), `mod claude;`, `#[cfg(test)] mod tests;`, the three types, `parse` and `fingerprint` returning an empty string for now. `claude.rs`: `pub(super) fn parse(_: &str) -> Option<Frame> { None }`.

`tests.rs` starts with:

```rust
use super::*;
const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");
const RULE: &str = "────────────────────────────────────────────────────";
fn fixture(name: &str) -> String { std::fs::read_to_string(format!("{FIXTURES}/{name}")).unwrap() }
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
```

- [x] **Step 2: Write the failing tests**

```rust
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
    let labelled = fixture(LIMITS).replacen(&"─".repeat(40), &format!("{}  retrying ─{}", "─".repeat(20), "─".repeat(20)), 1);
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
fn only_claude_has_a_layout() {
    for agent in ["codex", "kimi", ""] {
        assert!(parse(agent, &fixture(LIMITS)).is_none());
    }
}
```

- [x] **Step 3: Run them to verify they fail**

Run: `cargo +1.100.1 test --locked --bin hgs native_frame -- --test-threads=4`
Expected: `a_numbered_choice…` and `the_frame_starts…` fail on `unwrap()` of `None`; the other two pass (a parser that returns `None` refuses everything).

- [x] **Step 4: Implement rows, the top boundary, the hint suffix and a numbered list**

`rows(screen)` returns `None` for a screen over `PLAIN_SCREEN_LIMIT` bytes or with a control character other than `\n` and `\t`; otherwise its lines with trailing whitespace removed and the trailing blank lines dropped.

- `rule(row)`: the trimmed row has at least 20 characters, all of its leading run is one character of `─ ▔ ═ ━`, that run is at least 20 long, and the row ends with the same character. `dashed(row)`: the same for `╌ ╍ ┄`.
- `header(row)`: the trimmed row is `Welcome to Claude Code v`, three digit groups parted by dots, then nothing or a non-digit suffix.
- `decoration(row)`: non-blank and only ` .*█▓▒░▄▖▗`.
- `marker(row)`: the row starts with `❯` and a plain space, and the rest is not blank.
- `numbered(row)`: on the trimmed row, an optional `❯ `, one or two digits, `.` or `)`, whitespace, and a label → `(number, label)`.
- `column(row)`: the number of leading spaces.
- `hint(row)`: `key_hint::parse(row).is_some()`.
- `hint_suffix(rows, first, last)`: the hint that ends the row block `first..=last`. In this task it reads the last row alone: the block holds no hint when any of its rows is a rule, a marker row or a numbered row, or when `key_hint::parse` of the last row is `None`. Returns the hint's first row (the last row for now) and its bindings. Task 3 adds the rows that continue a wrapped hint.
- `top(rows, first_option)`: the nearest rule above the first option → `(rule + 1, false)`; else `None`. Task 4 adds the welcome header as a top.
- `list(rows, marked, limit)`, the numbered form: walk up from the marked row to the row numbered 1 over numbered rows that each carry the next lower number (a second marker, a hint row or any other row between them is no list). Then walk from the row numbered 1 to `limit`: each numbered row must carry the next number, and the walk must reach `limit`; anything else between the options is no list in this task. Task 4 adds description rows, crossing and footer rows. The marked row gives `selected`.
- `parse`: (1) `rows`. (2) The last non-blank row block; `hint_suffix` of it anchors a hinted frame (`hint_top`, `end`). A frame that prints no hint is no frame in this task; Task 3 adds it. (3) Marker rows at or above `end`: none → no frame in this task (Task 5 adds the notice). Take the bottom-most one. (4) `list(rows, marked, limit)` with `limit` the last non-blank row above the hint: the list must reach the bottom of the frame. (5) `selected` is set and there are 2 to 30 options. (6) `top(rows, list.first)`. (7) Exactly one marker row between the top and `end`. (8) The rows between the top and the first option, without their leading blank, header and decoration rows and their trailing blank rows: the first is the title, the rest the body, then the footer rows. Shown rows are trimmed. (9) `multi`, `editor` and `sectioned` stay `false` until Task 4 and Task 6. `complete` is `true`.

- [x] **Step 5: Run them to verify they pass**

Run: `cargo +1.100.1 test --locked --bin hgs native_frame -- --test-threads=4`
Expected: `test result: ok. 4 passed; 0 failed`.

- [x] **Step 6: Commit**

```bash
git add src/state/mod.rs src/state/native_frame
git commit -m "Read a choice under its rule as a native frame"
```

---

### Task 3: The bottom of the frame

**Files:**
- Modify: `src/state/native_frame/claude.rs` (`parse`: the status row, the no-hint frame, the title rule)
- Test: `src/state/native_frame/tests.rs`

**Interfaces:**
- Consumes: Task 2.
- Produces: the bottom rules of spec 8.3 and the title rule of spec 8.4, inside `claude::parse`. No signature changes.

- [x] **Step 1: Write the failing tests**

```rust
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
        assert!(parse("claude", &format!("{screen}{tail}")).is_none(), {tail});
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
    assert_eq!((bare.title.as_str(), bare.body.len(), bare.labels()), ("", 0, vec!["Yes".to_owned(), "No".to_owned()]));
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
```

- [x] **Step 2: Run them to verify they fail**

Run: `cargo +1.100.1 test --locked --bin hgs native_frame -- --test-threads=4`
Expected: `a_hint_wrapped…`, `one_status_row…` and `a_frame_that_prints_no_hint…` fail (a wrapped hint, a status row and a frame without a hint are refused today); the two refusal tests pass already: they are guards.

- [x] **Step 3: Implement**

In `parse`:

- **Wrapped hints.** In `hint_suffix`, start at `last` and move up while the row above is cut (`key_hint::cut`) and is not a rule, a marker row or a numbered row; join these rows with one space and parse them as one line. A hint never contains a rule, a marker row or a numbered row.
- **Status row.** When the last non-blank block of the screen is one plain row — not a rule, a marker row, a numbered row or a hint row — and a blank row parts it from the block above, that row may be a status row: the frame then ends at the block above, and the hint suffix and the list are read against that end. It is one only when a frame results, because a hint ends the block above or the list reaches it. The rule does not ask how the block above ends: an unnumbered list ends with an unmarked option row.
- **No hint.** When the screen's last block is a hint, or a status row stands over a hint, the frame is hinted. Otherwise it is not: the list must reach `end`, the last row of the screen, and the frame needs at least one non-blank row between its top and its first option.

- [x] **Step 4: Run them to verify they pass**

Run: `cargo +1.100.1 test --locked --bin hgs native_frame -- --test-threads=4`
Expected: `test result: ok. 9 passed; 0 failed`.

- [x] **Step 5: Commit**

```bash
git add src/state/native_frame
git commit -m "Read the bottom of a native frame: wrapped hints, status rows and frames without a hint"
```

---

### Task 4: Option lists

**Files:**
- Modify: `src/state/native_frame/claude.rs` (`list`: the unnumbered form, descriptions, crossing, footer)
- Test: `src/state/native_frame/tests.rs`

**Interfaces:**
- Consumes: Task 2 and Task 3.
- Produces: the option rules of spec 8.4. `List` gains nothing; `first` is the first option row.

- [x] **Step 1: Write the failing tests**

```rust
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
    let wrapped = CUSTOM_KEY.replace("  ❯ No (recommended)", "  ❯ No\n    (recommended)");
    assert_eq!(described(&parse("claude", &wrapped).unwrap())[1], ("No".to_owned(), vec!["(recommended)".to_owned()]));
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
```

- [x] **Step 2: Run them to verify they fail**

Run: `cargo +1.100.1 test --locked --bin hgs native_frame -- --test-threads=4`
Expected: 4 of the 7 fail (unnumbered lists, the wrapped labels under a header top, description rows, crossing a rule and a blank row); `a_wrong_number_a_second_marker…`, `a_frame_has_between_two_and_thirty_options…` and `a_hint_directly_under_the_last_option…` pass already: they are guards.

- [x] **Step 3: Implement**

- **Header top.** In `top`, when no rule stands above the first option: the first non-blank row of the screen is the welcome header and only blank rows precede it → the frame starts there. The leading blank, header and decoration rows are left out before the title is taken.
- **Numbered form.** Walking up: a blank row is skipped; a rule is crossed only when the first non-blank row under it is the option numbered one less than the option below; any other row describes the option above it. Walking on: a blank row is skipped; a rule is crossed only when the first non-blank row under it is the next option, which sets `sectioned`; a non-blank row directly under an option row is that option's description; a row after a blank row that is neither the next option nor a hint row is a footer row.
- **Unnumbered form** (the marked row is not a numbered row). The label column is the marked row's column plus two. The list is the contiguous non-blank rows around the marked row whose column is at least the label column, up to `limit` (the last row of the frame); it must reach `limit`. A row whose label starts exactly at the label column is an option row (a marker row's label starts two columns in); any other row describes the option above it, and is no list before the first option. A rule or a hint row above ends the list.
- **Crossing a blank row**: the first non-blank row under it must be the next option.
- **Description and footer rows**: a non-blank row directly under a non-blank row continues what stands above it — an option row's description, or a footer row. A row after a blank row that is neither the next option nor a hint row starts the footer, in a hinted frame. A frame that prints no hint takes one status row after its options and nothing more.
- **Count rows** are description rows, never hint rows (Decision 5): check `count(row)` before `hint(row)`. `count(row)`: the trimmed row is `↓`, `↑`, `▸` or `▾`, a space, digits, and ` more`.

- [x] **Step 4: Run them to verify they pass**

Run: `cargo +1.100.1 test --locked --bin hgs native_frame -- --test-threads=4`
Expected: `test result: ok. 16 passed; 0 failed`.

- [x] **Step 5: Commit**

```bash
git add src/state/native_frame
git commit -m "Read numbered and unnumbered option lists in a native frame"
```

---

### Task 5: The notice

**Files:**
- Modify: `src/state/native_frame/claude.rs` (`parse`: the branch without a marker row)
- Test: `src/state/native_frame/tests.rs`

**Interfaces:**
- Consumes: Task 2 and Task 3.
- Produces: the notice of spec 8.5. No signature changes.

- [x] **Step 1: Write the failing tests**

```rust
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
```

- [x] **Step 2: Run them to verify they fail**

Run: `cargo +1.100.1 test --locked --bin hgs native_frame -- --test-threads=4`
Expected: 5 of the 6 fail (no method `confirm`, no method `answerable`, and no notice is read); `a_notice_without_its_header…` may pass already.

- [x] **Step 3: Implement**

In `parse`, when no marker row stands at or above `end`, the frame is a notice when it is hinted, its hint's text begins with `press` (case-insensitive) and holds exactly one binding. The top is `top(rows, hint_top)`. The rows between the top and the hint, without their leading blank, header and decoration rows: the first is the title, the rest the body without trailing blank rows. An empty rest is allowed.

`Frame::confirm(&self) -> &str` (in `mod.rs`): the action of the hint's first binding that names `enter`; `"confirm"` when the frame prints no hint or its hint names no Enter action.

`Frame::answerable(&self) -> bool` (in `mod.rs`): `complete` and, for a notice, `confirm() == "continue"`; for a choice, not `multi`, not `editor`, not `sectioned`, and `confirm()` one of `select`, `confirm`, `continue`, `submit`, `choose` (reuse `key_hint::CONFIRMING`; make it `pub(super)`).

- [x] **Step 4: Run them to verify they pass**

Run: `cargo +1.100.1 test --locked --bin hgs native_frame -- --test-threads=4`
Expected: `test result: ok. 22 passed; 0 failed`.

- [x] **Step 5: Commit**

```bash
git add src/state/native_frame src/state/key_hint.rs
git commit -m "Read a notice and its confirming action as a native frame"
```

---

### Task 6: Flags, the count row and the question panel

**Files:**
- Modify: `src/state/native_frame/claude.rs` (`parse`: `multi`, `sectioned` by the tab row)
- Test: `src/state/native_frame/tests.rs`

**Interfaces:**
- Consumes: Task 4 (`count`, `list`), Task 5 (`confirm`, `answerable`).
- Produces: the flags of spec 8.4 and the two read-only rules of spec 8.6.

- [x] **Step 1: Write the failing tests**

```rust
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
```

- [x] **Step 2: Run them to verify they fail**

Run: `cargo +1.100.1 test --locked --bin hgs native_frame -- --test-threads=4`
Expected: 5 of the 6 fail (`multi` and `editor` are never set, the tab row is not read, a count row ends the list); `a_hint_that_gives_Enter_another_action…` passes already.

- [x] **Step 3: Implement**

In `parse`:

- `state(label)`: the label starts with one of `☐ ☒ ☑ ◇ ◆ ◻ ◼ ● ○ ◉ ✔`, or with `[` and then a space, `x`, `X`, `✔` or `✓` and `]`.
- `multi`: a dashed rule among the option rows, or `state` on an option label. `editor`: `Hint::edits` of the hint.
- **The question panel** (Decision 6): when the top is a rule and the first non-blank row under it begins with `Ask` followed by a space, `·` or the end of the row, `sectioned` is `true`.

- [x] **Step 4: Run them to verify they pass**

Run: `cargo +1.100.1 test --locked --bin hgs native_frame -- --test-threads=4`
Expected: `test result: ok. 28 passed; 0 failed`.

- [x] **Step 5: Commit**

```bash
git add src/state/native_frame
git commit -m "Read the flags of a native frame and its folded rows"
```

---

### Task 7: The fingerprint, every committed screen and the mutations

**Files:**
- Modify: `src/state/native_frame/mod.rs` (`fingerprint`)
- Test: `src/state/native_frame/tests.rs`

**Interfaces:**
- Consumes: Tasks 1 to 6.
- Produces: `Frame::fingerprint` filled for every frame. The universal card hashes it with the run binding (second plan).

- [x] **Step 1: Write the failing tests**

```rust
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

const ANSWERABLE: [&str; 24] = [
    "claude-approval-bash-2.1.341.txt", "claude-approval-denied-nudge.txt", "claude-approval-fetch-2.1.341.txt",
    "claude-approval-read-2.1.341.txt", "claude-auto-mode-2.1.341.txt", "claude-auto-mode-after-reply.txt",
    "claude-auto-mode-home-windows.txt", "claude-auto-mode-home.txt", "claude-auto-mode.txt",
    "claude-bash-safety-2.1.341.txt", "claude-bash-safety.txt", "claude-folder-trust-2.1.341-compact.txt",
    "claude-folder-trust-2.1.341.txt", "claude-folder-trust-windows.txt", "claude-folder-trust.txt",
    "claude-question-review-gutter.txt", "claude-question-review-windows-2.1.332.txt", "claude-question-review.txt",
    "claude-resume-2.1.341.txt", "claude-resume.txt", "claude-safety-workflow-2.1.341.txt",
    "claude-security-notes-first-run.txt", "claude-usage-limit-2.1.341.txt", "claude-usage-limit.txt",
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
    ("claude-question-tabs-next-2.1.341.txt", "sectioned"), ("claude-question-tabs-one-2.1.341.txt", "sectioned"),
    ("claude-question-tabs-one-multi-2.1.341.txt", "sectioned"), ("claude-question-tabs-review-2.1.341.txt", "sectioned"),
    ("claude-question-tabs-review-long-2.1.341.txt", "sectioned"), ("claude-question-tabs-review-unanswered-2.1.341.txt", "sectioned"),
    ("claude-question-tabs-single-2.1.341.txt", "sectioned"),
];
const NONE: [&str; 31] = [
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
    for listed in ANSWERABLE.iter().chain(READ_ONLY.iter().map(|(name, _)| *name)).chain(NONE.iter()) {
        assert!(seen.iter().any(|name| name == listed), "{listed} is not a committed fixture");
    }
}
```

The mutation helpers, each returning the changed screen. One that changes the hint leaves a frame that prints none as it is:

- `reworded`: in the first option row of the list (a marker row or a numbered row), the last ASCII letter becomes `z`, or `y` when it was `z`.
- `hint_recased`: every ASCII letter of the bottom hint's rows swaps its case (the last non-blank row and each row above it while `key_hint::cut` holds).
- `hint_reseparated`: each ` · ` of the hint's rows becomes two spaces.
- `blank_rows_removed`: the blank rows between the frame's top and its first option row are dropped.
- `rewrapped(width)`: each paragraph of the body (the rows after the title and before the first option row, blank rows apart) is re-wrapped at `width` columns with its first row's indentation. For the notice, the body is everything between the title and the hint.
- `highlight_moved`: the marker moves to the first other option row — a numbered row, at that row's own indentation; or, in an unnumbered list, the next row at the label column, printed two columns further left so that its label stays where it is. The row that was marked gets two spaces instead of the marker.
- `hint_removed`: the hint's rows and the blank row above them are dropped.
- `without_enter`: the hint's rows are replaced by one row, `  tab to amend · esc to cancel`.

```rust
#[test]
fn mutations_keep_recognition_and_only_words_change_the_fingerprint() {
    for name in ANSWERABLE {
        let screen = fixture(name);
        let frame = parse("claude", &screen).unwrap();
        let class = |changed: &str, what: &str| {
            let other = parse("claude", changed).unwrap_or_else(|| panic!("{name}: {what}"));
            assert_eq!((other.kind, other.answerable()), (frame.kind, frame.answerable()), "{name}: {what}");
            other.fingerprint
        };
        let choice = frame.kind == Kind::Choice;
        let mut same = vec![
            ("letter case", hint_recased(&screen)),
            ("separator", hint_reseparated(&screen)),
            ("blank rows", blank_rows_removed(&screen)),
            ("re-wrapped", rewrapped(&screen, 40)),
            ("re-wrapped wide", rewrapped(&screen, 200)),
            ("status row", format!("{screen}\n\n Retry in 4s 12:03:02")),
            ("no Enter action", without_enter(&screen)),
        ];
        if choice { same.push(("highlight", highlight_moved(&screen))); }
        if !choice { same.push(("artwork", screen.replace("█████▓▓░", "░░░░░░"))); }
        for (what, changed) in &same {
            assert_eq!(class(changed, what), frame.fingerprint, "{name}: {what}");
        }
        assert_ne!(class(&reworded(&screen), "a word"), frame.fingerprint, "{name}: a word");
        if choice && frame.hint.is_some() {
            assert_ne!(class(&hint_removed(&screen), "hint removed"), frame.fingerprint, "{name}: hint removed");
        }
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
        ("clipped top rule", screen.lines().filter(|row| !row.chars().all(|c| c == '─')).collect::<Vec<_>>().join("\n")),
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
```

- [x] **Step 2: Run them to verify they fail**

Run: `cargo +1.100.1 test --locked --bin hgs native_frame -- --test-threads=4`
Expected: `the_fingerprint_…` (both), `a_tab_and_a_space…` and `mutations_keep_recognition…` fail (every fingerprint is the empty string); the inventory and the two no-frame tests pass or show a fixture whose expectation is wrong. An expectation that is wrong is a ruling, not an edit of the list by hand: read the screen, find the rule it breaks, and ledger it.

- [x] **Step 3: Implement the fingerprint**

`fingerprint(agent, frame)`: SHA-256 (lowercase hex) of the JSON text of `[agent, kind, title, body, options, hint, flags]` where `kind` is `"notice"` or `"choice"`, `title` and every body row have each whitespace run collapsed to one space (empty rows dropped) and the body rows are joined with one space, each option is `[label, description]` with the same treatment, `hint` is `Hint::canonical` or null, and `flags` is `[multi, editor, sectioned]`. `selected` is not part of it.

- [x] **Step 4: Run the whole module to verify it passes**

Run: `cargo +1.100.1 test --locked --bin hgs native_frame -- --test-threads=4`
Expected: `test result: ok. 35 passed; 0 failed`.

- [x] **Step 5: Commit**

```bash
git add src/state/native_frame
git commit -m "Fingerprint a native frame and prove every committed Claude screen"
```

---

### Task 8: Whole-change checks

**Files:**
- Modify: `docs/superpowers/specs/2026-12-11-universal-native-prompts-design.md` (a short "As planned" note under section 8 listing the eight decisions above; the status line names this plan).

- [x] **Step 1: Clippy and the unit tests of the crate**

Run: `cargo +1.100.1 clippy --locked --all-targets -- -D warnings && cargo +1.100.1 test --locked --bin hgs state:: -- --test-threads=4`
Expected: clippy clean; `test result: ok. 2641 passed; 0 failed` (2606 today plus this plan's 35; no test fails).

- [x] **Step 2: The scripted neighbours**

Run: `cargo +1.100.1 build --locked`, then from `tests/`: `env -u HGS_SESSION -u HGS_RUN_ID HGS_TEST_BIN=$PWD/../target/debug/hgs python3 -m unittest test_questions test_claude_trust test_claude_theme test_agent_hint_controls`
Expected: `OK` for each module. Nothing reads a terminal differently, so a failure is a defect or a machine-load flake: rerun that module alone before ruling.

- [x] **Step 3: Commit and record**

Add the spec note; commit `git commit -am "Record the frame model's decisions in the design"`. Append to this plan an "As executed" section with every ledgered `Ruling:` line verbatim (the convention of the three 2026-12-11 plans), then hand the branch to the final review of the executing skill.

---

## As executed (2026-12-12)

The plan ran inline in one working tree, with the commit steps as written: one commit per task, plus one for the three clippy findings of Task 8. The module has 36 tests, not the plan's 35 (the wrapped-label test added under Task 4's ruling), and all 92 committed Claude screens match the inventory of Task 7. The `state::` unit tests count 2645 on the branch's base, not the 2606 the plan expected: main had moved under the plan.

### Rulings, review fixes and deferred minors as recorded

Every line with a decision from the execution ledger, verbatim; the ledger itself is not committed.

- Task 2: Ruling: the brief's `labelled` screen replaced 40 `─`, which the usage-limit fixture does not contain (its rule is `▔`), so the check was vacuous — the test replaces `▔` with a rule that carries a label — cost if wrong: none (the test is stronger).
- Task 2: Ruling: `key_hint::Hint` derives `Clone` — the brief's `Frame` derives `Clone` and holds a `Hint`, which did not — cost if wrong: none.
- Task 2: Ruling: `mod native_frame` carries `#[allow(dead_code)]` with a comment until the second plan's card reads it — nothing constructs a frame in this plan, and CI's clippy (`-D warnings`, all targets) fails a module that is never read; the second plan removes the attribute — cost if wrong: one pull request in which a dead item would go unreported.
- Task 2: Ruling: `rows` reads CRLF as a line ending before it refuses control characters — the reviewed Claude question parser is tested with CRLF screens, and the brief names only `\n` and `\t` — cost if wrong: a carriage return inside a row is refused (no frame), the conservative result.
- Task 3: Ruling: the brief's two `nudged` lines of `one_status_row…` (a status row after the options of `claude-auto-mode.txt`, a frame without a hint) move to Task 4's RED step — that frame's options are unnumbered and Task 3 reads the numbered form only, so the brief's expected nine passes were unreachable — cost if wrong: none (Task 4 adds them before it implements the unnumbered form).
- Task 3: Ruling: a blank row directly under the title is not part of the body — the brief's `paused` expectation starts the body at the first text row, while its step 8 names only the blank rows before the title — cost if wrong: a paragraph break right under a title is not shown.
- Task 4: Ruling: the brief's `wrapped` screen expected the continuation of an unnumbered label to be that option's description — a real capture (Claude Code 2.1.346 at 46 columns, the auto-mode offer, taken through the native fixture on 2026-12-12 14:17) shows the continuation printed at the label column, where an option starts, and layout alone cannot tell them apart, so it reads as another option; the capture is pinned as `WRAPPED_OFFER` and the brief's assertion now expects three options — cost if wrong: a rare card lists a split option; the real options keep their indexes, and a choice of the fragment is refused before any Enter because `kimi_tui_choice::navigate` re-parses after each arrow and presses Enter only when the highlighted index is the chosen one.
- Task 4: Ruling: `list` takes a fourth argument, `hinted` — the brief's footer rule ("in a hinted frame") and the frame without a hint ("one status row and nothing more") need it — cost if wrong: none.
- Task 5: Ruling: a notice needs a title — a `press` row directly under its boundary, with no text between, is no frame — the brief allows an empty body but reads a title from the first text row, and a notice without text is not a prompt — cost if wrong: such a frame is not shown.
- Task 6: Ruling: the tab row is `Ask` followed by two spaces or by ` · `, not by any one space as the brief's text says — the brief's own counter-example ("Ask your admin first, then:") must stay answerable — cost if wrong: a tab row parted by single spaces is not recognised and its panel reads as an ordinary choice.
- Task 6: Ruling: committed screens lose their color escapes before they are parsed (`fixture` calls `unstyled`) — two Windows fixtures in the brief's list are styled captures and the parser reads plain text by design — cost if wrong: none.
- Task 7: Ruling: the plan's inventory test chained `READ_ONLY.iter().map(|(name, _)| *name)`, which yields `&str` beside `&&str` and does not compile — the closure yields `name` — no cost: a type fix.
- Task 7: Ruling: the plan's RED step expected `the_fingerprint_ignores…` and `a_tab_and_a_space…` to fail against the empty fingerprint; tests that assert equality cannot fail against a constant. I watched `the_fingerprint_ignores…` and the mutation test fail against a scratch fingerprint over the raw rows (a dropped blank row, the redrawn notice). `a_tab_and_a_space…` cannot fail against any fingerprint of the parsed frame, because `claude::text` already trims the title; it pins that contract for the second plan — cost if wrong: a test that proves less than its name says.
- Task 7: Ruling: the plan listed `no Enter action` among the mutations that keep the fingerprint. The hint's bindings are part of the fingerprint (plan Task 7 Step 3), and for a notice the mutation removes the `press` binding that defines it. It now applies to choices only, keeps answerability and must change the fingerprint — cost if wrong: none for recognition; two prompts that differ only in their hint would share an identity if the plan's list were followed.
- Task 7: Ruling: `refusing_mutations_give_no_frame` clipped "the top rule" by removing rows of `─`; the usage-limit fixture's rule is `▔`, so the screen stayed as it was. It removes the rows `claude::rule` reads — cost: none.
- Task 7: Ruling: the mutation test skips a layout mutation that leaves one screen as it is (a frame with no body has nothing to re-wrap, one with no hint nothing to recase) and requires each of the seven layout mutations to change at least one committed screen — cost if wrong: a mutation that fits no committed screen is reported instead of passing untested.
- Final review: result Critical 0 / Important 2 / Minor 6, 8 "Declined to judge" lines; the reviewer checked the inventory partition by script over the 92 fixtures and fed about 30 adversarial screens to the parser from a scratch crate (composer drafts, transcript echoes, help and tool output, a capture just under the bound): no false answerable frame, no panic, no cost blow-up.
- Final: fixed an option row of the unnumbered form kept its number, so four committed read-only screens showed labels such as `1. [✔] Stable` and a multi-select panel read as single-select — tests an_option_row_of_the_unnumbered_form_reads_without_its_number and a_decimal_number_in_a_row_is_no_option_number RED → GREEN, suite 38/38 (clippy clean, `state::` 2647 passed).
- Final: Ruling: with the number gone, `claude-question-tabs-one-multi-2.1.341.txt` and `claude-question-tabs-next-2.1.341.txt` are read-only for `multi sectioned`, not `sectioned`: their options carry state glyphs, which the number hid — cost if wrong: a read-only card names one reason too many.
- Final: Ruling: a number and its label are parted by whitespace, as the plan's Task 2 says and the first implementation did not — `1.Foo` and `2.5 GHz` are text; a decimal at the start of a description row, or of a marked label, refused the frame before — cost if wrong: a release that prints `1.label` without the space loses its frame until repaired.
- Final: Ruling: `Frame::answerable` keeps a choice that prints no hint answerable (owner decision of 2026-11-11; spec 8 and 8.2). The reviewer found spec 9's first bullet ("complete and prints a key hint") contradicting that section's last paragraph; the bullet now reads "complete" — cost if wrong: none; the owner decided it.
- Final: Ruling: a full prompt echo as the last rows of a screen reads as a frame. Claude Code ends every screen with its composer, a prompt, or a labelled fold rule with its footer (spec 8.3 and 8.6), and the six committed scrolled and folded fixtures yield no frame — cost if wrong: such a screen would show a card of the echo; the second plan produces a card only for a session at a native prompt.
- Final: Ruling: the Codex and Kimi layouts are D4 — cost if wrong: none for Claude.
- Final: Ruling: the universal card's production rules, answer engine and receipt are the second plan's — cost if wrong: none here.
- Final: Ruling: the Task 4 ruling's claim stands on `kimi_tui_choice::navigate` as this branch has it: it re-parses before every key and presses Enter only when the parsed highlight equals the chosen index, so an index the pane never highlights (the fragment of a wrapped label) is never confirmed; the second plan proves it with a test on `WRAPPED_OFFER` — cost if wrong: a fragment is confirmed with Enter in a pane narrow enough to wrap a label.
- Final: Ruling: whether other agents print `press` notices is D4 — cost if wrong: none for Claude.
- Final: Ruling: the key-hint grammar's coverage of exotic keys is unchanged; this branch adds to it only — cost if wrong: unchanged from main.
- Final: Ruling: the test-only helper `first_option` cannot underflow: it steps up only from a row numbered above 1 — cost if wrong: a failing test.
- Final: minor (deferred): spec 8.3's "or a box edge" boundary is not implemented; no committed fixture needs it (name it in 8.10 or implement it in D4).
- Final: minor (deferred): the spec's struct sketch says `selected: usize`; the model has `Option<usize>`, because a notice has no selection (the plan's interface, unrecorded in the spec).
- Final: minor (deferred): a description made only of key tokens directly above the hint, with no blank row between, joins the hint: the option loses that description, while `confirm` and `answerable` stay.
- Final: minor (deferred): the helper `dashed` is named `dashed_rule`, and `List` has a `dashed` field the plan's struct listing lacks; neither is ledgered.
- Final: minor (deferred): spec 8.10 omits the "a notice needs a title" refinement (Task 5's ruling).
- Final: minor (deferred): `a_tab_and_a_space_are_one_whitespace_run` cannot fail against any fingerprint of the parsed frame (Task 7's ruling); its name promises more than it proves.
- Final: note for the second plan: feed `parse` plain captures (the parser refuses escape sequences by design); never produce a card while `startup_choice::driven` holds; the titles of the 2.1.341 question panels are the tab strip; a future picker whose hint says `enter to select` parses as answerable, so the driven guard is what keeps it read-only.

Refined by the second plan, `docs/superpowers/plans/2026-12-12-universal-native-card.md`,
while it ran the notice scenario on the pinned releases: Claude Code 2.1.296 and
2.1.314 print the first-run notice as `Press Enter to continue…`, and the grammar
read the action `continue…`, so the notice was a read-only frame there. An
action now loses the punctuation at its ends (spec 8.2). The inventory gained
`claude-security-notes-2.1.314-80x24.txt` as its 32nd answerable screen (100
committed Claude screens), and the module has 38 tests.
