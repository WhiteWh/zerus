// Session Workflow tab (docs/superpowers/plans/2026-11-28-session-workflow.md;
// design: the Session Workflow mockup). Draw the chat's workflow on a node
// canvas or in a list, or ask the chat's agent to design it; preview a path
// with no effects; apply it (execution off), turn it on, run it and follow the
// run here and in the chat. hgs validates, moves the run and keeps the journal
// in CodeLore; every write names the heads it read and a refusal reads again.
import { For, Match, Show, Switch, createEffect, createMemo, createSignal, on, onCleanup, onMount } from "solid-js";
import { tr } from "../../i18n";
import { AGENT_LABEL, Icon } from "../lib/icons";
import { TextInput } from "../lib/TextField";
import type { Session } from "./types";
import { emptyDefinition, executorOf, isContainer, measurementLoop } from "../../store/sessionWorkflow";
import { applyItems } from "../../store/workflowDiff";
import { autoLayout, reshaped } from "../../store/workflowLayout";
import { stepFocus } from "../../store/workflowStatus";
import { num, setSetting } from "../../store/settings";
import { Canvas, PALETTE_MIME } from "./workflow/Canvas";
import { StepList } from "./workflow/StepList";
import { Inspector } from "./workflow/Inspector";
import { Designer } from "./workflow/Designer";
import { Executors, RoleSetup, withRole } from "./workflow/Executors";
import { BottomPanel } from "./workflow/BottomPanel";
import { KIND, PALETTE_ORDER } from "./workflow/kinds";
import { diffMarks, emptyMarks, previewMarks, problemMarks, runMarks } from "./workflow/marks";
import { createWorkflow, type Workflow } from "./workflow/state";
import "../styles/session-workflow.css";

export function WorkflowTab(props: { session: Session }) {
  return <Show when={props.session.key} keyed>{(_key: string) => <WorkflowView session={props.session} />}</Show>;
}

/** The draft without its revision, to tell whether it differs from the attached one. */
const semantic = (value: unknown) => JSON.stringify({ ...(value as object), revision: 0 });

