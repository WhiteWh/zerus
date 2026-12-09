# Advisor design (proposal — revision 6)

Status: proposal for owner review, not yet accepted. Created 2026-12-08;
revision 6 on 2026-12-09.
Author: session `claude/zerus-work-a5495212/advisor` on `myarch`.
Revision 2 incorporated the round-1 advisor review by
`codex/zerus-work-a5495212/advisor-review` (verdict: revise; four blockers,
five majors). Revision 3 incorporated the round-2 confirmation (verdict:
revise, narrowed; nine dispositions) and the round-3 confirmation (verdict:
revise; one residual Pilot A alignment), all delivered under the existing
wait protocol. The round-4 confirmation resolved the remaining findings:
verdict — approve. Revision 4 applies the owner direction decision of
2026-12-08: the Claude-specific passthrough is rejected as a product
direction — Zerus works on top of native agents, so an Anthropic-only,
session-internal advisor does not fit that layer; the native Zerus advisor
(formerly Level 2) is the product; the "who is the advisor" connection is
explicitly displayed in the interface (G6, the Interface section, AC1).
Revision 5 incorporates the round-5 review by a fresh
`codex/zerus-work-a5495212/advisor-review` session (verdict: revise; two
blockers, three majors, two notes), delivered under the existing wait
protocol. Revision 6 incorporates the round-6 confirmation (verdict:
revise; one remaining state contract) by the same reviewer session.
All rounds are mapped in the Review response section; rows R1–R4
quote the revision-3 Level numbering (Level 1/2/3) as it stood then, with
the superseded marks noted there.
Sources: Claude Code advisor documentation; the `advisor_20260301` Messages
API specification; the Anthropic "advisor strategy" blog post; the
@thedelost three-tier pattern; inspection of the installed Claude Code
2.1.332 binary; the repository map of `src/`, `crates/`, `client/` and docs.

## Problem and evidence base

Zerus runs long-lived agent sessions with native agents (`claude`, `codex`,
`kimi`, `dsh`, `opencode`). Most turns are routine; a small number of
decisions determine the outcome. A session has no first-class way to consult
a second opinion at those decisions. The closest existing flow, the verified
independent technical reviewer, reviews settled reports after the fact.

What the provider numbers establish, and what they do not:

- Anthropic's benchmarks measure an in-request advisor that sees the full
  conversation: SWE-bench Multilingual +2.7 points at 11.9% lower cost per
  agentic task; BrowseComp Haiku with an Opus advisor 41.2% versus 19.7%
  solo.
- They establish neither the value of a persistent independent agent reading
  a selected excerpt — the shape of a native Zerus consultation — nor
  mandatory review of every task.
- The operating agreement favors quick acceptance from existing evidence and
  commissions another check only when its outcome could change the decision;
  Claude is suspended for coordinator staffing until the owner revisits that
  decision.

This proposal is therefore framed as an opt-in experiment with recorded
evidence, not a default-on feature.

## Owner decision (2026-12-08)

- The "native Claude advisor" (the Anthropic built-in advisor passthrough)
  is explicitly not a product direction: Zerus works on top of native
  agents, and an Anthropic-only, session-internal advisor does not fit that
  layer. The passthrough remains prior art and mechanism semantics only.
- The product is the native Zerus advisor (formerly Level 2): an
  agent-agnostic consultation over the existing `hgs` mechanisms, available
  to all five supported agents as both requester and advisor.
- The "who is the advisor" connection is explicitly displayed in the
  interface: every advisor-enabled session and every consultation record
  names its advisor with exact identity; an unset advisor shows "none".

## Goals

- G1. A session, or its team, can consult a second opinion at decision
  points with an auditable outcome: the pilot records a transport receipt as
  delivery evidence; the typed verdict record is the later gate-grade
  requirement (design work before any compulsory gate).
- G2. The consultation path works across all five native agents; coverage
  claims are scoped to the requester/advisor provider pairs actually tested
  and published.
- G3. Bounded cost: per-attempt caps on aggregate open work and total
  consultations, bounded input and output. One product surface; the former
  Level 1/Level 2 cap split is gone with the rejected passthrough.
- G4. Policy, not coercion: default-off; per-computer and per-team opt-in;
  invalid configuration fails closed; an unknown delivery is never replayed;
  an advisor outage never blocks advisory work or report submission. The
  later compulsory gate holds its named Done transition for a missing
  approval until a current approval arrives or an explicitly authorized,
  audited override is recorded.
