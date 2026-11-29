# Session switch Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans. Steps use checkbox (`- [ ]`) syntax.

**Goal:** `hgs switch` and a desktop Switch window that start a new session on another agent or account with a study-the-history prompt, archiving the old session by default.

**Architecture:** One state command composes the existing pause, archive and launch (the launch through this hgs executable as a child process, so every launch rule applies). The desktop calls it through one core action.

**Tech Stack:** Rust (`src/state`), Python integration tests with fake agents, `client/core`, SolidJS.

**Spec:** `docs/superpowers/specs/2026-11-28-session-switch-design.md`

## Global Constraints

- Source and target agents: `claude`, `codex`, `kimi`; the source needs a confirmed conversation.
- Archive by default; `--keep` skips it. Archiving happens before the launch.
- A busy agent is never stopped: the ordinary pause's refusal ends the switch with nothing changed.
- UI text has no separator dots; every `tr()` string has a Russian entry.

## Review Focus

1. A busy source session: refused, nothing archived or launched (Task 1 `test_a_busy_session_is_not_switched`).
2. Same agent and same name: the archive frees the name and the new session takes it (Task 1 `test_same_agent_same_name_takes_the_freed_name`).
3. A launch that fails after the archive: the error names the archive to restore (Task 1 `test_a_failed_launch_names_the_archive`).

---

### Task 1: `hgs switch`

**Files:** Create `src/state/switch.rs`; modify `src/state/archive.rs` (`manual` returns its archive ID through `manual_id`), `src/state/mod.rs`, `src/cli.rs` (route, usage, session command lists); test `tests/test_session_switch.py`.

**Interfaces:** `switch::run(args: &[String], dry: bool) -> Result<i32>`; `switch::prompt(record: &Value, archive: Option<&str>) -> String`; `archive::manual_id(name: &str) -> Result<String>`.

- [ ] Write failing tests: `test_switch_starts_the_new_agent_with_the_study_prompt_and_archives_the_old`, `test_keep_leaves_the_old_session_running`, `test_same_agent_same_name_takes_the_freed_name`, `test_a_custom_name`, `test_a_busy_session_is_not_switched`, `test_a_failed_launch_names_the_archive`; unit test `prompt_names_history_transcript_and_git`.
- [ ] Run, see them fail; implement; run them plus `test_fork test_fresh_session_lifecycle`; commit.

### Task 2: Desktop Switch window

**Files:** `client/core/src/actions.rs` (`Action::Switch { agent, account_id, tag, archive }`), `client/src-tauri/src/actions/busy.rs`, `client/src/types.ts`, `client/src/ui/sessions/{SwitchDialog.tsx,switch-ui.ts,ActionDialogs.tsx,actions-ui.ts,SessionDetail.tsx}`, `client/src/i18n.next-ru.json` (+ regenerated `i18n.ru.json`); tests in core actions, `switch-ui.test.ts`, `actions-ui.test.ts`.

- [ ] Failing tests: core `switch_invocation_names_target_and_archive_choice`; `switch-ui` account list and availability; dialog state.
- [ ] Implement; run `npm run check`, vitest, core tests, `check-ui-separators.py`, Tauri `cargo check`; commit.

### Task 3: Docs

- [ ] `docs/reference.md` section; `python3 scripts/ci/check-source.py`; commit.
