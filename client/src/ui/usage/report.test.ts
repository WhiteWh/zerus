import { Fleet } from "./fleet";
import { describe, expect, it } from "vitest";
import { project, optionSize, tableSize, type Names, type Fact, type Query } from "./report";
import { bounds, range, valid, HOUR } from "./time";

const names: Names = {
  session: new Map([["s", { id: "s", name: "Indexer", agent: "codex", project: "p", machine: "Box" }]]),
  project: new Map([["p", { id: "p", name: "Orbit" }]]),
  account: new Map(),
  machine: "Box",
};
const request = (changes: Partial<Query> = {}): Query => ({
  time: [10, 20, 30],
  interval: "hour",
  focus: -1,
  group: "account",
  color: "component",
  filters: {},
  page: 0,
  search: "",
  sort: "total",
  desc: true,
  facet: "session",
  find: "",
  selected: false,
  choices: [],
  offset: 0,
  unknown: "Unknown",
  unassigned: "Unassigned",
  ...changes,
});
const sample: Fact[] = [
  [9, "codex", "s", "a", "", 999, 0, 0, null, null, null],
  [10, "codex", "s", "a", "gpt-6.3-astra", 200, 200, 800, null, 60, null],
  [20, "claude", "s2", "b", "claude-opus-5-5", 120, 200, 600, 80, null, null],
  [21, "codex", "s", "", "", null, 0, null, null, null, 45],
  [30, "codex", "s", "a", "", 999, 0, 0, null, null, null],
];
describe("Token usage projections", () => {
  it("only exposes matching profile slots and keeps chart scope when focusing an hour", () => {
    const account = new Map([
      ["a", { id: "a", name: "Studio", slot: 0 }],
      ["b", { id: "b", name: "Design", slot: 1 }],
    ]);
    const slots = (q: Partial<Query>) => project(sample, { ...names, account }, request(q)).limitSlots;
    expect(slots({ focus: 1 })).toEqual([0, 1]);
    expect(slots({ filters: { provider: ["codex"] } })).toEqual([0]);
    expect(slots({ filters: { component: ["3"] } })).toEqual([1]);
    expect(slots({ filters: { account: ["a"], component: ["3"] } })).toEqual([]);
    expect(project(sample, names, request()).limitSlots).toEqual([]);
  });
  it("counts reasoning only inside output, and keeps missing values distinct from zero", () => {
    const r = project(sample, names, request());
    expect(r.full).toEqual({ total: 2245, parts: [320, 400, 1400, 80, 45], reason: 60, covered: 200 });
    expect(r.bins).toEqual([
      [200, 200, 800, null, null],
      [120, 200, 600, 80, 45],
    ]);
    expect(r.top?.label.name).toBe("Indexer");
    expect(r.top?.total).toBe(1245);
    expect(r.unassigned).toBe(45);
    expect(r.groups[2].label.name).toBe("Unassigned");
    expect(r.groups[2].parts).toEqual([null, 0, null, null, 45]);
  });
  it("keeps all categories for percentages and the surrounding hours for context", () => {
    const r = project(sample, names, request({ filters: { component: ["0"] }, focus: 1 }));
    expect(r.total.total).toBe(120);
    expect(r.full.total).toBe(1045);
    expect(r.legend.map((l) => l.value)).toEqual([120, 200, 600, 80, 45]);
    expect(r.bins.map((b) => b[0])).toEqual([200, 120]);
  });
  it("combines constraints, preserves versions and keeps table and facet search independent", () => {
    const r = project(
      sample,
      names,
      request({
        group: "model",
        filters: { provider: ["codex", "claude"], project: ["p"] },
        find: "orbit",
        search: "astra",
      }),
    );
    expect(r.total.total).toBe(1245);
    expect(r.groups.map((g) => g.label.name)).toEqual(["gpt-6.3-astra"]);
    expect(r.choices.map((g) => g.name)).toEqual(["Indexer"]);
    expect(project(sample, names, request({ facet: "model", find: "opus" })).choices[0].name).toBe("claude-opus-5-5");
  });
  it("paginates large selections with stable ties, and combines all remaining series exactly", () => {
    const rows: Fact[] = Array.from({ length: 5000 }, (_, i) => [
      i % 2 ? 10 : 21,
      "codex",
      "session" + i,
      "profile" + (i % 40),
      "",
      i,
      1,
      0,
      null,
      null,
      null,
    ]);
    const r = project(rows, names, request({ group: "session", color: "account", page: 20, offset: 8 }));
    expect(r.groupCount).toBe(5000);
    expect(r.groups).toHaveLength(tableSize);
    expect(r.groups[0].total).toBe(4980);
    expect(r.choices).toHaveLength(optionSize);
    expect(r.legend).toHaveLength(5);
    expect(r.legend[4].label.id).toBe("others");
    expect(r.legend.reduce((n, v) => n + (v.value ?? 0), 0)).toBe(r.total.total);
  });
});
describe("Usage periods", () => {
  const now = Date.parse("2026-01-03T14:27:00Z");
  it("keeps the rolling 24-hour preset independent of calendar midnights", () => {
    const b = bounds(range("24h", now));
    expect(b.length).toBe(25);
    expect(b[0]).toBe(now - 24 * HOUR);
    expect(b[24]).toBe(now);
  });
  it("uses calendar hours through three inclusive days, including across a year boundary", () => {
    const r = { ...range("custom", now, true), from: "2025-12-31", until: "2026-01-02" };
    const hours = bounds(r);
    expect(hours).toHaveLength(73);
    expect(hours[24]).toBe(Date.parse("2026-01-01T00:00:00Z"));
    const days = bounds(r, "day");
    expect(days).toEqual([hours[0], hours[24], hours[48], hours[72]]);
    expect(bounds({ ...r, until: "2026-01-03" })).toHaveLength(5);
    const facts: Fact[] = hours.map(t => [t, "codex", "s", "a", "", 100, 2, null, null, null, null]);
    const hourly = project(facts, names, request({ time: hours }));
    const daily = project(facts, names, request({ time: days, interval: "day" }));
    expect(hourly.total).toEqual(daily.total);
    expect(daily.bins.map(bin => bin[0])).toEqual([2400, 2400, 2400]);
  });
  it("includes the final day and rejects invalid intervals", () => {
    const r = range("week", now, true);
    expect(r.from).toBe("2025-12-28");
    expect(bounds(r).at(-1)).toBe(Date.parse("2026-01-04T00:00:00Z"));
    expect(valid({ ...r, from: "2025-12-01" })).toBe(false);
    expect(valid({ ...r, from: "2026-01-04" })).toBe(false);
    expect(valid({ ...r, from: "2025-12-32" })).toBe(false);
  });
  it("uses the actual local calendar boundaries around timezone transitions", () => {
    for (const [from, until] of [
      ["2025-03-08", "2025-03-10"],
      ["2025-11-01", "2025-11-03"],
      ["2025-10-04", "2025-10-06"],
    ]) {
      const r = { ...range("custom", now), from, until };
      const hours = bounds(r);
      const days = bounds(r, "day");
      expect(days).toHaveLength(4);
      // Some zones skip or repeat 00:00 when the offset changes.
      expect(hours.filter((t, i) => !i || new Date(t).toDateString() !== new Date(hours[i - 1]).toDateString())).toEqual(days);
      for (let d = 0; d < 3; d++) {
        expect(hours.indexOf(days[d + 1]) - hours.indexOf(days[d])).toBe(Math.ceil((days[d + 1] - days[d]) / HOUR));
      }
    }
  });
});