- G5. Advisory first: existing acceptance authority stays in force; a
  compulsory gate is a later owner decision on an explicitly named
  transition.
- G6. Identity is explicit: the interface and audit records always name the
  advisor session (name, agent, account) and the requester session; the
  connection resolves through the `zerus://` session reference and
  `hgs inspect`, never through prose alone.

Non-goals: replacing product-lead review; widening automatic tool approvals;
delegated execution authority for the advisor — a normal advisor session and
its guarded CLI workflow retain their existing tools, and this feature grants
the advisor no new execution authority; cross-computer advisors in the
pilot; compulsory acceptance gating in the pilot; ambient full-transcript
transfer for native consultations; new Team authority beyond existing
guarded dispatch until its contracts and failure tests exist; the
Claude-specific passthrough as a product surface (owner decision
2026-12-08).

## Prior art and mechanism semantics

Claude Code advisor — prior art only, not a product surface (documentation
plus binary inspection, v2.1.332):

- `/advisor` command, persistent `advisorModel` setting and session-scoped
  `--advisor` flag have different side effects; the flag is not listed in
  `--help`.
- Pairing is validated by an `advisor_rank` field in the model catalog; the
  advisor must rank at or above the main model. A lower-ranked pairing runs
  without the advisor silently.
- Gates: first-party provider plus a fetched feature flag
  (`tengu_sage_compass2`), or `CLAUDE_CODE_ENABLE_EXPERIMENTAL_ADVISOR_TOOL=1`;
  `CLAUDE_CODE_DISABLE_ADVISOR_TOOL=1` turns it fully off. The internal flag
  name and the environment overrides are observations of binary 2.1.332;
  the documented native capability informed the consultation design.
- No CLI setting caps or forces consultations; advisor usage counts in
  native session totals. The separate `usage.iterations[]` shape is
  documented for the Messages API, not for the CLI.
- Toggling preserves the main model's prompt cache; the advisor's own reads
  are not cached without the explicit `caching` option.
- API mechanics relevant to passthrough providers: empty-input
  `server_tool_use`, a full-transcript advisor pass inside the same request,
  `advisor_tool_result` (plaintext or `encrypted_content`), `pause_turn`
  resumption with the same tool and beta header, typed error codes that
  never fail the request.
- What the passthrough teaches the native design: distinguish requested from
  confirmed activation; disclose what an advisor sees; treat typed error
  outcomes as facts that never fail the main request; keep caps and consent
  explicit. The passthrough itself is rejected as a product direction
  because it is Anthropic-only and session-internal, while Zerus works on
  top of native agents.

Zerus mechanisms and what each one proves:

- A completed `hgs wait` proves a later submission reached the exact waiting
  conversation. The delivery receipt carries request ID and time; it supplies
  no independent advisor attribution, verdict body, or binding to a task,
  attempt or reviewed artifact (`src/state/attachments.rs`,
  `src/state/waits.rs`).
- Two open consultations for the same waiter could each settle against the
  same submitted message under the present receipt check. Single-use
  settlement is therefore a property of the later gate-grade durable guard,
  not of today's waits.
- The verified technical reviewer proves more than delivery: exact reviewer,
  report and evidence checks (`src/tasks/technical_review.rs`).
- The wait journal is private local SQLite with expiring settled details;
  task history replicates across computers and to phones.
- Team confirmations: the Confirm folder delegates startup folder trust for
  verified team worktrees and exact covered Codex hook trust; resume-exited
  is a separate permission with its own limit. Neither authorizes arbitrary
  consultation prompts, new provider/account data sharing, billing consent
  or tool approvals.

## Design

### Native Zerus advisor — the product (advisory-mode pilot)

Framing: a normal agent session with an advisory assignment and no special
privileges. A role prompt alone does not enforce read-only behavior;
provider-specific isolation and a trusted submission path must be defined
and tested before any "read-only / no tools" guarantee is claimed.

- Advisor identity: the owner can mark existing sessions on the owning
  computer as advisors, and select one for each requester. The advisor
  relationship is recorded with exact identity and displayed explicitly in
  the interface (see the Interface section below).
- Consultation transport: the existing guarded send and wait protocol
  (wait begin, scoped reply ticket, ack, send, finish). The pilot is an
  independent advisor consultation, distinct from `hgs wait begin-external`,
  which on local origin/main has no agent producer reference. The minimal
  pilot needs nothing beyond this transport; the transport receipt is the
  pilot's delivery evidence, and the pilot metadata section below is the
  authoritative consultation record.
