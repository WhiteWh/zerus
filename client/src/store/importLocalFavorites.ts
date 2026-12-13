import { createEffect, createMemo, onCleanup, untrack } from "solid-js";
import { catalog, sessionRowId } from "./catalog";
import { FAVORITES, MAX_FAVORITES, favoriteIdentity, parseFavorites, setFavorite } from "./favorites";
import { settings } from "./settings";
import { machineCards } from "./machines";

/** Offer existing device-local stars to an untouched host once. No name lookups,
 * writes from render, retries on failure, or full catalog scan on a status tick. */
export function importLocalFavorites(live: () => boolean) {
  const attempts = new Set<string>();
  let stopped = false;
  let queue = Promise.resolve();
  onCleanup(() => { stopped = true; });
  const candidates = createMemo(() => {
    const saved = new Set(parseFavorites(settings[FAVORITES]));
    if (!live() || !saved.size) return [];
    const result = new Map<string, string>();
    for (const [key, rowId] of sessionRowId()) {
      const [host, id] = key.split("\n");
      const star = machineCards[host]?.machine_id + "\n" + id;
      if (saved.has(star)) result.set(star, rowId);
    }
    return result;
  });
  createEffect(() => {
    for (const [star, key] of candidates()) {
      // Only migrate up to one device's entire saved preference per launch.
      // Never evict a failed attempt and silently resubmit it on a later tick.
      if (attempts.size >= MAX_FAVORITES) break;
      const row = catalog.rows[key];
      if (!row || row.sharedFavorite?.revision !== 0 || !row.runId || !row.conversationId
          || row.status === "offline" || row.state === "archived" || attempts.has(star)) continue;
      attempts.add(star);
      queue = queue.then(async () => {
        if (stopped || !untrack(live)) return;
        const current = catalog.rows[key];
        if (current && favoriteIdentity(current) === star && current.sharedFavorite?.revision === 0)
          await setFavorite(current, true, true);
      }).catch(() => { /* Keep the original preference. The host may have changed concurrently. */ });
    }
  });
}
