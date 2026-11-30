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
const GAP_X = 60;
const GAP_Y = 34;
/** A frame's inner padding and its header band. */
export const PAD = 20;
export const HEAD = 38;
export const FRAME_MIN_W = 240;
export const FRAME_MIN_H = 120;
const ORIGIN = 24;
/** The widest a band of steps runs before it wraps. */
const MAX_ROW = 1100;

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
 * columns: each step one column right of the latest step leading to it, in
 * the order a walk from the scope's entry meets them. Positions relative. */
function arrange(def: Definition, parent: string | undefined, depth: number): Arranged {
  const kids = children(def, parent);
  if (!kids.length || depth > 12) return { w: 0, h: 0, at: {} };
  const entry = parent ? target(def, parent, "enter") : kids.find((n) => n.kind.type === "start")?.id;
  const succ = new Map<string, string[]>();
  for (const edge of def.edges) {
    const a = inScope(def, edge.from, parent);
    const b = inScope(def, edge.to, parent);
    if (!a || !b || a === b || edge.outcome === "enter" && edge.from === parent) continue;
    succ.set(a, [...(succ.get(a) ?? []), b]);
  }
  const order: string[] = [];
  const walk = (first: string) => {
    const queue = [first];
    while (queue.length) {
      const id = queue.shift()!;
      if (order.includes(id)) continue;
      order.push(id);
      for (const next of succ.get(id) ?? []) if (!order.includes(next)) queue.push(next);
    }
  };
  const first = entry ? inScope(def, entry, parent) : undefined;
  if (first) walk(first);
  for (const kid of kids) if (!order.includes(kid.id)) walk(kid.id);
  // Finish steps go last, after everything that leads to them.
  const index = new Map(order.map((id, i) => [id, i]));
  const rank = new Map<string, number>();
  for (const id of order) {
    let r = 0;
    for (const [from, tos] of succ) if (tos.includes(id) && index.get(from)! < index.get(id)!) r = Math.max(r, (rank.get(from) ?? 0) + 1);
    rank.set(id, r);
  }
  const sizes = new Map<string, { w: number; h: number; inner?: Arranged }>();
  for (const kid of kids) {
    if (isContainer(kid.kind)) {
      const inner = arrange(def, kid.id, depth + 1);
      sizes.set(kid.id, { w: Math.max(FRAME_MIN_W, inner.w + 2 * PAD), h: Math.max(FRAME_MIN_H, inner.h + HEAD + PAD), inner });
    } else sizes.set(kid.id, nodeSize(kid));
  }
  const columns: string[][] = [];
  for (const id of order) (columns[rank.get(id)!] ??= []).push(id);
  // Columns run left to right in bands: a band wraps when it would pass
  // MAX_ROW wide, and a loop or list frame wider than a step starts a band of
  // its own, so a long chain reads in rows instead of one strip.
  const at: Record<string, Point> = {};
  let x = 0;
  let top = 0;
  let bandHeight = 0;
  let width = 0;
  const wide = (column: string[]) => column.some((id) => sizes.get(id)!.inner && sizes.get(id)!.w > NODE_W * 2);
  const wrap = () => { if (x > 0) { top += bandHeight + GAP_Y + 10; x = 0; bandHeight = 0; } };
  for (const column of columns.filter(Boolean)) {
    const columnWidth = Math.max(...column.map((id) => sizes.get(id)!.w));
    if (wide(column) || x + columnWidth > MAX_ROW) wrap();
    let y = top;
    for (const id of column) {
      const size = sizes.get(id)!;
      at[id] = { x, y };
      for (const [inner, point] of Object.entries(size.inner?.at ?? {})) at[inner] = { x: x + PAD + point.x, y: y + HEAD + point.y };
      y += size.h + GAP_Y;
    }
    bandHeight = Math.max(bandHeight, y - GAP_Y - top);
    width = Math.max(width, x + columnWidth);
    x += columnWidth + GAP_X;
    if (wide(column)) wrap();
  }
  return { w: width, h: top + bandHeight, at };
}

/** Default positions of every step, before any is moved by hand. */
export function autoLayout(def: Definition): Layout {
  const { at } = arrange(def, undefined, 0);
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

/** The path of one connection. `lane` separates returns that share a stretch. */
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
  if (edge.from === edge.to) {
    const below = a.y + a.h + 12 + lane * 6;
    const left = a.x - 14;
    return {
      d: roundPath([[s.x, s.y], [s.x + 14, s.y], [s.x + 14, below], [left, below], [left, t.y], [t.x, t.y]]),
      end: t, back: true, enter: false, label: { x: a.x + a.w / 2, y: below + 13, anchor: "middle" },
    };
  }
  const back = within(def, edge.from, edge.to) || t.x <= s.x + 12;
  if (back) {
    const b = all[to.id];
    const top = Math.min(a.y, isContainer(to.kind) ? b.y : b.y) - 14 - (lane % 5) * 7;
    const x1 = s.x + 14;
    const x2 = t.x - 14;
    return {
      d: roundPath([[s.x, s.y], [x1, s.y], [x1, top], [x2, top], [x2, t.y], [t.x, t.y]]),
      end: t, back: true, enter: false, label: { x: (x1 + x2) / 2, y: top - 4, anchor: "middle" },
    };
  }
  const dx = Math.max(36, (t.x - s.x) / 2);
  return {
    d: `M${s.x} ${s.y} C${s.x + dx} ${s.y}, ${t.x - dx} ${t.y}, ${t.x} ${t.y}`,
    end: t, back: false, enter: false, label: { x: s.x + 8, y: s.y - 5, anchor: "start" },
  };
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
