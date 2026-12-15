import { createSignal } from "solid-js";
import { readTaskExecutorArchive } from "../bridge";
import type { Task } from "../ui/screens/tasks-ui";
import type { ViewRow } from "../types";

// One outstanding, bounded query, independent of the person's Archive tab.
// Cache only a small window. An incomplete read never means "no archive".
const LIMIT = 50;
const RETAINED = LIMIT * 2;
const [seen, setSeen] = createSignal(new Map<string, ViewRow | null | "unknown">());
const key = (t: Task) => JSON.stringify([t.executor.machine, t.executor.host, t.executor.id, t.executor.name, t.dispatchId]);
export const archiveEvidence = (t: Task) => seen().get(key(t));
let lane = Promise.resolve();
const pending = new Map<string, Promise<void>>();
export function checkArchive(t: Task, force = false) {
  const ref = t.executor, id = key(t);
  if (!["missing", "archive-check", "archived"].includes(t.continuity ?? "") || ref.host == null || !ref.machine
      || !ref.name || !ref.id || (!force && seen().has(id))) return;
  if (pending.has(id)) return pending.get(id);
  if (pending.size >= LIMIT) return;
  const work = lane.then(async () => {
    let result: ViewRow | null | "unknown";
    try {
      const row = await readTaskExecutorArchive(ref.host!, ref.machine!, ref.name, ref.id);
      result = !row ? null : row.state === "archived" && row.archive_id && row.name === ref.name
        && (row.launch_id && "launch_id:" + row.launch_id === ref.id || row.run_id && "run_id:" + row.run_id === ref.id) ? row : "unknown";
    } catch { result = "unknown"; }
    pending.delete(id);
    setSeen(old => {
      const next = new Map(old);
      next.delete(id);
      next.set(id, result);
      if (next.size > RETAINED) next.delete(next.keys().next().value!);
      return next;
    });
  });
  pending.set(id, work);
  lane = work;
  return work;
}
