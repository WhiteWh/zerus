// @vitest-environment happy-dom
import { afterEach, describe, expect, it } from "vitest";
import { createRoot, createSignal } from "solid-js";
import { applyBatch, catalog, createCatalog } from "./catalog";
import { createPriorities, identity, matchesIdentity, parseViewport, readViewport, saveViewport, type Snapshot } from "./catalogStart";
import { rememberViewport, restoreViewport } from "./restoreViewport";
import { selectedKey, setSelectedKey, stateFilter, setStateFilter } from "./ui";
import { emptyBatch, type RowOut } from "../types";

const row = (key: string, status = "ready"): RowOut => ({ computer: "", key, row: {
  agent: "codex", name: "codex/project/" + key, status, run_id: "r" + key, conversation_id: "c" + key, state: "running",
} });
const hint = { computer: "", key: "a" };
const snapshot: Snapshot = { machines: [], projects: [], accounts: [], state: "active", viewport: [hint],
  anchor: { ...hint, offset: 10 }, selected: { ...hint, run: "ra", conversation: "ca", session: "" } };
const connect = (status: string) => ({ computer: "", status, attempt: 0 });

afterEach(() => {
  window.dispatchEvent(new Event("pointerdown"));
  setSelectedKey(undefined);
  setStateFilter("all");
  localStorage.clear();
});
describe("bounded session startup", () => {
  it("rejects malformed, oversized and archive navigation", () => {
    expect(parseViewport(JSON.stringify(snapshot))).toEqual(snapshot);
    for (const invalid of [{ state: "archived" }, { projects: ["x\ny"] }, { viewport: Array(49).fill(hint) },
      { anchor: { ...hint, offset: -5000 } }, { accounts: Array(16).fill("界".repeat(900)) },
      { selected: { ...hint, run: "", session: "", conversation: "" } }]) {
      expect(parseViewport(JSON.stringify({ ...snapshot, ...invalid }))).toBeUndefined();
    }
    expect(parseViewport("{")).toBeUndefined();
  });
  it("orders the selection, visible, attention, working and recent rows without a catalog scan", () => {
    const p = createPriorities(), c = createCatalog();
    const batch = { ...emptyBatch(), upserts: [row("a"), row("b"), row("c", "working"), row("d", "attention"), row("e")] };
    c.applyBatch(batch); p.apply(batch);
    const keys = () => p.keys("\na", ["\nb", "\na"], ["\ne"], id => c.catalog.rows[id]).map(r => r.key);
    expect(keys()).toEqual(["a", "b", "d", "c", "e"]);
    const updates = { ...emptyBatch(), upserts: [row("d"), ...Array.from({ length: 10_000 }, (_, i) => row(String(i), "working"))] };
    c.applyBatch(updates); p.apply(updates);
    let lookups = 0;
    expect(p.keys("\na", ["\nb"], [], id => { lookups++; return c.catalog.rows[id]; })).toHaveLength(48);
    expect(lookups).toBeLessThan(150);
    expect(keys()).not.toContain("d");
  });
  it("waits for the live computer, then restores only an exact identity", () => {
    saveViewport(snapshot);
    applyBatch({ ...emptyBatch(), computers: [connect("reconnecting")], upserts: [row("a")] });
    expect(restoreViewport()).toEqual([hint]);
    expect(stateFilter()).toEqual("active");
    expect(selectedKey()).toBeUndefined();
    applyBatch({ ...emptyBatch(), computers: [connect("live")] });
    expect(selectedKey()).toBe("\na");
    const actual = catalog.rows["\na"];
    expect(identity(actual)).toEqual(snapshot.selected);
    for (const change of [{ runId: "other" }, { key: "other\na" }, { conversationId: "other" }, { archiveId: "archived" }]) {
      expect(matchesIdentity(snapshot.selected!, { ...actual, ...change })).toBe(false);
    }
  });
  it("never steals selection after a gesture", () => {
    applyBatch({ ...emptyBatch(), computers: [connect("reconnecting")], upserts: [row("a")] });
    saveViewport(snapshot);
    restoreViewport();
    window.dispatchEvent(new Event("wheel"));
    applyBatch({ ...emptyBatch(), computers: [connect("live")] });
    expect(selectedKey()).toBeUndefined();
  });
  it("preserves an unresolved destination and restores scroll only once when its row arrives", () => {
    applyBatch({ ...emptyBatch(), computers: [connect("reconnecting")], upserts: [row("a")] });
    saveViewport(snapshot);
    restoreViewport();
    const [visible, setVisible] = createSignal<string[]>([]);
    const attempts: [string, number][] = [];
    const dispose = createRoot(end => {
      rememberViewport(visible, () => 110, () => 100, () => 94, (id, offset) => {
        if (!visible().includes(id)) return false;
        attempts.push([id, offset]);
        return true;
      });
      return end;
    });
    try {
      window.dispatchEvent(new Event("pagehide"));
      expect(readViewport()).toEqual(snapshot);
      setVisible(["\na"]);
      setVisible(["\na", "\nb"]);
      expect(attempts).toEqual([["\na", 10]]);
      applyBatch({ ...emptyBatch(), computers: [connect("live")] });
      window.dispatchEvent(new Event("pagehide"));
      expect(readViewport()?.anchor).toEqual(snapshot.anchor);
    } finally { dispose(); }
  });
});
