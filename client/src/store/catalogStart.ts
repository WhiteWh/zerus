import type { Batch, RowOut } from "../types";
import type { FolderScope } from "../ui/sessions/scope-filters";
import type { Session } from "../ui/sessions/types";
import type { StateFilter } from "./ui";

// Local navigation only. Never store row contents, search strings, Activity,
// action capabilities or drafts, or hydrate any of the authoritative stores.
const STORAGE = "zerus.sessions.viewport.v1";
const MAX = 48;
const LIMIT = 32 * 1024;
type Hint = { computer: string; key: string };
export type Scope = {
  state: StateFilter; machines: string[]; projects: string[]; accounts: string[]; folder?: FolderScope;
};
type Target = Hint & { run: string; conversation: string; session: string };
export type GitHint = Target & {
  root: string; branch: string; at: number; changed: number; ahead?: number; behind?: number;
};
export type Snapshot = Scope & { selected?: Target; viewport: Hint[]; anchor?: Hint & { offset: number }; git?: GitHint[] };

const text = (v: unknown): v is string => typeof v === "string" && v.length <= 1024 && !/[\x00-\x1f\x7f-\x9f]/.test(v);
const list = (v: unknown) => Array.isArray(v) && v.length <= 128 && v.every(text);
const hint = (v: Hint) => v && text(v.computer) && v.computer.length <= 255 && text(v.key) && !!v.key;
const target = (s: Target) => hint(s) && text(s.run) && text(s.conversation) && text(s.session) && !!(s.run || s.conversation || s.session);
const count = (n: number) => Number.isSafeInteger(n) && n >= 0;
const gitHint = (g: GitHint) => target(g) && text(g.root) && !!g.root && text(g.branch) && !!g.branch && count(g.at)
  && count(g.changed) && (g.ahead === undefined || count(g.ahead)) && (g.behind === undefined || count(g.behind));
export const idOf = (v: Hint) => v.computer + "\n" + v.key;
export const hintOf = (s: Session): Hint => ({ computer: s.computer, key: s.catalogKey });
export function identity(row: Session): Target | undefined {
  if (row.discovered || row.archiveId || row.state === "archived" || !(row.sessionId || row.runId || row.conversationId)) return;
  return { ...hintOf(row), run: row.runId ?? "", conversation: row.conversationId ?? "", session: row.sessionId ?? "" };
}
export function matchesIdentity(target: Target, row: Session) {
  const actual = identity(row);
  return !!actual && row.key === idOf(target) && actual.run === target.run
    && actual.conversation === target.conversation && actual.session === target.session;
}

export function parseViewport(raw: string | null): Snapshot | undefined {
  if (!raw || raw.length > LIMIT || new TextEncoder().encode(raw).length > LIMIT) return;
  try {
    const v: Snapshot = JSON.parse(raw);
    const s = v.selected, a = v.anchor, f = v.folder;
    if (!["all", "attention", "active", "paused"].includes(v.state)
        || !list(v.machines) || !list(v.projects) || !list(v.accounts)
        || !Array.isArray(v.viewport) || v.viewport.length > MAX || !v.viewport.every(hint)
        || (s !== undefined && !target(s))
        || (v.git !== undefined && (!Array.isArray(v.git) || v.git.length > MAX || !v.git.every(gitHint)))
        || (a !== undefined && (!hint(a) || !Number.isFinite(a.offset) || Math.abs(a.offset) > 1024))
        || (f !== undefined && !(f && text(f.computer) && text(f.path) && !!f.path && typeof f.checkout === "boolean"
          && ["posix", "windows"].includes(f.style)))) return;
    return v;
  } catch { return; }
}

export function readViewport() {
  try { return parseViewport(localStorage.getItem(STORAGE)); } catch { return; }
}
export function saveViewport(value: Snapshot) {
  try {
    let raw = JSON.stringify(value);
    if (value.git && !parseViewport(raw)) raw = JSON.stringify({ ...value, git: undefined });
    if (parseViewport(raw)) localStorage.setItem(STORAGE, raw);
    else localStorage.removeItem(STORAGE);
  } catch { /* A disabled or full preference store cannot block navigation. */ }
}

/** Small rolling sets, maintained from deltas. A stale key is just an indexed
 * miss. Recheck membership when saving rather than scanning the catalog. */
export function createPriorities() {
  const attention = new Set<string>(), active = new Set<string>(), favorites = new Set<string>();
  const add = (set: Set<string>, id: string) => {
    if (!set.has(id) && set.size === MAX) set.delete(set.values().next().value!);
    set.add(id);
  };
  function observe(item: RowOut) {
    const row = item.row;
    if (row.needs_attention || row.needs_action || row.status === "attention") add(attention, idOf(item));
    if (row.status === "working" || row.status === "background") add(active, idOf(item));
    if (row.favorite) add(favorites, idOf(item));
  }
  return {
    apply(b: Batch) {
      for (const replace of b.replaces) {
        for (const set of [attention, active, favorites]) for (const id of set) {
          if (id.startsWith(replace.computer + "\n")) set.delete(id);
        }
        replace.rows.forEach(observe);
      }
      for (const removed of b.removes) {
        const key = idOf(removed);
        attention.delete(key); active.delete(key); favorites.delete(key);
      }
      b.upserts.forEach(observe);
    },
    keys(selected: string | undefined, shown: readonly string[], recent: readonly string[], lookup: (id: string) => Session | undefined) {
      const result = new Map<string, Hint>();
      for (const id of attention) {
        const row = lookup(id);
        if (!(row?.attentionNeeded || row?.needsAction || row?.status === "attention")) attention.delete(id);
      }
      for (const id of active) {
        const status = lookup(id)?.status;
        if (status !== "working" && status !== "background") active.delete(id);
      }
      for (const id of favorites) if (!lookup(id)?.sharedFavorite?.on) favorites.delete(id);
      for (const id of [selected, ...shown.slice(0, MAX), ...attention, ...active, ...recent, ...favorites]) {
        if (!id || result.has(id)) continue;
        const row = lookup(id);
        if (row && !row.discovered && !row.archiveId) result.set(id, hintOf(row));
        if (result.size === MAX) break;
      }
      return [...result.values()];
    },
  };
}
export const priorities = createPriorities();
