// Real Activity, virtualizer, Markdown and thumbnail loader. Run with
// scripts/attachment-image-smoke.py and this fixture's Vite URL.
import { batch, createSignal } from "solid-js";
import { render } from "solid-js/web";
import { ActivityView } from "../ui/sessions/Activity";
import { loadMarkdown } from "../ui/sessions/markdown";
import { activity } from "../store/session";
import { composer } from "../store/composer";
import { applyBatch } from "../store/catalog";
import { setDetailTab, setSelectedKey } from "../store/ui";
import { emptyBatch, type ActivityEvent, type ViewRow } from "../types";
import { applySkin, skin } from "../skin/runtime";
import "../ui/styles/base.css";
import "../ui/styles/app.css";
import "../ui/styles/detail.css";
import "../ui/styles/client.css";

const host = document.getElementById("root")!;
const report = (value: unknown) => (window as unknown as { webkit: { messageHandlers: { result: { postMessage(text: string): void } } } }).webkit.messageHandlers.result.postMessage(JSON.stringify(value));
const sleep = (ms: number) => new Promise(resolve => setTimeout(resolve, ms));
const failures: string[] = [], samples: unknown[] = [];
const check = (ok: unknown, message: string) => { if (!ok && !failures.includes(message)) failures.push(message); };
const computer = "fixture-host", key = "run:codex", name = "codex/fixture/send";
const scope = { run_id: "fixture-run", conversation_id: "fixture-conversation" };
const request = "22915e96-6ecb-44db-b902-ef6ae71f3130";
const text = "[Image #1] " + "A long message about a checkbox. ".repeat(9) + "\n\n[Image #2] " + "A second paragraph. ".repeat(7);
const files = [3056, 11896].map((bytes, index) => ({
  reference: "[Image #" + (index + 1) + "]", name: "pasted-image.png", bytes, mime: "image/png",
}));
const echo = text.replace(/\[Image #(\d)\]/g, '$& (Inspect the attached image at "/fixture/attachments/message-testing/0$1-pasted-image.png")');
const entry = { ...scope, text, preview: text.slice(0, 240) + "…", request_id: request, attachments: files, queued_at: 300, target_changed: false };
const receipt = { ...scope, type: "UserPromptSubmit", source: "hgs_delivery", message_id: request, at: 301, codex_terminal: true,
  detail: text, submitted_text: echo, attachments: files.map((file, index) => ({ ...file, index, request_id: request })) };
const native = { ...scope, seq: 100, type: "UserPromptSubmit", codex_terminal_request_id: request, at: 302, detail: echo, message_text: echo };
const history = Array.from({ length: 20 }, (_, i) => ({ seq: i + 1, type: "AgentMessage", source: "claude_transcript", at: 100 + i, detail: "Previous reply " + i }));
const [events, setEvents] = createSignal<ActivityEvent[]>(history);
const [summary, setSummary] = createSignal<Record<string, unknown>>(scope);
const [waitingMessages, queue] = createSignal<unknown[]>([]);
const [local, setLocal] = createSignal<unknown[]>([]);
const [terminal, setTerminal] = createSignal<unknown[]>([]);
const path = (index: number) => "cache/" + (index ? "a" : "b").repeat(64) + "/pasted-image.png";
Object.assign(window, { __TAURI_INTERNALS__: {
  convertFileSrc: (file: string, protocol: string) => protocol + "://localhost/" + file,
  invoke: async (command: string, args: { file?: { index: number } }) => {
    if (command === "attachment_fetch") {
      const index = args.file!.index;
      await sleep(index ? 180 : 60);
      return { path: path(index), name: "pasted-image.png", mime: "image/png", bytes: files[index].bytes, thumbnail: true };
    }
    if (command === "settings_get") return { values: {}, revision: 0 };
    if (command === "pending_read_marks") return [];
    if (command === "attention_marks") return { marks: {}, replies: {} };
    return null;
  },
} });
async function run() {
  await loadMarkdown(); applySkin(skin());
  const rows = emptyBatch();
  rows.computers = [{ computer, status: "live", attempt: 0 }];
  rows.upserts = [{ computer, key, row: { name, agent: "codex", state: "running", status: "ready", tracked: true, ...scope } as unknown as ViewRow }];
  applyBatch(rows); setSelectedKey(computer + "\n" + key); setDetailTab("activity");
  Object.assign(activity, { target: () => ({ id: computer + "\n" + key }), events, loaded: () => true, summary,
    transcriptSummary: summary, olderDone: () => true, attachmentScope: () => ({ computer, name, conversation_id: scope.conversation_id, archive_id: null }) });
  Object.assign(composer, { waitingMessages, view: () => ({ key: computer + "\n" + name, loaded: true, handle: "fixture", local: local(), terminal_only_outbox: terminal() }) });
  host.style.cssText = "display:flex;width:840px;height:740px;--col:100%;--content-scale:1";
  const dispose = render(() => <ActivityView />, host);
  await sleep(350);
  let frame = 0;
  try {
    queue([{ ...entry, state: "waiting" }]);
    await sleep(350);
    const card = host.querySelector(".act-msg.k-user")!;
    const rect = card.getBoundingClientRect(), body = card.querySelector(".act-body")!;
    const files = [...card.querySelectorAll(".att-card")];
    let count = 0;
    const sample = () => {
      count++;
      const current = card.getBoundingClientRect();
      check(card.isConnected && card.id === "item-local-" + request && host.querySelectorAll(".act-msg.k-user").length === 1,
        "message vanished, duplicated or remounted");
      check(Math.abs(current.height - rect.height) < 1 && Math.abs(current.top - rect.top) < 1, "message moved or resized");
      check(getComputedStyle(card).opacity === "1", "message faded");
      check(body.isConnected && !card.textContent?.includes("Inspect the attached"), "authored text replaced by terminal echo");
      check(files.length === 2 && files.every(file => file.isConnected), "file cards remounted");
      const thumbs = [...card.querySelectorAll(".att-thumb")];
      check(thumbs.length === 2 && thumbs.every(thumb => thumb.clientWidth === 96 && thumb.clientHeight === 64), "preview changed size");
      frame = requestAnimationFrame(sample);
    };
    const step = async (label: string, ms = 130) => {
      await sleep(ms);
      const current = card.getBoundingClientRect();
      samples.push([label, count, current.top, current.height, card.querySelectorAll(".att-thumb img").length]);
    };
    sample();
    queue([{ ...entry, state: "reserved" }]); await step("reserved");
    batch(() => { setTerminal([{ ...entry, delivery_in_composer: true }]); queue([]); });
    await step("sent");
    setEvents([...history, native]); await step("journal");
    setSummary({ ...scope, attachment_messages: [receipt] }); await step("receipt", 70);
    await step("images", 300);
    check(card.querySelectorAll(".att-thumb img").length === 2, "both images loaded");
    setSummary(scope); await step("journal update");
    setSummary({ ...scope, attachment_messages: [receipt] }); await step("rehydrate", 300);
    // Idle terminal input can arrive without a request binding. The file
    // receipt and its complete echo should still occupy one article.
    const unbound = { type: native.type, run_id: scope.run_id, seq: native.seq + 2, at: native.at,
      detail: echo, message_text: echo, message_text_truncated: false, codex_activity_turn: "idle-turn" };
    setEvents([...history, unbound]);
    await step("unbound journal");
    setEvents([...history, { ...native }]); await step("same event");
    cancelAnimationFrame(frame);

    // Reproduce a normal Send routed to a Codex task queue with no
    // request ID in the journal. Both records must stay inspectable.
    const id = "691becbb-c0f3-4f66-87da-fde2d0c56156", message = "Check the build. ".repeat(24).trim();
    queue([{ ...entry, request_id: id, text: message, preview: message, attachments: [], queued_at: 400, state: "waiting" }]);
    await sleep(300);
    const original = host.querySelector("#item-local-" + id)!;
    batch(() => {
      setLocal([{ ...scope, source: "zerus_outbox", id, message_id: id, text: message, attachments: [], submitted_at: 400,
        status: "sent", error: "", uncertain: false, codex_task_queue_id: "9765401a-912d-45cd-8b2c-11066513529e" }]);
      queue([]);
    });
    await sleep(130);
    setEvents([...history, native, { run_id: scope.run_id, seq: 101, type: "UserPromptSubmit", at: 403.07, detail: message,
      message_text: message, message_text_truncated: false, codex_activity_turn: "native-turn" }]);
    await sleep(300);
    const input = host.querySelector("#item-s101.act-transport-receipt");
    check(original.isConnected && original.textContent?.includes(message), "original stays visible");
    check(input && !input.querySelector(".act-body"), "no duplicate body");
    input?.querySelector("button")?.click(); await sleep(130);
    check(input?.querySelector(".act-body")?.textContent?.includes(message), "native record remains accessible");
  } finally {
    cancelAnimationFrame(frame);
    dispose();
  }
}
run().catch(error => failures.push(String(error) + " " + error.stack)).finally(() => report({ failures, samples }));
