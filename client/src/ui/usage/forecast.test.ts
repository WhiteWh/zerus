import { describe, expect, it } from "vitest";
import {
  allowance,
  limitOutlook,
  limitProfile,
  tokenOutlook,
  updateLimits,
  weekBands,
  weeklyReset,
  type LimitProfile,
} from "./forecast";
import { bounds, HOUR, range } from "./time";
import { emptyUsage, type Account, type Profile, type ProjectedWindow } from "../../types";
import type { Coverage } from "./report";

const now = Date.parse("2026-12-16T12:00:00Z");
const sec = now / 1000;
const day = 86400;
const meta: Coverage = { enabled: true, entries: 200, epoch: "test", days: 30, now };
const month = range("month", now, true);
const times = bounds(month);

describe("Calendar forecasts", () => {
  it("uses only the most recent three weeks, learns weekend demand and excludes today", () => {
    const values = times.slice(0, -1).map((t, i) => {
      if (i < 8 || i === 29) return 1e6;
      return [6, 0].includes(new Date(t).getUTCDay()) ? 5 : 20;
    });
    const outlook = tokenOutlook(month, times, values, meta, false)!;
    expect(outlook.sample).toBe(21);
    expect(outlook.tokens).toBe(110);
    expect(outlook.future.map((d) => d.tokens)).toEqual([20, 20, 5, 5, 20, 20, 20]);
    expect(outlook.future[0].start).toBe(times.at(-1));
    expect(outlook.future[6].day).toBe("2026-12-23");
  });
  it("keeps collected zeroes, skips truncated days, and suppresses sparse or unavailable sources", () => {
    const values = Array<number>(30).fill(500);
    values.splice(26, 3, 0, 30, 0);
    const predict = (changes: Partial<Coverage>) => tokenOutlook(month, times, values, { ...meta, ...changes }, false);
    // Two weekdays average 15. A single Sunday uses the overall mean of 10.
    expect(predict({ since: times[25] + HOUR })?.tokens).toBe(5 * 15 + 2 * 10);
    expect(predict({ trimmed: times[26] + 1 })).toBeUndefined();
    expect(predict({ sources: [{ host: "peer", state: "unavailable" }] })).toBeUndefined();
    expect(predict({ sources: [{ host: "peer", state: "ok", enabled: false }] })).toBeUndefined();
    expect(predict({ enabled: false })).toBeUndefined();
    expect(predict({ days: 3 })).toBeUndefined();
    expect(
      tokenOutlook(
        month,
        times,
        values.map(() => 0),
        meta,
        false,
      ),
    ).toBeUndefined();
  });
  it("distinguishes a rolling rate from today's clock, and never predicts into history", () => {
    const hours = Array<number>(24).fill(0);
    hours[0] = 100;
    const rolling = range("24h", now, true);
    const today = range("today", now, true);
    expect(tokenOutlook(rolling, bounds(rolling), hours, meta, true)?.tokens).toBe(100);
    expect(tokenOutlook(rolling, bounds(rolling), hours, { ...meta, since: now - HOUR }, true)).toBeUndefined();
    expect(tokenOutlook(today, bounds(today), hours, meta, true)?.tokens).toBe(200);
    expect(tokenOutlook({ ...today, now: now - 11 * HOUR }, bounds(today), hours, meta, true)).toBeUndefined();
    const old = range("yesterday", now, true);
    expect(tokenOutlook(old, bounds(old), hours, meta, true)).toBeUndefined();
  });
  it("clips Monday–Sunday bands across year boundaries", () => {
    const r = { ...month, from: "2025-12-28", until: "2026-01-06" };
    expect(weekBands(bounds(r), true)).toEqual([
      { first: 0, count: 1, from: "2025-12-28", until: "2025-12-28" },
      { first: 1, count: 7, from: "2025-12-29", until: "2026-01-04" },
      { first: 8, count: 2, from: "2026-01-05", until: "2026-01-06" },
    ]);
  });
});

