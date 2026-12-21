// @vitest-environment happy-dom
import { readFileSync, writeFileSync } from "node:fs";
import { afterEach, beforeEach, describe, expect, it, onTestFinished, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";

const transport = vi.hoisted(() => ({
  enablesTeams: false,
  language: "en" as "en" | "ru",
  composer: undefined as ((command: string, args?: Record<string, unknown>) => unknown) | undefined,
  parent: vi.fn(async (..._args: unknown[]) => ({} as Record<string, unknown>)),
}));
vi.mock("../../i18n", async (original) => {
  const i18n = await original<typeof import("../../i18n")>();
  const ru = (await import("../../i18n.ru.json")).default;
  return { ...i18n, uiLanguage: () => transport.language, tr: (source: string, ...args: (string | number)[]) =>
    transport.language === "ru" ? i18n.translateWithCatalog(ru, "ru", source, ...args) : i18n.tr(source, ...args) };
});
vi.mock("@tauri-apps/api/core", async (original) => {
  const core = await original<typeof import("@tauri-apps/api/core")>();
  return { ...core, convertFileSrc: (path: string, protocol = "asset") => `${protocol}://localhost/${path}`, invoke: (command: string, args?: Record<string, unknown>) => {
    if (transport.composer) return Promise.resolve(transport.composer(command, args));
    if (transport.enablesTeams && (command === "teams_hidden" || command === "teams_follow")) return Promise.resolve(undefined);
    return core.invoke(command, args);
  } };
});

vi.mock("../../bridge", async (original) => {
  const bridge = await original<typeof import("../../bridge")>();
  // Run the real command wrappers through the recorded Tauri IPC, while
  // keeping unrelated replay-mode subscriptions on their regular test path.
  const withDesktop = <A extends unknown[], R>(invoke: (...args: A) => R) => (...args: A): R => {
    if (!transport.composer) return invoke(...args);
    Object.defineProperty(window, "__TAURI_INTERNALS__", { value: {}, configurable: true });
    try { return invoke(...args); }
    finally { Reflect.deleteProperty(window, "__TAURI_INTERNALS__"); }
  };
  return {
    ...bridge,
    sessionFolderOpen: withDesktop(bridge.sessionFolderOpen), copyText: withDesktop(bridge.copyText),
    composerEdit: withDesktop(bridge.composerEdit), sendMessage: withDesktop(bridge.sendMessage),
    composerRemoveWaiting: withDesktop(bridge.composerRemoveWaiting),
    composerDismissCompactionNotice: withDesktop(bridge.composerDismissCompactionNotice),
    runAction: withDesktop(bridge.runAction),
    queueSendNow: withDesktop(bridge.queueSendNow), localRetry: withDesktop(bridge.localRetry),
    localInspect: withDesktop(bridge.localInspect), localDelete: withDesktop(bridge.localDelete),
    sendAnswer: withDesktop(bridge.sendAnswer), composerAllowRetry: withDesktop(bridge.composerAllowRetry),
    inTauri: () => transport.enablesTeams, setParent: transport.parent,
    activityPort: { follow: vi.fn(async () => {}), unfollow: vi.fn(async () => {}) },
    terminalStatus: vi.fn(async () => ({ supported: true, available: false, reason: "Private fixture", idle: "Fixture terminal", connecting: "Connecting", disconnected: "Disconnected" })),
    inspectSession: vi.fn(async () => null), composerOpen: vi.fn(async () => null),
    attachmentFetch: vi.fn<typeof bridge.attachmentFetch>(),
    attachmentOpen: vi.fn<typeof bridge.attachmentOpen>(),
    sessionFolderStatus: vi.fn(async () => undefined), followTasks: vi.fn(async () => {}),
    reportDetailInvariant: vi.fn(async () => {}),
    archivePage: vi.fn(async () => ({ rows: [], next_cursor: "", previous_cursor: null, total: 0, position: 0 })),
    archivedActivity: vi.fn(async () => ({ events: [], replace_events: true, conversation_id: "archived-conversation", run_id: "archived-run", cleared_conversations: [], cursor: 0, summary: {} })),
  };
});
// The actual TerminalTab and its store still mount. Only xterm's canvas/OS
// renderer is inert in happy-dom; no terminal is connected or receives input.
vi.mock("@xterm/xterm", () => ({ Terminal: class {
  cols = 80; rows = 24; options: Record<string, unknown>; textarea?: HTMLTextAreaElement;
  constructor(options: Record<string, unknown>) { this.options = options; }
  loadAddon() {} onData() {} onBinary() {} onResize() {} attachCustomKeyEventHandler() {} write(_bytes: unknown, done?: () => void) { done?.(); }
  open(host: HTMLElement) { this.textarea = document.createElement("textarea"); host.append(this.textarea); }
  focus() { this.textarea?.focus(); } dispose() { this.textarea?.remove(); } reset() {} paste() {}
} }));
vi.mock("@xterm/addon-fit", () => ({ FitAddon: class { fit() {} } }));

import * as bridge from "../../bridge";
import { App } from "../../App";
import { receive, activity } from "../../store/session";
import { composer } from "../../store/composer";
import { selected, setSelectedKey, setDetailTab, detailTab, setSubagentOpen, setMenu, menu, setStateFilter, setSearch } from "../../store/ui";
import { inspectorTab, type InspectorTab } from "../../store/inspector";
import { flag, settingsReady, setSetting, restoreSettings } from "../../store/settings";
import { openCleanup, closeCleanup } from "../../store/terminationCleanup";
import { machineMeta } from "../../store/testing";
import { listRows } from "./model";
import { archive } from "../../store/archive";
import { terminal } from "../../store/terminal";
import { clearSearchPreview, setSearchPreview, searchPreview } from "../../store/searchSelection";
import type { SearchHit } from "../../store/content-search-model";
import { emptyBatch, type ComposerView, type LocalMessage, type ViewRow } from "../../types";
import { draftKey } from "../../store/draftKeys";
import { activityTexts } from "./activity-virtual";
import contact from "../../../core/src/teams/fixtures/person-lead-contact.json";

const flush = async () => { for (let i = 0; i < 12; i++) await Promise.resolve(); };
const machine = "11111111-1111-4111-8111-111111111111";
const uuid = (n: number) => `00000000-0000-4000-8000-${String(n).padStart(12, "0")}`;
let serial = 0, dispose: (() => void) | undefined;
let host: HTMLDivElement;

beforeEach(async () => {
  await settingsReady;
  vi.clearAllMocks();
  vi.mocked(bridge.inspectSession).mockResolvedValue(null);
  vi.mocked(bridge.composerOpen).mockResolvedValue(null);
  vi.mocked(bridge.sessionFolderStatus).mockResolvedValue(undefined as never);
  await setSetting("processes/enabled", true, { persist: false });
  await setSetting("workspace/inspectorOpen", true, { persist: false });
  setStateFilter("all"); setSubagentOpen(undefined);
  host = document.createElement("div"); document.body.append(host);
  dispose = render(() => createComponent(App, { mode: () => "replay" }), host);
});
afterEach(() => {
  closeCleanup(); setMenu(undefined);
  host.querySelector<HTMLDialogElement>("dialog.dlg")?.dispatchEvent(new Event("close"));
  dispose?.(); dispose = undefined; document.body.replaceChildren();
  setSelectedKey(undefined); setSubagentOpen(undefined); setStateFilter("all");
  receive({ ...emptyBatch(), replaces: [{ computer: "", rows: [] }] });
  restoreSettings();
  transport.composer = undefined;
  transport.language = "en";
});

function fixtureRow(title = "Fixture"): ViewRow {
  const n = ++serial;
  return { name: `codex/example/fixture-${n}`, title, project: "Example", agent: "codex", status: "ready", caption: "Ready", state: "running", tracked: true,
    run_id: `original-${n}`, conversation_id: `conversation-${n}`, session_id: uuid(n), cwd: "/srv/example/fixture" };
}
function put(row: ViewRow) {
  const key = `run:${row.run_id}`;
  receive({ ...emptyBatch(), computers: [{ computer: "", status: "live", attempt: 0 }],
    upserts: [{ computer: "", key, row }] });
  return `\n${key}`;
}
function remove(key: string) {
  receive({ ...emptyBatch(), removes: [{ computer: "", key: key.slice(1) }],
    activity: [{ computer: "", key: key.slice(1), kind: "ended", payload: {} }] });
}
async function open(row: ViewRow, tab: "activity" | "processes" | "terminal" = "activity", side: InspectorTab = "plan") {
  const key = put(row); setSelectedKey(key); await flush();
  await setSetting("workspace/inspectorTab", side, { persist: false });
  setDetailTab(tab); await vi.dynamicImportSettled(); await flush();
  expect(detailTab()).toBe(tab); expect(inspectorTab()).toBe(side);
  expect(host.querySelector(`.${tab === "activity" ? "act-scroll" : tab === "terminal" ? "term-tab" : "proc-tab"}`)).not.toBeNull();
  expect(host.querySelector(".detail-head")).not.toBeNull();
  expect(host.querySelector(".inspector")).not.toBeNull();
  activity.applyActivity([{ computer: "", key: key.slice(1), kind: "state", payload: { rev: 1, value: { run_id: row.run_id, conversation_id: row.conversation_id, activity: "idle", phase: "idle", activity_summary: "Ready" } } }]);
  return key;
}

it("keeps the Codex installer visible in Activity only while the same session is updating", async () => {
  const row: ViewRow = { ...fixtureRow(), status: "working", caption: "Updating Codex", phase: "working", conversation_id: "" };
  await open(row);
  expect(host.querySelector(".act-scroll [role=status]")?.textContent).toContain("Updating Codex");
  put({ ...row, status: "ready", caption: "Ready", phase: "idle" });
  await flush();
  expect(host.querySelector(".act-scroll")?.textContent).not.toContain("Updating Codex");
  expect(detailTab()).toBe("activity");
  put({ ...row, status: "attention", caption: "Unlock project", phase: "input" });
  await flush();
  expect(host.querySelector(".act-scroll .notice")?.textContent).toContain("Bitwarden");
  host.querySelector<HTMLButtonElement>(".act-scroll .notice button")!.click();
  await flush();
  expect(detailTab()).toBe("terminal");
});

it("waits for fresh Claude loop state after reconnect before handing off to Terminal", async () => {
  const row: ViewRow = { ...fixtureRow(), name: "claude/example/loops", agent: "claude", status: "scheduled",
    caption: "Scheduled", terminal_supported: true };
  const key = await open(row);
  const publish = (rev: number, after: Record<string, unknown> = {}) => activity.applyActivity([{
    computer: "", key: key.slice(1), kind: "state", payload: { rev, value: {
      run_id: row.run_id, conversation_id: row.conversation_id, session_id: row.session_id,
      runtime_state: "live", process_state: "running", terminal_supported: true,
      claude_loops: [{ id: "cafecafe", mode: "fixed", next_at: null },
        { id: "abcef012", mode: "dynamic_wakeup", next_at: Date.now() / 1000 + 600 }],
      ...after,
    } },
  }]);
  const buttons = () => [...host.querySelectorAll<HTMLButtonElement>("#icard-plan-claude-loops button")];
  publish(2); await flush();
  expect(buttons().map((button) => button.getAttribute("aria-label")))
    .toEqual(["Stop loop abcef012 in Terminal", "Stop loop cafecafe in Terminal"]);
  const stale = buttons()[0];
  receive({ ...emptyBatch(), activity: [
    { computer: "", key: key.slice(1), kind: "connection", payload: { ready: false } },
    { computer: "", key: key.slice(1), kind: "connection", payload: { ready: true } },
  ] });
  expect(activity.summary()?.claude_loops).toEqual(expect.arrayContaining([expect.objectContaining({ id: "abcef012" })]));
  expect(activity.currentSummary()).toBeUndefined();
  expect(buttons()).toHaveLength(0);
  stale.click();
  expect(detailTab()).toBe("activity");

  publish(1, { conversation_id: "other-conversation" }); await flush();
  expect(buttons()).toHaveLength(0);
  publish(2, { claude_loops: [{ id: "affeaffe", mode: "fixed", next_at: null }] }); await flush();
  expect(buttons().map((button) => button.getAttribute("aria-label"))).toEqual(["Stop loop affeaffe in Terminal"]);
  const write = vi.spyOn(bridge, "terminalWrite");
  onTestFinished(() => write.mockRestore());
  stale.click();
  expect(detailTab()).toBe("activity");
  buttons()[0].click();
  await flush();
  expect(detailTab()).toBe("terminal");
  expect(host.textContent).toContain("Ask Claude in Terminal to run CronDelete for job affeaffe.");
  expect(write).not.toHaveBeenCalled();
});

it("ignores an outdated OpenCode terminal status for the same selected row", async () => {
  const row = { ...fixtureRow(), name: "opencode/example/terminal-status", agent: "opencode" };
  const key = put(row);
  const status = { supported: true, available: false, reason: "Current fixture", idle: "Fixture terminal", connecting: "Connecting", disconnected: "Disconnected" };
  let resolveOld!: (result: typeof status) => void;
  vi.mocked(bridge.terminalStatus)
    .mockImplementationOnce(() => new Promise((resolve) => { resolveOld = resolve; }))
    .mockResolvedValueOnce(status);
  const setTarget = vi.spyOn(terminal, "setTarget");
  onTestFinished(() => setTarget.mockRestore());

  setSelectedKey(key);
  await flush();
  expect(resolveOld).toBeTypeOf("function");
  expect(put({ ...row, conversation_id: "new-conversation" })).toBe(key);
  await flush();
  expect(setTarget).toHaveBeenLastCalledWith(expect.objectContaining({ conversation_id: "new-conversation" }), status, "opencode");
  const targetCalls = setTarget.mock.calls.length;

  resolveOld({ ...status, reason: "Outdated fixture" });
  await flush();
  expect(setTarget).toHaveBeenCalledTimes(targetCalls);
});

const queueDraftLabels = {
  en: { send: "Send", queue: "Send queued messages now", retry: "Retry this message", notSent: "Not sent",
    check: "Check Terminal", allow: "Allow retry", notConfirmed: "Delivery not confirmed",
    kept: "Your draft is kept.", noise: "Wait for the agent to accept the earlier message, or check Terminal.",
    cleared: "The earlier input is no longer pending. Your draft is kept.",
    unobserved: "Your draft is kept. Check Terminal. Send and Retry stay paused until this host confirms the earlier input cleared. Update hgs on older hosts.",
    dialogUnobserved: "Check Terminal. Send and Retry stay paused until this host confirms the earlier input cleared. Update hgs on older hosts.",
    confirmSend: "Send anyway", confirmCompact: "Compact and send",
    origin: "Sender shown by agent: kimi/example/helper on fixture" },
  ru: { send: "Отправить", queue: "Отправить сообщения из очереди сейчас",
    retry: "Повторить отправку сообщения", notSent: "Не отправлено", check: "Проверить терминал",
    allow: "Разрешить повторную попытку", notConfirmed: "Доставка не подтверждена",
    kept: "Черновик сохранён.", noise: "Дождитесь, пока агент примет предыдущее сообщение, или проверьте терминал.",
    cleared: "Предыдущий ввод больше не ожидает подтверждения. Черновик сохранён.",
    unobserved: "Черновик сохранён. Проверьте терминал. Отправка и повтор недоступны, пока компьютер не подтвердит, что предыдущий ввод больше не ожидает подтверждения. На старых компьютерах обновите hgs.",
    dialogUnobserved: "Проверьте терминал. Отправка и повтор недоступны, пока компьютер не подтвердит, что предыдущий ввод больше не ожидает подтверждения. На старых компьютерах обновите hgs.",
    confirmSend: "Всё равно отправить", confirmCompact: "Сжать и отправить",
    origin: "Агент показывает отправителя: kimi/example/helper на fixture" },
};

type SubmissionWire = {
  name: string;
  run_id: string;
  conversation_id: string;
  input_queue: Pick<NonNullable<ComposerView["queue"]>, "id" | "text" | "hint" | "can_send_now">;
  pending_zerus_submission: { request_id: string; run_id: string; conversation_id: string; submitted_at: number; sender: string };
};
const wirePath = process.env.HGS_TEST_SUBMISSION_WIRE;
const nativeWire = wirePath ? JSON.parse(readFileSync(wirePath, "utf8")) as SubmissionWire : undefined;

it.each(["en", "ru"] as const)("keeps a synthetic manager's native queue and refused draft independent in %s", async (lang) => {
  transport.language = lang;
  // Happy DOM has no layout. Give the real Activity virtualizer a viewport.
  const height = vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockReturnValue(400);
  const width = vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockReturnValue(700);
  onTestFinished(() => { height.mockRestore(); width.mockRestore(); });
  const labels = queueDraftLabels[lang];
  const row = fixtureRow("Synthetic manager");
  const selectedRow = { ...row, agent: "kimi", name: nativeWire?.name ?? "kimi/example/manager",
    run_id: nativeWire?.run_id ?? row.run_id, status: "working", caption: "Busy" };
  const key = draftKey({ computer: "", key: `run:${selectedRow.run_id}`, name: selectedRow.name,
    session_id: selectedRow.session_id, archive_id: null });
  // The selected catalog lies one conversation behind the Activity target.
  const actualConversation = nativeWire?.conversation_id ?? "fixture-current-conversation";
  const queueId = "synthetic-native-queue", failedId = uuid(99901);
  const helperBody = "Synthetic helper report.";
  const draft = "Please summarize the synthetic findings.";
  const queue: ComposerView["queue"] = {
    id: queueId, hint: "Steer the agent with the queued messages now", label: "Send now", enabled: true, can_send_now: true,
    run_id: selectedRow.run_id!, conversation_id: actualConversation,
    text: '❯ <zerus-message from="kimi/example/helper" host="fixture" reference="zerus://session?machine=11111111-1111-4111-8111-111111111111&amp;host=fixture&amp;name=kimi%2Fexample%2Fhelper&amp;run=fixture-run">\n    '
      + helperBody + '\n    </zerus-message>',
  };
  const detail = "Message was not sent. hgs refused before typing: previous input has not been confirmed by the agent; a busy agent may keep it queued until it accepts it. Send again once it does, or inspect Terminal";
  const failed: LocalMessage = { id: failedId, text: draft, status: "error", attachments: [], run_id: selectedRow.run_id!,
    conversation_id: actualConversation, submitted_at: 1, error: detail, uncertain: false,
    message_id: null, submitted_text: null, source: null, voice: null };
  const initial: ComposerView = {
    handle: 117, key, loaded: true, rev: 0, text_epoch: 1, text: "", position: 0, anchor: 0, attachments: [], removed: null,
    attaching: false, sending: false, waiting: null, uncertain: false, status: "", status_error: false, can_send: false,
    send_label: { source: "Send" }, available: true, unavailable_reason: "", block_reason: null, attachments_available: true,
    attachments_reason: "", session_status: "", session_status_error: false, session_blocks_input: false, inspect_error: false,
    cache: { visible: false, tone: "quiet", label: "", short_label: "" }, cache_warning: "", cache_details: "",
    context: { visible: false, text: "", tooltip: "", warning: false, tone: "quiet", percent: null, accessible_name: "" },
    local: [], compacting: false, cancel_send: false, input_visible: true, question: null, queue,
    clear: { enabled: false, dismiss: false, title: "", text: "", confirm: "", run: "", conversation: "",
      cache_enabled: false, running: false, reason: "", cache_reason: "" },
    previous_message_pending: false,
  };
  vi.mocked(bridge.composerOpen).mockImplementation(async (s) => s?.key === `run:${selectedRow.run_id}` ? initial : null);
  const commands: Array<[string, Record<string, unknown> | undefined]> = [];
  let cold = false;
  transport.composer = (name, args) => {
    commands.push([name, args]);
    if (name === "send_message" || name === "local_retry") {
      if (!cold) return { kind: "sending" };
      return { kind: "cold", token: 55, prompt: { title: "Fixture cache", text: "", informative: "", choices: [
        { action: "send", label: labels.confirmSend, enabled: true, tooltip: "" },
        { action: "compact", label: labels.confirmCompact, enabled: true, tooltip: "" },
      ] } };
    }
    if (name === "send_answer") return { kind: "sending" };
    if (name === "queue_send_now") return true;
    if (name === "local_inspect") return { kind: "terminal" };
    return undefined;
  };
  const sentBy = (name: string) => commands.filter(([command]) => command === name).map(([, args]) => args);
  const button = (text: string) => [...host.querySelectorAll<HTMLButtonElement>("button")]
    .find((b) => b.textContent?.trim() === text);
  const draftSend = () => host.querySelector<HTMLButtonElement>(".cmp-actions .primary")!;
  const draftState = () => host.querySelector(".cmp-draft-status")?.textContent;
  const localActions = () => host.querySelector(".act-local-actions");
  const publish = (update: Partial<ComposerView>) => receive({ ...emptyBatch(), composer: { ...initial, ...update } });
  const activityKey = await open(selectedRow);
  activity.applyActivity([{ computer: "", key: activityKey.slice(1), kind: "state",
    payload: { rev: 2, value: { run_id: selectedRow.run_id, conversation_id: actualConversation,
      activity: "busy", phase: "working" } } }]);
  expect(selected()?.conversationId).toBe(selectedRow.conversation_id);
  const editor = () => host.querySelector<HTMLTextAreaElement>(".cmp-editor")!;
  await vi.waitFor(() => expect(editor().disabled).toBe(false));
  editor().value = draft;
  editor().setSelectionRange(draft.length, draft.length);
  editor().dispatchEvent(new Event("input", { bubbles: true }));
  expect(draftSend().disabled).toBe(false);
  draftSend().click();
  await vi.waitFor(() => expect(sentBy("send_message")).toHaveLength(1));
  expect(sentBy("send_message")[0]).toMatchObject({ handle: 117, text: draft });
  await flush();

  const refusal = { text: draft, text_epoch: 2, status: detail, status_error: true, local: [failed], earlier_input_held: true };
  publish({ ...refusal, previous_message_pending: true });
  await vi.waitFor(() => expect(localActions()).not.toBeNull());
  host.querySelector<HTMLButtonElement>(".cmp-queue")!.click();
  expect(host.querySelector(".act-queue-source")?.textContent).toBe(labels.origin);
  expect(host.querySelector(".act-queue-text")?.textContent).toContain(helperBody);
  expect(host.querySelector(".act-queue-text")?.textContent).not.toContain("zerus://");
  const unavailable = lang === "ru" ? "Время постановки в очередь неизвестно" : "Queue time unavailable";
  expect(host.querySelector(".act-queue-time")?.textContent).toBe(unavailable);
  const legacyQueue = { ...queue,
    text: '❯ <zerus-message from="kimi/example/helper" host="fixture" reference="zerus://session?…\n❯ Another item',
    entry_times: [{ row: 0, queued_at: 1792271374 }] };
  publish({ ...refusal, previous_message_pending: true, queue: legacyQueue });
  expect([...host.querySelectorAll(".act-queue-time")].map(node => node.textContent)).toEqual([unavailable, unavailable]);
  expect(host.querySelector(".act-queue-source")?.textContent).toBe(labels.origin);
  publish({ ...refusal, previous_message_pending: true });
  expect(host.textContent).toContain(labels.notSent);
  expect(draftState()).toBe(labels.kept);
  expect(draftState()).not.toContain(labels.noise);
  const draftStatus = host.querySelector<HTMLElement>(".cmp-draft-status")!;
  const statusRect = vi.spyOn(draftStatus, "getBoundingClientRect").mockImplementation(() => {
    const height = Math.max(1, Math.ceil((draftStatus.textContent?.length ?? 0) / 60)) * 20;
    return { x: 0, y: 0, top: 0, left: 0, right: 600, bottom: height, width: 600, height, toJSON: () => ({}) } as DOMRect;
  });
  onTestFinished(() => statusRect.mockRestore());
  expect(draftStatus.getBoundingClientRect().height).toBe(20);
  expect(editor().value).toBe(draft);
  expect(editor().readOnly).toBe(false);
  expect(draftSend().getAttribute("aria-label")).toBe(labels.send);
  expect(draftSend().disabled).toBe(true);
  expect(button(labels.retry)?.getAttribute("aria-disabled")).toBe("true");
  expect(button(labels.check)).toBeDefined();
  expect(button(labels.allow)).toBeUndefined();
  publish({ ...refusal, previous_message_pending: true, queue: { ...queue, can_send_now: false, enabled: false } });
  expect(button(labels.queue)?.disabled).toBe(true);
  expect(button(labels.queue)?.title).not.toContain(queue.hint);
  button(labels.queue)!.click();
  expect(sentBy("queue_send_now")).toEqual([]);
  publish({ ...refusal, previous_message_pending: true });
  button(labels.retry)!.click();
  editor().dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
  button(labels.queue)!.click();
  await vi.waitFor(() => expect(sentBy("queue_send_now")).toEqual([{ queue_id: queueId }]));
  expect(sentBy("send_message")).toHaveLength(1);
  expect(sentBy("local_retry")).toEqual([]);
  expect(editor().value).toBe(draft);

  publish({ ...refusal, previous_message_pending: true, queue: null });
  expect(button(labels.queue)).toBeUndefined();
  expect(draftSend().disabled).toBe(true);
  expect(draftState()).toBe(labels.kept);
  expect(draftState()).not.toContain(labels.noise);
  expect(draftStatus.getBoundingClientRect().height).toBe(20);
  publish({ ...refusal, previous_message_pending: undefined, queue: null });
  expect(draftState()).toBe(labels.unobserved);
  expect(draftSend().disabled).toBe(true);
  expect(button(labels.retry)?.getAttribute("aria-disabled")).toBe("true");
  expect(editor().readOnly).toBe(false);
  draftSend().click();
  button(labels.retry)!.click();
  editor().dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
  await flush();
  expect(sentBy("send_message")).toHaveLength(1);
  expect(sentBy("local_retry")).toEqual([]);

  const released = { ...refusal, earlier_input_held: false, previous_message_pending: false, queue: null };
  publish(released);
  expect(draftState()).toBe(labels.cleared);
  expect(draftSend().disabled).toBe(false);
  expect(button(labels.retry)?.getAttribute("aria-disabled")).toBeNull();
  expect(sentBy("local_retry")).toEqual([]);
  expect(sentBy("send_message")).toHaveLength(1);
  cold = true;
  if (lang === "en") {
    button(labels.retry)!.click();
    expect(draftSend().disabled).toBe(true);
    draftSend().click();
    await vi.waitFor(() => expect(sentBy("local_retry")).toEqual([{ handle: 117, id: failedId }]));
    expect(sentBy("send_message")).toHaveLength(1);
  } else {
    draftSend().click();
    expect(button(labels.retry)?.getAttribute("aria-disabled")).toBe("true");
    button(labels.retry)!.click();
    await vi.waitFor(() => expect(sentBy("send_message")).toHaveLength(2));
    expect(sentBy("send_message")[1]).toMatchObject({ handle: 117, text: draft });
    expect(sentBy("local_retry")).toEqual([]);
  }

  await vi.waitFor(() => expect(button(labels.confirmSend)?.disabled).toBe(false));
  publish({ ...refusal, previous_message_pending: true, queue: null });
  expect(host.querySelector("#composer-dlg-body")?.parentElement?.textContent).not.toContain(labels.noise);
  expect(button(labels.confirmSend)?.disabled).toBe(true);
  expect(button(labels.confirmCompact)?.disabled).toBe(true);
  button(labels.confirmSend)!.click();
  button(labels.confirmCompact)!.click();
  await flush();
  expect(sentBy("send_answer")).toEqual([]);
  publish({ ...refusal, previous_message_pending: undefined, queue: null });
  expect(host.querySelector("#composer-dlg-body")?.parentElement?.textContent).toContain(labels.dialogUnobserved);
  expect(button(labels.confirmSend)?.disabled).toBe(true);
  expect(button(labels.confirmCompact)?.disabled).toBe(true);
  button(labels.confirmSend)!.click();
  button(labels.confirmCompact)!.click();
  await flush();
  expect(sentBy("send_answer")).toEqual([]);
  publish(released);
  expect(button(labels.confirmSend)?.disabled).toBe(false);
  button(labels.confirmSend)!.click();
  await vi.waitFor(() => expect(sentBy("send_answer")).toEqual([{ token: 55, answer: { kind: "cold", action: "send" } }]));

  const unknown = { ...failed, id: uuid(99902), uncertain: true, error: "Delivery not confirmed" };
  publish({ ...released, text_epoch: 3, uncertain: true,
    status: unknown.error, local: [unknown] });
  await vi.waitFor(() => expect(button(labels.allow)).toBeDefined());
  expect(host.textContent).toContain(labels.notConfirmed);
  expect(button(labels.retry)).toBeUndefined();
  expect(draftSend().disabled).toBe(true);
  button(labels.check)!.click();
  await vi.waitFor(() => expect(sentBy("local_inspect")).toEqual([{ handle: 117, id: unknown.id }]));
  expect(sentBy("composer_allow_retry")).toEqual([]);
  await vi.waitFor(() => expect(detailTab()).toBe("terminal"));
  setDetailTab("activity");
  await flush();
  expect(editor().value).toBe(draft);

  publish({ ...released, text_epoch: 4, uncertain: false, status: "", status_error: false, local: [] });
  expect(host.querySelector(".cmp-status")).toBeNull();
  expect(button(labels.allow)).toBeUndefined();
  expect(draftSend().disabled).toBe(false);
  expect(editor().value).toBe(draft);
  publish({ ...released, text_epoch: 5, uncertain: true, status: unknown.error, status_error: true, local: [unknown] });
  await vi.waitFor(() => expect(button(labels.allow)).toBeDefined());
  expect(host.querySelector(".cmp-status-row .cmp-draft-notice")?.textContent).toBe(unknown.error);
  expect(draftSend().disabled).toBe(true);
  expect(editor().value).toBe(draft);

  const submitted = nativeWire?.pending_zerus_submission ?? {
    request_id: uuid(99903), run_id: selectedRow.run_id, conversation_id: actualConversation,
    submitted_at: +new Date(2026, 10, 26, 9, 7) / 1000, sender: "codex/example/helper",
  };
  const clipped = nativeWire?.input_queue ?? { ...queue, text:
    '❯ <zerus-message from="codex/example/helper" host="fixture" reference="zerus://session?…' };
  const showState = (rev: number, submission?: typeof submitted, pending = true) => activity.applyActivity([{
    computer: "", key: activityKey.slice(1), kind: "state",
    payload: { rev, value: { run_id: selectedRow.run_id, conversation_id: actualConversation,
      activity: "busy", phase: "working", previous_message_pending: pending, pending_zerus_submission: submission } },
  }]);
  const submissionTime = () => host.querySelector<HTMLTimeElement>(".act-zerus-submission time");
  const surface = () => ({
    submission: host.querySelector(".act-zerus-submission")?.textContent ?? null,
    submitted_at: submissionTime()?.dateTime ?? null,
    queue: host.querySelector(".act-queue")?.textContent ?? null,
    native_timestamp_count: host.querySelectorAll(".act-queue time").length,
  });
  publish({ ...refusal, previous_message_pending: true, queue: {
    ...queue, ...clipped, enabled: clipped.can_send_now, label: "Send now",
  } });
  showState(3);
  host.querySelector<HTMLButtonElement>(".cmp-queue")!.click();
  expect(submissionTime()).toBeNull(); // older host with the same queue
  expect(host.querySelector(".act-queue-text")?.textContent).not.toContain("zerus://");
  const before = surface();
  showState(4, submitted);
  expect(submissionTime()).toBeNull(); // Activity and catalog disagree for this run
  put({ ...selectedRow, conversation_id: actualConversation });
  await flush();
  publish({ ...refusal, previous_message_pending: true, queue: {
    ...queue, ...clipped, enabled: clipped.can_send_now, label: "Send now",
  } });
  if (!surface().queue) host.querySelector<HTMLButtonElement>(".cmp-queue")!.click();
  expect(surface().queue).toBe(before.queue);
  const iso = new Date(submitted.submitted_at * 1000).toISOString();
  expect(submissionTime()?.dateTime).toBe(iso);
  expect(submissionTime()?.textContent).toMatch(lang === "ru" ? /^Отправка Zerus записана / : /^Zerus submission recorded at /);
  expect(host.querySelector(".act-zerus-submission")?.textContent).toContain(submitted.sender);
  expect(host.querySelector(".act-queue time")).toBeNull();
  if (nativeWire && process.env.HGS_TEST_SUBMISSION_RENDER) {
    writeFileSync(`${process.env.HGS_TEST_SUBMISSION_RENDER}-${lang}.json`,
      JSON.stringify({ before, after: surface() }, null, 2) + "\n");
  }
  publish({ ...refusal, previous_message_pending: true, queue: null });
  expect(submissionTime()?.dateTime).toBe(iso);
  put({ ...selectedRow, conversation_id: "new-catalog-conversation" });
  expect(submissionTime()).toBeNull();
  put({ ...selectedRow, conversation_id: actualConversation });
  showState(5, { ...submitted, conversation_id: "switched-away" });
  expect(submissionTime()).toBeNull();
  showState(6, submitted, false);
  expect(submissionTime()).toBeNull();
  showState(7);
  put(selectedRow);
  publish({ ...refusal, previous_message_pending: true });
});

it.each(["en", "ru"] as const)("shows complete queued text in Activity and the inspector in %s", async (lang) => {
  const height = vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockReturnValue(400);
  const width = vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockReturnValue(700);
  onTestFinished(() => { height.mockRestore(); width.mockRestore(); });
  const row = fixtureRow("Complete queued text");
  const texts = [600, 6000].map(length => {
    const prefix = lang === "ru" ? "Русский " : "English ";
    return `${prefix}${(lang === "ru" ? "я" : "x").repeat(length - prefix.length)}`;
  });
  const waiting = texts.map((text, index) => ({ request_id: uuid(98900 + index),
    run_id: row.run_id!, conversation_id: row.conversation_id!, state: "waiting" as const,
    preview: `${text.slice(0, 240)}…`, text, attachments: [] }));
  const initial = { ...sessionComposer(row), offers_outbox: true, previous_message_pending: true,
    waiting_in_zerus: waiting };
  vi.mocked(bridge.composerOpen).mockImplementation(async session => session?.name === row.name ? initial : null);
  await open(row);
  const queuedBodies = () => [...host.querySelectorAll(".act-outbox > .act-body > p:first-child")];
  await vi.waitFor(() => {
    expect(queuedBodies()).toHaveLength(2);
    expect(host.querySelectorAll("[data-queue-index] [data-queue-request] button")).toHaveLength(2);
  });
  expect(queuedBodies().map(row => row.textContent)).toEqual(texts);
  const buttons = [...host.querySelectorAll<HTMLButtonElement>("[data-queue-index] [data-queue-request] button")];
  for (const [index, button] of buttons.entries()) {
    expect(button.querySelector(".irow-val")?.textContent).toBe(texts[index]);
    expect(button.querySelector(".irow-val")?.classList.contains("ell")).toBe(false);
    expect(button.getAttribute("aria-label")).toContain(`: ${index + 1}: ${texts[index]}`);
  }
});

it("offers context choices on the queued row without replacing its body or consuming the editor", async () => {
  const height = vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockReturnValue(400);
  const width = vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockReturnValue(700);
  onTestFinished(() => { height.mockRestore(); width.mockRestore(); });
  const row = fixtureRow("Cold queue");
  const queued = { request_id: uuid(98949), run_id: row.run_id!, conversation_id: row.conversation_id!,
    state: "waiting" as const, queued_at: 100, text: "First queued message", preview: "First queued message", attachments: [] };
  const initial = { ...sessionComposer(row), available: true, offers_outbox: true, text: "A new draft", waiting_in_zerus: [queued] };
  vi.mocked(bridge.composerOpen).mockImplementation(async session => session?.name === row.name ? initial : null);
  await open(row);
  const body = () => host.querySelector(".act-outbox .act-body");
  await vi.waitFor(() => expect(body()?.textContent).toContain(queued.preview));
  const original = body();
  const ready: ComposerView = { ...initial, cold_queue: {
    token: 87, request_id: queued.request_id, prompt: { title: "Cold cache", text: "Choose", informative: "", choices: [
      { action: "send", label: "Send with full context", enabled: true, tooltip: "" },
      { action: "compact", label: "Compact and continue", enabled: true, tooltip: "" },
      { action: "clear", label: "Clear context", enabled: true, tooltip: "" },
    ] },
  } };
  receive({ ...emptyBatch(), composer: ready });
  const dialog = () => host.querySelector("#composer-dlg-title")?.closest("dialog");
  await vi.waitFor(() => expect(dialog()?.textContent).toContain(queued.preview));
  expect([...dialog()!.querySelectorAll("button")].map(b => b.textContent))
    .toEqual(["Send with full context", "Compact and continue", "Clear context", "Cancel"]);
  dialog()!.querySelector<HTMLButtonElement>("[data-initial]")!.click();
  receive({ ...emptyBatch(), composer: ready });
  expect(dialog()).toBeUndefined();
  host.querySelector<HTMLButtonElement>(".act-outbox .act-cold-queue")!.click();
  expect(dialog()?.textContent).toContain(queued.preview);
  expect(body()).toBe(original);
  expect(host.querySelector<HTMLTextAreaElement>(".cmp-editor")!.value).toBe("A new draft");
  receive({ ...emptyBatch(), composer: initial });
  expect(dialog()).toBeUndefined();
});

it.each(["en", "ru"] as const)("shows one compact held preview until the service returns the draft in %s", async lang => {
  transport.language = lang;
  const row = { ...fixtureRow("Held preview"), agent: "claude", name: "claude/example/held" };
  const text = "Keep this message exactly.\n\n  And its indentation.";
  const held = { request_id: uuid(98945), text, attachments: ["report.md", "a".repeat(180) + ".png"] };
  const status = "The desktop service is still sending this message. Its result appears here when it finishes.";
  const initial: ComposerView = { ...sessionComposer(row), available: true, unavailable_reason: "", text: "",
    sending: true, cancel_send: true, cancel_locked: true, status, held, send_label: { source: "Sending…" } };
  vi.mocked(bridge.composerOpen).mockImplementation(async session => session?.name === row.name ? initial : null);
  await open(row);
  const toggle = () => host.querySelector<HTMLButtonElement>(".act-held-toggle")!;
  await vi.waitFor(() => expect(toggle()).not.toBeNull());
  expect(host.querySelectorAll(".act-held")).toHaveLength(1);
  expect(host.querySelector(".act-queue")).toBeNull();
  expect(toggle().getAttribute("aria-expanded")).toBe("false");
  expect(toggle().querySelector(".act-held-label")?.textContent)
    .toBe(lang === "ru" ? "Отправится после сжатия контекста" : "Sends after compaction");
  expect(toggle().querySelector(".act-held-count")?.textContent).toBe("2");
  expect(toggle().textContent).toContain(text);
  const notice = () => host.querySelector<HTMLButtonElement>(".cmp-draft-notice")!;
  expect(notice().textContent).toBe(lang === "ru" ? "Ожидает отправки…" : "Waiting to send…");
  expect(notice().title.length).toBeGreaterThan(notice().textContent!.length);
  expect(host.querySelector<HTMLButtonElement>(".cmp-toolbar .tchip.link")!.disabled).toBe(true);
  const editor = host.querySelector<HTMLTextAreaElement>(".cmp-editor")!;
  expect(editor.value).toBe("");
  toggle().click();
  const body = host.querySelector<HTMLElement>(".act-held-details")!;
  expect(body.hidden).toBe(false);
  expect(body.querySelector("p")?.textContent).toBe(text);
  expect([...body.querySelectorAll("li")].map(f => f.textContent)).toEqual(held.attachments);
  expect(body.querySelector(".act-held-note")).not.toBeNull();
  receive({ ...emptyBatch(), composer: { ...initial, rev: 2, held: { ...held }, status_error: true, status: "Read failed" } });
  expect(notice().textContent).toBe("Read failed");
  expect(host.querySelector(".act-held-details")).toBe(body);
  expect(toggle().getAttribute("aria-expanded")).toBe("true");
  expect(host.querySelector(".cmp-editor")).toBe(editor);
  receive({ ...emptyBatch(), composer: { ...initial, rev: 3, held: {
    request_id: uuid(98946), text: "", attachments: ["only.txt"], after_resume: true,
  } } });
  expect(toggle().getAttribute("aria-expanded")).toBe("false");
  expect(toggle().textContent).toContain("only.txt");
  expect(toggle().querySelector(".act-held-label")?.textContent)
    .toBe(lang === "ru" ? "Отправится после возобновления сессии" : "Sends when the session resumes");
  receive({ ...emptyBatch(), composer: { ...initial, rev: 4, text_epoch: 2, held: null, text, sending: false,
    cancel_locked: false, cancel_send: false, status: "Not sent", status_error: true } });
  await flush();
  expect(host.querySelector(".act-held")).toBeNull();
  expect(host.querySelector<HTMLTextAreaElement>(".cmp-editor")!.value).toBe(text);
});

it("keeps Activity idle for draft attachments but projects local and queued message changes", async () => {
  const row = fixtureRow("Attachment handback");
  const route = { run_id: row.run_id!, conversation_id: row.conversation_id! };
  const initial: ComposerView = {
    ...sessionComposer(row), text: "", available: true, attachments_available: true, unavailable_reason: "",
    local: [{ ...route, id: uuid(98947), text: "Earlier", status: "sending", submitted_at: 99, attachments: [],
      message_id: null, submitted_text: null, error: "", uncertain: false, source: null, voice: null }],
    waiting_in_zerus: [{ ...route, request_id: uuid(98948), state: "waiting", queued_at: 100, preview: "Queued", attachments: [] }],
  };
  vi.mocked(bridge.composerOpen).mockImplementation(async session => session?.name === row.name ? initial : null);
  await open(row);
  const project = vi.spyOn(activity, "transcriptSummary");
  onTestFinished(() => { project.mockRestore(); });
  const file = { name: "test.png", reference: "[Image #1]", mime: "image/png", bytes: 42, path: "/example/test.png", excerpt: null };
  const publish = (next: ComposerView) => receive({ ...emptyBatch(), composer: structuredClone(next) });
  publish({ ...initial, attaching: true });
  publish({ ...initial, text_epoch: 2, text: file.reference, attachments: [file] });
  expect(host.querySelector<HTMLTextAreaElement>(".cmp-editor")!.value).toBe(file.reference);
  publish({ ...initial, text_epoch: 3, removed: file.name });
  expect(project).not.toHaveBeenCalled();
  const sent: ComposerView = { ...initial, text_epoch: 3, local: [{ ...initial.local[0], status: "sent" }] };
  publish(sent);
  expect(project).toHaveBeenCalled();
  project.mockClear();
  publish({ ...sent, waiting_in_zerus: [{ ...sent.waiting_in_zerus![0], state: "reserved" }] });
  expect(project).toHaveBeenCalled();
});

it("keeps Send steady while the earlier queued message has a delivery reservation", async () => {
  const row = fixtureRow("Queue delivery in progress");
  const queued = { request_id: uuid(98950), run_id: row.run_id!, conversation_id: row.conversation_id!,
    state: "waiting" as const, queued_at: 100, preview: "Earlier message", attachments: [] };
  const initial = { ...sessionComposer(row), available: true, offers_outbox: true, text: "A new draft", waiting_in_zerus: [queued] };
  vi.mocked(bridge.composerOpen).mockImplementation(async session => session?.name === row.name ? initial : null);
  await open(row);
  const send = () => host.querySelector<HTMLButtonElement>(".cmp-send")!;
  await vi.waitFor(() => expect(send().disabled).toBe(false));
  const button = send();
  receive({ ...emptyBatch(), composer: { ...initial, rev: initial.rev + 1,
    waiting_in_zerus: [{ ...queued, state: "reserved" }] } });
  expect(send()).toBe(button);
  expect(button.disabled).toBe(true);
  expect(button.classList.contains("outbox-reserved")).toBe(true);
  expect(button.getAttribute("aria-busy")).toBe("true");
  expect(button.textContent).toBe("Send");

  receive({ ...emptyBatch(), composer: { ...initial, rev: initial.rev + 2 } });
  expect(send()).toBe(button);
  expect(button.disabled).toBe(false);
  expect(button.classList.contains("outbox-reserved")).toBe(false);
});

it.each(["en", "ru"] as const)("uses the same single Send for click and Enter in %s", async (lang) => {
  transport.language = lang;
  const height = vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockReturnValue(400);
  const width = vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockReturnValue(700);
  onTestFinished(() => { height.mockRestore(); width.mockRestore(); });
  const row = { ...fixtureRow("Busy fixture"), status: "working", caption: "Busy" };
  const key = draftKey({ computer: "", key: `run:${row.run_id}`, name: row.name,
    session_id: row.session_id, archive_id: null });
  const initial: ComposerView = {
    handle: 219, key, loaded: true, rev: 0, text_epoch: 1, text: "", position: 0, anchor: 0, attachments: [], removed: null,
    attaching: false, sending: false, waiting: null, uncertain: false, status: "", status_error: false, can_send: false,
    send_label: { source: "Send" }, available: true, unavailable_reason: "", block_reason: null, attachments_available: true,
    attachments_reason: "", session_status: "", session_status_error: false, session_blocks_input: false, inspect_error: false,
    cache: { visible: false, tone: "quiet", label: "", short_label: "" }, cache_warning: "", cache_details: "",
    context: { visible: false, text: "", tooltip: "", warning: false, tone: "quiet", percent: null, accessible_name: "" },
    local: [], compacting: false, cancel_send: false, input_visible: true, question: null, queue: null,
    clear: { enabled: false, dismiss: false, title: "", text: "", confirm: "", run: "", conversation: "",
      cache_enabled: false, running: false, reason: "", cache_reason: "" },
    offers_outbox: true, previous_message_pending: true,
  };
  vi.mocked(bridge.composerOpen).mockImplementation(async (s) => s?.key === `run:${row.run_id}` ? initial : null);
  const commands: string[] = [];
  const removals: Array<Record<string, unknown> | undefined> = [];
  let removedView: ComposerView | undefined;
  const localQueue: NonNullable<ComposerView["waiting_in_zerus"]> = [];
  transport.composer = (name, args) => {
    commands.push(name);
    if (name === "composer_remove_waiting") {
      removals.push(args);
      return removedView;
    }
    if (name !== "send_message") return undefined;
    const index = localQueue.length;
    localQueue.push({ request_id: uuid(99000 + index), preview: String(args?.text), state: "waiting",
      run_id: row.run_id!, conversation_id: row.conversation_id!,
      queued_at: index < 2 ? new Date(2026, 10, 26, 14, 8, 9 + index).getTime() / 1000 : undefined,
      attachments: index === 0 ? [{ name: "queue-fixture.txt", mime: "text/plain", reference: "", bytes: 9 }] : [] });
    return { kind: "accepted", waiting: true, view: { ...initial,
      rev: Number(args?.rev), text_epoch: Number(args?.epoch) + 1, waiting_in_zerus: [...localQueue] } };
  };
  await open(row);
  const editor = () => host.querySelector<HTMLTextAreaElement>(".cmp-editor")!;
  const draftSend = () => host.querySelector<HTMLButtonElement>(".cmp-actions .primary")!;
  const labels = queueDraftLabels[lang];
  await vi.waitFor(() => expect(editor().readOnly).toBe(false));
  const oldHost = "Update hgs on this computer to queue messages. The draft stays in the editor.";
  const oldHostLabel = lang === "ru"
    ? "Обновите hgs на этом компьютере, чтобы ставить сообщения в очередь. Черновик остался в редакторе."
    : oldHost;
  receive({ ...emptyBatch(), composer: { ...initial, offers_outbox: false, ordinary_send_block: oldHost } });
  editor().value = "kept on the older host";
  editor().dispatchEvent(new Event("input", { bubbles: true }));
  expect(draftSend().disabled).toBe(true);
  expect(draftSend().title).toBe(oldHostLabel);
  expect(host.querySelector(".cmp-status")?.textContent).toBe(oldHostLabel);
  editor().dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
  await flush();
  expect(commands.filter(name => name === "send_message")).toHaveLength(0);
  expect(editor().value).toBe("kept on the older host");
  receive({ ...emptyBatch(), composer: initial });
  for (const [index, text] of ["same", "same", "third"].entries()) {
    editor().value = text;
    editor().dispatchEvent(new Event("input", { bubbles: true }));
    expect(draftSend().textContent).toBe(labels.send);
    expect(draftSend().disabled).toBe(false);
    expect(host.querySelectorAll(".cmp-actions .primary")).toHaveLength(1);
    expect([...host.querySelectorAll("button")].some(button => /Queue draft|Поставить черновик в очередь/.test(button.textContent ?? ""))).toBe(false);
    if (index === 1) editor().dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    else draftSend().click();
    await vi.waitFor(() => expect(editor().value).toBe(""));
  }
  expect(localQueue.map(entry => entry.preview)).toEqual(["same", "same", "third"]);
  expect(commands.filter(name => name === "send_message")).toHaveLength(3);
  expect(commands).not.toContain("composer_enqueue");
  expect(commands).not.toContain("queue_send_now");
  const waitingRows = () => [...host.querySelectorAll(".act-scroll article.act-outbox")];
  const visibleOrder = () => waitingRows().map(item => item.id);
  await vi.waitFor(() => expect(waitingRows()).toHaveLength(3));
  expect(visibleOrder()).toEqual(localQueue.map(item => `item-local-${item.request_id}`));
  expect(waitingRows().map(item => item.querySelector(".act-body > p:first-child")?.textContent)).toEqual(["same", "same", "third"]);
  expect(waitingRows()[0].querySelector(".act-outbox-files")?.textContent).toContain("queue-fixture.txt");
  const firstTime = waitingRows()[0].querySelector("time")!;
  const firstStamp = waitingRows()[0].querySelector(".act-stamp")!;
  const queuedTime = firstTime.textContent;
  expect(firstTime.dateTime).toBe(new Date(localQueue[0].queued_at! * 1000).toISOString());
  expect(firstTime.textContent).toContain("14:08:09");
  expect(waitingRows()[1].querySelector("time")?.textContent).toContain("14:08:10");
  expect(waitingRows()[2].querySelector("time")).toBeNull();
  expect(waitingRows()[0].querySelector(".act-stamp")?.textContent?.trim()).toBe(lang === "ru" ? "В очереди Zerus" : "Queued in Zerus");
  expect(host.querySelector(".cmp-draft-status summary")).toBeNull();
  expect(host.querySelector(".cmp-hint")).toBeNull();
  expect(host.querySelector(".activity > .sr-only[role=status]")?.textContent).toBe(lang === "ru" ? "В очереди Zerus" : "Queued in Zerus");

  editor().value = "fourth draft still editable";
  editor().dispatchEvent(new Event("input", { bubbles: true }));
  const confirmed: LocalMessage = {
    id: localQueue[0].request_id, text: "same", status: "sent", attachments: localQueue[0].attachments ?? [],
    run_id: row.run_id!, conversation_id: row.conversation_id!, submitted_at: localQueue[0].queued_at! + 5,
    error: "", uncertain: false, message_id: localQueue[0].request_id, submitted_text: "same", source: "zerus_outbox", voice: null,
  };
  const firstId = waitingRows()[0].id;
  const firstNode = waitingRows()[0];
  const originalNode = () => host.querySelector<HTMLElement>(`#${firstId}`);
  const firstRow = firstNode.closest(".act-virtual-row");
  const file = firstNode.querySelector(".att-card");
  expect(file).not.toBeNull();
  const scroller = firstNode.closest<HTMLElement>(".act-scroll")!;
  Object.defineProperties(scroller, { clientHeight: { value: 400 }, scrollHeight: { value: 1000 } });
  scroller.dispatchEvent(new WheelEvent("wheel", { deltaY: -30, bubbles: true }));
  scroller.scrollTop = 180;
  scroller.dispatchEvent(new Event("scroll"));
  const currentOriginal = () => {
    expect(host.querySelectorAll(`#${firstId}`)).toHaveLength(1);
    expect(originalNode()).toBe(firstNode);
    expect(originalNode()?.closest(".act-virtual-row")).toBe(firstRow);
    expect(originalNode()?.querySelector(".att-card")).toBe(file);
    expect(originalNode()?.querySelector("time")).toBe(firstTime);
    expect(firstTime.textContent).toBe(queuedTime);
    expect(originalNode()?.querySelector(".act-stamp, .act-receipt")).toBe(firstStamp);
    expect(scroller.scrollTop).toBe(180);
  };
  const firstRemoved: MutationRecord[] = [];
  const watcher = new MutationObserver(records => firstRemoved.push(...records.filter(record =>
    [...record.removedNodes].some(node => node === firstNode || node === firstRow || node === file))));
  watcher.observe(scroller, { childList: true, subtree: true });
  onTestFinished(() => watcher.disconnect());
  const staged = { ...initial, text_epoch: 4, waiting_in_zerus: localQueue.slice(1), local: [confirmed] };
  // The desktop composer can retire its queue entry against a receipt before
  // the independent Activity follow publishes the corresponding native event.
  receive({ ...emptyBatch(), composer: { ...staged, local: [] } });
  await flush();
  currentOriginal();
  receive({ ...emptyBatch(), composer: staged });
  await vi.waitFor(() => expect(waitingRows()).toHaveLength(2));
  currentOriginal();
  const sent = [...host.querySelectorAll(".act-scroll article")].filter(item => item.id === firstId);
  expect(sent).toHaveLength(1);
  expect(sent[0]).toBe(firstNode);
  expect(sent[0].classList.contains("act-outbox")).toBe(false);
  expect(sent[0].textContent).toContain("queue-fixture.txt");
  expect(editor().value).toBe("fourth draft still editable");
  expect(editor().readOnly).toBe(false);

  const activityKey = `run:${row.run_id}`;
  const scope = { run_id: row.run_id, conversation_id: row.conversation_id };
  const echo = { ...scope, seq: 103, type: "UserPromptSubmit", source: "opencode_native",
    request_id: confirmed.id, message_id: "msg_Output", detail: "same", at: confirmed.submitted_at };
  const interleaved = { ...scope, seq: 101, type: "AgentMessage", detail: "Unrelated activity", at: confirmed.submitted_at - 1 };
  receive({ ...emptyBatch(), activity: [{ computer: "", key: activityKey, kind: "events", payload: { events: [interleaved], cursor: 101 } }],
    composer: { ...staged, local: [] } });
  await flush();
  currentOriginal();
  receive({ ...emptyBatch(), activity: [{ computer: "", key: activityKey, kind: "events", payload: { events: [echo], cursor: 103 } }] });
  await vi.waitFor(() => expect(originalNode()?.querySelector(".act-receipt")?.textContent?.trim()).toBe(lang === "ru" ? "Отправлено" : "Sent"));
  currentOriginal();
  expect([...scroller.querySelectorAll("article.k-user")].slice(0, 3).map(item => item.id)).toEqual(
    localQueue.map(item => `item-local-${item.request_id}`));
  expect(firstRemoved).toHaveLength(0);
  watcher.disconnect();

  const binding = { key: initial.key, handle: initial.handle, target: { name: row.name, computer: "", run_id: row.run_id!, conversation_id: row.conversation_id! },
    selection_epoch: 1, route_revision: 2, queue_revision: 3,
    queue: [[localQueue[1].request_id, "unknown"], [localQueue[2].request_id, "waiting"]] } satisfies NonNullable<ComposerView["queue_binding"]>;
  const held = { ...staged, queue_binding: binding, waiting_in_zerus: [
    { ...localQueue[1], state: "unknown" as const, can_check_terminal: true, delivery_in_composer: true }, localQueue[2],
  ] };
  put({ ...row, phase: "idle", activity: "idle" });
  receive({ ...emptyBatch(), composer: { ...held, status: "", previous_message_pending: false } });
  await vi.waitFor(() => expect(visibleOrder()).toEqual(localQueue.slice(1).map(item => `item-local-${item.request_id}`)));
  expect(waitingRows()[1].getAttribute("data-blocked-by-request")).toBe(localQueue[1].request_id);
  expect(waitingRows()[1].querySelector(".act-inbox-hint")?.textContent).toBe(lang === "ru"
    ? `Ожидает первого сообщения в очереди (доставка не подтверждена): ${localQueue[1].preview}`
    : `Waiting on the first queued message (delivery not confirmed): ${localQueue[1].preview}`);
  expect(waitingRows()[1].querySelector(".act-stamp")?.getAttribute("title")).toBeNull();
  expect(host.querySelector(".cmp-delivery")).toBeNull();
  const removeButton = () => waitingRows().at(-1)?.querySelector<HTMLButtonElement>(".act-outbox-actions .icon-btn");
  const confirm = () => host.querySelector<HTMLButtonElement>(".act-outbox-confirm button:last-child");
  removeButton()!.click();
  const staleConfirmation = confirm()!;
  expect(staleConfirmation).not.toBeNull();

  const other = fixtureRow("Other session");
  const otherKey = draftKey({ computer: "", key: `run:${other.run_id}`, name: other.name,
    session_id: other.session_id, archive_id: null });
  const reopened = { ...held, queue_binding: { ...binding, handle: held.handle + 2 }, local: [], handle: held.handle + 2, text: "fourth draft still editable",
    terminal_only_outbox: [{ ...localQueue[0], run_id: row.run_id!, conversation_id: row.conversation_id!, attachments: localQueue[0].attachments ?? [] }] };
  vi.mocked(bridge.composerOpen).mockImplementation(async (selection) =>
    selection?.key === `run:${row.run_id}` ? reopened
      : selection?.key === `run:${other.run_id}` ? { ...initial, handle: initial.handle + 1, key: otherKey } : null);
  await open(other);
  expect(waitingRows()).toHaveLength(0);
  expect(originalNode()).toBeNull();
  expect(confirm()).toBeNull();
  staleConfirmation.click();
  expect(removals).toHaveLength(0);

  await open(row);
  await vi.waitFor(() => expect(waitingRows()).toHaveLength(2));
  expect(originalNode()?.textContent).toContain("queue-fixture.txt");
  expect(confirm()).toBeNull();
  expect(visibleOrder()).toEqual(localQueue.slice(1).map(item => `item-local-${item.request_id}`));
  removeButton()!.click();
  expect(confirm()).not.toBeNull();
  removedView = { ...reopened, waiting_in_zerus: [reopened.waiting_in_zerus[0]] };
  confirm()!.click();
  await vi.waitFor(() => expect(waitingRows()).toHaveLength(1));
  expect(removals).toEqual([{ handle: reopened.handle, request_id: localQueue[2].request_id,
    intent: { kind: "change", binding: reopened.queue_binding, action: { kind: "remove" } } }]);
  expect(editor().value).toBe("fourth draft still editable");
  const checkTerminal = () => [...host.querySelectorAll<HTMLButtonElement>(".act-scroll button")]
    .find(button => button.textContent?.trim() === labels.check);
  put({ ...row, conversation_id: "successor-conversation" });
  await vi.waitFor(() => expect(checkTerminal()).toBeUndefined());
  await open(row);
  await vi.waitFor(() => expect(checkTerminal()).toBeDefined());
  const check = checkTerminal();
  expect(check).toBeDefined();
  expect(waitingRows()[0].querySelector(".act-stamp")?.textContent?.trim()).toBe(labels.notConfirmed);
  check!.click();
  await vi.waitFor(() => expect(detailTab()).toBe("terminal"));
  expect(commands.filter(name => name === "send_message")).toHaveLength(3);

});

it("restores a cleared Waiting row into the current editor without sending", async () => {
  const height = vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockReturnValue(400);
  const width = vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockReturnValue(700);
  onTestFinished(() => { height.mockRestore(); width.mockRestore(); });
  const row = fixtureRow("Cleared fixture");
  const requestId = uuid(99101);
  const initial = { ...sessionComposer(row), available: true, unavailable_reason: "", offers_outbox: true };
  const binding: NonNullable<ComposerView["cleared_waiting"]> = {
    handle: initial.handle, key: initial.key, request_id: requestId,
    selection_epoch: 7, route_revision: 3, queue_revision: 9, editor_revision: 4,
    clear: {
      id: uuid(99102), name: row.name, session_id: row.session_id!, run_id: row.run_id!,
      predecessor: "cleared-conversation", reset: true, successor: row.conversation_id!,
    },
  };
  const original = {
    ...initial,
    text: "Existing editor",
    cleared_waiting: binding,
    waiting_in_zerus: [{
      request_id: requestId, run_id: row.run_id!, conversation_id: binding.clear.predecessor,
      state: "waiting" as const, text: "Original waiting message", preview: "Original waiting message",
    }],
  };
  vi.mocked(bridge.composerOpen).mockImplementation(async session => session?.name === row.name ? original : null);
  const calls: Array<{ name: string; args: unknown }> = [];
  transport.composer = (name, args) => {
    calls.push({ name, args });
    if (name === "composer_remove_waiting") return {
      ...initial, text_epoch: initial.text_epoch + 1,
      text: "Existing editor\n\nOriginal waiting message", waiting_in_zerus: [],
    };
  };
  await open(row);
  const button = (label: string) => [...host.querySelectorAll<HTMLButtonElement>(".act-scroll button")]
    .find(element => element.textContent?.trim() === label);
  await vi.waitFor(() => expect(button("Review queued message…")).toBeDefined());
  button("Review queued message…")!.click();
  button("Restore as draft")!.click();
  await vi.waitFor(() => expect(host.querySelector(".act-outbox")).toBeNull());
  expect(host.querySelector<HTMLTextAreaElement>(".cmp-editor")?.value).toBe("Existing editor\n\nOriginal waiting message");
  expect(calls.filter(call => call.name === "composer_remove_waiting")).toEqual([{
    name: "composer_remove_waiting",
    args: { handle: initial.handle, request_id: requestId, intent: { kind: "cleared", binding, restore: true } },
  }]);
  expect(calls.some(call => call.name === "send_message")).toBe(false);
});

const submissionLifecycleCases = [
  { lang: "en", phase: "ended" }, { lang: "ru", phase: "ended" },
  { lang: "en", phase: "disconnected" }, { lang: "ru", phase: "disconnected" },
  { lang: "en", phase: "reconnected" }, { lang: "ru", phase: "reconnected" },
] as const;

it.each(submissionLifecycleCases)("requires current Activity state for a pending submission after $phase in $lang", async ({ lang, phase }) => {
  transport.language = lang;
  const row = fixtureRow("Submission lifecycle");
  const key = (await open(row)).slice(1);
  const { run_id, conversation_id } = row;
  const history = { seq: 1, type: "prompt", detail: "Synthetic retained transcript" };
  const submitted = { request_id: uuid(90001), run_id, conversation_id, submitted_at: 1795684020, sender: "codex/example/helper" };
  const summary = { run_id, conversation_id, previous_message_pending: true, pending_zerus_submission: submitted };
  const state = (rev: number, value = summary, target = key) => ({ computer: "", key: target, kind: "state", payload: { rev, value } });
  const connection = (ready: boolean) => ({ computer: "", key, kind: "connection", payload: { ready } });
  const assertTranscript = () => {
    expect(activity.events()).toEqual([history]);
    expect(activity.transcriptSummary()?.run_id).toBe(run_id);
  };
  const card = () => host.querySelector<HTMLElement>(".act-zerus-submission");
  const stamp = () => card()?.querySelector("time")?.dateTime;
  const expected = new Date(submitted.submitted_at * 1000).toISOString();
  const name = lang === "ru" ? "Отправка Zerus ожидает подтверждения" : "Pending Zerus submission";
  receive({ ...emptyBatch(), activity: [
    { computer: "", key, kind: "replace", payload: { events: [history] } },
    state(2),
  ] });
  expect(card()?.getAttribute("aria-label")).toBe(name);
  expect(stamp()).toBe(expected);

  const ended = { computer: "", key, kind: "ended", payload: null };
  const lifecycle = phase === "ended" ? [ended] : phase === "disconnected" ? [connection(false)] : [connection(false), connection(true)];
  receive({ ...emptyBatch(), activity: lifecycle });
  expect(card()).toBeNull();
  assertTranscript();

  if (phase !== "reconnected") {
    // A delayed state with this key while the old follow is retired is still stale.
    const stale = { ...summary, pending_zerus_submission: { ...submitted, sender: "codex/example/old-follow" } };
    receive({ ...emptyBatch(), activity: [state(3, stale)] });
    expect(card()).toBeNull();
    expect(activity.transcriptSummary()).toMatchObject(summary);
    assertTranscript();
  }
  if (phase === "ended") {
    const next = fixtureRow("Replacement follow");
    const nextKey = (await open(next)).slice(1);
    receive({ ...emptyBatch(), activity: [state(4)] });
    expect(card()).toBeNull();
    const nextReceipt = { ...submitted, run_id: next.run_id, conversation_id: next.conversation_id, request_id: uuid(90002) };
    receive({ ...emptyBatch(), activity: [state(2, { run_id: next.run_id, conversation_id: next.conversation_id,
      previous_message_pending: true, pending_zerus_submission: nextReceipt }, nextKey)] });
    expect(stamp()).toBe(expected);
    return;
  }
  if (phase === "disconnected") {
    receive({ ...emptyBatch(), activity: [connection(true)] });
    expect(card()).toBeNull();
    assertTranscript();
  }
  // The replacement connection can start its revision stream over.
  receive({ ...emptyBatch(), activity: [state(1)] });
  expect(card()?.getAttribute("aria-label")).toBe(name);
  expect(stamp()).toBe(expected);
  assertTranscript();
});

it.each(["en", "ru"] as const)("renders only exact OpenCode inbox times in %s", async (lang) => {
  transport.language = lang;
  const height = vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockReturnValue(400);
  onTestFinished(() => height.mockRestore());
  const row = { ...fixtureRow("Private OpenCode inbox"), agent: "opencode", name: "opencode/example/inbox" };
  const key = (await open(row)).slice(1);
  const at = (minute: number) => +new Date(2026, 10, 3, 2, minute) / 1000;
  const inbox = (id: string, minute: number, timed = true) => ({
    message_id: id, source: "opencode_native", type: "UserPromptSubmit", delivery_state: "queued",
    at: at(minute), queued_at: timed ? at(minute) : undefined, detail: "Identical private preview",
  });
  const update = (events: ReturnType<typeof inbox>[]) => activity.applyActivity([
    { computer: "", key, kind: "replace", payload: { events } },
  ]);
  const shown = () => Array.from(host.querySelectorAll(".act-msg.k-user .act-time"), node => node.textContent);
  const expected = (minute: number) => lang === "ru" ? `В очереди с 3 ноября 02:0${minute}` : `Queued at Nov 3 02:0${minute}`;
  const unavailable = lang === "ru" ? "Время постановки в очередь неизвестно" : "Queue time unavailable";
  update([inbox("msg_old", 3), inbox("msg_same", 7), inbox("msg_legacy", 8, false)]);
  await vi.waitFor(() => expect(shown()).toEqual([expected(3), expected(7), unavailable]));
  update([inbox("msg_same", 7), inbox("msg_legacy", 8, false), inbox("msg_new", 9)]);
  await vi.waitFor(() => expect(shown()).toEqual([expected(7), unavailable, expected(9)]));
});

it("counts only the current OpenCode inbox and offers its existing removal capability", async () => {
  const row = { ...fixtureRow(), agent: "opencode", name: "opencode/example/queue" };
  vi.mocked(bridge.composerOpen).mockResolvedValue(sessionComposer(row));
  const key = (await open(row)).slice(1);
  const scope = { run_id: row.run_id, conversation_id: row.conversation_id };
  const replace = (delivery_state?: string) => activity.applyActivity([
    { computer: "", key, kind: "replace", payload: { events: [
      { ...scope, type: "UserPromptSubmit", source: "opencode_native", message_id: "msg_A", detail: "Keep this", delivery_state },
      { ...scope, type: "UserPromptSubmit", source: "opencode_native", message_id: "msg_B", detail: "Other turn",
        run_id: "previous", delivery_state: "queued" },
    ] } },
  ]);
  const state = (rev: number) => activity.applyActivity([
    { computer: "", key, kind: "state", payload: { rev, value: { ...scope, allowed_actions: ["remove_queued"] } } },
  ]);
  const chip = host.querySelector<HTMLButtonElement>(".cmp-queue")!;
  const count = () => chip.querySelector("b")!.textContent;
  const pop = () => host.querySelector<HTMLElement>(".queue-pop")!;
  chip.click();
  replace("queued");
  expect(count()).toBe("1");
  expect(pop().textContent).toContain("Keep this");
  expect(pop().textContent).not.toContain("Other turn");
  expect(pop().querySelector(".act-local-actions")).toBeNull();
  state(2);
  replace("not_delivered");
  expect(pop().textContent).toContain("Not delivered");
  expect(pop().querySelector(".act-local-actions button")?.textContent).toBe("Remove");
  activity.applyActivity([false, true].map(ready => ({ computer: "", key, kind: "connection" as const, payload: { ready } })));
  state(1);
  expect(count()).toBe("0");
  replace("queued");
  expect(count()).toBe("1");
  replace();
  expect(count()).toBe("0");
  replace("queued");
  expect(count()).toBe("0");
});

it("keeps live Activity concise until detailed output is enabled", async () => {
  const height = vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockReturnValue(400);
  onTestFinished(() => height.mockRestore());
  await (await import("./markdown")).loadMarkdown();
  const row = { ...fixtureRow("Private Claude conversation"), agent: "claude", status: "working", caption: "Working",
    turn_started: Math.floor(Date.now() / 1000) - 1044 };
  const key = (await open(row)).slice(1);
  activity.applyActivity([
    { computer: "", key, kind: "replace", payload: { events: [
      { seq: 1, type: "UserPromptSubmit", detail: "Operator prompt" },
      { seq: 2, type: "AgentThinking", detail: "Internal reasoning" },
      { seq: 3, type: "PreToolUse", tool: "Bash", detail: "Internal command" },
      { seq: 4, type: "PostToolUse", tool: "Bash", detail: "Internal result" },
      { seq: 5, type: "AgentMessage", detail: "Agent reply" },
      { seq: 6, type: "PermissionRequest", tool: "Write", detail: "Needs approval" },
    ] } },
    { computer: "", key, kind: "state", payload: { rev: 2, value: {
      run_id: row.run_id, conversation_id: row.conversation_id, current_tool: "Live tool", activity: "tool",
    } } },
  ]);
  const scroller = host.querySelector<HTMLDivElement>(".act-scroll")!;
  const copied = () => activityTexts.get(scroller)?.();
  const controls = host.querySelector(".cmp-status-row .cmp-activity-controls")!;
  const buttons = [...controls.querySelectorAll("button")];
  const [details, , , latest] = buttons;
  expect(buttons.map(b => b.getAttribute("aria-label"))).toEqual([
    "Detailed output", "Previous message from you", "Next message from you", "Jump to latest activity",
  ]);
  expect(latest.disabled).toBe(true);
  expect(host.querySelector(".cmp-toolbar .cmp-activity-controls")).toBeNull();
  expect(host.querySelector(".cmp-status-row")?.previousElementSibling).toBe(host.querySelector(".cmp-resize"));
  expect(details.getAttribute("aria-pressed")).toBe("false");
  await vi.waitFor(() => {
    expect(scroller.textContent).toContain("Operator prompt");
    expect(scroller.textContent).toContain("Agent reply");
    expect(scroller.textContent).toContain("Approval requested");
    expect(host.querySelector(".cmp-live-label")?.textContent).toBe("Working");
    expect(host.querySelector(".cmp-elapsed")?.textContent).toMatch(/^17m \d\ds$/);
    expect(host.querySelector(".cmp-live-detail")).toBeNull();
  });
  const reply = scroller.querySelector(".act-msg.k-agent");
  expect(scroller.querySelector(".act-thinking, .act-tools:not(.warn)")).toBeNull();
  expect(copied()).not.toContain("Internal");

  details.click();
  expect(flag("workspace/activityDetailedOutput")).toBe(true);
  expect(details.getAttribute("aria-pressed")).toBe("true");
  const thinking = () => scroller.querySelector<HTMLButtonElement>(".act-thinking button");
  await vi.waitFor(() => expect(thinking()?.getAttribute("aria-expanded")).toBe("false"));
  expect(scroller.textContent).toContain("1 tool call");
  expect(host.querySelector(".cmp-live-detail")?.textContent).toBe("Live tool");
  expect(copied()).not.toContain("Internal reasoning");
  thinking()!.click();
  await vi.waitFor(() => expect(scroller.textContent).toContain("Internal reasoning"));
  expect(copied()).toContain("Internal reasoning");

  details.click();
  expect(flag("workspace/activityDetailedOutput")).toBe(false);
  await vi.waitFor(() => expect(thinking()).toBeNull());
  expect(scroller.querySelector(".act-msg.k-agent")).toBe(reply);
  expect(copied()).not.toContain("Internal");
  details.click();
  await vi.waitFor(() => expect(thinking()?.getAttribute("aria-expanded")).toBe("false"));
  put({ ...row, status: "ready", caption: "Ready", turn_started: undefined });
  expect(host.querySelector(".cmp-live-label")?.textContent).toBe("Ready");
  expect(host.querySelector(".cmp-elapsed, .cmp-live-detail")).toBeNull();
});

it("keeps provider recovery beside usage and manual read actions out of the composer", async () => {
  const row = { ...fixtureRow("Provider failure"), status: "error", phase: "error", caption: "Provider error", unread: true };
  const view = { ...sessionComposer(row), available: true, unavailable_reason: "" };
  vi.mocked(bridge.composerOpen).mockResolvedValue(view);
  const key = (await open(row)).slice(1);
  const publish = (rev: number, run_id: string) => activity.applyActivity([{
    computer: "", key, kind: "state", payload: { rev, value: {
      run_id, conversation_id: row.conversation_id, phase: "error",
      provider_error: { error_kind: "quota", detail: "Example quota exceeded" },
    } },
  }]);
  publish(2, row.run_id!);
  const recovery = () => host.querySelector<HTMLButtonElement>('.cmp-metrics button[aria-label^="Provider error"]');
  await vi.waitFor(() => expect(recovery()?.textContent).toBe("Details"));
  expect(host.querySelector(".cmp-live-label")?.textContent).toBe("Provider error");
  expect(host.querySelector('.composer [aria-label="Mark as read"], .cmp-toolbar .cmp-alert')).toBeNull();
  recovery()!.click();
  expect(host.querySelector(".recovery-detail")?.textContent).toBe("Example quota exceeded");
  expect(host.querySelector(".recovery-actions")?.textContent).toContain("Refresh usage");
  receive({ ...emptyBatch(), composer: { ...view, rev: 2, status_error: true, status: "Check draft" } });
  expect(host.querySelector(".cmp-draft-notice")?.textContent).toBe("Check draft");
  expect(recovery()?.textContent).toBe("Provider error");
  publish(3, "different-run");
  expect(recovery()).toBeNull();
  expect(host.querySelector(".recovery-pop")).toBeNull();
});

it("keeps full cache and context controls independent and draft files outside the editor", async () => {
  const row = fixtureRow("Action bar");
  const view: ComposerView = {
    ...sessionComposer(row), available: true, unavailable_reason: "", attachments_available: true, can_send: true,
    cache: { visible: true, tone: "success", label: "Cache ~46m", short_label: "~46m" },
    cache_details: "Estimated cache expiry",
    context: { visible: true, tone: "success", text: "65% (165.2k/256k)", tooltip: "Context used", warning: false, percent: 65, accessible_name: "Context used" },
  };
  vi.mocked(bridge.composerOpen).mockResolvedValue(view);
  await open(row);
  const editor = host.querySelector(".cmp-editor");
  const buttons = () => [...host.querySelectorAll<HTMLButtonElement>(".cmp-metrics button")];
  await vi.waitFor(() => expect(buttons().map(button => button.textContent)).toEqual(["Cache ~46m", "65% (165.2k/256k)"]));
  buttons()[0].click();
  expect(host.querySelector(".cache-pop")?.textContent).toContain("Estimated cache expiry");
  buttons()[1].click();
  await vi.waitFor(() => expect(inspectorTab()).toBe("details"));

  receive({ ...emptyBatch(), composer: { ...view, rev: 2, attachments: [
    { mime: "text/plain", name: "example.txt", path: "/example/example.txt", reference: "[File #1]", bytes: 42, excerpt: "Example text" },
  ] } });
  const count = host.querySelector<HTMLButtonElement>('.cmp-toolbar button[aria-label="1 attached"]')!;
  expect(count).not.toBeNull();
  count.click();
  expect(host.querySelector(".att-pop .att-row")?.textContent).toContain("example.txt");
  expect(host.querySelector(".cmp-editor")).toBe(editor);
  expect(host.querySelector(".cmp-actions .cmp-send")?.textContent).toBe("Send");
});

it("mentions the chosen draft file at a backwards selection and again by keyboard at the attachment limit", async () => {
  const row = fixtureRow("Mention attached files");
  const attachments = Array.from({ length: 8 }, (_, i) => ({
    name: i === 7 ? "notes.txt" : "pasted-image.png", mime: i === 7 ? "text/plain" : "image/png",
    path: `/example/${i}`, reference: i === 7 ? "[File #9]" : `[Image #${i + 1}]`, bytes: 42, excerpt: null,
  }));
  const text = "[Image #6] 👋replace!";
  const view = { ...sessionComposer(row), handle: 806, available: true, unavailable_reason: "", attachments_available: true,
    can_send: true, attachments, text, anchor: text.length, position: text.length };
  vi.mocked(bridge.composerOpen).mockResolvedValue(view);
  const calls: string[] = [], edits: Array<Record<string, unknown> | undefined> = [];
  transport.composer = (name, args) => {
    calls.push(name);
    if (name === "composer_edit") edits.push(args);
  };
  await open(row);
  const editor = host.querySelector<HTMLTextAreaElement>(".cmp-editor")!;
  const chip = host.querySelector<HTMLButtonElement>(".cmp-attachments")!;
  editor.focus();
  editor.setSelectionRange(text.indexOf("replace"), text.length - 1, "backward");
  editor.dispatchEvent(new Event("select", { bubbles: true }));
  chip.click();
  await flush();
  const button = host.querySelector<HTMLButtonElement>('[aria-label="Mention [Image #6] in message"]')!;
  button.focus();
  button.click();
  expect(host.querySelector(".att-pop")).toBeNull();
  expect(editor.value).toBe("[Image #6] 👋 [Image #6] !");
  expect(document.activeElement).toBe(editor);
  expect([editor.selectionStart, editor.selectionEnd]).toEqual([editor.value.length - 1, editor.value.length - 1]);
  editor.setSelectionRange(editor.value.length, editor.value.length);
  editor.dispatchEvent(new Event("select", { bubbles: true }));
  chip.click();
  await flush();
  const last = host.querySelectorAll<HTMLElement>(".att-row")[7];
  last.focus();
  last.dispatchEvent(new KeyboardEvent("keydown", { key: "@", bubbles: true, cancelable: true }));
  expect(editor.value).toBe("[Image #6] 👋 [Image #6] ! [File #9] ");
  expect(document.activeElement).toBe(editor);
  expect(chip.textContent).toBe("8");
  expect(composer.view()?.attachments).toEqual(attachments);
  expect(composer.text()).toBe(editor.value);
  await composer.flush();
  expect(edits.at(-1)).toMatchObject({ handle: view.handle, text: editor.value, position: editor.value.length, anchor: editor.value.length });
  expect(calls.some(name => /attach|remove|pick|send_message/.test(name))).toBe(false);
});

it("refuses a mention past the byte limit, while sending or after switching drafts", async () => {
  const row = fixtureRow("Mention guards");
  const text = "я".repeat(32768);
  const view = { ...sessionComposer(row), handle: 807, available: true, unavailable_reason: "", attachments_available: true,
    can_send: true, text, attachments: [
      { mime: "text/plain", name: "example.txt", path: "/example/file", reference: "[File #1]", bytes: 42, excerpt: "Example text" },
    ] };
  vi.mocked(bridge.composerOpen).mockResolvedValue(view);
  await open(row);
  const chip = host.querySelector<HTMLButtonElement>(".cmp-attachments")!;
  const button = () => host.querySelector<HTMLButtonElement>(".att-mention")!;
  chip.click();
  await flush();
  expect(host.querySelector(".att-pop")).not.toBeNull();
  button().click();
  await flush();
  expect(host.querySelector(".att-pop")).toBeNull();
  expect(composer.text()).toBe(text);
  chip.click();
  await flush();
  expect(host.querySelector(".att-pop")).not.toBeNull();
  receive({ ...emptyBatch(), composer: { ...view, rev: 2, sending: true } });
  expect(button().disabled).toBe(true);
  composer.apply({ ...view, rev: 3, handle: view.handle + 1, text: "Other draft" });
  expect(host.querySelector(".att-pop")).toBeNull();
  expect(composer.text()).toBe("Other draft");
});

it.each(["en", "ru"] as const)("opens ordered OpenCode compaction reports in %s", async (lang) => {
  transport.language = lang;
  await setSetting("workspace/activityDetailedOutput", true, { persist: false });
  const height = vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockReturnValue(400);
  onTestFinished(() => height.mockRestore());
  await (await import("./markdown")).loadMarkdown();
  const row = { ...fixtureRow("Private OpenCode reports"), agent: "opencode", name: "opencode/example/reports" };
  const key = (await open(row)).slice(1);
  const native = (type: string, id: string, detail = "", tool = "") => ({
    type, source: "opencode_native", activity_key: `opencode:${id}`, message_id: id,
    at: 1793000000, detail, tool,
  });
  const tool = native("PreToolUse", "msg_tool:call", "printf output", "shell");
  const running = native("ToolProgress", "msg_tool:call:result", "", "shell");
  const summary = "## Objective\nSynthetic work\n\n### Next steps\n- Verify the fixture";
  const update = (...events: ReturnType<typeof native>[]) => activity.applyActivity([
    { computer: "", key, kind: "replace", payload: { events } },
  ]);
  const reports = () => [...host.querySelectorAll<HTMLElement>(".act-notice")];
  const button = (index: number) => reports()[index].querySelector<HTMLButtonElement>("button[aria-expanded]")!;
  update(tool, running, native("PreCompact", "msg_compact1"));
  await vi.waitFor(() => expect(reports()).toHaveLength(1));
  expect(reports()[0].textContent).toContain(lang === "ru" ? "Сжатие контекста" : "Compacting context");
  expect(button(0)).toBeNull();
  const first = reports()[0].id;
  const toolTitle = lang === "ru" ? "1 вызов инструмента, выполняется: 1" : "1 tool call, 1 running";
  expect(host.querySelector(".act-tools-head")?.textContent).toContain(toolTitle);
  const finished = native("PostToolUse", "msg_tool:call:result", "public result", "shell");
  const completed = native("PostCompact", "msg_compact1", summary);
  const second = native("PostCompact", "msg_compact2", summary);
  update(tool, finished, completed, native("AgentMessage", "msg_reply", "After the first report"), second);
  await vi.waitFor(() => expect(reports()).toHaveLength(2));
  expect(reports().map(report => report.id)).toEqual([first, "item-kopencode:msg_compact2"]);
  expect(reports()[0].textContent).toContain(lang === "ru" ? "Контекст сжат" : "Context compacted");
  expect(reports()[0].querySelector("h2")).toBeNull();
  button(0).click();
  await vi.waitFor(() => expect(button(0).getAttribute("aria-expanded"), reports()[0].outerHTML).toBe("true"));
  await vi.waitFor(() => expect(reports()[0].querySelector("h2")?.textContent, reports()[0].outerHTML).toBe("Objective"));
  expect(reports()[0].querySelector("h3")?.textContent).toBe("Next steps");
  expect(reports()[0].querySelector("li")?.textContent).toBe("Verify the fixture");
  expect(button(0).getAttribute("aria-expanded")).toBe("true");
  expect(button(1).getAttribute("aria-expanded")).toBe("false");
  update(tool, finished, completed, native("AgentMessage", "msg_reply", "After the first report"), second);
  expect(button(0).getAttribute("aria-expanded")).toBe("true");
});

function expectEmpty() {
  expect(selected()).toBeUndefined();
  expect(host.querySelector(".detail-empty")).not.toBeNull();
  for (const selector of [".detail-head", ".detail-tabs", ".inspector"]) expect(host.querySelector(selector), selector).toBeNull();
  expect(bridge.reportDetailInvariant).not.toHaveBeenCalled();
}

it("opens a shell's actual folder and copies its launch ID from the untracked header and Details", async () => {
  const name = "sh/sample/tools", key = "name:" + name;
  const cwd = "/srv/sample/very-long-folder-name-without-whitespace/tools";
  const row: ViewRow = { name, project: "sample", title: "Tools", agent: "sh", tracked: false, state: "running",
    status: "untracked", caption: "Not tracked", launch_id: uuid(4321), created: 42, cwd };
  const calls: Array<[string, Record<string, unknown> | undefined]> = [];
  transport.composer = (command, args) => { calls.push([command, args]); };
  vi.mocked(bridge.sessionFolderStatus).mockResolvedValue({ folder: true, shell: true, folder_hint: "Open session folder in file manager\n" + cwd });
  receive({ ...emptyBatch(), computers: [{ computer: "", status: "live", attempt: 0 }], upserts: [{ computer: "", key, row }] });
  setSelectedKey("\n" + key);
  await setSetting("workspace/inspectorTab", "details", { persist: false });
  await vi.dynamicImportSettled(); await flush();
  const header = (label: string) => host.querySelector<HTMLButtonElement>(`.detail-head button[aria-label="${label}"]`)!;
  const folder = header("Open session folder in file manager");
  expect(folder.dataset.tip).toBe("Open session folder in file manager\n" + cwd);
  const shell = header("Open shell in session folder");
  const copy = header("Copy launch ID");
  expect([folder.disabled, shell.disabled, copy.disabled]).toEqual([false, false, false]);
  expect(host.querySelector(".insp-body")?.textContent).toContain(row.launch_id);
  folder.click(); shell.click(); copy.click(); await flush();
  const input = { target: { computer: "", name, conversation_id: "", run_id: "" }, directory: cwd,
    agent_id: null, archive_id: null, folder_launch: { id: row.launch_id, created: 42 } };
  expect(calls.filter(([cmd]) => cmd === "session_folder_open")).toEqual([
    ["session_folder_open", { input, kind: "folder" }], ["session_folder_open", { input, kind: "shell" }],
  ]);
  expect(calls).toContainEqual(["copy_text", { text: row.launch_id }]);
});

it("offers a keyboard-accessible Show in session list button immediately after the conversation title", async () => {
  await open(fixtureRow());
  const title = host.querySelector(".detail-head h1")!;
  const button = title.nextElementSibling as HTMLButtonElement | null;
  expect(button?.tagName).toBe("BUTTON");
  expect(button?.getAttribute("aria-label")).toBe("Show in session list");
  expect(button?.getAttribute("data-tip")).toBe("Show in session list");
  expect(button?.disabled).toBe(false);
  expect(button?.tabIndex).toBe(0);
});

it("shows a new-name error in Rename and keeps valid inner spaces", async () => {
  await open(fixtureRow());
  const { actionEntries } = await import("./ActionDialogs");
  actionEntries(selected()!).rename.action(); await flush();
  const input = host.querySelector<HTMLInputElement>("#rename-tag")!;
  const submit = host.querySelector<HTMLButtonElement>("dialog form button[type=submit]")!;
  input.value = "bad$tag"; input.dispatchEvent(new Event("input", { bubbles: true })); await flush();
  expect(host.querySelector(".dlg-error")?.textContent).toBe("Names cannot contain shell syntax or invisible formatting characters.");
  expect(submit.disabled).toBe(true);
  input.value = "safe name"; input.dispatchEvent(new Event("input", { bubbles: true })); await flush();
  expect(host.querySelector(".dlg-error")).toBeNull();
  expect(submit.disabled).toBe(false);
});

const routes = (["activity", "processes", "terminal"] as const).flatMap((tab) =>
  (["plan", "details", "worktrees", "tasks"] as const).map((side) => ({ tab, side })));
it.each(routes)("retires the complete $tab / $side frame together when the catalog row disappears", async ({ tab, side }) => {
  const key = await open(fixtureRow(), tab, side);
  const parts = [".detail-head", ".detail-tabs", ".inspector"].map((selector) => host.querySelector(selector)!);
  const removed: Node[] = [];
  const observer = new MutationObserver((records) => records.forEach((record) => removed.push(...record.removedNodes)));
  observer.observe(host, { subtree: true, childList: true });
  remove(key); await flush(); observer.disconnect(); expectEmpty();
  // This is the new defensive ownership invariant, not a reproduction of the
  // historical screenshot: one removed DOM ancestor contains every old part.
  expect(removed.some((node) => parts.every((part) => node.contains(part)))).toBe(true);
});

it("keeps header, transcript, focus and inspector continuity on ordinary metadata updates", async () => {
  const row = fixtureRow(); await open(row);
  const head = host.querySelector(".detail-head"), scroll = host.querySelector<HTMLElement>(".act-scroll")!, inspector = host.querySelector(".inspector");
  scroll.focus(); put({ ...row, title: "Updated title", summary: "Updated metadata" }); await flush();
  expect(host.querySelector(".detail-head")).toBe(head);
  expect(host.querySelector(".act-scroll")).toBe(scroll);
  expect(host.querySelector(".inspector")).toBe(inspector);
  expect(host.querySelector(".detail-head h1")!.textContent).toContain("Updated title");
  expect(document.activeElement).toBe(scroll);
  expect(bridge.reportDetailInvariant).not.toHaveBeenCalled();
});

it.each(["terminate dialog", "cleanup panel", "pending replies"])("clears the detail with %s still outstanding", async (stage) => {
  const replies: (() => void)[] = [];
  vi.mocked(bridge.sessionFolderStatus).mockImplementation(() => new Promise((resolve) => replies.push(() => resolve(undefined as never))));
  vi.mocked(bridge.inspectSession).mockImplementation(() => new Promise((resolve) => replies.push(() => resolve(null))));
  const key = await open(fixtureRow());
  if (stage === "terminate dialog") {
    host.querySelector<HTMLButtonElement>('.detail-head button[data-tip="Session actions"]')!.click(); await flush();
    const archive = [...host.querySelectorAll<HTMLButtonElement>(".menu-item")].find((button) => button.textContent === "Stop and archive…")!;
    expect(archive.classList.contains("danger")).toBe(true);
    expect(menu()!.items).toContainEqual(expect.objectContaining({ label: "Stop and archive…", icon: "archive" }));
    archive.click(); await flush();
    expect(host.querySelector("#action-dlg-title")!.textContent).toBe("Terminate session?");
    expect(host.querySelector('dialog[aria-labelledby="action-dlg-title"] button.solid-danger')?.textContent).toBe("Stop and archive");
  } else if (stage === "cleanup panel") {
    openCleanup(); await vi.dynamicImportSettled(); await flush();
    expect(host.querySelector(".worktree-cleanup[open]")).not.toBeNull();
  }
  expect(replies.length).toBeGreaterThan(0);
  remove(key); await flush(); replies.forEach((reply) => reply()); await flush(); expectEmpty();
});

it.each([false, true])("removes the selected parent or preserves its selected child (child selected %s)", async (childSelected) => {
  const parent = fixtureRow("Parent"), child = fixtureRow("Child");
  child.parent = { machine, session_id: parent.session_id!, name: parent.name!, conversation_id: parent.conversation_id!, run_id: parent.run_id!, state: "live" };
  const parentKey = put(parent), childKey = put(child);
  receive({ ...emptyBatch(), machines: [{ computer: "", machine: machineMeta("fixture", {}, { machine_id: machine }) }],
    grouping: { loaded: true, default_project: "ungrouped", headers: [{ id: "example", name: "Example", color: null, accessible: true, collapsed: false, is_default: false, palette: 0 }], ready: true, reason: null, busy: false, status: "", status_error: false, conflicts: 0 },
    groups: [{ computer: "", key: parentKey.slice(1), group: "example", rank: 1 }, { computer: "", key: childKey.slice(1), group: "example", rank: 2 }] });
  setSelectedKey(childSelected ? childKey : parentKey); setDetailTab("activity"); await flush();
  expect(listRows().find((r) => r.type === "card" && r.session.key === childKey)).toMatchObject({ depth: 1 });
  remove(parentKey); await flush();
  if (childSelected) {
    expect(selected()?.key).toBe(childKey);
    expect(host.querySelector(".detail-head h1")!.textContent).toContain("Child");
    expect(host.querySelector(".detail-empty")).toBeNull();
    expect(listRows().find((r) => r.type === "card" && r.session.key === childKey)).not.toMatchObject({ depth: 1 });
  } else expectEmpty();
  remove(childKey); await flush(); expectEmpty();
});

it("keeps normal recorded archive browsing outside the live catalog", async () => {
  const liveKey = await open(fixtureRow());
  const originalFrame = host.querySelector(".detail-head")!.parentElement;
  const id = uuid(++serial), key = `\narchive:${id}`;
  vi.mocked(bridge.archivePage).mockResolvedValue({ rows: [{ group: "example", rank: 1, name: "codex/example/archived", agent: "codex", state: "archived", status: "ended", archive_id: id, archived_at: 100, run_id: "archived-run", conversation_id: "archived-conversation" }], next_cursor: "", previous_cursor: null, total: 1, position: 0 } as never);
  setStateFilter("archived"); archive.refresh(); await flush();
  setSelectedKey(key); setDetailTab("activity"); await vi.dynamicImportSettled(); await flush();
  expect(selected()?.archiveId).toBe(id);
  expect(host.querySelector(".detail-head h1")!.textContent).toContain("archived");
  expect(host.querySelector(".dh-actions .primary")?.textContent).toContain("Restore");
  expect(host.querySelector('.dh-actions [aria-label="Resume session"]')).toBeNull();
  expect(host.querySelector('.dh-actions [aria-label="Start fresh…"], .dh-actions [aria-label="Clear session"]')).toBeNull();
  expect(host.querySelector(".inspector")).not.toBeNull();
  expect(host.querySelector(".detail-empty")).toBeNull();
  expect(host.querySelector(".detail-head")!.parentElement).toBe(originalFrame);
  remove(liveKey); await flush();
  await new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
  expect(bridge.reportDetailInvariant).not.toHaveBeenCalled();
  const unrelated = fixtureRow("Unrelated"), unrelatedKey = put(unrelated); remove(unrelatedKey); await flush();
  expect(selected()?.key).toBe(key);
  expect(host.querySelector(".detail-head h1")!.textContent).toContain("archived");
  expect(bridge.reportDetailInvariant).not.toHaveBeenCalled();
});


function recordSessionActions() {
  const writes: unknown[] = [];
  transport.composer = (command, args) => {
    if (command === "run_action") {
      writes.push(args);
      return { outcome: "done", receipt: null, cleanup: null };
    }
  };
  return writes;
}

it.each([
  ["stopped", "en", "Resume session"],
  ["paused", "ru", "Возобновить сессию"],
] as const)("offers Resume in the %s session header and sends only that action", async (state, language, label) => {
  transport.language = language;
  const row = { ...fixtureRow(), state, status: "paused", resumable: true, allowed_actions: ["resume"] };
  await open(row);
  const resume = host.querySelector<HTMLButtonElement>(`.dh-actions button[aria-label="${label}"]`)!;
  expect(resume?.dataset.tip).toBe(label);
  const more = host.querySelector<HTMLButtonElement>(".dh-actions button:last-child")!;
  expect(resume.previousElementSibling).toBe(host.querySelector(".dh-actions .hbadge"));
  const freshLabel = language === "ru" ? "Начать заново…" : "Start fresh…";
  expect(more.previousElementSibling?.getAttribute("aria-label")).toBe(freshLabel);
  expect(more.previousElementSibling?.getAttribute("data-tip")).toBe(freshLabel);
  more.click();
  expect(menu()!.items.some(item => "label" in item && item.label === label)).toBe(false);
  expect(menu()!.items.some(item => "label" in item && item.label === freshLabel)).toBe(true);
  setMenu(undefined);
  const writes = recordSessionActions();
  resume.click();
  await flush();
  expect(writes).toEqual([expect.objectContaining({
    target: { computer: "", name: row.name, run_id: row.run_id, conversation_id: row.conversation_id },
    action: { kind: "resume" },
  })]);
});

it("keeps the context button in place and confirms Start fresh for the selected stopped session", async () => {
  const row = fixtureRow();
  await open(row);
  const button = host.querySelector<HTMLButtonElement>('.dh-actions [aria-label="Clear session"]')!;
  put({ ...row, state: "stopped", status: "paused", resumable: false });
  expect(host.querySelector('.dh-actions [aria-label="Start fresh…"]')).toBe(button);
  expect(button.disabled).toBe(false);
  receive({ ...emptyBatch(), computers: [{ computer: "", status: "reconnecting", attempt: 1 }] });
  expect(button.disabled).toBe(true);
  put({ ...row, state: "paused", status: "paused", resumable: true, allowed_actions: ["resume"] });
  expect(button.disabled).toBe(false);
  const writes = recordSessionActions();
  button.click();
  await flush();
  expect(host.querySelector("#action-dlg-title")?.textContent).toBe("Start fresh?");
  expect(host.querySelector("#action-dlg-body")?.textContent).toContain(row.name);
  expect(writes).toEqual([]);
  const confirm = host.querySelector<HTMLButtonElement>('dialog[aria-labelledby="action-dlg-title"] button.solid-danger')!;
  expect(confirm.textContent).toBe("Start fresh");
  confirm.click();
  await flush();
  expect(writes).toEqual([expect.objectContaining({
    target: { computer: "", name: row.name, run_id: row.run_id, conversation_id: row.conversation_id },
    action: { kind: "start_fresh" },
  })]);
  put(row);
  expect(host.querySelector('.dh-actions [aria-label="Clear session"]')).toBe(button);
});

it("keeps Resume scoped to the selected resumable session and never promotes Pause or Stop", async () => {
  const row = { ...fixtureRow(), state: "stopped", status: "paused", resumable: true, allowed_actions: ["resume"] };
  await open(row);
  const resume = () => host.querySelector('.dh-actions [aria-label="Resume session"]');
  expect(resume()).not.toBeNull();
  expect(host.querySelector('.dh-actions [aria-label="Clear session"]')).toBeNull();
  receive({ ...emptyBatch(), computers: [{ computer: "", status: "reconnecting", attempt: 1 }] });
  expect(resume()).toBeNull();
  put({ ...row, allowed_actions: ["forget"] });
  expect(resume()).toBeNull();
  put({ ...row, resumable: false });
  expect(resume()).toBeNull();
  put(row);
  expect(resume()).not.toBeNull();
  setSubagentOpen("child");
  expect(resume()).toBeNull();
  expect(host.querySelector('.dh-actions [aria-label="Start fresh…"]')).toBeNull();
  setSubagentOpen(undefined);
  expect(resume()).not.toBeNull();
  put({ ...row, state: "running", status: "ready", activity: "idle", allowed_actions: ["pause", "stop_saved"] });
  expect(resume()).toBeNull();
  expect(host.querySelector('.dh-actions [aria-label="Clear session"] + [aria-label="Session actions"]')).not.toBeNull();
  expect(host.querySelector('.dh-actions [aria-label^="Pause"], .dh-actions [aria-label^="Stop"]')).toBeNull();
});

it("keeps the moved row actions in the real session header menu", async () => {
  await open(fixtureRow());
  const button = host.querySelector<HTMLButtonElement>('button[data-tip="Session actions"]')!;
  button.click(); await flush();
  const labels = menu()!.items.flatMap((item) => "label" in item ? [item.label] : []);
  for (const label of ["Expand all collapsed", "Open folder", "Open shell in session folder", "Pause session", "Fork session…", "Set parent…", "Copy session name", "Copy session reference", "Copy folder path"]) {
    expect(labels, label).toContain(label);
  }
});

describe("Set parent across projects", () => {
  const computer = "00000000-0000-4000-8000-000000000099";

  async function openChoices(linked = false) {
    const child = fixtureRow("Child"), parent = fixtureRow("Actual supervisor");
    if (linked) child.parent = { machine: computer, name: parent.name, session_id: parent.session_id!,
      run_id: parent.run_id!, conversation_id: parent.conversation_id!, state: "live" };
    const childKey = await open(child), parentKey = put(parent);
    const header = (id: string, name: string) => ({ id, name, color: null, accessible: true, collapsed: false, is_default: id === "alpha", palette: 0 });
    receive({ ...emptyBatch(), machines: [{ computer: "", machine: { machine_id: computer } as never }],
      grouping: { loaded: true, default_project: "alpha", ready: true, reason: null, busy: false, status: "", status_error: false, conflicts: 0,
        headers: [header("alpha", "Child project"), header("beta", "Parent project")] },
      groups: [{ computer: "", key: childKey.slice(1), group: "alpha", rank: 0 }, { computer: "", key: parentKey.slice(1), group: "beta", rank: 0 }] });
    host.querySelector<HTMLButtonElement>('button[data-tip="Session actions"]')!.click(); await flush();
    [...host.querySelectorAll<HTMLButtonElement>(".menu-item")].find((button) => button.textContent === "Set parent…")!.click();
    await vi.dynamicImportSettled(); await flush();
    const dialog = host.querySelector<HTMLDialogElement>('dialog[aria-labelledby="parent-dlg-title"]')!;
    [...dialog.querySelectorAll<HTMLButtonElement>('[role="option"]')].find((button) => button.textContent!.includes(parent.title!))!.click();
    return { child, parent, childKey, dialog };
  }

  const projectOption = (dialog: HTMLElement, text: string) => [...dialog.querySelectorAll("label")].find((label) => label.textContent!.includes(text))?.querySelector<HTMLInputElement>("input");

  beforeEach(() => {
    transport.parent.mockReset();
    transport.parent.mockImplementation(async (...args) => ({
      project_status: (args[1] as { project?: { choice?: string } }).project?.choice === "move" ? "moved" : "kept",
    }));
  });

  it("uses the Advisor picker and clears project consent when searching for another parent", async () => {
    const { dialog, parent } = await openChoices();
    const rows = dialog.querySelectorAll<HTMLButtonElement>(".session-picker-row");
    expect([...rows].map(row => row.title)).toEqual([parent.name]);
    expect(rows[0].querySelector(".agent-tile")).toBeTruthy();
    expect(rows[0].querySelector(".sbadge")).toBeTruthy();
    projectOption(dialog, "Move to parent’s project")!.click();
    const search = dialog.querySelector<HTMLInputElement>('.session-picker [role="combobox"]')!;
    search.value = "not-a-session";
    search.dispatchEvent(new Event("input", { bubbles: true }));
    expect(dialog.querySelector('[type="submit"]:disabled')).toBeTruthy();
    expect(dialog.querySelector(".parent-project-choices")).toBeNull();
    search.value = parent.conversation_id!;
    search.dispatchEvent(new Event("input", { bubbles: true }));
    expect(projectOption(dialog, "Move to parent’s project")!.checked).toBe(false);
    expect(dialog.querySelector('[type="submit"]:disabled')).toBeTruthy();
    expect(transport.parent).not.toHaveBeenCalled();
    dialog.querySelector<HTMLButtonElement>(".dlg-foot button")!.click();
  });

  it("marks the current parent and asks for confirmation before detaching in the picker", async () => {
    const { dialog } = await openChoices(true);
    expect(dialog.querySelector(".session-picker-row")?.textContent).toContain("Current");
    const detach = () => [...dialog.querySelectorAll("button")].find(button => button.textContent === "Detach")!;
    detach().click(); await flush();
    expect(dialog.querySelector(".session-picker")).toBeNull();
    expect(dialog.open).toBe(true);
    expect(transport.parent).not.toHaveBeenCalled();
    detach().click(); await flush();
    expect(transport.parent).toHaveBeenCalledExactlyOnceWith(expect.anything(), { kind: "clear" });
    expect(dialog.open).toBe(false);
  });

  it.each(["Keep current project", "Move to parent’s project"])("writes the explicit %s choice once", async (choice) => {
    const { child, parent, dialog } = await openChoices();
    const submit = dialog.querySelector<HTMLButtonElement>('button[type="submit"]')!;
    expect(submit.disabled).toBe(true);
    projectOption(dialog, choice)!.click();
    expect(dialog.textContent).toContain("Child project");
    expect(dialog.textContent).toContain("Parent project");
    expect(submit.disabled).toBe(false);
    const form = dialog.querySelector("form")!;
    form.dispatchEvent(new Event("submit", { cancelable: true }));
    form.dispatchEvent(new Event("submit", { cancelable: true }));
    await flush();
    expect(transport.parent).toHaveBeenCalledExactlyOnceWith(
      { computer: "", name: child.name, run_id: child.run_id, conversation_id: child.conversation_id },
      expect.objectContaining({ kind: "set", name: parent.name, session_id: parent.session_id,
        project: expect.objectContaining({ choice: choice.startsWith("Move") ? "move" : "keep",
          child_project: "alpha", parent_project: "beta", child_id: child.session_id, machine_id: computer }) }),
    );
    expect(dialog.open).toBe(false);
  });

  it("cancels with zero writes even with Move selected", async () => {
    const { dialog } = await openChoices();
    projectOption(dialog, "Move to parent’s project")!.click();
    [...dialog.querySelectorAll("button")].find((button) => button.textContent === "Cancel")!.click();
    await flush();
    expect(dialog.open).toBe(false);
    expect(transport.parent).not.toHaveBeenCalled();
  });

  it("never drops a confirmed move choice when the displayed projects change", async () => {
    const { childKey, dialog } = await openChoices();
    projectOption(dialog, "Move to parent’s project")!.click();
    receive({ ...emptyBatch(), groups: [{ computer: "", key: childKey.slice(1), group: "beta", rank: 0 }] });
    expect(dialog.textContent).toContain("The sessions or projects changed.");
    expect(dialog.querySelector<HTMLButtonElement>('button[type="submit"]')?.disabled).toBe(true);
    dialog.querySelector("form")!.dispatchEvent(new Event("submit", { cancelable: true }));
    expect(transport.parent).not.toHaveBeenCalled();
  });

  it.each(["project write unconfirmed", "parent reply lost"])("closes without replay when the %s", async (failure) => {
    const partial = failure === "project write unconfirmed";
    if (partial) transport.parent.mockResolvedValueOnce({ project_status: "uncertain" });
    else transport.parent.mockRejectedValueOnce("The parent session change was not confirmed.");
    const { dialog } = await openChoices();
    projectOption(dialog, "Move to parent’s project")!.click();
    dialog.querySelector("form")!.dispatchEvent(new Event("submit", { cancelable: true }));
    await flush();
    expect(transport.parent).toHaveBeenCalledTimes(1);
    expect(dialog.open).toBe(false);
    expect(host.textContent).toContain(partial ? "The parent was set. Check the session’s project"
      : "The parent session change was not confirmed.");
  });


  it("waits for memberships before classifying an uninitialized project view", async () => {
    const { dialog } = await openChoices();
    receive({ ...emptyBatch(), grouping: { loaded: false, ready: false, reason: "Project sync is starting.",
      default_project: "ungrouped", headers: [], busy: false, status: "", status_error: false, conflicts: 0 } });
    dialog.querySelector("form")!.dispatchEvent(new Event("submit", { cancelable: true }));
    await flush();
    expect(dialog.querySelector<HTMLButtonElement>('button[type="submit"]')?.disabled).toBe(true);
    expect(transport.parent).not.toHaveBeenCalled();
  });

  it("does not submit apparently equal memberships from an unready project view", async () => {
    const { childKey, dialog } = await openChoices();
    receive({ ...emptyBatch(), groups: [{ computer: "", key: childKey.slice(1), group: "beta", rank: 0 }] });
    const { grouping } = await import("../../store/organization");
    receive({ ...emptyBatch(), grouping: { ...grouping(), ready: false, reason: "Project sync unavailable" } });
    dialog.querySelector("form")!.dispatchEvent(new Event("submit", { cancelable: true }));
    await flush();
    expect(dialog.querySelector<HTMLButtonElement>('button[type="submit"]')?.disabled).toBe(true);
    expect(transport.parent).not.toHaveBeenCalled();
  });

  it("binds a verified same-project confirmation without showing a move choice", async () => {
    const { childKey, dialog } = await openChoices();
    receive({ ...emptyBatch(), groups: [{ computer: "", key: childKey.slice(1), group: "beta", rank: 0 }] });
    expect(projectOption(dialog, "Move to parent’s project")).toBeUndefined();
    expect(dialog.querySelector<HTMLButtonElement>('button[type="submit"]')?.disabled).toBe(false);
    dialog.querySelector("form")!.dispatchEvent(new Event("submit", { cancelable: true }));
    await flush();
    expect(transport.parent).toHaveBeenCalledExactlyOnceWith(expect.anything(), expect.objectContaining({
      project: expect.objectContaining({ choice: "keep", child_project: "beta", parent_project: "beta" }),
    }));
  });

});

it("shows a neutral Archive beside destructive Forget in a stopped session's header", async () => {
  const row = { ...fixtureRow(), status: "paused", state: "stopped", allowed_actions: ["archive", "forget"] };
  await open(row);
  host.querySelector<HTMLButtonElement>('.detail-head button[data-tip="Session actions"]')!.click(); await flush();
  const entries = [...host.querySelectorAll<HTMLButtonElement>(".menu-item")];
  const archive = entries.find((button) => button.textContent === "Archive");
  const forget = entries.find((button) => button.textContent === "Forget saved session…");
  expect(entries.at(-1)?.textContent).toBe("Archive");
  expect(entries.at(-2)?.textContent).toBe("Forget saved session…");
  expect(archive?.classList.contains("danger")).toBe(false);
  expect(forget?.classList.contains("danger")).toBe(true);
  expect(menu()!.items).toContainEqual(expect.objectContaining({ label: "Archive", icon: "archive" }));
  expect(menu()!.items).toContainEqual(expect.objectContaining({ label: "Forget saved session…", icon: "trash" }));
});

describe("an archive search keeps the archive status and paging (zerus-5wmh.13.17 (4))", () => {
  afterEach(() => setSearch(""));

  it("shows the window, Newer and Older for the query's page, and a capped total as N+", async () => {
    vi.mocked(bridge.archivePage).mockResolvedValue({ rows: [], next_cursor: "c", previous_cursor: "p", total: 10_000, total_capped: true, position: 50 } as never);
    put(fixtureRow());
    setStateFilter("archived"); await flush();
    setSearch("needle"); await flush();
    await vi.waitFor(() => expect(vi.mocked(bridge.archivePage).mock.calls.some((call) => call[4] === "needle")).toBe(true), { timeout: 3000 });
    await vi.waitFor(() => expect(host.querySelector(".archive-status")?.textContent).toBe("0 shown of 10000+"), { timeout: 3000 });
    expect([...host.querySelectorAll(".archive-nav")].map((b) => b.getAttribute("aria-label"))).toEqual(["Newer sessions", "Older sessions"]);
    // The results list still shows the search (messages and the page's archive rows).
    expect(host.querySelector(".search-results, [role=listbox]")).not.toBeNull();
  });

  it("never says no matches while the archive scan is still partial (zerus-080n8)", async () => {
    vi.mocked(bridge.archivePage).mockResolvedValue({ rows: [], next_cursor: "c", previous_cursor: null, total: 0, total_capped: true, position: 0, partial: true, searched: 25_000, bounded: true } as never);
    put(fixtureRow());
    setStateFilter("archived"); await flush();
    setSearch("needle"); await flush();
    await vi.waitFor(() => expect(host.querySelector(".archive-status")?.textContent).toBe("0 shown, 25000 searched so far"), { timeout: 3000 });
    await vi.waitFor(() => expect(host.querySelector(".content-search .empty h3")?.textContent).toBe("0 shown, 25000 searched so far"), { timeout: 3000 });
    expect(host.querySelector(".content-search .empty p")?.textContent).toBe("Older continues the search.");
    expect(host.textContent).not.toContain("No matching sessions");
    expect(host.textContent).not.toContain("0+");
  });
});

describe("a shown tool search hit (zerus-tso9j, zerus-2r73y)", () => {
  const toolHit = (row: ViewRow, detail: string): SearchHit => ({ name: row.name!, run_id: row.run_id!, conversation_id: row.conversation_id!, archive_id: "", message_id: "m",
    at: 1_793_000_000, role: "tool", snippet: "", event: { seq: 1, type: "PostToolUse", tool: "Bash", at: 1_793_000_000, detail }, content_truncated: false, session: null, group: "" });
  const show = async (detail: string) => {
    const row = fixtureRow(); const key = await open(row);
    setSearchPreview({ key, run: row.run_id!, conversation: row.conversation_id!, query: "needle", hit: toolHit(row, detail) }); await flush();
    return () => host.querySelector(".search-preview .act-tool-detail");
  };
  afterEach(() => clearSearchPreview());

  it("keeps all four Activity buttons mounted when returning from search to the live end", async () => {
    const row = fixtureRow();
    const key = await open(row);
    const buttons = () => [...host.querySelectorAll<HTMLButtonElement>(".cmp-activity-controls button")];
    const initial = buttons();
    expect(initial).toHaveLength(4);
    const latest = initial[3];
    expect(latest.disabled).toBe(true);
    setSearchPreview({ key, run: row.run_id!, conversation: row.conversation_id!, query: "needle", hit: toolHit(row, "needle") });
    await flush();
    expect(latest.disabled).toBe(false);
    expect(latest.title).toBe("Back to latest activity");
    latest.click();
    await flush();
    expect(searchPreview()).toBeFalsy();
    expect(latest.disabled).toBe(true);
    expect(latest.title).toBe("Jump to latest activity");
    expect(buttons()).toHaveLength(4);
    buttons().forEach((button, i) => expect(button).toBe(initial[i]));
  });

  it("keeps a search hit while the selected session hydrates a saved queue", async () => {
    const row = fixtureRow();
    const key = put(row);
    let finish!: (view: ComposerView) => void;
    vi.mocked(bridge.composerOpen).mockImplementation(selection => selection?.name === row.name
      ? new Promise(resolve => { finish = resolve; }) : Promise.resolve(null));
    setSelectedKey(key);
    setDetailTab("activity");
    setSearchPreview({ key, run: row.run_id!, conversation: row.conversation_id!, query: "needle", hit: toolHit(row, "Saved needle") });
    await vi.waitFor(() => expect(host.querySelector(".search-preview mark")?.textContent).toBe("needle"));
    finish({ ...sessionComposer(row), waiting_in_zerus: [{ request_id: uuid(99012), state: "unknown", preview: "Restored original",
      run_id: row.run_id!, conversation_id: row.conversation_id!, delivery_in_composer: true }] });
    await flush();
    expect(host.querySelector(".search-preview mark")?.textContent).toBe("needle");
  });

  it("Show more reveals a match past the first 2,000 characters", async () => {
    const detail = await show(`${"x".repeat(2_200)}needle${"y".repeat(1_000)}`);
    expect(detail()!.textContent).toHaveLength(2_000);
    [...host.querySelectorAll<HTMLButtonElement>(".search-preview button")].find((b) => b.textContent === "Show more")!.click(); await flush();
    expect(detail()!.textContent).toHaveLength(3_206);
    expect([...detail()!.querySelectorAll("mark")].map((m) => m.textContent)).toEqual(["needle"]);
  });

  it("marks the new query when another hit of the same session shows (zerus-2r73y.1)", async () => {
    const row = fixtureRow(); const key = await open(row);
    const marks = () => [...host.querySelectorAll(".search-preview mark")].map((m) => m.textContent);
    const showHit = async (query: string, hit: SearchHit) => { setSearchPreview({ key, run: row.run_id!, conversation: row.conversation_id!, query, hit }); await flush(); };
    await showHit("needle", toolHit(row, "needle and prefix"));
    expect(marks()).toEqual(["needle"]);
    await showHit("prefix", { ...toolHit(row, "prefix only here"), message_id: "m2", event: { seq: 2, type: "PostToolUse", tool: "Bash", at: 1_793_000_100, detail: "prefix only here" } });
    expect(marks()).toEqual(["prefix"]);
    // A reply hit (Markdown) follows the query the same way.
    const reply = (n: number, detail: string): SearchHit => ({ ...toolHit(row, detail), message_id: `r${n}`, role: "assistant", event: { seq: 10 + n, type: "AgentMessage", at: 1_793_000_200 + n, detail } });
    await showHit("alpha", reply(1, "alpha beta"));
    await vi.waitFor(() => expect(marks()).toEqual(["alpha"]));
    await showHit("beta", reply(2, "beta gamma"));
    await vi.waitFor(() => expect(marks()).toEqual(["beta"]));
  });

  it("marks the query in a tool hit's output, and only inside the hit", async () => {
    const detail = await show("a needle tool output with NEEDLE twice");
    expect([...detail()!.querySelectorAll("mark")].map((m) => m.textContent)).toEqual(["needle", "NEEDLE"]);
    clearSearchPreview(); await flush();
    expect(host.querySelector(".search-preview")).toBeNull();
    expect(host.querySelector(".act-scroll mark")).toBeNull();
  });
});

describe("the header's keep-warm mark (zerus-yacns)", () => {
  const warmRow = (keep_warm: Record<string, unknown> | undefined) => ({ ...fixtureRow("Warm"), keep_warm }) as ViewRow;
  const now = () => Date.now() / 1000;
  const on = (until: number | null, revision = 2) => ({ enabled: true, until, revision, state: "waiting", next_at: null, reason: "", turn_active: false });
  const mark = () => host.querySelector<HTMLButtonElement>(".detail-head .dh-row2 .dh-warm");

  it("shows the bolt and the time left, or an infinity sign for Always, directly after the model and effort", async () => {
    const row = { ...warmRow(on(now() + 2 * 3600 - 30)), model: "claude-opus-5-5", effort: "xhigh" }; await open(row);
    const shown = mark()!;
    expect(shown.textContent).toBe("1 h 59 m");
    expect(shown.getAttribute("aria-label")).toBe("Keep cache warm: 1 h 59 m left");
    expect(shown.title.split("\n")[0]).toBe("Keep cache warm: 1 h 59 m left");
    expect(shown.previousElementSibling).toBe(host.querySelector(".detail-head .dh-model"));
    expect(shown.previousElementSibling?.textContent).toBe("claude-opus-5-5 xhigh");
    put({ ...row, keep_warm: on(null, 3) }); await flush();
    expect(mark()).toBe(shown);
    expect([mark()!.textContent, mark()!.getAttribute("aria-label")]).toEqual(["∞", "Keep cache warm: Always"]);
  });

  it("keeps the remote session's mark directly after its model and effort (zerus-63zvg)", async () => {
    const row = { ...warmRow(on(null)), model: "claude-opus-5-5", effort: "xhigh", machine: "Remote fixture" };
    const computer = "warm-remote", key = `run:${row.run_id}`;
    receive({ ...emptyBatch(), computers: [{ computer, status: "live", attempt: 0 }], upserts: [{ computer, key, row }] });
    setSelectedKey(`${computer}\n${key}`); await vi.dynamicImportSettled(); await flush();
    expect(selected()?.computer).toBe(computer);
    const model = host.querySelector(".detail-head .dh-model")!;
    expect(model.textContent).toBe("claude-opus-5-5 xhigh");
    expect(model.nextElementSibling).toBe(mark());
    expect(mark()?.getAttribute("aria-label")).toBe("Keep cache warm: Always");
    receive({ ...emptyBatch(), replaces: [{ computer, rows: [] }] });
  });

  it("shows nothing while keep-warm is off or not reported", async () => {
    const row = warmRow({ ...on(null), enabled: false, state: "off" }); await open(row);
    expect(mark()).toBeNull();
    put({ ...row, keep_warm: undefined }); await flush();
    expect(mark()).toBeNull();
  });

  it("keeps the same mark node through refreshes and clock ticks", async () => {
    vi.useFakeTimers({ toFake: ["setInterval", "clearInterval", "Date"] });
    try {
      const row = warmRow(on(now() + 3 * 3600)); await open(row);
      const shown = mark()!, removed: Node[] = [];
      expect(shown).not.toBeNull();
      const observer = new MutationObserver((records) => records.forEach((record) => removed.push(...record.removedNodes)));
      observer.observe(host, { subtree: true, childList: true });
      for (let tick = 0; tick < 3; tick++) {
        vi.advanceTimersByTime(30_000);
        put({ ...row, summary: `Refresh ${tick}`, keep_warm: on(now() + 3 * 3600 - tick, 2 + tick) }); await flush();
      }
      observer.disconnect();
      expect(mark()).toBe(shown);
      expect(removed.filter((node) => node === shown || node.contains(shown))).toEqual([]);
    } finally { vi.useRealTimers(); }
  });

  it("opens Details at the Keep cache warm control when clicked", async () => {
    await setSetting("workspace/inspectorOpen", false, { persist: false });
    await setSetting("workspace/inspectorClosed", JSON.stringify(["details-session"]), { persist: false });
    vi.mocked(bridge.inspectSession).mockResolvedValue(null);
    const key = put(warmRow(on(null))); setSelectedKey(key); setDetailTab("activity"); await flush();
    mark()!.click(); await vi.dynamicImportSettled(); await flush();
    await vi.waitFor(() => expect(host.querySelector(".kw-row button[role=switch]")).not.toBeNull());
    expect(inspectorTab()).toBe("details");
    await vi.waitFor(() => expect(document.activeElement).toBe(host.querySelector(".kw-row button[role=switch]")));
  });
});


it("shows the bound Team tab's unread count from the producer's list while Activity is selected", async () => {
  const { teams } = await import("../../store/teams");
  transport.enablesTeams = true;
  try { await teams.recheck(); } finally { transport.enablesTeams = false; }
  const lead = contact.list.teams[0].lead_session;
  receive({ ...emptyBatch(),
    machines: [{ computer: "", machine: machineMeta("fixture", {}, { machine_id: lead.machine }) }],
    teams: [{ computer: "", key: "list", kind: "list", payload: contact.list }],
  });
  await open({ ...fixtureRow(), launch_id: lead.session_id.slice("launch_id:".length) });
  const badge = host.querySelector('[data-tab="team"] [data-team-tab-notices]');
  expect(badge?.textContent).toBe("1");
  expect(host.querySelector('[data-tab="team"]')?.getAttribute("aria-selected")).toBe("false");
});

function sessionComposer(row: ViewRow): ComposerView {
  return {
    handle: 118, key: draftKey({ computer: "", key: `run:${row.run_id}`, name: row.name, session_id: row.session_id, archive_id: null }),
    loaded: true, rev: 1, text_epoch: 1, text: "Private Antigravity draft", position: 0, anchor: 0,
    attachments: [], removed: null, attaching: false, sending: false, waiting: null, uncertain: false,
    status: "", status_error: false, can_send: false, send_label: { source: "Send" }, available: false,
    unavailable_reason: "Legacy Antigravity sessions are read-only.",
    block_reason: null, attachments_available: false, attachments_reason: "", session_status: "", session_status_error: false,
    session_blocks_input: false, inspect_error: false, local: [], compacting: false, cancel_send: false, input_visible: true,
    question: null, queue: null, cache: { visible: false, tone: "quiet", label: "", short_label: "" },
    cache_warning: "", cache_details: "",
    context: { visible: false, tone: "quiet", text: "", tooltip: "", warning: false, percent: null, accessible_name: "" },
    clear: { enabled: false, dismiss: false, title: "", text: "", confirm: "", run: "", conversation: "", cache_enabled: false, running: false, reason: "", cache_reason: "" },
  };
}

it("keeps inherited Codex person rows and the current message in page context", async () => {
  const height = vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockReturnValue(500);
  const width = vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockReturnValue(700);
  onTestFinished(() => { height.mockRestore(); width.mockRestore(); });
  const row = fixtureRow("Forked Activity");
  const request = uuid(99117);
  const current: LocalMessage = {
    id: request, text: "Current request", status: "sent", attachments: [], run_id: row.run_id!, conversation_id: row.conversation_id!,
    submitted_at: 200, error: "", uncertain: false, message_id: null, submitted_text: null, source: null, voice: null,
  };
  let draft = { ...sessionComposer(row), available: true, unavailable_reason: "", can_send: true, local: [current] };
  vi.mocked(bridge.composerOpen).mockImplementation(async session => session?.name === row.name ? draft : null);
  await open(row);
  const inherited = [
    { type: "UserPromptSubmit", source: "codex_transcript", inherited_from: "codex/example/parent", conversation_id: "parent", message_id: "msg_parent", detail: "Parent prompt", at: 100 },
    { type: "UserPromptSubmit", source: "codex_transcript", inherited_from: "codex/example/parent", conversation_id: "parent", message_id: "event-parent", detail: "Parent prompt", at: 100.001 },
    { type: "AgentMessage", source: "codex_transcript", inherited_from: "codex/example/parent", conversation_id: "parent", message_id: "reply-parent", detail: "Parent reply", at: 101 },
  ];
  draft = { ...draft, local: [] };
  receive({ ...emptyBatch(), composer: draft, activity: [{ computer: "", key: `run:${row.run_id}`, kind: "state", payload: {
    rev: 1, value: { run_id: row.run_id, conversation_id: row.conversation_id, inherited_history: inherited },
  } }] });
  await vi.waitFor(() => expect(host.textContent).toContain("Parent reply"));
  const rows = [...host.querySelectorAll<HTMLElement>(".act-virtual-row")];
  const rowId = (item: HTMLElement) => item.querySelector<HTMLElement>("[id]")?.id ?? item.id;
  const parent = rows.filter(item => item.textContent?.includes("Parent prompt"));
  expect(parent.map(rowId)).toEqual([
    "item-pcodex_transcript:parent:UserPromptSubmit:msg_parent",
    "item-pcodex_transcript:parent:UserPromptSubmit:event-parent",
  ]);
  const currentRow = rows.findIndex(item => rowId(item) === `item-local-${request}`);
  const fork = rows.findIndex(item => item.textContent?.includes("Forked here"));
  expect(fork).toBeGreaterThan(rows.findIndex(item => rowId(item) === rowId(parent[1])));
  expect(currentRow).toBeGreaterThan(fork);
});

it("keeps Watch inherited prompts and places the current receipt in conversation order", async () => {
  const height = vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockReturnValue(500);
  const width = vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockReturnValue(700);
  onTestFinished(() => { height.mockRestore(); width.mockRestore(); });
  const row = { ...fixtureRow("Forked Activity"), name: "codex/example/fork", agent: "codex" };
  const request = uuid(99117);
  const current: LocalMessage = {
    id: request, text: "Current request", status: "sent", attachments: [], run_id: row.run_id!, conversation_id: row.conversation_id!,
    submitted_at: 200, error: "", uncertain: false, message_id: null, submitted_text: null, source: null, voice: null,
  };
  let draft = { ...sessionComposer(row), available: true, unavailable_reason: "", can_send: true, local: [current] };
  vi.mocked(bridge.composerOpen).mockImplementation(async session => session?.name === row.name ? draft : null);
  await open(row);
  const inherited = [
    { type: "UserPromptSubmit", source: "codex_transcript", inherited_from: "codex/example/parent", conversation_id: "parent", message_id: "msg_parent", detail: "Parent prompt", at: 100 },
    { type: "UserPromptSubmit", source: "codex_transcript", inherited_from: "codex/example/parent", conversation_id: "parent", message_id: "event-parent", detail: "Parent prompt", at: 100.001 },
    { type: "AgentMessage", source: "codex_transcript", inherited_from: "codex/example/parent", conversation_id: "parent", message_id: "reply-parent", detail: "Parent reply", at: 101 },
  ];
  await vi.waitFor(() => expect(host.querySelector(`#item-local-${request}`)).not.toBeNull());
  const scope = { run_id: row.run_id, conversation_id: row.conversation_id };
  const receipt = { ...scope, type: "UserPromptSubmit", source: "hgs_delivery", seq: 10,
    detail: current.text, message_id: request, at: 201 };
  const reply = { ...scope, type: "AgentMessage", seq: 11, detail: "Child reply", at: 205 };
  const provider_messages = inherited.map(({ type, ...event }) => ({ ...event, type: "Inherited", inherited_type: type }));
  draft = { ...draft, local: [] };
  const key = `run:${row.run_id}`;
  receive({ ...emptyBatch(), composer: draft, activity: [
    { computer: "", key, kind: "replace", payload: { events: [receipt, reply], cursor: 11 } },
    { computer: "", key, kind: "state", payload: {
      rev: 1, value: { ...scope, codex_inherited_history: true, provider_messages },
    } },
  ] });
  await vi.waitFor(() => expect(host.textContent).toContain("Parent reply"));
  const rows = [...host.querySelectorAll<HTMLElement>(".act-virtual-row")];
  const rowId = (item: HTMLElement) => item.querySelector<HTMLElement>("[id]")?.id ?? item.id;
  expect(rows.map(rowId)).toEqual([
    "item-inherited-pcodex_transcript:parent:UserPromptSubmit:msg_parent",
    "item-pcodex_transcript:parent:UserPromptSubmit:msg_parent",
    "item-pcodex_transcript:parent:UserPromptSubmit:event-parent",
    "item-pcodex_transcript:parent:AgentMessage:reply-parent",
    `item-forked-local-${request}`,
    `item-local-${request}`,
    "item-s11",
  ]);
});

it.each(["en", "ru"] as const)("dismisses a past Kimi compaction notice without using a delivery action in %s", async (lang) => {
  transport.language = lang;
  const labels = lang === "ru" ? {
    notice: "Сжатие контекста не подтверждено. Проверьте терминал; черновик сохранён без отправки.",
    dismiss: "Закрыть уведомление о сжатии контекста",
    unknown: "Результат сжатия контекста пока неизвестен. Проверьте терминал.",
  } : {
    notice: "Compaction was not confirmed. Check Terminal; your draft was kept without sending.",
    dismiss: "Dismiss compaction notice",
    unknown: "The compaction result is still unknown. Check Terminal.",
  };
  const source = "Compaction was not confirmed. Check Terminal; your draft was kept without sending.";
  const unknown = "The compaction result is still unknown. Check Terminal.";
  const row: ViewRow = { ...fixtureRow("Kimi fixture"), name: "kimi/example/compaction-notice", agent: "kimi" };
  const original = uuid(901), later = uuid(902);
  const attachments: ComposerView["attachments"] = [
    { name: "fixture.txt", mime: "text/plain", reference: "@fixture.txt", bytes: 4, path: "zerus-file://fixture.txt", excerpt: "test" },
  ];
  let draft: ComposerView & { compaction_notice_id?: string } = {
    ...sessionComposer(row), text: "Keep my draft @fixture.txt", attachments, available: true,
    attachments_available: true, unavailable_reason: "", status: source,
    status_error: true, uncertain: true, can_send: false, compaction_notice_id: original,
  };
  vi.mocked(bridge.composerOpen).mockImplementation(async session => session?.name === row.name ? draft : null);
  const calls: Array<[string, unknown]> = [];
  const publish = () => receive({ ...emptyBatch(), composer: draft });
  transport.composer = (command, args) => {
    calls.push([command, args]);
    if (command === "composer_dismiss_compaction_notice") {
      draft = { ...draft, status: unknown, compaction_notice_id: undefined };
      queueMicrotask(publish);
    }
  };
  const key = await open(row);
  const editor = () => host.querySelector<HTMLTextAreaElement>(".cmp-editor")!;
  const send = () => host.querySelector<HTMLButtonElement>(".cmp-actions button.primary")!;
  const dismiss = () => host.querySelector<HTMLButtonElement>(`button[aria-label="${labels.dismiss}"]`);
  await vi.waitFor(() => expect(dismiss()).not.toBeNull());
  expect(host.querySelector(".cmp-draft-status")?.textContent).toContain(labels.notice);
  expect(send().disabled).toBe(true);
  dismiss()!.focus();
  dismiss()!.click();
  await vi.waitFor(() => expect(dismiss()).toBeNull());
  expect(calls).toEqual([["composer_dismiss_compaction_notice", { handle: draft.handle, requestId: original }]]);
  expect(host.textContent).toContain(labels.unknown);
  expect(editor().value).toBe(draft.text);
  expect(document.activeElement).toBe(editor());
  expect(send().disabled).toBe(true);

  setSelectedKey(undefined); await flush();
  setSelectedKey(key); await flush();
  await vi.waitFor(() => expect(editor().value).toBe(draft.text));
  expect(dismiss()).toBeNull();
  expect(send().disabled).toBe(true);
  expect(host.textContent).toContain(labels.unknown);

  draft = { ...draft, status: source, compaction_notice_id: later };
  publish();
  await vi.waitFor(() => expect(dismiss()).not.toBeNull());
  expect(host.querySelector(".cmp-draft-status")?.textContent).toContain(labels.notice);
  dismiss()!.click();
  await vi.waitFor(() => expect(calls.at(-1)).toEqual(["composer_dismiss_compaction_notice", { handle: draft.handle, requestId: later }]));
  expect(editor().value).toBe("Keep my draft @fixture.txt");
  expect(draft.attachments).toEqual(attachments);
  expect(send().disabled).toBe(true);
});

it.each(["en", "ru"] as const)("keeps retired Antigravity history readable without active controls in %s", async (lang) => {
  transport.language = lang;
  const height = vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockReturnValue(400);
  const width = vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockReturnValue(700);
  onTestFinished(() => { height.mockRestore(); width.mockRestore(); });
  const row: ViewRow = { ...fixtureRow("Private Antigravity"), name: "agy/example/fixture", agent: "agy",
    state: "running", status: "working", process_state: "running", resumable: true,
    allowed_actions: ["pause", "archive", "rename", "terminate"], model: "Historical model", effort: "high", terminal_supported: true };
  const view = { ...sessionComposer(row), available: true, can_send: true, unavailable_reason: "" };
  vi.mocked(bridge.composerOpen).mockImplementation(async s => s?.name === row.name ? view : null);
  const key = (await open(row)).slice(1);
  const writes: unknown[] = [], inspections: unknown[] = [];
  transport.composer = (command, args) => {
    if (command === "local_inspect") {
      inspections.push(args);
      return { kind: "activity", run_id: row.run_id, conversation_id: row.conversation_id };
    }
    if (["send_message", "local_retry", "composer_allow_retry", "run_action"].includes(command)) writes.push(args);
    return undefined;
  };
  receive({ ...emptyBatch(), activity: [{
    computer: "", key, kind: "state", payload: { rev: 2, value: { backend: "agy", run_id: row.run_id,
      conversation_id: row.conversation_id, terminal_supported: true, activity_supported: true, send_supported: true,
      send_available: true, allowed_actions: ["pause", "archive", "rename", "terminate"], resumable: true,
      runtime_state: "live", phase: "working", interrupt_supported: true, turn_started: 5, settings_change_supported: true } },
  }] });
  expect(selected()?.agent).toBe("agy");
  expect(host.querySelector(".detail-head .agent-badge")?.getAttribute("title")).toBe("Google Antigravity");
  expect(host.querySelector(".detail-head")?.textContent).toContain("Historical model");
  expect(host.querySelector(".cmp-actions .cmp-model")).toBeNull();
  expect(host.querySelector('[data-tab="terminal"]')).toBeNull();
  expect(host.querySelector(".cmp-actions .btn:not(.primary)")).toBeNull();
  expect(host.querySelector(".cmp-status")?.textContent).toContain(lang === "ru"
    ? "Старые сессии Antigravity доступны только для чтения." : "Legacy Antigravity sessions are read-only.");
  expect(host.querySelector(".qcard[role=status]")).toBeNull();
  const sendDraft = () => host.querySelector<HTMLButtonElement>(".cmp-actions .primary")!;
  expect(sendDraft().disabled).toBe(true);
  expect(host.querySelector<HTMLTextAreaElement>(".cmp-editor")?.value).toBe(view.text);

  const unknownId = uuid(99801);
  const unknown: LocalMessage = {
    id: unknownId, text: view.text, status: "error", attachments: [], run_id: row.run_id ?? "",
    conversation_id: row.conversation_id ?? "", submitted_at: 1, error: "Delivery is not confirmed. Review Activity before retrying.",
    uncertain: true, message_id: null, submitted_text: null, source: null, voice: null,
  };
  const earlier = { seq: 1, type: "UserPromptSubmit", source: "agy_acp", detail: "Earlier Antigravity prompt", delivery_state: "submitted" };
  const reply = { seq: 2, type: "AgentMessage", source: "agy_acp", detail: "Synthetic Antigravity reply" };
  const offer = { seq: 3, type: "UserPromptSubmit", source: "agy_acp", detail: unknown.text, request_id: unknownId,
    run_id: row.run_id, conversation_id: row.conversation_id, delivery_state: "unconfirmed" };
  receive({ ...emptyBatch(), activity: [{ computer: "", key, kind: "replace", payload: { events: [earlier, reply, offer], cursor: 3 } }] });
  receive({ ...emptyBatch(), composer: { ...view, rev: 2, uncertain: true, local: [unknown], status: unknown.error, status_error: true } });
  const localButtons = () => [...host.querySelectorAll<HTMLButtonElement>(".act-local-actions button")];
  const checkLabel = lang === "ru" ? "Проверить активность" : "Check Activity";
  await vi.waitFor(() => expect(localButtons().map(button => button.textContent)).toContain(checkLabel));
  expect(localButtons()).toHaveLength(2);
  const userRows = () => [...host.querySelectorAll(".act-msg.k-user")];
  expect(userRows()).toHaveLength(2);
  expect(userRows()[0].querySelector(".act-receipt")?.textContent).toBe(lang === "ru" ? "Отправлено" : "Sent");
  expect(userRows()[1].querySelector(".act-stamp")?.textContent).toBe(lang === "ru" ? "Доставка не подтверждена" : "Delivery not confirmed");
  expect(userRows()[1].querySelector(".act-receipt")).toBeNull();
  const guidance = lang === "ru" ? "Доставка не подтверждена. Перед повторной попыткой проверьте активность." : unknown.error;
  expect(userRows()[1].querySelector(".act-error")?.textContent).toBe(guidance);
  expect(host.querySelector(".cmp-status-row .cmp-draft-notice")?.textContent).toBe(guidance);
  expect(host.querySelector(".cmp-actions .btn.ghost")).toBeNull();
  sendDraft().click();
  host.querySelector(".cmp-editor")?.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
  expect(writes).toEqual([]);

  vi.mocked(bridge.activityPort.follow).mockClear();
  localButtons().find(button => button.textContent === checkLabel)!.click();
  await vi.waitFor(() => expect(inspections).toEqual([{ handle: view.handle, id: unknownId }]));
  await vi.waitFor(() => expect(bridge.activityPort.follow).toHaveBeenCalledExactlyOnceWith({
    computer: "", key, name: row.name, run_id: row.run_id, conversation_id: row.conversation_id, after: undefined, tail: 100,
  }));
  expect(activity.events()).toEqual([earlier, reply, offer]);
  expect(writes).toEqual([]);

  setMenu(undefined);
  const menuLabel = lang === "ru" ? "Действия сессии" : "Session actions";
  host.querySelector<HTMLButtonElement>(`.detail-head button[data-tip="${menuLabel}"]`)!.click();
  await flush();
  const menuButtons = [...host.querySelectorAll<HTMLButtonElement>(".menu-item")];
  const menuText = menuButtons.map(button => button.textContent).join("\n");
  const item = (label: string) => menuButtons.find(button => button.textContent?.trim() === label);
  const labels = lang === "ru" ? {
    pause: "Приостановить сессию", command: "Копировать команду подключения", reference: "Копировать ссылку на сессию",
  } : {
    pause: "Pause session", command: "Copy connect command", reference: "Copy session reference",
  };
  expect(item(labels.pause)?.getAttribute("aria-disabled")).toBe("true");
  expect(item(labels.command)?.getAttribute("aria-disabled")).toBe("true");
  expect(item(labels.reference)).toBeDefined();
  expect(item(labels.reference)?.getAttribute("aria-disabled")).not.toBe("true");
  const lifecycle = lang === "ru" ? ["Остановить сессию", "Повторить запуск"] : ["Stop session", "Retry start"];
  for (const label of lifecycle) expect(menuText).not.toContain(label);
  expect(writes).toEqual([]);
});

it("shows terminal-only Send recovery in Activity and uses guarded local actions", async () => {
  const height = vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockReturnValue(400);
  const width = vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockReturnValue(700);
  onTestFinished(() => { height.mockRestore(); width.mockRestore(); });
  const row: ViewRow = { ...fixtureRow("Embedded Codex"), name: "codex/example/embedded", agent: "codex" };
  const initial = { ...sessionComposer(row), available: true, can_send: true, unavailable_reason: "",
    attachments_available: true, text: "Original user text" };
  const request = uuid(99901);
  const original: LocalMessage = {
    id: request, text: initial.text, status: "sending", attachments: [{ name: "report.txt" }],
    run_id: row.run_id!, conversation_id: row.conversation_id!, submitted_at: 1760000000,
    error: "", uncertain: false, message_id: null, submitted_text: null, source: "zerus_terminal_status", voice: null,
  };
  const calls: { command: string; args?: Record<string, unknown> }[] = [];
  vi.mocked(bridge.composerOpen).mockImplementation(async selection => selection?.name === row.name ? initial : null);
  transport.composer = (command, args) => {
    calls.push({ command, args });
    if (command === "send_message") return { kind: "accepted", waiting: false,
      view: { ...initial, text: "", rev: Number(args?.rev), text_epoch: Number(args?.epoch) + 1, local: [original] } };
    if (command === "local_inspect") return { kind: "activity", run_id: row.run_id, conversation_id: row.conversation_id };
    return undefined;
  };
  await open(row);
  const send = host.querySelector<HTMLButtonElement>(".cmp-actions .primary")!;
  expect(send.disabled).toBe(false);
  send.click();
  await vi.waitFor(() => expect(calls.some(call => call.command === "send_message")).toBe(true));
  const present = () => host.querySelector<HTMLElement>(`#item-local-${request}`);
  await vi.waitFor(() => expect(present()?.querySelector(".act-stamp")?.textContent).toBe("Sending…"));
  put({ ...row, conversation_id: "successor-conversation" });
  await vi.waitFor(() => expect(present()).toBeNull());
  await open(row);
  receive({ ...emptyBatch(), composer: { ...initial, text: "Independent draft", text_epoch: 3, rev: 3, uncertain: true,
    local: [{ ...original, status: "error", uncertain: true, error: "Delivery not confirmed" }] } });
  await vi.waitFor(() => expect(present()?.querySelector(".act-stamp")?.textContent).toBe("Delivery not confirmed"));
  expect(present()?.textContent).toContain("report.txt");
  expect(host.querySelector(".cmp-delivery")).toBeNull();
  const action = (text: string) => [...present()!.querySelectorAll("button")].find(button => button.textContent === text);
  expect(action("Retry")).toBeUndefined();
  action("Check Terminal")!.click();
  await vi.waitFor(() => expect(calls).toContainEqual({ command: "local_inspect", args: { handle: initial.handle, id: request } }));
  action("Delete")!.click();
  await flush();
  const review = host.querySelector<HTMLDialogElement>(".activity dialog[role=alertdialog]")!;
  expect(review.open).toBe(true);
  const staleConfirm = review.querySelector<HTMLButtonElement>(".solid-danger")!;
  put({ ...row, conversation_id: "successor-conversation" });
  await vi.waitFor(() => expect(present()).toBeNull());
  expect(review.open).toBe(false);
  staleConfirm.click();
  expect(calls).not.toContainEqual(expect.objectContaining({ command: "local_delete" }));
  expect(host.querySelector<HTMLTextAreaElement>(".cmp-editor")?.value).toBe("Independent draft");
  expect(calls.filter(call => call.command === "send_message")).toHaveLength(1);
});


it("reconciles direct Claude terminal receipts with exact native prompts in Activity", async () => {
  const height = vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockImplementation(function (this: HTMLElement) {
    return this.matches(".act-scroll") ? 24_000 : 400;
  });
  const width = vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockReturnValue(700);
  onTestFinished(() => { height.mockRestore(); width.mockRestore(); });
  const row: ViewRow = { ...fixtureRow("Direct Claude"), name: "claude/example/direct", agent: "claude" };
  const scope = { run_id: row.run_id!, conversation_id: row.conversation_id! };
  const detail = "Identical input in two distinct sends";
  const direct = (index: number) => {
    const request = uuid(99000 + index), prompt = uuid(99100 + index), native = uuid(99200 + index);
    return {
      local: { ...scope, id: request, text: detail, status: "sent", attachments: [],
        submitted_at: 100, error: "", uncertain: false, message_id: request,
        submitted_text: detail, source: null, voice: null,
        claude_native_input: { uuid: native, prompt_id: prompt },
      } as LocalMessage,
      hook: { ...scope, seq: index, type: "UserPromptSubmit", at: 101, detail, claude_prompt_id: prompt, agent_id: "" },
      body: { type: "UserMessageBody", source: "claude_transcript", at: 100.9, detail,
        conversation_id: scope.conversation_id, message_id: native, claude_prompt_id: prompt },
    };
  };
  const first = direct(1), second = direct(2);
  const view = { ...sessionComposer(row), available: true, local: [] };
  vi.mocked(bridge.composerOpen).mockResolvedValue(view);
  const key = (await open(row)).slice(1);
  let rev = 1;
  const frame = async (label: string, locals: LocalMessage[], hooks: (typeof first.hook)[], bodies: (typeof first.body)[], ids: string[]) => {
    rev++;
    receive({ ...emptyBatch(), composer: { ...view, local: locals, rev }, activity: [
      { computer: "", key, kind: "replace", payload: { events: hooks, cursor: Math.max(0, ...hooks.map(hook => hook.seq)) } },
      { computer: "", key, kind: "state", payload: { rev, value: { ...scope, user_message_bodies: bodies } } },
    ] });
    await vi.waitFor(() => {
      const visible = [...host.querySelectorAll(".activity [id^=item-]")]
        .filter(item => item.textContent?.includes(detail)).map(item => item.id).sort();
      expect(visible, label).toEqual(ids.map(id => `item-${id}`).sort());
    });
  };
  const localId = (local: LocalMessage) => `local-${local.id}`;
  await frame("opening a saved conversation with only its native history", [], [first.hook], [first.body], ["s1"]);
  await frame("hook exists before the native proof", [first.local], [first.hook], [], [localId(first.local), "s1"]);
  await frame("the receipt's native prompt arrives", [first.local], [first.hook], [first.body], [localId(first.local)]);
  expect(host.querySelector(`#item-${localId(first.local)} .act-receipt`)?.textContent).toBe("Sent");
  const native = { ...first.hook, seq: 4, source: "claude_transcript", message_id: first.body.message_id };
  await frame("a scoped native transcript event can stand on its own", [first.local], [native], [], [localId(first.local)]);
  await frame("two displayed rows claim the same native input", [first.local], [first.hook, native], [first.body],
    [localId(first.local), "s1", "s4"]);
  await frame("two transcript bodies claim the same prompt", [first.local], [first.hook],
    [first.body, { ...second.body, claude_prompt_id: first.body.claude_prompt_id }], [localId(first.local), "s1"]);
  const conflictingBody = { ...first.body, claude_prompt_id: second.body.claude_prompt_id };
  await frame("the conflicting claim arrives first", [first.local], [first.hook], [conflictingBody], [localId(first.local), "s1"]);
  await frame("the exact pair cannot erase the conflicting native UUID", [first.local], [first.hook],
    [conflictingBody, first.body], [localId(first.local), "s1"]);
  await frame("a second hook claims the same prompt", [first.local],
    [first.hook, { ...first.hook, seq: 3 }], [first.body], [localId(first.local), "s1", "s3"]);
  await frame("a matching prompt from a previous run", [first.local], [{ ...first.hook, run_id: uuid(99301) }],
    [first.body], [localId(first.local), "s1"]);
  await frame("a competing prompt from a different run", [first.local],
    [first.hook, { ...first.hook, seq: 3, run_id: uuid(99301) }], [first.body], [localId(first.local), "s1", "s3"]);
  await frame("a matching receipt from another conversation", [{ ...first.local, conversation_id: uuid(99303) }],
    [first.hook], [first.body], [localId(first.local), "s1"]);
  await frame("a matching outbox hook cannot claim a direct send", [first.local],
    [{ ...first.hook, claude_outbox_request_id: uuid(99302) } as typeof first.hook], [first.body], [localId(first.local), "s1"]);
  const unknown = { ...first.local, status: "error", uncertain: true, error: "Delivery not confirmed" } as LocalMessage;
  await frame("an ambiguous delivery remains separately visible", [unknown], [first.hook], [first.body], [localId(unknown), "s1"]);
  expect(host.querySelector(`#item-${localId(unknown)} .act-stamp`)?.textContent).toBe("Delivery not confirmed");
  await frame("equal but distinct native inputs", [first.local, second.local], [first.hook, second.hook],
    [first.body, second.body], [localId(first.local), localId(second.local)]);
  const rival = { ...first.local, id: uuid(99300) };
  await frame("two receipts claim the same native input", [first.local, second.local, rival], [first.hook, second.hook],
    [first.body, second.body], [localId(first.local), localId(rival), "s1", localId(second.local)]);
});

async function openStableClaudeSend(text: string, files: boolean, summaryOnly = false) {
  const { loadMarkdown } = await import("./markdown"); await loadMarkdown();
  const height = vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockReturnValue(400);
  const width = vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockReturnValue(700);
  const rects = vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
    const height = this.matches(".act-scroll") ? 2_400 : this.matches(".act-virtual-row") ? 240 : 400;
    return { x: 0, y: 0, top: 0, left: 0, right: 700, bottom: height, width: 700, height, toJSON: () => ({}) } as DOMRect;
  });
  vi.stubGlobal("requestAnimationFrame", (callback: FrameRequestCallback) => setTimeout(() => callback(performance.now()), 0));
  vi.stubGlobal("cancelAnimationFrame", (id: ReturnType<typeof setTimeout>) => clearTimeout(id));
  onTestFinished(() => { height.mockRestore(); width.mockRestore(); rects.mockRestore(); vi.unstubAllGlobals(); });
  const fixture = fixtureRow("Stable direct Claude send");
  const row: ViewRow = { ...fixture, name: fixture.name.replace("codex/", "claude/"), agent: "claude" };
  const scope = { run_id: row.run_id!, conversation_id: row.conversation_id! };
  const identifier = 99_500 + serial * 10;
  const request = uuid(identifier + 1), prompt = uuid(identifier + 2), native = uuid(identifier + 3);
  const draftFiles: ComposerView["attachments"] = files
    ? [{ name: "report.txt", mime: "text/plain", reference: "[File #1]", bytes: 12, path: "zerus-file://report.txt", excerpt: "report" }] : [];
  const localFiles: LocalMessage["attachments"] = files
    ? [{ name: "report.txt", mime: "text/plain", reference: "[File #1]", bytes: 12,
      preview_path: `cache/${"a".repeat(64)}/report.txt`, image_size: { width: 80, height: 50 } }] : [];
  const raw = files ? `${text} (Read the attached file at "/fixture/attachments/message-A1/01-report.txt")` : text;
  const sending: LocalMessage = { ...scope, id: request, text, status: "sending", attachments: localFiles,
    submitted_at: 100, error: "", uncertain: false, message_id: null, submitted_text: null, source: null, voice: null };
  const sent: LocalMessage = { ...sending, status: "sent", message_id: request, submitted_text: raw,
    claude_native_input: { uuid: native, prompt_id: prompt } };
  const receiptFiles = files ? [{ request_id: request, index: 0, name: "report.txt", mime: "text/plain",
    reference: "[File #1]", bytes: 12 }] : [];
  const receipt = { ...scope, type: "UserPromptSubmit", source: "hgs_delivery", message_id: request,
    claude_terminal: true, claude_native_input: { uuid: native, prompt_id: prompt }, at: 100,
    detail: text, submitted_text: raw, attachments: receiptFiles };
  const hook = { ...scope, seq: 1, at: 101, type: "UserPromptSubmit", detail: raw,
    claude_prompt_id: prompt, agent_id: "" };
  const body = { conversation_id: scope.conversation_id, source: "claude_transcript", type: "UserMessageBody",
    at: 100.9, detail: text, message_id: native, claude_prompt_id: prompt };
  const initial: ComposerView = { ...sessionComposer(row), handle: identifier,
    available: true, can_send: true, unavailable_reason: "", attachments_available: true, text, attachments: draftFiles, local: [] };
  vi.mocked(bridge.composerOpen).mockResolvedValue(initial);
  const calls: string[] = [];
  transport.composer = command => {
    calls.push(command);
    return command === "send_message" ? { kind: "accepted", waiting: false,
      view: { ...initial, text: "", text_epoch: 2, rev: 2, local: [sending] } } : undefined;
  };
  const key = (await open(row)).slice(1);
  const send = host.querySelector<HTMLButtonElement>(".cmp-actions .primary")!;
  await vi.waitFor(() => expect(send.disabled).toBe(false));
  send.click();
  await vi.waitFor(() => expect(calls).toContain("send_message"));
  const id = `item-local-${request}`;
  const present = () => host.querySelector<HTMLElement>(`#${id}`);
  await vi.waitFor(() => expect(present(), host.querySelector(".act-scroll")?.textContent).not.toBeNull());
  await vi.waitFor(() => expect(present()?.querySelector(".act-stamp")?.textContent).toBe("Sending…"));
  const more = [...present()!.querySelectorAll("button")].find(button => button.textContent === "Show more");
  more?.click(); await flush();
  const article = present()!, virtualRow = article.closest(".act-virtual-row")!;
  const scroller = article.closest<HTMLElement>(".act-scroll")!;
  const extent = () => scroller.querySelector<HTMLElement>(".act-virtual")!.style.minHeight;
  await vi.waitFor(() => expect(extent()).toBe("240px"));
  const initialRect = article.getBoundingClientRect();
  const removed: Node[] = [];
  const watcher = new MutationObserver(records => {
    for (const record of records) for (const node of record.removedNodes) {
      if (node === article || node === virtualRow || node.contains(article)) removed.push(node);
    }
  });
  watcher.observe(scroller, { childList: true, subtree: true });
  onTestFinished(() => watcher.disconnect());
  let revision = 2;
  const publish = (locals: LocalMessage[], events: unknown[], bodies: unknown[] = [body], evidence = receipt,
    evidenceScope = scope, messageEvents: unknown[] = []) => {
    revision++;
    receive({ ...emptyBatch(), composer: { ...initial, text: "", local: locals, rev: revision }, activity: [
      { computer: "", key, kind: "replace", payload: { events, cursor: 2 } },
      { computer: "", key, kind: "state", payload: { rev: revision, value: { ...evidenceScope,
        message_events: messageEvents, user_message_bodies: bodies, attachment_messages: files ? [evidence] : [] } } },
    ] });
  };
  const stable = async (label: string, expectedExtent = "240px") => {
    await vi.waitFor(() => expect(present(), label).toBe(article));
    expect(present()?.closest(".act-virtual-row")).toBe(virtualRow);
    expect(article.getBoundingClientRect()).toMatchObject({ width: initialRect.width, height: initialRect.height });
    expect([...host.querySelectorAll(".act-msg.k-user")].map(row => row.id), label).toEqual([id]);
    await vi.waitFor(() => expect(extent()).toBe(expectedExtent));
    expect(article.textContent).toContain(text);
  };
  const persisted = summaryOnly ? [hook] : [hook, receipt];
  const settle = async () => {
    receive({ ...emptyBatch(), composer: { ...initial, text: "", text_epoch: 2, rev: 2, local: [sent] } });
    await stable("settled composer row");
    publish([sent], [hook]);
    await stable("exact journal and native body");
    publish([], persisted);
    await stable("composer row retired");
    expect(article.querySelector(".act-receipt")?.textContent).toBe("Sent");
  };
  const confirmFileTarget = async () => {
    const file = article.querySelector<HTMLElement>(".att-card");
    expect(file?.textContent).toContain("report.txt");
    vi.mocked(bridge.attachmentOpen).mockResolvedValue(null);
    vi.mocked(bridge.attachmentOpen).mockClear();
    file!.click();
    await vi.waitFor(() => expect(bridge.attachmentOpen).toHaveBeenCalledExactlyOnceWith("", {
      name: row.name, request_id: request, index: 0, conversation_id: scope.conversation_id, archive_id: null, agent_id: null,
    }));
    return file;
  };
  return { row, request, native, scope, persisted, publish, settle, stable, confirmFileTarget,
    hook, body, receipt, receiptFiles, article, virtualRow, present, extent, removed, watcher };
}

