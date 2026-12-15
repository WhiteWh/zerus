import { createSignal } from "solid-js";
import type { Session } from "../ui/sessions/types";

// Keep the last arrival for the requested machine, including when several
// aliases describe that machine. A status upsert can move a row to the end of
// the conversation Set without changing its position in the catalog.
type Candidates = string | Set<string>;
type MachineOf = (computer: string) => string | undefined;
type Rows = { order: string[]; rows: Record<string, Session> };

export function createCatalogParents(read: () => Rows, conversations: Map<string, Set<string>>) {
  const [revision, advance] = createSignal(0);
  const sessions = new Map<string, Candidates>();
  const position = new Map<string, number>();
  let active = false, dirty = false, arrival = 0;

  function add(row: Session) {
    if (!row.sessionId) return;
    const ids = sessions.get(row.sessionId);
    if (!ids) sessions.set(row.sessionId, row.key);
    else if (typeof ids === "string") sessions.set(row.sessionId, new Set([ids, row.key]));
    else ids.add(row.key);
  }

  function remove(row: Session) {
    if (!row.sessionId) return;
    const ids = sessions.get(row.sessionId);
    if (typeof ids === "string") sessions.delete(row.sessionId);
    else if (ids) {
      ids.delete(row.key);
      if (ids.size === 1) sessions.set(row.sessionId, ids.values().next().value!);
    }
  }

  // Called before reconcile changes the old row in place. Removals are
  // final here, after the catalog has cancelled any same-batch reinsert.
  function update(before?: Session, after?: Session) {
    if (!active) return;
    if (before && after && before.sessionId === after.sessionId && before.conversationId === after.conversationId) return;
    if (before) remove(before);
    if (after) {
      if (!before) position.set(after.key, ++arrival);
      add(after);
    } else if (before) position.delete(before.key);
    dirty = true;
  }

  function publish() {
    if (!dirty) return;
    dirty = false;
    advance(n => n + 1);
  }

  // The list owns the lifetime of the live index. An unlinked catalog
  // never allocates entries, and losing the last child releases them all.
  function lookup(enabled: boolean, machineOf: MachineOf) {
    if (!enabled) {
      active = false;
      position.clear();
      sessions.clear();
      arrival = 0;
      return () => undefined;
    }
    revision();
    const state = read(), { rows } = state;
    if (!active) {
      for (const id of state.order) {
        position.set(id, ++arrival);
        add(rows[id]);
      }
      active = true;
    }

    // Read the current machine card at resolution time. Changes to a
    // machine UUID invalidate the affected links even without row events.
    function last(ids: Candidates | undefined, machine: string) {
      if (!ids) return;
      if (typeof ids === "string") return machineOf(rows[ids].computer) === machine ? rows[ids] : undefined;
      let winner: Session | undefined, best = 0;
      for (const id of ids) {
        const rank = position.get(id)!;
        if (rank > best && machineOf(rows[id].computer) === machine) {
          winner = rows[id];
          best = rank;
        }
      }
      return winner;
    }

    return (s: Session) => {
      const p = s.parent;
      if (!p?.machine) return;
      const found = p.session_id && last(sessions.get(p.session_id), p.machine);
      if (found) return found.key;
      const old = p.conversation_id && last(conversations.get(p.conversation_id), p.machine);
      return old && (!p.session_id || !old.sessionId) ? old.key : undefined;
    };
  }
  return { update, publish, lookup };
}
