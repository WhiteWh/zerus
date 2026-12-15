import { taskSessionIdentity as sessionIdentity, type Session } from "../sessions/types";
import { tr, trNoop } from "../../i18n";
import { savedExecution, type SavedExecution } from "./task-execution";
import { canonicalReviewUuid, quickStatus, readQuickReport, type QuickReport, type QuickStatus } from "./quick-review";

export const STAGES = ["review", "active", "todo", "backlog", "done"] as const;
export type Stage = typeof STAGES[number];
export const STAGE_LABEL: Record<Stage, string> = { review: trNoop("In review"), active: trNoop("In progress"), todo: trNoop("To do"), backlog: trNoop("Backlog"), done: trNoop("Done") };
/** A stage as shown; an unknown stage stays as reported. */
export const stageLabel = (stage: string): string => (stage in STAGE_LABEL ? tr(STAGE_LABEL[stage as Stage]) : stage);
export const STAGE_ICON: Record<Stage, string> = { review: "eye", active: "play", todo: "list-todo", backlog: "clock", done: "check" };
export const stageIcon = (stage: string) => STAGES.includes(stage as Stage) ? STAGE_ICON[stage as Stage] : "list-todo";
export const RECENT_DONE = 7 * 24 * 60 * 60 * 1000;
export const TASK_LIMIT = 10_000, TASK_PAGE = 50;
export const object = (v: unknown): Record<string, unknown> => v && typeof v === "object" && !Array.isArray(v) ? v as Record<string, unknown> : {};
export const text = (v: unknown) => typeof v === "string" ? v : "";
const number = (v: unknown) => typeof v === "number" && Number.isFinite(v) ? v : 0;
export interface TaskRef { unresolved?: true; host: string | null; name: string; id: string; known: boolean; machine?: string }
interface ReviewAssignment { owner: "person" | "technical"; criterion: string }
export interface Task {
  uuid: string; id: string; ref: string; title: string; text: string; stage: string; summary: string; cancelReason: string; historyRevision: string; dispatchId: string;
  createdAt: number; stageAt: number; cancelledAt: number; queue: number; writable: boolean;
  target: TaskRef; executor: TaskRef; author: TaskRef; targetKind: string; worker: string; attachments: number;
  continuity?: import("./task-continuity").Continuity;
  execution?: SavedExecution;
  executionUnavailable?: true;
  reviewAssignment?: ReviewAssignment;
  reviewLane?: "person" | "technical" | "triage" | "team";
  reviewEditable?: true;
  teamRouted?: true;
  team?: { id: string; home: string };
  quickReport?: QuickReport;
  quickStatus?: QuickStatus;
}
const reference = (v: unknown): TaskRef => {
  const o = object(v);
  return { ...(o.resolved === false ? { unresolved: true as const } : {}), host: o.host === null ? null : text(o.host), name: text(o.session), id: text(o.session_id), machine: text(o.machine), known: o.host !== null && o.resolved !== false };
};
export function taskItem(value: unknown, queue = 0): Task {
  const t = object(value), target = object(t.target), author = object(t.author);
  const execution = savedExecution(t.execution);
  const executionUnavailable = t.execution_unavailable === true || (t.execution != null && !execution);
  const rawTeam = object(t.team);
  const team = canonicalReviewUuid(rawTeam.team) && canonicalReviewUuid(rawTeam.home)
    ? { id: rawTeam.team, home: rawTeam.home } : undefined;
  // An incomplete native Team reference still excludes ordinary task decisions.
  const teamRouted = t.team != null || t.team_invalid === true || t.review_lane === "team" || t.quick_review_status === "team";
  const assignment = object(t.review_assignment), criterion = text(assignment.criterion);
  const owner = assignment.owner;
  const reviewAssignment: ReviewAssignment | undefined =
    !teamRouted && (owner === "person" || owner === "technical") && criterion.trim() && new TextEncoder().encode(criterion).length <= 512
      && !/[\p{Cc}\u2028-\u202e\u2066-\u2069]/u.test(criterion)
      ? { owner, criterion }
      : undefined;
  const status = quickStatus(t.quick_review_status);
  const quickReport = readQuickReport(t, !teamRouted && !executionUnavailable);
  const lane = t.review_lane;
  const reviewLane = lane === "person" || lane === "technical" || lane === "triage" || lane === "team" ? lane : undefined;
  return { uuid: text(t.uuid), id: text(t.id), ref: text(t.ref), title: text(t.title) || text(t.text).split("\n", 1)[0],
    text: text(t.text), stage: text(t.stage), summary: text(t.summary), cancelReason: text(t.cancel_reason), historyRevision: text(t.history_revision), dispatchId: text(t.dispatch_id),
    createdAt: number(t.created_at), stageAt: number(t.stage_at), cancelledAt: number(t.cancelled_at), queue, writable: t.writable !== false,
    target: reference(target.kind === "any" ? undefined : target.parent ?? target), executor: reference(t.session),
    author: reference(author.kind === "agent" ? author : undefined), targetKind: text(target.kind), worker: text(object(t.worker).name),
    attachments: Array.isArray(t.attachments) ? t.attachments.length : 0, ...(execution ? { execution } : {}), ...(executionUnavailable ? { executionUnavailable: true } : {}), ...(reviewAssignment ? { reviewAssignment } : {}), ...(teamRouted ? { teamRouted: true } : {}),
    ...(reviewLane ? { reviewLane } : {}), ...(team ? { team } : {}), ...(quickReport ? { quickReport } : {}), ...(status ? { quickStatus: status } : {}),
    ...(t.review_editable === true && !teamRouted && !executionUnavailable && /^[0-9a-f]{64}$/.test(text(t.history_revision)) ? { reviewEditable: true } : {}) };
}
/** Keep decoded rows in order and append only new UUIDs from the wire page. */
export function decodeTaskRows(values: readonly unknown[], stage?: Stage, existing: readonly Task[] = []): Task[] {
  const rows = [...existing];
  const seen = new Set(existing.map((task) => task.uuid));
  for (const value of values) {
    const task = taskItem(value);
    if (!task.uuid || seen.has(task.uuid) || (stage && task.stage !== stage)) continue;
    seen.add(task.uuid);
    rows.push(task);
  }
  return rows;
}
/** Quick and Team verdicts have their own report- or Team-bound authority. */
export const reportReviewOnly = (task: Task) => task.stage === "review"
  && (!!task.teamRouted || !!task.quickStatus || !!task.quickReport);

