// The Session Workflow tab's state for one chat: the draft with its layout
// and role bindings (saved automatically), undo history, the attachment and
// run as hgs reports them, preview samples, the designer conversation and its
// open proposal. Every write names the heads it read; a refusal reads again.
import { batch, createMemo, createSignal, onCleanup } from "solid-js";
import { tr } from "../../../i18n";
import {
  addNode, emptyDefinition, ended, isContainer, measurementLoop, parentFor, removeNode, setEdge, updateNode,
  type Definition, type PreviewStep, type Problem, type Sample,
} from "../../../store/sessionWorkflow";
import { applyItems, defaultChoice, diffProposal } from "../../../store/workflowDiff";
import { autoLayout, boxes, NODE_W, reshaped, type Layout, type Point } from "../../../store/workflowLayout";
import { Uncertain, clearStepFocus, rememberShow, stepFocus, workflowCall, workflowShow, type WorkflowSession, type WorkflowShow } from "../../../store/workflowStatus";
import type { PaletteKind } from "./kinds";
import type { ProposalView, ThreadItem } from "./Designer";

export type SaveState = "saved" | "saving" | "unsaved" | "failed";
export interface Template { key: string; name: string; description?: string; steps?: number }
interface Snapshot { def: Definition; layout: Layout; executors: Record<string, string> }

/** Per chat: the view choices survive switching chats. */
const VIEWS = new Map<string, { view: "canvas" | "list"; right: "inspector" | "designer" | "executors"; bottom: boolean; tab: "preview" | "run" }>();