- Request payload: explicitly selected, bounded excerpts. The allowed
  fields for the pilot are: the task reference (UUID), the checkpoint name,
  a plan or diff summary under a numeric cap recorded in the policy before
  sending (8,000 characters per field for the pilot), and the immutable
  input digest; raw journal pages and attachments are excluded by default.
  Each field carries a size bound. The destination account/provider is
  approved per policy, and what that provider processes or retains is
  stated before live use. Ticket secrets and consultation bodies stay out
  of the replicated audit; durable facts carry minimal IDs and outcome only.
- Single explicit pilot checkpoint, named directly: before the pinned
  `report-attempt` (a bare managed `report` is history-only; managed
  executors move an eligible result to In review). The pilot deadline is 30
  minutes to a first verdict, after which the manual continuation path
  applies. Aggregate open work is capped at one consultation per attempt;
  the pilot's total-count bound is one deliberate consultation.
- Automatic plan-lock and double-failure detection, and pre-stage commit
  suggestions, are future advisory-only triggers until a source and an
  enforceable boundary are specified: a raw log match or self-report cannot
  prove two separate failures of the same invocation in the same attempt,
  and an agent can stage a Git index outside `hgs`.
- Pilot reservations: the pilot is one manual consultation per attempt; the
  existing private local wait journal records the reservation and no new
  durable reservation mechanism is promised in the pilot. The reservation
  convention binds it to its consultation: the requester opens the wait with
  the label `advisor <task-ref> <attempt> <checkpoint>`, where the task
  reference is the task's own `T-xxxxxx` identifier, the attempt is the pinned
  attempt UUID and the checkpoint is the record's checkpoint name, so the
  reservation binds this exact attempt of the task — and not any other open
  wait, another attempt of the same task, or another checkpoint of the same
  attempt; the consultation record verifies the recorded wait's label, waiter,
  producer, bound run and settled state against the journal before it writes,
  and a claimed delivery must carry its operation receipt. Gate-grade
  reservations (persisted, deduplicated before sending, per-attempt
  aggregate caps) are design work before any later implementation. Native
  work and attention priority is preserved.
- Outage behavior: progress and report submission keep working. "Advisor
  unavailable" is recorded as a fact; it never blocks and never satisfies a
  required review. The later compulsory gate holds the named Done
  transition for a missing approval until a current approval arrives or
  the authorized override is recorded.
- A model's `stop` verdict is advice about the work; it grants no native
  Stop authority.

Pilot metadata and authoritative identity (round-5 blocker 1):

- The wait journal is transport evidence only: it records the requester, the
  supplied producer reference, generic wait state and a body-free delivery
  receipt, and its settled details expire. It is not the authoritative
  consultation record, and the task history is a separate store.
- The authoritative source is the requester session's managed task record:
  the owning writer for advisory metadata is the same writer that already
  owns the task attempt record in the replicated task history. The pilot
  writes advisory metadata as minimal durable facts attached to the task
  attempt — advisory metadata without AC5's typed verdict: no new durable
  reservation mechanism, existing manual reservations and receipt-only
  delivery evidence preserved.
- Each consultation record binds, with verified identities: the requester
  session reference, the project/task UUID, the attempt ID, the checkpoint
  name and the immutable input digest; and the advisor session reference as
  verified at selection time — name, agent, account label, and the run and
  conversation IDs of that exact binding, resolved by the bounded exact-ID
  lookup in the Interface section. Each reservation captures the verified
  live advisor run and binds it to the task's project, UUID and attempt. The
  existing declaration journal admits one reservation for that attempt. The
  record also carries the wait ID, the reserved delivery UUID supplied with
  the reply ticket, and the outcome fact
  (delivered, unavailable, cancelled or late).
- Advisor reselection never rewrites history: a record keeps the advisor
  identity verified at its own binding time. The current binding lives in
  the requester's session settings; the historical views recover after
  restart or reselection by reading the current binding from configuration
  and the historical records from the durable task store, both indexed and
  bounded. The expiring wait journal is never the recovery source for
  historical records; the state restoration contract below governs the
  in-flight consultation.
