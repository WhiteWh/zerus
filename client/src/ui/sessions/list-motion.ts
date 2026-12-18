import type { ListLayout } from "./list-layout";
import { creationOfRow } from "./creations-ui";
import { motionReduced } from "../motion";
import { hold, MORPH } from "./row-motion";

const DURATION = MORPH.duration;
const rendered = (root: HTMLElement) => root.querySelectorAll<HTMLElement>(":scope > .sp-rows > .vrow[data-key]");
const open = "inset(0 0 0 0)";
const closed = "inset(0 0 100% 0)";

function sample(row: HTMLElement) {
  const style = getComputedStyle(row);
  return { rect: row.getBoundingClientRect(), opacity: Number(style.opacity),
    clipPath: style.clipPath && style.clipPath !== "none" ? style.clipPath : open };
}
type Position = ReturnType<typeof sample>;

/** Only the mounted viewport participates. Catalog rows, selection and the scroll range are committed immediately. */
export function listMotion() {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const animations: Animation[] = [];
  const exits = new Map<string, HTMLElement>();
  let exitLayer: HTMLElement | undefined;
  const cancel = () => {
    clearTimeout(timer);
    for (const animation of animations.splice(0)) animation.cancel();
    exits.clear();
    exitLayer?.remove();
    exitLayer = undefined;
  };

  function prepare(root: HTMLElement, previous: ListLayout, next: ListLayout) {
    if (!previous.count || !next.count || motionReduced() || typeof root.animate !== "function" || !root.clientHeight) {
      cancel();
      return;
    }
    const mounted = rendered(root);
    // A catalog page can change the total without touching any mounted
    // slot. Leave the compositor alone during these offscreen updates.
    const end = root.scrollTop + root.clientHeight;
    if (previous.total >= end && next.total >= end && Array.from(mounted).every(row => {
      const key = row.dataset.key!;
      const from = previous.get(key), to = next.get(key);
      return from !== undefined && to !== undefined && previous.start(from) === next.start(to)
        && previous.height(from) === next.height(to);
    })) return;
    const viewport = root.getBoundingClientRect();
    const focused = document.activeElement;
    const before = new Map<string, Position>();
    const removed = new Map<string, Position & { copy: HTMLElement }>();
    // Keep an interrupted exit moving from the pixels still on screen. A
    // returning key reclaims its own place, never a second interactive row.
    for (const [key, copy] of exits) {
      const was = sample(copy);
      if (next.has(key)) before.set(key, was);
      else if (was.opacity > .01) removed.set(key, { ...was, copy });
    }
    for (const row of mounted) {
      const key = row.dataset.key!, was = sample(row);
      if (next.has(key)) before.set(key, was);
      else if (creationOfRow(key) !== undefined) {
        // A live launch takes over its pending slot, even halfway through
        // insertion. Never clone the placeholder or cancel its neighbours.
        const index = previous.get(key);
        if (index !== undefined && index < next.count && !previous.has(next.keyAt(index))
            && previous.start(index) === next.start(index) && previous.height(index) === next.height(index)) {
          before.set(next.keyAt(index), was);
        }
      } else if (was.opacity > .01 && was.rect.bottom > viewport.top && was.rect.top < viewport.bottom) {
        const copy = row.cloneNode(true) as HTMLElement;
        copy.removeAttribute("data-key");
        copy.removeAttribute("role");
        copy.setAttribute("aria-hidden", "true");
        copy.inert = true;
        copy.classList.add("sp-exiting-row");
        copy.querySelectorAll("[id]").forEach((el) => el.removeAttribute("id"));
        removed.set(key, { ...was, copy });
      }
    }
    cancel();
    return () => {
      if (!root.isConnected || motionReduced()) return;
      if (focused instanceof HTMLElement && root.contains(focused) && document.activeElement === document.body) {
        focused.focus({ preventScroll: true });
      }
      if (!before.size) return;
      const viewport = root.getBoundingClientRect();
      // Compare logical order, not the remaining distance of a previous
      // glide. Several launches can move neighbours by more than one card.
      const positions = Array.from(rendered(root), row => ({
        row, key: row.dataset.key!, rect: row.getBoundingClientRect(),
      }));
      let last = -1;
      for (const { key, rect } of positions) {
        const old = before.get(key);
        if (!old) {
          if (previous.has(key) && rect.bottom > viewport.top && rect.top < viewport.bottom) return;
          continue;
        }
        const index = previous.get(key);
        if (index !== undefined) {
          if (index <= last) return;
          last = index;
        }
        if (Math.abs(old.rect.top - rect.top) >= viewport.height) return;
      }
      // Consecutive newcomers open from the same boundary. Their visible
      // bottoms and the next row's top travel together, without overlap.
      const firstTop = positions[0]?.rect.top;
      let boundary: number | undefined;
      const bottomUp = positions.reverse();
      for (const { row, key, rect } of bottomUp) {
        const old = before.get(key);
        if (old) {
          boundary = old.rect.top;
          const dy = boundary - rect.top;
          if (old.opacity < 1) {
            animations.push(hold(row, { translate: `0 ${dy}px`, opacity: old.opacity, clipPath: old.clipPath },
              { translate: "none", opacity: 1, clipPath: open }));
          } else if (Math.abs(dy) > .5) {
            animations.push(hold(row, { translate: `0 ${dy}px` }, { translate: "none" }));
          }
        } else if (!previous.has(key) && rect.bottom > viewport.top && rect.top < viewport.bottom) {
          animations.push(hold(row, { translate: `0 ${(boundary ?? rect.top) - rect.top}px`, opacity: 0, clipPath: closed },
            { translate: "none", opacity: 1, clipPath: open }));
        }
      }
      // Bound repeated exits to one mounted window and clip them so they
      // never enlarge the scroll range or cover a live replacement.
      if (removed.size && removed.size <= mounted.length) {
        exitLayer = document.createElement("div");
        exitLayer.className = "sp-exit-layer";
        exitLayer.style.top = `${root.scrollTop}px`;
        exitLayer.style.height = `${root.clientHeight}px`;
        root.append(exitLayer);
        for (const [key, { copy, rect, opacity, clipPath }] of removed) {
          const above = bottomUp.find(p => (before.get(p.key)?.rect.top ?? Infinity) < rect.top - .5);
          const top = above?.rect.bottom ?? firstTop ?? rect.top;
          Object.assign(copy.style, {
            top: `${rect.top - viewport.top}px`, left: `${rect.left - viewport.left}px`,
            width: `${rect.width}px`, height: `${rect.height}px`, right: "auto", transform: "none",
          });
          exits.set(key, copy);
          exitLayer.append(copy);
          animations.push(hold(copy, { translate: "none", opacity, clipPath },
            { translate: `0 ${top - rect.top}px`, opacity: 0, clipPath: closed }));
        }
      }
      if (animations.length) timer = setTimeout(cancel, DURATION + 40);
    };
  }

  return { prepare, cancel };
}
