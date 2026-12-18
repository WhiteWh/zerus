// @vitest-environment happy-dom
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import type { DesktopService } from "../../types";
const native = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => ({ invoke: native.invoke }));
vi.mock("../../store/catalog", () => ({ catalog: { computers: {} } }));
vi.mock("../../store/ui", () => ({ toast: vi.fn() }));
vi.mock("../../i18n", () => ({ tr: (s: string, ...args: unknown[]) => s.replace(/%(\d+)/g, (_, n) => String(args[Number(n) - 1])) }));
vi.mock("./TaskMessageInputsDialog", () => ({ TaskMessageInputsDialog: () => "Message review" }));
import { desktopService } from "../../store/desktopService";
import { DesktopServiceStatus, PausedServiceDetail, servicePausedEmpty } from "./DesktopServiceStatus";
const healthy = (patch: Partial<DesktopService> = {}): DesktopService => ({ connected: true, epoch: "fixture", generation: 1,
  background: Object.fromEntries(["fleet", "presence", "reads", "attention", "approvals"].map((key) => [key, { ready: true, code: "ready" }])),
  attention_counts: null, automatic_approvals: false, details_available: true, code: "", ...patch });
let dispose: (() => void) | undefined;
beforeEach(() => { vi.clearAllMocks(); native.invoke.mockResolvedValue(undefined); desktopService.apply(healthy()); });
afterEach(() => { dispose?.(); dispose = undefined; document.body.replaceChildren(); });
function mount(counts = false) {
  const host = document.createElement("div"); document.body.append(host);
  dispose = render(() => createComponent(DesktopServiceStatus, { counts }), host); return host;
}

it("hides healthy online status in the footer and restores the original Retry only on a fault", () => {
  const host = mount(); expect(host.textContent).toBe(""); expect(host.querySelector("[role=status]")).toBeNull();
  desktopService.apply(healthy({ connected: false }));
  expect(host.textContent).toContain("Background service unavailable");
  [...host.querySelectorAll<HTMLButtonElement>("button")].find((b) => b.textContent === "Retry now")!.click();
  expect(native.invoke).toHaveBeenCalledExactlyOnceWith("desktop_service_retry");
  desktopService.apply(healthy()); expect(host.textContent).toBe("");
  expect(native.invoke).toHaveBeenCalledTimes(1);
});

it("keeps healthy service details visible in Background service settings", () => {
  const host = mount(true);
  expect(host.textContent).toBe("Background service");
  expect(host.querySelector(".service-summary")?.getAttribute("aria-label")).toContain("Shared host attention");
  expect(host.querySelector("button")).toBeNull(); expect(native.invoke).not.toHaveBeenCalled();
});

it("names unavailable components in Settings and clears each reason on recovery", () => {
  const host = mount(true);
  const background = healthy().background;
  const presence = { ready: false, code: "inputs_unknown" };
  desktopService.apply(healthy({ code: "background_unready", background: { ...background, presence,
    attention: { ready: false, code: "untrusted native detail" } } }));
  expect(host.textContent).toContain("Zerus cannot determine idle time or whether the screen is locked.");
  expect(host.textContent).toContain("Desktop notifications are not ready.");
  expect(host.textContent).not.toContain("untrusted native detail");
  expect(host.textContent).not.toContain("Automatic approvals");
  desktopService.apply(healthy({ code: "background_unready", background: { ...background,
    presence: { ready: false, code: "write_failed" } } }));
  expect(host.textContent).toContain("Zerus could not save the activity status of this computer.");
  expect(host.textContent).not.toContain("idle time");
  expect(host.textContent).not.toContain("Desktop notifications");
  desktopService.apply(healthy());
  expect(host.querySelector(".set-group-hint")).toBeNull();
  expect(native.invoke).not.toHaveBeenCalled();
});

it("keeps the component explanation in the compact footer tooltip", () => {
  const host = mount();
  desktopService.apply(healthy({ code: "background_unready", background: { ...healthy().background,
    reads: { ready: false, code: "unavailable" } } }));
  expect(host.querySelector(".service-summary")?.getAttribute("title")).toContain("Read marks cannot sync yet.");
  expect(host.textContent).not.toContain("Read marks");
  expect(host.textContent).toContain("Retry now");
});

it("offers the same explicit repair in the empty view and footer without granting background access", async () => {
  const activation = { repair_available: true, pending: false, running: false, needs_resume: true, code: "" };
  const ownership = { activation, status: null, request_id: null, pending: false, running: false, code: "" };
  const unavailable = healthy({ connected: false, reconnecting: true, notification_ownership: ownership });
  desktopService.apply(unavailable);
  const host = mount();
  expect(servicePausedEmpty()).toBe(true);
  const detail = document.createElement("div");
  document.body.append(detail);
  const unmount = render(() => createComponent(PausedServiceDetail, {}), detail);
  try {
    expect(detail.textContent).toContain("Restore the local service");
    expect(host.textContent).not.toContain("Resume background work");
    expect(host.textContent).toContain("Restore service");
    expect(native.invoke).not.toHaveBeenCalled();
    let finish!: () => void;
    native.invoke.mockReturnValueOnce(new Promise<void>(resolve => { finish = resolve; }));
    detail.querySelector("button")!.click();
    expect(host.querySelector("button")!.disabled).toBe(true);
    host.querySelector("button")!.click();
    expect(native.invoke).toHaveBeenCalledExactlyOnceWith("desktop_service_repair");
    finish();
    await vi.waitFor(() => expect(host.querySelector("button")!.disabled).toBe(false));
    desktopService.apply(healthy());
    expect(servicePausedEmpty()).toBe(false);
    expect(host.textContent).toBe("");
  } finally { unmount(); }
});

it("does not offer repair for a healthy service or a pending ownership change", () => {
  const activation = { repair_available: true, pending: false, running: false, needs_resume: false, code: "" };
  const owner = { activation, status: null, request_id: null, pending: false, running: false, code: "" };
  const host = mount(true);
  desktopService.apply(healthy({ notification_ownership: owner }));
  expect(host.textContent).not.toContain("Restore service");
  desktopService.apply(healthy({ connected: false, notification_ownership: { ...owner, pending: true } }));
  expect(host.textContent).toContain("Check result");
  expect(host.textContent).not.toContain("Restore service");
  expect(native.invoke).not.toHaveBeenCalled();
});
it("keeps paused and unconfirmed ownership actions rather than hiding them as online", () => {
  const ownership = { pending: false, running: false, code: "", request_id: null,
    status: { abi: "fixture", configuration: "fixture", journal: null, revision: 1, state: "revoked" as const, rearm_required: true, request_id: null, owner_epoch: null, identity_current: true } };
  desktopService.apply(healthy({ notification_ownership: ownership })); const host = mount();
  expect(host.textContent).toContain("Resume background work");
  desktopService.apply(healthy({ notification_ownership: { ...ownership, pending: true } }));
  expect(host.textContent).toContain("Check result"); expect(host.textContent).not.toContain("Retry now");
  expect(native.invoke).not.toHaveBeenCalled();
});
