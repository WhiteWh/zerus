// Session Workflow's graph as the tab edits it
// (docs/superpowers/plans/2026-11-28-session-workflow.md). hgs owns
// validation and every transition (crates/workflow); this module only shapes
// the draft the tab sends: nodes, their outcomes and the edge of each outcome.

export type Op = ">" | ">=" | "<" | "<=" | "==" | "!=";
export interface Condition { input: string; field: string; op: Op; value: number }
export interface Rule { when: Condition[]; outcome: string }
export type NodeKind =
  | { type: "start" }
  | { type: "finish" }
  | { type: "agent"; role: string; instructions?: string; outcomes: string[] }
  | { type: "command"; command: string; outcomes: string[] }
  | { type: "decision"; rules: Rule[]; otherwise: string }
  | { type: "review"; reviewer: { type: "person" } | { type: "role"; role: string }; outcomes: string[] }
  | { type: "loop"; max_iterations: number; on_exhausted?: "ask_person" | "exit" }
  | { type: "for_each"; input: string; field: string; max_items: number };
export type KindName = NodeKind["type"];
export interface WorkflowNode { id: string; label: string; parent?: string; kind: NodeKind }
export interface Edge { from: string; outcome: string; to: string }
export interface Definition { schema: 1; revision: number; nodes: WorkflowNode[]; edges: Edge[] }
export interface Problem { code: string; message: string; node?: string }

/** How a role is performed: in this chat by prompt, in this chat with its
 * context cleared before each step of the role, by another session named,
 * or by a session Zerus starts for the role. */
export type ExecutorMode = "chat" | "chat-clean" | "session" | "new";
export interface RoleExecutor {
  mode: ExecutorMode;
  session?: string;
  agent?: string; account?: string; model?: string; effort?: string;
  /** Who the role is and how it works, put before each of its step messages. */
  persona?: string;
}
/** Bindings by role; a plain string is a session name (as first saved). */
export type Executors = Record<string, RoleExecutor | string>;

/** A role's binding, the chat by prompt when there is none. */
export function executorOf(executors: Executors | undefined, role: string): RoleExecutor {
  const value = executors?.[role];
  if (typeof value === "string") return value.trim() ? { mode: "session", session: value.trim() } : { mode: "chat" };
  return value && typeof value === "object" ? { ...value, mode: value.mode ?? "chat" } : { mode: "chat" };
}

/** Who actually performs a role: roles sharing it share one context, so a
 * review by one of the other is not independent. A cleared chat and a new
 * session start each role afresh. */
export function performer(executor: RoleExecutor, role: string): string {
  switch (executor.mode) {
    case "session": return `session:${executor.session ?? ""}`;
    case "new": return `new:${role}`;
    case "chat-clean": return `clean:${role}`;
    default: return "chat";
  }
}

/** A step an agent performs when the run reaches it: an agent step, or a
 * review by a role (a review by the person waits for the person). */
export function sentToAgent(kind: NodeKind | undefined): boolean {
  return kind?.type === "agent" || kind?.type === "review" && kind.reviewer.type === "role";
}

/** Each role the definition names, with the steps it performs and reviews. */
export function rolesOf(def: Definition): [string, { steps: string[]; reviews: string[] }][] {
  const out = new Map<string, { steps: string[]; reviews: string[] }>();
  for (const n of def.nodes) {
    const name = n.label || n.id;
    const k = n.kind;
    const role = k.type === "agent" ? k.role : k.type === "review" && k.reviewer.type === "role" ? k.reviewer.role : "";
    if (!role) continue;
    const r = out.get(role) ?? { steps: [], reviews: [] };
    (k.type === "review" ? r.reviews : r.steps).push(name);
    out.set(role, r);
  }
  return [...out.entries()];
}
export type Next =
  | { next: "wait"; node: string; visit: number }
  | { next: "ask_person"; node: string; reason: string }
  | { next: "finished"; node: string }
  | { next: "stopped"; node: string };
export interface PreviewStep { next: Next; iterations: Record<string, number> }
export interface Sample { node: string; outcome: string; result?: unknown }

