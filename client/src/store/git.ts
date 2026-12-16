import type { Session } from "../ui/sessions/types";
import type { GitOut } from "../types";

export const GIT_ROWS = 48;
export const gitPath = (s: Session) => s.state === "archived" || s.gitMetadataState === "not_repo"
  ? "" : s.gitRoot || s.cwdCanonical || s.cwdPath;
const folderKey = (s: Session) => JSON.stringify([s.computer, gitPath(s)]);
type Facts = { value: Record<string, unknown>; at: number; lastKnown?: boolean };

/** Only the currently visible/selected rows retain Git display facts. */
export function createGitProjection(port: {
  row(id: string): Session | undefined;
  online(computer: string): boolean;
  patch(id: string, git: Session["git"]): void;
}, clock = () => Date.now()) {
  let wanted = new Set<string>();
  const rowsByFolder = new Map<string, string[]>();
  const facts = new Map<string, Facts>();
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
    rowsByFolder.clear();
    for (const id of wanted) {
      const row = port.row(id);
      if (!row || !port.online(row.computer) || !gitPath(row)) continue;
      const key = folderKey(row);
      const ids = rowsByFolder.get(key);
      if (ids) ids.push(id);
      else rowsByFolder.set(key, [id]);
    }
    for (const key of facts.keys()) if (!rowsByFolder.has(key)) facts.delete(key);
  };
  const paint = (ids: Iterable<string>) => {
    for (const id of ids) {
      const row = port.row(id);
      if (row) port.patch(id, project(row));
    }
  };
  return {
    project,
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
      if (membershipChanged || upserts.some(s => wanted.has(s.key))) rebind();
      if (!updates.length && !membershipChanged) return;
      const changed = new Set<string>();
      let all = membershipChanged;
      for (const update of updates.slice(0, 129)) {
        if (update.key === "" && update.kind === "unavailable" && update.payload?.code === "git_batch_overflow") {
          facts.clear(); all = true; continue;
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