/** A Team or unresolved report does not get an ordinary stage change. */
export const ordinaryReviewReturn = (task: Task) => !task.teamRouted && task.quickStatus !== "unresolved";

export function reviewNext(task: Task): string | undefined {
  if (task.stage !== "review" || task.teamRouted) return;
  if (task.cancelledAt || task.executionUnavailable || task.execution?.conflict
    || task.execution?.has_unknown || task.execution?.has_unexplained) {
    return tr("Coordinator to triage");
  }
  switch (task.reviewLane ?? task.reviewAssignment?.owner) {
    case "person": return tr("Your decision");
    case "technical": return tr("Coordinator or reviewer next");
    default: return tr("Coordinator to triage");
  }
}
export { sessionIdentity };
export const sessionLabel = (r: TaskRef) => {
  const label = r.name.split("/").slice(2).join("/") || r.name.split("/")[1] || r.name;
  return label ? label + (r.host ? ` @${r.host}` : "") : tr("Unassigned");
};
const queued = (t: Task) => t.stage === "todo" || t.stage === "backlog";
export const executorRef = (t: Task) => queued(t) ? t.target : t.executor;
export const assignmentLabel = (t: Task) => queued(t)
  ? t.targetKind === "new_session" ? tr("New session — create when started")
    : t.targetKind === "subagent" ? `Subagent — coordinate through ${sessionLabel(t.target)}`
    : t.target.name ? sessionLabel(t.target) : tr("Unassigned")
  : t.executor.name ? sessionLabel(t.executor) : "Unconfirmed";
