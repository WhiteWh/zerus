// @vitest-environment happy-dom
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import type { DesktopService } from "../../../types";
const native = vi.hoisted(() => ({ invoke: vi.fn(), inTauri: false }));
vi.mock("@tauri-apps/api/core", () => ({ invoke: native.invoke }));
vi.mock("../../../bridge", () => ({ inTauri: () => native.inTauri }));
import { desktopService, serviceApprovalIntent } from "../../../store/desktopService";
import { flag } from "../../../store/settings";
import { ApprovalsSection } from "./Approvals";
import { APPROVAL_CATEGORIES } from "./approval-categories";

let dispose: (() => void) | undefined;
beforeEach(() => {
  native.invoke.mockReset();
  native.inTauri = false;
  try { localStorage.clear(); } catch { /* none */ }
});
afterEach(() => { dispose?.(); dispose = undefined; document.body.replaceChildren(); });
function mount() {
  const host = document.createElement("div"); document.body.append(host);
  dispose = render(() => createComponent(ApprovalsSection, {}), host); return host;
}
const switches = (host: HTMLElement) => APPROVAL_CATEGORIES.map((c) =>
  [...host.querySelectorAll<HTMLButtonElement>("button[role=switch]")].find((b) => b.getAttribute("aria-label") === c.label)!);

it("lists every category as a keyboard-reachable switch with the core's defaults and saves a change per computer", async () => {
  const host = mount();
  const rows = switches(host);
  expect(rows.every(Boolean)).toBe(true);
  expect(rows.map((b) => b.getAttribute("aria-checked"))).toEqual(APPROVAL_CATEGORIES.map((c) => String(c.on)));
  expect(rows.every((b) => !b.disabled && b.tabIndex >= 0)).toBe(true);
  const paid = rows[APPROVAL_CATEGORIES.findIndex((c) => c.id === "paid")];
  paid.click();
  await vi.waitFor(() => expect(flag("automaticApprovals/category/paid")).toBe(true));
  expect(paid.getAttribute("aria-checked")).toBe("true");
});

const serviceState = (patch: Partial<DesktopService> = {}) => ({ connected: true, epoch: "fixture", generation: 1, background: {},
  attention_counts: null, automatic_approvals: true, details_available: true, code: "", ...patch } as DesktopService);

it("waits for the background service to report its categories before they can change", () => {
  desktopService.apply(serviceState());
  const host = mount();
  const rows = switches(host);
  expect(rows.every((b) => b.disabled)).toBe(true);
  expect(host.textContent).toContain("The background service has not reported its approval categories");
});

it("shows the service's committed categories and sends a complete set with the committed switch", async () => {
  native.invoke.mockImplementation(async (command: string, args: Record<string, unknown>) => command === "desktop_service_automatic_approvals"
    ? { request_id: args.request_id, op: "automatic_approvals", accepted: true, durable: true, enabled: args.enabled, categories: args.categories }
    : undefined);
  desktopService.apply(serviceState({ automatic_approval_categories: ["read", "shell", "other"] }));
  const host = mount();
  const rows = switches(host);
  expect(rows.map((b) => b.getAttribute("aria-checked"))).toEqual(APPROVAL_CATEGORIES.map((c) => String(["read", "shell", "other"].includes(c.id))));
  expect(rows.every((b) => !b.disabled)).toBe(true);
  const local = flag("automaticApprovals/category/paid");
  rows[APPROVAL_CATEGORIES.findIndex((c) => c.id === "paid")].click();
  await vi.waitFor(() => expect(native.invoke).toHaveBeenCalledWith("desktop_service_automatic_approvals",
    expect.objectContaining({ enabled: true, categories: ["read", "shell", "other", "paid"] })));
  // The service owns the policy: no per-computer setting changes.
  expect(flag("automaticApprovals/category/paid")).toBe(local);
});

const readyPolicy = (enabled: boolean) => serviceState({
  automatic_approvals: enabled,
  automatic_approval_categories: ["read", "shell"],
  background: { approvals: { ready: true, code: "" } },
});
const approvalSwitch = (host: HTMLElement) => host.querySelector<HTMLButtonElement>("#appr-on")!;
const checkResult = (host: HTMLElement) => [...host.querySelectorAll<HTMLButtonElement>("button")]
  .find(button => button.textContent === "Check result")!;
