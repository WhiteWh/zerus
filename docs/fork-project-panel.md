# Fork: project panel and agent pool

WhiteWh fork. A project in the Sessions list is a unit you can select as well
as collapse. Selecting it shows its panel in the detail area: its folders,
the computers its agents run on and how each of them reaches the project, and
the defaults New session uses for it.

## Selecting and collapsing

- Click a project header to select the project. Its panel replaces the
  session view until you select a session or close the panel.
- Click the header's arrow to collapse or expand the project. Left and Right
  on the keyboard still collapse and expand it.
- The header's menu lists the agent pool under **Agent pool**: one click turns
  a computer on or off for this project.

## Where agents run

The pool is the list of computers that start this project's agents. Each
computer has a switch and a mode, and a change applies at once: the next
New session follows it, and so does the next Project tools call.

- **Its own project folder.** The agent works in the project's folder on that
  computer, as New session always did.
- **Project tools to this computer.** The agent runs on that computer, in its
  own working folder, and reaches the project's folder on this computer
  through Project tools (the `zerus_project` MCP server: project context and
  instructions, file read, search, edit and diff, and jobs). This mode needs
  the project's folder on this Windows computer and a Windows agent computer.

A Project tools computer needs its working folder and one **Connect**. Connect
does everything in one step, on the computer that holds the project's folder:

1. creates the project's Project tools profile for its folder there (the whole
   folder, read and write) when the project has none;
2. turns the computer on in the pool in Project tools mode, with its working
   folder, and adds that folder to the project as the computer's folder, so a
   session started in it belongs to the project as it starts;
3. pairs the two computers. With **Pair computers over the verified SSH
   connection** on, the pairing goes over the connection Zerus already uses
   for that computer, and the row shows **Connected** at once. Otherwise the
   row shows a code: open the project in Zerus on the other computer, where
   its panel shows the pairing request, enter the code there and select
   **Check**.

Switching a computer to Project tools mode connects it by itself when its
working folder is known. MCP servers, jobs, applications and reviewed session
access stay in **Advanced Project tools…**, the Project tools dialog.

New session from the project (its `+`, its menu or the panel) offers only the
computers turned on in the pool, preselects the last one used while it is on
and online, and starts a Project tools computer in its working folder. A
project without saved rules offers every computer, as before; a pool that
would offer none offers every computer too.

## Access without a review

Project tools normally grants a session access only after the person reviews
that exact run. With **Give sessions on these computers Project tools access
automatically** on (the default), the project's rule stands in for the review:
a session on a computer that is on, in Project tools mode, gets access at its
first Project tools call. The call is already authenticated by the pairing key
and its live native run; `hgs` on the project computer records the grant of
that exact run as a reviewed grant would. Sessions an agent or the CLI starts
qualify as well as those New session starts.

New session also grants ahead, as before: once the session is listed with its
run, the desktop asks `hgs` for the grant, and the session header shows
**Project access: granted** or **not granted** with **Retry**. Retry first
reads the current grants and never grants the same run twice.

## Who may change this

- **AI agents may read and change this project's setup** (on by default). An
  agent then reads and changes the routing and the Project tools profile:
  `hgs project setup`, `hgs project route` and `hgs project-tool profile`
  (`hgs guide project`). Off, they refuse an agent.
- **Pair computers over the verified SSH connection, without a code** (off by
  default).

Only the person turns either on: the panel, or a terminal outside any agent.
An agent may turn them off.

## Defaults for new sessions

The panel keeps an agent, an account and a model for New session from this
project. Each stays editable in the dialog before Start; an account that is
not on the chosen computer is not selected.

## Storage and commands

`hgs` keeps each project's setup on the computer that holds its folder, in the
owner-private `project-setup-v1.json` of its configuration folder: `ai_access`,
`ssh_pairing` and `routing`. The routing is the panel's own JSON: `pool` by
computer (`""` for this computer, otherwise the alias) with `enabled`, `mode`
(`folder` or `tools`) and `workspace`; `agent`, `account`, `model`, `last`
and `autoGrant`. The desktop reads it again every 15 seconds and when its
window gets focus, so a change an agent makes shows there; rules an older
desktop kept in its settings (`projects/agents/<project id>`) move there once.

- `hgs project setup [PROJECT] [--json]` reads one project's setup, or every
  saved one.
- `hgs project route PROJECT COMPUTER on|off|tools|folder [--workspace PATH]`
  changes where the project's agents run.
- `hgs project setup connect PROJECT COMPUTER [--workspace PATH] [--json]`
  is the panel's Connect. It exits 0 when the computers are paired and 3 when
  the pairing still needs the code it prints.
- `hgs project setup set --json` takes `project` and any of `pool` (by
  computer: `enabled`, `mode`, `workspace`), `routing` (the whole routing),
  `agent`, `account`, `model`, `last`, `autoGrant`, `ai_access` and
  `ssh_pairing`.

PROJECT is the project's ID or its unique name; COMPUTER is a configured
alias, or `local` for this computer. Pairing over SSH sends the code to the
other computer's `hgs project-tool desktop peer` over the verified peer
connection; that computer checks that the sender is a configured peer and
approves the pending request as its person would.

## From the phone

The phone does not run agents itself. It is the console for an agent on one
of your computers: New session on the phone chooses the computer, the agent,
the account and the model. A computer that serves local models makes a
private assistant that works wherever the phone reaches it (for example over
an encrypted overlay network, see `docs/fork-mobile-overlay.md`): start the
session there with the account that points at its local model server.

### Models of a local model server

A Claude account whose own `settings.json` points Claude Code at a gateway
(`env.ANTHROPIC_BASE_URL`, a local model server) offers that gateway's models
(`GET /v1/models`) wherever a model is chosen:

- `hgs account model-settings <account> --json` lists them in place of Claude's
  cloud list, so the desktop's New session and the account's model defaults
  can choose one.
- `hgs account ls --json` adds them to the account's row as `model_options`
  (plain names, at most 128). The list is read within 2 seconds and kept for a
  minute in the private state folder (`model-servers/gateway-models-*.json`),
  so a gateway that is off delays a listing at most once a minute.
- The connector passes them to the phone. A phone launch of a Claude account
  may name one of them; the relay accepts a plain name (no spaces, controls or
  leading dash, at most 256 bytes) only with an account, the connector only
  when that account's fresh row offers it, and it reaches Claude as its own
  `--model` flag after `--`, as the desktop passes it. Effort stays OpenCode's.

The phone remembers, per computer, the agent, account and model of the last
session it created there, and New session opens with them while they are
still offered.
