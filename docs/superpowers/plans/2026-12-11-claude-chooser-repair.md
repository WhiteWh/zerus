# Claude chooser repair (D1) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make Claude Code's reviewed folder-trust, usage-limit and resume choosers work again on 2.1.341, where the key hint is lowercase and the trust panel loses its blank rows in a short terminal.

**Architecture:** One small shared module compares native key hints by their bindings, ignoring letter case and whitespace. The three reviewed parsers keep their exact titles and option labels and use it for the hint. The trust parser additionally reads its panel from both ends and names the folder by the launch directory instead of by blank rows.

**Tech Stack:** Rust (`src/state/`), Python `unittest` suites under `tests/`, official Claude Code 2.1.341 for the native suites.

**Spec:** `docs/superpowers/specs/2026-12-11-universal-native-prompts-design.md`, section 7 (D1), section 8.2 (the normalization D1 uses). Task card `zerus/T-wd8oiy`.

## Global Constraints

- Commit, push and synchronize only when the owner authorizes it. Every "Commit" step below waits for that word; until then the changes stay in the working tree.
- Titles, option labels and `Security guide` stay exact in the reviewed parsers. Only the key hint is compared loosely.
- Never restart or kill a native agent, tmux server or DeepSeek host that this work did not start. Native suites use their own private tmux sockets and profiles.
- Fixtures use synthetic paths and text only. The four new fixtures are already in the worktree, captured from the official 2.1.341 on 2026-12-11 with the temporary path replaced by `/work/example`.
- Toolchain and commands: `cargo +1.100.1`, `--locked`. Python suites run from `tests/` with `HGS_TEST_BIN` set to the worktree's `target/debug/hgs` and with `HGS_SESSION` and `HGS_RUN_ID` unset.
- Documentation is English. `hgs`, `HGS_*`, state paths and the cards' source ids stay compatible.

## Review Focus

1. **A folder path that wraps onto several rows in the compact layout**, where no blank row follows it: the wrapped rows must all be the folder and the next row must start the disclosure. Test in Task 3, step 1 (`compact_layout_keeps_a_wrapped_folder_whole`).
2. **One text shown roomy and compact**: removing blank rows must not change the request identity. Test in Task 3, step 1 (`blank_rows_do_not_change_the_request`).
3. **A key hint wrapped onto two rows** in a very narrow terminal: the reviewed parsers must refuse it rather than answer a half-read panel; the universal card of D2 covers that width later. Test in Task 1, step 1 (`a_hint_split_onto_two_rows_is_not_this_hint`).
4. **Another action behind the same keys** (`Enter to exit · Esc to cancel`): letter case is free, the words are not. Test in Task 1, step 1 and in the invalid lists of Task 2 and Task 3, step 1.
5. **A partial lowercase redraw after Enter** (` enter to confirm` alone): the panel may still be up, so the answer is not acknowledged and nothing is replayed. Test in Task 2, step 1 (`acknowledged` cases) and Task 3, step 1.

---

### Task 1: Shared key-hint module

**Files:**
- Create: `src/state/key_hint.rs`
- Modify: `src/state/mod.rs` (module list, near `mod claude_trust;`)

**Interfaces:**
- Produces:
  - `pub(super) fn normalized(text: &str) -> String`
  - `pub(super) fn same_hint(row: &str, hint: &str) -> bool`
  - `pub(super) fn shows(screen: &str, text: &str) -> bool`

- [x] **Step 1: Write the failing tests** at the end of `src/state/key_hint.rs` in a `#[cfg(test)] mod tests` block.

```rust
#[cfg(test)]
mod tests {
    use super::*;
    const HINT: &str = "Enter to confirm · Esc to cancel";
    #[test]
    fn letter_case_and_spacing_do_not_change_a_hint() {
        for row in [HINT, "enter to confirm · esc to cancel", "ENTER TO CONFIRM · ESC TO CANCEL",
            "  Enter  to confirm   ·   Esc to cancel  ", "Enter to confirm ·esc to cancel"] {
            assert!(same_hint(row, HINT), "{row}");
        }
        for row in ["Enter to confirm", "Enter to exit · Esc to cancel", "Esc to cancel · Enter to confirm",
            "Enter to confirm  Esc to cancel", ""] {
            assert!(!same_hint(row, HINT), "{row}");
        }
    }
    #[test]
    fn shows_finds_the_text_in_any_row() {
        let screen = " Accessing workspace:\n\n❯ No, exit\n\n enter to confirm · esc to cancel\n";
        assert!(shows(screen, HINT));
        assert!(shows("  Enter  to confirm", "Enter to confirm"));
        assert!(shows("…\nESC TO RESUME", "Esc to resume"));
        assert!(!shows(" Accessing workspace:\n Ready for your first message", HINT));
    }
    #[test]
    fn a_hint_split_onto_two_rows_is_not_this_hint() {
        let screen = " Enter to confirm · Esc to\n cancel";
        assert!(!shows(screen, HINT));
    }
}
```

