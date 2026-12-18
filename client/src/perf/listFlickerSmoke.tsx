// Native WebKit regression for stable Sessions rows during compaction, local
// resnapshot, launch and archive, and for Details during Advisor reads.
// Served by Vite outside the app entry, with synthetic native replies. Run:
//   npx vite --port <free port> --strictPort, then
//   python3 scripts/menu-smoke.py --title "Zerus list flicker regression" \
//     --url http://127.0.0.1:<port>/scripts/list-flicker-smoke.html
// in its own private Xvfb by default, or with --real-display under
// flock -w 1800 /tmp/zerus-arch-display.lock.
import "../ui/styles/base.css";
import { batch, Suspense } from "solid-js";
import { render } from "solid-js/web";
import { SessionList } from "../ui/sessions/SessionList";
import { filterCounts, listRows } from "../ui/sessions/model";
import { Inspector } from "../ui/sessions/Inspector";
import { creationRowId } from "../ui/sessions/creations-ui";
import { applyBatch } from "../store/catalog";
import { defaultProject } from "../store/organization";
import { receive } from "../store/session";
import { composerView } from "../store/testing";
import { projectListFixture } from "../store/projectListFixture";
import { creationAdmitted, creations } from "../store/creations";
import { setInspectorOpen, setInspectorTab } from "../store/inspector";
import { restoreSettings, setSetting } from "../store/settings";
import { selectedKey, setCompactRows, setSelectedKey, setStateFilter } from "../store/ui";
import type { AdvisorBinding, AdvisorSettings } from "../bridge";
import { emptyBatch, type Batch, type CreationCard, type ViewRow } from "../types";
import { applySkin, skins } from "../skin/runtime";
import "../ui/styles/app.css";
import "../ui/styles/sessions.css";
import "../ui/styles/detail.css";
import "../ui/styles/client.css";
import "../ui/styles/motion.css";

