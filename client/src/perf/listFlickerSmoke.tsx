// Native WebKit regression for stable Sessions rows during compaction, local
// resnapshot, launch and archive, and for Details during Advisor reads.
// Served by Vite outside the app entry, with synthetic native replies. Run:
//   npx vite --port <free port> --strictPort, then
//   python3 scripts/menu-smoke.py --title "Zerus list flicker regression" \
//     --url http://127.0.0.1:<port>/scripts/list-flicker-smoke.html
// in its own private Xvfb by default, or with --real-display under
// flock -w 1800 /tmp/zerus-arch-display.lock.
import { Suspense } from "solid-js";
import { render } from "solid-js/web";
import { SessionList } from "../ui/sessions/SessionList";
import { Inspector } from "../ui/sessions/Inspector";
import { creationRowId } from "../ui/sessions/creations-ui";
import { applyBatch } from "../store/catalog";
import { creationAdmitted, creations } from "../store/creations";
import { setInspectorOpen, setInspectorTab } from "../store/inspector";
import { selectedKey, setSelectedKey } from "../store/ui";
import type { AdvisorBinding } from "../bridge";
import { emptyBatch, type Batch, type CreationCard, type ViewRow } from "../types";
import { applySkin, skins } from "../skin/runtime";
import "../ui/styles/base.css";
import "../ui/styles/app.css";
import "../ui/styles/sessions.css";
import "../ui/styles/detail.css";
import "../ui/styles/client.css";
import "../ui/styles/motion.css";

const native = window as unknown as { __TAURI_INTERNALS__?: { invoke: (command: string) => Promise<unknown> } };
let showCreations!: (cards: CreationCard[]) => void;
const creationsReply = new Promise<CreationCard[]>((resolve) => { showCreations = resolve; });
let replyAdvisor: ((value: { binding: AdvisorBinding | null }) => void) | undefined;
let replyWaits: (() => void) | undefined;
native.__TAURI_INTERNALS__ = { invoke: (command) => {
  if (command === "creations_view") return creationsReply;
  if (command === "advisor_binding") {
    return new Promise<{ binding: AdvisorBinding | null }>((resolve) => { replyAdvisor = resolve; });
  }
  if (command === "advisor_consulting") {
    return new Promise((resolve) => { replyWaits = () => resolve({ waits: [] }); });
  }
  return Promise.reject(new Error(`synthetic smoke refuses ${command}`));
} };

const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
const frame = () => new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
const failures: string[] = [], cases: unknown[] = [];
const check = (condition: unknown, message: string) => { if (!condition) failures.push(message); };
const batchOf = (part: Partial<Batch>): Batch => ({ ...emptyBatch(), ...part });

const COMPACTING = "run:compact";
const now = Math.floor(Date.now() / 1000);
function view(n: number, extra: Partial<ViewRow> = {}): ViewRow {
  return {
    name: `codex/example/session-${n}`, title: `Session ${n}`, agent: n % 3 ? "codex" : "claude", machine: "workstation",
    project: "example", folder: `/srv/example/${n}`, cwd: `/srv/example/${n}`, branch: "main", model: "example-model",
    state: "running", tracked: true, run_id: `run-${n}`, conversation_id: `conversation-${n}`, updated_at: now - n * 60,
    status: n % 4 === 1 ? "working" : "ready", phase: n % 4 === 1 ? "working" : "idle", activity: n % 4 === 1 ? "busy" : "idle",
    turn_started: n % 4 === 1 ? now - 30 : undefined, unread: n % 5 === 2, summary: `Example summary ${n}`, ...extra,
  } as ViewRow;
}
const rows = (compaction: "compacting" | "done") => Array.from({ length: 24 }, (_, n) => {
  const key = n === 3 ? COMPACTING : `run:run-${n}`;
  const extra: Partial<ViewRow> = n !== 3 ? {} : compaction === "compacting"
    ? { run_id: "compact", status: "working", phase: "compacting", activity: "busy", caption: "Compacting", turn_started: now - 90, compaction_started: now - 20 } as Partial<ViewRow>
    : { run_id: "compact", status: "working", phase: "working", activity: "busy", caption: "Working", turn_started: now - 90 };
  return { computer: "", key, row: view(n, extra) };
});