it.each([
  { name: "ordinary text", text: "Keep this ordinary message visible", files: false },
  { name: "long mixed-language text", text: `English ${"x".repeat(2400)}\nРусский ${"я".repeat(2400)}`, files: false },
  { name: "attachments", text: "Review [File #1]", files: true },
])("keeps one sent article through empty and restored body windows: $name", async ({ text, files }) => {
  const view = await openStableClaudeSend(text, files);
  await view.settle();
  const start = view.virtualRow.getAttribute("data-start");
  view.publish([], view.persisted, []);
  await view.stable("empty body window");
  view.publish([], view.persisted, [view.body]);
  await view.stable("restored body window");
  expect(view.virtualRow.getAttribute("data-start")).toBe(start);
  if (files) await view.confirmFileTarget();
  expect(view.removed).toHaveLength(0);
  view.watcher.disconnect();

  await open(fixtureRow("Other stable-send session"));
  await open(view.row);
  view.publish([], [view.hook]);
  await vi.waitFor(() => expect(host.querySelectorAll(".act-msg.k-user")).toHaveLength(1));
  const reopened = host.querySelector<HTMLElement>("#item-s1")!;
  [...reopened.querySelectorAll("button")].find(button => button.textContent === "Show more")?.click();
  await flush();
  expect(reopened.textContent).toContain(text);
  if (files) expect(reopened.querySelector(".att-card")?.textContent).toContain("report.txt");
});