function WorkflowView(props: { session: Session }) {
  const w = createWorkflow(() => ({ key: props.session.key, name: props.session.name, project: props.session.project }));
  void w.act(w.load);
  createEffect(on(stepFocus, () => w.takeFocus()));
  createEffect(on(w.proposalView, () => w.syncChoice()));

  // The side panel's width: the person's drag shows live and is stored once,
  // when the pointer lets go; the canvas keeps at least a third of the tab.
  const SIDE_KEY = "client/workflowSideWidth";
  const [dragWidth, setDragWidth] = createSignal<number | undefined>();
  const rw = () => dragWidth() ?? Math.max(280, Math.min(900, num(SIDE_KEY) || 360));
  let body: HTMLDivElement | undefined;
  // Owner, 2026-12-04: a proposal stays on the canvas whatever the side panel
  // shows, so the Inspector reads its steps; Show on the canvas hides it.
  const diffShown = () => !!w.proposalView() && w.showDiff();
  const shownDef = createMemo(() => {
    const view = diffShown() ? w.proposalView() : null;
    return view ? applyItems(w.def(), view.proposal, view.items, view.chosen) : w.def();
  });
  // A proposal that adds, removes or moves steps is shown in a fresh layout
  // of the whole proposal (with what it removes), so it reads as one flow
  // instead of new steps scattered among the old positions; toggling items
  // keeps it still.
  const canvasLayout = createMemo(() => {
    const view = diffShown() ? w.proposalView() : null;
    if (!view || !reshaped(w.def(), view.proposal)) return w.layout();
    const proposal = view.proposal;
    const gone = w.def().nodes.filter((n) => !proposal.nodes.some((p) => p.id === n.id));
    const ids = new Set([...proposal.nodes, ...gone].map((n) => n.id));
    const kept = w.def().edges.filter((e) => ids.has(e.from) && ids.has(e.to) && !proposal.edges.some((p) => p.from === e.from && p.outcome === e.outcome));
    return autoLayout({ ...proposal, nodes: [...proposal.nodes, ...gone], edges: [...proposal.edges, ...kept] });
  });
  const previewing = () => w.ui().tab === "preview" && w.ui().bottom && !!w.steps();
  const marks = createMemo(() => {
    const m = emptyMarks();
    const view = diffShown() ? w.proposalView() : null;
    if (view) diffMarks(m, w.def(), view.items, view.chosen);
    else if (previewing()) previewMarks(m, w.steps()!, w.samples());
    else if (w.run()) runMarks(m, shownDef(), w.run()!);
    if (!view) problemMarks(m, w.problems());
    return m;
  });
  const attached = () => w.attachment();
  const draftDiffers = () => !!attached()?.definition && semantic(attached()!.definition) !== semantic(w.def());
  const empty = () => w.loaded() && !w.hasDraft() && !attached();
  const loops = () => w.def().nodes.filter((n) => isContainer(n.kind)).length;
  const readOnly = () => diffShown();

  // Undo and redo while focus is not in a text field.
  onMount(() => {
    const key = (event: KeyboardEvent) => {
      const target = event.target as HTMLElement;
      if (!target.closest?.(".wf") || target.closest("input, textarea, select, [contenteditable]")) return;
      if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "z") { event.preventDefault(); if (event.shiftKey) w.redoOnce(); else w.undoOnce(); }
      if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "y") { event.preventDefault(); w.redoOnce(); }
    };
    window.addEventListener("keydown", key);
    onCleanup(() => window.removeEventListener("keydown", key));
  });
  const resizeRight = (event: PointerEvent) => {
    if (event.button !== 0) return;
    event.preventDefault();
    const handle = event.currentTarget as HTMLElement;
    handle.setPointerCapture(event.pointerId);
    const start = event.clientX, from = rw();
    const most = () => Math.max(280, Math.min(900, Math.round((body?.clientWidth ?? 1200) * 2 / 3)));
    const move = (e: PointerEvent) => setDragWidth(Math.max(280, Math.min(most(), Math.round(from + start - e.clientX))));
    const up = () => {
      handle.removeEventListener("pointermove", move);
      handle.removeEventListener("pointerup", up);
      handle.removeEventListener("pointercancel", up);
      const width = dragWidth();
      if (width !== undefined && width !== from) void setSetting(SIDE_KEY, width).finally(() => setDragWidth(undefined));
      else setDragWidth(undefined);
    };
    handle.addEventListener("pointermove", move);
    handle.addEventListener("pointerup", up);
    handle.addEventListener("pointercancel", up);
  };

  return (
    <div class="wf" style={{ "--wf-rw": `${rw()}px` }}>
      <Header w={w} empty={empty()} draftDiffers={draftDiffers()} loops={loops()} />
      <div class="wf-body" ref={body}>
        <Show when={!empty()} fallback={<div class="wf-center"><EmptyState w={w} /></div>}>
          <Show when={w.ui().view === "canvas"}><Palette w={w} readOnly={readOnly()} /></Show>
          <div class="wf-center">
            <Switch>
              <Match when={w.ui().view === "list"}>
                <StepList def={shownDef()} marks={marks()} selection={w.selection()} readOnly={readOnly()} onSelect={w.setSelection} onAdd={(k) => w.add(k)} />
              </Match>
              <Match when={true}>
                <Canvas def={shownDef()} layout={canvasLayout()} marks={marks()} selection={w.selection()} readOnly={readOnly()} reveal={w.reveal()}
                  legend={{ diff: diffShown(), run: !!w.run() && !diffShown() && !previewing() }}
                  note={<CanvasNote w={w} diff={diffShown()} previewing={previewing()} />}
                  onSelect={w.setSelection} onOpen={(id) => { w.setSelection([id]); w.setView({ right: "inspector" }); }}
                  onLayout={(layout) => w.change({ layout })} onParent={w.reparent} onConnect={w.connect}
                  onAdd={(kind, at, parent) => w.add(kind, at, parent)} onDelete={() => w.remove(w.selection())} />
              </Match>
            </Switch>
          </div>
        </Show>
        <Show when={!empty() || w.ui().right === "designer"}>
          <aside class="wf-right" aria-label={tr("Side panel")}>
            <div class="wf-rresize" classList={{ on: dragWidth() !== undefined }} onPointerDown={resizeRight} title={tr("Drag to resize")} />
            <Switch>
              <Match when={w.ui().right === "designer"}>
                <div class="wf-rbody chat">
                  <Designer thread={w.thread()} busy={w.busy()} waiting={w.waitingForDesigner()} empty={!w.hasDraft()} agentName={tr("%1 in this chat", AGENT_LABEL[props.session.agent] ?? props.session.agent)}
                    def={w.def()} selection={w.selection()} view={w.proposalView()} showDiff={w.showDiff()}
                    onSend={(text) => void w.design(text)} onToggle={w.toggle} onAccept={() => void w.decide(true)} onReject={() => void w.decide(false)}
                    onRevise={() => void w.design(tr("Revise the proposal: keep what I checked and explain the rest again."))} onShowDiff={w.setShowDiff} />
                </div>
              </Match>
              <Match when={w.ui().right === "executors"}>
                <div class="wf-rbody"><Executors def={w.def()} executors={w.executors()} pinned={attached()?.executors} started={w.show()?.roles}
                  self={{ key: props.session.key, name: props.session.name }} readOnly={readOnly()} onChange={w.setExecutorsDraft} /></div>
              </Match>
              <Match when={true}>
                <div class="wf-rbody">
                  <Inspector def={shownDef()} selected={w.selected()} problems={w.problems()} readOnly={readOnly()} run={w.run()} runDef={w.run()?.definition ?? null}
                    enabled={!!attached()?.enabled} onEdit={(def) => w.change({ def })} onRemove={(id) => w.remove([id])} onSelect={(id) => w.setSelection([id])}
                    actions={{ busy: w.busy(), execute: () => void w.execute(), report: (node, outcome, result) => void w.report(node, outcome, result),
                      delivery: (visit, attempt, arrived) => void w.delivery(visit, attempt, arrived), resume: () => void w.resume(), stop: () => void w.stop() }}
                    roleSetup={(role) => <RoleSetup role={role} executor={executorOf(w.executors(), role)} started={w.show()?.roles?.[role]} readOnly={readOnly()}
                      self={{ key: props.session.key, name: props.session.name }} onChange={(executor) => w.setExecutorsDraft(withRole(w.executors(), role, executor))} />} />
                </div>
              </Match>
            </Switch>
          </aside>
        </Show>
      </div>
      <Show when={!empty()}><BottomPanel w={w} /></Show>
    </div>
  );
}

