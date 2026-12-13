# Universal native prompts in Activity (design)

Status: revision 5 (2026-12-12). Both plans of D2 are executed for Claude
before the first conversation: the frame model (section 8) and the universal
card (sections 9 and 10). This revision records in the document what the two
plans decided under section 18 (8.10 and 9.1). Revision 4 (2026-12-11) had
recorded three points the owner decided after reading revision 3 in the
author's session (section 17): no new caller restriction, a trust panel for
another folder is answerable, and a panel that prints no key hint is answered
with Enter. Revision 3 had answered the builder check: mid-session Claude
panels keep the cards they have today, and section 14 says what proves each
delivery.
Author: session `claude/zerus-work-0d2cd4d7/zerus-zai`.
Tasks: `zerus/T-hq1re8` (universal layer), `zerus/T-wd8oiy` (repair of the
reviewed Claude choosers).

Owner direction given in that session on 2026-12-11: "the solution must be as
universal as possible: in general we should simply understand 'there is a
question from the agent' (different agents may ask), and show such questions in
Activity with a choice of actions." The owner approved one structural frame
layer under the reviewed parsers, and this order: repair the reviewed Claude
choosers, then Claude, then Codex and Kimi.

For prompts that no reviewed parser claims, this direction supersedes the
owner decision of 2026-10-11 (zerus-c3t8) that an unrecognized native chooser
appears read-only and "Zerus never answers it". Reviewed panels keep every
rule they have today.

Section 8's frame model is planned in
`docs/superpowers/plans/2026-12-12-native-frame-model.md` and the universal
card of sections 9 and 10 in
`docs/superpowers/plans/2026-12-12-universal-native-card.md`; section 8.10
records the first plan's decisions and how its execution refined one of
them (2026-12-12).

## 1. Problem and evidence

Zerus shows the native text-UI prompts of Claude Code, Codex and Kimi in
Activity by reading the tmux pane. Each known screen has its own reviewed
parser, and each parser pins exact wording: titles, option labels, the key
hint, even blank rows.

What that costs, verified on 2026-12-10 and 2026-12-11 with the installed
`hgs` 1.58.0 and the official Claude Code 2.1.341:

| Screen | What the parser pins | What changed | Result today |
|---|---|---|---|
| First-run "Security notes:" notice | the whole text, word for word (`src/state/startup_choice.rs:149-192`) | nothing yet | one replaced word or number removes the card from Activity; the session stays in phase `unknown` with no attention flag (reproduced on the repository harness) |
| Workspace trust | hint `Enter to confirm · Esc to cancel`, blank rows between sections, at least 15 rows (`src/state/claude_trust.rs:11,34-69`) | hint is lowercase; in a short terminal (80x16, 60x18) there are no blank rows | read-only fallback card; `tests/test_claude_trust_native.py` fails in setUp |
| Usage limit | hint `Enter to confirm · Esc to cancel` (`src/state/claude_usage_limit.rs:8`) | hint is lowercase; the top rule is `▔`; the panel is inset | `tests/test_claude_usage_limit_native.py` fails in setUp (7 of 7) |
| Resume this conversation? | hint `Enter to confirm · Esc to resume` (`src/state/claude_resume.rs:14`) | hint is lowercase | `tests/test_claude_resume_native.py` fails in setUp (2 of 2) |
| Mid-session approvals, questions, safety panels and the auto-mode offer, answered with keys | footer `Esc to cancel · Tab to amend`, legend `Enter to select · Tab/Arrow keys to navigate · Esc to cancel`, two option rows ending the panel (`src/state/claude_approval.rs:88,410`, `src/state/claude_question.rs:290,413`, `src/state/claude_permission.rs:33`) | wording and order too: `tab to amend · esc to cancel`; `↑/↓ to navigate · enter to select · esc to cancel`, also `enter to submit`, `enter to confirm` and `space to toggle`; the tab header `Ask · <name>`; a hint row `enter to confirm · esc to decline` under the auto-mode offer | the four native suites give 78 tests of which 10 pass: "Zerus cannot read this approval completely", "Claude's question is not fully visible" (found on 2026-12-11 after D1; the same failures with the pre-D1 binary; 2.1.314 passes) |

One styling change in a single agent release disabled three reviewed
choosers. The security notice was added on 2026-11-28 with the same kind of
match and will fail the same way. The mid-session row was found later and
changes the order: section 6.

Two more consequences:

- The CI native harness gets a real agent past a startup prompt only through
  a reviewed answerable card or by waiting on the read-only fallback
  (`tests/test_agent_hint_native.py:150-214`). On 2.1.341 it waits for a
  person until the suite times out.
- The generic fallbacks are read-only by design: `startup_terminal_choice`
  for any agent before the first conversation (`src/state/startup_choice.rs`),
  `claude_terminal_choice` for a numbered chooser Claude shows mid-session
  (`src/state/claude_approval.rs:508-526`). The first keeps unnumbered
  options inseparable from their descriptions; Codex and Kimi have no
  mid-session fallback at all.

A census of the 128 committed Claude, Codex and Kimi screen fixtures under
`tests/fixtures/` (2026-12-11) found 66 interactive prompts and 62
non-prompts. Layout alone separates them:

- In every unnumbered prompt list, the unmarked option rows start at the
  marked row's label column. Numbered lists are consecutive from 1; their
  marked and unmarked rows do not share one indentation (Claude 2.1.341
  prints `❯ 1. …` and `2. …` in the same column). Every committed prompt
  except nine Claude panels (auto-mode consent, the review step of a question
  and the theme chooser) contains a key-hint row; the 2.1.341 login chooser
  prints none either. Letter case of the hint differs between agents and
  releases;
  Claude's composer follows its marker with a non-breaking space where every
  chooser uses a plain space.
- Today's generic fallback misreads three non-prompts as choosers: Claude's
  effort panel, Codex's goal overlay and Claude's model pickers. It misses
  the notice, every Kimi goal and question dialog, and the hintless Claude
  panels.

## 2. Intent

A person opens Activity, sees exactly what the agent is asking, with the
actions the agent itself offers, and answers there. This holds for any
supported agent and for a screen nobody has reviewed. A new wording, a new
letter case, another spacing or a taller notice must change only the text on
the card, never whether the card exists or can be answered.

## 3. Goals, non-goals, anti-goals

Goals:

