// @vitest-environment happy-dom
import { afterEach, expect, it, vi } from "vitest";
import { createComponent, createSignal } from "solid-js";
import { render } from "solid-js/web";
import { usageOf, projected, NOW } from "../../store/testing";
import { chooseDropdown } from "../../perf/dropdown";
import type { Usage } from "../../types";
import type { Session } from "./types";
import { AccountUsageChip } from "./UsageChips";
import { planScope, withPlanChoice } from "./session-plan-keys";

const [usage, setUsage] = createSignal<Usage>(usageOf({}));
const [now, setNow] = createSignal(NOW);
const [choice, setChoice] = createSignal("");
const follow = vi.fn();
vi.mock("../../store/sessionUsage", () => ({
  footerUsage: () => usage(), followSessionUsage: (...args: unknown[]) => follow(...args),
  startSessionUsage: vi.fn(), stopSessionUsage: vi.fn(), refreshSessionUsage: vi.fn(),
}));
vi.mock("../../store/settings", async original => ({
  ...await original<object>(), settingsLoaded: () => true,
  text: (name: string) => name === "sessions/openCodePlanKeys" ? choice() : "rails",
  setSetting: (name: string, value: string) => { if (name === "sessions/openCodePlanKeys") setChoice(value); },
}));
vi.mock("../../store/latest", async original => ({ ...await original<object>(), useNow: () => now }));
vi.mock("../../store/catalog", async original => ({ ...await original<object>(), computerOffline: () => false }));
vi.mock("./SessionCard", () => ({ AgentBadge: () => "" }));

let dispose: (() => void) | undefined;
afterEach(() => {
  dispose?.();
  document.body.replaceChildren();
  follow.mockClear();
  setChoice("");
  setNow(NOW);
});
function show(sample: Usage, cmd = sample.provider) {
  setUsage(sample);
  const host = document.body.appendChild(document.createElement("div"));
  const session = { tracked: true, computer: "", name: "test", runId: "run", agent: cmd, cmd, conversationId: "ses_fixture" } as Session;
  dispose = render(() => createComponent(AccountUsageChip, { session }), host);
  return host;
}

it("keeps the real footer meters visible with the sample age and cooldown", () => {
  const sample = usageOf({ status: "rate_limited", checked_at: NOW - 120, retry_at: NOW + 100, windows: [projected({ used: 42 })] });
  const host = show(sample);
  expect(host.textContent).toContain("5h 42%");
  expect(host.textContent).toContain("Limits 2 min ago, rate limited. Retry in 100 s");
  const refresh = host.querySelector<HTMLButtonElement>(".usage-refresh")!;
  expect(refresh.disabled).toBe(true);
  setNow(NOW + 100);
  expect(refresh.disabled).toBe(false);
  setUsage({ ...sample, status: "ok", retry_at: null });
  expect(host.textContent).not.toContain("rate limited");
});

const sample = usageOf({ provider: "opencode", plan_keys: [
  { id: "legacy", label: "Work", opencode: true }, { id: "aaaa22223333", label: "Study", opencode: false },
] });

it("chooses a key with the themed menu, preserves a removed choice and can return to default", () => {
  const host = show(sample);
  const menu = host.querySelector<HTMLButtonElement>(".usage-plan-key.dropdown-trigger")!;
  expect(menu.getAttribute("aria-label")).toBe("Plan limits for this session");
  expect(menu.textContent).toBe("Default (Work)");
  chooseDropdown(menu, "aaaa22223333");
  expect(menu.textContent).toBe("Study");
  expect(document.activeElement).toBe(menu);
  expect(choice()).toBe(withPlanChoice("", planScope("", "ses_fixture"), "aaaa22223333"));
  expect(follow).toHaveBeenLastCalledWith({ host: "", name: "test", run_id: "run", plan_key: "aaaa22223333" }, "opencode", undefined);
  setUsage({ ...sample, plan_keys: sample.plan_keys!.slice(0, 1) });
  expect(menu.textContent).toBe("Key removed");
  menu.click();
  expect(host.querySelector('[data-value="aaaa22223333"]')?.getAttribute("aria-disabled")).toBe("true");
  chooseDropdown(menu, "");
  expect(host.querySelector(".usage-plan-key")).toBeNull();
  expect(follow).toHaveBeenLastCalledWith({ host: "", name: "test", run_id: "run" }, "opencode", undefined);
  setUsage({ ...sample, plan_keys: [] });
  expect(host.querySelector(".usage-plan-key")).toBeNull();
});

it("offers the limit choice on matching sessions only", () => {
  expect(show(sample, "claude").querySelector(".usage-plan-key")).toBeNull();
});
