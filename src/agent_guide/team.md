Work in an agent team (hgs guide team)

A lead plans tasks and Zerus hands each ready task to a free member, on any agent and
computer. Requests are JSON on stdin with a lowercase UUID "request_id"; reuse one to retry.
A doorbell in your terminal means unread messages: {} | hgs team inbox --json.
Work only on what hgs team current shows, else ask the lead. A #N in a lead message
for a task you do not hold is a reference, not work.

Report once, when the task is done:
  {"request_id":"UUID","team":"ID","task":N,"attempt":"ATTEMPT","text":"..."} |
    hgs @LEAD team report --json
Say what changed and how you checked it. A progress line is interim; only hgs team
report reports, and a report on a task you did not take is refused.

Use `hgs team recover --json` to read a Project Tools receipt from
the same open attempt. Send team, attempt, a fresh request_id, and the
original_request_id. The owner can attach an eligible replacement session
to a paused member's verified worktree from the Team member menu.

Use result_job in a scoped report to attach a registered job that ran on
the reported revision. The owner, reviewer or assigned QA can read a
result with `hgs team result --json` by sending team, task, attempt, the
original report's request ID as result, a fresh request_id and kind (diff,
log or artifact). For artifact, also send its attached relative path.
The CLI returns verified artifact bytes as data_base64.

Remove the builds, extra CARGO_TARGET_DIRs, worktrees and package folders you made for
a task when you report (keep your target); never another's; rmdir a node_modules junction.

Blocked: ask the lead. The attempt stays open:
  {"request_id":"UUID","team":"ID","attempt":"ATTEMPT","text":"..."} | hgs team ask --json
A question goes through hgs team ask, never a report. Anything else for the lead:
  {"request_id":"UUID","to":"lead","text":"...","urgent":true} | hgs team message --json
A task that can go on only after CI, an install or a card: never poll or sleep, park it
(hgs guide team-park). A job past its estimate: {"label":"x","minutes":15} | hgs team
expect --json. Your pulse for the lead, each part at most 500 characters:
  {"attempt":"ATTEMPT","done":"...","next":"...","blocked":"..."} | hgs team note --json

First: hgs team lore find; code and docs: hgs guide code. Builds and tests: hgs guide
team-run, team-tests (Codex on Windows: team-run too). Leading a team: hgs guide team-lead.

Scratch teams (the QA right). With the operate profile you run live checks in your own
scratch teams: hgs team create --json from your session with a folder under the team's
scratch root (its scratch_root, or <team folder>/.qa-scratch). You lead it, its plan needs
no card, the parent's caps apply. Outside the root, without the right, or before the
owner's standing rule, a create is refused. Zerus stops it when that task is decided.

A performance run checks the machine first; a comparison alternates binaries in rounds
(hgs guide team-tests). Tauri shows archive stubs; open a report to read that task only.
