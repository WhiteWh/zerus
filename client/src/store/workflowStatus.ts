// What the Session Workflow tab and the chat share about one session's
// workflow: the attachment, its revision's graph and the active run, as
// `hgs project workflow show` reports them. The tab writes it after each
// read; the chat's status panel and the composer's Run with workflow read it,
// and read it again for the selected chat while a run is active.
import { createSignal } from "solid-js";
import * as bridge from "../bridge";
import { trText } from "../text";
import type { Definition, Executors, Next } from "./sessionWorkflow";
import { ended } from "./sessionWorkflow";

export interface VisitRecord {
  visit: number; node: string; outcome?: string; result?: unknown; record?: string; attempt?: string; delivery?: string;
}
export interface Visit { key: string; visit: VisitRecord }
export interface ListFrame { item?: unknown; index?: number; count?: number }
export interface RunView {
  id: string; request: string; revision: number; next: Next; status?: string;
  iterations: Record<string, number>; lists?: Record<string, ListFrame>;
  heads: string[]; visits: Visit[]; visit_total: number; definition?: Definition | null;
}
export interface Attachment {
  revision: number; enabled: boolean; heads: string[];
  executors?: Executors; definition?: Definition | null;
}
export interface WorkflowShow {
  attachment: Attachment | null; run: RunView | null; store?: string;
  /** The sessions Zerus started for roles, by role. */
  roles?: Record<string, string>;
}

/** A session the chat can identify: its Zerus name, project and key. */
export interface WorkflowSession { key: string; name: string; project?: string }

const [shows, setShows] = createSignal<Record<string, WorkflowShow>>({});
/** The tab or the chat asks for the selected chat's workflow on the Workflow tab. */
const [focus, setFocus] = createSignal<{ key: string; node: string } | null>(null);

export const workflowShow = (key: string | undefined): WorkflowShow | undefined => (key ? shows()[key] : undefined);
export function rememberShow(key: string, show: WorkflowShow) {
  setShows((all) => ({ ...all, [key]: show }));
}

/** A run that has not ended. */
export const runActive = (show: WorkflowShow | undefined) => !!show?.run && !ended(show.run.next);

/** Opens a step of the selected chat's workflow on its tab (the tab reads it once). */
export const openStep = (key: string, node: string) => setFocus({ key, node });
export const stepFocus = focus;
export const clearStepFocus = () => setFocus(null);

class Uncertain extends Error {}
export { Uncertain };

/** One `hgs project workflow <op>` call for `session`. */
export async function workflowCall(session: WorkflowSession, op: string, input: Record<string, unknown> = {}): Promise<Record<string, unknown>> {
  const reply = await bridge.sessionWorkflow({ session: session.name, project: session.project ?? "", op, input });
  if (reply.outcome === "done") return reply.reply;
  if (reply.outcome === "uncertain") throw new Uncertain(trText(reply.detail));
  throw new Error(trText(reply.detail));
}

const lastRead = new Map<string, number>();
const reading = new Set<string>();

/** Reads the session's workflow when the last read is older than `ageMs`.
 * A computer without the operation answers unsupported and shows nothing. */
export async function refreshShow(session: WorkflowSession, ageMs = 30_000): Promise<void> {
  const last = lastRead.get(session.key) ?? 0;
  if (reading.has(session.key) || Date.now() - last < ageMs) return;
  reading.add(session.key);
  try {
    const reply = await bridge.sessionWorkflow({ session: session.name, project: session.project ?? "", op: "show", input: {} });
    lastRead.set(session.key, Date.now());
    if (reply.outcome === "done") rememberShow(session.key, reply.reply as unknown as WorkflowShow);
  } catch {
    lastRead.set(session.key, Date.now());
  } finally {
    reading.delete(session.key);
  }
}

/** Starts a run of the attached revision with `request`, then reads again. */
export async function startRun(session: WorkflowSession, request: string): Promise<void> {
  const show = workflowShow(session.key);
  await workflowCall(session, "start", { request, heads: show?.attachment?.heads ?? [] });
  lastRead.delete(session.key);
  await refreshShow(session, 0);
}
