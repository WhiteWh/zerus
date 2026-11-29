// Session Workflow tab (docs/superpowers/plans/2026-11-28-session-workflow.md,
// milestone 1): draw the selected chat's workflow from a palette, edit a
// step in the inspector, preview a return path without effects, apply it
// (execution off), turn it on, start a run and report the waiting step.
// hgs validates, moves the run and keeps the journal in CodeLore; every
// write names the heads it read and a refusal reads again.
import { For, Match, Show, Switch, createEffect, createSignal, on, onCleanup } from "solid-js";
import { tr, trNoop } from "../../i18n";
import * as bridge from "../../bridge";
import { trText } from "../../text";
import type { Session } from "./types";
import {
  PALETTE, addNode, depth, emptyDefinition, measurementLoop, ordered, outcomesOf, removeNode, setEdge, splitList, target, updateNode, waits,
  type Definition, type KindName, type Next, type NodeKind, type PreviewStep, type Problem, type WorkflowNode,
} from "../../store/sessionWorkflow";
import { TextArea, TextInput } from "../lib/TextField";
import "../styles/session-workflow.css";

interface Attachment { revision: number; enabled: boolean; heads: string[] }
interface Visit { key: string; visit: { visit: number; node: string; outcome?: string; result?: unknown; record?: string; attempt?: string; delivery?: string } }
interface RunView { id: string; request: string; revision: number; next: Next; iterations: Record<string, number>; heads: string[]; visits: Visit[]; visit_total: number }

const KIND_LABEL: Record<KindName, string> = {
  start: trNoop("Start"), finish: trNoop("Finish"), agent: trNoop("Agent"), command: trNoop("Command"),
  decision: trNoop("Decision"), review: trNoop("Review"), loop: trNoop("Loop"),
};

class Uncertain extends Error {}

