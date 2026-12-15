import { createComputed, createMemo, on, onCleanup, type Accessor } from "solid-js";
import { pageHidden } from "../../store/visibility";
import { motionReduced } from "../motion";
import { hold, MORPH } from "../sessions/row-motion";

// The bounded preview has one direct child for each key. Capture old positions
// before Solid reconciles <For>, and measure the final layout before paint.
// No geometry reads for progress, clock or load updates with unchanged keys.
export function movingRows(parent: () => HTMLElement, keys: Accessor<string[]>, scroll?: () => HTMLElement) {
  const order = createMemo(keys, [], { equals: (a, b) => a.length === b.length && a.every((k, i) => k === b[i]) });
  const animations: Animation[] = [];
  const exits: HTMLElement[] = [];
  let generation = 0, timer: ReturnType<typeof setTimeout>;
  function settle() {
    generation++;
    clearTimeout(timer);
    animations.splice(0).forEach(a => a.cancel());
    exits.splice(0).forEach(node => node.remove());
  }
  onCleanup(settle);
  createComputed(() => { if (motionReduced() || pageHidden()) settle(); });
  createComputed(on(order, (next, previous) => {
    const list = parent();
    if (!previous || !list?.isConnected) return;
    const animate = !motionReduced() && !pageHidden() && typeof list.animate === "function";
    const viewport = scroll?.();
    const top = viewport?.getBoundingClientRect().top ?? 0;
    const bottom = top + (viewport?.clientHeight ?? innerHeight);
    const before = new Map<string, DOMRect>();
    const leaving: [HTMLElement, DOMRect][] = [];
    const focus = document.activeElement;
    let anchor: string | undefined;
    previous.forEach((key, index) => {
      const row = list.children[index] as HTMLElement | undefined;
      if (!row) return;
      const box = row.getBoundingClientRect();
      if (next.includes(key)) {
        before.set(key, box);
        if (!anchor && viewport && viewport.scrollTop > 60 && box.top >= top && box.top < bottom) anchor = key;
      } else if (animate && box.bottom > top && box.top < bottom) {
        leaving.push([row.cloneNode(true) as HTMLElement, box]);
      }
    });
    const restore = focus instanceof HTMLElement && list.contains(focus);
    settle();
    const ticket = generation;
    queueMicrotask(() => {
      if (ticket !== generation || !list.isConnected) return;
      if (anchor && viewport) {
        const node = list.children[next.indexOf(anchor)];
        if (node) viewport.scrollTop += node.getBoundingClientRect().top - before.get(anchor)!.top;
      }
      if (restore && document.activeElement === document.body) {
        (focus.isConnected ? focus : list.querySelector<HTMLElement>("button"))?.focus({ preventScroll: true });
      }
      if (!animate) return;
      const origin = list.getBoundingClientRect();
      const targets = Array.from(list.children, node => ({ node, box: node.getBoundingClientRect() }));
      targets.forEach(({ node, box }, i) => {
        if (box.bottom < top || box.top > bottom) return;
        const old = before.get(next[i]);
        const dy = old ? old.top - box.top : 0;
        if (!old || Math.abs(dy) > 176) {
          animations.push(hold(node, { opacity: 0, transform: "translateY(-5px)" }, { opacity: 1, transform: "none" }));
        } else if (Math.abs(dy) > .5) {
          animations.push(hold(node, { transform: `translateY(${dy}px)` }, { transform: "none" }));
        }
      });
      // Ghosts live outside the keyed list so they cannot affect reconciliation
      // or be read as live sessions by keyboard navigation.
      const layer = list.parentElement?.querySelector<HTMLElement>(":scope > .ov-exits");
      if (layer) for (const [node, box] of leaving) {
        node.removeAttribute("id");
        Object.assign(node.style, { position: "absolute", margin: "0", top: box.top - origin.top + "px", width: box.width + "px" });
        layer.append(node);
        exits.push(node);
        animations.push(hold(node, { opacity: 1 }, { opacity: 0 }, 0, 130));
      }
      if (animations.length) timer = setTimeout(settle, MORPH.duration + 40);
    });
  }));
  return order;
}
