# Universal native card (D2, part 2) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Before the first conversation, a Claude prompt that no reviewed parser reads appears in Activity as one card with the agent's own title, text and options, and the person answers it from Activity with the arrows and the single Enter that Terminal takes. The owner's first request is in it: the first-run "Security notes:" notice becomes answerable.

**Architecture:** `src/state/native_prompt.rs` turns a frame of the first plan (`src/state/native_frame/`) into a card of the new source `native_prompt`, and answers it through the existing engine in `src/state/kimi_tui_choice.rs`. The card is the last producer of the startup fallback, where Claude's generic read-only fallback and the security-notice special case stand today. The reviewed parsers, their cards and their precedence do not change. Clients learn one source; the desktop core translates the single label Zerus writes itself, `Continue`.

**Tech Stack:** Rust (`hgs` bin crate, `zerus-client-core`), Python scripted harnesses on a private tmux socket, official Claude Code in an isolated profile, Swift (iOS policy).

**Spec:** `docs/superpowers/specs/2026-12-11-universal-native-prompts-design.md`, sections 9 to 15 and 17. The first plan is `docs/superpowers/plans/2026-12-12-native-frame-model.md` and must be executed first: its module and its inventory test are this plan's base.

**Precondition:** a clean working tree on the session branch, with the Claude Code 2.1.346 follow-up (`zerus/T-qs3g6j`) committed or landed, because this plan's scripted neighbours must run on a tree whose question suites pass on the installed release.

## Global Constraints

- The universal card is produced only when no reviewed parser produced a card for the session (spec 9 and 11). While a reviewed parser matches, its card and its semantics are unchanged.
- The frame is read by layout only: no title, label or explanation is compared anywhere in `native_prompt.rs` (spec 8).
- Card shape (spec 9): source `native_prompt`, question id `native-prompt:<hash>`, item id `prompt`, header `Terminal`, `tool_call_id` `native_prompt`, `agent_id` `main`, `created_at` 0, `multi_select` false, `allow_other` false, option ids `1` to `n` in screen order (`continue` for an answerable notice, no option for a read-only one). Nothing is selected in advance.
- Answerable only when all hold (spec 9): the frame is complete; a notice's one binding is Enter with the action `continue`; a choice is neither `multi`, `editor` nor `sectioned` and its confirming action is `select`, `confirm`, `continue`, `submit` or `choose`; the agent owns its terminal in the drivable state (`input::checked_terminal(record, false)`). Otherwise the same card is read-only with the reason `Answer this in Terminal.`.
- Answering (spec 10): the fingerprint must equal the card's hash or nothing is sent; every key is sent only after the identity and the whole frame are verified again; Enter follows the 150 ms confirmation guard; an unacknowledged key after the first is `delivery uncertain` and is never replayed; the agent exiting right after Enter counts as delivered.
- Never automatic: the source is not added to `src/approval_log.rs`, `client/core/src/approvals/automatic.rs`, `src/desktop/teams/confirm/policy.rs`, the routed sources or `client/core/src/desktop/deferred_answer.rs`. Its id prefix joins the person-only lists (spec 11).
- No new caller restriction (owner decision of 2026-12-11): `hgs answer` refuses an agent's answer for exactly the two sources it refuses today.
- No stored format changes. Receipts and journal entries use the existing terminal-choice shape.
- Scope is before the first conversation. Mid-session Claude prompts are D3; Codex and Kimi are D4.
- Native suites run only on this session's own fixture servers and private profiles; stop them by their own socket or PID. Never restart or kill a native agent, tmux server or DeepSeek host that is not this session's fixture.
- The machine is shared: one cargo command and one native suite at a time; `--test-threads=4` for unit tests; native runs in the background.
- Repository language English. Fixture text is synthetic (`/work/example`, a synthetic key tail, reserved example domains).
- Edit with exact-string replacements that assert one match.

## Decisions this plan makes

Each is the author's call under the spec. The owner can change it at review.

1. **The card is answerable only for a fresh first message.** `input::first_message_candidate(record)` joins the conditions of spec 9, as it gates the security-notice card today. A record that is resuming, being bound to a conversation or forking still gets the card, read-only. Without it the card would be answerable in sessions that are not a first message at all, which the spec did not consider.
2. **Claude's generic read-only fallback is replaced, not kept beside the card.** The theme card keeps its reviewed parser first. A Claude panel the frame model refuses yields no card, as a panel the old generic parser refused did.
3. **A read-only universal card keeps the fallback's transport and option shape**: `answer_transport` is `""` and each option is `{"id", "label"}` plus `"description"` when the option has description rows. Answerable cards use the same option shape with `answer_transport` `claude_tui`.
4. **`hgs answer` on a read-only universal card** fails with `This prompt is read-only; answer it in Terminal` and sends nothing. The old fallback was refused earlier, by its id prefix, because its id never named a conversation-less startup question.
5. **The notice's body ends with its hint row**, as the security-notice card does today (spec 9). A choice's body is its text only.
6. **Two scripted trust tests change meaning**, as the owner decided (spec 17.2): a trust panel with unrelated output above it, and one for another folder, become answerable universal cards. The stale answer still reaches neither.
7. **The iOS change is written here and compiled by CI**, because this machine has no Swift toolchain. It is one policy function and one branch of the card view.
8. **`clear_context::STARTUP_CHOICES` does not grow.** The universal card exists only before a conversation, where there is nothing to clear or fork; D3 revisits it.
9. **A prompt taller than its pane yields no card**, as today's fallback. Growing an unviewed pane for a clipped universal prompt is left to D3 with the mid-session producers.

## Review Focus

Five inputs the tasks below do not exercise directly. Each has its test in the task that owns the code.

1. The pane is resized, or a retry countdown appears, between the card and the answer: the same words in other rows must still be answered (Task 5 `a_rewrapped_frame_with_a_status_row_is_the_same_prompt`).
2. The prompt closes before the first key (the person answered in Terminal, or the agent moved on): nothing is sent (Task 5 `a_prompt_that_closes_before_the_keys_sends_nothing`).
3. Two prompts in a row: the first answer's receipt must not reach the second card (Task 5 `test_the_notice_is_answered_with_one_enter_and_the_next_prompt_follows`).
4. An answerable card whose agent does not own its terminal (a child process holds it): the card stays visible and read-only (Task 2 `a_frame_that_may_not_be_answered_here_is_the_same_card_read_only`).
5. A universal card in a child session or a mislabeled card: it never routes to the parent and is refused even with the person-only id changed (Task 7 `native_prompt_is_person_only_and_never_routes`).

---

### Task 1: The first-run frames of the current release

**Files:**
- Create: `tests/fixtures/claude-security-notes-<version>-80x24.txt`, `claude-security-notes-<version>-80x14.txt`, `claude-custom-key-<version>-80x24.txt`, `claude-login-chooser-<version>-80x24.txt`, `claude-login-chooser-<version>-60x18.txt`, `claude-folder-trust-<version>-80x24.txt`
- Modify: `src/state/native_frame/tests.rs` (`ANSWERABLE`)

`<version>` is the release the frames were captured from: `2.1.346` on 2026-12-12.

**Interfaces:**
- Produces: six committed screens. `native_frame::parse` reads each as an answerable frame: two notices, two header-topped choices without a key hint, one rule-topped choice with a hint, one folder-trust panel.

- [x] **Step 1: Capture in an isolated profile**

Scratch scripts live outside the repository (`/tmp/cc-midsession/capture-startup.sh` and `capture-key.sh` of 2026-12-12; rewrite them if they are gone). Private HOME, private tmux socket, `env -i HOME=… TERM=xterm-256color LANG=C.UTF-8 CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1 DISABLE_AUTOUPDATER=1 ANTHROPIC_API_KEY=… ANTHROPIC_BASE_URL=http://127.0.0.1:1 /opt/claude-code/bin/claude`, a pane of 80x24. Only the theme chooser is confirmed inside that profile, with one Enter after its last row is drawn.

| Profile | Frames in order | Saved as |
|---|---|---|
| `.claude.json` `{"customApiKeyResponses":{"approved":["fixture-key"],"rejected":[]}}`, key `fixture-key` | theme, **security notice**, folder trust | the notice at 80x24 and 80x14; the trust panel after one Enter |
| `.claude.json` `{}`, a synthetic key the profile never approved | theme, **Detected a custom API key in your environment**, then the notice and trust after `Yes` | the custom-key prompt |
| `.claude.json` `{}`, no key | theme, **Select login method:** | the login chooser at 80x24 and 60x18 |

Sanitize each capture before it enters the repository: trailing spaces stripped, trailing blank rows dropped, the private folder replaced by `/work/example`, the key shown only as Claude prints it (`sk-ant-…` and its last 20 characters, here a synthetic one). Never commit a `machineID`, `userID` or path of the capture.

- [x] **Step 2: Add them to the frame inventory**

In `src/state/native_frame/tests.rs`, add the six names to `ANSWERABLE` (`[&str; 30]`).

Run: `cargo +1.100.1 test --locked --bin hgs native_frame -- --test-threads=4`
Expected: `every_committed_claude_screen_matches_its_expected_frame` passes with 30 answerable, 37 read-only and 31 no-frame screens. A capture that the frame model reads differently is a ruling with its screen printed in the ledger, not an edit of the rule to fit.

- [x] **Step 3: Commit**

```bash
git add tests/fixtures/claude-security-notes-2.1.346-*.txt tests/fixtures/claude-custom-key-2.1.346-80x24.txt tests/fixtures/claude-login-chooser-2.1.346-*.txt tests/fixtures/claude-folder-trust-2.1.346-80x24.txt src/state/native_frame/tests.rs
git commit -m "Capture the first-run frames of Claude Code 2.1.346"
```

---

### Task 2: The universal card

**Files:**
- Create: `src/state/native_prompt.rs`
- Modify: `src/state/mod.rs` (add `mod native_prompt;` next to `mod native_frame;`)
- Modify: `src/state/startup_choice.rs` (`eligible` becomes `pub(super)`)

**Interfaces:**
- Consumes: `native_frame::{parse, Frame, Kind}`, `startup_choice::eligible`, `input::first_message_candidate`.
- Produces:
  - `pub(super) const SOURCE: &str = "native_prompt";`
  - `pub(super) fn at(record: &Value, screen: &str) -> Option<Value>` — the card for what `screen` shows; `drivable` is `input::checked_terminal(record, false).is_ok()`
  - `pub(super) fn detail(question: &Value) -> &'static str`
  - private: `fn card(record: &Value, frame: &Frame, drivable: bool) -> Option<Value>`, `fn hash(record: &Value, fingerprint: &str) -> String`

- [x] **Step 1: Write the failing tests**

In `native_prompt.rs`:

