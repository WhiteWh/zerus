# Cursor CLI and Grok Build

Zerus can run Cursor CLI and Grok Build from **New session** on Linux and
macOS. Install [Cursor CLI](https://cursor.com/cli) or
[Grok Build](https://x.ai/cli) on the computer that runs the session. Open
**Accounts**, refresh the list and use the sign-in button for that CLI.
Complete the provider's own login in Terminal.

Both programs use the `cursor` provider. They have separate native profiles.
The Cursor editor and unrelated programs named `agent` are never selected.

| Choose in Accounts | Executable on PATH | Profile | ACP command |
| --- | --- | --- | --- |
| Cursor CLI | `cursor-agent` | `native-cursor` | `cursor-agent acp` |
| Grok Build | `grok` | `native-grok` | `grok agent --no-leader stdio` |

## Start a session

From a project folder, choose the installed profile you want. The equivalent
CLI commands for Cursor are

```sh
hgs account ls --provider cursor
hgs account login native-cursor
hgs cursor . --new -n review --account native-cursor
```

For Grok Build, use

```sh
hgs account login native-grok
hgs cursor . --new -n review-grok --account native-grok
```

Without an explicit profile Zerus uses the saved default. If you have not
chosen one, it prefers an installed Cursor CLI, then Grok Build. Use
`hgs account default native-grok` to change the default for new sessions.
Resume and archive restore keep the original program and conversation ID.
They require the CLI's ACP load capability and the original native session.

## Check subscription usage

Refresh **Accounts** or inspect the installed profile in Terminal.

```sh
hgs account inspect native-grok --refresh
hgs account inspect native-cursor --refresh
```

Inspection reads the sign-in verdict and available email from the selected
CLI's `whoami --format json`. When the executable reports unified Grok Build,
including under the name `cursor-agent`, Zerus reads `usage --json` for the
signed-in account. Accounts shows the reported plan, percentage used and
local reset time when available. It keeps both launchers separate even
when they use the same email.

The usage service can be unavailable while sign-in still works. Zerus
checks the login again even when the usage request fails. It shows a
meter only if the email and any native user ID still match. The ID is
compared in memory and never returned. Classic Cursor CLI has no verified usage
command here. Check the subscription in the native CLI in Terminal if
limits are missing. Account listing alone runs neither probe.

## Activity and controls

- Send text, read streamed replies and tool results, stop an active turn,
  and answer supported questions in **Activity**. Each answer applies to
  the exact outstanding request. Select the CLI's one-time permission
  choices manually. Persistent policy changes and automatic approvals
  are unavailable through this adapter.
- The model picker uses the catalog reported by a session for that profile.
  You can set a default for new sessions or pass a native ID with
  `hgs cursor . --new -n model-test --account native-cursor -- --model auto`.
  Live model switching, effort controls and attachments are unavailable.
- The attached ACP terminal accepts text, `/stop`, `/quit` and
  `/answer QUESTION_ID OPTION_ID` for one-time permission prompts.
  Use Activity for structured questions.
- To use native commands and the full CLI interface, start a separate
  terminal session with `hgs cursor . --new -n tui -- --zerus-terminal`.
  Zerus also selects Terminal when it cannot verify the CLI's ACP command.
  Terminal mode has no Activity messaging or question controls.
- The native CLI owns credentials. Zerus never imports token files or
  passes Cursor, xAI or Grok API keys from the environment. Sign-in is
  explicit. A signed-out ACP session reports how to sign in.

## Verification

Run `python3 scripts/ci/cursor-native.py --hgs target/debug/hgs` on a clean
Linux or macOS test machine to check the latest official binaries. The
check verifies package hashes, versions, account discovery, ACP v1,
load support and the signed-out session boundary. It sends no prompt.

Run `python3 -m unittest discover -s tests -p 'test_cursor_native.py'`
with a debug build of hgs and tmux for the private synthetic sessions.
They exercise both question formats, permission choices, stale answers,
delivery receipts, cancellation, disconnect, resume and archive restore.
End-to-end model responses require a separate signed-in, opt-in check.
