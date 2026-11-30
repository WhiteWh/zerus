// Session Workflow's canvas geometry: where each step sits, the frame of each
// loop or list around its body, and the path of each connection. Positions
// are layout only (the draft's `layout`); they never change a revision.
import { isContainer, outcomesOf, target, within, type Definition, type Edge, type WorkflowNode } from "./sessionWorkflow";

export interface Point { x: number; y: number }
export interface Box { x: number; y: number; w: number; h: number }
/** A saved place: a step's position, or a loop's or list's frame, which may
 * also carry the size the person gave it. */
export interface Place extends Point { w?: number; h?: number }
/** Saved positions of steps and frames. A frame without a size fits its body;
 * a frame with one keeps at least that size and still grows to hold its body. */
export type Layout = Record<string, Place>;

export const NODE_W = 168;
export const NODE_H = 56;
const PILL_W = 124;
const PILL_H = 44;
const GAP_X = 92;
const GAP_Y = 30;
/** A frame's inner padding and its header band. */
export const PAD = 20;
export const HEAD = 38;
export const FRAME_MIN_W = 240;
export const FRAME_MIN_H = 120;
const ORIGIN = 24;
/** The widest a band of steps runs before it wraps. */
const MAX_ROW = 1600;

const pill = (node: WorkflowNode) => node.kind.type === "start" || node.kind.type === "finish";

export function nodeSize(node: WorkflowNode): { w: number; h: number } {
  return pill(node) ? { w: PILL_W, h: PILL_H } : { w: NODE_W, h: NODE_H };
}

const children = (def: Definition, parent: string | undefined) => def.nodes.filter((n) => (n.parent || undefined) === parent);

/** The child of `parent`'s scope that holds `id` (itself or an ancestor). */
function inScope(def: Definition, id: string, parent: string | undefined): string | undefined {
  const seen = new Set<string>();
  let current = def.nodes.find((n) => n.id === id);
  while (current && !seen.has(current.id)) {
    if ((current.parent || undefined) === parent) return current.id;
    seen.add(current.id);
    const up: string | undefined = current.parent;
    current = up ? def.nodes.find((n) => n.id === up) : undefined;
  }
  return undefined;
}

interface Arranged { w: number; h: number; at: Record<string, Point> }

/** Lays out one scope (the top level, or a loop's or list's body) in
 * columns, left to right along the flow: connections that return to an
 * earlier step (found by a walk from the scope's entry) do not count, each
 * step sits one column right of the furthest step leading to it, finish steps
 * share the last column, and a step sits level with the steps leading to it
 * where it can, so a chain reads as a straight line. Positions relative. */