```rust
#[cfg(test)]
mod tests {
    use super::*;
    const NOTICE: &str = include_str!("../../tests/fixtures/claude-security-notes-first-run.txt");
    const NOTICE_2_1_346: &str = include_str!("../../tests/fixtures/claude-security-notes-2.1.346-80x24.txt");
    const CUSTOM_KEY: &str = include_str!("../../tests/fixtures/claude-custom-key-2.1.346-80x24.txt");
    const LOGIN: &str = include_str!("../../tests/fixtures/claude-login-chooser-2.1.346-80x24.txt");
    const PICKER: &str = include_str!("../../tests/fixtures/claude-model-picker-2.1.327.txt");
    const COMPOSER: &str = "⏺ Done.\n\n────────────────────────────────────────────────────────────\n❯\u{a0}\n────────────────────────────────────────────────────────────\n  ? for shortcuts\n";
    const DIVIDED: &str = "⏺ Checking the panel:\n\n────────────────────────────────────────────────────────────\n ☐ Model switch\n\n│ Switch models and keep going whenever this happens?\n\n❯ 1. Switch automatically\n     Continue on the other model now\n  2. Stay\n     Stop here without switching\n  3. Type something.\n────────────────────────────────────────────────────────────\n  4. Chat about this\n\nEnter to select · ↑/↓ to navigate · Esc to cancel\n\n✻ Waiting for API response · will retry in 0s · check your network\n";
    fn record() -> Value {
        json!({"agent":"claude","run_id":"run","run_identity_version":1,"supervisor":{},
            "launch_dir":"/work/example","pane":"%1","pid":7,"process_start":"start"})
    }
    fn frame(screen: &str) -> Frame { native_frame::parse("claude", screen).unwrap() }
    fn facts(card: &Value) -> (Value, Value, Value, Value, Value, Value) {
        (card["source"].clone(), card["can_answer"].clone(), card["answer_transport"].clone(),
         card["answer_unavailable_reason"].clone(), card["tool_call_id"].clone(), card["agent_id"].clone())
    }

    #[test]
    fn the_security_notice_is_one_answerable_card_with_a_continue_option() {
        for (screen, expected_body) in [
            (NOTICE_2_1_346, "1. Claude can make mistakes.\nYou're responsible for Claude's actions and should always\nreview them, especially when running code.\n\n2. Due to prompt injection risks, only use it with code you trust\nLearn more: https://code.claude.com/docs/en/security"),
            // The 2.1.332 fixture prints no blank row between its two items.
            (NOTICE, "1. Claude can make mistakes.\nYou're responsible for Claude's actions and should always\nreview them, especially when running code.\n2. Due to prompt injection risks, only use it with code you trust\nLearn more: https://code.claude.com/docs/en/security"),
        ] {
            let card = card(&record(), &frame(screen), true).unwrap();
            assert_eq!(card["question_id"], format!("native-prompt:{}", string(&card, "question_hash")));
            assert_eq!(string(&card, "question_hash").len(), 64);
            assert_eq!(facts(&card), (json!(SOURCE), json!(true), json!("claude_tui"), json!(""), json!("native_prompt"), json!("main")));
            assert_eq!((card["created_at"].clone(), card["run_id"].clone()), (json!(0), json!("run")));
            let item = &card["questions"][0];
            assert_eq!((string(item, "id"), string(item, "header"), string(item, "question")),
                ("prompt", "Terminal", "Security notes:"));
            assert_eq!(item["options"], json!([{"id":"continue","label":"Continue"}]));
            assert_eq!((item["multi_select"].clone(), item["allow_other"].clone()), (json!(false), json!(false)));
            assert_eq!(string(item, "body"), format!("{expected_body}\n\nPress Enter to continue"));
            assert_eq!(detail(&card), "Claude is waiting for you to continue");
        }
    }
    #[test]
    fn a_choice_lists_the_native_options_in_screen_order() {
        let card = card(&record(), &frame(CUSTOM_KEY), true).unwrap();
        let item = &card["questions"][0];
        assert_eq!(string(item, "question"), "Detected a custom API key in your environment");
        assert_eq!(string(item, "body"), "ANTHROPIC_API_KEY: sk-ant-...ture-unapproved-0000\n\nDo you want to use this API key?");
        assert_eq!(item["options"], json!([{"id":"1","label":"Yes"},{"id":"2","label":"No (recommended)"}]));
        assert_eq!(facts(&card), (json!(SOURCE), json!(true), json!("claude_tui"), json!(""), json!("native_prompt"), json!("main")));
        assert_eq!(detail(&card), "Claude is waiting for your choice");
    }
    #[test]
    fn an_option_keeps_its_description_rows() {
        let item = &card(&record(), &frame(DIVIDED), true).unwrap()["questions"][0];
        assert_eq!(item["options"][0], json!({"id":"1","label":"Switch automatically","description":"Continue on the other model now"}));
        assert_eq!(item["options"][2], json!({"id":"3","label":"Type something."}));
    }
    #[test]
    fn a_frame_without_a_key_hint_is_answerable_by_convention() {
        let card = card(&record(), &frame(LOGIN), true).unwrap();
        assert_eq!((card["can_answer"].clone(), card["answer_transport"].clone()), (json!(true), json!("claude_tui")));
        let item = &card["questions"][0];
        assert_eq!(string(item, "question"), "Claude Code can be used with your Claude subscription or billed based on API");
        assert_eq!([string(&item["options"][0], "id"), string(&item["options"][2], "id")], ["1", "3"]);
    }
    #[test]
    fn a_frame_that_may_not_be_answered_here_is_the_same_card_read_only() {
        let picker = frame(PICKER);
        let read_only = card(&record(), &picker, true).unwrap();
        assert_eq!(facts(&read_only), (json!(SOURCE), json!(false), json!(""), json!("Answer this in Terminal."), json!("native_prompt"), json!("main")));
        assert_eq!([string(&read_only["questions"][0]["options"][0], "id"), string(&read_only["questions"][0]["options"][4], "id")], ["1", "5"]);
        assert_eq!(read_only["questions"][0]["options"][0]["label"], "Opus 4.8");
        // The same answerable notice, without a drivable terminal, and in a session that is not a fresh first message.
        let answerable = card(&record(), &frame(NOTICE), true).unwrap();
        let parked = card(&record(), &frame(NOTICE), false).unwrap();
        assert_eq!((facts(&parked), parked["questions"][0]["options"].clone()),
            ((json!(SOURCE), json!(false), json!(""), json!("Answer this in Terminal."), json!("native_prompt"), json!("main")), json!([])));
        assert_eq!(parked["question_hash"], answerable["question_hash"]);
        let mut resuming = record();
        resuming["startup_kind"] = json!("resume");
        assert_eq!(card(&resuming, &frame(NOTICE), true).unwrap()["can_answer"], json!(false));
        // A notice whose Enter does something else is read-only even with a drivable terminal.
        let settings = frame(&NOTICE.replace("Press Enter to continue", "Press Enter to open settings"));
        assert_eq!(card(&record(), &settings, true).unwrap()["can_answer"], json!(false));
    }
    #[test]
    fn the_hash_covers_the_run_binding_and_the_words() {
        let notice = card(&record(), &frame(NOTICE), true).unwrap();
        for (field, value) in [("run_id", json!("other")), ("pane", json!("%2")), ("pid", json!(8)),
            ("process_start", json!("later")), ("expected_id", json!("id")), ("conversation_id", json!("c1"))] {
            let mut other = record();
            other[field] = value;
            assert_ne!(card(&other, &frame(NOTICE), true).unwrap()["question_hash"], notice["question_hash"], "{field}");
        }
        assert_ne!(card(&record(), &frame(&NOTICE.replace("Learn more:", "Unrelated:")), true).unwrap()["question_hash"], notice["question_hash"]);
        assert_ne!(card(&record(), &frame(CUSTOM_KEY), true).unwrap()["question_hash"], notice["question_hash"]);
    }
    #[test]
    fn only_claude_before_a_conversation_gets_the_card() {
        let notice = frame(NOTICE);
        let mut codex = record();
        codex["agent"] = json!("codex");
        assert!(card(&codex, &notice, true).is_none());
        for (field, value) in [("conversation_id", json!("c1")), ("last_event_at", json!(1.)), ("error", json!("failed"))] {
            let mut other = record();
            other[field] = value;
            assert!(card(&other, &notice, true).is_none(), "{field}");
        }
        assert!(card(&record(), &frame(&format!("{NOTICE}{COMPOSER}")), true).is_none());
    }
}
```

In `tests/fixtures/claude-model-picker-2.1.327.txt` the fifth option's label is read from the screen; if it is not `Opus 4.8`, use the label the screen prints and say so in the ledger.

- [x] **Step 2: Run them to verify they fail**

Run: `cargo +1.100.1 test --locked --bin hgs native_prompt -- --test-threads=4`
Expected: the module does not compile (no `card`, no `detail`); then with empty stubs returning `None`, all 7 fail.

- [x] **Step 3: Implement**

```rust
//! The prompt an agent prints that no reviewed parser reads: one card with the
//! agent's own words and options, read from the pane by layout. Before the first
//! conversation only. The reviewed parsers keep precedence (`questions::collect`,
//! `startup_choice::current`); this card never answers itself.
```

- `card(record, frame, drivable)`: `None` unless the agent is `claude` and `startup_choice::eligible(record)`. `answerable` is `frame.answerable() && drivable && input::first_message_candidate(record)`. The hash is SHA-256 of the JSON text of `[run_id, conversation_id, pane, pid, process_start, expected_id, fingerprint]`. The item: question `frame.title`, or `Claude is waiting for a choice` when the frame has no title; body the body rows joined with `\n`, and for a notice the hint's row after a blank row (the last non-blank row of the frame's screen); options: an answerable notice `[{"id":"continue","label":"Continue"}]`, a choice `{"id": n, "label", "description"?}` with `description` the description rows joined with `\n` when there are any, a read-only notice none. `can_answer`, `answer_transport` (`claude_tui` or `""`) and `answer_unavailable_reason` (`""` or `Answer this in Terminal.`) follow `answerable`.
- `at(record, screen)`: `native_frame::parse("claude", screen)` then `card(.., input::checked_terminal(record, false).is_ok())`.
- `detail(question)`: `Claude is waiting for your choice` when the item lists more than one option, else `Claude is waiting for you to continue`.

The notice's hint row: the frame keeps the hint's bindings, not its row. Give `Frame` one more field for it — `hint_row: Option<String>`, the hint's rows joined with one space, trimmed — filled by `claude::parse` in the first plan's module (a five-line change there; its `Shape` does not compare it).

- [x] **Step 4: Run them to verify they pass**

Run: `cargo +1.100.1 test --locked --bin hgs native_prompt -- --test-threads=4 && cargo +1.100.1 test --locked --bin hgs native_frame -- --test-threads=4`
Expected: `7 passed` and `35 passed`, no failure.

- [x] **Step 5: Commit**

```bash
git add src/state/native_prompt.rs src/state/mod.rs src/state/startup_choice.rs src/state/native_frame
git commit -m "Turn a native frame into the universal card"
```

---

### Task 3: The scripted harness

**Files:**
- Create: `tests/test_native_prompt.py`

**Interfaces:**
- Consumes: `test_input.InputTransport` (private socket, record, `script`, `tmux`, `wait_for`, `received`), `test_questions.Questions` (`inspect`, `answer`), the fixtures of Task 1.
- Produces: `PromptFixture` with `show(name, marker)`, `show_text(text, marker)`, `card()`, `payload(option)` and `payload_for(card, option)`; the test classes `UniversalCard` and `UniversalAnswer`.

- [x] **Step 1: Write the fixture and the tests**

