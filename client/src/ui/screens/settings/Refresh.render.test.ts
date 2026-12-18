// @vitest-environment happy-dom
import { createComponent, type Component } from "solid-js";
import { render } from "solid-js/web";
import { afterEach, expect, it, vi } from "vitest";
import { desktopService } from "../../../store/desktopService";
import { refreshUpdates } from "../../../store/updates";
import { emptyUpdatesView } from "../../../types";
import { MobileSection } from "./Mobile";
import { ModelServersSection } from "./ModelServersSection";
import { RecoverySection } from "./Recovery";
import { UpdatesSection } from "./Updates";
import { VoiceSection } from "./Voice";

let dispose: (() => void) | undefined;
afterEach(() => {
  dispose?.();
  document.body.replaceChildren();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

function mount(section: Component, reply: (command: string) => unknown) {
  let listener: (event: { payload: unknown }) => void;
  vi.stubGlobal("__TAURI_EVENT_PLUGIN_INTERNALS__", { unregisterListener: () => {} });
  const invoke = vi.fn(async (command: string) => {
    if (command === "plugin:event|listen" || command === "plugin:event|unlisten") return 1;
    return reply(command);
  });
  vi.stubGlobal("__TAURI_INTERNALS__", {
    transformCallback(callback: typeof listener) {
      listener = callback;
      return 1;
    },
    invoke,
  });
  const host = document.body.appendChild(document.createElement("div"));
  dispose = render(() => createComponent(section, {}), host);
  const emit = (payload: unknown) => listener({ payload });
  const count = (command: string) => invoke.mock.calls.filter(([name]) => name === command).length;
  return { host, emit, count };
}

it("reads recovery once after a late service receipt, and keeps edits across events", async () => {
  vi.spyOn(desktopService, "enabled").mockReturnValue(true);
  let finish!: () => void;
  const receipt = new Promise((resolve) => {
    finish = () => resolve({ op: "maintenance_configure", pending: false, request_id: null });
  });
  const view = { has_machines: true, known: true, can_save: true, status: "Current", saves: 0 };
  const { host, count, emit } = mount(RecoverySection, (command) => {
    if (command === "desktop_service_frontend_result") return receipt;
    if (command === "recovery_load") return { form: { enabled: true, rules: {}, delays: {} }, base: {} };
    return view;
  });
  const toggle = host.querySelector<HTMLInputElement>("input[type=checkbox]")!;
  await vi.waitFor(() => expect(host.textContent).toContain("Current"));
  expect(toggle.disabled).toBe(true);
  expect(count("recovery_load")).toBe(0);
  finish();
  await vi.waitFor(() => expect(toggle.disabled).toBe(false));
  expect(toggle.checked).toBe(true);
  expect(count("recovery_load")).toBe(1);
  toggle.click();
  emit(view);
  expect(toggle.checked).toBe(false);
  expect(count("recovery_load")).toBe(1);
});

it("retains the phone row on polls, gates Delete during refresh and drops removed devices", async () => {
  const phone = { id: "p", name: "Phone", platform: "Android" };
  const list = {
    host: "",
    workspace_id: "w",
    workspace_name: "Test",
    server_url: "https://relay.example.org",
    encrypted: true,
    phones: [phone],
  };
  let view = { version: 1, phones: { lists: [list], lines: [] }, phones_busy: false };
  const { host, emit, count } = mount(MobileSection, (command) => {
    if (command === "mobile_refresh_phones") view = { ...view, phones_busy: true, version: 2 };
    return structuredClone(view);
  });
  const row = () => host.querySelector<HTMLElement>(".set-phones tr[tabindex]");
  await vi.waitFor(() => expect(row()).toBeTruthy());
  const first = row()!;
  first.click();
  first.focus();
  emit({});
  await vi.waitFor(() => expect(count("mobile_view")).toBe(2));
  expect(document.activeElement).toBe(first);
  const buttons = host.querySelectorAll<HTMLButtonElement>(".set-phones .set-actions button");
  buttons[2].click();
  await vi.waitFor(() => expect(first.getAttribute("aria-disabled")).toBe("true"));
  first.dispatchEvent(new KeyboardEvent("keydown", { key: "Delete", bubbles: true }));
  expect(count("mobile_phone_open")).toBe(0);
  expect(buttons[1].disabled).toBe(true);
  view = { ...view, phones_busy: false, version: 3 };
  phone.name = "Renamed";
  emit({});
  await vi.waitFor(() => expect(first.textContent).toContain("Renamed"));
  expect(row()).toBe(first);
  expect(buttons[1].disabled).toBe(false);
  view = { ...view, version: 4, phones: { lists: [], lines: [] } };
  emit({});
  await vi.waitFor(() => expect(row()).toBeNull());
  expect(buttons[1].disabled).toBe(true);
});

it("keeps voice focus and details for the same provider only", async () => {
  const view = {
    seq: 1,
    hosts: [],
    host: "",
    loaded: true,
    profiles: [{ id: "a", name: "Speech" }],
    selected: 0,
    details: "Provider detail",
    can_refresh: true,
  };
  const { host, emit } = mount(VoiceSection, () => ({ view, media: false }));
  const row = () => host.querySelector<HTMLButtonElement>(".voice-item");
  await vi.waitFor(() => expect(row()).toBeTruthy());
  const first = row()!;
  first.focus();
  emit(structuredClone({ ...view, seq: 2 }));
  expect(document.activeElement).toBe(first);
  const busy = { ...view, seq: 3, loaded: false, can_refresh: false, details: "" };
  emit(busy);
  expect(row()).toBe(first);
  expect(first.disabled).toBe(true);
  expect(host.textContent).toContain("Provider detail");
  emit({ ...busy, seq: 4, host: "other" });
  expect(host.textContent).not.toContain("Provider detail");
  expect(row()).not.toBe(first);
});

// WhiteWh fork: the fork keeps its own Model servers form (msf-*).
it.skip("does not replace a focused key field when a saved model server arrives", async () => {
  let finish!: () => void;
  const servers = new Promise((resolve) => {
    finish = () => resolve([{ name: "Server", base_url: "https://example.org", has_key: true }]);
  });
  const { host } = mount(ModelServersSection, () => servers);
  const key = host.querySelector<HTMLInputElement>("#msf-key")!;
  key.focus();
  finish();
  await vi.waitFor(() => expect(host.querySelector(".ms-server-list li")).toBeTruthy());
  expect(document.activeElement).toBe(key);
  expect(host.querySelector("#msf-key")).toBe(key);
});

it("shows progress in the existing update comparison slot", async () => {
  let busy = false;
  const { host } = mount(UpdatesSection, () => ({
    ...emptyUpdatesView(),
    busy,
    comparison: { source: busy ? "Checking" : "Current" },
  }));
  const line = () => host.querySelector(".updates-comparison");
  await vi.waitFor(() => expect(line()?.textContent).toBe("Current"));
  const first = line();
  busy = true;
  await refreshUpdates();
  expect(line()).toBe(first);
  expect(line()?.textContent).toBe("Checking");
});