function arrange(def: Definition, parent: string | undefined, depth: number, maxRow = MAX_ROW): Arranged {
  const kids = children(def, parent);
  if (!kids.length || depth > 12) return { w: 0, h: 0, at: {} };
  const ids = new Set(kids.map((k) => k.id));
  const entry = parent ? target(def, parent, "enter") : kids.find((n) => n.kind.type === "start")?.id;
  const succ = new Map<string, string[]>();
  /** Where along its source's side each pair's first connection leaves, 0..1. */
  const leaves = new Map<string, number>();
  for (const edge of def.edges) {
    const a = inScope(def, edge.from, parent);
    const b = inScope(def, edge.to, parent);
    if (!a || !b || a === b || edge.outcome === "enter" && edge.from === parent) continue;
    const list = succ.get(a) ?? [];
    if (!list.includes(b)) list.push(b);
    succ.set(a, list);
    const source = def.nodes.find((n) => n.id === a)!;
    if (!leaves.has(`${a}|${b}`) && a === edge.from && !isContainer(source.kind)) {
      const outs = outcomesOf(source.kind);
      leaves.set(`${a}|${b}`, (Math.max(0, outs.indexOf(edge.outcome)) + 1) / (outs.length + 1));
    }
  }
  // A depth-first walk: an edge to a step still on the walk's path returns.
  const order: string[] = [];
  const forward = new Map<string, string[]>();
  const state = new Map<string, 1 | 2>();
  const walk = (first: string) => {
    const stack: { id: string; next: number }[] = [{ id: first, next: 0 }];
    state.set(first, 1);
    order.push(first);
    while (stack.length) {
      const top = stack[stack.length - 1];
      const outs = succ.get(top.id) ?? [];
      if (top.next >= outs.length) { state.set(top.id, 2); stack.pop(); continue; }
      const next = outs[top.next++];
      const seen = state.get(next);
      if (seen === 1) continue;
      forward.set(top.id, [...(forward.get(top.id) ?? []), next]);
      if (!seen) { state.set(next, 1); order.push(next); stack.push({ id: next, next: 0 }); }
    }
  };
  const first = entry ? inScope(def, entry, parent) : undefined;
  if (first) walk(first);
  // Steps nothing leads to first, then any left.
  const led = new Set([...forward.values()].flat());
  for (const kid of kids) if (!state.has(kid.id) && !led.has(kid.id)) walk(kid.id);
  for (const kid of kids) if (!state.has(kid.id)) walk(kid.id);
  const preds = new Map<string, string[]>();
  for (const [from, tos] of forward) for (const to of tos) preds.set(to, [...(preds.get(to) ?? []), from]);
  // Longest path over the forward connections, in topological order.
  const rank = new Map<string, number>();
  const indegree = new Map(order.map((id) => [id, (preds.get(id) ?? []).length]));
  const ready = order.filter((id) => !indegree.get(id));
  while (ready.length) {
    const id = ready.shift()!;
    if (!rank.has(id)) rank.set(id, 0);
    for (const next of forward.get(id) ?? []) {
      rank.set(next, Math.max(rank.get(next) ?? 0, rank.get(id)! + 1));
      indegree.set(next, indegree.get(next)! - 1);
      if (!indegree.get(next)) ready.push(next);
    }
  }
  for (const id of order) if (!rank.has(id)) rank.set(id, 0);
  const isFinish = (id: string) => kids.find((k) => k.id === id)?.kind.type === "finish";
  const last = Math.max(0, ...order.filter((id) => !isFinish(id)).map((id) => rank.get(id)! + 1));
  for (const id of order) if (isFinish(id) && ids.has(id)) rank.set(id, Math.max(rank.get(id)!, last));

  const sizes = new Map<string, { w: number; h: number; inner?: Arranged }>();
  for (const kid of kids) {
    if (isContainer(kid.kind)) {
      // A loop's or list's body wraps only when it is very long: wrapping
      // inside a frame sends its returns across the whole frame.
      const inner = arrange(def, kid.id, depth + 1, Math.max(maxRow, 1800));
      sizes.set(kid.id, { w: Math.max(FRAME_MIN_W, inner.w + 2 * PAD), h: Math.max(FRAME_MIN_H, inner.h + HEAD + PAD), inner });
    } else sizes.set(kid.id, nodeSize(kid));
  }
  const columns: string[][] = [];
  for (const id of order) (columns[rank.get(id)!] ??= []).push(id);
  // Columns run left to right in bands that wrap past MAX_ROW wide. Within a
  // column each step goes as close as it can to the middle of the steps
  // leading to it, in that order, never overlapping the one above.
  const at: Record<string, Point> = {};
  /** The level a connection from `from` to `to` leaves at. */
  const exit = (from: string, to: string) => at[from].y + sizes.get(from)!.h * (leaves.get(`${from}|${to}`) ?? 0.5);
  let x = 0;
  let top = 0;
  let bandBottom = -Infinity;
  let width = 0;
  // The first band may rise above its first step to keep a chain level; it
  // is moved down after. A wrapped band starts below the one before it.
  let wrapped = false;
  for (const column of columns.filter(Boolean)) {
    const columnWidth = Math.max(...column.map((id) => sizes.get(id)!.w));
    if (x > 0 && x + columnWidth > maxRow) { top = bandBottom + GAP_Y + 20; x = 0; wrapped = true; }
    const wanted = new Map<string, number>();
    for (const id of column) {
      const placed = (preds.get(id) ?? []).filter((p) => at[p]);
      if (placed.length) wanted.set(id, placed.reduce((sum, p) => sum + exit(p, id), 0) / placed.length);
    }
    const sorted = [...column].sort((a, b) => (wanted.get(a) ?? Infinity) - (wanted.get(b) ?? Infinity) || order.indexOf(a) - order.indexOf(b));
    let y = wrapped ? top : -Infinity;
    for (const id of sorted) {
      const size = sizes.get(id)!;
      const want = wanted.get(id);
      const place = Math.max(y, want === undefined ? (y === -Infinity ? top : y) : Math.round(want - size.h / 2));
      // Narrower steps sit in the middle of a wide column.
      const px = x + Math.round((columnWidth - size.w) / 2);
      at[id] = { x: px, y: place };
      for (const [inner, point] of Object.entries(size.inner?.at ?? {})) at[inner] = { x: px + PAD + point.x, y: place + HEAD + point.y };
      y = place + size.h + GAP_Y;
      bandBottom = Math.max(bandBottom, place + size.h);
    }
    width = Math.max(width, x + columnWidth);
    x += columnWidth + GAP_X;
  }
  const rise = Math.min(0, ...Object.entries(at).filter(([id]) => ids.has(id)).map(([, p]) => p.y));
  if (rise < 0) for (const point of Object.values(at)) point.y -= rise;
  return { w: width, h: bandBottom - rise, at };
}

