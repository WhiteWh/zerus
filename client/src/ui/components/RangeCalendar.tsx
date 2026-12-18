import { For, Index, createMemo } from "solid-js";
import { tr, uiLanguage } from "../../i18n";
import { Icon } from "../lib/icons";

// These are civil dates in the selected report zone. UTC arithmetic keeps
// the grid independent of local clock changes, even for the UTC reports.
const dayMs = 86400000;
const iso = (ms: number) => new Date(ms).toISOString().split("T")[0];
const mondayIndex = (ms: number) => (new Date(ms).getUTCDay() + 6) % 7;

function shiftMonth(ms: number, months: number) {
  const d = new Date(ms);
  const y = d.getUTCFullYear(), m = d.getUTCMonth() + months;
  return Math.min(Date.UTC(y, m, d.getUTCDate()), Date.UTC(y, m + 1, 0));
}

export function RangeCalendar(props: {
  cursor: string;
  min: string;
  max: string;
  from: string;
  until: string;
  label: string;
  move: (day: string) => void;
  pick: (day: string) => void;
}) {
  let grid!: HTMLDivElement;
  const month = createMemo(() => props.cursor.slice(0, 7));
  const days = createMemo(() => {
    const first = Date.parse(month() + "-01");
    const start = first - mondayIndex(first) * dayMs;
    return Array.from({ length: 42 }, (_, i) => iso(start + i * dayMs));
  });
  const locale = createMemo(() => {
    const format = (options: Intl.DateTimeFormatOptions) =>
      new Intl.DateTimeFormat(uiLanguage(), { timeZone: "UTC", ...options }).format;
    const weekday = format({ weekday: "short" });
    return {
      month: format({ month: "long" }),
      date: format({ dateStyle: "full" }),
      weekdays: Array.from({ length: 7 }, (_, i) => weekday(Date.UTC(2024, 0, i + 1))),
    };
  });

  // One tab stop for the whole calendar. Moving the cursor does not edit
  // either endpoint until the user activates a day.
  function move(ms: number, focus = false) {
    props.move(iso(Math.max(Date.parse(props.min), Math.min(ms, Date.parse(props.max)))));
    if (focus) queueMicrotask(() => grid.querySelector<HTMLButtonElement>('[tabindex="0"]')?.focus());
  }
  function navigate(e: KeyboardEvent) {
    if (e.altKey || e.ctrlKey || e.metaKey || e.isComposing) return;
    const ms = Date.parse(props.cursor);
    const offset = mondayIndex(ms);
    let next: number;
    switch (e.key) {
      case "ArrowLeft": next = ms - dayMs; break;
      case "ArrowRight": next = ms + dayMs; break;
      case "ArrowUp": next = ms - 7 * dayMs; break;
      case "ArrowDown": next = ms + 7 * dayMs; break;
      case "Home": next = ms - offset * dayMs; break;
      case "End": next = ms + (6 - offset) * dayMs; break;
      case "PageUp": next = shiftMonth(ms, e.shiftKey ? -12 : -1); break;
      case "PageDown": next = shiftMonth(ms, e.shiftKey ? 12 : 1); break;
      default: return;
    }
    e.preventDefault();
    e.stopPropagation();
    move(next, true);
  }
  return (
    <div class="range-calendar" role="group" aria-label={props.label}>
      <div class="range-month">
        <button type="button" aria-label={tr("Previous month")} disabled={month() <= props.min.slice(0, 7)}
          onClick={() => move(shiftMonth(Date.parse(props.cursor), -1))}>
          <Icon name="chevron-left" size={15} />
        </button>
        <span aria-live="polite">{locale().month(Date.parse(props.cursor))} {month().slice(0, 4)}</span>
        <button type="button" aria-label={tr("Next month")} disabled={month() >= props.max.slice(0, 7)}
          onClick={() => move(shiftMonth(Date.parse(props.cursor), 1))}>
          <Icon name="chevron-right" size={15} />
        </button>
      </div>
      <div class="range-days" ref={grid} onKeyDown={navigate}>
        <For each={locale().weekdays}>{(name) => <span aria-hidden="true">{name}</span>}</For>
        <Index each={days()}>
          {(day) => {
            const edge = () => day() === props.from || day() === props.until;
            const inside = () => props.from && props.from < day() && day() < props.until;
            return (
              <button type="button" data-day={day()} tabIndex={day() === props.cursor ? 0 : -1}
                disabled={day() < props.min || day() > props.max}
                aria-label={locale().date(Date.parse(day()))}
                aria-pressed={edge()}
                classList={{ outside: !day().startsWith(month()), inside: !!inside() }}
                onClick={(e) => {
                  const value = day();
                  e.currentTarget.focus({ preventScroll: true });
                  props.pick(value);
                  move(Date.parse(value), true);
                }}>
                {Number(day().slice(-2))}
              </button>
            );
          }}
        </Index>
      </div>
    </div>
  );
}
