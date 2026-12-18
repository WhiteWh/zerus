// @vitest-environment happy-dom
import { afterEach, expect, it, vi } from "vitest";
import { createComponent, createSignal } from "solid-js";
import { render } from "solid-js/web";
import { composer } from "../../store/composer";
import { composerCheckDelivery } from "../../bridge";
import type { DeliveryObservation, SkipWaiting } from "../../types";
import { DeliveryHeader, OutboxActions, OutboxScope } from "./OutboxMessage";
import type { ActivityItem, LocalItem, OutboxItem } from "./types";

vi.mock("../../bridge", () => ({ composerCheckDelivery: vi.fn() }));
vi.mock("../../i18n", () => ({ tr: (source: string, ...values: unknown[]) => values.reduce<string>((text, value, index) =>
  text.replace(`%${index + 1}`, String(value)), source) }));
vi.mock("../../store/composer", () => ({ composer: {
  view: () => undefined, reviewColdQueue: vi.fn(),
  operationLocked: () => false, waitingMessages: () => [], removeWaiting: vi.fn(), skipWaitingBinding: vi.fn(),
  clearedWaitingBinding: vi.fn(),
} }));
vi.mock("../../store/ui", () => ({ setDetailTab: vi.fn() }));

let dispose: (() => void) | undefined;
afterEach(() => { dispose?.(); document.body.replaceChildren(); vi.restoreAllMocks(); vi.clearAllMocks(); });

function skipFixture() {
  const head: OutboxItem = { handle: 7, request_id: "original", run_id: "run", conversation_id: "conversation",
    state: "unknown", preview: "Original text", can_check_delivery: true };
  const follower: OutboxItem = { ...head, request_id: "follower", preview: "Follower text", state: "waiting", can_check_delivery: false,
    blockedBy: { requestId: head.request_id, preview: head.preview } };
  const rows = () => [head, follower];
  vi.spyOn(composer, "waitingMessages").mockImplementation(rows);
  const binding: SkipWaiting = { handle: head.handle, key: "key", target: { computer: "studio", name: "claude/sample-project/review", run_id: "run", conversation_id: "conversation" },
    selection_epoch: 1, route_revision: 1, queue_revision: 1, queue: [[head.request_id, "unknown"], [follower.request_id, "waiting"]] };
  vi.mocked(composer.skipWaitingBinding).mockImplementation((_, id) => id === head.request_id ? binding : undefined);
  const host = document.createElement("div"); document.body.append(host);
  dispose = render(() => createComponent(OutboxScope.Provider, {
    value: { rows, done: vi.fn() },
    get children() { return [head, follower].map((item) => [
      createComponent(DeliveryHeader, { outbox: item }), createComponent(OutboxActions, { item }),
    ]); },
  }), host);
  return { head, follower, rows, binding, host,
    skip: () => host.querySelector<HTMLButtonElement>('[aria-label="Skip and continue…"]')!,
    restore: () => [...host.querySelectorAll<HTMLButtonElement>("button")].find((button) => button.textContent === "Skip and restore draft") };
}

it("shows the Unknown blocking original and safe recovery without blaming follower readiness", () => {
  const f = skipFixture();
  const stamps = () => [...f.host.querySelectorAll(".act-stamp")];
  expect(stamps()).toHaveLength(2);
  expect(stamps()[1].getAttribute("title")).toBeNull();
  expect(f.host.textContent).toContain("Waiting on the first queued message (delivery not confirmed): Original text");
  expect(f.host.textContent).not.toContain("Waiting on the first queued message (delivery not confirmed): Follower text");
  expect([...f.host.querySelectorAll("button")].filter(button => button.textContent === "Check delivery")).toHaveLength(1);
  expect(f.skip().textContent).toBe("Skip and continue…");
  expect(f.rows()).toEqual([f.head, f.follower]);
  expect(composerCheckDelivery).not.toHaveBeenCalled();
  expect(composer.removeWaiting).not.toHaveBeenCalled();
});

it("says a head that was not sent holds the queue, on the messages behind it", () => {
  const head: OutboxItem = { handle: 7, request_id: "original", run_id: "run", conversation_id: "conversation",
    state: "failed", preview: "Editor crashed" };
  const follower: OutboxItem = { ...head, request_id: "follower", preview: "Follower text", state: "waiting",
    blockedBy: { requestId: head.request_id, preview: head.preview, failed: true } };
  vi.spyOn(composer, "waitingMessages").mockImplementation(() => [head, follower]);
  const host = document.createElement("div"); document.body.append(host);
  dispose = render(() => createComponent(OutboxScope.Provider, {
    value: { rows: () => [head, follower], done: vi.fn() },
    get children() { return createComponent(OutboxActions, { item: follower }); },
  }), host);
  expect(host.textContent).toContain("The first queued message was not sent and holds this queue. Remove it or send it again: Editor crashed");
  expect(host.textContent).not.toContain("delivery not confirmed");
});