/** The canvas's usual shape, for choosing where a long flow wraps. */
const VIEW = { w: 1100, h: 620 };

/** Default positions of every step, before any is moved by hand. A long flow
 * wraps into bands where that lets it show larger in the usual canvas; each
 * extra band costs a little, since connections then run back across. */
export function autoLayout(def: Definition): Layout {
  let best: Arranged | undefined;
  let score = -Infinity;
  for (const maxRow of [1000, 1400, MAX_ROW, 2400, Infinity]) {
    const option = arrange(def, undefined, 0, maxRow);
    const bands = option.h > 0 ? Math.max(1, Math.round(option.h / 400)) : 1;
    const fits = Math.min(1.2, VIEW.w / Math.max(1, option.w + 260), VIEW.h / Math.max(1, option.h + 100)) * (1 - 0.06 * (bands - 1));
    if (fits > score + 0.001) { best = option; score = fits; }
    if (option.w <= maxRow) break;
  }
  const { at } = best ?? arrange(def, undefined, 0);
  const out: Layout = {};
  for (const [id, point] of Object.entries(at)) out[id] = { x: point.x + ORIGIN, y: point.y + ORIGIN };
  return out;
}

/** The size the person gave a frame, if any. */
export function sized(place: Place | undefined): Box | undefined {
  return place && place.w && place.h ? { x: place.x, y: place.y, w: place.w, h: place.h } : undefined;
}

/** Each step's box: saved positions where there are some, the automatic
 * layout elsewhere; a frame encloses its body and keeps the size it was
 * given. Steps in `loose` (being dragged) do not stretch the frame around
 * them, so they can be carried out of it. */