/** What a viewer sees of each row: its node, place and visible state. */
function snapshot() {
  const out = new Map<string, { node: Element; top: number; look: string }>();
  for (const el of document.querySelectorAll<HTMLElement>(".sp-scroll .vrow")) {
    const key = el.dataset.key ?? "";
    const badge = el.querySelector(".sbadge");
    const style = getComputedStyle(el);
    out.set(key, { node: el, top: el.getBoundingClientRect().top,
      // The Working clock ticks every second; only its caption is the row's look.
      look: `${badge?.className ?? ""}|${(badge?.textContent ?? "").replace(/\s*\([^)]*\)$/, "")}|${style.opacity}|${el.querySelector(".card,.rowhit")?.className ?? ""}` });
  }
  return out;
}

/** Samples every frame while `drive` runs; only the compacting row may change. */
async function sample(name: string, drive: () => Promise<void>, detector = false) {
  await frame(); await frame();
  const before = snapshot();
  let frames = 0, replacedFrames = 0, movedFrames = 0, otherFrames = 0, removals = 0;
  const changedKeys = new Set<string>();
  const observer = new MutationObserver((records) => {
    for (const record of records) for (const n of record.removedNodes) {
      if (n instanceof Element && (n.matches(".vrow, .sbadge, .card") || n.querySelector(".vrow, .card"))) removals++;
    }
  });
  observer.observe(document.querySelector(".sp-scroll")!, { childList: true, subtree: true });
  let running = true;
  const tick = () => {
    const now = snapshot();
    let replaced = false, moved = false, other = false;
    for (const [key, was] of before) {
      const is = now.get(key);
      if (!is || is.node !== was.node) replaced = true;
      else if (Math.abs(is.top - was.top) > 0.1) moved = true;
      if (key !== `\n${COMPACTING}` && is && is.look !== was.look) { other = true; changedKeys.add(key.trim()); }
    }
    frames++; if (replaced) replacedFrames++; if (moved) movedFrames++; if (other) otherFrames++;
    if (running) requestAnimationFrame(tick);
  };
  requestAnimationFrame(tick);
  await drive();
  await sleep(500);
  running = false; observer.disconnect();
  const result = { name, frames, removals, replacedFrames, movedFrames, otherFrames, otherRows: changedKeys.size };
  cases.push(result);
  check(frames >= 10, `${name}: only ${frames} painted frames`);
  check(removals === 0 && replacedFrames === 0, `${name}: removals=${removals}, replaced frames=${replacedFrames}`);
  check(movedFrames === 0, `${name}: ${movedFrames} frames moved rows`);
  // The detector proves this sampler sees a list-wide repaint at all.
  if (detector) check(otherFrames > 0 && changedKeys.size > 4, `${name}: the sampler missed a list-wide repaint`);
  else check(otherFrames === 0, `${name}: ${otherFrames} frames repainted ${changedKeys.size} other rows (${[...changedKeys].slice(0, 4).join(", ")})`);
}

