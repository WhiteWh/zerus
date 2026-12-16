import { createContext, createEffect, onCleanup, useContext } from "solid-js";

// The window owns one small snapshot per screen, even for lazy routes.
// Never keep DOM nodes, live subscriptions, result pages or dialog drafts here.
export const ViewMemory = createContext<Map<symbol, unknown>>();

export function viewSlot<T extends object>(initial: () => T) {
  const key = Symbol();
  return (): T => {
    const memory = useContext(ViewMemory);
    const previous = memory?.get(key) as T | undefined;
    if (previous) return previous;
    const value = initial();
    memory?.set(key, value);
    return value;
  };
}

export interface ListPosition {
  top?: number;
  key?: string;
  delta?: number;
}

/** Follow the first visible row across reorderings. Restore after the screen's
 * initial selection reveal, without moving keyboard focus or the outer page. */
export function rememberList(position: ListPosition, list: () => HTMLElement | undefined,
  restore: boolean, ready: () => boolean = () => true) {
  const rows = (el: HTMLElement) => el.querySelectorAll<HTMLElement>("[data-view-key]");
  let pending = restore && position.top !== undefined;
  createEffect(() => {
    if (!pending || !ready()) return;
    pending = false;
    queueMicrotask(() => {
      const el = list();
      if (!el?.isConnected) return;
      const row = position.key && Array.from(rows(el)).find(item => item.dataset.viewKey === position.key);
      el.scrollTop = row ? el.scrollTop + row.getBoundingClientRect().top - el.getBoundingClientRect().top - (position.delta ?? 0)
        : position.top ?? 0;
    });
  });
  onCleanup(() => {
    const el = list();
    if (!el?.isConnected || pending) return;
    const top = el.getBoundingClientRect().top;
    position.top = el.scrollTop;
    position.key = undefined;
    if (!position.top) return;
    for (const row of rows(el)) {
      const box = row.getBoundingClientRect();
      if (box.bottom <= top) continue;
      position.key = row.dataset.viewKey;
      position.delta = box.top - top;
      break;
    }
  });
}
