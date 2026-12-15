# Teams preview and Tasks

Use the ordinary Tasks card as the deliverable. The team owns routing,
attempts and decisions about that card on its home computer. The team's
journal and evidence are projections of that work. The preview switch,
person-only operations and guarded task commands still apply.

## Intake and the board

Creating a task and sending it to a team are separate writes. Each has
its own original request ID and recovery path.

1. Save a normal Backlog or To do task with its title, request, acceptance
   criteria, images and other supported attachments. Use a stable original
   request ID for creation. Retain the returned project and full task UUID.
   Render the short task number as a label.
2. Select a queue-enabled team on this project and computer. Show its name,
   ID, availability, role, pipeline, independent stages and decision owner.
   Keep the same card when the queue refuses it. An explicit personal or
   technical assignment blocks ordinary intake. Keep the reviewer and show
   the criterion. Use the retained review protocol below for eligible work.
   Only the bound lead can request that protocol.
3. Use the existing native Send to team operation for that UUID. Bind the
   reviewed task and team revisions, route and current computer in the
   confirmation. Use a separate original request ID for this action. Check
   the original receipt on uncertain delivery. Re-read the same task and
   binding on observation delay. Never create a replacement card on retry.
4. Link the task to its home computer, team and parent node. The same task
   may have successive team bindings. Keep the generation and exact
   attempt UUID with any action. A Return retains the card and starts
   another attempt. Refresh before acting on a changed revision.

Count only parent task nodes as deliverables. In the queue, a stage has
`kind=stage` and `stage.target` points to its parent node. Group generated
review, test and Land tasks there. Keep their task UUIDs, links, histories
and execution records accessible. Use explicit identity for grouping.
When a page lacks the parent or the home computer is unavailable, retain a
visible link and mark the relationship as pending verification. Never drop
an ordinary card based on its title, role or position.

For details read `hgs team evidence --team ID --node N --json` on demand at
the parent. The CLI and Rust client expose these fields.

| Field | Meaning |
| --- | --- |
| `revision` | Team snapshot for this read |
| `task_review` | Optional retained Tasks assignment and current generation decision, described below |
| `choices`, `more_choices` | Up to eight recent design choices and whether earlier choices exist |
| `generation` | Current node generation. If absent or different from the latest report, show that report for context only and disable acceptance. |
| `report.generation`, `report.attempt` | Generation and exact attempt UUID, nullable for an old report |
| `report.outcome` | `ready`, `blocked`, `review_required` or `unresolved` when recorded |
| `report.member`, `text`, `notes`, `commit` | Historical implementer, bounded report, service notes and commit if available |
| `stages[].node`, `task_uuid`, `kind`, `round`, `state` | Stage and optional ordinary task link, including after the task key clears |
| `stages[].verdict`, `land_receipt` | Latest verdict and any separate Land evidence |
| `more_stages` | The newest 24 stages fit in one read. Older history remains in the paged journal |

A missing report, missing proof or stale response grants no action.
Evidence can show an earlier attempt after a Return. Display the current
queue state, pending decision, owner card, recorded integration and actual
task stage separately. Show a blocker and Return or Reassign before any
completion control. Acceptance can precede integration and Done. Team
integration records a local branch change. Publication is a separate step.

## Report and review invariants

A final report keeps its original task log kind `report` and attempt ID.
New entries include `report_outcome` (`ready` or `blocked`) and
`report_applied`. Progress keeps its own kind. Both team outcomes enter
In review. Only the unique applied result from the confirmed current
executor can establish readiness. A history-only retry cannot replace it.
A blocked report produces a lead inbox item and stops pipeline progression.
Resolve the blocker and Return or Reassign for a fresh attempt. A required
Tasks review remains with its designated reviewer, even after a team
decision. Retarget an old conflicting card under person control and
finish its review in Tasks.