async function lifecycle() {
  const scroller = document.querySelector<HTMLElement>(".sp-scroll")!;
  scroller.scrollTop = 500;
  await sleep(150);
  const before = snapshot();
  const anchor = [...before.entries()].find(([, row]) => row.top >= scroller.getBoundingClientRect().top + 8);
  if (!anchor) throw new Error("no visible list anchor");
  const [key, visible] = anchor;
  const after = () => snapshot().get(key);

  // Archiving a session above the viewport must neither replace nor displace
  // the first fully visible unaffected session.
  applyBatch(batchOf({ removes: [{ computer: "", key: "run:run-0", reason: null }] }));
  await frame(); await frame();
  const archived = after();
  check(archived?.node === visible.node, "archive replaced an unaffected visible row");
  check(archived && Math.abs(archived.top - visible.top) <= 1, "archive moved an unaffected visible row");

  // A launch's listed row may land in the same service batch as a removal.
  // Equal row counts still need the new keys and their current offsets.
  const created = "run:new-session";
  applyBatch(batchOf({
    removes: [{ computer: "", key: "run:run-1", reason: null }],
    upserts: [{ computer: "", key: created, row: view(24, { run_id: "new-session" }) }],
  }));
  await frame(); await frame();
  const launched = after();
  check(launched?.node === visible.node, "launch batch replaced an unaffected visible row");
  check(launched && Math.abs(launched.top - visible.top) <= 1, "launch batch moved an unaffected visible row");
  scroller.scrollTop = scroller.scrollHeight;
  await frame(); await frame();
  check(snapshot().has(`\n${created}`), "launch batch did not produce the new row");

  const creation: CreationCard = {
    id: "fixture-launch", launch_id: "launch-25", tag: "session-25", state: "launching",
    caption: "Starting", error: "", created: now, group: "", host: "", machine: "workstation",
    cmd: "codex", account: "", target: "/srv/example/25", show_pending: true, launch_dispatched: true,
    stop_requested: false, worktree_receipts: false, can_resume: false, can_edit: false, bound_session: "",
  };
  showCreations([creation]);
  await frame();
  check(creations().some((c) => c.id === creation.id), "creation card did not reach the creation store");
  creationAdmitted(creation.id, { group: creation.group });
  await frame(); await frame();
  check(snapshot().has(creationRowId(creation.id)), "the pending creation was not shown");
  const topAtLaunch = scroller.scrollTop;
  const bound = "run:run-25";
  applyBatch(batchOf({ upserts: [{ computer: "", key: bound, row: view(25, { launch_id: creation.launch_id }) }] }));
  await frame(); await frame();
  check(!snapshot().has(creationRowId(creation.id)) && snapshot().has(`\n${bound}`), "the live session did not replace the pending creation");
  check(selectedKey() === `\n${bound}`, "the live session did not inherit the creation's selection");
  check(Math.abs(topAtLaunch - scroller.scrollTop) <= 1, "the live handoff scrolled the list a second time");
  cases.push({ name: "session launch and archive", before: visible.top, archived: archived?.top, launched: launched?.top,
    pendingTop: topAtLaunch, boundTop: scroller.scrollTop });
}

async function details(host: HTMLElement) {
  const key = "run:run-2";
  const sessionId = "e263bd02-93e9-4eba-a0c2-85a408d72e50";
  const advisorSession = "5b79e138-ed2f-4dee-bf28-859b72b329b1";
  const binding: AdvisorBinding = { id: "binding-first", machine: "workstation", at: now, authorized_by: null, advisor: {
    name: view(4).name, session_id: advisorSession, agent: "codex", account: "example",
    run: "run-4", conversation: "conversation-4", reference: "",
  } };
  const row = { ...view(2), session_id: sessionId, advisor_binding_id: binding.id };
  applyBatch(batchOf({ upserts: [{ computer: "", key, row },
    { computer: "", key: "run:run-4", row: view(4, { session_id: advisorSession }) }] }));
  setSelectedKey(`\n${key}`);
  setInspectorTab("details");
  setInspectorOpen(true);
  render(() => <Suspense fallback={<div class="inspector-space" />}><Inspector available={900} /></Suspense>, host);
  await frame(); await frame();
  const card = host.querySelector("#icard-details-session");
  check(!!card, "Details was hidden by its initial Advisor read");
  const originalReply = replyAdvisor;
  originalReply?.({ binding });
  await frame(); await frame();
  check(!!replyWaits && !!card && host.contains(card), "Details disappeared while Advisor waits were loading");
  replyWaits?.();
  await frame(); await frame();
  const settled = host.querySelector("#icard-details-session");
  check(!!settled, "Details did not open after the read");
  check(host.querySelector(".advisor-value")?.textContent?.includes(binding.advisor.name), "Details did not show the resolved Advisor");

  applyBatch(batchOf({ upserts: [{ computer: "", key, row: { ...row, advisor_binding_id: "binding-next" } }] }));
  await frame(); await frame();
  check(!!replyAdvisor && replyAdvisor !== originalReply, "an Advisor binding change did not request fresh settings");
  check(!!settled && host.querySelector("#icard-details-session") === settled, "Details disappeared during an Advisor refresh");
  replyAdvisor?.({ binding: null });
  replyWaits?.();
  await frame(); await frame();
  check(!!settled && host.querySelector("#icard-details-session") === settled, "an Advisor refresh replaced a Details card");
  check(host.querySelector(".advisor-value")?.textContent?.includes("none"), "Details did not show the updated assignment");
  cases.push({ name: "Details while Advisor settings are delayed" });
}