function Header(props: { w: Workflow; empty: boolean; draftDiffers: boolean; loops: number }) {
  const w = props.w;
  const attached = () => w.attachment();
  const run = () => w.run();
  const [menu, setMenu] = createSignal<"" | "templates" | "save">("");
  const [name, setName] = createSignal("");
  const [description, setDescription] = createSignal("");
  const [replaceExisting, setReplaceExisting] = createSignal(false);
  const runPill = () => {
    const r = run();
    if (!r) return null;
    switch (r.next.next) {
      case "finished": return <span class="wf-pill t-done"><Icon name="check" size={11} />{tr("Run finished")}</span>;
      case "stopped": return <span class="wf-pill t-off">{tr("Run stopped")}</span>;
      case "ask_person": return <span class="wf-pill t-hold">{tr("Needs you")}</span>;
      default: {
        const node = (r.definition ?? w.def()).nodes.find((n) => n.id === r.next.node);
        return node?.kind.type === "review" ? <span class="wf-pill t-wait">{tr("Waiting for you")}</span> : <span class="wf-pill t-on">{tr("Run active")}</span>;
      }
    }
  };
  const saved = () => {
    switch (w.saveState()) {
      case "saving": return <span class="wf-saved unsaved">{tr("Saving…")}</span>;
      case "unsaved": return <span class="wf-saved unsaved"><Icon name="pencil" size={12} />{tr("Edited")}</span>;
      case "failed": return <span class="wf-saved failed"><Icon name="triangle-alert" size={12} />{tr("Not saved")}</span>;
      default: return w.hasDraft() ? <span class="wf-saved"><Icon name="check" size={12} />{tr("Draft saved")}</span> : null;
    }
  };
  const applyBlocked = () => w.problems().length ? tr("Fix the problems before applying.") : attached() && !props.draftDiffers ? tr("No changes since revision %1", attached()!.revision) : "";
  const exists = () => w.templates().some((t) => t.name.toLowerCase() === name().trim().toLowerCase());
  const ask = () => w.run()?.next.next === "ask_person" ? w.run()!.next : null;
  return (
    <div class="wf-head">
      <div class="wf-row">
        <span class="wf-bind ell">
          <Switch>
            <Match when={!attached() && !w.hasDraft()}><span class="wf-pill t-off">{tr("No workflow attached")}</span><span class="muted ell">{tr("Opening this tab creates nothing and runs nothing.")}</span></Match>
            <Match when={!attached()}><span class="wf-pill t-draft"><Icon name="git-pull-request-draft" size={11} />{tr("Draft")}</span><span class="muted">{tr("not attached to this chat")}</span></Match>
            <Match when={attached()}>{(a) => <>
              <b>{tr("Revision %1 attached", a().revision)}</b>
              {a().enabled ? <span class="wf-pill t-on"><span class="dot" />{tr("Execution on")}</span> : <span class="wf-pill t-off"><Icon name="power" size={11} />{tr("Execution off")}</span>}
              {runPill()}
              <Show when={props.draftDiffers}><span class="wf-pill t-draft">{tr("Draft has changes")}</span></Show>
            </>}</Match>
          </Switch>
        </span>
        {saved()}
        <span class="grow" />
        <Show when={!props.empty}>
          <button class="icon-btn" title={tr("Undo (Ctrl+Z)")} disabled={!w.undo().length} onClick={w.undoOnce}><Icon name="undo-2" size={15} /></button>
          <button class="icon-btn" title={tr("Redo (Ctrl+Shift+Z)")} disabled={!w.redo().length} onClick={w.redoOnce}><Icon name="redo-2" size={15} /></button>
          <span class="wf-sep" />
        </Show>
        <span class="wf-menu-wrap">
          <button class="btn" onClick={() => setMenu(menu() === "templates" ? "" : "templates")}><Icon name="layers" size={13} />{tr("Templates")}<Icon name="chevron-down" size={12} /></button>
          <Show when={menu() === "templates"}>
            <div class="wf-menu right" onMouseLeave={() => setMenu("")}>
              <button onClick={() => { setMenu(""); w.replace(emptyDefinition()); }}><span>{tr("Blank workflow")}</span><small>{tr("Start and Finish only")}</small></button>
              <button onClick={() => { setMenu(""); w.replace(measurementLoop()); }}><span>{tr("Measurement loop")}</span><small>{tr("Measure, find a hotspot, try a fix, review")}</small></button>
              <For each={w.templates()}>{(t) => <button onClick={() => { setMenu(""); void w.useTemplate(t.key); }}><span>{t.name}</span><small>{t.description || tr("%1 steps", t.steps ?? 0)}</small></button>}</For>
            </div>
          </Show>
        </span>
        <Show when={!props.empty}>
          <button class="btn" classList={{ "on-state": w.ui().tab === "preview" && w.ui().bottom }} disabled={w.busy() || w.problems().length > 0}
            title={w.problems().length ? tr("Fix the problems before previewing.") : ""} onClick={() => void w.preview()}><Icon name="play" size={12} />{tr("Preview")}</button>
          <button class="btn" classList={{ primary: !applyBlocked() }} disabled={w.busy() || !!applyBlocked()} title={applyBlocked() || w.session().name} onClick={() => void w.apply()}>
            <Icon name="check" size={13} />{tr("Apply to this session")}</button>
          <Show when={attached()}>{(a) => a().enabled
            ? <button class="btn" disabled={w.busy()} onClick={() => void w.enable(false)}><Icon name="power" size={13} />{tr("Turn off")}</button>
            : <button class="btn primary" disabled={w.busy()} onClick={() => void w.enable(true)}><Icon name="power" size={13} />{tr("Turn on")}</button>}</Show>
          <span class="wf-menu-wrap">
            <button class="btn ghost" onClick={() => setMenu(menu() === "save" ? "" : "save")}><Icon name="save" size={13} />{tr("Save as template")}</button>
            <Show when={menu() === "save"}>
              <div class="wf-menu right"><div class="wf-menu-form">
                <TextInput class="field" placeholder={tr("Template name")} value={name()} onInput={(e) => setName(e.currentTarget.value)} />
                <TextInput class="field" placeholder={tr("What it is for (optional)")} value={description()} onInput={(e) => setDescription(e.currentTarget.value)} />
                <Show when={exists()}><label class="check"><input type="checkbox" checked={replaceExisting()} onChange={(e) => setReplaceExisting(e.currentTarget.checked)} />{tr("Replace the template with this name")}</label></Show>
                <div class="row"><span class="hint grow">{tr("Saved in this project's store for every chat.")}</span>
                  <button class="btn small" onClick={() => setMenu("")}>{tr("Cancel")}</button>
                  <button class="btn small primary" disabled={!name().trim() || exists() && !replaceExisting() || w.busy()}
                    onClick={() => { void w.saveTemplate(name().trim(), description().trim(), replaceExisting()); setMenu(""); setName(""); setDescription(""); setReplaceExisting(false); }}>{tr("Save")}</button></div>
              </div></div>
            </Show>
          </span>
        </Show>
      </div>
      <Show when={!props.empty}>
        <div class="wf-row">
          <div class="wf-seg" role="tablist" aria-label={tr("View")}>
            <button class={w.ui().view === "canvas" ? "on" : ""} onClick={() => w.setView({ view: "canvas" })}><Icon name="workflow" size={13} />{tr("Canvas")}</button>
            <button class={w.ui().view === "list" ? "on" : ""} onClick={() => w.setView({ view: "list" })}><Icon name="list-tree" size={13} />{tr("List")}</button>
          </div>
          <Show when={w.selection().length > 1} fallback={<><span class="hint">{tr("%1 steps", w.def().nodes.length)}</span><span class="hint">{tr("%1 loops and lists", props.loops)}</span></>}>
            <span class="chip"><Icon name="box-select" size={12} />{tr("Selection: %1 steps", w.selection().length)}</span>
          </Show>
          <Show when={w.ui().view === "canvas"}><button class="btn small ghost" disabled={w.busy()} onClick={w.tidy} title={tr("Lay every step out again")}>{tr("Tidy up")}</button></Show>
          <span class="grow" />
          <div class="wf-seg" aria-label={tr("Side panel")}>
            <button class={w.ui().right === "inspector" ? "on" : ""} onClick={() => w.setView({ right: "inspector" })}><Icon name="panel-right" size={13} />{tr("Inspector")}</button>
            <button class={w.ui().right === "designer" ? "on" : ""} onClick={() => w.setView({ right: "designer" })}><Icon name="sparkles" size={13} />{tr("Designer")}
              <Show when={w.proposalView()}><span class="count accent">1</span></Show></button>
            <button class={w.ui().right === "executors" ? "on" : ""} onClick={() => w.setView({ right: "executors" })}><Icon name="users" size={13} />{tr("Executors")}</button>
          </div>
        </div>
      </Show>
      <Show when={w.message()}>{(m) => <div class={`wf-banner ${m().tone === "info" ? "" : m().tone}`}><Icon name={m().tone === "info" ? "info" : "triangle-alert"} size={15} />
        <span class="grow">{m().text}</span><button class="icon-btn small" title={tr("Dismiss")} onClick={() => w.notify("")}><Icon name="x" size={12} /></button></div>}</Show>
      <Show when={w.problems().length && !props.empty}>
        <div class="wf-problems" role="alert"><header><Icon name="triangle-alert" size={14} />{tr("%1 problems", w.problems().length)}<span class="grow" />
          <span class="hint">{tr("Apply and Preview stay off until they are fixed.")}</span></header>
          <ul><For each={w.problems().slice(0, 8)}>{(p) => <li>
            <button onClick={() => { if (p.node) { w.setSelection([p.node]); w.setReveal({ id: p.node, at: Date.now() }); w.setView({ right: "inspector" }); } }}>{p.node ? w.label(p.node) : tr("Workflow")}</button>
            <span>{p.message}</span></li>}</For></ul></div>
      </Show>
      <Show when={w.behind()}>
        <div class="wf-banner"><Icon name="git-merge" size={15} /><span class="grow"><b>{tr("Revision %1 is attached; this run still follows revision %2.", attached()?.revision ?? 0, w.run()?.revision ?? 0)}</b></span>
          <button class="btn small" onClick={() => w.setView({ bottom: true, tab: "run" })}>{tr("See what changes")}</button></div>
      </Show>
      <Show when={ask()}>{(next) => <div class="wf-banner danger"><Icon name="circle-alert" size={15} /><span class="grow"><b>{tr("The run holds at %1.", w.label(next().node))}</b>{" "}{(next() as { reason: string }).reason}</span>
        <button class="btn small" onClick={() => { w.setSelection([next().node]); w.setReveal({ id: next().node, at: Date.now() }); w.setView({ right: "inspector" }); }}>{tr("Open the step")}</button></div>}</Show>
      <Show when={attached() && !attached()!.enabled && !w.runActive()}>
        <div class="wf-banner"><Icon name="power" size={15} /><span class="grow"><b>{tr("Revision %1 is attached with execution off.", attached()!.revision)}</b>{" "}
          {tr("Turn it on to start runs from this tab or with Run with workflow in the chat. Ordinary messages work as before.")}</span></div>
      </Show>
    </div>
  );
}

