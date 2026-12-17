// Mounted production SessionList with synthetic store batches and no native IPC.
// Build and run on private Xvfb as documented in bench/README.md.
import { batch } from "solid-js";
import { render } from "solid-js/web";
import { applyBatch } from "../store/catalog";
import { catalogBudget } from "../bridge";
import { priorities } from "../store/catalogStart";
import { observeMarks } from "../store/marks";
import { applyGrouping } from "../store/organization";
import { projectListFixture } from "../store/projectListFixture";
import { ROW_DENSITY_KEY } from "../store/rowDensity";
import { setSetting, settingsReady } from "../store/settings";
import { findTaskSession, taskProject } from "../store/taskContext";
import { setCompactRows, setMulti, setProjectFilter, setSelectedKey, setStripMode } from "../store/ui";
import { emptyBatch, type Batch } from "../types";
import { filterCounts, listRows, machineChoices, projectChoices, shownSummary } from "../ui/sessions/model";
import { MenuLayer } from "../ui/components/Overlays";
import { SessionList } from "../ui/sessions/SessionList";
import "../ui/styles/base.css";
import "../ui/styles/app.css";
import "../ui/styles/sessions.css";
import "../ui/styles/client.css";

const size = 100_000, projects = 500, changes = 100;
const frame = () => new Promise(resolve => requestAnimationFrame(resolve));
const settle = async () => { await frame(); await frame(); };

function apply(part: Partial<Batch>) {
  const update = { ...emptyBatch(), ...part };
  priorities.apply(update);
  batch(() => { applyBatch(update); applyGrouping(update); });
  observeMarks(update);
}

