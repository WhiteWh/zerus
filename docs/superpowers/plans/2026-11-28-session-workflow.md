# Session Workflow implementation plan

**Product goal.** A person can run a task with a workflow in one Zerus chat. They can draw the workflow, ask an agent to build or modify it, or start from a saved template. The same graph works with several provider agents or one local agent that loads the context for each role. The person can change the workflow during a run and see which evidence still applies.

**Status.** Product and engineering proposal, 28 November 2026. The agreed interaction starts in a **Session Workflow** tab next to **New Team**. Applying a workflow attaches it to the selected chat with execution off. The proposed first release supports one attachment and one active run per chat, one executing step per run, nested loops and sequential collection traversal. A concrete request starts a run. These defaults keep the target of a message, edit or decision visible.

## 1. The first minute in the product

1. Open **Session Workflow** in a session. Show a node palette, canvas, inspector and access to the designer assistant. Opening the view reads the draft or attachment. Creating a worker, invoking the assistant, running commands and changing files all require subsequent actions.
2. Choose **Blank workflow** or a saved project template. Edit by hand or ask the designer to change the selected nodes. Both paths edit the same saved draft. Support undo, keyboard selection and connecting nodes through the inspector as well as on the canvas.
3. Choose **Preview** to walk through example outcomes. At each step show the next node, its role, resolved inputs and loop counters. This runs the same transition logic on sample data with a simulated executor. It makes no provider call and runs no command.
4. Choose **Apply to this session**. Show the session and computer in the action, pin the validated revision and display the attachment as **Off** in the chat. Saving to the template library is a separate action. Each attachment owns its revision. Updating the template offers an explicit update for existing attachments.
5. Enable the attachment. In the composer, **Run with workflow** starts the selected request. Ordinary messages keep their existing meaning. A running step offers **Clarify this step**. A review card identifies the candidate, measurements and specific attempt being accepted or returned.
6. Show a compact chat panel with the active step, iteration, executor, last result and reason for waiting. Open the corresponding node directly from that panel. Disabling the attachment prevents new starts and holds an active run at its next boundary. Enabling it again makes **Resume** available. **Stop current work** identifies the actual in-flight operation and reports the observed outcome.

A switch to another chat preserves the original draft and run under their owning session. Reopening an archived session for inspection provides read-only history. Before starting or applying, the service checks the selected session identity again. Renaming a session must preserve its attachment.

## 2. What a graph and its results mean

| Construct | Execution contract |
| --- | --- |
| Start / Finish | Start receives the request and records its identity. Finish produces a result with evidence and unresolved items. Formal task acceptance follows the existing task controls. |
| Agent step | Declares a role, instructions, required typed inputs, output schema and allowed outcomes. An incomplete report can request data or clarification. |
| Command | References a configured command with validated arguments, working directory, timeout and result decoder. Record exit status and evidence separately from the business verdict. |
| Decision / Review | A decision evaluates a bounded expression on declared results. A review names who may decide and binds the decision to the reviewed output and attempt. Each outcome has one destination. |
| Loop | A container declares its body, continue and exit conditions, iteration cap and no-progress action. A nested loop has a fresh counter within each parent iteration. |
| For each | Snapshots an ordered collection of item identities at entry. Re-entry after a restart keeps the same cursor. A later measurement can explicitly produce a new collection. |

Use stable node IDs. Keep canvas positions and collapsed groups separate from execution semantics. The canvas shows control flow. In the inspector, an input names its producer and scope, such as *profile from this outer iteration*, *latest accepted code baseline*, or *rejection from the previous attempt at this hypothesis*. An unavailable required input blocks the step with its name. A stale result remains readable in history.

Validate on apply and again against current capabilities on start. Check entry and reachable exits, required inputs along every reachable branch, unique outcome routes, loop ownership of return edges, bounds on iterations and collection sizes, executor capabilities and independent reviewer availability. Expose the failure at the affected node. Keep errors distinct from business outcomes. A failed profiler, an inconclusive sample and an experiment that made performance worse have different routes.

## 3. Reference workflow and evidence

