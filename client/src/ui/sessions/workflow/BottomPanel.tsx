// The panel under the canvas: Preview walks sample outcomes through the
// draft with nothing run or written; Run starts a run and shows the active
// one (its step, actions, visits and counters), what a newer revision would
// change, or how a finished run ended.
import { For, Match, Show, Switch, createMemo, createSignal } from "solid-js";
import { tr } from "../../../i18n";
import { Icon } from "../../lib/icons";
import { TextArea, TextInput } from "../../lib/TextField";
import { outcomesOf, sentToAgent, type Definition } from "../../../store/sessionWorkflow";
import type { Visit } from "../../../store/workflowStatus";
import { KIND } from "./kinds";
import { currentVisit, itemText, nextText, waitText } from "./marks";
import type { Workflow } from "./state";

export function BottomPanel(props: { w: Workflow }) {
  const w = props.w;
  const open = () => w.ui().bottom;
  const tab = () => w.ui().tab;
  let panel!: HTMLDivElement;
  const [height, setHeight] = createSignal<number | undefined>();
  const resize = (event: PointerEvent) => {
    const start = event.clientY;
    const from = panel.getBoundingClientRect().height;
    const move = (e: PointerEvent) => setHeight(Math.max(140, Math.min(window.innerHeight * 0.7, from + start - e.clientY)));
    const up = () => { window.removeEventListener("pointermove", move); window.removeEventListener("pointerup", up); };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
  };
  const runDef = () => w.run()?.definition ?? w.attachment()?.definition ?? w.def();
  const summary = () => {
    const run = w.run();
    if (tab() === "preview") {
      const steps = w.steps();
      return steps ? [tr("Sample walk"), tr("%1 steps", steps.length)] : [tr("Nothing walked yet")];
    }
    if (!run) return w.attachment() ? [tr("No run yet."), w.attachment()!.enabled ? tr("Execution is on.") : tr("Execution is off.")] : [tr("No run yet."), tr("Apply the draft and turn it on to start a run.")];
    return [nextText(run.next, (id) => w.label(id, runDef())), tr("%1 visits", run.visit_total)];
  };
  return (
    <div ref={panel} class="wf-bottom" classList={{ open: open() }} style={open() && height() ? { "--wf-bh": `${height()}px` } : {}}>
      <Show when={open()}><div class="wf-bresize" onPointerDown={resize} title={tr("Drag to resize")} /></Show>
      <div class="wf-bhead">
        <div class="tabs">
          <button class="tab" classList={{ on: tab() === "preview" }} onClick={() => w.setView({ tab: "preview", bottom: true })}>{tr("Preview")}</button>
          <button class="tab" classList={{ on: tab() === "run" }} onClick={() => w.setView({ tab: "run", bottom: true })}>{tr("Run")}</button>
        </div>
        <span class="summary"><For each={summary()}>{(s) => <span>{s}</span>}</For></span><span class="grow" />
        <button class="icon-btn small" title={open() ? tr("Collapse") : tr("Expand")} onClick={() => w.setView({ bottom: !open() })}>
          <Icon name={open() ? "chevron-down" : "chevron-right"} size={14} /></button>
      </div>
      <div class="wf-bbody">
        <Switch>
          <Match when={tab() === "preview"}><PreviewView w={w} /></Match>
          <Match when={!w.run()}><StartView w={w} /></Match>
          <Match when={w.behind()}><RebaseView w={w} /></Match>
          <Match when={true}><RunView w={w} /></Match>
        </Switch>
      </div>
    </div>
  );
}