- State restoration after a restart (round 6): the Advisor field restores
  in a fixed order — the current binding from the requester's session
  settings; the in-flight consultation from the open wait journal;
  the history from the managed task record. An open wait is durable local
  state, not an expiring settled detail: after a same-run desktop restart,
  an acknowledged open wait whose ticket binds the current task attempt and
  the current binding restores as consulting. If the journal entry is
  missing, or its ticket no longer binds the current attempt, while the
  task record shows the advisory fact undelivered, the state falls back to
  assigned and the open wait is reported as unknown — never replayed. A
  run change re-verifies the bound run: an open wait bound to a previous
  run of the same conversation is no longer consulting evidence and
  follows the unavailable path.
- Late reply correlation (round 6): when the advisor delivers after the
  wait was cancelled or timed out, `hgs wait finish` refuses the
  settlement. The requester's writer then correlates the late reply with
  the cancelled consultation through the recorded wait_id and task
  attempt. The reserved delivery UUID must match the send receipt from the
  advisor run to the original requester run. The cutoff is the earlier of
  first cancellation and the deadline, measured at submission. The requester
  durably records the outcome fact "late" with that delivery UUID. The late fact never
  revives the consultation. A late reply that matches no recorded
  consultation is treated as ordinary input and recorded as unattributed;
  it is never replayed.

Gate-grade verdict record (later design work; required before any compulsory
gate — the pilot does not promise it):

- A typed advisor-result write admitted from the exact assigned and
  independently verified live advisor.
- Bound to: consultation ID, project/task UUID, policy generation, original
  task attempt, checkpoint and immutable input digest; for final acceptance
  also the current report ID and revision.
- Recorded under the owning writer; stale or competing results rejected;
  single-use settlement (two open consultations for the same waiter cannot
  both settle against one submitted message); the guarded send receipt
  retained for notification and wait settlement.
- Independent technical completion, person and Team review routes are
  preserved; if the owner chooses overlap, explicit precedence is stated.
- Writer ownership, retention and crash consistency for this record remain
  design work before any implementation.

If the owner later wants a compulsory gate:

- It attaches to the explicitly named Done transition; only `approve`
  satisfies it; `revise` and `stop` route to an existing review owner.
- A visible blocked state and an explicitly authorized, audited override.
- A supported writer fence, or proof that every route capable of accepting
  the governed task enforces the gate, including stale peers and phones.
  Until then the advisory metadata pilot avoids the migration.

### Interface: explicit advisor identity ("who is the advisor")

Owner requirement (2026-12-08): the advisor connection is explicitly shown
in the interface, never implied.

- Advisor-enabled sessions show their advisor with exact identity: session
  name (provider, project, tag), agent, account label and mark — reusing
  the existing identity mechanisms (account marks, `zerus://` session
  references). The pilot's selector names any existing session on the
  owning computer; the owner may select a team member or an independent
  session.
- The session details screen shows an "Advisor" field: a clickable
  `zerus://` session reference, resolvable with `hgs inspect`, plus the
  advisor's current state. An unset advisor shows "none" explicitly; a
  configured binding that no longer resolves shows an explicit
  "unresolved" state — the two are never the same field value.
- State evidence is defined per state (round-5 major 1):
  - assigned: a durable binding exists for this requesting session;
  - consulting: an open wait with an acknowledged ticket bound to this
    consultation and its advisory request is in flight; a generic wait
    acknowledgement or a native busy flag alone never establishes this;
  - busy: the advisor session is active on unrelated work (its native busy
    state plus a different conversation or task);
  - unavailable: the advisor is ended, offline, at its usage limit or
    refused;
  - timeout and cancel return the state to assigned or unavailable, never
    leave it stuck at consulting, and input arriving late after a cancel is
    recorded as a late fact without reviving the consultation;
  - state restoration after a same-run desktop restart follows the pilot
    metadata contract: the open wait journal is the live evidence for an
    in-flight acknowledged consultation, while the configuration and the
    task record restore the binding and the history.
- Every consultation record names both sides with exact identity — the
  requester session and the advisor session — in the activity journal, the
  audit records and the task history, bound as described in the pilot
  metadata section above. The later gate-grade verdict record adds the
  typed settlement (AC5).
- Team UI: the advisor role displays like any other member (role palette
  from `client/src/ui/teams/roles.ts`), and a pending or in-flight
  consultation appears with the advisor's identity — deferred to the Team
  increment. At that increment the team setting explicitly chooses between
  a bound member (existing membership semantics) and an independent
  advisor (an explicitly identified connection that implies no membership
  and no Review-stage authority), and its state source ties to the chosen
  Option A/B contract.
