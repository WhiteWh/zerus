import type { Account, Profile, ProjectedWindow } from "../../types";
import { fromProjected, pace } from "../lib/usage";
import { addDays } from "../sessions/archive-dates";
import { bucketDay, HOUR, midnight, type Range } from "./time";
import type { Coverage } from "./report";

const DAY = 24 * HOUR;
export const WEEK_MINUTES = 7 * 1440;
const weekday = (iso: string) => (new Date(iso + "T12:00Z").getUTCDay() + 6) % 7;

export function weekBands(edges: number[], utc: boolean) {
  const weeks: { first: number; count: number; from: string; until: string }[] = [];
  for (let i = 0; i + 1 < edges.length; i++) {
    const day = bucketDay(edges[i], utc);
    if (!i || !weekday(day)) weeks.push({ first: i, count: 1, from: day, until: day });
    else {
      const current = weeks[weeks.length - 1];
      current.count++;
      current.until = day;
    }
  }
  return weeks;
}

export interface Prediction {
  day: string;
  start: number;
  end: number;
  tokens: number;
}

export const historyFloor = (meta: Coverage) =>
  Math.max(meta.trimmed ?? 0, meta.since ?? 0, meta.now - meta.days * DAY);

// Work only with the already filtered bins. Never promote uncollected
// history or a partial calendar day into a zero-valued observation.
export function tokenOutlook(r: Range, edges: number[], values: number[], meta: Coverage, hourly: boolean) {
  const today = bucketDay(r.now, r.utc);
  if (
    !meta.enabled ||
    edges.length !== values.length + 1 ||
    r.until !== today ||
    meta.sources?.some((s) => s.state !== "duplicate" && (s.state !== "ok" || !s.enabled))
  )
    return;
  const floor = historyFloor(meta);
  const sum = values.reduce((a, b) => a + b, 0);
  if (!sum || !Number.isSafeInteger(sum)) return;
  if (r.period === "24h") {
    if (floor > edges[0]) return;
    return { kind: "rolling" as const, tokens: sum, future: [] as Prediction[], sample: 1 };
  }
  if (hourly || r.from === r.until) {
    const start = midnight(today, r.utc);
    const elapsed = r.now - start;
    if (elapsed < 2 * HOUR || floor > start) return;
    const soFar = values.reduce((n, v, i) => n + (edges[i] >= start && edges[i] < r.now ? v : 0), 0);
    if (!soFar) return;
    const tokens = Math.round((soFar * (midnight(addDays(today, 1), r.utc) - start)) / elapsed);
    if (!Number.isSafeInteger(tokens)) return;
    return { kind: "today" as const, tokens, future: [] as Prediction[], sample: 1 };
  }
  const days = values
    .flatMap((tokens, i) =>
      edges[i] >= floor && edges[i + 1] <= r.now ? [{ weekend: weekday(bucketDay(edges[i], r.utc)) >= 5, tokens }] : [],
    )
    .slice(-21);
  if (days.length < 3 || !days.some((d) => d.tokens > 0)) return;
  const future = Array.from({ length: 7 }, (_, i) => {
    const day = addDays(today, i + 1);
    const weekend = weekday(day) >= 5;
    const candidates = days.filter((d) => d.weekend === weekend);
    const pool = candidates.length >= 2 ? candidates : days;
    const tokens = Math.round(pool.reduce((n, d) => n + d.tokens, 0) / pool.length);
    return { day, tokens, start: midnight(day, r.utc), end: midnight(addDays(day, 1), r.utc) };
  });
  const tokens = future.reduce((n, d) => n + d.tokens, 0);
  if (!Number.isSafeInteger(tokens)) return;
  return { kind: "week" as const, tokens, future, sample: days.length };
}

export interface LimitProfile {
  group: string;
  key: string;
  revision: string;
  label: string;
  agent: string;
  checked: number | null;
  available: boolean;
  windows: ProjectedWindow[];
}
export function limitProfile(account: Account, profile: Profile): LimitProfile {
  const u = profile.usage;
  return {
    group: account.key,
    key: profile.key,
    revision: profile.auth_revision,
    agent: profile.provider,
    label: account.label || profile.label,
    checked: u.checked_at,
    available:
      profile.online && !u.offline && !u.refresh_error && (u.status === "ok" || (u.seeded && u.status === "loading")),
    windows: u.windows,
  };
}

