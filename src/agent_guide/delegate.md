Delegate to another model (hgs guide delegate)

Only when the person asks, hand a task to another provider in the same folder.
The result arrives as a message.

  hgs review [--agent A] [--to NAME] [--focus TEXT] PATH...
      Request read-only findings with severity and location.
  hgs delegate [--agent A] [--to NAME] [--file PATH]... [--edit PATH]... -- TASK
      The worker may edit only files named with --edit. Otherwise ask for a read-only result.

Name existing files relative to this folder. The CLI rejects paths outside it.
The worker receives instructions without filesystem isolation.
Claude calls Codex by default. Codex and Kimi call Claude. Other callers pass
--agent claude, codex or kimi. Use --to NAME to reuse an existing local worker
in this folder. --timeout SECONDS (default 600, max 3600) bounds startup only.

New workers use the target computer's Child sessions setting (Manual by
default). Both commands report remaining prompts for the person, declare a
wait, send the assignment with its reply ticket and print JSON including
worker, wait_id and next.

1. Before --edit, note git status and git diff. Keep the named files untouched
   until the result arrives. You can continue other work or end your turn.
2. If startup fails before the wait, reuse the launched worker with --to.
   If a wait exists and delivery fails, inspect the worker. Never resend.
   Cancel a wait you abandon (hgs guide wait).
3. Review the result. Compare changes with step 1 and report any edits outside
   the named files. Tell the person what you accepted and rejected. Limit work
   to one round unless they request more.
4. Retire a worker you launched (hgs guide stop) after accepting its result and
   confirming it is idle with inspect. Keep a reused session you did not start.

Where these commands are missing, launch the worker in your DIRECTORY with a
first prompt (hgs guide launch). Wait until inspect shows it idle with a
conversation_id. Declare the wait for its reference (hgs guide wait), then
send the paths, scope, result format, reply_ticket, your host and session name
(hgs guide send). Ask it to run hgs guide wait, acknowledge, send its result to
your session and then finish the wait.
