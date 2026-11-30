// Session Workflow tab in a real layout with synthetic answers, to look at
// its canvas, inspector, designer, preview and run panels and the chat's
// status panel. No CLI, no session, no owner data: the only IPC answered is
// the settings read and `session_workflow`. Served by Vite:
//   npx vite --port <free port> --strictPort, then open
//   http://127.0.0.1:<port>/scripts/workflow-smoke.html?state=draft|flow|executors|roles|running|review|designer|empty|list|preview|held[&skin=whitewh-light]
// and capture it (Page.captureScreenshot over CDP, scripts/cdp-drive.mjs).
import { measurementLoop, type Definition } from "../store/sessionWorkflow";

const query = new URLSearchParams(location.search);
const state = query.get("state") ?? "running";

const def: Definition = {
  schema: 1, revision: 3,
  nodes: [
    { id: "start", label: "Request", kind: { type: "start" } },
    { id: "outer", label: "Outer loop", kind: { type: "loop", max_iterations: 5, on_exhausted: "exit" } },
    { id: "measure", label: "Measure", parent: "outer", kind: { type: "command", command: "profile frame-bench", outcomes: ["ok", "failed"] } },
    { id: "hotspots", label: "Hotspots?", parent: "outer", kind: { type: "decision", otherwise: "none", rules: [{ outcome: "found", when: [
      { input: "measure", field: "interval_ms", op: ">", value: 30 }, { input: "measure", field: "share", op: ">", value: 0.1 }] }] } },
    { id: "analyse", label: "Analyse causes", parent: "outer", kind: { type: "agent", role: "analyst", instructions: "List hypotheses.", outcomes: ["listed", "no-cause"] } },
    { id: "each", label: "For each hypothesis", parent: "outer", kind: { type: "for_each", input: "analyse", field: "hypotheses", max_items: 8 } },
    { id: "candidate", label: "Make candidate", parent: "each", kind: { type: "agent", role: "engineer", outcomes: ["ready", "blocked"] } },
    { id: "mcand", label: "Measure candidate", parent: "each", kind: { type: "command", command: "profile frame-bench --candidate", outcomes: ["ok", "failed"] } },
    { id: "verdict", label: "Verdict", parent: "each", kind: { type: "decision", otherwise: "inconclusive", rules: [
      { outcome: "improved", when: [{ input: "mcand", field: "delta_ms", op: "<=", value: -0.5 }] },
      { outcome: "regressed", when: [{ input: "mcand", field: "delta_ms", op: ">=", value: 0.5 }] }] } },
    { id: "review", label: "Review", parent: "each", kind: { type: "review", reviewer: { type: "person" }, outcomes: ["accept", "return"] } },
    { id: "restore", label: "Restore changes", parent: "each", kind: { type: "command", command: "restore-candidate", outcomes: ["restored", "needs-you"] } },
    { id: "final", label: "Final review", kind: { type: "review", reviewer: { type: "person" }, outcomes: ["accept", "return"] } },
    { id: "finish", label: "Finish", kind: { type: "finish" } },
  ],
  edges: [
    { from: "start", outcome: "next", to: "outer" },
    { from: "outer", outcome: "enter", to: "measure" }, { from: "outer", outcome: "exit", to: "final" },
    { from: "measure", outcome: "ok", to: "hotspots" }, { from: "measure", outcome: "failed", to: "final" },
    { from: "hotspots", outcome: "found", to: "analyse" }, { from: "hotspots", outcome: "none", to: "final" },
    { from: "analyse", outcome: "listed", to: "each" }, { from: "analyse", outcome: "no-cause", to: "final" },
    { from: "each", outcome: "enter", to: "candidate" }, { from: "each", outcome: "done", to: "outer" },
    { from: "candidate", outcome: "ready", to: "mcand" }, { from: "candidate", outcome: "blocked", to: "restore" },
    { from: "mcand", outcome: "ok", to: "verdict" }, { from: "mcand", outcome: "failed", to: "restore" },
    { from: "verdict", outcome: "improved", to: "review" }, { from: "verdict", outcome: "regressed", to: "restore" }, { from: "verdict", outcome: "inconclusive", to: "mcand" },
    { from: "review", outcome: "accept", to: "each" }, { from: "review", outcome: "return", to: "restore" },
    { from: "restore", outcome: "restored", to: "each" }, { from: "restore", outcome: "needs-you", to: "final" },
    { from: "final", outcome: "accept", to: "finish" }, { from: "final", outcome: "return", to: "outer" },
  ],
};