- [x] **Step 2: Run the tests and verify they fail**

Run: `cargo +1.100.1 test --locked --bin hgs state::key_hint`
Expected: compile error, `key_hint` is not a module.

- [x] **Step 3: Add `mod key_hint;` to `src/state/mod.rs` and implement the module**

```rust
//! Native key hints as agents print and restyle them. A hint is compared by
//! its bindings: letter case and whitespace never matter. The words do.
```

- `normalized`: `to_lowercase`, split at `·`, trim each part, collapse inner whitespace, drop empty parts, join with `" · "`.
- `same_hint(row, hint)`: `normalized(row) == normalized(hint)`.
- `shows(screen, text)`: `text` normalized must be contained in the normalized form of at least one row of `screen`. A text that normalizes to nothing returns `false`.

- [x] **Step 4: Run the tests and verify they pass**

Run: `cargo +1.100.1 test --locked --bin hgs state::key_hint`
Expected: 3 passed.

- [x] **Step 5: Commit** (made on 2026-12-12 as one commit per delivery; see As executed)

```bash
git add src/state/key_hint.rs src/state/mod.rs
git commit -m "Compare native key hints ignoring letter case and spacing"
```

---

### Task 2: Resume and usage-limit footers

**Files:**
- Modify: `src/state/claude_resume.rs:14,35-38,177-183`
- Modify: `src/state/claude_usage_limit.rs:8,41-47,145-149`
- Test: unit tests in the same files; fixtures `tests/fixtures/claude-resume-2.1.341.txt` and `tests/fixtures/claude-usage-limit-2.1.341.txt` (present)

**Interfaces:**
- Consumes: `key_hint::same_hint`, `key_hint::shows` (Task 1).
- Produces: no signature change. `claude_resume::parse` and `claude_usage_limit::parse` accept the lowercase footer; their `acknowledged` predicates see a lowercase hint.

- [x] **Step 1: Write the failing tests.**

In `src/state/claude_resume.rs` tests:

```rust
const SCREEN_2_1_341: &str = include_str!("../../tests/fixtures/claude-resume-2.1.341.txt");
#[test]
fn lowercase_footer_of_claude_2_1_341_keeps_the_reviewed_question() {
    let panel = parse(SCREEN_2_1_341).unwrap();
    assert_eq!((panel.selected, panel.description.as_str()), (Some(0), DESCRIPTION));
    let question = card(&record(), &panel).unwrap();
    assert_eq!(question["can_answer"], true);
    let upper = SCREEN_2_1_341.replace("enter to confirm · esc to resume", FOOTER);
    assert_eq!(card(&record(), &parse(&upper).unwrap()).unwrap()["question_hash"], question["question_hash"]);
    let draft = SCREEN_2_1_341.replace("❯ 1. Resume", "  1. Resume")
        .replace("  2. Start", "❯ 2. Start")
        .replace("enter to confirm · esc to resume", "↑/↓ to pick a row first · enter to confirm · esc to resume");
    assert_eq!(card(&record(), &parse(&draft).unwrap()).unwrap()["can_answer"], false);
    for invalid in [SCREEN_2_1_341.replace("esc to resume", "esc to cancel"),
        SCREEN_2_1_341.replace("enter to confirm · esc to resume", "enter to confirm")] {
        assert!(parse(&invalid).is_none(), "{invalid}");
    }
}
#[test]
fn a_lowercase_footer_still_on_screen_is_not_acknowledged() {
    assert!(!acknowledged(SCREEN_2_1_341));
    assert!(!acknowledged("  Resume this conversation?\n\n enter to confirm · esc to resume"));
    assert!(!acknowledged("Esc to resume"));
    assert!(acknowledged("● Resuming the earlier conversation."));
}
```

In `src/state/claude_usage_limit.rs` tests:

