import type { StateFilter } from "../../store/ui";
import type { FolderScope } from "./scope-filters";

export interface CatalogDemand {
  window: { filter: StateFilter; query: string; accounts: string[]; folder?: FolderScope };
  machines: string[];
  projects: string[];
  limit: number;
}

// One page ahead of the visible range. Ignore pixel motion within the page.
export const windowLimit = (last: number) => Math.min(2048, 48 * (1 + Math.floor((Math.max(0, last) + 16) / 48)));

// One request in flight across mounts. A hidden panel clears queued interest
// immediately. Older rows still pass through the normal filtered model.
export function demandWriter(send: (value: CatalogDemand | null) => Promise<void>) {
  let timer: ReturnType<typeof setTimeout> | undefined;
  let next: CatalogDemand | null | undefined;
  let busy = false;
  async function flush() {
    if (busy || next === undefined || timer !== undefined) return;
    busy = true;
    const value = next;
    next = undefined;
    try { await send(value); } catch { /* Optional ordering hint. */ }
    finally { busy = false; void flush(); }
  }
  return (value: CatalogDemand | null) => {
    clearTimeout(timer);
    timer = undefined;
    next = value;
    if (value) timer = setTimeout(() => { timer = undefined; void flush(); }, value.window.query ? 55 : 16);
    else void flush();
  };
}
