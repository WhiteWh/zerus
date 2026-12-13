// Mounted production SessionList with synthetic store batches and no native IPC.
// Build and run on private Xvfb as documented in bench/README.md.
import { batch } from "solid-js";
import { render } from "solid-js/web";
import { applyBatch } from "../store/catalog";
import { applyGrouping } from "../store/organization";
import { projectListFixture } from "../store/projectListFixture";
import { setMulti, setProjectFilter, setStripMode } from "../store/ui";
import { emptyBatch, type Batch } from "../types";
import { filterCounts, listRows, projectChoices, shownSummary } from "../ui/sessions/model";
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
  batch(() => { applyBatch(update); applyGrouping(update); });
}

async function run() {
  const samples: Record<string, number[]> = {};
  const record = (key: string, start: number) => (samples[key] ??= []).push(performance.now() - start);
  function measure(label: string, change: () => void) {
    const start = performance.now();
    change();
    listRows();
    filterCounts();
    projectChoices();
    shownSummary();
    record(label, start);
  }

  render(() => <SessionList />, document.getElementById("root")!);
  await settle();
  const { initial, row } = projectListFixture(size, projects);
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
  const before = listRows();
  for (let i = 0; i < changes; i++) {
    measure("unchanged", () => apply({ upserts: [row(i)] }));
    measure("working", () => apply({ upserts: [row(i, true)] }));
  }
  if (listRows() !== before || shownSummary().working !== changes) throw new Error("Status update rebuilt or lost rows");

  for (let i = 0; i < 20; i++) {
    measure("filter", () => setProjectFilter(["p" + i]));
    await settle();
    check(panel, size / projects);
    const start = performance.now();
    measure("clear", () => setProjectFilter([]));
    await settle();
    record("clearFrames", start);
    check(panel, size);
  }

  // Verify a distant project, scrolling back from the end, and selection
  // eligibility through scope changes. Keep this outside the timings above.
  panel.scrollTop = panel.scrollHeight;
  await settle();
  check(panel, size);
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
    viewport, shownMs, summary: shownSummary(), samples };
}

Object.assign(globalThis, { zerusPerf: { run } });