const approvalCalls = () => native.invoke.mock.calls.filter(([command]) => command === "desktop_service_automatic_approvals");
const flush = () => new Promise<void>((resolve) => setTimeout(resolve, 0));

it.each([true, false])("keeps the confirmed switch pending until the service shows %s", async (enabled) => {
  let acknowledge: (() => void) | undefined;
  native.invoke.mockImplementation((command: string, args: Record<string, unknown>) => {
    if (command !== "desktop_service_automatic_approvals") return Promise.resolve();
    return new Promise((resolve) => {
      acknowledge = () => resolve({ ...args, op: "automatic_approvals", accepted: true, durable: true });
    });
  });
  desktopService.apply(readyPolicy(!enabled));
  let host = mount();
  approvalSwitch(host).click();
  if (enabled) {
    expect(approvalCalls()).toHaveLength(0);
    host.querySelector<HTMLButtonElement>("dialog .solid-danger")!.click();
  }
  const lockedDuringWrite = approvalSwitch(host).disabled;
  const statusDuringWrite = host.querySelector(".appr-toggle [role=status]")?.textContent;
  approvalSwitch(host).click();
  expect(approvalCalls()).toHaveLength(1);

  acknowledge!();
  await flush();
  expect(host.querySelector("dialog")).toBeNull();
  expect(approvalSwitch(host).getAttribute("aria-checked")).toBe(String(!enabled));
  expect(approvalSwitch(host).disabled).toBe(true);
  expect(lockedDuringWrite).toBe(true);
  expect(statusDuringWrite).toBe("Saving…");
  expect(host.querySelector(".appr-toggle [role=status]")?.textContent).toBe("Saving…");
  expect(switches(host).every((row) => row.disabled)).toBe(true);
  approvalSwitch(host).click();

  // Leaving and reopening Settings does not retire the original write.
  dispose?.();
  host.remove();
  host = mount();
  approvalSwitch(host).click();
  expect(approvalCalls()).toHaveLength(1);
  desktopService.apply(readyPolicy(enabled));
  expect(approvalSwitch(host).getAttribute("aria-checked")).toBe(String(enabled));
  expect(approvalSwitch(host).disabled).toBe(false);
  expect(host.querySelector(".appr-toggle [role=status]")).toBeNull();
});

it.each([false, true])("ends saving on a route result with uncertainty %s", async (uncertain) => {
  let receipt: Record<string, unknown>;
  native.invoke.mockImplementation(async (command: string, args: Record<string, unknown>) => {
    if (command === "desktop_service_automatic_approvals") {
      receipt = { ...args, op: "automatic_approvals", accepted: uncertain ? null : false, durable: false, pending: uncertain };
      return receipt;
    }
    if (command === "desktop_service_frontend_result") return { ...receipt, accepted: false, pending: false };
  });
  desktopService.apply(readyPolicy(true));
  const host = mount();
  approvalSwitch(host).click();
  await flush();
  expect(host.querySelector(".appr-toggle [role=status]")).toBeNull();
  expect(approvalSwitch(host).disabled).toBe(uncertain);
  if (uncertain) {
    checkResult(host).click();
    await flush();
    expect(native.invoke).toHaveBeenCalledWith("desktop_service_frontend_result", { operation: "automatic_approvals" });
    expect(approvalSwitch(host).disabled).toBe(false);
  }
  expect(approvalCalls()).toHaveLength(1);
});

it("keeps the original request on Check result after the service connection changes", async () => {
  let receipt: Record<string, unknown>;
  native.invoke.mockImplementation(async (command: string, args: Record<string, unknown>) => {
    if (command === "desktop_service_automatic_approvals") {
      receipt = { ...args, op: "automatic_approvals", accepted: true, durable: true };
      return receipt;
    }
    if (command === "desktop_service_frontend_result") return receipt;
  });
  desktopService.apply(readyPolicy(true));
  const host = mount();
  approvalSwitch(host).click();
  await flush();
  expect(host.querySelector(".appr-toggle [role=status]")?.textContent).toBe("Saving…");

  desktopService.apply({ ...readyPolicy(true), epoch: "replacement" });
  expect(host.querySelector(".appr-toggle [role=status]")).toBeNull();
  expect(approvalSwitch(host).disabled).toBe(true);
  approvalSwitch(host).click();
  checkResult(host).click();
  await flush();
  expect(native.invoke).toHaveBeenCalledWith("desktop_service_frontend_result", { operation: "automatic_approvals" });
  expect(approvalSwitch(host).getAttribute("aria-checked")).toBe("true");
  expect(approvalSwitch(host).disabled).toBe(false);
  expect(approvalCalls()).toHaveLength(1);
});