1. Every blocking native prompt of Claude Code, Codex and Kimi (a chooser
   with options, or a notice waiting for a key) is shown in Activity with its
   verbatim text and its native actions. A person can answer it there when
   it is structurally complete. It is shown read-only when its options are
   divided by rules, when it edits text or takes several selections, or when
   its key hint gives Enter another meaning.
2. Recognition reads layout only: frame boundaries, the selection marker,
   numbering or column alignment of the options, and a key hint parsed by a
   grammar. Wording, letter case, blank rows, artwork and line wrapping never
   decide recognition.
3. A reviewed panel whose wording drifted still shows and stays answerable
   through the universal card, as long as it keeps its layout. The reviewed
   semantics (folder check, Teams standing confirmation, audit) apply exactly
   while the reviewed parser matches.
4. Claude's reviewed startup choosers work again on the latest release.

Non-goals:

- Migrating every reviewed parser onto the frame model in this change. That
  follows one parser at a time.
- Answering a tool approval through the universal card while the agent
  recorded a request for it.
- Answering anything automatically, or through Teams standing confirmations
  or question routing.
- Growing a pane so that a universal prompt fits.
- A new card type in the clients. The universal card is the existing question
  card with options.
- Mid-session prompts of Codex and Kimi. They come after Claude's.

Anti-goals:

- A card that disappears, or a session that stops being flagged, because the
  agent reworded a prompt.
- A key sent to a frame other than the one the person answered.
- A universal card shadowing a reviewed one.
- Replaying an Enter whose delivery is uncertain.

## 4. Constraints

- `hgs`, `HGS_*` variables, state paths and API v1 stay compatible. An older
  peer or client keeps today's behavior.
- A native prompt is answered only by a person's explicit choice, in Zerus or
  in Terminal. Automatic approvals, Teams standing confirmations and
  question routing keep their closed allowlists.
- An uncertain delivery is never replayed. "delivery uncertain" is a
  cross-component contract (`src/state/questions.rs:1112-1121`,
  `client/core/src/actions.rs:1760-1766`).
- Native terminal changes need isolated real-agent contract coverage for the
  latest release of each supported agent.
- Terminal panels are literal text, never Markdown, in the clients.
- Documentation is English. Beads and the Zerus task card track the work.

## 5. Approaches considered

1. **One structural frame layer under the reviewed parsers (chosen).** One
   layout parser per agent recognizes any prompt. The frame yields the
   universal card and its answer. Reviewed parsers stay above it and add
   semantics; when one stops matching, the universal card takes over.
   Trades a new module and a careful grammar for never having to patch a
   parser because an agent reworded a screen.
2. **Only make today's two generic detectors answerable.** Less code, but
   detection stays a patchwork: it misreads three non-prompts, misses notices
   and Kimi dialogs, and the next drift is another hand repair.
3. **Move every reviewed parser onto the frame layer now.** The cleanest end
   state, but it replaces mature code with many native edge cases in one
   step and delays the first result. It is the follow-up, one parser at a
   time.

## 6. Deliveries and order

Each delivery is its own pull request with its own native coverage.

| # | Delivery | Task |
|---|---|---|
| D1 | Repair Claude's three reviewed startup choosers on 2.1.341; introduce the shared key-hint helper | `zerus/T-wd8oiy` |
| D1b | Repair Claude's reviewed mid-session parsers on 2.1.341 (approvals, safety panels, questions, the auto-mode offer); the shared key-hint grammar of section 8.2 arrives here | `zerus/T-604w0p` |
| D2 | Frame model and universal card, Claude before the first conversation | `zerus/T-hq1re8` |
| D3 | Universal card for a Claude prompt mid-session | `zerus/T-hq1re8` |
| D4 | Frame layouts for Codex and Kimi before the first conversation | `zerus/T-hq1re8` |

D1b follows D1 and comes before D2. A recorded request keeps its reviewed
parser (section 11), and when that parser cannot read the panel the card is
read-only, which is what 2.1.341 does to every approval answered with keys.
D1b reads each mid-session panel's key hint with the grammar of section 8.2,
so that grammar lands in `src/state/key_hint.rs` with D1b and D2 reads it for
every frame.

D2 removes the security-notice special case and Claude's part of the generic
startup fallback. D3 removes `claude_terminal_choice`. D4 removes the rest of
the generic startup fallback; `src/state/startup_choice.rs` then keeps only
the native-input lock, the eligibility rule, the Codex sandbox card and
`recognized`, which ends the theme supervisor's observation when another
chooser is on screen. No delivery may remove the card of a prompt that the
fallback it replaces shows today. The non-prompts that fallback misreads
lose theirs.

## 7. D1: repair the reviewed Claude choosers

A new shared helper decides whether a row is a key hint (section 8.2). D1
uses only its normalization: two hint rows are the same when they agree
ignoring letter case and spacing around `·`.

- `claude_trust.rs`: the hint is compared through the helper. The panel is
  read from both ends instead of from blank rows. The folder is the shortest
  run of rows under the title that names the launch folder exactly, with the
  existing wrap rule (`shows`). The footer is read upwards from the hint:
  the two exact option rows with one `❯ `, then the exact `Security guide`
  row. Blank rows may be present or absent anywhere between. The hash uses
  the disclosure with whitespace collapsed, so the roomy and the compact
  layout of one text are one request. The title, both option labels and
  `Security guide` stay exact: a changed one means the panel is no longer the
  reviewed one, and after D2 the universal card answers it.
- `claude_usage_limit.rs` and `claude_resume.rs`: only the footer comparison
  changes. By reading them, their rule and inset handling already accepts
  the 2.1.341 panel; the native suites prove it. Every place that tests the
  footer text, including each module's acknowledged predicate, goes through
  the helper.
- Fixtures: real captures from 2.1.341 for all three panels, including trust
  at 80x24 and in the compact 80x16 layout. The existing fixtures stay and
  keep passing.
- Native suites: each wait accepts the hint in either letter case
  (`tests/test_claude_trust_native.py:82`,
  `tests/test_claude_usage_limit_native.py:181`,
  `tests/test_claude_resume_native.py:7,46`) and passes against the latest
  release.

