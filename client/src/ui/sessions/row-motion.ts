import { createComputed, createEffect, createMemo, on, onCleanup } from "solid-js";
import { motionReduced } from "../motion";

// No morph animation finishes by itself (zerus-bkbb). An accelerated animation
// that leaves its active phase, even one filling forwards, hands its layer back
// to the last committed (pre-morph) transform until the next main-thread
// commit, and vblank-paced 144 Hz WebKitGTK presented that frame: the row and
// every row below at their expanded places. Each animation runs its motion and
// then holds the end value while still active; endMorph cancels them all on the
// main thread, in one commit with the final style. Offset keyframes with a
// cubic-bezier easing keep to the Safari 16 / macOS 14.0 WKWebView floor (CSS
// linear() needs Safari 17.2).
export const MORPH = { duration: 220, easing: "cubic-bezier(.33, 1, .68, 1)" } as const;
/** How long every morph animation stays active: well past endMorph. */
const HOLD = 1000;
/** `from` until `start` ms, eased to `to` over `span` ms, then `to` while active. */
export function hold(el: Element, from: Keyframe, to: Keyframe, start = 0, span: number = MORPH.duration, easing: string = MORPH.easing): Animation {
  const head: Keyframe[] = start > 0 ? [{ ...from, offset: 0 }, { ...from, offset: start / HOLD, easing }] : [{ ...from, offset: 0, easing }];
  const animation = el.animate([...head, { ...to, offset: (start + span) / HOLD }, { ...to, offset: 1 }], { duration: HOLD, fill: "both" });
  // Cancellation is the normal completion path for these held animations.
  void animation.finished?.catch(() => {});
  return animation;
}

/** Change the live label immediately. Animate only the changed badge, never
 * the containing row or a ticking clock. A session badge shares its width
 * with the title, so let that space grow or shrink with the new caption. */
export function statusMotion(element: () => HTMLElement | undefined, state: () => string | undefined, resize = false) {
  const key = createMemo(state);
  let width = 0;
  if (resize) createComputed(on(key, () => {
    const node = element();
    width = node?.isConnected && !motionReduced() ? node.getBoundingClientRect().width : 0;
  }, { defer: true }));
  createEffect(on([key, motionReduced], ([value, reduced], previous) => {
    const node = element();
    if (reduced || !value || value === previous?.[0] || !node?.isConnected || typeof node.animate !== "function") return;
    const target = width && node.getBoundingClientRect().width;
    const size = target && Math.abs(width - target) > .5;
    const animation = hold(node,
      { opacity: .45, ...(size ? { width: `${width}px` } : {}) },
      { opacity: 1, ...(size ? { width: `${target}px` } : {}) }, 0, 150);
    const timer = setTimeout(() => animation.cancel(), 190);
    onCleanup(() => { clearTimeout(timer); animation.cancel(); });
  }, { defer: true }));
}