function StartView(props: { w: Workflow }) {
  const w = props.w;
  const [request, setRequest] = createSignal("");
  const can = () => !!w.attachment()?.enabled;
  return <div class="run-grid two">
    <div class="run-card"><span class="eyebrow">{tr("Start a run")}</span>
      <TextArea class="field" rows={2} value={request()} placeholder={tr("What should this run do?")} disabled={!can()} onInput={(e) => setRequest(e.currentTarget.value)} />
      <div class="row">
        <button class="btn primary" disabled={!can() || w.busy() || !request().trim()} onClick={() => { void w.start(request().trim()); setRequest(""); }}><Icon name="play" size={12} />{tr("Start run")}</button>
        <span class="hint">{!w.attachment() ? tr("Apply the draft to this session, then turn it on.") : !can() ? tr("Turn it on to start. The session is checked again on start.") : tr("Or write the request in the chat and press Run with workflow.")}</span>
      </div>
    </div>
    <div class="run-card"><span class="eyebrow">{tr("Journal")}</span>
      <p class="hint">{tr("Runs, visits, attempts and delivery receipts go to the CodeLore ledger of %1.", w.show()?.store ?? tr("this computer's workflow store"))}</p></div>
  </div>;
}

function RunView(props: { w: Workflow }) {
  const w = props.w;
  const run = () => w.run()!;
  const def = () => run().definition ?? w.def();
  const node = () => def().nodes.find((n) => n.id === run().next.node);
  const visit = () => currentVisit(run());
  const delivery = () => visit()?.visit.delivery ?? "";
  const unknown = () => delivery().startsWith("uncertain") || delivery() === "reserved" && node()?.kind.type === "agent";
  const canExecute = () => run().next.next === "wait" && !!w.attachment()?.enabled && (sentToAgent(node()?.kind) || node()?.kind.type === "command") && (!delivery() || delivery().startsWith("refused"));
  const finished = () => run().next.next === "finished" || run().next.next === "stopped";
  const reviews = createMemo(() => run().visits.filter((v) => def().nodes.find((n) => n.id === v.visit.node)?.kind.type === "review" && v.visit.outcome));
  const cls = (v: Visit) => v.visit.outcome ? "" : unknown() ? "hold" : node()?.kind.type === "review" ? "wait" : "cur";
  const counters = createMemo(() => [
    ...Object.entries(run().iterations ?? {}).filter(([id]) => def().nodes.find((n) => n.id === id)?.kind.type === "loop").map(([id, n]) => {
      const k = def().nodes.find((x) => x.id === id)!.kind as { max_iterations: number };
      return { name: w.label(id, def()), value: n, max: k.max_iterations };
    }),
    ...Object.entries(run().lists ?? {}).map(([id, f]) => ({ name: w.label(id, def()), value: f.index ?? 0, max: f.count ?? 0 })),
  ]);
  return <Show when={!finished()} fallback={<FinishedView w={w} />}>
    <div class="run-grid">
      <div class="run-card">
        <dl class="wf-kv">
          <dt>{tr("Request")}</dt><dd><b>{run().request}</b></dd>
          <dt>{tr("Revision")}</dt><dd>{run().revision}</dd>
          <dt>{tr("Current step")}</dt><dd>{nextText(run().next, (id) => w.label(id, def()))}</dd>
          <dt>{tr("Waiting for")}</dt><dd>{waitText(def(), run())?.text ?? ""}</dd>
          <dt>{tr("Owner")}</dt><dd>{tr("hgs on this computer; closing this tab does not affect the run")}</dd>
        </dl>
        <div class="run-actions">
          <Show when={canExecute()}>
            <button class="btn small primary" disabled={w.busy()} onClick={w.execute}><Icon name={node()?.kind.type === "command" ? "play" : "send"} size={12} />
              {node()?.kind.type === "command" ? tr("Run the command") : tr("Send to the agent")}</button></Show>
          <Show when={node()?.kind.type === "review" && !sentToAgent(node()?.kind) && run().next.next === "wait"}>
            <button class="btn small primary" onClick={() => { w.setSelection([node()!.id]); w.setReveal({ id: node()!.id, at: Date.now() }); w.setView({ right: "inspector" }); }}>
              <Icon name="user-check" size={12} />{tr("Open the review")}</button></Show>
          <Show when={unknown() && visit()}>
            <button class="btn small" disabled={w.busy()} onClick={() => w.delivery(visit()!.visit.visit, visit()!.visit.attempt ?? "", true)}>{tr("It arrived: wait")}</button>
            <button class="btn small" disabled={w.busy()} onClick={() => w.delivery(visit()!.visit.visit, visit()!.visit.attempt ?? "", false)}>{tr("It did not arrive")}</button></Show>
          <Show when={run().next.next === "ask_person"}>
            <button class="btn small primary" disabled={w.busy()} onClick={w.resume}>{node()?.kind.type === "for_each" ? tr("Walk the first items") : tr("Run another round")}</button></Show>
          <button class="btn small danger" disabled={w.busy()} onClick={w.stop}><Icon name="circle-stop" size={12} />{tr("Stop the run")}</button>
        </div>
        <Show when={!w.attachment()?.enabled}><p class="hint">{tr("Execution is off: no step runs until you turn it on.")}</p></Show>
      </div>
      <div class="wf-visits-wrap"><table class="wf-visits">
        <thead><tr><th>{tr("Visit")}</th><th>{tr("Step")}</th><th>{tr("Outcome")}</th><th>{tr("Delivery")}</th><th>{tr("Result")}</th></tr></thead>
        <tbody><For each={[...run().visits].reverse()}>{(v) => {
          const n = def().nodes.find((x) => x.id === v.visit.node);
          return <tr class={cls(v)} onClick={() => { w.setSelection([v.visit.node]); w.setReveal({ id: v.visit.node, at: Date.now() }); }}>
            <td>{v.visit.visit}</td>
            <td><span class={`node k-${n?.kind.type ?? "agent"}`}><span class="kico"><Icon name={KIND[n?.kind.type ?? "agent"].icon} size={12} /></span>{w.label(v.visit.node, def())}</span></td>
            <td><span class={`wf-oc ${v.visit.outcome ? "ok" : "run"}`}>{v.visit.outcome ?? tr("open")}</span></td>
            <td>{v.visit.delivery ?? ""}</td>
            <td class="wide mono">{v.visit.result ? JSON.stringify(v.visit.result).slice(0, 160) : ""}</td>
          </tr>;
        }}</For></tbody>
      </table></div>
      <div class="run-card wf-budget"><span class="eyebrow">{tr("Counters")}</span>
        <For each={counters()} fallback={<p class="hint">{tr("No loop or list is active.")}</p>}>{(c) => <div class="wf-bud">
          <div class="row"><span>{c.name}</span><b>{tr("%1 of %2", c.value, c.max)}</b></div>
          <div class="bar" classList={{ warn: c.value >= c.max }}><i style={{ width: `${Math.min(100, (c.value / Math.max(1, c.max)) * 100)}%` }} /></div></div>}</For>
        <div class="wf-bud"><div class="row"><span>{tr("Visits")}</span><b>{run().visit_total}</b></div></div>
        <Show when={reviews().length}><p class="hint">{tr("%1 reviews decided", reviews().length)}</p></Show>
      </div>
    </div>
  </Show>;
}

