// @vitest-environment happy-dom
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";

vi.mock("../lib/icons", () => ({ Icon: () => "icon", AGENT_LABEL: { claude: "Claude" } }));
vi.mock("../../i18n", () => ({ tr: (text: string, ...args: unknown[]) => args.reduce<string>((t, a, i) => t.replace(`%${i + 1}`, String(a)), text), trNoop: (text: string) => text }));
vi.mock("../../store/catalog", () => ({ catalog: { rows: {} } }));
vi.mock("../../store/ui", () => ({ setDetailTab: vi.fn() }));
vi.mock("../../store/accounts", () => ({ accountsPage: () => ({ accounts: [] }), loadAccounts: vi.fn(async () => {}) }));
const calls: { op: string; input: Record<string, unknown> }[] = [];
let replies: Record<string, unknown> = {};
vi.mock("../../bridge", () => ({
  teamRoleModels: vi.fn(async () => []),
  sessionWorkflow: vi.fn(async (call: { op: string; input: Record<string, unknown> }) => {
    calls.push({ op: call.op, input: call.input });
    return { outcome: "done", reply: replies[call.op] ?? {} };
  }),
}));

import { measurementLoop } from "../../store/sessionWorkflow";
import { WorkflowTab } from "./WorkflowTab";
import { WorkflowChatPanel } from "./workflow/ChatPanel";
import { Designer } from "./workflow/Designer";
import { RoleSetup, notIndependent } from "./workflow/Executors";
import type { Definition, RoleExecutor } from "../../store/sessionWorkflow";
import { rememberShow } from "../../store/workflowStatus";
import type { Session } from "./types";

class Observer { observe() {} disconnect() {} }
const session = { key: "\nrun:1", name: "claude/demo/perf", project: "demo", agent: "claude", computer: "", state: "running" } as unknown as Session;
let dispose: (() => void) | undefined;
beforeEach(() => {
  (globalThis as { ResizeObserver?: unknown }).ResizeObserver = Observer;
  calls.length = 0;
  const def = { ...measurementLoop(), revision: 1 };
  const run = {
    id: "r1", request: "Speed up the import", revision: 1, next: { next: "wait", node: "review", visit: 3 }, iterations: { "measure-loop": 1 }, lists: {}, heads: ["h"],
    visits: [
      { key: "r1/v000001", visit: { visit: 1, node: "measure", outcome: "ok", result: { interval_ms: 40, share: 0.2 }, delivery: "ran" } },
      { key: "r1/v000002", visit: { visit: 2, node: "fix", outcome: "done", delivery: "delivered" } },
      { key: "r1/v000003", visit: { visit: 3, node: "review" } },
    ], visit_total: 3, definition: def,
  };
  replies = {
    show: { attachment: { revision: 1, enabled: true, heads: ["a"], executors: {}, definition: def }, run, store: "C:/store" },
    "draft-get": { definition: def, layout: {}, executors: {}, heads: ["d"] },
    "design-get": { items: [], heads: [] },
    validate: { problems: [] },
    "template-list": { templates: [] },
  };
});
afterEach(() => {
  dispose?.();
  dispose = undefined;
  document.body.replaceChildren();
});
const settle = () => new Promise((resolve) => setTimeout(resolve, 0));

it("draws the attached workflow with the run waiting for the person's review", async () => {
  const host = document.createElement("div");
  document.body.append(host);
  dispose = render(() => createComponent(WorkflowTab, { session }), host);
  await settle(); await settle();
  expect(calls.map((c) => c.op)).toEqual(expect.arrayContaining(["show", "draft-get", "design-get"]));
  expect(host.querySelector(".wf-bind")?.textContent).toContain("Revision 1 attached");
  expect(host.querySelector(".wf-bind")?.textContent).toContain("Waiting for you");
  // Every step is on the canvas; the loop is a frame around its body.
  expect(host.querySelectorAll(".wfn").length).toBe(6);
  expect(host.querySelectorAll(".wff").length).toBe(1);
  expect(host.querySelector('[data-node="review"]')?.className).toContain("waiting");
  expect(host.querySelector('[data-node="measure"]')?.className).toContain("visited");
  expect(host.querySelector(".wff .iter")?.textContent).toContain("iteration 1 of 3");
  // Selecting the waiting step shows the review card first.
  (host.querySelector('[data-node="review"]') as HTMLElement).dispatchEvent(new PointerEvent("pointerdown", { bubbles: true, button: 0 }));
  await settle();
  expect(host.querySelector(".wf-rbody .wf-rv h4")?.textContent).toBe("Person reviews");
  // The list view shows the same steps with their routes.
  [...host.querySelectorAll<HTMLButtonElement>(".wf-seg button")].find((b) => b.textContent?.includes("List"))!.click();
  await settle();
  expect(host.querySelectorAll(".wf-tr:not(.hd)").length).toBe(7);
  expect(host.querySelector(".wf-tr.current")?.textContent).toContain("Person reviews");
});

