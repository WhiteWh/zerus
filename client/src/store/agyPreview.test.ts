import { expect, it, vi } from "vitest";
import { createAgyPreview, type AgyPreviewTransport } from "./agyPreview";

it("tracks preview state transitions, refusals, and account refresh", async () => {
  let on = false;
  const refreshAccounts = vi.fn(async () => {});
  const transport: AgyPreviewTransport = {
    async status() {
      return { ok: true, preview: on ? "on" : "off" };
    },
    async set(next) {
      on = next;
      return { ok: true, preview: on ? "on" : "off" };
    },
    refreshAccounts,
  };
  const store = createAgyPreview(transport);
  expect(store.state()).toBe("unknown");
  expect(await store.probe()).toBe("off");
  expect(store.state()).toBe("off");

  expect(await store.set(true)).toEqual({ outcome: "done" });
  expect(store.state()).toBe("on");
  expect(refreshAccounts).toHaveBeenCalledTimes(1);

  expect(await store.set(false)).toEqual({ outcome: "done" });
  expect(store.state()).toBe("off");
  expect(refreshAccounts).toHaveBeenCalledTimes(2);
});

it("distinguishes refusals from uncertain errors and unavailable status", async () => {
  const store = createAgyPreview({
    async status() {
      throw new Error("hgs did not start");
    },
    async set(next) {
      if (next) throw new Error("not_allowed: An agent session cannot change the Antigravity preview.");
      throw new Error("hgs did not answer in time");
    },
    async refreshAccounts() {},
  });

  expect(await store.probe()).toBe("unavailable");
  expect(store.readError()).toContain("hgs did not start");

  const refused = await store.set(true);
  expect(refused.outcome).toBe("failed");

  const uncertain = await store.set(false);
  expect(uncertain.outcome).toBe("uncertain");
});
