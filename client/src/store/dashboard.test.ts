// @vitest-environment happy-dom
import { afterEach, expect, it, vi } from "vitest";
import { createRoot, createSignal } from "solid-js";
import { dashboardWatch, fleetRefresh } from "../bridge";
import { loadAccounts } from "./accounts";
import { useDashboardFeed, refreshDashboard, refreshingDashboard } from "./dashboard";

const [hidden, hide] = createSignal(false);
const [hosts, setHosts] = createSignal<Record<string, { status: string }>>({ "": { status: "live" } });
vi.mock("./visibility", () => ({ pageHidden: () => hidden() }));
vi.mock("./catalog", () => ({ plainComputers: () => hosts() }));
vi.mock("./accounts", () => ({ loadAccounts: vi.fn(async () => {}) }));
vi.mock("../bridge", () => ({ dashboardWatch: vi.fn(async () => {}), fleetRefresh: vi.fn(async () => {}) }));
vi.mock("./notices", () => ({ toast: vi.fn() }));

let dispose: (() => void) | undefined;
afterEach(async () => {
  dispose?.();
  dispose = undefined;
  hide(false);
  await vi.advanceTimersByTimeAsync(2100);
  vi.useRealTimers();
  vi.clearAllMocks();
});

it("leases live metrics only while shown, renews on connect, and ignores ordinary catalog churn", async () => {
  vi.useFakeTimers();
  dispose = createRoot(stop => { useDashboardFeed(); return stop; });
  expect(dashboardWatch).toHaveBeenCalledWith(true, false);
  await vi.advanceTimersByTimeAsync(10_000);
  setHosts({ "": { status: "live" } });
  expect(dashboardWatch).toHaveBeenCalledTimes(2);
  setHosts({ "": { status: "live" }, studio: { status: "live" } });
  await vi.advanceTimersByTimeAsync(1);
  expect(dashboardWatch).toHaveBeenCalledTimes(3);
  hide(true);
  await vi.advanceTimersByTimeAsync(40_000);
  expect(dashboardWatch).toHaveBeenCalledTimes(4);
  expect(dashboardWatch).toHaveBeenLastCalledWith(false, false);
  hide(false);
  await vi.advanceTimersByTimeAsync(1);
  expect(dashboardWatch).toHaveBeenLastCalledWith(true, false);
  dispose();
  expect(dashboardWatch).toHaveBeenLastCalledWith(false, false);
  expect(loadAccounts).not.toHaveBeenCalled();
  expect(fleetRefresh).not.toHaveBeenCalled();
});

it("orders controls across a slow renewal and coalesces repeated manual refreshes", async () => {
  vi.useFakeTimers();
  let resolve!: () => void;
  vi.mocked(dashboardWatch).mockReturnValueOnce(new Promise<void>(done => { resolve = done; }));
  dispose = createRoot(stop => { useDashboardFeed(); return stop; });
  const result = refreshDashboard();
  void refreshDashboard();
  expect(refreshingDashboard()).toBe(true);
  expect(fleetRefresh).toHaveBeenCalledTimes(1);
  expect(loadAccounts).toHaveBeenCalledTimes(1);
  expect(loadAccounts).toHaveBeenCalledWith(true);
  expect(dashboardWatch).toHaveBeenCalledTimes(1);
  resolve();
  await vi.advanceTimersByTimeAsync(2000);
  await result;
  expect(dashboardWatch).toHaveBeenLastCalledWith(true, true);
  expect(refreshingDashboard()).toBe(false);
});
