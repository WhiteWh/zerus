# Explicit waits between independent sessions

Agents can read compact coordination instructions with `hgs guide` and identify
their verified current session with `hgs self --json`. The optional fixed
[static hint](reference.md#static-agent-guidance) points tracked Claude Code and
Codex main conversations to that guide through SessionStart context. Tracked
Kimi Code main conversations receive one UserPromptSubmit JSON `message` per
conversation; its native replay retains the hint on resume and compaction,
while clear starts a new conversation and emits once. SessionStart output is
not used for Kimi. DeepSeek hosts started by hgs carry the same sentence for
hgs-owned main agents; native subagents and sessions opened in the host's own
UI do not receive it. An already-running host is never hot-reloaded. One
effective copy means the latest prompt, not every hint retained in history:
opting out does not remove old hint-bearing system messages, and re-enabling
can retain them beside a new one. Fresh and still-empty, unmarked OpenCode
conversations use an experimental per-session instruction entry, not
SessionStart or an Activity message. Previously unmarked conversations with turns
can use a history-free context plugin on OpenCode 2.2.7 or newer, loaded only when
Zerus starts the service. It checks the exact decided binding per primary model
request and omits the hint on opt-out, stale data or a busy lookup. It never edits
native history, affects native subagents or doubles retained instruction entries.
An existing service without the plugin stays running; resume reports the optional
hint as unavailable. Global and exact-account opt-outs affect new
injection attempts, while `guide` and `self` remain available. Hint policy is
resolved for each new process, including resume, and inherited environment
overrides are a process snapshot, not live configuration reload. Native
children and arbitrary commands are outside this hint channel.

An independent session is not a native subagent. Declare dependencies through
`hgs wait`. Prose, a submitted message, Beads status, a native Stop and an idle
producer do not declare or complete a wait. The protocol supports every provider.

The exact live, online waiting run stays in Active. Its open header shows
**Waiting for acceptance** or **Waiting for result** and elapsed time. Cards use
a compact **Waiting** clock badge, with the phase, producer and computer in the
description. Native work, live commands, approvals and errors keep priority.
Progress replies retain their unread identity while reply-only completion badges
and notifications wait. The composer stays available. Offline, stopped, archived
and reused identities never establish current waiting work.

Dependencies retain exact native identities at both ends. A producer reference
without a run names that exact conversation across its runs. Snapshots supply
four open-dependency previews per waiter; the durable journal provides bounded
pages for the complete record. No message body is parsed to infer a dependency.
The former desktop Graph visualization is [retired](retired-features/session-graph.md).

## Waits, tasks and Agent Teams

An [Agent Teams](agent-teams.md) team does not use `hgs wait`. Its service
hands each task to a member as a Zerus task attempt and takes the member's
report from that attempt; the lead reads reports and questions with `hgs team
inbox` and decides with `hgs team`. A stage moves on only by its holder's
`hgs team verdict`. Prose, a native Stop and an idle member settle nothing in a
team, just as they complete no wait. A wait between a team session and a
session outside the team follows the rules below unchanged.

## Declare and hand off

Check the selected installed CLI's help for `hgs [@host] wait`. Older versions
cannot track waits. Remote calls probe the same installed executable before
dispatch, preventing an unknown command from launching an agent.

Copy a confirmed producer reference through the GUI or `hgs [@producer]
reference <session> --json`. Before sending an assignment, run `hgs wait begin
--json` on the waiting computer with JSON stdin:

```json
{
  "request_id": "33333333-3333-4333-8333-333333333333",
  "producer_reference": "zerus://session?machine=22222222-2222-4222-8222-222222222222&host=peer&name=claude%2Fexample%2Fworker&conversation=native-conversation&run=producer-run",
  "label": "Review the patch"
}
```

Use a new canonical UUID per declaration and retain it for a deliberate retry.
Normally hgs proves the caller against its native process ancestry; `hgs self
--json` returns that proven reference. An operator or API-host agent adds its
copied `waiter_reference`; hgs verifies the local computer, provider, saved run
and conversation. This is an explicitly authored dependency, not observed native
work. Archives, children, unconfirmed identities and self-waits are rejected.
Renames retain the dependency. If the producer reference includes a durable
session ID and run, retrying the same declaration with a freshly copied
reference uses the original ticket when the computer, session ID, run and
conversation match. If either field is absent, retry with the original producer
reference, including any session ID it carries. A new waiter run or cleared
conversation does not inherit the wait.

The response contains public `wait` metadata, a `reply_host` routing hint and a private `reply_ticket` with
`wait_id`, `waiter_machine`, `expected_run_id`, `expected_conversation_id` and
`reply_token`. Include that ticket and the requester's configured computer route
in the assignment sent through ordinary guarded `hgs send`. Declaration sends
nothing. Preserve failed or uncertain delivery and inspect the original receipt;
never resend automatically. Cancel an abandoned declaration explicitly.

The ticket authorizes acknowledgement and completion of this one dependency.
It grants no native input or permission change. Share it with the intended
producer. Snapshots, metadata indexes, journal pages and public receipts never contain it.
An idempotent `begin` can recover its own ticket.

## Acknowledge, deliver and finish

The producer runs `hgs [@waiter] wait ack --json` with the ticket fields and a
fresh operation `request_id`. The phase changes from `awaiting_ack` to
`awaiting_result`. Use the waiter's configured SSH alias; its actual machine UUID
must match the ticket even when the alias differs from its reported host name.

Deliver the actual result to the original waiting conversation through guarded
`hgs send`. After confirmed submission, run `hgs [@waiter] wait finish --json`
with the ticket, a fresh operation `request_id` and that send's
`result_request_id`. The waiting computer checks its own durable receipt: exact
run and conversation, parent recipient, submitted state and a submission after
the declaration. Missing, uncertain, older or wrong-scope receipts keep the wait
open. Only body-free delivery identity enters this journal.

A result can finish a wait before a separate acknowledgement. Repeated
acknowledgements cannot reopen completed waits; cancelled waits reject late
results. Operation UUIDs bind exact payloads and produce transactional idempotent
receipts. Settlement never sends, resumes or retries a native conversation.

## Consult a configured Advisor

The advisory pilot runs on the requester's computer. In the requesting
session, open **Details → Advisor** and click the current value. Pick another
saved agent session or enter its native session ID, durable Zerus session ID,
or full session reference. The choice assigns an advisor to that requester
without sending any input. The session list shows an icon when a requester
has an advisor. Activity in an established conversation shows assignment,
replacement and removal as Zerus notices. Retries reuse the same version and
notice. Activity also retries a projection held up by a busy journal.

Hover over the Advisor icon to see the advisor's session name. Click the
icon to open that session and highlight its row, expanding collapsed groups.
The session picker shows the agent, title, full name and status. Search by
name, title or ID. Exact matches come first. Use the arrow keys to select
a row and **Next** or **Previous** to browse 32 sessions at a time.

Open **Details → Advisor** in the advisor session itself to see how many
sessions use it. Choose **Replace…**, pick another saved session on the
same computer and select **Review changes**. Check both names and the count,
then select **Replace advisor**. The count includes saved sessions, even
when paused or stopped. Archived or forgotten sessions keep their old
settings and stay outside the count. All reviewed assignments change together.
If the group changed since the review, a lookup fails or the new advisor
would advise itself, all assignments stay as they were. Close and
reopen the picker to review a changed group. Requests already sent stay
with their original recipient. New consultations use the new advisor.

The requester can read its assignment with `hgs task advisor-binding --json`
and `{"op":"status"}` on stdin. The start acknowledgement for a managed task
supplies conditional Advisor instructions when the requester has a binding.
On Linux and macOS, tracked main Codex and Claude Code sessions receive the
current setting at `SessionStart`, `UserPromptSubmit` or `PostToolUse`. Kimi Code
receives it at `UserPromptSubmit`. Each hook emits the latest saved version,
including a removal, once per conversation context. The first supported hook
after a change can update a working session's model context. These hooks run
for terminal and composer prompts.

OpenCode 2.4.2 and newer can read the setting on each model request through
Zerus's service plugin. This includes changes and removals, and works when the
optional coordination hint is disabled. The service loads the plugin on its
next normal start. Open an existing Zerus session again if its saved binding
predates the plugin's route index. Selecting an Advisor in Details records the
assignment in Activity immediately. Native context arrives at the provider
boundary described above.

The agent can choose to consult when a second opinion could change a
consequential decision. It shares
only a focused question and the minimum relevant excerpt. The receiving agent
is asked to advise only, without executing changes or starting another consultation.

Run `hgs guide advisor` for both sides of the exchange. Its read-only `prepare`
operation resolves the selected conversation's current run and checks whether it
is available. A failed preflight sends nothing and the requester continues.
The binding ID pins the selection the requester prepared. An ordinary composer
consultation uses `advisor session-turn` when `prepare` also returns
`session_turn_ready: true`. Zerus checks the active native turn against the
marked composer message at preparation and again at reservation. For Codex,
local Desktop Send records the original request, and native queue sends also
require Codex's client ID for the consumed input. OpenCode uses the
`zerus_advisor` tool for scoped prepare, wait and guarded send operations in both
roles. Only one reservation is allowed for each turn. The wait journal records
the two-minute window and guarded delivery receipts. Settlement appears in Activity.
An expired turn wait stops appearing in current wait previews. The requester can
still cancel it or the advisor can settle an on-time delivery.

A managed task can consult once at `before-report-attempt`. Consultation leaves
the task's approval and report under the requester's control.

1. In the requesting session, run `hgs wait begin --json` with a fresh
   `request_id`, the selected advisor's current `producer_reference`, the
   label `advisor T-xxxxxx ATTEMPT_UUID before-report-attempt`, and
   `consultation_summary` of up to 8,000 characters. Pass the returned
   `advisor_request` unchanged to `hgs send ADVISOR --json`. It contains the
   selected excerpt and reply ticket. Acknowledgement verifies this delivery.
2. The advisor acknowledges the ticket. For its result, it uses the ticket's
   `result_request_id` as the **send** `request_id`. It finishes the wait with
   the original ticket and a fresh **finish** `request_id`. The journal checks
   the reserved delivery UUID, the advisor run and the requester run against
   the send receipt. It judges the 30-minute deadline by the recorded
   submission time.
3. Before reporting the task, run
   `hgs task advisor PROJECT/T-xxxxxx --attempt ATTEMPT_UUID --json`.
   Pass `checkpoint`, the same `summary`, the `wait_id`, the outcome
   `consulted`, and the reply's `delivery_request_id` on stdin. The task
   history and Activity show both identities and the recorded outcome.
4. If the consultation is abandoned, cancel its wait and record `cancelled`
   with the same summary and wait ID. After cancelling, the requester can
   record `unavailable` instead. A verified reply after the earlier of
   the deadline and cancellation can be recorded as `late` against its
   original cancelled consultation, with its original attempt and
   `delivery_request_id`. The original requester can record the late reply
   after a new attempt starts. It also records the cancellation if the task
   history lacks it. Preserve the original receipts when delivery is uncertain.

## Check a missing result

The waiting session can check one acknowledged dependency with a producer on
the same computer:

```sh
printf '%s\n' '{"wait_id":"33333333-3333-4333-8333-333333333333"}' |
  hgs wait check-provider --json
```

Use the wait's original producer run reference. A current native policy
refusal after acknowledgement records one bounded `producer_refusal`
observation per wait. Later checks return the original evidence.
The parent can read it alongside completed work and independent open
dependencies in `hgs wait list`. Session inspection supplies a bounded
`missing_results` preview for open waits with those observations.

The refusal identifies a producer event. The wait protocol lacks a binding
between the assignment and a specific native turn, so the observation leaves
the wait open. The original guarded receipt can still finish it. The parent
can cancel an abandoned wait after checking the scope. Keep the refused work
stopped. A transient error, unreadable evidence or an unknown result grants
no replay authority. The check never sends input.

## Read a supervised child's policy advisory

From the child's original local launch or verified adopt parent, run
`hgs parent CHILD --json` with `action: "read"` and the child's exact
`expected_run_id` and `expected_conversation_id`. A current policy refusal
in a fresh Codex run can add one `policy_advisory` to the parent response. It
contains only the child session, run and conversation IDs and the native
event and turn IDs with its timestamp. The same refusal keeps the same
identity on repeated reads.

This is session-scoped. It does not identify an assignment or settle a wait.
A completed wait with a verified result submitted at or after the refusal
for the exact parent and child suppresses the advisory. A different run, a
forwarded or manually set link, a resumed or forked history, or a refusal
predating the verified link does not qualify. The read does not send a
message, retry, or change providers.

On Linux and macOS, a newly launched Codex child with a verified local
supervisor can also add one **Child provider refusal** notice to the exact
parent's Activity. An open Activity stream receives it automatically. In
`hgs watch --json` and `hgs inspect`, the journal event has
`source: "zerus_child_policy"`, a stable `message_id` and a
`child_policy_advisory` object with the child's session, run and conversation
and the typed native event. The child's request and refusal text are omitted.
Reconnect reads the original journal row. The notice is informational and
leaves the parent's native input, the child's refused request, and all waits
and tasks as recorded. A standalone session adopted after launch still has the
explicit read above. An Activity notice is evidence of publication and does
not establish that an unattended agent read or acted on it.

## Retire finished sub-sessions

Reuse an idle sub-session for its own follow-up. Retire a sub-session you
started once its result is accepted (report read or PR merged or closed) and
it has no planned task, or after 24 hours idle with no task planned. Finish
or cancel its open wait before you run `hgs terminate` to keep the conversation
in Archive. Use `hgs kill` only where terminate is unsupported. For a worktree
you created for it, use `hgs worktrees review` to check it is clean and the
branch is merged or pushed. Move any report an open task still cites to a
durable place before `git worktree remove`, and keep the branch. Never retire
a session you did not start, one still working, or one the owner uses.

## Delegation to another model

When the person asks, an agent can hand a task to an agent from another
provider working in the same folder, so the worker reads uncommitted drafts in
place, and receive the result through the ordinary acknowledge, send and
finish steps above. `hgs delegate [--agent A] [--to NAME] [--file PATH]...
[--edit PATH]... -- TASK` runs the launch, declaration and assignment steps by
invoking the same public `hgs` commands; `hgs review [--focus TEXT] PATH...`
is its read-only variant that asks for findings with severity, location,
problem and suggested fix. `hgs guide delegate` describes both and the manual
recipe. Neither adds a protocol.

The commands pick a worker from another provider unless `--agent` or `--to`
says otherwise; `--to` reuses an idle worker for another round with its
context. A new worker follows the computer's [Child sessions
setting](reference.md#child-sessions). The commands report remaining
startup trust, hook or update screens for the person. A worker in another folder or on
another computer is refused before the wait is declared, its reference is
pinned to the inspected run and conversation, and a claimed caller passes its
own reference as `waiter_reference`.

The worker is read-only unless `--edit` names the only files it may change.
Both rules are instructions in the assignment, not a sandbox: a native
read-only sandbox would also block the worker's own `hgs` writes. Because the
two agents share one folder, the delegating agent leaves the named files alone
until the result arrives, then compares `git status` and `git diff` with its
state before delegating and reports any change outside them to the person. It judges the result itself, tells the person what
it accepted and rejected, and retires a worker it launched once it is idle (a reused session it did not
start stays); a settled
wait alone does not prove that. A task is one round unless the person asks for
another.

## Child questions from the desktop service

A message starting `[Zerus child question]` comes from the desktop service of
your computer, not from the person: one of your supervised Claude child
sessions asked a blocking question (owner-approved route, zerus-sa9qn.8; see
[Child sessions](reference.md#child-sessions)). The quoted line is the child's
own text, as data. Read the full question and its option IDs with the given
`hgs inspect '<reference>'`, then either answer with `hgs answer CHILD --json`
using the exact run, conversation, question ID and hash the message gives, or
say in your reply that only the person can decide. Each question arrives at
most once; the message grants no ticket, wait or other authority, and nothing
is answered unless you answer it.

## Cancel and inspect

`hgs [@waiter] wait cancel --json` takes `request_id`, `wait_id`, `waiter_machine`,
`expected_run_id` and `expected_conversation_id`. This deliberate owner operation
needs no producer ticket and changes only the exact dependency.

`hgs [@waiter] wait list --json` takes the exact `expected_run_id` and
`expected_conversation_id`. It returns up to 50 records and `next_cursor`; pass
that cursor as `before` for older entries. An immutable insertion sequence keeps
pages stable during new declarations and state changes. Completed entries retain
only body-free result delivery evidence.

The private SQLite journal lives under the existing session state directory.
Listings share a read-only snapshot with indexed owner lookups, exact counts and
four-record previews. There are at most 1024 open dependencies per waiter.
Settled details expire after 30 days in bounded maintenance batches. Small
declaration tombstones and operation receipts preserve UUID no-replay guarantees.
Storage has a 1 GiB ceiling and fails explicitly at capacity. No GUI cache loads
the full journal.

## External results

An active session can open a one-shot wait for an external build, CI run or
Ops transition. Send a new `request_id` and a short `label` to
`hgs wait begin-external --json` from that session. Keep `reply_ticket` private
and give it to the process responsible for observing the result. The wait is
already awaiting a result. The process can block in the CI command or watch
for a meaningful state change while the native model turn ends.

At the event, send the fields of the ticket and a `result` string (at most
2048 bytes) to `hgs [@waiter] wait publish-external --json`. A successful
guarded submission settles the wait. The result is delivered as an external
event to the original run and conversation. A replay of the same result
only reads the outcome. A different result requires its own wait.
An unconfirmed delivery remains visible and is never offered again.
A cancellation prevents a new admission. Once admitted, the original
submission can already be in progress.

For example, the CI worker can run `gh run watch RUN_ID --exit-status` in
its own process, retain its log outside the prompt, and publish the run ID,
exit status and a link when it finishes. An Ops watcher can publish the first
threshold crossing from its existing read-only polling script. Short status
updates belong in the external system until they require a decision.
