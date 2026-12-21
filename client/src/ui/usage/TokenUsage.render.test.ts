// @vitest-environment happy-dom
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import { ViewMemory } from "../view-memory";
import { expect, it, vi } from "vitest";
import * as bridge from "../../bridge";
import { emptyAccounts } from "../../types";
import { project, type Query, type Result } from "./report";
import { analyticsProfile, menu, setMenu, page, setPage, showProfileUsage } from "../../store/ui";
import TokenUsage from "./TokenUsage";
import { range, revisit } from "./time";

const loads = vi.fn();
let withForecast = false;
let withMachines = false;
let profile = "a";
vi.mock("./data", () => ({
  loader: (callback: (result: Result, q: Query) => void) => ({
    load: async (times: number[]) => {
      loads(times);
      if (withForecast) {
        const now = Date.now();
        return {
          enabled: true,
          entries: 30,
          days: 30,
          since: times.length === 31 ? times[1] : 0,
          now,
          limits: [
            {
              group: "a",
              key: "a",
              revision: "v1",
              label: "Studio",
              agent: "codex",
              available: true,
              checked: now / 1000,
              windows: [{ label: "", minutes: 10080, used: 60, resets_at: now / 1000 + 4 * 86400 }],
            },
          ],
        };
      }
      return { enabled: true, salt: "test", days: 14, now: Date.now(), trimmed: 0 };
    },
    query: (q: Query) =>
      callback(
        project(
          withMachines ? [
            [q.time[0], "codex", "s", "", "", 100, 50, null, null, null, null, null, "alpha"],
            [q.time[1], "codex", "t", "a", "", 50, 25, null, null, null, null, null, "beta"],
          ] : (withForecast ? q.time.slice(0, -1) : [q.time[0]]).map((t) => [
            t,
            "codex",
            "s",
            profile,
            "gpt-6.3-astra",
            100,
            200,
            800,
            null,
            20,
            null,
          ]),
          {
            session: new Map(),
            project: new Map(),
            machine: "Example",
            machines: new Map([["alpha", "Studio"], ["beta", "Laptop"]]),
            account: withForecast ? new Map([["a", { id: "a", name: "Studio", slot: 0 }]]) : new Map(),
          },
          q,
        ),
        q,
      ),
    stop: () => {},
  }),
}));
it("groups the chart by computer, drills into one and restores the grouping on Back", async () => {
  withMachines = true;
  const root = document.createElement("div");
  document.body.append(root);
  const stop = render(() => createComponent(TokenUsage, {}), root);
  const modes = () => [...root.querySelectorAll<HTMLButtonElement>(".tu-chart-head > .tu-segment button")];
  const selected = () => modes().find((button) => button.getAttribute("aria-pressed") === "true")?.textContent;
  try {
    await vi.waitFor(() => expect(modes().map((button) => button.textContent)).toContain("Machines"));
    expect(root.querySelector<HTMLElement>(".tu-name[title*=profile]")?.textContent).toContain("Unassigned");
    modes().find((button) => button.textContent === "Machines")!.click();
    await vi.waitFor(() => expect(selected()).toBe("Machines"));
    const machines = () => [...root.querySelectorAll(".tu-keys .mach-label")].map((el) => el.textContent);
    expect(machines()).toEqual(["Studio", "Laptop"]);
    root.querySelector<HTMLButtonElement>(".tu-keys button")!.click();
    await vi.waitFor(() => expect(selected()).toBe("Categories"));
    expect(modes().map((button) => button.textContent)).not.toContain("Machines");
    expect(root.querySelector(".tu-legend h3")?.textContent).toBe("Token breakdown");
    root.querySelector<HTMLButtonElement>(".tu-back")!.click();
    await vi.waitFor(() => expect(selected()).toBe("Machines"));
    expect(machines()).toEqual(["Studio", "Laptop"]);
  } finally {
    stop();
    root.remove();
    withMachines = false;
  }
});
it("keeps projections out of totals, toggles locally and drills into a historical week", async () => {
  const inspect = vi.spyOn(bridge, "accountsView").mockResolvedValue(emptyAccounts());
  withForecast = true;
  const root = document.createElement("div");
  document.body.append(root);
  const stop = render(() => createComponent(TokenUsage, {}), root);
  const click = (selector: string) => root.querySelector<HTMLButtonElement>(selector)!.click();
  const bars = (count: number) => vi.waitFor(() => expect(root.querySelectorAll(".tu-bar")).toHaveLength(count));
  try {
    await bars(24);
    expect(root.querySelector(".tu-chart-head .tu-estimate")?.textContent).toContain("Next 24 hours");
    expect(root.querySelector(".tu-box + .tu-limits + .tu-box .tu-tabletop")?.textContent).toContain("Breakdown");
    click(".tu-period .tu-segment button:last-child");
    await bars(30);
    expect(root.querySelectorAll(".tu-bar.missing")).toHaveLength(1);
    const loaded = loads.mock.calls.length;
    const summary = root.querySelector(".tu-metric")?.textContent;
    expect(summary).toContain("33,000");
    expect(root.querySelectorAll(".tu-week").length).toBeGreaterThanOrEqual(5);
    expect(root.querySelectorAll(".tu-future")).toHaveLength(7);
    expect(root.querySelector(".tu-reset")).toBeTruthy();
    expect(root.querySelector(".tu-limits .tu-budget")?.textContent).toContain("10%");
    expect(root.querySelector(".tu-limits .tu-rate")?.textContent).toContain("Pace 20%");
    expect(root.querySelector(".tu-limits .tu-pager")).toBeNull();
    click(".tu-projection-toggle");
    expect(root.querySelectorAll(".tu-future")).toHaveLength(0);
    expect(root.querySelector(".tu-reset")).toBeNull();
    expect(root.querySelector(".tu-metric")?.textContent).toBe(summary);
    click(".tu-projection-toggle");
    expect(loads.mock.calls).toHaveLength(loaded);
    root.querySelectorAll<HTMLButtonElement>(".tu-week button")[1].click();
    await bars(7);
    expect(root.querySelector(".tu-limits")).toBeNull();
    expect(root.querySelector(".tu-estimate")).toBeNull();
    expect(root.querySelector(".tu-future")).toBeNull();
    click(".tu-back");
    await bars(30);
    expect(root.querySelectorAll(".tu-future")).toHaveLength(7);
    expect(inspect).not.toHaveBeenCalled();
    const jobs = loads.mock.calls.length;
    click('[aria-label="Refresh all account limits"]');
    await vi.waitFor(() => expect(root.querySelector(".tu-reset")).toBeNull());
    expect(inspect).toHaveBeenCalledExactlyOnceWith(true);
    expect(root.querySelector(".tu-limits")?.textContent).toContain("No recent limits");
    expect(root.querySelector(".tu-estimate")).toBeTruthy();
    expect(root.querySelector(".tu-metric")?.textContent).toBe(summary);
    expect(loads.mock.calls).toHaveLength(jobs);
  } finally {
    stop();
    root.remove();
    inspect.mockRestore();
    withForecast = false;
  }
});
it("switches short calendar reports locally, names each day and restores the selected hour", async () => {
  const root = document.createElement("div");
  document.body.append(root);
  const stop = render(() => createComponent(TokenUsage, {}), root);
  const click = (selector: string) => document.querySelector<HTMLButtonElement>(selector)!.click();
  const bars = (count: number) => vi.waitFor(() => expect(root.querySelectorAll(".tu-bar")).toHaveLength(count));
  const edit = (name: string, value: string) => {
    const input = document.querySelector<HTMLInputElement>("#usage-" + name)!;
    input.value = value;
    input.dispatchEvent(new Event("input", { bubbles: true }));
  };
  try {
    await bars(24);
    expect(root.querySelector(".tu-interval")).toBeNull();
    click(".tu-date");
    edit("from", "2024-12-14");
    edit("until", "2024-12-15");
    click(".archive-pop-quick .tu-segment button:last-child");
    click(".archive-pop-actions .primary");
    await bars(48);
    const loaded = loads.mock.calls.length;
    expect(loads.mock.calls.at(-1)![0]).toHaveLength(49);
    expect(root.querySelector(".tu-interval [aria-pressed=true]")?.textContent).toBe("By hour");
    expect([...root.querySelectorAll(".tu-day-band")].map((e) => e.textContent)).toEqual(["14 Dec", "15 Dec"]);
    expect(root.querySelector(".tu-metric:last-child")?.textContent).toContain("Peak hour, 14 Dec");
    const selected = ".tu-bar:nth-child(27)";
    expect(root.querySelector(selected)?.getAttribute("aria-label")).toContain("15 Dec 02:00 UTC");
    click(selected);
    await vi.waitFor(() => expect(root.textContent).toContain("Selected hour, 15 Dec"));
    expect(root.querySelector(".tu-strip")?.textContent).toContain("15 Dec 02:00–03:00");
    click(".tu-interval button:last-child");
    await bars(2);
    expect(root.querySelector(".tu-day-band")).toBeNull();
    expect(root.textContent).toContain("Peak day");
    expect(root.querySelector(".tu-bar[aria-pressed=true]")).toBeNull();
    click(".tu-back");
    await bars(48);
    expect(root.querySelector(selected)?.getAttribute("aria-pressed")).toBe("true");
    expect(loads.mock.calls).toHaveLength(loaded);
    click(".tu-interval button:last-child");
    await bars(2);
    click(".tu-bar:last-child");
    await bars(24);
    expect(root.querySelector(".tu-interval [aria-pressed=true]")?.textContent).toBe("By hour");
    click(".tu-interval button:last-child");
    await bars(1);
    click(".tu-bar");
    await bars(24);
    click(".tu-period .tu-segment button:nth-child(4)");
    await bars(7);
    expect(root.querySelector(".tu-interval")).toBeNull();
    click(".tu-series");
    click('[aria-label="Reset filters"]');
    await vi.waitFor(() => expect(root.querySelector(".tu-strip")?.textContent).toBe(""));
    await bars(7);
  } finally {
    stop();
    root.remove();
  }
});
it("keeps the opener or active tab focused, shows counts, and stages only explicit filter picks", async () => {
  const root = document.createElement("div");
  document.body.append(root);
  const stop = render(() => createComponent(TokenUsage, {}), root);
  const button = (selector: string) => document.querySelector<HTMLButtonElement>(selector)!;
  const click = (selector: string) => {
    const el = button(selector);
    el.focus();
    el.click();
    return el;
  };
  const escape = () => window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
  try {
    const card = root.querySelector(".tu-initial");
    expect(card?.getAttribute("aria-busy")).toBe("true");
    expect(root.textContent).not.toContain("Loading…");
    await vi.waitFor(() => expect(root.querySelectorAll(".tu-bar").length).toBe(24));
    expect(root.querySelector(".tu-box")).toBe(card);
    expect(card?.classList.contains("tu-initial")).toBe(false);
    expect(root.querySelector("h2")?.textContent).toBe("Analytics");
    expect(root.querySelector(".tu-back")).toBeNull();
    click(".tu-period [aria-pressed=true]");
    expect(root.querySelector(".tu-back")).toBeNull();
    expect(button(".tu-accounts").textContent).toBe("All accounts");
    const date = click(".tu-date");
    expect(document.querySelector('input[type="date"]')).toBeNull();
    expect(document.querySelector(".range-days")).toBeTruthy();
    expect(document.activeElement).toBe(date);
    escape();
    expect(document.activeElement).toBe(date);
    const trigger = click(".tu-accounts");
    expect(document.activeElement).toBe(trigger);
    const models = click(".tu-picker nav button:nth-child(6)");
    await vi.waitFor(() => expect(document.querySelector(".tu-choices")?.textContent).toContain("gpt-6.3-astra"));
    expect(document.activeElement).toBe(models);
    expect(document.querySelector(".tu-options .tu-count")?.textContent).toBe("0");
    click(".tu-choices input");
    expect(document.querySelector(".tu-options .tu-count")?.textContent).toBe("1");
    expect(root.querySelector(".tu-strip")?.textContent).toBe("");
    click(".tu-picker .primary");
    expect(root.querySelector(".tu-strip")?.textContent).toContain("gpt-6.3-astra");
    expect(document.activeElement).toBe(trigger);
  } finally {
    stop();
    root.remove();
  }
});
it("keeps computer and daily range popovers off the search field", async () => {
  const root = document.createElement("div");
  document.body.append(root);
  const stop = render(() => createComponent(TokenUsage, {}), root);
  const click = (selector: string) => {
    const el = root.querySelector<HTMLButtonElement>(selector)!;
    el.focus();
    el.click();
    return el;
  };
  try {
    const button = click(".tu-scope");
    expect(document.querySelectorAll(".tu-sources button")).toHaveLength(2);
    expect(document.activeElement).toBe(button);
    document.querySelectorAll<HTMLButtonElement>(".tu-sources button")[1].click();
    expect(button.textContent).toContain("All configured computers");
    click(".tu-nav .tu-segment button:nth-child(2)");
    expect(root.querySelector(".tu-heading")?.textContent).toContain("Daily agent work");
    const date = click(".tu-date");
    expect(document.querySelector("#daily-analytics-from")).toBeTruthy();
    expect(document.activeElement).toBe(date);
    window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
    click(".tu-nav .tu-segment button:nth-child(3)");
    expect(root.querySelector(".tu-heading")?.textContent).toContain("Reliability");
    click(".tu-nav .tu-segment button:nth-child(4)");
    expect(root.querySelector(".tu-heading")?.textContent).toContain("Voice");
  } finally {
    stop();
    root.remove();
  }
});
it("applies a profile for one visit and returns to Accounts", async () => {
  setPage("accounts");
  showProfileUsage({ id: "p", provider: "codex", label: "Example", machine: "local" });
  expect(page()).toBe("analytics");
  const root = document.createElement("div");
  document.body.append(root);
  const stop = render(() => createComponent(TokenUsage, { profile: analyticsProfile() }), root);
  try {
    await vi.waitFor(() => expect(root.querySelector(".tu-strip")?.textContent).toContain("Example"));
    const back = () => root.querySelector<HTMLButtonElement>(".tu-back")!;
    expect(back().textContent).toBe("Back to Accounts");
    root.querySelector<HTMLButtonElement>(".tu-period .tu-segment button:nth-child(2)")!.click();
    expect(back().textContent).toBe("Previous view");
    expect(back().title).toContain("filters");
    back().click();
    expect(page()).toBe("analytics");
    expect(root.querySelector(".tu-period [aria-pressed=true]")?.textContent).toBe("24 hours");
    expect(back().textContent).toBe("Back to Accounts");
    back().click();
    expect(page()).toBe("accounts");
    setPage("analytics");
    expect(analyticsProfile()).toBeUndefined();
  } finally {
    stop();
    root.remove();
    setPage("sessions");
  }
});

