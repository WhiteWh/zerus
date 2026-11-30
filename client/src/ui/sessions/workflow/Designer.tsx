// The designer: a conversation with this chat's own agent about the draft.
// A request goes to the agent as one guarded message with the selected steps;
// the agent answers with `hgs project workflow propose`, and its proposal is
// shown item by item here and as a diff on the canvas. Accepting changes the
// draft only; applying it to the session stays a separate step.
import { For, Show, createSignal } from "solid-js";
import { tr, trNoop } from "../../../i18n";
import { Icon } from "../../lib/icons";
import { TextArea } from "../../lib/TextField";
import type { Definition } from "../../../store/sessionWorkflow";
import type { DiffItem } from "../../../store/workflowDiff";
import { num, setSetting } from "../../../store/settings";

export interface ThreadItem {
  id: string; who: "person" | "agent"; at?: string; text: string; selection?: string[]; delivery?: string; request?: string;
  proposal?: { status: string; definition?: Definition | null; base?: Definition | null; problems?: { message: string; node?: string }[] } | null;
}

export interface ProposalView {
  item: ThreadItem;
  proposal: Definition;
  items: DiffItem[];
  chosen: Set<string>;
}

const HEIGHT_KEY = "client/workflowComposerHeight";
const MIN_HEIGHT = 40;

const SUGGESTIONS = [
  trNoop("Build a loop that measures, finds the slowest part, tries one fix at a time and asks for my review"),
  trNoop("Wrap the selected steps in a loop of at most 3 iterations"),
  trNoop("Add a review by me after the selected step"),
  trNoop("For each item the analysis lists, try a fix and measure it"),
];

