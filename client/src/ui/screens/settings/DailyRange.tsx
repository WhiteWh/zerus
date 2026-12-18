import { Show, createSignal } from "solid-js";
import { tr } from "../../../i18n";
import { RangePanel } from "../../components/RangePanel";
import { Icon } from "../../lib/icons";
import { addDays, dayInRange } from "../../sessions/archive-dates";
import { dateLabel } from "../../usage/time";

export function DailyRange(props: { from: string; through: string; apply: (from: string, through: string) => void }) {
  const [anchor, setAnchor] = createSignal<HTMLButtonElement>();
  const [from, setFrom] = createSignal("");
  const [until, setUntil] = createSignal("");
  const today = new Date().toISOString().slice(0, 10);
  const close = () => {
    anchor()?.focus({ preventScroll: true });
    setAnchor(undefined);
  };
  const days = [7, 30, 90];
  const valid = () => dayInRange(from()) && dayInRange(until()) && from() <= until() && until() <= today && until() <= addDays(from(), 89);
  return (
    <>
      <button
        class="archive-period tu-date"
        aria-haspopup="dialog"
        aria-expanded={!!anchor()}
        onClick={(e) => {
          if (anchor()) return close();
          setFrom(props.from);
          setUntil(props.through);
          setAnchor(e.currentTarget);
        }}
      >
        <Icon name="calendar" size={16} />{" "}
        <span class="ell">
          {dateLabel(props.from, props.from.slice(0, 4) !== props.through.slice(0, 4))} – {dateLabel(props.through)} UTC
        </span>
        <Icon name="chevron-down" size={13} />
      </button>
      <Show when={anchor()}>
        {(a) => (
          <RangePanel
            anchor={a()}
            id="daily-analytics"
            title={tr("Date range")}
            from={from()}
            until={until()}
            min="1970-01-02"
            max={today}
            fromLabel={tr("From UTC day")}
            untilLabel={tr("Through UTC day")}
            edit={(k, v) => (k === "from" ? setFrom : setUntil)(v)}
            valid={valid()}
            invalid={!valid()}
            hint={valid() ? undefined : tr("Select up to 90 days.")}
            presets={days.map((d) => tr("%n days", d))}
            active={days.findIndex((d) => until() === today && from() === addDays(today, 1 - d))}
            stage={(i) => {
              setFrom(addDays(today, 1 - days[i]));
              setUntil(today);
            }}
            close={close}
            apply={() => {
              props.apply(from(), until());
              close();
            }}
          />
        )}
      </Show>
    </>
  );
}