function Palette(props: { w: Workflow; readOnly: boolean }) {
  return (
    <aside class="wf-pal" aria-label={tr("Step palette")}>
      <div class="eyebrow">{tr("Add a step")}</div>
      <For each={PALETTE_ORDER}>{(k) =>
        <button class={`pal-item k-${k}`} draggable={!props.readOnly} disabled={props.readOnly} title={tr("Drag to the canvas, or click to add next to the selection")}
          onClick={() => props.w.add(k)} onDragStart={(e) => { e.dataTransfer?.setData(PALETTE_MIME, k); if (e.dataTransfer) e.dataTransfer.effectAllowed = "copy"; }}>
          <span class="kico"><Icon name={KIND[k].icon} size={13} /></span>{tr(KIND[k].label)}</button>}</For>
      <p class="pal-hint">{props.readOnly ? tr("A proposal is shown: accept or reject it to edit again.") : props.w.runActive() ? tr("Edits go to the draft. The run keeps its revision until you apply and move it.") : tr("A step dropped on a loop or list goes inside it.")}</p>
      <div class="eyebrow pal-gap">{tr("Canvas")}</div>
      <p class="pal-hint">{tr("Drag from a port to a step to connect. Shift-drag selects several. Ctrl+wheel zooms. Delete removes the selection.")}</p>
    </aside>
  );
}

