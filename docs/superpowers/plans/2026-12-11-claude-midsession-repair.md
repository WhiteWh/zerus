# Claude mid-session parser repair (D1b) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make the approval, safety, auto-mode and question panels of Claude Code 2.1.341 readable again, by reading their key hints as key bindings instead of one fixed sentence.

**Architecture:** `src/state/key_hint.rs` gains the key-hint grammar of spec section 8.2 (`parse`). The reviewed parsers in `claude_approval.rs`, `claude_permission.rs` and `claude_question.rs` keep their request, their guards and their keys; the rows they pinned as a sentence are read through the grammar. The hook answer channel is not touched.

**Tech Stack:** Rust (`hgs`, one binary crate, toolchain 1.100.1, `--locked`), Python `unittest` native suites with the official Claude Code.

**Spec:** `docs/superpowers/specs/2026-12-11-universal-native-prompts-design.md`, sections 1 (last table row), 6 and 7b; the grammar is section 8.2.

## Global Constraints

- No commit and no push until the owner says so (CLAUDE.md). Every task is recorded with its test command instead of a commit range.
- This code decides whether `hgs` may send keys to a person's terminal. No task widens who may answer a card or which option a choice sends. An uncertain delivery is never replayed.
- A parser refuses what it cannot read completely. A change that makes it accept a screen it refused before needs a test naming that screen.
- Fixtures carry synthetic paths only (`/work/example`, `/tmp/…` fixture directories of the suite), reserved example domains, no key, account or identifier.
- Unit tests: `cargo +1.100.1 test --locked --bin hgs <filter>`. Native suites run from `tests/` with `HGS_TEST_BIN=<worktree>/target/debug/hgs`, `HGS_CLAUDE_TEST_BIN=<official claude>`, and `HGS_SESSION`, `HGS_RUN_ID` unset.
- Repository language is English.

## Review Focus

1. **A last block that begins like a key hint but is option text.** A wrapped option row that starts with a single letter ("a later row") must not be dropped from the options, and the card must not show a shortened option. The approval parser treats a block as the footer only when its first row has an `esc` binding.
2. **A hint that names the same keys with another action.** `tab to amend · esc to decline` is still a footer for an approval (any `esc` binding was accepted before), but it is not the safety panel's hint, which needs `esc` to cancel and `tab` to amend.
3. **A hint wrapped onto two rows.** The first row may end after `·`, after a key or after `to`; the footer is still recognized, and nothing of it reaches an option.
4. **The auto-mode offer with a hint that means something else.** `enter to decline · esc to confirm` is refused; a panel without a hint still parses as before.
5. **A question panel whose legend changed step.** `space to toggle` without an Enter binding, `enter to submit` with an editor binding, `←/→ to switch` on a tab page: each is one known legend of 2.1.341, and an unknown legend still gives the read-only reason, never a key.

---

### Task 1: Key-hint grammar

**Files:**
- Modify: `src/state/key_hint.rs`
- Test: unit tests in the same file

**Interfaces:**
- Consumes: nothing.
- Produces:
  - `pub(super) struct Binding { pub keys: Vec<String>, pub action: String }`
  - `pub(super) struct Hint { pub bindings: Vec<Binding> }`
  - `pub(super) fn parse(text: &str) -> Option<Hint>`
  - `impl Hint { pub fn action(&self, key: &str) -> Option<&str>; pub fn binds(&self, key: &str, action: &str) -> bool; pub fn confirms(&self, key: &str) -> bool }` (`confirms` was added by Task 3)

- [x] **Step 1: Write the failing tests** at the end of the `tests` module of `src/state/key_hint.rs`