function FinishedView(props: { w: Workflow }) {
  const w = props.w;
  const run = () => w.run()!;
  const def = () => run().definition ?? w.def();
  const decided = createMemo(() => run().visits.filter((v) => v.visit.outcome && def().nodes.find((n) => n.id === v.visit.node)?.kind.type === "review"));
  const records = createMemo(() => run().visits.filter((v) => v.visit.record));
  return <div class="fin-grid">
    <div class="fin-card"><h4><Icon name="flag" size={14} />{run().next.next === "stopped" ? tr("Stopped") : tr("Result")}</h4>
      <dl class="wf-kv"><dt>{tr("Request")}</dt><dd><b>{run().request}</b></dd>
        <dt>{tr("Ended")}</dt><dd>{nextText(run().next, (id) => w.label(id, def()))}</dd>
        <dt>{tr("Visits")}</dt><dd>{run().visit_total}</dd><dt>{tr("Revision")}</dt><dd>{run().revision}</dd></dl>
      <Show when={w.attachment()?.enabled}><p class="hint">{tr("A new run may start: write its request in the Run tab or in the chat.")}</p></Show>
    </div>
    <div class="fin-card"><h4><Icon name="user-check" size={14} />{tr("Decisions")}</h4>
      <For each={decided()} fallback={<p class="hint">{tr("No review was decided in the shown visits.")}</p>}>{(v) => <div class="fin-row">
        <span class="col"><span>{w.label(v.visit.node, def())}</span><span class="muted">{String((v.visit.result as { reason?: string } | undefined)?.reason ?? "")}</span></span>
        <span class={`wf-oc ${v.visit.outcome === outcomesOf(def().nodes.find((n) => n.id === v.visit.node)!.kind)[0] ? "ok" : "mid"}`}>{v.visit.outcome}</span></div>}</For>
    </div>
    <div class="fin-card"><h4><Icon name="database" size={14} />{tr("In CodeLore")}</h4>
      <For each={records()} fallback={<p class="hint">{tr("No record was written in the shown visits.")}</p>}>{(v) => <div class="fin-row">
        <span class="col"><span>{w.label(v.visit.node, def())}</span><span class="muted mono">{v.visit.record}</span></span><span /></div>}</For>
      <p class="hint">{tr("Ending the run and accepting a project task are separate decisions.")}</p>
    </div>
  </div>;
}