- Session details provide the role switch and the requester assignment.
  The picker lists marked advisors on the requester's computer and also
  accepts a durable session ID or reference. The list shows separate
  indicators for an advisor role and an assigned advisor. The former
  computer-wide choice carries forward as a marked candidate. The owner
  decides which sessions assign it. The picker reads bounded pages of
  marked catalog rows; exact resolution occurs once on selection.
- Identity resolves by reference, not prose: the interface shows names and
  IDs; the person can inspect both sessions with `hgs inspect`, and the CLI
  verifies computer and conversation identities and follows session
  renames.
- Bounded, verified desktop resolution (round-5 blocker 2): reference
  inspection already verifies machine and conversation identity and follows
  renames, but its underlying resolver collects ordinary records and
  DSH/OpenCode snapshots under the root lock before filtering
  (`src/state/mod.rs`), the desktop bridge copies a reference from a known
  target (`client/src-tauri/src/actions.rs`), and team member navigation
  scans ordered rows (`client/src/ui/teams/member-session.ts`). None is a
  bounded click/refresh path at tens of thousands of sessions. The design
  adds an in-app read-only action backed by a bounded exact-ID or indexed
  lookup with the same verification, covering: a renamed session (resolved
  by ID, following the rename), a missing or stale binding (the explicit
  unresolved state), and a same-name replacement (the exact ID
  distinguishes it from the namesake).
- Bounded and rule-compliant: identity lookups use bounded indexed reads
  (session counts can reach tens of thousands); no unbounded per-session
  GUI caches; the interface obeys the repository dot-separator rule
  (`scripts/check-ui-separators.py`).
- Integration points: `client/src/ui` (session rail, cards, details), the
  settings screens, the bounded resolver action, `hgs inspect` reference
  output, and the audit record writers; `client/src/ui/teams`
  (`TeamPage.tsx`, member cards, `roles.ts`) joins at the Team increment.

### Team advisor — contract first (later stage)

Facts about today's mechanics:

- A free-form advisor role is valid in team templates today.
- The existing Review stage has an independent holder and a `pass`/return
  outcome; return reopens the implementer's task, and some pipeline policies
  auto-accept on pass. Option A below is a post-report review; Option B
  requires its own compatible contract. Neither supplies a mid-task Team
  advisor by itself; mid-task Team advice is deferred.
- `PhaseReview` previews a phase planning draft; it is the wrong UI surface
  for a member report.
- In-team dependencies use managed stage attempts and `hgs team verdict`;
  independent waits apply to outside-team consultations.
- The team advisor's identity follows the same Interface rules; the team
  setting and its pending/in-flight displays belong to the Team increment,
  where the bound-member versus independent-advisor choice is made
  explicitly and the state source ties to the chosen Option A/B contract.

Two contract options, each requiring its own failure tests:

- Option A: demonstrate a named advisor role on today's Review stage, the
  existing report/stage UI and an explicitly lead-owned acceptance pipeline.
- Option B: spec a genuinely advisory stage with no implicit return or
  acceptance, plus a versioned compatibility contract.

Consultations are offered through existing guarded Team task dispatch. Any
new consultation policy gets its own explicitly scoped, confirmed Team
setting through the owning computer's native window. Native questions and
permissions keep their existing verified routes; the Confirm folder keeps
its current exact scope.

## Audit, replication and privacy

- The owning writer is decided for reservation, typed verdict and transition
  before any gate exists.
- Replicated facts keep minimal durable IDs and outcome; revocation,
  conflict, retention and crash recovery are defined; the original send ID
  is preserved on uncertainty.
- Audit records name both consultation sides with exact identity (session
  reference, agent, account); identity resolution is a bounded indexed read.
- The authoritative consultation metadata source is the requester's managed
  task record (replicated task history); the wait journal stays transport
  evidence with expiring settled details, is never the recovery source for
  the historical views, and serves as the live evidence for the in-flight
  consultation only under the state restoration contract.
- The private local wait journal and the replicated task history are
  distinct stores; a typed `Audit::Consulted` alone supplies neither
  atomicity across stores nor enforcement by older or offline writers.

## Pilot plan and rollout

Per the owner decision of 2026-12-08 there is one pilot, not two:

- One deliberate external consultation under the existing wait protocol
  (native advisor transport, advisory mode), on one real decision with
  consequential uncertainty, plus the explicit "who is the advisor" identity
  display in its consultation record and in the session's interface.
- The intervention is the manual guarded second opinion. The decision and
  its evidence are recorded under the ordinary review before the advice is
  requested; afterwards the record states what the advice changed, the
  elapsed time and cost, and the stopping condition. The comparison is
  against the existing review workflow, not against an ideal.
- Enrollment and spend are asked of the owner separately; no common provider
  ranking is needed for an owner-selected advisor.
- The Claude passthrough remains available to people who run Claude Code
  directly; it is not Zerus product work.

Deferred until contracts and failure tests exist: compulsory acceptance,
ambient transcript transfer, new Team authority, detailed in-session
accounting, the gate-grade typed verdict writer, mid-task Team advisor.

## Tests and evidence

- Busy advisor; cancellation racing delivery; late advice; restart after
  reservation or submission; unknown delivery staying non-replayable.
- Identity display: consultation records and the session interface show both
  exact identities; an unset advisor shows "none"; a configured binding
  that no longer resolves shows "unresolved"; the shown reference resolves
  with `hgs inspect` and follows a session rename.
- Resolver cases: rename, missing or stale binding, same-name replacement;
  the settings picker pages stably while new records arrive; no per-card
  lookup fan-out.
- State cases: timeout and cancel return the state to assigned or
  unavailable; late input after a cancel is recorded without reviving the
  consultation; a generic wait acknowledgement or a native busy flag alone
  never shows consulting.
- Restoration cases: a same-run desktop restart restores consulting from
  the open wait journal, assigned from the configuration and history from
  the task record; a missing journal entry with an undelivered task fact
  falls back to assigned with the wait reported unknown; a run change
  re-verifies the bound run and routes a stale-run wait to unavailable.
- Late reply cases: a late delivery after cancel or timeout is correlated
  by wait_id and attempt and recorded as a late fact with its send
  request_id without reviving the consultation; an unattributable late
  message is recorded as unattributed and never replayed.
- Old-writer, competing/reopened report and crash/restart cases for any
  typed verdict store (later design work).
- Evidence that cancelled, revoked and stale results cannot satisfy a new
  checkpoint (later design work).
- The tested requester/advisor provider pairs and exact caller paths are
  published; each claimed provider in G2 is tested individually (AC4 must
  not be a single "or" over all five).

## Risks and open questions (owner)

- Owner: approve the account/provider, the allowed data and the spend or
  time ceiling, including any Claude staffing exception or required Fable
  usage-credit consent.
- Owner, separate later decisions: the future mandatory Done gate, and the
  Team Option A/B choice.
- Cost runaway without caps; mitigation: per-attempt aggregate caps.
- Latency; mitigation: bounded slices, deadline plus manual continuation.
- Identity confusion when one session serves several requesters: the pilot
  keeps one advisor relationship per requester per attempt, and every
  consultation record shows the requester identity beside the advisor
  identity.
- The provider benchmark does not transfer to excerpt-reading persistent
  agents; the pilot evidence, not the blog, decides adoption.

## Acceptance criteria

- AC1 (identity). An advisor-enabled session and its consultation records
  explicitly show both exact identities — the requester session and the
  advisor session (name, agent, account); the connection resolves through
  the `zerus://` reference and the bounded verified lookup, follows session
  renames, and distinguishes a same-name replacement; an unset advisor
  shows "none" and a configured binding that no longer resolves shows
  "unresolved"; the Advisor field's state follows the defined evidence
  (assigned / consulting / busy / unavailable), where a generic wait
  acknowledgement or a native busy flag alone never shows consulting.
- AC2 (advisory pilot). One deliberate consultation completes through the
  existing wait protocol; the pre-advice decision and evidence are recorded
  under ordinary review first, and the record afterwards states what the
  advice changed, the elapsed time and the cost; an unavailable advisor
  never blocks progress or report submission.
- AC3. An abandoned wait is cancelled; an unknown delivery is never
  replayed; the transport receipt serves as the pilot's delivery evidence.
  Single-use settlement against competing consultations is a later
  gate-grade property (AC5).
- AC4. Each claimed provider pair is tested individually with its exact
  caller path published.