```rust
    fn binding(keys: &[&str], action: &str) -> Binding {
        Binding { keys: keys.iter().map(|key| key.to_string()).collect(), action: action.into() }
    }
    #[test]
    fn a_hint_is_its_bindings_with_canonical_keys() {
        let hint = parse("Enter to confirm · Esc to cancel").unwrap();
        assert_eq!(hint.bindings, [binding(&["enter"], "confirm"), binding(&["esc"], "cancel")]);
        assert_eq!(hint.action("enter"), Some("confirm"));
        assert_eq!(hint.action("esc"), Some("cancel"));
        assert_eq!(hint.action("tab"), None);
        assert!(hint.binds("esc", "cancel") && !hint.binds("esc", "decline"));
    }
    #[test]
    fn letter_case_order_and_wrapping_do_not_change_a_hint() {
        let old = parse("Esc to cancel · Tab to amend").unwrap();
        let new = parse("  tab to amend · esc to cancel  ").unwrap();
        for hint in [&old, &new] {
            assert_eq!(hint.bindings.len(), 2);
            assert!(hint.binds("esc", "cancel") && hint.binds("tab", "amend"));
        }
        // Ink wraps a hint anywhere: after the separator, after a key, after "to".
        for wrapped in ["tab to amend · esc to\ncancel", "tab to amend · esc\nto cancel",
            "tab to amend ·\nesc to cancel", "tab to\namend · esc to cancel"] {
            let hint = parse(wrapped.replace('\n', " ").as_str()).unwrap();
            assert!(hint.binds("esc", "cancel") && hint.binds("tab", "amend"), "{wrapped}");
        }
        // A row that ends inside its last binding still names that key.
        for partial in ["tab to amend · esc to", "tab to amend · esc"] {
            assert!(parse(partial).unwrap().action("esc").is_some(), "{partial}");
        }
        // A row that ends on the separator has one binding so far.
        assert_eq!(parse("tab to amend ·").unwrap().bindings.len(), 1);
    }
    #[test]
    fn keys_are_named_arrows_combinations_groups_or_single_characters() {
        let legend = parse("↑/↓ to navigate · enter to submit · ctrl+g to edit in VS Code · esc to cancel").unwrap();
        assert_eq!((legend.action("up"), legend.action("down")), (Some("navigate"), Some("navigate")));
        assert_eq!(legend.action("enter"), Some("submit"));
        assert_eq!(legend.action("ctrl+g"), Some("edit in vs code"));
        let older = parse("Enter to select · Tab/Arrow keys to navigate · Esc to cancel").unwrap();
        assert_eq!((older.action("tab"), older.action("enter")), (Some("keys to navigate"), Some("select")));
        assert_eq!(parse("Press Enter to continue").unwrap().action("enter"), Some("continue"));
        assert_eq!(parse("? for shortcuts").unwrap().action("?"), Some("shortcuts"));
        assert_eq!(parse("←/→ to switch · space to toggle").unwrap().action("space"), Some("toggle"));
        assert_eq!(parse("^g to edit · Return to save · Escape to quit").unwrap().action("ctrl+g"), Some("edit"));
        assert_eq!(parse("s to use this session only · shift+tab to cycle").unwrap().action("s"), Some("use this session only"));
        // Two or more spaces separate bindings as the dot does.
        assert_eq!(parse("enter approve   esc cancel").unwrap().bindings.len(), 2);
    }
    #[test]
    fn text_that_is_not_a_key_hint_is_none() {
        for row in ["", "   ", "Do you want to proceed?", "❯ 1. Yes",
            "Yes, and switch to auto mode · auto mode handles these prompts for you",
            "Ask · Release", "Use stable build", "enter", "enter to", "to cancel", "Esc",
            "ctrl+ to cancel", "a", "tab to amend · 2. No"] {
            assert!(parse(row).is_none(), "{row}");
        }
    }
```

- [x] **Step 2: Run the tests and verify they fail**

Run: `cargo +1.100.1 test --locked --bin hgs state::key_hint`
Expected: the four new tests fail because `parse`, `Hint` and `Binding` do not exist. To watch assertion failures instead of a compile error, add the types and functions first with bodies that return `None` (the stubs are replaced in Step 3).

- [x] **Step 3: Implement the grammar**

