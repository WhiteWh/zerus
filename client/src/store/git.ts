import type { Session } from "../ui/sessions/types";
import type { GitOut } from "../types";
import { identity, idOf, matchesIdentity, type GitHint } from "./catalogStart";

export const GIT_ROWS = 48;
export const gitPath = (s: Session) => s.state === "archived" || s.gitMetadataState === "not_repo"
  ? "" : s.gitRoot || s.cwdCanonical || s.cwdPath;
const folderKey = (s: Session) => JSON.stringify([s.computer, gitPath(s)]);
type Facts = { value: Record<string, unknown>; at: number; lastKnown?: boolean };

/** Never persist a clean indicator, a capability or an unverified remote. */
export function gitHint(row: Session): GitHint | undefined {
  const id = identity(row), g = row.git;
  if (!id || !g?.localFresh || !g.receivedAt || !row.branch || row.gitDetached || !row.gitRoot
      || row.gitRoot !== g.root || !g.changedKnown || !(g.changed || (g.remoteVerified && (g.ahead || g.behind)))) return;
  return { ...id, root: row.gitRoot, branch: row.branch, at: g.receivedAt, changed: g.changed,
    ahead: g.remoteVerified && g.aheadKnown ? g.ahead : undefined, behind: g.remoteVerified && g.behindKnown ? g.behind : undefined };
}

