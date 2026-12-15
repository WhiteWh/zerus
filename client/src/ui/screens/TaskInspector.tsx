import { interrupted, recoverable } from "./task-continuity";
import { selected as selectedSession } from "../../store/ui";
import { writingTask } from "../../store/taskBoard";
import { openTaskAssignment } from "../../store/taskAssignment";
import { pendingExecutor, taskExecutors, setTaskExecutorReview } from "../../store/taskExecutors";
import { TaskCompletion, TaskReviewEditor } from "./TaskReviewEditor";
import { TaskQuickReview } from "./TaskQuickReview";
import { TaskTeamReview } from "./TaskReviewOutcome";
import { onTaskExecutors } from "../../bridge";
import { taskStarts, supportsTaskStart, taskStartBlocker, pendingStart, reviewTaskStart } from "../../store/taskStart";
import { requestAttemptCancellation } from "../../store/taskCancel";
import { lazy, For, Match, Show, Switch, createEffect, createMemo, createSignal, on, onCleanup } from "solid-js";
import { convertFileSrc } from "@tauri-apps/api/core";
import { attachmentPin, attachmentUnpin, inTauri, openTaskAttachment } from "../../bridge";
import { notify } from "../../store/actions";
import { taskDetails, type TaskEntry } from "../../store/taskDetails";
import { tasks } from "../../store/tasks";
import { taskFileCard, taskFiles } from "../../store/taskFiles";
import type { Fetched } from "../../types";
import { TaskWorkflow } from "./TaskWorkflow";
import { TaskTitle } from "./TaskTitle";
import { BackToActivity, TaskId } from "./TaskShortcuts";
import { TaskExecution } from "./TaskExecution";
import { taskRenameRequest, setTaskRenameRequest, taskDescriptionRequest, setTaskDescriptionRequest } from "../../store/taskNavigation";
import { TaskInput } from "./TaskInput";
import { setMenu } from "../../store/ui";
import { Icon } from "../lib/icons";
import { Body } from "../sessions/Activity";
import { advisorOutcomeLabel } from "../sessions/advisor-view";
import { messageTimeOf } from "../lib/dates";
import { assignmentText, assignmentLabel, reviewNext, stageIcon, STAGE_LABEL, stageLabel, type Stage, type Task } from "./tasks-ui";
import { changeRequest, deliveryError, deliveryText, historyAction } from "./task-history-ui";
import { outcomeLabel, reviewDetail, reviewField } from "./quick-review";
import { tr } from "../../i18n";

const TaskRecovery = lazy(() => import("./TaskRecovery"));

/** One file of a task, its reads in `taskFileCard`; a shown copy stays pinned in the cache. */
function TaskFile(props: { file: Fetched; project: string; task: string }) {
  const file = props.file;
  const { copy, reading, open } = taskFileCard(file, props.project, props.task, { files: taskFiles, open: openTaskAttachment, notify });
  createEffect(() => { const path = copy()?.path; if (path) { attachmentPin(path); onCleanup(() => attachmentUnpin(path)); } });
  return <button class="att-card" onClick={() => void open()} title={`Open ${file.name}`} aria-busy={reading()}>
    <Show when={copy()?.thumbnail && inTauri()}><img class="tasks-file-preview" src={convertFileSrc(copy()!.path, "zerus-file")} alt="" /></Show>
    <span>{file.name}</span><span class="muted">{Math.max(1, Math.ceil(file.bytes / 1024))} KiB</span><span>{reading() ? tr("Reading…") : tr("Open →")}</span>
  </button>;
}

function TaskFiles(props: { files: Fetched[]; project: string; task: string }) {
  return <div class="tasks-files"><For each={props.files}>{(file) => <TaskFile file={file} project={props.project} task={props.task} />}</For></div>;
}

