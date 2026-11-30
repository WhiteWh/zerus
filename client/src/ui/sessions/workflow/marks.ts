// What the canvas and the list draw over the graph: a run's progress, a
// preview's path, a designer proposal's changes and validation problems.
import { tr } from "../../../i18n";
import { isContainer, outcomesOf, within, type Definition, type Edge, type Next, type PreviewStep, type Problem, type Sample, type WorkflowNode } from "../../../store/sessionWorkflow";
import type { DiffItem } from "../../../store/workflowDiff";
import type { RunView, Visit } from "../../../store/workflowStatus";

export interface Badge { cls: string; icon?: string; text: string }
export interface Below { cls: "run" | "wait" | "hold"; icon?: string; text: string }
export interface Marks {
  node: Record<string, string[]>;
  badges: Record<string, Badge[]>;
  below: Record<string, Below>;
  /** Classes of a connection by `from|outcome`. */
  edge: Record<string, string[]>;
  frame: Record<string, { iter?: string; item?: string }>;
  /** Steps and connections a proposal removes, drawn where they were. */
  removedNodes: WorkflowNode[];
  removedEdges: Edge[];
  /** Whether connections a run has not walked fade. */
  fade: boolean;
}

export const emptyMarks = (): Marks => ({ node: {}, badges: {}, below: {}, edge: {}, frame: {}, removedNodes: [], removedEdges: [], fade: false });

const push = <T,>(map: Record<string, T[]>, key: string, value: T) => { (map[key] ??= []).push(value); };

export function problemMarks(marks: Marks, problems: Problem[]) {
  for (const problem of problems) {
    if (!problem.node) continue;
    if (!marks.node[problem.node]?.includes("prob")) {
      push(marks.node, problem.node, "prob");
      push(marks.badges, problem.node, { cls: "prob", icon: "triangle-alert", text: tr("Problem") });
    }
  }
}

/** The visit of the step the run waits at, when it is the newest. */
export function currentVisit(run: RunView | null | undefined): Visit | undefined {
  const next = run?.next;
  if (!run || next?.next !== "wait") return undefined;
  return run.visits.find((v) => v.visit.visit === next.visit) ?? run.visits.find((v) => v.visit.node === next.node && !v.visit.outcome);
}

/** How the step the run stands at is doing, in a few words. */
export function waitText(def: Definition | null | undefined, run: RunView): Below | undefined {
  const next = run.next;
  if (next.next === "ask_person") return { cls: "hold", icon: "circle-alert", text: tr("Needs you: %1", next.reason) };
  if (next.next !== "wait") return undefined;
  const step = def?.nodes.find((n) => n.id === next.node)?.kind;
  const kind = step?.type;
  if (step?.type === "review" && step.reviewer.type === "person") return { cls: "wait", icon: "user-check", text: tr("Waiting for your review") };
  const delivery = currentVisit(run)?.visit.delivery ?? "";
  if (kind === "command") return delivery === "reserved" ? { cls: "run", text: tr("Running the command") } : { cls: "wait", icon: "play", text: tr("Ready to run") };
  if (!delivery) return { cls: "wait", icon: "send", text: tr("Ready to send to the agent") };
  if (delivery.startsWith("refused")) return { cls: "wait", icon: "send", text: tr("Not sent; send again") };
  if (delivery.startsWith("uncertain") || delivery === "reserved") return { cls: "hold", icon: "circle-alert", text: tr("Delivery unknown") };
  return { cls: "run", text: tr("Waiting for the agent's report") };
}