Acceptance: with official Claude Code 2.1.341 the three native suites pass;
workspace trust is the answerable `claude_folder_trust` card again in the
roomy and in the compact layout; the opt-in agent-hint contract's own
predicate (`startup_answer` in `tests/test_agent_hint_native.py`) accepts that
card for every layout, which a scripted test in `tests/test_claude_trust.py`
checks. That contract cannot show it on 2.1.341: it runs only on the
manifest's pinned releases (Claude Code 2.1.296 and 2.1.314 on Linux) with a
pre-feature CLI and sealed inputs, after the `native-agent-hint` label or a
manual run. The three native suites therefore also pass on those two pinned
releases.

## 7b. D1b: the reviewed mid-session parsers on 2.1.341

Found on 2026-12-11 while verifying D1 (section 1, last row). Claude Code
2.1.341 restyled the panels Claude shows while it works. The hook answer
channel still answers them. A session whose answer must go to the terminal as
keys gets a read-only card ("Zerus cannot read this approval completely",
"Claude's question is not fully visible") or none.

Each reviewed parser keeps its request, its guards and its keys. Only the
rows it pinned as one sentence are read structurally, with the key-hint
grammar of section 8.2. Nothing here widens who may answer or which option is
sent.

- **Key-hint grammar, in `src/state/key_hint.rs`.** `parse(text)` reads one
  hint and gives its bindings, each the canonical keys and the action text;
  `action(key)` gives the action of the first binding that starts with that
  key. Text that is not a key hint gives `None`. The helper of D1
  (`normalized`, `same_hint`, `shows`) stays for the startup choosers.
- **Approvals (`src/state/claude_approval.rs`).** In `chooser` the footer is
  the last block of rows, or the rows after a folded panel's count
  (`↑ 64 more lines`) inside it, when its rows joined read as one key hint
  with an `esc` binding; it was a row starting with `Esc to `. Joining the
  rows reads a hint Ink wrapped anywhere. The footer stays out of the options.
  A key hint that binds `esc` printed under the options without a blank row
  refuses the whole panel, as before. `safety_panel` reads the same footer and
  asks for `esc` to cancel and `tab` to amend, in any order and letter case;
  it was that exact sentence.
- **Auto-mode offer (`src/state/claude_permission.rs`).** After its two option
  rows the panel may end with a blank row and a key hint whose `enter` binding
  confirms (section 9) and that binds `esc`. Claude Code 2.1.341 prints
  `enter to confirm · esc to decline`; older releases print no hint there.
- **Question panel (`src/state/claude_question.rs`).** Captured on 2026-12-11
  from 2.1.341 at 120, 87, 80, 60, 40 and 30 columns and at 80x24. The panel
  kept its request, its numbered options, the checkbox prefixes, the commit
  marks and the caret cell, and changed its frame:
  - The tab row is ` Ask  Release   Checks ✔   Notes   Extras   Submit`
    directly under a rule, or ` Ask · Release` for one question (` Ask` when
    that question has no header). The current tab is inverse, an answered one
    carries ` ✔`, and the names wrap on a narrow terminal. Before: a boxed
    row `│ ✳  ☑ Release … → Submit  │`, or `☐ Header`.
  - No rule and no `Chat about this` row close the options. The last block of
    rows is the legend, in lower case and by page: `↑/↓ to navigate · ←/→ to
    switch · enter to select · esc to cancel`, `… space to toggle …` on a
    multi-select tab, `enter to submit · ctrl+g to edit in VS Code · esc to
    cancel` with Other focused. On a row too narrow for it the legend loses
    its leading navigation binding (80 columns with Other focused: `enter to
    submit · ctrl+g to edit in VS Code · esc to cancel`); what remains wraps
    (60 columns: two rows; 30: three).
  - The empty Other editor prints `Type something else` (`Type something.`
    before), gray when it has no focus and dim with the caret on its first
    letter when it has.
  - The review has neither `Review your answers` nor `Ready to submit your
    answers?`: one `Header:  answer` row per question (`Q<n>` for an empty
    header, `Not answered` in gray for none, a long answer wraps under the
    answer column), then `❯ 1. Submit answers` and `2. Cancel`, then the
    legend.
  - `Next`, or `Submit` on the last tab, is the row under Other as before. It
    takes the focus (`❯    Next`), Enter there moves on, and Tab there does
    nothing.
  - One multi-select question has no review: Tab moves the focus to its
    `Submit` row and Enter there sends the answers.
  - The keys the engine sends are unchanged. A digit or Enter on a
    single-choice tab selects and moves on; typing in a multi-select editor
    checks Other; Up leaves the editor for the option above it; Tab on the
    review does nothing.

  The parser reads both frames and the engine keeps its keys:
  - The top row is found under a rule by either shape. The tab names of
    2.1.341 are not read.
  - The last block of rows is the legend when, read with the grammar of
    section 8.2, it binds `esc`. The three fixed tokens stay for the older
    frame, whose options still end at their rule.
  - An empty Other editor is known by its styling, every letter dim or gray
    and at most the first carrying the caret, not by the words of its hint.
    A draft is never styled that way, so one that spells a hint is still a
    draft, and the pasted text is compared with the editor as before.
  - Each `Header:` row must match the request in order, a wrapped answer
    keeps its rows, and `Not answered` in the placeholder style is no answer.
    Both controls must stand right before the legend.
  - For one multi-select question the engine waits after Tab for either
    frame, the older review or the 2.1.341 page with its `Submit` row
    focused, and before Enter reads that page again: the checked options are
    the selected ones and the editor shows the Other text or the empty hint.
  - A focus on `Next` or `Submit` is still no option focus: inspection says
    so and no key is sent.

  The native fixture waits for the legend instead of `Enter to select`, finds
  the review by its controls, compares the panel from its rule, changes a
  review header when it simulates a changed review on 2.1.341, and its tall
  question is taller than 24 rows on both frames.

Acceptance: with official Claude Code 2.1.341 the four native suites pass
(`tests/test_claude_approval_native.py`, `tests/test_claude_safety_native.py`,
`tests/test_claude_questions_native.py`,
`tests/test_claude_permission_native.py`), and they still pass on the
manifest's pinned releases. Fixtures captured from 2.1.341 join the committed
ones, which stay.

### 7b.1 Claude Code 2.1.346 (found 2026-12-12)

The frame of 2.1.346 is the frame of 2.1.341, with two changes:

- In a pane too short for every option, the options of a long list fold
  under a gray count row (`↓ 3 more`; `↑ 2 more` once the list scrolled).
  The panel stays whole, so it is not clipped and its legend shows, where
  2.1.341 drew the same question taller than the pane. A page with a count
  row is refused with the not-fully-visible reason, and a pane no client
  views grows for it as for a clipped panel; the committed tall question
  shows every option again from 30 rows at 80 columns.
