// @vitest-environment happy-dom
import { afterEach, describe, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import { ViewMemory } from "../view-memory";
import * as accounts from "../../store/accounts";
import * as dashboard from "../../store/dashboard";
import { NOW, machineMeta, projected, rowOut, usageOf } from "../../store/testing";
import { applyBatch } from "../../store/catalog";
import { restoreSettings, setSetting } from "../../store/settings";
import { emptyAccounts, emptyBatch, type Account, type ProjectedWindow, type ViewRow } from "../../types";
import { resumeIndex, type FeedPosition } from "./overview-return";
import { OverviewScreen } from "./Overview";

vi.mock("../../store/latest", async (original) => ({
  ...await original<object>(), useNow: () => () => 1_793_000_000,
}));
let dispose: (() => void) | undefined;
afterEach(() => {
  dispose?.(); dispose = undefined; document.body.replaceChildren(); vi.restoreAllMocks();
  applyBatch({ ...emptyBatch(), replaces: [{ computer: "", rows: [] }] }); restoreSettings();
});

describe("Overview Main only catalog parents", () => {
  const machine = "11111111-1111-4111-8111-111111111111";
  const parentId = "00000000-0000-4000-8000-000000000001";

  it.each([
    ["idle", { status: "ready", phase: "idle" }, false],
    ["usage-limited", { status: "error", phase: "error", summary: "Weekly usage limit reached", needs_attention: false }, false],
    ["archived", { status: "archived", state: "archived", archive_id: "synthetic-archive" }, true],
    ["missing", undefined, true],
  ] as const)("filters a child with a %s parent, and leaves With sub-sessions unchanged", async (_, parent, shown) => {
    await setSetting("client/overviewSubSessions", false, { persist: false });
    const child = rowOut("", 2, { title: "Synthetic child", status: "working", parent: {
      machine, session_id: parentId, conversation_id: "parent-conversation", run_id: "parent-run", name: "claude/sample-project/t1", state: "live",
    } });
    const rows = parent ? [rowOut("", 1, { session_id: parentId, needs_attention: false, ...parent } as Partial<ViewRow>), child] : [child];
    applyBatch({ ...emptyBatch(), computers: [{ computer: "", status: "live", attempt: 0 }],
      machines: [{ computer: "", machine: machineMeta("workstation", {}, { machine_id: machine }) }],
      replaces: [{ computer: "", rows }] });
    vi.spyOn(accounts, "accountsPage").mockReturnValue(emptyAccounts());
    const host = document.createElement("div"); document.body.append(host);
    dispose = render(() => createComponent(OverviewScreen, {}), host);
    expect(host.querySelectorAll(".ov-cell")).toHaveLength(shown ? 1 : 0);
    expect(host.querySelector(".ov-cell")?.textContent ?? "").not.toContain("Weekly usage limit reached");
    const toggle = [...host.querySelectorAll("button")].find((b) => b.textContent?.startsWith("With sub-sessions"))!;
    toggle.click();
    await Promise.resolve();
    expect(toggle.getAttribute("aria-pressed")).toBe("true");
    expect(host.querySelectorAll(".ov-cell")).toHaveLength(1);
    expect(host.querySelector(".ov-cell")?.textContent).toContain("Synthetic child");
  });
});

function show(windows: ProjectedWindow[]) {
  const account: Account = { key: "fixture", label: "Work", provider: "claude", installed: true, machines: [], members: [],
    usage: usageOf({ windows }), permission: { source: "Default" }, identity_lines: [], identity_note: null };
  vi.spyOn(accounts, "accountsPage").mockReturnValue({ ...emptyAccounts(), snapshot: true, overview: [account] });
  const host = document.createElement("div"); document.body.append(host);
  dispose = render(() => createComponent(OverviewScreen, {}), host);
  return host.querySelector(".ov-acard")?.textContent;
}

it("omits retired Antigravity account cards", () => {
  const account: Account = { key: "agy", label: "Google Antigravity", provider: "agy", installed: true, machines: [], members: [],
    usage: usageOf({ provider: "agy" }), permission: { source: "" }, identity_lines: [], identity_note: null };
  vi.spyOn(accounts, "accountsPage").mockReturnValue({ ...emptyAccounts(), snapshot: true, accounts: [account], overview: [account] });
  const host = document.createElement("div"); document.body.append(host);
  dispose = render(() => createComponent(OverviewScreen, {}), host);
  expect(host.querySelector(".ov-acard")).toBeNull();
  expect(host.textContent).not.toContain("Google Antigravity");
});

describe("dashboard account reset countdowns", () => {
  it.each([0, 34, 100])("shows the reset time at %s percent used", (used) => {
    expect(show([projected({ used, resets_at: NOW + 7200 })])).toContain(`5h ${used}% (2h 0m)`);
  });

  it("shows each displayed limit's own reset and does not invent an unknown reset", () => {
    const text = show([projected({ used: 34, resets_at: NOW + 7200 }), projected({ id: "week", minutes: 10080, used: 12, resets_at: null })]);
    expect(text).toContain("5h 34% (2h 0m)");
    expect(text).toContain("7d 12% (reset unknown)");
  });

  it("asks for refreshed usage once a window expires", () => {
    const text = show([projected({ used: 34, resets_at: NOW - 60 })]);
    expect(text).toContain("5h refresh");
    expect(text).not.toContain("2h 0m");
  });
});

describe("dashboard DeepSeek API-key balance", () => {
  it("shows the Total as a symbol amount and names it in full on hover", () => {
    const usage = usageOf({ provider: "dsh", status: "configured", balances: [
      { kind: "Total", balance: "6.20", currency: "USD" }, { kind: "Topped up", balance: "6.20", currency: "USD" }, { kind: "Granted", balance: "0.00", currency: "USD" }] });
    const account: Account = { key: "dsh", label: "DeepSeek API", provider: "dsh", installed: true, machines: [], members: [],
      usage, permission: { source: "Default" }, identity_lines: [], identity_note: null };
    vi.spyOn(accounts, "accountsPage").mockReturnValue({ ...emptyAccounts(), snapshot: true, overview: [account] });
    const host = document.createElement("div"); document.body.append(host);
    dispose = render(() => createComponent(OverviewScreen, {}), host);
    const summary = host.querySelector(".ov-acard .um-summary");
    expect(summary?.querySelector("[aria-hidden='true']")?.textContent).toBe("$6.20");
    expect(summary?.getAttribute("title")).toBe("Balance: 6.20 USD\nTopped up: 6.20 USD\nGranted: 0.00 USD");
    expect(summary?.textContent).not.toContain("Total");
  });
});

function mount(rows: ReturnType<typeof rowOut>[], overview: Account[] = [], hosts = [""], memory = new Map<symbol, unknown>()) {
  const host = document.createElement("div");
  document.body.append(host);
  vi.spyOn(accounts, "accountsPage").mockReturnValue({ ...emptyAccounts(), snapshot: true, overview });
  applyBatch({ ...emptyBatch(), computers: hosts.map(computer => ({ computer, status: "live", attempt: 0 })),
    machines: hosts.map(computer => ({ computer, machine: machineMeta(computer || "workstation") })),
    replaces: hosts.map(computer => ({ computer, rows: rows.filter(s => s.computer === computer) })) });
  dispose = render(() => createComponent(ViewMemory.Provider, {
    value: memory, get children() { return createComponent(OverviewScreen, {}); },
  }), host);
  return host;
}

it("retains keyed buttons through progress and cross-group moves and animates the very first insertion", async () => {
  const host = mount([1, 2].map(n => rowOut("", n, { status: "working", title: "Work " + n })));
  const list = () => [...host.querySelectorAll<HTMLButtonElement>(".ov-live .ov-cell")];
  const [two, one] = list();
  const animate = vi.fn(() => ({ cancel: vi.fn() }));
  const previous = Object.getOwnPropertyDescriptor(Element.prototype, "animate");
  Object.defineProperty(Element.prototype, "animate", { configurable: true, value: animate });
  try {
    one.focus();
    applyBatch({ ...emptyBatch(), upserts: [rowOut("", 1, { status: "working", title: "Work 1", summary: "New progress", updated_at: NOW + 100 })] });
    await Promise.resolve();
    expect(list()[0]).toBe(two);
    expect(list()[1]).toBe(one);
    expect(one.textContent).toContain("New progress");
    expect(animate).not.toHaveBeenCalled();
    applyBatch({ ...emptyBatch(), upserts: [rowOut("", 3, { status: "working" })] });
    await Promise.resolve();
    expect(list()[1]).toBe(one);
    expect(animate).toHaveBeenCalled();
    applyBatch({ ...emptyBatch(), upserts: [rowOut("", 1, { status: "attention", phase: "approval", needs_attention: true, needs_action: true })] });
    await Promise.resolve();
    expect(list()[0]).toBe(one);
    expect(document.activeElement).toBe(one);
    expect(one.textContent).toContain("Approval");
  } finally {
    if (previous) Object.defineProperty(Element.prototype, "animate", previous);
    else Reflect.deleteProperty(Element.prototype, "animate");
  }
});

it("keeps a machine card in place across stale readings, recovery and a dashboard refresh", () => {
  const refresh = vi.spyOn(dashboard, "refreshDashboard").mockResolvedValue();
  const host = mount([]);
  const card = host.querySelector<HTMLButtonElement>(".ov-mcard")!;
  const sample = (age: number) => applyBatch({ ...emptyBatch(), machines: [{
    computer: "", machine: machineMeta("workstation", { dashboard_interval_ms: 2000, sampled_at: NOW - age }),
  }] });
  const meter = card.querySelector<HTMLElement>(".ov-metric")!;
  expect(meter.title).toMatch(/Last sample .*\d\d:\d\d:\d\d/);
  sample(12);
  expect(card.querySelector(".ov-late")?.textContent).toBe("Stale");
  expect(meter.dataset.level).toBe("unknown");
  const button = host.querySelector<HTMLButtonElement>('.ov-top [aria-label="Refresh dashboard"]')!;
  expect(button.textContent?.trim()).toBe("");
  expect(button.querySelector("svg")).not.toBeNull();
  expect(button.dataset.tip).toContain("Refresh machines, sessions and account limits");
  button.click();
  expect(refresh).toHaveBeenCalledOnce();
  sample(0);
  expect(host.querySelector(".ov-mcard")).toBe(card);
  expect(card.querySelector(".ov-late")).toBeNull();
  expect(meter.dataset.level).toBe("normal");
});

it("shows new percentages synchronously and keeps the same bar for the CSS transition", () => {
  const host = mount([]);
  const metric = host.querySelector(".ov-metric")!;
  const bar = metric.querySelector<HTMLElement>(".ov-track i")!;
  expect(metric.querySelector("b")?.textContent).toBe("12%");
  applyBatch({ ...emptyBatch(), machines: [{ computer: "", machine: machineMeta("workstation", { cpu_percent: 91 }) }] });
  expect(metric.querySelector("b")?.textContent).toBe("91%");
  expect(metric.querySelector(".ov-track i")).toBe(bar);
  expect(bar.style.transform).toBe("scaleX(0.91)");
  applyBatch({ ...emptyBatch(), machines: [{ computer: "", machine: machineMeta("workstation", { cpu_percent: null }) }] });
  expect(metric.querySelector("b")?.textContent).toBe("—");
  expect(metric.querySelector(".ov-track")).toBeNull();
});

it("bounds all three previews and pages through machines without moving the session list", () => {
  const rows = Array.from({ length: 500 }, (_, i) => rowOut("", i, i < 10
    ? { status: "attention", phase: "input", needs_attention: true, needs_action: true }
    : { status: i < 100 ? "scheduled" : "working" }));
  const host = mount(rows, [], ["", "alpha", "beta", "gamma", "delta", "omega"]);
  expect(host.querySelectorAll(".ov-live .ov-cell")).toHaveLength(4 + 6 + 3);
  const first = host.querySelector(".ov-cell");
  expect(host.querySelectorAll(".ov-mcard")).toHaveLength(3);
  host.querySelector<HTMLButtonElement>('.ov-top [aria-label="Next"]')!.click();
  expect(host.querySelectorAll(".ov-mcard")).toHaveLength(3);
  expect(host.querySelector(".ov-mgrid")?.textContent).toContain("omega");
  expect(host.querySelector(".ov-cell")).toBe(first);
  host.querySelector<HTMLButtonElement>('.ov-top [aria-expanded]')!.click();
  expect(host.querySelector(".ov-top [aria-expanded]")?.getAttribute("aria-expanded")).toBe("false");
});

it("distinguishes accounts with the same name by their leading agent mark in both lists and details", () => {
  const host = mount([], ["codex", "dsh"].map(provider => ({
    key: provider, label: "Work", provider, installed: true, machines: [], members: [],
    permission: { source: "" }, identity_lines: [], identity_note: null, usage: usageOf({ provider }),
  })));
  const check = (scope: string) => {
    for (const [key, name] of [["codex", "Codex"], ["dsh", "DeepSeek"]]) {
      const identity = host.querySelector(`${scope} [data-key="${key}"] .ov-identity`)!;
      expect(identity.firstElementChild?.matches(`.agent-tile[title="${name}"]`)).toBe(true);
      expect(identity.querySelector(".sr-only")?.textContent).toBe(name);
      expect(identity.querySelector("b")?.textContent).toBe("Work");
    }
  };
  check(".ov-preview");
  host.querySelector<HTMLButtonElement>(".ov-limits .ov-heading .su-link")!.click();
  check(".ov-directory");
  host.querySelector<HTMLButtonElement>(".ov-filters .tu-accounts")!.click();
  expect([...host.querySelectorAll(".ov-picker .agent-tile")].map(tile => tile.getAttribute("title"))).toEqual(["Codex", "DeepSeek"]);
  host.querySelector<HTMLButtonElement>(".ov-picker .primary")!.click();
  host.querySelector<HTMLButtonElement>('.ov-directory [data-key="dsh"]')!.click();
  expect(host.querySelector(".dlg-head .agent-tile")?.getAttribute("title")).toBe("DeepSeek");
});

it("shares sorting across both limit views and resets the page on an order change", () => {
  const overview: Account[] = Array.from({ length: 24 }, (_, i) => ({
    key: "account-" + i, label: "Work " + i, provider: "codex", installed: true, machines: [], members: [],
    permission: { source: "" }, identity_lines: [], identity_note: null,
    usage: usageOf({ windows: [projected({ used: i === 17 ? 100 : 10, resets_at: null })] }),
  }));
  const host = mount([], overview);
  const labels = () => [...host.querySelectorAll(".ov-preview .ov-acard b")].map(b => b.textContent);
  const first = labels();
  expect(first).toHaveLength(12);
  expect(first[0]).toBe("Work 17");
  host.querySelector<HTMLButtonElement>('.ov-pages [aria-label="Next"]')!.click();
  expect(new Set(first.concat(labels())).size).toBe(24);
  host.querySelector<HTMLButtonElement>(".ov-preview .ov-sort button:nth-child(2)")!.click();
  expect(labels()[0]).toBe("Work 0");
  host.querySelector<HTMLButtonElement>(".ov-heading .tu-coverage")!.click();
  expect(host.querySelectorAll(".ov-directory .ov-acard")).toHaveLength(1);
  expect(host.querySelector(".ov-directory .ov-acard b")?.textContent).toBe("Work 17");
  expect(host.querySelector(".ov-directory .ov-sort [aria-pressed=true]")?.textContent).toContain("Name");
});

it("remembers machine visibility and the page containing the first account in a sorted view", () => {
  const memory = new Map<symbol, unknown>();
  const rows: Account[] = Array.from({ length: 28 }, (_, i) => ({
    key: "account-" + i, label: "Work " + i, provider: "codex", installed: true, machines: [], members: [],
    permission: { source: "" }, identity_lines: [], identity_note: null, usage: usageOf({}),
  }));
  let host = mount([], rows, [""], memory);
  const click = (selector: string) => host.querySelector<HTMLButtonElement>(selector)!.click();
  click(".ov-top [aria-expanded]");
  click(".ov-preview .ov-sort button:nth-child(2)");
  click('.ov-pages [aria-label="Next"]');
  const first = host.querySelector<HTMLElement>(".ov-acard")!.dataset.key;
  dispose!();
  host.remove();
  host = mount([], rows.slice(1), [""], memory);
  expect(host.querySelector(".ov-top [aria-expanded]")?.getAttribute("aria-expanded")).toBe("false");
  expect(host.querySelector(".ov-sort [aria-pressed=true]")?.textContent).toContain("Name");
  expect([...host.querySelectorAll<HTMLElement>(".ov-acard")].map(el => el.dataset.key)).toContain(first);
  click(".ov-preview .ov-sort button:nth-child(2)");
  expect(host.querySelector(".ov-pages button")?.hasAttribute("disabled")).toBe(true);
});

it("resumes a moved session by key, then its successor, then the nearest remaining row", () => {
  const cursor: FeedPosition = { group: 0, expanded: false, id: "a", next: "b", delta: 5, index: 24 };
  const lookup = (...keys: string[]) => resumeIndex(keys.map(key => ({ key })), cursor);
  expect(lookup("b", "c", "a")).toBe(2);
  expect(lookup("c", "b", "d")).toBe(1);
  expect(lookup("c")).toBe(0);
  expect(lookup()).toBe(-1);
});