it("checks only the original Unknown Activity head and discards an observation after a scope change", async () => {
  const head: OutboxItem = { handle: 7, request_id: "00000000-0000-4000-8000-000000000001",
    run_id: "run", conversation_id: "conversation", state: "unknown", preview: "same", can_check_delivery: true };
  const follower: OutboxItem = { ...head, request_id: "00000000-0000-4000-8000-000000000002",
    state: "waiting", can_check_delivery: false };
  const [rows, setRows] = createSignal([head, follower]);
  const done = vi.fn();
  const host = document.createElement("div");
  document.body.append(host);
  dispose = render(() => createComponent(OutboxScope.Provider, {
    value: { rows, done },
    get children() { return [head, follower].map((item) => createComponent(OutboxActions, { item })); },
  }), host);
  const button = () => [...host.querySelectorAll("button")].find((b) => b.textContent === "Check delivery");
  const status = () => host.querySelector('[role="status"]')?.textContent;
  let reply!: (result: DeliveryObservation) => void;
  vi.mocked(composerCheckDelivery).mockImplementation(() => new Promise((resolve) => { reply = resolve; }));
  expect([...host.querySelectorAll("button")].filter((b) => b.textContent === "Check delivery")).toHaveLength(1);
  button()!.click();
  expect(button()?.disabled).toBe(true);
  button()!.click();
  expect(composerCheckDelivery).toHaveBeenCalledExactlyOnceWith(head.handle, head.request_id);
  reply("accepted");
  await vi.waitFor(() => expect(status()).toContain("does not confirm the model read"));
  for (const [result, text] of [
    ["no_input", "Confirmed: no input was offered for this message."],
    ["unresolved", "Delivery remains unconfirmed."],
  ] as const) {
    button()!.click();
    reply(result);
    await vi.waitFor(() => expect(status()).toBe(text));
  }
  expect(rows()).toEqual([head, follower]);
  expect(done).not.toHaveBeenCalled();

  button()!.click();
  setRows([{ ...head, conversation_id: "replacement", can_check_delivery: false }, follower]);
  reply("no_input");
  await Promise.resolve();
  expect(button()).toBeUndefined();
  expect(status()).toBeUndefined();
});


it.each(["unresolved", "no_input"] as const)("offers the skipped original as an editable draft after %s without sending", async (observation) => {
  const f = skipFixture();
  vi.mocked(composerCheckDelivery).mockResolvedValue(observation);
  [...f.host.querySelectorAll<HTMLButtonElement>("button")].find((button) => button.textContent === "Check delivery")!.click();
  await vi.waitFor(() => expect(f.host.querySelector('[role="status"]')?.textContent).toBe(observation === "unresolved"
    ? "Delivery remains unconfirmed." : "Confirmed: no input was offered for this message."));
  f.skip().click();
  expect(f.host.querySelector('.act-outbox-confirm')?.textContent).toContain("may already have reached the agent");
  expect(f.host.querySelector('.act-outbox-confirm')?.textContent).toContain("Existing draft content is kept and nothing is sent automatically");
  f.restore()!.click();
  expect(composer.removeWaiting).toHaveBeenCalledExactlyOnceWith(f.head.handle, f.head.request_id,
    { kind: "skip_unknown", binding: f.binding, restore: true });
  expect(composerCheckDelivery).toHaveBeenCalledOnce();
});

it("offers no draft restoration before a Check result or while Check is in flight", async () => {
  const f = skipFixture();
  let reply!: (result: DeliveryObservation) => void;
  vi.mocked(composerCheckDelivery).mockImplementation(() => new Promise((resolve) => { reply = resolve; }));
  f.skip().click();
  expect(f.restore()).toBeUndefined();
  [...f.host.querySelectorAll<HTMLButtonElement>("button")].find((button) => button.textContent === "Check delivery")!.click();
  expect(f.restore()).toBeUndefined();
  reply("no_input");
  await vi.waitFor(() => expect(f.restore()).toBeDefined());
  const restore = f.restore()!;
  [...f.host.querySelectorAll<HTMLButtonElement>("button")].find((button) => button.textContent === "Check delivery")!.click();
  expect(f.restore()).toBeUndefined();
  restore.click();
  expect(composer.removeWaiting).not.toHaveBeenCalled();
});

