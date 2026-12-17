// Synthetic WebKit regression with the real Activity virtualizer and Markdown.
// Serve with Vite, then run scripts/menu-smoke.py --title "Zerus Activity reading position regression"
// --paint-column 100 --url http://127.0.0.1:<port>/scripts/activity-position-smoke.html on its private Xvfb.
import { batch, createSignal } from "solid-js";
import { render } from "solid-js/web";
import { ActivityView, following, jumpToLatest } from "../ui/sessions/Activity";
import { activityReadingRows, type ReadingAnchor } from "../ui/sessions/activity-anchor";
import { loadMarkdown } from "../ui/sessions/markdown";
import type { ActivitySource } from "../store/activitySource";
import type { ActivityEvent } from "../types";
import { applySkin, skin } from "../skin/runtime";
import "../ui/styles/base.css";
import "../ui/styles/app.css";
import "../ui/styles/detail.css";
import "../ui/styles/client.css";

const failures: string[] = [], cases: unknown[] = [];
const switches: { label: string; at: number; through: number; marker: string }[] = [];
const markerStyle = document.createElement("style");
const check = (ok: unknown, message: string) => { if (!ok) failures.push(message); };
const sleep = (ms: number) => new Promise(resolve => setTimeout(resolve, ms));
const page = (start: number, count = 100): ActivityEvent[] => Array.from({ length: count }, (_, i) => ({
  seq: start + i, type: "AgentMessage", source: "claude_transcript", at: 1793000000 + start + i,
  detail: `## Reply ${start + i}\n\n` + "Variable height **Markdown** content that wraps while reading.\n\n".repeat(1 + (start + i - 1) % 7),
}));
const [target, setTarget] = createSignal({ id: "first" });
const [events, setEvents] = createSignal(page(1));
const [loaded, setLoaded] = createSignal(true);
const [summary, setSummary] = createSignal<Record<string, unknown>>();
const [loadingOlder, setLoadingOlder] = createSignal(false);
let reads = 0, olderRows = true;
const source: ActivitySource = {
  target, events, loaded, loadingOlder, summary,
  olderDone: () => false, ended: () => false, error: () => undefined,
  loadOlder: after => {
    reads++; setLoadingOlder(true);
    setTimeout(() => batch(() => { if (olderRows) setEvents([...page((after ?? 0) + 1), ...events()]); setLoadingOlder(false); }), 100);
  },
};

