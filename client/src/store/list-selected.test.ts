import { batch, createSignal } from "solid-js";
import { expect, it, vi } from "vitest";
import { bindActivity } from "./actions";
import { applyBatch } from "./catalog";
import { applyGrouping } from "./organization";
import { projectListFixture } from "./projectListFixture";
import { setSelectedKey, setStateFilter } from "./ui";
import { emptyBatch, type Batch } from "../types";
import { listRows, shownSummary } from "../ui/sessions/model";

vi.hoisted(() => { vi.stubGlobal("location", new URL("http://localhost/")); });

function apply(part: Partial<Batch>) {
  const b = { ...emptyBatch(), ...part };
  batch(() => { applyBatch(b); applyGrouping(b); });
}

it.each([1, 3])("keeps list structure when selected Activity has no children (%i headers)", count => {
  const { initial, row } = projectListFixture(512, Math.max(1, count - 1));
  const id = "\nrun:0";
  const [summary, publish] = createSignal<Record<string, unknown>>();
  bindActivity({ target: () => ({ id }), summary, loaded: () => true, ended: () => false, error: () => undefined });
  setStateFilter("all");
  setSelectedKey(undefined);
  apply({ ...initial, grouping: { ...initial.grouping, headers: initial.grouping.headers.slice(0, count) } });
  const rows = listRows();
  const inspection = (time: number, subagents = {}) =>
    publish({ conversation_id: "conv-0", last_event_at: time, subagents });
  const update = (time: number, subagents = {}) => {
    const first = row(0, true);
    apply({ upserts: [{ ...first, row: { ...first.row, updated_at: time, subagents } }] });
  };
  setSelectedKey(id);
  inspection(1);
  update(2);
  inspection(2);
  expect(listRows() === rows).toBe(true);
  expect(shownSummary().working).toBe(1);

  const child = { helper: { state: "working" } };
  const shown = () => listRows().some(r => r.type === "child" && r.child.id === "helper");
  inspection(3, child);
  expect(shown()).toBe(true);
  update(4);
  expect(shown()).toBe(false);
  update(5, child);
  expect(shown()).toBe(true);
  inspection(5);
  expect(shown()).toBe(false);
  setSelectedKey(undefined);
  expect(shown()).toBe(true);
  update(6);
  expect(shown()).toBe(false);
  // No top-level scalar changes on these two catalog updates.
  update(6, child);
  expect(shown()).toBe(true);
  update(6);
  expect(shown()).toBe(false);
});
