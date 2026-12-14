# Session Workflow design

**Goal.** A person runs a task with a workflow in one Zerus chat. They can draw the workflow, ask an agent to build or change it, or start from a saved template. The same graph runs with several agents or with one local agent that loads each role's context in turn. The person can change the workflow during a run and see which evidence still applies.

**Status.** Proposal, 14 December 2026. This change adds the pure kernel (`crates/workflow`): the graph model, validation, the transition function and preview. It has no I/O and nothing calls it yet. The service, journal and desktop tab follow in later changes. A complete implementation with a node canvas, a designer chat and run control has been in daily use in a fork since late November 2026. This document describes the parts that carry over and those that must be rebuilt against this repository.

## 1. The first minute in the product

1. Open **Session Workflow** in a session, a tab next to **New Team**. It shows a node palette, a canvas, an inspector and the designer assistant. Opening the tab only reads the draft or attachment. Creating a worker, asking the assistant, running commands and changing files each need a later action.
2. Choose **Blank workflow** or a saved project template. Edit by hand or ask the designer to change the selected nodes. Both paths edit the same saved draft. Undo, keyboard selection and connecting nodes through the inspector work as well as dragging on the canvas.
3. **Preview** walks through example outcomes. Each step shows the next node, its role, its resolved inputs and the loop counters. Preview runs the same transitions as a real run, on sample outcomes. It makes no provider call and runs no command.
4. **Apply to this session** names the session and computer, pins the validated revision and shows the attachment as **Off** in the chat. Saving to the template library is a separate action. Each attachment owns its revision.
5. Turn the attachment on. **Run with workflow** in the composer starts the run with the current request. Ordinary messages keep their meaning. A review card names the candidate, the evidence and the exact attempt being accepted or returned.
6. A compact panel above the composer shows the active step, iteration, executor, last result and what the run waits for. Turning the attachment off stops new starts and holds an active run at its next boundary. **Stop** names the actual in-flight operation and reports what was observed.

Switching chats keeps the draft and run with their owning session. Renaming a session keeps its attachment. Before starting or applying, the service checks the session identity again.

## 2. What a graph means

| Node | Contract |
| --- | --- |
| Start / Finish | Start takes the request. Finish records the result with its evidence and unresolved items. Accepting a project task stays a separate, existing decision. |
| Agent step | A role, instructions and the outcomes it may report, each with a result. Steps read earlier results by node. An incomplete report can ask for data or clarification. |
| Command | A configured command and the outcomes its result maps to. The service runs it in the session's folder with a timeout and records exit status and evidence apart from the business verdict. |
| Decision | Bounded numeric rules (`<`, `<=`, `>`, `>=`, `=`, `!=`) on declared results, first match wins, with one `otherwise` route. |
| Review | Names who decides (the person or a role) and binds the verdict to the reviewed output and attempt. |
| Loop | A body, an iteration cap and what happens when the cap is reached (ask the person or leave). A nested loop counts afresh within each outer iteration. |
| For each | Snapshots an ordered list at entry, one item per iteration. Steps inside read `<list>.item`. A restart keeps the same cursor. |

Node IDs are stable. Canvas positions are kept apart from execution semantics and never change a revision. Validation runs on apply and again on start. It checks:

- the entry and reachable exits;
- required inputs on every reachable branch;
- that each outcome has exactly one route;
- loop ownership of return edges;
- bounds on graph size, nesting, iterations and list sizes.

A problem is reported at its node. Errors stay distinct from business outcomes, so a failed tool, an inconclusive measurement and a worse result each have their own route.

## 3. The kernel (this change)

`crates/workflow` depends only on serde. It holds:

- **`model`**: `Definition`, `Node`, `NodeKind`, `Edge`, `Rule`, `Condition`, `Reviewer`, `OnExhausted`, and the bounds: 500 nodes, 2000 edges, loop depth 8, 1000 iterations, 32 rules and 1000 list items.
- **`validate`**: every `Problem` of a definition, each with a stable code and the node it concerns.
- **`step`**: the run's `RunState` and the transitions.
  - `start`, `advance` (a `Report` of the waiting step's outcome and result), `resume` (a held loop or list), `stop`.
  - `rebase` moves a run to a later revision when that revision keeps the step the run stands at and the loops around it.
  - Each returns the next state and a `Next`: wait for a step, ask the person, finished or stopped.
- **`preview`**: the same transitions over a list of sample outcomes.

The tests in `crates/workflow/tests/kernel.rs` drive the reference loop in `fixtures/measurement-loop.json`. They cover nested loops, For each, held runs, stop, rebase and validation codes.

## 4. Execution, journal and recovery (follow-up changes)

| Record | Identity and use |
| --- | --- |
| Definition and attachment | Immutable revision, editable draft, template origin, owning computer and session, on/off. |
| Run | Run ID, originating request and optional project task, pinned revision, lifecycle, cumulative budget. |
| Visit | Run, node, loop path and list item. Returning to a node creates a new visit. |
| Attempt | Visit, attempt ID, request ID, executor, native conversation identity, delivery receipt, outcome and any uncertainty. |
| Evidence and decision | Producer attempt, value or digest, actor, decision and reason. |

- **One writer.** A service on the session's owning computer is the run's only writer. Clients read projections and submit actions with an expected revision and a unique request ID.
- **Reserve before dispatch.** A transition is persisted and its effect reserved before dispatch. An agent step goes to the session as one guarded send whose request ID is the attempt ID, written to the visit first.
- **No replay.** Only a delivery refused before anything reached the agent may be tried again. A delivered or uncertain attempt waits for the agent's report. A duplicate resume or a late report never repeats an effect or advances a newer attempt.
- **Storage.** The journal lives in Zerus data on the owning computer. It is read by key order in bounded pages, with a per-run summary holding the current step, so opening a chat never folds a whole run.

  The fork keeps this journal in an external memory tool's store. Here the proposal is a Zerus-owned store with the same records, so the feature has no third-party dependency. The choice between a file journal and the existing desktop ledger crate is open for review.

**Executors.** Each role is performed in one of four ways:
- **`chat`:** the workflow's own chat;
- **`chat-clean`:** the same chat with its context cleared before each of the role's steps, for local models;
- **`session`:** another named session on this computer;
- **`new`:** a session Zerus starts for the role, on first use, with the chosen agent, account, model and effort.

A role's persona goes before each of its step messages. A step outside the chat's own context also carries the results that earlier steps reported. A reviewing role that runs in the same context as the role it judges is shown as not independent.

## 5. Editing a live run

Human edits and designer proposals carry the base draft revision. A proposal shows as a diff. A step the person changed since the request is a conflict they resolve. Accepting a proposal changes the draft only. Applying the draft to an attachment and adopting it in an active run are separate, explicit operations.

| Edit | Adoption |
| --- | --- |
| Move a node | Presentation only, immediately. |
| Change a future threshold | At the next boundary. |
| Change a producer, input or review criterion | Preview which evidence stays usable and where execution would resume. |
| Remove the current node or restructure an active loop | Held until the in-flight attempt settles. Only continuation points with valid inputs are offered (`rebase`). |
| Change a command or executor after dispatch | The dispatched attempt keeps its binding. The change applies to the next attempt. |

## 6. Integration in this repository

| Surface | Work |
| --- | --- |
| `client/src/ui/sessions/SessionDetail.tsx`, `client/src/ui/teams/NewTeamPage.tsx` | A lazy-loaded Session Workflow tab next to New Team, keyed to the owning session. |
| `crates/team-plan/src/pipeline.rs`, `src/teams/ops/pipeline.rs` | Workflow rules stay independent of team membership. Existing verdict and stale-attempt behaviour serve as compatibility examples. Migrating Teams is out of scope. |
| `src/tasks/attempts.rs`, `src/tasks.rs`, `src/state/clear_context.rs` | Reuse guarded dispatch, caller proof, context clearing and receipts through adapters. One workflow summary is projected onto an explicitly linked task. |

Bound graph size, depth, preview and evidence bytes, and journal page size. Status semantics stay as they are; workflow activity is derived from confirmed work.

## 7. Delivery sequence

1. **Kernel** (this change): model, validation, transitions, preview and fixtures.
2. **Service and journal:** `hgs` commands to save a draft, apply, start, report, resume, stop and rebase. A command and agent-step executor with guarded delivery. Bounded history pages.
3. **Desktop tab:** list and inspector, preview, apply, the chat panel and **Run with workflow**.
4. **Canvas and designer:** node canvas, designer proposals with conflicts, project templates.
5. **Executors and evidence:** the four executor modes, independent review and evidence budgets.

Each step ends in a demonstration through normal product entry points, with the measurement loop fixture as the common example.