function JournalEntry(props: { entry: TaskEntry; discussion?: boolean; worker: string; project: string; task: string; reviewed?: boolean; currentReport?: boolean; showReport?: (id: string) => void }) {
  const message = () => ["comment", "message", "report", "progress"].includes(props.entry.kind);
  const label = () => props.entry.kind === "report" ? tr("Report") : props.entry.kind === "progress" ? tr("Progress") : !message() ? "" : !props.discussion ? tr("Comment") : changeRequest(props.entry) ? tr("Change request") : props.entry.kind === "message" ? tr("Message") : tr("Note");
  const date = () => { const d = new Date(props.entry.at); return props.entry.at > 0 && Number.isFinite(d.getTime()) ? d : undefined; };
  if (props.entry.kind === "quick_review") return <div class="tv-event"><i aria-hidden="true" /><div>
    <b>{props.entry.actor}</b> <time>{date() && messageTimeOf(date()!)}</time> {tr("Recorded review outcome")}
    <Show when={props.entry.quickReview}>{(entry) => <>
      <div><b>{outcomeLabel(entry().disposition.kind)}</b></div>
      <div class="tv-quick-evidence">{reviewField(entry().disposition.kind)}<div>{reviewDetail(entry().disposition)}</div></div>
      <Show when={props.showReport}><button class="link" type="button"
        onClick={() => props.showReport?.(entry().reportId)}>{tr("View reviewed report")}</button></Show>
    </>}</Show>
  </div></div>;
  // An advisor consultation names both sides with exact identity: the
  // requesting session (the entry's actor) and the advisor session. Advisory
  // metadata only: it changes no stage and satisfies no review.
  if (props.entry.kind === "advisor_consultation") return <div class="tv-event"><i aria-hidden="true" /><div>
    <b>{props.entry.actor}</b> <time>{date() && messageTimeOf(date()!)}</time> {tr("Advisor consultation")}
    <Show when={props.entry.advisorConsultation}>{(consultation) => <>
      <div><b>{advisorOutcomeLabel(consultation().outcome)}</b> — {tr("with %1 (%2)", consultation().advisorName, consultation().advisorAgent)}</div>
      <div class="tv-quick-evidence">{tr("Account %1", consultation().advisorAccount || tr("Not reported"))}<div>{tr("Checkpoint %1; wait %2", consultation().checkpoint, consultation().waitId)}</div></div>
    </>}</Show>
  </div></div>;
  if (!message()) return <div class="tv-event"><i aria-hidden="true" /><span><b>{props.entry.actor}</b> <time>{date() && messageTimeOf(date()!)}</time> {historyAction(props.entry)}</span></div>;
  return <article class="act-msg tv-entry" data-reviewed-report={props.reviewed ? props.entry.id : undefined} classList={{ "k-user": props.entry.actor === "You", "k-agent": props.entry.actor !== "You" }}>
    <header><b>{props.entry.actor}</b><Show when={date()}>{(d) => <time datetime={d().toISOString()}>{messageTimeOf(d())}</time>}</Show>
      <span class="chip">{label()}</span><Show when={props.reviewed}><span class="chip">{props.currentReport ? tr("Report under review") : tr("Reviewed report")}</span></Show></header>
    <div class="act-body"><Body text={message() ? props.entry.text : historyAction(props.entry)} /></div>
    <TaskFiles files={props.entry.files} project={props.project} task={props.task} />
    <Show when={props.entry.stale}><p class="notice">{tr("Report from another execution. It did not move the task.")}</p></Show>
    <Show when={props.discussion}><span class="tv-delivery">{deliveryText(props.entry, props.worker)}</span><Show when={deliveryError(props.entry)}><p class="notice">{deliveryError(props.entry)}</p></Show></Show>
  </article>;
}