export function WorkflowTab(props: { session: Session }) {
  const [def, setDef] = createSignal<Definition>(emptyDefinition());
  const [draftHeads, setDraftHeads] = createSignal<string[]>([]);
  const [dirty, setDirty] = createSignal(false);
  const [problems, setProblems] = createSignal<Problem[]>([]);
  const [attachment, setAttachment] = createSignal<Attachment | null>(null);
  const [run, setRun] = createSignal<RunView | null>(null);
  const [selectedNode, setSelectedNode] = createSignal("");
  const [message, setMessage] = createSignal("");
  const [busy, setBusy] = createSignal(false);
  const [request, setRequest] = createSignal("");
  const [outcome, setOutcome] = createSignal("");
  const [result, setResult] = createSignal("{}");
  const [samples, setSamples] = createSignal("[]");
  const [preview, setPreview] = createSignal<PreviewStep[] | null>(null);
  const [store, setStore] = createSignal("");

  const call = async (op: string, input: Record<string, unknown> = {}) => {
    const reply = await bridge.sessionWorkflow({ session: props.session.name, project: props.session.project, op, input });
    if (reply.outcome === "done") return reply.reply;
    if (reply.outcome === "uncertain") throw new Uncertain(trText(reply.detail));
    throw new Error(trText(reply.detail));
  };

  const load = async () => {
    const [shown, draft] = await Promise.all([call("show"), call("draft-get")]);
    setAttachment((shown.attachment as Attachment | null) ?? null);
    setRun((shown.run as RunView | null) ?? null);
    setStore(typeof shown.store === "string" ? shown.store : "");
    const saved = draft.definition as Definition | null;
    setDef(saved ?? emptyDefinition());
    setDraftHeads((draft.heads as string[]) ?? []);
    setDirty(false);
    setPreview(null);
  };

  /** One guarded action; a refusal or an uncertain write reads the tab again. */
  const act = async (work: () => Promise<string | void>) => {
    if (busy()) return;
    setBusy(true);
    try {
      const done = await work();
      setMessage(done ?? "");
    } catch (error) {
      const text = error instanceof Error ? error.message : String(error);
      setMessage(error instanceof Uncertain ? tr("The change may have been saved: %1. Reading the workflow again.", text) : text);
      await load().catch(() => {});
    } finally {
      setBusy(false);
    }
  };

  createEffect(on(() => props.session.key, () => { setSelectedNode(""); setMessage(""); void act(load); }));

  // Validation runs in hgs as the draft changes.
  let timer: ReturnType<typeof setTimeout> | undefined;
  createEffect(on(def, (current) => {
    clearTimeout(timer);
    timer = setTimeout(() => {
      call("validate", { definition: current }).then((reply) => setProblems((reply.problems as Problem[]) ?? [])).catch(() => {});
    }, 300);
  }));
  onCleanup(() => clearTimeout(timer));

  const edit = (next: Definition) => { setDef(next); setDirty(true); setPreview(null); };
  const node = () => def().nodes.find((n) => n.id === selectedNode());
  const loops = () => def().nodes.filter((n) => n.kind.type === "loop" && n.id !== selectedNode());
  const problemsAt = (id: string) => problems().filter((p) => p.node === id);
  const waitingAt = () => { const next = run()?.next; return next?.next === "wait" ? next.node : ""; };
  const waitingNode = () => def().nodes.find((n) => n.id === waitingAt());
  const runActive = () => !!run() && run()!.next.next !== "finished";

  const save = () => act(async () => {
    const reply = await call("draft-save", { definition: def(), heads: draftHeads() });
    setDraftHeads(reply.heads as string[]);
    setProblems((reply.problems as Problem[]) ?? []);
    setDirty(false);
    return tr("Draft saved.");
  });
  const apply = () => act(async () => {
    const reply = await call("apply", { draft_heads: draftHeads() });
    if (Array.isArray(reply.problems) && reply.problems.length) {
      setProblems(reply.problems as Problem[]);
      return tr("Fix the problems before applying.");
    }
    await load();
    return tr("Applied as revision %1 with execution off.", String(reply.revision));
  });
  const enable = (enabled: boolean) => act(async () => {
    await call("enable", { enabled, heads: attachment()?.heads ?? [] });
    await load();
  });
  const start = () => act(async () => {
    await call("start", { request: request(), heads: attachment()?.heads ?? [] });
    setRequest("");
    await load();
    return tr("Run started.");
  });
  const report = () => act(async () => {
    let parsed: unknown;
    try { parsed = JSON.parse(result() || "{}"); } catch { return tr("The result is not JSON."); }
    const reply = await call("report", { run: run()!.id, node: waitingAt(), outcome: outcome(), result: parsed, heads: run()!.heads });
    setResult("{}");
    setOutcome("");
    await load();
    return typeof reply.note === "string" && reply.note ? reply.note : reply.record ? tr("Recorded in CodeLore as %1.", String(reply.record)) : undefined;
  });
  /** Runs the waiting command, or delivers the waiting agent step to this chat. */
  const execute = () => act(async () => {
    const reply = await call("execute", { run: run()!.id, heads: run()!.heads });
    await load();
    if (typeof reply.delivery === "string") return reply.delivery === "delivered" ? tr("Sent to the agent; it reports the outcome.") : tr("Not sent: %1", reply.delivery);
    return tr("The command reported %1.", String(reply.outcome));
  });
  const rebase = () => act(async () => {
    const reply = await call("rebase", { run: run()!.id, heads: run()!.heads });
    await load();
    return tr("The run goes on with revision %1.", String(reply.revision));
  });
  const behind = () => runActive() && (attachment()?.revision ?? 0) > (run()?.revision ?? 0);
  const currentVisit = () => run()?.visits.find((v) => v.visit.node === waitingAt() && !v.visit.outcome);
  const canExecute = () => {
    const kind = waitingNode()?.kind.type;
    const delivery = currentVisit()?.visit.delivery ?? "";
    return !!attachment()?.enabled && (kind === "agent" || kind === "command") && (!delivery || delivery.startsWith("refused"));
  };
  const runPreview = () => act(async () => {
    let parsed: unknown;
    try { parsed = JSON.parse(samples() || "[]"); } catch { return tr("The samples are not JSON."); }
    const reply = await call("preview", { definition: def(), samples: parsed });
    if (Array.isArray(reply.problems)) { setProblems(reply.problems as Problem[]); setPreview(null); return tr("Fix the problems before previewing."); }
    setPreview((reply.steps as PreviewStep[]) ?? []);
  });

  const nextText = (next: Next) => next.next === "wait" ? tr("Waiting at %1 (visit %2)", next.node, String(next.visit))
    : next.next === "ask_person" ? tr("Loop %1 needs you: %2", next.node, next.reason) : tr("Finished at %1", next.node);

  const setKind = (change: (kind: NodeKind) => NodeKind) => edit(updateNode(def(), selectedNode(), (n) => ({ ...n, kind: change(n.kind) })));

  return (
    <div class="wf">
      <div class="wf-bar">
        <span class="wf-state">
          <Show when={attachment()} fallback={tr("No workflow is attached to this chat.")}>{(a) =>
            a().enabled ? tr("Revision %1 attached, execution on", String(a().revision)) : tr("Revision %1 attached, execution off", String(a().revision))}</Show>
          <Show when={dirty()}>{" "}{tr("(unsaved changes)")}</Show>
        </span>
        <button class="btn small" disabled={busy()} onClick={() => edit(measurementLoop())}>{tr("Measurement loop template")}</button>
        <button class="btn small" disabled={busy() || !dirty()} onClick={() => void save()}>{tr("Save draft")}</button>
        <button class="btn small" disabled={busy() || dirty() || !draftHeads().length || problems().length > 0} onClick={() => void apply()}>{tr("Apply")}</button>
        <Show when={attachment()}>{(a) =>
          <button class="btn small" disabled={busy()} onClick={() => void enable(!a().enabled)}>{a().enabled ? tr("Turn off") : tr("Turn on")}</button>}</Show>
        <button class="btn small" disabled={busy()} onClick={() => void act(load)}>{tr("Reload")}</button>
      </div>
      <Show when={store()}><p class="wf-note" title={store()}>{tr("Journal in CodeLore store %1", store())}</p></Show>
      <Show when={message()}><div class="notice">{message()}</div></Show>

      <div class="wf-main">
        <section class="wf-card">
          <h3>{tr("Steps")}</h3>
          <div class="wf-palette">
            <For each={PALETTE}>{(kind) =>
              <button class="btn small" title={tr("Add a step")} onClick={() => {
                const parent = node()?.kind.type === "loop" ? node()!.id : node()?.parent;
                const [next, id] = addNode(def(), kind, parent);
                edit(next);
                setSelectedNode(id);
              }}>{"+ "}{tr(KIND_LABEL[kind])}</button>}</For>
          </div>
          <ul class="wf-nodes">
            <For each={ordered(def())}>{(n: WorkflowNode) =>
              <li class="wf-node" classList={{ selected: n.id === selectedNode(), current: n.id === waitingAt() }}
                style={{ "padding-left": `${6 + depth(def(), n) * 16}px` }} onClick={() => setSelectedNode(n.id)}>
                <span>{n.label || n.id}</span>
                <span class="wf-kind">{tr(KIND_LABEL[n.kind.type])}</span>
                <Show when={problemsAt(n.id).length}><span class="wf-problem">{problemsAt(n.id)[0].message}</span></Show>
              </li>}</For>
          </ul>
          <Show when={problems().some((p) => !p.node)}>
            <ul class="wf-problems"><For each={problems().filter((p) => !p.node)}>{(p) => <li>{p.message}</li>}</For></ul>
          </Show>
        </section>

        <section class="wf-card">
          <Show when={node()} fallback={<p class="wf-note">{tr("Select a step to edit it.")}</p>}>{(n) =>
            <>
              <h3>{tr(KIND_LABEL[n().kind.type])}{": "}<code>{n().id}</code></h3>
              <div class="wf-fields">
                <label>{tr("Label")}</label>
                <TextInput value={n().label} onChange={(e) => edit(updateNode(def(), n().id, (x) => ({ ...x, label: e.currentTarget.value })))} />
                <Show when={n().kind.type !== "start"}>
                  <label>{tr("Inside loop")}</label>
                  <select value={n().parent ?? ""} onChange={(e) => edit(updateNode(def(), n().id, (x) => {
                    const { parent: _old, ...rest } = x;
                    return e.currentTarget.value ? { ...rest, parent: e.currentTarget.value } : rest;
                  }))}>
                    <option value="">{tr("None")}</option>
                    <For each={loops()}>{(l) => <option value={l.id}>{l.label || l.id}</option>}</For>
                  </select>
                </Show>
                <Switch>
                  <Match when={n().kind.type === "agent" && n().kind as Extract<NodeKind, { type: "agent" }>}>{(k) => <>
                    <label>{tr("Role")}</label>
                    <TextInput value={k().role} onChange={(e) => setKind((x) => ({ ...x, role: e.currentTarget.value }) as NodeKind)} />
                    <label>{tr("Instructions")}</label>
                    <TextArea value={k().instructions ?? ""} onChange={(e) => setKind((x) => ({ ...x, instructions: e.currentTarget.value }) as NodeKind)} />
                  </>}</Match>
                  <Match when={n().kind.type === "command" && n().kind as Extract<NodeKind, { type: "command" }>}>{(k) => <>
                    <label>{tr("Command")}</label>
                    <TextInput class="mono" value={k().command} onChange={(e) => setKind((x) => ({ ...x, command: e.currentTarget.value }) as NodeKind)} />
                  </>}</Match>
                  <Match when={n().kind.type === "review" && n().kind as Extract<NodeKind, { type: "review" }>}>{(k) => <>
                    <label>{tr("Reviewer")}</label>
                    <TextInput value={(() => { const reviewer = k().reviewer; return reviewer.type === "role" ? reviewer.role : ""; })()} placeholder={tr("The person")}
                      onChange={(e) => setKind((x) => ({ ...x, reviewer: e.currentTarget.value.trim() ? { type: "role", role: e.currentTarget.value.trim() } : { type: "person" } }) as NodeKind)} />
                  </>}</Match>
                  <Match when={n().kind.type === "loop" && n().kind as Extract<NodeKind, { type: "loop" }>}>{(k) => <>
                    <label>{tr("At most")}</label>
                    <TextInput type="number" min="1" max="1000" value={k().max_iterations}
                      onChange={(e) => setKind((x) => ({ ...x, max_iterations: Math.max(1, Number(e.currentTarget.value) || 1) }) as NodeKind)} />
                    <label>{tr("When exhausted")}</label>
                    <select value={k().on_exhausted ?? "ask_person"} onChange={(e) => setKind((x) => ({ ...x, on_exhausted: e.currentTarget.value as "exit" | "ask_person" }) as NodeKind)}>
                      <option value="ask_person">{tr("Ask the person")}</option>
                      <option value="exit">{tr("Leave the loop")}</option>
                    </select>
                  </>}</Match>
                  <Match when={n().kind.type === "decision" && n().kind as Extract<NodeKind, { type: "decision" }>}>{(k) => <>
                    <label>{tr("Rules")}</label>
                    <TextArea value={JSON.stringify(k().rules, null, 1)} onChange={(e) => {
                      try { const rules = JSON.parse(e.currentTarget.value); setKind((x) => ({ ...x, rules }) as NodeKind); } catch { setMessage(tr("The rules are not JSON.")); }
                    }} />
                    <label>{tr("Otherwise")}</label>
                    <TextInput value={k().otherwise} onChange={(e) => setKind((x) => ({ ...x, otherwise: e.currentTarget.value.trim() }) as NodeKind)} />
                  </>}</Match>
                </Switch>
                <Show when={"outcomes" in n().kind}>
                  <label>{tr("Outcomes")}</label>
                  <TextInput value={("outcomes" in n().kind ? (n().kind as { outcomes: string[] }).outcomes : []).join(", ")}
                    onChange={(e) => setKind((x) => ({ ...x, outcomes: splitList(e.currentTarget.value) }) as NodeKind)} />
                </Show>
                <For each={outcomesOf(n().kind)}>{(o) => <>
                  <label>{tr("On %1", o)}</label>
                  <select value={target(def(), n().id, o)} onChange={(e) => edit(setEdge(def(), n().id, o, e.currentTarget.value))}>
                    <option value="">{tr("Not routed")}</option>
                    <For each={def().nodes.filter((x) => x.kind.type !== "start")}>{(x) => <option value={x.id}>{x.label || x.id}</option>}</For>
                  </select>
                </>}</For>
              </div>
              <Show when={problemsAt(n().id).length}><ul class="wf-problems"><For each={problemsAt(n().id)}>{(p) => <li>{p.message}</li>}</For></ul></Show>
              <Show when={n().kind.type !== "start"}>
                <p><button class="btn small" onClick={() => { edit(removeNode(def(), n().id)); setSelectedNode(""); }}>{tr("Remove step")}</button></p>
              </Show>
            </>}</Show>
        </section>
      </div>

      <section class="wf-card">
        <h3>{tr("Preview")}</h3>
        <p class="wf-note">{tr("Walks sample outcomes through this draft; nothing runs and nothing is written.")}</p>
        <div class="wf-fields">
          <label>{tr("Samples")}</label>
          <TextArea value={samples()} placeholder='[{"node": "measure", "outcome": "ok", "result": {"share": 0.2}}]' onInput={(e) => setSamples(e.currentTarget.value)} />
        </div>
        <p><button class="btn small" disabled={busy()} onClick={() => void runPreview()}>{tr("Preview")}</button></p>
        <Show when={preview()}>{(steps) =>
          <ol class="wf-visits"><For each={steps()}>{(step) => <li><span>{nextText(step.next)}</span><code>{JSON.stringify(step.iterations)}</code></li>}</For></ol>}</Show>
      </section>

      <section class="wf-card">
        <h3>{tr("Run")}</h3>
        <Show when={run()} fallback={<p class="wf-note">{tr("No run yet.")}</p>}>{(r) => <>
          <p>{r().request}</p>
          <p class="wf-note">{tr("Revision %1", String(r().revision))}{", "}{nextText(r().next)}</p>
          <ul class="wf-visits"><For each={r().visits}>{(v) =>
            <li><span>{v.visit.visit}</span><span>{v.visit.node}</span><span>{v.visit.outcome ?? tr("waiting")}</span>
              <Show when={v.visit.result && Object.keys(v.visit.result as object).length}><code>{JSON.stringify(v.visit.result)}</code></Show>
              <Show when={v.visit.delivery}><span class="wf-note">{v.visit.delivery}</span></Show>
              <Show when={v.visit.record}><code>{v.visit.record}</code></Show></li>}</For></ul>
          <Show when={r().visit_total > r().visits.length}><p class="wf-note">{tr("Showing the last %1 of %2 visits.", String(r().visits.length), String(r().visit_total))}</p></Show>
          <Show when={behind()}>
            <p class="wf-note">{tr("Revision %1 is attached; this run still follows revision %2.", String(attachment()?.revision), String(run()?.revision))}{" "}
              <button class="btn small" disabled={busy()} onClick={() => void rebase()}>{tr("Move the run to revision %1", String(attachment()?.revision))}</button></p>
          </Show>
          <Show when={canExecute()}>
            <p><button class="btn small" disabled={busy()} onClick={() => void execute()}>
              {waitingNode()?.kind.type === "command" ? tr("Run the command") : tr("Send to the agent")}</button></p>
          </Show>
          <Show when={waitingNode() && waits(waitingNode()!.kind)}>
            <div class="wf-fields">
              <label>{tr("Outcome")}</label>
              <select value={outcome()} onChange={(e) => setOutcome(e.currentTarget.value)}>
                <option value="">{tr("Choose")}</option>
                <For each={outcomesOf(waitingNode()!.kind)}>{(o) => <option value={o}>{o}</option>}</For>
              </select>
              <label>{tr("Result")}</label>
              <TextArea value={result()} onInput={(e) => setResult(e.currentTarget.value)} />
            </div>
            <p><button class="btn small" disabled={busy() || !outcome()} onClick={() => void report()}>{tr("Report")}</button></p>
          </Show>
        </>}</Show>
        <Show when={attachment()?.enabled && !runActive()}>
          <div class="wf-bar">
            <TextInput placeholder={tr("What should this run do?")} value={request()} onInput={(e) => setRequest(e.currentTarget.value)} />
            <button class="btn small" disabled={busy() || !request().trim()} onClick={() => void start()}>{tr("Start run")}</button>
          </div>
        </Show>
      </section>
    </div>
  );
}
