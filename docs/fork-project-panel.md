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
computer has a switch and a mode:

- **Its own project folder.** The agent works in the project's folder on that
  computer, as New session always did.
- **Project tools to this computer.** The agent runs on that computer, in its
  own working folder, and reaches the project's folder on this computer
  through Project tools (the `zerus_project` MCP server: project context and
  instructions, file read, search, edit and diff, and jobs). This mode needs
  the project's folder on this Windows computer, a Windows agent computer and
  a pairing made in **Project tools…**.

The working folder is also added to the project as that computer's folder,
so a session started in it belongs to the project as it starts. That is what
lets the agent's MCP setup find the project's pairing on its first run.

New session from the project (its `+`, its menu or the panel) offers only the
computers turned on in the pool, preselects the last one used while it is on
and online, and starts a Project tools computer in its working folder. A
project without saved rules offers every computer, as before; a pool that
would offer none offers every computer too.

## Access without a review

Project tools normally grants a session access only after the person reviews
that exact run. With **Grant Project tools access to sessions this pool
starts** on, the desktop grants it by the project's rule instead:

1. New session reports the admitted creation; only a computer that is on, in
   Project tools mode, with the rule on, qualifies.
2. Once the session is listed with its run, the desktop asks `hgs` on this
   computer for the grant. The Tauri side reads the saved rule itself and
   refuses anything it does not cover; `hgs` verifies the pairing, the
   checkout and the exact run exactly as for a reviewed grant.
3. The session header shows **Project access: granted** or **not granted**
   with **Retry**. Retry first reads the current grants and never grants the
   same run twice; an unknown outcome is never replayed blindly.

The agent may ask for the project before the grant lands. During its MCP
server's first 90 seconds, a call refused as not granted waits up to 30
seconds for the grant; a refused call never ran, so asking again is safe.

## Defaults for new sessions

The panel keeps an agent, an account and a model for New session from this
project. Each stays editable in the dialog before Start; an account that is
not on the chosen computer is not selected.

## Storage

The rules are this desktop's settings, one JSON text per project under
`projects/agents/<project id>` (at most 16 KiB): `pool` by computer (`""`
for this computer, otherwise the alias) with `enabled`, `mode` (`folder` or
`tools`) and `workspace`; `agent`, `account`, `model`, `last` and
`autoGrant`. They are not replicated to other computers or the phone.

## From the phone

The phone does not run agents itself. It is the console for an agent on one
of your computers: New session on the phone chooses the computer, the agent,
the account and the model. A computer that serves local models makes a
private assistant that works wherever the phone reaches it (for example over
an encrypted overlay network, see `docs/fork-mobile-overlay.md`): start the
session there with the account that points at its local model server.