export function runMarks(marks: Marks, def: Definition, run: RunView) {
  const visited = new Set<string>();
  for (const v of run.visits) {
    visited.add(v.visit.node);
    for (const node of def.nodes) if (isContainer(node.kind) && within(def, v.visit.node, node.id)) {
      visited.add(node.id);
      push(marks.edge, `${node.id}|enter`, "walked");
    }
    if (v.visit.outcome) push(marks.edge, `${v.visit.node}|${v.visit.outcome}`, "walked");
  }
  const at = run.next.node;
  const active = run.next.next === "wait" || run.next.next === "ask_person";
  const below = active ? waitText(run.definition ?? def, run) : undefined;
  for (const node of def.nodes) {
    if (active && node.id === at && below) {
      push(marks.node, node.id, below.cls === "run" ? "current" : below.cls === "wait" ? "waiting" : "held");
      marks.below[node.id] = below;
    } else if (visited.has(node.id) || node.id === at) {
      push(marks.node, node.id, "visited");
      if (!isContainer(node.kind)) push(marks.badges, node.id, { cls: "done", icon: "check", text: "" });
    } else if (!isContainer(node.kind)) push(marks.node, node.id, "untouched");
  }
  for (const [id, n] of Object.entries(run.iterations ?? {})) {
    const node = def.nodes.find((x) => x.id === id);
    if (node?.kind.type === "loop") marks.frame[id] = { iter: tr("iteration %1 of %2", n, node.kind.max_iterations) };
  }
  for (const [id, frame] of Object.entries(run.lists ?? {})) {
    marks.frame[id] = { iter: tr("item %1 of %2", frame.index ?? 0, frame.count ?? 0), item: itemText(frame.item) };
  }
  marks.fade = !["finished", "stopped"].includes(run.next.next);
}

/** A list item in one short line. */
export function itemText(item: unknown): string {
  if (item === undefined || item === null) return "";
  if (typeof item === "string") return item;
  if (typeof item === "object") {
    const record = item as Record<string, unknown>;
    for (const key of ["title", "name", "text", "summary", "id"]) if (typeof record[key] === "string" || typeof record[key] === "number") return String(record[key]);
  }
  const text = JSON.stringify(item);
  return text.length > 80 ? `${text.slice(0, 79)}…` : text;
}

export function previewMarks(marks: Marks, steps: PreviewStep[], samples: Sample[]) {
  const nodes = steps.map((s) => s.next.node);
  nodes.forEach((id, i) => {
    if (!marks.node[id]?.includes("inpath")) push(marks.node, id, "inpath");
    marks.badges[id] = [...(marks.badges[id] ?? []).filter((b) => b.cls !== "step"), { cls: "step", text: String(i + 1) }];
  });
  for (const sample of samples.slice(0, steps.length - 1)) push(marks.edge, `${sample.node}|${sample.outcome}`, "path");
  const last = steps[steps.length - 1]?.next;
  if (last?.next === "wait") marks.below[last.node] = { cls: "run", icon: "arrow-right", text: tr("Next: choose an outcome") };
  if (last?.next === "ask_person") marks.below[last.node] = { cls: "hold", icon: "circle-alert", text: last.reason };
}

export function diffMarks(marks: Marks, current: Definition, items: DiffItem[], chosen: Set<string>) {
  for (const item of items) {
    const on = chosen.has(item.key);
    if (item.what === "node") {
      if (item.conflict) {
        push(marks.node, item.id, "conf");
        push(marks.badges, item.id, { cls: "conf", icon: "git-compare-arrows", text: tr("Conflict") });
      }
      if (!on) continue;
      if (item.change === "rem") {
        const node = current.nodes.find((n) => n.id === item.id);
        if (node) marks.removedNodes.push(node);
      } else {
        push(marks.node, item.id, `d-${item.change}`);
        push(marks.badges, item.id, { cls: `d-${item.change}`, text: item.change === "add" ? tr("New") : tr("Changed") });
      }
    } else if (on) {
      const key = `${item.id}|${item.outcome}`;
      if (item.change === "rem") {
        const edge = current.edges.find((e) => e.from === item.id && e.outcome === item.outcome);
        if (edge) marks.removedEdges.push(edge);
      } else push(marks.edge, key, `d-${item.change}`);
    }
  }
}

/** Outcomes of `node` without a connection. */
export const openOutcomes = (def: Definition, node: WorkflowNode) =>
  outcomesOf(node.kind).filter((o) => !def.edges.some((e) => e.from === node.id && e.outcome === o));

/** A next step in words. */
export function nextText(next: Next, label: (id: string) => string): string {
  switch (next.next) {
    case "wait": return tr("Waiting at %1", label(next.node));
    case "ask_person": return tr("%1 needs you: %2", label(next.node), next.reason);
    case "finished": return tr("Finished at %1", label(next.node));
    case "stopped": return tr("Stopped at %1", label(next.node));
  }
}
