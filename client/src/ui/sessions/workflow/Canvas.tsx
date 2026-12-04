// The node canvas: steps as cards, loops and lists as frames around their
// body, connections from each outcome's port. Drag a step to move it (into or
// out of a frame), drag a frame's edge or corner to size it, drag from a port
// onto a step to connect, drag the background to pan, Ctrl+wheel to zoom,
// Shift+drag to select several.
import { For, Show, createEffect, createMemo, createSignal, on, onCleanup, onMount, type JSX } from "solid-js";
import { tr } from "../../../i18n";
import { Icon } from "../../lib/icons";
import { isContainer, outcomesOf, within, type Definition, type Edge, type WorkflowNode } from "../../../store/sessionWorkflow";
import { boxes as boxesOf, framesAround, hit, inPort, moveBy, outPort, resized, route, world, type Box, type Layout, type Point } from "../../../store/workflowLayout";
import { KIND, type PaletteKind } from "./kinds";
import { openOutcomes, type Marks } from "./marks";

export interface CanvasProps {
  def: Definition;
  layout: Layout;
  marks: Marks;
  selection: string[];
  readOnly: boolean;
  note?: JSX.Element;
  legend: { diff: boolean; run: boolean };
  /** A step to bring into view (changes when asked again). */
  reveal?: { id: string; at: number };
  onSelect(ids: string[]): void;
  /** A double click on a step: open it in the Inspector. */
  onOpen?(id: string): void;
  onLayout(layout: Layout): void;
  onParent(id: string, parent: string | undefined, layout: Layout): void;
  onConnect(from: string, outcome: string, to: string): void;
  onAdd(kind: PaletteKind, at: Point, parent: string | undefined): void;
  onDelete(): void;
}

interface View { s: number; tx: number; ty: number }
type Drag =
  | { kind: "pan"; x: number; y: number; view: View }
  /** `pinned`: the frames around the step keep their size while it is carried. */
  | { kind: "node"; id: string; x: number; y: number; moved: boolean; pinned: Layout }
  | { kind: "resize"; id: string; edges: string; x: number; y: number; start: Box; rect?: Box }
  | { kind: "port"; from: string; outcome: string; start: Point; at: Point }
  | { kind: "marquee"; start: Point; at: Point };

export const PALETTE_MIME = "application/x-zerus-workflow-step";
const EDGES = ["n", "s", "e", "w", "ne", "nw", "se", "sw"];
const pinnable = (n: WorkflowNode | undefined) => !!n && n.kind.type !== "start" && n.kind.type !== "finish";