it("offers no draft restoration after Check delivery observes Accepted", async () => {
  const f = skipFixture();
  vi.mocked(composerCheckDelivery).mockResolvedValue("accepted");
  [...f.host.querySelectorAll<HTMLButtonElement>("button")].find((button) => button.textContent === "Check delivery")!.click();
  await vi.waitFor(() => expect(f.host.querySelector('[role="status"]')?.textContent).toContain("Native acceptance observed"));
  f.skip().click();
  expect(f.restore()).toBeUndefined();
  expect(f.host.querySelector('.act-outbox-confirm')?.textContent).not.toContain("Existing draft content is kept");
});


it("skips only the confirmed current Unknown blocking original, preserving cancellation and stale-scope guards", () => {
  const head: OutboxItem = { handle: 7, request_id: "00000000-0000-4000-8000-000000000001",
    run_id: "run", conversation_id: "conversation", state: "unknown", preview: "same" };
  const follower: OutboxItem = { ...head, request_id: "00000000-0000-4000-8000-000000000002", state: "waiting" };
  const [rows, setRows] = createSignal([head, follower]);
  vi.spyOn(composer, "waitingMessages").mockImplementation(rows);
  const binding: SkipWaiting = { handle: head.handle, key: "draft-key", target: { computer: "studio", name: "claude/sample-project/review", run_id: "run", conversation_id: "conversation" },
    selection_epoch: 4, route_revision: 2, queue_revision: 1, queue: [[head.request_id, "unknown"], [follower.request_id, "waiting"]] };
  const [nativeBinding, setNativeBinding] = createSignal<SkipWaiting | undefined>(binding);
  vi.mocked(composer.skipWaitingBinding).mockImplementation((handle, request) =>
    handle === head.handle && request === head.request_id ? nativeBinding() : undefined);
  const done = vi.fn();
  const host = document.createElement("div"); document.body.append(host);
  dispose = render(() => createComponent(OutboxScope.Provider, {
    value: { rows, done },
    get children() { return [head, follower].map((item) => createComponent(OutboxActions, { item })); },
  }), host);
  const skip = () => host.querySelector<HTMLButtonElement>('[aria-label="Skip and continue…"]');
  const confirm = () => host.querySelector<HTMLButtonElement>('.act-outbox-confirm button:last-child');
  expect(skip()?.textContent).toBe("Skip and continue…");
  expect(host.querySelectorAll('[aria-label="Remove from Zerus queue…"]')).toHaveLength(1);
  skip()!.click();
  expect(host.querySelector('.act-outbox-confirm')?.textContent).toContain("without being sent again");
  expect(host.querySelector('.act-outbox-confirm')?.textContent).toContain("may already have reached the agent");
  expect(host.querySelector('.act-outbox-confirm')?.textContent).toContain("Later queued messages can then proceed");
  host.querySelector<HTMLButtonElement>('.act-outbox-confirm button')!.click();
  expect(confirm()).toBeNull();
  expect(composer.removeWaiting).not.toHaveBeenCalled();
  skip()!.click();
  host.querySelector('.act-outbox-confirm')!.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
  expect(confirm()).toBeNull();
  for (const stale of [
    [{ ...head, conversation_id: "other" }, follower],
    [{ ...head, run_id: "new-run" }, follower],
    [{ ...head, handle: 8 }, { ...follower, handle: 8 }],
    [{ ...head, request_id: "00000000-0000-4000-8000-000000000003" }, follower],
    [{ ...head, target_changed: true }, follower],
    [],
    [follower, head],
    [{ ...head, state: "waiting" as const }, follower],
    [head],
  ]) {
    setRows([head, follower]); skip()!.click();
    const oldConfirm = confirm()!;
    setRows(stale); oldConfirm.click();
    expect(confirm()).toBeNull();
    expect(composer.removeWaiting).not.toHaveBeenCalled();
    expect(done).not.toHaveBeenCalled();
  }
  setRows([follower, head]);
  expect(skip()).toBeNull();
  expect(host.querySelectorAll('[aria-label="Remove from Zerus queue…"]')).toHaveLength(2);
  setRows([head, follower]);
  for (const staleBinding of [
    { ...binding, selection_epoch: 5 },
    { ...binding, queue_revision: 2 },
    { ...binding, route_revision: 3 },
    { ...binding, target: { ...binding.target, conversation_id: "changed" } },
  ]) {
    setNativeBinding(binding); skip()!.click(); const staleBindingConfirm = confirm()!;
    setNativeBinding(staleBinding); staleBindingConfirm.click();
    expect(confirm()).toBeNull();
    expect(composer.removeWaiting).not.toHaveBeenCalled();
  }
  setNativeBinding(binding);
  skip()!.click(); const staleQueueConfirm = confirm()!;
  setNativeBinding({ ...binding, queue: [[head.request_id, "waiting"], [follower.request_id, "waiting"]] }); staleQueueConfirm.click();
  expect(confirm()).toBeNull();
  expect(composer.removeWaiting).not.toHaveBeenCalled();
  setNativeBinding(binding);
  skip()!.click(); confirm()!.click();
  expect(composer.removeWaiting).toHaveBeenCalledExactlyOnceWith(head.handle, head.request_id,
    { kind: "skip_unknown", binding });
  expect(composerCheckDelivery).not.toHaveBeenCalled();
  expect(done).toHaveBeenCalledOnce();
  expect(rows()).toEqual([head, follower]);
});