it("restores only the applied report, independently of profile links and unfinished calendar edits", async () => {
  const root = document.body.appendChild(document.createElement("div"));
  const memory = new Map<symbol, unknown>();
  const open = (direct = false) => render(() => createComponent(ViewMemory.Provider, {
    value: memory,
    get children() { return createComponent(TokenUsage, { profile: direct
      ? { id: "p", provider: "codex", label: "Example", machine: "local" } : undefined }); },
  }), root);
  const click = (selector: string) => document.querySelector<HTMLButtonElement>(selector)!.click();
  const bars = (count: number) => vi.waitFor(() => expect(root.querySelectorAll(".tu-bar")).toHaveLength(count));
  let stop = open();
  try {
    await bars(24);
    click(".tu-period .tu-segment button:nth-child(4)");
    await bars(7);
    click(".tu-accounts");
    click(".tu-picker nav button:nth-child(6)");
    await vi.waitFor(() => expect(document.querySelector(".tu-choices")?.textContent).toContain("gpt-6.3-astra"));
    click(".tu-choices input");
    click(".tu-picker .primary");
    click(".tu-date");
    const from = document.querySelector<HTMLInputElement>("#usage-from")!;
    from.value = "2024-12-14";
    from.dispatchEvent(new Event("input", { bubbles: true }));
    stop();
    stop = open(true);
    await vi.waitFor(() => expect(root.querySelector(".tu-strip")?.textContent).toContain("Example"));
    expect(root.querySelector(".tu-period [aria-pressed=true]")?.textContent).toBe("24 hours");
    stop();
    stop = open();
    await bars(7);
    expect(root.querySelector(".tu-strip")?.textContent).toContain("gpt-6.3-astra");
    expect(root.querySelector(".tu-period [aria-pressed=true]")?.textContent).toBe("7 days");
    expect(document.querySelector("#usage-from")).toBeNull();
    expect(root.querySelector(".tu-strip")?.textContent).not.toContain("Example");
  } finally { stop(); root.remove(); }
});

