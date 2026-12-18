// @vitest-environment happy-dom
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { createComponent, createSignal } from "solid-js";
import { render } from "solid-js/web";
import type { CreationCard } from "../../types";
const state = vi.hoisted(() => ({ read: null as unknown as () => CreationCard, write: null as unknown as (card: CreationCard) => void,
  details: undefined as string | undefined }));
const calls = vi.hoisted(() => ({ edit: vi.fn(), action: vi.fn(), hide: vi.fn(), back: vi.fn(), recover: vi.fn(), copy: vi.fn(async () => {}), toast: vi.fn() }));
vi.mock("../../store/creations", () => ({ selectedCard: () => state.read(), cardVersion: () => state.read().state,
  creationDetailsText: async () => state.details ?? state.read().error, editChoices: calls.edit, runCreationAction: calls.action,
  recoverCreation: calls.recover, hideCreation: calls.hide, returnToFilters: calls.back }));
vi.mock("../../store/ui", () => ({ now: () => 1000, toast: calls.toast }));
vi.mock("../../store/catalog", () => ({ agentKind: (cmd: string) => cmd }));
vi.mock("../../store/machines", () => ({ machineCards: { mac: { platform: "macos" }, linux: { platform: "linux" } } }));
vi.mock("../../bridge", () => ({ copyText: calls.copy }));
vi.mock("../../i18n", () => ({ tr: (text: string, value?: string) => value ? text.replace("%1", value) : text, trNoop: (text: string) => text }));
import { CreationPanel } from "./CreationPanel";
import { WORKTREE_STORE_COMMAND, WORKTREE_STORE_REFUSED } from "./creations-ui";
let dispose: (() => void) | undefined;
const failed = (): CreationCard => ({ id: "original", launch_id: "original-launch", tag: "example", cmd: "codex", account: "", group: "",
  host: "", machine: "fixture", target: "/srv/repo", state: "failed", caption: "Creation failed", created: 1000,
  error: "This session already has an account. Choose a new session name.", show_pending: true,
  launch_dispatched: true, stop_requested: false, worktree_receipts: false, can_resume: false, can_edit: true, bound_session: "" });
beforeEach(() => { vi.clearAllMocks(); const [read, write] = createSignal(failed()); state.read = read; state.write = write; state.details = undefined; });
afterEach(() => { dispose?.(); dispose = undefined; document.body.replaceChildren(); });
const mount = () => { const host = document.createElement("div"); document.body.append(host); dispose = render(() => createComponent(CreationPanel, {}), host); return host; };
const flush = async () => { for (let i = 0; i < 5; i++) await Promise.resolve(); };

it("shows a confirmed failure reason and Edit choices without offering an original replay", async () => {
  const host = mount(); await flush();
  expect(host.textContent).toContain("Creation failed");
  expect(host.querySelector("textarea")?.value).toContain("already has an account");
  const buttons = [...host.querySelectorAll<HTMLButtonElement>("button")];
  const edit = buttons.find((b) => b.textContent === "Edit choices…")!;
  expect(edit).toBeDefined(); expect(buttons.some((b) => b.textContent === "Continue setup")).toBe(false);
  expect(buttons.some((b) => b.textContent === "Check result")).toBe(false);
  edit.click(); expect(calls.edit).toHaveBeenCalledExactlyOnceWith("original");
  buttons.find((b) => b.textContent === "Hide status")!.click();
  expect(calls.hide).toHaveBeenCalledExactlyOnceWith("original"); expect(calls.action).not.toHaveBeenCalled();
});

it("offers the fixed command and native recovery only on the eligible refused card", async () => {
  state.write({ ...failed(), error: WORKTREE_STORE_REFUSED, launch_dispatched: false,
    worktree_refusal_id: "d3384dcc-df91-440a-816e-e649aa7ba4ea", worktree_recovery: true,
    worktree_recovery_error: "Open a terminal on this Mac", can_resume: false });
  const host = mount(); await flush();
  expect(host.textContent).toContain("The clone is kept");
  expect(host.textContent).toContain("earlier results stay unconfirmed");
  expect(host.textContent).toContain("The separate store could not be opened: Open a terminal on this Mac");
  const buttons = [...host.querySelectorAll<HTMLButtonElement>("button")];
  expect(buttons.some(button => button.textContent === "Continue setup")).toBe(false);
  buttons.find(button => button.textContent === "Copy")!.click();
  expect(calls.copy).toHaveBeenCalledExactlyOnceWith(WORKTREE_STORE_COMMAND);
  buttons.find(button => button.textContent === "Open a separate store")!.click();
  expect(calls.recover).toHaveBeenCalledExactlyOnceWith("original");
});

