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
import { emptyBatch, emptyUsage, type ComposerView } from "../types";
import { applySkin, skin } from "../skin/runtime";
import { installFocusVisibility } from "../ui/lib/focus-visibility";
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
    if (command === "session_usage") return {
      ...emptyUsage(row.agent), status: "ok", checked_at: Date.now() / 1000,
      windows: [{ id: "session", label: "Session", used: 100, minutes: 300, resets_at: Date.now() / 1000 + 300 }],
    };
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
  // Give the upward-opening popovers the space normally occupied by Activity.
  root.style.paddingTop = "300px";
  const draft: ComposerView = {
    ...view, rev: 2, uncertain: false, delivery_pending: false, status: "", status_error: false, can_send: true,
    cache: { visible: true, tone: "success", label: "Cache ~46m", short_label: "~46m" },
    context: { visible: true, tone: "success", text: "65% (165.2k/256k)", tooltip: "Context used", warning: false, percent: 65, accessible_name: "Context used" },
  };
  const check = (ok: boolean, label: string) => { if (!ok) failures.push(label); };
  const q = <T extends HTMLElement = HTMLElement>(selector: string) => root.querySelector<T>(selector)!;
  const updateStatus = (status: string, caption: string) =>
    applyBatch({ ...emptyBatch(), upserts: [{ computer: "", key, row: { ...row, status, caption } }] });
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
        // Recreate a click which transfers focus from an editor. WebKit
        // still matches :focus-visible after the programmatic transfer.
        editor.dispatchEvent(new PointerEvent("pointerdown", { bubbles: true }));
        editor.focus();
        check(getComputedStyle(editor).outlineStyle === "solid", `pointer editor ring at ${width}`);
        control.focus();
        check(document.activeElement === control && getComputedStyle(control).outlineStyle === "none",
          `${selector} pointer focus has no ring at ${width}`);
        control.dispatchEvent(new KeyboardEvent("keydown", { key: "Tab", bubbles: true }));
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
    const statusBounds = q(".cmp-session-status").getBoundingClientRect();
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
    const navigation = q(".cmp-activity-controls");
    const group = navigation.getBoundingClientRect();
    const controls = [...navigation.querySelectorAll("button")];
    const positions = controls.map(b => b.getBoundingClientRect().x);
    check(hit.left === bar.left && hit.right === bar.right && hit.height >= 8 && hit.bottom === bar.top
      && (width !== 880 || (bar.height === 26 && field.top - composer.getBoundingClientRect().top === 32))
      && Math.abs(handle.left + handle.width / 2 - bar.left - bar.width / 2) < .5
      && [hit.left + 4, hit.right - 4].every(x => document.elementFromPoint(x, hit.top + hit.height / 2) === resize),
      `independent full-width resize target above status at ${width}`);
    const edgeOpacity = () => {
      for (const animation of resize.getAnimations()) animation.finish();
      return getComputedStyle(resize).opacity;
    };
    check(edgeOpacity() === "0", `idle edge and grip hidden at ${width}`);
    if (document.hasFocus()) {
      resize.focus();
      check(edgeOpacity() === "1" && editor.getBoundingClientRect().top === field.top,
        `keyboard focus reveals the resize edge without moving the editor at ${width}`);
      resize.blur();
      check(edgeOpacity() === "0", `resize edge disappears on blur at ${width}`);
    }
    check(controls.length === 4 && controls[3].disabled && controls.every(button => {
      const rect = button.getBoundingClientRect();
      return rect.width >= 24 && rect.height >= 24 && rect.top >= hit.bottom;
    }) && Math.abs(group.left + group.width / 2 - bar.left - bar.width / 2) < .5
      && (statusBounds.right <= group.left || statusBounds.top >= group.bottom),
      `four centered Activity controls clear of the status at ${width}`);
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
      && cache.getBoundingClientRect().right <= context.getBoundingClientRect().left
      && (group.right <= metrics.left || group.bottom <= metrics.top), `full usage metrics clear Activity controls at ${width}`);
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
    // The full notice needs the space below navigation even at 880px.
    // Only the top edge may move. The editor and send button stay put.
    const noticeBounds = notice.getBoundingClientRect();
    const waitingStatus = q(".cmp-session-status").getBoundingClientRect();
    check(notice.textContent === waiting && !!notice.closest(".waiting")
      && noticeBounds.x === labelBounds.x && noticeBounds.height === labelBounds.height
      && Math.abs(noticeBounds.y + noticeBounds.height / 2 - waitingStatus.y - waitingStatus.height / 2) < .5
      && navigation.getBoundingClientRect().bottom <= waitingStatus.top
      && (width === 880 ? notice.firstElementChild!.scrollWidth <= notice.firstElementChild!.clientWidth
        : composer.getBoundingClientRect().height === composerHeight)
      && q(".cmp-work-indicator") === indicatorNode && q(".cmp-metrics").getBoundingClientRect().x === metrics.x
      && editor.getBoundingClientRect().top === field.top && send.getBoundingClientRect().top === button.top,
      `waiting status keeps the editor in place at ${width}`);
    check(controls.every((b, i) => b.isConnected && b.getBoundingClientRect().x === positions[i]),
      `Activity controls stay put across status and draft changes at ${width}`);
    notice.click();
    await frame();
    const details = q(".cmp-notice-pop");
    check(details.textContent === waiting && details.getBoundingClientRect().bottom < notice.getBoundingClientRect().top, `full waiting notice at ${width}`);
    details.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    editor.blur();
  }
  // With the full context label alone, the centered controls fit below the
  // old 560px breakpoint. Changing the content can change the layout too.
  root.style.width = "572px"; // 540px inside the fixture padding
  const contextOnly: ComposerView = { ...draft, cache: view.cache,
    context: { ...draft.context, text: "84% (216.4k/258.4k)", percent: 84, tone: "warning" } };
  updateStatus("ready", "Ready");
  apply({ ...contextOnly, rev: 20 });
  await frame();
  const bar = q(".cmp-status-row");
  const navigation = q(".cmp-activity-controls");
  const centered = () => {
    const row = bar.getBoundingClientRect(), group = navigation.getBoundingClientRect();
    return Math.abs(group.left + group.width / 2 - row.left - row.width / 2) < .5;
  };
  const inline = () => {
    const group = navigation.getBoundingClientRect();
    const left = q(".cmp-session-status").getBoundingClientRect(), right = q(".cmp-metrics").getBoundingClientRect();
    return centered() && left.right <= group.left && group.right <= right.left
      && bar.getBoundingClientRect().height === 26;
  };
  check(inline() && q(".cmp-metrics > button").textContent === contextOnly.context.text, "full context and Ready fit at 540px");
  updateStatus("working", "Working");
  await frame();
  check(inline() && !!q(".cmp-elapsed"), "the timer fits beside centered navigation at 540px");
  apply({ ...contextOnly, rev: 21, cache: { ...draft.cache, label: "Cache expires in 46 minutes" } });
  await frame();
  check(centered() && navigation.getBoundingClientRect().bottom <= q(".cmp-metrics").getBoundingClientRect().top
    && q(".cache-chip").textContent === "Cache expires in 46 minutes", "wide metrics move navigation above without shortening labels");
  apply({ ...contextOnly, rev: 22 });
  await frame();
  check(inline(), "navigation returns to the status row when metrics shrink");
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
  if (!captureNotice) {
    // A provider error used to be cut off after Mark as read in the scrolling tools.
    const { activity } = await import("../store/session");
    const { refreshSessionUsage } = await import("../store/sessionUsage");
    const id = toSession("", key, row).key;
    activity.follow({ id, computer: "", key, name: row.name, runId: row.run_id, conversationId: row.conversation_id });
    applyBatch({ ...emptyBatch(), upserts: [{ computer: "", key, row: {
      ...row, status: "error", caption: "Provider error", unread: true,
    } }] });
    activity.applyActivity([{ computer: "", key, kind: "state", payload: { rev: 1, value: {
      run_id: row.run_id, conversation_id: row.conversation_id, phase: "error",
      provider_error: { error_kind: "quota", detail: "Example quota exceeded" },
    } } }]);
    await refreshSessionUsage();
    apply({ ...draft, rev: 32 });
    for (const width of [799, 552, 452, 360]) {
      root.style.width = `${width}px`;
      await frame();
      const bounds = q(".cmp-status-row").getBoundingClientRect();
      const navigation = q(".cmp-activity-controls").getBoundingClientRect();
      const buttons = [...root.querySelectorAll<HTMLButtonElement>(".cmp-metrics button.tchip")];
      check(buttons.length === 4 && !q('.composer [aria-label="Mark as read"]')
        && buttons[0].textContent === "Details" && buttons[1].getAttribute("aria-label") === "Usage 100%", `provider error and quota beside cache at ${width}`);
      for (const button of buttons) {
        const rect = button.getBoundingClientRect();
        check(rect.left >= bounds.left && rect.right <= bounds.right && rect.top >= bounds.top && rect.bottom <= bounds.bottom
          && (rect.left >= navigation.right || rect.top >= navigation.bottom) && button.scrollWidth <= button.clientWidth,
          `${button.textContent} fits clear of Activity controls at ${width}`);
      }
      const recovery = q<HTMLButtonElement>('.cmp-metrics button[aria-label^="Provider error"]');
      recovery?.click();
      await frame();
      const pop = q(".recovery-pop");
      check(pop?.textContent?.includes("Example quota exceeded") === true && pop.getBoundingClientRect().top >= 0
        && pop.getBoundingClientRect().bottom < recovery.getBoundingClientRect().top, `provider details at ${width}`);
      pop?.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    }
  }
  return failures;
}

async function run() {
  installFocusVisibility(window);
  applySkin(skin());
  applyBatch({ ...emptyBatch(), computers: [{ computer: "", status: "live", attempt: 0 }], upserts: [{ computer: "", key, row }] });
  setSelectedKey(toSession("", key, row).key);
  const { composer } = await import("../store/composer");
  composer.apply(view);
  const { Composer } = await import("../ui/sessions/Composer");
  const root = document.getElementById("root")!;
  root.style.cssText = "width:880px;padding:16px;box-sizing:border-box";
  // Match Activity's bottom placement so upward-opening popovers have room.
  if (checkLayout) root.style.cssText += "position:absolute;bottom:0;";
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
