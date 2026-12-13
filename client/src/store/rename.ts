import { createComputed, createRoot, onCleanup } from "solid-js";
import { createStore } from "solid-js/store";
import type { ActionRow } from "../ui/sessions/actions-ui";
import type { Session } from "../ui/sessions/types";
import { catalog } from "./catalog";

// Titles are presentation only. All commands, drafts, filters and grouping
// continue using the authoritative catalog until the same row is updated.
const [titles, setTitles] = createStore<Record<string, string | undefined>>({});
const pending = new Set<string>();

export function sessionTitle(row: Session): string {
  return titles[row.key] ?? row.title;
}

/** End the preview on refusal, any binding change, or a stalled catalog. */
export function previewRename(row: ActionRow, name: string): () => void {
  const { key, name: before, runId, sessionId } = row;
  if ((!runId && !sessionId) || pending.has(key) || pending.size >= 32) return () => {};
  return createRoot(dispose => {
    const timeout = setTimeout(dispose, 30_000);
    pending.add(key);
    onCleanup(() => {
      clearTimeout(timeout);
      pending.delete(key);
      setTitles(key, undefined);
    });
    setTitles(key, name.slice(name.lastIndexOf("/") + 1));
    createComputed(() => {
      const current = catalog.rows[key];
      if (!current || current.name !== before || current.runId !== runId || current.sessionId !== sessionId) dispose();
    });
    return dispose;
  });
}
