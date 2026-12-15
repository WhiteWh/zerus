// Real Activity and Composer components with a local synthetic conversation.
// Use ?skin=zerus-light for light mode, ?stress for wide Markdown, ?working for
// the live status and timer, and ?tools for disclosure.
import { render } from "solid-js/web";
import { batch, createSignal } from "solid-js";
import { applyBatch, toSession } from "../store/catalog";
import { setSelectedKey } from "../store/ui";
import { emptyBatch, type ActivityEvent, type ComposerView, type LocalMessage, type ViewRow, type WaitingMessage } from "../types";
import { applySkin, skin } from "../skin/runtime";
import type { ActivitySource } from "../store/activitySource";
import "../ui/styles/base.css";
import "../ui/styles/app.css";
import "../ui/styles/detail.css";
import "../ui/styles/client.css";
import "../ui/styles/motion.css";

const params = new URLSearchParams(location.search);
const cards = params.has("cards");
const stress = params.has("stress");
const working = params.has("working");
const tools = params.has("tools");
const touchTools = params.get("tools") === "touch";
const sendTransition = params.has("send-transition");
const attachments = params.has("attachments");
let projections = 0;
const row: ViewRow = {
  name: "claude/example/release-review", agent: "claude", state: "running", status: "ready", caption: "Ready",
  ...(working ? { status: "working", caption: "Working", turn_started: Math.floor(Date.now() / 1000) - 65 } : {}),
  run_id: "preview-run", conversation_id: "preview-conversation", cwd: "/example/release-review",
};
const key = "run:preview-run";
const event = (seq: number, type: string, detail: string, extra?: Partial<ActivityEvent>): ActivityEvent => ({
  seq, type, detail, source: "claude_transcript", message_id: `preview-${seq}`, at: 1793001600 + seq * 73, ...extra,
});
const events = [
  event(1, "UserMessage", "Can you check whether the desktop release is ready?"),
  event(2, "AgentMessage", "The desktop smoke tests passed. I’m checking the migration separately because it runs only for existing installations.\n\n"
    + "**Passed**\n\n- A clean install opens Activity and loads the newest messages.\n- Updating preserves drafts and keeps existing sessions running."),
  event(3, "UserMessage", "Please verify the migration against an existing profile and give me the exact result."),
  event(4, "Notification", "The previous build is available for comparison.", { origin: "peer_message", sender: "claude/example/release-check" }),
  event(5, "AgentMessage", "The migration completed successfully against the existing profile. All five saved drafts reopened, and the reading position stayed in place.\n\n"
    + "The build is ready for **Dev**. I recorded the result in the release checklist."),
  ...(cards ? [
    event(6, "Notification", "Provider refused", { origin: "task_notification", source: "zerus_child_policy",
      child_policy_advisory: { scope: "session", child: { name: "claude/example/release-check", session_id: "11111111-2222-4333-8444-555555555555", conversation_id: "peer", run_id: "check" },
        event: { kind: "provider_policy", source: "example", event_id: "notice", turn_id: "turn", at: 1793002000 } } }),
    event(7, "SessionCleared", "Context cleared"),
    event(8, "UserMessage", "Verify the queue.", { delivery_state: "not_delivered", message_id: "msg_0008", source: "opencode_native", queued_at: 1793002030 }),
    event(9, "Notification", "Tests complete", { origin: "subagent_report", sender: "claude/example/release-check", report: "Twelve checks passed." }),
  ] : []),
  ...(stress ? [
    event(6, "UserMessage", "Review ".repeat(18) + "example/session/migration-check-".repeat(4)),
    event(7, "AgentMessage", "The Markdown below keeps its own scroll when the pane is narrow.\n\n"
      + "| Check | Expected | Result | Platform | Profile | Evidence | Run | Locale | Version |\n|---|---|---|---|---|---|---|---|---|\n| Migration | Drafts retained | Passed | Linux | Existing | Local | One | English | Dev |\n\n"
      + "```text\n" + "very-long-example-path/".repeat(12) + "\n```"),
  ] : []),
  ...(tools ? [
    event(8, "PreToolUse", "Checking the migration checklist", { tool: "Read" }),
    event(9, "PostToolUse", "Opened docs/release-checklist.md", { tool: "Read" }),
    event(10, "PostToolUse", "Updated docs/release-checklist.md", { tool: "apply_patch" }),
    event(11, "PostToolUse", Array.from({ length: 10 }, (_, index) => `Migration check ${index + 1} passed`).join("\n"), { tool: "Bash" }),
  ] : []),
];
const [previewEvents, setPreviewEvents] = createSignal(events);
const source: ActivitySource = {
  target: () => ({ id: toSession("", key, row).key }), events: previewEvents, summary: () => ({ conversation_id: row.conversation_id }),
  loaded: () => true, loadingOlder: () => false, olderDone: () => true,
  ended: () => false, error: () => undefined, loadOlder: () => {}, readOnly: !sendTransition && !attachments,
  transcriptSummary: () => { projections++; return { conversation_id: row.conversation_id }; },
};
const view: ComposerView = {
  handle: 1, key: "\nclaude/example/release-review", loaded: true, rev: 1, text_epoch: 1, text: "", position: 0, anchor: 0,
  question: null, input_visible: true, queue: null, attachments: [], removed: null, attaching: false,
  sending: false, waiting: null, uncertain: false, status: "", status_error: false, can_send: false,
  send_label: { source: "Send" }, available: true, unavailable_reason: "", block_reason: null, attachments_available: true, attachments_reason: "",
  session_status: "", session_status_error: false, session_blocks_input: false, inspect_error: false,
  cache: { visible: true, tone: "success", label: "Cache ~22m", short_label: "~22m" }, cache_warning: "", cache_details: "",
  context: { visible: true, tone: "success", text: "28% (57.4k/205k)", tooltip: "Context used", warning: false, percent: 28, accessible_name: "Context used" },
  local: [], cancel_send: false, compacting: false,
  clear: { enabled: false, dismiss: false, title: "", text: "", confirm: "", run: "preview-run", conversation: "preview-conversation",
    cache_enabled: false, running: false, reason: "", cache_reason: "" },
};
let copiedText: string | undefined;
let draftCommand: ((name: string) => Promise<void>) | undefined;
Object.assign(window, { __TAURI_INTERNALS__: {
  transformCallback: () => 1,
  convertFileSrc: () => "data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='12' height='12'/%3E",
  invoke: async (name: string, args?: { text?: string }) => {
    if (name === "copy_verbatim") copiedText = args?.text;
    if (draftCommand && name.startsWith("composer_") && name !== "composer_open") return draftCommand(name);
    return name === "composer_open" ? view
      : name === "voice_support" || name === "voice_video" ? { available: false, reason: "" } : null;
  },
} });
const report = (value: unknown) =>
  (window as unknown as { webkit?: { messageHandlers: { result: { postMessage(value: string): void } } } })
    .webkit?.messageHandlers.result.postMessage(JSON.stringify(value));