/** The outcomes a node routes, in the order the inspector lists them. */
export function outcomesOf(kind: NodeKind): string[] {
  switch (kind.type) {
    case "start": return ["next"];
    case "finish": return [];
    // As the kernel: a loop that asks the person when it runs out has no exit edge.
    case "loop": return kind.on_exhausted === "exit" ? ["enter", "exit"] : ["enter"];
    case "for_each": return ["enter", "done"];
    case "decision": return [...new Set([...kind.rules.map((rule) => rule.outcome), kind.otherwise])].filter(Boolean);
    default: return kind.outcomes;
  }
}

/** Steps that wait for an executor or a person; only they are reported. */
export const waits = (kind: NodeKind) => kind.type === "agent" || kind.type === "command" || kind.type === "review";
/** Loops and lists own a body of steps. */
export const isContainer = (kind: NodeKind) => kind.type === "loop" || kind.type === "for_each";
/** Steps a decision or a list may read: those that report, and a list's current item. */
export const produces = (kind: NodeKind) => waits(kind) || kind.type === "for_each";
/** Whether a run has ended: finished, or stopped by the person. */
export const ended = (next: Next | undefined) => next?.next === "finished" || next?.next === "stopped";

export function emptyDefinition(): Definition {
  return { schema: 1, revision: 0, nodes: [
    { id: "start", label: "Request", kind: { type: "start" } },
    { id: "finish", label: "Done", kind: { type: "finish" } },
  ], edges: [{ from: "start", outcome: "next", to: "finish" }] };
}

/** The measurement loop the plan uses as its common fixture (crates/workflow/fixtures/measurement-loop.json). */
export function measurementLoop(): Definition {
  return { schema: 1, revision: 0, nodes: [
    { id: "start", label: "Request", kind: { type: "start" } },
    { id: "measure-loop", label: "Until no hotspot", kind: { type: "loop", max_iterations: 3, on_exhausted: "exit" } },
    { id: "measure", label: "Profile the workload", parent: "measure-loop", kind: { type: "command", command: "profile", outcomes: ["ok", "failed"] } },
    { id: "hotspot", label: "Hotspot left?", parent: "measure-loop", kind: { type: "decision", otherwise: "clear", rules: [{ outcome: "found", when: [
      { input: "measure", field: "interval_ms", op: ">", value: 30 }, { input: "measure", field: "share", op: ">", value: 0.1 }] }] } },
    { id: "fix", label: "Try a fix", parent: "measure-loop", kind: { type: "agent", role: "optimizer", outcomes: ["done", "blocked"] } },
    { id: "review", label: "Person reviews", kind: { type: "review", reviewer: { type: "person" }, outcomes: ["accept", "again"] } },
    { id: "finish", label: "Done", kind: { type: "finish" } },
  ], edges: [
    { from: "start", outcome: "next", to: "measure-loop" },
    { from: "measure-loop", outcome: "enter", to: "measure" },
    { from: "measure-loop", outcome: "exit", to: "review" },
    { from: "measure", outcome: "ok", to: "hotspot" },
    { from: "measure", outcome: "failed", to: "measure-loop" },
    { from: "hotspot", outcome: "found", to: "fix" },
    { from: "hotspot", outcome: "clear", to: "review" },
    { from: "fix", outcome: "done", to: "measure-loop" },
    { from: "fix", outcome: "blocked", to: "review" },
    { from: "review", outcome: "accept", to: "finish" },
    { from: "review", outcome: "again", to: "measure-loop" },
  ] };
}

const KIND_DEFAULTS: Record<Exclude<KindName, "start">, () => NodeKind> = {
  agent: () => ({ type: "agent", role: "worker", outcomes: ["done", "blocked"] }),
  command: () => ({ type: "command", command: "", outcomes: ["ok", "failed"] }),
  decision: () => ({ type: "decision", rules: [], otherwise: "no" }),
  review: () => ({ type: "review", reviewer: { type: "person" }, outcomes: ["accept", "again"] }),
  loop: () => ({ type: "loop", max_iterations: 3, on_exhausted: "exit" }),
  for_each: () => ({ type: "for_each", input: "", field: "items", max_items: 8 }),
  finish: () => ({ type: "finish" }),
};
export const PALETTE = Object.keys(KIND_DEFAULTS) as (keyof typeof KIND_DEFAULTS)[];