```rust
const SCREEN_2_1_341: &str = include_str!("../../tests/fixtures/claude-usage-limit-2.1.341.txt");
#[test]
fn inset_panel_with_lowercase_footer_keeps_the_reviewed_menu() {
    let panel = parse(SCREEN_2_1_341).unwrap();
    assert_eq!((panel.selected, panel.labels.len()), (0, 3));
    assert_eq!(panel.labels[0], "Ask your admin for more usage");
    let question = card(&record(), &panel).unwrap();
    assert_eq!(question["can_answer"], true);
    let upper = SCREEN_2_1_341.replace("enter to confirm · esc to cancel", FOOTER);
    assert_eq!(card(&record(), &parse(&upper).unwrap()).unwrap()["question_hash"], question["question_hash"]);
    assert!(parse(&SCREEN_2_1_341.replace("enter to confirm · esc to cancel", "enter to exit · esc to cancel")).is_none());
    for still_up in [" enter to confirm · esc to cancel", "  Enter to confirm", "Enter to confirm"] {
        assert!(!acknowledged(still_up), "{still_up}");
    }
}
```

- [x] **Step 2: Run the tests and verify they fail**

Run: `cargo +1.100.1 test --locked --bin hgs state::claude_resume` and `cargo +1.100.1 test --locked --bin hgs state::claude_usage_limit`
Expected: the four new assertions on the lowercase screens fail; the existing tests pass.

- [x] **Step 3: Implement**

Rulings during execution: the resume test's draft-focus case removes the mark from both rows (a mark on the second row is an answerable panel, not the native draft), and its acknowledgement list has a row that holds only the lowercase footer.

`src/state/claude_resume.rs`:
- Lines 35-38: the footer is accepted when `key_hint::same_hint(footer, FOOTER)` or `key_hint::same_hint(footer, &format!("↑/↓ to pick a row first · {FOOTER}"))`.
- Add `fn acknowledged(screen: &str) -> bool` with the body of the closure at lines 177-183, where `!screen.contains("Esc to resume")` becomes `!key_hint::shows(screen, "Esc to resume")`. Pass `acknowledged` to `kimi_tui_choice::answer` instead of the closure.

`src/state/claude_usage_limit.rs`:
- Line 44: `|| !key_hint::same_hint(panel.last()?, FOOTER)`.
- `acknowledged` (lines 145-149): `!screen.trim().is_empty() && !screen.contains(TITLE) && !key_hint::shows(screen, "Enter to confirm")`.

- [x] **Step 4: Run the tests and verify they pass**

Run: `cargo +1.100.1 test --locked --bin hgs state::claude_` (resume, usage limit and the still-unrepaired trust tests).
Expected: the resume and usage-limit modules pass in full.

- [x] **Step 5: Commit** (made on 2026-12-12 as one commit per delivery; see As executed)

```bash
git add src/state/claude_resume.rs src/state/claude_usage_limit.rs tests/fixtures/claude-resume-2.1.341.txt tests/fixtures/claude-usage-limit-2.1.341.txt
git commit -m "Accept Claude Code 2.1.341 footers in resume and usage limit"
```

---

### Task 3: Folder trust without blank rows

**Files:**
- Modify: `src/state/claude_trust.rs:14-69,98-112,143-151`
- Test: unit tests in the same file; fixtures `tests/fixtures/claude-folder-trust-2.1.341.txt` and `tests/fixtures/claude-folder-trust-2.1.341-compact.txt` (present)

**Interfaces:**
- Consumes: `key_hint::same_hint`, `key_hint::shows` (Task 1), `shown_path` helpers (unchanged).
- Produces:
  - `struct Panel { rows: Vec<String>, selected: usize }` — the rows between the title and `Security guide`, verbatim
  - `fn parse(screen: &str) -> Option<Panel>`
  - `struct Request { folder: Vec<String>, disclosure: String }`
  - `fn request(panel: &Panel, launch_dir: &str) -> Option<Request>`
  - `fn card(record: &Value, panel: &Panel) -> Option<Value>` (unchanged signature; calls `request`)
  - `fn acknowledged(screen: &str) -> bool`

  Rulings during execution: `Request` became `fn disclosure(panel: &Panel, launch_dir: &str) -> Option<String>`, because the folder rows had no reader outside the split itself; `parse` also requires the folder and at least one disclosure row under the title.

- [x] **Step 1: Write the failing tests** in `src/state/claude_trust.rs` tests.

  The committed tests differ from the snippets below where they named `request` and `Request`: they read the same facts through `card()` (ruling during execution). `src/state/claude_trust.rs` is the source of truth.