it("ignores a completed old receipt when native Settings remounts after a newer service policy", async () => {
  native.inTauri = true;
  let receipt: Record<string, unknown> = { op: "automatic_approvals", pending: false };
  native.invoke.mockImplementation(async (command: string, args: Record<string, unknown>) => {
    if (command === "approvals_list") return { entries: [], next: 0, previous: 0 };
    if (command === "desktop_service_automatic_approvals") {
      receipt = { ...args, op: "automatic_approvals", accepted: true, durable: true, pending: false };
      return receipt;
    }
    if (command === "desktop_service_frontend_result") return receipt;
  });
  desktopService.apply(readyPolicy(true));
  let host = mount();
  await flush();
  approvalSwitch(host).click();
  await flush();
  desktopService.apply(readyPolicy(false));
  expect(approvalSwitch(host).disabled).toBe(false);
  expect(approvalCalls()).toHaveLength(1);

  dispose?.();
  host.remove();
  desktopService.apply({ ...readyPolicy(true), epoch: "replacement" });
  native.invoke.mockClear();
  host = mount();
  await flush();
  expect(native.invoke).toHaveBeenCalledWith("desktop_service_frontend_result", { operation: "automatic_approvals" });
  expect(approvalSwitch(host).getAttribute("aria-checked")).toBe("true");
  expect(approvalSwitch(host).disabled).toBe(false);
  expect(host.querySelector(".appr-toggle [role=status]")).toBeNull();
  expect(approvalCalls()).toHaveLength(0);
});

it("restores an actually pending native request on mount and checks it without sending", async () => {
  native.inTauri = true;
  const original = { request_id: "retained-request", op: "automatic_approvals", enabled: false };
  const receipt = vi.fn()
    .mockReturnValueOnce({ ...original, pending: true, accepted: null, durable: false })
    .mockReturnValueOnce({ ...original, pending: false, accepted: true, durable: true });
  native.invoke.mockImplementation(async (command: string) => {
    if (command === "approvals_list") return { entries: [], next: 0, previous: 0 };
    if (command === "desktop_service_frontend_result") return receipt();
  });
  desktopService.apply(readyPolicy(true));
  const host = mount();
  await flush();
  expect(approvalSwitch(host).disabled).toBe(true);
  checkResult(host).click();
  await flush();
  expect(receipt).toHaveBeenCalledTimes(2);
  expect(approvalSwitch(host).getAttribute("aria-checked")).toBe("true");
  expect(approvalSwitch(host).disabled).toBe(false);
  expect(approvalCalls()).toHaveLength(0);
});

it("serializes native mount lookup with edits and keeps the original Check result", async () => {
  native.inTauri = true;
  const original = { request_id: "retained-request", op: "automatic_approvals", enabled: false };
  let reportPending!: () => void;
  const firstLookup = new Promise((resolve) => {
    reportPending = () => resolve({ ...original, pending: true, accepted: null, durable: false });
  });
  const read = vi.fn()
    .mockReturnValueOnce(firstLookup)
    .mockResolvedValueOnce({ ...original, pending: false, accepted: true, durable: true });
  native.invoke.mockImplementation(async (command: string, args: Record<string, unknown>) => {
    if (command === "approvals_list") return { entries: [], next: 0, previous: 0 };
    if (command === "desktop_service_frontend_result") return read();
    if (command === "desktop_service_automatic_approvals") {
      return { ...args, op: "automatic_approvals", pending: false, accepted: false,
        durable: false, code: "previous_frontend_request_unconfirmed" };
    }
  });
  desktopService.apply(readyPolicy(true));
  const host = mount();
  expect(read).toHaveBeenCalledTimes(1);
  const switchWasLocked = approvalSwitch(host).disabled;
  const categoriesWereLocked = switches(host).every(row => row.disabled);
  approvalSwitch(host).click();
  await flush();
  reportPending();
  await flush();

  expect(approvalSwitch(host).disabled).toBe(true);
  expect(switchWasLocked).toBe(true);
  expect(categoriesWereLocked).toBe(true);
  expect(checkResult(host)).toBeDefined();
  expect(serviceApprovalIntent.pending()?.id).toBe(original.request_id);
  expect(approvalCalls()).toHaveLength(0);
  checkResult(host).click();
  await flush();
  expect(read).toHaveBeenCalledTimes(2);
  expect(approvalSwitch(host).getAttribute("aria-checked")).toBe("true");
  expect(approvalSwitch(host).disabled).toBe(false);
  expect(approvalCalls()).toHaveLength(0);
});

