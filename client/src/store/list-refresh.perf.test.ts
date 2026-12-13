import { batch } from "solid-js";
import { expect, it, vi } from "vitest";
import { emptyBatch, type Batch } from "../types";
import { filterCounts, listRows, projectChoices, shownSummary } from "../ui/sessions/model";
import { applyBatch } from "./catalog";
import { applyGrouping } from "./organization";
import { projectListFixture } from "./projectListFixture";
import { setProjectFilter, setSelectedKey } from "./ui";

vi.hoisted(() => { vi.stubGlobal("location", new URL("http://localhost/")); });

// Opt in with ZERUS_LIST_ROWS=20000. Exercise the app's reactive model,
// including its subscribers, without DOM layout or transport.
const node = globalThis as unknown as {
  process: { env: Record<string, string | undefined>; stdout: { write(text: string): void } };
};
const size = Number(node.process.env.ZERUS_LIST_ROWS);
const projects = Number(node.process.env.ZERUS_LIST_PROJECTS ?? 100);
const updates = Number(node.process.env.ZERUS_LIST_UPDATES ?? 10);
const header = (id: string) => ({
  id, name: id, color: null, accessible: true, collapsed: false, is_default: id === "ungrouped", palette: 0,
});
function apply(part: Partial<Batch>) {
  const update = { ...emptyBatch(), ...part };
  batch(() => { applyBatch(update); applyGrouping(update); });
}

it.skipIf(!size)("measures one status change and one project filter in the session list", () => {
  expect(Number.isInteger(size) && size >= projects && size <= 100_000).toBe(true);
  const samples: Record<string, number[]> = {};
  function measure(label: string, change: () => void) {
    const start = performance.now();
    change();
    listRows();
    filterCounts();
    projectChoices();
    shownSummary();
    (samples[label] ??= []).push(performance.now() - start);
  }
  const { row, rows, initial: snapshot } = projectListFixture(size, projects);
  measure("initial", () => apply(snapshot));
  expect(shownSummary().shown).toBe(size);
  const initial = listRows();
  expect(updates).toBeLessThanOrEqual(size);
  for (let i = 0; i < updates; i++) {
    measure("unchanged", () => apply({ upserts: [row(i)] }));
    measure("working", () => apply({ upserts: [row(i, true)] }));
    expect(shownSummary().working).toBe(i + 1);
    expect(filterCounts().working).toBe(i + 1);
    expect(listRows() === initial).toBe(true);
    const first = listRows()[0];
    expect(first.type === "header" && first.working).toBe(Math.floor(i / projects) + 1);
  }
  for (let i = 0; i < 5; i++) {
    measure("select", () => setSelectedKey(rows[i].computer + "\n" + rows[i].key));
    measure("filter", () => setProjectFilter([`p${i}`]));
    expect(shownSummary().shown).toBe(Math.ceil((size - i) / projects));
    measure("clear", () => setProjectFilter([]));
    expect(shownSummary().shown).toBe(size);
  }
  node.process.stdout.write(JSON.stringify({ size, projects, updates, milliseconds: samples }) + "\n");
}, 180_000);

it("keeps live header counts across block boundaries, project moves, disconnects and replacements", () => {
  setProjectFilter([]);
  setSelectedKey(undefined);
  const { row, rows } = projectListFixture(130, 2);
  const groups = rows.map(({ computer, key }, i) => ({
    computer, key, group: i < 129 ? "first" : "second", rank: (i + 1) * 1024,
  }));
  apply({
    replaces: [{ computer: "", rows }], computers: [{ computer: "", status: "live", attempt: 0 }], groups,
    grouping: {
      loaded: true, default_project: "first", ready: true, reason: null, busy: false,
      status: "", status_error: false, conflicts: 0, headers: [header("first"), header("second")],
    },
  });
  const original = listRows();
  const first = original[0];
  expect(first.type).toBe("header");
  apply({ upserts: [row(0, true), row(64, true), row(128, true)] });
  expect(listRows() === original).toBe(true);
  expect(first.type === "header" && first.working).toBe(3);
  expect(shownSummary()).toEqual({ shown: 130, attention: 0, working: 3 });
  setProjectFilter(["second"]);
  expect(filterCounts().working).toBe(0);
  setProjectFilter([]);
  expect(listRows() === original).toBe(true);
  setProjectFilter(["second"]);
  apply({ groups: [{ ...groups[64], group: "second" }] });
  expect(filterCounts().working).toBe(1);
  expect(shownSummary().shown).toBe(2);
  expect(projectChoices().map(p => p.count)).toEqual([128, 2]);
  setProjectFilter([]);
  expect(listRows() === original).toBe(false);
  expect(listRows().slice(-2).map(row => row.id)).toEqual(["\nrun:64", "\nrun:129"]);
  setProjectFilter(["second"]);
  apply({ computers: [{ computer: "", status: "reconnecting", attempt: 1 }] });
  expect(shownSummary().working).toBe(0);
  apply({ computers: [{ computer: "", status: "live", attempt: 0 }], replaces: [{ computer: "", rows: [row(129)] }] });
  expect(shownSummary()).toEqual({ shown: 1, attention: 0, working: 0 });
  expect(projectChoices().map(p => p.count)).toEqual([0, 1]);
  setProjectFilter([]);
});
