import { createMemo, Show } from "solid-js";
import { tr } from "../../i18n";
import { machineCards } from "../../store/machines";
import type { Session } from "../sessions/types";
import { projectSessions } from "../../store/taskContext";
import { assigneeKey, outcomeLabel, quickAssignee, type QuickAssignee } from "./quick-review";
import { reviewNext, sessionIdentity, sessionLabel, type Task } from "./tasks-ui";

// Task writes use the local hgs. Its replica can read decisions made on
// peers, but it can only verify a new check assignee on its own computer.
const localAssignee = (session: Session) => session.computer === ""
  ? quickAssignee(machineCards[""]?.machine_id, sessionIdentity(session)) : undefined;

export const reviewSessionChoices = createMemo(() => {
  const rows = new Map<string, { assignee: QuickAssignee; label: string; session: Session } | null>();
  for (const session of projectSessions()) {
    const assignee = localAssignee(session);
    if (!assignee) continue;
    const key = assigneeKey(assignee);
    rows.set(key, rows.has(key) ? null : { assignee, session,
      label: sessionLabel({ host: session.computer, name: session.name, id: assignee.session_id, known: true }) });
  }
  return rows;
});

export function reviewSessionKey(session: Session) {
  const assignee = localAssignee(session);
  if (!assignee) return "";
  const key = assigneeKey(assignee);
  return reviewSessionChoices().get(key)?.session === session ? key : "";
}

function executorLabel(task: Task): string | undefined {
  if (task.executor.known && task.executor.id && task.executor.name) return sessionLabel(task.executor);
}

export function reviewOutcome(project: string, task: Task): { label: string; actor?: string } | undefined {
  if (task.stage !== "review") return;
  // WhiteWh fork: the fork's own Agent Teams keep their review state on the team board.
  if (task.teamRouted) return { label: tr("Team review") };
  if (task.quickStatus === "unresolved") return { label: tr("History reconciliation") };
  const disposition = task.quickReport?.disposition;
  if (!disposition) {
    if (task.quickReport) return;
    const legacy = reviewNext(task);
    return legacy ? { label: legacy } : undefined;
  }
  let actor: string | undefined;
  if (disposition.kind === "ready") actor = tr("Your decision");
  if (disposition.kind === "check") actor = reviewSessionChoices().get(assigneeKey(disposition.assignee))?.label ?? task.quickReport?.assigneeLabel;
  if (disposition.kind === "rework") actor = executorLabel(task);
  return { label: outcomeLabel(disposition.kind), actor };
}

export function TaskReviewOutcome(props: { project: string; task: Task }) {
  const outcome = () => reviewOutcome(props.project, props.task);
  return <Show when={outcome()}>{(shown) =>
    <p class="tk-review-owner ell" title={shown().actor ? tr("%1 — %2", shown().label, shown().actor!) : shown().label}>
      {shown().actor ? tr("%1 — %2", shown().label, shown().actor!) : shown().label}
    </p>
  }</Show>;
}

/** WhiteWh fork: the fork's own Agent Teams show a routed task's review on
 * the team board; upstream's team snapshot reader is not wired here. */
export function TaskTeamReview(_props: { project: string; task: Task }) {
  return <section class="tv-doc" aria-label={tr("Team review")}>
    <header><span class="eyebrow">{tr("Team review")}</span></header>
  </section>;
}