- After the usage-limit choice `Wait here`, Claude Code asks the provider
  once more on its own, exactly as after a person's keys; 2.1.341 and
  earlier send nothing. The failed turn is not submitted again.

Acceptance: the seven prompt suites pass on 2.1.346 as on the pinned
releases. `tests/fixtures/claude-question-folded-80x24-2.1.346.txt` and
`claude-question-tall-80x30-2.1.346.txt` join the committed fixtures. The
frame model of section 8 reads a count row as part of the Claude question
frame.

## 8. The frame model

A new module (suggested `src/state/native_frame/`) owns one layout parser per
agent: Claude in D2 and D3, Codex and Kimi in D4. The parsers share the
key-hint grammar and the model:

```rust
struct Frame {
    kind: Notice | Choice,
    title: String,            // first text row of the frame, verbatim
    body: Vec<String>,        // verbatim rows between the title and the options, then footer rows
    options: Vec<FrameOption>,// label and description rows, verbatim
    selected: usize,          // index of the marked option (Choice)
    hint: Option<Hint>,       // parsed key bindings; None when the panel prints none
    complete: bool,           // the top of the frame is on screen
    multi: bool,              // option state glyphs or a dashed separator inside the options
    editor: bool,             // the hint offers an edit binding
    sectioned: bool,          // a full rule divides the options
    fingerprint: String,      // canonical identity of everything shown
}
```

`parse(screen)` is pure: it reads the pane text only, never the session
record. Everything below is layout. No parser string in this module is
compared with a title, a label or an explanation.

Sections 8.3 to 8.6 define Claude's frame. Codex and Kimi get their own top
and bottom rules (8.7 and 8.8) and share the key-hint grammar, the option
rules of 8.4 and the flags. A frame without a key hint is read for Claude in
this change. D4 reads one for Codex or Kimi only when a committed fixture
shows it. That Enter confirms a choice without a hint is Claude's convention
in this change; D4 adopts it for Codex or Kimi only together with such a
fixture.

### 8.1 Rows and columns

Rows are the pane's plain lines with trailing spaces removed and leading
indentation kept. Columns count characters. A marker followed by a plain
space (U+0020) occupies two columns. Claude's composer follows the same
marker with a non-breaking space (U+00A0); that row is not a marker row.
Captures are bounded as today (512 KiB) and refuse control characters other
than tab.

### 8.2 Key-hint grammar

A hint row is one or more bindings, separated by `·` or by runs of two or
more spaces, or written without separators when every binding begins with a
key token (Codex: `enter submit  ^] skip  shift+→ main prompt`). A binding is
one or more key tokens, an optional `to` or `for`, and free action text. An
action has no punctuation at its ends: `Press Enter to continue…`, which Claude
Code 2.1.296 to 2.1.314 print on the security notice, is the action `continue`,
the same prompt as the `Press Enter to continue` of 2.1.346.

Key tokens are compared ignoring letter case: `enter`, `↵`, `return`, `esc`,
`escape`, `tab`, `space`, the arrows, alone or joined by `/` (`↑/↓`,
`←/→`), `ctrl+…`, `shift+…`, `alt+…`, `cmd+…`, `^x`, function keys, single
letters and digits, and key names joined by `/` (`1/2/3`, `Tab/Arrow`).
A binding begins with one or more key tokens.

A hint may wrap onto several rows. A row continues the hint above it when
the text above ends inside a binding: after `·`, after a key token, or after
`to` or `for`. Such rows are joined and read as one line. A hint never
contains a rule, a marker row or a numbered row, and an option row above a
hint never becomes part of it, even when its label begins with a key name.

The frame needs three facts from a hint:

- `confirm`: the action of the Enter-family binding, if there is one. When
  the panel prints no hint, or a hint without an Enter-family binding, Enter
  confirms by the agent's convention and `confirm` is read as `confirm`
  (owner decision of 2026-12-11). A hint that gives Enter another meaning
  keeps that meaning.
- `edit`: a binding whose key is a control combination and whose action
  begins with `edit`.
- The bindings in canonical form, for the fingerprint.

When the panel prints no hint, the last two are absent.

### 8.3 Claude frame

- **Bottom.** A prompt is the bottom panel of the screen: it stands where
  the composer would be. After trailing blank rows are dropped, the screen
  ends with a key hint, or with the option list when the panel prints no
  hint. At most one more row may follow, across at least one blank row: a
  status line such as a retry countdown. It is never a marker, numbered,
  rule or hint row.
- **Top.** The nearest boundary row above the options: a row that begins
  with at least 20 identical line-drawing characters (`─ ▔ ═ ━`) and ends
  with the same character, so that a status label printed inside the rule
  still counts, or a box edge. Dashed separators (`╌ ┄`) are not boundaries:
  they divide sections inside one panel. When the screen has no boundary
  row, the welcome header
  `Welcome to Claude Code <version>` as its first non-blank row, followed by
  decoration rows only (characters `. * █ ▓ ▒ ░ ▄ ▖ ▗`).
- **Complete.** A rule-topped frame is complete: anything above the rule is
  transcript or launcher output. A header-topped frame is complete only when
  nothing but blank rows precede the header. A frame that lost its rule or
  header to clipping is not complete.
- The frame's rows are those between the boundary and the bottom.
- The bottom rule is what keeps transcript rows out, before and after the
  first conversation alike. Claude Code ends every screen with its composer,
  with a prompt, or, when the view is scrolled back or the composer draft is
  folded, with a labelled rule (`─── ↑ 3 more ───`, `─── ↓ 1 more ───`) and
  its footer. The composer and the fold indicator never end with an option
  list.

### 8.4 Choice

The frame contains exactly one marker row: a selection marker, a plain space
and a non-empty label, and that row is an option. Claude's marker is `❯`.
Two or more marker rows mean no frame.

Options are the rows of one list that reaches the bottom of the frame:

- **Numbered.** Option rows match `N. label` or `N) label`, numbered from 1
  without a gap, each row at its own indentation.
- **Unnumbered.** The contiguous non-blank rows around the marked row whose
  label starts at the marked row's label column.

In both forms:

- A non-blank row directly under an option row belongs to that option: a
  wrapped label or a description, at any indentation.