```python
#!/usr/bin/env python3
"""A prompt no reviewed parser reads, on a private tmux socket with a scripted Claude TUI.

This is not official Claude compatibility evidence: the agent below draws committed
frames and moves the marker itself. The official notice is in
tests/test_claude_notice_native.py.
"""
import os
import signal
import unittest
import uuid
from pathlib import Path

import test_input as fixtures
import test_questions as question_fixtures

FAKE = fixtures.SIGNAL_SAFE_READ + r'''
import os, pathlib, re, signal, sys, termios, tty
root = pathlib.Path(os.environ['INPUT_FIXTURE'])
fd = sys.stdin.fileno()
original = termios.tcgetattr(fd)
tty.setraw(fd)
COMPOSER = '─' * 40 + '\n❯\u00a0\n' + '─' * 40 + '\n  ? for shortcuts\n'
selected = None

def screen():
    if (root / 'raw-screen').exists():
        return (root / 'raw-screen').read_text()
    name = (root / 'screen').read_text().strip() if (root / 'screen').exists() else 'claude-security-notes-2.1.346-80x24.txt'
    return COMPOSER if name == 'composer' else pathlib.Path(os.environ['PROMPT_FIXTURES'], name).read_text()

def rows_of(value):
    rows = value.replace('\r\n', '\n').split('\n')
    while rows and not rows[-1].strip():
        rows.pop()
    return rows

def indent(row):
    return len(row) - len(row.lstrip(' '))

def marked(row):
    return row.lstrip(' ').startswith('❯ ')

def label(row):
    return re.sub(r'^ *(❯ )?([0-9]{1,2}[.)] )?', '', row).strip()

def options(rows):
    # The option rows of a frame that has a marker: its numbered rows, or else
    # the rows that start at the marker's label column in the group around it.
    found = [i for i, row in enumerate(rows) if marked(row)]
    if not found:
        return []
    numbered = [i for i, row in enumerate(rows) if re.match(r'^ *(❯ )?[0-9]{1,2}[.)] ', row)]
    if numbered:
        return numbered
    column = indent(rows[found[0]]) + 2
    first = found[0]
    while first > 0 and rows[first - 1].strip() and indent(rows[first - 1]) >= column:
        first -= 1
    last = found[0]
    while last + 1 < len(rows) and rows[last + 1].strip() and indent(rows[last + 1]) >= column:
        last += 1
    return [i for i in range(first, last + 1) if indent(rows[i]) + (2 if marked(rows[i]) else 0) == column]

def render(*_):
    global selected
    rows = rows_of(screen())
    found = options(rows)
    if (root / 'selection').exists():
        selected = int((root / 'selection').read_text())
        (root / 'selection').unlink()
    if not found:
        selected = None
    else:
        if selected is None:
            selected = next((n for n, i in enumerate(found) if marked(rows[i])), 0)
        selected = max(0, min(selected, len(found) - 1))
        for n, i in enumerate(found):
            if n == selected and not marked(rows[i]):
                rows[i] = ' ' * (indent(rows[i]) - 2) + '❯ ' + rows[i].lstrip(' ')
            if n != selected and marked(rows[i]):
                rows[i] = ' ' * indent(rows[i]) + '  ' + rows[i].lstrip(' ')[2:]
    os.write(1, ('\x1b[?2004h\x1b[2J\x1b[H' + '\r\n'.join(rows)).encode())

signal.signal(signal.SIGUSR1, render)
render()
(root / 'agent-pid').write_text(str(os.getpid()))
try:
    while True:
        value = os.read(fd, 4096)
        if not value:
            break
        with (root / 'received').open('ab') as log:
            log.write(value)
        count = len(options(rows_of(screen())))
        if value in (b'\x1b[A', b'\x1bOA'):
            selected = max(0, (selected or 0) - 1)
            render()
        elif value in (b'\x1b[B', b'\x1bOB'):
            selected = min(count - 1, (selected or 0) + 1)
            render()
        elif value == b'\r':
            rows = rows_of(screen())
            found = options(rows)
            (root / 'submitted').write_text(label(rows[found[selected]]) if found and selected is not None else 'continue')
            if (root / 'exit-on-enter').exists():
                break
            if not (root / 'hold-dialog').exists():
                (root / 'raw-screen').unlink(missing_ok=True)
                (root / 'screen').write_text((root / 'next').read_text().strip() if (root / 'next').exists() else 'composer')
                selected = None
            render()
finally:
    termios.tcsetattr(fd, termios.TCSANOW, original)
'''
NOTICE = 'claude-security-notes-2.1.346-80x24.txt'
CUSTOM_KEY = 'claude-custom-key-2.1.346-80x24.txt'
```

The release in these names, in the fake's default screen and in the `show(...)` calls is the one Task 1 captured from.

```python
class PromptFixture(unittest.TestCase):
    """A private terminal drawing one committed Claude frame, from `screen`."""
    script = fixtures.InputTransport.script
    tmux = fixtures.InputTransport.tmux
    wait_for = fixtures.InputTransport.wait_for
    received = fixtures.InputTransport.received
    write_record = fixtures.InputTransport.write_record
    tearDown = fixtures.InputTransport.tearDown
    inspect = question_fixtures.Questions.inspect
    answer = question_fixtures.Questions.answer

    def setUp(self):
        fixtures_dir = str(Path(__file__).parent / 'fixtures')
        os.environ['PROMPT_FIXTURES'] = fixtures_dir
        self.addCleanup(lambda: os.environ.pop('PROMPT_FIXTURES', None))
        original = fixtures.FAKE_AGENT
        try:
            fixtures.FAKE_AGENT = FAKE
            fixtures.InputTransport.setUp(self)
        finally:
            fixtures.FAKE_AGENT = original
        self.conversation_id = ''
        self.record.update(agent='claude', run_identity_version=1, supervisor={},
                           conversation_id=None, launch_dir='/work/example',
                           phase='unknown', activity='unknown', last_event_at=0)
        self.write_record()
        self.fixtures = Path(fixtures_dir)

    def frame(self, name):
        return (self.fixtures / name).read_text()

    def show(self, name, marker):
        (self.root / 'raw-screen').unlink(missing_ok=True)
        (self.root / 'screen').write_text(name)
        os.kill(self.record['pid'], signal.SIGUSR1)
        self.wait_for(lambda: marker in self.tmux('capture-pane', '-p', '-t', self.pane))

    def show_text(self, text, marker):
        (self.root / 'raw-screen').write_text(text)
        os.kill(self.record['pid'], signal.SIGUSR1)
        self.wait_for(lambda: marker in self.tmux('capture-pane', '-p', '-t', self.pane))

    def card(self):
        cards = self.inspect()['pending_questions']
        self.assertEqual(len(cards), 1, cards)
        return cards[0]

    def payload(self, option, card=None, **updates):
        card = card or self.card()
        payload = dict(request_id=str(uuid.uuid4()), expected_run_id=self.run_id,
                       expected_conversation_id='', question_id=card['question_id'],
                       expected_question_hash=card['question_hash'],
                       answers=[dict(question_id='prompt', selected_option_ids=[option], text='')])
        payload.update(updates)
        return payload


class UniversalCard(PromptFixture):
    def test_the_notice_is_one_answerable_card_and_the_first_message_waits(self):
        card = self.card()
        item, = card['questions']
        self.assertEqual((card['source'], card['can_answer'], card['answer_transport'], card['tool_call_id']),
                         ('native_prompt', True, 'claude_tui', 'native_prompt'))
        self.assertEqual(card['question_id'], 'native-prompt:' + card['question_hash'])
        self.assertEqual((item['id'], item['header'], item['question'], item['options']),
                         ('prompt', 'Terminal', 'Security notes:', [dict(id='continue', label='Continue')]))
        self.assertEqual(item['body'], "1. Claude can make mistakes.\nYou're responsible for Claude's actions and should always\n"
                         'review them, especially when running code.\n\n2. Due to prompt injection risks, only use it with code you trust\n'
                         'Learn more: https://code.claude.com/docs/en/security\n\nPress Enter to continue')
        state = self.inspect()
        self.assertEqual((state['phase'], state['attention_id'], state['first_message_can_send']), ('input', card['question_id'], False))
        self.assertEqual(state['status_detail'], 'Claude is waiting for you to continue')
        # The first message waits for the prompt.
        fixtures.InputTransport.send(self, fixtures.InputTransport.payload(self), success=False)
        self.assertEqual(self.received(), b'')

    def test_a_frame_without_a_hint_is_one_answerable_card(self):
        self.show('claude-login-chooser-2.1.346-80x24.txt', 'Select login method:')
        card = self.card()
        item, = card['questions']
        self.assertEqual((card['source'], card['can_answer'], item['question']),
                         ('native_prompt', True, 'Claude Code can be used with your Claude subscription or billed based on API'))
        self.assertEqual(item['body'], 'usage through your Console account.\n\nSelect login method:')
        self.assertEqual(item['options'], [
            dict(id='1', label='Claude account with subscription · Individual, Team, or Enterprise'),
            dict(id='2', label='Anthropic Console account · API usage billing'),
            dict(id='3', label='3rd-party platform · Bedrock, Microsoft Foundry, Google Vertex AI')])
        self.assertEqual(self.inspect()['status_detail'], 'Claude is waiting for your choice')

    def test_a_divided_list_is_read_only_and_gets_no_key(self):
        self.show('claude-model-picker-2.1.327.txt', 'Select model')
        card = self.card()
        item, = card['questions']
        self.assertEqual((card['source'], card['can_answer'], card['answer_transport'], card['answer_unavailable_reason']),
                         ('native_prompt', False, '', 'Answer this in Terminal.'))
        self.assertEqual([option['id'] for option in item['options']], ['1', '2', '3', '4', '5'])
        self.assertIn('waiting for your choice', self.inspect()['status_detail'])
        self.answer(self.payload('3'), success=False)
        self.assertEqual(self.received(), b'')

    def test_the_reviewed_cards_keep_precedence(self):
        self.show('claude-folder-trust-2.1.346-80x24.txt', 'Accessing workspace:')
        self.assertEqual((self.card()['source'], self.card()['can_answer']), ('claude_folder_trust', True))
        self.show('claude-theme-first-run.txt', 'Choose the text style')
        self.assertEqual((self.card()['source'], self.card()['can_answer']), ('startup_terminal_choice', False))


class UniversalAnswer(PromptFixture):
    def test_the_notice_is_answered_with_one_enter_and_the_next_prompt_follows(self):
        card = self.card()
        (self.root / 'next').write_text(CUSTOM_KEY)
        receipt = self.answer(self.payload('continue', card))
        self.assertEqual((receipt['status'], receipt['transport'], receipt['question_id']), ('answered', 'claude_tui', card['question_id']))
        self.assertEqual((self.received(), (self.root / 'submitted').read_text()), (b'\r', 'continue'))
        following = self.card()
        self.assertEqual((following['source'], following['questions'][0]['question']),
                         ('native_prompt', 'Detected a custom API key in your environment'))
        self.assertNotEqual(following['question_id'], card['question_id'])
        # The first answer's receipt never reaches the second card.
        self.assertEqual(self.answer(self.payload('continue', card)), receipt)
        self.assertEqual(self.received(), b'\r')

    def test_a_frame_without_a_hint_is_answered_with_one_arrow_and_one_enter(self):
        self.show_text(self.frame(CUSTOM_KEY).replace('  enter to confirm · esc to cancel', ''), 'custom API key')
        self.assertEqual(self.inspect()['pending_questions'][0]['can_answer'], True)
        receipt = self.answer(self.payload('1'))
        self.assertEqual(receipt['status'], 'answered')
        self.assertEqual((self.received(), (self.root / 'submitted').read_text()), (b'\x1b[A\r', 'Yes'))
        self.assertEqual(self.inspect()['pending_questions'], [])
        self.assertTrue(self.inspect()['first_message_can_send'])

    def test_the_highlight_on_screen_decides_the_keys(self):
        self.show(CUSTOM_KEY, 'custom API key')
        self.assertEqual(self.answer(self.payload('2'))['status'], 'answered')
        self.assertEqual((self.received(), (self.root / 'submitted').read_text()), (b'\r', 'No (recommended)'))

    def test_a_rewrapped_frame_with_a_status_row_is_the_same_prompt(self):
        card = self.card()
        rewrapped = self.frame(NOTICE).replace('especially when running code.', 'especially when\n   running code.').rstrip('\n') + '\n\n\n Retry in 4s 12:03:02\n'
        self.show_text(rewrapped, 'Retry in 4s')
        self.assertEqual(self.card()['question_id'], card['question_id'])
        self.assertEqual(self.answer(self.payload('continue', card))['status'], 'answered')
        self.assertEqual(self.received(), b'\r')

    def test_a_changed_frame_sends_nothing(self):
        card = self.card()
        self.show_text(self.frame(NOTICE).replace('Learn more:', 'Unrelated:'), 'Unrelated:')
        self.assertNotEqual(self.card()['question_id'], card['question_id'])
        self.assertIn('prompt changed; nothing was sent', self.answer(self.payload('continue', card), success=False))
        self.assertEqual(self.received(), b'')

    def test_a_prompt_that_closes_before_the_keys_sends_nothing(self):
        card = self.card()
        self.show('composer', '? for shortcuts')
        self.answer(self.payload('continue', card), success=False)
        self.assertEqual(self.received(), b'')

    def test_an_enter_the_agent_does_not_take_is_uncertain_and_never_replayed(self):
        (self.root / 'hold-dialog').touch()
        payload = self.payload('continue')
        self.assertIn('delivery uncertain', self.answer(payload, success=False))
        self.assertEqual(self.received(), b'\r')
        self.assertIn('delivery uncertain', self.answer(payload, success=False))
        self.assertEqual(self.received(), b'\r')
        self.assertTrue(self.card()['can_answer'])

    def test_the_agent_exiting_after_enter_is_delivered(self):
        (self.root / 'exit-on-enter').touch()
        self.assertEqual(self.answer(self.payload('continue'))['status'], 'answered')
        self.assertEqual(self.received(), b'\r')
```