async function run() {
  await loadMarkdown(); applySkin(skin());
  document.head.append(markerStyle);
  const root = document.getElementById("root")!;
  root.style.cssText = "display:flex;width:940px;height:740px;--col:100%;--content-scale:1";
  let dispose = render(() => <ActivityView source={source} />, root);
  const scroller = () => root.querySelector<HTMLElement>(".act-scroll")!;
  const placed = async () => {
    const deadline = performance.now() + 5000;
    while (scroller().querySelector<HTMLElement>(".act-col")?.style.visibility !== "visible") {
      if (performance.now() > deadline) throw Error("Activity placement deadline");
      await sleep(20);
    }
    await sleep(300);
  };
  const visitRows = async (id: string, rows: ActivityEvent[], steady?: { label: string; key?: string }, earlyReceipts?: Record<string, unknown>) => {
    if (steady) markerStyle.textContent = steady.key
      ? `#${steady.key} { background: #ff00ff !important; }`
      : ".act-virtual-flow > .act-virtual-row:last-child > [id^='item-'] { background: #00ffff !important; }";
    batch(() => { setTarget({ id }); setEvents([]); setLoaded(false); setSummary(undefined); });
    const painted = steady ? { label: steady.label, at: Date.now(), through: 0, marker: steady.key ? "M" : "C" } : undefined;
    if (painted) switches.push(painted);
    await sleep(60);
    if (earlyReceipts) {
      setSummary(earlyReceipts);
      await sleep(220);
      check(getComputedStyle(scroller()).visibility === "hidden", "Receipts revealed the scrolling viewport before the journal page");
    }
    batch(() => { setEvents(rows); setLoaded(true); });
    await placed();
    if (painted) painted.through = Date.now();
  };
  const visit = (id: string, start: number, count = 100) => visitRows(id, page(start, count));
  const atLatest = () => following() && scroller().scrollHeight - scroller().scrollTop - scroller().clientHeight <= 1;
  const read = async (top: number) => {
    scroller().dispatchEvent(new WheelEvent("wheel", { deltaY: -500, bubbles: true }));
    scroller().scrollTo({ top, behavior: "instant" });
    await sleep(650);
    const anchor = activityReadingRows(scroller()).visible()[0];
    if (!anchor) throw Error("No reading anchor");
    return anchor;
  };
  const verify = (label: string, anchor: ReadingAnchor) => {
    const offset = activityReadingRows(scroller()).offset(anchor.key);
    cases.push({ label, key: anchor.key, before: anchor.offset, after: offset });
    check(offset !== undefined && Math.abs(offset - anchor.offset) <= 1.5, `${label}: reading anchor moved (${anchor.offset} to ${offset})`);
    check(!following(), `${label}: unexpectedly following`);
  };
  await placed();
  const initial = await read(1800);
  // Keep the marker partly visible across transcript styles and font metrics.
  const first = await read(scroller().scrollTop + initial.offset + 24);
  await visit("second", 501);
  const second = await read(3100);
  await visitRows("first", page(1, 110), { label: "warm return with new replies", key: first.key }); verify("first return with new replies", first);
  setEvents(page(1, 115)); await sleep(400); verify("streaming after return", first);
  await visit("second", 501); verify("second return", second);
  await visitRows("first", page(1001), { label: "saved window outside tail", key: first.key }); verify("saved window outside tail", first);
  check(reads === 1, `Expected one saved-window read, got ${reads}`);
  dispose(); root.replaceChildren();
  dispose = render(() => <ActivityView source={source} />, root);
  await placed(); verify("Activity tab remount", first);
  jumpToLatest(); await sleep(400);
  check(following() && scroller().scrollHeight - scroller().scrollTop - scroller().clientHeight <= 1, "Latest did not restore end follow");
  await visit("second", 501);
  await visit("first", 1, 120);
  check(following() && scroller().scrollHeight - scroller().scrollTop - scroller().clientHeight <= 1, "A pinned session did not follow its new end");
  // No saved row returns: the nearest earlier surviving message goes to the
  // top, released, never the saved pixel offset.
  await visit("third", 2001);
  const pruned = Number((await read(1800)).key.slice("item-s".length));
  await visit("second", 501);
  const readsBefore = reads;
  await visitRows("third", page(2001).filter(event => event.seq! < pruned || event.seq! > pruned + 30));
  const nearest = activityReadingRows(scroller()).offset(`item-s${pruned - 1}`);
  cases.push({ label: "pruned saved rows", key: `item-s${pruned - 1}`, before: 0, after: nearest });
  check(nearest !== undefined && Math.abs(nearest) <= 1.5, `pruned saved rows: nearest earlier message not at the top (${nearest})`);
  check(!following(), "pruned saved rows: unexpectedly following");
  check(reads === readsBefore, `pruned saved rows: unexpected older read (${reads - readsBefore})`);
  // The saved window expired: its one read returns no rows and Activity follows Latest.
  await visit("fourth", 3001);
  await read(1800);
  await visit("second", 501);
  olderRows = false;
  const expiredBefore = reads;
  await visit("fourth", 4001);
  await sleep(1500);
  cases.push({ label: "expired saved window", reads: reads - expiredBefore, following: following() });
  check(reads - expiredBefore === 1, `expired saved window: expected one read, got ${reads - expiredBefore}`);
  check(atLatest(), "expired saved window did not follow Latest");
  olderRows = true;
  await visitRows("steady-short", page(5001, 4), { label: "cold short Latest" });
  check(atLatest(), "cold short history did not open at Latest");
  await visitRows("steady-long", page(6001), { label: "cold long Latest" });
  check(atLatest(), "cold long history did not open at Latest");
  const steadyAnchor = await read(1800);
  await visitRows("steady-short", page(5001, 4), { label: "warm short Latest" });
  check(atLatest(), "warm short history did not return to Latest");
  await visitRows("steady-long", page(6001), { label: "warm long reading anchor", key: steadyAnchor.key });
  verify("warm long reading anchor", steadyAnchor);
  const scope = { run_id: "delayed-run", conversation_id: "delayed-conversation" };
  const receipts = Array.from({ length: 5 }, (_, i) => {
    const request = `00000001-2222-4444-8888-${String(i + 1).padStart(12, "0")}`;
    return { ...scope, type: "CodexQueueReceipt", source: "hgs_delivery", transport: "codex_queue", status: "submitted",
      request_id: request, message_id: request, native_queued_message_id: `00000002${request.slice(8)}`,
      at: 1793007100 + i, detail: `Early receipt ${i + 1}`, attachments: [] };
  });
  await visitRows("staggered", page(7001), { label: "receipts before a delayed journal page" }, { ...scope, codex_queued_messages: receipts });
  check(atLatest(), "The delayed journal opened away from Latest");
  check(scroller().textContent?.includes("Early receipt 5"), "The placed journal lost early receipts");
  const shortReplies = page(8001, 180).map((event, index) => ({
    ...event, detail: index % 8 ? `Reply ${index}` : event.detail,
  }));
  await visitRows("first-wheel", shortReplies);
  await visit("second", 501);
  await visitRows("first-wheel", shortReplies);
  const firstScroll = scroller();
  const viewportRows = activityReadingRows(firstScroll);
  let maxDrift = 0, maxWheelCorrection = 0;
  const sampleDrift: unknown[] = [];
  // Larger ticks mount multiple rows above the viewport in one observer
  // delivery. Check the text on every frame, including when reversing course.
  for (let step = 0; step < 80; step++) {
    const wheel = step < 32 ? -31 : step < 64 ? -153 : 153;
    const anchor = viewportRows.visible()[0];
    if (!anchor) throw Error("The first scroll lost all visible rows");
    const top = firstScroll.scrollTop;
    firstScroll.dispatchEvent(new WheelEvent("wheel", { deltaY: wheel, bubbles: true }));
    firstScroll.scrollBy({ top: wheel, behavior: "instant" });
    for (let frame = 0; frame < 3; frame++) {
      await new Promise(resolve => requestAnimationFrame(() => setTimeout(resolve, 0)));
      // Rewriting the native offset can stop a WebKit wheel step early even
      // if the row under the pointer appears anchored in this frame.
      maxWheelCorrection = Math.max(maxWheelCorrection, Math.abs(firstScroll.scrollTop - top - wheel));
      const after = viewportRows.offset(anchor.key);
      if (after !== undefined) {
        const drift = Math.abs(after - anchor.offset + wheel);
        maxDrift = Math.max(maxDrift, drift);
        if (drift > 1.5 && sampleDrift.length < 8) sampleDrift.push({
          step, wheel, frame, top, landed: firstScroll.scrollTop, anchor, after,
          first: firstScroll.querySelector<HTMLElement>(".act-virtual-row")?.dataset.index,
        });
      }
    }
  }
  cases.push({ label: "first scroll after reopening", maxDrift, maxWheelCorrection, sampleDrift });
  check(maxDrift <= 1.5, `First scroll shifted visible rows by up to ${maxDrift}px beyond wheel movement`);
  check(maxWheelCorrection <= 1, `A measurement changed the native wheel step by ${maxWheelCorrection}px`);
  const stopped = viewportRows.visible()[0];
  if (!stopped) throw Error("No visible row after wheel movement");
  await sleep(500);
  verify("wheel settling", stopped);
  const sizer = firstScroll.querySelector<HTMLElement>(".act-virtual");
  check(sizer && getComputedStyle(sizer).marginTop === "0px", "Wheel correction remained after settling");
  dispose();
  return { failures, cases, reads, switches };
}
const report = (value: unknown) => (window as unknown as { webkit: { messageHandlers: { result: { postMessage(value: string): void } } } }).webkit.messageHandlers.result.postMessage(JSON.stringify(value));
void run().then(report, error => report({ failures: [...failures, String(error)], cases }));