it("recomputes relative periods and keeps custom bounds across midnight", () => {
  const yesterday = range("week", Date.parse("2026-12-15T23:59:00Z"), true);
  const now = Date.parse("2026-12-16T00:01:00Z");
  expect(revisit(yesterday, now)).toEqual({ period: "week", from: "2026-12-10", until: "2026-12-16", utc: true, now });
  const calendar = { ...yesterday, period: "custom" as const };
  expect(revisit(calendar, now)).toEqual({ ...calendar, now });
});

it("renames a profile from the account legend and resets it from the table after reopening", async () => {
  profile = "local:" + "c".repeat(64);
  const root = document.createElement("div");
  document.body.append(root);
  const mount = () => render(() => createComponent(TokenUsage, {}), root);
  let stop = mount();
  const name = () => root.querySelector(".tu-keys .tu-name");
  const open = (el: Element) => {
    el.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true }));
    const item = menu()!.items[0];
    setMenu(undefined);
    if (!("action" in item)) throw Error("missing profile action");
    expect(item.label).toBe("Set display name…");
    item.action!();
  };
  try {
    await vi.waitFor(() => expect(root.querySelector("tbody .tu-name")?.textContent).toBe("Codex ccccccc"));
    const modes = [...root.querySelectorAll<HTMLButtonElement>(".tu-chart-head > .tu-segment button")];
    modes.find((b) => b.textContent === "Accounts")!.click();
    await vi.waitFor(() => expect(name()?.textContent).toBe("Codex ccccccc"));
    open(name()!);
    const input = root.querySelector<HTMLInputElement>("dialog input")!;
    input.value = "Studio";
    root.querySelector<HTMLButtonElement>('dialog button[type="submit"]')!.click();
    await vi.waitFor(() => expect(name()?.textContent).toBe("Studio"));
    expect(name()?.getAttribute("title")).toContain("Codex ccccccc");
    stop();
    stop = mount();
    await vi.waitFor(() => expect(root.querySelector("tbody .tu-name")?.textContent).toBe("Studio"));
    open(root.querySelector("tbody tr")!);
    root.querySelector<HTMLButtonElement>("dialog .dlg-foot button")!.click();
    await vi.waitFor(() => expect(root.querySelector("tbody .tu-name")?.textContent).toBe("Codex ccccccc"));
  } finally {
    stop();
    setMenu(undefined);
    root.remove();
    profile = "a";
  }
});