```rust
const SCREEN_2_1_341: &str = include_str!("../../tests/fixtures/claude-folder-trust-2.1.341.txt");
const COMPACT: &str = include_str!("../../tests/fixtures/claude-folder-trust-2.1.341-compact.txt");
#[test]
fn claude_2_1_341_roomy_and_compact_panels_are_the_reviewed_trust_question() {
    for screen in [SCREEN_2_1_341, COMPACT] {
        let panel = parse(screen).unwrap();
        assert_eq!(panel.selected, 0);
        let named = request(&panel, "/work/example").unwrap();
        assert_eq!(named.folder, ["/work/example"]);
        let question = card(&record(), &panel).unwrap();
        assert_eq!(question["source"], "claude_folder_trust");
        assert_eq!(question["can_answer"], true);
        assert_eq!(question["questions"][0]["body"], format!("/work/example\n\n{}", named.disclosure));
        assert!(card(&record(), &parse(&screen.replace("enter to confirm", "Enter to confirm").replace("esc to cancel", "Esc to cancel")).unwrap()).unwrap()["question_hash"] == question["question_hash"]);
        let moved = screen.replace("❯ No, exit", "  No, exit").replace("  Yes, I trust", "❯ Yes, I trust");
        assert_eq!(card(&record(), &parse(&moved).unwrap()).unwrap()["question_hash"], question["question_hash"]);
        for invalid in [screen.replace("enter to confirm · esc to cancel", "enter to exit · esc to cancel"),
            screen.replace("enter to confirm · esc to cancel", "enter to confirm"),
            screen.replace("Security guide", "Security"), format!("{screen}\n> ")] {
            assert!(parse(&invalid).is_none(), "{invalid}");
        }
        assert!(request(&panel, "/other").is_none());
    }
    assert!(parse(&SCREEN_2_1_341.replace("Accessing workspace:", "Accessing:")).is_none());
}
#[test]
fn blank_rows_do_not_change_the_request() {
    let hash = |screen: &str| card(&record(), &parse(screen).unwrap()).unwrap()["question_hash"].clone();
    let compact = SCREEN.lines().filter(|line| !line.trim().is_empty()).collect::<Vec<_>>().join("\n");
    assert_eq!(hash(&compact), hash(SCREEN));
    assert_ne!(hash(&SCREEN.replace("17 tool", "18 tool")), hash(SCREEN));
}
#[test]
fn compact_layout_keeps_a_wrapped_folder_whole() {
    let mut record = record();
    record["launch_dir"] = json!("/work/my example");
    for shown in ["/work/my\n example", "/work/\n my example", "/wo\n rk/my\n example"] {
        let screen = COMPACT.replace(" /work/example", &format!(" {shown}"));
        let panel = parse(&screen).unwrap();
        let named = request(&panel, "/work/my example").unwrap();
        assert_eq!(named.folder.len(), shown.split('\n').count());
        let question = card(&record, &panel).unwrap();
        assert!(string(&question["questions"][0], "body").starts_with("/work/my example\n\nQuick safety check"));
        assert!(request(&panel, "/work/example").is_none());
    }
    for shown in ["/work/my ex ample", "/work/my\n\n example", "/work/my\n example more"] {
        let screen = COMPACT.replace(" /work/example", &format!(" {shown}"));
        assert!(parse(&screen).and_then(|panel| card(&record, &panel)).is_none(), "{shown}");
    }
}
#[test]
fn a_short_panel_is_read_and_a_clipped_one_is_not() {
    let short = "──────────────────────────────────────────\n Accessing workspace:\n\n /work/example\n\n Quick safety check: is this a project you trust?\n\n Security guide\n\n ❯ No, exit\n   Yes, I trust this folder\n\n enter to confirm · esc to cancel\n";
    assert!(card(&record(), &parse(short).unwrap()).is_some());
    let no_disclosure = "──────────────────────────────────────────\n Accessing workspace:\n /work/example\n Security guide\n\n ❯ No, exit\n   Yes, I trust this folder\n\n enter to confirm · esc to cancel\n";
    assert!(parse(no_disclosure).is_none());
    assert!(parse(&COMPACT.replace(" Accessing workspace:\n", "")).is_none());
}
#[test]
fn a_lowercase_footer_still_on_screen_is_not_acknowledged() {
    assert!(!acknowledged(SCREEN_2_1_341));
    assert!(!acknowledged(COMPACT));
    assert!(!acknowledged(" enter to confirm · esc to cancel"));
    assert!(acknowledged("Welcome to Claude Code v2.1.341\n\n❯ for shortcuts"));
}
```

- [x] **Step 2: Run the tests and verify they fail**

Run: `cargo +1.100.1 test --locked --bin hgs state::claude_trust`
Expected: compile errors (`request`, `acknowledged`, `COMPACT` not found).

- [x] **Step 3: Implement `parse` from both ends**

Keep the prelude check (lines 22-32) as it is. Then:

- **From the start:** `panel[0]` is a rule of at least 40 `─`; `panel[1] == TITLE`.
- **From the end:** the last row satisfies `key_hint::same_hint(row, HINT)`; above it any number of blank rows; then two option rows, each exactly its `LABELS` entry with or without the `❯ ` prefix, exactly one with it; above them any number of blank rows; then `Security guide`.
- There is no minimum number of rows and no required blank row anywhere.
- `Panel.rows` is every row between the title and `Security guide`, verbatim.