- Inside a numbered list a blank row, or a full rule, is crossed only when
  the next non-blank row is the next numbered option. Crossing a rule sets
  `sectioned`.
- A row that follows the options across a blank row and is neither the next
  option nor the hint is a footer row of the panel. It belongs to no option
  and is shown after the body.
- Any other row, or a wrong number, means no frame.
- There are at least two options and at most 30.

A label is the row's text after the marker and the number, with inner
whitespace collapsed. A description printed on the same row stays in the
label.

The title is the first row of the frame that is neither a welcome header,
decoration nor an option. The body is what stands between the title and the
options. The builder may show the row directly above the options as the
question and the rows above it as the body, if that reads better for every
fixture.

A frame must have a title or a body row above its options when it prints no
key hint, and always mid-session, as today's fallback requires: a list alone
under a rule is what a composer draft or a piece of transcript looks like.
Before the first conversation a hinted frame may begin directly under its
boundary.

Flags:

- `multi` when an option label begins with a state glyph (`☐ ☒ ☑ ◇ ◆ ◻ ◼ ● ○ ◉ ✔`
  or a bracketed state such as `[ ]`, `[✔]`), or when a dashed separator
  stands inside the options.
- `editor` when the hint offers an edit binding.
- `sectioned` when a full rule stands inside the options. Claude's question
  panel has a step header above its question and divides its options this
  way; one Enter does not finish such a panel.

### 8.5 Notice

The frame contains no marker row, and its hint begins with `press` and holds
exactly one binding. A notice always has a hint. The title is the first row
after the boundary that is neither a welcome header nor decoration. The body
is every other row, verbatim.

### 8.6 What is not a frame

Each case comes from a committed fixture or a capture of 2.1.341.

- **Composers.** Claude's composer keeps its own rows at the bottom: a
  marker row between two rules, then footer rows. A frame must end the
  screen, so a panel above an empty composer is no longer active. A draft is
  never an option list: the composer follows its marker with U+00A0, and a
  draft of numbered lines has no title between the rule and its first line.
  Codex's and Kimi's composers end with a footer that has no Enter or Esc
  binding (`? for shortcuts`, `! to run a shell command`).
- **Panels that are not a prompt.** Claude's effort panel has no marked
  option and its hint does not begin with `press`. Its theme chooser ends
  with a code preview. Neither is a frame.
- **Pickers.** Claude's `/model` picker is a frame whose Enter action is
  another one (`save`, `set as default`, `collapse`), so it is read-only
  while it is open, as today's startup fallback shows it. A list that Claude
  folds (`▸ More models`, `▸ 2 more`) shows the options on screen, and the
  fold row stays where it is printed, under the option above it. While Zerus
  drives a picker, the session's native-input lock is held
  (`startup_choice::driven`) and no universal card is produced, as for
  today's fallback.
- **Recorded question panel.** Claude's question panel is a `sectioned`
  frame: it is shown read-only with every option, and it is never answered.
  Today's fallback shows it cut at the rule, with three of four options. The
  panel of 2.1.341 has no rule inside its options (section 7b): a frame whose
  first non-blank row under its rule begins with `Ask` followed by two or more
  spaces, or by ` · ` (the forms `Ask  Release   Checks`, `Ask · Провайдер`),
  is that panel as well, shown the same way. One space and a word is an
  ordinary title (`Ask your admin first, then:`), which stays answerable.
- **Transcript and scrolled views.** The parser reads only the rows between
  the nearest boundary and the bottom of the screen, so a marker in the
  transcript above a boundary never counts. A multi-line prompt echo could
  look like an option list only as the last rows of the screen. Claude Code
  does not draw that screen: with the composer in view its rows follow, and
  in a scrolled or folded view the fold indicator and the footer follow.
  The six committed scrolled and folded composer fixtures yield no frame.
- **Codex's queue after Esc.** `› Queued follow-up one` above `Queued follow-up
  two` is an unnumbered two-row marked shape in the composer slot, without
  a hint, mid-session.

### 8.7 Codex layout (D4)

Codex panels have no rule or box edge. The marker is `›`, in column 0, 2 or 7
depending on the dialog; options are numbered; the hint is the last non-blank
row. A Codex frame is complete when nothing but blank rows or the session
header (`>_ OpenAI Codex (v…)`) precedes its first row on screen. The
mid-session overlays (a goal dialog over the transcript, a question with its
scroll position inside the hint row) are not in this change.

### 8.8 Kimi layout (D4)

Kimi dialogs are closed by a rule at the top and at the bottom. The hint is
directly under the title (trust, cache) or directly above the closing rule
(goal, question). Markers are `❯`, `▶` and `→`; numbering is `[N]`;
separators may be runs of spaces; descriptions may stand in the option
column with blank rows between option groups. A pager row (`←→ page · 1 / 2`)
or the notice `Enlarge terminal to review sources` means the panel is not
complete. The builder derives the option-group rule from the Kimi fixtures
and proves it against each of them before a Kimi frame is answerable.

### 8.9 Fingerprint

SHA-256 over the agent, the kind, the title, the body rows and footer rows,
each option's label and description, the canonical hint bindings when the
panel has a hint, and the flags, with every whitespace run collapsed.
Artwork, blank rows, line wrapping, the highlight, a status row after the
frame and the hint's letter case are not part of it. The fingerprint changes
when a word of what the person reads changes.

### 8.10 As planned and as executed (2026-12-12)

The frame model was planned in
`docs/superpowers/plans/2026-12-12-native-frame-model.md` and executed
inline on 2026-12-12; the plan's "As executed" section holds every ruling
of the run. The plan made eight calls under section 18. The code keeps
them:

1. **The title is the first text row of the frame.** The row directly
   above the options stays in the body.
2. **A Claude frame that lost its rule or header to clipping is no
   frame.** Every frame `parse` returns is `complete`. The field stays in
   the model for the Codex and Kimi layouts (8.7 and 8.8).
3. **Shown rows are trimmed, and the body keeps its blank rows**, so
   paragraphs survive on the card. A blank row directly under the title is
   layout and is dropped.
4. **Any modifier combination is the key of an edit binding** (`ctrl+`,
   `shift+`, `alt+`, `cmd+`, …, and `^x`).
5. **A count row inside the options** (`↓ 3 more`, `▸ 2 more`) **is a row
   of the option above it** and never a key hint, although it parses as
   one.
6. **The question panel is read-only by its tab row.** A frame whose
   first non-blank row under its rule is `Ask` followed by two spaces or
   by ` · ` sets `sectioned`. `Ask your admin first, then:` is an
   ordinary title and stays answerable.
7. **A title that wraps differently changes the fingerprint** when a word
   moves between the title and the body.
8. **The fingerprint joins the words of the body, and of each option's
   description, with single spaces.**

Execution refined 8.4 in one place. In an unnumbered list a label that
wraps continues at the label column, where an option starts (Claude Code
2.1.346 at 46 columns, pinned in the module's tests), so layout alone
reads the continuation as another option; "at any indentation" holds for
numbered lists only. The real options keep their indexes, and choosing
the fragment is refused before any Enter, because the chooser re-parses
after each arrow.

Every committed Claude screen has a binding expectation in the module's
tests: the frames one Enter answers, the read-only ones with the reason
Enter does not confirm, and the screens that are no frame.

## 9. The universal card

Source `native_prompt`, question id `native-prompt:<hash>`, item id
`prompt`, header `Terminal`. It is produced only when no reviewed parser
produced a card for the session (section 11).

```json
{"question_id":"native-prompt:<hash>","question_hash":"<hash>","tool_call_id":"native_prompt",
 "agent_id":"main","run_id":"…","conversation_id":null,"created_at":0,"source":"native_prompt",
 "can_answer":true,"answer_transport":"claude_tui","answer_unavailable_reason":"",
 "questions":[{"id":"prompt","header":"Terminal","question":"<title>","body":"<verbatim rows>",
   "multi_select":false,"allow_other":false,
   "options":[{"id":"1","label":"<native label>","description":"<native rows>"},…]}]}
