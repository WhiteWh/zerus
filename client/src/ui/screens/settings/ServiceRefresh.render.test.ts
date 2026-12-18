// @vitest-environment happy-dom
import { afterEach, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import type { DesktopService } from "../../../types";

const api = vi.hoisted(() => ({ invoke: vi.fn(), restart: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => ({ invoke: api.invoke }));
vi.mock("../../../bridge", () => ({ inTauri: () => true, updatesRestart: api.restart }));
vi.mock("../../../store/ui", () => ({ toast: vi.fn() }));
vi.mock("../../../i18n", () => ({ tr: (s: string) => s }));
vi.mock("../../lib/Dropdown", () => ({}));
vi.mock("../../lib/TextField", () => ({}));
import { desktopService, serviceStatus } from "../../../store/desktopService";
import { ServiceRefresh } from "./ServiceRefresh";

let dispose: (() => void) | undefined;
afterEach(() => { dispose?.(); document.body.replaceChildren(); vi.resetAllMocks(); });
function mount(epoch: string) {
  const snapshot: DesktopService = { connected: true, epoch, generation: 1, code: "",
    details_available: false, attention_counts: null, automatic_approvals: false,
    executable_upgrade: { state: "manual_refresh_required" }, background: {} };
  desktopService.apply(snapshot);
  const el = document.createElement("div");
  document.body.append(el);
  dispose = render(() => createComponent(ServiceRefresh, {}), el);
  return { el, snapshot };
}

it("a confirmed lookup offers an app restart without replaying the refresh or restarting on its own", async () => {
  api.invoke.mockResolvedValue({ request_id: "original", settled: true, code: "", running: false });
  const { el, snapshot } = mount("settled");
  await vi.waitFor(() => expect(el.textContent).toContain("The background service was refreshed."));
  expect(el.textContent).not.toContain("Service refresh required");
  expect(el.textContent).not.toContain("Check service status");
  expect(serviceStatus(snapshot)?.label).toBe("Restart Zerus to reconnect");
  expect(serviceStatus({ ...snapshot, epoch: "next" })?.label).toBe("Service refresh required");
  expect(api.restart).not.toHaveBeenCalled();
  const button = el.querySelector("button")!;
  expect(button.textContent).toBe("Restart Zerus");
  button.click(); button.click();
  expect(api.restart).toHaveBeenCalledOnce();
  expect(api.invoke.mock.calls.map(args => args[0])).toEqual(["desktop_service_refresh_status"]);
});

it("an unconfirmed result keeps the original Check and never offers a settled restart", async () => {
  api.invoke.mockResolvedValue({ request_id: "original", settled: false, code: "refresh_unconfirmed", running: false });
  const { el, snapshot } = mount("pending");
  await vi.waitFor(() => expect(el.textContent).toContain("Check result"));
  expect(el.textContent).not.toContain("Restart Zerus");
  expect(serviceStatus(snapshot)?.label).toBe("Service refresh required");
  expect(api.restart).not.toHaveBeenCalled();
});