The home writer checks the current task under the project lock before
taking the team writer. It binds the immutable report identity and full
content, requirement, title, executor, attempt, generation and pinned commit.
Ordinary comments and history-only retries preserve the result. Scope edits,
a new requirement, conflicting attempts and an arriving review requirement
prevent authorization. An ordinary stage can issue an independent
verdict while active. Retained review also requires a recorded ready
report for each passing stage. A blocked stage cannot pass. Git admission checks again immediately before
the ref update. Done checks the document under the same lock order.

Upgrade the home CLI and service together. The Teams store uses timer
extension layout 15, preserving the existing pinned-base bit. Existing
reports have no inferred success, even if the text says ready. Older reports
without proof are unresolved and need a new attempt for automated completion.
Past receipts, recorded integrations and completed cards are retained.
Replaying a successful request only reads its receipt. Deploying a new
writer cannot undo a prior merge or prevent an old, already-running binary
from using its earlier rules.

## Team autonomy

Offer both switches on in a new-team proposal (`Autonomy::NEW_TEAM`). Only
the person's explicit creation or settings submission grants them. Keep
the existing five delegation booleans. The additional field inside
`delegations` is optional and requires both booleans when present.

```json
{
  "autonomy": {
    "lead_self_accept": true,
    "answer_recommended": true,
    "choice_minutes": 10
  }
}
```

Omission leaves both off on old teams and for old create clients. A
template can store an explicit policy, but creation clears the template's
policy before applying the person's confirmed delegations. A settings
update must retain both flags once configured and include the delay if
the team already has one. Disable timing by setting
`answer_recommended` to false. Load the live values when editing. An older
two-boolean policy without `choice_minutes` retains formatting-only scope.
Never add that field to an older policy without an explicit choice.
The new-team proposal uses ten minutes. The supported choices are 5, 10,
15, 30 and 60 minutes. Both timed paths also require `answer_members`.