const visits = [
  [1, "measure", "ok", { interval_ms: 41, share: 0.38 }], [2, "analyse", "listed", { hypotheses: [{ title: "Split the narrow phase" }, { title: "Cache the broadphase pairs" }] }],
  [3, "candidate", "ready", {}], [4, "mcand", "ok", { delta_ms: 1.2 }], [5, "restore", "restored", {}], [6, "candidate", "ready", {}], [7, "mcand", "ok", { delta_ms: -9.4 }],
] as const;
const runView = (next: unknown, extra: unknown[] = []) => ({
  id: "6f1c2a9e-0000-4000-8000-000000000001", request: "Find and fix frame hitches in frame-bench", revision: 3, next,
  iterations: { outer: 1, each: 2 }, lists: { each: { index: 2, count: 2, item: { title: "Cache the broadphase pairs" } } }, heads: ["h"],
  visits: [...visits.map(([visit, node, outcome, result]) => ({ key: `r/v${visit}`, visit: { visit, node, outcome, result, delivery: node === "candidate" || node === "analyse" ? "delivered" : "ran" } })), ...extra],
  visit_total: 9, definition: def,
});
// A long flow with one shared exit from every working step, to judge the
// automatic layout.
const work = (id: string, label: string, parent?: string) => ({ id, label, ...(parent ? { parent } : {}), kind: { type: "agent" as const, role: "engineer", outcomes: ["done", "blocked"] } });
const flow: Definition = {
  schema: 1, revision: 0,
  nodes: [
    { id: "start", label: "Request", kind: { type: "start" } },
    work("research", "Research"),
    { id: "hyp", label: "Hypothesis loop", kind: { type: "loop", max_iterations: 8, on_exhausted: "ask_person" } },
    { id: "test", label: "Hypothesis and test", parent: "hyp", kind: { type: "agent", role: "engineer", outcomes: ["satisfied", "again", "blocked"] } },
    work("feature", "Feature commit"),
    { id: "rev", label: "Review loop", kind: { type: "loop", max_iterations: 5, on_exhausted: "ask_person" } },
    { id: "review", label: "Review", parent: "rev", kind: { type: "review", reviewer: { type: "role", role: "auditor" }, outcomes: ["clean", "findings"] } },
    work("fixit", "Fix review findings", "rev"),
    work("final", "Final commit"),
    { id: "done", label: "Done", kind: { type: "finish" } },
    { id: "blocked", label: "Blocked", kind: { type: "finish" } },
  ],
  edges: [
    { from: "start", outcome: "next", to: "research" },
    { from: "research", outcome: "done", to: "hyp" }, { from: "research", outcome: "blocked", to: "blocked" },
    { from: "hyp", outcome: "enter", to: "test" },
    { from: "test", outcome: "satisfied", to: "feature" }, { from: "test", outcome: "again", to: "hyp" }, { from: "test", outcome: "blocked", to: "blocked" },
    { from: "feature", outcome: "done", to: "rev" }, { from: "feature", outcome: "blocked", to: "blocked" },
    { from: "rev", outcome: "enter", to: "review" },
    { from: "review", outcome: "clean", to: "final" }, { from: "review", outcome: "findings", to: "fixit" },
    { from: "fixit", outcome: "done", to: "rev" }, { from: "fixit", outcome: "blocked", to: "blocked" },
    { from: "final", outcome: "done", to: "done" }, { from: "final", outcome: "blocked", to: "blocked" },
  ],
};
const attachment = { revision: 3, enabled: true, heads: ["a"], executors: {}, definition: def };
const show = () => {
  switch (state) {
    case "empty": return { attachment: null, run: null, store: "lore/workflows" };
    case "draft": case "flow": case "executors": case "roles": case "designer": case "list": case "preview": return { attachment: null, run: null, store: "lore/workflows" };
    case "review": return { attachment, run: runView({ next: "wait", node: "review", visit: 9 }, [{ key: "r/v8", visit: { visit: 8, node: "verdict", outcome: "improved" } }, { key: "r/v9", visit: { visit: 9, node: "review" } }]), store: "lore/workflows" };
    case "held": return { attachment, run: runView({ next: "wait", node: "candidate", visit: 8 }, [{ key: "r/v8", visit: { visit: 8, node: "candidate", attempt: "a1b2c3d4e5", delivery: "uncertain: timed out" } }]), store: "lore/workflows" };
    default: return { attachment, run: runView({ next: "wait", node: "mcand", visit: 8 }, [{ key: "r/v8", visit: { visit: 8, node: "mcand", attempt: "c0ffee00", delivery: "reserved" } }]), store: "lore/workflows" };
  }
};
const proposal: Definition = {
  ...def,
  nodes: [...def.nodes.map((n) => (["mcand", "verdict"].includes(n.id) ? { ...n, parent: "attempts" } : n)),
    { id: "attempts", label: "Experiment attempts", parent: "each", kind: { type: "loop", max_iterations: 3, on_exhausted: "exit" } }],
  edges: [...def.edges.filter((e) => !(e.from === "verdict" && e.outcome === "inconclusive") && !(e.from === "candidate" && e.outcome === "ready")),
    { from: "candidate", outcome: "ready", to: "attempts" }, { from: "attempts", outcome: "enter", to: "mcand" }, { from: "attempts", outcome: "exit", to: "restore" },
    { from: "verdict", outcome: "inconclusive", to: "attempts" }],
};
const replies: Record<string, unknown> = {
  show: show(),
  "draft-get": state === "empty" ? { definition: null, layout: {}, executors: {}, heads: [] } : { definition: state === "draft" ? measurementLoop() : ["flow", "executors", "roles"].includes(state) ? flow : def, layout: {},
    executors: ["executors", "roles"].includes(state) ? { engineer: { mode: "chat-clean", persona: "Changes one thing at a time and measures it." },
      auditor: { mode: "new", agent: "codex", model: "gpt-5", effort: "high", persona: "Strict reviewer: checks the diff and the numbers, never edits." } } : {},
    heads: ["d"] },
  "design-get": state === "designer" ? { heads: ["t"], items: [
    { id: "q1", who: "person", text: "Wrap the experiment in a loop: measure and judge again up to 3 times before giving up on a hypothesis.", selection: ["mcand", "verdict"], delivery: "delivered" },
    { id: "p1", who: "agent", request: "q1", text: "Measurements on lab-01 are noisy right after a build. I put Measure candidate and Verdict in one loop, so an inconclusive verdict measures the same candidate again.", proposal: { status: "open", definition: proposal, base: def, problems: [] } },
  ] } : { items: [], heads: [] },
  validate: { problems: [] },
  "template-list": { templates: [{ key: "try-each", name: "Fix each failing test", description: "For each failing test: reproduce, fix, verify", steps: 6 }] },
  preview: { steps: [{ next: { next: "wait", node: "measure", visit: 1 }, iterations: { outer: 1 } }, { next: { next: "wait", node: "analyse", visit: 2 }, iterations: { outer: 1 } }] },
};