export function boxes(def: Definition, layout: Layout, loose?: ReadonlySet<string>): Record<string, Box> {
  const auto = autoLayout(def);
  const out: Record<string, Box> = {};
  for (const node of def.nodes) {
    if (isContainer(node.kind)) continue;
    const point = layout[node.id] ?? auto[node.id] ?? { x: ORIGIN, y: ORIGIN };
    out[node.id] = { ...point, ...nodeSize(node) };
  }
  // Frames from the innermost out, so an outer frame encloses inner ones.
  const depthOf = (node: WorkflowNode) => {
    let d = 0;
    let parent = node.parent;
    const seen = new Set<string>();
    while (parent && !seen.has(parent) && d < 16) { seen.add(parent); d++; parent = def.nodes.find((n) => n.id === parent)?.parent; }
    return d;
  };
  const frames = def.nodes.filter((n) => isContainer(n.kind)).sort((a, b) => depthOf(b) - depthOf(a));
  for (const frame of frames) {
    const inside = def.nodes.filter((n) => n.parent === frame.id && !loose?.has(n.id)).map((n) => out[n.id]).filter(Boolean);
    const given = sized(layout[frame.id]);
    if (!inside.length) {
      const point = layout[frame.id] ?? auto[frame.id] ?? { x: ORIGIN, y: ORIGIN };
      out[frame.id] = given ?? { x: point.x, y: point.y, w: FRAME_MIN_W, h: FRAME_MIN_H };
      continue;
    }
    let left = Math.min(...inside.map((b) => b.x)) - PAD;
    let top = Math.min(...inside.map((b) => b.y)) - HEAD;
    let right = Math.max(left + FRAME_MIN_W, Math.max(...inside.map((b) => b.x + b.w)) + PAD);
    let bottom = Math.max(top + FRAME_MIN_H, Math.max(...inside.map((b) => b.y + b.h)) + PAD);
    if (given) {
      left = Math.min(left, given.x);
      top = Math.min(top, given.y);
      right = Math.max(right, given.x + given.w);
      bottom = Math.max(bottom, given.y + given.h);
    }
    out[frame.id] = { x: left, y: top, w: right - left, h: bottom - top };
  }
  return out;
}

/** The area every box covers, with a margin. */
export function world(all: Record<string, Box>): Box {
  const list = Object.values(all);
  if (!list.length) return { x: 0, y: 0, w: 800, h: 400 };
  const left = Math.min(...list.map((b) => b.x)) - 40;
  const top = Math.min(...list.map((b) => b.y)) - 40;
  const right = Math.max(...list.map((b) => b.x + b.w)) + 220;
  const bottom = Math.max(...list.map((b) => b.y + b.h)) + 60;
  return { x: Math.min(0, left), y: Math.min(0, top), w: right - Math.min(0, left), h: bottom - Math.min(0, top) };
}

/** Moves `id` by (dx, dy): a step, or a frame with everything inside it.
 * A frame keeps the size it was given. */
export function moveBy(def: Definition, all: Record<string, Box>, layout: Layout, id: string, dx: number, dy: number): Layout {
  const next = { ...layout };
  const node = def.nodes.find((n) => n.id === id);
  if (!node) return layout;
  const moved = isContainer(node.kind) ? def.nodes.filter((n) => within(def, n.id, id)) : [node];
  for (const each of moved) {
    const box = all[each.id];
    if (!box) continue;
    const x = Math.round(box.x + dx), y = Math.round(box.y + dy);
    if (!isContainer(each.kind)) next[each.id] = { x, y };
    else if (sized(layout[each.id])) next[each.id] = { x, y, w: Math.round(box.w), h: Math.round(box.h) };
    else if (each.id === id) next[each.id] = { x, y };
  }
  return next;
}

/** A frame's box after dragging its `edges` (any of "n", "s", "e", "w") by
 * (dx, dy) from `start`, no smaller than a frame may be. */
export function resized(start: Box, edges: string, dx: number, dy: number): Box {
  let { x, y, w, h } = start;
  if (edges.includes("e")) w = Math.max(FRAME_MIN_W, start.w + dx);
  if (edges.includes("s")) h = Math.max(FRAME_MIN_H, start.h + dy);
  if (edges.includes("w")) { w = Math.max(FRAME_MIN_W, start.w - dx); x = start.x + start.w - w; }
  if (edges.includes("n")) { h = Math.max(FRAME_MIN_H, start.h - dy); y = start.y + start.h - h; }
  return { x: Math.round(x), y: Math.round(y), w: Math.round(w), h: Math.round(h) };
}