async function run() {
  await document.fonts.ready;
  applySkin(skins[0]);
  document.documentElement.dataset.platform = "linux";
  render(() => <div class="app"><main class="page"><div class="sessions-page"><SessionList /></div></main></div>, document.getElementById("root")!);
  applyBatch(batchOf({ computers: [{ computer: "", status: "live", attempt: 0 }], upserts: rows("compacting") }));
  setSelectedKey(`\n${COMPACTING}`);
  await sleep(400);
  check(document.querySelectorAll(".sp-scroll .vrow").length >= 8, "list rows did not render");

  // A service delta walk: only the compacting row's own upsert.
  await sample("compaction end delta", async () => {
    applyBatch(batchOf({ upserts: rows("done").filter((r) => r.key === COMPACTING) }));
  });
  applyBatch(batchOf({ upserts: rows("compacting").filter((r) => r.key === COMPACTING) }));
  await sleep(300);

  // A native overflow resync at the end of a compaction rebuilds the service
  // view of the online source: a last-known staging walk, then the completed
  // snapshot's baseline, which drops a row that has left. The computer stays
  // Live throughout (desktop_service: an online resnapshot keeps it Live).
  const last = `run:run-23`;
  await sample("compaction end during an online resnapshot", async () => {
    applyBatch(batchOf({ upserts: rows("compacting"), computers: [{ computer: "", status: "live", attempt: 0 }] }));
    await sleep(60);
    applyBatch(batchOf({ upserts: rows("done").filter((r) => r.key !== last) }));
    await frame();
    applyBatch(batchOf({ removes: [{ computer: "", key: last, reason: null }], computers: [{ computer: "", status: "live", attempt: 0 }] }));
  });
  applyBatch(batchOf({ upserts: rows("compacting") }));
  await sleep(300);

  // What the adapter did before: Probing and Reconnecting for that online
  // source repaint every row as offline and back (the reported blink).
  await sample("detector: a brief non-live computer status", async () => {
    applyBatch(batchOf({ computers: [{ computer: "", status: "probing", attempt: 0 }] }));
    await frame();
    applyBatch(batchOf({ computers: [{ computer: "", status: "reconnecting", attempt: 0 }] }));
    await sleep(60);
    applyBatch(batchOf({ upserts: rows("done") }));
    await sleep(60);
    applyBatch(batchOf({ computers: [{ computer: "", status: "live", attempt: 0 }] }));
  }, true);

  await lifecycle();
  const inspectorHost = document.createElement("div");
  inspectorHost.className = "work";
  document.getElementById("root")!.append(inspectorHost);
  await details(inspectorHost);

  const report = { failures, cases, userAgent: navigator.userAgent };
  document.body.textContent = JSON.stringify(report);
  (window as unknown as { webkit: { messageHandlers: { result: { postMessage: (text: string) => void } } } }).webkit.messageHandlers.result.postMessage(JSON.stringify(report));
}
void run().catch((error) => {
  (window as unknown as { webkit: { messageHandlers: { result: { postMessage: (text: string) => void } } } }).webkit.messageHandlers.result.postMessage(JSON.stringify({ failures: [String(error)] }));
});