// Usage windows use Unix seconds. A weekly allowance is a share of the
// provider's full quota, never a conversion between tokens and credits.
export function allowance(w: ProjectedWindow, profile: LimitProfile, now: number) {
  const reset = w.resets_at,
    checked = profile.checked,
    minutes = w.minutes;
  if (
    !profile.available ||
    checked == null ||
    !Number.isFinite(checked) ||
    !minutes ||
    minutes < 1 ||
    !Number.isFinite(minutes) ||
    !reset ||
    !Number.isFinite(reset) ||
    checked > now + 5 ||
    now - checked >= 360 ||
    reset <= now ||
    reset <= checked ||
    reset - checked > minutes * 60 + 5 ||
    !Number.isFinite(w.used) ||
    w.used < 0 ||
    w.used > 100
  )
    return;
  const p = pace(fromProjected(w, checked));
  const left = 100 - p.used;
  const daily = minutes >= 1440 ? left / Math.max(1, (reset - now) / 86400) : undefined;
  const projected = p.used === 100 ? 100 : p.projected < 0 ? undefined : p.projected;
  const pacePerDay = projected === undefined || !p.elapsed ? undefined : (p.used * 1440) / (minutes * p.elapsed);
  const exhausted = p.used === 100 ? now : p.runsOutIn < 0 ? undefined : checked + 60 * p.runsOutIn;
  return { profile, w, reset, left, daily, pacePerDay, projected, exhausted };
}
export type Allowance = NonNullable<ReturnType<typeof allowance>>;

// Keep the report's slot order. A refreshed credential or removed profile
// must never supply a limit to rows labelled by the previous snapshot.
export function updateLimits(slots: LimitProfile[], accounts: Account[]) {
  const updated = new Map<string, LimitProfile>();
  for (const a of accounts) for (const m of a.members) updated.set(m.key, limitProfile(a, m));
  return slots.map((p) => {
    const current = updated.get(p.key);
    return current && current.revision === p.revision && current.agent === p.agent
      ? current
      : { ...p, available: false };
  });
}

// Show one row per subscription. An exhausted short window must take
// precedence over a healthy weekly one, even across different accounts.
function riskOrder(a: Allowance, b: Allowance) {
  const rank = (v: Allowance) => (v.w.used === 100 ? 0 : v.exhausted !== undefined ? 1 : 2);
  return (
    rank(a) - rank(b) ||
    (a.exhausted ?? Infinity) - (b.exhausted ?? Infinity) ||
    (b.projected ?? b.w.used) - (a.projected ?? a.w.used)
  );
}

export interface AccountLimit {
  primary: Allowance;
  others: Allowance[];
}

export function limitOutlook(profiles: LimitProfile[], slots: number[], now: number): AccountLimit[] {
  const groups = new Map<string, AccountLimit>();
  for (const i of slots) {
    const p = profiles[i];
    if (!p?.available || !p.windows.length) continue;
    const old = groups.get(p.group);
    if (old && (old.primary.profile.checked ?? 0) >= (p.checked ?? 0)) continue;
    const windows = p.windows.flatMap((w) => {
      const row = allowance(w, p, now);
      return row ? [row] : [];
    });
    if (!windows.length) continue;
    // Prefer the weekly budget when no window is forecast to run out.
    const rank = (v: Allowance) =>
      v.exhausted !== undefined ? 0 : v.w.minutes === WEEK_MINUTES ? 1 : v.daily !== undefined ? 2 : 3;
    windows.sort((a, b) => rank(a) - rank(b) || riskOrder(a, b));
    groups.set(p.group, { primary: windows[0], others: windows.slice(1) });
  }
  return [...groups.values()].sort(
    ({ primary: a }, { primary: b }) =>
      riskOrder(a, b) ||
      a.profile.label.localeCompare(b.profile.label) ||
      a.profile.group.localeCompare(b.profile.group),
  );
}

// A chart covering several subscriptions has no single provider reset.
export function weeklyReset(accounts: AccountLimit[]) {
  if (accounts.length !== 1) return;
  const { primary, others } = accounts[0];
  const resets = new Set([primary, ...others].filter((row) => row.w.minutes === WEEK_MINUTES).map((row) => row.reset));
  if (resets.size === 1) return resets.values().next().value;
}