Native `create` and `start_planning` take `action.delegations`. A `settings`
action takes the complete `action.settings`, including its delegations.
The desktop rejects incomplete permissions, null policies, null delays
and unknown fields. The original request binds the policy. Native
confirmation displays both flags, the fixed formatting delay and the
selected design delay or manual scope. A service that cannot provide the
required confirmation data cannot confirm a policy. The CLI also accepts
settings from a verified local person terminal or a live, rechecked
[`PersonRequest`](person-requests.md#s3-as-built-teams). Claiming a person
origin alone gives no authority. The writer returns `person_gesture_required`
when called without any proof.

### Lead assignments

The scheduler excludes the lead unless the task explicitly names the
lead as assignee. Use the pipeline's normal implementer role. The team
must enable `lead_self_accept`, delegate result acceptance and permit
Lead phase acceptance. Branch integration also requires delegated merging.
Only a pipeline in the pinned bundle with Lead acceptance and no stages
qualifies. The desktop exposes `routing_pipelines[].lead_assignable` only
when these settings and pipeline checks pass. Task and phase checks
still apply. The shipped templates use staged pipelines. A template can
instead pin the stage-free `check` pipeline for ordinary task nodes.

- For a sent queue task, apply Route while the team is running and the
  task is waiting or pending. Intake and routing are separate writes.
  Supply `assignee="lead"`, the role, pipeline, dependencies and write
  paths. A placement-only edit with `keep_task_fields=true` preserves
  an existing lead assignment only for the same role and an eligible
  route. Reassign cannot make the lead an implementer. Refresh the
  holder if a hand-out wins the race.
- For planned work, specify the same assignee on a task in a standard
  phase draft with Lead acceptance. Ordinary phase approval and task
  publication still apply. The live phase must remain approved, unpaused
  and eligible. Route cannot rewrite an approved plan.

Independent checks, stages, skipped review steps and technical Tasks
reviews stay ineligible. A lead cannot replace an independent pipeline
with a direct one to claim its result. A retained personal Tasks review
still requires the person's verdict. The running team's ordinary readiness
checks apply. To accept its own work the lead must submit a ready report
and explicitly Accept the result. The journal records `lead_self_accept`.
The writer rechecks eligibility before automatic integration and Done.
Revoking the delegation prevents further use of that decision.

### Timed formatting answers

**Member report formatting.** This older path retains its ten-minute delay.
Only the current non-lead holder of a confirmed, active
task can use `hgs team ask-routine --json`. Supply the normal request
envelope and the exact attempt from the original hand-out. For example,

```json
{
  "request_id": "00000000-0000-4000-8000-000000000001",
  "team": "00000000-0000-4000-8000-000000000002",
  "expected_revision": 23,
  "node": 4,
  "generation": 2,
  "attempt": "00000000-0000-4000-8000-000000000003",
  "recommended": "checks_first"
}
```

The service generates both question and answer. The only choices are
`report_checklist`, `report_summary`, `changes_first` and `checks_first`.
There is no arbitrary prompt, first-option fallback, credential, trust,
permission, owner decision, sensitive operation or irreversible action.
Ordinary `ask`, untyped owner cards and native dialogs remain manual.

The home service samples at most eight due items per pass. It compares
the exact question, task revision, holder, session, generation, attempt
and policy under the same writer as a manual reply. A manual answer wins
if already recorded. Pausing, changing settings or replacing a member
retires the old timer. A stale task stays for manual handling. The
transaction records the reply as the service, closes the question and
marks the existing answer notification. The member reads the answer in
`hgs team current`. The journal links the question and the
`routine_answered` or `routine_deferred` event. A deadline is the earliest
eligible time, with processing delayed while the service is offline.

## Task-bound design choices

Run the synthetic backend examples with
`cargo test --locked --bin hgs autonomy::choices::`. These tests use private
task documents, synthetic session records and an isolated service ledger.
They exercise CLI submission, the Rust client projection, a manual decision,
the home service after restart and ordinary Tasks completion.

A lead can ask the owner about a reversible aspect of the deliverable.
The waiting card leaves the team running. Continue independent work. The
card neither pauses the attempt nor prevents a report. A report supersedes
an unanswered question on that attempt. Never interpret a pending or
superseded choice as a decision.

1. The active lead reads `hgs team evidence --team TEAM --node 4 --json`.
   Use its `revision` and `active_attempt` fields `generation`, `attempt` and
   `member`. The latter identifies the implementer. The service verifies the
   current task, holder and lead again on every write.
2. Submit the following example to `hgs team ask-owner --json` on stdin.
   Replace the synthetic IDs and revision. Reuse the same request ID and
   bytes to recover an uncertain request. The reply's `item` is the card ID.
   Only one choice on a node can be open at a time.

```json
{
  "request_id": "00000000-0000-4000-8000-000000000004",
  "team": "00000000-0000-4000-8000-000000000002",
  "expected_revision": 23,
  "node": 4,
  "generation": 2,
  "attempt": "00000000-0000-4000-8000-000000000003",
  "question": {
    "kind": "placement",
    "mode": "routine",
    "subject": "saved cards",
    "options": [
      {"id": "tab", "value": {"style": "separate_tab"}},
      {"id": "above_form", "value": {"style": "above", "target": "the new card form"}}
    ],
    "recommended": "above_form"
  }
}
```

The generated card asks **Where should saved cards appear?** Its choices
are “In a separate tab” and “Above the new card form”. The lead recommends
the second option. Show the recommendation beside that option by ID.

| Kind | Allowed option styles | Extra field |
| --- | --- | --- |
| `placement` | `above`, `below`, `inside` | `target` |
| `placement` | `separate_tab`, `sidebar` | None |
| `ordering` | `ascending`, `descending` | `field` |
| `grouping` | `group_by` | `field` |
| `grouping` | `ungrouped` | None |
| `layout` | `list`, `grid`, `table` | None |

Use two to four distinct alternatives of the same kind. The subject,
target and field are display nouns up to 64 UTF-8 bytes containing letters,
numbers, spaces or hyphens, beginning and ending with a letter or number.
IDs are distinct short lowercase ASCII words with underscores, up to 32
bytes, starting with a letter. Approval and internal decision words are
reserved. Never put secrets, private data or instructions in these fields.
Zerus generates the question and labels. It accepts no free-form action,
prompt, command or provider response. IDs and text convey no authority.

### Read and answer

The lead and person can read `hgs team choices --team TEAM --pending
--limit 20 --json`. Omit `--pending` for history. Use the returned `next`
with `--after` on the same list. Each indexed page includes up to 200 rows
in ascending card order and excludes later insertions. Refresh the first
page for new arrivals. Settlements may remove pending rows between reads.
The ordinary owner card has kind `implementation_choice`. Link by team
and `card` to its `seq`. Open rows in `hgs team cards` and `hgs team waiting`
can include a `choice` in the same format as a task evidence entry.
The desktop checks the card, node, opening time, attempt and task UUIDs,
pending state and ordered option IDs. A missing or inconsistent choice
offers no fallback action.

The evidence response includes up to eight newest `choices` on the task
and `more_choices` when choices exist. The holder reads the same fields on
the held node in `hgs team current`, scoped to the current generation, member
and session. Absent lists mean no structured data on that reader.

| Field | UI behavior |
| --- | --- |
| `card`, `node`, `task_uuid`, `generation`, `attempt`, `holder` | Link to the exact parent and attempt |
| `kind`, `mode`, `prompt`, `options[].id`, `options[].label`, `recommended` | Render as plain text and match IDs exactly |
| `opened_ms`, `deadline_ms` | Unix milliseconds. Show the deadline only while waiting. A null deadline has no countdown |
| `state` | `waiting` has a deadline, `manual` needs the person, `answered` has a selection, `superseded` has none |
| `chosen_id`, `source`, `settled_ms` | Present on an answer. Label `person` as “You” for the owner and `team_policy` as “Team policy” |

For the request above, a pending row with illustrative card and clock
values looks like this.

```json
{
  "card": 17,
  "node": 4,
  "generation": 2,
  "task_uuid": "00000000-0000-4000-8000-000000000005",
  "attempt": "00000000-0000-4000-8000-000000000003",
  "holder": "m1",
  "kind": "placement",
  "mode": "routine",
  "prompt": "Where should saved cards appear?",
  "options": [
    {"id": "tab", "label": "In a separate tab"},
    {"id": "above_form", "label": "Above the new card form"}
  ],
  "recommended": "above_form",
  "opened_ms": 1800000000000,
  "deadline_ms": 1800000600000,
  "state": "waiting",
  "chosen_id": null,
  "source": null,
  "settled_ms": null
}
```

A successful answer updates the same card. These are alternate outcomes
for the example. In each case `state` becomes `answered` and `deadline_ms`
becomes null.

| Selection | `chosen_id` | `source` | Example `settled_ms` |
| --- | --- | --- | --- |
| Owner picks the first option | `tab` | `person` | 1800000120000 |
| Team uses the recommendation | `above_form` | `team_policy` | 1800000600000 |

For a person choosing the first alternative, send the existing verified
native owner-card decision with the latest team revision, original card
ID, a fresh request ID and `decision="tab"`. For design questions the same
verified CLI person paths as settings may submit `hgs team decide` with
these fields. The CLI cannot approve a retained personal Tasks review,
which requires the separate desktop gesture. A correct answer records `chosen_id="tab"` and
`source="person"`. Native confirmation reads the current question from
the service and shows the selected label and exact option ID. The
confirmation binds the card and structured choice, including the attempt
and generation. A missing packet or unrecognized option blocks the
decision. Never translate an ID into an approval, retry or acknowledgement.

Only explicit `mode="routine"` plus a valid recommended ID and a delegated
delay schedules an answer. Use `mode="manual"` for a person-only design
choice. Missing recommendations stay manual. An unknown ID fails validation.
A ten-minute timer is eligible at `opened_ms + 600000`. The next running
home service pass can record `chosen_id="above_form"` and
`source="team_policy"` in this example. The service reads up to eight due
choices per pass. It never accepts a caller-supplied answer or guesses a
recommendation. The timer never sends option text to a session or opens
a native dialog.

Both paths serialize with the same Teams receipt and card writer after
locking the exact Tasks replica. They compare the immutable question,
ordered options, card text, lead and holder sessions, task revision,
generation and confirmed attempt. A concurrent answer has one winner.
Changing settings or pausing permanently removes the old deadline. Resume
allows a manual answer. There is no retroactive rearming. A changed attempt,
blocker, cancellation, hold, replaced member, required Tasks review or
stale task prevents selection. The original task, review assignment,
acceptance, integration, permissions, credentials, trust and other personal
or irreversible decisions are outside the authority of this operation.

The service records the result on the card, in the choices projection and
in the journal under the actual writer. The lead receives a linked inbox
entry. The existing member answer notification points to `hgs team current`.
It carries no model-provided text. An answer leaves the task active.
The holder still reports and the normal pipeline still applies.

The Feed distinguishes `ask_owner`, `answer_choice`, `choice_answered`,
`choice_recommended`, `choice_superseded`, `ask_routine`, `answer_routine`,
`routine_answered`, `routine_deferred`, `lead_self_accept` and `report_held`.
Map the inbox kind `choice_answer:<card>` to its original owner card.
Always distinguish policy selections from person answers.

## Retaining a Tasks review

An existing queued assignment has an owner type and a criterion. A team
pipeline, merge approval, timed choice and lead acceptance cannot satisfy
that assignment. This protocol adds a separate verdict. It keeps the full
request, attachments, assignment and history on the original Tasks UUID.

### Explicit intake by the bound lead

Read `hgs task get REF --json` and take the task's `history_revision`.
These examples use shell variables for the existing task, team and revision.
Use the first command for personal review and the second for technical
review. Each command runs as that team's proved lead on its home computer.

```sh
hgs task target "$ref" team "$team" --retain-review "$revision" --json
hgs task target "$ref" team "$team" --retain-review "$revision" --team-reviewer m3 --json
```

The task must be writable, unbound, uncancelled, in Backlog or To do,
targeted to Any and free of a current attempt. Only a canonical queued
assignment is eligible. A report-specific assignment, unsupported schema
or conflicting execution stays in Tasks. Native Send to team acts as the
person and refuses required review. It cannot supply the bound lead's
session proof. A person can continue the review entirely in Tasks.

The lead may supply the team's existing `--pipeline` and `--role`. The
pinned pipeline must end in lead acceptance. It can include Review and
Test stages, up to 24. A Land stage, automatic pipeline acceptance, or a
separate pipeline person gate is refused. No operation silently removes a
stage. A named technical reviewer must already have an active local
`reviewer` seat. The binding pins its member ID and session identity.
The lead cannot nominate itself or an implementer, or route the task to
its reviewer. A personal assignment takes no delegate. This version lets
the lead select the independent seat for a technical assignment. A future
person-selected seat would require recording that choice at intake.

Repeat the same command with the original revision for a committed live
binding. It returns the same node. If the task marker was saved but the
team write never committed, refresh the same task and retry with its
current revision. The project lock precedes the team writer. A definite
refusal releases a newly prepared marker. An uncertain write keeps it
for recovery. Never create another task or clear a review to recover.
A stopped team's ordinary release removes the link and retains the
assignment. The person can then continue the review in Tasks.

### Review packet and verdict

A ready report puts Tasks in **In review**. A blocked or ambiguous result
does not offer a review. For a linked parent each pipeline reviewer or
tester must first report that stage's pinned attempt ready. Once the
service records it, give the usual `hgs team verdict` on that stage.
A pass needs both records. A failing verdict can still request rework.
Missing staff, an exhausted round or an override cannot manufacture a
pass. The final gate opens only after every required stage passes.

Read `hgs team evidence --team "$team" --node "$node" --json`. The lead
and person retain their usual read access. The named technical reviewer
may read this single node with its own proved session. The lead can point
the reviewer to the node through the existing team conversation. There
is no automated reviewer launch or personal prompt answer. The CLI and
Rust client expose one bounded `task_review` on that read.

| Field | Meaning |
| --- | --- |
| `task.project`, `task.uuid`, `owner`, `criterion`, `reviewer` | Original task, assignment and optional pinned seat |
| `generation`, `state` | Current generation and `no_ready_report`, `awaiting_stages`, `awaiting_review`, `passed`, `returned` or `superseded` |
| `attempt`, `commit`, `report_id`, `digest` | Exact execution, full source commit, immutable report entry and review packet identity |
| `card`, `opened_ms` | Personal decision card when applicable and gate creation time |
| `verdict`, `actor`, `findings`, `decided_ms` | Decision request UUID, actual actor kind and optional member, findings and decision time |

Before the final gate opens, show the separate report outcome and stages.
Use the linked task for the full request, report and attachments. A
projection describes a recorded snapshot. It grants no authority.
Refresh after a stale refusal. Previous generations retain their reports,
verdicts and journal references. This read only shows the current review.

For a T-44 style checkout-copy task the lead can implement only under
the existing explicit lead route and delegations on a stage-free pipeline.
The person gets a `task_review` card. Native confirmation reads the
current personal review packet from the service, displays the criterion,
commit, report ID and attempt, and binds the full packet to the original
card decision. The packet must be `awaiting_review` on this card.
Only the original native gesture can submit `approve` or `reject`.
Approve explicitly reviews **and accepts** this result. Reject requests a
Return to the implementer. Generic Accept, including
by the person, cannot stand in for the gesture. A separate integration
approval remains necessary when team settings require it.

For technical review the pinned member uses `hgs team review-verdict --json`
with the following fields on stdin. Replace the illustrative values with
the current evidence, a fresh request UUID and the reviewer's findings.

```json
{
  "request_id": "00000000-0000-4000-8000-000000000033",
  "team": "00000000-0000-4000-8000-000000000001",
  "expected_revision": 42,
  "node": 44,
  "generation": 2,
  "attempt": "00000000-0000-4000-8000-000000000022",
  "commit": "0123456789abcdef0123456789abcdef01234567",
  "digest": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
  "pass": true,
  "findings": "Verified the checkout wording against both saved-card states."
}
```

A technical pass releases only the Tasks gate. Team acceptance and
integration policy still apply. A technical reviewer who also checked a
pipeline stage must give the separate Tasks verdict. Technical work
cannot be routed to the lead as implementer in this version. A failed
review creates the existing Return decision on the same task. Reopening
keeps the original requirement and starts a new attempt and generation.
There is no transfer of the earlier pass.

### Integrity and compatibility

The service reloads the document before the Teams transaction. It checks
the same task, assignment history entry and link, full requirement and
report, title edits, holder, attempt, generation, commit and ordered
stage results. Those results include the stage task identities, ready
report digests, commits and explicit verdicts with actors and findings.
A second decision loses the race. A replay needs the original request
identity and, for personal decisions, the original native evidence.
Pause, hold, a removed or replaced reviewer, a superseding decision and
changed work prevent a fresh verdict. Git admission and the Done writer
check the exact approval again. Integration facts record what Git already
did. They cannot authorize a new ref update. Rework never undoes a
previously integrated commit.

Store layout 15 creates empty binding and review tables. It never infers
a historical approval. Enrolled documents alone acquire the version 9
review marker and schema floor. Ordinary cutover and mobile editing keep
their version 8 contract. Older readers cannot write the newer document.
Release is reversible at the workflow level. The schema floor remains
after release, so use an upgraded computer for later edits. There is no
automatic downgrade or migration of existing tasks into review.

The Feed distinguishes `add_reviewed_task`, `review_verdict`,
`task_review_passed` and `task_review_returned`. Keep the native
`task_review` card separate from integration.