it("keeps the settled attachment when its receipt lives only in the summary", async () => {
  const view = await openStableClaudeSend("Review [File #1]", true, true);
  await view.settle();
  const start = view.virtualRow.getAttribute("data-start"), file = await view.confirmFileTarget();
  for (const [label, bodies] of [["empty", []], ["restored", [view.body]]] as const) {
    view.publish([], [view.hook], [...bodies]);
    await view.stable(`summary-only receipt with ${label} bodies`);
    expect(view.virtualRow.getAttribute("data-start")).toBe(start);
    expect(await view.confirmFileTarget()).toBe(file);
  }
  expect(view.removed).toHaveLength(0);
});

it("keeps the settled attachment when its hook leaves and returns to both windows", async () => {
  const view = await openStableClaudeSend("Review [File #1]", true, true);
  await view.settle();
  const tail = { ...view.scope, seq: 2, at: 120, type: "AgentMessage", detail: "Current reply" };
  const full = [view.hook, tail];
  const publish = (events: unknown[]) => view.publish([], events, [view.body], view.receipt, view.scope, events);
  publish(full);
  await view.stable("original and current reply", "490px");
  const file = await view.confirmFileTarget(), start = view.virtualRow.getAttribute("data-start");
  for (const [label, events] of [["hook outside both windows", [tail]], ["hook returned", full]] as const) {
    publish([...events]);
    await view.stable(label, "490px");
    expect(view.virtualRow.getAttribute("data-start")).toBe(start);
    expect(await view.confirmFileTarget()).toBe(file);
  }
  expect(view.removed).toHaveLength(0);
});