- Separators between bindings: `·`, or a run of two or more spaces. Each part is trimmed.
- A binding is an optional leading `press`, then one or more key tokens, an optional `to` or `for`, then the action text. The action may be empty when the hint is wrapped; the hint as a whole needs one non-empty action.
- A key token is one of, or several of these joined by `/`: the names `enter ↵ return esc escape tab space up down left right home end pageup pagedown delete backspace insert arrow arrows`; a modifier combination (`ctrl+ shift+ alt+ opt+ cmd+ meta+ super+ win+` or `^` before one character); `f1` to `f24`; one letter, digit or other printable character.
- Canonical form: lower-case; `↵` and `return` are `enter`, `escape` is `esc`, the arrow characters are `up down left right`, `^g` is `ctrl+g`. A group stays one binding whose `keys` list every member.
- `action(key)` reads the first binding whose keys contain `key`; `binds(key, action)` asks for that binding with exactly this action.
- `confirms(key)` asks whether that binding's action is one of `select`, `confirm`, `continue`, `submit`, `choose` (spec section 9). Test: `a_key_confirms_only_for_the_actions_that_confirm`.
- The three functions of D1 (`normalized`, `same_hint`, `shows`) stay as they are.

- [x] **Step 4: Run the tests and verify they pass**

Run: `cargo +1.100.1 test --locked --bin hgs state::key_hint`
Expected: 8 passed.

- [x] **Step 5: Commit** (made on 2026-12-12 as one commit per delivery; see As executed)

```bash
git add src/state/key_hint.rs
git commit -m "Read a native key hint as key bindings"
```

---
### Task 2: Approvals and safety panels

**Files:**
- Create: `tests/fixtures/claude-approval-bash-2.1.341.txt`, `tests/fixtures/claude-approval-read-2.1.341.txt`, `tests/fixtures/claude-approval-fetch-2.1.341.txt`, `tests/fixtures/claude-bash-safety-2.1.341.txt`, `tests/fixtures/claude-safety-workflow-2.1.341.txt`, `tests/fixtures/claude-safety-clipped-2.1.341.txt`
- Modify: `src/state/claude_approval.rs` (`chooser`, `safety_panel`, tests)
- Modify: `tests/test_claude_approval_native.py`, `tests/test_claude_safety_native.py` (text waits)

**Interfaces:**
- Consumes: `key_hint::parse`, `Hint::action`, `Hint::binds` (Task 1).
- Produces: no signature change. `chooser` and `safety_panel` read the footer through the grammar.

The fixtures are captures of the official Claude Code 2.1.341 at 120 columns through the native fixtures, with the suite's private directory replaced by `/work/example`, trailing spaces and trailing blank rows removed. They are created by the capture session and listed here by name; each shows a panel main's parsers refuse.

- [x] **Step 1: Write the failing tests** in the `tests` module of `src/state/claude_approval.rs`