export function Canvas(props: CanvasProps) {
  let host!: HTMLDivElement;
  const [view, setView] = createSignal<View>({ s: 1, tx: 0, ty: 0 });
  const [fitted, setFitted] = createSignal(false);
  const [drag, setDrag] = createSignal<Drag | null>(null);
  const [offset, setOffset] = createSignal<Point>({ x: 0, y: 0 });
  const [dropTarget, setDropTarget] = createSignal<string | undefined>();
  const [size, setSize] = createSignal({ w: 800, h: 500 });

  /** The layout while a step is dragged (it follows the pointer) or a frame
   * is sized. */
  const liveLayout = createMemo(() => {
    const d = drag();
    if (d?.kind === "resize" && d.rect) return { ...props.layout, [d.id]: d.rect };
    if (d?.kind !== "node" || !d.moved) return props.layout;
    const o = offset();
    return moveBy(props.def, boxesOf(props.def, props.layout), { ...props.layout, ...d.pinned }, d.id, o.x, o.y);
  });
  /** The step being carried does not stretch its frame, so it can leave it. */
  const loose = createMemo(() => { const d = drag(); return d?.kind === "node" && d.moved ? new Set([d.id]) : undefined; });
  const all = createMemo(() => {
    const shown = boxesOf(props.def, liveLayout(), loose());
    // A step a proposal removes keeps its old place.
    for (const node of props.marks.removedNodes) {
      const box = shown[node.id] ? undefined : boxesOf({ ...props.def, nodes: [...props.def.nodes, node] }, liveLayout())[node.id];
      if (box) shown[node.id] = box;
    }
    return shown;
  });
  const area = createMemo(() => world(all()));
  const frames = createMemo(() => props.def.nodes.filter((n) => isContainer(n.kind) && all()[n.id]).sort((a, b) => all()[b.id].w * all()[b.id].h - all()[a.id].w * all()[a.id].h));
  const leaves = createMemo(() => props.def.nodes.filter((n) => !isContainer(n.kind) && all()[n.id]));
  const shownDef = createMemo<Definition>(() => ({ ...props.def, nodes: [...props.def.nodes, ...props.marks.removedNodes.filter((n) => !props.def.nodes.some((m) => m.id === n.id))] }));

  const fit = () => {
    const a = area();
    const { w, h } = size();
    const s = Math.max(0.3, Math.min(1.2, Math.min((w - 40) / a.w, (h - 40) / a.h)));
    setView({ s, tx: (w - a.w * s) / 2 - a.x * s, ty: Math.max(12, (h - a.h * s) / 2) - a.y * s });
  };
  onMount(() => {
    const observer = new ResizeObserver(() => {
      setSize({ w: host.clientWidth, h: host.clientHeight });
      if (!fitted() && host.clientWidth > 0) { fit(); setFitted(true); }
    });
    observer.observe(host);
    onCleanup(() => observer.disconnect());
  });
  createEffect(on(() => props.reveal, (reveal) => {
    const box = reveal && all()[reveal.id];
    if (!box) return;
    const v = view();
    const { w, h } = size();
    const sx = box.x * v.s + v.tx, sy = box.y * v.s + v.ty;
    if (sx < 20 || sy < 20 || sx + box.w * v.s > w - 20 || sy + box.h * v.s > h - 20) {
      setView({ ...v, tx: w / 2 - (box.x + box.w / 2) * v.s, ty: h / 2 - (box.y + box.h / 2) * v.s });
    }
  }, { defer: true }));

  const toWorld = (event: { clientX: number; clientY: number }): Point => {
    const rect = host.getBoundingClientRect();
    const v = view();
    return { x: (event.clientX - rect.left - v.tx) / v.s, y: (event.clientY - rect.top - v.ty) / v.s };
  };
  const zoomAt = (factor: number, cx = size().w / 2, cy = size().h / 2) => {
    const v = view();
    const s = Math.max(0.25, Math.min(2.5, v.s * factor));
    setView({ s, tx: cx - ((cx - v.tx) / v.s) * s, ty: cy - ((cy - v.ty) / v.s) * s });
  };
  const onWheel = (event: WheelEvent) => {
    event.preventDefault();
    if (event.ctrlKey || event.metaKey) {
      const rect = host.getBoundingClientRect();
      zoomAt(event.deltaY < 0 ? 1.1 : 1 / 1.1, event.clientX - rect.left, event.clientY - rect.top);
    } else {
      const v = view();
      setView({ ...v, tx: v.tx - (event.shiftKey ? event.deltaY : event.deltaX), ty: v.ty - (event.shiftKey ? 0 : event.deltaY) });
    }
  };

  /** The innermost frame under the dragged step's centre, other than itself and its own body. */
  const frameUnder = (id: string, point: Point) => {
    const candidates = props.def.nodes.filter((n) => isContainer(n.kind) && n.id !== id && !within(props.def, n.id, id) && all()[n.id]);
    const inside = candidates.filter((n) => { const b = all()[n.id]; return point.x >= b.x && point.x <= b.x + b.w && point.y >= b.y && point.y <= b.y + b.h; });
    inside.sort((a, b) => all()[a.id].w * all()[a.id].h - all()[b.id].w * all()[b.id].h);
    return inside[0]?.id;
  };

  const down = (event: PointerEvent) => {
    if (event.button !== 0) return;
    const target = event.target as HTMLElement;
    // The overlays (mini-map, zoom, legend, notes) handle their own clicks.
    if (target.closest(".wf-mini, .wf-ctl, .wf-legend, .wf-canvas-note")) return;
    host.focus();
    const port = target.closest<HTMLElement>("[data-port]");
    const handle = target.closest<HTMLElement>("[data-resize]");
    const node = target.closest<HTMLElement>("[data-node]");
    const point = toWorld(event);
    if (port && !props.readOnly) {
      const [from, outcome] = [port.dataset.from!, port.dataset.port!];
      const n = props.def.nodes.find((x) => x.id === from);
      if (!n) return;
      setDrag({ kind: "port", from, outcome, start: outPort(props.def, all(), n, outcome), at: point });
    } else if (handle && !props.readOnly) {
      const id = handle.dataset.frame!;
      const box = all()[id];
      if (!box) return;
      if (!props.selection.includes(id)) props.onSelect([id]);
      setDrag({ kind: "resize", id, edges: handle.dataset.resize!, x: event.clientX, y: event.clientY, start: box });
    } else if (node) {
      const id = node.dataset.node!;
      const additive = event.shiftKey || event.ctrlKey || event.metaKey;
      if (additive) props.onSelect(props.selection.includes(id) ? props.selection.filter((x) => x !== id) : [...props.selection, id]);
      else if (!props.selection.includes(id)) props.onSelect([id]);
      if (!props.readOnly && !additive) setDrag({ kind: "node", id, x: event.clientX, y: event.clientY, moved: false, pinned: {} });
    } else if (event.shiftKey) {
      setDrag({ kind: "marquee", start: point, at: point });
    } else {
      setDrag({ kind: "pan", x: event.clientX, y: event.clientY, view: view() });
    }
    host.setPointerCapture(event.pointerId);
  };
  const move = (event: PointerEvent) => {
    const d = drag();
    if (!d) return;
    if (d.kind === "pan") setView({ ...d.view, tx: d.view.tx + event.clientX - d.x, ty: d.view.ty + event.clientY - d.y });
    else if (d.kind === "node") {
      const dx = (event.clientX - d.x) / view().s, dy = (event.clientY - d.y) / view().s;
      if (!d.moved && Math.hypot(dx, dy) < 4) return;
      if (!d.moved) {
        const before = boxesOf(props.def, props.layout);
        const pinned: Layout = {};
        for (const frame of framesAround(props.def, d.id)) if (before[frame]) pinned[frame] = { ...before[frame] };
        setDrag({ ...d, moved: true, pinned });
      }
      setOffset({ x: dx, y: dy });
      const box = all()[d.id];
      const node = props.def.nodes.find((n) => n.id === d.id);
      setDropTarget(box && pinnable(node) ? frameUnder(d.id, { x: box.x + box.w / 2, y: box.y + box.h / 2 }) : undefined);
    } else if (d.kind === "resize") {
      setDrag({ ...d, rect: resized(d.start, d.edges, (event.clientX - d.x) / view().s, (event.clientY - d.y) / view().s) });
    } else if (d.kind === "port") {
      const at = toWorld(event);
      setDrag({ ...d, at });
      setDropTarget(hit(props.def, all(), at));
    } else setDrag({ ...d, at: toWorld(event) });
  };
  const up = (event: PointerEvent) => {
    const d = drag();
    const target = dropTarget();
    setDrag(null);
    setDropTarget(undefined);
    if (host.hasPointerCapture(event.pointerId)) host.releasePointerCapture(event.pointerId);
    if (!d) return;
    if (d.kind === "pan" && Math.hypot(event.clientX - d.x, event.clientY - d.y) < 3) props.onSelect([]);
    if (d.kind === "node" && d.moved) {
      const o = offset();
      setOffset({ x: 0, y: 0 });
      const node = props.def.nodes.find((n) => n.id === d.id);
      // The frame under the step when it was let go holds it; none means the
      // top level. A frame it leaves keeps the size it had.
      const parent = pinnable(node) ? target : node?.parent;
      const leaving = !!node && (parent || undefined) !== (node.parent || undefined);
      const layout = moveBy(props.def, boxesOf(props.def, props.layout), leaving ? { ...props.layout, ...d.pinned } : props.layout, d.id, o.x, o.y);
      if (leaving) props.onParent(d.id, parent, layout);
      else props.onLayout(layout);
    }
    if (d.kind === "resize" && d.rect) {
      const box = boxesOf(props.def, { ...props.layout, [d.id]: d.rect })[d.id];
      if (box) props.onLayout({ ...props.layout, [d.id]: { x: box.x, y: box.y, w: box.w, h: box.h } });
    }
    if (d.kind === "port") {
      const to = hit(props.def, all(), toWorld(event));
      if (to && !(to === d.from && d.outcome === "enter")) props.onConnect(d.from, d.outcome, to);
    }
    if (d.kind === "marquee") {
      const [x1, x2] = [Math.min(d.start.x, d.at.x), Math.max(d.start.x, d.at.x)];
      const [y1, y2] = [Math.min(d.start.y, d.at.y), Math.max(d.start.y, d.at.y)];
      props.onSelect(leaves().filter((n) => { const b = all()[n.id]; return b.x >= x1 && b.y >= y1 && b.x + b.w <= x2 && b.y + b.h <= y2; }).map((n) => n.id));
    }
  };
  const key = (event: KeyboardEvent) => {
    if ((event.key === "Delete" || event.key === "Backspace") && !props.readOnly && props.selection.length) { event.preventDefault(); props.onDelete(); }
    if (event.key === "Escape") props.onSelect([]);
  };
  const dragOver = (event: DragEvent) => {
    if (props.readOnly || !event.dataTransfer?.types.includes(PALETTE_MIME)) return;
    event.preventDefault();
    event.dataTransfer.dropEffect = "copy";
    setDropTarget(frameUnder("", toWorld(event)));
  };
  const drop = (event: DragEvent) => {
    const kind = event.dataTransfer?.getData(PALETTE_MIME) as PaletteKind | undefined;
    setDropTarget(undefined);
    if (!kind || props.readOnly) return;
    event.preventDefault();
    const at = toWorld(event);
    props.onAdd(kind, { x: Math.round(at.x - 80), y: Math.round(at.y - 28) }, kind === "finish" ? undefined : frameUnder("", at));
  };

  const edges = createMemo(() => {
    const lanes = new Map<string, number>();
    const list: { edge: Edge; cls: string[] }[] = props.def.edges.map((edge) => ({ edge, cls: [...(props.marks.edge[`${edge.from}|${edge.outcome}`] ?? [])] }));
    for (const edge of props.marks.removedEdges) list.push({ edge, cls: ["d-rem"] });
    return list.map(({ edge, cls }) => {
      // One lane per target: connections into the same step share their detour.
      const r = route(shownDef(), all(), edge, (() => { const n = lanes.get(edge.to) ?? lanes.size; lanes.set(edge.to, n); return n; })());
      if (!r) return null;
      const classes = [...cls];
      if (r.back) classes.push("back");
      if (r.enter) classes.push("enter");
      if (props.marks.fade && !classes.some((c) => c === "walked" || c === "live")) classes.push("faded");
      return { edge, r, cls: classes.join(" ") };
    }).filter(Boolean) as { edge: Edge; r: NonNullable<ReturnType<typeof route>>; cls: string }[];
  });
  const stubs = createMemo(() => props.def.nodes.flatMap((n) => openOutcomes(props.def, n).filter((o) => all()[n.id]).map((o) => ({ p: outPort(props.def, all(), n, o), outcome: o }))));

  const port = (n: WorkflowNode, outcome: string, box: Box) => {
    const p = outPort(props.def, all(), n, outcome);
    const open = !props.def.edges.some((e) => e.from === n.id && e.outcome === outcome);
    return <i classList={{ "wfn-port": true, open, enter: outcome === "enter" && isContainer(n.kind) }} data-port={outcome} data-from={n.id}
      style={outcome === "enter" && isContainer(n.kind) ? {} : { top: `${p.y - box.y}px` }} title={open ? tr("%1: not routed", outcome) : outcome} />;
  };
  const badges = (id: string) => <Show when={props.marks.badges[id]?.length}>
    <span class="wfn-badges"><For each={props.marks.badges[id]}>{(b) => <span class={`wfn-badge ${b.cls}`}><Show when={b.icon}>{(i) => <Icon name={i()} size={10} />}</Show>{b.text}</span>}</For></span>
  </Show>;

  const nodeSub = (n: WorkflowNode) => {
    const k = n.kind;
    switch (k.type) {
      case "agent": return <><span class="kico"><Icon name="bot" size={12} /></span><span>{tr("role %1", k.role || "-")}</span></>;
      case "command": return <><span class="kico"><Icon name="square-terminal" size={12} /></span><span class="mono">{k.command || tr("No command yet")}</span></>;
      case "review": return <><span class="kico"><Icon name="user-check" size={12} /></span><span>{k.reviewer.type === "person" ? tr("The person") : tr("Role %1", k.reviewer.role)}</span></>;
      case "decision": return <><span class="kico"><Icon name="split" size={12} /></span><span>{tr("%1 rules", k.rules.length)}</span></>;
      case "start": return <span>{tr("Run request")}</span>;
      case "finish": return <span>{tr("Result and evidence")}</span>;
      default: return null;
    }
  };

  const viewBox = createMemo(() => {
    const a = area();
    const v = view();
    const { w, h } = size();
    return { x: -v.tx / v.s, y: -v.ty / v.s, w: w / v.s, h: h / v.s, a };
  });
  const miniJump = (event: MouseEvent) => {
    const svg = event.currentTarget as SVGSVGElement;
    const rect = svg.getBoundingClientRect();
    const a = area();
    const scale = Math.min(rect.width / a.w, rect.height / a.h);
    const ox = (rect.width - a.w * scale) / 2, oy = (rect.height - a.h * scale) / 2;
    const wx = a.x + (event.clientX - rect.left - ox) / scale, wy = a.y + (event.clientY - rect.top - oy) / scale;
    const v = view();
    setView({ ...v, tx: size().w / 2 - wx * v.s, ty: size().h / 2 - wy * v.s });
  };

  return (
    <div ref={host} class="wf-canvas" classList={{ panning: drag()?.kind === "pan", connecting: drag()?.kind === "port", sizing: drag()?.kind === "resize", carrying: drag()?.kind === "node" && (drag() as { moved: boolean }).moved }} tabIndex={0} role="application" aria-label={tr("Workflow canvas")}
      onPointerDown={down} onPointerMove={move} onPointerUp={up} onPointerCancel={up} onWheel={onWheel} onKeyDown={key} onDragOver={dragOver} onDrop={drop}
      onDragLeave={() => setDropTarget(undefined)}>
      <div class="wf-world" style={{ transform: `translate(${view().tx}px, ${view().ty}px) scale(${view().s})` }}>
        <For each={frames()}>{(n) => {
          const box = () => all()[n.id];
          const k = n.kind;
          const limit = () => k.type === "loop" ? tr("at most %1", k.max_iterations) : k.type === "for_each" ? tr("at most %1 items", k.max_items) : "";
          return <div class={`wff k-${k.type} ${(props.marks.node[n.id] ?? []).join(" ")}`} classList={{ sel: props.selection.includes(n.id), drop: dropTarget() === n.id }}
            data-node={n.id} style={{ left: `${box().x}px`, top: `${box().y}px`, width: `${box().w}px`, height: `${box().h}px` }}>
            <i class="wfn-in" style={{ top: "19px" }} />
            <div class="wff-h"><span class="kico"><Icon name={KIND[k.type].icon} size={14} /></span><b>{n.label || n.id}</b>
              <span class="chip">{limit()}</span>
              <Show when={k.type === "for_each" && k}>{(f) => <span class="chip mono">{`${f().input || "?"}.${f().field || "?"}`}</span>}</Show>
              <Show when={k.type === "loop" && k}>{(l) => <span class="chip">{l().on_exhausted === "exit" ? tr("when exhausted: leave") : tr("when exhausted: ask the person")}</span>}</Show>
              <Show when={props.marks.frame[n.id]?.iter}><span class="chip iter">{props.marks.frame[n.id]!.iter}</span></Show>
              <Show when={props.marks.frame[n.id]?.item}><span class="chip item">{props.marks.frame[n.id]!.item}</span></Show>
            </div>
            <Show when={!props.readOnly}><For each={EDGES}>{(e) => <i class={`wff-rs ${e}`} data-resize={e} data-frame={n.id} />}</For></Show>
            <For each={outcomesOf(k)}>{(o) => port(n, o, box())}</For>
            {badges(n.id)}
          </div>;
        }}</For>
        <svg width={Math.max(1, area().x + area().w)} height={Math.max(1, area().y + area().h)}>
          <For each={edges()}>{(e) => <path class={`wfe ${e.cls}`} d={e.r.d} />}</For>
          <For each={edges()}>{(e) => {
            const { x, y } = e.r.end;
            return <path class={`wfah ${e.cls}`} d={`M${x - 0.5} ${y} L${x - 8} ${y - 4} L${x - 8} ${y + 4} Z`} />;
          }}</For>
          <For each={edges().filter((e) => !e.r.enter && e.r.label)}>{(e) =>
            <text class={`wfel ${e.cls}`} x={e.r.label!.x} y={e.r.label!.y} text-anchor={e.r.label!.anchor}>{e.edge.outcome === "next" ? "" : e.edge.outcome}</text>}</For>
          <For each={stubs()}>{(s) => <>
            <path class="wfe open" d={`M${s.p.x + 6} ${s.p.y} H${s.p.x + 30}`} />
            <text class="wfel open" x={s.p.x + 34} y={s.p.y + 4}>{tr("%1: not routed", s.outcome)}</text>
          </>}</For>
          <Show when={drag()?.kind === "port"}>{(_) => {
            // The connection being drawn follows the pointer and snaps to the
            // step it would connect to.
            const line = createMemo(() => {
              const p = drag();
              if (p?.kind !== "port") return undefined;
              const over = dropTarget();
              const n = over ? props.def.nodes.find((x) => x.id === over) : undefined;
              const end = n && all()[n.id] ? inPort(all(), n) : p.at;
              const bend = Math.max(40, Math.abs(end.x - p.start.x) / 2);
              return { end, d: `M${p.start.x} ${p.start.y} C${p.start.x + bend} ${p.start.y}, ${end.x - bend} ${end.y}, ${end.x} ${end.y}` };
            });
            return <Show when={line()}>{(l) => <>
              <path class="wfe draft" d={l().d} />
              <circle class="wf-draft-end" classList={{ on: !!dropTarget() }} cx={l().end.x} cy={l().end.y} r="4.5" />
            </>}</Show>;
          }}</Show>
        </svg>
        <Show when={drag()?.kind === "marquee"}>{(_) => {
          const m = () => drag() as Extract<Drag, { kind: "marquee" }> | null;
          return <Show when={m()?.kind === "marquee" && m()}>{(r) =>
            <div class="wf-marquee" style={{ left: `${Math.min(r().start.x, r().at.x)}px`, top: `${Math.min(r().start.y, r().at.y)}px`, width: `${Math.abs(r().at.x - r().start.x)}px`, height: `${Math.abs(r().at.y - r().start.y)}px` }} />}</Show>;
        }}</Show>
        <For each={[...leaves(), ...props.marks.removedNodes.filter((n) => !isContainer(n.kind))]}>{(n) => {
          const box = () => all()[n.id];
          const removed = () => props.marks.removedNodes.includes(n);
          return <Show when={box()}><div class={`wfn k-${n.kind.type} ${(props.marks.node[n.id] ?? []).join(" ")}`}
            classList={{ sel: props.selection.includes(n.id), drop: dropTarget() === n.id && drag()?.kind === "port", "d-rem": removed() }}
            data-node={removed() ? undefined : n.id} style={{ left: `${box().x}px`, top: `${box().y}px`, width: `${box().w}px`, height: `${box().h}px` }}
            title={n.label || n.id} onDblClick={() => { if (!removed()) props.onOpen?.(n.id); }}>
            <Show when={n.kind.type !== "start"}><i class="wfn-in" /></Show>
            <div class="wfn-h"><b>{n.label || n.id}</b></div>
            <div class="wfn-sub">{nodeSub(n)}</div>
            <For each={outcomesOf(n.kind)}>{(o) => port(n, o, box())}</For>
            {badges(n.id)}
            <Show when={props.marks.below[n.id]}>{(b) =>
              <span class={`wfn-wait ${b().cls}`}><Show when={b().icon} fallback={<span class="typing"><i /><i /><i /></span>}>{(i) => <Icon name={i()} size={11} />}</Show>{b().text}</span>}</Show>
          </div></Show>;
        }}</For>
      </div>
      {props.note}
      <div class="wf-mini" title={tr("Mini-map: click to move the view")}>
        <svg viewBox={`${area().x} ${area().y} ${area().w} ${area().h}`} preserveAspectRatio="xMidYMid meet" onClick={miniJump}>
          <For each={frames()}>{(n) => { const b = all()[n.id]; return <rect class="mf" x={b.x} y={b.y} width={b.w} height={b.h} rx="10" />; }}</For>
          <For each={leaves()}>{(n) => {
            const b = all()[n.id];
            const cls = () => { const m = props.marks.node[n.id] ?? []; return m.includes("prob") ? "mn prob" : m.includes("current") ? "mn cur" : m.includes("waiting") || m.includes("held") ? "mn wait" : "mn"; };
            return <rect class={cls()} x={b.x} y={b.y} width={b.w} height={b.h} rx="6" />;
          }}</For>
          <rect class="mv" x={viewBox().x} y={viewBox().y} width={viewBox().w} height={viewBox().h} rx="8" />
        </svg>
      </div>
      <div class="wf-legend">
        <span><i style={{ "--c": "var(--z-color-text-3)" }} />{tr("route")}</span>
        <span><i class="dash" style={{ "--c": "var(--z-list-frame-background)" }} />{tr("loop back")}</span>
        <Show when={props.legend.diff}>
          <span><i style={{ "--c": "var(--z-color-accent)" }} />{tr("new")}</span>
          <span><i style={{ "--c": "var(--z-color-warn)" }} />{tr("changed")}</span>
          <span><i class="dash" style={{ "--c": "var(--z-color-danger)" }} />{tr("removed")}</span>
        </Show>
        <Show when={props.legend.run}><span><i style={{ "--c": "var(--z-color-accent-muted)" }} />{tr("walked")}</span></Show>
      </div>
      <div class="wf-ctl" onPointerDown={(e) => e.stopPropagation()}>
        <button class="icon-btn small" title={tr("Zoom out")} onClick={() => zoomAt(1 / 1.2)}><Icon name="minus" size={13} /></button>
        <span class="zoom">{`${Math.round(view().s * 100)}%`}</span>
        <button class="icon-btn small" title={tr("Zoom in")} onClick={() => zoomAt(1.2)}><Icon name="plus" size={13} /></button>
        <button class="btn small ghost" onClick={fit}>{tr("Fit")}</button>
      </div>
    </div>
  );
}
