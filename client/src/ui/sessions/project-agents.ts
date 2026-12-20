// WhiteWh fork: a project's agent rules (docs/fork-project-panel.md). Which
// computers start this project's agents (the pool), how each reaches the
// project (its own folder, or Project tools to this computer's folder) and
// what New session preselects. Pure: store/projectAgents.ts keeps them in the
// settings under projects/agents/<id>.

/** How a pool computer reaches the project. */
export type PoolMode = "folder" | "tools";

export interface PoolEntry {
  enabled: boolean;
  mode: PoolMode;
  /** The agent's own working folder on that computer in Project tools mode. */
  workspace: string;
}

export interface AgentRules {
  /** By computer: "" is this computer, otherwise the alias. */
  pool: Record<string, PoolEntry>;
  /** New session's agent, account ("" for the agent's own) and model; "" keeps the dialog's choice. */
  agent: string;
  account: string;
  model: string;
  /** The computer the last session from this project started on. */
  last: string;
  /** Project tools access for sessions this pool starts is granted without a review dialog. */
  autoGrant: boolean;
}

export const EMPTY_RULES: Readonly<AgentRules> = Object.freeze({ pool: {}, agent: "", account: "", model: "", last: "", autoGrant: true });

const MAX_COMPUTERS = 64;
const text = (value: unknown, limit: number) => typeof value === "string" && value.length <= limit && !/[\u0000-\u001f\u007f]/u.test(value) ? value : "";
const computerKey = (key: string) => key.length <= 256 && !/[\u0000-\u001f\u007f/\\]/u.test(key);

/** The stored text's rules; anything malformed reads as no rules. */
export function parseRules(stored: string | undefined): AgentRules {
  if (!stored) return { ...EMPTY_RULES, pool: {} };
  let raw: unknown;
  try { raw = JSON.parse(stored); } catch { return { ...EMPTY_RULES, pool: {} }; }
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return { ...EMPTY_RULES, pool: {} };
  const value = raw as Record<string, unknown>;
  const pool: Record<string, PoolEntry> = {};
  const listed = value.pool && typeof value.pool === "object" && !Array.isArray(value.pool) ? Object.entries(value.pool as Record<string, unknown>) : [];
  for (const [computer, entry] of listed.slice(0, MAX_COMPUTERS)) {
    if (!computerKey(computer) || !entry || typeof entry !== "object") continue;
    const e = entry as Record<string, unknown>;
    pool[computer] = { enabled: e.enabled === true, mode: e.mode === "tools" && computer !== "" ? "tools" : "folder", workspace: text(e.workspace, 1024) };
  }
  return {
    pool, agent: text(value.agent, 32), account: text(value.account, 256), model: text(value.model, 256),
    last: computerKey(text(value.last, 256)) ? text(value.last, 256) : "", autoGrant: value.autoGrant === true,
  };
}

/** The text to store; "" when the rules say nothing beyond the defaults. */
export function rulesText(rules: AgentRules): string {
  const empty = !Object.keys(rules.pool).length && !rules.agent && !rules.account && !rules.model && !rules.last && rules.autoGrant === EMPTY_RULES.autoGrant;
  return empty ? "" : JSON.stringify(rules);
}

/**
 * A computer's entry. A computer the rules do not name is in the pool and uses
 * its own folder: without rules New session offers every computer, as before.
 */
export function entryFor(rules: AgentRules, computer: string): PoolEntry & { explicit: boolean } {
  const entry = rules.pool[computer];
  return entry ? { ...entry, explicit: true } : { enabled: true, mode: "folder", workspace: "", explicit: false };
}

export const poolAllows = (rules: AgentRules, computer: string) => entryFor(rules, computer).enabled;

/** The rules with one computer's entry changed. */
export function withEntry(rules: AgentRules, computer: string, patch: Partial<PoolEntry>): AgentRules {
  const { explicit: _explicit, ...current } = entryFor(rules, computer);
  const next: PoolEntry = { ...current, ...patch };
  if (computer === "") next.mode = "folder";
  return { ...rules, pool: { ...rules.pool, [computer]: next } };
}

/** The computers New session may offer, in their order; every one when the pool would leave none. */
export function poolComputers<T extends { target: string }>(rules: AgentRules | undefined, rows: T[]): T[] {
  if (!rules) return rows;
  const allowed = rows.filter((row) => poolAllows(rules, row.target));
  return allowed.length ? allowed : rows;
}

/** Where New session from the project starts: the last computer while it stays in the pool and online, else the first that is. */
export function launchComputer(rules: AgentRules, computers: { target: string; online: boolean }[]): string | undefined {
  const pool = computers.filter((c) => poolAllows(rules, c.target));
  const last = pool.find((c) => c.target === rules.last);
  if (last?.online) return last.target;
  return (pool.find((c) => c.online) ?? last ?? pool[0])?.target;
}

/** The working folder New session preselects on a Project tools computer, "" otherwise. */
export function toolsWorkspace(rules: AgentRules | undefined, computer: string): string {
  if (!rules || computer === "") return "";
  const entry = entryFor(rules, computer);
  return entry.enabled && entry.mode === "tools" ? entry.workspace : "";
}

/** Whether a session this project starts on `computer` gets Project tools access on its own. */
export function grantsAutomatically(rules: AgentRules, computer: string): boolean {
  const entry = rules.pool[computer];
  return computer !== "" && rules.autoGrant && entry?.enabled === true && entry.mode === "tools";
}
