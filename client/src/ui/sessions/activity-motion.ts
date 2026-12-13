import { hold } from "./row-motion";

const DURATION = 180;

/** Keep the virtualizer and both scroll owners in final layout coordinates.
 * Only the card inside a measured row moves. The column clips paint outside
 * its extent so a translation cannot grow scrollHeight and feed the end pin. */
export function activityMotion() {
  let previous: Map<Element, DOMRect> | undefined;
  let width = 0;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const running = new Map<Element, Animation>();
  const finish = () => {
    clearTimeout(timer);
    for (const animation of running.values()) animation.cancel();
    running.clear();
  };
  // Let an existing glide finish under a wheel gesture. Cancelling it
  // would add the entire remaining distance to the first wheel step.
  const suspend = () => { previous = undefined; };
  const reset = () => { finish(); suspend(); };

  function settle(root: HTMLElement) {
    if (typeof root.animate !== "function" || !root.clientHeight) { reset(); return; }
    const viewport = root.getBoundingClientRect();
    if (width !== viewport.width) { reset(); width = viewport.width; }
    const rows = root.querySelector(".act-virtual-flow")?.children;
    if (!rows) { finish(); previous = new Map(); return; }
    // A pending older page or a retained player can sit well outside the
    // mounted viewport. Sample at most one extra screen in each direction.
    const low = viewport.top - viewport.height, high = viewport.bottom + viewport.height;
    let lo = 0, hi = rows.length;
    while (lo < hi) {
      const mid = (lo + hi) >>> 1;
      if (rows[mid].getBoundingClientRect().bottom <= low) lo = mid + 1;
      else hi = mid;
    }
    const next = new Map<Element, DOMRect>();
    const moves: { card: Element; dy: number; growth: number; opacity: number }[] = [];
    let carry = 0;
    let lastSurvivor = -1;
    for (let i = lo; i < rows.length; i++) {
      const row = rows[i], card = row.firstElementChild;
      if (!card) continue;
      const rect = row.getBoundingClientRect();
      if (rect.top >= high) break;
      next.set(card, rect);
      if (!previous) continue;
      const old = previous.get(card);
      if (old) {
        lastSurvivor = moves.length;
        const shift = old.top - rect.top;
        // An intervening measurement or append can arrive mid-glide. Sample
        // the residual translation before cancelling, without restarting a
        // glide for a text-only mutation or an unchanged measurement.
        carry = shift + (running.has(card) ? card.getBoundingClientRect().top - rect.top : 0);
        if (Math.abs(shift) <= 1 && Math.abs(rect.height - old.height) <= 1) continue;
      } else if (rect.bottom <= viewport.top || rect.top >= viewport.bottom) continue;
      // Appended cards enter with their predecessor. Never sweep a whole
      // history page through the viewport or start a tall reply invisible.
      const dy = Math.abs(carry) <= viewport.height ? carry : 0;
      // Replacing a running animation also replaces its fade. Continue it
      // across estimate corrections and bursts without flashing full opacity.
      const opacity = card.classList.contains("inherited") ? 1 : !old ? .65
        : running.has(card) ? Number(getComputedStyle(card).opacity) : 1;
      moves.push({ card, dy, growth: rect.height - (old?.height ?? 0), opacity });
    }
    previous = next;
    for (const [card, animation] of running) {
      if (!next.has(card)) { animation.cancel(); running.delete(card); }
    }
    if (!moves.length) return;
    for (const [index, { card, dy, growth, opacity }] of moves.entries()) {
      const from: Keyframe = { translate: `0 ${dy}px` };
      const to: Keyframe = { translate: "none" };
      if (opacity < 1) { from.opacity = opacity; to.opacity = 1; }
      // Reveal middle insertions as the following cards make room. Masking
      // an appended batch the same way would blank a full viewport.
      if (index < lastSurvivor && growth > 1 && growth < viewport.height) {
        from.clipPath = `inset(0 0 ${growth}px)`;
        to.clipPath = "inset(0 0 0px)";
      }
      running.get(card)?.cancel();
      running.set(card, hold(card, from, to, 0, DURATION));
    }
    clearTimeout(timer);
    timer = setTimeout(finish, DURATION + 40);
  }
  return { settle, suspend, reset };
}
