import { addDays, localDay } from "../sessions/archive-dates";
import { dayMonth } from "../lib/dates";
export type Period = "24h" | "today" | "yesterday" | "week" | "month" | "custom";
export type Interval = "hour" | "day";
export const presets: Period[] = ["24h", "today", "yesterday", "week", "month"];
export interface Range {
  period: Period;
  from: string;
  until: string;
  utc: boolean;
  now: number;
}
export const HOUR = 3600000;
const day = (now: number, utc: boolean) => (utc ? new Date(now).toISOString().slice(0, 10) : localDay(new Date(now)));
export function range(period: Period, now: number, utc = false): Range {
  const until = day(now, utc);
  const last = period === "yesterday" ? addDays(until, -1) : until;
  const from =
    period === "24h" ? day(now - 24 * HOUR, utc) : addDays(last, period === "week" ? -6 : period === "month" ? -29 : 0);
  return { period, now, from, until: last, utc };
}
/** A preset follows the clock. A hand-picked range keeps its calendar dates. */
export function revisit(previous: Range, now: number): Range {
  return previous.period === "custom" ? { ...previous, now } : range(previous.period, now, previous.utc);
}

export const midnight = (s: string, utc: boolean) => Date.parse(s + "T00:00:00" + (utc ? "Z" : ""));
export function valid(r: Range) {
  const calendar = (d: string) => /^\d{4}-\d{2}-\d{2}$/.test(d) && d >= "1970-01-02" && addDays(d, 0) === d;
  return (
    calendar(r.from) &&
    calendar(r.until) &&
    r.from <= r.until &&
    r.until <= day(r.now, r.utc) &&
    r.until <= addDays(r.from, 29)
  );
}
export function defaultInterval(r: Range): Interval {
  return r.period === "24h" || r.until <= addDays(r.from, 2) ? "hour" : "day";
}

export function bounds(r: Range, interval = defaultInterval(r)) {
  if (r.period === "24h") return Array.from({ length: 25 }, (_, i) => r.now - (24 - i) * HOUR);
  if (!valid(r)) return [];
  // Calendar days may have 23 or 25 hours. Anchor every day at its
  // own midnight, including after a half-hour offset change.
  const out: number[] = [];
  let start = midnight(r.from, r.utc);
  for (let d = r.from; d <= r.until; d = addDays(d, 1)) {
    const end = midnight(addDays(d, 1), r.utc);
    if (interval === "hour") {
      for (let n = start; n < end; n += HOUR) out.push(n);
    } else if (start < end) out.push(start);
    start = end;
  }
  return [...out, start];
}
export function dateLabel(iso: string, year = false) {
  return dayMonth(new Date(iso + "T12:00:00"), year);
}
export function caption(r: Range) {
  return r.from === r.until
    ? dateLabel(r.from, true)
    : dateLabel(r.from, r.from.slice(0, 4) !== r.until.slice(0, 4)) + " – " + dateLabel(r.until);
}
export function clock(n: number, utc: boolean) {
  const d = new Date(n);
  return [utc ? d.getUTCHours() : d.getHours(), utc ? d.getUTCMinutes() : d.getMinutes()]
    .map((v) => String(v).padStart(2, "0"))
    .join(":");
}
export function stamp(n: number, utc: boolean) {
  const mins = utc ? 0 : -new Date(n).getTimezoneOffset();
  return (
    dateLabel(day(n, utc)) +
    " " +
    clock(n, utc) +
    " UTC" +
    (!mins
      ? ""
      : (mins < 0 ? "−" : "+") +
        Math.floor(Math.abs(mins) / 60) +
        (mins % 60 ? ":" + String(Math.abs(mins) % 60).padStart(2, "0") : ""))
  );
}
export const bucketDay = day;
