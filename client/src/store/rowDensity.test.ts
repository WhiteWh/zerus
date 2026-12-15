import { afterEach, describe, expect, it } from "vitest";
import { batch, createComputed, createRoot, createSignal } from "solid-js";
import { createRowDensity, MAX_COMPACT_ROWS, type DensityPort } from "./rowDensity";

const exact = "a".repeat(64), fallback = "b".repeat(64), unrelated = "c".repeat(64);
const settle = async () => { await Promise.resolve(); await Promise.resolve(); };
function port(initial: string[], ready = Promise.resolve()) {
  const [saved, setSaved] = createSignal(initial);
  const writes: string[][] = [];
  return { stored: saved, ready, keys: (row: string) => row === "unknown" ? undefined : [exact, fallback] as const,
    save: async (keys: string[]) => { setSaved(keys); writes.push(keys); return true; }, writes };
}
const disposers: (() => void)[] = [];
const density = (backend: DensityPort) => createRoot((dispose) => {
  disposers.push(dispose); return createRowDensity(backend);
});
afterEach(() => { for (const dispose of disposers.splice(0)) dispose(); });

describe("Qt row-density migration", () => {
  it("does not rebuild sections on a settings echo and routes external changes to matching hashes", async () => {
    const backend = port([]);
    const keys = (row: string) => row === "first" ? [exact, fallback] as const : [unrelated, unrelated] as const;
    const listeners = new Set<(row: string) => void>();
    const rows = density({ ...backend, keys, sectionDensity: {
      keys, subscribe(listener: (row: string) => void) {
        listeners.add(listener);
        return () => listeners.delete(listener);
      },
    } });
    const first: boolean[] = [], other: boolean[] = [];
    const dispose = createRoot(stop => {
      createComputed(() => { first.push(rows.section()("first")); });
      createComputed(() => { other.push(rows.section()("other")); });
      return stop;
    });
    rows.set("first", true);
    await settle();
    expect(backend.writes).toEqual([[exact]]);
    expect(first).toEqual([false, true]);
    expect(other).toEqual([false]);
    await backend.save([unrelated, exact]);
    await backend.save([exact, unrelated]);
    await backend.save([]);
    expect(first).toEqual([false, true]);
    expect(other).toEqual([false, true, false]);
    expect(listeners.size).toBe(2);
    dispose();
    expect(listeners.size).toBe(0);
  });

  it("tracks only the current section members across replacements and batched edits", () => {
    const backend = port([], new Promise(() => {}));
    const rows = density(backend);
    const [key, setKey] = createSignal("first");
    const seen: boolean[] = [], other: boolean[] = [];
    createRoot(dispose => {
      disposers.push(dispose);
      createComputed(() => { seen.push(rows.section()(key())); });
      createComputed(() => { other.push(rows.section()("other")); });
    });
    rows.set("first", true);
    expect(other).toEqual([false]);
    setKey("second");
    rows.set("first", false);
    expect(seen).toEqual([false, true, false]);
    batch(() => { rows.set("second", true); rows.set("other", true); });
    expect(seen).toEqual([false, true, false, true]);
    expect(other).toEqual([false, true]);
    rows.expandAll();
    expect(seen.at(-1)).toBe(false);
    expect(other.at(-1)).toBe(false);
  });

  it("does not read row identities until a saved choice arrives", () => {
    const backend = port([]);
    let lookups = 0;
    const seen: boolean[] = [];
    createRoot((dispose) => {
      disposers.push(dispose);
      const rows = createRowDensity({ ...backend, keys: (id) => { lookups++; return backend.keys(id); } });
      createComputed(() => { seen.push(rows.get("row")); });
      expect(lookups).toBe(0);
      void backend.save([exact]);
      expect(lookups).toBe(1);
      void backend.save([]);
    });
    expect(lookups).toBe(1);
    expect(seen).toEqual([false, true, false]);
  });

  it("uses exact hashes and upgrades only a matching observed fallback", async () => {
    const backend = port([fallback, unrelated]);
    const rows = density(backend);
    expect(rows.get("row")).toBe(true);
    expect(rows.get("unknown")).toBe(false);
    await settle();
    expect(backend.writes.at(-1)).toEqual([exact, unrelated]);
    rows.set("row", false);
    expect(rows.get("row")).toBe(false);
    await settle();
    expect(backend.writes.at(-1)).toEqual([unrelated]);
  });
  it("waits for settings before saving and preserves all other imported keys", async () => {
    let loaded!: () => void;
    const backend = port([unrelated], new Promise<void>((resolve) => { loaded = resolve; }));
    const rows = density(backend);
    rows.set("row", true);
    expect(rows.get("row")).toBe(true);
    expect(backend.writes).toHaveLength(0);
    loaded(); await settle();
    expect(backend.writes.at(-1)).toEqual([exact, unrelated]);
  });
  it("expands hidden/unloaded hashes too and keeps later user choices", async () => {
    const backend = port([unrelated]);
    const rows = density(backend);
    expect(rows.any()).toBe(true);
    rows.expandAll();
    expect(rows.any()).toBe(false);
    await settle();
    expect(backend.writes.at(-1)).toEqual([]);
    rows.set("row", true); await settle();
    expect(backend.writes.at(-1)).toEqual([exact]);
  });
  it("retains a bounded ephemeral choice without inventing an identity", async () => {
    const backend = port([]);
    const rows = density(backend);
    rows.set("unknown", true); await settle();
    expect(rows.get("unknown")).toBe(true);
    expect(backend.writes).toHaveLength(0);
    rows.expandAll(); await settle();
    expect(rows.get("unknown")).toBe(false);
  });
  it("does not retry a refused fallback upgrade on every render", async () => {
    const backend = port([fallback]);
    backend.save = async (keys) => { backend.writes.push(keys); return false; };
    const rows = density(backend);
    expect(rows.get("row")).toBe(true); await settle();
    expect(rows.get("row")).toBe(true); await settle();
    expect(backend.writes).toHaveLength(1);
  });
  it("updates an observed row synchronously before its save starts", () => {
    const backend = port([], new Promise(() => {}));
    const seen: boolean[] = [];
    createRoot((dispose) => {
      disposers.push(dispose);
      const rows = createRowDensity(backend);
      createComputed(() => { seen.push(rows.get("row")); });
      rows.set("row", true);
      rows.set("row", false);
    });
    expect(seen).toEqual([false, true, false]);
    expect(backend.writes).toHaveLength(0);
  });
  it("refuses another collapsed row at the bound without dropping saved hashes", async () => {
    const hashes = Array.from({ length: MAX_COMPACT_ROWS }, (_, n) => n.toString(16).padStart(64, "0"));
    const backend = port(hashes);
    const rows = density(backend);
    rows.set("row", true); await settle();
    expect(rows.get("row")).toBe(false);
    expect(backend.writes).toHaveLength(0);
    expect(backend.stored()).toEqual(hashes);
  });
});