- [x] **Step 4: Implement `request` and make `card` use it**

- `request(panel, launch_dir)`: the folder starts at the first non-blank row of `panel.rows` and is the shortest run of consecutive non-blank rows for which `shows(run, launch_dir)` holds. `disclosure` is every row after that run, joined with `\n` and trimmed. A run that reaches the end of the rows, or an empty disclosure, gives `None`.
- `card`: `let named = request(panel, &string(record, "launch_dir"))?;` before `eligible` is checked. The body stays `format!("{}\n\n{}", folder, named.disclosure)`. The hash takes `normalized(&named.disclosure)` instead of `named.disclosure`, so that a terminal resize between the card and the answer does not change the request. Add the private helper `fn normalized(text: &str) -> String { text.split_whitespace().collect::<Vec<_>>().join(" ") }` to this file, as `claude_usage_limit.rs:16-18` has it.
- `acknowledged(screen)`: `!screen.trim().is_empty() && !screen.contains(TITLE) && !key_hint::shows(screen, HINT)`; pass it to `kimi_tui_choice::answer`.
- Update the two existing tests that read `panel.folder` or `panel.disclosure` (`windows_drive_folder_names_the_launch_directory_in_any_case` and `unfamiliar_disclosure_is_shown_verbatim`) to call `request(&panel, launch_dir)`. Every other existing test must pass unchanged, including the invalid list of `native_panel_preserves_permissions_and_needs_explicit_choice`.

- [x] **Step 5: Run the tests and verify they pass**

Run: `cargo +1.100.1 test --locked --bin hgs state::claude_trust`
Expected: all tests pass, old and new.

- [x] **Step 6: Commit** (made on 2026-12-12 as one commit per delivery; see As executed)

```bash
git add src/state/claude_trust.rs tests/fixtures/claude-folder-trust-2.1.341.txt tests/fixtures/claude-folder-trust-2.1.341-compact.txt
git commit -m "Read Claude's folder-trust panel from both ends and name the folder by the launch directory"
```

---

### Task 4: Scripted end-to-end suites on the 2.1.341 screens

**Files:**
- Modify: `tests/test_claude_trust.py:52-73` (class attribute `fixture`), add class `FolderTrustCompactLayout`
- Modify: `tests/test_claude_resume.py:25-45` (class attribute `fixture`), add class `ResumeConsentLowercaseFooter`

**Interfaces:**
- Consumes: the product behavior of Tasks 2 and 3 through the real `hgs` binary (`fixtures.HGS`).
- Produces: nothing other tasks use.

- [x] **Step 1: Write the failing tests.**

Ruling during execution: the fixture plumbing (`setUp`, `payload`, `redraw`) moved into the base classes `TrustFixture` and `ResumeFixture`, and the new classes derive from those, not from `FolderTrust` or `ResumeConsent`, whose tests assert the older fixtures' text.

In `tests/test_claude_trust.py`, give `FolderTrust` a class attribute `fixture = 'claude-folder-trust.txt'` and make `setUp` read `self.fixture`. Append:

```python
class FolderTrustCompactLayout(FolderTrust):
    """Claude Code 2.1.341 in a short terminal: no blank rows, lowercase key hint."""
    fixture = 'claude-folder-trust-2.1.341-compact.txt'

    def test_card_shows_the_panel_and_waits_for_an_explicit_choice(self):
        state = self.inspect()
        self.card = state['pending_questions'][0]
        self.assertEqual((self.card['source'], self.card['can_answer']), ('claude_folder_trust', True))
        self.assertIn('Quick safety check', self.card['questions'][0]['body'])
        self.assertNotIn('\n\n', self.card['questions'][0]['body'].split('\n\n', 1)[1])
        self.assertEqual((state['phase'], state['attention_id']), ('approval', self.card['question_id']))
        self.assertEqual(self.received(), b'')

    def test_explicit_trust_answers_the_lowercase_hint_once(self):
        self.assertEqual(self.answer(self.payload())['status'], 'answered')
        self.assertEqual((self.root/'submitted').read_text(), 'Yes, I trust this folder')
        self.assertEqual(self.received().count(b'\r'), 1)
        self.assertEqual(self.inspect()['pending_questions'], [])
```

In `tests/test_claude_resume.py`, do the same with `fixture = 'claude-resume.txt'` and append:

```python
class ResumeConsentLowercaseFooter(ResumeConsent):
    """Claude Code 2.1.341 prints the footer in lowercase."""
    fixture = 'claude-resume-2.1.341.txt'

    def test_card_keeps_the_cost_warning_and_needs_an_explicit_choice(self):
        state = self.inspect()
        self.card = state['pending_questions'][0]
        self.assertEqual((self.card['source'], self.card['can_answer']), ('claude_resume', True))
        self.assertIn('about 20%', self.card['questions'][0]['body'])
        self.assertEqual((state['phase'], state['attention_id']), ('approval', self.card['question_id']))
        self.assertEqual(self.received(), b'')

    def test_explicit_new_conversation_answers_the_lowercase_footer_once(self):
        self.assertEqual(self.answer(self.payload('new_conversation'))['status'], 'answered')
        self.assertEqual((self.root/'submitted').read_text(), 'Start a new conversation')
        self.assertEqual(self.received().count(b'\r'), 1)
        self.assertEqual(self.inspect()['pending_questions'], [])
```

- [x] **Step 2: Run the tests and verify they fail against the installed binary**

Run (from `tests/`, with `HGS_TEST_BIN` pointing at an `hgs` built before this plan): `python3 -m unittest -v test_claude_trust.FolderTrustCompactLayout test_claude_resume.ResumeConsentLowercaseFooter`
Expected: 4 failures — the read-only `startup_terminal_choice` card instead of the reviewed one.

- [x] **Step 3: Build this worktree's binary**

Run: `cargo +1.100.1 build --locked --bin hgs`
Expected: `target/debug/hgs` is written.

- [x] **Step 4: Run both suites in full and verify they pass**

Run (from `tests/`, `HGS_TEST_BIN=<worktree>/target/debug/hgs`, `HGS_SESSION` and `HGS_RUN_ID` unset): `python3 -m unittest -v test_claude_trust test_claude_resume`
Expected: all tests pass, old and new.

- [x] **Step 5: Commit** (made on 2026-12-12 as one commit per delivery; see As executed)

```bash
git add tests/test_claude_trust.py tests/test_claude_resume.py
git commit -m "Cover Claude Code 2.1.341 trust and resume screens end to end"
```

---

### Task 5: Native suites on the latest release

**Files:**
- Modify: `tests/test_claude_trust_native.py:82`
- Modify: `tests/test_claude_usage_limit_native.py:181-182`
- Modify: `tests/test_claude_resume_native.py:95`
- Modify: `docs/reference.md` (folder-trust paragraph near line 3345)

**Interfaces:**
- Consumes: Tasks 1-4 through the worktree's binary; the official Claude Code at `HGS_CLAUDE_TEST_BIN`.
- Produces: nothing.

- [x] **Step 1: Make the three waits accept either letter case**

- `tests/test_claude_trust_native.py:82`: `self.wait_for(lambda: "enter to confirm" in self.screen().lower())`
- `tests/test_claude_usage_limit_native.py:181-182`: the three texts are compared against `self.screen().lower()`, with `'enter to confirm · esc to cancel'` in the list.
- `tests/test_claude_resume_native.py:95`: `self.wait_for(lambda: 'esc to resume' in self.screen().lower())`

Leave line 354 of the usage-limit suite as it is: it redraws a menu with the capitalized footer and checks that a clipped footer has no card.

- [x] **Step 2: Run the three native suites against the official 2.1.341**

Run (from `tests/`): `HGS_TEST_BIN=<worktree>/target/debug/hgs HGS_CLAUDE_TEST_BIN=/opt/claude-code/bin/claude python3 -m unittest -v test_claude_trust_native test_claude_usage_limit_native test_claude_resume_native` with `HGS_SESSION` and `HGS_RUN_ID` unset.
Expected: all tests pass (trust 2, usage limit 7, resume 2), with no `Native fixture timed out`.

- [x] **Step 3: Prove the opt-in hint contract's predicate** (ruling during execution)

`tests/test_agent_hint_native.py` is the opt-in historical agent-hint contract. It needs a pre-feature CLI built from commit `ad3285c19`, the observer example and a prepared package cache, and runs the manifest's pinned releases (Claude Code 2.1.296 and 2.1.314 on Linux), never 2.1.341. It is not a local gate. Instead:

- `TrustFixture.test_the_hint_contract_harness_answers_this_card` in `tests/test_claude_trust.py` hands the card of each layout to `startup_answer` with a matching binding and expects the answer key. On the pre-change binary it fails for both 2.1.341 layouts (`None`: the harness would wait at the panel).
- The three native suites run with `HGS_CLAUDE_TEST_BIN` set to the pinned 2.1.296 and 2.1.314 executables, fetched through the runner's `install_native` (SHA-512 pin).

Expected: both pass. The contract itself runs in CI after the `native-agent-hint` label or a manual run.