it("binds ordinary removal to its reviewed queue and never falls back after a refused Skip", async () => {
  const head: OutboxItem = { handle: 7, request_id: "original", run_id: "run", conversation_id: "conversation", state: "unknown", preview: "same" };
  const follower: OutboxItem = { ...head, request_id: "follower", state: "waiting" };
  const rows = () => [head, follower];
  const binding: SkipWaiting = { handle: 7, key: "key", target: { computer: "studio", name: "claude/sample-project/review", run_id: "run", conversation_id: "conversation" },
    selection_epoch: 1, route_revision: 1, queue_revision: 1, queue: [[head.request_id, "unknown"], [follower.request_id, "waiting"]] };
  vi.mocked(composer.skipWaitingBinding).mockImplementation((_, id) => id === head.request_id ? binding : undefined);
  follower.binding = binding;
  const refused = vi.fn();
  vi.mocked(composer.removeWaiting).mockImplementation(async (_h, _id, intent) => { if (intent?.kind === "skip_unknown") refused(); });
  const host = document.createElement("div"); document.body.append(host);
  dispose = render(() => createComponent(OutboxScope.Provider, {
    value: { rows, done: vi.fn() },
    get children() { return [head, follower].map((item) => createComponent(OutboxActions, { item })); },
  }), host);
  host.querySelector<HTMLButtonElement>('[aria-label="Remove from Zerus queue…"]')!.click();
  host.querySelector<HTMLButtonElement>('.act-outbox-confirm button:last-child')!.click();
  expect(composer.removeWaiting).toHaveBeenCalledExactlyOnceWith(follower.handle, follower.request_id,
    { kind: "change", binding, action: { kind: "remove" } });
  vi.mocked(composer.removeWaiting).mockClear();
  host.querySelector<HTMLButtonElement>('[aria-label="Skip and continue…"]')!.click();
  host.querySelector<HTMLButtonElement>('.act-outbox-confirm button:last-child')!.click();
  await Promise.resolve();
  expect(refused).toHaveBeenCalledOnce();
  expect(composer.removeWaiting).toHaveBeenCalledExactlyOnceWith(head.handle, head.request_id, { kind: "skip_unknown", binding });
});

it("distinguishes confirmed queue admission, terminal submission and native history in one delivery slot", () => {
  const local: LocalItem = { id: "m", stamp: "Sent", sent: true, error: "", uncertain: false, actions: [], inspectLabel: "", available: [] };
  const rows: Partial<ActivityItem>[] = [
    { local: { ...local, transport: "codex-queue", stampHint: "Accepted into the Codex queue" } },
    { local: { ...local, transport: "terminal", stampHint: "Submitted to terminal" } },
    { receipt: "Sent", terminalReceipt: true }, { receipt: "Sent" },
  ];
  const host = document.body.appendChild(document.createElement("div"));
  dispose = render(() => rows.map((row, i) => createComponent(DeliveryHeader, {
    item: { id: String(i), kind: "user", at: "14:30", ...row },
  })), host);
  expect([...host.querySelectorAll<HTMLElement>("[data-delivery]")].map(e => [e.dataset.delivery, e.textContent])).toEqual([
    ["waiting", "Queued in Codex"], ["sent", "Sent to terminal"], ["sent", "Sent to terminal"], ["sent", "Sent"],
  ]);
  expect(host.querySelectorAll(".act-time")).toHaveLength(4);
});
