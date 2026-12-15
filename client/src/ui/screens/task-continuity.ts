import { tr } from "../../i18n";
import type { Session } from "../sessions/types";
import { sessionIdentity, type Task } from "./tasks-ui";

export type Continuity = "working" | "idle" | "waiting" | "offline" | "unverified" | "delivery"
  | "archive-check" | "paused" | "stopped" | "missing" | "archived";
export const interrupted = (state?: Continuity) =>
  state === "paused" || state === "stopped" || state === "missing" || state === "archived";

/** A live observation is independent of the last recorded task stage. Absence
 * from a project filter, a disconnected peer or a partial read proves no exit. */
export function continuity(t: Task, row: Session | undefined, fresh: boolean, offline: boolean): Continuity | undefined {
  if (t.stage !== "active") return;
  const e = t.execution, r = t.executor;
  if (e?.current?.phase === "unknown" || e?.current?.phase === "unconfirmed" || e?.has_unknown || e?.conflict || e?.has_unexplained || t.executionUnavailable) return "delivery";
  if (offline) return "offline";
  if (!fresh || r.host === null || !r.id || !r.machine) return "unverified";
  // An archive can change while the task revision stays the same. A stale
  // resolved flag or a filtered project alone can only request a lookup.
  if (!row) return !r.host && r.unresolved ? "missing" : "archive-check";
  if (row.computer !== r.host || sessionIdentity(row) !== r.id || !row.tracked) return "unverified";
  if (row.state === "archived") return "archived";
  if (row.state === "paused") return "paused";
  if (row.state === "stopped" || row.processState === "exited" || row.status === "ended") return "stopped";
  if (row.state !== "running" || row.processState === "unverified" || row.status === "offline") return "unverified";
  if (row.status === "working" || row.status === "background") return "working";
  return row.status === "ready" ? "idle" : "waiting";
}

export function continuityLabel(state?: Continuity) {
  switch (state) {
    case "paused": return tr("Session paused");
    case "stopped": return tr("Session stopped");
    case "missing": return tr("Session not found");
    case "archived": return tr("Session archived");
    case "offline": return tr("Offline");
    case "delivery": return tr("Check delivery");
    case "archive-check":
    case "unverified": return tr("Session unverified");
    case "idle": return tr("Idle");
    default: return "";
  }
}

/** Partition only the loaded slice. Preserve FIFO within each group. */
export function activeGroups(rows: readonly Task[]) {
  const attention: Task[] = [], active: Task[] = [], review: Task[] = [];
  for (const task of rows) {
    if (task.stage === "review") review.push(task);
    else if (interrupted(task.continuity)) attention.push(task);
    else active.push(task);
  }
  return { attention, active, all: [...review, ...attention, ...active] };
}

export function recoveryKey(t: Task) {
  return JSON.stringify([t.uuid, t.historyRevision, t.dispatchId, t.stageAt,
    t.executor.machine, t.executor.host, t.executor.id, t.executor.name]);
}
export function recoverable(t: Task) {
  const attempt = t.execution?.current;
  return !!attempt && ["running", "paused", "submitted"].includes(attempt.phase)
    && attempt.executor?.machine === t.executor.machine && attempt.executor?.session_id === t.executor.id
    && t.stage === "active" && t.writable && !t.teamRouted && !t.worker && !t.executionUnavailable
    && !t.execution?.conflict && !t.execution?.has_unknown && !t.execution?.has_unexplained
    && !!t.executor.machine && !!t.executor.id && !!t.dispatchId && t.stageAt > 0 && /^[0-9a-f]{64}$/.test(t.historyRevision);
}
