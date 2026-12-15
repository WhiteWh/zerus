// Starts compact the rows of new child sessions; see childRows.ts.
import { createEffect, createMemo, createRoot, mapArray, untrack } from "solid-js";
import { flag, setSetting, settings, settingsLoaded } from "./settings";
import { compactRows, orderedRowBlocks, setCompactRows } from "./ui";
import { CHILD_ROWS_SEEN, COMPACT_NEW_CHILDREN, newChildren, parseSeen, type Seen } from "./childRows";

let started = false;
/** Starts the watcher once, when the session list first mounts. */
export function compactNewChildren(hasParents: () => boolean) {
  if (started) return;
  started = true;
  let seen: Seen | undefined;
  createRoot(() => {
    // Keep arrival order for the per-machine timestamp ties. An append
    // needs to inspect parent fields only in new or changed blocks.
    const blocks = createMemo(mapArray(() => hasParents() ? orderedRowBlocks() : [],
      rows => createMemo(() => rows.filter(row => row.parent))));
    createEffect(() => {
      if (!settingsLoaded() || !hasParents()) return;
      const rows = blocks().flatMap(links => links());
      seen ??= parseSeen(settings[CHILD_ROWS_SEEN]) ?? {};
      const result = newChildren(rows, seen);
      if (!result.changed) return;
      seen = result.seen;
      const record = JSON.stringify(seen);
      untrack(() => {
        void setSetting(CHILD_ROWS_SEEN, record);
        if (flag(COMPACT_NEW_CHILDREN)) for (const key of result.fresh) if (!compactRows[key]) setCompactRows(key, true);
      });
    });
  });
}
