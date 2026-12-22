// WhiteWh fork (docs/fork-project-panel.md): a project's setup on this computer,
// kept by hgs (`hgs project setup`) and shared with agents and the CLI: its
// routing (ui/sessions/project-agents.ts), whether AI agents may read and
// change it, and whether Project tools pairing may go over SSH. A change made
// by an agent or in a terminal shows here within seconds; a change made here
// applies at once to the next New session and the next Project tools call.
import { createRoot } from "solid-js";
import { createStore, reconcile } from "solid-js/store";
import { invoke } from "@tauri-apps/api/core";
import { settings, setSetting } from "./settings";
import { parseRules, withEntry, type AgentRules, type PoolEntry } from "../ui/sessions/project-agents";

export interface ProjectSetup {
  project: string;
  name: string;
  aiAccess: boolean;
  sshPairing: boolean;
  routing?: AgentRules;
  /** Computers paired with this one for the project's Project tools. */
  paired: string[];
}

export interface ConnectReply {
  paired: boolean;
  summary: string;
  verification_code?: string;
  expires_at?: number;
  workspace?: string;
}

const LEGACY = "projects/agents/";
const REFRESH_MS = 15_000;
const [setups, setSetups] = createStore<Record<string, ProjectSetup>>({});
let loaded = false;

const native = <T>(action: Record<string, unknown>) =>
  inTauri() ? invoke<T>("project_setup", { action }) : Promise.reject(new Error("Project setup needs the desktop app."));

const isRules = (routing: unknown) => !!routing && typeof routing === "object" && !Array.isArray(routing);

function fromRow(row: Record<string, unknown>): ProjectSetup {
  return {
    project: String(row.project ?? ""), name: String(row.name ?? ""),
    aiAccess: row.ai_access !== false, sshPairing: row.ssh_pairing === true,
    routing: isRules(row.routing) ? parseRules(JSON.stringify(row.routing)) : undefined,
    paired: Array.isArray(row.paired) ? row.paired.filter((p): p is string => typeof p === "string") : [],
  };
}

const store = (row: Record<string, unknown>) => {
  const setup = fromRow(row);
  if (setup.project) setSetups(setup.project, reconcile(setup));
  return setup;
};

/** Reads every project's setup from hgs; the rules saved by older desktops move there once. */
export async function refreshProjectSetups(): Promise<void> {
  if (!inTauri()) return;
  try {
    const reply = await native<{ projects: Record<string, unknown>[] }>({ op: "show" });
    const seen = new Set<string>();
    for (const row of reply.projects ?? []) seen.add(store(row).project);
    for (const id of Object.keys(setups)) if (!seen.has(id)) setSetups(id, undefined!);
    if (!loaded) { loaded = true; await migrate(seen); }
  } catch { /* the last known setup stays */ }
}

/** Rules an older desktop kept in its own settings move to hgs, once. */
async function migrate(known: Set<string>) {
  for (const [key, value] of Object.entries(settings)) {
    if (!key.startsWith(LEGACY) || typeof value !== "string" || !value) continue;
    const project = key.slice(LEGACY.length);
    try {
      if (!known.has(project) || !setups[project]?.routing) await send({ project, routing: parseRules(value) });
      await setSetting(key, null);
    } catch { /* tried again at the next start */ }
  }
}

// Checked here rather than imported from the bridge: this runs at import
// time, and tests that mock the bridge would otherwise fail to load.
const inTauri = () => typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

createRoot(() => {
  if (!inTauri()) return;
  void refreshProjectSetups();
  setInterval(() => { if (document.visibilityState === "visible") void refreshProjectSetups(); }, REFRESH_MS);
  window.addEventListener("focus", () => void refreshProjectSetups());
});

async function send(change: Record<string, unknown>): Promise<ProjectSetup> {
  return store(await native<Record<string, unknown>>({ op: "set", ...change }));
}

/** The project's setup (reactive), if hgs has one. */
export const projectSetup = (project: string): ProjectSetup | undefined => setups[project];

/** Whether the project has saved rules (reactive). */
export const hasAgentRules = (project: string) => !!setups[project]?.routing;

/** The project's rules (reactive); the defaults when none are saved. */
export const agentRules = (project: string): AgentRules => setups[project]?.routing ?? parseRules("");

/** The saved rules, or undefined when the project has none (New session offers every computer then). */
export const savedAgentRules = (project: string): AgentRules | undefined => setups[project]?.routing;

/** Shows the change at once, then keeps what hgs saved (or the previous setup when it refused). */
async function apply(project: string, next: AgentRules, change: Record<string, unknown>): Promise<boolean> {
  const before = setups[project];
  setSetups(project, (old) => ({ ...(old ?? { project, name: "", aiAccess: true, sshPairing: false, paired: [] }), routing: next }));
  try {
    await send({ project, ...change });
    return true;
  } catch {
    setSetups(project, reconcile(before ?? (undefined as unknown as ProjectSetup)));
    return false;
  }
}

export function saveAgentRules(project: string, rules: AgentRules): Promise<boolean> {
  return apply(project, rules, { routing: rules });
}

/** Changes the defaults and pool entries that differ, so a concurrent change of another field is kept. */
export function changeAgentRules(project: string, change: (rules: AgentRules) => AgentRules): Promise<boolean> {
  const before = agentRules(project);
  const next = change(before);
  const patch: Record<string, unknown> = {};
  for (const field of ["agent", "account", "model", "last", "autoGrant"] as const) {
    if (next[field] !== before[field]) patch[field] = next[field];
  }
  const pool: Record<string, Partial<PoolEntry>> = {};
  for (const [computer, entry] of Object.entries(next.pool)) {
    const old = before.pool[computer];
    if (!old || old.enabled !== entry.enabled || old.mode !== entry.mode || old.workspace !== entry.workspace) pool[computer] = entry;
  }
  if (Object.keys(pool).length) patch.pool = pool;
  return Object.keys(patch).length ? apply(project, next, patch) : Promise.resolve(true);
}

export const setPoolEntry = (project: string, computer: string, patch: Partial<PoolEntry>) =>
  apply(project, withEntry(agentRules(project), computer, patch), { pool: { [computer]: patch } });

/** Turns AI access or pairing over SSH on or off (the person's choice). */
export async function setProjectPermissions(project: string, change: { ai_access?: boolean; ssh_pairing?: boolean }): Promise<void> {
  await send({ project, ...change });
}

/**
 * Connects `computer` to the project in Project tools mode in one step: the
 * project's profile here, the computer in the pool with its working folder, and
 * the pairing (over SSH when allowed, otherwise the reply carries the code).
 */
export async function connectComputer(project: string, computer: string, workspace: string): Promise<ConnectReply> {
  const reply = await native<ConnectReply>({ op: "connect", project, computer, workspace });
  await refreshProjectSetups();
  return reply;
}