The optimization template defines a reproducible workload and an interval of work on one thread. The proposed detection rule is **interval duration > 30 ms AND consumer time / interval time > 0.10**. For a 40 ms interval, 5 ms qualifies and 4 ms does not. Record the interval definition, clock basis, inclusive or self time and aggregation method in the template. Detection thresholds and acceptance criteria are separate settings. A change can remove a hotspot by moving cost elsewhere.

| Point in the run | Inputs, decision and next step |
| --- | --- |
| Outer measurement | Capture the accepted code baseline, build configuration, workload, environment and sampling policy. Produce a trace reference and measured consumers. With sufficient evidence and no qualifying consumers, proceed to final review. Missing samples request measurement again. |
| Cause analysis | Detail the expensive consumers, record the evidence for each suspected cause, and propose an ordered set of hypotheses. Give each hypothesis an expected improvement and a way to disprove it. |
| Inner experiment | Choose an applicable hypothesis. Establish an identifiable candidate based on the last accepted baseline. Apply only its change, build it and measure with comparable settings. |
| Verdict | Accept a reproducible improvement that passes the configured overall metric and regression checks. Reject a failed hypothesis with the reason. Inconclusive or incomparable data goes back to measurement of the **same candidate**. |
| After acceptance | Promote the candidate to the accepted baseline. Keep remaining hypotheses and recheck whether each problem still reproduces before spending another experiment on it. After processing the list, return to outer measurement. |
| After rejection | Preserve the measurements and candidate for inspection as configured. Restore or isolate the experiment's own changes before trying a revised or different hypothesis. An exhausted list with no progress asks the person how to proceed. |
| Completion | Present before/after evidence, accepted changes, discarded hypotheses and remaining risks. Ending the run and accepting a project task are separate recorded decisions. |

**Workspace rule.** The run records the candidate's base and the exact changes it owns. Prefer an explicitly chosen isolated experiment workspace when available. In a shared or ordinary non-Git folder, use a verified snapshot/patch for the affected files or pause for manual disposition if the changes cannot be isolated. Never initialize Git implicitly. A concurrent human edit, ambiguous ownership or partial application requires a comparison before proceeding. Artifact identity alone does not authorize file restoration. Measurement and review can proceed on a retained candidate while the user decides its disposition.

## 4. Execution, context and recovery

| Record | Required identity and use |
| --- | --- |
| Definition and attachment | Immutable semantic revision, editable draft, template origin, owning computer and session, enabled flag. A saved layout can change independently. |
| Run | Stable run ID, originating request and optional project task/attempt, pinned definition, current revision, owner, lifecycle, cumulative budget. |
| Visit | Run, node, nesting path and collection item. Returning to a node creates a new visit. A technical retry of the same visit creates a new attempt. |
| Attempt and delivery | Visit, attempt ID, request ID, executor, native run/conversation identity, delivery receipt, outcome and any uncertainty. |
| Evidence and decision | Producer attempt, immutable value or content digest, original location, baseline and scenario, actor, decision and reason. Retain a reference and an explicit unavailable/expired state when large evidence is no longer present. |