const native = window as unknown as { __TAURI_INTERNALS__?: unknown };
let settingsRevision = 0;
native.__TAURI_INTERNALS__ = {
  transformCallback: () => 1,
  invoke: async (command: string, args?: { call?: { op: string }; value?: unknown }) => {
    if (command === "settings_get") return { values: {}, revision: 0 };
    if (command === "settings_set") return { value: args?.value ?? null, revision: ++settingsRevision };
    if (command.startsWith("plugin:event|")) return 1;
    if (command === "session_workflow") return { outcome: "done", reply: replies[args?.call?.op ?? ""] ?? {} };
    throw new Error(`synthetic smoke refuses ${command}`);
  },
};

// The app's own order (main.tsx): base.css declares the cascade layers first.
await import("../ui/styles/base.css");
await import("../ui/styles/app.css");
await import("../ui/styles/sessions.css");
await import("../ui/styles/detail.css");
await import("../ui/styles/client.css");
const { render } = await import("solid-js/web");
const { WorkflowTab } = await import("../ui/sessions/WorkflowTab");
const { WorkflowChatPanel } = await import("../ui/sessions/workflow/ChatPanel");
const { rememberShow } = await import("../store/workflowStatus");
const { applySkin, skins } = await import("../skin/runtime");
applySkin(skins.find((found) => found.id === (query.get("skin") ?? "whitewh-dark")) ?? skins[0]);
const session = { key: "\nrun:smoke", name: "claude/game-engine/perf-pass", project: "game-engine", agent: "claude", computer: "", state: "running" } as never;
rememberShow("\nrun:smoke", replies.show as never);
render(() => <>
  <div style={{ flex: "1", display: "flex", "flex-direction": "column", "min-width": 0 }}><WorkflowTab session={session} /></div>
  <div style={{ width: "420px", padding: "10px", "border-left": "1px solid var(--z-color-divider)", display: "flex", "flex-direction": "column", "justify-content": "flex-end" }}>
    <WorkflowChatPanel session={session} />
  </div>
</>, document.getElementById("root")!);
// Reach the requested view once the tab has read its state.
setTimeout(() => {
  const click = (text: string) => [...document.querySelectorAll<HTMLButtonElement>("button")].find((b) => b.textContent?.trim().startsWith(text))?.click();
  if (state === "designer") click("Designer");
  if (state === "list") click("List");
  if (state === "executors") click("Executors");
  if (state === "roles") {
    document.querySelector(`[data-node="review"]`)?.dispatchEvent(new PointerEvent("pointerdown", { bubbles: true, button: 0 }));
    document.querySelector(`[data-node="review"]`)?.dispatchEvent(new PointerEvent("pointerup", { bubbles: true, button: 0 }));
  }
  if (state === "preview") { click("Preview"); }
  if (state === "review" || state === "held" || state === "running") {
    const node = state === "review" ? "review" : state === "held" ? "candidate" : "mcand";
    document.querySelector(`[data-node="${node}"]`)?.dispatchEvent(new PointerEvent("pointerdown", { bubbles: true, button: 0 }));
    document.querySelector(`[data-node="${node}"]`)?.dispatchEvent(new PointerEvent("pointerup", { bubbles: true, button: 0 }));
  }
}, 400);