const TABS = ["Task", "Result", "History"] as const;
/** Qt's canonical document and result beside a bounded discussion/history. */
export function TaskInspector(props: { project: string; task: Task; presentation?: Task; executorAvailable: boolean; openExecutor: () => void }) {
  const [describing, setDescribing] = createSignal(false), [renaming, setRenaming] = createSignal(false);
  const [tab, setTab] = createSignal<typeof TABS[number]>("Task"), [count, setCount] = createSignal(8);
  const [reviewedReport, setReviewedReport] = createSignal<string>();
  const showHistory = (report?: string) => {
    setReviewedReport(report);
    setTab("History"); setCount(report ? 80 : 8);
    if (!report && taskDetails.before()) taskDetails.latest();
    else if (report && taskDetails.before() && !taskDetails.data()?.log.some((e) => e.id === report)) taskDetails.latest();
  };
  const identity = createMemo(() => `${props.project}\n${props.task.uuid}`);
  const revision = createMemo(() => JSON.stringify([props.project, props.task.uuid, props.task.historyRevision || props.task]));
  const projectUnavailable = () => tasks.project() === props.project && !!tasks.error();
  let selected = "";
  createEffect(on(() => [revision(), projectUnavailable()] as const, ([, unavailable]) => {
    const task = props.task, key = identity();
    if (key !== selected) { selected = key; taskDetails.select(props.project, task.uuid); }
    else if (!unavailable) taskDetails.refresh();
  }));
  createEffect(on(identity, () => { setTab("Task"); setCount(8); setReviewedReport(undefined); setDescribing(false); setRenaming(false); }));
  createEffect(() => { const request = taskRenameRequest(); if (request?.project === props.project && request.uuid === props.task.uuid) { setTaskRenameRequest(undefined); setRenaming(true); } });
  createEffect(() => { const request = taskDescriptionRequest(); if (request?.project === props.project && request.uuid === props.task.uuid) { setTaskDescriptionRequest(undefined); if (["todo", "backlog"].includes(props.task.stage)) setDescribing(true); } });
  createEffect(on(identity, () => { taskStarts.follow(props.project, props.task.uuid); taskExecutors.follow(props.project, props.task.uuid); }));
  let executorUnlisten: (() => void) | undefined, executorClosed = false;
  void onTaskExecutors(() => taskExecutors.refresh()).then((stop) => { if (executorClosed) stop(); else { executorUnlisten = stop; taskExecutors.refresh(); } }).catch(() => {});
  onCleanup(() => { executorClosed = true; executorUnlisten?.(); taskExecutors.follow(); });
  onCleanup(() => { taskDetails.select(); taskStarts.follow(); });
  const detail = taskDetails.data;
  createEffect(() => {
    const report = reviewedReport();
    if (tab() !== "History" || !report || !detail()?.log.some((e) => e.id === report)) return;
    queueMicrotask(() => document.querySelector("[data-reviewed-report]")?.scrollIntoView?.({ block: "nearest" }));
  });
  const detailStale = () => taskDetails.loading() || !!taskDetails.error() || projectUnavailable();
  const item = () => props.presentation ?? props.task;
  const stopped = () => interrupted(item().continuity);
  const workflowTask = () => {
    const current = detail();
    return current?.teamRouted || current?.quickStatus ? { ...item(),
      teamRouted: current.teamRouted, quickStatus: current.quickStatus, quickReport: current.quickReport } : item();
  };
  const shown = () => detail()?.log.slice(-count()) ?? [];
  const discussion = () => detail()?.log.filter((e) => e.kind === "message" || e.kind === "comment") ?? [];
  return <>
    <div class="tv-col"><header class="tv-head"><div class="tv-title-row"><TaskTitle project={props.project} task={item()} title={detail()?.title || item().title || tr("Untitled task")} renaming={renaming()} setRenaming={setRenaming} saved={taskDetails.refresh} />
      <BackToActivity />
      <button class="icon-btn tv-more" aria-label={tr("Task actions")} title={tr("Task actions")} aria-haspopup="menu" onClick={(e) => { const box = e.currentTarget.getBoundingClientRect(); setMenu({ x: box.left, y: box.bottom, items: [{ label: tr("Rename task"), icon: "pencil", disabled: !item().writable, action: (): void => { setRenaming(true); } }, { separator: true }, ...TABS.map((name) => ({ label: name === "Task" ? tr("Task and discussion") : name, checked: tab() === name, action: () => setTab(name) }))] }); }}><Icon name="ellipsis" size={17} /></button></div>
      <div class="tv-context"><span class={`tv-stage st-${stopped() ? "interrupted" : item().stage}`}><Icon name={stopped() ? "triangle-alert" : stageIcon(item().stage)} size={15} /><span>{stopped() ? tr("Interrupted") : stageLabel(item().stage)}</span></span><TaskId id={item().id} /><button class="tchip tv-assign" aria-label={tr("Task executor")} disabled={["todo", "backlog"].includes(item().stage) ? !item().writable || !!writingTask() : !props.executorAvailable} onClick={(e) => { if (["todo", "backlog"].includes(item().stage)) openTaskAssignment(props.project, item(), e.currentTarget); else props.openExecutor(); }} title={`${assignmentText(item(), selectedSession())}\n${["todo", "backlog"].includes(item().stage) ? tr("Change executor assignment") : tr("Open executor Activity")}`}><Icon name={["todo", "backlog"].includes(item().stage) ? "user-round-cog" : "bot"} size={12} /><span class="ell">{assignmentText(item(), selectedSession())}</span><Icon name={["todo", "backlog"].includes(item().stage) ? "chevron-down" : "arrow-up-right"} size={12} /></button><span class="grow" /><Show when={!stopped() || !recoverable(item())}><TaskWorkflow project={props.project} task={workflowTask()} /></Show></div>
      <Show when={supportsTaskStart(item()) && ["todo", "backlog"].includes(item().stage) && taskStartBlocker(props.project, item())}>{(reason) => <div class="tv-blocker"><Icon name="triangle-alert" size={13} /><span>Cannot start: {reason()}</span><span class="grow" /><Show when={pendingExecutor(props.project, item().uuid)}>{(launch) => <button class="btn small" onClick={(e) => setTaskExecutorReview({ task: { ...item() }, view: { ...launch() }, origin: e.currentTarget })}><Icon name="eye" size={12} />{tr("Review executor launch")}</button>}</Show><Show when={pendingStart(props.project, item())}><button class="btn small" onClick={(e) => reviewTaskStart(props.project, item(), e.currentTarget)}><Icon name="eye" size={12} />{tr("Review task start")}</button></Show></div>}</Show>
      <Show when={stopped()}><TaskRecovery project={props.project} task={item()} /></Show>
      <nav class="tv-tabs" aria-label={tr("Task details")}>
        <For each={TABS}>{name => <button type="button" class="btn small ghost" aria-pressed={tab() === name}
          onClick={() => setTab(name)}>{name === "Task" ? tr("Task") : name === "Result" ? tr("Result") : tr("History")}</button>}</For>
      </nav>
    </header></div><div class="tv-scroll"><div class="tv-col tv-content">
    <Show when={taskDetails.error()}><p class="notice danger" role="alert">Task could not be read: {taskDetails.error()}</p><button class="btn small" disabled={taskDetails.loading()} onClick={taskDetails.refresh}>{tr("Refresh")}</button></Show>
    <Show when={detail()} fallback={<p class="tasks-empty">{taskDetails.loading() ? tr("Loading task…") : tr("Task details are unavailable.")}</p>}>{(d) => <>
      <For each={d().unknownAttempts}>{(attempt) => <div class="tv-blocker"><Icon name="triangle-alert" size={13} /><span>{tr("Attempt delivery is unknown")} <code>{attempt}</code></span><span class="grow" /><button class="btn small" disabled={!d().writable || !!writingTask()} onClick={(e) => requestAttemptCancellation(props.project, d(), attempt, e.currentTarget)}>{tr("Abandon attempt…")}</button></div>}</For>
      <Show when={d().stage === "active" && !d().started}><p class="notice">Dispatched to {assignmentLabel(d())} — start unconfirmed</p></Show>
      <Show when={tab() === "Task" || tab() === "Result"}>
        <Show when={(d().stage === "review" || d().stage === "done") && (d().summary || d().cancelReason)}><article class="act-msg tv-entry tv-result k-agent"><header><b>{item().worker || tr("Agent")}</b><span class="chip">{d().cancelledAt ? tr("Cancelled") : tr("Result")}</span></header><div class="act-body"><Body text={d().cancelReason || d().summary} /></div></article></Show>
        <Show when={tab() === "Result" && !d().summary && !d().cancelReason}><p class="muted">{tr("No result reported yet.")}</p></Show>
        <Show when={!d().teamRouted && ["active", "todo", "backlog"].includes(d().stage)}>
          <TaskCompletion project={props.project} task={d()} stale={detailStale() || props.task.stage !== d().stage} />
        </Show>
        <Switch>
          <Match when={d().teamRouted}><TaskTeamReview project={props.project} task={d()} /></Match>
          <Match when={d().stage === "review" && (d().quickReport || d().quickStatus)}>
            <TaskQuickReview project={props.project} task={d()} stale={detailStale()}
              showHistory={showHistory} />
          </Match>
          <Match when={true}>
        <Show when={reviewNext(d()) || (["todo", "backlog", "active"].includes(d().stage) && d().reviewAssignment?.owner === "technical")}>
          <section class="tv-doc" aria-label={tr("Review assignment")}>
            <header><span class="eyebrow">{tr("Review assignment")}</span></header>
            <Show when={d().stage === "review"} fallback={
              <div>{d().reviewAssignment?.owner === "person" ? tr("Person review") : tr("Technical review")}</div>
            }>
              <Show when={!detailStale() && props.task.stage === d().stage && reviewNext(d())}>{(next) => <div>{next()}</div>}</Show>
            </Show>
            <Show when={(d().stage !== "review" || !d().reviewLane || d().reviewLane === d().reviewAssignment?.owner) ? d().reviewAssignment : undefined}>{(assignment) => <div>{tr("Acceptance criterion: %1", assignment().criterion)}</div>}</Show>
            <Show keyed when={identity()}>{(_key) =>
              <TaskReviewEditor project={props.project} task={d()} stale={detailStale() || props.task.stage !== "review"} />
            }</Show>
          </section>
        </Show>
          </Match>
        </Switch>
      </Show>
      <Show when={tab() === "History" || d().stage === "active" || d().executionUnavailable
          || d().execution?.conflict || d().execution?.has_unknown || d().execution?.has_unexplained}>
        <TaskExecution execution={d().execution} stale={detailStale()} />
      </Show>
      <Show when={tab() === "Task"}>
        <section class="tv-doc" classList={{ editing: describing() }} aria-label={tr("Description")}><header><span class="eyebrow">{tr("Description")}</span><span class="grow" /><Show when={d().writable && ["todo", "backlog"].includes(d().stage)}><Show when={describing()} fallback={<button class="btn small ghost" onClick={() => setDescribing(true)}><Icon name="pencil" size={12} />{tr("Edit description")}</button>}><span class="tv-doc-state"><Icon name="pencil" size={11} />{tr("Being edited below")}</span></Show></Show></header><div class="act-body"><Body text={d().text || tr("No description yet.")} /><TaskFiles files={d().files} project={props.project} task={props.task.uuid} /></div></section>
        <div class="tv-section"><span class="eyebrow">{tr("Discussion")}</span></div>
        <For each={discussion()}>{(entry) => <JournalEntry entry={entry} worker={d().worker} project={props.project} task={props.task.uuid} discussion />}</For>
        <Show when={!discussion().length}><div class="tv-placeholder">{tr("Messages and notes appear here.")}</div></Show>
        <Show when={d().total > d().log.length}><p class="muted">{tr("Showing recent discussion. Earlier records are available in History.")}</p></Show>
      </Show>
      <Show when={tab() === "History"}>
        <div class="tasks-navigation"><Show when={count() < d().log.length || d().next}><button class="btn small" disabled={taskDetails.loading()} onClick={() => {
          if (count() < d().log.length) setCount(count() + 8); else { setCount(8); taskDetails.older(); }
        }}>{count() < d().log.length ? tr("Earlier events (%1)", Math.max(0, d().log.length - count())) : tr("Earlier events…")}</button></Show>
          <span class="grow" /><Show when={taskDetails.before()}><button class="btn small" disabled={taskDetails.loading()} onClick={() => { setCount(8); taskDetails.latest(); }}>{tr("Latest")}</button></Show></div>
        <Show when={reviewedReport() && !d().log.some((entry) => entry.id === reviewedReport())}>
          <p class="muted" role="status">{tr("The selected report is outside this history page.")}</p>
        </Show>
        <For each={shown()}>{(entry) => <JournalEntry entry={entry} worker={d().worker} project={props.project} task={props.task.uuid}
          reviewed={!!entry.id && entry.kind === "report" && entry.id === (reviewedReport() ?? d().quickReport?.report_id)}
          currentReport={entry.id === d().quickReport?.report_id} showReport={showHistory} /> }</For>
        <Show when={!d().log.length}><p class="tasks-empty">{tr("No history yet.")}</p></Show>
      </Show>
    </>}</Show>
  </div></div><TaskInput project={props.project} task={workflowTask()} describing={describing()} cancel={() => setDescribing(false)} saved={() => { setDescribing(false); taskDetails.refresh(); }} /></>;
}