- [x] **Step 2: Run to verify they fail**

Run (from `tests/`, after `cargo +1.100.1 build --locked`): `env -u HGS_SESSION -u HGS_RUN_ID HGS_TEST_BIN=$PWD/../target/debug/hgs python3 -m unittest -v test_native_prompt 2>&1 | tail -60`
Expected: every test fails or errors on the card (`startup_terminal_choice`, read-only, or no card for the frames without a hint); `self.received()` is `b''` throughout: nothing is sent by a tree without the feature.

- [x] **Step 3: Commit the harness with its failing tests**

```bash
git add tests/test_native_prompt.py
git commit -m "Describe the universal card and its answer in the scripted harness"
```

---

### Task 4: The last producer

**Files:**
- Modify: `src/state/startup_choice.rs` (`current`, `recognized`, `detail`; the security-notice special case goes)
- Modify: `src/state/kimi_tui_choice.rs` (`identity` is split: `identity_record` and `identity`)
- Modify: `src/state/parent_link.rs` (`PERSON_ONLY_QUESTIONS`)
- Modify: `src/desktop/question_route/tests.rs` (`CLASSES`)
- Test: `src/state/startup_choice.rs` (its `tests` module), `tests/test_native_prompt.py` (`UniversalCard`)

This task only shows the card. `hgs answer` keeps refusing the source (`this question has no native response identity; open Terminal`) until Task 5 adds the answer path in one commit: no intermediate tree can reach a read-only card.

**Interfaces:**
- Consumes: Task 2 (`native_prompt::at`, `native_prompt::detail`).
- Produces: `pub(super) fn identity_record(original: &Value) -> Result<Value>` in `kimi_tui_choice` — everything `identity` checks except `input::checked_terminal`; `identity` calls it and then the terminal check. Tasks 2's callers are unchanged.

- [x] **Step 1: Write the unit test that guards recognition**

```rust
#[test]
fn a_claude_prompt_is_recognized_by_its_layout() {
    let notice = include_str!("../../tests/fixtures/claude-security-notes-2.1.346-80x24.txt");
    let custom = include_str!("../../tests/fixtures/claude-custom-key-2.1.346-80x24.txt");
    let login = include_str!("../../tests/fixtures/claude-login-chooser-2.1.346-80x24.txt");
    let rule = "─".repeat(40);
    assert!(recognized(notice) && recognized(custom) && recognized(login) && recognized(CLAUDE_TRUST));
    assert!(!recognized(&format!("{notice}\n{rule}\n❯\u{a0}\n{rule}\n  ? for shortcuts\n")));
    assert!(!recognized(include_str!("../../tests/fixtures/claude-theme-first-run.txt")));
}
```

`recognized` is compiled on Linux and macOS only (`#[cfg(any(target_os = "linux", target_os = "macos"))]`): put the test under the same `cfg`.

- [x] **Step 2: Run it**

Run: `cargo +1.100.1 test --locked --bin hgs startup_choice -- --test-threads=4`
Expected: it passes on today's tree too. It is a guard, not the red test: it must keep passing after Step 3 deletes the notice special case, which is what proves that the layout loses no recognition. The red tests of this task are the four `UniversalCard` tests of the harness (Task 3, Step 2).

- [x] **Step 3: Implement**

- `kimi_tui_choice.rs`: move the body of `identity` up to the terminal check into `pub(super) fn identity_record(original: &Value) -> Result<Value>`; `identity` becomes `identity_record(original).and_then(|record| input::checked_terminal(&record, false).map(|()| record))`.
- `startup_choice.rs`:
  - Delete `CLAUDE_SECURITY_TITLE`, `CLAUDE_SECURITY_BODY`, `CLAUDE_SECURITY_FOOTER`, `CLAUDE_SECURITY_NOTICE` and `claude_security_notice`.
  - `recognized(screen)`: `parse(screen).is_some() || native_frame::parse("claude", screen).is_some()`.
  - `current(record)`: after `eligible` and `driven`, a Claude session reads its screen through `kimi_tui_choice::identity_record`: a panel is shown even while the agent does not own its terminal, and only the answer needs that. The theme card comes first and keeps its own requirement of a drivable terminal (`kimi_tui_choice::identity(&record).ok().map(|()| theme)`); then `native_prompt::at(&record, &screen)`. Other agents keep the existing path and `card(&record, &parse(&screen)?)`.
  - `detail(record, question)`: `native_prompt::detail(question)` for the `native_prompt` source, before the other arms.
- `parent_link.rs`: `PERSON_ONLY_QUESTIONS: [&str; 6]` gains `"native-prompt:"`.
- `question_route/tests.rs`: `("native_prompt", NativePrompt)` in `CLASSES`.

- [x] **Step 4: Run the unit tests and the card tests**

Run: `cargo +1.100.1 build --locked && cargo +1.100.1 test --locked --bin hgs startup_choice -- --test-threads=4`, then from `tests/`: `env -u HGS_SESSION -u HGS_RUN_ID HGS_TEST_BIN=$PWD/../target/debug/hgs python3 -m unittest -v test_native_prompt.UniversalCard`
Expected: the unit test passes; `Ran 4 tests … OK`. `hgs answer` still refuses the read-only card in `test_a_divided_list…`, by the source.

- [x] **Step 5: Commit**

```bash
git add src/state/startup_choice.rs src/state/kimi_tui_choice.rs src/state/parent_link.rs src/desktop/question_route/tests.rs
git commit -m "Show a Claude prompt no reviewed parser reads as the universal card"
```

---

### Task 5: Answering

**Files:**
- Modify: `src/state/kimi_tui_choice.rs` (one entry point)
- Modify: `src/state/native_prompt.rs` (`available`, `snapshot`, `answer`, `acknowledged`)
- Modify: `src/state/questions.rs` (the dispatch allowlist, the availability chain, the answer chain, the `tui_choice` list)
- Test: `tests/test_native_prompt.py` (`UniversalAnswer`, and one assertion of `UniversalCard`)

**Interfaces:**
- Consumes: `kimi_tui_choice::navigate` (private), `CLAUDE_CONFIRMATION_GUARD`, `identity`, `capture`; Task 2 (`hash`).
- Produces:
  - `pub(super) fn answer_frame(record, question, chosen, option_count, parse, acknowledged) -> Result<()>` in `kimi_tui_choice`
  - `pub(super) fn available(record: &Value, question: &Value) -> Result<()>` and `pub(super) fn answer(record: &Value, question: &Value, answers: &Value) -> Result<()>` in `native_prompt`

- [x] **Step 1: Tighten the read-only refusal and see the answer tests fail**

