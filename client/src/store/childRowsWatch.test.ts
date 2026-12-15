import { createSignal } from "solid-js";
import { createStore } from "solid-js/store";
import { expect, it, vi } from "vitest";
import { compactNewChildren } from "./childRowsWatch";
import { CHILD_ROWS_SEEN } from "./childRows";

const watch = vi.hoisted(() => ({ blocks: vi.fn(), save: vi.fn(), compact: vi.fn() }));
vi.mock("./ui", () => ({ orderedRowBlocks: watch.blocks, setCompactRows: watch.compact, compactRows: {} }));
vi.mock("./settings", () => ({ flag: () => true, settingsLoaded: () => true, settings: {}, setSetting: watch.save }));

it("preserves same-second order, notices adoptions and leaves previously expanded children alone", () => {
  const [active, enable] = createSignal(true);
  const link = (at: number) => ({ machine: "box", at });
  const [a, setA] = createStore({ key: "a", parent: link(10) });
  const [b, setB] = createStore({ key: "b", parent: undefined as ReturnType<typeof link> | undefined });
  let visits = 0;
  const first = [a, { key: "plain", get parent() { visits++; return undefined; } }];
  const [blocks, replace] = createSignal<unknown[][]>([first]);
  watch.blocks.mockImplementation(blocks);
  compactNewChildren(active);
  expect(watch.compact).not.toHaveBeenCalled();
  const initial = visits;
  expect(initial).toBeGreaterThan(0);
  replace([first, [b, { key: "c", parent: link(10) }]]);
  expect(visits).toBe(initial);
  expect(watch.compact.mock.calls).toEqual([["c", true]]);
  setB("parent", link(10));
  expect(watch.save).toHaveBeenLastCalledWith(CHILD_ROWS_SEEN, JSON.stringify({ box: [10, ["a", "c", "b"]] }));
  expect(watch.compact.mock.calls).toEqual([["c", true], ["b", true]]);
  setA("parent", "at", 11);
  expect(watch.compact).toHaveBeenLastCalledWith("a", true);
  enable(false);
  replace([]);
  replace([[a]]);
  enable(true);
  expect(watch.compact).toHaveBeenCalledTimes(3);
});
