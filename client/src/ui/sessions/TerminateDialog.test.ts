// @vitest-environment happy-dom
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { createComponent, createSignal, Show } from "solid-js";
import { render } from "solid-js/web";
import type { ActionRow } from "./actions-ui";

const calls = vi.hoisted(() => ({ offer: vi.fn(), cancel: vi.fn(), end: vi.fn(), notify: vi.fn(), flag: vi.fn(), save: vi.fn() }));
vi.mock("./SessionPicker", () => ({ SessionPicker: () => null }));
vi.mock("../../bridge", () => ({ terminationCleanupOffer: calls.offer, terminationCleanupCancel: calls.cancel }));
vi.mock("../../store/actions", () => ({
  clearNotice: vi.fn(),
  GONE: "gone", change: vi.fn(), copyCommand: vi.fn(), copyFolder: vi.fn(), copyName: vi.fn(), copyReference: vi.fn(),
  end: calls.end, forget: vi.fn(), interrupting: () => false, notify: calls.notify, perform: vi.fn(), stillListed: () => true,
  pendingNotifications: () => ({ total: 0, conversation: false }), toggleMute: vi.fn(), updating: () => false,
  targetOf: (row: ActionRow) => ({ computer: row.computer, name: row.name, run_id: row.runId ?? "", conversation_id: row.conversationId ?? "" }),
}));
vi.mock("../../store/batch", () => ({ bindBatchConfirm: vi.fn(), endAfter: vi.fn(), running: () => false }));
vi.mock("../../store/endChildren", () => ({ childOfferFor: () => ({ ending: [], staying: [] }) }));
vi.mock("../../store/settings", () => ({ flag: calls.flag, setSetting: calls.save, settings: {} }));
vi.mock("../../store/sessionForks", () => ({ sessionForks: {} }));
vi.mock("../../store/restores", () => ({ cancelRestoreFollow: vi.fn(), forgetArchived: vi.fn(), refreshArchiveWhenDone: vi.fn(), restoreSession: vi.fn() }));
vi.mock("../../i18n", () => ({ trNoop: (s: string) => s, tr: (s: string, ...args: unknown[]) => s.replace(/%(\d+)/g, (_, n) => String(args[Number(n) - 1])) }));
vi.mock("../lib/icons", () => ({ Icon: () => null }));

import { TerminateDialog } from "./ActionDialogs";
import { toSession } from "../../store/catalog";
import { snapshotOf } from "./actions-ui";

let dispose: (() => void) | undefined;
const flush = async () => { for (let i = 0; i < 10; i++) await Promise.resolve(); };
beforeEach(() => { vi.clearAllMocks(); calls.flag.mockReturnValue(false); calls.offer.mockRejectedValue("Unexpected worktree check"); calls.end.mockResolvedValue({ outcome: "done" }); });
afterEach(() => { dispose?.(); dispose = undefined; document.body.replaceChildren(); vi.useRealTimers(); });

function mount(gitWorktree: boolean | undefined, confirmed: boolean) {
  const row = snapshotOf(toSession("", "run:original", {
    name: "codex/example/fresh", git_root: "/repo/tree", cwd: "/repo/tree/src", agent: "codex", state: "running", tracked: true,
    run_id: "original-run", conversation_id: confirmed ? "conversation" : null,
    resumable: confirmed, phase: confirmed ? "interrupted" : "unknown", machine: "fixture", git_worktree: gitWorktree,
  }));
  const host = document.createElement("div"); document.body.append(host);
  const [open, setOpen] = createSignal<ActionRow | undefined>(row);
  dispose = render(() => createComponent(Show, { get when() { return open(); }, keyed: true,
    children: (captured) => createComponent(TerminateDialog, { row: captured as ActionRow, close: () => setOpen(undefined) }),
  }), host);
  return row;
}

it.each([false, true])("ordinary folder has no cleanup check, warning or review and submits its original Terminate once (confirmed %s)", async (confirmed) => {
  const row = mount(false, confirmed); await flush();
  expect(calls.offer).not.toHaveBeenCalled();
  expect(document.querySelector('input[type="checkbox"]')).toBeNull();
  expect(document.querySelector(".terminate-folder")).toBeNull();
  expect(document.body.textContent).not.toContain("Review working folder");
  const stop = [...document.querySelectorAll("button")].find((button) => button.textContent === "Stop and archive")!;
  expect(stop).toBeDefined(); stop.click(); await flush();
  expect(calls.end).toHaveBeenCalledExactlyOnceWith(row, "terminate", undefined);
  expect(document.body.textContent).not.toContain("Terminate session?");
});