describe.each(["in-window", "out-of-window", "returning"] as const)("settled Claude attachment with hook %s", hook => {
  it.each(["unchanged receipt", "different file", "different prompt", "different run", "earlier conflict"] as const)(
    "preserves the article with %s", async claim => {
      const view = await openStableClaudeSend("Review [File #1]", true, true);
      await view.settle();
      const tail = { ...view.scope, seq: 2, at: 120, type: "AgentMessage", detail: "Current reply" };
      const full = [view.hook, tail];
      const publish = (events: unknown[], receipt = view.receipt, bodies: unknown[] = [view.body]) =>
        view.publish([], events, bodies, receipt, view.scope, events);
      publish(full);
      await view.stable("original and current reply", "490px");
      const start = view.virtualRow.getAttribute("data-start"), rect = view.article.getBoundingClientRect();
      const file = await view.confirmFileTarget(), text = view.article.textContent;
      const changed = { ...view.receipt, attachments: [{ ...view.receiptFiles[0], name: "other.txt" }] };
      const claims = {
        "unchanged receipt": view.receipt,
        "different file": changed,
        "different prompt": { ...view.receipt, claude_native_input: { uuid: view.native, prompt_id: uuid(99611) } },
        "different run": { ...view.receipt, run_id: uuid(99612) },
        "earlier conflict": { ...changed, at: 99 },
      };
      const receipt = claims[claim], unchanged = receipt === view.receipt;
      const verify = async (label: string) => {
        await flush();
        if (unchanged) await view.stable(label, "490px");
        expect(view.present(), label).toBe(view.article);
        expect(view.article.closest(".act-virtual-row"), label).toBe(view.virtualRow);
        expect(view.article.textContent, label).toBe(text);
        expect(view.article.querySelector(".att-card"), label).toBe(file);
        expect(view.article.getBoundingClientRect(), label).toMatchObject({ width: rect.width, height: rect.height });
        expect(view.virtualRow.getAttribute("data-start"), label).toBe(start);
        const conflict = host.querySelector<HTMLElement>(`#item-r${view.request}`);
        const expected = unchanged ? [view.article.id] : [view.article.id, `item-r${view.request}`];
        expect([...host.querySelectorAll(".act-msg.k-user")].map(row => row.id), label).toEqual(expected);
        if (conflict) {
          expect(conflict.querySelector(".act-receipt")?.textContent).toBe("Sent to terminal");
          expect(conflict.querySelector(".act-receipt")?.getAttribute("title")).toBe("Submitted to terminal");
          expect(conflict.querySelector(".att-card")?.textContent).toContain(receipt.attachments[0].name);
        }
        expect(await view.confirmFileTarget()).toBe(file);
        return conflict;
      };
      if (hook === "in-window") {
        publish(full, receipt);
        await verify("hook stayed in both windows");
        publish(full, receipt, []);
        await verify("empty body window");
        publish(full, receipt);
        await verify("restored body window");
      } else {
        publish([tail], receipt);
        const outside = await verify("hook outside both windows");
        if (hook === "returning") {
          publish(full, receipt);
          expect(await verify("hook returned with the same receipt")).toBe(outside);
        }
      }
      expect(view.removed).toHaveLength(0);
    },
  );
});