**Everything in CodeLore (owner, 29 November 2026).** The execution journal is the CodeLore ledger of the project's store ([FORMAT.md section 8](https://github.com/WhiteWh/CodeLore/blob/main/docs/FORMAT.md)), the run's knowledge is CodeLore records (below), and Session Workflow keeps no store of its own. Ledger kinds: `workflow-draft`, `workflow-revision`, `workflow-attachment`, `workflow-run`, `workflow-visit`, `workflow-attempt` and `workflow-receipt`, keyed `<run>/<visit>/<attempt>` so one entry is one record above. The owner's service is the run's only writer: the `parents` it saw are the expected revision, and a concurrent line shows as a ledger conflict instead of being lost. An effect is reserved by writing its line to a pending file first; the line's content-hash ID is known before dispatch, so an unconfirmed write or delivery is looked up by ID (`lore ledger log`) and never written again as a new line. A project with its store off, or a team in `plain` memory, uses the same format in a local store under Zerus data, so the engine has one storage path. A report writes the reported visit, the next visit and then the run; the run is the commit point, so after a crash between them the same report with the same run heads finishes the begun writes and finds each earlier one instead of writing it twice. A review verdict becomes a `decision` record and a command result measured at a store commit a `reading`; the visit keeps the record ID. In a private Zerus store each workflow write commits the ledger journals and records (`lore: Session Workflow <op>`); a project's own working tree commits them its own way. `execute` performs the waiting step: a command runs in the session's folder (at most ten minutes; exit 0 is the first outcome, anything else the last; the last JSON line of output is the result), and an agent step goes to the session as one `hgs send` whose request ID is the attempt written to the visit beforehand. Only a delivery refused before anything reached the agent may be tried again; a delivered or uncertain attempt waits for the agent's report. `rebase` moves an active run to the attached later revision when that revision keeps the step the run stands at and the loops around it (the kernel's `rebase`), so a step not reached yet can be edited while the run goes on.

Measured on 29 November 2026 (Windows, lore at CodeLore 9de6304, 50 000 visit lines): a batch write of all lines took 3.2 s; with the cache warm, `get` of one visit took 130 ms (the process start alone is about 110 ms), `find` of one run's 100 visits 180 ms, one appended line 135 ms and the next `get` over it 195 ms; a cold cache rebuild took 3.1 s. A transition costs a few such calls, which steps that take minutes absorb. A run's history is read by key order in bounded pages, with a per-run summary entry holding the current step, so opening a chat never folds the whole run.

A single service on the session's owning computer advances each run. UI clients read projections and submit actions with an expected revision and unique request ID. Persist a transition and reserve its effect before dispatch. Record the receipt separately. Recovery from a disconnect or process exit reconciles that exact reservation. Unknown delivery or an unconfirmed command outcome holds the run for inspection. A duplicate resume or late report never repeats an effect or advances a newer attempt. Closing the editor has no effect on execution. On host loss, other clients show the last confirmed state and cannot take over implicitly.

The engine persists both loop-local caps and cumulative run budgets for step/command admissions and active execution time. Explain how waiting for a person affects the clock and show remaining budget before a resume. A proposed default is to exclude human wait time and count retries. Budget exhaustion pauses at a recorded boundary and retains the next action. Provider cost is displayed or limited only where reliable accounting exists.

**Executor binding.** Select roles, machines and providers at binding time. Multi-agent mode uses scoped hand-offs and makes each executor inspectable from its node. Single-agent mode reloads a role's instructions, bounded role-specific notes, current request, chosen evidence and new results since that role last ran. The workflow journal owns durable knowledge. When a role requires a clean context, check adapter support, await confirmation, then bind the next step to the confirmed native conversation. A compacted history cannot satisfy a clean-context requirement. A second role on the same agent cannot satisfy an independent-review requirement. Allow a human reviewer or another eligible executor.

**Knowledge in CodeLore (owner, 29 November 2026).** The workflow journal stays the execution authority: revisions, runs, visits, attempts, delivery receipts and budgets. What a run *learns* goes to the project's CodeLore store ([docs/lore.md](../../lore.md)), under the store's `workflow` area (lore areas match `^[a-z0-9][a-z0-9-]{0,47}$` and are declared in lore.toml, so one area serves every workflow and each record's title names its run and visit), so later runs, other workflows, teams and ordinary sessions find it with `lore find` and its source. Each record cites the run, visit and attempt that produced it, and the journal keeps the record ID.

| What the run learns | CodeLore record |
| --- | --- |
| A measurement with its workload, build and baseline commit | `reading` (`what`, `command`, `value`, `measured_at`). A new accepted baseline supersedes the readings it invalidates; the old ones stay findable as superseded. |
| Accepting or rejecting a hypothesis, a review verdict | `decision` (`question`, `choice`, `reason`, `decided_by` = the person or the role and attempt). A reversed acceptance becomes `reversed`, never deleted. |
| A failure with a known cause and fix (a broken profiler, a flaky build) | `fault`, written when every field is known, as lore's own rule says. |
| A role's standing notes: how the code under optimisation works now | `topic`, per role, bounded by lore's size limit. |
| A procedure the run repeated (build, measure, compare) | `recipe`. |
| Step progress and the hand-off to the next role | Working tier: a `pulse` per role and visit, and a `brief` per role hand-off. These expire by themselves and are promoted to durable records only under lore's strict rules. |

Single-agent mode builds a role's context packet from the role's brief, its topics and the decisions and readings in force for the current baseline (`lore digest` and `lore find` scoped to the `workflow` area), plus the new journal results since the role last ran. Multi-agent mode gives each executor the same scoped query instead of a pasted history. The person sees the exact records a packet used from the node's inspector.

CodeLore follows the project's memory mode. With the project store off, or a team in `plain` memory, the same kinds live in the workflow journal as bounded notes, and the run behaves the same. `read-only` reads and never writes. A store on another computer follows lore's home-computer rule: a write waits for it and the step shows that wait, it is never silently skipped. Writing a record is a journal-reserved effect like a delivery: an unknown write is reconciled by record ID, never repeated blind. Records carry references and digests, never secrets, machine credentials or large artifacts. Sending a record's content to a provider passes the same evidence permission check as any other input.

Before dispatch, resolve evidence on the destination computer and check the configured permission to send it to the selected provider. Surface a missing trace, unavailable executor or unsupported context operation at that step. The designer and workflow reuse existing native permissions. A template carries references and requirements, never machine credentials or an implicit grant to run commands.

## 5. Editing a live run

Both human edits and assistant proposals carry the base draft revision. An assistant returns a proposed graph patch and rationale. Show a diff, validate the result and preserve intervening manual edits. An accepted proposal updates the draft. Applying that draft to an attachment and adopting it in an active run are explicit, distinct operations. A person can keep an active run on its pinned revision while preparing the next one.

| Edit | Adoption rule |
| --- | --- |
| Move a node or collapse a group | Update presentation immediately. |
| Change a future threshold | Adopt at the next settled boundary. Re-evaluate using existing raw measurements if they contain the required values and their provenance matches. |
| Change a producer, workload, input type or review criterion | Trace the affected downstream inputs and verdicts. Preview which evidence remains usable, which steps need fresh results, and where execution would resume. Preserve historical decisions under their original revision. |
| Remove the current node or restructure an active loop | Hold once the in-flight attempt settles. Offer only continuation points with valid inputs and an unambiguous loop path. If no compatible point exists, offer a fresh run from a selected verified baseline. |
| Change a command or executor after dispatch | The dispatched attempt keeps its original binding. The new binding applies to a new attempt or future visit. Resolve an uncertain prior outcome before admitting a replacement. |

Record revision adoption, retained results, stale dependencies and the selected continuation point together. A client that reviewed an older run revision must refresh its preview before applying. **Step once** admits one ready step, then pauses. **Retry** presents the previous outcome and workspace state. **Continue from here** performs the same input and effect checks as normal execution.

## 6. Integration in this checkout

| Existing surface | Proposed work |
| --- | --- |
| [Session detail tabs](../../../client/src/ui/sessions/SessionDetail.tsx), [embedded New Team](../../../client/src/ui/teams/NewTeamPage.tsx) | Add a lazy-loaded workflow tab to the selected session's tab row next to New Team. Keep its visibility and attachment keyed to the owning session. Use the existing desktop patterns for the chat panel, loading/error state, keyboard actions and localization. |
| [Team designer](../../../client/src/ui/teams/TeamDesigner.tsx), [catalog editor](../../../client/src/ui/teams/TeamCatalogEditor.tsx) | Reuse applicable host/UI conventions for proposals and saved objects. Workflow edits target the session draft. The existing team catalog remains a separate destination. |
| [Team pipeline kernel](../../../crates/team-plan/src/pipeline.rs), [Teams operations](../../../src/teams/ops/pipeline.rs) | Implement workflow validation and a pure next-step function in a Rust module independent of team membership. Use the existing verdict and stale-attempt behavior as compatibility examples. Teams migration is outside the first delivery. |
| [Task attempts](../../../src/tasks/attempts.rs), [project tasks](../../../src/tasks.rs), [native clear](../../../src/state/clear_context.rs) | Reuse supported dispatch, caller proof, context confirmation and receipt primitives through adapters. Qualify them per OS/provider. Project one workflow summary onto an explicitly linked task. Node visits stay in the workflow journal. |
| [CodeLore](../../lore.md) and the project store | Durable run knowledge (readings, decisions, faults, role topics, recipes) and the working tier (pulses, briefs) go to the project's store in the `workflow` area through the existing lore library; context packets are lore queries. Follow the project's memory mode, with journal notes as the fallback. |
| [Project memory](../../../src/state/project_memory.rs), [team lore sync](../../../src/state/teams/lore_sync.rs) | Storage is the project store's CodeLore ledger and records, written by the owner's service through the pinned `lore` binary as hgs already drives it. Declare the workflow ledger kinds in the store's lore.toml when the project turns workflows on. Keep large artifacts outside lines and records; reference them by digest. Use the existing CLI/service and typed Tauri bridge for operations. Direct Loro integration, if needed for project task metadata, belongs in the replica crate. |

Bound graph size, depth, input/preview bytes, evidence retention and journal page size. Establish concrete limits with fixtures in the first milestone. Keep paginated history stable while new rows arrive. Load only the current run summary when opening the chat. Preserve existing shared session status semantics and derive displayed workflow activity from confirmed work. Handle unsupported peers explicitly. Editing and preview can be exercised independently of native execution capability.

## 7. Delivery sequence and exit criteria

Each milestone ends in a demonstration using normal product entry points. The optimization template is the common fixture throughout. Its thresholds, decisions and executor assignments remain editable in the same UI used for other workflows.

| Milestone | Scope and dependency | Observable exit criterion |
| --- | --- | --- |
| **1. First usable slice** | Establish the versioned graph, the run journal in the CodeLore ledger with the owner as its single writer, initial service/desktop contract, palette, inspector, draft persistence and basic preview. Use a command, decision, human gate and one bounded loop. Include a real executor and guarded delivery from the first slice. | From a chat, draw a measurement loop, apply it off, enable it and launch it. Return the first result, edit a future step and continue. Reopen the tab and inspect both visits. Previewing the same return path produces zero external effects. |
| **2. Evidence and nested loops** | Extend the kernel and journal with nested loop frames, ordered collections, attempt-scoped artifacts, budgets and workspace disposition. Add the full optimization graph and deterministic fixture measurements. | Run A then B on reproducible fixture code. Accept A, revalidate B on the new baseline, reject a candidate and rerun an inconclusive measurement. A manual overlapping edit survives rejection. A crash inside the inner loop recovers the same item and budget. |
| **3. Both executor modes** | Bind logical roles to provider workers or one local agent. Implement context packets as CodeLore queries, role re-entry from briefs and topics, verified context switching, authority for review, and checks for artifact access across hosts. | Execute the same saved graph in both modes without editing its topology. Inspect actual role inputs, the lore records each packet used, and native attempt identities. A later run, or an ordinary session in the project, finds the first run's accepted and rejected hypotheses with `lore find`. Demonstrate an unavailable required clean context, missing remote artifact, independent-review gate and the journal-notes fallback with the project store off. |
| **4. Complete authoring and revision adoption** | Add project templates with independent chat copies, designer proposals on selections, undo, conflict handling and the full live-edit matrix. Extend preview to all node kinds and ambiguous outcomes. | Ask the assistant to wrap selected steps in a loop. Edit one manually before the proposal returns. Review the conflict, adopt the resolved version at a boundary and show its exact continuation. Updating the template leaves another attached revision usable. |
| **5. Recovery, compatibility and delivery** | Qualify the service with multiple clients and long histories. Exercise real supported native adapters and desktop platforms through the maintained integration paths. Document capability failures, basic authoring and recovery. | Two clients resume the same step once. Late reports, stale approvals and a crash around native send each preserve the correct attempt. Open a large history by bounded pages. Run existing Teams/task compatibility checks for touched paths. Demonstrate the full reference scenario in the desktop build. |

Use kernel fixtures for deterministic transition and invalidation cases, store/service tests for revision races and crash boundaries, UI tests for authoring and selection, and isolated real-agent coverage for changed native lifecycle behavior. Select affected suites using the repository's [validation guide](../../../CONTRIBUTING.md). A mocked provider proves graph behavior only. Record the platform and adapter actually exercised in milestone evidence.

## 8. Release demonstration and remaining product choices

Start with two hotspots A and B. Reject one hypothesis, accept a different fix for A, and preserve the accepted candidate. While measuring again, change the selection threshold from 10% to 15%. Restart the owner during the inner loop. From the original chat, open B and identify its current baseline, matching profile, threshold revision, role, attempt and next outcome. Verify that the candidate is remeasured or skipped if A has already removed B. Finish with before/after evidence and the person's final decision. Repeat with the alternate executor binding and exercise a failure path in preview.

The following choices have proposed defaults so implementation and review can proceed:

- **First delivery surface.** Desktop authoring and execution controls, with the service protocol usable by the CLI. Mobile authoring and parallel branches are later extensions.
- **Run start.** Explicit composer action and one active run per chat. Decide after the first desktop demonstration whether people also want a separate automatic start preference.
- **Performance policy.** The template author selects clock basis, sample aggregation, acceptable noise and regression thresholds for the actual profiling tool. The fixture uses explicit fixed values. The engine treats these as workflow inputs.
- **Template scope and evidence lifetime.** Start with a project library and independent session copies. Choose default retention and size limits using representative traces, show them in the UI, and preserve evidence metadata after content expiry.
- **Platform qualification.** In milestone 1 inventory the local and provider adapters on the intended Windows, macOS and Linux hosts. Record supported delivery, context and workspace capabilities before selecting the real executors for milestones 2 and 3. An unsupported action has a visible reason and a human continuation where the graph permits one.

## 9. Delivered in the fork (30 November 2026)

The tab follows the Session Workflow design mockup. What runs today, beyond milestone 1:

- **Canvas and list.** A node canvas (pan, Ctrl+wheel zoom, fit, mini-map, drag to move, drag a step into or out of a loop or list, drag from an outcome's port to connect, Shift-drag to select several, Delete, undo and redo) and the list with an inspector that edits every field, including decision rules condition by condition. Positions are the draft's `layout`, saved with it and never part of a revision; **Tidy up** lays the graph out again.
- **For each.** `for_each` walks the array at a field of a step's latest result, snapshotted on entry, one item an iteration (`enter`, `done`); steps inside read `<list>.item`. A list longer than its `max_items`, or a loop that asks the person, holds the run; `resume` walks the first items or runs another round. The agent step's message names the current item of every list around it.
- **Run control.** `stop` ends a run where it stands; `delivery` records what the person saw of an attempt whose delivery is unknown (it arrived: wait for the report; it did not: the step may be sent again). Nothing is ever sent again by itself.
- **Designer.** `design` writes the person's request (with the selected steps and the draft it saw) to the session's designer conversation (ledger kind `workflow-design`) and sends it to the chat's own agent as one guarded message; the agent answers with `propose` (a summary and, for a change, the whole new draft). The tab shows the proposal item by item and as a diff on the canvas; a step the person changed since the request is a conflict they resolve. Accepting changes the draft only (`proposal-decide` records what became of the card).
- **Templates.** `template-save`, `template-list` and `template-get` keep named workflows in the session's project store (ledger kind `workflow-template`).
- **Executors.** A role can be bound to another session on the same computer (`executors` on the draft, pinned on the attachment by Apply); its steps are delivered there and report back to this workflow. An unbound role goes to the workflow's own chat.
- **Chat.** A status panel above the composer (step, iteration, list item, executor, last result, what the run waits for), the review card when the run waits for the person, **Run with workflow** beside Send, and a dot on the tab while a run moves, waits or holds.

Still open from sections 4 and 7: cumulative run budgets, context packets as CodeLore queries per role, clean-context confirmation, cross-computer executors and the live-edit matrix beyond `rebase`.