```rust
    // Captured from Claude Code 2.1.341 at 120 columns; the fixture directory is /work/example.
    const BASH_341:&str=include_str!("../../tests/fixtures/claude-approval-bash-2.1.341.txt");
    const READ_341:&str=include_str!("../../tests/fixtures/claude-approval-read-2.1.341.txt");
    const FETCH_341:&str=include_str!("../../tests/fixtures/claude-approval-fetch-2.1.341.txt");
    const SAFETY_341:&str=include_str!("../../tests/fixtures/claude-bash-safety-2.1.341.txt");
    const WORKFLOW_341:&str=include_str!("../../tests/fixtures/claude-safety-workflow-2.1.341.txt");
    #[test] fn claude_2_1_341_approvals_are_the_reviewed_requests() {
        let bash=record("Bash",json!({"command":"printf approved > approved.txt","description":"Create a fixture file after approval"}));
        let q=card(&bash,BASH_341);
        assert_eq!(q["can_answer"],true);
        assert_eq!(q["questions"][0]["question"],"Do you want to proceed?");
        assert_eq!(options(&q),[("Yes".into(),"once".into()),
            ("Yes, and always allow access to /work/example from this project".into(),"broader".into()),
            ("Yes, and switch to auto mode · auto mode handles these prompts for you".into(),"broader".into()),
            ("No".into(),"once".into())]);
        let read=card(&record("Read",json!({"file_path":"/outside-fixture/notes.txt"})),READ_341);
        assert_eq!(read["can_answer"],true);
        assert_eq!(options(&read),[("Yes".into(),"once".into()),
            ("Yes, allow reading from /outside-fixture during this session".into(),"broader".into()),
            ("No".into(),"once".into())]);
        let fetch=card(&record("Fetch",json!({"url":"https://example.com","prompt":"title?"})),FETCH_341);
        assert_eq!(fetch["can_answer"],true);
        assert_eq!(options(&fetch)[2],("No, and tell Claude what to do differently".into(),"once".into()));
    }
    #[test] fn the_footer_is_whatever_key_hint_binds_esc() {
        let r=record("Bash",json!({"command":"printf approved > approved.txt","description":"Create a fixture file after approval"}));
        let reference=card(&r,BASH_341)["question_hash"].clone();
        // Letter case, order, another binding and a wrap do not touch the request.
        for footer in ["Esc to cancel · Tab to amend","ENTER TO CONFIRM · ESC TO CANCEL",
            "tab to amend · ctrl+x ctrl+k twice to stop background agents · esc to cancel",
            "tab to amend · esc to\ncancel","tab to amend ·\nesc to cancel","tab to\namend · esc to cancel"] {
            let screen=BASH_341.replace("tab to amend · esc to cancel",footer);
            let q=card(&r,&screen);
            assert_eq!((q["can_answer"].clone(),q["question_hash"].clone()),(json!(true),reference.clone()),"{footer}");
            assert_eq!(q["questions"][0]["options"][3]["label"],"No","{footer}");
        }
        // A last block that binds no Esc is option text or another panel: nothing is answered.
        for footer in ["No, and tell Claude what to do differently","enter to confirm · tab to amend","later rows of the option"] {
            let screen=BASH_341.replace("tab to amend · esc to cancel",footer);
            assert_ne!(card(&r,&screen)["can_answer"],true,"{footer}");
        }
    }
    #[test] fn claude_2_1_341_safety_panels_keep_their_guards() {
        let command="T=$PWD; test . -ef /work/example && rm -f $T/*.jsonl $T/*.port && printf approved > approved.txt";
        let q=card(&record("Bash",json!({"command":command})),SAFETY_341);
        assert_eq!(q["can_answer"],true);
        assert!(string(&q["questions"][0],"body").contains("Dangerous rm operation"));
        assert_eq!(options(&q),[("Yes".into(),"once".into()),("No".into(),"once".into())]);
        let alone=json!({"agent":"claude","phase":"working","run_id":"run","conversation_id":"conversation","last_event_at":10});
        let fallback=safety_card(&alone,SAFETY_341).unwrap();
        assert_eq!((fallback["source"].clone(),fallback["can_answer"].clone()),(json!("claude_terminal_safety"),json!(false)));
        // A child agent's panel prints a third binding.
        let mut parent=json!({"agent":"claude","phase":"working","run_id":"run","conversation_id":"conversation"});
        child(&mut parent,"child-a",command);
        let q=card(&parent,WORKFLOW_341);
        assert_eq!((q["can_answer"].clone(),q["agent_id"].clone()),(json!(true),json!("child-a")));
        // The same keys with another meaning are not this panel's hint.
        for hint in ["tab to cancel · esc to amend","tab to amend · esc to decline","enter to confirm · esc to cancel"] {
            let screen=SAFETY_341.replace("tab to amend · esc to cancel",hint);
            assert!(safety_card(&alone,&screen).is_none(),"{hint}");
        }
    }
```

- [x] **Step 2: Run the tests and verify they fail**

Run: `cargo +1.100.1 test --locked --bin hgs state::claude_approval::tests::`
Expected: the three new tests fail: every `can_answer` is `false` ("cannot read this approval completely"), `safety_card` gives `None`, and the `footer` loop fails on `tab to amend · esc to cancel`.

- [x] **Step 3: Read the footer through the grammar**

