import { batch, createMemo, createRoot, createSignal } from "solid-js";
import { expect, it, vi } from "vitest";
import { emptyBatch, type Batch } from "../types";
import { parentIndex } from "../ui/sessions/model";
import { createCatalog, toSession } from "./catalog";
import { createCatalogParents } from "./catalogParents";
import { createMachineCards } from "./machines";
import { machineMeta, rowOut } from "./testing";
import type { Session } from "../ui/sessions/types";

vi.hoisted(() => { vi.stubGlobal("location", new URL("http://localhost/")); });

const child = (machine: string, session_id: string, conversation_id: string) => toSession("", "child", {
  ...rowOut("", 0).row,
  parent: { machine, session_id, conversation_id, run_id: "run", state: "running", name: "claude/sample/old" },
});

it("agrees with an ordered scan across aliases, rekeys, removal, replacement and coalesced pages", () => {
  createRoot(dispose => {
    const { cards, applyMachines } = createMachineCards();
    const { applyBatch, plainRows, lookupParent } = createCatalog(undefined, applyMachines);
    const machineOf = (computer: string) => cards[computer]?.machine_id;
    const [enabled, setEnabled] = createSignal(true);
    const find = createMemo(() => lookupParent(enabled(), machineOf));
    const queries = ["box", "other"].flatMap(m => ["", "s0", "s1", "unknown"].flatMap(id =>
      ["", "c0", "c1"].map(c => child(m, id, c))));
    const answers = createMemo(() => queries.map(find()));
    const apply = (changes: Partial<Batch>) => applyBatch({ ...emptyBatch(), ...changes });
    const check = () => expect(answers()).toEqual(queries.map(parentIndex(plainRows(), machineOf)));
    const machine = (computer: string, id: string) => ({ computer, machine: machineMeta(computer, {}, { machine_id: id }) });
    const row = (computer: string, i: number, session_id: string, conversation_id: string) =>
      rowOut(computer, i, { session_id, conversation_id });
    const a = row("a", 0, "s0", "c0"), b = row("b", 1, "s0", "c0"), c = row("b", 2, "", "c0");
    apply({ machines: [machine("a", "box"), machine("b", "box")], upserts: [a, b, c] });
    check();
    const previous = find();
    apply({ upserts: [{ ...a, row: { ...a.row, status: "working" } }] });
    expect(find()).toBe(previous);
    check();
    apply({ machines: [machine("b", "other")] });
    check();
    apply({ computers: [{ computer: "b", status: "ended", attempt: 1 }] });
    check();
    apply({ machines: [machine("b", "box")], removes: [b, c], upserts: [b] });
    check();
    // The latest matching conversation has an ID, so a different session
    // must not fall through to an earlier unidentified candidate.
    apply({ upserts: [row("a", 0, "", "c0")] });
    check();
    apply({ removes: [b] });
    check();

    let seed = 127;
    const next = (n: number) => ((seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0) >>> 8) % n;
    const host = () => ["a", "b", "c"][next(3)];
    const randomRow = (computer: string) => row(computer, next(12), ["", "s0", "s1"][next(3)], ["", "c0", "c1"][next(3)]);
    for (let i = 0; i < 160; i++) {
      if (i % 20 === 0) setEnabled(false);
      batch(() => {
        const computer = host();
        if (i % 7 === 0) apply({ machines: [machine(computer, next(2) ? "box" : "other")] });
        if (i % 4 === 0) apply({ replaces: [{ computer, rows: [randomRow(computer), randomRow(computer)] }] });
        apply({ removes: [randomRow(host())], upserts: [randomRow(host()), randomRow(host())] });
        apply({ upserts: [randomRow(computer)] });
      });
      setEnabled(true);
      check();
    }
    dispose();
  });
});

it("reads the catalog order only on activation and releases the index when the last link leaves", () => {
  const rows: Record<string, Session> = {};
  const order: string[] = [];
  let walks = 0;
  const state = { rows, get order() { walks++; return order; } };
  const registry = createCatalogParents(() => state, new Map());
  const probe = child("box", "s0", "");
  const machineOf = vi.fn(() => "box");
  const add = (i: number) => {
    const value = toSession("", String(i), { ...rowOut("", i).row, session_id: "s" + i });
    order.push(value.key);
    rows[value.key] = value;
    registry.update(undefined, value);
  };
  for (let i = 0; i < 2_000; i++) add(i);
  expect(registry.lookup(false, machineOf)(probe)).toBeUndefined();
  expect(walks).toBe(0);
  expect(registry.lookup(true, machineOf)(probe)).toBe("\n0");
  for (let i = 2_000; i < 3_000; i++) {
    add(i);
    registry.publish();
    expect(registry.lookup(true, machineOf)(probe)).toBe("\n0");
  }
  expect(walks).toBe(1);
  expect(machineOf).toHaveBeenCalledTimes(1001);
  registry.lookup(false, machineOf);
  delete rows[order.shift()!];
  expect(registry.lookup(true, machineOf)(probe)).toBeUndefined();
  expect(walks).toBe(2);
});