/** Only the currently visible/selected rows retain Git display facts. */
export function createGitProjection(port: {
  row(id: string): Session | undefined;
  online(computer: string): boolean;
  patch(id: string, git: Session["git"]): void;
}, clock = () => Date.now()) {
  let wanted = new Set<string>();
  let rowsByFolder = new Map<string, string[]>();
  const facts = new Map<string, Facts>();
  const startup = new Map<string, GitHint>();
  const project = (s: Session): Session["git"] => {
    if (!wanted.has(s.key) || !port.online(s.computer)) return undefined;
    const fact = facts.get(folderKey(s));
    if (!fact || fact.value.state === "not_repo") return undefined;
    const v = fact.value, number = (key: string) => typeof v[key] === "number" && Number.isSafeInteger(v[key]) && (v[key] as number) >= 0 ? v[key] as number : undefined;
    const changed = number("changed_files"), ahead = number("ahead"), behind = number("behind");
    const scope = (!s.gitRoot || v.root === s.gitRoot) && (!s.branch || v.branch === s.branch || (s.gitDetached && v.detached === true));
    if (fact.lastKnown && !scope) return undefined;
    const local = !fact.lastKnown && v.state === "ok" && changed !== undefined && scope;
    const age = typeof v.remote_age_seconds === "number" && v.remote_age_seconds >= 0 ? v.remote_age_seconds : undefined;
    const upstream = typeof v.upstream === "string" ? v.upstream : "";
    const remote = local && !!upstream.trim() && v.remote_state === "verified" && age !== undefined && age < 60;
    return { changed: changed ?? 0, ahead: ahead ?? 0, behind: behind ?? 0, conflicts: number("conflicts"),
      state: remote ? changed ? "diff" : ahead ? "push" : behind ? "pull" : "synced" : "unknown",
      streamed: true, localFresh: local, remoteVerified: remote, receivedAt: fact.at, remoteAge: age,
      changedKnown: changed !== undefined, aheadKnown: ahead !== undefined, behindKnown: behind !== undefined,
      countsKnown: changed !== undefined && ahead !== undefined && behind !== undefined,
      root: typeof v.root === "string" ? v.root : gitPath(s),
      upstream,
      detached: v.detached === true, unborn: v.unborn === true,
    };
  };
  const rebind = () => {
    const priorRows = rowsByFolder;
    rowsByFolder = new Map();
    let restored = false;
    for (const id of wanted) {
      const row = port.row(id);
      if (!row || !port.online(row.computer) || !gitPath(row)) continue;
      const key = folderKey(row);
      // The first subscription can name a subfolder until Watch resolves
      // its checkout. Carry counts only across that same observed scope.
      if (!facts.has(key) && row.gitRoot && row.branch && !row.gitDetached && row.gitMetadataState === "ok") {
        const from = JSON.stringify([row.computer, row.cwdCanonical || row.cwdPath]);
        const prior = priorRows.get(from)?.includes(id) && facts.get(from);
        if (prior && prior.value.state === "ok" && prior.value.root === row.gitRoot
            && prior.value.branch === row.branch && !prior.value.detached) {
          facts.set(key, { ...prior, lastKnown: true });
          restored = true;
        }
      }
      const previous = startup.get(id);
      if (previous && (row.gitRoot || row.gitMetadataState !== "unavailable")) {
        startup.delete(id);
        const age = clock() - previous.at;
        if (!facts.has(key) && age >= 0 && age < 15 * 60_000 && matchesIdentity(previous, row)
            && previous.root === row.gitRoot && previous.branch === row.branch && !row.gitDetached) {
          facts.set(key, { at: previous.at, lastKnown: true, value: {
            state: "ok", root: previous.root, branch: previous.branch, changed_files: previous.changed,
            ahead: previous.ahead, behind: previous.behind,
          } });
          restored = true;
        }
      }
      const ids = rowsByFolder.get(key);
      if (ids) ids.push(id);
      else rowsByFolder.set(key, [id]);
    }
    for (const key of facts.keys()) if (!rowsByFolder.has(key)) facts.delete(key);
    return restored;
  };
  const paint = (ids: Iterable<string>) => {
    for (const id of ids) {
      const row = port.row(id);
      if (row) port.patch(id, project(row));
    }
  };
  return {
    project,
    restore(hints: readonly GitHint[]) {
      startup.clear();
      for (const hint of hints.slice(0, GIT_ROWS)) startup.set(idOf(hint), hint);
    },
    interests(ids: readonly string[]) {
      const next = new Set<string>();
      const interests = [];
      for (const id of ids) {
        if (next.has(id)) continue;
        const row = port.row(id);
        if (!row) continue;
        next.add(id);
        interests.push({ computer: row.computer, key: row.catalogKey });
        if (next.size === GIT_ROWS) break;
      }
      for (const id of wanted) if (!next.has(id) && port.row(id)) port.patch(id, undefined);
      wanted = next;
      rebind();
      paint(wanted);
      return interests;
    },
    apply(updates: readonly GitOut[], membershipChanged: boolean, upserts: readonly Session[]) {
      if (!wanted.size) return;
      // Rebuild only the viewport index when a watched row could have
      // moved. Ordinary Git frames visit just the rows sharing that checkout.
      const restored = (membershipChanged || upserts.some(s => wanted.has(s.key))) && rebind();
      if (!updates.length && !membershipChanged && !restored) return;
      const changed = new Set<string>();
      let all = membershipChanged || restored;
      for (const update of updates.slice(0, 129)) {
        if (update.key === "" && update.kind === "unavailable" && update.payload?.code === "git_batch_overflow") {
          startup.clear(); facts.clear(); all = true; continue;
        }
        const key = JSON.stringify([update.computer, update.key]);
        if (!rowsByFolder.has(key)) continue;
        changed.add(key);
        const value = update.kind === "state" ? update.payload?.value : undefined;
        const prior = facts.get(key);
        const noObservation = update.kind === "unavailable" && update.payload?.code === "git_catalog_pending";
        const incomplete = (value?.state === "unavailable" || value?.state === "timeout" || value?.state === "changed_during_check")
          && (!value.root || value.root === prior?.value.root)
          && (!value.branch || value.branch === prior?.value.branch)
          && (!value.upstream || value.upstream === prior?.value.upstream)
          && (!value.detached || prior?.value.detached === true);
        if (prior?.value.state === "ok" && (noObservation || incomplete)) {
          // A missing sample does not overwrite the last observed count.
          facts.set(key, { ...prior, lastKnown: true });
        } else if (value && typeof value === "object") {
          facts.set(key, { value, at: clock() });
        } else {
          facts.delete(key);
        }
      }
      if (all) paint(wanted);
      else for (const key of changed) paint(rowsByFolder.get(key)!);
    },
    retained: () => facts.size,
  };
}