it("offers native confirmation on the recorded Mac without a local command or automatic restart", async () => {
  const card = { ...failed(), host: "mac", machine: "Fixture peer", error: WORKTREE_STORE_REFUSED,
    launch_dispatched: false, worktree_refusal_id: "d3384dcc-df91-440a-816e-e649aa7ba4ea", worktree_recovery: true,
    destination: "/fixture/repo-work", branch: "fixture-work" };
  state.write(card);
  const host = mount(); await flush();
  expect(host.textContent).toContain("Open a separate store on mac");
  expect(host.textContent).toContain("/fixture/repo-work");
  expect(host.textContent).toContain("fixture-work");
  expect(host.textContent).not.toContain(WORKTREE_STORE_COMMAND);
  expect(calls.recover).not.toHaveBeenCalled();
  const button = (label: string) => [...host.querySelectorAll("button")].find(b => b.textContent === label);
  expect(button("Copy")).toBeUndefined();
  expect(button("Continue setup")).toBeUndefined();
  button("Open a separate store")!.click();
  expect(calls.recover).toHaveBeenCalledExactlyOnceWith("original");
  state.write({ ...card, worktree_recovery_error: "Machine changed" }); await flush();
  expect(host.querySelector('[role="alert"]')?.textContent).toContain("Machine changed");
  state.write({ ...card, state: "store_ready", worktree_store_ready: true, worktree_recovery: false }); await flush();
  expect(button("Open a separate store")).toBeUndefined();
  expect(button("Recreate…")).toBeDefined();
  expect(calls.action).not.toHaveBeenCalled();
  expect(calls.edit).not.toHaveBeenCalled();
});

it.each(["mac", "linux", "unknown-platform"])("retains guidance without a verified Mac target on peer %s", async computer => {
  state.write({ ...failed(), host: computer, machine: "Fixture peer", error: WORKTREE_STORE_REFUSED, launch_dispatched: false,
    worktree_refusal_id: "d3384dcc-df91-440a-816e-e649aa7ba4ea", worktree_recovery: computer !== "mac" });
  state.details = `${WORKTREE_STORE_REFUSED}\n\nWorktree destination: /fixture/repo-work\nBranch: fixture-work`;
  const host = mount(); await flush();
  expect(host.querySelector("textarea")?.value).toContain("Worktree destination: /fixture/repo-work\nBranch: fixture-work");
  expect(host.textContent).toContain(`Worktree records are on ${computer}.`);
  expect(host.textContent).toContain("Check the original store, earlier destination and branch on that computer");
  expect(host.textContent).toContain("Earlier results stay unconfirmed.");
  const buttons = [...host.querySelectorAll<HTMLButtonElement>("button")];
  expect(buttons.some(button => ["Copy", "Open a separate store", "Continue setup"].includes(button.textContent ?? ""))).toBe(false);
  expect(host.textContent).not.toContain(WORKTREE_STORE_COMMAND);
  expect(calls.copy).not.toHaveBeenCalled();
  expect(calls.recover).not.toHaveBeenCalled();
});

it("keeps an unconfirmed peer result on its original request without store recovery guidance", async () => {
  state.write({ ...failed(), host: "mac", state: "unknown", error: WORKTREE_STORE_REFUSED, can_edit: false,
    launch_dispatched: false, worktree_pending: true });
  const host = mount(); await flush();
  expect(host.textContent).not.toContain("Worktree records are on");
  expect(host.textContent).not.toContain(WORKTREE_STORE_COMMAND);
  expect([...host.querySelectorAll("button")].find(button => button.textContent === "Check result")).toBeDefined();
});

it.each(["store_ready", "storage_error"] as const)("leaves only Recreate for a recovered store in %s", async (phase) => {
  state.write({ ...failed(), state: phase, caption: phase === "store_ready" ? "Store ready" : "Could not save creation", launch_dispatched: false,
    worktree_refusal_id: "d3384dcc-df91-440a-816e-e649aa7ba4ea", worktree_store_ready: true,
    can_resume: false, can_edit: true });
  const host = mount(); await flush();
  expect(host.textContent).toContain("The separate worktree receipt store is ready");
  const buttons = [...host.querySelectorAll<HTMLButtonElement>("button")];
  expect(buttons.some(button => ["Open a separate store", "Copy", "Continue setup", "Edit choices…", "Stop creating"].includes(button.textContent ?? ""))).toBe(false);
  buttons.find(button => button.textContent === "Recreate…")!.click();
  expect(calls.edit).toHaveBeenCalledExactlyOnceWith("original");
  expect(calls.recover).not.toHaveBeenCalled();
});