```

- The hash covers the fingerprint and the run binding (run, conversation,
  pane, pid, process start, expected id), as the reviewed cards do.
- A notice has one option `{"id":"continue","label":"Continue"}` when it is
  answerable, and none when it is read-only. Its body ends with the hint row,
  as the security-notice card does today.
- A choice lists the native options with ids `1` to `n`, in screen order, and
  their description rows. Nothing is selected in advance.
- `created_at` is 0 before the first conversation and the session's
  `attention_started` or `last_event_at` afterwards.

The card is answerable when all of these hold:

- the frame is complete;
- the session waits for its first message (`input::first_message_candidate`):
  a record that is resuming, being bound to a conversation or forking gets the
  card read-only;
- a notice: its one binding is Enter with the action `continue`
  (`Press Enter to continue` in any letter case);
- a choice: it is neither `multi`, `editor` nor `sectioned`, and its
  confirming action (section 8.2) is one of `select`, `confirm`, `continue`,
  `submit`, `choose`;
- the agent owns its terminal in the drivable state the answer engine
  requires before its first key (`input::checked_terminal(record, false)`),
  checked when the card is produced.

Otherwise the same card is read-only with the reason `Answer this in
Terminal.`, which the clients already show for a read-only terminal card.
A divided list is read-only even when the agent recorded no request: one
Enter does not finish it. A frame without a key hint is answered like any
other: the same arrows and the same single Enter.

### 9.1 As planned and as executed (2026-12-12)

The universal card was planned in
`docs/superpowers/plans/2026-12-12-universal-native-card.md` and executed
inline on 2026-12-12 after the frame model; the plan's "As executed"
section holds every ruling of the run. The plan made nine calls under
section 18. The code keeps them:

1. **The card is answerable only for a fresh first message.**
   `input::first_message_candidate(record)` joins the conditions above. A
   record that is resuming, being bound to a conversation or forking gets
   the card, read-only.
2. **Claude's generic read-only fallback is replaced, not kept beside the
   card.** The theme card keeps its reviewed parser first. A Claude panel
   the frame model refuses yields no card.
3. **A read-only universal card keeps the fallback's transport and option
   shape:** `answer_transport` is `""` and each option is `{"id",
   "label"}` plus `"description"` when the option has description rows.
4. **`hgs answer` on a read-only universal card** fails with `This prompt
   is read-only; answer it in Terminal` and sends nothing.
5. **The notice's body ends with its hint row**, as the security-notice
   card does. A choice's body is its text only.
6. **Two scripted trust tests changed meaning**, as the owner decided
   (17.2): a trust panel with unrelated output above it, and one for
   another folder, are answerable universal cards. The stale answer still
   reaches neither.
7. **The iOS change is compiled by CI**, because the author's machine has
   no Swift toolchain.
8. **`clear_context::STARTUP_CHOICES` does not grow.** The universal card
   exists only before a conversation; D3 revisits it.
9. **A prompt taller than its pane yields no card**, as the fallback did.
   Growing an unviewed pane for a clipped prompt is left to D3.

Execution refined the answer engine in one place. One arrow may move the
native highlight past a row: in an unnumbered list the continuation of a
wrapped label is a row of the option it belongs to (8.10), so reaching the
real option past its own fragment takes a mode the universal card passes
and no reviewed chooser does. Enter still follows only an observed
highlight equal to the chosen index.

Execution refined 8.2 in one place. Claude Code 2.1.296 and 2.1.314 print
the security notice's hint as `Press Enter to continue…`, and the first
grammar read the action `continue…`, so the notice was a read-only card on
those releases. An action now loses the punctuation at its ends, as it
loses letter case and spacing; the three notices are one prompt.

## 10. Answering a universal card

`hgs answer` takes the universal source on the person's request, with the
same authority folder trust has today and no new caller restriction.

1. `available`: re-read the run identity, capture the pane, parse the frame.
   The fingerprint must equal the card's hash. Otherwise nothing is sent:
   `The agent's prompt changed; nothing was sent`.
2. The option id gives the chosen index (`continue` is 0). The existing
   engine in `src/state/kimi_tui_choice.rs` drives the frame with its frame
   parser as `parse`: it returns the hash and the marked index. Arrows move
   the native highlight one row per key, and each key is sent only after the
   identity and the whole frame are verified again. Enter follows the 150 ms
   confirmation guard.
3. Delivery is acknowledged when, after the single Enter, the pinned process
   still owns the pane and no longer shows the answered fingerprint. The next
   frame may be the composer, another prompt or any other screen; a blank or
   unreadable screen acknowledges nothing. The agent process exiting right
   after Enter also counts as delivered, because a choice such as Quit
   legitimately ends it.