- AC5 (gate-grade, later owner decision). The typed verdict record binds
  consultation, task UUID, policy generation, attempt, checkpoint and input
  digest (plus report ID and revision at acceptance); stale, competing,
  cancelled and revoked results cannot satisfy the checkpoint; two open
  consultations for the same waiter cannot both settle against one
  submitted message.
- AC6 (product rollout check; later, before any all-five claim). The
  rollout exercises claude, codex, kimi, dsh and opencode in each role —
  requester and advisor — with the tested pairs and exact caller paths
  named. The pilot keeps its one-pair limit and pair-specific claims; AC4
  alone does not establish all-five coverage (round-5 major 3).

## Review response

Rounds 1–4 by `codex/zerus-work-a5495212/advisor-review`: round 1 (verdict:
revise; four blockers, five majors), round 2 (verdict: revise, narrowed;
nine dispositions), round 3 (verdict: revise; one residual Pilot A
alignment), round 4 (verdict: approve). Round 5 by a fresh
`codex/zerus-work-a5495212/advisor-review` session (the round 1–4 session
was archived; the default codex account was at its usage limit, so round 5
ran on the `codex-f970ef234e` account), verdict: revise — two blockers,
three majors, two notes; reviewed against checkout c946a7b78 and local
origin/main e3ed7a2d7. Round 6 by the same session, verdict: revise — one
remaining state contract (Advisor-field restoration after a same-run
desktop restart and late-reply correlation when `hgs wait finish` refuses
the settlement). The rows quote the revision-3 Level numbering as it
stood then; the owner decision of 2026-12-08 supersedes the Level 1/Level 2
pilot split.