it("keeps an uncertain original check-only, without edit, Continue or automatic delivery", async () => {
  state.write({ ...failed(), state: "unknown", caption: "Creation result unknown", can_edit: false });
  const host = mount(); await flush();
  const buttons = [...host.querySelectorAll<HTMLButtonElement>("button")];
  expect(buttons.some((b) => b.textContent === "Edit choices…")).toBe(false);
  expect(buttons.some((b) => b.textContent === "Continue setup")).toBe(false);
  expect(calls.action).not.toHaveBeenCalled();
  buttons.find((b) => b.textContent === "Check result")!.click();
  expect(calls.action).toHaveBeenCalledExactlyOnceWith("original", "check");
  expect(calls.edit).not.toHaveBeenCalled();
});


it.each(["unknown", "recover"])("lets an explicit Stop retry its metadata fence from %s", async (phase) => {
  state.write({ ...failed(), state: phase, launch_dispatched: false, stop_requested: true, worktree_pending: true, can_edit: false });
  const host = mount(); await flush();
  const stop = [...host.querySelectorAll<HTMLButtonElement>("button")].find((b) => b.textContent === "Stop creating")!;
  expect(stop.disabled).toBe(false); stop.click();
  expect(calls.action).toHaveBeenCalledExactlyOnceWith("original", "stop");
});

it("shows stopped but historically unknown setup with separate Recreate and dismissal", async () => {
  state.write({ ...failed(), state: "stopped", caption: "Creation stopped", launch_dispatched: false,
    worktree_pending: true, worktree_fenced: true, stop_requested: true,
    error: "Further starts are fenced. The earlier attempt's outcome is unknown. Review the destination.", can_edit: true });
  const host = mount(); await flush();
  expect(host.querySelector("textarea")?.value).toContain("outcome is unknown");
  const buttons = [...host.querySelectorAll<HTMLButtonElement>("button")];
  expect(buttons.some((b) => b.textContent === "Continue setup" || b.textContent === "Stop creating")).toBe(false);
  buttons.find((b) => b.textContent === "Recreate…")!.click();
  expect(calls.edit).toHaveBeenCalledExactlyOnceWith("original");
  buttons.find((b) => b.textContent === "Hide status")!.click();
  expect(calls.hide).toHaveBeenCalledExactlyOnceWith("original");
  expect(calls.action).not.toHaveBeenCalled();
});

it("shows one folder, real stages and a stable expandable log while the operation advances", async () => {
  const running: CreationCard = { ...failed(), project: "Example", destination: "/fixture/work", target: "/fixture/work",
    branch: "work", state: "launching", caption: "Starting agent…", created: 950, updated: 998, error: "",
    previous_steps: [{ caption: "Queued", at: 950 }, { caption: "Verifying checkout…", at: 998 }], can_edit: false };
  state.details = "Full native diagnostics";
  state.write(running);
  const host = mount(); await flush();
  expect(host.querySelector(".cr-timer")?.textContent).toBe("0:50");
  expect(host.querySelector(".cr-location")?.textContent?.split("/fixture/work")).toHaveLength(2);
  expect(host.querySelector(".cr-steps")?.children).toHaveLength(3);
  expect(host.querySelector("[aria-current=step]")?.textContent).toContain("Starting agent…");
  expect(host.querySelector(".cr-spin")).not.toBeNull();
  const log = host.querySelector("details")!;
  expect(log.open).toBe(false);
  log.open = true;
  state.write({ ...running, state: "confirming", caption: "Confirming session…", updated: 966 });
  await flush();
  expect(log.open).toBe(true);
  expect(host.querySelector("textarea")?.value).toBe("Full native diagnostics");
  expect(host.textContent).toContain("taking longer than usual");
  state.write({ ...failed(), id: "another" });
  await flush();
  expect(log.open).toBe(false);
  expect(host.querySelector(".cr-spin")).toBeNull();
  expect(host.querySelector(".cr-note")?.textContent).toContain("already has an account");
});

it("keeps an unknown launch visibly unconfirmed even without native history", async () => {
  state.write({ ...failed(), state: "unknown", caption: "Creation result unknown", error: "Review this request." });
  const host = mount(); await flush();
  expect(host.querySelector(".cr-progress")?.getAttribute("data-tone")).toBe("review");
  expect(host.querySelector(".cr-spin")).toBeNull();
  expect(host.querySelector(".cr-steps")?.children).toHaveLength(1);
  const check = [...host.querySelectorAll("button")].find(b => b.textContent === "Check result")!;
  check.click();
  expect(calls.action).toHaveBeenCalledExactlyOnceWith("original", "check");
});