describe("Computer reports", () => {
  const a = "11111111-1111-4111-8111-111111111111",
    b = "22222222-2222-4222-8222-222222222222";
  const page = (machine_id: string, extra: object = {}) =>
    JSON.stringify({
      machine_id,
      enabled: true,
      entries: 2,
      epoch: a,
      salt: b,
      days: 14,
      now: 20,
      rows: [[10, "dsh", "a".repeat(64), "b".repeat(64), "deepseek-v4-pro", 3, 9, 10, 1, 2, null, 4]],
      ...extra,
    });
  const bins = [10, 20, 30];
  it("admits a machine only after every adjacent window succeeds", () => {
    const f = new Fleet();
    const later = [30, 40, 50];
    const rows = [[30, "codex", "c".repeat(64), "", "", 7, 1, null, null, null, null, null]];
    f.accept(page(a), bins, "one", a, true);
    expect(f.machines.size).toBe(0);
    expect(f.facts).toHaveLength(0);
    expect(f.accept(page(a, { rows, epoch: b }), later, "one", a).state).toBe("unavailable");
    f.accept(page(a, { evicted: 1 }), bins, "one", a, true);
    expect(f.accept(page(a, { rows, evicted: 2 }), later, "one", a).state).toBe("unavailable");
    f.accept(page(a), bins, "one", a, true);
    expect(f.accept(page(a), later, "one", a).state).toBe("unavailable");
    expect(f.facts).toHaveLength(0);
    f.accept(page(a), bins, "one", a, true);
    f.accept(page(a, { rows }), later, "one", a);
    expect(f.facts.map(fact => fact[0])).toEqual([10, 30]);
    expect(f.accept(page(a), bins, "alias", a, true).state).toBe("duplicate");
  });
  it("only offers Machines for positive contributions in the filtered chart, independent of hour focus", () => {
    const labels = { ...names, machines: new Map([[a, "one"], [b, "two"], ["c", "idle"]]) };
    const facts: Fact[] = [
      [10, "codex", "s", "a", "", 4, 0, null, null, null, null, null, a],
      [10, "codex", "t", "a", "", 3, 0, null, null, null, null, null, a],
      [20, "claude", "u", "b", "", 0, 5, null, null, null, null, null, b],
      [20, "codex", "v", "", "", 0, null, null, null, null, null, null, "c"],
    ];
    const chart = (changes: Partial<Query>) => project(facts, labels, request({ color: "machine", ...changes }));
    expect(chart({})).toMatchObject({
      machineCount: 2,
      color: "machine",
      bins: [[7, null], [null, 5]],
      legend: [{ label: { name: "one" }, value: 7 }, { label: { name: "two" }, value: 5 }],
    });
    expect(chart({ focus: 1, search: "hidden" })).toMatchObject({
      machineCount: 2,
      bins: [[7, null], [null, 5]],
      legend: [{ value: null }, { value: 5 }],
    });
    for (const changes of [{ time: [10, 20] }, { filters: { component: ["0"] } }, { filters: { machine: [b] } }]) {
      const single = chart(changes);
      expect(single).toMatchObject({ machineCount: 1, color: "component" });
      expect(single.bins).toEqual(chart({ ...changes, color: "component" }).bins);
    }
    expect(chart({ filters: { machine: ["c"] } })).toMatchObject({ machineCount: 0, color: "component" });
  });
  it("includes the remaining computers in Others without dropping their tokens", () => {
    const facts: Fact[] = [1, 2, 3, 4, 5, 6].map((n) => [
      10, "codex", "s", "", "", n, null, null, null, null, null, null, String(n),
    ]);
    const result = project(facts, names, request({ color: "machine" }));
    expect(result.machineCount).toBe(6);
    expect(result.bins[0]).toEqual([6, 5, 4, 3, 3]);
    expect(result.legend.at(-1)).toMatchObject({ label: { id: "others" }, value: 3 });
  });
  it("isolates aliases, accounts, provider names and partial reasoning coverage", () => {
    const f = new Fleet();
    expect(f.accept(page(a), bins, "one", a).state).toBe("ok");
    expect(f.accept(page(a), bins, "two").state).toBe("duplicate");
    expect(f.accept(page(b), bins, "three", a).state).toBe("unavailable");
    expect(f.accept(page(b), bins, "three", b).state).toBe("ok");
    const labels = { ...names, machines: f.machines };
    const r = project(f.facts, labels, request({ group: "machine", facet: "provider" }));
    expect(r.machineCount).toBe(2);
    expect(r.choices[0].name).toBe("DeepSeek");
    expect(r.groups.map((g) => g.label.name).sort()).toEqual(["one", "three"]);
    expect(r.full).toMatchObject({ reason: 4, covered: 8, total: 46 });
    expect(project(f.facts, labels, request()).groupCount).toBe(2);
    expect(project(f.facts, labels, request({ filters: { machine: [b] } })).total.total).toBe(23);
  });
  it("discards incomplete and mismatched streams before another route starts", () => {
    const f = new Fleet();
    for (const broken of [
      page(b),
      page(a, { epoch: b }),
      page(a, { rows: [[10]] }),
      "not JSON",
      page(a, { machine_id: null }),
    ]) {
      f.accept(page(a, { next: { id: 5 } }), bins, "one");
      expect(f.accept(broken, bins, "one").state).toBe("unavailable");
      expect(f.facts).toHaveLength(0);
    }
    f.accept(page(a, { next: { id: 5 } }), bins, "one");
    f.discard();
    f.accept(page(a), bins, "other");
    expect(f.facts).toHaveLength(1);
    expect(f.machines.get(a)).toBe("other");
  });
});
