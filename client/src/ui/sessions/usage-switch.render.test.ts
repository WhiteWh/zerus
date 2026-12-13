// @vitest-environment happy-dom
import { afterEach, expect, it, vi } from "vitest";
import { createComponent, createSignal } from "solid-js";
import { render } from "solid-js/web";
import { emptyUsage, type Usage } from "../../types";
import { NOW, projected, usageOf } from "../../store/testing";
import { sessionUsage } from "../../store/sessionUsage";
import { AccountUsageChip } from "./UsageChips";
import type { Session } from "./types";

const bridge = vi.hoisted(() => ({ read: vi.fn(), changed: () => {} }));
vi.mock("../../bridge", async original => ({
  ...await original<object>(),
  sessionUsage: bridge.read,
  onSessionUsage: (changed: () => void) => { bridge.changed = changed; return () => {}; },
}));
vi.mock("../../store/latest", async original => ({ ...await original<object>(), useNow: () => () => NOW }));
vi.mock("../../store/catalog", async original => ({ ...await original<object>(), computerOffline: () => false }));

const tick = async () => { await Promise.resolve(); await Promise.resolve(); };
const session = (run: string, extra: Partial<Session> = {}) => ({
  name: "codex/project/" + run, runId: run, computer: "", tracked: true, agent: "codex", cmd: "codex",
  accountId: "work", accountHome: "/profiles/work", accountProvider: "codex", accountReported: true, ...extra,
} as Session);
const sample = (used: number, extra: Partial<Usage> = {}) => usageOf({
  provider: "codex", id: "work", label: "Profile label", checked_at: NOW - 10,
  windows: [projected({ minutes: 10080, used })], ...extra,
});
let dispose: (() => void) | undefined;
afterEach(() => {
  dispose?.();
  document.body.replaceChildren();
  bridge.read.mockReset();
});

async function show() {
  const [selected, select] = createSignal(session("first"));
  const host = document.body.appendChild(document.createElement("div"));
  bridge.read.mockResolvedValueOnce(sample(9));
  dispose = render(() => createComponent(AccountUsageChip, { get session() { return selected(); } }), host);
  await tick();
  return { host, select };
}

it("keeps a single weekly rail, badge and refresh icon through a second session's cold read", async () => {
  const { host, select } = await show();
  const badge = host.querySelector(".agent-badge"), rail = host.querySelector(".um-bar");
  const refresh = host.querySelector(".usage-refresh svg");
  expect(badge).toBeTruthy();
  expect(rail).toBeTruthy();
  expect(refresh).toBeTruthy();
  const check = (used: number) => {
    expect(host.querySelector(".agent-badge")).toBe(badge);
    expect(host.querySelectorAll(".um-window")).toHaveLength(1);
    expect(host.querySelector(".um-bar")).toBe(rail);
    expect(host.querySelector(".usage-refresh svg")).toBe(refresh);
    expect(host.querySelector(".um-skeleton")).toBeNull();
    expect(host.textContent).toContain(`7d ${used}%`);
  };
  check(9);
  bridge.read.mockResolvedValueOnce({ ...emptyUsage(), refreshing: true });
  select(session("second"));
  check(9);
  await tick();
  check(9);
  expect(sessionUsage().windows).toHaveLength(0);
  expect(host.querySelector(".account-usage")!.getAttribute("aria-label")).not.toContain("Profile label");
  bridge.read.mockResolvedValueOnce(sample(10));
  bridge.changed();
  await tick();
  check(10);
  expect(bridge.read.mock.calls.map(([target, force]) => [target.run_id, force])).toEqual([
    ["first", false], ["second", false], ["second", false],
  ]);
});

it("keeps separate profiles and never files an overtaken reply for the current meter", async () => {
  const { host, select } = await show();
  let resolve!: (value: Usage) => void;
  bridge.read.mockReturnValueOnce(new Promise<Usage>(r => { resolve = r; }));
  select(session("second"));
  bridge.read.mockResolvedValueOnce(sample(42, { id: "other" }));
  select(session("other", { accountId: "other" }));
  expect(host.textContent).not.toContain("7d 9%");
  expect(host.querySelectorAll(".um-skeleton")).toHaveLength(1);
  await tick();
  expect(host.textContent).toContain("7d 42%");
  resolve(sample(75));
  await tick();
  expect(host.textContent).toContain("7d 42%");
  bridge.read.mockResolvedValueOnce({ ...emptyUsage(), status: "unavailable" });
  select(session("third"));
  expect(host.textContent).toContain("7d 9%");
  await tick();
  expect(host.textContent).not.toContain("7d 9%");
  expect(host.textContent).toContain("limits n/a");
});
