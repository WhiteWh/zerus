import { createSignal } from "solid-js";
import type { TaskRef } from "../ui/screens/tasks-ui";
import { taskSessionIdentity, type Session } from "../ui/sessions/types";

// Keep one row key for the common case. A duplicate in another project
// must remain resolvable, two in the same project must be ambiguous.
type Index = Map<string, string | Set<string>>;

function add(index: Index, key: string, id: string) {
  const match = index.get(key);
  if (match === undefined) index.set(key, id);
  else if (typeof match === "string") index.set(key, new Set([match, id]));
  else match.add(id);
}

function drop(index: Index, key: string, id: string) {
  const match = index.get(key);
  if (typeof match === "string") index.delete(key);
  else if (match?.delete(id) && match.size === 1) index.set(key, match.values().next().value!);
}

/** Update before reconcile mutates an existing row. Only current catalog
 * keys are retained. Read the live project and row when resolving a task. */
export function createTaskTargets() {
  const byId: Index = new Map(), byName: Index = new Map();
  const [revision, changed] = createSignal(undefined, { equals: false });
  const [archiveRevision, membershipChanged] = createSignal(0);

  function update(before: Session | undefined, after: Session | undefined) {
    if (before && after && (before.state === "archived") !== (after.state === "archived")) membershipChanged(n => n + 1);
    const previous = before?.state === "archived" ? undefined : before;
    const next = after?.state === "archived" ? undefined : after;
    if (previous?.name === next?.name && previous?.runId === next?.runId && previous?.launchId === next?.launchId) return;
    if (previous) {
      drop(byName, previous.name, previous.key);
      const identity = taskSessionIdentity(previous);
      if (identity) drop(byId, identity, previous.key);
    }
    if (next) {
      add(byName, next.name, next.key);
      const identity = taskSessionIdentity(next);
      if (identity) add(byId, identity, next.key);
    }
    changed();
  }

  function find(ref: TaskRef, read: (key: string) => Session | undefined) {
    if (ref.host === null || (!ref.id && !ref.known)) return;
    revision();
    const ids = ref.id ? byId.get(ref.id) : byName.get(ref.name);
    if (ids === undefined) return;
    if (typeof ids === "string") {
      const row = read(ids);
      return row?.computer === ref.host ? row : undefined;
    }
    let result: Session | undefined;
    for (const id of ids) {
      const row = read(id);
      if (!row || row.computer !== ref.host) continue;
      if (result) return;
      result = row;
    }
    return result;
  }

  return { update, find, archiveRevision };
}