4. Everything after the first key that is not acknowledged is
   `delivery uncertain` and is never replayed. The receipt and journal entry
   are those of every terminal choice (`tui_choice` in
   `src/state/questions.rs`).

The engine gets one new entry point for this shape: confirmation guard on,
exit expected, transient loss of the drivable state after Enter tolerated
until the existing two-second deadline. No existing caller changes behavior.

## 11. The reviewed path keeps precedence

- `collect` (`src/state/questions.rs:320-423`) and `terminal_chooser`
  (`src/state/journal.rs:1095-1121`) keep their order. The universal card is
  the last producer, where `startup_choice::current` and
  `claude_approval::terminal_choice` are today.
- D3 replaces `claude_approval::terminal_choice`. Its card keeps every guard
  of `bottom_choice` (`src/state/claude_approval.rs:446-482`): a numbered
  list consecutive from 1, one marked option, a title between the nearest
  rule and the options, only while the saved phase is `input` or `approval`
  and no pause or error is active. It adds the bottom rule of section 8.3,
  which `bottom_choice` does not have. `chooser_visible`, which keeps an
  answered card visible until the chooser closes, is unchanged.
- While a reviewed parser matches, its card and its semantics are unchanged.
- A tool approval or question that the agent recorded (`pending_approval`,
  an active question tool) stays on its reviewed path. When that path
  cannot prove the panel, the card is read-only as today; the universal card
  does not answer it.
- The Claude theme card and the Codex sandbox card stay read-only while
  their reviewed parser matches.
- Never automatic. The universal source is not added to the automatic-approval
  selectors (`src/approval_log.rs`, `client/core/src/approvals/automatic.rs`),
  the Teams standing confirmation (`src/desktop/teams/confirm/policy.rs`),
  the routed sources (`client/core/src/desktop/question_route.rs`) or the
  desktop deferred answer (`client/core/src/desktop/deferred_answer.rs`).
  Its id prefix is added to the person-only lists
  (`src/state/parent_link.rs:276`, `client/core/src/desktop/question_route.rs:55-62`)
  and it is classified in `src/desktop/question_route/tests.rs`.

## 12. Status and gates

Before the first conversation the universal card sets the same status as
today's fallback (`src/state/journal.rs:1062-1073`): activity `busy`, phase
`input`, the card id as `attention_id`, and a detail sentence:
`<Agent> is waiting for your choice` or `<Agent> is waiting for you to
continue`. The first message cannot be sent meanwhile.

Mid-session, the saved phase must already be `input` or `approval`, as for
`claude_terminal_choice`. A universal card mid-session stays dismissable with
Dismiss and clear, like the card it replaces.

## 13. Clients

- Desktop core: the source joins `TERMINAL_ONLY` and `REFRESHED`
  (`client/core/src/questions.rs:123-140`), so the read-only variant renders
  as today and a redraw keeps the person's selection. `startup_request`
  (`client/core/src/actions.rs:1651-1680`) accepts an empty conversation for
  it. The label `Continue` is Zerus's own text and is shown through the
  catalog (`Continue` is already translated); every other label stays
  verbatim. No change in the desktop UI.
- iOS: the prompt and body of a universal card are literal, not Markdown
  (`mobile/ios/Zerus/Conversation/QuestionCard.swift:257-298` renders every
  non-approval source as Markdown today).
- Android: no change. An unknown source with `can_answer` and options already
  shows Send and requires a tap on the option.
- Relay and connector: no change. The `answer` operation already accepts an
  empty conversation.

## 14. Verification