it.each([
  { name: "different prompt ID", wrongRun: false, at: 100 },
  { name: "different original run", wrongRun: true, at: 100 },
  { name: "earlier receipt with a different prompt ID", wrongRun: false, at: 99 },
  { name: "earlier receipt also delivered by Watch", wrongRun: false, at: 99, fromWatch: true },
])("keeps the settled article ahead of conflicting attachment evidence: $name", async ({ wrongRun, at, fromWatch }) => {
  const view = await openStableClaudeSend("Review [File #1]", true, true);
  await view.settle();
  const file = await view.confirmFileTarget();
  const before = view.article.textContent, start = view.virtualRow.getAttribute("data-start");
  const height = view.article.getBoundingClientRect().height;
  const altered = { ...view.receipt, at,
    run_id: wrongRun ? uuid(99505) : view.scope.run_id,
    claude_native_input: { uuid: view.native, prompt_id: wrongRun ? view.receipt.claude_native_input.prompt_id : uuid(99504) },
    detail: "conflicting evidence", submitted_text: "conflicting evidence",
    attachments: [{ ...view.receiptFiles[0]!, name: "other.txt" }],
  };
  view.publish([], fromWatch ? [view.hook, altered] : [view.hook], [], altered, { ...view.scope, run_id: altered.run_id });
  await flush();
  expect(view.present()).toBe(view.article);
  expect(view.article.textContent).toBe(before);
  expect(view.article.querySelector(".att-card")).toBe(file);
  expect(view.article.getBoundingClientRect().height).toBe(height);
  const conflict = host.querySelector(`#item-r${view.request}`);
  expect(conflict?.textContent).toContain("conflicting evidence");
  await vi.waitFor(() => expect(view.virtualRow.getAttribute("data-start")).toBe(start));
  expect([...host.querySelectorAll(".act-msg.k-user")].map(row => row.id)).toEqual([view.article.id, conflict!.id]);
  expect(await view.confirmFileTarget()).toBe(file);
  view.publish([], [view.hook], [view.body]);
  await view.stable("original receipt and body return");
  expect(view.removed).toHaveLength(0);
});

