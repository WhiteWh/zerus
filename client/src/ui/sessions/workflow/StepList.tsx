// The list view: every step in reading order (a loop or list, then its
// body), with its kind, what it runs and where each outcome goes.
import { For, Show } from "solid-js";
import { tr } from "../../../i18n";
import { Icon } from "../../lib/icons";
import { depth, ordered, outcomesOf, target, type Definition, type WorkflowNode } from "../../../store/sessionWorkflow";
import { KIND, PALETTE_ORDER, type PaletteKind } from "./kinds";
import type { Marks } from "./marks";

export function StepList(props: {
  def: Definition; marks: Marks; selection: string[]; readOnly: boolean;
  onSelect(ids: string[]): void; onAdd(kind: PaletteKind): void;
}) {
  const label = (id: string) => { const n = props.def.nodes.find((x) => x.id === id); return n ? n.label || n.id : id; };
  const what = (n: WorkflowNode) => {
    const k = n.kind;
    switch (k.type) {
      case "agent": return tr("role %1", k.role || "-");
      case "command": return k.command;
      case "review": return k.reviewer.type === "person" ? tr("The person") : tr("Role %1", k.reviewer.role);
      case "decision": return tr("%1 rules", k.rules.length);
      case "loop": return tr("at most %1", k.max_iterations);
      case "for_each": return `${k.input}.${k.field}`;
      default: return "";
    }
  };
  const state = (n: WorkflowNode) => {
    const m = props.marks.node[n.id] ?? [];
    if (m.includes("prob")) return <span class="tprob"><Icon name="triangle-alert" size={12} />{tr("Problem")}</span>;
    if (m.includes("current")) return <span class="tstate" style={{ color: "var(--z-color-status-working)" }}>{tr("Running")}</span>;
    if (m.includes("waiting")) return <span class="tstate" style={{ color: "var(--z-color-status-attention)" }}>{tr("Waiting")}</span>;
    if (m.includes("held")) return <span class="tstate" style={{ color: "var(--z-color-status-error)" }}>{tr("Held")}</span>;
    if (m.includes("visited")) return <span class="tstate muted">{tr("Visited")}</span>;
    return null;
  };
  return (
    <div class="wf-list">
      <Show when={!props.readOnly}>
        <div class="wf-list-pal">
          <For each={PALETTE_ORDER}>{(k) => <button class="btn small" onClick={() => props.onAdd(k)}><Icon name="plus" size={11} />{tr(KIND[k].label)}</button>}</For>
          <span class="hint">{tr("Adds after the selected step; inside it when a loop or list is selected.")}</span>
        </div>
      </Show>
      <div class="wf-tree" role="tree" aria-label={tr("Workflow steps")}>
        <div class="wf-tr hd"><span>{tr("Step")}</span><span>{tr("Type")}</span><span>{tr("Role or command")}</span><span>{tr("Routes")}</span><span>{tr("State")}</span></div>
        <For each={ordered(props.def)}>{(n) =>
          <div class={`wf-tr k-${n.kind.type}`} classList={{ sel: props.selection.includes(n.id), current: (props.marks.node[n.id] ?? []).some((c) => c === "current" || c === "waiting" || c === "held") }}
            role="treeitem" aria-level={depth(props.def, n) + 1} aria-selected={props.selection.includes(n.id)} tabIndex={0}
            onClick={(e) => props.onSelect(e.shiftKey ? [...props.selection, n.id] : [n.id])}
            onKeyDown={(e) => { if (e.key === "Enter" || e.key === " ") { e.preventDefault(); props.onSelect([n.id]); } }}>
            <span class="tname"><For each={Array.from({ length: depth(props.def, n) })}>{() => <i class="tind" />}</For>
              <span class="kico"><Icon name={KIND[n.kind.type].icon} size={14} /></span><b>{n.label || n.id}</b></span>
            <span class="tkind">{tr(KIND[n.kind.type].label)}</span>
            <span class="twhat" classList={{ mono: n.kind.type === "command" || n.kind.type === "for_each" }}>{what(n)}</span>
            <span class="troutes"><For each={outcomesOf(n.kind)}>{(o) => {
              const to = target(props.def, n.id, o);
              return to ? <span class="chip">{o}<Icon name="arrow-right" size={10} />{label(to)}</span> : <span class="chip open">{tr("%1: not routed", o)}</span>;
            }}</For></span>
            <span>{state(n)}</span>
          </div>}</For>
      </div>
    </div>
  );
}