const native = window as unknown as { __TAURI_INTERNALS__?: { transformCallback: () => number; invoke: (command: string) => Promise<unknown> } };
let showCreations!: (cards: CreationCard[]) => void;
const creationsReply = new Promise<CreationCard[]>((resolve) => { showCreations = resolve; });
let replyAdvisor: ((value: AdvisorSettings) => void) | undefined;
let replacements = 0;
let replyWaits: (() => void) | undefined;
native.__TAURI_INTERNALS__ = { transformCallback: () => 1, invoke: (command) => {
  if (command.startsWith("plugin:event|")) return Promise.resolve(1);
  if (command === "creations_view") return creationsReply;
  if (command === "advisor_binding") {
    return new Promise<AdvisorSettings>((resolve) => { replyAdvisor = resolve; });
  }
  if (command === "replace_advisor") { replacements++; return Promise.resolve(3); }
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

async function anchoredBatches() {
  const scroller = document.querySelector<HTMLElement>(".sp-scroll")!;
  scroller.scrollTop = 500;
  await frame(); await frame();
  const edge = scroller.getBoundingClientRect().top;
  const [key, anchor] = [...snapshot()].find(([, row]) => row.top >= edge + 8)!;
  const steady = (label: string) => {
    const current = snapshot().get(key);
    check(current?.node === anchor.node && Math.abs(current.top - anchor.top) <= 1, `${label}: visible row moved or remounted`);
  };
  // No membership change: even an offscreen compact row changes the offset.
  setCompactRows("\nrun:run-0", true);
  steady("height change");
  await sleep(300);
  steady("settled height change");
  setCompactRows("\nrun:run-0", false);
  await frame();
  steady("restored height");
  // The range jumps further than the six rows of overscan in both directions.
  const upserts = Array.from({ length: 12 }, (_, i) => ({ computer: "", key: `run:batch-${i}`,
    row: view(100 + i, { run_id: `batch-${i}` }) }));
  receive(batchOf({ upserts, groups: upserts.map(({ computer, key }) => ({ computer, key, group: defaultProject(), rank: 0 })) }));
  steady("prepend");
  check(scroller.scrollTop > 1200, "bulk prepend did not cross the overscan window");
  await frame();
  steady("first frame after prepend");
  receive(batchOf({ removes: upserts.map(({ computer, key }) => ({ computer, key, reason: null })) }));
  steady("trim");
  await sleep(300);
  steady("settled trim");
  cases.push({ name: "height changes and large updates above the viewport", before: anchor.top, after: snapshot().get(key)?.top });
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
    caption: "Starting", error: "", created: now, group: "p0", host: "", machine: "workstation",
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

// Replay the still-open launch after the resnapshot. The native catalog
// supplies the default assignment before the creation worker's project edit.
async function groupedLaunch() {
  const creation = creations().find(c => c.id === "fixture-launch")!;
  const { initial, rows } = projectListFixture(50, 5);
  const scroller = document.querySelector<HTMLElement>(".sp-scroll")!;
  batch(() => {
    receive(batchOf(initial));
    for (const { key } of rows.slice(0, 45)) setCompactRows(`\n${key}`, true);
    creationAdmitted(creation.id, { group: creation.group });
  });
  await sleep(350);
  const before = snapshot();
  const pending = before.get(creationRowId(creation.id))!;
  const header = before.get("h:p1")!;
  const offset = scroller.scrollTop;
  const key = "run:run-25";
  const live = `\n${key}`;
  const place = (group: string) => ({ computer: "", key, group, rank: 100_000 });
  receive(batchOf({ upserts: [{ computer: "", key, row: view(25, { launch_id: creation.launch_id }) }],
    groups: [place("ungrouped")] }));
  let shifted = 0, overlaps = 0;
  for (let i = 0; i < 24; i++) {
    if (i === 6) receive(batchOf({ groups: [place(creation.group)] }));
    await frame();
    const current = snapshot();
    if (scroller.scrollTop !== offset || current.get("h:p1")?.node !== header.node
        || current.get("h:p1")?.top !== header.top || current.get(live)?.top !== pending.top) shifted++;
    let bottom = -Infinity;
    for (const { top, node } of current.values()) {
      if (top < bottom - 1) overlaps++;
      bottom = node.getBoundingClientRect().bottom;
    }
    if (scroller.querySelector(".sp-exiting-row")) overlaps++;
  }
  check(selectedKey() === live && !shifted && !overlaps, `grouped launch: ${shifted} shifted frames, ${overlaps} overlaps`);
  // Even a small reorder may not animate two neighbouring compact rows
  // through one another.
  receive(batchOf({ groups: [{ ...initial.groups[5], rank: 1 }] }));
  await frame();
  const moved = snapshot();
  check(moved.get("\nrun:5")?.top === before.get("\nrun:0")?.top && moved.get("\nrun:0")?.top === before.get("\nrun:5")?.top,
    "compact neighbours crossed during a reorder");
  cases.push({ name: "launch across project batches and compact reorder", shifted, overlaps });
}

async function visibleChanges() {
  const scroller = document.querySelector<HTMLElement>(".sp-scroll")!;
  const live = (key: string) => scroller.querySelector<HTMLElement>(`.sp-rows > .vrow[data-key="${CSS.escape(`\n${key}`)}"]`);
  const added = "run:visible-insert";
  const anchorKey = "run:run-0";
  scroller.scrollTop = 0;
  scroller.focus();
  await frame(); await frame();
  const anchor = live(anchorKey);
  check(!!anchor, "visible change fixture lost its anchor");
  const before = anchor?.getBoundingClientRect().top ?? 0;
  const insert = () => receive(batchOf({ upserts: [{ computer: "", key: added,
    row: view(41, { run_id: "visible-insert", updated_at: now + 60 }) }],
    groups: [{ computer: "", key: added, group: defaultProject(), rank: 0 }] }));
  const archive = () => receive(batchOf({ removes: [{ computer: "", key: added, reason: null }] }));
  const steady = () => scroller.isConnected && live(anchorKey) === anchor && document.activeElement === scroller
    && getComputedStyle(anchor!).opacity === "1";

  insert();
  await frame(); await frame();
  const entering = live(added);
  check(!!entering && entering.getAnimations().length > 0, "visible insertion skipped its animation");
  const intermediate = anchor?.getBoundingClientRect().top ?? 0;
  const box = anchor!.getBoundingClientRect();
  check(!document.elementsFromPoint(box.left + 24, box.top + 6).includes(entering!),
    "the entering card covered the moving neighbour");
  check(steady(), "insertion repainted or replaced an unrelated row");
  await sleep(260);
  const inserted = anchor?.getBoundingClientRect().top ?? 0;
  check(inserted > before + 2 && intermediate < inserted - 2, "the neighbour jumped straight to its next position");

  archive();
  await frame();
  const departing = scroller.querySelector<HTMLElement>(".sp-exiting-row");
  check(!live(added) && departing?.inert === true && departing.getAttribute("aria-hidden") === "true", "archive did not use a presentation-only exit row");
  check(steady(), "archive repainted or replaced an unrelated row");
  await sleep(260);
  check(!scroller.querySelector(".sp-exiting-row") && steady(), "archive did not settle on the same scroller and row");
  check(Math.abs((anchor?.getBoundingClientRect().top ?? 0) - before) <= 1, "archive left a gap by the old position");

  // Two commits can arrive before the first paint. The second must start
  // where the first is visible, without jumping to its destination.
  insert();
  const midway = anchor!.getBoundingClientRect().top;
  archive();
  check(Math.abs(midway - before) <= 1 && Math.abs(anchor!.getBoundingClientRect().top - before) <= 1, "same-turn reversal flashed the inserted position");
  await sleep(280);

  // A second lifecycle change can arrive while the first row is still
  // sliding. Sample both sides of that commit, including the Git glyphs.
  const second = "run:second-insert";
  const checkout = "/srv/example/0";
  receive(batchOf({ git: [{ computer: "", key: checkout, kind: "state", payload: { rev: 1, value: {
    state: "ok", root: checkout, branch: "main", changed_files: 4, ahead: 2, behind: 0,
    upstream: "origin/main", remote_state: "verified", remote_age_seconds: 1,
  } } }] }));
  const glyphs = Array.from(anchor!.querySelectorAll(".gmark svg, .sc-meta-ico"));
  const intact = () => steady() && glyphs.length === 3 && glyphs.every(node => anchor!.contains(node))
    && anchor!.querySelector(".gmarks")?.textContent === "42" && !anchor!.querySelector(".gmark.t-muted");
  const top = () => anchor!.getBoundingClientRect().top;
  const interrupt = (name: string, change: Partial<Batch>) => {
    // Sample the same instant even when WebKit's compositor advances
    // during the synchronous catalog update on a loaded machine.
    for (const animation of scroller.getAnimations({ subtree: true })) {
      if (animation.effect instanceof KeyframeEffect && animation.effect.target?.matches(".vrow")) {
        animation.pause();
        animation.currentTime = 35;
      }
    }
    const from = top();
    check(from > before && from < before + 2 * (inserted - before), `${name}: no glide to interrupt`);
    receive(batchOf(change));
    const jump = Math.abs(top() - from);
    check(jump <= 1 && intact(), `${name}: jumped ${jump}px or lost a Git mark`);
    cases.push({ name, jump });
  };
  insert();
  await frame(); await frame();
  interrupt("overlapping launches", {
    upserts: [{ computer: "", key: second, row: view(42, { run_id: "second-insert" }) }],
    groups: [{ computer: "", key: second, group: defaultProject(), rank: 0 }],
  });
  await sleep(300);
  check(intact() && Math.abs(top() - (before + 2 * (inserted - before))) <= 1, "launch burst did not settle");
  archive();
  await frame(); await frame();
  interrupt("overlapping archives", { removes: [{ computer: "", key: second, reason: "archived" }] });
  await sleep(300);
  check(intact() && Math.abs(top() - before) <= 1 && !scroller.querySelector(".sp-exiting-row"),
    "archive burst left a gap, a stale copy or a missing Git mark");

  const badge = anchor!.querySelector<HTMLElement>(".sbadge")!;
  const update = (row: ViewRow) => applyBatch(batchOf({ upserts: [{ computer: "", key: anchorKey, row }] }));
  const working = view(0, { status: "working", caption: "Working", turn_started: now - 30, phase: "working", activity: "busy" });
  update(working);
  const transition = badge.getAnimations().find(animation => animation instanceof Animation && animation.effect instanceof KeyframeEffect
    && animation.effect.getKeyframes().some(frame => frame.width));
  check(!!transition && steady(), "status width did not animate in place");
  update({ ...working, summary: "Another update" });
  check(!!transition && badge.getAnimations().includes(transition), "a summary interrupted the status change");
  await setSetting("workspace/reduceMotion", true, { persist: false });
  update(view(0));
  check(!badge.getAnimations().some(animation => animation.effect instanceof KeyframeEffect
    && animation.effect.getKeyframes().some(frame => frame.width)), "reduced motion still animated status width");
  insert();
  await frame();
  check(live(added)?.getAnimations().length === 0 && steady(), "reduced motion still animated insertion");
  archive();
  await frame();
  check(!scroller.querySelector(".sp-exiting-row") && steady(), "reduced motion still animated archive");
  restoreSettings();
  cases.push({ name: "visible insertion, archive and reduced motion", before, intermediate, inserted });
}

async function details(host: HTMLElement) {
  const key = "run:run-2";
  const sessionId = "e263bd02-93e9-4eba-a0c2-85a408d72e50";
  const advisorSession = "5b79e138-ed2f-4dee-bf28-859b72b329b1";
  const binding: AdvisorBinding = { id: "binding-first", machine: "workstation", at: now, authorized_by: null, advisor: {
    name: view(4).name, session_id: advisorSession, agent: "codex", account: "example",
    run: "run-4", conversation: "conversation-4", reference: "",
  } };
  const row = { ...view(2), session_id: sessionId, advisor_binding_id: binding.id,
    advisor_session_id: advisorSession, advisor_conversation: binding.advisor.conversation };
  const other = { ...view(5), session_id: "01865099-ed2f-4dee-bf28-859b72b329b1", advisor_binding_id: "other",
    advisor_session_id: advisorSession, advisor_conversation: binding.advisor.conversation };
  applyBatch(batchOf({ upserts: [{ computer: "", key, row },
    { computer: "", key: "run:run-5", row: other },
    { computer: "", key: "run:run-4", row: view(4, { session_id: advisorSession }) }] }));
  setSelectedKey(`\n${key}`);
  setInspectorTab("details");
  setInspectorOpen(true);
  render(() => <Suspense fallback={<div class="inspector-space" />}><Inspector available={900} /></Suspense>, host);
  await frame(); await frame();
  const card = host.querySelector("#icard-details-session");
  check(!!card, "Details was hidden by its initial Advisor read");
  const field = () => host.querySelector<HTMLButtonElement>(".advisor-value");
  const height = () => host.querySelector("#icard-details-advisor")!.getBoundingClientRect().height;
  const initialHeight = height(), initialButton = field();
  const fieldWidth = () => field()?.getBoundingClientRect().width;
  const initialWidth = fieldWidth();
  check(initialButton?.textContent?.includes(binding.advisor.name), "cold Advisor selection flashed a placeholder");
  check(initialButton?.disabled, "the preview enabled editing before verification");
  const originalReply = replyAdvisor;
  originalReply?.({ binding });
  await frame(); await frame();
  check(!!replyWaits && !!card && host.contains(card), "Details disappeared while Advisor waits were loading");
  replyWaits?.();
  await frame(); await frame();
  const settled = host.querySelector("#icard-details-session");
  check(!!settled, "Details did not open after the read");
  check(host.querySelector(".advisor-value")?.textContent?.includes(binding.advisor.name), "Details did not show the resolved Advisor");
  const assignedHeight = height();
  check(initialHeight === assignedHeight, `Advisor grew after the binding read (${initialHeight} to ${assignedHeight})`);
  check(fieldWidth() === initialWidth && !field()?.disabled, "Advisor changed width when actions became available");
  setSelectedKey("\nrun:run-5");
  await frame();
  const late = replyAdvisor;
  check(field() === initialButton && field()?.textContent?.includes(binding.advisor.name) && height() === assignedHeight,
    "switching requesters briefly dropped the shared Advisor");
  check(field()?.disabled, "previous session's settings were reused while switching");
  setSelectedKey("\nrun:run-4");
  await frame();
  const unassigned = field();
  check(unassigned?.textContent?.includes("none"), "unset Advisor flashed Not reported");
  late?.({ binding });
  await frame();
  check(field() === unassigned && !field()?.textContent?.includes(binding.advisor.name), "late response crossed sessions");
  await sleep(350);
  const unsetHeight = height();
  replyAdvisor?.({ binding: null, usage: { count: 2, revision: "two" } });
  replyWaits?.();
  await frame(); await frame();
  check(height() === unsetHeight && field() === unassigned,
    `usage read changed the Advisor field (${unsetHeight} to ${height()})`);
  setSelectedKey(`\n${key}`);
  await frame();
  check(field()?.textContent?.includes(binding.advisor.name), "returning to a session lost its Advisor");
  replyAdvisor?.({ binding });
  replyWaits?.();
  await sleep(350);

  // An older host has no join keys. Reserve the assigned layout while its
  // details load. A new conversation under the same ID is also not a match.
  for (const identity of [{}, { advisor_session_id: advisorSession, advisor_conversation: "older" }]) {
    applyBatch(batchOf({ upserts: [{ computer: "", key: "run:run-5",
      row: view(5, { session_id: other.session_id, advisor_binding_id: other.advisor_binding_id, ...identity }) }] }));
    setSelectedKey("\nrun:run-5");
    await frame();
    check(field()?.disabled && !field()?.textContent && height() === assignedHeight,
      "an unverified target showed another session's name or collapsed the assigned layout");
    replyAdvisor?.({ binding: { ...binding, id: other.advisor_binding_id } });
    replyWaits?.();
    await frame(); await frame();
    check(field()?.textContent?.includes(binding.advisor.name) && height() === assignedHeight,
      "delayed Advisor details did not fill the reserved space");
    setSelectedKey(`\n${key}`);
    await frame();
    replyAdvisor?.({ binding });
    replyWaits?.();
    await frame();
  }

  applyBatch(batchOf({ upserts: [{ computer: "", key, row: { ...row, advisor_binding_id: "binding-next" } }] }));
  await frame(); await frame();
  check(!!replyAdvisor && replyAdvisor !== originalReply, "an Advisor binding change did not request fresh settings");
  check(!!settled && host.querySelector("#icard-details-session") === settled, "Details disappeared during an Advisor refresh");
  replyAdvisor?.({ binding: null, usage: { count: 3, revision: "fixture" } });
  replyWaits?.();
  await frame(); await frame();
  check(!!settled && host.querySelector("#icard-details-session") === settled, "an Advisor refresh replaced a Details card");
  check(host.querySelector(".advisor-value")?.textContent?.includes("none"), "Details did not show the updated assignment");
  host.querySelector<HTMLButtonElement>(".advisor-usage button")?.click();
  await frame(); await frame();
  const dialog = document.querySelector<HTMLDialogElement>(".advisor-picker");
  const target = dialog?.querySelector<HTMLButtonElement>(".session-picker-row");
  check(!!dialog?.open && target?.title === binding.advisor.name && !!target.querySelector(".agent-tile")
    && !!target.querySelector(".sbadge"), "Advisor replacement did not show the compact session row");
  target?.click();
  const submit = dialog?.querySelector<HTMLButtonElement>('button[type="submit"]');
  submit?.click();
  check(!replacements && !!dialog?.querySelector(".advisor-picker-review")?.textContent?.includes(binding.advisor.name),
    "Advisor replacement skipped the review");
  submit?.click();
  await frame(); await frame();
  check(replacements === 1 && !dialog?.isConnected && selectedKey() === "\n" + key,
    "Advisor replacement lost the selected session or submitted twice");
  cases.push({ name: "Details while Advisor settings are delayed" });
}

/** Delayed foreground detection must leave both card bounds and the next row unchanged. */
async function terminalGeometry() {
  const key = "name:terminal";
  const observed = (program: string) => ({ computer: "", key, row: {
    name: "terminal", machine: "workstation", agent: "tmux", created: now, tracked: false, state: "running",
    discovered_terminal: { id: `42:1:${now}`, program },
  } as ViewRow });
  applyBatch(batchOf({ upserts: [observed("unknown"), rows("done")[1]] }));
  // Let both arriving cards finish their entrance before testing detection.
  await sleep(300);
  const id = "\n" + key, next = "\nrun:run-1";
  const before = snapshot(), original = before.get(id);
  const height = before.get("\nrun:run-0")?.node.getBoundingClientRect().height;
  if (!original || !height || !before.has(next)) throw Error("terminal fixture did not render");
  original.node.querySelector<HTMLElement>(".rowhit")?.click();
  check(selectedKey() === id, "terminal click did not select its row");
  for (const program of ["sh", "codex", "unknown"]) {
    await frame();
    applyBatch(batchOf({ upserts: [observed(program)] }));
    await frame();
    const after = snapshot(), current = after.get(id);
    check(current?.node === original.node && current.node.getBoundingClientRect().height === height,
      `terminal card changed size or identity while detecting ${program}`);
    check(current?.node.querySelector(".sc-l3")?.textContent?.trim() === "—"
      && current.node.querySelectorAll(".sc-foot .sc-missing svg").length === 2,
      `terminal fields disappeared while detecting ${program}`);
    check(after.get(next)?.top === before.get(next)?.top, `the next row moved while detecting ${program}`);
  }
  cases.push({ name: "discovered terminal selection and detection", height });
  setSelectedKey("\nrun:run-0");
  applyBatch(batchOf({ removes: [key, "run:run-1"].map(key => ({ computer: "", key, reason: null })) }));
  await frame(); await frame();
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

  // The composer consumes an old session's draft before the first working
  // status arrives. Leave enough time for a spurious exit to finish.
  const idle = view(3, { run_id: "compact", updated_at: now - 604800 });
  const draft = "\n" + idle.name;
  receive(batchOf({ upserts: [{ computer: "", key: COMPACTING, row: idle }], draft_keys: [draft] }));
  setStateFilter("active");
  await sleep(350);
  const count = filterCounts().active;
  const layout = listRows();
  check(snapshot().has("\n" + COMPACTING), "drafted session was not visible in Active");
  await sample("send from a dormant session in Active", async () => {
    const composer = { ...composerView(draft), sending: true };
    receive(batchOf({ draft_keys: [], composer }));
    await sleep(300);
    check(filterCounts().active === count, "Active count dropped during delivery");
    check(listRows() === layout, "sending rebuilt the Active list");
    receive(batchOf({ composer: { ...composer, sending: false }, upserts: rows("done").filter(r => r.key === COMPACTING) }));
    check(listRows() === layout, "first working status rebuilt the Active list");
  });
  setStateFilter("all");
  await sleep(350);
  await visibleChanges();
  await anchoredBatches();
  await lifecycle();
  const inspectorHost = document.createElement("div");
  inspectorHost.className = "work";
  document.getElementById("root")!.append(inspectorHost);
  await details(inspectorHost);
  const scroller = document.querySelector<HTMLElement>(".sp-scroll");
  applyBatch(batchOf({ replaces: [{ computer: "", rows: [] }] }));
  await frame();
  check(!!scroller && document.querySelector(".sp-scroll") === scroller, "the empty list replaced the scroller");
  check(scroller?.scrollTop === 0 && scroller.scrollHeight === scroller.clientHeight, "archive exit copies extended the empty scroll range");
  applyBatch(batchOf({ upserts: rows("done").slice(0, 1) }));
  await frame(); await frame();
  check(document.querySelector(".sp-scroll") === scroller && snapshot().has("\nrun:run-0"), "the first new row replaced the scroller or did not render");
  await terminalGeometry();
  await groupedLaunch();

  const report = { failures, cases, userAgent: navigator.userAgent };
  document.body.textContent = JSON.stringify(report);
  (window as unknown as { webkit: { messageHandlers: { result: { postMessage: (text: string) => void } } } }).webkit.messageHandlers.result.postMessage(JSON.stringify(report));
}
void run().catch((error) => {
  (window as unknown as { webkit: { messageHandlers: { result: { postMessage: (text: string) => void } } } }).webkit.messageHandlers.result.postMessage(JSON.stringify({ failures: [String(error)] }));
});