async function run() {
  const samples: Record<string, number[]> = {};
  // Match browser intervals to independent compositor traces on the same host.
  const starts: Record<string, number[]> = {};
  const record = (key: string, start: number) => (samples[key] ??= []).push(performance.now() - start);
  function measure(label: string, change: () => void) {
    const start = performance.now();
    change();
    listRows();
    filterCounts();
    projectChoices();
    shownSummary();
    record(label, start);
    (starts[label] ??= []).push(performance.timeOrigin + start);
  }

  render(() => <><SessionList /><MenuLayer /></>, document.getElementById("root")!);
  await settle();
  const mixed = import.meta.env.VITE_BENCH_MIXED === "1";
  const paged = Number(import.meta.env.VITE_BENCH_PAGES);
  if (paged) {
    if (![2_000, 10_000, 50_000, 100_000].includes(paged)) throw new Error("Unsupported catalog size");
    const { initial, rows, row } = projectListFixture(paged, projects, mixed);
    const pageSize = Number(import.meta.env.VITE_BENCH_PAGE_SIZE ?? 1000);
    const adaptive = import.meta.env.VITE_BENCH_ADAPTIVE === "1" ? catalogBudget() : undefined;
    if (!Number.isInteger(pageSize) || pageSize < 10 || pageSize > paged) throw new Error("Unsupported page size");
    const live = import.meta.env.VITE_BENCH_LIVE === "1";
    const scattered = import.meta.env.VITE_BENCH_SCATTER === "1";
    const emptyHost = import.meta.env.VITE_BENCH_EMPTY_HOST === "1";
    if (emptyHost) initial.computers.push({ computer: "empty", status: "live", attempt: 0 });
    const order = rows.map((_, i) => i);
    const lookahead = Number(import.meta.env.VITE_BENCH_LOOKAHEAD ?? 0);
    if (lookahead) {
      if (!Number.isInteger(lookahead) || lookahead < 128 || lookahead > 8192) throw new Error("Unsupported grouping window");
      for (let from = 128; from < paged; from += lookahead) {
        const sorted = order.slice(from, from + lookahead).sort((a, b) => a % projects - b % projects);
        order.splice(from, sorted.length, ...sorted);
      }
    } else if (!scattered) order.sort((a, b) => a % projects - b % projects);
    const panel = document.querySelector<HTMLElement>(".sp-scroll")!;
    let viewport;
    const started = performance.now();
    for (let from = 0, pageNumber = 0; from < paged; pageNumber++) {
      const ids = order.slice(from, from + (adaptive?.rows() ?? pageSize));
      const page = {
        ...(!from ? { grouping: initial.grouping, computers: initial.computers, machines: initial.machines } : {}),
        upserts: ids.map(i => rows[i]), groups: ids.map(i => initial.groups[i]),
      };
      // Include a status for the already mounted first card. Each page
      // must reach the actual badge before the next page is admitted.
      const working = pageNumber % 2 === 1;
      if (live && from) page.upserts.push(row(0, working));
      const start = performance.now();
      measure("append", () => apply(page));
      adaptive?.sample(page.upserts.length, performance.now() - start);
      (samples.pageRows ??= []).push(ids.length);
      await frame();
      record("appendFirstFrame", start);
      if (live && from) {
        const card = panel.querySelector<HTMLElement>('.vrow[data-type="card"]');
        if (card?.dataset.key !== "\nrun:0" || !card.querySelector(".sbadge")
            || !!card.querySelector(".sbadge.k-working") !== working) throw new Error("Stale visible status");
        record("visibleStatus", start);
      }
      if (!from) {
        await frame();
        viewport = check(panel, ids.length);
        record("firstPage", started);
      }
      if (filterCounts().all !== from + ids.length || shownSummary().shown !== from + ids.length) {
        throw new Error("Missing rows after append");
      }
      if (emptyHost && !machineChoices().some(m => m.computer === "empty" && m.id === "empty" && !m.count)) {
        throw new Error("Missing empty computer or incorrect count");
      }
      from += ids.length;
    }
    await frame();
    const shownMs = performance.now() - started;
    check(panel, paged);
    setSelectedKey("\nrun:0");
    if (import.meta.env.VITE_BENCH_GIT === "1") {
      const key = "/fixture/checkout", first = row(0);
      apply({ upserts: [{ ...first, row: { ...first.row, branch: "main", git_root: key, git_metadata_state: "ok" } }] });
      await settle();
      const card = panel.querySelector<HTMLElement>('.vrow[data-type="card"]');
      if (card?.dataset.key !== "\nrun:0") throw new Error("Missing Git benchmark row");
      let arrow: Element | null = null;
      for (let i = 0; i <= 1000; i++) {
        const files = 1 + i % 99;
        const update: Partial<Batch> = { git: [{ computer: "", key, kind: "state", payload: { rev: i + 1,
          value: { root: key, state: "ok", branch: "main", upstream: "origin/main", remote_state: "verified",
            remote_age_seconds: 1, changed_files: files, ahead: 0, behind: 15 } } }] };
        const start = performance.now();
        apply(update);
        if (i) record("gitApply", start);
        await frame();
        if (i) record("gitFirstFrame", start);
        const incoming = card.querySelector(".gmark.t-incoming");
        if (!card.isConnected || !incoming || (arrow && incoming !== arrow)
            || card.querySelector(".gmark.t-attention")?.textContent !== String(files)
            || card.querySelector(".gmark.t-muted")) throw new Error(`Git badge changed identity or lost freshness at ${i}`);
        arrow = incoming;
      }
    }
    measure("move", () => apply({ groups: [{ ...initial.groups[0], group: "p499" }] }));
    setProjectFilter(["p499"]);
    await settle();
    check(panel, paged / projects + 1);
    if (taskProject()?.id !== "p499" || filterCounts().all !== paged / projects + 1) throw new Error("Lost moved session");
    setProjectFilter([]);
    await settle();
    check(panel, paged);
    return { harness: "Mounted session list, synthetic upsert pages", platform: {}, size: paged, projects,
      pageSize: adaptive ? "adaptive" : pageSize, scattered, lookahead, live, emptyHost, viewport, mixed, shownMs, summary: shownSummary(), samples, starts };
  }
  const { initial, row } = projectListFixture(size, projects, mixed);
  if (mixed) {
    await settingsReady;
    await setSetting(ROW_DENSITY_KEY, initial.replaces[0].rows.slice(15_000, 15_500)
      .map(item => item.row.compact_keys![0]), { persist: false });
  }
  const started = performance.now();
  measure("initial", () => apply(initial));
  await settle();
  const shownMs = performance.now() - started;
  const panel = document.querySelector<HTMLElement>(".sp-scroll")!;
  function check(scroller: HTMLElement, shown: number) {
    const mounted = [...scroller.querySelectorAll<HTMLElement>(".vrow")];
    const box = scroller.getBoundingClientRect();
    const visible = mounted.filter(el => {
      const r = el.getBoundingClientRect();
      return r.height && r.bottom > box.top && r.top < box.bottom;
    });
    if (!visible.length || mounted.length > visible.length + 12 || shownSummary().shown !== shown) {
      throw new Error(`Invalid viewport with ${mounted.length} mounted, ${visible.length} visible and ${shownSummary().shown} listed`);
    }
    return { mounted: mounted.length, visible: visible.length };
  }
  const viewport = check(panel, size);
  if (viewport.mounted !== viewport.visible + 2) throw new Error("Initial viewport built extra rows");
  const before = listRows();
  if (mixed && (before.filter(r => r.type === "card" && r.compactRow).length !== 500
      || before.filter(r => r.type === "card" && r.parentKey).length !== 100)) {
    throw new Error("Missing stored compact rows or resolved parent links");
  }
  for (let i = 0; i < changes; i++) {
    measure("unchanged", () => apply({ upserts: [row(i)] }));
    measure("working", () => apply({ upserts: [row(i, true)] }));
  }
  if (listRows() !== before || shownSummary().working !== changes) throw new Error("Status update rebuilt or lost rows");

  for (let i = 0; i < 20; i++) {
    const filterStart = performance.now();
    measure("filter", () => setProjectFilter(["p" + i]));
    await frame();
    record("filterFirstFrame", filterStart);
    await frame();
    record("filterFrames", filterStart);
    check(panel, size / projects);
    const start = performance.now();
    measure("clear", () => setProjectFilter([]));
    await frame();
    record("clearFirstFrame", start);
    await frame();
    record("clearFrames", start);
    check(panel, size);
  }

  // Exercise the real popup, including its keyboard boundary and actions.
  if (import.meta.env.VITE_BENCH_MENU === "1") {
    const trigger = document.querySelectorAll<HTMLButtonElement>(".scope-btn")[1];
    const key = (key: string) => document.activeElement?.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true }));
    for (let i = 0; i < 10; i++) {
      const start = performance.now();
      measure("menuOpen", () => trigger.click());
      await frame();
      record("menuFirstFrame", start);
      await frame();
      const mounted = document.querySelectorAll(".menu .menu-item");
      if (mounted.length < 2) throw new Error("Missing project menu");
      if (document.querySelector(".project-menu-scroll") && mounted.length > 20) throw new Error("Unbounded project menu");
      if (i % 2) (mounted[0] as HTMLElement).click();
      else {
        key("ArrowUp"); // Last project is the empty default group.
        key("ArrowUp");
        const selected = document.activeElement as HTMLElement;
        if (!selected?.textContent?.includes("p499 (200)")) throw new Error("Wrong project after arrow wrap");
        selected.click();
      }
      await settle();
      check(panel, i % 2 ? size : size / projects);
    }
  }

  for (let i = 0; i < 20; i++) {
    const key = "\nrun:" + i;
    const start = performance.now();
    measure("select", () => setSelectedKey(key));
    await frame();
    record("selectFirstFrame", start);
    await frame();
    record("selectFrames", start);
    if (taskProject()?.id !== "p" + i) throw new Error("Wrong task project after selection");
    measure("taskLookup", () => {
      const target = findTaskSession()({ host: "", id: "run_id:run-" + i, name: "", known: true });
      if (target?.key !== key) throw new Error("Wrong executor after selection");
    });
    await settle();
  }
  setSelectedKey(undefined);
  await settle();

  if (mixed) {
    // Include the asynchronous settings echo before the first callback.
    for (let i = 0; i < 6; i++) {
      const start = performance.now();
      const compact = !(i % 2);
      measure("compact", () => setCompactRows("\nrun:0", compact));
      await frame();
      record("compactFirstFrame", start);
      await frame();
      record("compactFrames", start);
      const first = listRows().find(r => r.id === "\nrun:0");
      if (first?.type !== "card" || first.compactRow !== compact) throw new Error("Wrong compact state");
      check(panel, size);
    }
  }

  // Verify a distant project, scrolling back from the end, and selection
  // eligibility through scope changes. Keep this outside the timings above.
  panel.scrollTop = panel.scrollHeight;
  await settle();
  const end = check(panel, size);
  if (end.mounted !== end.visible + 6) throw new Error("Scrolling lost the row buffer");
  if (![...panel.querySelectorAll<HTMLElement>(".vrow")].some(el => el.dataset.key === listRows().at(-1)?.id)) {
    throw new Error("Last row did not mount");
  }
  batch(() => { setMulti("\nrun:0", true); setMulti("\nrun:499", true); });
  await settle();
  if (!document.querySelector(".selection-bar")) throw new Error("Missing selection");
  setProjectFilter(["p499"]);
  await settle();
  check(panel, size / projects);
  if (document.querySelector(".selection-bar")) throw new Error("Filtered selection leaked");
  setProjectFilter(["p0", "p499"]);
  await settle();
  check(panel, 2 * size / projects);
  if (!document.querySelector(".selection-bar")) throw new Error("Selection lost after project change");
  setStripMode(true);
  await settle();
  const strip = document.querySelector<HTMLElement>(".strip-scroll")!;
  check(strip, 2 * size / projects);
  setProjectFilter([]);
  await settle();
  check(strip, size);
  return { harness: "Mounted session list, synthetic project filters", platform: {}, size, projects, changes,
    viewport, mixed, shownMs, summary: shownSummary(), samples, starts };
}

Object.assign(globalThis, { zerusPerf: { run } });