export function assignmentText(t: Task, main?: Session): string {
  if (!queued(t)) return `${t.stage === "active" ? tr("Executor") : tr("Last executor")}: ${t.executor.name ? sessionLabel(t.executor) : "Unconfirmed"}`;
  const assigned = !t.target.name ? tr("Unassigned") : sessionLabel(t.target);
  const label = t.targetKind === "new_session" ? tr("New session, created when started") : t.targetKind === "subagent" ? tr("Subagent coordinated through %1", assigned) : main && t.target.id === sessionIdentity(main) && t.target.host === main.computer ? tr("Main session: %1", assigned) : assigned;
  return `Planned: ${label}`;
}
export function belongsTo(t: Task, s: Session): boolean {
  const r = executorRef(t);
  return r.known && r.host === s.computer && (r.id ? r.id === sessionIdentity(s) : !!r.name && r.name === s.name);
}
export function boardRows(tasks: readonly Task[], stage: Stage, only: Session | undefined, now: number, older = false): Task[] {
  return tasks.filter((t) => t.stage === stage && (!only || belongsTo(t, only) || (queued(t) && !t.target.name))
    && (stage !== "done" || (now - t.stageAt > RECENT_DONE) === older));
}
/** A board card by UUID: a row of the loaded window, else of the session's own view (zerus-u68na). */
export function boardTask(window: readonly Task[], view: Record<Stage, Task[]> | undefined, uuid: string | undefined): Task | undefined {
  if (!uuid) return undefined;
  return window.find((t) => t.uuid === uuid) ?? (view ? STAGES.map((s) => view[s].find((t) => t.uuid === uuid)).find(Boolean) : undefined);
}
/**
 * Whether Only this session stays on when `task` is revealed (zerus-60v37):
 * the session owns it, or its own view (hgs's pages, while one is shown)
 * holds it. Owning it counts while the view's stage is still being read.
 */
export function keepsSessionFilter(task: Task, session: Session, view: Record<Stage, Task[]> | undefined): boolean {
  return belongsTo(task, session) || (!!view && !!boardTask([], view, task.uuid));
}
/** Keep an older page anchored when newer tasks arrive above it. */
export function taskPageOffset(previous: readonly Task[], next: readonly Task[], at: number): number {
  if (!at) return 0;
  const indexes = new Map(next.map((t, i) => [t.uuid, i]));
  for (const task of previous.slice(at, at + TASK_PAGE)) {
    const index = indexes.get(task.uuid); if (index !== undefined) return index;
  }
  return Math.max(0, Math.min(at, Math.floor((next.length - 1) / TASK_PAGE) * TASK_PAGE));
}
/** Resolve immutable identities once per catalog change, never scan sessions for each row. */
export function taskSessions(sessions: readonly Session[]) {
  const byId = new Map<string, Session | null>(), byName = new Map<string, Session | null>();
  for (const s of sessions) {
    const name = JSON.stringify([s.computer, s.name]), id = JSON.stringify([s.computer, sessionIdentity(s)]);
    byName.set(name, byName.has(name) ? null : s);
    if (sessionIdentity(s)) byId.set(id, byId.has(id) ? null : s);
  }
  return (r: TaskRef) => r.host === null ? undefined : (r.id ? byId.get(JSON.stringify([r.host, r.id]))
    : r.known ? byName.get(JSON.stringify([r.host, r.name])) : undefined) ?? undefined;
}
export function projectTask(t: Task, find: ReturnType<typeof taskSessions>): Task {
  const resolve = (r: TaskRef): TaskRef => {
    if (!r.id) return r;
    const s = find(r); return s ? { ...r, name: s.name, known: true } : { ...r, known: false };
  };
  return { ...t, target: resolve(t.target), executor: resolve(t.executor), author: resolve(t.author) };
}
