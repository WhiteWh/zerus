// The real Composer in a deferred send's two new states (zerus-5wmh.66.4.4),
// with synthetic views only: state 5, a send the desktop service could not
// confirm (uncertain, Allow retry), and state 6, a send it still holds (a
// normal status, no Allow retry). No CLI, service, session or file is used.
// Served by Vite, outside the app entry:
//   npx vite --port <port> --strictPort, then load
//   http://127.0.0.1:<port>/scripts/deferred-send-smoke.html?state=5&skin=zerus-dark
// in WebKitGTK; the page posts "ready" (or its failures) to `result`.
// Add layout=action-bar to check the live composer geometry with a synthetic draft.
import { render } from "solid-js/web";
import { applyBatch, toSession } from "../store/catalog";
import { setSelectedKey } from "../store/ui";
import type { VoiceShown } from "../store/voice";
import { emptyBatch, type ComposerView } from "../types";
import { applySkin, skin } from "../skin/runtime";
import "../ui/styles/base.css";
import "../ui/styles/app.css";
import "../ui/styles/detail.css";
import "../ui/styles/client.css";
import "../ui/styles/motion.css";

const UNCONFIRMED = "Delivery is not confirmed by the desktop service. Check Terminal before retrying.";
const STILL = "The desktop service is still sending this message. Its result appears here when it finishes.";
const params = new URLSearchParams(location.search);
const state = params.get("state") === "6" ? 6 : 5;
const checkLayout = params.get("layout") === "action-bar";
const captureNotice = params.get("capture") === "recording-error";
const report = (value: unknown) => (window as unknown as { webkit?: { messageHandlers?: { result?: { postMessage(text: string): void } } } })
  .webkit?.messageHandlers?.result?.postMessage(JSON.stringify(value));
const row = { name: "claude/example/review", agent: "claude", state: "running", status: checkLayout ? "working" : "ready",
  caption: checkLayout ? "Working" : "Ready", turn_started: Date.now() / 1000 - 1044, run_id: "run-1", conversation_id: "conversation-1", cwd: "/example/review" };
const key = "run:run-1";
const view: ComposerView = {
  handle: 1, key: "\nclaude/example/review", loaded: true, rev: 1, text_epoch: 1,
  text: "Please rerun the failing integration test and summarise the cause.", position: 0, anchor: 0,
  question: null, input_visible: true, queue: null, attachments: [], removed: null, attaching: false, sending: false, waiting: null,
  uncertain: true, delivery_pending: state === 6,
  status: state === 6 ? STILL : UNCONFIRMED,
  status_error: state === 5, can_send: false, send_label: { source: "Send" }, available: true, unavailable_reason: "", block_reason: null,
  attachments_available: true, attachments_reason: "", session_status: "", session_status_error: false, session_blocks_input: false,
  inspect_error: false, cache: { visible: false, tone: "quiet", label: "", short_label: "" }, cache_warning: "", cache_details: "",
  context: { visible: false, text: "", tooltip: "", warning: false, tone: "quiet", percent: null, accessible_name: "" }, local: [],
  cancel_send: false, compacting: false,
  clear: { enabled: true, dismiss: false, title: "Clear session?", text: "", confirm: "Clear session", run: "run-1", conversation: "conversation-1",
    cache_enabled: true, running: false, reason: "", cache_reason: "" },
} as unknown as ComposerView;
// Only reads answer; nothing is written anywhere.
const idleVoice: Partial<VoiceShown> = { key: view.key, state: "idle", recording: false, video_preview: false,
  voice_enabled: true, mode_enabled: true, notice_visible: false };
let voiceEvents: { onmessage: (event: { kind: "shown"; shown: Partial<VoiceShown> }) => void } | undefined;
Object.assign(window, { __TAURI_INTERNALS__: {
  transformCallback: () => 1,
  invoke: async (command: string, args: { events?: typeof voiceEvents; input?: { kind: string } }) => {
    if (command === "composer_open") return view;
    if (command === "voice_support" || command === "voice_video") return { available: true };
    if (command === "voice_open") { voiceEvents = args.events; voiceEvents?.onmessage({ kind: "shown", shown: idleVoice }); }
    if (command === "voice_input" && args.input?.kind === "press") voiceEvents?.onmessage({ kind: "shown",
      shown: { ...idleVoice, notice_visible: true, notice_label: "Voice notice", notice_detail: "The microphone input is unavailable." } });
    return null;
  },
} });