/** A fresh ID for `kind`: its name, then a number. */
export function freshId(def: Definition, base: string): string {
  const taken = new Set(def.nodes.map((node) => node.id));
  if (!taken.has(base)) return base;
  for (let n = 2; ; n++) if (!taken.has(`${base}-${n}`)) return `${base}-${n}`;
}

export function addNode(def: Definition, kind: keyof typeof KIND_DEFAULTS, parent?: string): [Definition, string] {
  const id = freshId(def, kind.replace("_", "-"));
  const node: WorkflowNode = { id, label: id, kind: KIND_DEFAULTS[kind]() };
  if (parent) node.parent = parent;
  return [{ ...def, nodes: [...def.nodes, node] }, id];
}

/** The loop or list a step added next to `selected` belongs to: inside a
 * selected container, else beside the selected step. */
export function parentFor(def: Definition, selected: string): string | undefined {
  const node = def.nodes.find((n) => n.id === selected);
  if (!node) return undefined;
  return isContainer(node.kind) ? node.id : node.parent;
}

/** Whether `id` is `container` or nested anywhere inside it. */
export function within(def: Definition, id: string, container: string): boolean {
  const seen = new Set<string>();
  let current: string | undefined = id;
  while (current && !seen.has(current)) {
    if (current === container) return true;
    seen.add(current);
    current = def.nodes.find((n) => n.id === current)?.parent;
  }
  return false;
}

/** Removes a node, its edges and its place as a parent (children move up). */
export function removeNode(def: Definition, id: string): Definition {
  const gone = def.nodes.find((node) => node.id === id);
  if (!gone || gone.kind.type === "start") return def;
  return { ...def,
    nodes: def.nodes.filter((node) => node.id !== id).map((node) => node.parent === id ? { ...node, parent: gone.parent } : node),
    edges: def.edges.filter((edge) => edge.from !== id && edge.to !== id) };
}

export function updateNode(def: Definition, id: string, change: (node: WorkflowNode) => WorkflowNode): Definition {
  const nodes = def.nodes.map((node) => node.id === id ? change(node) : node);
  const node = nodes.find((n) => n.id === id);
  // An outcome no longer offered keeps no edge.
  const offered = new Set(node ? outcomesOf(node.kind) : []);
  return { ...def, nodes, edges: def.edges.filter((edge) => edge.from !== id || offered.has(edge.outcome)) };
}

/** Routes `outcome` of `from` to `to` ("" removes the route). */
export function setEdge(def: Definition, from: string, outcome: string, to: string): Definition {
  const edges = def.edges.filter((edge) => !(edge.from === from && edge.outcome === outcome));
  return { ...def, edges: to ? [...edges, { from, outcome, to }] : edges };
}

export const target = (def: Definition, from: string, outcome: string) =>
  def.edges.find((edge) => edge.from === from && edge.outcome === outcome)?.to ?? "";

/** A comma-separated list as the inspector shows it, back to outcomes. */
export const splitList = (text: string) => [...new Set(text.split(",").map((part) => part.trim()).filter(Boolean))];

/** Depth under loops, for the node list's indentation. */
export function depth(def: Definition, node: WorkflowNode): number {
  let n = 0;
  let parent = node.parent;
  const seen = new Set<string>();
  while (parent && !seen.has(parent) && n < 16) {
    seen.add(parent);
    n++;
    parent = def.nodes.find((candidate) => candidate.id === parent)?.parent;
  }
  return n;
}

/** Nodes in reading order: each loop followed by its body. */
export function ordered(def: Definition): WorkflowNode[] {
  const out: WorkflowNode[] = [];
  const visit = (parent: string | undefined) => {
    for (const node of def.nodes) {
      if ((node.parent ?? undefined) !== parent || out.includes(node)) continue;
      out.push(node);
      visit(node.id);
    }
  };
  visit(undefined);
  for (const node of def.nodes) if (!out.includes(node)) out.push(node);
  return out;
}
