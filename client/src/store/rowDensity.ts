import { batch, createComputed, createMemo, createSignal, on, onCleanup, untrack } from "solid-js";
import { createStore, produce, reconcile, unwrap } from "solid-js/store";

export const ROW_DENSITY_KEY = "workspace/collapsedSessionRows";
export const MAX_COMPACT_ROWS = 50_000;
type Keys = readonly [string, string];

export interface DensityPort {
  stored(): unknown;
  ready: Promise<unknown>;
  save(keys: string[]): Promise<boolean>;
  keys(row: string): Keys | undefined;
  sectionDensity?: {
    keys(row: string): Keys | undefined;
    subscribe(listener: (row: string) => void): () => void;
  };
}

/** The existing settings writer stores only fixed-size Qt-compatible hashes.
 * Rows without verified keys keep a bounded in-memory choice (browser/replay).
 * Existing explicit false/empty settings always win over an imported family. */
export function createRowDensity(port: DensityPort) {
  const [overrides, setOverride] = createStore<Record<string, boolean>>({});
  const touched = new Set<string>();
  const adopting = new Set<string>();
  const [cleared, setCleared] = createSignal(false);
  const saved = createMemo(() => {
    const raw = port.stored();
    return new Set(Array.isArray(raw) && raw.length <= MAX_COMPACT_ROWS
      ? raw.filter((s): s is string => typeof s === "string" && /^[0-9a-f]{64}$/u.test(s)) : []);
  });
  const valid = (keys: Keys | undefined): keys is Keys => Array.isArray(keys) && keys.length === 2
    && keys.every((s) => typeof s === "string" && /^[0-9a-f]{64}$/u.test(s));
  const persist = (keys: Set<string>) => { void port.save([...keys].sort()).catch(() => {}); };

  // Qt upgrades a conversation-less key when the exact identity arrives.
  // Only the observed row is considered; unloaded rows are never inferred.
  function adopt(keys: Keys) {
    if (keys[0] === keys[1] || adopting.has(keys[1]) || adopting.size >= MAX_COMPACT_ROWS) return;
    adopting.add(keys[1]);
    void port.ready.then(() => {
      const values = new Set(saved());
      if (!cleared() && values.delete(keys[1])) { values.add(keys[0]); persist(values); }
    // One attempt per observed fallback in this viewer. A refused settings
    // write must not become a retry loop driven by reactive rendering.
    }).catch(() => {});
  }
  function persisted(keys: Keys, values: Set<string> | undefined): boolean {
    if (!values?.size) return false;
    if (values.has(keys[0])) return true;
    if (values.has(keys[1])) { adopt(keys); return true; }
    return false;
  }
  const preferences = () => cleared() ? undefined : saved();
  function get(row: string) {
    const local = overrides[row];
    if (local !== undefined) return local;
    const values = preferences();
    if (!values?.size) return false;
    const keys = port.keys(row);
    return valid(keys) && persisted(keys, values);
  }

  // A list section has a single owner and is rebuilt as a unit. Track
  // its overrides together so missing keys never allocate a Solid node
  // per session. Release all keys when the section is replaced.
  const sections = new Set<(row?: string) => void>();
  const savedSections = new Map<Set<string>, () => void>();
  // The settings writer echoes a whole array even for one toggle. Compare
  // it once and notify only sections that use one of the changed hashes.
  // Local overrides take precedence and need no second layout on echo.
  createComputed(on(preferences, (next, previous) => {
    if (!savedSections.size) return;
    const delta = new Set<string>();
    if (previous) for (const key of previous) if (!next?.has(key)) delta.add(key);
    if (next) for (const key of next) if (!previous?.has(key)) delta.add(key);
    if (!delta.size) return;
    batch(() => {
      for (const [hashes, invalidate] of savedSections) {
        const [small, large] = delta.size < hashes.size ? [delta, hashes] : [hashes, delta];
        for (const hash of small) {
          if (large.has(hash)) { invalidate(); break; }
        }
      }
    });
  }, { defer: true }));
  function section() {
    const [track, changed] = createSignal(undefined, { equals: false });
    const members = new Set<string>();
    const invalidate = (row?: string) => {
      if (row === undefined || members.has(row)) changed();
    };
    sections.add(invalidate);
    onCleanup(() => sections.delete(invalidate));
    track();
    const source = port.sectionDensity;
    if (!source) return (row: string) => { members.add(row); return get(row); };
    const values = untrack(preferences), local = unwrap(overrides);
    const hashes = new Set<string>();
    savedSections.set(hashes, invalidate);
    onCleanup(() => savedSections.delete(hashes));
    onCleanup(source.subscribe(invalidate));
    return (row: string) => {
      members.add(row);
      const override = local[row];
      if (override !== undefined) return override;
      const keys = source.keys(row);
      if (!valid(keys)) return false;
      hashes.add(keys[0]);
      hashes.add(keys[1]);
      return persisted(keys, values);
    };
  }
  function edit(row: string | undefined, write: () => void) {
    batch(() => {
      write();
      for (const invalidate of sections) invalidate(row);
    });
  }
  function set(row: string, compact: boolean) {
    if (!touched.has(row)) {
      if (touched.size >= MAX_COMPACT_ROWS) return;
      touched.add(row);
    }
    edit(row, () => setOverride(row, compact));
    const keys = port.keys(row);
    if (!valid(keys)) return;
    void port.ready.then(() => {
      const values = new Set(saved());
      values.delete(keys[1]);
      if (compact && !values.has(keys[0]) && values.size >= MAX_COMPACT_ROWS) {
        edit(row, () => setOverride(produce((o) => { delete o[row]; })));
        touched.delete(row);
        return;
      }
      if (compact) values.add(keys[0]);
      else values.delete(keys[0]);
      persist(values);
    }).catch(() => {});
  }
  function expandAll() {
    edit(undefined, () => {
      setOverride(reconcile({}));
      touched.clear();
      setCleared(true);
    });
    void port.ready.then(() => { persist(new Set()); setCleared(false); }).catch(() => {});
  }
  const any = () => Object.values(overrides).some(Boolean) || (!cleared() && saved().size > 0);
  return { get, section, set, expandAll, any };
}
