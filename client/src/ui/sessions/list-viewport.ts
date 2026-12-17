import { batch, createSignal, onCleanup, onMount } from "solid-js";
import type { ListLayout } from "./list-layout";

const OVERSCAN = 6;
const INITIAL_OVERSCAN = 2;
const clamp = (layout: ListLayout, top: number, height: number) => Math.max(0, Math.min(top, layout.total - height));

function firstVisible(layout: ListLayout, top: number) {
  let first = 0, end = layout.count;
  while (first < end) {
    const middle = (first + end) >>> 1;
    if (layout.start(middle + 1) <= top) first = middle + 1;
    else end = middle;
  }
  return first;
}

/** Keep a visible neighbour in place. The first survivor may itself have
 * moved to a distant rank, e.g. a child after its parent is archived. */
export function anchoredTop(old: ListLayout, next: ListLayout, top: number, height: number) {
  const change = next.total - old.total;
  const low = Math.min(0, change), high = Math.max(0, change);
  let nearest: number | undefined, fallback: number | undefined;
  for (let i = firstVisible(old, top); i < old.count && old.start(i) < top + height; i++) {
    const index = next.get(old.keyAt(i));
    if (index === undefined) continue;
    const shift = next.start(index) - old.start(i);
    // For a pure insert or trim, the change above any row is between zero
    // and the total size change. Allow one row for a simultaneous local edit.
    const extra = Math.max(low - shift, shift - high, 0);
    if (Math.abs(shift) < height) {
      if (extra <= old.height(i)) return clamp(next, top + shift, height);
      if (nearest === undefined || Math.abs(shift) < Math.abs(nearest)) nearest = shift;
    } else {
      // A bulk prepend or trim can move every neighbour by several screens.
      // Only follow it if no local anchor survives. A distant reorder alone
      // (e.g. the entire visible subtree moves away) keeps the old offset.
      fallback ??= extra < height ? shift : 0;
    }
  }
  const shift = nearest ?? fallback;
  if (shift !== undefined) return clamp(next, top + shift, height);
}

/** Fixed row heights already include summaries and children. Only walk the
 * visible range, even when a project switch brings back the entire catalog. */
export function visibleKeys(layout: ListLayout, offset: number, height: number, overscan = OVERSCAN) {
  if (!layout.count || !height) return [];
  const top = clamp(layout, offset, height);
  const first = firstVisible(layout, top);
  let end = first;
  while (end < layout.count && layout.start(end) < top + height) end++;
  const keys: string[] = [];
  const limit = Math.min(end + overscan, layout.count);
  for (let i = Math.max(0, first - overscan); i < limit; i++) keys.push(layout.keyAt(i));
  return keys;
}

export function listViewport(layout: () => ListLayout) {
  const [offset, setOffset] = createSignal(0);
  const [height, setHeight] = createSignal(0);
  // Avoid constructing a full scroll buffer of complex cards on every
  // filter switch. Grow it with the first scroll, in the same commit.
  const [overscan, setOverscan] = createSignal(INITIAL_OVERSCAN);
  let element: HTMLElement | undefined;
  function ref(el: HTMLElement) {
    element = el;
    const scrolled = () => batch(() => { setOverscan(OVERSCAN); setOffset(el.scrollTop); });
    const resize = () => batch(() => { setHeight(el.clientHeight); setOffset(el.scrollTop); });
    const observer = new ResizeObserver(resize);
    observer.observe(el);
    el.addEventListener("scroll", scrolled, { passive: true });
    onMount(resize);
    onCleanup(() => {
      observer.disconnect();
      el.removeEventListener("scroll", scrolled);
      if (element === el) element = undefined;
    });
  }

  function scrollToOffset(top: number) {
    if (!element) return;
    if (element.scrollTop !== top) element.scrollTop = top;
    setOffset(element.scrollTop);
  }
  function scrollToIndex(index: number, { align }: { align: "center" | "auto" }) {
    const rows = layout();
    if (!element || index < 0 || index >= rows.count) return;
    const size = element.clientHeight;
    if (!size) return;
    const top = element.scrollTop;
    const start = rows.start(index), end = rows.start(index + 1);
    const target = align === "center" ? (start + end - size) / 2
      : start < top ? start : end > top + size ? end - size : top;
    scrollToOffset(clamp(rows, target, size));
  }
  return { ref, offset, element: () => element, keys: (rows: ListLayout) => visibleKeys(rows, offset(), height(), overscan()),
    resetBuffer: () => setOverscan(INITIAL_OVERSCAN), predict: setOffset, scrollToOffset, scrollToIndex };
}
