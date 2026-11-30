// The review a run waits for: what is under review (the request, the list
// item, the latest results before it) and one button per outcome. Every
// outcome after the first needs a reason; the verdict is bound to the visit.
import { For, Show, createSignal } from "solid-js";
import { tr } from "../../../i18n";
import { Icon } from "../../lib/icons";
import { TextArea } from "../../lib/TextField";
import { outcomesOf, within, type Definition, type WorkflowNode } from "../../../store/sessionWorkflow";
import type { RunView } from "../../../store/workflowStatus";
import { currentVisit, itemText } from "./marks";

/** A result's fields in one line each, at most a few. */
function facts(result: unknown): [string, string][] {
  if (!result || typeof result !== "object") return [];
  return Object.entries(result as Record<string, unknown>).slice(0, 8).map(([k, v]) => [k, typeof v === "string" ? v : JSON.stringify(v)]);
}

export function ReviewCard(props: { def: Definition; run: RunView; node: WorkflowNode; busy: boolean; inChat?: boolean; onDecide(outcome: string, result: unknown): void }) {
  const [reason, setReason] = createSignal("");
  const visit = () => currentVisit(props.run);
  const outcomes = () => outcomesOf(props.node.kind);
  const label = (id: string) => { const n = props.def.nodes.find((x) => x.id === id); return n ? n.label || n.id : id; };
  /** The newest reported visit before this one: what the reviewer judges. */
  const reviewed = () => [...props.run.visits].reverse().find((v) => v.visit.outcome && v.visit.visit < (visit()?.visit.visit ?? Infinity));
  const lists = () => Object.entries(props.run.lists ?? {}).filter(([id]) => within(props.def, props.node.id, id));
  return (
    <section class="wf-rv" classList={{ "wf-chat-review": !!props.inChat }} aria-label={tr("Review")}>
      <header><Icon name="user-check" size={15} /><span class="t">{tr("Your review")}</span><span class="grow" />
        <span class="dim">{tr("Visit %1", visit()?.visit.visit ?? 0)}</span></header>
      <h4>{props.node.label || props.node.id}</h4>
      <dl>
        <dt>{tr("Request")}</dt><dd>{props.run.request}</dd>
        <For each={lists()}>{([id, frame]) => <><dt>{label(id)}</dt><dd>{tr("item %1 of %2", frame.index ?? 0, frame.count ?? 0)}{": "}{itemText(frame.item)}</dd></>}</For>
        <Show when={reviewed()}>{(v) => <>
          <dt>{tr("Judges")}</dt><dd>{tr("%1 reported %2", label(v().visit.node), v().visit.outcome ?? "")}</dd>
          <For each={facts(v().visit.result)}>{([k, value]) => <><dt class="mono">{k}</dt><dd class="mono">{value.length > 160 ? `${value.slice(0, 159)}…` : value}</dd></>}</For>
        </>}</Show>
      </dl>
      <div class="reason">
        <label class="hint">{tr("Reason (required for every outcome but the first)")}</label>
        <TextArea class="field" value={reason()} placeholder={tr("Why this result should or should not go on…")} onInput={(e) => setReason(e.currentTarget.value)} />
      </div>
      <footer>
        <span class="hint">{tr("The decision is bound to this visit and recorded in CodeLore. A late verdict never moves a newer attempt.")}</span>
        <For each={[...outcomes()].reverse()}>{(o) => {
          const first = () => o === outcomes()[0];
          return <button class="btn" classList={{ primary: first() }} disabled={props.busy || !first() && !reason().trim()}
            title={first() || reason().trim() ? "" : tr("Give a reason first")}
            onClick={() => props.onDecide(o, { reason: reason().trim(), by: "person" })}>
            <Icon name={first() ? "check" : "rotate-ccw"} size={12} />{o}</button>;
        }}</For>
      </footer>
    </section>
  );
}
