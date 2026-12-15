import { expect, it } from "vitest";
import { NOW, projected, usageOf } from "../../store/testing";
import type { Account } from "../../types";
import { emptySelection, filterLimits, limitRow, orderedLimits } from "./overview-limits";

function fixture(label: string, used: number, patch: Partial<Account["usage"]> = {}) {
  const account: Account = {
    key: label, label, provider: "codex", installed: true, machines: [], members: [], permission: { source: "" },
    identity_lines: [], identity_note: null, usage: usageOf({ windows: [projected({ used, resets_at: null })], ...patch }),
  };
  return limitRow(account, NOW);
}

it("ranks exhausted accounts ahead of critical, warning and normal with missing values last in both directions", () => {
  const rows = [fixture("Z", 100), fixture("X", 95), fixture("A", 95), fixture("C", 85), fixture("D", 10),
    fixture("B", 100, { offline: true }), fixture("E", 0, { windows: [] })];
  const order = (desc: boolean) => orderedLimits(rows, { key: "risk", desc }).map(r => r.account.key);
  expect(order(true)).toEqual(["Z", "A", "X", "C", "D", "B", "E"]);
  expect(order(false)).toEqual(["D", "C", "A", "X", "Z", "B", "E"]);
  expect(filterLimits(rows, { ...emptySelection(), status: ["risk"], account: ["B", "X", "C"] }, "codeX")
    .map(r => r.account.key)).toEqual(["X", "C"]);
});

it("uses the actual period, skips expired readings and preserves a real zero", () => {
  const row = fixture("Reversed", 0, { windows: [projected({ used: 91, minutes: 10080, resets_at: null }),
    projected({ used: 0 }), projected({ used: 100, minutes: 1440, resets_at: NOW })] });
  expect(row.sort).toMatchObject({ short: 0, week: 91, risk: 3 });
  expect(row.stale).toBe(false);
  const expired = fixture("Past", 0, { windows: [projected({ used: 100, resets_at: NOW })] });
  expect(expired.status).toBe("none");
  expect(expired.stale).toBe(true);
  expect(orderedLimits([expired, row], { key: "short", desc: false })).toEqual([row, expired]);
});

it("flags a failed refresh or a missed poll without changing the last reported limit", () => {
  expect(fixture("Work", 70, { checked_at: NOW - 359 }).stale).toBe(false);
  for (const patch of [{ checked_at: NOW - 360 }, { refresh_error: true }, { status: "rate_limited" }]) {
    expect(fixture("Work", 70, patch)).toMatchObject({ stale: true, sort: { short: 70 } });
  }
});