const week: ProjectedWindow = { id: "seven_day", label: "", used: 60, minutes: 10080, resets_at: sec + 4 * day };
const account: LimitProfile = {
  group: "account",
  key: "p",
  agent: "codex",
  label: "Studio",
  available: true,
  checked: sec,
  revision: "v1",
  windows: [week],
};
describe("Provider pace and allowance", () => {
  it("compares demand with the remaining budget without pooling accounts or converting to tokens", () => {
    const r = allowance(week, account, sec)!;
    expect(r.daily).toBe(10);
    expect(r.pacePerDay).toBe(20);
    expect(r.projected).toBe(140);
    expect(r.exhausted).toBe(sec + 2 * day);
    expect(allowance({ ...week, used: 30 }, account, sec)?.exhausted).toBeUndefined();
    expect(allowance({ ...week, used: 100 }, account, sec)?.daily).toBe(0);
  });
  it("keeps short windows separate, never overspends the final day, and avoids extrapolating early", () => {
    const short = { ...week, minutes: 300, resets_at: sec + 120 * 60 };
    expect(allowance(short, account, sec)?.daily).toBeUndefined();
    expect(allowance({ ...week, resets_at: sec + day / 3 }, account, sec)?.daily).toBe(40);
    expect(allowance({ ...week, resets_at: sec + 7 * day - 200 }, account, sec)?.projected).toBeUndefined();
  });
  it("rejects stale, invalid, expired or unverified inputs", () => {
    for (const checked of [null, sec - 360, sec + 6, NaN])
      expect(allowance(week, { ...account, checked }, sec)).toBeUndefined();
    for (const resets_at of [sec - 1, sec + 8 * day, null])
      expect(allowance({ ...week, resets_at }, account, sec)).toBeUndefined();
    expect(allowance(week, { ...account, available: false }, sec)).toBeUndefined();
    expect(allowance({ ...week, used: -1 }, account, sec)).toBeUndefined();
  });
  it("uses only filtered profiles and the freshest reading for a shared subscription", () => {
    const other = { ...account, group: "other", windows: [{ ...week, used: 25 }] };
    const old = { ...account, checked: sec - 60, windows: [{ ...week, used: 85 }] };
    const rows = limitOutlook([other, old, account], [0, 1, 2], sec);
    expect(rows.map((r) => r.primary.w.used)).toEqual([60, 25]);
    expect(limitOutlook([other, old, account], [0], sec).map((r) => r.primary.w.used)).toEqual([25]);
    expect(weeklyReset(rows)).toBeUndefined();
  });
  it("orders accounts by exhaustion, promotes urgent short windows and preserves secondary limits", () => {
    const short = { ...week, id: "five_hour", minutes: 300, resets_at: sec + 3 * 3600, used: 70 };
    const urgent = { ...account, group: "soon", windows: [{ ...week, used: 15 }, short] };
    const blocked = { ...account, group: "blocked", windows: [{ ...short, used: 100 }] };
    const safe = {
      ...account,
      group: "safe",
      windows: [
        { ...short, used: 35 },
        { ...week, used: 12 },
      ],
    };
    const rows = limitOutlook([account, safe, urgent, blocked], [0, 1, 2, 3], sec);
    expect(rows.map((r) => r.primary.profile.group)).toEqual(["blocked", "soon", "account", "safe"]);
    expect(rows[1].primary.w.id).toBe("five_hour");
    expect(rows[1].others[0].w.used).toBe(15);
    expect(rows[3].primary.w.used).toBe(12);
    expect(weeklyReset([rows[1]])).toBe(week.resets_at);
    const separate = { ...account, windows: [week, { ...week, id: "model", resets_at: sec + 2 * day }] };
    expect(weeklyReset(limitOutlook([separate], [0], sec))).toBeUndefined();
  });
  it("accepts a recently seeded window but rejects provider errors or a changed account binding", () => {
    const member = {
      key: "p",
      auth_revision: "v1",
      provider: "codex",
      online: true,
      usage: { ...emptyUsage("codex"), seeded: true, windows: [week], checked_at: sec },
    } as Profile;
    const a = { key: "account", label: "Studio", members: [member] } as Account;
    expect(limitProfile(a, member).available).toBe(true);
    member.usage.status = "rate_limited";
    expect(limitProfile(a, member).available).toBe(false);
    member.usage.status = "ok";
    expect(updateLimits([account], [a])[0].available).toBe(true);
    member.auth_revision = "v2";
    expect(updateLimits([account], [a])[0].available).toBe(false);
  });
});