it("offers Check result with the original request when the committed snapshot never arrives", async () => {
  vi.useFakeTimers();
  try {
    let receipt: Record<string, unknown>;
    native.invoke.mockImplementation(async (command: string, args: Record<string, unknown>) => {
      if (command === "desktop_service_automatic_approvals") {
        receipt = { ...args, op: "automatic_approvals", accepted: true, durable: true };
        return receipt;
      }
      if (command === "desktop_service_frontend_result") return receipt;
    });
    desktopService.apply(readyPolicy(true));
    const host = mount();
    approvalSwitch(host).click();
    await vi.advanceTimersByTimeAsync(10_000);
    expect(host.querySelector(".appr-toggle [role=status]")?.textContent).toBe("Saving…");
    await vi.advanceTimersByTimeAsync(5_000);
    expect(host.querySelector(".appr-toggle [role=status]")).toBeNull();
    expect(approvalSwitch(host).disabled).toBe(true);
    checkResult(host).click();
    await vi.advanceTimersByTimeAsync(0);
    expect(native.invoke).toHaveBeenCalledWith("desktop_service_frontend_result", { operation: "automatic_approvals" });
    expect(approvalSwitch(host).disabled).toBe(true);
    desktopService.apply(readyPolicy(false));
    expect(approvalSwitch(host).disabled).toBe(false);
    expect(approvalCalls()).toHaveLength(1);
  } finally {
    vi.useRealTimers();
  }
});

// Child startup trust is not offered on Windows; jsdom reports the host platform.
const onWindows = /win32|windows/i.test(navigator.userAgent);
it.skipIf(onWindows).each([["startup", "Trusted startup"], ["folders", "Trusted folders"], ["manual", "Manual"]])(
  "keeps %s selectable before adding a child folder and leaves tool approvals alone", async (mode, label) => {
    native.inTauri = true;
    const page = { entries: [], next: 0, previous: 0 };
    native.invoke.mockImplementation(async (command: string) => {
      if (command === "child_startup_view") return { mode, revision: "", folders: [] };
      if (command === "child_startup_change") return { mode, revision: "new", folders: [{ path: "/work/example" }] };
      return page;
    });
    const host = mount();
    await vi.waitFor(() => expect(host.querySelector<HTMLButtonElement>('[data-setting="child-sessions"] button')?.disabled).toBe(false));
    const startup = () => host.querySelector<HTMLButtonElement>("#child-startup")!;
    expect(startup().disabled).toBe(false);
    expect(startup().textContent).toContain(label);
    host.querySelector<HTMLButtonElement>('[data-setting="child-sessions"] button')!.click();
    await vi.waitFor(() => expect(host.textContent).toContain("/work/example"));
    expect(native.invoke).toHaveBeenCalledWith("child_startup_change", { revision: "", action: "add", remove: undefined });
    expect(startup().disabled).toBe(false);
    expect(startup().textContent).toContain(label);
    expect(approvalCalls()).toHaveLength(0);
  });

it.skipIf(onWindows)("warns about Trust everything and hides the inactive folder list without enabling tool approvals", async () => {
  native.inTauri = true;
  native.invoke.mockImplementation(async (command: string) => command === "child_startup_view"
    ? { mode: "all", revision: "saved", folders: [{ path: "/work/inactive" }] }
    : { entries: [], next: 0, previous: 0 });
  const host = mount();
  const group = host.querySelector<HTMLElement>('[data-setting="child-sessions"]')!;
  await vi.waitFor(() => expect(group.querySelector(".notice.danger")?.textContent).toContain("Hooks can run code"));
  expect(group.querySelector("#child-startup")?.textContent).toContain("Trust everything (dangerous)");
  expect(group.textContent).not.toContain("/work/inactive");
  expect(group.textContent).not.toContain("Add folder");
  expect(approvalCalls()).toHaveLength(0);
});
