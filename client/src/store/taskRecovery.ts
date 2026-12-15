import { assignTask } from "../bridge";
import { catalog, computerFresh } from "./catalog";
import { groupOf } from "./organization";
import { tasks } from "./tasks";
import { setWritingTask, writingTask } from "./taskBoard";
import { findTaskSession, withExecutor } from "./taskContext";
import { interrupted, recoverable, recoveryKey } from "../ui/screens/task-continuity";
import { sessionIdentity, type Task } from "../ui/screens/tasks-ui";
import type { Session } from "../ui/sessions/types";
import { tr } from "../i18n";

export interface RecoveryDecision {
  dispatch_id: string; history_revision: string; stage_at: number; machine: string; session_id: string;
  decision: "done" | "cancel" | "requeue";
}

/** Never infer completion from an archive. Only a specific person decision
 * can end an execution. A replacement is a queue assignment, never a send. */
export function currentInterruption(project: string, original: Task) {
  const task = tasks.project() === project && !tasks.error() ? tasks.find(original.uuid) : undefined;
  if (!task || !recoverable(task)) return;
  const fresh = withExecutor(task, findTaskSession());
  if (interrupted(fresh.continuity) && recoveryKey(fresh) === recoveryKey(original)) return fresh;
}

export async function resolveTask(project: string, original: Task, decision: RecoveryDecision["decision"],
  replacement?: Session, newSession = false) {
  const task = currentInterruption(project, original);
  if (!task || writingTask()) throw Error(tr("The task or session changed. Nothing was changed."));
  await submitRecovery(project, task, decision, replacement, newSession);
}

/** Also used by an explicitly confirmed session end. Its successful result
 * can retire the source from the catalog before the task writer starts. */
export async function submitRecovery(project: string, task: Task, decision: RecoveryDecision["decision"],
  replacement?: Session, newSession = false) {
  if (writingTask() || !recoverable(task)) throw Error(tr("The task or session changed. Nothing was changed."));
  const row = replacement ? catalog.rows[replacement.key] : undefined;
  if (replacement && (!row || row.state === "archived" || !row.tracked || !computerFresh(row.computer)
      || groupOf(row.key) !== project || !sessionIdentity(row) || sessionIdentity(replacement) !== sessionIdentity(row)
      || row.computer !== replacement.computer || row.name !== replacement.name || row.runId !== replacement.runId
      || row.conversationId !== replacement.conversationId || row.catalogKey !== replacement.catalogKey
      || row.computer === task.executor.host && sessionIdentity(row) === task.executor.id)) {
    throw Error(tr("The task or session changed. Nothing was changed."));
  }
  if (newSession && !row || row && decision !== "requeue") throw Error(tr("Choose an executor."));
  const target = row ? { computer: row.computer, name: row.name, run_id: row.runId ?? "", conversation_id: row.conversationId ?? "" } : null;
  const guard = { dispatch_id: task.dispatchId, history_revision: task.historyRevision,
    stage_at: task.stageAt, machine: task.executor.machine!, session_id: task.executor.id, decision };
  setWritingTask(task.uuid);
  try {
    await assignTask(project, task.uuid, target, row?.catalogKey ?? null, row ? sessionIdentity(row) : null,
      newSession ? "new_session" : "session", guard);
  } finally { setWritingTask(undefined); }
}