it.each([
  { name: "older history with the exact receipt", steps: [[10, 11, 12]] },
  { name: "older history on the next page", steps: [[11, 12], [10]] },
  { name: "reply before older prompt and exact receipt", steps: [[12], [10], [11]] },
  { name: "exact receipt after older prompt and reply", steps: [[10, 12], [11]] },
])("keeps one settled article in total history order: $name", async ({ steps }) => {
  const height = vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockReturnValue(400);
  const width = vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockReturnValue(700);
  onTestFinished(() => { height.mockRestore(); width.mockRestore(); });
  const row: ViewRow = { ...fixtureRow("Settled history order"), name: "codex/example/history-order", agent: "codex" };
  const scope = { run_id: row.run_id!, conversation_id: row.conversation_id! }, request = uuid(99601);
  const queued = { ...scope, request_id: request, preview: "queued original", text: "queued original",
    state: "waiting" as const, queued_at: 200, attachments: [] };
  const initial = { ...sessionComposer(row), offers_outbox: true, waiting_in_zerus: [queued] };
  vi.mocked(bridge.composerOpen).mockResolvedValue(initial);
  const key = (await open(row)).slice(1), id = `item-local-${request}`;
  const present = () => host.querySelector<HTMLElement>(`#${id}`);
  await vi.waitFor(() => expect(present()).not.toBeNull());
  const article = present()!, virtualRow = article.closest(".act-virtual-row")!;
  const events: Record<number, unknown> = {
    10: { ...scope, seq: 10, type: "UserPromptSubmit", detail: "older prompt", at: 150 },
    11: { ...scope, seq: 11, type: "UserPromptSubmit", detail: queued.text, at: 210, codex_terminal_request_id: request },
    12: { ...scope, seq: 12, type: "AgentMessage", detail: "newer reply", at: 225 },
  };
  const seen = new Set<number>();
  for (const step of steps) {
    for (const seq of step) seen.add(seq);
    receive({ ...emptyBatch(), composer: { ...initial, waiting_in_zerus: [] }, activity: [
      { computer: "", key, kind: "replace", payload: { events: [...seen].sort((a, b) => a - b).map(seq => events[seq]), cursor: Math.max(...seen) } },
      { computer: "", key, kind: "state", payload: { rev: 1, value: scope } },
    ] });
    await flush();
  }
  const ids = () => [...host.querySelectorAll(".activity [id^=item-]")].map(row => row.id);
  await vi.waitFor(() => expect(ids()).toEqual(["item-s10", id, "item-s12"]));
  expect(present()).toBe(article);
  expect(article.closest(".act-virtual-row")).toBe(virtualRow);
  expect(article.textContent).toContain(queued.text);
});

