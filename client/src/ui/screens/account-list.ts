import { createComputed, createEffect, createMemo, on, onCleanup, type Accessor } from "solid-js";
import type { Account } from "../../types";
import { motionReduced } from "../motion";
import { hold, MORPH } from "../sessions/row-motion";

/** Keep a card when a profile's first identity arrives. Only presentation
 * follows the profile across regrouping. Actions always use the new account. */
export function accountCards(visible: Accessor<Account[]>) {
  return createMemo((previous: Map<symbol, Account>) => {
    const accounts = visible();
    const keys = new Set(accounts.map(a => a.key));
    const existing = new Map<string, symbol>(), profiles = new Map<string, symbol>();
    for (const [card, account] of previous) {
      if (keys.has(account.key)) existing.set(account.key, card);
      else for (const member of account.members) profiles.set(member.key, card);
    }
    const cards = new Map<symbol, Account>();
    for (const account of accounts) {
      let match = existing.get(account.key);
      if (!match) {
        for (const member of account.members) {
          const card = profiles.get(member.key);
          if (card && !cards.has(card)) { match = card; break; }
        }
      }
      cards.set(match ?? Symbol(), account);
    }
    return cards;
  }, new Map<symbol, Account>());
}

// Measure stable wrappers so animations on the buttons cannot affect scroll.
function viewport(list: HTMLElement, rows: NodeListOf<HTMLElement>) {
  const edge = list.getBoundingClientRect().top, end = edge + list.clientHeight;
  const offsets = new Map<HTMLElement, number>();
  let lo = 0, hi = rows.length;
  while (lo < hi) {
    const mid = (lo + hi) >>> 1;
    if (rows[mid].getBoundingClientRect().bottom <= edge) lo = mid + 1;
    else hi = mid;
  }
  for (let i = lo; i < rows.length; i++) {
    const top = rows[i].getBoundingClientRect().top;
    if (top >= end) break;
    offsets.set(rows[i], top - edge);
  }
  return offsets;
}

/** Read the accepted scroll position immediately before Solid updates the
 * cards, even when the browser hasn't delivered the latest scroll event.
 * Correct once, before paint. No deferred scroll can fight the next wheel step. */
export function keepAccountList(list: () => HTMLElement | undefined, snapshot: Accessor<unknown>, now: Accessor<number>) {
  const rows = (el: HTMLElement) => el.querySelectorAll<HTMLElement>('[role="listitem"]');
  let restore: (() => void) | undefined;
  const animations = new Map<HTMLElement, () => void>();
  let adjustedTop = 0;
  const cancel = () => {
    for (const stop of animations.values()) stop();
  };
  onCleanup(cancel);
  createEffect(() => { if (motionReduced()) cancel(); });

  createComputed(on([snapshot, now], () => {
    const el = list();
    if (!el?.clientHeight) return;
    if (el.scrollTop !== adjustedTop) cancel();
    const before = rows(el);
    const offsets = viewport(el, before);
    const scrolled = el.scrollTop > 0;
    const atEnd = el.scrollHeight - el.clientHeight - el.scrollTop <= 1;
    const focus = document.activeElement;
    restore = () => {
      if (focus instanceof HTMLElement && el.contains(focus) && document.activeElement === document.body)
        focus.focus({ preventScroll: true });
      if (scrolled) {
        // A plan at the bottom can have accounts inserted just above it.
        for (const [card, offset] of atEnd ? [...offsets].reverse() : offsets) {
          if (!el.contains(card)) continue;
          const drift = card.getBoundingClientRect().top - el.getBoundingClientRect().top - offset;
          if (Math.abs(drift) >= .5) el.scrollTop += drift;
          break;
        }
      }
      adjustedTop = el.scrollTop;
      if (motionReduced() || typeof el.animate !== "function") return;
      const previous = new Set(before);
      const moves: { button: HTMLElement; from: Keyframe }[] = [];
      for (const [card, offset] of viewport(el, rows(el))) {
        const button = card.firstElementChild;
        if (!(button instanceof HTMLElement)) continue;
        const dy = (offsets.get(card) ?? offset) - offset;
        if (previous.has(card) && Math.abs(dy) < .5) continue;
        // A second reply may arrive during the glide. Continue from the
        // painted position without feeding it into the scroll correction.
        const moving = animations.has(button);
        const shift = moving ? button.getBoundingClientRect().top - card.getBoundingClientRect().top : 0;
        const from = previous.has(card)
          ? { translate: `0 ${dy + shift}px`, opacity: moving ? getComputedStyle(button).opacity : 1 }
          : { opacity: 0 };
        moves.push({ button, from });
      }
      for (const { button, from } of moves) {
        animations.get(button)?.();
        const animation = hold(button, from, { translate: "none", opacity: 1 });
        const stop = () => {
          clearTimeout(timer);
          animation.cancel();
          animations.delete(button);
        };
        const timer = setTimeout(stop, MORPH.duration + 40);
        animations.set(button, stop);
      }
    };
  }, { defer: true }));
  createEffect(on([snapshot, now], () => {
    restore?.();
    restore = undefined;
  }));
  return { cancel, onScroll: () => { if (list()?.scrollTop !== adjustedTop) cancel(); } };
}
