// @vitest-environment happy-dom
import { afterEach, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import type { ClaudeGatewayView } from "../../../bridge";
import { ClaudeGatewaySection } from "./ClaudeGateway";

const services = vi.hoisted(() => ({ profile: vi.fn(), folder: vi.fn() }));
vi.mock("../../../bridge", () => ({
  inTauri: () => true, claudeGateway: services.profile, pickLocalFolder: services.folder,
}));

const selection = { enabled: true, port: 20128, model: "codex/gpt-fixture" };
const revision = "7db1205a-5a41-4bbe-bd5d-8dca7857f230";
const ready: ClaudeGatewayView = { status: "ready", reason: "verified", default_port: 20128, profile: { selection, revision } };
let dispose: (() => void) | undefined;

afterEach(() => {
  dispose?.();
  dispose = undefined;
  services.profile.mockReset();
  services.folder.mockReset();
  document.body.replaceChildren();
});

function mount(view: ClaudeGatewayView) {
  services.profile.mockResolvedValue(view);
  const host = document.createElement("div");
  document.body.append(host);
  dispose = render(() => createComponent(ClaudeGatewaySection, {}), host);
  return host;
}
const button = (host: HTMLDivElement, text: string) =>
  [...host.querySelectorAll("button")].find((item) => item.textContent === text)!;
const loaded = (host: HTMLDivElement, state: string) => vi.waitFor(() =>
  expect(host.querySelector('[role="status"]')?.textContent).toContain(state));

it("reports an absent local listener with opt-in off", async () => {
  const host = mount({ status: "not_detected", reason: "no_listener", default_port: 20128, profile: null });
  await loaded(host, "Not detected");
  expect(host.querySelector('[role="switch"]')?.getAttribute("aria-checked")).toBe("false");
  expect(button(host, "Start test session").disabled).toBe(true);
  expect(services.profile.mock.calls).toEqual([[{ op: "status" }]]);
});

it("reports a listener without route proof and never starts or prompts for credentials", async () => {
  const host = mount({ ...ready, status: "unconfigured", reason: "route_unverified" });
  await loaded(host, "Unconfigured");
  expect(host.textContent).toContain("exact model route");
  expect(host.querySelector('input[type="password"]')).toBeNull();
  expect(button(host, "Start test session").disabled).toBe(true);
  button(host, "Start test session").click();
  expect(services.profile.mock.calls).toEqual([[{ op: "status" }]]);
  expect(services.folder).not.toHaveBeenCalled();
});

it("refuses confirmation and launch when the approved Claude installation is unavailable", async () => {
  const host = mount({ ...ready, status: "unconfigured", reason: "claude_unavailable" });
  await loaded(host, "Unconfigured");
  expect(host.textContent).toContain("approved Claude Code installation");
  expect(button(host, "Confirm route")).toBeUndefined();
  expect(button(host, "Start test session").disabled).toBe(true);
  expect(services.profile.mock.calls).toEqual([[{ op: "status" }]]);
});

it("opts in explicitly and saves the exact base revision", async () => {
  const host = mount({ ...ready, status: "unconfigured", reason: "disabled", profile: { revision, selection: { ...selection, enabled: false } } });
  await loaded(host, "Unconfigured");
  const toggle = host.querySelector<HTMLButtonElement>('[role="switch"]')!;
  expect(toggle.getAttribute("aria-checked")).toBe("false");
  toggle.click();
  expect(services.profile).toHaveBeenCalledTimes(1);
  button(host, "Save").click();
  expect(services.profile).toHaveBeenLastCalledWith({ op: "set", expected_revision: revision, selection });
  expect(services.folder).not.toHaveBeenCalled();
});

it("keeps the previous confirmation in place but inert while rechecking the route", async () => {
  const pending: ClaudeGatewayView = { ...ready, status: "unconfigured", reason: "route_unverified",
    confirmation_reference: "a".repeat(64) };
  const host = mount(pending);
  await loaded(host, "Unconfigured");
  const confirm = button(host, "Confirm route");
  button(host, "Refresh").click();
  expect(confirm.isConnected).toBe(true);
  expect(confirm.disabled).toBe(true);
  confirm.click();
  expect(services.profile).toHaveBeenCalledTimes(2);
  await vi.waitFor(() => expect(confirm.disabled).toBe(false));
  expect(button(host, "Confirm route")).toBe(confirm);
});

it("requires an explicit confirmation of the saved route and permits revocation", async () => {
  const reference = "a".repeat(64);
  const newRevision = "6f576b2d-e532-4f00-8f05-a1f1a913a7ab";
  const pending: ClaudeGatewayView = { ...ready, status: "unconfigured", reason: "route_unverified",
    confirmation_reference: reference };
  const confirmed: ClaudeGatewayView = { ...ready, reason: "owner_confirmed",
    profile: { selection, revision: newRevision, owner_confirmation: reference } };
  const host = mount(pending);
  await loaded(host, "Unconfigured");
  expect(host.textContent).toContain("fallback disabled");
  expect(button(host, "Start test session").disabled).toBe(true);
  expect(services.profile.mock.calls).toEqual([[{ op: "status" }]]);
  const model = host.querySelector<HTMLInputElement>("#omniroute-model")!;
  model.value = "codex/change";
  model.dispatchEvent(new Event("input", { bubbles: true }));
  expect(button(host, "Confirm route").disabled).toBe(true);
  model.value = selection.model;
  model.dispatchEvent(new Event("input", { bubbles: true }));
  services.profile.mockResolvedValueOnce(confirmed);
  button(host, "Confirm route").click();
  await loaded(host, "Ready (owner-confirmed)");
  expect(services.profile).toHaveBeenLastCalledWith({ op: "confirm_route", expected_revision: revision,
    decision: { action: "confirm", credential_reference: reference } });
  expect(button(host, "Start test session").disabled).toBe(false);
  services.profile.mockResolvedValueOnce(pending);
  button(host, "Revoke confirmation").click();
  await loaded(host, "Unconfigured");
  expect(services.profile).toHaveBeenLastCalledWith({ op: "confirm_route", expected_revision: newRevision,
    decision: { action: "revoke" } });
  expect(button(host, "Start test session").disabled).toBe(true);
  expect(services.folder).not.toHaveBeenCalled();
});

it("requests one disposable launch from a Ready revision after the folder picker returns", async () => {
  const host = mount(ready);
  await loaded(host, "Ready");
  let picked!: (path: string | null) => void;
  services.folder.mockImplementation(() => new Promise((resolve) => { picked = resolve; }));
  services.profile.mockImplementation(async (request) => ({ launch_id: request.launch_id }));
  const start = button(host, "Start test session");
  start.click();
  start.click();
  expect(services.folder).toHaveBeenCalledTimes(1);
  expect(services.profile).toHaveBeenCalledTimes(1);
  picked("/tmp/example-folder");
  await vi.waitFor(() => expect(host.textContent).toContain("Test session requested"));
  expect(services.profile.mock.calls).toEqual([[{ op: "status" }], [{
    op: "launch", revision, directory: "/tmp/example-folder", launch_id: expect.any(String),
  }]]);
});

it("dismisses the folder picker without sending after leaving Settings", async () => {
  const host = mount(ready);
  await loaded(host, "Ready");
  let picked!: (path: string) => void;
  services.folder.mockImplementation(() => new Promise((resolve) => { picked = resolve; }));
  button(host, "Start test session").click();
  dispose?.();
  dispose = undefined;
  picked("/tmp/example-folder");
  await Promise.resolve();
  expect(services.profile.mock.calls).toEqual([[{ op: "status" }]]);
});