- `chooser`: join the rows of the last block (after the last blank row) with one space. When `key_hint::parse` reads them and the hint binds `esc`, that block is the footer: it needs a block before it (`block > 0`), and `end` moves to the block's start. Otherwise the rows stay option text, as before.
- `safety_panel`: the same footer, read as one key hint, binds `esc` to `cancel` and `tab` to `amend`. Other bindings may be printed. (Ruling after the final review: the first implementation tested each row below the question on its own, so a child agent's 78-column hint, wrapped in a pane under that width, was a chooser for `chooser` and no safety panel for `safety_panel`. Test: `a_safety_hint_wrapped_in_a_narrow_pane_is_the_same_panel`.)
- Nothing else changes: `matches`, `build_request`, the keys and `acknowledged` stay as they are.

Ruling during execution, found by the native suites: Claude Code 2.1.341 folds a panel taller than the pane and prints `↑ 64 more lines` after the options, in front of the footer and without a blank row. That count is the start of the footer and is never option text; without a blank row before it the panel is still refused. Test: `a_fold_indicator_under_the_options_is_no_option_text` (fixture `tests/fixtures/claude-safety-clipped-2.1.341.txt`). The guard the plan's first sentence would have weakened stays: a key hint that binds Esc under the options without a blank row refuses the whole panel, as two older tests pin.

- [x] **Step 4: Run the tests and verify they pass**

Run: `cargo +1.100.1 test --locked --bin hgs state::claude_approval`
Expected: all tests pass, old and new.

- [x] **Step 5: Make the native suites' text waits case-insensitive**

- `tests/test_claude_approval_native.py`: the four places that read `Esc to cancel` from `self.screen()` compare against `self.screen().lower()` and look for `esc to cancel`.
- `tests/test_claude_safety_native.py:71`: `'Esc to cancel · Tab to amend' in second` becomes `'esc to cancel' in second.lower() and 'tab to amend' in second.lower()`.

- [x] **Step 6: Run the two native suites on 2.1.341 and on the pinned releases**

Run (from `tests/`): `env -u HGS_SESSION -u HGS_RUN_ID HGS_TEST_BIN=<worktree>/target/debug/hgs HGS_CLAUDE_TEST_BIN=<claude> python3 -m unittest test_claude_approval_native test_claude_safety_native`, once with the official 2.1.341 and once with 2.1.314.
Expected: all tests pass (approval 24, safety 14).

- [x] **Step 7: Commit** (made on 2026-12-12 as one commit per delivery; see As executed)

```bash
git add src/state/claude_approval.rs tests/test_claude_approval_native.py tests/test_claude_safety_native.py tests/fixtures/claude-approval-bash-2.1.341.txt tests/fixtures/claude-approval-read-2.1.341.txt tests/fixtures/claude-approval-fetch-2.1.341.txt tests/fixtures/claude-bash-safety-2.1.341.txt tests/fixtures/claude-safety-workflow-2.1.341.txt tests/fixtures/claude-safety-clipped-2.1.341.txt
git commit -m "Read Claude's approval and safety footers as key bindings"
```

---

### Task 3: Auto-mode offer

**Files:**
- Create: `tests/fixtures/claude-auto-mode-2.1.341.txt`
- Modify: `src/state/claude_permission.rs` (`parse`, `answered`, tests)

**Interfaces:**
- Consumes: `key_hint::parse`, `Hint::action` (Task 1).
- Produces: no signature change. `parse` accepts blank rows above the title and an optional key hint under the two choices.

- [x] **Step 1: Write the failing tests** in the `tests` module of `src/state/claude_permission.rs`

```rust
    // Claude Code 2.1.341 at 120 columns: a blank row under the rule and a key hint under the choices.
    const SCREEN_341: &str = include_str!("../../tests/fixtures/claude-auto-mode-2.1.341.txt");
    #[test]
    fn claude_2_1_341_offer_with_a_hint_under_its_choices_is_the_reviewed_offer() {
        let panel = parse(SCREEN_341).unwrap();
        assert_eq!((panel.selected, panel.labels[1].as_str()), (0, "No, keep manual mode"));
        let question = card(&record(), &panel).unwrap();
        assert_eq!(question["can_answer"], true);
        assert_eq!(question["questions"][0]["options"][1]["label"], "No, keep manual mode");
        for hint in ["ENTER TO CONFIRM · ESC TO DECLINE", "esc to decline · enter to confirm"] {
            let screen = SCREEN_341.replace("enter to confirm · esc to decline", hint);
            assert_eq!(card(&record(), &parse(&screen).unwrap()).unwrap()["question_hash"], question["question_hash"], "{hint}");
        }
        for hint in ["enter to decline · esc to confirm", "enter to confirm", "esc to decline", "enter to confirm · tab to amend"] {
            assert!(parse(&SCREEN_341.replace("enter to confirm · esc to decline", hint)).is_none(), "{hint}");
        }
        // Without the blank row the hint is a third choice.
        assert!(parse(&SCREEN_341.replace("No, keep manual mode\n\n  enter to confirm", "No, keep manual mode\n  enter to confirm")).is_none());
        // A redraw that leaves the hint on screen is not an answer.
        assert!(!answered(SCREEN_341));
        assert!(!answered(&format!("{}\n  enter to confirm · esc to decline", "─".repeat(80))));
        assert!(answered(&format!("{}\n❯ for shortcuts", "─".repeat(80))));
    }
```

- [x] **Step 2: Run the tests and verify they fail**

Run: `cargo +1.100.1 test --locked --bin hgs state::claude_permission::tests::`
Expected: the new test fails on `parse(SCREEN_341).unwrap()` (the blank row under the rule) and on `answered` with the hint row.

- [x] **Step 3: Accept the 2.1.341 panel**

- `parse`: when the last row is a key hint that confirms with `enter` (`Hint::confirms`, added to Task 1 during this task) and binds `esc`, and the row before it is blank, both rows are dropped before the panel is read. The title is the first non-blank row under the divider; it must still be `TITLE`, followed by one blank row. The other conditions keep their offsets from the title. (Ruling during execution: the plan's first draft asked only for an `enter` binding, and its own negative case `enter to decline · esc to confirm` passed with that.)
- `answered`: a row under the last divider that is a key hint binding `enter` or `esc` means the panel is still up.

- [x] **Step 4: Run the tests and verify they pass**

Run: `cargo +1.100.1 test --locked --bin hgs state::claude_permission`
Expected: all tests pass, old and new.

- [x] **Step 5: Run the native suite on 2.1.341 and on 2.1.314**

Run (from `tests/`): `env -u HGS_SESSION -u HGS_RUN_ID HGS_TEST_BIN=<worktree>/target/debug/hgs HGS_CLAUDE_TEST_BIN=<claude> python3 -m unittest test_claude_permission_native`
Expected: 3 tests pass on both releases.

- [x] **Step 6: Commit** (made on 2026-12-12 as one commit per delivery; see As executed)

```bash
git add src/state/claude_permission.rs tests/fixtures/claude-auto-mode-2.1.341.txt
git commit -m "Read Claude Code 2.1.341's auto-mode offer with its key hint"
```

---
### Task 4: Whole-change checks

**Files:** none new.

The question panel is the second part of this delivery: its layout, its legends and its review step all changed in 2.1.341, and it gets its own plan written from captures. This plan ends with the checks below.

- [x] **Step 1: Rust checks**

Run: `cargo +1.100.1 clippy --locked --all-targets -- -D warnings` and `cargo +1.100.1 test --locked --bin hgs -- state:: --test-threads=4`
Expected: no warning; the `state::` tests pass (2589 on 2026-12-11).

- [x] **Step 2: Neighboring scripted suites**

Run (from `tests/`, worktree binary): `python3 -m unittest test_answer_channel test_answer_observe test_approval_log test_claude_approval_guard test_claude_permission test_claude_settings`
Expected: pass (72 tests).

- [x] **Step 3: Native suites on three releases**

Run (from `tests/`): `env -u HGS_SESSION -u HGS_RUN_ID HGS_TEST_BIN=<worktree>/target/debug/hgs HGS_CLAUDE_TEST_BIN=<claude> python3 -m unittest test_claude_approval_native test_claude_safety_native test_claude_permission_native`, with the official 2.1.341, the pinned 2.1.314 and the pinned 2.1.296.
Expected: 41 tests pass on each.

- [x] **Step 4: Report**

Report `zerus/T-604w0p` with what changed, the three native suite results on the three releases, and that the question panel is the second part.

---

## As executed (2026-12-11)

The plan ran inline in one working tree. On 2026-12-12 the owner asked for a push, a pull request and the merge, and the work was committed as whole files: one commit per delivery, plus one for the specification and the three plans. The per-task commit steps above were not made separately, and `src/state/key_hint.rs` is in the commit of `2026-12-11-claude-chooser-repair.md`. Where the steps above and the code disagree, the code and this section stand. The question panel became the second part, `2026-12-11-claude-question-repair.md`.

### Rulings, review fixes and deferred minors as recorded

Every line with a decision from the execution ledger, verbatim; the ledger itself is not committed.

- Setup: Ruling: inline execution without a separate plan review — same grounds as the D1 ledger — cost if wrong: one redirect from the owner.
- Setup: Ruling: no commits until the owner authorizes them — cost if wrong: a larger uncommitted working tree.
- Setup: Ruling: the plan is written in two parts; Task 1 (the grammar) is written from the hint rows already collected, Tasks 2 and later after deliberate captures of the 2.1.341 panels — cost if wrong: none; no task runs before its text is in the plan.
- Task 1: Ruling: the action text is stored lowercased, as the key names are, so that binds() is one comparison — the plan says "the action text" and its test expects "edit in vs code" — cost if wrong: none; no card shows an action.
- Task 2: Ruling: the footer is found by the Esc binding of the joined last block, and a key hint that binds Esc under the options without a blank row still refuses the whole panel — two existing tests pin that refusal (OUTSIDE with the footer glued to the options) and the plan's "the rows stay option text" would have weakened it — cost if wrong: none; the refusal is the older behavior.
- Task 2: Ruling: a folded panel's count row ("↑ 64 more lines", new in 2.1.341) is read as the start of the footer, and as no option text — five native tests of clipped long-command panels failed without it (33 of 38 passed) and the plan did not know the row — test a_fold_indicator_under_the_options_is_no_option_text RED → GREEN with fixture claude-safety-clipped-2.1.341.txt; unit tests 46 passed — cost if wrong: a clipped panel's count row would reach an option label and the request would not match, which is read-only, not a wrong answer.
- Task 3: Ruling: the hint under the offer must confirm with Enter (one of the five confirming actions of spec section 9) and bind Esc; the plan said "binds enter and esc", and its own negative case "enter to decline · esc to confirm" passed with that wording — cost if wrong: a release that prints another Enter action for this panel is read as no panel, as before this delivery.
- Task 3: Ruling: key_hint gained Hint::confirms(key), the predicate D2's frame model also needs (spec 8.2: the action of the Enter-family binding) — test a_key_confirms_only_for_the_actions_that_confirm RED against a stub → GREEN; key_hint 8 passed — cost if wrong: none.
- Task 4: Ruling: the question panel is the second part of D1b and gets its own plan from captures; this plan ends with Tasks 1 to 4 — on 2.1.341 the panel changed its header (`Ask · <name>`; tab names with `✔` after answered ones instead of `☐`/`☒` inside arrows), every legend, and its review step (`Header:  answer` rows instead of `● Header` and `→ answer` under a "Ready to submit" prompt), and the engine's keys depend on them — cost if wrong: questions answered with keys stay read-only on 2.1.341 until part 2 lands; the hook answer channel answers them meanwhile.
- Final review: result Critical 0 / Important 1 / Minor 6, 11 "Declined to judge" lines; the reviewer also ran an old-versus-new differential of chooser, parse and safety_panel over 88 committed Claude screens: 82 identical, the six others are the 2.1.341 captures this delivery repairs.
- Final: fixed a wrapped safety hint is a chooser for chooser and no safety panel for safety_panel (a child agent's 78-column hint in a pane under that width: no card without hooks, no settle before Enter with hooks) — test a_safety_hint_wrapped_in_a_narrow_pane_is_the_same_panel RED (safety_card None in all three wrap positions) → GREEN; chooser and safety_panel now read one footer (footer(), footer_hint()); claude_approval 47 passed; clippy exit 0; state:: with four threads 2590 passed, 0 failed, 141 ignored; native approval, safety and permission suites 41 tests OK on each of 2.1.341, 2.1.314 and 2.1.296; neighboring scripted suites 72 tests OK.
- Final: Ruling: the footer is the last block, or the rows after a folded panel's count inside it, only when its rows joined read as one key hint with an esc binding; spec 7b first said "its first row is a key hint", which would take a non-hint row glued under a recognized footer as option text — the implemented rule is stricter and the spec text now says so — cost if wrong: a status row printed without a blank row under an approval's footer makes that approval read-only.
- Final: Ruling: the offer's answered() keeps "a row under the last divider that binds Enter or Esc" rather than parse()'s predicate (Enter confirms and Esc is bound): the narrower one reads an offer hint wrapped under 34 columns as an answered panel — cost if wrong: composer footers that bind Enter or Esc (the installed 2.1.341 has `enter to interrupt and send · ctrl+x then enter to queue` and `esc then enter to open and answer`) right after a correct answer report it as delivery uncertain.
- Final: Ruling: the question panel is not in this package; it is the second part with its own plan (captures of 2026-12-11: the tab row, the legend, the review step and the single multi-select page all changed) — cost if wrong: none for this package.
- Final: Ruling: an approval whose footer gives Enter another meaning (`enter to save`) still parses as answerable, as before this delivery; spec 8.2's "a hint that gives Enter another meaning keeps that meaning" is D2 and D3's rule — cost if wrong: an approval whose Enter means something else would be answered with Enter, as on main today; no such panel is known.
- Final: Ruling: a safety hint reworded to another action (`esc to decline`) gives no read-only safety card; spec 7b asks for cancel and amend exactly — cost if wrong: such a release loses the read-only card until repaired; the hook answer channel still answers.
- Final: Ruling: rows glued under the options without a blank row stay option text, as on main; only a key hint that binds Esc there refuses the panel — cost if wrong: unchanged from main.
- Final: Ruling: the grammar leaves the separator-less Codex form, `•` separators, multi-modifier combinations and multi-row joining inside the grammar to D2 and D4, each with a committed fixture (Task 1 scoped them out; no committed fixture needs them) — cost if wrong: a Codex panel written that way is not read until D4.
- Final: Ruling: a fold row is expected only between the options and the footer (one capture and the clipped native tests); elsewhere it is text and refuses the panel — cost if wrong: a panel with a fold row elsewhere is read-only.
- Final: Ruling: D1b adds no docs/reference.md sentence: the user-visible behavior is the same cards answering on 2.1.341, and spec 15 assigns the reference's wording to D2 — cost if wrong: one sentence to add with D2.
- Final: Ruling: the CI native manifest's pinned releases (2.1.296, 2.1.314) stay as they are; a separate process — cost if wrong: none.
- Final: Ruling: D1's files (claude_trust, claude_resume, claude_usage_limit, reference.md, mod.rs) were reviewed with D1's package and are not judged here again — cost if wrong: none.
- Final: minor (deferred): the "option text that begins like a key hint" case uses `later rows of the option`, which the grammar rejects; `a later row` and `esc to cancel later` glued to an option are not pinned by a test.
- Final: minor (deferred): fold handling is spread over three places; the glued-hint refusal scan starts after a last fold row, so `2. No` / `tab to amend · esc to cancel` / `↑ 64 more lines` all glued parse where the same rows without the fold row are refused.
- Final: minor (deferred): documentation nits — key_hint.rs says the three comparison functions are below parse (they are above) and that only the last binding's action may be cut off by a wrap (any may); fold's doc says the panel continues "above the first row"; claude_permission::parse reads the offer's hint from one row, so one wrapped under 34 columns gives no card.