/** The frames around `id`, innermost first. */
export function framesAround(def: Definition, id: string): string[] {
  const out: string[] = [];
  let parent = def.nodes.find((n) => n.id === id)?.parent;
  while (parent && !out.includes(parent) && out.length < 16) {
    out.push(parent);
    parent = def.nodes.find((n) => n.id === parent)?.parent;
  }
  return out;
}

/** Where a connection leaves `node` for `outcome`. */
export function outPort(def: Definition, all: Record<string, Box>, node: WorkflowNode, outcome: string): Point {
  const box = all[node.id];
  if (isContainer(node.kind)) {
    if (outcome === "enter") return { x: box.x + 14, y: box.y + HEAD - 8 };
    const others = outcomesOf(node.kind).filter((o) => o !== "enter");
    const i = Math.max(0, others.indexOf(outcome));
    return { x: box.x + box.w, y: box.y + box.h / 2 + i * 16 };
  }
  const outs = outcomesOf(node.kind);
  const i = Math.max(0, outs.indexOf(outcome));
  return { x: box.x + box.w, y: box.y + (box.h * (i + 1)) / (outs.length + 1) };
}

/** Where connections enter `node`. */
export function inPort(all: Record<string, Box>, node: WorkflowNode): Point {
  const box = all[node.id];
  return isContainer(node.kind) ? { x: box.x, y: box.y + 19 } : { x: box.x, y: box.y + box.h / 2 };
}

/** An orthogonal polyline with rounded corners. */
export function roundPath(points: [number, number][], radius = 8): string {
  let d = `M${points[0][0]} ${points[0][1]}`;
  for (let i = 1; i < points.length - 1; i++) {
    const [x0, y0] = points[i - 1];
    const [x1, y1] = points[i];
    const [x2, y2] = points[i + 1];
    const l1 = Math.hypot(x1 - x0, y1 - y0);
    const l2 = Math.hypot(x2 - x1, y2 - y1);
    const r = Math.min(radius, l1 / 2, l2 / 2);
    if (r < 0.5) { d += ` L${x1} ${y1}`; continue; }
    const ax = x1 - ((x1 - x0) / l1) * r, ay = y1 - ((y1 - y0) / l1) * r;
    const bx = x1 + ((x2 - x1) / l2) * r, by = y1 + ((y2 - y1) / l2) * r;
    d += ` L${ax} ${ay} Q${x1} ${y1} ${bx} ${by}`;
  }
  const last = points[points.length - 1];
  return `${d} L${last[0]} ${last[1]}`;
}

export interface Route {
  d: string;
  /** The arrowhead's tip and the direction it points. */
  end: Point & { down?: boolean };
  label?: Point & { anchor: "start" | "middle" | "end" };
  /** A return to an earlier step or to the loop or list around it. */
  back: boolean;
  enter: boolean;
}

/** The boxes a connection between `from` and `to` should not cross: every
 * step and frame except the two ends and the frames around either. */
function obstacles(def: Definition, all: Record<string, Box>, from: string, to: string): Box[] {
  return def.nodes.filter((n) => all[n.id] && n.id !== from && n.id !== to
    && !(isContainer(n.kind) && (within(def, from, n.id) || within(def, to, n.id)))).map((n) => all[n.id]);
}

/** Whether an orthogonal polyline keeps clear of the boxes. */
function clear(points: [number, number][], boxes: Box[], margin = 4): boolean {
  for (let i = 1; i < points.length; i++) {
    const [x1, y1] = points[i - 1];
    const [x2, y2] = points[i];
    const [lx, hx] = [Math.min(x1, x2), Math.max(x1, x2)];
    const [ly, hy] = [Math.min(y1, y2), Math.max(y1, y2)];
    for (const b of boxes) {
      if (hx > b.x - margin && lx < b.x + b.w + margin && hy > b.y - margin && ly < b.y + b.h + margin) return false;
    }
  }
  return true;
}