it.each([undefined, true])("unreported/linked metadata still checks the original offer (%s)", async (worktree) => {
  calls.offer.mockResolvedValue(null);
  mount(worktree, true); await flush();
  expect(document.querySelector(".terminate-pending")).toBeNull();
  expect(document.querySelector(".terminate-folder")?.textContent).toContain("Folder removal is unavailable");
  expect(calls.offer).toHaveBeenCalledExactlyOnceWith({ computer: "", name: "codex/example/fresh", run_id: "original-run", conversation_id: "conversation" });
  expect(calls.end).not.toHaveBeenCalled();
});

it.each([undefined, true])("no cleanup request before its required native conversation exists (%s)", async (worktree) => {
  mount(worktree, false); await flush();
  expect(calls.offer).not.toHaveBeenCalled();
  expect(document.querySelector(".terminate-folder")).toBeNull();
  expect(document.querySelector('input[type="checkbox"]')).toBeNull();
});

const folderBox = () => document.querySelector<HTMLInputElement>('.terminate-folder input[value=remove]')!;
const keepBox = () => document.querySelector<HTMLInputElement>('.terminate-folder input[value=keep]')!;
const stopButton = () => document.querySelector<HTMLButtonElement>(".solid-danger")!;

it.each([true, false])("shows the choice immediately and requires a fresh click after checking (saved removal %s)", async (saved) => {
  let answer!: (result: { id: string; checked: boolean }) => void;
  calls.flag.mockReturnValue(saved);
  calls.offer.mockReturnValue(new Promise(resolve => { answer = resolve; }));
  const row = mount(true, true);
  const target = document.querySelector(".terminate-name");
  const box = folderBox();
  expect(box.checked).toBe(saved);
  if (!saved) box.click();
  const waiting = stopButton();
  expect(target?.textContent).toBe(row.name);
  expect(document.querySelector(".terminate-pending")?.textContent).toBe("Checking working folder…");
  expect(waiting.disabled).toBe(true);
  expect(waiting.textContent).toBe("Stop and remove folder");
  waiting.click();
  expect(calls.end).not.toHaveBeenCalled();
  answer({ id: "original-review", checked: saved });
  await flush();
  expect(document.querySelector(".terminate-name")).toBe(target);
  expect(folderBox()).toBe(box);
  expect(box.checked).toBe(true);
  expect(waiting.isConnected).toBe(false);
  expect(stopButton().textContent).toBe("Stop and remove folder");
  expect(calls.end).not.toHaveBeenCalled();
  stopButton().click(); await flush();
  expect(calls.end).toHaveBeenCalledExactlyOnceWith(row, "terminate", "original-review");
  expect(calls.cancel).not.toHaveBeenCalled();
});

it.each([false, true])("never selects removal on a late checked response (saved removal %s)", async (saved) => {
  calls.flag.mockReturnValue(saved);
  calls.offer.mockResolvedValue({ id: "late", checked: true, programs: [{ pid: 22, label: "Editor" }] });
  calls.cancel.mockResolvedValue(undefined);
  const row = mount(true, true);
  const box = folderBox();
  if (saved) keepBox().click();
  const archive = stopButton();
  await flush();
  expect(folderBox()).toBe(box);
  expect(box.checked).toBe(false);
  expect(stopButton()).toBe(archive);
  expect(archive.textContent).toBe("Stop and archive");
  expect(document.querySelector(".termination-programs .warn")?.textContent).toContain("1 other program");
  archive.click(); await flush();
  expect(calls.cancel).toHaveBeenCalledExactlyOnceWith("late");
  expect(calls.end).toHaveBeenCalledExactlyOnceWith(row, "terminate", { choice: "keep" });
});

it("keeps removal intent on failure without silently turning a click into archive", async () => {
  calls.flag.mockReturnValue(true);
  calls.offer.mockRejectedValueOnce("unavailable").mockResolvedValueOnce({ id: "retry", checked: false });
  mount(true, true);
  const box = folderBox();
  await flush();
  expect(folderBox()).toBe(box);
  expect(box.checked).toBe(true);
  expect(stopButton().disabled).toBe(true);
  stopButton().click();
  expect(calls.end).not.toHaveBeenCalled();
  document.querySelector<HTMLButtonElement>("#terminate-folder-status > button")!.click(); await flush();
  expect(calls.save).not.toHaveBeenCalled();
  expect(box.checked).toBe(true);
  expect(stopButton().disabled).toBe(false);
  expect(calls.end).not.toHaveBeenCalled();
});