function RebaseView(props: { w: Workflow }) {
  const w = props.w;
  const run = () => w.run()!;
  const was = () => run().definition ?? null;
  const next = () => w.attachment()?.definition ?? null;
  const changed = (id: string) => JSON.stringify(was()?.nodes.find((n) => n.id === id)) !== JSON.stringify(next()?.nodes.find((n) => n.id === id))
    || JSON.stringify(was()?.edges.filter((e) => e.from === id)) !== JSON.stringify(next()?.edges.filter((e) => e.from === id));
  const visited = createMemo(() => [...new Set(run().visits.filter((v) => v.visit.outcome).map((v) => v.visit.node))]);
  const keep = () => visited().filter((id) => !changed(id) && next()?.nodes.some((n) => n.id === id));
  const redo = () => visited().filter((id) => changed(id));
  const ahead = () => (next()?.nodes ?? []).filter((n) => changed(n.id) && !visited().includes(n.id)).map((n) => n.id);
  const at = () => run().next.node;
  const possible = () => !!next()?.nodes.some((n) => n.id === at());
  const name = (id: string) => w.label(id, next() ?? w.def());
  return <div class="col" style={{ gap: "10px" }}>
    <div class="row"><b>{tr("Move the run to revision %1", w.attachment()?.revision ?? 0)}</b>
      <span class="hint">{possible() ? tr("The run stands at %1, which revision %2 keeps.", name(at()), w.attachment()?.revision ?? 0) : tr("Revision %1 has no step %2; the run cannot move to it.", w.attachment()?.revision ?? 0, at())}</span></div>
    <div class="rb-grid">
      <div class="rb-col keep"><header><Icon name="check" size={15} />{tr("Stays as it was")}</header><ul>
        <For each={keep()} fallback={<li class="muted">{tr("Nothing reported yet")}</li>}>{(id) => <li><span>{name(id)}</span><span class="muted">{tr("unchanged; its results stay")}</span></li>}</For></ul></div>
      <div class="rb-col redo"><header><Icon name="rotate-ccw" size={15} />{tr("Changed after it ran")}</header><ul>
        <For each={redo()} fallback={<li class="muted">{tr("No step that ran has changed")}</li>}>{(id) => <li><span>{name(id)}</span><span class="muted">{tr("its recorded result stays under revision %1; it runs as edited next time", run().revision)}</span></li>}</For></ul></div>
      <div class="rb-col from"><header><Icon name="arrow-right" size={15} />{tr("Continues from")}</header><ul>
        <li><span>{name(at())}</span><span class="muted">{tr("the step the run stands at")}</span></li>
        <For each={ahead()}>{(id) => <li><span>{name(id)}</span><span class="muted">{tr("changed, not reached yet: runs as edited")}</span></li>}</For></ul></div>
    </div>
    <div class="row">
      <button class="btn primary" disabled={w.busy() || !possible()} onClick={w.rebase}><Icon name="git-merge" size={13} />{tr("Move the run to revision %1", w.attachment()?.revision ?? 0)}</button>
      <span class="hint">{tr("Or keep it on revision %1: it finishes as it started.", run().revision)}</span>
      <span class="grow" /><RunViewLink w={w} />
    </div>
  </div>;
}