A throwaway model of the Claude layout (Python, outside the repository,
revised 2026-12-11 after the owner's decisions) was run over the 60
committed Claude screen fixtures, the 2.1.341 captures and the screens
committed in `src/state/claude_approval.rs`. It is evidence for the rules,
not product code.

| Committed Claude fixtures | Frames |
|---|---|
| Folder trust (2), resume, usage limit, security notice, auto-mode consent (5), the review step of a question (3), Bash safety panel | 14 answerable |
| `/model` picker (7), question panels: single, multi, other, revisit (10) | 17 read-only |
| Composers, scrolled and folded views (22), approval-state composer screens (4), effort panel, theme chooser, clipped question | 29 none |

The 2.1.341 captures give the same result: the notice at six terminal sizes,
trust, resume and the login chooser are answerable (the chooser at four
sizes), and the notice clipped to ten rows is none. The committed mid-session
screens keep their cards: "Session paused" (no hint, a status row after the
options) is an answerable frame, the model-switch panel (a status row after
the hint, a rule inside the options) is read-only with every option, and the
idle composer draft is none.

A 2.1.341 capture of the unreviewed **Detected a custom API key in your
environment** prompt (five sizes, 60x18 to 110x30) is a fixture candidate for
D2: no reviewed parser reads it today.

- **D1 on official agents.** The three native suites pass on 2.1.341 and on
  the manifest's pinned 2.1.296 and 2.1.314. The opt-in agent-hint contract
  (`tests/test_agent_hint_native.py`) is not a D1 gate: it runs only with
  sealed inputs on the pinned releases, after the `native-agent-hint` label or
  a manual run.

Mutations keep recognition: a replaced word or number, the artwork removed,
the text re-wrapped, the hint in another letter case, in another separator
or wrapped onto two rows, blank rows removed, the highlight moved, a status
row added, the hint removed, a hint that names no Enter action. A second
marker, a removed highlight, one option only, a gap in the numbering, a
clipped top rule, a composer under the panel, two rows after the hint, and
an embedded copy of the notice give no frame. A hint that gives Enter
another action (`exit`, `accept`, `save`), an edit binding and option state
glyphs give a read-only frame. A prompt echo above the composer, and a
prompt echo in a scrolled view above the fold indicator, give no frame.

- **Fixtures.** The builder lists, for every committed agent screen fixture,
  the frame expected or none with the reason. All 66 prompt fixtures and all
  62 non-prompt fixtures must match that list. Codex's goal overlay and
  Claude's effort panel yield no frame.
- **Mutations** of the prompt fixtures: a replaced word, another letter case
  in the hint, blank rows removed, the artwork redrawn, the text re-wrapped
  at another width, the highlight moved, the hint removed. Each keeps the
  same recognition; only a changed word changes the fingerprint.
- **Repository harness** with the scripted agents: the card appears; one
  answer sends exactly the expected keys, for a frame without a key hint as
  for one with it; a changed frame sends nothing; an uncertain Enter is not
  replayed; a reviewed card wins over the universal one; a divided list is
  shown read-only and gets no key.
- **Official agents** in an isolated profile, per delivery. For the notice:
  Claude Code is launched through the real `hgs` supervisor with a theme not
  yet chosen and a pre-approved fixture API key, so the supervisor confirms
  the theme and the notice follows; Activity answers it with one Enter and
  the trust panel follows.
- **Mid-session (D3).** No official-agent scenario is known that shows an
  unrecorded Claude prompt on demand, so the scripted harness proves the
  answerable path, with and without a key hint. With the official agent, D3
  proves precedence: a recorded tool approval and a recorded question show
  their reviewed card and no universal card, and the existing Claude native
  suites keep passing. `/add-dir` in an authenticated official session is the
  candidate for a real unrecorded hinted prompt. The builder checks whether
  it prints the trust panel and adds that native scenario if it does.
- The three repaired native suites pass against the latest release (D1).
- Client core tests for the answerable, the read-only and the notice card.
- **CI harness** (`tests/test_agent_hint_native.py`). `startup_answer` still
  raises on an answerable card it does not know.
  `readonly_startup_frame` also accepts an identity-bound read-only
  universal card, so the harness can wait on it as it waits today. Every
  suite that launches official Claude with credentials seeds
  `hasCompletedOnboarding` (read on 2026-12-11: directly or through a shared
  `setUp`), and such a profile does not show the notice. The unauthenticated
  theme suite goes from the theme chooser straight to the login chooser, on
  2.1.341 as before. That chooser is an answerable universal card now, so
  the suite asserts that no key reached it and that it is still on screen,
  instead of asserting that every card is read-only. The notice is covered
  only by its own scenario, and a new suite that launches official Claude
  with credentials keeps seeding the flag.

## 15. Documentation

`docs/reference.md`: the startup-prompt section states the universal card
and its rules; "Any other chooser … appears read-only … Zerus never answers
it" is replaced; the security notice and the Claude 2.1.341 hint are
described. `docs/ci-and-aur.md` where it names the read-only startup
fallback.

## 16. Compatibility

- An older peer produces no universal card; its sessions keep the old
  fallback.
- An older desktop, Android or iOS client renders the universal card through
  the generic question path: `can_answer`, options, Submit. Only the
  translated `Continue` and the literal body on iOS need the new client.
- No stored format changes. Receipts and journal entries use the existing
  terminal-choice shape.

## 17. Decisions and calls

### Decided by the owner on 2026-12-11

The owner read revision 3 in the author's session and decided:

1. **No new caller restriction.** A universal card has the answer authority
   folder trust has today, so any caller that may answer folder trust may
   answer any universal card. Today `hgs answer` refuses an agent's answer
   for two sources by id prefix (`src/cli.rs`, `forwarded_answer_input`):
   Codex's sandbox setup, which is the person's alone, and Kimi's context
   choice, which only a verified launch parent may give locally for that
   exact child. Both hold while their reviewed parser matches. If their
   wording drifted, the universal card would answer with folder-trust
   authority.
2. **A trust panel for another folder is answerable.** Two cases that are
   read-only today become answerable universal cards: a trust panel for a
   folder other than the launch folder (for example after `/add-dir`), and a
   trust panel with unrelated output above it. The person reads the folder
   and the text on the card, as in Terminal.
3. **Enter confirms.** A panel that prints no key hint is answered with
   Enter, by the agent's convention. The author had proposed to show such
   panels read-only; the owner chose answering.

### Calls made in this document

Each is the author's call, open to the owner to change.

1. Startup prompts come first for every agent; Claude's mid-session prompts
   follow in D3; Codex and Kimi mid-session prompts are not in this change.
2. Enter confirms by convention also when a hint prints other keys and no
   Enter action. Claude's Bash safety panel prints `Esc to cancel · Tab to
   amend`, and the reviewed parser that answers approvals sends Enter. A
   hint that gives Enter another meaning keeps it. A panel that offers an
   edit binding, or that takes several selections, is read-only.
3. A frame may stand without a key hint before and after the first
   conversation alike, with a title or a body row above its options. The
   author had proposed to keep unnumbered lists without a hint out of
   mid-session; the bottom rule of section 8.3 covers both forms.
4. A list divided by a rule, Claude's question panel among them, is shown
   read-only with every option and is never answered: one Enter does not
   finish it.
5. A notice is shown only when its hint begins with `press`, and is
   answerable only for `Press Enter to continue`. Any other Enter action
   (`accept`, `open settings`, …) is shown read-only, because the single
   action's meaning is that one word.
6. A choice is answerable only for the five confirming actions listed in
   section 9. Pickers such as Claude's model picker use other actions and
   stay read-only.
7. A recorded request keeps its reviewed path even when that path is
   read-only. Only prompts the agent did not record reach the universal
   answer.
8. There is no second Confirm for an option that reaches beyond one request
   on a universal card. Recorded approvals, where such options usually occur,
   never reach it. In a Claude session without Zerus's hooks the tool
   approvals are unrecorded, and the universal card answers them with their
   native labels, as Terminal does. An option such as "… don't ask again …"
   is sent as chosen.
9. The agent exiting right after Enter counts as delivered.
10. Claude's `/model` picker appears as a read-only card while it is open,
    mid-session as well, where today only some of its layouts do.
11. D3's answerable path is proven by the scripted harness. Official-agent
    coverage proves precedence, plus `/add-dir` if it prints the trust panel.
12. Two panels that are read-only by decision today (Codex sandbox setup,
    Claude's manual theme choice) stay read-only while their reviewed parser
    matches. If the sandbox panel's wording changed, it would appear as a
    universal answerable card; it runs on Windows only and cannot be
    exercised on this machine. The theme panel ends with a code preview, so
    if its wording changed it would show no card.
13. The option `Continue` is Zerus's label, translated on the desktop and
    verbatim on phones.

## 18. Left to the builder

Module and function names; the exact token tables of the key-hint grammar;
the option-group rule of the Kimi layout and the details of the Codex
layout, each proved against that agent's fixtures; the list of expected
frames per fixture; test case lists and fixture file names; how the trust
parser is restructured; the i18n mechanics of the `Continue` label; whether
the row directly above the options is shown as the question; whether
`chooser_visible` keeps `bottom_choice` or reads the frame parser.
