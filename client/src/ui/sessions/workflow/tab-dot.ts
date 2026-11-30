// The Session Workflow tab's dot: a run moves, waits for the person, or holds.
import { tr } from "../../../i18n";
import { ended } from "../../../store/sessionWorkflow";
import type { WorkflowShow } from "../../../store/workflowStatus";

export function workflowTabDot(show: WorkflowShow | undefined): { cls: string; title: string } | undefined {
  const run = show?.run;
  if (!run || ended(run.next)) return undefined;
  if (run.next.next === "ask_person") return { cls: "hold", title: tr("The run needs you") };
  const node = (run.definition ?? show?.attachment?.definition)?.nodes.find((n) => n.id === run.next.node);
  if (node?.kind.type === "review") return { cls: "wait", title: tr("Waiting for your review") };
  const visit = run.visits.find((v) => v.visit.node === run.next.node && !v.visit.outcome);
  if (visit?.visit.delivery?.startsWith("uncertain")) return { cls: "hold", title: tr("Delivery unknown") };
  return { cls: "", title: tr("Run active") };
}