it.each(["Resume", "Switch"])("keeps a proven Claude send reconciled across %s", async action => {
  const height = vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockReturnValue(400);
  const width = vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockReturnValue(700);
  onTestFinished(() => { height.mockRestore(); width.mockRestore(); });
  const row: ViewRow = { ...fixtureRow("Claude run handoff"), name: "claude/example/handoff", agent: "claude" };
  const scope = { run_id: row.run_id!, conversation_id: row.conversation_id! };
  const id = uuid(99401), prompt = uuid(99402), native = uuid(99403), detail = "One submission before the handoff";
  const local: LocalMessage = { ...scope, id, text: detail, status: "sent", attachments: [],
    submitted_at: 100, error: "", uncertain: false, message_id: id, submitted_text: detail,
    source: null, voice: null, claude_native_input: { uuid: native, prompt_id: prompt },
  };
  const hook = { ...scope, seq: 1, at: 101, type: "UserPromptSubmit", detail, claude_prompt_id: prompt, agent_id: "" };
  const body = { conversation_id: scope.conversation_id, source: "claude_transcript", type: "UserMessageBody",
    at: 100.9, detail, message_id: native, claude_prompt_id: prompt };
  const view = { ...sessionComposer(row), available: true, local: [local] };
  vi.mocked(bridge.composerOpen).mockResolvedValue(view);
  const key = (await open(row)).slice(1);
  receive({ ...emptyBatch(), activity: [
    { computer: "", key, kind: "replace", payload: { events: [hook], cursor: 1 } },
    { computer: "", key, kind: "state", payload: { rev: 2, value: { ...scope, user_message_bodies: [body] } } },
  ] });
  const matchingRows = () => [...host.querySelectorAll(".activity [id^=item-]")]
    .filter(item => item.textContent?.includes(detail)).map(item => item.id);
  await vi.waitFor(() => expect(matchingRows()).toEqual([`item-local-${id}`]));

  if (action === "Resume") {
    receive({ ...emptyBatch(), upserts: [{ computer: "", key, row: { ...row, state: "paused" } }] });
    await flush();
  }
  const successor = { ...row, run_id: uuid(99404) };
  const nextKey = `run:${successor.run_id}`;
  const replacement = { computer: "", key: nextKey, row: successor };
  // Resume can appear as a coalesced catalog, while Switch can explicitly
  // replace the old run. Both keep the same selected conversation.
  receive({ ...emptyBatch(), ...(action === "Resume"
    ? { replaces: [{ computer: "", rows: [replacement] }] }
    : { removes: [{ computer: "", key, reason: "replaced" as const }], upserts: [replacement] }),
  });
  await vi.waitFor(() => expect(activity.target()?.runId).toBe(successor.run_id));
  expect.soft(matchingRows(), "during the handoff").toEqual([`item-local-${id}`]);
  receive({ ...emptyBatch(), activity: [
    { computer: "", key: nextKey, kind: "replace", payload: { events: [
      { run_id: successor.run_id, seq: 2, at: 102, type: "SessionStart" },
    ], cursor: 2 } },
    { computer: "", key: nextKey, kind: "state", payload: { rev: 1, value: {
      run_id: successor.run_id, conversation_id: scope.conversation_id, user_message_bodies: [body],
    } } },
  ] });
  await vi.waitFor(() => expect(activity.transcriptSummary()?.run_id).toBe(successor.run_id));
  expect(matchingRows(), "with the old journal prompt in the successor's conversation").toEqual([`item-local-${id}`]);
  expect(host.querySelector(`#item-local-${id} .act-receipt`)?.textContent).toBe("Sent");

  // The renderer can retain the local row after the composer has retired it.
  receive({ ...emptyBatch(), composer: { ...view, rev: 3, local: [] } });
  await flush();
  expect(composer.view()?.local).toEqual([]);
  expect(matchingRows()).toEqual([`item-local-${id}`]);
});

it("renders one Kimi message through an empty prompt hook, native turn and failure", async () => {
  const height = vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockReturnValue(600);
  const width = vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockReturnValue(700);
  onTestFinished(() => { height.mockRestore(); width.mockRestore(); });
  await setSetting("workspace/activityDetailedOutput", false, { persist: false });
  const row: ViewRow = { ...fixtureRow(), name: "kimi/example/session", agent: "kimi" };
  const scope = { run_id: row.run_id!, conversation_id: row.conversation_id! };
  const id = uuid(99200), text = "Check again";
  const sent: LocalMessage = { ...scope, id, text, status: "sent", attachments: [], submitted_at: 100,
    error: "", uncertain: false, message_id: id, submitted_text: text, source: null, voice: null };
  vi.mocked(bridge.composerOpen).mockResolvedValue({ ...sessionComposer(row), local: [sent] });
  const key = (await open(row)).slice(1);
  const article = () => host.querySelector(`#item-local-${id}`);
  await vi.waitFor(() => expect(article()?.textContent).toContain(text));
  const original = article();
  const hook = { run_id: row.run_id, type: "UserPromptSubmit", seq: 10, at: 100.3, detail: "" };
  const turn = { run_id: row.run_id, type: "TurnStarted", turn_origin: "user", seq: 11, at: 100.63, detail: text,
    message_text: text, message_text_truncated: false, kimi_turn_id: 58, kimi_conversation_id: row.conversation_id };
  const failure = { run_id: row.run_id, type: "StopFailure", seq: 12, at: 103, detail: "Example failure" };
  activity.applyActivity([{ computer: "", key, kind: "replace", payload: { events: [hook, turn, failure], cursor: 12 } }]);
  await vi.waitFor(() => expect(article()?.querySelector(".act-stamp")?.getAttribute("title")).toContain("Kimi input at"));
  expect(article()).toBe(original);
  expect(host.querySelectorAll(".act-msg.k-user")).toHaveLength(1);
  expect(host.querySelector(".act-scroll")?.textContent).not.toContain("UserPromptSubmit");
  expect(host.querySelector(".act-scroll")?.textContent).toContain("Example failure");
  await setSetting("workspace/activityDetailedOutput", true, { persist: false });
  const toggle = () => host.querySelector<HTMLButtonElement>("#item-s11 button");
  await vi.waitFor(() => expect(toggle()?.textContent).toContain("Kimi input at"));
  expect(host.querySelector("#item-s11")?.textContent).not.toContain(text);
  toggle()!.click();
  expect(host.querySelector("#item-s11")?.textContent).toContain(text);
});

it("keeps busy Codex matching evidence in the outgoing status tooltip", async () => {
  const height = vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockImplementation(function (this: HTMLElement) {
    return this.matches(".act-scroll") ? 24_000 : 400;
  });
  const width = vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockReturnValue(700);
  onTestFinished(() => { height.mockRestore(); width.mockRestore(); });
  const row: ViewRow = { ...fixtureRow("Busy Codex"), name: "codex/example/busy", agent: "codex" };
  const request = uuid(99902), detail = "An independently typed equal input.";
  const scope = { run_id: row.run_id!, conversation_id: row.conversation_id! };
  const unknown: LocalMessage = { ...scope, id: request, text: detail, status: "error", attachments: [],
    submitted_at: 100, error: "Delivery not confirmed", uncertain: true, message_id: null,
    submitted_text: null, source: "zerus_terminal_status", voice: null };
  const sent: LocalMessage = { ...unknown, status: "sent", uncertain: false, error: "",
    message_id: request, submitted_text: detail };
  const receipt = { ...scope, request_id: request, preview: detail, queued_at: 100, attachments: [] };
  const view = { ...sessionComposer(row), available: true, local: [] };
  vi.mocked(bridge.composerOpen).mockResolvedValue(view);
  const key = (await open(row)).slice(1);
  const native = { ...scope, seq: 7, type: "UserPromptSubmit", at: 101, detail };
  const match = { request_id: request, native_seq: 7, submitted_at: 100, has_files: false };
  const originalRow = () => host.querySelector(`#item-local-${request}`);
  const nativeRow = () => host.querySelector("#item-s7");
  const statusTooltip = () => originalRow()?.querySelector(".act-receipt, .act-stamp")?.getAttribute("title");
  const hasMatch = () => statusTooltip()?.includes("Codex input at") === true;
  let rev = 1;
  const frame = async (label: string, fields: Partial<ComposerView>, hasNative: boolean, matched: boolean, grouped: boolean) => {
    rev++;
    receive({ ...emptyBatch(), composer: { ...view, ...fields, rev }, activity: [
      { computer: "", key, kind: "replace", payload: { events: hasNative ? [native] : [], cursor: hasNative ? 7 : 0 } },
      { computer: "", key, kind: "state", payload: { rev, value: { ...scope,
        codex_busy_activity_matches: matched ? [match] : [],
      } } },
    ] });
    await vi.waitFor(() => {
      expect(Number(!!nativeRow()) + Number(hasMatch()), label).toBe(Number(hasNative));
      expect(hasMatch(), label).toBe(grouped);
      expect(originalRow()?.textContent ?? "", label).not.toContain("The match does not confirm delivery");
      expect(originalRow()?.querySelector(".act-inbox-hint"), label).toBeFalsy();
    });
    if (hasNative && !grouped) expect(nativeRow()?.querySelector(".act-receipt")?.textContent, label).toBe("Sent");
  };

  await frame("native arrives first", {}, true, true, false);
  await frame("submitted receipt appears", { terminal_only_outbox: [receipt] }, true, true, true);
  await frame("submitted receipt disappears from the composer", {}, true, true, true);
  await frame("the retained submitted receipt has no current match", {}, true, false, false);
  await frame("a successful local send precedes its native row", { local: [sent] }, false, true, false);
  await frame("native row arrives after successful send", { local: [sent] }, true, true, true);
  await frame("successful send retires and the match leaves the inspection page", {}, true, false, false);
  const filler = Array.from({ length: 51 }, (_, index) => ({
    ...sent, id: uuid(91000 + index), message_id: uuid(91000 + index),
    text: `Older displayed message ${index}`, submitted_at: index + 1,
  }));
  await frame("the placed send stays during a full page of newer rows", { local: filler }, true, true, true);
  await frame("successful local send ages out of placement", { local: filler }, true, true, false);
  expect(originalRow()).toBeNull();

  await frame("Unknown original appears", { local: [unknown] }, true, true, true);
  expect(originalRow()?.querySelector(".act-stamp")?.textContent).toBe("Delivery not confirmed");
  expect(originalRow()?.querySelector(".act-receipt")).toBeNull();
  expect(originalRow()?.querySelector('button[aria-label="Details"]')).toBeNull();
  expect(originalRow()?.querySelectorAll(":scope > .act-body")).toHaveLength(1);
  expect(statusTooltip()).toContain("The match does not confirm delivery of the Zerus send.");
  expect(statusTooltip()).toContain("Codex input at");
  expect(statusTooltip()).not.toContain(detail);

  await frame("Unknown original disappears", {}, true, true, false);
  expect(originalRow()).toBeNull();
});

