# Local models with Ollama

## Claude Code on an Ollama model (WhiteWh fork)

`hgs account add --ollama` creates a Claude Code account that runs a model Ollama
serves on the chosen machine; no Anthropic sign-in is needed. Choose the model
from Ollama's list (`GET /api/tags` on `http://127.0.0.1:11434`), the address Claude
Code calls, an optional context window and an optional start command. The desktop
no longer offers Ollama as an agent of its own (owner, 2026-12-04): such an account
is a Claude account and New session lists it under Claude. To use a local model in
the desktop, choose OpenCode: a service Zerus starts finds Ollama, llama.cpp
server, LM Studio and vLLM at their usual local addresses and offers their
models as `hgs-local-*` providers, and a server elsewhere is added in Settings >
Model servers ([OpenCode](opencode.md#model-servers)). A model server is one
machine or gateway; Claude Code, Codex and OpenCode each use it, and a
model-catalog/2 row serves all three (Model servers in `docs/reference.md`).
The CLI is

```sh
hgs account ollama-models [--endpoint http://127.0.0.1:11434]
hgs account add local-qwen --provider claude --label "Local Qwen" --ollama qwen3.8-cc:latest \
  [--endpoint http://127.0.0.1:11500] [--context 262144] [--prepare "python proxy.py qwen3.8-cc:latest"]
```

The profile stores these in `.hgs-local-model.json`. Its sessions start with
`ANTHROPIC_BASE_URL` and `ANTHROPIC_AUTH_TOKEN=ollama`, every model slot
(`ANTHROPIC_MODEL`, the Opus, Sonnet and Haiku defaults, the small fast model, the
subagent and the auto-mode classifier) set to the model,
`CLAUDE_CODE_EFFORT_LEVEL=unset`, a 30-minute request timeout,
`CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1` and, when set,
`CLAUDE_CODE_MAX_CONTEXT_TOKENS`. Ollama serves the Anthropic API itself; a model
whose chat template rejects Claude Code's mid-conversation system messages can
sit behind a rewriting proxy. When the address does not answer, a new session
first runs the start command detached and waits up to 20 seconds for it. On
Windows the start command splits at spaces outside double quotes, so paths keep
their backslashes. Such an account reports **Local model** instead of plan
limits and needs no sign-in.

## Qwen Code (WhiteWh fork)

`hgs qwen PROJECT` starts Qwen Code (the `qwen` CLI, 0.27.4 or later) as a tracked
agent beside Claude Code, Codex and Kimi: its hooks track the session's state, a
session resumes with `qwen --resume ID`, Zerus's bypass mode passes
`--approval-mode yolo`, and its account folder is `QWEN_HOME` (`~/.qwen` for
`native-qwen`, listed wherever `qwen` is installed). An account of
`--provider qwen` signs in inside Qwen Code itself (`/auth`).

Zerus starts Qwen Code with its scrollback rendering: `ui.useTerminalBuffer` is
false in a defaults file that `QWEN_CODE_SYSTEM_DEFAULTS_PATH` names
(`qwen-defaults.json` in the state folder). Qwen Code's default "virtualized
history" redraws the whole screen on every frame and tracks the mouse, so in a
Zerus terminal a wheel scroll moved both views and the pane shook. Measured with
Qwen Code 0.27.4 behind the Windows session host, a streamed answer costs about
53 KB/s of terminal output in the virtualized view and 21 KB/s with scrollback
rendering, and a typed character 5.8 KB against 1 KB. The setting is read when
Qwen Code starts: a session started before it (or by an older `hgs` on a peer)
keeps the virtualized view until it is restarted. There, scrolling is Qwen
Code's own: the wheel, Page Up/Down, Shift+Up/Down and Ctrl+Home/End, which
Terminal passes on while a program draws the whole screen (see the Terminal
keys in `docs/reference.md`). With scrollback rendering, Terminal scrolls its
own lines, which on a Windows computer include what the session printed before
the terminal connected. The user's own
Qwen settings still override it, and a `QWEN_CODE_SYSTEM_DEFAULTS_PATH` the user
set is kept. The same file adds a bare `Agent` ask rule: Qwen Code otherwise
starts a subagent without asking, and the rule asks before every launch whatever
its description. Qwen Code unions ask rules across settings files; YOLO still
runs without asking. A Qwen subscription account shows its plan (Lite, Plus or Pro) in
the composer's chip; Qwen reports its credits only once they run out.

Activity, conversation history and search read the person's prompts and the
model's replies (without its thoughts or tool calls) from Qwen Code's
`projects/<folder>/chats/<id>.jsonl`. Clear input reads and clears its draft, and
`/clear` and `/compact` run in its composer. Accounts and team members choose its
`--approval-mode` (Plan, Default, Auto edit, Auto, YOLO; the account's own mode is
`tools.approvalMode` in its settings); team rights map read to Plan, write to
Default and the wider profiles to Auto edit. Usage analytics count Qwen Code under
`other` until every client knows the provider.

A Qwen Code account on a model server keeps the server in its own
`settings.json`, as Qwen Code writes it:

```json
{
  "env": {"GB10_API_KEY": "sk-..."},
  "modelProviders": {"openai": [{"id": "qwen3.8-flash-next", "name": "qwen3.8-flash-next",
    "baseUrl": "http://192.0.2.79:4000/v1", "envKey": "GB10_API_KEY"}]},
  "security": {"auth": {"selectedType": "openai"}},
  "model": {"name": "qwen3.8-flash-next"}
}
```

Such an account reports the model server's address as its `gateway`, so a client
shows the server's speed instead of limits (Model servers in `docs/reference.md`).

## Hermes Agent (WhiteWh fork)

Zerus starts Hermes Agent (Nous Research, verified with 0.23.2 on Windows) as
a tracked terminal agent: `hgs hermes DIRECTORY`, or Hermes in New session once
`hermes` is on the computer's PATH. Hermes keeps its own provider and model in
its home (`%LOCALAPPDATA%\hermes` on Windows, `~/.hermes` elsewhere, or
`HERMES_HOME`); set them there with `hermes setup` or `hermes model`. For a
model on GB10, choose the custom OpenAI-compatible provider with the gateway's
`/v1` address. The native account is `native-hermes`; its permissions stay in
Hermes's configuration, and `--yolo` in a launch's arguments skips its
approvals.

- **Hooks.** Hermes runs shell hooks from its configuration and deep-merges a
  managed layer over the user's file. Zerus never edits `config.yaml`: a
  session it starts gets `HERMES_MANAGED_DIR` naming Zerus's own layer
  (`hermes-managed/config.yaml` in the hgs state), which holds only hgs's
  `__state hook`, and adds those exact `(event, command)` pairs to Hermes's
  consent list (`shell-hooks-allowlist.json`). An administrator's managed
  scope (`HERMES_MANAGED_DIR` or `/etc/hermes`) stays in force; such a session
  is not tracked by hooks. The layer replaces a hook the user configured for
  the same Hermes event while Zerus's runtime serves it.
- **One runtime per home.** Hermes 0.23 runs every client's turns in a runtime
  shared by its home, started with the first client's environment, so a
  hook's own variables may belong to another session. A fresh start therefore
  opens `hermes chat -c zerus-SESSION_ID-RUN --create-if-missing`; a hook finds
  its session by that title in Hermes's `state.db`, and a session Zerus did not
  start is ignored. A runtime started outside Zerus (another `hermes` running
  before it) has no hgs hooks until it exits; Hermes ends an idle runtime after
  ten minutes.
- **Status and Activity.** Hermes's events become the ones Zerus tracks:
  `pre_llm_call` the prompt, `on_session_end` the turn's end, the tool calls,
  and an approval (`pre_approval_request`) or a clarifying question waiting
  for you. Zerus keeps each session's turns in a Claude-format transcript
  (`hermes-transcripts/CONVERSATION.jsonl`) whose first line names the Hermes
  session; the conversation is a UUID derived from Hermes's `local-…` id, and
  Resume opens that session with `--resume`.
- **Input.** Zerus types into Hermes's prompt only when it is empty (`❯` below
  its rule with only the italic placeholder). A busy turn's prompt would
  redirect the turn and an approval's would answer it, so a message waits for
  the turn to end. Answer approvals and questions in Terminal; Fork, Clear and
  Compact are not available for Hermes yet.

## Codex on an Ollama model

The agent and the inference provider are separate choices. Codex owns tools,
permissions, conversation history and agent state; Ollama runs the selected model.
Zerus connects to Codex through its existing adapter. The model runs on the computer
hosting that session, including when you control it from another computer or Android.

## Check the inference host

Run these commands on the computer that will host the agent:

```sh
codex --version
ollama --version
ollama list
ollama ps
```

Use an installed model that supports tools. Embedding models such as `nomic-embed-text`
and `bge-m3` do not run a coding agent. The example below uses `qwen3-coder:30b` and
Ollama's local endpoint, `http://127.0.0.1:11434`.

Current Codex uses the Responses protocol, served by Ollama at `/v1/responses`.
Chat Completions compatibility alone is insufficient. See the official
[Codex local-provider configuration](https://learn.chatgpt.com/docs/config-file/config-advanced#oss-mode-local-providers)
and [Ollama Codex integration](https://docs.ollama.com/integrations/codex).

## Create a separate local Codex profile

A dedicated Zerus account keeps the local model settings and native history separate
from your cloud Codex account. It does not require an OpenAI login. Create it once on
the inference host:

```sh
hgs account add local-ollama --provider codex --label "Local Qwen"
```

The command reports the profile's `home`. Append the following settings to its
`config.toml` (normally `~/.config/hgs/accounts/local-ollama/config.toml`). Keep the
`cli_auth_credentials_store = "file"` entry created by Zerus:

```toml
model_provider = "ollama"
oss_provider = "ollama"
model = "qwen3-coder:30b"
model_context_window = 32768
model_auto_compact_token_limit = 24576
web_search = "disabled"
approval_policy = "on-request"
sandbox_mode = "workspace-write"
```

Setting `model_provider` explicitly matters: a fresh Codex 0.162.1 profile with only
`--oss` can still show OpenAI login onboarding. Do not define
`[model_providers.ollama]`; Codex reserves that built-in provider ID. Its built-in
provider uses the local Ollama Responses endpoint. A different HTTP inference
endpoint requires a separately named custom Codex provider with `wire_api = "responses"`,
instead of overriding `ollama`.

Ollama recommends at least 64k context for Codex. The 32k setting above is a bounded
starting point for the 30B model on a 24 GB GPU shared with speech inference. Confirm
the actual allocation with `ollama ps`; the model's advertised maximum context is
not the loaded context. Larger contexts need more memory and may offload to the CPU.
Changing Codex's context setting is not a reason to restart the Ollama service.
See [Ollama context length](https://docs.ollama.com/context-length).

## Start and continue a session

Choose an existing project directory, then launch on its owning computer:

```sh
hgs codex /path/to/project --account local-ollama --new -n local-qwen --bare -- \
  --oss --local-provider ollama -m qwen3-coder:30b
```

`--bare` selects Codex directly instead of a project's `run_codex.sh`. The ordinary
Codex alternate screen is supported; keep its default for this example. On first
launch, review the folder-access and hook-trust prompts. Zerus tracking hooks must
be trusted for native state and conversation identity to appear.

The session appears as **Codex**, with **qwen3-coder:30b** as its model. Desktop and
Android can use the same session through their configured connection to this host;
they do not need a local copy of the model or direct access to Ollama's port.

Get the exact session name from `hgs ls`, rather than guessing its folder component.
For example, a project named `project` and the tag above produce
`codex/project/local-qwen`:

```sh
hgs inspect codex/project/local-qwen
hgs pause codex/project/local-qwen
hgs resume codex/project/local-qwen -d
hgs a codex/project/local-qwen
```

Pause is available when the agent is idle. Resume preserves the exact native
conversation, account home, `--oss`, local provider and model; it does not replay
the original prompt. Check that `conversation_id` before and after resume is equal.
Use `--fresh` only when you intentionally want a new conversation.

## Try a real coding task

In a new empty directory, create `calculator.py`:

```python
def total(values):
    return 0
```

And `test_calculator.py`:

```python
import unittest
from calculator import total

class TotalTest(unittest.TestCase):
    def test_total(self):
        self.assertEqual(total([2, 3, 7]), 12)

    def test_empty(self):
        self.assertEqual(total([]), 0)
```

Start the session in that directory and send:

> Run `python3 -m unittest -v`, fix `calculator.py` so `total` returns the sum,
> and run the tests again. Use the shell to edit the file. Do not install anything.
> Remember the marker `orange-otter-47` for the next turn.

After it finishes, pause and resume the session. Then send:

> State the marker from my previous request without reading files for it. Add an
> assertion that `total([-5, 2]) == -3`, actually edit the test file using the shell,
> and run `python3 -m unittest -v` again.

Verify the files and test output, as well as the final reply. This exercises tool
execution, edits, native state transitions and conversation continuity.

## Qualification and limits

On 2026-10-13, Codex 0.162.1 with Ollama 0.40.1 and the existing
`qwen3-coder:30b` Q4_K_M model passed this synthetic workflow on a 24 GB RTX 3090 Ti.
The run used private account/configuration/state, an isolated project and tmux
socket, with no cloud credentials. The speech service remained running.

The loaded context was 32,768 tokens. Ollama reported about 19.9 GB of GPU allocation;
total GPU use, including existing workloads, was about 23,089 MiB (22.6 GiB). One cold task took
about 30 seconds, and a short resumed task about 3 seconds. These are individual
fixture observations, not throughput or long-context benchmarks.

The initial model emitted `apply_patch` as a function call, which Codex rejected.
It recovered with a shell edit and the tests passed. This does not qualify every
Codex tool: Ollama/model support for custom/freeform tools can differ from native
OpenAI models. A stray `<tool_call>` marker also appeared in that first final reply.
The reproducible prompt above asks for shell edits. Review actual tool outcomes and
changed files; do not treat prose claiming success as evidence.

Zerus's empty-composer guard recognizes local-model footers using the exact confirmed
session model, or the explicitly saved launch model before the first native turn.
It retains the native cursor, placeholder, draft and terminal-ownership checks.
Unknown layouts remain blocked and can be completed in Terminal.

No full repository task, maximum-context run, simultaneous speech recognition, remote
client UI or other local model was qualified by this small example. Keep inference
host memory headroom and choose model/context limits for your actual workload.

## Qwen Code and Hermes Agent previews

Open **Accounts → Add agent account** to install the native CLI on the
computer that runs the session. Enable either preview in **Settings → Agents**
on that computer or run `hgs preview qwen on` or `hgs preview hermes on` in
a local terminal outside an agent session. Use `off` or `status` for the
same provider to disable it or read the current setting. Previews default
to off. Before an explicit choice, `HGS_PROVIDER_PREVIEW=qwen,hermes`
in the environment of that computer's `hgs` process still opts in to both
agents. A single name enables only that agent. A saved choice takes precedence
over the environment for that provider.

This switch controls account discovery and new tracked
sessions. Turning it off leaves saved sessions available for inspection,
stopping and exact CLI restore. The switch is required for a new launch
through Zerus even with `HGS_TRACKING=0`. Use the native CLI directly for
ordinary untracked work.

Use Terminal to review native startup, tool approvals and questions. Both
previews support tracked messages and Activity. Keep native confirmations
manual. Automatic approvals, deferred sends, direct Activity answers, Teams
and forks are outside these previews.

### Qwen Code

Configure the `qwen` CLI with `/auth` and use
`hgs qwen PROJECT --new`. The native account uses `QWEN_HOME` (normally
`~/.qwen`). Zerus also supports separate Qwen profiles. A selected
authentication type in `settings.json` indicates configuration, without
checking that credentials work. Qwen keeps its own approval mode unless an
explicit override is selected.

Zerus registers its tracking hooks in that account's `settings.json`.
Activity, history and search use prompt and reply text from Qwen's chat
log. Native context commands use `/clear` and `/compress`. When no system
defaults or custom settings paths are present, Zerus supplies scrollback
rendering and an ask rule for the Agent tool as defaults. User settings
still apply.

### Hermes Agent

Configure the native `hermes` CLI with `hermes setup` or `hermes model`.
For a local model, choose the custom OpenAI-compatible provider and its
`/v1` address. Select the classic CLI display for composer support. Use
`hgs hermes PROJECT --new`. Hermes keeps permissions in the native account
(`HERMES_HOME`, normally `~/.hermes` or `%LOCALAPPDATA%\hermes` on Windows).

Zerus supplies a separate `HERMES_MANAGED_DIR` containing tracking hooks.
Review the exact `hgs __state hook` command for each event in Hermes. Zerus
never grants hook consent, edits Hermes' own configuration or replaces an
existing managed policy. Tracking refuses to overlay existing hook lists
or ambiguous configurations.

Hermes shares a runtime across clients of the same home. If it was started
outside Zerus it may lack these hooks until that runtime exits. A new
session uses a title containing the Zerus session and run IDs. Hooks use
the native session record in `state.db` to match that title and the live
run. Keep the title in Hermes unchanged. A private transcript under
`hermes-transcripts` links the resulting conversation UUID to the exact
native session. Use Hermes' own terminal commands for context actions.

When the Hermes gateway runs as a background job of the session, Zerus
shows it in Background and can refuse Pause until it exits. Other clients
can share that gateway. Zerus leaves the process running.