const sleep = (ms: number) => new Promise(resolve => setTimeout(resolve, ms));

async function run() {
  applySkin(skin());
  if (!sendTransition && !attachments) document.documentElement.dataset.reduceMotion = "1";
  applyBatch({ ...emptyBatch(), computers: [{ computer: "", status: "live", attempt: 0 }], upserts: [{ computer: "", key, row },
    { computer: "", key: "run:check", row: { ...row, name: "claude/example/release-check", session_id: "11111111-2222-4333-8444-555555555555", conversation_id: "peer", run_id: "check" } }] });
  setSelectedKey(toSession("", key, row).key);
  const { loadMarkdown } = await import("../ui/sessions/markdown");
  if (tools) await (await import("../store/settings")).setSetting("workspace/activityDetailedOutput", true, { persist: false });
  await loadMarkdown();
  const { ActivityView, following } = await import("../ui/sessions/Activity");
  const { Composer } = await import("../ui/sessions/Composer");
  const { composer } = await import("../store/composer");
  if (attachments) {
    view.waiting_in_zerus = [{ request_id: "00000000-0000-4000-8000-000000000001", run_id: row.run_id!,
      conversation_id: row.conversation_id!, queued_at: 1793010000, state: "waiting", preview: "Queued before paste", attachments: [] }];
    setPreviewEvents(Array.from({ length: 96 }, (_, i) =>
      event(i + 1, i % 2 ? "AgentMessage" : "UserMessage", `Message ${i} ` + "A **draft** stays in the editor. ".repeat(i % 6 + 1))));
  }
  composer.apply(view);
  const root = document.getElementById("root")!;
  if (params.has("narrow")) root.style.width = "318px";
  render(() => <>
    <header class="preview-title">release-review</header>
    <div class="detail-tabs preview-tabs"><strong>Activity</strong><span class="muted">Terminal</span><span class="muted">Details</span></div>
    <section class="activity-wrap" style={{ "--col": "800px" }}>
      <ActivityView source={source}>
        <div class="cmp-col"><Composer /></div>
      </ActivityView>
    </section>
  </>, root);
  const end = performance.now() + 5000;
  while (root.querySelector(".act-scroll")?.getAttribute("aria-busy") !== "false" && performance.now() < end) await sleep(20);
  await sleep(120);
  if (attachments) {
    const smoke = await import("./activityAttachmentSmoke");
    draftCommand = smoke.draftPort(view);
    report(await smoke.checkAttachments(() => projections));
    return;
  }
  const column = root.querySelector(".act-scroll .act-col")!.getBoundingClientRect();
  const scroller = root.querySelector(".act-scroll")!;
  const users = [...scroller.querySelectorAll(".act-msg.k-user")];
  const user = users[0], agent = root.querySelector(".act-msg.k-agent")!;
  const failures: string[] = [];
  // Synthetic pointer events cannot start a native selection. Check the actual
  // text nodes' parents, including controls embedded in a message.
  const checkSelection = (selector: string, expected: "none" | "text") => {
    const node = root.querySelector(selector);
    const style = node && getComputedStyle(node);
    if (!style || (style.userSelect || style.getPropertyValue("-webkit-user-select")) !== expected)
      failures.push(`Expected user-select: ${expected} on ${selector}`);
  };
  for (const selector of [".preview-tabs strong", ".act-message-head b", ".act-time", ".act-copy",
    ".cmp-live-label", ".cmp-attachments", ".cmp-queue b", ".rec-label", ".cmp-send span"])
    checkSelection(selector, "none");
  for (const selector of [".k-user .act-body p", ".k-agent .act-body b", ".cmp-editor"])
    checkSelection(selector, "text");
  if (working) {
    checkSelection(".cmp-working-flower", "none");
    checkSelection(".cmp-elapsed", "none");
  }
  if (stress) checkSelection(".act-body .act-code", "text");
  const near = (a: number, b: number) => Math.abs(a - b) <= 1;
  const paintFrame = () => new Promise(resolve => requestAnimationFrame(() => setTimeout(resolve, 0)));
  const timeRight = column.right - 12;
  const probe = document.createElement("span");
  probe.hidden = true;
  root.append(probe);
  const themeColor = (token: string) => {
    probe.style.backgroundColor = `var(--z-color-${token})`;
    return getComputedStyle(probe).backgroundColor;
  };
  const tile = themeColor("tile"), bubbleColor = themeColor("bubble"), surface = themeColor("surface");
  probe.remove();
  if ([...users, agent].some(message => {
    const bounds = message.getBoundingClientRect();
    return !near(bounds.left, column.left) || !near(bounds.right, column.right)
      || getComputedStyle(message).backgroundColor !== (message === agent ? tile : bubbleColor);
  })) failures.push("Messages use full-width cards with the original colors");
  if (getComputedStyle(root).backgroundColor !== surface
    || [...root.querySelectorAll(".activity-wrap, .activity")].some(el => getComputedStyle(el).backgroundColor !== "rgba(0, 0, 0, 0)")
    || !root.querySelector('.act-msg.k-system[data-tone="peer"] .act-session-link')
    || getComputedStyle(root.querySelector(".act-msg.k-system")!).backgroundColor === tile)
    failures.push("The original surface and a separate, linked peer message are visible");
  if (cards && (!root.querySelector('.act-refusal') || !root.querySelector('.k-cleared')
    || !root.querySelector('[data-undelivered][data-delivery="waiting"]'))) failures.push("Activity signals are missing");
  const replyBody = agent.querySelector(".act-body")!;
  const body = replyBody.getBoundingClientRect();
  if (body.left <= column.left || !near(body.right, timeRight)) failures.push("Agent response uses the padded card");
  if (!replyBody.previousElementSibling?.matches("header.act-message-head")
    || agent.querySelector(".act-message-head > b")?.textContent !== "Agent")
    failures.push("The reply header names the agent");
  for (const message of [user, agent]) {
    const time = message.querySelector(".act-message-head > b + .act-time")?.getBoundingClientRect();
    const author = message.querySelector(".act-message-head > b")!.getBoundingClientRect();
    const button = message.querySelector<HTMLButtonElement>(".act-copy");
    const copy = button?.getBoundingClientRect();
    if (!time || !near(time.left, author.right + 8)) failures.push("The timestamp is next to the sender");
    if (!copy || !time || !near(copy.right, timeRight) || !near((copy.top + copy.bottom) / 2, (time.top + time.bottom) / 2))
      failures.push("Copy is in the top-right corner of the message card");
    if (button && matchMedia("(hover: hover)").matches && !message.matches(":hover") && getComputedStyle(button).opacity !== "0")
      failures.push("Copy is hidden until hover or keyboard focus");
  }
  const otherTimes = () => [...scroller.querySelectorAll(".act-time")].filter(el => !el.closest(".act-msg:is(.k-user, .k-agent)"));
  const timeFollowsLabel = (el: Element) => {
    const label = el.previousElementSibling;
    if (!label || label.matches(".grow, .act-copy")) return false;
    const time = el.getBoundingClientRect(), before = label.getBoundingClientRect();
    return time.top >= before.bottom || Math.abs(time.left - before.right) <= 12;
  };
  if (otherTimes().some(el => !timeFollowsLabel(el))) failures.push("Notices and tools keep time beside the label");
  for (const [message, original] of [[user, events[0].detail], [agent, events[1].detail]] as const) {
    message.querySelector<HTMLButtonElement>(".act-copy")?.click();
    await Promise.resolve();
    if (copiedText !== original) failures.push("Copy uses the original message text");
  }
  if (!user.querySelector("header + .act-body")) failures.push("User metadata belongs to the card");
  if (scroller.scrollWidth !== scroller.clientWidth) failures.push("Transcript has horizontal overflow");
  if (stress && [...root.querySelectorAll(".act-table-wrap, .act-code")].filter(el => el.scrollWidth > el.clientWidth).length < 2)
    failures.push("Wide Markdown does not own its horizontal scroll");
  const traces: Record<string, { top: number; painted: number; height: number; width: number; gap: number }[]> = {};
  if (params.has("editor")) {
    const field = root.querySelector<HTMLTextAreaElement>(".session-composer .cmp-editor")!;
    const grip = root.querySelector<HTMLElement>(".cmp-resize")!;
    const resize = (key: string) => grip.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true }));
    resize("Home");
    if (field.offsetHeight !== 144) failures.push("Default message height did not reset");
    resize("ArrowUp");
    if (field.offsetHeight !== 164) failures.push("Custom message height did not apply");
    resize("Home");
    field.focus();
    const css = getComputedStyle(field);
    if (parseFloat(css.borderBottomWidth) <= parseFloat(css.outlineWidth))
      failures.push("The caret can touch the focus ring when WebKit scrolls the padding away");
    const insert = (text: string) => document.execCommand("insertText", false, text);
    if (!insert("Check the last line after wrapping. ".repeat(48) + "\nFinal line")) failures.push("Message edit failed");
    await paintFrame();
    const tail = () => field.scrollHeight - field.clientHeight - field.scrollTop;
    if (field.scrollHeight <= field.clientHeight || tail() > 1 || field.selectionEnd !== field.textLength)
      failures.push("The last line of a long edit is outside the scrollport");
    field.setSelectionRange(3, 3);
    field.scrollTop = 0;
    insert("x");
    await paintFrame();
    if (field.scrollTop > 1 || field.selectionEnd !== 4) failures.push("Editing near the start jumped to the bottom");
    field.setSelectionRange(field.textLength, field.textLength);
    insert("\nAnother line");
    field.setSelectionRange(1, 1);
    field.scrollTop = 0;
    await paintFrame();
    if (field.scrollTop > 1) failures.push("A pending scroll overrode a newer caret position");
  }
  if (sendTransition) {
    const request = "00000000-0000-4000-8000-000000000001";
    const files = params.has("with-file") ? [{
      name: "overview.png", reference: "[Image #1]", mime: "image/png", bytes: 2048, request_id: request, index: 0,
    }] : [];
    const history = Array.from({ length: 96 }, (_, index) => event(index + 1, "AgentMessage",
      `Earlier reply ${index + 1}: ` + "The release checklist is up to date. ".repeat(index % 10 + 1),
      { message_id: `earlier-${index}`, at: 1793001000 + index }));
    setPreviewEvents([...history, ...events.map(row => ({ ...row, seq: row.seq! + history.length }))]);
    await sleep(250);
    const pending: LocalMessage = {
      id: request,
      text: "### Please check\n\n- Migration\n- Recovery\n\nSend the exact results.",
      status: "sending", attachments: files,
      run_id: row.run_id!, conversation_id: row.conversation_id!, submitted_at: 1793002600,
      error: "", uncertain: false, message_id: null, submitted_text: null, source: "zerus_claude_outbox", voice: null,
    };
    const outgoing = () => document.getElementById(`item-local-${pending.id}`)!;
    const watch = async (label: string, target: () => HTMLElement | null, sameHeight?: number) => {
      const frames: (typeof traces)[string] = [];
      traces[label] = frames;
      const until = performance.now() + 260;
      do {
        await paintFrame();
        const card = target();
        const bounds = card?.getBoundingClientRect();
        const layout = card?.closest(".act-virtual-row")?.getBoundingClientRect();
        if (bounds && layout) frames.push({ top: layout.top, painted: bounds.top, height: bounds.height, width: bounds.width,
          gap: scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight });
      } while (performance.now() < until);
      const last = frames.at(-1);
      if (!last || !near(last.painted, last.top) || !frames.every((frame, i) => near(frame.top, last.top)
        && near(frame.height, sameHeight ?? last.height) && near(frame.width, last.width) && Math.abs(frame.gap) <= 1
        && (sameHeight !== undefined ? near(frame.painted, last.top) : frame.painted >= last.top - 1
          && (!i || frame.painted <= frames[i - 1].painted + 1))))
        failures.push(`${label}: unstable layout, end pin or backwards motion`);
      if (sameHeight === undefined && last && !matchMedia("(prefers-reduced-motion: reduce)").matches
        && last.height + 10 < scroller.clientHeight && new Set(frames.map(f => Math.round(f.painted))).size < 3)
        failures.push(`${label}: the appended card snapped into place`);
      return last;
    };
    const waiting: WaitingMessage = {
      request_id: pending.id, run_id: pending.run_id, conversation_id: pending.conversation_id, queued_at: pending.submitted_at,
      state: "waiting", preview: pending.text, text: pending.text, attachments: files,
    };
    const nextDraft = { ...view, text_epoch: 2, text: "The next draft", offers_outbox: true };
    composer.apply({ ...nextDraft, rev: 2, waiting_in_zerus: [waiting] });
    const queued = await watch("Queued", outgoing);
    const original = outgoing();
    const meta = () => [original.querySelector("time"), original.querySelector(".act-stamp, .act-receipt"),
      original.querySelector(".act-copy"), original.querySelector(".act-body")];
    const slots = meta().map(node => ({ node, rect: node?.getBoundingClientRect() }));
    const verifySlots = () => meta().forEach((node, i) => {
      const was = slots[i], rect = node?.getBoundingClientRect();
      if (!was.rect || node !== was.node || !rect || !near(rect.left, was.rect.left) || !near(rect.top, was.rect.top))
        failures.push(`Delivery replaced or displaced slot ${i}`);
    });
    const send = root.querySelector<HTMLButtonElement>(".cmp-send")!;
    const sendAppearance = () => {
      const style = getComputedStyle(send), rect = send.getBoundingClientRect();
      return [style.opacity, style.backgroundColor, style.color, rect.x, rect.y, rect.width, rect.height].join("/");
    };
    const beforeReservation = sendAppearance();
    if (send.disabled) failures.push("Send accepts a draft while the earlier message is waiting");
    composer.apply({ ...nextDraft, rev: 3, waiting_in_zerus: [{ ...waiting, state: "reserved" }] });
    await watch("Checking delivery", outgoing, queued?.height);
    verifySlots();
    if (outgoing().querySelector(".act-stamp")?.textContent?.trim() !== "Checking delivery")
      failures.push("The reserved card shows the delivery check");
    if (!send.disabled || sendAppearance() !== beforeReservation)
      failures.push("Send stays in place and keeps its appearance during the reservation");
    composer.apply({ ...view, rev: 4, text_epoch: 3, local: [pending] });
    await watch("Sending", outgoing, queued?.height);
    verifySlots();
    const bubble = outgoing().querySelector(".act-body")!;
    const before = bubble.getBoundingClientRect();
    const date = outgoing().querySelector(".act-time")!.textContent;
    if (outgoing().querySelector(".act-stamp")?.textContent !== "Sending…") failures.push("Outgoing message shows the pending status");
    composer.apply({ ...view, rev: 5, local: [{ ...pending, status: "sent" }] });
    await watch("Sent", outgoing, queued?.height);
    const after = bubble.getBoundingClientRect();
    const stamp = outgoing().querySelector(".act-stamp");
    if (stamp?.textContent !== "Sent" || stamp.getAttribute("title") !== "Submitted to terminal"
      || outgoing().querySelector(".act-time")?.textContent !== date || outgoing().querySelector(".act-body") !== bubble
      || !near(before.width, after.width) || !near(before.height, after.height) || !near(before.top, after.top))
      failures.push("Changing the send status keeps the bubble and date in place");
    batch(() => {
      setPreviewEvents(previous => [...previous, event(history.length + 12, "UserPromptSubmit", pending.text, {
        source: "hgs_delivery", message_id: pending.id, run_id: pending.run_id, conversation_id: pending.conversation_id,
        at: pending.submitted_at, claude_queued_outbox: true, attachments: files,
      })]);
      composer.apply({ ...view, rev: 6, local: [] });
    });
    await watch("In history", outgoing, queued?.height);
    verifySlots();
    if (original !== outgoing() || outgoing().querySelector(".act-receipt")?.textContent !== "Sent"
      || (scroller.textContent?.match(/Send the exact results\./g) ?? []).length !== 1)
      failures.push("The history receipt updates the original card in place");
    setPreviewEvents(previous => [...previous, event(history.length + 13, "AgentMessage",
      "### Migration\n\nThe verification passed.\n\n- Saved drafts reopened.\n- Existing sessions kept running.", { at: pending.submitted_at + 20 })]);
    await watch("New reply", () => scroller.querySelector<HTMLElement>(".act-virtual-row:last-child > .act-msg.k-agent"));
    // Interrupt a live append with another one before the first settles.
    const shortReply = (seq: number) => setPreviewEvents(previous => [...previous,
      event(history.length + seq, "AgentMessage", "Update " + seq, { at: pending.submitted_at + seq + 10 })]);
    const moving = scroller.querySelector<HTMLElement>(".act-virtual-row:last-child > .act-msg.k-agent")!;
    shortReply(14);
    await paintFrame(); await paintFrame();
    // Freeze the intermediate frame. WebKit's compositor can advance the
    // old animation even during the synchronous layout of the new reply.
    const active = moving.getAnimations();
    for (const animation of active) animation.pause();
    await Promise.all(active.map(animation => animation.ready));
    const midway = moving.getBoundingClientRect().top;
    shortReply(15);
    await Promise.resolve();
    if (!near(moving.getBoundingClientRect().top, midway)) failures.push("Interrupted glide jumped to the first destination");
    await sleep(280);
    const { setSetting, restoreSettings } = await import("../store/settings");
    await setSetting("workspace/reduceMotion", true, { persist: false });
    shortReply(16);
    await paintFrame();
    if (scroller.querySelector(".act-virtual-row:last-child > .act-msg")?.getAnimations().length
      || Math.abs(scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight) > 1)
      failures.push("Reduced motion failed to settle the live append immediately");
    restoreSettings();
    const buttons = () => [...root.querySelectorAll<HTMLButtonElement>(".cmp-activity-controls button")];
    const controls = buttons();
    const latest = controls[3];
    const bounds = controls.map(button => button.getBoundingClientRect());
    const lastRow = scroller.querySelector(".act-virtual-row:last-child")!.getBoundingClientRect();
    const boundary = scroller.getBoundingClientRect().bottom;
    const grip = root.querySelector(".cmp-grip")!.getBoundingClientRect();
    const bar = root.querySelector(".cmp-status-row")!.getBoundingClientRect();
    const field = root.querySelector(".cmp-editor")!.getBoundingClientRect();
    if (!near(boundary - lastRow.bottom, 18)) failures.push("Missing space after the latest Activity row");
    if (!near(grip.top + grip.height / 2, boundary) || !near(bar.top - boundary, 2))
      failures.push("The resize grip must sit on the Activity boundary without adding a row");
    if (!near(field.top - bar.bottom, 4)) failures.push("Unexpected gap between status and editor");
    const checkNavigation = (disabled: boolean) => {
      const current = buttons();
      if (current.length !== 4 || latest.disabled !== disabled || controls.some((button, i) => {
        const rect = button.getBoundingClientRect();
        return button !== current[i] || rect.x !== bounds[i].x || rect.y !== bounds[i].y || !rect.width;
      })) failures.push("Scrolling must only change Latest availability, keeping all four Activity buttons in place");
    };
    checkNavigation(true);
    scroller.dispatchEvent(new WheelEvent("wheel", { bubbles: true, deltaY: -180 }));
    scroller.scrollBy({ top: -180, behavior: "instant" });
    await sleep(350);
    checkNavigation(false);
    const visible = [...scroller.querySelectorAll<HTMLElement>(".act-virtual-row")];
    const edge = scroller.getBoundingClientRect().top;
    const anchor = visible.find(item => item.getBoundingClientRect().bottom > edge);
    const position = anchor?.getBoundingClientRect().top;
    // Queue refreshes and edits introduce fresh request IDs without a send.
    for (const rev of [7, 8]) {
      const request_id = `00000000-0000-4000-8000-00000000000${rev}`;
      composer.apply({ ...nextDraft, rev, text_epoch: 3, waiting_in_zerus: [
        { ...waiting, request_id, text: rev === 7 ? "Waiting" : "Edited waiting message", attachments: [] },
      ] });
      await paintFrame(); await paintFrame();
      if (!anchor?.isConnected || position === undefined || !near(anchor.getBoundingClientRect().top, position) || following())
        failures.push("Changing the queue interrupted reading");
    }
    setPreviewEvents(previous => [...previous, event(history.length + 17, "AgentMessage", "A later reply while reading.",
      { at: pending.submitted_at + 120 })]);
    for (let frame = 0; frame < 10; frame++) {
      await paintFrame();
      if (!anchor?.isConnected || position === undefined || !near(anchor.getBoundingClientRect().top, position) || following()) {
        failures.push("A new reply must keep the reading position while Latest is released");
        break;
      }
    }
    checkNavigation(false);
    latest.click();
    await paintFrame(); await paintFrame();
    checkNavigation(true);
    if (!following()) failures.push("Latest did not resume following Activity");
  }
  if (tools) {
    const header = root.querySelector<HTMLButtonElement>(".act-tools-head")!;
    const before = header.getBoundingClientRect();
    if (touchTools) {
      header.dispatchEvent(new Event("touchstart", { bubbles: true }));
      header.dispatchEvent(new Event("touchend", { bubbles: true }));
    }
    header.click();
    if (touchTools) setPreviewEvents(previous => [...previous, event(12, "AgentMessage", "The release checklist is up to date.")]);
    await sleep(450);
    const after = header.getBoundingClientRect(), output = root.querySelector(".act-tool-events")?.getBoundingClientRect();
    if (header.getAttribute("aria-expanded") !== "true" || !output || output.top < after.bottom || Math.abs(after.top - before.top) > 1 || following())
      failures.push(`Tools did not expand below a stable heading (${before.top} → ${after.top})`);
    if (otherTimes().some(el => !timeFollowsLabel(el))) failures.push("Expanded tools keep time beside the label");
    checkSelection(".act-tools-head", "none");
    checkSelection(".act-tool-detail", "text");
    header.scrollIntoView({ block: "start", behavior: "instant" });
    await sleep(100);
  }
  report({ failures, traces });
}
void run().catch(error => report({ failures: [String(error)] }));