export function createWorkflow(session: () => WorkflowSession) {
  const call = (op: string, input: Record<string, unknown> = {}) => workflowCall(session(), op, input);

  const [def, setDef] = createSignal<Definition>(emptyDefinition());
  const [hasDraft, setHasDraft] = createSignal(false);
  const [layout, setLayout] = createSignal<Layout>({});
  const [executors, setExecutors] = createSignal<Record<string, string>>({});
  const [draftHeads, setDraftHeads] = createSignal<string[]>([]);
  const [saveState, setSaveState] = createSignal<SaveState>("saved");
  const [problems, setProblems] = createSignal<Problem[]>([]);
  const [selection, setSelection] = createSignal<string[]>([]);
  const [reveal, setReveal] = createSignal<{ id: string; at: number } | undefined>();
  const [message, setMessage] = createSignal<{ text: string; tone: "info" | "warn" | "danger" } | null>(null);
  const [busy, setBusy] = createSignal(false);
  const [loaded, setLoaded] = createSignal(false);
  const [unsupported, setUnsupported] = createSignal("");
  const [undo, setUndo] = createSignal<Snapshot[]>([]);
  const [redo, setRedo] = createSignal<Snapshot[]>([]);
  const [samples, setSamples] = createSignal<Sample[]>([]);
  const [steps, setSteps] = createSignal<PreviewStep[] | null>(null);
  const [thread, setThread] = createSignal<ThreadItem[]>([]);
  const [threadHeads, setThreadHeads] = createSignal<string[]>([]);
  const [chosen, setChosen] = createSignal<Set<string>>(new Set());
  const [showDiff, setShowDiff] = createSignal(true);
  const [templates, setTemplates] = createSignal<Template[]>([]);
  const stored = () => VIEWS.get(session().key) ?? { view: "canvas" as const, right: "inspector" as const, bottom: false, tab: "run" as const };
  const [ui, setUi] = createSignal(stored());
  const setView = (change: Partial<ReturnType<typeof stored>>) => { const next = { ...ui(), ...change }; setUi(next); VIEWS.set(session().key, next); };

  const show = (): WorkflowShow | undefined => workflowShow(session().key);
  const attachment = () => show()?.attachment ?? null;
  const run = () => show()?.run ?? null;
  const runActive = () => !!run() && !ended(run()!.next);
  const behind = () => runActive() && (attachment()?.revision ?? 0) > (run()?.revision ?? 0);
  const selected = () => selection()[selection().length - 1] ?? "";
  const label = (id: string, from: Definition = def()) => { const n = from.nodes.find((x) => x.id === id); return n ? n.label || n.id : id; };

  const notify = (text: string, tone: "info" | "warn" | "danger" = "info") => setMessage(text ? { text, tone } : null);

  // ---- reading -------------------------------------------------------------
  const readShow = async () => {
    const reply = await call("show") as unknown as WorkflowShow;
    rememberShow(session().key, reply);
    return reply;
  };
  const readDesign = async () => {
    const reply = await call("design-get");
    setThread((reply.items as ThreadItem[]) ?? []);
    setThreadHeads((reply.heads as string[]) ?? []);
  };
  const load = async () => {
    const [, draft] = await Promise.all([readShow(), call("draft-get"), readDesign().catch(() => {})]);
    batch(() => {
      const saved = draft.definition as Definition | null;
      setHasDraft(!!saved);
      setDef(saved ?? emptyDefinition());
      setLayout((draft.layout as Layout) ?? {});
      setExecutors((draft.executors as Record<string, string>) ?? {});
      setDraftHeads((draft.heads as string[]) ?? []);
      setSaveState("saved");
      setUndo([]);
      setRedo([]);
      setSteps(null);
      setSamples([]);
      setLoaded(true);
    });
    void validate();
    void loadTemplates();
  };
  const loadTemplates = async () => {
    try { setTemplates(((await call("template-list")).templates as Template[]) ?? []); } catch { setTemplates([]); }
  };

  /** One guarded action; a refusal or an uncertain write reads the tab again. */
  const act = async (work: () => Promise<string | void>) => {
    if (busy()) return;
    setBusy(true);
    try {
      const done = await work();
      notify(done ?? "");
    } catch (error) {
      const text = error instanceof Error ? error.message : String(error);
      notify(error instanceof Uncertain ? tr("The change may have been saved: %1. Reading the workflow again.", text) : text, "danger");
      await load().catch(() => {});
    } finally {
      setBusy(false);
    }
  };

  // ---- editing and saving --------------------------------------------------
  let saveTimer: ReturnType<typeof setTimeout> | undefined;
  let validateTimer: ReturnType<typeof setTimeout> | undefined;
  let saving: Promise<void> | null = null;
  onCleanup(() => { clearTimeout(saveTimer); clearTimeout(validateTimer); });
  const validate = async () => {
    try { setProblems(((await call("validate", { definition: def() })).problems as Problem[]) ?? []); } catch { /* shown on save */ }
  };
  const save = async () => {
    clearTimeout(saveTimer);
    if (saving) await saving;
    if (saveState() === "saved") return;
    setSaveState("saving");
    saving = (async () => {
      try {
        const reply = await call("draft-save", { definition: def(), layout: layout(), executors: executors(), heads: draftHeads() });
        setDraftHeads(reply.heads as string[]);
        setProblems((reply.problems as Problem[]) ?? []);
        setHasDraft(true);
        setSaveState(saveTimer ? "unsaved" : "saved");
      } catch (error) {
        setSaveState("failed");
        notify(error instanceof Error ? error.message : String(error), "danger");
      } finally {
        saving = null;
      }
    })();
    await saving;
  };
  const schedule = () => {
    setSaveState("unsaved");
    clearTimeout(saveTimer);
    saveTimer = setTimeout(() => { saveTimer = undefined; void save(); }, 700);
    clearTimeout(validateTimer);
    validateTimer = setTimeout(() => void validate(), 250);
  };
  const snapshot = (): Snapshot => ({ def: def(), layout: layout(), executors: executors() });
  const restore = (s: Snapshot) => batch(() => { setDef(s.def); setLayout(s.layout); setExecutors(s.executors); });
  /** Any change to the draft: kept for undo, saved shortly after. */
  const change = (next: Partial<Snapshot>) => {
    setUndo((u) => [...u.slice(-99), snapshot()]);
    setRedo([]);
    batch(() => {
      if (next.def) setDef(next.def);
      if (next.layout) setLayout(next.layout);
      if (next.executors) setExecutors(next.executors);
      setSteps(null);
    });
    schedule();
  };
  const undoOnce = () => { const u = undo(); if (!u.length) return; setRedo((r) => [...r, snapshot()]); restore(u[u.length - 1]); setUndo(u.slice(0, -1)); schedule(); };
  const redoOnce = () => { const r = redo(); if (!r.length) return; setUndo((u) => [...u, snapshot()]); restore(r[r.length - 1]); setRedo(r.slice(0, -1)); schedule(); };

  /** A new draft replaces the current one (Blank, a template, Tidy up). */
  const replace = (next: Definition, nextLayout: Layout = {}) => {
    change({ def: { ...next, revision: 0 }, layout: nextLayout });
    setHasDraft(true);
    setSelection([]);
  };
  const tidy = () => change({ layout: autoLayout(def()) });

  /** Positions every step has, so a new step can sit beside them. */
  const placed = (d: Definition, l: Layout): Layout => {
    const all = boxes(d, l);
    const out: Layout = { ...l };
    for (const n of d.nodes) if (!isContainer(n.kind) && !out[n.id] && all[n.id]) out[n.id] = { x: all[n.id].x, y: all[n.id].y };
    return out;
  };
  const add = (kind: PaletteKind, at?: Point, parent?: string) => {
    const owner = at ? parent : kind === "finish" ? undefined : parentFor(def(), selected());
    let [next, id] = addNode(def(), kind, owner);
    const fixed = placed(def(), layout());
    let point = at;
    if (!point) {
      const near = boxes(def(), fixed)[selected()];
      point = near ? { x: near.x + (isContainer(def().nodes.find((n) => n.id === selected())!.kind) ? 24 : near.w + 60), y: near.y + (isContainer(def().nodes.find((n) => n.id === selected())!.kind) ? 44 : 0) } : { x: 40, y: 40 };
    }
    const nodeLayout: Layout = { ...fixed, [id]: point };
    // A new loop or list gets one step in its body so its frame has a place.
    if (kind === "loop" || kind === "for_each") {
      const [withBody, body] = addNode(next, "agent", id);
      next = setEdge(withBody, id, "enter", body);
      nodeLayout[body] = { x: point.x + 20, y: point.y + 40 };
      // Room beside the first step for the next ones; the person sizes it further.
      nodeLayout[id] = { x: point.x, y: point.y, w: 420, h: 150 };
      next = setEdge(next, body, "done", id);
    }
    change({ def: next, layout: nodeLayout });
    setSelection([id]);
    setReveal({ id, at: Date.now() });
  };
  const remove = (ids: string[]) => {
    let next = def();
    for (const id of ids) next = removeNode(next, id);
    const nextLayout = { ...layout() };
    for (const id of ids) delete nextLayout[id];
    change({ def: next, layout: nextLayout });
    setSelection([]);
  };
  const connect = (from: string, outcome: string, to: string) => change({ def: setEdge(def(), from, outcome, to) });
  const reparent = (id: string, parent: string | undefined, nextLayout: Layout) => change({
    def: updateNode(def(), id, (n) => { const { parent: _old, ...rest } = n; return parent ? { ...rest, parent } : rest; }),
    layout: nextLayout,
  });

  // ---- attachment and run --------------------------------------------------
  const apply = () => act(async () => {
    await save();
    const reply = await call("apply", { draft_heads: draftHeads() });
    if (Array.isArray(reply.problems) && reply.problems.length) {
      setProblems(reply.problems as Problem[]);
      return tr("Fix the problems before applying.");
    }
    await readShow();
    return tr("Applied as revision %1 with execution off.", String(reply.revision));
  });
  const enable = (enabled: boolean) => act(async () => {
    await call("enable", { enabled, heads: attachment()?.heads ?? [] });
    await readShow();
    return enabled ? tr("Execution is on: start a run here or with Run with workflow in the chat.") : tr("Execution is off: an active run holds at its next step.");
  });
  const start = (request: string) => act(async () => {
    await call("start", { request, heads: attachment()?.heads ?? [] });
    await readShow();
    setView({ bottom: true, tab: "run" });
    return tr("Run started.");
  });
  const runCall = (op: string, extra: Record<string, unknown>, done: (reply: Record<string, unknown>) => string | undefined) => act(async () => {
    const reply = await call(op, { run: run()!.id, heads: run()!.heads, ...extra });
    await readShow();
    return done(reply);
  });
  const execute = () => runCall("execute", {}, (reply) => typeof reply.delivery === "string"
    ? reply.delivery === "delivered" ? tr("Sent to the agent; it reports the outcome.") : tr("Not sent: %1", String(reply.delivery))
    : tr("The command reported %1.", String(reply.outcome)));
  const report = (node: string, outcome: string, result: unknown) => runCall("report", { node, outcome, result },
    (reply) => typeof reply.note === "string" && reply.note ? reply.note : reply.record ? tr("Recorded in CodeLore as %1.", String(reply.record)) : undefined);
  const delivery = (visit: number, attempt: string, arrived: boolean) => runCall("delivery", { visit, attempt, arrived },
    () => arrived ? tr("Waiting for the agent's report.") : tr("The step can be sent again."));
  const resume = () => runCall("resume", {}, () => tr("The run goes on."));
  const stop = () => runCall("stop", {}, () => tr("The run is stopped."));
  const rebase = () => runCall("rebase", {}, (reply) => tr("The run goes on with revision %1.", String(reply.revision)));

  // ---- preview -------------------------------------------------------------
  const previewWith = async (list: Sample[]) => {
    await save();
    const reply = await call("preview", { definition: def(), samples: list });
    if (Array.isArray(reply.problems)) { setProblems(reply.problems as Problem[]); setSteps(null); return tr("Fix the problems before previewing."); }
    batch(() => { setSamples(list); setSteps((reply.steps as PreviewStep[]) ?? []); });
  };
  const preview = () => act(async () => { setView({ bottom: true, tab: "preview" }); return previewWith([]); });
  const choose = (index: number, outcome: string, result: unknown = {}) => act(async () => {
    const list = samples().slice(0, index);
    const at = steps()?.[index]?.next;
    if (at?.next !== "wait") return;
    return previewWith([...list, { node: at.node, outcome, result }]);
  });
  /** Takes each waiting step's first outcome until the walk ends or 60 steps. */
  const walk = () => act(async () => {
    let list = samples();
    for (let i = 0; i < 60; i++) {
      const last = steps()?.[steps()!.length - 1]?.next;
      if (last?.next !== "wait") break;
      const node = def().nodes.find((n) => n.id === last.node);
      const outcome = node ? (node.kind as { outcomes?: string[] }).outcomes?.[0] : undefined;
      if (!outcome) break;
      list = [...list, { node: last.node, outcome, result: {} }];
      const stop = await previewWith(list);
      if (stop) return stop;
    }
  });

  // ---- designer ------------------------------------------------------------
  /** The newest open proposal, as a diff against the current draft. */
  const proposalView = createMemo<ProposalView | null>(() => {
    const item = [...thread()].reverse().find((i) => i.who === "agent" && i.proposal?.status === "open" && i.proposal.definition);
    if (!item?.proposal?.definition) return null;
    const proposal = item.proposal.definition;
    return { item, proposal, items: diffProposal(def(), proposal, item.proposal.base ?? null), chosen: chosen() };
  });
  /** The default choice follows the proposal and the items it has against the
   * draft as loaded; the person's own ticks stay until either changes. */
  let chosenFor = "";
  const syncChoice = () => {
    const view = proposalView();
    if (!view || !loaded()) return;
    const signature = [view.item.id, ...view.items.map((i) => `${i.key}:${i.change}:${i.conflict}`)].join("|");
    if (chosenFor !== signature) { chosenFor = signature; setChosen(defaultChoice(view.items)); }
  };
  const waitingForDesigner = () => {
    const last = thread()[thread().length - 1];
    return !!last && last.who === "person" && (last.delivery === "delivered" || last.delivery === "reserved");
  };
  const design = (text: string) => act(async () => {
    await save();
    const reply = await call("design", { text, selection: selection() });
    await readDesign();
    return reply.delivery === "delivered" ? undefined : tr("Not sent to the agent: %1", String(reply.delivery));
  });
  const toggle = (key: string) => { const next = new Set(chosen()); if (next.has(key)) next.delete(key); else next.add(key); setChosen(next); };
  const decide = (accept: boolean) => act(async () => {
    const view = proposalView();
    if (!view) return;
    if (accept) {
      const merged = applyItems(def(), view.proposal, view.items, view.chosen);
      // Steps added, removed or moved: the draft takes a fresh layout (Undo
      // brings back the old one); otherwise the person's positions stay.
      change({ def: merged, layout: reshaped(def(), merged) ? autoLayout(merged) : placed(merged, layout()) });
      await save();
    }
    const all = view.chosen.size === view.items.length;
    await call("proposal-decide", { proposal: view.item.id, decision: !accept ? "rejected" : all ? "accepted" : "partly accepted", heads: threadHeads() });
    await readDesign();
    return accept ? tr("The proposal is in the draft. Apply it to use it in a run.") : tr("Proposal rejected.");
  });

  // ---- templates -----------------------------------------------------------
  const useTemplate = (key: string) => act(async () => {
    if (key === "measurement-loop") { replace(measurementLoop()); return; }
    const reply = await call("template-get", { key });
    replace(reply.definition as Definition, (reply.layout as Layout) ?? {});
  });
  const saveTemplate = (name: string, description: string, replaceExisting = false) => act(async () => {
    const reply = await call("template-save", { name, description, definition: def(), layout: layout(), replace: replaceExisting });
    if (Array.isArray(reply.problems) && reply.problems.length) { setProblems(reply.problems as Problem[]); return tr("Fix the problems before saving a template."); }
    await loadTemplates();
    return tr("Saved as template %1.", String(reply.name));
  });

  // ---- polling while something moves elsewhere ------------------------------
  const poll = setInterval(() => {
    if (!loaded() || busy() || document.hidden) return;
    if (runActive()) void readShow().catch(() => {});
    if (waitingForDesigner()) void readDesign().catch(() => {});
  }, 5000);
  onCleanup(() => clearInterval(poll));

  /** The chat asked to open a step here. */
  const takeFocus = () => {
    const focus = stepFocus();
    if (!focus || focus.key !== session().key) return;
    clearStepFocus();
    setSelection([focus.node]);
    setReveal({ id: focus.node, at: Date.now() });
    setView({ right: "inspector" });
  };

  return {
    session, def, hasDraft, layout, executors, problems, selection, setSelection, selected, reveal, setReveal, message, notify, busy, loaded,
    unsupported, setUnsupported, saveState, undo, redo, undoOnce, redoOnce, samples, steps, thread, chosen, showDiff, setShowDiff, templates,
    ui, setView, show, attachment, run, runActive, behind, label, load, act, change, replace, tidy, add, remove, connect, reparent,
    setExecutorsDraft: (next: Record<string, string>) => change({ executors: next }),
    apply, enable, start, execute, report, delivery, resume, stop, rebase, preview, choose, walk, previewWith,
    proposalView, syncChoice, waitingForDesigner, design, toggle, decide, useTemplate, saveTemplate, takeFocus, NODE_W,
  };
}

export type Workflow = ReturnType<typeof createWorkflow>;
