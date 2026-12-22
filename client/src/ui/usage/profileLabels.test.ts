import { expect, it } from "vitest";
import { emptyUsage } from "../../types";
import { accountHint, profileLabel } from "./profileLabels";
import { snapshot, type Query, type Fact } from "./report";

it("names an unresolved catalog member without exposing account identity or arbitrary sign-in strings", () => {
  const usage = emptyUsage();
  const member = { provider: "claude", label: "Work", id: "studio", machine: "Laptop", usage };
  const mark = { glyph: "W", emoji: "", color: "red" };
  Object.assign(usage.identity, { auth_method: "oauth_token", account_id: "private" });
  const pending = profileLabel(member, mark, false);
  expect(pending.name).toBe("Work");
  expect(pending.mark).toBeUndefined();
  expect(accountHint(pending)).toBe("Work\nClaude\nLaptop\nOAuth token");
  expect(profileLabel(member, mark, true).mark).toBe("W");
  member.label = "";
  usage.identity.auth_method = "api_key";
  expect(profileLabel(member, mark, false)).toMatchObject({ name: "studio", auth: "api_key" });
  Object.assign(usage.identity, { email: "person@example.test", auth_method: "private" });
  const known = profileLabel(member, mark, false);
  expect(known).toMatchObject({ name: "person@example.test", profile: "studio", mark: "W" });
  expect(JSON.stringify(known)).not.toContain("private");
});

it("keeps aliases, filters and totals separate across machines and genuinely unassigned facts", () => {
  const a = "one:123456789", b = "two:123456789";
  const facts: Fact[] = [a, b, ""].map((id, i) =>
    [0, "claude", "s", id, "", 3 - i, null, null, null, null, null]);
  const run = snapshot(facts, {
    session: new Map(), project: new Map(), machine: "A", machines: new Map([["two", "Laptop"]]),
    account: new Map([[a, { id: a, name: "Work", agent: "claude", slot: 1 }]]),
  });
  const q: Query = {
    time: [0, 1], interval: "hour", focus: -1, group: "account", color: "account", filters: {},
    page: 0, search: "", sort: "total", desc: true, facet: "account", find: "", selected: false,
    choices: [], offset: 0, unknown: "Unknown", unassigned: "Unassigned",
  };
  const original = run(q);
  expect(original.groups.map((g) => g.label.name)).toEqual(["Work", "Claude 1234567", "Unassigned"]);
  expect(original.groups[1].label.machine).toBe("Laptop");
  const renamed = run({ ...q, aliases: { [a]: "Studio" }, find: "studio", search: "work" });
  expect(renamed.total).toEqual(original.total);
  expect(renamed.limitSlots).toEqual([1]);
  expect(renamed.legend[0].label.name).toBe("Studio");
  expect(renamed.groups.map((g) => g.label.name)).toEqual(["Studio"]);
  expect(renamed.choices.map((l) => l.id)).toEqual([a]);
  expect(run({ ...q, filters: { account: [a] } }).total.total).toBe(3);
  expect(run(q).groups).toEqual(original.groups);
});
