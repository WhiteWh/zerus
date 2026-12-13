import { batch, createSignal, onCleanup, onMount } from "solid-js";
import type { ListLayout } from "./list-layout";

const OVERSCAN = 6;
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

/** Find the first surviving visible row and keep its location in the viewport. */
export function anchoredTop(old: ListLayout, next: ListLayout, top: number, height: number) {
  for (let i = firstVisible(old, top); i < old.count && old.start(i) < top + height; i++) {
    const index = next.get(old.keyAt(i));
    if (index !== undefined) return clamp(next, top + next.start(index) - old.start(i), height);
  }
}

/** Fixed row heights already include summaries and children. Only walk the
 * visible range, even when a project switch brings back the entire catalog. */
export function visibleKeys(layout: ListLayout, offset: number, height: number) {
  if (!layout.count || !height) return [];
  const top = clamp(layout, offset, height);
  const first = firstVisible(layout, top);
  let end = first;
  while (end < layout.count && layout.start(end) < top + height) end++;
  const keys: string[] = [];
  const limit = Math.min(end + OVERSCAN, layout.count);
  for (let i = Math.max(0, first - OVERSCAN); i < limit; i++) keys.push(layout.keyAt(i));
  return keys;
}

export function listViewport(layout: () => ListLayout) {
  const [offset, setOffset] = createSignal(0);
  const [height, setHeight] = createSignal(0);
  let element: HTMLElement | undefined;
  function ref(el: HTMLElement) {
    element = el;
    const scrolled = () => setOffset(el.scrollTop);
    const resize = () => batch(() => { setHeight(el.clientHeight); scrolled(); });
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
  return { ref, element: () => element, keys: (rows: ListLayout) => visibleKeys(rows, offset(), height()),
    predict: setOffset, scrollToOffset, scrollToIndex };
}