In `tests/test_native_prompt.py`, `test_a_divided_list_is_read_only_and_gets_no_key`: `refusal = self.answer(self.payload('3'), success=False)` and `self.assertIn('read-only', refusal)` (the helper returns the command's stderr).

Run (from `tests/`): `env -u HGS_SESSION -u HGS_RUN_ID HGS_TEST_BIN=$PWD/../target/debug/hgs python3 -m unittest -v test_native_prompt 2>&1 | tail -40`
Expected: the 8 `UniversalAnswer` tests fail and `test_a_divided_list…` fails on `'read-only'`: every refusal reads `this question has no native response identity; open Terminal`. `self.received()` is `b''` in each: nothing is sent by a tree without the answer path.

- [x] **Step 2: Implement**

- `kimi_tui_choice::answer_frame` calls `navigate` with: confirmation guard `CLAUDE_CONFIRMATION_GUARD`, `expect_exit` true (the agent may exit after Enter, and the drivable state may settle until the two-second deadline), `queued` true (the next prompt acknowledges the answered one), no navigation settle, no handoff.
- `native_prompt.rs`:
  - `snapshot(record, screen) -> Option<(Value, usize)>`: a frame that `answerable()`; its hash and the marked option (`0` for a notice).
  - `available(record, question)`: `kimi_tui_choice::identity(record)?`, capture, parse. The frame's hash equal to the card's and `answerable()` → `Ok(())`; equal and not answerable → `Err("This prompt is read-only; answer it in Terminal")`; anything else → `Err("The agent's prompt changed; nothing was sent")`.
  - `answer(record, question, answers)`: `chosen` is 0 for `continue`, else the option id minus one; `option_count` is the number of the card's options; `acknowledged(screen)` is `!screen.trim().is_empty()`.
- `questions.rs`: `"native_prompt"` in the dispatch allowlist and in the `tui_choice` list; `native_prompt::available` in the availability chain; `native_prompt::answer` in the answer chain.

- [x] **Step 3: Run the whole harness**

Run (from `tests/`, after `cargo +1.100.1 build --locked`): `env -u HGS_SESSION -u HGS_RUN_ID HGS_TEST_BIN=$PWD/../target/debug/hgs python3 -m unittest -v test_native_prompt 2>&1 | tail -40`
Expected: `Ran 12 tests … OK`.

- [x] **Step 4: Commit**

```bash
git add src/state/kimi_tui_choice.rs src/state/native_prompt.rs src/state/questions.rs tests/test_native_prompt.py
git commit -m "Answer the universal card with the native choice engine"
```

---

### Task 6: The scripted neighbours and the CI harness

**Files:**
- Modify: `tests/test_claude_theme.py` (the two security-notice tests)
- Modify: `tests/test_claude_trust.py` (two tests of `FolderTrust`)
- Modify: `tests/test_questions.py` (`terminal_only` is deleted with its last use)
- Modify: `tests/test_agent_hint_native.py` (`startup_answer`, `readonly_startup_frame`)
- Modify: `tests/test_agent_hint_controls.py` (tests of the two functions)
- Test: `tests/test_native_prompt.py` (one more test)

- [x] **Step 1: Write the failing tests**

`tests/test_native_prompt.py`:

```python
class HintContract(PromptFixture):
    def test_the_hint_contract_harness_answers_the_notice_and_waits_on_a_read_only_frame(self):
        import test_agent_hint_native as hint
        record = dict(agent='claude', conversation_id=None, run_id=self.run_id)
        card = self.card()
        key, answered, answer = hint.startup_answer(self.inspect(), record, set())
        self.assertEqual(key, (self.run_id, card['question_id'], card['question_hash']))
        self.assertEqual((answered['source'], answer), ('native_prompt', dict(question_id='prompt', selected_option_ids=['continue'], text='')))
        self.show('claude-model-picker-2.1.327.txt', 'Select model')
        self.assertIsNone(hint.startup_answer(self.inspect(), record, set()))
        # A universal choice the harness does not know is never answered.
        self.show(CUSTOM_KEY, 'custom API key')
        with self.assertRaises(AssertionError):
            hint.startup_answer(self.inspect(), record, set())
```

`tests/test_agent_hint_controls.py`, next to `test_changed_readonly_identity_and_schema_are_refused`:

```python
    def test_the_harness_answers_the_universal_notice_only_by_its_exact_shape(self):
        def notice(**changes):
            item = dict(source='native_prompt', question_id='native-prompt:' + 'e' * 64, question_hash='e' * 64,
                        can_answer=True, answer_transport='claude_tui', tool_call_id='native_prompt', run_id='run',
                        agent_id='main', conversation_id=None, answer_unavailable_reason='',
                        questions=[dict(id='prompt', header='Terminal', question='Security notes:', body='Notes',
                                        multi_select=False, allow_other=False, options=[dict(id='continue', label='Continue')])])
            item.update(changes)
            return item
        binding = dict(run_id='run', agent='claude', conversation_id=None)
        selected = fixture.startup_answer(state(notice()), binding, set())
        self.assertEqual(selected[2], dict(question_id='prompt', selected_option_ids=['continue'], text=''))
        for change in ('agent', 'transport', 'tool', 'item', 'header', 'title', 'option', 'second option', 'labels'):
            item = notice()
            questions = item['questions']
            if change == 'agent': binding = dict(binding, agent='codex')
            if change == 'transport': item['answer_transport'] = ''
            if change == 'tool': item['tool_call_id'] = ''
            if change == 'item': questions[0]['id'] = 'terminal'
            if change == 'header': questions[0]['header'] = 'Claude Code'
            if change == 'title': questions[0]['question'] = 'Welcome to Claude Code'
            if change == 'option': questions[0]['options'] = [dict(id='1', label='Continue')]
            if change == 'second option': questions[0]['options'].append(dict(id='1', label='Open settings'))
            if change == 'labels': questions[0]['options'] = [dict(id='continue', label='Proceed')]
            with self.subTest(change=change), self.assertRaises(AssertionError):
                fixture.startup_answer(state(item), binding, set())
            binding = dict(run_id='run', agent='claude', conversation_id=None)

    def universal_frame(self, **changes):
        item = dict(source='native_prompt', question_id='native-prompt:' + 'e' * 64, question_hash='e' * 64,
                    can_answer=False, answer_transport='', tool_call_id='native_prompt', run_id='run', agent_id='main',
                    conversation_id=None, answer_unavailable_reason='Answer this in Terminal.',
                    questions=[dict(id='prompt', header='Terminal', question='Select model', body='Your pick is the default.',
                                    multi_select=False, allow_other=False,
                                    options=[dict(id='1', label='Opus'), dict(id='2', label='Sonnet', description='Fast')])])
        item.update(changes)
        return item

    def test_a_read_only_universal_card_waits_on_its_words_and_options(self):
        binding = dict(run_id='run', agent='claude', conversation_id=None)
        for change in ('count', 'title', 'option'):
            item = self.universal_frame()
            if change == 'count': item['questions'][0]['body'] = 'Your pick is the default for 14 sessions.'
            if change == 'title': item['questions'][0]['question'] = 'Accessing workspace:'
            if change == 'option': item['questions'][0]['options'][1] = dict(id='2', label='Unknown native option')
            attempted = set()
            with self.subTest(change=change):
                self.assertIsNone(fixture.startup_answer(state(item), binding, attempted))
                self.assertEqual(attempted, set())

    def test_a_changed_read_only_universal_identity_or_schema_is_refused(self):
        for change in ('answerable', 'transport', 'reason', 'agent', 'conversation', 'source', 'question-id', 'tool',
                       'main', 'body-bound', 'empty-title', 'option-bound', 'option-schema', 'unknown-field'):
            item = self.universal_frame()
            binding = dict(run_id='run', agent='claude', conversation_id=None)
            if change == 'answerable': item['can_answer'] = True
            if change == 'transport': item['answer_transport'] = 'claude_tui'
            if change == 'reason': item['answer_unavailable_reason'] = ''
            if change == 'agent': binding = dict(binding, agent='codex')
            if change == 'conversation': item['conversation_id'] = 'other'
            if change == 'source': item['source'] = 'startup_terminal_choice'
            if change == 'question-id': item['question_id'] = 'native-prompt:foreign'
            if change == 'tool': item['tool_call_id'] = ''
            if change == 'main': item['agent_id'] = 'child'
            if change == 'body-bound': item['questions'][0]['body'] = 'x' * 32769
            if change == 'empty-title': item['questions'][0]['question'] = ''
            if change == 'option-bound': item['questions'][0]['options'] *= 9
            if change == 'option-schema': item['questions'][0]['options'][1] = dict(id='2', label='Sonnet', description=7)
            if change == 'unknown-field': item['questions'][0]['unknown'] = {'unbounded': []}
            with self.subTest(change=change), self.assertRaises(AssertionError):
                fixture.startup_answer(state(item), binding, set())
```

`tests/test_claude_theme.py`: replace the two notice tests.

```python
    def test_security_notes_fit_the_default_compact_terminal_without_art(self):
        screen = (test_pause.REPO/'tests/fixtures/claude-security-notes-first-run.txt').read_text()
        header, _, rest = screen.partition('\n')
        compact = header + '\n\n Security notes:' + rest.split(' Security notes:', 1)[1]
        (self.root/'theme-screen').write_text(compact)
        record = self.launch('compact-security-notes')
        card, = json.loads(self.hgs('inspect', self.name))['pending_questions']
        self.assertEqual((card['source'], card['can_answer'], card['run_id']), ('native_prompt', True, record['run_id']))
        self.assertEqual(card['questions'][0]['question'], 'Security notes:')
        self.assertFalse(json.loads(self.hgs('inspect', self.name))['first_message_can_send'])
        self.assertEqual(self.received(), b'')

    def test_the_security_notice_is_one_card_until_the_live_screen_advances(self):
        screen = (test_pause.REPO/'tests/fixtures/claude-security-notes-first-run.txt').read_text()
        (self.root/'theme-screen').write_text(screen)
        record = self.launch('security-notes', height=40)

        def inspect():
            return json.loads(self.hgs('inspect', self.name))

        def repaint(frame, marker):
            (self.root/'theme-screen').write_text(frame)
            os.kill(record['pid'], signal.SIGUSR1)
            self.wait(lambda: marker in subprocess.check_output(
                [test_pause.TMUX, '-S', self.socket, 'capture-pane', '-p', '-t', record['pane']],
                env=self.env, text=True, timeout=5))

        def notice(state):
            return [card for card in state['pending_questions'] if card['questions'][0]['question'] == 'Security notes:']

        first = inspect()
        card, = notice(first)
        self.assertEqual(card['run_id'], record['run_id'])
        self.assertEqual((card['source'], card['can_answer'], card['answer_transport'], card['question_id']),
                         ('native_prompt', True, 'claude_tui', 'native-prompt:' + card['question_hash']))
        self.assertEqual(card['questions'][0]['options'], [dict(id='continue', label='Continue')])
        self.assertEqual((first['phase'], first['attention_id']), ('input', card['question_id']))
        self.assertFalse(first['first_message_can_send'])

        # Repaint artwork and wrap the same words at a different column: one card.
        redraw = screen.replace('█████▓▓░', '░░░░░░').replace('only use it with code you trust', 'only use it with\n    code you trust')
        repaint(redraw, '\n    code you trust')
        again, = notice(inspect())
        self.assertEqual((again['question_id'], again['question_hash'], again['can_answer']), (card['question_id'], card['question_hash'], True))
        self.assertIn('only use it with\n    code you trust', again['questions'][0]['body'])

        # Lookalikes: the notice inside a log, a changed word, another Enter action, a login page.
        repaint('Previous terminal output:\n'+screen, 'Previous terminal output:')
        self.assertEqual(notice(inspect()), [])
        repaint(screen.replace('Learn more:', 'Unrelated:'), 'Unrelated:')
        other, = notice(inspect())
        self.assertNotEqual(other['question_hash'], card['question_hash'])
        repaint(screen.replace('Press Enter to continue', 'Press Enter to open settings'), 'open settings')
        settings, = notice(inspect())
        self.assertEqual((settings['can_answer'], settings['questions'][0]['options']), (False, []))
        repaint('Welcome to Claude Code v2.1.332\n\nSelect login method:\n\n❯ 1. Claude account\n  2. Anthropic Console', 'Select login method:')
        self.assertEqual(notice(inspect()), [])

        # The notice can remain visible above a real empty composer: no card, and Ready.
        rule = '─' * 60
        # The composer's marker is followed by U+00A0, as Claude prints it.
        composer = f'\n{rule}\n❯\u00a0\n{rule}\n  ? for shortcuts\x1b[2A\x1b[3G'
        repaint(screen+composer, '? for shortcuts')
        after = inspect()
        self.assertEqual(notice(after), [])
        self.assertTrue(after['first_message_can_send'], after.get('first_message_reason'))
        self.assertEqual(self.received(), b'')
        self.assertEqual(self.claims(), [])
```

`tests/test_claude_trust.py`: replace two tests of `FolderTrust`.

```python
    def test_unrelated_output_above_the_trust_panel_is_one_answerable_universal_card(self):
        self.tmux('resize-window','-t','='+self.name+':','-x','120','-y','50')
        prefix='Bitwarden master password:\nunlock: SOPS_AGE_KEY loaded for this session.\nrun_claude: secrets unlocked → launching claude\nUnrelated command output\n'
        self.redraw('prelude',prefix,'Unrelated command output')
        state=self.inspect();card=state['pending_questions'][0]
        self.assertEqual((card['source'],card['can_answer'],state['phase']),('native_prompt',True,'input'))
        body=card['questions'][0]['body']
        self.assertIn('17 tool permissions',body)
        self.assertNotIn('Unrelated',body);self.assertNotIn('SOPS_AGE_KEY',body)
        self.assertEqual([o['id'] for o in card['questions'][0]['options']],['1','2'])
        self.assertEqual(self.received(),b'')
        receipt=self.answer(self.payload_for(card,2))
        self.assertEqual(receipt['status'],'answered')
        self.assertEqual((self.root/'submitted').read_text(),'Yes, I trust this folder')
        self.assertEqual(self.received(),b'\r')

    def test_a_panel_for_another_folder_is_a_universal_card_the_stale_answer_does_not_reach(self):
        stale=self.card
        self.answer(self.payload(expected_run_id='other'),success=False)
        self.redraw('folder','/other/folder','/other/folder')
        state=self.inspect();card=state['pending_questions'][0]
        self.assertEqual((card['source'],card['question_id']),('native_prompt','native-prompt:'+card['question_hash']))
        self.assertNotEqual(card['question_id'],stale['question_id'])
        self.assertIn('/other/folder',card['questions'][0]['body'])
        self.answer(self.payload(),success=False)
        self.assertEqual(self.received(),b'')
        self.assertEqual(self.answer(self.payload_for(card,2))['status'],'answered')
        self.assertEqual(self.received(),b'\r')
```

`payload_for(card, n)` on `TrustFixture` answers the universal card: `answers=[dict(question_id='prompt', selected_option_ids=[str(n)], text='')]` with that card's id and hash.

- [x] **Step 2: Run to verify they fail**

Run (from `tests/`): `env -u HGS_SESSION -u HGS_RUN_ID HGS_TEST_BIN=$PWD/../target/debug/hgs python3 -m unittest test_agent_hint_controls test_claude_theme test_claude_trust test_native_prompt 2>&1 | tail -40`
Expected: the three new `test_agent_hint_controls` tests fail (`unrecognized startup consent`, or a raised refusal where the harness should wait); `test_the_hint_contract_harness…` fails the same way; the rewritten theme and trust tests pass where the card is concerned (Tasks 4 and 5 are in) and are the regression record from here on.

- [x] **Step 3: Implement the harness**

`tests/test_agent_hint_native.py`:

- `startup_answer`: add `'native_prompt': ('native-prompt:', 'prompt', 'continue')` to `choices`. After the existing checks, for `native_prompt` require `binding.get('agent') == 'claude'`, `card.get('answer_transport') == 'claude_tui'`, `card.get('tool_call_id') == 'native_prompt'`, and the one item with `id` `prompt`, `header` `Terminal`, `question` `Security notes:` and options exactly `[dict(id='continue', label='Continue')]`; otherwise `raise AssertionError('unrecognized native notice; no answer authorized')`.
- `readonly_startup_frame(card, binding)`: before the existing check, when `binding.get('agent') == 'claude'` and `card.get('source') == 'native_prompt'`, return `readonly_native_prompt(card, binding)`.
- New `readonly_native_prompt(card, binding)`: the same identity checks as the existing function for run, agent_id, conversation, hash and bounds; `can_answer` false, `answer_transport` `''`, `tool_call_id` `native_prompt`, reason `Answer this in Terminal.`, id `native-prompt:<hash>`; one item with keys among `id, header, question, body, multi_select, allow_other, options`, `id` `prompt`, `header` `Terminal`, a non-empty `question` of at most 1024 characters, a `body` of at most 32768, at most 16 options, each a dict whose keys are `id, label` or `id, label, description`, all strings with the existing bounds (`id` 1 to 64, `label` and `description` 1 to 1024 characters).

- [x] **Step 4: Run to verify they pass**

Run (from `tests/`): `env -u HGS_SESSION -u HGS_RUN_ID HGS_TEST_BIN=$PWD/../target/debug/hgs python3 -m unittest test_agent_hint_controls test_claude_theme test_claude_trust test_native_prompt test_questions 2>&1 | tail -12`
Expected: `OK` for each module.

- [x] **Step 5: Commit**

```bash
git add tests/test_agent_hint_native.py tests/test_agent_hint_controls.py tests/test_claude_theme.py tests/test_claude_trust.py tests/test_questions.py tests/test_native_prompt.py
git commit -m "Teach the harnesses the universal card"
```

---

### Task 7: Clients

**Files:**
- Modify: `client/core/src/questions.rs` (`TERMINAL_ONLY`, `REFRESHED`, the `continue` label)
- Modify: `client/core/src/actions.rs` (`startup_request`)
- Modify: `client/core/src/desktop/question_route.rs` (`PERSON_ONLY`)
- Test: `client/core/tests/questions.rs`, `client/core/tests/actions.rs`, `client/core/src/desktop/question_route_tests.rs`
- Modify: `mobile/ios/ZerusKit/Sources/ZerusKit/Questions.swift`, `mobile/ios/Zerus/Conversation/QuestionCard.swift`
- Test: `mobile/ios/ZerusKit/Tests/ZerusKitTests/QuestionsTests.swift`

- [x] **Step 1: Write the failing desktop core tests**

`client/core/tests/questions.rs`:

```rust
fn universal(can_answer: bool) -> Value {
    json!({"question_id":"native-prompt:fixture","question_hash":"fixture","source":"native_prompt",
        "can_answer":can_answer,"answer_transport":if can_answer {"claude_tui"} else {""},
        "answer_unavailable_reason":if can_answer {""} else {"Answer this in Terminal."},
        "questions":[{"id":"prompt","header":"Terminal","question":"Security notes:","body":"1. Claude can make mistakes.",
            "multi_select":false,"allow_other":false,"options":[{"id":"continue","label":"Continue"}]}]})
}

#[test]
fn a_universal_card_is_answerable_and_translates_continue() {
    let form = question(universal(true));
    let view = card(&form, &AnswerDraft::default(), &ctx());
    let option = &view.forms[0].options[0];
    assert_eq!((option.id.as_str(), option.enabled, option.checked), ("continue", true, false));
    // The label is Zerus's own catalog source, not the verbatim text the card carries.
    assert_eq!((option.label.source.as_ref(), option.label.english()), ("Continue", "Continue"));
    assert!(view.submit.visible);
}
#[test]
fn a_read_only_universal_card_lists_its_options() {
    let mut raw = universal(false);
    raw["questions"][0]["options"] = json!([{"id":"1","label":"Opus"},{"id":"2","label":"Sonnet","description":"Fast"}]);
    let form = question(raw.clone());
    let view = card(&form, &AnswerDraft::default(), &ctx());
    assert_eq!(view.forms[0].options.len(), 2);
    assert!(view.forms[0].options.iter().all(|option| !option.enabled));
    assert!(!view.submit.visible);
    assert!(view.status.english().contains("Terminal"));
}
#[test]
fn a_body_refresh_keeps_a_universal_cards_form() {
    let old = question(universal(true));
    let mut raw = universal(true);
    raw["questions"][0]["body"] = json!("Rewrapped");
    assert!(q::same_form(&old, &question(raw)));
}
```

`Text::verbatim` carries its text as the source `%1` with one argument; a catalog source is the source itself (`client/core/src/text.rs`). The coverage test of `text/tests.rs` then proves that `Continue` is in the catalog.

`client/core/tests/actions.rs`: next to the test that answers a `claude_usage_limit` card without a conversation, add `answer_input_accepts_a_universal_card_without_a_conversation`: `answer_input("name", &universal(true), &[AnswerItem { question_id: "prompt".into(), selected_option_ids: vec!["continue".into()], text: String::new(), skip: false }], "<uuid>")` is `Ok`; with `answer_transport` `""` it is `Err`.

`client/core/src/desktop/question_route_tests.rs`: add `("question_id", json!("native-prompt:hash"))` to the list of refusals of the person-only test (the one that already refuses `("question_id", json!("kimi-cache:hash"))`): that test is Review Focus line 5.

- [x] **Step 2: Run to verify they fail**

Run: `cd client/core && cargo +1.100.1 test --locked --test questions --test actions universal; cargo +1.100.1 test --locked --lib native_prompt`
Expected: the questions tests fail (`Continue` stays untranslated or `submit` is hidden for an unknown source), the actions test fails with `NOT_READY`, the route test fails.

- [x] **Step 3: Implement**

- `questions.rs`: `TERMINAL_ONLY: [&str; 11]` and `REFRESHED: [&str; 4]` gain `"native_prompt"`; `const CONTINUE: &str = crate::source!("Continue");`; in the options map of `card`, the label is `Text::new(CONTINUE)` when `question.source == "native_prompt" && option.id == "continue"`, else `Text::verbatim(option.label.clone())`.
- `actions.rs`: `startup_request` also accepts `source == "native_prompt" && transport == "claude_tui" && id == format!("native-prompt:{hash}")`.
- `question_route.rs`: `PERSON_ONLY: [&str; 7]` gains `"native-prompt:"`.

- [x] **Step 4: Run the client checks**

Run: `cd client/core && cargo +1.100.1 test --locked` and `cd client && npm test -- i18n`
Expected: all pass. `Continue` is in `client/src/i18n.ru.json` (line 1294) and in the English catalog, so the coverage tests pass without a catalog change.

- [x] **Step 5: iOS**

In `Questions.swift` of `ZerusKit`:

```swift
    /// A prompt read from the agent's terminal by its layout (`native_prompt`): its words are the agent's own and stay literal.
    public static func terminalPanel(_ question: Question) -> Bool { question.source == "native_prompt" }
```

In `QuestionCard.swift`'s `promptView`: a branch for `QuestionPolicies.terminalPanel(question)` next to the approval branch renders the prompt and the body with `Text(verbatim:)` (the prompt semibold, the body in the body font, both selectable), and `QuestionOption` gets `markdown: !question.approval && !QuestionPolicies.terminalPanel(question)`.

In `QuestionsTests.swift`:

```swift
    func testUniversalNativePromptStaysLiteral() throws {
        let item: JSONObject = ["id": "prompt", "question": "Security notes:", "body": "**Notes**", "options": [["id": "continue", "label": "Continue"]], "allow_other": false]
        XCTAssertTrue(QuestionPolicies.terminalPanel(try card("native_prompt", items: [item])))
        for source in ["hook", "startup_terminal_choice", "claude_tool_approval", ""] {
            XCTAssertFalse(QuestionPolicies.terminalPanel(try card(source, items: [item])), source)
        }
    }
```

Run: none on this machine (no Swift toolchain): CI compiles iOS for this pull request. Say so in the commit and the report.

- [x] **Step 6: Commit**

```bash
git add client/core/src/questions.rs client/core/src/actions.rs client/core/src/desktop/question_route.rs client/core/tests/questions.rs client/core/tests/actions.rs client/core/src/desktop/question_route_tests.rs mobile/ios/ZerusKit mobile/ios/Zerus
git commit -m "Answer the universal card from the desktop and read it literally on iOS"
```

---

### Task 8: Official agents

**Files:**
- Create: `tests/test_claude_notice_native.py`
- Modify: `tests/test_claude_theme_native.py` (`launch` takes `profile_extra`; the login assertion)
- Test: `tests/test_claude_notice_native.py`

- [x] **Step 1: Write the failing native scenario**

`tests/test_claude_theme_native.py`: `profile={'theme':theme}` becomes `profile={**getattr(self,'profile_extra',{}),'theme':theme}`; the assertion that forbids onboarding and trust bypasses stays. In `confirm`, the last two lines become:

```python
        cards=json.loads(self.hgs('inspect',self.name))['pending_questions']
        # The login chooser is an answerable universal card now: nothing reached it, and it is still on screen.
        self.assertTrue(cards,cards)
        self.assertTrue(all(card.get('can_answer') for card in cards),cards)
```

`tests/test_claude_notice_native.py`:

```python
#!/usr/bin/env python3
"""The first-run security notice through the actual hgs supervisor and official Claude.

The profile is unauthenticated and has no onboarding, trust or consent bypass. Its one
credential is the CI fixture key, listed as approved in the private profile, so the
theme chooser is followed by the security notice and then by folder trust.
"""
import json
import subprocess
import time
import unittest
import uuid

import test_claude_theme_native as theme
import test_pause

Base = type('NativeNoticeFixture', (theme.NativeClaudeTheme,), {
    name: value for name, value in theme.NativeClaudeTheme.__dict__.items()
    if name not in ('__dict__', '__weakref__') and not name.startswith('test_')})


@unittest.skipUnless(theme.CLAUDE and test_pause.TMUX, 'Set HGS_CLAUDE_TEST_BIN for official Claude first-run notice coverage')
class NativeClaudeNotice(Base):
    def setUp(self):
        super().setUp()
        # The fixture key of the Claude suites, approved in this private profile only.
        self.env.update(ANTHROPIC_API_KEY='fixture-key', ANTHROPIC_BASE_URL='http://127.0.0.1:1')
        self.profile_extra = {'customApiKeyResponses': {'approved': ['fixture-key'], 'rejected': []}}

    def notice(self, record):
        cards = json.loads(self.hgs('inspect', self.name))['pending_questions']
        self.assertEqual(len(cards), 1, cards)
        card = cards[0]
        self.assertEqual((card['source'], card['can_answer'], card['run_id']), ('native_prompt', True, record['run_id']))
        item, = card['questions']
        self.assertEqual((item['question'], item['options']), ('Security notes:', [dict(id='continue', label='Continue')]))
        return card

    def answer(self, card):
        payload = dict(request_id=str(uuid.uuid4()), expected_run_id=card['run_id'], expected_conversation_id='',
                       question_id=card['question_id'], expected_question_hash=card['question_hash'],
                       answers=[dict(question_id='prompt', selected_option_ids=['continue'], text='')])
        return subprocess.run([test_pause.HGS, 'answer', self.name, '--json'], env=self.env, input=json.dumps(payload),
                              text=True, capture_output=True, timeout=30)

    def test_the_notice_is_answered_with_one_enter_and_trust_follows(self):
        record, _ = self.launch('dark', 80, 40)
        self.wait_native(lambda: 'Security notes:' in self.screen(), 'the security notice')
        card = self.notice(record)
        self.assertEqual(self.keys(), [['send-keys', '-t', record['pane'], 'Enter']])
        result = self.answer(card)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual((json.loads(result.stdout)['status'], json.loads(result.stdout)['transport']), ('answered', 'claude_tui'))
        self.assertEqual(self.keys(), [['send-keys', '-t', record['pane'], 'Enter']] * 2)
        self.wait_native(lambda: 'Accessing workspace:' in self.screen(), 'the folder trust panel')
        following = json.loads(self.hgs('inspect', self.name))['pending_questions']
        self.assertEqual([c['source'] for c in following], ['claude_folder_trust'])
        self.assertEqual(self.keys(), [['send-keys', '-t', record['pane'], 'Enter']] * 2)

    def test_nothing_is_sent_until_the_person_answers(self):
        record, _ = self.launch('dark', 80, 40)
        self.wait_native(lambda: 'Security notes:' in self.screen(), 'the security notice')
        self.notice(record)
        time.sleep(4)
        self.assertIn('Security notes:', self.screen())
        self.assertEqual(self.keys(), [['send-keys', '-t', record['pane'], 'Enter']])
```

- [x] **Step 2: Run to verify it passes on the feature tree and fails without it**

Run (from `tests/`, after `cargo +1.100.1 build --locked`): `env -u HGS_SESSION -u HGS_RUN_ID HGS_TEST_BIN=$PWD/../target/debug/hgs HGS_CLAUDE_TEST_BIN=/opt/claude-code/bin/claude python3 -m unittest -v test_claude_notice_native test_claude_theme_native 2>&1 | tail -30`
Expected: `OK`; the notice module runs its 2 tests. Not run red separately: on main the notice is the read-only `startup_terminal_choice` card that `tests/test_claude_theme.py` pins on the base tree, and the red of this feature is the scripted red of Task 3.

- [x] **Step 3: The native suites**

Run (from `tests/`), one at a time, in the background, each with `HGS_TEST_BIN=$PWD/../target/debug/hgs`:

- `HGS_CLAUDE_TEST_BIN=/opt/claude-code/bin/claude python3 -m unittest test_claude_notice_native test_claude_theme_native test_claude_trust_native test_claude_usage_limit_native test_claude_resume_native test_claude_questions_native test_claude_approval_native test_claude_safety_native test_claude_permission_native` — the installed release (2.1.346 on 2026-12-12): Expected `OK`: the 94 tests of the seven prompt modules plus the theme and notice suites.
- the seven prompt modules (`test_claude_trust_native test_claude_usage_limit_native test_claude_resume_native test_claude_questions_native test_claude_approval_native test_claude_safety_native test_claude_permission_native`) with `HGS_CLAUDE_TEST_BIN=/tmp/cc-pinned/2.1.314/claude`, then `/tmp/cc-pinned/2.1.296/claude`: Expected `Ran 94 tests … OK` each. Fetch a pinned package with `scripts/ci/agent-compatibility.py`'s `install_native` if `/tmp/cc-pinned` is gone.
- `HGS_CLAUDE_TEST_BIN=/tmp/cc-pinned/2.1.314/claude python3 -m unittest test_claude_theme_native`: Expected `OK`.

Check `claude --version` and `/var/log/pacman.log` first: a system upgrade can change the agent between two runs.

- [x] **Step 4: Commit**

```bash
git add tests/test_claude_notice_native.py tests/test_claude_theme_native.py
git commit -m "Answer the first-run security notice of official Claude Code from Activity"
```

---

### Task 9: Documentation and whole-change checks

**Files:**
- Modify: `docs/reference.md` (the startup-prompt section, about line 3350), `docs/ci-and-aur.md` (about line 1364)
- Modify: `docs/superpowers/specs/2026-12-11-universal-native-prompts-design.md` (status line; section 9's first answerable condition; the D2 notes)
- Modify: `docs/superpowers/plans/2026-12-12-native-frame-model.md`, `docs/superpowers/plans/2026-12-12-universal-native-card.md` ("As executed" sections)

- [x] **Step 1: Documentation**

`docs/reference.md`: replace the paragraph that begins `Any other chooser before a conversation exists` with one that states the universal card for Claude: its source, what it shows (the agent's own title, text and options; the label `Continue` is Zerus's), when it is answerable (a complete frame whose Enter confirms: a `Press Enter to continue` notice, or a choice that is not divided, multi-select or offered with an edit key, with a key hint or without), that a divided list, the `/model` picker and a panel of a session that is not a fresh first message are shown read-only with **Open Terminal**, and that Codex and Kimi keep the read-only fallback until D4. Keep the sentences on the Bitwarden and Keychain notices. Describe the 2.1.346 frames (theme, custom-key prompt, notice, trust; login chooser without credentials).

`docs/ci-and-aur.md`: after the paragraph on the read-only `startup_terminal_choice`, one paragraph: the harness answers the first-run notice by its exact universal shape (`native_prompt`, one `continue` option) and waits on an identity-bound read-only universal card; a new suite that launches official Claude with credentials keeps seeding `hasCompletedOnboarding`.

The spec: the status line becomes revision 5 (2026-12-12) naming both plans; section 9's first answerable condition loses `and prints a key hint`, which contradicted section 8.2, section 10 and the owner's third decision; section 9 gains the fresh-first-message condition (Decision 1); section 8.6's `Ask` sentence takes the exact form of the first plan's Decision 6.

- [x] **Step 2: Clippy and the unit tests**

Run: `cargo +1.100.1 clippy --locked --all-targets -- -D warnings && cargo +1.100.1 test --locked --bin hgs state:: -- --test-threads=4 && (cd client/core && cargo +1.100.1 clippy --locked --all-targets -- -D warnings && cargo +1.100.1 test --locked)`
Expected: clippy clean twice; `state::` all passed (2641 before this plan plus its 8 tests); the core tests all pass.

- [x] **Step 3: The scripted neighbours**

Run (from `tests/`, after `cargo +1.100.1 build --locked`): `env -u HGS_SESSION -u HGS_RUN_ID HGS_TEST_BIN=$PWD/../target/debug/hgs python3 -m unittest test_native_prompt test_claude_theme test_agent_hint_controls test_accounts test_answer_channel test_answer_channel_termination_fence test_answer_observe test_claude_approval_guard test_claude_hook_caller test_claude_interrupt_fixture test_claude_marketplace_fixture test_claude_permission test_claude_permission_fixture test_claude_resume test_claude_trust test_clear_context test_codex_goal_resume test_codex_trust test_input test_listing_index test_model_api_fixture test_native_records test_pause test_questions test_recovery test_session_actions test_session_switch test_windows_native_agents test_windows_native_synchronization`
Expected: the 747 tests and 28 skips of the 27 modules plus this plan's modules, and exactly 1 failure: `test_pause.SessionIdentity.test_a_fresh_launch_over_a_confirmed_session_is_a_new_session`, the caller proof refusing a command run from inside an agent session. Any other failure is a defect of this plan: a fake agent in another module whose screen the frame model now reads as a prompt.

- [x] **Step 4: Commit and record**

Commit the documentation: `git commit -am "Document the universal card"`; append the "As executed" section with every ledgered `Ruling:` line verbatim, then hand the branch to the final review of the executing skill. The report names what was not run locally: iOS (no Swift toolchain), the Windows frames, and the opt-in agent-hint contract (`tests/test_agent_hint_native.py`, which runs in CI on the pinned releases after the `native-agent-hint` label).


## As executed (2026-12-12)

The plan ran inline in one working tree after the first plan's merge: one commit per task, one for a finding of Task 8 (`53e77b852`, an action of a key hint loses the punctuation at its ends), one for the two fixes of the final review (`e47752831`) and this record. The frame module has 38 tests and lists 100 committed Claude screens (32 answerable, 37 read-only, 31 none); the card module has 8; the scripted harness `tests/test_native_prompt.py` has 16. The final review by a fresh reviewer found Critical 0, Important 2 and Minor 5; both Important findings are fixed and the five minors are deferred below. Clippy is clean for `hgs` and for `client/core`; `state::` has 2658 unit tests; the client core's whole suite and the web client's i18n tests pass. On official Claude Code the seven prompt suites pass on 2.1.346, 2.1.314 and 2.1.296 (`Ran 94 tests … OK` each, before and after the grammar change), the notice scenario passes on the same three releases (2 tests each), and the theme suite passes on 2.1.314 while three of its nine tests fail on 2.1.346 by a change of the release (Task 8's fourth ruling). The plan's 29 scripted neighbour modules run with exactly the one expected refusal of the caller proof. Not run on this machine: iOS (no Swift toolchain), the Windows frames, the opt-in agent-hint contract.

### Rulings, review fixes and deferred minors as recorded

Every line with a decision from the execution ledger, verbatim; the ledger itself is not committed.

- Task 1: Ruling: the six screens are the captures this session took in an isolated profile on 2026-12-12 at 02:08–02:10, not a new capture — the installed release is the same 2.1.346 (binary of 00:17) — cost if wrong: none; Task 8 runs the notice scenario against the live agent.
- Task 2: Ruling: the brief's picker label (`Opus 4.8`) is not what `claude-model-picker-2.1.327.txt` prints; the test asserts the first option's label as the screen prints it (`Default (recommended) ✔ Use the default model (currently Opus 5.5) · $4/$20 per Mtok`), as the brief allows — cost if wrong: none.
- Task 2: Ruling: the brief's hash test changed `conversation_id` and expected a card; `startup_choice::eligible` gives no card to a record that has a conversation, as the brief's next test pins. The field stays in the hash (spec 9) and leaves the test's list — cost if wrong: none; it is the same for every card this plan produces.
- Task 2: Ruling: the last assertion of `only_claude_before_a_conversation_gets_the_card` unwrapped the parser's result for a notice above the composer, a screen that is no frame; it now asserts that the screen is no frame — cost if wrong: none.
- Task 3: Ruling: the plan's Task 3 opened no code fence for the second half of `tests/test_native_prompt.py` (after the sentence about the release), so the brief script could not see the Task 4 heading — the opening fence is restored in the plan (commit with Task 3) — cost if wrong: none.
- Task 4: Ruling: the brief says the guard `a_claude_prompt_is_recognized_by_its_layout` passes on today's tree; it fails there on the notice, because `recognized` is the generic parser alone and only `current`'s special case read the notice — so it was the red test of this task's `recognized` change (RED on the notice, GREEN after) — cost if wrong: none.
- Task 4: Ruling: the harness pane of the transport is 30 rows and the first-run theme fixture has 37 rows of text, so the theme panel was scrolled off and no theme card could appear; `PromptFixture.setUp` resizes the pane to 240x60, so every committed frame is drawn whole — cost if wrong: none; the harness checks cards and answers, not the product's handling of a prompt taller than its pane (decision 9).
- Task 5: Ruling: the plan did not list `startup_question_id` in `src/state/questions.rs`: an answer request may name no conversation only for a startup question id, so every answer was refused with "question identities are required" — `native-prompt:` joins the list — test the_answer_request_reader_requires_identities_but_a_startup_conversation RED → GREEN — cost if wrong: none.
- Task 5: Ruling: the receipt of a universal card's answer is the existing terminal-choice receipt, which names no transport (the plan's Global Constraints and spec 10.4); the plan's harness asserted `receipt['transport']` — that part of the assertion is dropped — cost if wrong: none.
- Task 5: Ruling: a card whose frame changed is refused by the dispatcher as "question is no longer pending; refresh before answering", before `available` runs; the plan's test expected `available`'s message there. The test asserts the refusal the CLI gives, and the rule of `available` is pinned by the unit test a_changed_or_read_only_frame_refuses_the_answer over a pure `shown(record, question, screen)` — cost if wrong: none.
- Task 5: Ruling: `available` also refuses a card that was produced read-only (`can_answer` false) while the frame on screen takes one Enter — the brief's rule read the frame only; the client holds a card without an answer control — cost if wrong: an answer sent a moment after the terminal became drivable is refused until the client refreshes.
- Task 5: Ruling: the engine's rule that one arrow moves the highlight exactly one listed row made the real option under a split label unreachable too (the harness proved it: "delivery uncertain" after one arrow), which the first plan's Task 4 ruling did not foresee — `navigate` takes `skips_rows`, true for the universal card only: after an arrow any highlight further toward the chosen index counts as arrived; Enter still follows only an observed highlight equal to the chosen index; every existing caller passes false — cost if wrong: an arrow that overshoots on a reviewed chooser, which none of them allows with this mode.
- Task 5: Ruling: the wrapped capture of the first plan's `WRAPPED_OFFER` constant is committed as `tests/fixtures/claude-auto-mode-wrapped-46-2.1.346.txt`, because the harness needs it as a file; the Rust test includes it and the inventory counts 31 answerable — cost if wrong: none.
- Task 5: Ruling: the harness's replay assertion built a new payload (a new request id) for its second call; a replay is the same payload, as the trust harness does — fixed — cost if wrong: none.
- Task 5: Ruling: the harness's fake left the cursor after its last row; Zerus reports a sendable first message only when the cursor waits in the composer's input row (as the theme harness draws it), so the fake places it there for the composer — cost if wrong: none.
- Task 6: Ruling: `terminal_only` of `tests/test_questions.py` stays: the brief calls its two uses in `test_claude_trust.py` its last, but `test_codex_trust.py` and `test_kimi_trust.py` still use it — cost if wrong: none.
- Task 6: Ruling: the rewritten theme test expects the re-wrapped notice with its row indentation (`'only use it with\n    code you trust'`); the frame's shown rows are trimmed (spec 8.10, the first plan's decision 3), so the test asserts `'only use it with\ncode you trust'` — cost if wrong: none.
- Task 6: Ruling: the rewritten trust tests expect one Enter alone for Yes; on the committed trust screen the marked option is `No, exit` and `Yes, I trust this folder` the second, so the universal card's answer is one arrow and one Enter (`b'\x1b[B\r'`) — cost if wrong: none.
- Task 7: Ruling: the brief places the actions test in `client/core/tests/actions.rs`, "next to the test that answers a claude_usage_limit card without a conversation"; there is no such test there — the startup-request test is `actions::tests::answer_input_is_qts` in `client/core/src/actions.rs`, with a `claude_folder_trust` card, and the universal cases (an exact card accepted, the same card with another transport refused, a near-miss id refused) stand next to it — cost if wrong: none.
- Task 7: Ruling: the brief's `assert_eq!((option.label.source.as_ref(), option.label.english()), ("Continue", "Continue"))` compares a `String` with a `&str`; it is two assertions — cost if wrong: none.
- Task 8: Ruling: the brief's receipt assertion reads `transport`; the receipt of a universal card's answer is the terminal-choice receipt, which names no transport — the test asserts the receipt's `status` and `question_id` — cost if wrong: none.
- Task 8: Ruling: the brief's `Base` is a subclass of the theme fixture and the loader collects it too, so the notice module ran 20 tests (the theme suite's nine, twice) where the plan expects its 2, and under the fixture-key profile the inherited `confirm` waits for a login chooser that never comes — the base shadows the theme fixture's test names with `None`, which the loader cannot call (a copy of its members breaks their zero-argument `super()`, as the first re-run showed) — cost if wrong: none; the notice scenario covers the theme-then-notice order itself.
- Task 8: Ruling: the plan lists no CI suite for the new scenario; `'test_claude_notice_native.NativeClaudeNotice'` joins the Claude suites of `scripts/ci/agent-compatibility.py`, so the latest release runs it in CI (CLAUDE.md: native changes need real-agent coverage for the latest release) — test_claude_runs_its_first_run_notice_scenario_with_the_latest_release RED → GREEN; module 45 tests OK — cost if wrong: one more native scenario in CI's Claude job, about ten seconds.
- Task 8: Ruling: the native theme suite's three dark-based tests fail on the installed 2.1.346 for a reason no build influences: the release marks `Auto (match terminal)` for a stored `theme: dark`, where 2.1.314 and 2.1.296 mark `Dark mode` (direct launch without hgs, 2026-12-12 17:00; `light`, `*-daltonized` and `*-ansi` are honoured). The plan's `OK` cannot hold there. The three tests are left as they are and reported with the six that pass: the theme suite is another deliverable's, and no stored value marks plain Dark mode on 2.1.346 — cost if wrong: the native theme suite stays red on 2.1.346 until its owner adapts it.
- Task 8: Ruling: Claude Code 2.1.296 and 2.1.314 print the notice's hint as `Press Enter to continue…` and the first plan's grammar read the action `continue…`, so the notice was a read-only card on both releases (found by the notice scenario on 2.1.314, which the plan does not require). An action loses the punctuation at its ends (`key_hint::binding`), the 2.1.314 notice is committed as an answerable fixture and the three notices are one prompt — an_action_ends_before_its_punctuation, the inventory and the card test RED → GREEN; commit 53e77b852 — cost if wrong: an action whose meaning changes with punctuation at its end is read as the plain action; no committed screen has one.
- Task 9: Ruling: `docs/reference.md` names no delivery (the brief's "until D4"): it says that Codex and Kimi keep the read-only fallback for a chooser no reviewed parser reads, which is what the reference reader can act on — cost if wrong: none; the spec and the plan carry the delivery names.
- Final: fixed Review Focus 4 was half proven: the card under a terminal the agent does not own was tested only by passing `drivable=false` to the card builder, never through a live session — test_a_terminal_the_agent_does_not_own_shows_the_same_card_read_only: a scripted agent that leaves input mode while the notice stays on screen shows the same card read-only, its answer is refused with no key, and the same card takes one Enter once the agent owns its terminal again; RED against a mutation that requires the drivable terminal before the capture (the card vanishes, the fixture times out), GREEN on the tree; `tests/test_native_prompt` 16/16 (commit e47752831) — cost if wrong: none.
- Final: fixed `docs/reference.md` said a prompt with unrelated output above it is recognized; that holds for a frame that begins with a rule (the workspace-trust panel, the custom-key prompt) and not for one that begins with its header at the top of the screen (the security notice, the login chooser give no card), as a probe through the harness showed and two scripted tests pin — the sentence says both (commit e47752831); a sentence has no test of its own — cost if wrong: none.
- Final: minor (deferred): the catalog label `Continue` is keyed on `source == "native_prompt"` with the option id `continue`, so a card that claims the source with another label under that id would show Zerus's word; the CLI produces the card, and no such card is known.
- Final: minor (deferred): `readonly_native_prompt` of the agent-hint harness caps a read-only card at 16 options where a frame lists up to 30, so such a screen raises instead of waiting (fail closed; Task 6's note).
- Final: minor (deferred): `acknowledged` is any non-blank screen; a resize that clips the answered prompt between the Enter and the next capture acknowledges it, although that Enter was sent to the complete prompt.
- Final: minor (deferred): `claude-security-notes-2.1.346-80x14.txt` and `claude-security-notes-2.1.346-80x24.txt` are identical (the notice fits 14 rows); a raw fixture cannot carry the comment that says so.
- Final: minor (deferred): iOS `QuestionCard.swift` still renders its `otherDescription` branch as Markdown for a universal card; unreachable today, because the card's `allow_other` is false.
- Final: Ruling: the frame model's parse rules and fingerprint are PR #2927's and were reviewed there; this range adds `Frame.hint_row`, one fixture and the punctuation rule — cost if wrong: none for this branch.
- Final: Ruling: the three dark-based tests of the native theme suite fail on 2.1.346 by a change of the release; the suite stays as it is and its follow-up is filed before the merge (Task 8's fourth ruling) — cost if wrong: the suite stays red on 2.1.346 until its owner adapts it.
- Final: Ruling: Windows was not run here; the range has no Windows-specific code, and CI's Windows job runs the pull request — cost if wrong: a Windows-only defect of the card shows in CI after the merge.
- Final: Ruling: the opt-in agent-hint contract (`tests/test_agent_hint_native.py`) was not run here; CI runs it on the pinned releases after the `native-agent-hint` label, and its controls (`tests/test_agent_hint_controls.py`) pass — cost if wrong: a red hint workflow after the merge.
- Final: Ruling: Android's rendering of the card was not verified on a device; its policies are allowlists (`authoredMarkdown`, `approvalSupported`), so a source they do not name renders literally and shows Send, as spec 13 says — cost if wrong: an Android-only defect found in use.
- Final: Ruling: the cost of one capture and one parse per inspection was not measured; the startup fallback captured the pane on each poll before this branch, and the parse reads a screen bounded at 512 KiB — cost if wrong: slower listings on a computer with many Claude sessions waiting for their first message.
- Final: Ruling: the one failure of the 29 scripted modules is the caller proof refusing a command run from inside this agent session; reported, never routed around — cost if wrong: none.
- Final: note for D3: a prompt that begins with its header at the top of the screen (the notice, the login chooser) gives no card while anything is printed above it, where one that begins with a rule is recognized; `native_prompt::detail` names Claude; the continuation rows of a wrapped label are listed as options a person can pick (no Enter follows).
- Final: fixed the format check of the desktop client core job failed on three lines of Task 7's tests: `cargo fmt` in `client/core`, the check RED → GREEN, the two tests still pass (commit 59c29bb7a); the root crate's own `cargo fmt --check` reports diffs across files main owns and is not a CI gate — cost if wrong: none.