function CanvasNote(props: { w: Workflow; diff: boolean; previewing: boolean }) {
  const w = props.w;
  const counts = () => {
    const view = w.proposalView();
    const items = view ? view.items.filter((i) => view.chosen.has(i.key)) : [];
    return { add: items.filter((i) => i.change === "add").length, chg: items.filter((i) => i.change === "chg").length, rem: items.filter((i) => i.change === "rem").length, conf: view?.items.filter((i) => i.conflict).length ?? 0 };
  };
  return <Switch>
    <Match when={props.diff}><div class="wf-canvas-note diff"><Icon name="sparkles" size={12} />{tr("Designer proposal on the draft")}
      <span class="chip add">{tr("%1 new", counts().add)}</span><span class="chip chg">{tr("%1 changed", counts().chg)}</span><span class="chip rem">{tr("%1 removed", counts().rem)}</span>
      <Show when={counts().conf}><span class="chip chg">{tr("%1 conflicts", counts().conf)}</span></Show></div></Match>
    <Match when={props.previewing}><div class="wf-canvas-note path"><Icon name="play" size={12} />{tr("Preview path: %1 steps walked", Math.max(0, (w.steps()?.length ?? 1) - 1))}</div></Match>
    <Match when={w.behind()}><div class="wf-canvas-note"><Icon name="git-merge" size={12} />{tr("Showing the draft; the run marks follow revision %1", w.run()?.revision ?? 0)}</div></Match>
  </Switch>;
}