/** The path of one connection, orthogonal with rounded corners, around the
 * steps between its ends. Connections into the same step share the stretch
 * just before it, so several arriving read as one trunk; `lane` (one per
 * target) keeps detours to different steps apart. */
export function route(def: Definition, all: Record<string, Box>, edge: Edge, lane = 0): Route | null {
  const from = def.nodes.find((n) => n.id === edge.from);
  const to = def.nodes.find((n) => n.id === edge.to);
  if (!from || !to || !all[from.id] || !all[to.id]) return null;
  const s = outPort(def, all, from, edge.outcome);
  const t = inPort(all, to);
  if (edge.outcome === "enter" && isContainer(from.kind)) {
    return { d: roundPath([[s.x, s.y], [s.x, t.y], [t.x, t.y]]), end: t, back: false, enter: true };
  }
  const a = all[from.id];
  const label = { x: s.x + 8, y: s.y - 5, anchor: "start" as const };
  if (edge.from === edge.to) {
    const below = a.y + a.h + 12 + (lane % 4) * 6;
    const left = a.x - 14;
    return {
      d: roundPath([[s.x, s.y], [s.x + 14, s.y], [s.x + 14, below], [left, below], [left, t.y], [t.x, t.y]]),
      end: t, back: true, enter: false, label: { x: a.x + a.w / 2, y: below + 13, anchor: "middle" },
    };
  }
  const boxes = obstacles(def, all, from.id, to.id);
  const offset = (lane % 6) * 7;
  const out = s.x + 16;
  const into = t.x - 18;
  const tb = all[to.id];
  // A target that starts below the source is ahead in a wrapped band, not a return.
  const lower = !within(def, edge.from, edge.to) && tb.y > a.y + a.h;
  const back = within(def, edge.from, edge.to) || into <= out && !lower;
  /** Clear of everything above (-1) or below (1) the stretch between x1 and x2. */
  const beyond = (side: -1 | 1, x1: number, x2: number, y1: number, y2: number) => {
    const [lx, hx] = [Math.min(x1, x2) - 6, Math.max(x1, x2) + 6];
    let y = side < 0 ? Math.min(y1, y2) : Math.max(y1, y2);
    for (const b of boxes) {
      if (b.x + b.w < lx || b.x > hx) continue;
      if (side < 0 && b.y < y + 14 && b.y + b.h > Math.min(y1, y2) - 400) y = Math.min(y, b.y);
      if (side > 0 && b.y + b.h > y - 14 && b.y < Math.max(y1, y2) + 400) y = Math.max(y, b.y + b.h);
    }
    return side < 0 ? y - 16 - offset : y + 16 + offset;
  };
  /** The level for a detour from `out` across to `x2`: the shortest clear
   * one among the gaps beside the boxes in between, else `fallback`. */
  const channel = (x2: number, fallback: number, prefer?: (y: number) => boolean) => {
    const [lx, hx] = [Math.min(out, x2) - 6, Math.max(out, x2) + 6];
    const levels = new Set<number>([fallback]);
    for (const b of boxes) {
      if (b.x + b.w < lx || b.x > hx) continue;
      levels.add(b.y - 16 - offset);
      levels.add(b.y + b.h + 16 + offset);
    }
    let best = fallback;
    let cost = Infinity;
    for (const y of levels) {
      if (prefer && !prefer(y)) continue;
      const points: [number, number][] = [[out, s.y], [out, y], [x2, y], [x2, t.y]];
      if (!clear(points, boxes)) continue;
      const length = Math.abs(y - s.y) + Math.abs(y - t.y);
      if (length < cost) { best = y; cost = length; }
    }
    return best;
  };
  if (back) {
    // A return: over the steps between (or the shortest clear way), then
    // into its target.
    const b = all[to.id];
    const x2 = isContainer(to.kind) && within(def, from.id, to.id) ? t.x - 14 : into;
    let over = Math.min(a.y, b.y) - 14 - offset;
    for (let i = 0; i < 4; i++) {
      const points: [number, number][] = [[s.x, s.y], [out, s.y], [out, over], [x2, over], [x2, t.y], [t.x, t.y]];
      if (clear(points.slice(1, -1), boxes)) break;
      over = beyond(-1, x2, out, over, over);
    }
    over = channel(x2, over);
    return {
      d: roundPath([[s.x, s.y], [out, s.y], [out, over], [x2, over], [x2, t.y], [t.x, t.y]]),
      end: t, back: true, enter: false, label: { x: (out + x2) / 2, y: over - 4, anchor: "middle" },
    };
  }
  if (into <= out) {
    // Ahead in the next band: down into the gap below the source's band,
    // back left, then down into the target.
    let via = a.y + a.h + 16;
    const [lx, hx] = [Math.min(into, out) - 6, Math.max(into, out) + 6];
    for (const b of boxes) if (b.y + b.h <= tb.y && b.x + b.w > lx && b.x < hx) via = Math.max(via, b.y + b.h + 16);
    via = channel(into, Math.min(via + offset, tb.y - 8), (y) => y > a.y + a.h && y < tb.y);
    return {
      d: roundPath([[s.x, s.y], [out, s.y], [out, via], [into, via], [into, t.y], [t.x, t.y]]),
      end: t, back: false, enter: false, label,
    };
  }
  // Level and nothing between: a straight line.
  if (Math.abs(s.y - t.y) < 1 && clear([[s.x + 2, s.y], [t.x - 2, t.y]], boxes)) {
    return { d: `M${s.x} ${s.y} H${t.x}`, end: t, back: false, enter: false, label };
  }
  // One bend: along the source's level, then into the target's trunk; or out
  // of the source first, then along the target's level.
  for (const bend of [into, out, Math.round((out + into) / 2)]) {
    const points: [number, number][] = [[s.x, s.y], [bend, s.y], [bend, t.y], [t.x, t.y]];
    if (clear(points, boxes)) return { d: roundPath(points), end: t, back: false, enter: false, label };
  }
  // Around: below or above everything between, whichever is the shorter way.
  const under = beyond(1, out, into, s.y, t.y);
  const overTop = beyond(-1, out, into, s.y, t.y);
  const via = channel(into, Math.abs(under - s.y) + Math.abs(under - t.y) <= Math.abs(s.y - overTop) + Math.abs(t.y - overTop) ? under : overTop);
  return {
    d: roundPath([[s.x, s.y], [out, s.y], [out, via], [into, via], [into, t.y], [t.x, t.y]]),
    end: t, back: false, enter: false, label,
  };
}

/** Whether a new definition moves, adds or removes steps compared with the
 * old one, so the old positions no longer describe it. */
export function reshaped(before: Definition, after: Definition): boolean {
  if (before.nodes.length !== after.nodes.length) return true;
  return after.nodes.some((n) => {
    const old = before.nodes.find((o) => o.id === n.id);
    return !old || (old.parent || undefined) !== (n.parent || undefined);
  });
}

/** The topmost step under a point, frames last so a step inside one wins. */
export function hit(def: Definition, all: Record<string, Box>, point: Point): string | undefined {
  const inside = (b: Box) => point.x >= b.x && point.x <= b.x + b.w && point.y >= b.y && point.y <= b.y + b.h;
  const leaf = def.nodes.find((n) => !isContainer(n.kind) && all[n.id] && inside(all[n.id]));
  if (leaf) return leaf.id;
  const frames = def.nodes.filter((n) => isContainer(n.kind) && all[n.id] && inside(all[n.id]));
  // The innermost frame: the smallest that holds the point.
  frames.sort((a, b) => all[a.id].w * all[a.id].h - all[b.id].w * all[b.id].h);
  return frames[0]?.id;
}
