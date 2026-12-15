import { Show, createEffect, on, createSignal, onCleanup } from "solid-js";
import { tr } from "../../i18n";
import { RangePanel } from "../components/RangePanel";
import { Icon } from "../lib/icons";
import { archive, buttonText } from "../../store/archive";
import {
  MAX_DAY, MIN_DAY, PERIODS, applyDraft, draftHint, draftReversed, draftValid, editDraft, pickerLabel, rangeCaption, stageDraft, type Draft, type Period,
} from "./archive-dates";

// The Archive bar above the list under the Archive filter (Qt's
// ArchiveBrowser): the date range and Refresh, the status with Newer and
// Older, then the errors by machine. A search keeps the status and paging
// (ArchiveBrowser.cpp:58): the archive rows among its results are the
// query's current page, so Newer and Older reach every match (zerus-5wmh.13.17 (4)).

const [open, setOpen] = createSignal(false);
/**
 * The date panel is open: a popup, so a hover-opened strip peek stays open
 * under it (Qt's activePopupWidget, SessionPanelDock.h 50-56).
 */
export const datePanelOpen = open;

export function ArchiveBar() {
  const [width, setWidth] = createSignal(0);
  const observe = (el: HTMLElement) => {
    const ro = new ResizeObserver(() => setWidth(el.clientWidth));
    ro.observe(el);
    onCleanup(() => ro.disconnect());
  };
  const status = () => archive.status();
  // A new window starts at the top of the list (Qt's windowChanged).
  createEffect(on(archive.window, () => document.querySelector(".sp-panel .sp-scroll")?.scrollTo({ top: 0 }), { defer: true }));
  return (
    <div class="archive-browser" ref={observe}>
      <div class="archive-bar">
        <DatePicker />
        <button class="icon-btn archive-refresh" title={tr("Refresh archive")} aria-label={tr("Refresh archive")} disabled={!status().refreshEnabled} onClick={() => archive.refresh()}>
          <Icon name="refresh" size={16} />
        </button>
      </div>
      <div class="archive-bar">
        <span class="archive-status ell" title={status().hint} aria-description={status().hint}>{status().summary}</span>
        <Show when={status().newer.visible}>
          <button class="btn small archive-nav" title={tr("Newer sessions")} aria-label={tr("Newer sessions")} disabled={!status().newer.enabled} onClick={() => archive.newer()}>
            <Icon name="chevron-left" size={14} />{buttonText(width(), "Newer") ? tr("Newer") : ""}
          </button>
        </Show>
        <Show when={status().older.visible}>
          <button class="btn small archive-nav" title={tr("Older sessions")} aria-label={tr("Older sessions")} disabled={!status().older.enabled} onClick={() => archive.older()}>
            <Icon name="chevron-right" size={14} />{buttonText(width(), "Older") ? tr("Older") : ""}
          </button>
        </Show>
      </div>
      <Show when={status().error}>
        <div class="archive-error" title={status().errorHint}>{status().error}</div>
      </Show>
    </div>
  );
}

/**
 * The archived date (ArchiveDatePicker): a button with the applied range, and
 * a panel where the quick ranges and the two dates change only the draft;
 * Apply range commits it, Cancel, Escape or a click outside drop it, and
 * focus returns to the picker button.
 */
function DatePicker() {
  let button: HTMLButtonElement | undefined;
  const [draft, setDraft] = createSignal<Draft>({ period: 0, from: "", until: "" });
  const stage = (period: Period) => setDraft(stageDraft(period, archive.range(), new Date()));
  const edit = (edited: "from" | "until", value: string) => setDraft((d) => editDraft(d, edited, value, new Date()));
  const close = () => { setOpen(false); button?.focus(); };
  const apply = () => {
    const out = applyDraft(draft(), archive.range());
    if (!out) return;
    close();
    archive.setRange(out.range);
  };
  const show = () => { stage(archive.range().period); setOpen(true); };
  // Leaving the Archive filter unmounts the panel with the bar.
  onCleanup(() => setOpen(false));

  return (
    <>
      <button ref={button} class="archive-period" title={pickerLabel(archive.range())} aria-label={pickerLabel(archive.range())}
        aria-haspopup="dialog" aria-expanded={open()} onClick={() => (open() ? setOpen(false) : show())}>
        <Icon name="calendar" size={16} />
        <span class="ell">{rangeCaption(archive.range())}</span>
        <Icon name="chevron-down" size={14} />
      </button>
      {/* In the page's body: a transformed list panel (the strip's peek) would otherwise place a fixed panel. */}
      <Show when={open()}>
        <RangePanel anchor={button!} id="archive" title={tr("Archived date")} min={MIN_DAY} max={MAX_DAY}
          fromLabel={tr("Archived from, inclusive")} untilLabel={tr("Archived through, inclusive")}
          from={draft().from} until={draft().until} edit={edit} presets={PERIODS.map(p=>tr(p))}
          active={draft().period} stage={i=>stage(i as Period)} valid={draftValid(draft())}
          invalid={draftReversed(draft())} hint={draftHint(draft())} apply={apply} close={close} />
      </Show>
    </>
  );
}