function EmptyState(props: { w: Workflow }) {
  const w = props.w;
  return <div class="wf-empty"><div class="wf-empty-card">
    <h2>{tr("Attach a workflow to this chat")}</h2>
    <p>{tr("A workflow runs a task step by step: agent steps, commands, decisions, reviews, loops and lists. Nothing is created until you choose how to start.")}</p>
    <div class="wf-start-grid">
      <button class="wf-start" onClick={() => w.replace(emptyDefinition())}><span class="kico"><Icon name="plus" size={16} /></span><b>{tr("Blank workflow")}</b>
        <span>{tr("Start and Finish only. Build it on the canvas, in the list or with the designer.")}</span></button>
      <button class="wf-start" onClick={() => w.setView({ right: "designer" })}><span class="kico"><Icon name="sparkles" size={16} /></span><b>{tr("Describe it to the designer")}</b>
        <span>{tr("Say what the run should do; this chat's agent proposes a graph you accept or reject.")}</span></button>
    </div>
    <div class="eyebrow">{tr("Templates")}</div>
    <div class="wf-tpls">
      <button class="wf-tpl" onClick={() => w.replace(measurementLoop())}><span class="kico"><Icon name="repeat" size={16} /></span>
        <span class="col"><span class="t-name">{tr("Measurement loop")}</span><span class="t-meta">{tr("Measure, find a hotspot, try a fix, review")}</span></span><span class="hint">{tr("%1 steps", measurementLoop().nodes.length)}</span></button>
      <For each={w.templates()}>{(t) => <button class="wf-tpl" onClick={() => void w.useTemplate(t.key)}><span class="kico"><Icon name="layers" size={16} /></span>
        <span class="col"><span class="t-name">{t.name}</span><span class="t-meta">{t.description}</span></span><span class="hint">{tr("%1 steps", t.steps ?? 0)}</span></button>}</For>
    </div>
    <div class="wf-hintline"><Icon name="sparkles" size={16} /><span class="grow">{tr("Try the designer: “build a performance loop with my review after each experiment”.")}</span>
      <button class="btn small" onClick={() => w.setView({ right: "designer" })}>{tr("Open designer")}</button></div>
  </div></div>;
}