- [x] **Step 4: Document the recognized layouts**

In `docs/reference.md`, after the paragraph that ends "These notices do not change the request identity or appear in its disclosure.", add (ruling during execution: only the trust panel drops its blank rows):

```
Claude's workspace-trust panel is recognized with or without its blank rows.
The workspace-trust, usage-limit and resume panels read their key hint in any
letter case; Claude Code 2.1.341 prints it lowercase. The same trust text shown
in a roomy and in a compact terminal is one request.
```

- [x] **Step 5: Commit** (made on 2026-12-12 as one commit per delivery; see As executed)

```bash
git add tests/test_claude_trust_native.py tests/test_claude_usage_limit_native.py tests/test_claude_resume_native.py docs/reference.md
git commit -m "Run the Claude trust, usage-limit and resume native suites on 2.1.341"
```

---

### Task 6: Whole-change checks

**Files:** none new.

- [x] **Step 1: Rust checks**

Run: `cargo +1.100.1 clippy --locked --all-targets -- -D warnings` and `cargo +1.100.1 test --locked --bin hgs state::`
Expected: no warnings; the `state::` tests pass, including `state::startup_choice` and `state::questions`, which show these cards.

- [x] **Step 2: Neighboring suites**

Run (from `tests/`, worktree binary): `python3 -m unittest -v test_agent_hint_controls test_claude_theme`
Expected: pass.

- [x] **Step 3: Report**

Report `zerus/T-wd8oiy` with what changed, the three native suite results, and that nothing was committed until the owner's word.

## As executed (2026-12-11)

The plan ran inline in one working tree. On 2026-12-12 the owner asked for a push, a pull request and the merge, and the work was committed as whole files: one commit per delivery, plus one for the specification and the three plans. The per-task commit steps above were not made separately. `src/state/key_hint.rs` and its line in `src/state/mod.rs` are in this delivery's commit with the grammar that `2026-12-11-claude-midsession-repair.md` wrote; the choosers use it through `same_hint` and `shows`. Where the steps above and the code disagree, the code and this section stand.

### Rulings, review fixes and deferred minors as recorded

Every line with a decision from the execution ledger, verbatim; the ledger itself is not committed.

