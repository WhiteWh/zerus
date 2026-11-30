// The designer's proposal against the draft: what it adds, changes and
// removes, item by item, so the person can take all of it, part of it or none.
// A conflict is an item the person also changed since the draft the request
// saw (the proposal's base): the person picks a side for it.
import type { Definition, Edge, WorkflowNode } from "./sessionWorkflow";

export type Change = "add" | "chg" | "rem";
export interface DiffItem {
  /** `node:<id>` or `edge:<from>|<outcome>`; stable for one proposal. */
  key: string;
  change: Change;
  what: "node" | "edge";
  /** The node, or the edge's source node. */
  id: string;
  outcome?: string;
  /** The person changed the same item since the base, differently. */
  conflict: boolean;
}

const same = (a: unknown, b: unknown) => JSON.stringify(a ?? null) === JSON.stringify(b ?? null);
const nodeMap = (def: Definition | null | undefined) => new Map((def?.nodes ?? []).map((n) => [n.id, n] as const));
const edgeKey = (edge: Edge) => `${edge.from}|${edge.outcome}`;
const edgeMap = (def: Definition | null | undefined) => new Map((def?.edges ?? []).map((e) => [edgeKey(e), e] as const));

/** Items that turn `current` into `proposal`; `base` marks conflicts. */
export function diffProposal(current: Definition, proposal: Definition, base?: Definition | null): DiffItem[] {
  const items: DiffItem[] = [];
  const [now, next, was] = [nodeMap(current), nodeMap(proposal), nodeMap(base)];
  const conflict = (mine: unknown, theirs: unknown, original: unknown) => !!base && !same(mine, original) && !same(mine, theirs);
  for (const [id, node] of next) {
    const mine = now.get(id);
    if (!mine) items.push({ key: `node:${id}`, change: "add", what: "node", id, conflict: conflict(mine, node, was.get(id)) });
    else if (!same(mine, node)) items.push({ key: `node:${id}`, change: "chg", what: "node", id, conflict: conflict(mine, node, was.get(id)) });
  }
  for (const [id, mine] of now) {
    if (!next.has(id) && (!base || was.has(id))) {
      items.push({ key: `node:${id}`, change: "rem", what: "node", id, conflict: conflict(mine, undefined, was.get(id)) });
    }
  }
  const [edgesNow, edgesNext, edgesWas] = [edgeMap(current), edgeMap(proposal), edgeMap(base)];
  for (const [key, edge] of edgesNext) {
    const mine = edgesNow.get(key);
    if (!mine || mine.to !== edge.to) {
      items.push({ key: `edge:${key}`, change: mine ? "chg" : "add", what: "edge", id: edge.from, outcome: edge.outcome,
        conflict: conflict(mine?.to, edge.to, edgesWas.get(key)?.to) });
    }
  }
  for (const [key, mine] of edgesNow) {
    // An edge the person added after the base is theirs, not the proposal's to remove.
    if (!edgesNext.has(key) && (!base || edgesWas.has(key))) {
      items.push({ key: `edge:${key}`, change: "rem", what: "edge", id: mine.from, outcome: mine.outcome,
        conflict: conflict(mine.to, undefined, edgesWas.get(key)?.to) });
    }
  }
  return items;
}

/** `current` with the chosen items of `proposal` applied. */
export function applyItems(current: Definition, proposal: Definition, items: DiffItem[], chosen: Set<string>): Definition {
  let nodes: WorkflowNode[] = [...current.nodes];
  let edges: Edge[] = [...current.edges];
  const next = nodeMap(proposal);
  const nextEdges = edgeMap(proposal);
  for (const item of items) {
    if (!chosen.has(item.key)) continue;
    if (item.what === "node") {
      if (item.change === "rem") nodes = nodes.filter((n) => n.id !== item.id);
      else {
        const node = next.get(item.id)!;
        const at = nodes.findIndex((n) => n.id === item.id);
        if (at >= 0) nodes[at] = node; else nodes.push(node);
      }
    } else {
      const key = `${item.id}|${item.outcome}`;
      edges = edges.filter((e) => edgeKey(e) !== key);
      if (item.change !== "rem") edges.push(nextEdges.get(key)!);
    }
  }
  return { ...current, nodes, edges };
}

/** Items chosen by default: everything that is not a conflict. */
export const defaultChoice = (items: DiffItem[]) => new Set(items.filter((i) => !i.conflict).map((i) => i.key));