it("uses the native worktree root and hands off unowned removal without any program permit", async () => {
  calls.offer.mockResolvedValue({ id: null, root: "/native/tree", manual: {
    changes: 0, untracked: 0, ignored_count: 7, ignored_size: "39 MiB", ignored: ["outside/cache"],
  } });
  const row = mount(true, true);
  expect(document.querySelector(".terminate-path")?.textContent).toBe("/repo/tree");
  folderBox().click(); await flush();
  expect(document.querySelector(".terminate-path")?.textContent).toBe("/native/tree");
  expect(document.body.textContent).toContain("39 MiB");
  expect(stopButton().textContent).toBe("Stop and review removal…");
  stopButton().click(); await flush();
  expect(calls.end).toHaveBeenCalledExactlyOnceWith(row, "terminate", { choice: "review", root: "/native/tree" });
  expect(calls.save).not.toHaveBeenCalled();
  expect(calls.cancel).not.toHaveBeenCalled();
});

it("expires the original permit, releases it before a recheck and requires fresh confirmation", async () => {
  vi.useFakeTimers();
  calls.flag.mockReturnValue(true);
  calls.offer.mockResolvedValueOnce({ id: "expired", remaining_millis: 10_000 })
    .mockResolvedValueOnce({ id: "new", remaining_millis: 300_000 });
  calls.cancel.mockResolvedValue(undefined);
  const row = mount(true, true); await flush();
  expect(stopButton().disabled).toBe(false);
  await vi.advanceTimersByTimeAsync(5001);
  expect(stopButton().disabled).toBe(true);
  document.querySelector<HTMLButtonElement>("#terminate-folder-status > button")!.click(); await flush();
  expect(calls.cancel).toHaveBeenCalledExactlyOnceWith("expired");
  expect(calls.end).not.toHaveBeenCalled();
  stopButton().click(); await flush();
  expect(calls.end).toHaveBeenCalledExactlyOnceWith(row, "terminate", "new");
});

it.each([false, true])("archive waits for pending cleanup cancellation before claiming End (saved removal %s)", async (saved) => {
  calls.flag.mockReturnValue(saved);
  let offer!: (value: { id: string; checked: boolean; programs: [] }) => void;
  let released!: () => void;
  calls.offer.mockReturnValue(new Promise((resolve) => { offer = resolve; }));
  calls.cancel.mockReturnValue(new Promise<void>((resolve) => { released = resolve; }));
  const row = mount(true, true); await flush();
  if (saved) keepBox().click();
  const stop = [...document.querySelectorAll("button")].find((button) => button.classList.contains("solid-danger"))!;
  expect(stop.textContent).toBe("Stop and archive");
  stop.click(); await flush();
  expect(calls.save).not.toHaveBeenCalled();
  expect(calls.end).not.toHaveBeenCalled();
  offer({ id: "pending-original-review", checked: saved, programs: [] }); await flush();
  expect(calls.cancel).toHaveBeenCalledExactlyOnceWith("pending-original-review");
  expect(calls.end).not.toHaveBeenCalled();
  released(); await flush();
  expect(calls.end).toHaveBeenCalledExactlyOnceWith(row, "terminate", { choice: "keep" });
});

it("failed cancellation of a late cleanup offer never dispatches ordinary End", async () => {
  let offer!: (value: { id: string; checked: boolean; programs: [] }) => void;
  calls.offer.mockReturnValue(new Promise((resolve) => { offer = resolve; }));
  calls.cancel.mockRejectedValue("The original review could not finish.");
  mount(true, true); await flush();
  [...document.querySelectorAll("button")].find((button) => button.classList.contains("solid-danger"))!.click();
  await flush();
  offer({ id: "unconfirmed-review", checked: false, programs: [] }); await flush();
  expect(calls.cancel).toHaveBeenCalledExactlyOnceWith("unconfirmed-review");
  expect(calls.end).not.toHaveBeenCalled();
  expect(calls.notify).toHaveBeenCalledWith("error", "The original review could not finish.", true);
});

it("a stalled optional review reaches guarded End admission after a bounded wait", async () => {
  vi.useFakeTimers();
  calls.offer.mockReturnValue(new Promise(() => {}));
  const row = mount(true, true); await flush();
  [...document.querySelectorAll("button")].find((button) => button.classList.contains("solid-danger"))!.click();
  await flush();
  await vi.advanceTimersByTimeAsync(4999);
  expect(calls.end).not.toHaveBeenCalled();
  await vi.advanceTimersByTimeAsync(1); await flush();
  expect(calls.end).toHaveBeenCalledExactlyOnceWith(row, "terminate", { choice: "keep" });
});