export function Designer(props: {
  thread: ThreadItem[]; busy: boolean; waiting: boolean; empty: boolean; agentName: string;
  def: Definition; selection: string[]; view: ProposalView | null; showDiff: boolean;
  onSend(text: string): void; onToggle(key: string): void; onAccept(): void; onReject(): void; onRevise(): void; onShowDiff(on: boolean): void;
}) {
  const [text, setText] = createSignal("");
  let scroller!: HTMLDivElement;
  let root!: HTMLDivElement;
  // The composer's height: dragging the line above it shows live and is
  // stored when the pointer lets go; the conversation keeps some room.
  const [dragHeight, setDragHeight] = createSignal<number | undefined>();
  const most = () => Math.max(MIN_HEIGHT, Math.min(600, (root?.clientHeight ?? 600) - 200));
  const height = () => dragHeight() ?? Math.max(MIN_HEIGHT, Math.min(600, num(HEIGHT_KEY) || 56));
  const resize = (event: PointerEvent) => {
    if (event.button !== 0) return;
    event.preventDefault();
    const handle = event.currentTarget as HTMLElement;
    handle.setPointerCapture(event.pointerId);
    const start = event.clientY, from = height();
    const move = (e: PointerEvent) => setDragHeight(Math.max(MIN_HEIGHT, Math.min(most(), Math.round(from + start - e.clientY))));
    const up = () => {
      handle.removeEventListener("pointermove", move);
      handle.removeEventListener("pointerup", up);
      handle.removeEventListener("pointercancel", up);
      const next = dragHeight();
      if (next !== undefined && next !== from) void setSetting(HEIGHT_KEY, next).finally(() => setDragHeight(undefined));
      else setDragHeight(undefined);
    };
    handle.addEventListener("pointermove", move);
    handle.addEventListener("pointerup", up);
    handle.addEventListener("pointercancel", up);
  };
  const label = (def: Definition | null | undefined, id: string) => { const n = def?.nodes.find((x) => x.id === id); return n ? n.label || n.id : id; };
  const send = (value = text()) => {
    if (!value.trim() || props.busy) return;
    props.onSend(value.trim());
    setText("");
    queueMicrotask(() => scroller?.scrollTo({ top: scroller.scrollHeight }));
  };
  const describe = (item: DiffItem, view: ProposalView) => {
    const from = (def: Definition | null | undefined) => label(def, item.id);
    if (item.what === "node") {
      if (item.change === "add") return tr("New step “%1”", from(view.proposal));
      if (item.change === "rem") return tr("Remove step “%1”", from(props.def));
      return tr("Change step “%1”", from(view.proposal));
    }
    const to = view.proposal.edges.find((e) => e.from === item.id && e.outcome === item.outcome)?.to ?? "";
    const was = props.def.edges.find((e) => e.from === item.id && e.outcome === item.outcome)?.to ?? "";
    if (item.change === "add") return tr("“%1” on %2 goes to “%3”", from(view.proposal), item.outcome ?? "", label(view.proposal, to));
    if (item.change === "rem") return tr("Remove the route of “%1” on %2", from(props.def), item.outcome ?? "");
    return tr("“%1” on %2 goes to “%3” (was “%4”)", from(view.proposal), item.outcome ?? "", label(view.proposal, to), label(props.def, was));
  };
  const tag = (item: DiffItem) => item.conflict ? ["conf", tr("CONFLICT")] : item.change === "add" ? ["add", tr("NEW")] : item.change === "rem" ? ["rem", tr("REMOVED")] : ["chg", tr("CHANGED")];
  const status = (s: string) => s === "accepted" ? tr("Accepted") : s === "partly accepted" ? tr("Partly accepted") : s === "rejected" ? tr("Rejected") : s === "superseded" ? tr("Replaced by a newer proposal") : s;
  const conflicts = () => props.view?.items.filter((i) => i.conflict).length ?? 0;

  return (
    <div class="dz" ref={root}>
      <div class="dz-head">
        <div class="row"><Icon name="sparkles" size={16} /><b>{tr("Workflow designer")}</b><span class="grow" />
          <Show when={props.view}><span class="wf-pill t-wait">{tr("Needs your decision")}</span></Show></div>
        <div class="dz-chips">
          <span class="chip"><Icon name="bot" size={11} />{props.agentName}</span>
          <span class="chip"><Icon name="lock" size={11} />{tr("Proposes only")}</span>
          <span class="chip">{props.empty ? tr("No draft yet") : tr("Works on the draft")}</span>
        </div>
      </div>
      <div class="dz-scroll" ref={scroller}>
        <Show when={!props.thread.length}>
          <div class="dz-ag">{tr("Tell this chat's agent what the run should do, or select steps and ask for a change. It reads the draft and proposes a new one; you take all of it, part of it or none. Nothing runs until you apply it and turn it on.")}</div>
        </Show>
        <For each={props.thread}>{(item) => item.who === "person"
          ? <div class="dz-me">
              <Show when={item.selection?.length}><span class="sel"><Icon name="box-select" size={11} />{tr("Selection: %1", (item.selection ?? []).map((id) => label(props.def, id)).join(", "))}</span></Show>
              {item.text}
              <Show when={item.delivery && item.delivery !== "delivered"}>
                <span class="dlv" classList={{ bad: !item.delivery?.startsWith("reserved") }}>{item.delivery?.startsWith("refused") ? tr("Not sent: %1", item.delivery.replace(/^refused:\s*/, "")) : item.delivery?.startsWith("uncertain") ? tr("Delivery unknown: look at the chat before asking again") : tr("Sending…")}</span>
              </Show>
            </div>
          : <>
              <div class="dz-ag">{item.text}</div>
              <Show when={item.proposal}>{(p) => {
                const open = () => props.view?.item.id === item.id;
                return <div class="wf-prop" classList={{ conflict: open() && conflicts() > 0, closed: !open() }}>
                  <header><span class={`wf-dtag ${open() && conflicts() ? "conf" : "add"}`}>{open() && conflicts() ? tr("CONFLICT") : tr("PROPOSAL")}</span>
                    <b>{open() ? tr("%1 changes", props.view!.items.length) : status(p().status)}</b><span class="grow" />
                    <Show when={open()}><label class="check"><input type="checkbox" checked={props.showDiff} onChange={(e) => props.onShowDiff(e.currentTarget.checked)} />{tr("Show on the canvas")}</label></Show>
                  </header>
                  <Show when={(p().problems ?? []).length}>
                    <p class="why" style={{ color: "var(--z-color-danger)" }}>{tr("Problems in the proposal: %1", (p().problems ?? []).map((x) => x.message).join(" "))}</p>
                  </Show>
                  <Show when={open() && props.view}>{(view) => <>
                    <Show when={!view().items.length}><p class="why">{tr("The proposal is the same as the draft.")}</p></Show>
                    <div class="wf-pitems"><For each={view().items}>{(d) => {
                      const [cls, name] = tag(d);
                      return <label class="wf-pitem" classList={{ off: !view().chosen.has(d.key), conflict: d.conflict }}>
                        <input type="checkbox" checked={view().chosen.has(d.key)} onChange={() => props.onToggle(d.key)} />
                        <span class={`wf-dtag ${cls}`}>{name}</span><span>{describe(d, view())}{d.conflict ? ` ${tr("(you changed it too; checked takes the proposal, unchecked keeps yours)")}` : ""}</span>
                      </label>;
                    }}</For></div>
                    <footer>
                      <button class="btn small primary" disabled={props.busy || !view().chosen.size} onClick={props.onAccept}><Icon name="check" size={12} />
                        {view().chosen.size === view().items.length ? tr("Accept all") : tr("Accept %1 of %2", view().chosen.size, view().items.length)}</button>
                      <button class="btn small" disabled={props.busy} onClick={props.onReject}><Icon name="x" size={12} />{tr("Reject")}</button>
                      <button class="btn small ghost" disabled={props.busy} onClick={props.onRevise}>{tr("Ask to revise")}</button>
                      <span class="grow" /><span class="hint">{tr("Accepting changes the draft only.")}</span>
                    </footer>
                  </>}</Show>
                </div>;
              }}</Show>
            </>}</For>
        <Show when={props.waiting}><div class="dz-typing"><span class="typing"><i /><i /><i /></span>{tr("The agent is working on it…")}</div></Show>
      </div>
      <div class="dz-foot">
        <div class="dz-grip" classList={{ on: dragHeight() !== undefined }} onPointerDown={resize} title={tr("Drag to resize")} />
        <Show when={!props.thread.length && !text().trim()}>
          <div class="dz-sugg"><For each={SUGGESTIONS}>{(s) => <button onClick={() => setText(tr(s))}>{tr(s)}</button>}</For></div>
        </Show>
        <div class="dz-cmp">
          <TextArea style={{ height: `${height()}px` }} value={text()} placeholder={tr("Describe the workflow or a change…")} onInput={(e) => setText(e.currentTarget.value)}
            onKeyDown={(e) => {
              // As the chat's composer: Enter sends, Shift+Enter starts a new line; an
              // input method's Enter confirms its text instead.
              if (e.key !== "Enter" || e.shiftKey || e.isComposing || e.keyCode === 229) return;
              e.preventDefault();
              send();
            }} />
          <div class="row">
            <Show when={props.selection.length}><span class="chip"><Icon name="box-select" size={11} />{tr("Selection: %1 steps", props.selection.length)}</span></Show>
            <span class="grow" />
            <button class="btn small" disabled={props.busy || !text().trim()} onClick={() => send()}><Icon name="send" size={12} />{tr("Send")}</button>
          </div>
        </div>
      </div>
    </div>
  );
}