it("Plan queue production Activity reveals the unmounted exact original and cancels a stale jump", async () => {
  // Happy DOM supplies geometry only. Activity, its real TanStack virtualizer,
  // index, bridge, measured-offset path and reading anchor are not mocked.
  const { loadMarkdown } = await import("./markdown"); await loadMarkdown();
  const frames = new Map<number, FrameRequestCallback>(); let serial = 0;
  vi.stubGlobal("requestAnimationFrame", (run: FrameRequestCallback) => { frames.set(++serial, run); return serial; });
  vi.stubGlobal("cancelAnimationFrame", (id: number) => frames.delete(id));
  onTestFinished(() => { vi.unstubAllGlobals(); });
  const scrollerOf = (node: HTMLElement) => node.matches(".act-scroll") ? node : node.closest<HTMLElement>(".act-scroll");
  const rect = (top: number, height: number) => ({ top, bottom: top + height, left: 0, right: 700, width: 700, height, x: 0, y: top, toJSON() {} });
  const originalRect = HTMLElement.prototype.getBoundingClientRect;
  const spies: Array<{ mockRestore(): void }> = [
    vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockImplementation(function(this: HTMLElement) { return this.matches(".act-virtual-row") ? 500 : 400; }),
    vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockReturnValue(700),
    vi.spyOn(HTMLElement.prototype, "clientHeight", "get").mockReturnValue(400),
    vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockReturnValue(700),
    vi.spyOn(HTMLElement.prototype, "scrollHeight", "get").mockImplementation(function(this: HTMLElement) {
      return Math.max(400, Number.parseFloat(this.querySelector<HTMLElement>(".act-virtual")?.style.minHeight ?? "0") + 46);
    }),
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function(this: HTMLElement) {
      const scroller = scrollerOf(this), row = this.closest<HTMLElement>(".act-virtual-row");
      if (this.matches(".act-scroll")) return rect(0, 400);
      if (row) return rect(46 + Number(row.dataset.start ?? 0) - (scroller?.scrollTop ?? 0), 500);
      if (this.matches(".act-virtual")) return rect(46 - (scroller?.scrollTop ?? 0), Number.parseFloat(this.style.minHeight || "0"));
      return originalRect.call(this);
    }),
  ];
  const scrollWrites: Array<{ selected: string | undefined; top: number }> = [];
  spies.push(vi.spyOn(HTMLElement.prototype, "scrollTo").mockImplementation(function(this: HTMLElement, value?: ScrollToOptions | number) {
    const top = typeof value === "object" ? value.top ?? 0 : value ?? 0;
    if (this.matches(".act-scroll")) scrollWrites.push({ selected: selected()?.key, top });
    this.scrollTop = Math.max(0, Math.min(top, this.scrollHeight - this.clientHeight));
    queueMicrotask(() => this.dispatchEvent(new Event("scroll")));
  }));
  onTestFinished(() => spies.forEach(spy => spy.mockRestore()));
  const paintUntil = async (predicate: () => boolean) => {
    for (let n = 0; n < 80; n++) {
      await flush(); const pending = [...frames.values()]; frames.clear();
      pending.forEach(run => run(n * 16)); await flush();
      if (predicate()) return;
    }
    throw Error("Production Activity did not reach the requested measured frame state");
  };
  const row = fixtureRow("Private original navigation"), one = uuid(99601), duplicate = uuid(99613);
  const waiting = Array.from({ length: 16 }, (_, n) => ({ request_id: uuid(99601 + n),
    preview: n === 0 || n === 12 ? "Same original text" : `Original ${n + 1}`,
    state: n === 0 ? "unknown" as const : "waiting" as const,
    run_id: row.run_id!, conversation_id: row.conversation_id! }));
  const initial = { ...sessionComposer(row), waiting_in_zerus: waiting };
  vi.mocked(bridge.composerOpen).mockImplementation(async selection => selection?.name === row.name ? initial : null);
  const writes: string[] = [];
  transport.composer = command => { writes.push(command); return undefined; };
  await open(row);
  // Watch confirms an empty history window before Activity reveals the queue.
  activity.applyActivity([{ computer: "", key: `run:${row.run_id}`, kind: "replace", payload: { events: [], cursor: 0 } }]);
  const scroller = () => host.querySelector<HTMLElement>(".act-scroll")!;
  const original = () => host.querySelector<HTMLElement>(`#item-local-${one}`);
  const otherOriginal = () => host.querySelector<HTMLElement>(`#item-local-${duplicate}`);
  const index = () => host.querySelector("[data-queue-index]");
  await paintUntil(() => scroller().querySelector<HTMLElement>(".act-col")?.style.visibility === "visible"
    && !original() && !!otherOriginal());
  const before = { top: scroller().scrollTop, targetMounted: !!original(), duplicateMounted: !!otherOriginal(), rows: scroller().querySelectorAll(".act-virtual-row").length };
  expect(before.targetMounted).toBe(false); expect(before.duplicateMounted).toBe(true);
  expect(before.rows).toBeLessThan(16);
  const first = () => index()!.querySelector<HTMLButtonElement>(`[data-queue-request="${one}"] button`)!;
  const matching = { key: selected()!.key, run: row.run_id!, conversation: row.conversation_id!, query: "needle",
    hit: { name: row.name!, run_id: row.run_id!, conversation_id: row.conversation_id!, archive_id: "", message_id: "fixture-preview",
      at: 1793000000, role: "assistant", snippet: "needle", event: { seq: 1, type: "AgentMessage", detail: "Private needle preview" },
      content_truncated: false, session: null, group: "" } as SearchHit };
  onTestFinished(clearSearchPreview);
  const settled = () => frames.size === 0 && scroller().querySelector<HTMLElement>(".act-col")?.style.visibility === "visible";
  setSearchPreview(matching); await flush();
  expect(host.querySelector(".search-preview")).not.toBeNull();
  const previewDisabled = first().disabled;
  first().click(); await flush();
  expect(searchPreview()).toBe(matching); // index navigation never dismisses the reader's preview
  clearSearchPreview();
  await paintUntil(settled);
  expect(original(), "a click during matching preview must not become a delayed reveal").toBeNull();
  expect(previewDisabled).toBe(true);

  // A valid click queued before preview entry must be invalidated without a selection change.
  first().click(); await flush();
  expect(frames.size).toBeGreaterThan(0);
  setSearchPreview(matching); await flush();
  expect(first().disabled).toBe(true);
  expect(searchPreview()).toBe(matching);
  clearSearchPreview();
  await paintUntil(settled);
  expect(original(), "entering matching preview must cancel the pending exact-row reveal").toBeNull();

  // Another conversation's retained preview neither blocks nor gets cleared by this explicit jump.
  const unrelated = { ...matching, conversation: "different-conversation" };
  setSearchPreview(unrelated); await flush();
  expect(first().disabled).toBe(false);
  first().click();
  await paintUntil(() => !!original() && Math.abs(original()!.getBoundingClientRect().top) <= 1);
  expect(searchPreview()).toBe(unrelated);
  const unrelatedPreviewPreserved = searchPreview() === unrelated;
  const landedAnchorTop = original()!.getBoundingClientRect().top;
  expect(original()!.id).toBe(`item-local-${one}`);
  expect(original()!.textContent).toContain("Same original text");
  expect(scroller().scrollTop).toBeLessThan(before.top);
  expect(Math.abs(otherOriginal()?.getBoundingClientRect().top ?? Infinity)).toBeGreaterThan(1);
  expect(writes).toEqual([]);

  // Queue a second exact-row reveal, then switch before its RAF is delivered.
  const second = index()!.querySelector<HTMLButtonElement>(`[data-queue-request="${duplicate}"] button`)!;
  second.click(); await flush();
  expect(frames.size).toBeGreaterThan(0);
  const other = fixtureRow("Different private session"); const afterSwitch = scrollWrites.length;
  await open(other);
  // This selected source has no queued rows: publish its actual empty first page.
  activity.applyActivity([{ computer: "", key: `run:${other.run_id}`, kind: "events", payload: { events: [], cursor: 0 } }]);
  await paintUntil(() => selected()?.name === other.name && scroller().querySelector<HTMLElement>(".act-col")?.style.visibility === "visible");
  expect(index()).toBeNull();
  expect(original()).toBeNull(); expect(otherOriginal()).toBeNull();
  expect(scrollWrites.slice(afterSwitch).every(write => write.top <= 400)).toBe(true);
  expect(writes).toEqual([]);

  await open(row);
  receive({ ...emptyBatch(), composer: { ...initial, waiting_in_zerus: [
    ...waiting, { ...waiting[1], request_id: uuid(99801), preview: "UNRELATED PRIVATE PREVIEW", conversation_id: "foreign" },
  ] } }); await flush();
  expect(index()?.querySelectorAll("li")).toHaveLength(16);
  expect(index()?.textContent).not.toContain("UNRELATED PRIVATE PREVIEW");
  receive({ ...emptyBatch(), composer: { ...initial, waiting_in_zerus: [] } }); await flush();
  expect(index()).toBeNull();
  expect(writes).toEqual([]);
  console.log("PLAN_QUEUE_PRODUCTION_WITNESS=" + JSON.stringify({ before, revealed: `local-${one}`, duplicate: `local-${duplicate}`, exactAnchorTop: landedAnchorTop, staleJumpCancelled: true, matchingPreviewDisabled: previewDisabled, noDelayedPreviewReveal: true, previewEntryCancelledPendingJump: true, unrelatedPreviewPreserved, ipcWrites: writes.length }));
});

it.each(["live", "reopened"] as const)("opens the exact images for idle and busy Claude sends in %s Activity", async (mode) => {
  const height = vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockImplementation(function (this: HTMLElement) {
    return this.matches(".act-scroll") ? 24_000 : 400;
  });
  const width = vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockReturnValue(700);
  onTestFinished(() => { height.mockRestore(); width.mockRestore(); });
  const row: ViewRow = { ...fixtureRow("Claude attachment"), name: "claude/example/attachments", agent: "claude" };
  const scope = { run_id: row.run_id!, conversation_id: row.conversation_id! };
  const prompt = uuid(99401), body = "[Image #1] Check this image";
  const message = (index: number, busy: boolean) => {
    const request = uuid(99410 + index);
    const file = { request_id: request, index: 0, name: "pasted-image.png", mime: "image/png", bytes: 68, reference: "[Image #1]" };
    const raw = body.replace("[Image #1]", `[Image #1] (Inspect the attached image at "/example/attachments/message-N${index}/01-pasted-image.png")`);
    return {
      hook: { ...scope, type: "UserPromptSubmit", at: 100 + index, seq: index, detail: raw, message_text: raw,
        claude_outbox_request_id: request, claude_prompt_id: prompt, agent_id: "" },
      receipt: { ...scope, type: "UserPromptSubmit", at: 100 + index, source: "hgs_delivery",
        message_id: request, detail: body, submitted_text: raw, attachments: [file],
        claude_outbox: true, ...(busy ? { claude_queued_outbox: true } : { claude_prompt_id: prompt }) },
      transport: { ...scope, request_id: request, queued_at: 100 + index, preview: body, attachments: [file] },
      ref: { name: row.name, conversation_id: scope.conversation_id, request_id: request, index: 0,
        archive_id: null, agent_id: null },
    };
  };
  const messages = [message(1, false), message(2, true), message(3, true)];
  vi.mocked(bridge.attachmentFetch).mockImplementation(async (_computer, file) => ({
    name: "pasted-image.png", mime: "image/png", bytes: 68, thumbnail: true, path: `cache/${file.request_id}/pasted-image.png`,
  }));
  vi.mocked(bridge.attachmentOpen).mockResolvedValue(null);
  const view = { ...sessionComposer(row), available: true, local: [] };
  vi.mocked(bridge.composerOpen).mockResolvedValue(view);
  const key = (await open(row)).slice(1);
  if (mode === "live") {
    receive({ ...emptyBatch(), composer: { ...view, rev: 2, terminal_only_outbox: messages.map(({ transport }) => transport) } });
    await vi.waitFor(() => expect(host.querySelectorAll(".activity .att-card")).toHaveLength(3));
  }
  const native = messages.map(message => message.hook);
  receive({ ...emptyBatch(), activity: [
    { computer: "", key, kind: "replace", payload: { events: native, cursor: 3 } },
    { computer: "", key, kind: "state", payload: { rev: 3, value: { ...scope,
      attachment_messages: messages.map(({ receipt }) => receipt),
    } } },
  ] });
  for (const { ref, hook } of messages) {
    const id = mode === "live" ? `#item-local-${ref.request_id}` : `#item-s${hook.seq}`;
    const item = () => host.querySelector(id);
    await vi.waitFor(() => {
      const card = item()?.querySelector<HTMLButtonElement>(".att-card");
      expect(card?.getAttribute("aria-disabled")).toBe("false");
      expect(item()?.textContent).toContain("Check this image");
      expect(item()?.textContent).not.toContain("Inspect the attached image at");
      expect(card?.querySelector("img")?.src).toContain(ref.request_id);
    });
    const card = item()!.querySelector<HTMLButtonElement>(".att-card")!;
    const image = card.querySelector<HTMLImageElement>("img")!;
    image.dispatchEvent(new Event("load"));
    expect(image.style.display).not.toBe("none");
    card.click();
    await vi.waitFor(() => expect(bridge.attachmentOpen).toHaveBeenCalledWith("", ref));
  }
  expect(host.querySelectorAll(".activity .att-card")).toHaveLength(3);
  expect(vi.mocked(bridge.attachmentFetch).mock.calls.every(([, ref]) =>
    messages.some(message => ref.request_id === message.ref.request_id && ref.index === message.ref.index && ref.conversation_id === scope.conversation_id))).toBe(true);
});

it("keeps transient catalog delays silent and reports a prolonged delay or disconnect", async () => {
  const row = { ...fixtureRow(), status: "working", activity: "busy" };
  const key = await open(row);
  const scheduled = put({ ...fixtureRow("Scheduled"), status: "scheduled" });
  setStateFilter("active");
  await flush();
  const order = listRows().map((entry) => entry.id);
  expect(order).toContain(scheduled);
  const service = { connected: true, epoch: "fixture", generation: 1, background: {},
    attention_counts: null, automatic_approvals: null, details_available: true, code: "" };
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
  onTestFinished(() => { vi.useRealTimers(); });
  for (const [revision, delayed] of [[1, false], [2, true], [3, false], [4, true], [5, false]] as const) {
    receive({ ...emptyBatch(), desktop_service: { ...service, local_catalog_delayed: delayed },
      upserts: [{ computer: "", key: key.slice(1), row: { ...row, summary: `Catalog write ${revision}` } }] });
    await flush();
    expect.soft(host.textContent).not.toContain("List update delayed");
    expect.soft(listRows().map((entry) => entry.id)).toEqual(order);
    expect.soft(selected()?.key).toBe(key);
  }
  receive({ ...emptyBatch(), desktop_service: { ...service, local_catalog_delayed: true } });
  vi.advanceTimersByTime(14_999);
  expect(host.textContent).not.toContain("List update delayed");
  vi.advanceTimersByTime(1);
  expect(host.textContent).toContain("List update delayed");
  receive({ ...emptyBatch(), desktop_service: { ...service, connected: false },
    computers: [{ computer: "", status: "reconnecting", attempt: 1 }] });
  await flush();
  expect(host.textContent).toContain("is offline.");
  expect(host.textContent).not.toContain("List update delayed");
});

it("opens the stopped Claude queue and removes local originals without a terminal or a send", async () => {
  const copy = vi.spyOn(bridge, "copyVerbatim").mockResolvedValue(undefined);
  onTestFinished(() => copy.mockRestore());
  const row: ViewRow = { ...fixtureRow(), name: "claude/example/stopped", agent: "claude", state: "stopped",
    status: "paused", caption: "Stopped", process_state: "exited", terminal_supported: false };
  const scope = { run_id: row.run_id!, conversation_id: row.conversation_id! };
  const draft = { ...sessionComposer(row), available: true, text: "My next draft" };
  const blocked = "Session stopped. Remove the old messages from Queue before sending this draft.";
  let entries: NonNullable<ComposerView["waiting_in_zerus"]> = ["Unconfirmed", "Waiting"].map((text, i) => ({
    ...scope, text, preview: text, request_id: uuid(735 + i), state: i ? "waiting" : "unknown", queued_at: 20 + i,
  }));
  let revision = 1;
  const snapshot = (): ComposerView => ({ ...draft, queue_revision: revision, waiting_in_zerus: entries,
    status: entries.length ? blocked : "Send asks how to continue this session.",
    unavailable_reason: entries.length ? blocked : "Send asks how to continue this session.",
    ordinary_send_block: entries.length ? blocked : undefined, can_send: !entries.length,
    discard_binding: entries.length ? {
      handle: draft.handle, key: draft.key, target: { name: row.name, computer: "", ...scope },
      selection_epoch: 2, route_revision: 3, queue_revision: revision, queue: entries.map(e => [e.request_id, e.state]),
    } : undefined,
  });
  vi.mocked(bridge.composerOpen).mockResolvedValue(snapshot());
  const removed: string[] = [];
  transport.composer = (name, args) => {
    if (name !== "composer_remove_waiting") return;
    expect(args?.intent).toEqual({ kind: "discard", binding: snapshot().discard_binding });
    const index = entries.findIndex(entry => entry.request_id === args?.request_id);
    expect(index).toBeGreaterThanOrEqual(0);
    removed.push(entries[index].text!);
    entries = entries.filter((_, i) => i !== index);
    revision++;
    return snapshot();
  };
  await open(row);
  const send = host.querySelector<HTMLButtonElement>(".cmp-send")!;
  expect(send.disabled).toBe(true);
  expect(host.querySelector(".cmp-draft-status")?.textContent).toContain(blocked);
  host.querySelector<HTMLButtonElement>(".cmp-open-queue")!.click();
  await flush();
  const panel = host.querySelector<HTMLElement>(".queue-pop")!;
  expect(panel.matches("dialog[open]")).toBe(true);
  const trash = () => panel.querySelectorAll<HTMLButtonElement>('[aria-label="Remove from Zerus queue…"]');
  const confirm = () => [...panel.querySelectorAll<HTMLButtonElement>("button")].find(b => b.textContent === "Remove")!;
  expect(trash()).toHaveLength(2);
  expect([...trash()].every(button => !button.disabled)).toBe(true);
  expect(panel.textContent).toContain("Check Activity");
  expect(panel.textContent).not.toContain("Check Terminal");
  expect(panel.textContent).not.toContain("Skip and continue");
  expect(panel.querySelectorAll(".queue-notice")).toHaveLength(1);
  expect(panel.querySelectorAll(".act-inbox-hint")).toHaveLength(0);
  panel.querySelectorAll<HTMLButtonElement>('[aria-label="Copy text"]')[1].click();
  await flush();
  expect(copy).toHaveBeenCalledExactlyOnceWith("Waiting");
  expect(composer.text()).toBe(draft.text);
  trash()[1].click();
  await flush();
  const dialog = panel.querySelector<HTMLDialogElement>('dialog[role="alertdialog"][open]')!;
  expect(dialog.querySelector(".queue-review-message .wrap-pre")?.textContent).toBe("Waiting");
  expect(document.activeElement).toBe(dialog.querySelector("[data-initial]"));
  dialog.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
  expect(dialog.isConnected).toBe(false);
  expect(document.activeElement).toBe(trash()[1]);
  expect(panel.isConnected).toBe(true);
  expect(removed).toEqual([]);
  trash()[0].click();
  const stale = confirm();
  revision++;
  receive({ ...emptyBatch(), composer: snapshot() });
  stale.click();
  expect(removed).toEqual([]);
  for (const i of [1, 0]) {
    trash()[i].click();
    expect(panel.textContent).toContain("Nothing will be sent.");
    confirm().click();
    await flush();
    expect(composer.text()).toBe(draft.text);
    expect(send.disabled).toBe(i !== 0);
  }
  expect(removed).toEqual(["Waiting", "Unconfirmed"]);
  expect(panel.isConnected).toBe(false);
  expect(host.querySelector(".cmp-open-queue")).toBeNull();
  expect(host.querySelector(".cmp-draft-status")?.textContent).toContain("Send asks how to continue");
});

it("manages the selected Activity queue without borrowing the draft or counting historical receipts", async () => {
  const height = vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockReturnValue(480);
  const width = vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockReturnValue(340);
  onTestFinished(() => { height.mockRestore(); width.mockRestore(); });
  const row = fixtureRow("Queue");
  const scope = { run_id: row.run_id!, conversation_id: row.conversation_id! };
  const draft = { ...sessionComposer(row), handle: 620, available: true, offers_outbox: true, text: "Keep my draft",
    attachments: [{ name: "draft.txt", mime: "text/plain", reference: "[File #1]", bytes: 6, path: "", excerpt: "mine" }] };
  const file = { name: "queue.txt", mime: "text/plain", reference: "[File #1]", bytes: 6 };
  let entries: NonNullable<ComposerView["waiting_in_zerus"]> = ["First", "Second", "Third"].map((text, i) => ({
    ...scope, text, preview: text, request_id: uuid(620 + i), state: "waiting", queued_at: 20 + i,
    ...(i ? {} : { attachments: [file], previews: [{ excerpt: "sample" }] }),
  }));
  let revision = 1;
  const snapshot = (): ComposerView => ({ ...draft, queue_revision: revision, waiting_in_zerus: entries, queue_binding: {
    handle: draft.handle, key: draft.key, target: { name: row.name, computer: "", ...scope },
    selection_epoch: 2, route_revision: 3, queue_revision: revision, queue: entries.map(e => [e.request_id, e.state]),
  } });
  vi.mocked(bridge.composerOpen).mockResolvedValue(snapshot());
  const changes: string[] = [];
  transport.composer = (name, args) => {
    if (name !== "composer_remove_waiting") return;
    const intent = args?.intent as import("../../types").WaitingRemovalIntent;
    if (intent.kind !== "change") throw Error("Unexpected action");
    expect(intent.binding).toEqual(snapshot().queue_binding);
    const i = entries.findIndex(entry => entry.request_id === args?.request_id);
    expect(i).toBeGreaterThanOrEqual(0);
    changes.push(intent.action.kind);
    const next = entries.slice();
    if (intent.action.kind === "edit") next[i] = { ...next[i], request_id: uuid(650), text: intent.action.text };
    else if (intent.action.kind === "remove") next.splice(i, 1);
    else next.splice(i + (intent.action.kind === "earlier" ? -1 : 1), 0, ...next.splice(i, 1));
    entries = next;
    revision++;
    return snapshot();
  };
  const key = (await open(row)).slice(1);
  const chip = host.querySelector<HTMLButtonElement>(".cmp-queue")!;
  const send = host.querySelector(".cmp-send");
  const count = () => chip.querySelector("b")!.textContent;
  const pop = () => host.querySelector<HTMLElement>(".queue-pop")!;
  const order = () => [...pop().querySelectorAll(".queue-copy")].map(node => node.textContent);
  const button = (label: string) => [...pop().querySelectorAll<HTMLButtonElement>("button")]
    .find(el => (el.getAttribute("aria-label") ?? el.textContent) === label)!;
  const editor = () => pop().querySelector<HTMLTextAreaElement>(".queue-edit")!;
  expect(count()).toBe("3");
  expect(chip.textContent).toBe("3");
  expect(chip.getAttribute("aria-label")).toBe("Queue (3)");
  expect(chip.querySelector("svg")).not.toBeNull();
  const tools = host.querySelectorAll(".cmp-toolbar-tools button");
  expect(tools[0]).toBe(host.querySelector(".cmp-attachments"));
  expect(tools[1]).toBe(host.querySelector(".cmp-reference"));
  expect(tools[2]).toBe(chip);
  expect(pop()).toBeNull();
  chip.click();
  expect(order()).toEqual(["First", "Second", "Third"]);
  expect(pop().textContent).toContain("queue.txt");
  expect(pop().textContent).toContain("sample");
  button("Edit").click();
  editor().value = "Edited";
  editor().dispatchEvent(new Event("input", { bubbles: true }));
  const admission = { ...scope, type: "CodexQueueReceipt", source: "hgs_delivery", transport: "codex_queue", status: "submitted",
    request_id: uuid(660), message_id: uuid(660), native_queued_message_id: uuid(661), at: 25, detail: "Native",
    attachments: [{ ...file, name: "native.txt", request_id: uuid(660), index: 0 }] };
  const native = (rev: number, patch: Record<string, unknown>) => activity.applyActivity([{
    computer: "", key, kind: "state", payload: { rev, value: { ...scope, codex_queued_messages: [{ ...admission, ...patch }] } },
  }]);
  native(2, {});
  native(3, { native_queue_state: "queued" });
  expect(count()).toBe("3");
  native(4, { native_queue_state: "queued", codex_client_id: uuid(662) });
  expect(count()).toBe("4");
  expect(pop().querySelector(".act-queue")?.textContent).toContain("native.txt");
  expect(editor().value).toBe("Edited");
  button("Save").click();
  await flush();
  expect(order()).toEqual(["Edited", "Second", "Third"]);
  expect(pop().textContent).toContain("sample");
  expect(host.querySelectorAll(".act-scroll #item-local-" + uuid(620))).toHaveLength(0);
  button("Move down").click();
  await flush();
  expect(order()).toEqual(["Second", "Edited", "Third"]);
  pop().querySelectorAll<HTMLButtonElement>('[aria-label="Move up"]')[1].click();
  await flush();
  expect(order()).toEqual(["Edited", "Second", "Third"]);
  button("Remove from Zerus queue…").click();
  const stale = button("Remove");
  expect(pop().querySelector(".queue-review-file")?.textContent).toContain("queue.txt");
  revision++;
  receive({ ...emptyBatch(), composer: snapshot() });
  stale.click();
  expect(changes).toEqual(["edit", "later", "earlier"]);
  button("Remove from Zerus queue…").click();
  button("Remove").click();
  await flush();
  expect(order()).toEqual(["Second", "Third"]);
  expect(changes).toEqual(["edit", "later", "earlier", "remove"]);
  expect(count()).toBe("3");
  native(5, { native_queue_state: "consumed", codex_client_id: uuid(662) });
  expect(count()).toBe("2");
  expect(pop().querySelector(".act-queue")).toBeNull();
  await vi.waitFor(() => expect(host.querySelector(".act-scroll")?.textContent).toContain("native.txt"));
  expect(host.querySelectorAll(".act-scroll #item-local-" + uuid(660))).toHaveLength(1);
  button("Edit").click();
  const late = snapshot();
  revision++;
  entries = [{ ...entries[0], state: "reserved" }, entries[1]];
  receive({ ...emptyBatch(), composer: { ...snapshot(), queue_binding: undefined } });
  receive({ ...emptyBatch(), composer: late });
  expect(button("Save").disabled).toBe(true);
  button("Cancel").click();
  const second = entries[0].request_id;
  const originals = () => host.querySelectorAll(".act-scroll #item-local-" + second);
  const original = originals()[0];
  const handoff = { ...admission, request_id: second, message_id: second, native_queued_message_id: uuid(663),
    detail: "Second", attachments: [], native_queue_state: "queued", codex_client_id: uuid(664) };
  native(6, handoff);
  expect(count()).toBe("2");
  expect(order()).toEqual(["Third"]);
  expect(pop().querySelector(".act-queue")?.textContent).toContain("Second");
  expect(originals()).toHaveLength(1);
  expect(originals()[0]).toBe(original);
  entries = [{ ...entries[0], state: "unknown" }, entries[1]];
  revision++;
  receive({ ...emptyBatch(), composer: snapshot() });
  expect(count()).toBe("2");
  expect(pop().textContent).toContain("Delivery not confirmed");
  expect(pop().querySelector("li")?.textContent).not.toContain("Edit");
  entries = entries.slice(1);
  revision++;
  receive({ ...emptyBatch(), composer: snapshot() });
  expect(count()).toBe("2");
  expect(pop().querySelector(".act-queue")?.textContent).toContain("Second");
  native(7, { ...handoff, native_queue_state: "consumed" });
  expect(count()).toBe("1");
  expect(pop().textContent).not.toContain("Second");
  expect(originals()).toHaveLength(1);
  expect(originals()[0]).toBe(original);
  expect(original.textContent).toContain("Second");
  expect(host.querySelector(".cmp-send")).toBe(send);
  expect(host.querySelector<HTMLTextAreaElement>(".cmp-editor")!.value).toBe(draft.text);
  expect(host.querySelector(".cmp-attachments")?.textContent).toContain("1");
  pop().dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
  expect(pop()).toBeNull();
  expect(document.activeElement).toBe(chip);
});