function RunViewLink(props: { w: Workflow }) {
  return <span class="hint">{tr("Step, visits and actions stay in the inspector of %1.", props.w.label(props.w.run()!.next.node, props.w.run()!.definition ?? props.w.def()))}</span>;
}

function PreviewView(props: { w: Workflow }) {
  const w = props.w;
  const steps = () => w.steps();
  const label = (id: string) => w.label(id);
  const iterations = (i: number) => Object.entries(steps()?.[i]?.iterations ?? {}).map(([id, n]) => `${label(id)} ${n}`).join("  ");
  return <div class="pv-grid">
    <div class="run-card">
      <div class="pv-note"><Icon name="shield-check" size={15} /><span>{tr("Walks sample outcomes through this draft; nothing runs and nothing is written.")}</span></div>
      <dl class="wf-kv"><dt>{tr("Draft")}</dt><dd>{tr("%1 steps", w.def().nodes.length)}</dd><dt>{tr("Steps walked")}</dt><dd>{Math.max(0, (steps()?.length ?? 1) - 1)}</dd></dl>
      <div class="run-actions">
        <Show when={steps()} fallback={<button class="btn small primary" disabled={w.busy() || w.problems().length > 0} onClick={w.preview}><Icon name="play" size={12} />{tr("Start the walk")}</button>}>
          <button class="btn small" disabled={w.busy()} onClick={w.walk}>{tr("Walk with first outcomes")}</button>
          <button class="btn small ghost" disabled={w.busy()} onClick={() => void w.act(() => w.previewWith([]))}><Icon name="rotate-ccw" size={12} />{tr("Reset")}</button>
        </Show>
      </div>
      <Show when={w.problems().length}><p class="hint" style={{ color: "var(--z-color-danger)" }}>{tr("Fix the problems before previewing.")}</p></Show>
    </div>
    <Show when={steps()}>
      <div class="wf-visits-wrap"><table class="pv-steps">
        <thead><tr><th>#</th><th>{tr("Step")}</th><th>{tr("Sample outcome")}</th><th>{tr("Sample result")}</th><th>{tr("Counters")}</th></tr></thead>
        <tbody><For each={steps()!}>{(step, i) => {
          const next = step.next;
          const node = () => w.def().nodes.find((n) => n.id === next.node);
          const sample = () => w.samples()[i()];
          const [result, setResult] = createSignal(JSON.stringify(sample()?.result ?? {}));
          return <tr classList={{ at: i() === steps()!.length - 1 }} onClick={() => w.setSelection([next.node])}>
            <td class="n">{i() + 1}</td>
            <td><b>{label(next.node)}</b>{next.next === "finished" ? ` ${tr("(finished)")}` : next.next === "ask_person" ? ` ${tr("(asks the person)")}` : ""}</td>
            <td><Show when={next.next === "wait" && node()} fallback={<span class="hint">{next.next === "ask_person" ? next.reason : ""}</span>}>
              <select class="field" value={sample()?.outcome ?? ""} onClick={(e) => e.stopPropagation()} onChange={(e) => {
                let parsed: unknown = {};
                try { parsed = JSON.parse(result() || "{}"); } catch { parsed = {}; }
                void w.choose(i(), e.currentTarget.value, parsed);
              }}>
                <Show when={!sample()}><option value="">{tr("choose to continue")}</option></Show>
                <For each={outcomesOf(node()!.kind)}>{(o) => <option value={o}>{o}</option>}</For>
              </select></Show></td>
            <td class="inputs-cell"><Show when={next.next === "wait"}>
              <TextInput class="field mono" value={result()} title={tr("The result decisions and lists read, as JSON")} onClick={(e) => e.stopPropagation()}
                onChange={(e) => { setResult(e.currentTarget.value); if (sample()) { let parsed: unknown = {}; try { parsed = JSON.parse(e.currentTarget.value || "{}"); } catch { return; } void w.choose(i(), sample()!.outcome, parsed); } }} />
            </Show></td>
            <td><span class="hint">{iterations(i())}</span></td>
          </tr>;
        }}</For></tbody>
      </table></div>
    </Show>
  </div>;
}

export { itemText };
