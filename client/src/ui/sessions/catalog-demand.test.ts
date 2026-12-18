import { afterEach, expect, it, vi } from "vitest";
import { demandWriter, windowLimit, type CatalogDemand } from "./catalog-demand";

const demand = (query: string): CatalogDemand => ({
  window: { filter: "active", query, accounts: [] }, projects: [], machines: [], limit: 48,
});

afterEach(() => { vi.useRealTimers(); });

it("bounds prefetch and coalesces scroll distance", () => {
  expect([0, 5, 31, 32, 50, 80, 100000].map(windowLimit)).toEqual([48,48,48,96,96,144,2048]);
});

it("keeps the latest filter while IPC is busy and clears a hidden list", async () => {
  vi.useFakeTimers();
  let release!: () => void;
  const send = vi.fn(async (_: CatalogDemand | null) => {});
  send.mockImplementationOnce(() => new Promise<void>(resolve => { release = resolve; }));
  const write = demandWriter(send);
  write(demand("a"));
  write(demand("ab"));
  await vi.advanceTimersByTimeAsync(60);
  expect(send).toHaveBeenCalledWith(demand("ab"));
  write(demand("abc"));
  await vi.advanceTimersByTimeAsync(60);
  expect(send).toHaveBeenCalledTimes(1);
  write(null);
  release();
  await vi.advanceTimersByTimeAsync(60);
  expect(send.mock.calls).toEqual([[demand("ab")], [null]]);
});
