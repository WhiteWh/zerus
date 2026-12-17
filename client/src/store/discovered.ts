import { createSignal } from "solid-js";
import type { ParentLinkOut, TerminalObservation } from "../types";
import type { Session } from "../ui/sessions/types";

// Window-local presentation only. A terminal is never a native child and
// these preferences are never sent as supervisor or termination authority.
type Preference = { hidden?: boolean; parent?: { id: string; name: string } | null };
const key = "zerus.discovered.v1";
const limit = 256;
const uuid = (id: unknown): id is string => typeof id === "string" && /^[\da-f]{8}-(?:[\da-f]{4}-){3}[\da-f]{12}$/i.test(id);

function read() {
  const values = new Map<string, Preference>();
  try {
    const raw = localStorage.getItem(key);
    if (!raw || raw.length > 1048576) return values;
    for (const [k, item] of JSON.parse(raw).slice(-limit)) {
      if (typeof k !== "string" || k.length > 512 || !item) continue;
      const p = item.parent;
      if (p != null && (!uuid(p.id) || typeof p.name !== "string" || p.name.length > 1024)) continue;
      values.set(k, { hidden: item.hidden === true, parent: p });
    }
  } catch { /* Storage is optional. */ }
  return values;
}

const preferences = read();
const [visibility, refresh] = createSignal(0);
export const terminalVisibility = visibility;
const identity = (machine: string, d: TerminalObservation) => JSON.stringify([machine, d.id]);

export function terminalParent(d: TerminalObservation, machine: string): ParentLinkOut | undefined {
  const override = preferences.get(identity(machine, d))?.parent;
  const id = override === undefined ? d.launcher : override?.id;
  if (!machine || !uuid(id)) return;
  return { machine, session_id: id, name: override?.name ?? "", conversation_id: "", run_id: "", state: "live" };
}

export function terminalHidden(s: Session) {
  return !!s.discovered && !!preferences.get(identity(s.discovered.machine, s.discovered))?.hidden;
}

export function saveTerminal(s: Session, update: Preference) {
  if (!s.discovered || !s.discovered.machine) return false;
  const id = identity(s.discovered.machine, s.discovered);
  const item = { ...preferences.get(id), ...update };
  preferences.delete(id);
  if (item.hidden || item.parent !== undefined) preferences.set(id, item);
  if (preferences.size > limit) preferences.delete(preferences.keys().next().value!);
  try { localStorage.setItem(key, JSON.stringify([...preferences])); } catch { /* Keep in memory. */ }
  refresh(n => n + 1);
  return true;
}

export function checkTerminalReplacement(previous: Session | undefined, next: Session) {
  if (previous && terminalHidden(previous) !== terminalHidden(next)) refresh(n => n + 1);
}