- Setup: Ruling: inline execution without waiting for a plan review — the owner's instruction was to do it, and the execution method is a process step — cost if wrong: one redirect from the owner.
- Setup: Ruling: no commits until the owner authorizes them (CLAUDE.md) — the plan's commit steps stay open and every task is recorded with its test command instead of a commit range — cost if wrong: a larger uncommitted working tree until the owner answers.
- Setup: Ruling: this ledger lives in the skill's git-ignored workspace and is deleted when the run ends — CLAUDE.md forbids separate TODO and MEMORY files, and the Zerus task card (zerus/T-wd8oiy) carries the report — cost if wrong: a stray ignored directory.
- Task 4: Ruling: its RED step ran early, before Tasks 2 and 3, against a copy of the pre-change binary (target/hgs-baseline) while the Rust test binary compiled — the plan's Step 2 wants exactly that binary and it exists only before the first source change — cost if wrong: none for behavior; the GREEN run stays after Tasks 2 and 3.
- Task 4: Ruling: the fixture plumbing (setUp, payload, redraw) moved into base classes TrustFixture and ResumeFixture with a `fixture` attribute, instead of a bare attribute on the test class — a subclass of FolderTrust or ResumeConsent would inherit their tests, which assert the old fixtures' text, and test_answer_observe.py builds observing subclasses of FolderTrust — cost if wrong: a renamed base class that another suite must follow.
- Task 1: Ruling: RED was produced with stubs that hold the old exact comparison (same_hint = `row == hint`, shows = `screen.contains`) instead of the plan's compile error — a compile error is not a watched assertion failure — cost if wrong: none, the stubs are gone.
- Task 2: Ruling: the plan's draft-focus case moved the highlight to the second row, which is an answerable panel, not the native draft focus; the test now removes the mark from both rows as the existing draft test does — cost if wrong: none, the product code was not changed for it.
- Task 3: Ruling: parse() requires the folder and at least one disclosure row under the title (two non-blank rows) — the existing test asserts that parse() is None for a panel without a disclosure, and parse() no longer knows where the folder ends — cost if wrong: a trust panel that shows a folder and no text is not read; none exists.
- Task 3: Ruling: the new tests read the folder/disclosure split through card() (body text, card for another launch directory) instead of the plan's request() — the split is an internal detail and the tests should fail on behavior — cost if wrong: none.
- Task 3: Ruling: `Request` was reduced to the disclosure string (fn disclosure(panel, launch_dir) -> Option<String>) after the non-test build warned that `folder` had no reader — clippy with -D warnings would fail — cost if wrong: none; the folder rows are proven by card() being Some only for the launch directory that they name.
- Task 5: Ruling: the plan's Step 3 cannot run as written — tests/test_agent_hint_native.py is the opt-in historical contract (scripts/ci/agent-compatibility.py --contract agent-hint; PR label native-agent-hint or a manual run). It needs a pre-feature CLI built from commit ad3285c19, the observer example and a prepared package cache, and runs the manifest's pinned releases (Claude Code 2.1.296 and 2.1.314 on Linux), never 2.1.341, so its Expected line (startup_answer gets past the trust panel on 2.1.341) is not something that suite can show. Replaced by (a) a scripted test that hands the parser's card to startup_answer for all three layouts and (b) the three native suites on the pinned 2.1.296 and 2.1.314 releases, downloaded through the runner's own integrity-checked install_native — cost if wrong: the whole contract (lifecycle, lost mark, pre-feature first resume, opt-outs) is first exercised in CI after the owner labels the PR.
- Task 5: Ruling: the documentation sentence makes the blank rows optional for the workspace-trust panel only — the plan's wording ("recognized with or without their blank rows") also named the usage-limit and resume panels, which still require them — cost if wrong: none.
- Task 6: Ruling: main had moved from d4927baba to e211375bd (PRs #2916 and #2917) while the plan ran; the work branch was fast-forwarded locally and every check is repeated on the new base — the owner asked at the start for the latest changes, none of the 11 upstream files overlaps this change, and nothing was pushed — cost if wrong: none; the branch can be reset by reflog.
- Task 6: Ruling: the neighboring suites are the twelve scripted modules that name these cards plus test_claude_theme, not only the plan's two — the change rewrote a parser that other suites read through the binary — cost if wrong: about eight minutes of test time.
- Final review: fresh reviewer on the most capable model; read-only, with a differential check of the old and new trust parsers over about 300,000 mutated screens (no screen the old parser answered is refused; card bodies identical where both answer). Critical 0, Important 0, Minor 7; verdict: ready to merge once the owner authorizes commits.
- Final: Ruling: the reviewer's minor 1 (acknowledged() of trust and resume delivered a screen that shows only " enter to confirm") is re-graded to a fix — Review Focus 5 names that row, and a wrong acknowledgement lets an automation take the trust as granted one step early; the old predicates had the same gap. Both predicates now refuse the binding Enter to confirm (resume also Esc to resume) — tests a_lowercase_footer_still_on_screen_is_not_acknowledged RED (2 failed) → GREEN, state::claude_ 136 passed, scripted trust/resume/answer_observe/hint_controls 103 OK — cost if wrong: a trust or resume answer whose next screen shows "Enter to confirm" in another panel is reported delivery uncertain instead of answered; nothing is replayed.
- Final: fixed reviewer's minor 4 — the new usage-limit fixture carried the capturing machine's time zone; it now says (UTC), as the older fixture does — no test reads the zone — cost if wrong: none.
- Final: fixed reviewer's minor 5 — the trust module header said the disclosure is "verbatim identity"; it is the identity by its words, with whitespace collapsed — cost if wrong: none.
- Final: minor (deferred): no parser-level refusal test for a key hint wrapped onto two rows (pinned only in key_hint::shows), nor for a blank row between the two trust options; both are refused today.
- Final: minor (deferred): no scripted end-to-end test for the usage-limit panel on 2.1.341; its unit test and the native suite cover it.
- Final: minor (deferred): scripts/ci/python-durations.json has no durations for the new test classes (scheduling only).
- Final: minor (deferred): style — card() shadows the disclosure function with a local of the same name, rows[0] is re-checked after the divider lookup, and a fourth private whitespace-collapsing normalized() exists.
- Final: Ruling: D2 to D4 are outside D1 — they are the next deliveries — cost if wrong: none.
- Final: Ruling: unrelated output above the trust panel still gives a read-only card, two stacked complete trust panels are read as the bottom one, and terminals narrower than 40 columns or shorter than the compact panel give the read-only fallback — the first is assigned to D2 by the owner's decision 2, the others are pre-existing and out of this repair's reach — cost if wrong: a person answers such a panel in Terminal, as before.
- Final: Ruling: the opt-in agent-hint contract is not run locally (Task 5 ruling stands); the owner labels the PR native-agent-hint or runs it manually — cost if wrong: that contract's four cases are first exercised in CI.
- Final: Ruling: the plan and the spec are committed with the code once the owner authorizes commits — CLAUDE.md: repository documentation owns specifications — cost if wrong: two documentation files in the commit.
