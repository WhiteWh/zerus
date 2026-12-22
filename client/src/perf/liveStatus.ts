import { invoke } from "@tauri-apps/api/core";
import { createEffect, createRoot } from "solid-js";
import { catalog, orderedRows } from "../store/catalog";
import { revealRow, selectedKey, setPage, setSelectedKey, setStateFilter, setStripMode } from "../store/ui";
import { badgeKind } from "../ui/sessions/SessionCard";
import { timeLiveBatches } from "./liveBatch";

// Only scripts/bench/live-status.py sets this native mode. No row identity
// leaves the webview. Wall time is shared with the hook driver on this host.
export function observeLiveStatus(label: string) {
  const parsed = /^(latency-[0-9a-f]{12})(?::([1-9][0-9]{0,6}))?(:select)?$/.exec(label);
  if (!parsed) return;
  const tag = parsed[1];
  const expected = Number(parsed[2] ?? 0);
  const timing = timeLiveBatches();
  setPage("sessions");
  setStateFilter("all");
  setStripMode(false);
  const report = (data: object) => void invoke("perf_log", { line: "live-status " + JSON.stringify(data) });
  report({ started: true });
  createRoot(() => {
    let key: string | undefined;
    let last: string | undefined;
    let generation = 0;
    createEffect(() => {
      // The visible prefix can arrive well before the last startup page.
      // Only gate initial readiness. Report any later row loss to the driver.
      if (!key && expected && catalog.order.length !== expected) return;
      key ??= orderedRows().find(s => s.name === "codex/p/" + tag)?.key;
      if (!key) return;
      const session = catalog.rows[key];
      const status = session?.status ?? "missing";
      if (status === last) return;
      last = status;
      const applied = Date.now();
      const seq = ++generation;
      if (seq === 1 && parsed[3]) {
        setSelectedKey(key);
        revealRow(key);
      }
      const batch = timing.observation(key);
      const selector = `.sp-scroll .vrow[data-key="${CSS.escape(key)}"] .sbadge`;
      const check = (first?: number) => {
        if (seq !== generation) return;
        const el = document.querySelector<HTMLElement>(selector);
        const box = el?.getBoundingClientRect();
        const bounds = el?.closest(".sp-scroll")?.getBoundingClientRect();
        const selected = selectedKey() === key;
        const visible = (!parsed[3] || selected) && session && el && box && bounds && !document.hidden &&
          el.classList.contains("k-" + badgeKind(session)) &&
          box.width > 0 && box.height > 0 && box.top >= Math.max(0, bounds.top) &&
          box.bottom <= Math.min(innerHeight, bounds.bottom) &&
          box.left >= Math.max(0, bounds.left) && box.right <= Math.min(innerWidth, bounds.right) &&
          getComputedStyle(el).visibility === "visible" &&
          el.contains(document.elementFromPoint(box.left + box.width / 2, box.top + box.height / 2));
        if (visible && first !== undefined) {
          report({ seq, status, selected, batch, applied, first, frame: Date.now(), rows: catalog.order.length });
        } else if (Date.now() - applied < 10000) {
          const time = visible ? Date.now() : undefined;
          requestAnimationFrame(() => check(time));
        } else report({ seq, status, timeout: true, badge: !!el, hidden: document.hidden });
      };
      requestAnimationFrame(() => check());
    });
  });
}