| # | Review point | Disposition |
| --- | --- | --- |
| R1-1 | A wait receipt is not an independent verdict | G1/AC3 now split: transport receipt is the pilot's delivery evidence; the typed verdict record and single-use settlement are the later gate-grade design (AC5) |
| R1-2 | Outage contradiction and undefined verdict effects | Advisory mode first; outage never blocks advisory work or report submission (G4); later gate on the named Done transition; `stop` is advice, not native Stop authority |
| R1-3 | Team confirmations scope overclaimed | Consultations via guarded Team task dispatch; own explicitly scoped confirmed Team setting; Confirm folder scope unchanged |
| R1-4 | Privacy and the read-only claim | Bounded selected excerpts; attachments excluded; pilot described as a normal agent without special privileges; non-goal rephrased as "no delegated execution authority"; passthrough full-conversation disclosure |
| R1-5 | Level 1 activation evidence | Requested/confirmed/unavailable/unknown states; session-scoped flag path only for the pilot; unset inherits, explicit Off suppresses via session environment; invalid pairing behaviour defined; "confirmed enabled" wording; 2.1.332 internals marked as observations, documented capability is the pilot contract; superseded for the product by the owner decision — the Level 1 launch criteria are history |
| R1-6 | Checkpoint proof and caps | Checkpoint named directly (before the pinned `report-attempt`); 30-minute deadline plus manual continuation; one open consultation per attempt; one deliberate consultation bounds the pilot total; G3 caps scoped to Level 2 |
| R1-7 | Team stage mechanics | Review-stage authority, `PhaseReview`'s real role and the Team/outside wait boundary stated; Options A/B carry their own contracts; mid-task Team advice deferred |
| R1-8 | Audit/replication split | Owning writer decided before any gate; minimal durable IDs; writer fence or all-route enforcement for a hard gate; the pilot uses the existing wait journal, no new durable reservation mechanism promised |
| R1-9 | Evidence base | Benchmarks scoped to the in-request advisor; the pilot comparator clarified (manual guarded second opinion; pre-advice record under ordinary review); owner asked about enrollment and spend |
| R2-1 | AC3/Pilot B vs G1 consistency | Fixed: single-use settlement deferred to AC5; transport receipt named as pilot delivery evidence |
| R2-2 | Scope "never blocks" | Fixed: G4 and the native advisory scope to advisory work and report submission; the later gate holds Done until the authorized override |
| R2-4 | Payload fields not enumerated | Fixed: allowed fields enumerated (task UUID, checkpoint name, capped summary, input digest); destination and data handling approved before live use |
| R2-5 | AC1 launch path and fallback | Fixed: session-scoped `--advisor` only; unset inherits; explicit Off via session environment; invalid pairing behaviour defined per foreground/background (superseded by the owner decision: the passthrough leaves the product) |
| R2-6 | Checkpoint naming and caps scope | Fixed: checkpoint named; caps scoped to the native advisor; deadline and aggregate limit named before the pilot |
| R2-8 | Pilot reservation location | Fixed: existing wait journal; single manual run; no new durable mechanism promised |
| R2-9 | Comparator clarity | Fixed: intervention named; pre-advice ordinary review record, then post-advice delta record |
| R3-2 | "until the authorized override" wording | Fixed: the later gate holds Done until a current approval arrives or the authorized override is recorded |
| R3-4 | Numeric summary cap not recorded | Fixed: 8,000 characters per summary field recorded in the policy before sending |
| R3-5 | Lower-ranked pairing vs the launch-error conflict; "confirmed enabled" without positive evidence | Fixed: a lower-ranked pairing records the non-activation result while the session starts (foreground and background); the foreground error is reserved for actual native launch refusals; "confirmed" requires positive activation evidence (superseded by the owner decision for the product surface) |
| R4 | Final confirmation of the three residual fixes | Verdict: approve — the Level 1/AC1 non-activation and confirmed-evidence rules, the Done-gate hold wording and the recorded 8,000-character cap are all confirmed; ready for the owner to choose a pilot; its Level 1 portion is superseded by the owner decision |
| Owner | 2026-12-08 direction decision | The Claude passthrough is rejected as a product direction (Zerus works on top of native agents); the native advisor is the product (G2, G3, Design); explicit "who is the advisor" identity in the interface (G6, the Interface section, AC1); one pilot replaces Pilot A/B |
| R5-1 | Pilot metadata: authoritative identity and consultation bindings; the wait journal lacks the verified advisor account and the task/attempt association and its settled details expire; recovery after restart or reselection | New pilot metadata section: the requester's managed task record is the owning writer of advisory metadata (minimal durable facts on the task attempt, no AC5 typed verdict, no new durable reservation); each record binds the requester, task UUID, attempt, checkpoint and input digest plus the advisor identity verified at selection (name, agent, account label, run and conversation IDs), the wait_id, the delivery request_id and the outcome fact; reselection never rewrites history; views recover from configuration plus the durable task store, never from the expiring wait journal |
| R5-2 | Bounded verified desktop resolution: the current resolver collects records and snapshots under the root lock before filtering; the desktop bridge copies from a known target; team navigation scans ordered rows | Interface section: an in-app read-only action backed by a bounded exact-ID or indexed lookup with the same verification; rename, missing/stale binding and same-name replacement cases defined; paged settings picker; resolution once on selection, no per-card lookup fan-out |
| R5-3 | G6/AC1/state-test alignment: requester identity on record surfaces, current state in details, consulting evidence, timeout/cancel and late input, unset versus unresolved | AC1 rewritten to both identities, the defined state evidence (assigned / consulting / busy / unavailable), the explicit unresolved state and the state tests in the Tests section; the Settings and Team UI surfaces are checked in their rollout stages |
| R5-4 | Team binding and rollout boundary: the member-card promise versus deferred Team work; bound member versus independent advisor | Team UI displays deferred to the Team increment; the increment's team setting explicitly chooses a bound member (membership semantics) or an independent advisor (explicitly identified connection, no implied membership, no Review-stage authority), with its state source tied to the chosen Option A/B contract |
| R5-5 | All-five testability: AC4 passes with a single claimed pair | AC6 added: a product rollout check exercises claude, codex, kimi, dsh and opencode in each role with named tested pairs and exact caller paths; the pilot keeps its one-pair limit and pair-specific claims |
| R5-6 | Notes: superseded marks and pilot wording | R1-5 and the Level 1 portion of R4 are marked superseded alongside R2-5/R3-5; the pilot wording uses "independent advisor consultation", distinct from `hgs wait begin-external` (no agent producer reference on local origin/main) |
| R6 | State contract: Advisor-field restoration after a same-run desktop restart when the declared recovery sources omit the open-wait state; late-reply correlation when `hgs wait finish` refuses the settlement | Pilot metadata section: ordered state restoration (configuration binding, open wait journal as the live evidence for an in-flight acknowledged consultation, task record for history; fallback to assigned with the wait reported unknown when the journal entry is missing; run-change re-verification routes a stale-run wait to unavailable); the late reply is correlated by wait_id and attempt and recorded as a late fact with its send request_id without reviving the consultation; an unattributable late message is recorded as unattributed and never replayed; the Interface, Audit and Tests wording aligned |