it("keeps a designer proposal on the canvas with the Inspector open and opens a proposed step on a double click", async () => {
  const draft = (replies["draft-get"] as { definition: Definition }).definition;
  const added = { id: "card", label: "Commit card on the dashboard, with every field the team asked for", kind: { type: "agent", role: "engineer", instructions: "Write the card.", outcomes: ["done", "blocked"] } };
  const proposal = { ...draft, nodes: [...draft.nodes, added] } as unknown as Definition;
  replies["design-get"] = { items: [{ id: "p1", who: "agent", text: "A card step", proposal: { status: "open", definition: proposal, base: draft } }], heads: ["t"] };
  const host = document.createElement("div");
  document.body.append(host);
  // A session of its own: the tab remembers each session's view (canvas or list).
  dispose = render(() => createComponent(WorkflowTab, { session: { ...session, key: "\nrun:proposal" } as Session }), host);
  await settle(); await settle();
  // The side panel shows the Inspector, yet the proposed step is drawn.
  const node = host.querySelector<HTMLElement>('[data-node="card"]');
  expect(node).not.toBeNull();
  expect(node!.title).toBe(added.label);
  node!.dispatchEvent(new MouseEvent("dblclick", { bubbles: true }));
  await settle();
  // The Inspector reads the proposed step whole, read-only while the proposal waits.
  const fields = [...host.querySelectorAll<HTMLTextAreaElement | HTMLInputElement>(".wf-rbody textarea, .wf-rbody input")];
  expect(fields.some((f) => f.value === "Write the card.")).toBe(true);
  expect(fields.every((f) => f.disabled || f.readOnly)).toBe(true);
});

it("shows the run in the chat and reports the person's verdict with its reason", async () => {
  rememberShow(session.key, replies.show as never);
  const host = document.createElement("div");
  document.body.append(host);
  replies.report = { next: { next: "finished", node: "finish" } };
  dispose = render(() => createComponent(WorkflowChatPanel, { session }), host);
  await settle();
  expect(host.querySelector(".wfs-panel")?.textContent).toContain("Person reviews");
  const card = host.querySelector(".wf-rv")!;
  const again = [...card.querySelectorAll<HTMLButtonElement>("footer button")].find((b) => b.textContent?.includes("again"))!;
  expect(again.disabled).toBe(true);
  const reason = card.querySelector("textarea")!;
  reason.value = "Still slow";
  reason.dispatchEvent(new Event("input", { bubbles: true }));
  await settle();
  expect(again.disabled).toBe(false);
  again.click();
  await settle(); await settle();
  const report = calls.find((c) => c.op === "report")!;
  expect(report.input).toMatchObject({ run: "r1", node: "review", outcome: "again", result: { reason: "Still slow", by: "person" }, heads: ["h"] });
});

it("sends the designer request on Enter and keeps Shift+Enter for a new line", () => {
  const host = document.createElement("div");
  document.body.append(host);
  const sent: string[] = [];
  dispose = render(() => createComponent(Designer, {
    thread: [], busy: false, waiting: false, empty: false, agentName: "Claude", def: measurementLoop(), selection: [], view: null, showDiff: false,
    onSend: (text: string) => sent.push(text), onToggle() {}, onAccept() {}, onReject() {}, onRevise() {}, onShowDiff() {},
  }), host);
  const area = host.querySelector<HTMLTextAreaElement>(".dz-cmp textarea")!;
  area.value = "Wrap the fix in a loop";
  area.dispatchEvent(new Event("input", { bubbles: true }));
  const shift = new KeyboardEvent("keydown", { key: "Enter", shiftKey: true, bubbles: true, cancelable: true });
  area.dispatchEvent(shift);
  expect(shift.defaultPrevented).toBe(false);
  expect(sent).toEqual([]);
  const enter = new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true });
  area.dispatchEvent(enter);
  expect(enter.defaultPrevented).toBe(true);
  expect(sent).toEqual(["Wrap the fix in a loop"]);
});

it("sets how a role is performed and warns when a review shares the work's context", () => {
  const host = document.createElement("div");
  document.body.append(host);
  const changes: RoleExecutor[] = [];
  dispose = render(() => createComponent(RoleSetup, {
    role: "auditor", executor: { mode: "chat", persona: "Strict." }, self: { key: session.key, name: session.name }, readOnly: false,
    onChange: (executor: RoleExecutor) => changes.push(executor),
  }), host);
  const button = (label: string) => [...host.querySelectorAll<HTMLButtonElement>(".wf-role-modes button")].find((b) => b.textContent === label)!;
  expect([...host.querySelectorAll(".wf-role-modes button")].map((b) => b.textContent)).toEqual(["This chat", "This chat, clean", "A session", "New session"]);
  button("New session").click();
  button("This chat, clean").click();
  expect(changes[0]).toMatchObject({ mode: "new", agent: "claude", account: "", effort: "", persona: "Strict." });
  expect(changes[1]).toEqual({ mode: "chat-clean", persona: "Strict." });

  const def = {
    schema: 1, revision: 0, edges: [],
    nodes: [
      { id: "work", label: "Work", kind: { type: "agent", role: "engineer", outcomes: ["done"] } },
      { id: "check", label: "Check", kind: { type: "review", reviewer: { type: "role", role: "auditor" }, outcomes: ["accept", "return"] } },
    ],
  } as unknown as Definition;
  expect(notIndependent(def, {}, "auditor")).toBe(true);
  expect(notIndependent(def, { auditor: { mode: "chat-clean" } }, "auditor")).toBe(false);
  expect(notIndependent(def, { auditor: { mode: "new", agent: "codex" } }, "auditor")).toBe(false);
  expect(notIndependent(def, { auditor: "codex/demo/helper", engineer: { mode: "session", session: "codex/demo/helper" } }, "auditor")).toBe(true);
  expect(notIndependent(def, {}, "engineer")).toBe(false);
});
