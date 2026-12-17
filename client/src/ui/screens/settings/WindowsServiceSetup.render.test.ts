// @vitest-environment happy-dom
import { afterEach, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";

const api = vi.hoisted(() => ({ invoke: vi.fn(), restart: vi.fn(), platform: "windows" }));
vi.mock("@tauri-apps/api/core", () => ({ invoke: api.invoke }));
vi.mock("../../../bridge", () => ({ inTauri: () => true, updatesRestart: api.restart }));
vi.mock("../../../store/shortcuts", () => ({ get platform() { return api.platform; } }));
vi.mock("../../../i18n", () => ({ tr: (s: string) => s, trNoop: (s: string) => s }));
vi.mock("../../lib/Dropdown", () => ({}));
vi.mock("../../lib/TextField", () => ({}));
import { WindowsServiceSetup } from "./WindowsServiceSetup";

const initial = { configuration: "a".repeat(64), task: false, notifications: false, running: false, selected: false, connected_source: false };
const ready = { ...initial, task: true, notifications: true, running: true };
let dispose: (() => void) | undefined;
afterEach(() => {
  dispose?.();
  document.body.replaceChildren();
  vi.resetAllMocks();
  api.platform = "windows";
});
function mount() {
  const el = document.createElement("div");
  document.body.append(el);
  dispose = render(() => createComponent(WindowsServiceSetup, {}), el);
  return el;
}
function button(label: string) {
  return Array.from(document.querySelectorAll("button")).find(b => b.textContent === label);
}

it("inspects on open and only submits the current setup on an explicit click", async () => {
  api.invoke.mockResolvedValueOnce(initial).mockResolvedValueOnce({ ...ready, running: false });
  const el = mount();
  await vi.waitFor(() => expect(button("Set up background service…")).toBeTruthy());
  expect(api.invoke.mock.calls).toEqual([["windows_service_setup_status"]]);
  const setup = button("Set up background service…")!;
  setup.click();
  setup.click();
  await vi.waitFor(() => expect(el.textContent).toContain("next time you sign in"));
  expect(api.invoke.mock.calls[1]).toEqual(["windows_service_setup", { action: "install", display: initial }]);
  expect(api.invoke).toHaveBeenCalledTimes(2);
  expect(button("Connect at startup…")).toBeTruthy();
  expect(button("Restart Zerus")).toBeUndefined();
});

it("never resubmits after a lost reply and offers a read before further action", async () => {
  api.invoke.mockResolvedValueOnce({ ...ready, notifications: false })
    .mockRejectedValueOnce(new Error("lost")).mockResolvedValueOnce(ready);
  const el = mount();
  await vi.waitFor(() => expect(button("Set up background service…")).toBeTruthy());
  button("Set up background service…")!.click();
  await vi.waitFor(() => expect(el.textContent).toContain("Could not verify"));
  expect(button("Set up background service…")).toBeUndefined();
  button("Check registration")!.click();
  await vi.waitFor(() => expect(button("Connect at startup…")).toBeTruthy());
  expect(api.invoke.mock.calls.map(c => c[0])).toEqual(["windows_service_setup_status", "windows_service_setup", "windows_service_setup_status"]);
  expect(api.restart).not.toHaveBeenCalled();
});

it("distinguishes connecting at launch from restarting an open window", async () => {
  api.invoke.mockResolvedValueOnce(ready).mockResolvedValueOnce({ ...ready, selected: true });
  mount();
  await vi.waitFor(() => expect(button("Connect at startup…")).toBeTruthy());
  button("Connect at startup…")!.click();
  await vi.waitFor(() => expect(button("Restart Zerus")).toBeTruthy());
  expect(api.invoke.mock.calls[1]).toEqual(["windows_service_setup", { action: "connect", display: ready }]);
  expect(api.restart).not.toHaveBeenCalled();
  button("Restart Zerus")!.click();
  expect(api.restart).toHaveBeenCalledOnce();
});

it("does not offer Windows setup on other platforms", () => {
  api.platform = "macos";
  expect(mount().textContent).toBe("");
  expect(api.invoke).not.toHaveBeenCalled();
});

it("shows only the reviewed folders, preserves cancellation and never auto-installs after repair", async () => {
  const review = { schema: 1, configuration: initial.configuration, folders: [String.raw`C:\Users\example\.local\state\hgs\sessions`, String.raw`C:\Users\example\.local\share\hgs\host`], review: "b".repeat(64) };
  api.invoke.mockResolvedValueOnce(review).mockResolvedValueOnce(review).mockResolvedValueOnce(initial);
  const el = mount();
  const repair = () => button("Repair folder ownership…");
  await vi.waitFor(() => expect(repair()).toBeTruthy());
  for (const path of review.folders) expect(el.textContent).toContain(path);
  expect(button("Set up background service…")).toBeUndefined();
  expect(el.textContent).not.toContain("Not registered");
  expect(api.invoke.mock.calls).toEqual([["windows_service_setup_status"]]);
  repair()!.click();
  repair()!.click();
  await vi.waitFor(() => expect(repair()?.disabled).toBe(false));
  expect(api.invoke.mock.calls[1]).toEqual(["windows_service_setup", { action: "repair", display: review }]);
  expect(api.invoke).toHaveBeenCalledTimes(2);
  repair()!.click();
  await vi.waitFor(() => expect(button("Set up background service…")).toBeTruthy());
  expect(repair()).toBeUndefined();
  expect(api.invoke).toHaveBeenCalledTimes(3);
});
