// Real Sessions list, context menu, confirmation and Undo path. Only the
// native port is synthetic. With Vite running on port 1420, use
// python3 scripts/menu-smoke.py --title "Zerus Stop and archive regression (synthetic)" \
//   --url http://127.0.0.1:1420/scripts/stop-archive-smoke.html
import { render } from "solid-js/web";
import { SessionList } from "../ui/sessions/SessionList";
import { ActionDialogs } from "../ui/sessions/ActionDialogs";
import { MenuLayer, Toasts } from "../ui/components/Overlays";
import { receive } from "../store/session";
import { applyMachines } from "../store/machines";
import { emptyGrouping } from "../store/organization";
import { setStateFilter, setSelectedKey } from "../store/ui";
import { listRows } from "../ui/sessions/model";
import { emptyBatch, type ViewRow } from "../types";
import { applySkin, skins } from "../skin/runtime";
import "../ui/styles/base.css";
import "../ui/styles/app.css";
import "../ui/styles/sessions.css";
import "../ui/styles/detail.css";
import "../ui/styles/client.css";
import "../ui/styles/motion.css";

const machine = "11111111-1111-4111-8111-111111111111";
const key = (n: number) => "run:fixture-" + n;
const id = (n: number) => "\n" + key(n);
const row = (n: number, extra: Partial<ViewRow> = {}): ViewRow => ({
  agent: "codex", name: "codex/example/session-" + n, title: "Session " + n,
  run_id: "fixture-" + n, conversation_id: "conversation-" + n,
  session_id: "00000000-0000-4000-8000-" + String(n).padStart(12, "0"),
  machine: "example", state: "running", tracked: true, process_state: "running",
  status: "ready", activity: "idle", phase: "idle", git_worktree: false, allowed_actions: ["terminate"], ...extra,
});
const upsert = (n: number, extra?: Partial<ViewRow>) => ({ computer: "", key: key(n), row: row(n, extra) });
const group = (n: number, rank = n + 1) => ({ computer: "", key: key(n), group: "example", rank });
const remove = (n: number) => ({ computer: "", key: key(n), reason: null });
const failures: string[] = [], cases: unknown[] = [];
const check = (ok: unknown, detail: string) => { if (!ok && !failures.includes(detail)) failures.push(detail); };
const sleep = (ms: number) => new Promise(resolve => setTimeout(resolve, ms));
const frame = () => new Promise<void>(resolve => requestAnimationFrame(() => resolve()));
const submitted = new Set<string>();
Object.assign(window, { __TAURI_INTERNALS__: {
  transformCallback: () => 1,
  invoke: async (command: string, args: { target?: { name: string }; action?: { kind: string } }) => {
    if (command.startsWith("plugin:event|")) return 1;
    if (command === "creations_view" || command === "pending_read_marks") return [];
    if (command === "attention_marks") return { marks: {}, replies: {} };
    if (command === "settings_get") return { values: {}, revision: 0 };
    if (command === "action_delay_begin") return;
    if (command === "action_delay_wait") return true;
    if (command === "run_action" && args.action?.kind === "terminate") {
      submitted.add(args.target!.name);
      return { outcome: "done", receipt: {} };
    }
    throw Error("Synthetic fixture refuses " + command);
  },
} });