const frame = () => new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve())));

async function actionBar(root: HTMLElement, apply: (next: ComposerView) => void): Promise<string[]> {
  const failures: string[] = [];
  const draft: ComposerView = {
    ...view, rev: 2, uncertain: false, delivery_pending: false, status: "", status_error: false, can_send: true,
    cache: { visible: true, tone: "success", label: "Cache ~46m", short_label: "~46m" },
    context: { visible: true, tone: "success", text: "65% (165.2k/256k)", tooltip: "Context used", warning: false, percent: 65, accessible_name: "Context used" },
  };
  const check = (ok: boolean, label: string) => { if (!ok) failures.push(label); };
  const q = <T extends HTMLElement = HTMLElement>(selector: string) => root.querySelector<T>(selector)!;
  for (const [index, width] of [880, 452, 360].entries()) {
    const rev = draft.rev + index * 6;
    root.style.width = `${width}px`;
    apply({ ...draft, rev });
    await frame();
    const editor = q<HTMLTextAreaElement>(".cmp-editor");
    const send = q<HTMLButtonElement>(".cmp-send");
    const composer = q(".session-composer");
    const composerHeight = composer.getBoundingClientRect().height;
    const field = editor.getBoundingClientRect();
    const button = send.getBoundingClientRect();
    const reference = q(".cmp-reference").getBoundingClientRect();
    if (document.hasFocus()) {
      // Start from text input so the next controls get keyboard focus styling.
      editor.focus();
      const style = getComputedStyle(editor), focused = editor.getBoundingClientRect();
      check(style.outlineStyle === "solid" && parseFloat(style.outlineWidth) >= 2
        && parseFloat(style.outlineOffset) === -parseFloat(style.outlineWidth) && style.boxShadow === "none"
        && parseFloat(style.borderRadius) > 0 && focused.width === field.width && focused.height === field.height,
        `single rounded editor ring at ${width}`);
      const tools = q(".cmp-toolbar-tools");
      for (const selector of [".cmp-attachments", ".cmp-reference", ".cmp-queue"]) {
        const control = q(selector);
        control.focus();
        const focus = getComputedStyle(control);
        const edge = parseFloat(focus.outlineWidth) + parseFloat(focus.outlineOffset);
        const rect = control.getBoundingClientRect(), clip = tools.getBoundingClientRect();
        check(control.matches(":focus-visible") && focus.outlineStyle !== "none"
          && rect.left - edge >= clip.left && rect.right + edge <= clip.right
          && rect.top - edge >= clip.top && rect.bottom + edge <= clip.bottom, `${selector} focus fits at ${width}`);
      }
    }
    const indicatorNode = q(".cmp-work-indicator");
    const indicator = indicatorNode.getBoundingClientRect();
    const labelBounds = q(".cmp-live-label").getBoundingClientRect();
    const radius = Number.parseFloat(getComputedStyle(editor).borderTopLeftRadius);
    check(Math.abs(indicator.left - field.left - radius) < 1, `indicator inset at ${width}`);
    check(q(".cmp-elapsed").textContent?.startsWith("17m ") === true, `working time at ${width}`);
    const flower = q(".cmp-working-flower");
    const font = getComputedStyle(flower);
    check(flower.textContent === "✻" && font.fontSize === "14px" && font.fontFamily.includes("system-ui"),
      `prototype working glyph and font at ${width}`);
    const animations = flower.getAnimations();
    for (const animation of animations) animation.pause();
    const sample = (ms: number) => {
      for (const animation of animations) animation.currentTime = ms;
      const style = getComputedStyle(flower);
      const rotation = new DOMMatrixReadOnly(style.transform);
      const box = flower.getBoundingClientRect();
      return { angle: Math.atan2(rotation.b, rotation.a), scale: Math.hypot(rotation.a, rotation.b),
        x: box.x + box.width / 2, y: box.y + box.height / 2 };
    };
    const before = sample(2388), after = sample(2412);
    const peak = sample(600), resting = sample(0);
    const halfTurn = sample(1200), secondPeak = sample(1800);
    // WebKit can snap rotated text by a fraction of a CSS pixel.
    check(Math.abs(peak.scale - 1.15) < .001 && Math.abs(resting.scale - .9) < .001 && Math.abs(peak.x - indicator.x - indicator.width / 2) < .25
      && Math.abs(peak.y - indicator.y - indicator.height / 2) < .25, `prototype scale cycle centered in the indicator slot at ${width}`);
    check(animations.length === 1 && before.angle < 0 && after.angle > 0 && after.angle - before.angle < .07
      && Math.abs(halfTurn.angle) > 3 && secondPeak.angle < -1.5 && Math.abs(secondPeak.scale - 1.15) < .001
      && Math.abs(before.scale - after.scale) < .001 && Math.abs(before.x - after.x) < .5 && Math.abs(before.y - after.y) < .5,
      `continuous rotation and scale around one center at ${width}`);
    document.documentElement.dataset.animateActivity = "0";
    check(getComputedStyle(flower).animationName === "none", `stops the flower with activity animation disabled at ${width}`);
    delete document.documentElement.dataset.animateActivity;
    const resize = q(".cmp-resize"), grip = q(".cmp-grip");
    const hit = resize.getBoundingClientRect(), handle = grip.getBoundingClientRect(), bar = q(".cmp-status-row").getBoundingClientRect();
    check(getComputedStyle(composer).borderTopWidth === "0px" && getComputedStyle(grip).opacity === "0"
      && hit.width === 44 && handle.width === 26 && handle.height === 2 && hit.top === bar.top && hit.bottom === bar.bottom
      && Math.abs(handle.top + handle.height / 2 - bar.top - bar.height / 2) < .5
      && (width !== 880 || Math.abs(handle.left + handle.width / 2 - bar.left - bar.width / 2) < .5)
      && getComputedStyle(resize).backgroundColor === "rgba(0, 0, 0, 0)", `thin grip centered in the status row at ${width}`);
    const updateStatus = (status: string, caption: string) =>
      applyBatch({ ...emptyBatch(), upserts: [{ computer: "", key, row: { ...row, status, caption } }] });
    updateStatus("ready", "Ready");
    await frame();
    const readyLabel = q(".cmp-live-label").getBoundingClientRect();
    check(!!q(".cmp-status-dot") && !q(".cmp-working-flower") && q(".cmp-work-indicator") === indicatorNode
      && readyLabel.x === labelBounds.x && readyLabel.y === labelBounds.y, `the gray dot keeps the status label in place at ${width}`);
    updateStatus("working", "Working");
    await frame();
    resize.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowUp", bubbles: true }));
    check(editor.getBoundingClientRect().height === field.height + 20, `keyboard resize at ${width}`);
    resize.dispatchEvent(new KeyboardEvent("keydown", { key: "Home", bubbles: true }));
    const cache = q(".cmp-metrics .cache-chip"), context = q(".cmp-metrics > button");
    const metrics = q(".cmp-metrics").getBoundingClientRect();
    check(cache.textContent === "Cache ~46m" && context.textContent === "65% (165.2k/256k)" && cache !== context
      && cache.getBoundingClientRect().right <= context.getBoundingClientRect().left && hit.right <= metrics.left, `full usage metrics clear the grip at ${width}`);
    apply({ ...draft, rev: rev + 1, ordinary_send_block: "Checking the session…", can_send: false });
    await frame();
    check(!q(".cmp-draft-status") && send.title === "Checking the session…" && send.disabled
      && editor.getBoundingClientRect().top === field.top && send.getBoundingClientRect().top === button.top, `session check geometry at ${width}`);
    apply({ ...draft, rev: rev + 2, sending: true, send_label: { source: "Sending…" } });
    await frame();
    const sending = send.getBoundingClientRect();
    check(send.textContent === "Sending…" && button.width === sending.width && button.left === sending.left, `Send geometry at ${width}`);
    apply({ ...draft, rev: rev + 3, attachments: [
      { name: "example.txt", mime: "text/plain", path: "/example/example.txt", reference: "[File #1]", bytes: 42, excerpt: "Example text" },
    ] });
    await frame();
    const attached = q<HTMLButtonElement>('.cmp-toolbar [aria-label="1 attached"]');
    check(attached.textContent === "1" && q(".cmp-reference").getBoundingClientRect().left === reference.left, `fixed attachment slot at ${width}`);
    attached?.click();
    await frame();
    const pop = q(".att-pop");
    check(!!pop && pop.getBoundingClientRect().bottom < attached.getBoundingClientRect().top
      && pop.textContent?.includes("example.txt") === true, `attachment popover at ${width}`);
    const withFiles = editor.getBoundingClientRect();
    check(withFiles.top === field.top && withFiles.height === field.height, `attachment geometry at ${width}`);
    pop?.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    const waiting = "Waiting for the session to start. This exact message will be sent automatically when ready. Cancel send to edit.";
    apply({ ...draft, rev: rev + 4, waiting, status: waiting, can_send: false });
    await frame();
    const notice = q<HTMLButtonElement>(".cmp-status-row .cmp-draft-notice");
    check(notice.textContent === waiting && !!notice.closest(".waiting")
      && notice.getBoundingClientRect().x === labelBounds.x && notice.getBoundingClientRect().y === labelBounds.y
      && q(".cmp-work-indicator") === indicatorNode && q(".cmp-metrics").getBoundingClientRect().x === metrics.x
      && composer.getBoundingClientRect().height === composerHeight && editor.getBoundingClientRect().top === field.top
      && send.getBoundingClientRect().top === button.top, `waiting status preserves geometry at ${width}`);
    notice.click();
    await frame();
    const details = q(".cmp-notice-pop");
    check(details.textContent === waiting && details.getBoundingClientRect().bottom < notice.getBoundingClientRect().top, `full waiting notice at ${width}`);
    details.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    editor.blur();
  }
  if (captureNotice) {
    root.style.width = "880px";
    apply({ ...draft, rev: 32, text: "" });
    voiceEvents?.onmessage({ kind: "shown", shown: idleVoice });
    await frame();
    const record = q<HTMLButtonElement>(".rec-slot");
    const before = record.getBoundingClientRect();
    record.click();
    await frame();
    const after = record.getBoundingClientRect();
    check(record === q(".rec-slot.warn") && record.textContent === "Voice notice"
      && before.x === after.x && before.y === after.y && before.width === after.width, "recording notice replaces the record button in place");
  }
  return failures;
}

async function run() {
  applySkin(skin());
  applyBatch({ ...emptyBatch(), computers: [{ computer: "", status: "live", attempt: 0 }], upserts: [{ computer: "", key, row }] });
  setSelectedKey(toSession("", key, row).key);
  const { composer } = await import("../store/composer");
  composer.apply(view);
  const { Composer } = await import("../ui/sessions/Composer");
  const root = document.getElementById("root")!;
  root.style.cssText = "width:880px;padding:16px;box-sizing:border-box";
  render(() => <div class="cmp-col"><Composer /></div>, root);
  await new Promise((resolve) => setTimeout(resolve, 600));
  const retry = [...document.querySelectorAll("button")].some((b) => b.textContent?.includes("Allow retry"));
  const status = document.querySelector(".cmp-status");
  const failures: string[] = [];
  if (retry !== (state === 5)) failures.push(`Allow retry shown=${retry}`);
  if (!status || status.classList.contains("error") !== (state === 5)) failures.push("status style");
  if (checkLayout) failures.push(...await actionBar(root, composer.apply));
  report({ ready: true, state, failures, status: status?.textContent ?? null });
}
run().catch((error) => report({ ready: false, failures: [String(error)] }));