async function run() {
  await document.fonts.ready;
  applySkin(skins[0]);
  setStateFilter("all");
  applyMachines({ ...emptyBatch(), machines: [{ computer: "", machine: { machine_id: machine } as never }] });
  const all = Array.from({ length: 160 }, (_, n) => n);
  const parent = row(45);
  const link = { name: parent.name, machine, session_id: parent.session_id!, conversation_id: parent.conversation_id!, run_id: parent.run_id!, state: "saved" as const };
  receive({ ...emptyBatch(), computers: [{ computer: "", status: "live", attempt: 0 }],
    grouping: { ...emptyGrouping(), loaded: true, ready: true, default_project: "example", headers: [
      { id: "example", name: "Example", palette: 0, color: null, accessible: true, is_default: true, collapsed: false },
    ] },
    upserts: all.map(n => upsert(n, n === 132 ? { parent: link } : undefined)), groups: all.map(n => group(n)),
  });
  const dispose = render(() => <div class="app"><main class="page"><div class="sessions-page">
    <SessionList /></div></main><MenuLayer /><ActionDialogs /><Toasts /></div>, document.getElementById("root")!);
  await sleep(350);
  const list = document.querySelector<HTMLElement>(".sp-scroll")!;
  const card = (n: number) => list.querySelector<HTMLElement>('.sp-rows > .vrow[data-key="' + CSS.escape(id(n)) + '"]');
  async function scroll(n: number) {
    list.scrollTop = listRows().findIndex(r => r.id === id(n)) * 94 + 19;
    await frame(); await frame();
    const edge = list.getBoundingClientRect().top;
    check(Math.abs(card(n)!.getBoundingClientRect().top - edge + 19) <= 1, "wrong leading row " + n);
  }
  async function steady(label: string, n: number, change: () => Promise<void>) {
    const neighbor = card(n)!;
    const before = neighbor.getBoundingClientRect().top;
    let frames = 0, maxShift = 0, pending = 0;
    const sample = () => {
      frames++;
      check(neighbor.isConnected && card(n) === neighbor, label + ": neighbour remounted");
      maxShift = Math.max(maxShift, Math.abs(neighbor.getBoundingClientRect().top - before));
      pending = requestAnimationFrame(sample);
    };
    sample();
    try {
      await change();
      await sleep(300);
    } finally { cancelAnimationFrame(pending); }
    check(frames > 2 && maxShift <= 1, label + ": neighbour moved by " + maxShift + "px");
    cases.push({ label, frames, before, maxShift });
  }
  async function confirm(n: number) {
    const target = card(n)!.querySelector<HTMLElement>(".rowhit")!;
    target.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 48, clientY: 210 }));
    await frame();
    const action = [...document.querySelectorAll<HTMLButtonElement>(".menu-item")].find(button => button.textContent?.trim() === "Stop and archive…");
    if (!action || action.getAttribute("aria-disabled") === "true") throw Error("Missing archive action for " + n + " " + document.querySelector(".menu")?.textContent);
    action.click(); await frame();
    const button = document.querySelector<HTMLButtonElement>("dialog[open] .solid-danger")!;
    if (button.textContent !== "Stop and archive" || button.disabled) throw Error("Missing confirmation for " + n);
    button.click();
    for (let i = 0; i < 80 && !submitted.has(row(n).name); i++) await frame();
    check(submitted.has(row(n).name), "missing submission " + n);
  }
  await scroll(70);
  await steady("three successive stops", 71, async () => {
    for (const n of [72, 73, 74]) {
      setSelectedKey(id(n));
      await confirm(n);
      receive({ ...emptyBatch(), upserts: [upsert(n, { state: "stopped", status: "ended" })] });
      await frame();
      receive({ ...emptyBatch(), removes: [remove(n)] });
      await frame();
    }
  });

  // The child is only near row 45 while it is nested under the live parent.
  // Its archived-parent container is placed at the child's own rank, 132.
  await scroll(45);
  await steady("archived parent", 46, async () => {
    await confirm(45);
    receive({ ...emptyBatch(), removes: [remove(45)], upserts: [upsert(132, { parent: { ...link, state: "archived" } })] });
  });

  await scroll(90);
  await steady("rank change before removal", 91, async () => {
    await confirm(90);
    receive({ ...emptyBatch(), groups: [group(90, 9999)] });
    await frame();
    receive({ ...emptyBatch(), removes: [remove(90)] });
  });

  // The list cannot retain its numeric offset when its last page shrinks.
  // It should move only by the removed height and keep the last page filled.
  list.scrollTop = list.scrollHeight;
  await frame(); await frame();
  const last = card(156)!;
  const start = list.scrollTop;
  for (const n of [159, 158, 157]) await confirm(n);
  for (const n of [158, 159, 157]) {
    receive({ ...emptyBatch(), removes: [remove(n)] });
    await frame();
    check(last.isConnected && Math.abs(list.scrollTop + list.clientHeight - list.scrollHeight) <= 1,
      "lost the end of the list after " + n);
  }
  await sleep(300);
  check(card(156) === last && Math.abs(start - list.scrollTop - 3 * 94) <= 1, "last page jump");
  cases.push({ label: "out-of-order removals at the end", shift: start - list.scrollTop });
  dispose();
}
run().catch(error => failures.push(String(error) + " " + error.stack)).finally(() =>
  (window as unknown as { webkit: { messageHandlers: { result: { postMessage(text: string): void } } } }).webkit.messageHandlers.result.postMessage(JSON.stringify({ failures, cases })));
