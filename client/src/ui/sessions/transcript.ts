import type { ActivityEvent, ClaudeNativeInput, EventAttachment, LocalMessage, TerminalOutboxReceipt, Reply } from "../../types";
import { MAX_MESSAGE_ATTACHMENTS } from "../../attachmentLimits";
import { eventKey, inheritedEvent, opencodePromptId } from "../../store/activity";
import type { ActivityItem, InboxItem, LocalItem, MediaMessage, OutboxItem, RouteLine, ToolEvent, TranscriptItem, VoiceState } from "./types";
import type { RouteActivity } from "../../store/questionRouteActivity";
import { imageSize } from "./attachment-image";
import { toolMedia } from "./media";
import { messageTimeOf } from "../lib/dates";
import { tr, trNoop } from "../../i18n";
import { systemNotice } from "./notices";
import { ownMessageText, ownMessageTruncated, restoreOwnMessages } from "./full-own-text";
import { CODEX_QUEUE_RECEIPT, CODEX_QUEUE_SOURCE, mergeCodexQueueReceipts, type QueueReceiptEvent } from "./codex-queue-receipts";
import { earlierInputRefusal } from "./send-error";
import { advisorOutcomeLabel } from "./advisor-view";

// A Symbol cannot arrive from a provider's JSON. Only our own local send
// supplies these immutable-cache preview paths and oriented dimensions.
const LOCAL_FILES = Symbol("local attachment presentation");
// Likewise only the service's own route read supplies a route line, never a journal event.
const ROUTE = Symbol("question route line");
const TERMINAL_ACK = Symbol("known transport-only acknowledgement");
const CLAUDE_QUEUED_FILES = Symbol("guarded Claude queue attachment match");
type DisplayEvent = ActivityEvent & {
  [LOCAL_FILES]?: LocalMessage["attachments"]; [ROUTE]?: RouteLine; [TERMINAL_ACK]?: true; [CLAUDE_QUEUED_FILES]?: true;
};
const routeOf = (e: ActivityEvent) => (e as DisplayEvent)[ROUTE];

// Journal events as the Activity items of the approved design, after the
// rules of tray/src/ActivityView.cpp: messages by role, thinking, cleared
// sessions, notices (subagent reports, peer messages, background tasks),
// voice and video messages, and adjacent operational events collapsed into one
// tool group (at most 24, never across a message or an attention event).

/** Delivery labels, as in ActivityView.cpp (unknown states read "Delivery not confirmed"). */
export const VOICE_STATE_LABEL: Record<VoiceState, string> = {
  uploading: trNoop("Sending recording…"),
  queued: trNoop("Waiting for recognition"),
  transcribing: trNoop("Recognizing…"),
  ready: trNoop("Ready to deliver"),
  waiting_agent: trNoop("Waiting for agent"),
  delivering: trNoop("Delivering…"),
  submitted: trNoop("Accepted by native app"),
  failed: trNoop("Voice message failed"),
  cancelled: trNoop("Cancelled"),
  uncertain: trNoop("Delivery not confirmed"),
};

/** Tooltip detail: only Accepted explains what it does not confirm. */
export function voiceStateDetail(state: VoiceState): string {
  return state === "submitted"
    ? tr("The native app accepted the recognized text. Queue status, when present, is shown alongside this recording. This does not confirm model delivery, reading or completion.")
    : tr(VOICE_STATE_LABEL[state]);
}

/** States drawn with the warning glyph (VoicePlayerImage::deliveryIcon). */
export const voiceStateIssue = (state: VoiceState) => state === "failed" || state === "uncertain";

const EVENT_TITLE: Record<string, string> = {
  SessionStart: trNoop("Session started"), SessionEnd: trNoop("Session closed"),
  TurnStarted: trNoop("Turn started"), UserPromptQueued: trNoop("Message queued"),
  PreToolUse: trNoop("Tool started"), ToolProgress: trNoop("Tool running"), PostToolUse: trNoop("Tool finished"),
  PostToolUseFailure: trNoop("Tool failed"), PermissionRequest: trNoop("Approval requested"),
  PermissionResult: trNoop("Approval resolved"), Stop: trNoop("Response finished"),
  StopFailure: trNoop("Response failed"), Interrupt: trNoop("Turn interrupted"),
  PreCompact: trNoop("Compacting context"), PostCompact: trNoop("Context compacted"),
  CompactFailure: trNoop("Context compaction failed"), CompactCancelled: trNoop("Context compaction cancelled"),
  SubagentStart: trNoop("Subagent started"), SubagentStop: trNoop("Subagent finished"),
  TaskStarted: trNoop("Background task started"), Notification: trNoop("Agent notification"),
};
export const eventTitle = (type: string | undefined) => (type ? (type in EVENT_TITLE ? tr(EVENT_TITLE[type]) : type) : tr("Activity"));

/** "Oct 27 09:12" ("27 октября 09:12" in Russian), local time, as the design shows message times. */
export function timeText(at: number | undefined): string {
  if (!at || at <= 0) return "";
  return messageTimeOf(new Date(at * 1000));
}

type Role = "user" | "assistant" | "notice" | "";
const childEvent = (event: ActivityEvent): event is ActivityEvent & { agent_id: string } => !!event.agent_id && event.agent_id !== "main";

/** ActivityView.cpp messageRole: who wrote an event, if anyone. */
export function messageRole(e: ActivityEvent): Role {
  if (e.source === "zerus_task" && e.type === "TaskEntry") return e.task_role === "person" ? "user" : e.task_role === "agent" ? "assistant" : "";
  if (e.source === "hgs_voice" && e.voice && typeof e.voice === "object") return "user";
  if (childEvent(e) || (!e.detail && !(e.attachments?.length))) return "";
  if (e.origin === "task_notification" || e.origin === "subagent_report" || e.origin === "peer_message" || e.origin === "cache_keepalive") return "notice";
  switch (e.type) {
    case "UserPromptSubmit": case "UserPromptQueued": case "UserMessage": case "TurnStarted": case "QuestionAnswered": case "LocalMessage": return "user";
    case "Stop": case "AgentMessage": return "assistant";
  }
  return "";
}

/** Approvals and failures open their group and are never merged with others. */
const attention = (e: ActivityEvent) => e.type === "PermissionRequest" || e.type === "PostToolUseFailure" || e.type === "StopFailure" || e.type === "Interrupt";

const DETAIL_EVENTS = new Set([
  "AgentThinking", "PreToolUse", "ToolProgress", "PostToolUse", "PostToolUseFailure", "CommandExecution",
  "SessionStart", "SessionEnd", "PreCompact", "PostCompact", "SubagentStart", "SubagentStop", "TaskStarted",
]);

/** Claude's thinking that its terminal shows as the agent's own update (`thinkingDisplay: "updates"`). */
export const isThinkingUpdate = (e: ActivityEvent) => e.type === "AgentThinking"
  && e.source === "claude_transcript" && e.display === "updates" && !childEvent(e) && !!e.detail?.trim();

export const isDetailedActivityEvent = (e: ActivityEvent) =>
  (DETAIL_EVENTS.has(e.type ?? "") && !isThinkingUpdate(e)) || (e.type === "Stop" && !messageRole(e))
  // Kimi submits an empty hook before the turn that carries the actual input.
  || (e.type === "UserPromptSubmit" && !e.detail && !e.message_text && !e.tool && !e.attachments?.length
    && !e.question_replies?.length && !childEvent(e) && !e.origin && !e.source && !e.inherited_from);

const openCodeCompaction = (e: ActivityEvent) => e.source === "opencode_native"
  && (e.type === "PreCompact" || e.type === "PostCompact" || e.type === "CompactFailure" || e.type === "CompactCancelled");

/** A message's files as Qt's attachment cards show them (ActivityView.cpp:759-782). */
export function attachments(e: ActivityEvent): ActivityItem["attachments"] {
  const list = Array.isArray(e.attachments) ? e.attachments : [];
  if (!list.length) return undefined;
  return list.map((a, index) => {
    const text = (value: unknown) => (typeof value === "string" ? value : "");
    const name = text(a?.name), reference = text(a?.reference), mime = text(a?.mime);
    const bytes = typeof a?.bytes === "number" && Number.isFinite(a.bytes) ? a.bytes : 0;
    const local = (e as DisplayEvent)[LOCAL_FILES]?.[index];
    const own = !!local && local.name === name && local.mime === mime && local.bytes === bytes && local.reference === reference;
    const preview = own && typeof local.preview_path === "string" && /^cache\/[a-f0-9]{64}\/[^/\\]+$/u.test(local.preview_path) ? local.preview_path : undefined;
    return {
      name,
      caption: (reference ? `${reference} ` : "") + name,
      mime,
      meta: bytes > 0 ? `${Math.max(1, Math.ceil(bytes / 1024))} KiB` : "File",
      request_id: text(a?.request_id),
      index: typeof a?.index === "number" && Number.isInteger(a.index) ? a.index : -1,
      image: mime.startsWith("image/") && mime !== "image/svg+xml",
      ...(own ? { own: true, preview_path: preview, image_size: imageSize(local.image_size) } : {}),
    };
  });
}

interface AttachmentEcho {
  reference: string;
  kind: "Image" | "File";
  path: string;
}

/** The numbered terminal echoes produced by attachments::terminal_text. */
export function attachmentEchoes(text: string): AttachmentEcho[] {
  const pattern = /\[(Image|File) #([1-9][0-9]{0,8})\] ?\((Inspect the attached image at|Read the attached file at) ("(?:[^"\\]|\\.)*") ?\)/g;
  const echoes: AttachmentEcho[] = [];
  for (const found of text.matchAll(pattern)) {
    const kind = found[1] as AttachmentEcho["kind"];
    if ((kind === "Image") !== (found[3] === "Inspect the attached image at")) continue;
    try {
      const path = JSON.parse(found[4]);
      if (typeof path === "string") echoes.push({ reference: found[0].slice(0, found[0].indexOf("]") + 1), kind, path });
    } catch { /* A malformed path stays ordinary message text. */ }
  }
  return echoes;
}

function echoMatchesFiles(text: string, files: ActivityEvent["attachments"]): boolean {
  const echoes = attachmentEchoes(text);
  if (!files?.length || echoes.length !== files.length) return false;
  return echoes.every((echo, index) => {
    const file = files[index];
    const name = typeof file?.name === "string" ? file.name : "";
    const reference = typeof file?.reference === "string" ? file.reference : "";
    const mime = typeof file?.mime === "string" ? file.mime : "";
    const filename = `${String(index + 1).padStart(2, "0")}-${name.replace(/[^A-Za-z0-9._-]/g, "_").slice(0, 100)}`;
    const path = echo.path.replaceAll("\\", "/");
    return echo.reference === reference && (echo.kind === "Image") === mime.startsWith("image/")
      && /(?:^|\/)attachments\/message-[A-Za-z0-9]+\/[^/]+$/.test(path) && path.split("/").at(-1) === filename;
  });
}

function claudePromptMatch(event: ActivityEvent, request: string, prompt: unknown, run: unknown, conversation: unknown): boolean {
  return event.type === "UserPromptSubmit" && !event.agent_id && !event.origin && !event.inherited_from
    && (!event.turn_origin || event.turn_origin === "user")
    && !!request && event.claude_outbox_request_id === request
    && typeof prompt === "string" && !!prompt && event.claude_prompt_id === prompt
    && typeof run === "string" && !!run && event.run_id === run
    && typeof conversation === "string" && !!conversation && event.conversation_id === conversation;
}

function dshPromptMatch(event: ActivityEvent, request: string, message: unknown, conversation: unknown): boolean {
  return event.type === "UserPromptSubmit" && event.source === "dsh_native"
    && !event.agent_id && !event.origin && !event.inherited_from
    && !!request && event.dsh_request_id === request
    && typeof message === "string" && !!message && event.dsh_message_id === message
    && typeof conversation === "string" && !!conversation && event.conversation_id === conversation;
}

/** Files are addressed by the original request and native receipt index. */
export function receiptFiles(id: string, files: unknown): files is EventAttachment[] {
  return Array.isArray(files) && files.length <= MAX_MESSAGE_ATTACHMENTS && files.every((file, index) =>
    file && typeof file === "object" && file.request_id === id && file.index === index
    && typeof file.name === "string" && typeof file.mime === "string" && typeof file.reference === "string"
    && typeof file.bytes === "number" && Number.isFinite(file.bytes) && file.bytes >= 0);
}

function mergeCodexTerminalFiles(events: ActivityEvent[], receipt: ActivityEvent, request: string,
  conversation: unknown): boolean {
  if (typeof receipt.run_id !== "string" || !receipt.run_id || typeof receipt.conversation_id !== "string"
    || !receipt.conversation_id || receipt.conversation_id !== conversation
    || !receiptFiles(request, receipt.attachments) || eventAt(receipt) <= 0) return false;
  const sameScope = (event: ActivityEvent) =>
    event.run_id === receipt.run_id && event.conversation_id === receipt.conversation_id;
  const native = events.flatMap((event, index) =>
    sameScope(event) && codexTerminalReceiptId(event) === request
    && (event.attachment_request_id === undefined || event.attachment_request_id === request) ? [index] : []);
  const copy = events.findIndex(event => sameScope(event) && event.source === "hgs_delivery" && event.message_id === request);
  const files = { attachments: receipt.attachments, attachment_request_id: request };
  if (native.length === 1) {
    const index = native[0];
    events[index] = { ...events[index], ...files, detail: receipt.detail,
      message_text: receipt.detail, message_text_truncated: false };
    if (copy >= 0) events.splice(copy, 1);
  } else if (copy >= 0) {
    events[copy] = { ...events[copy], ...receipt, ...files };
  } else {
    // Without the hook's exact request binding the receipt is its own row.
    const next = events.findIndex(event => eventAt(event) > eventAt(receipt));
    events.splice(next < 0 ? events.length : next, 0, { ...receipt, ...files });
  }
  return true;
}

function withReceiptFiles(event: ActivityEvent, receipt: ActivityEvent): DisplayEvent {
  const text = typeof receipt.detail === "string" ? receipt.detail : "";
  return {
    ...event, detail: text, message_text: text, message_text_truncated: false,
    attachments: receipt.attachments, attachment_echo: receipt.submitted_text,
    attachment_request_id: receipt.message_id, attachment_submitted_text: receipt.submitted_text,
  };
}

/**
 * Reconciles a native numbered prompt echo with its one exact delivery receipt.
 * Public receipt metadata supplies the request and index; an echoed host path
 * is never used to read a file. Unknown or ambiguous echoes stay untouched.
 */
export function mergeAttachmentMessages(given: readonly ActivityEvent[], summary?: Record<string, unknown>,
  pending?: ReadonlySet<string>, originals?: ReadonlySet<string>): readonly ActivityEvent[] {
  const receipts = Array.isArray(summary?.attachment_messages) ? summary.attachment_messages as ActivityEvent[] : [];
  if (!receipts.length) return given;
  const events = [...given];
  const valid = receipts.filter(receipt => receipt.source === "hgs_delivery" && receipt.claude_terminal !== true
    && receipt.codex_outbox !== true && receipt.attachments?.length
    && (receipt.codex_terminal === true || (typeof receipt.submitted_text === "string" && receipt.submitted_text.trim()
      && (receipt.claude_outbox === true || receipt.dsh_outbox === true
        || echoMatchesFiles(receipt.submitted_text, receipt.attachments)))));
  const own = (event: ActivityEvent) => event.source !== "hgs_voice" && !childEvent(event) && !event.origin
    && (!event.turn_origin || event.turn_origin === "user") && !event.inherited_from && PROMPTS.has(event.type ?? "");
  const requests = (event: ActivityEvent): string[] => [...new Set([
    event.attachment_request_id, ...(event.source === "hgs_delivery" ? [event.message_id] : []),
    ...(opencodePromptId(event) ? [event.request_id] : []),
    ...(event.attachments ?? []).map(file => file.request_id),
  ].filter((id): id is string => typeof id === "string" && !!id))];
  let changed = false;
  for (const receipt of valid) {
    const request = typeof receipt.message_id === "string" ? receipt.message_id : "";
    if (!request || receipts.filter(other => other.message_id === request).length !== 1) continue;
    if (receipt.codex_terminal === true) {
      if (mergeCodexTerminalFiles(events, receipt, request, summary?.conversation_id)) changed = true;
      continue;
    }
    const submitted = String(receipt.submitted_text).trim();
    const nativeReceipt = receipt.claude_outbox === true || receipt.dsh_outbox === true;
    if (nativeReceipt && (!receiptFiles(request, receipt.attachments)
      || receipt.attachments.some(file => file.reference !== "" && !/^\[(Image|File) #[1-9][0-9]{0,8}\]$/.test(file.reference ?? "")))) continue;
    if (!nativeReceipt && !originals?.has(request) && receipts.filter(other => typeof other.submitted_text === "string"
      && other.submitted_text.trim() === submitted).length !== 1) continue;
    // Every already bound row reserves its request, including complete rows,
    // local cards and rows that are no longer eligible for body replacement.
    const owners = events.flatMap((event, index) => requests(event).includes(request)
      || (originals?.has(request) && outboxReceiptId(event) === request
        && exactOutboxScope(event, { run_id: String(summary?.run_id ?? ""),
          conversation_id: String(summary?.conversation_id ?? "") }, summary)) ? [index] : []);
    if (receipt.claude_outbox === true && receipt.claude_queued_outbox === true) {
      if (receipt.claude_prompt_id || !receipt.run_id || !receipt.conversation_id || eventAt(receipt) <= 0
        || receipt.run_id !== summary?.run_id || receipt.conversation_id !== summary?.conversation_id) continue;
      // Claude may reuse its active prompt ID when accepting a queued send.
      // The guarded hook's exact request, run and conversation identify it.
      const native = events.flatMap((event, index) => (!event.source || event.source === "journal")
        && claudePromptMatch(event, request, event.claude_prompt_id, receipt.run_id, receipt.conversation_id)
        ? [index] : []);
      const copies = owners.filter(index => {
        const event = events[index];
        return event.source === "hgs_delivery" && event.message_id === request
          && event.run_id === receipt.run_id && event.conversation_id === receipt.conversation_id;
      });
      const index = native[0];
      if (native.length === 1 && copies.length <= 1 && requests(events[index]).every(id => id === request)
        && owners.every(owner => owner === index || copies.includes(owner) || events[owner].type === "LocalMessage")) {
        events[index] = { ...withReceiptFiles(events[index], receipt), [CLAUDE_QUEUED_FILES]: true } as DisplayEvent;
        if (copies.length) events.splice(copies[0], 1);
        changed = true;
      } else if (!copies.length && !pending?.has(request)
        && !owners.some(owner => events[owner].type === "LocalMessage")
        && (!owners.length || !originals?.has(request))) {
        const next = events.findIndex(event => eventAt(event) > eventAt(receipt));
        events.splice(next < 0 ? events.length : next, 0,
          { ...receipt, attachment_request_id: request, activity_display_key: `claude-queued-${request}` });
        changed = true;
      }
      continue;
    }
    if (owners.length > 1) continue;
    const nativeMatch = (event: ActivityEvent) => receipt.dsh_outbox === true
      ? dshPromptMatch(event, request, receipt.dsh_message_id, receipt.conversation_id)
      : claudePromptMatch(event, request, receipt.claude_prompt_id, receipt.run_id, receipt.conversation_id);
    const exact = nativeReceipt
      ? events.flatMap((event, index) => nativeMatch(event) && requests(event).every(id => id === request) ? [index] : [])
      : owners.length || originals?.has(request) ? owners : events.flatMap((event, index) => own(event) && !opencodePromptId(event)
        && !codexTerminalReceiptId(event)
        && !ownMessageTruncated(event) && !requests(event).length && !event.attachments?.length
        && ownMessageText(event).trim() === submitted ? [index] : []);
    if (exact.length !== 1 || !own(events[exact[0]])) continue;
    const index = exact[0];
    events[index] = withReceiptFiles(events[index], receipt);
    changed = true;
  }
  return changed ? events : given;
}

function media(e: ActivityEvent, id: string): MediaMessage {
  const voice = (e.voice ?? {}) as Record<string, unknown>;
  const audio = (voice.audio ?? {}) as Record<string, unknown>;
  const video = (voice.video ?? undefined) as Record<string, unknown> | undefined;
  const state = String(voice.state ?? "uncertain") as VoiceState;
  const waveform = Array.isArray(audio.waveform) ? (audio.waveform as unknown[]).map((v) => Math.max(0, Math.min(255, Number(v) || 0))) : [];
  const file = video && Object.keys(video).length ? video : audio;
  const index = Number(file.index);
  const message = typeof e.message_id === "string" && e.message_id || (typeof voice.id === "string" ? voice.id : "");
  return {
    id, kind: "media", media: video && Object.keys(video).length ? "video" : "voice", at: timeText(e.at),
    state: state in VOICE_STATE_LABEL ? state : "uncertain",
    durationMs: Math.max(0, Number(audio.duration_ms) || 0),
    waveform: waveform.length === 64 ? waveform : [],
    posterMessageId: video?.poster_available === true && message ? message : undefined,
    file: typeof audio.request_id === "string" && !!audio.request_id && typeof file.request_id === "string" && !!file.request_id
      && typeof file.index === "number" && Number.isSafeInteger(index) && index >= 0 ? { request_id: file.request_id, index } : undefined,
    transcript: typeof voice.transcript === "string" && voice.transcript ? voice.transcript : undefined,
    error: typeof voice.error === "string" && voice.error ? voice.error : undefined,
  };
}

const GROUP_LIMIT = 24;
const PREVIEW = 110;
/** At most this much of an output is read for its preview, whatever its whitespace (zerus-1nsc6). */
export const TOOL_PREVIEW_SCAN = 8_192;
const SPACE = /\s/;
/**
 * The text's whitespace runs as single spaces, trimmed and cut to 110
 * characters: read only as far as the preview shows and never past its first
 * TOOL_PREVIEW_SCAN characters, so a multi-megabyte output costs no more than
 * a short one (zerus-5wmh.13.8.1). A preview that stopped at that bound with
 * more text left ends with "…".
 */
export function toolPreview(text: string | undefined): string {
  const source = text ?? "";
  const end = Math.min(source.length, TOOL_PREVIEW_SCAN);
  let flat = "", space = false, i = 0;
  for (; i < end && flat.length <= PREVIEW; i++) {
    const c = source[i];
    if (SPACE.test(c)) { space = flat.length > 0; continue; }
    if (space) { flat += " "; space = false; }
    flat += c;
  }
  if (flat.length > PREVIEW || (i === TOOL_PREVIEW_SCAN && source.length > TOOL_PREVIEW_SCAN)) {
    return `${flat.slice(0, PREVIEW - 1)}…`;
  }
  return flat;
}
const preview = toolPreview;

/** One reader per event: rebuilding the transcript leaves an unchanged event's row unchanged. */
const outputs = new WeakMap<ActivityEvent, () => string>();
function outputOf(e: ActivityEvent): () => string {
  let read = outputs.get(e);
  if (!read) { read = () => e.detail ?? ""; outputs.set(e, read); }
  return read;
}

/** An operational event as an expanded tool row shows it; its output stays in the event. */
function toolEvent(e: ActivityEvent): ToolEvent {
  const process = typeof e.process_id === "string" && e.process_id ? e.process_id : undefined;
  const tool = e.tool?.toLowerCase();
  const icon = tool === "read" || tool === "read_file" || tool === "view_image" ? "eye"
    : tool === "edit" || tool === "write" || tool === "apply_patch" ? "pencil"
    : tool === "bash" || tool === "exec_command" || e.type === "CommandExecution" ? "terminal" : "settings";
  return {
    label: `${eventTitle(e.type)}${e.tool ? ` / ${e.tool}` : ""}${childEvent(e) ? tr(" (subagent %1)", e.agent_id) : ""}`,
    icon, at: timeText(e.at), size: (e.detail ?? "").length, process, detail: outputOf(e),
  };
}

/**
 * The request and reply the summary recorded, when the timeline has no events
 * (a journal that kept nothing of this conversation). As in Qt, they are shown
 * as preceding context, never as new messages.
 */
function recordedContext(summary: Record<string, unknown> | undefined): TranscriptItem[] {
  const prompt = typeof summary?.prompt === "string" ? summary.prompt.trim() : "";
  const answer = typeof summary?.last_message === "string" ? summary.last_message.trim() : "";
  if (!prompt && !answer) return [];
  const items: TranscriptItem[] = [{ id: "context", kind: "context", at: "", body: tr("Recorded context — outside the available timeline") }];
  // A recorded prompt that holds Codex replies reads as one (Rust's prompt_replies).
  const replies = Array.isArray(summary?.prompt_replies) && summary.prompt_replies.length ? summary.prompt_replies as Reply[] : undefined;
  if (prompt) items.push({ id: "prompt-snapshot", kind: "user", at: "", label: replies ? tr("You (recorded answer)") : tr("You (recorded request)"), body: prompt, replies });
  if (answer) items.push({ id: "answer-snapshot", kind: "agent", at: "", label: tr("Agent (recorded response)"), body: answer });
  return items;
}

// ---------------------------------------------------------------------------
// Local message rows (Qt's m_localMessages): what this app sent until the
// agent's own history shows it, and what failed (ActivityView.cpp:665-720,
// 1053-1068).

const PROMPTS = new Set(["UserPromptSubmit", "UserPromptQueued", "TurnStarted"]);
const OUTBOX_SOURCE = "zerus_outbox";
const LOCAL_STAMP: Record<LocalMessage["status"], string> = { sending: trNoop("Sending…"), error: trNoop("Not sent"), sent: trNoop("Sent") };
const TERMINAL_SUBMITTED = trNoop("Submitted to terminal");
const OPENCODE_SOURCE = "opencode_native";
const CLAUDE_OUTBOX_SOURCE = "zerus_claude_outbox";
const DSH_OUTBOX_SOURCE = "zerus_dsh_outbox";
const OPENCODE_SUBMITTED = trNoop("Submitted to OpenCode");
const agyOffer = (event: ActivityEvent) => event.source === "agy_acp" && event.type === "UserPromptSubmit";
const agyRequest = (event: ActivityEvent) => typeof event.request_id === "string" && event.request_id
  ? JSON.stringify([event.run_id, event.conversation_id, event.request_id]) : "";

/** Older workers recorded only the offer. An exact native reply supplies proof for that request. */
function agyDelivery(events: readonly ActivityEvent[]): readonly ActivityEvent[] {
  if (!events.some(agyOffer)) return events;
  const replies = new Set(events.filter(e => e.source === "agy_acp" && e.type === "AgentMessage").map(agyRequest));
  return events.map(event => {
    if (!agyOffer(event) || event.delivery_state !== undefined) return event;
    const request = agyRequest(event);
    return { ...event, delivery_state: request && replies.has(request) ? "submitted" : "unconfirmed" };
  });
}
/** How far a sent row's own prompt event may be from it, in seconds (ActivityView.cpp:684). */
const NEAREST = 10;

/** The text the agent received (the receipt's, else the row's), trimmed. */
const submittedOf = (row: LocalMessage) => (row.submitted_text ?? row.text).trim();

/**
 * Whether a local row's file can be opened: it has its receipt's request or
 * its cached copy (Qt's rule, ActivityView.cpp:765). Activity's journal cards
 * read a file by its request only (attachment-card.ts `cardTarget`).
 */
export const localFileAvailable = (file: Record<string, unknown>) =>
  (typeof file.request_id === "string" && file.request_id !== "") || (typeof file.local_path === "string" && file.local_path !== "");

/** A failed or pending row's stamp, error line and buttons (ActivityView.cpp:1053-1068). */
export function localItem(row: LocalMessage, summary?: Record<string, unknown>): LocalItem {
  const failed = row.status === "error";
  const actions: LocalItem["actions"] = [];
  if (failed && row.id) {
    // Uncertain delivery can be checked here. Allow retry stays in the composer.
    if (!row.uncertain) actions.push("retry");
    if (row.uncertain || earlierInputRefusal(row.error)) actions.push("inspect");
    actions.push("delete");
  }
  return {
    id: row.id,
    stamp: failed && row.uncertain ? tr("Delivery not confirmed")
      : tr(row.status === "sent" && row.source === OPENCODE_SOURCE ? OPENCODE_SUBMITTED : LOCAL_STAMP[row.status] ?? LOCAL_STAMP.sent),
    sent: row.status === "sent" && row.source !== OPENCODE_SOURCE,
    ...(row.status === "sent" && (row.source == null || row.source === "zerus_terminal_status" || row.source === OUTBOX_SOURCE)
      ? row.codex_task_queue_id
        ? { transport: "codex-queue", stampHint: tr("Accepted into the Codex queue") }
        : { transport: "terminal", stampHint: tr(TERMINAL_SUBMITTED) }
      : {}),
    error: failed ? row.error : "",
    uncertain: failed && row.uncertain,
    actions,
    inspectLabel: summary?.backend === "agy" ? tr("Check Activity")
      : summary?.native_ui_available === true ? tr("Check native UI") : tr("Check Terminal"),
    terminalTarget: row.source === "zerus_terminal_status" ? { run: row.run_id, conversation: row.conversation_id } : undefined,
    available: row.attachments.map(localFileAvailable),
  };
}

/** A local row as a timeline event (Qt's `type: LocalMessage`). */
function localEvent(row: LocalMessage): DisplayEvent {
  return {
    type: "LocalMessage", detail: row.text, at: row.submitted_at, attachments: row.attachments as ActivityEvent["attachments"],
    source: row.source ?? undefined, voice: row.voice ?? undefined, message_id: row.message_id ?? undefined, local: row,
    [LOCAL_FILES]: row.attachments,
  };
}

/**
 * The events with the session's local rows merged in (ActivityView.cpp:665-720).
 * A voice row the journal already holds is left out. A sent row takes over its
 * own prompt event, which then shows its text and files: the one event with
 * exactly its text when it has files and no other sent row competes, else the
 * nearest prompt within 10 s that starts like it. Every other row is placed by
 * its time, after the events of the same time.
 */
export function mergeLocal(events: readonly ActivityEvent[], local: readonly LocalMessage[], bindingOnly: readonly LocalMessage[] = [],
  exactOnly = false, directClaudeRequests?: ReadonlySet<string>): ActivityEvent[] {
  const source = events.slice();
  const appended: ActivityEvent[] = [];
  const claimed = new Set<number>();
  const candidates = [...local, ...bindingOnly];
  for (const row of candidates) {
    if (row.source === CODEX_QUEUE_SOURCE) continue;
    const append = local.includes(row);
    if (row.source === "hgs_voice") {
      if (append && !source.some((e) => e.source === "hgs_voice" && e.message_id === row.message_id)) appended.push(localEvent(row));
      continue;
    }
    // Direct Claude proof is resolved from the current displayed frame.
    if (row.claude_native_input || directClaudeRequests?.has(row.id)) {
      if (append) appended.push(localEvent(row));
      continue;
    }
    const submitted = submittedOf(row);
    const sent = row.status !== "error";
    const fifo = row.source === OUTBOX_SOURCE;
    let match = -1;
    const exact: number[] = [];
    const eligible = (e: ActivityEvent, i: number) => !claimed.has(i) && !childEvent(e) && e.source !== "hgs_voice" && PROMPTS.has(e.type ?? "")
      && (!e.activity_display_key || e.activity_display_key === `local-${row.id}`);
    const agy = row.id && (row.status !== "error" || row.uncertain)
      ? source.findIndex((e, i) => agyOffer(e) && eligible(e, i) && e.request_id === row.id
        && (e.run_id === undefined || e.run_id === row.run_id)
        && (e.conversation_id === undefined || e.conversation_id === row.conversation_id)) : -1;
    if (agy >= 0) {
      const offer = source[agy];
      const submitted = offer.delivery_state === "submitted" || row.status === "sent";
      source[agy] = {
        ...offer, ...(submitted ? { detail: row.text, message_text: row.text, message_text_truncated: false, delivery_state: "submitted" }
          : localEvent(row)),
        activity_journal_key: eventKey(offer), activity_display_key: `local-${row.id}`,
      };
      claimed.add(agy);
      continue;
    }
    if (sent && row.source === OPENCODE_SOURCE) {
      match = source.findIndex((e, i) => {
        const native = opencodePromptId(e);
        return !!native && eligible(e, i)
          && (e.run_id === undefined || e.run_id === row.run_id)
          && (e.conversation_id === undefined || e.conversation_id === row.conversation_id)
          && (e.request_id === undefined || e.request_id === row.id)
          && (row.message_id && row.message_id !== row.id ? row.message_id === native : e.request_id === row.id);
      });
    }
    if (sent && row.source === CLAUDE_OUTBOX_SOURCE) {
      const matches = source.flatMap((e, i) => eligible(e, i)
        && (claudePromptMatch(e, row.id, row.message_id, row.run_id, row.conversation_id)
          || (row.status === "sent" && (e as DisplayEvent)[CLAUDE_QUEUED_FILES]
            && claudePromptMatch(e, row.id, e.claude_prompt_id, row.run_id, row.conversation_id))) ? [i] : []);
      if (matches.length === 1) match = matches[0];
    }
    if (sent && row.source === DSH_OUTBOX_SOURCE) {
      const matches = source.flatMap((e, i) => eligible(e, i) && e.run_id === row.run_id
        && dshPromptMatch(e, row.id, row.message_id, row.conversation_id) ? [i] : []);
      if (matches.length === 1) match = matches[0];
    }
    const ordinary = (e: ActivityEvent, i: number) => row.source !== OPENCODE_SOURCE
      && row.source !== CLAUDE_OUTBOX_SOURCE && row.source !== DSH_OUTBOX_SOURCE && e.source !== OPENCODE_SOURCE && eligible(e, i) && !agyOffer(e);
    if (sent && fifo) match = source.findIndex((e, i) => ordinary(e, i)
      && outboxReceiptId(e) === row.id && exactOutboxScope(e, row));
    if (sent && !fifo && match < 0) match = source.findIndex((e, i) => ordinary(e, i) && e.activity_display_key === `local-${row.id}`);
    if (!exactOnly && sent && !fifo && match < 0) match = source.findIndex((e, i) => ordinary(e, i)
      && !!(e.message_id || e.attachment_request_id) && [row.id, row.message_id].some(id => !!id && (e.message_id === id || e.attachment_request_id === id)));
    if (!exactOnly && sent && !fifo && match < 0 && row.attachments.length) {
      source.forEach((e, i) => {
        if (ordinary(e, i) && !ownMessageTruncated(e) && !e.attachments?.length
          && submitted && ownMessageText(e).trim() === submitted) exact.push(i);
      });
      const competing = candidates.filter((other) => other.status !== "error" && other.attachments.length && submittedOf(other) === submitted).length;
      // Qt also remembers which of several exact events a row was bound to; with one it is that one.
      if (competing === 1 && exact.length === 1) match = exact[0];
    }
    if (!exactOnly && sent && !fifo && match < 0 && !exact.length) {
      const full = source.flatMap((e, i) => ordinary(e, i) && !ownMessageTruncated(e) && !e.attachments?.length
        && !e.message_id && !e.attachment_request_id && submitted && ownMessageText(e).trim() === submitted
        && Math.abs((e.at ?? NaN) - row.submitted_at) <= NEAREST ? [i] : []);
      if (full.length === 1) match = full[0];
    }
    if (match >= 0) {
      claimed.add(match);
      source[match] = {
        ...source[match], activity_journal_key: eventKey(source[match]), activity_key: `local-${row.id}`, activity_display_key: `local-${row.id}`, detail: row.text,
        message_text: row.text, message_text_truncated: false,
        attachments: source[match].attachments?.length ? source[match].attachments : row.attachments as ActivityEvent["attachments"], attachment_submitted_text: row.submitted_text,
        [LOCAL_FILES]: row.attachments,
      } as DisplayEvent;
      continue;
    }
    if (append) appended.push(localEvent(row));
  }
  // A native echo may precede both the CLI acknowledgement and its durable
  // receipt. Keep the client's row visible through that short gap; do not
  // invent an identity binding from text. Equal-text sends remain separate.
  const visible = exactOnly ? source : source.filter((event, index) => claimed.has(index) || !candidates.some((row) => {
    if (row.source === OUTBOX_SOURCE || row.source === OPENCODE_SOURCE
      || row.source === CLAUDE_OUTBOX_SOURCE || row.source === DSH_OUTBOX_SOURCE
      || event.source === OPENCODE_SOURCE
      || row.status === "error" || !row.attachments.length || !PROMPTS.has(event.type ?? "") || childEvent(event)
      || event.attachments?.length || Math.abs((event.at ?? NaN) - row.submitted_at) > NEAREST) return false;
    const raw = event.detail ?? "";
    if (!echoMatchesFiles(raw, row.attachments as ActivityEvent["attachments"])) return false;
    const canonical = raw.replace(/\[(Image|File) #([1-9][0-9]{0,8})\] ?\((?:Inspect the attached image at|Read the attached file at) (?:"(?:[^"\\]|\\.)*") ?\)/g, "[$1 #$2]");
    return canonical.trim() === row.text.trim();
  }));
  if (!appended.length) return visible;
  // Placed by time, after the events of the same time (Qt's stable sort by `at`).
  const placed = appended.map((e, i) => ({ e, i })).sort((a, b) => (a.e.at ?? 0) - (b.e.at ?? 0) || a.i - b.i).map((p) => p.e);
  const merged: ActivityEvent[] = [];
  let next = 0;
  for (const e of visible) {
    const at = typeof e.at === "number" ? e.at : 0;
    while (next < placed.length && at > 0 && (placed[next].at ?? 0) < at) merged.push(placed[next++]);
    merged.push(e);
  }
  while (next < placed.length) merged.push(placed[next++]);
  return merged;
}

const PROVIDER_SOURCES = new Set(["codex_transcript", "claude_transcript", "kimi_wire", "qwen_transcript", "agy_transcript", "cursor_acp"]);
const MESSAGE_TYPES = new Set(["SessionCleared", "UserPromptSubmit", "UserPromptQueued", "UserMessage", "TurnStarted", "QuestionAnswered", "AgentMessage", "Stop"]);

/** The inspection keeps up to 100 main journal messages independently of its
 * tool-event tail. Merge that bounded window for display only; tool cursors and
 * older-page requests continue to use the source's original journal events. */
export function mergeMessages(given: readonly ActivityEvent[], summary?: Record<string, unknown>): readonly ActivityEvent[] {
  const recent = Array.isArray(summary?.message_events) ? summary.message_events.slice(-100) : [];
  const earlier = Array.isArray(summary?.inherited_history) ? summary.inherited_history as ActivityEvent[] : [];
  if (!recent.length && !earlier.length) return given;
  const events = [...given];
  const known = new Map(given.map((event, index) => [eventKey(event), index]));
  let changed = false;
  const merge = (message: ActivityEvent) => {
    if (!MESSAGE_TYPES.has(message.type ?? "") || childEvent(message)) return;
    const key = eventKey(message);
    const prior = known.get(key);
    if (prior === undefined) {
      known.set(key, events.length);
      events.push(message);
      changed = true;
    } else if (message.inherited_from && message.inherited_from === events[prior].inherited_from
      && message.type === "Stop" && events[prior].type === "Stop"
      && (message.detail?.length ?? 0) > (events[prior].detail?.length ?? 0)) {
      // The exact journal row can also arrive as a shorter Watch excerpt.
      // The inherited native join carries its fuller display body.
      events[prior] = { ...events[prior], detail: message.detail };
      changed = true;
    }
  };
  for (const value of recent) {
    if (!value || typeof value !== "object") continue;
    const message = value as ActivityEvent;
    if (typeof message.seq === "number" && Number.isSafeInteger(message.seq) && message.seq > 0) merge(message);
  }
  for (const message of earlier) if (message?.inherited_from) merge(message);
  if (!changed) return given;
  if (events.every(event => typeof event.seq === "number" && event.seq > 0)) events.sort((a, b) => a.seq! - b.seq!);
  else if (events.every(event => typeof event.at === "number" && Number.isFinite(event.at) && event.at > 0)) events.sort((a, b) => a.at! - b.at!);
  return events;
}
const isExcerpt = (excerpt: string, full: string) => {
  const prefix = excerpt.endsWith("…") ? excerpt.slice(0, -1) : excerpt;
  return !!prefix && full.startsWith(prefix);
};

const eventAt = (e: ActivityEvent) => {
  const value = e.at;
  return typeof value === "number" && Number.isFinite(value) ? value : 0;
};

const NEARBY_STOP_SECONDS = 2;
// Claude Code can run its Stop hook tens of seconds after it writes the final
// reply (13 s seen while a background job ran), which showed the answer twice.
// The turn checks below keep the match exact.
const DELAYED_CLAUDE_STOP_SECONDS = 60;
type ClaudeReply = { event: ActivityEvent; insertedAt?: number };
const CLAUDE_TURN_BOUNDARIES = new Set([
  "SessionStart", "SessionEnd", "SessionCleared", "UserPromptQueued", "UserMessage", "TurnStarted",
  "QuestionAnswered", "AgentMessage", "StopFailure", "Interrupt",
]);
const ordinaryTurn = (e: ActivityEvent) =>
  !e.inherited_from && !e.origin && (!e.turn_origin || e.turn_origin === "user");
const completeBody = (e: ActivityEvent) =>
  !!e.detail?.trim() && !e.detail.trimEnd().endsWith("…") && e.message_text_truncated !== true;

// Only suppress progress, never a reply. The two blocks can share a native
// row, or the final answer can arrive separately as a journal Stop. In the
// latter case require adjacent, complete copies in one visible ordinary turn.
function updateRepeatedByReply(update: ActivityEvent, next: ActivityEvent | undefined, prompt?: ActivityEvent): boolean {
  if (!next || childEvent(next) || !ordinaryTurn(update) || !ordinaryTurn(next)
    || !completeBody(update) || !completeBody(next) || update.detail?.trim() !== next.detail?.trim()
    || (next.message_phase !== undefined && next.message_phase !== "final" && next.message_phase !== "final_answer")
    || (update.run_id && next.run_id && update.run_id !== next.run_id)
    || (update.conversation_id && next.conversation_id && update.conversation_id !== next.conversation_id)) return false;
  if (next.type === "AgentMessage" && next.source === "claude_transcript") {
    if (next.message_id && update.message_id === next.message_id + ":thinking") return true;
  } else if (next.type !== "Stop" || !next.run_id || (next.source && next.source !== "claude_transcript")) return false;
  if (typeof prompt?.run_id !== "string" || !prompt.run_id || (next.run_id !== undefined && prompt.run_id !== next.run_id)
    || (update.run_id !== undefined && prompt.run_id !== update.run_id)) return false;
  const start = eventAt(prompt), at = eventAt(update), end = eventAt(next);
  return start > 0 && start < at && at <= end && end - at <= DELAYED_CLAUDE_STOP_SECONDS;
}

// Check raw turn boundaries before the view hides or groups tool events.
function withoutRepeatedUpdates(events: readonly ActivityEvent[]): readonly ActivityEvent[] {
  if (!events.some(isThinkingUpdate)) return events;
  let prompt: ActivityEvent | undefined;
  return events.filter((event, index) => {
    if (event.type === "UserPromptSubmit") prompt = !childEvent(event) && ordinaryTurn(event) ? event : undefined;
    else if (event.type === "Stop" || event.type === "LocalMessage" || CLAUDE_TURN_BOUNDARIES.has(event.type ?? "")) prompt = undefined;
    return !isThinkingUpdate(event) || !updateRepeatedByReply(event, events[index + 1], prompt);
  });
}

// A Claude Stop is timed on journal arrival. Allow a brief delay only with a
// visible same-run prompt and a unique, complete final reply in that turn.
function delayedClaudeCopies(
  events: readonly ActivityEvent[], journalLength: number, replies: readonly ClaudeReply[], matchedStops: ReadonlySet<number>,
): Set<number> {
  const copies = new Set<number>();
  const pendingBodies = new Set(replies.filter(row => row.insertedAt !== undefined && completeBody(row.event)).map(row => row.event.detail));
  if (!pendingBodies.size || replies.some(row => eventAt(row.event) <= 0)) return copies;
  const conflicts = new Set<number>();
  let prompt: ActivityEvent | undefined;
  for (let i = 0; i < journalLength; i++) {
    const event = events[i];
    if (childEvent(event)) continue;
    if (event.type === "UserPromptSubmit") {
      prompt = ordinaryTurn(event) ? event : undefined;
    } else if (CLAUDE_TURN_BOUNDARIES.has(event.type ?? "")) {
      prompt = undefined;
    } else if (event.type === "Stop") {
      const start = prompt;
      prompt = undefined;
      if (!start || typeof start.run_id !== "string" || !start.run_id || start.run_id !== event.run_id || matchedStops.has(i)
        || !ordinaryTurn(event) || !pendingBodies.has(event.detail) || !completeBody(event)) continue;
      const from = eventAt(start), until = eventAt(event);
      if (from <= 0 || until <= from) continue;
      const inTurn = replies.filter(row => {
        const at = eventAt(row.event);
        if (row.event.source === "agy_transcript") {
          return at >= Math.floor(from) && at <= Math.ceil(until);
        }
        return at > from && at <= until;
      });
      const [reply, other] = inTurn.filter(row => row.event.detail === event.detail);
      if (reply?.insertedAt === undefined || other) continue;
      const { run_id, message_phase } = reply.event;
      // Today's Claude transcript producer omits both fields. If supplied,
      // they must agree with the journal turn and its final reply.
      if (run_id !== undefined && run_id !== start.run_id) continue;
      if (message_phase !== undefined && message_phase !== "final" && message_phase !== "final_answer") continue;
      const when = eventAt(reply.event);
      const delay = until - when;
      const maxDelay = reply.event.source === "agy_transcript" ? 600 : DELAYED_CLAUDE_STOP_SECONDS;
      const minDelay = reply.event.source === "agy_transcript" ? -1 : NEARBY_STOP_SECONDS;
      if (delay <= minDelay || delay > maxDelay
        || !ordinaryTurn(reply.event) || !completeBody(reply.event)) continue;
      if (inTurn.some(row => row !== reply && eventAt(row.event) >= when)) continue;
      if (copies.has(reply.insertedAt)) conflicts.add(reply.insertedAt);
      else copies.add(reply.insertedAt);
    }
  }
  for (const index of conflicts) copies.delete(index);
  return copies;
}

/**
 * Qt's provider_messages merge: watch event frames also arrive here, folded
 * into the summary by the core. Keep journal cursors intact and project the
 * bounded provider window at render time, including progress between tools.
 */
export function mergeProvider(given: readonly ActivityEvent[], summary?: Record<string, unknown>): readonly ActivityEvent[] {
  const restored = restoreOwnMessages(given, summary);
  if (!Array.isArray(summary?.provider_messages) || !summary.provider_messages.length) return restored;
  let events = [...restored];
  const matchedStops = new Set<number>();
  const identities = new Set<string>();
  const seconds = new Map<number, number[]>();
  const nativeKey = (e: ActivityEvent) => e.message_id
    ? `${e.inherited_from ? e.conversation_id ?? e.inherited_from : ""}:${e.source}:${e.type}:${e.message_id}` : "";
  const claudeReplies: ClaudeReply[] = [];
  // Index only matching candidates once, rather than scanning every loaded
  // journal page for each provider row on every streaming rebuild.
  const index = (e: ActivityEvent, i: number) => {
    if (childEvent(e) || (e.type !== "Stop" && !PROVIDER_SOURCES.has(e.source ?? ""))) return;
    const key = nativeKey(e);
    if (key) identities.add(key);
    const second = Math.floor(eventAt(e));
    const bucket = seconds.get(second);
    if (bucket) bucket.push(i); else seconds.set(second, [i]);
  };
  events.forEach(index);
  for (const value of summary.provider_messages.slice(-100)) {
    if (!value || typeof value !== "object") continue;
    const message = inheritedEvent(value) ?? value as ActivityEvent;
    const inheritedCodexPrompt = message.type === "UserPromptSubmit" && message.source === "codex_transcript" && !!message.inherited_from;
    if (!PROVIDER_SOURCES.has(message.source ?? "") || childEvent(message)
      || (message.type !== "AgentMessage" && !inheritedCodexPrompt
        && !(message.type === "AgentThinking" && (message.source === "claude_transcript" || message.source === "agy_transcript")))) continue;
    // Even a provider copy already visible in the journal can be evidence
    // of a later reply. Record it before the display deduplication checks.
    const claudeReply: ClaudeReply | undefined = message.type === "AgentMessage"
      && (message.source === "claude_transcript" || message.source === "agy_transcript")
      ? { event: message } : undefined;
    if (claudeReply) claudeReplies.push(claudeReply);
    const key = nativeKey(message);
    if (key && identities.has(key)) continue;
    const when = eventAt(message);
    const nearby: number[] = [];
    for (let offset = -3; offset <= 3; offset++) {
      for (const i of seconds.get(Math.floor(when) + offset) ?? []) if (Math.abs(eventAt(events[i]) - when) <= 3) nearby.push(i);
    }
    nearby.sort((a, b) => a - b);
    const same = nearby.some((i) => {
      const e = events[i];
      return e.type === message.type && e.source === message.source
        && e.inherited_from === message.inherited_from
        && (!message.inherited_from || e.conversation_id === message.conversation_id)
        && !(message.message_id && e.message_id && message.message_id !== e.message_id)
        && e.detail === message.detail && Math.abs(eventAt(e) - when) < 3;
    });
    if (same) continue;
    // The hook's final excerpt and the provider's full response are one row.
    // An empty Stop never absorbs commentary immediately before completion.
    const stop = message.type === "AgentMessage" ? nearby.find((i) => !matchedStops.has(i) && events[i].type === "Stop"
      && events[i].inherited_from === message.inherited_from
      && (!message.inherited_from || events[i].conversation_id === message.conversation_id)
      && Math.abs(eventAt(events[i]) - when) <= NEARBY_STOP_SECONDS
      && (events[i].detail ? isExcerpt(events[i].detail!, message.detail ?? "") : message.message_phase !== "commentary")) : undefined;
    if (stop !== undefined) {
      matchedStops.add(stop);
      events[stop] = { ...events[stop], detail: message.detail, source: message.source, message_id: message.message_id };
      if (key) identities.add(key);
    } else {
      if (claudeReply) claudeReply.insertedAt = events.length;
      index(message, events.length);
      events.push(message);
    }
  }
  // Resolve all ordinary matches before considering any delayed Stop. For an
  // exact delayed match, keep the original journal row and drop its copy.
  const copies = delayedClaudeCopies(events, restored.length, claudeReplies, matchedStops);
  if (copies.size) events = events.filter((_, i) => !copies.has(i));
  // Preserve journal order when no row was inserted, or occurrence times are
  // incomplete. Fully timed rows use occurrence time with sequence tie breaks.
  if (events.length > restored.length && events.every((e) => eventAt(e) > 0)) {
    events.sort((a, b) => eventAt(a) - eventAt(b) || ((a.seq ?? 0) > 0 && (b.seq ?? 0) > 0 ? a.seq! - b.seq! : 0));
  }
  return events;
}

/**
 * The items of a transcript, oldest first; ids are stable while events only
 * append. `local` are the open session's local rows (the composer view's).
 */
/**
 * The service's submitted question routes of this session as timeline events
 * (zerus-sa9qn.33). A parent's own message of exactly the routed text folds
 * into its line, which keeps that text behind a disclosure; any other line is
 * placed by its time, after the events of the same time.
 */
export function mergeRoutes(events: readonly ActivityEvent[], routes: readonly RouteActivity[]): ActivityEvent[] {
  if (!routes.length) return events as ActivityEvent[];
  const out: DisplayEvent[] = events.slice();
  for (const route of [...routes].sort((a, b) => a.at - b.at)) {
    const line: RouteLine = { requestId: route.requestId, role: route.role, child: route.child.name, reference: route.child.reference,
      parent: route.parent.name, parentId: route.parent.sessionId, childId: route.child.sessionId, preview: route.question.preview, ...(route.outcome ? { outcome: route.outcome } : {}) };
    const event: DisplayEvent = { type: "QuestionRoute", at: route.at, activity_display_key: `route-${route.requestId}`, [ROUTE]: line };
    const text = route.text;
    const folds = text === undefined ? [] : out.flatMap((e, i) => !routeOf(e) && e.type !== "LocalMessage" && e.source !== "hgs_voice"
      && !String(e.activity_display_key ?? "").startsWith("local-")
      && messageRole(e) === "user" && e.detail === text ? [i] : []);
    if (folds.length) {
      line.text = text;
      event.at = out[folds[0]].at;
      out[folds[0]] = event;
      for (const i of folds.slice(1).reverse()) out.splice(i, 1);
      continue;
    }
    let i = out.length;
    while (i > 0 && typeof out[i - 1].at === "number" && (out[i - 1].at as number) > route.at) i--;
    out.splice(i, 0, event);
  }
  return out;
}

function detachedHistory(summary?: Record<string, unknown>, detailed = true): TranscriptItem[] | undefined {
  if (summary?.inherited_history_detached === true && Array.isArray(summary.inherited_history)) {
    return transcriptItems(summary.inherited_history, undefined, false, detailed);
  }
}

export function buildTranscript(given: readonly ActivityEvent[], summary?: Record<string, unknown>, local: readonly LocalMessage[] = [], routes: readonly RouteActivity[] = []): TranscriptItem[] {
  const detached = detachedHistory(summary);
  if (detached) return detached;
  const provider = agyDelivery(mergeAttachmentMessages(mergeProvider(mergeMessages(given, summary), summary), summary));
  const directClaude = directClaudeAttachmentReceipts(summary);
  const withLocal = local.length ? mergeLocal(provider, local, [], false, new Set(directClaude.map(receipt => receipt.message_id))) : provider;
  const files = mergeDirectClaudeAttachments(mergeAttachmentMessages(withLocal, summary), directClaude, summary);
  const events = mergeRoutes(files, routes);
  const verified = mergeCodexQueueReceipts(events, summary, local, receiptFiles);
  const items = groupCodexActivity(transcriptItems(verified, summary, !provider.length), verified, summary);
  return hideProvenClaudeCopies(items, verified, summary, local);
}

/** The index of the Stop that ends the keep-warm ping at `from`, or -1 while it runs or a person's prompt comes first. */
function pingStop(events: readonly ActivityEvent[], from: number): number {
  for (let k = from + 1; k < events.length; k++) {
    const event = events[k];
    if (event.turn_origin === "keep_warm") { if (event.type === "Stop") return k; continue; }
    if (messageRole(event) === "user") return -1;
  }
  return -1;
}

/** Journal identity stays intact in the store; only rendered rows adopt a send's key. */
function transcriptItems(events: readonly ActivityEvent[], summary?: Record<string, unknown>, context = false, detailed = true): TranscriptItem[] {
  const items: TranscriptItem[] = context ? recordedContext(summary) : [];
  events = withoutRepeatedUpdates(events);
  // A fork's history from its sources (zerus-b4qk): each source's rows under
  // its own label, then a marker where this session's own activity begins.
  let source: string | undefined, marked = 0;
  const inherit = () => {
    if (source) for (const item of items.slice(marked)) if (item.kind !== "context") item.inherited = true;
    marked = items.length;
  };
  for (let i = 0; i < events.length;) {
    const e = events[i];
    const warm = e.turn_origin === "keep_warm" || e.origin === "keep_warm";
    if (!detailed && !warm && isDetailedActivityEvent(e)) { i++; continue; }
    const id = typeof e.activity_display_key === "string" ? e.activity_display_key : eventKey(e);
    if (e.inherited_from !== source) {
      inherit();
      if (e.inherited_from) items.push({ id: `inherited-${id}`, kind: "context", at: "", mentions: [{ name: e.inherited_from }], body: tr("Inherited from %1: the history this fork began from", e.inherited_from) });
      else if (source) items.push({ id: `forked-${id}`, kind: "context", at: "", body: tr("Forked here: this session's own activity continues below") });
      source = e.inherited_from;
      marked = items.length;
    }
    const role = messageRole(e);
    const at = timeText(e.at);
    if ((e as QueueReceiptEvent)[CODEX_QUEUE_RECEIPT]) {
      const label = e.native_queue_state === "consumed" ? tr("Received by Codex")
        : e.native_queue_state === "queued" ? tr("Queued in Codex") : tr("Accepted into the Codex queue");
      items.push({ id, kind: "receipt", at, label, body: e.detail, attachments: attachments(e) });
      i++; continue;
    }
    const route = routeOf(e);
    if (route) {
      items.push({ id, kind: "receipt", at, tone: route.outcome === "not_sent" ? "error" : route.outcome === "uncertain" ? "review" : "peer", sender: route.outcome === "not_sent" ? tr("Question not sent to %1", route.parent.split("/").at(-1) ?? route.parent) : route.outcome === "uncertain" ? tr("Question delivery to %1 uncertain", route.parent.split("/").at(-1) ?? route.parent) : route.role === "child" ? tr("Question sent to the parent session") : tr("Question from a child session"), route });
      i++; continue;
    }
    if (warm) {
      // A keep-warm ping is not the person's message: its prompt, the reply
      // and its Stop are one dim row. An untagged provider copy of the reply
      // before the ping's Stop folds in too; a row without its prompt hides.
      const stop = pingStop(events, i);
      const lines: string[] = [];
      let j = i;
      for (; j < events.length; j++) {
        const n = events[j];
        const tagged = n.turn_origin === "keep_warm" || n.origin === "keep_warm";
        if (!tagged && !(stop >= 0 && j < stop && messageRole(n) === "assistant")) break;
        const body = (n.detail ?? "").trim();
        if (body && (n.origin === "keep_warm" || messageRole(n) === "assistant") && lines[lines.length - 1] !== body) lines.push(body);
        if (j === stop) { j++; break; }
      }
      if (detailed && e.origin === "keep_warm") items.push({ id, kind: "warm", at, title: tr("Cache kept warm"), lines });
      i = j; continue;
    }
    if (e.type === "SessionCleared") {
      items.push({ id, kind: "cleared", at, sender: tr("Session cleared"), body: tr("The agent no longer sees the activity above. New messages start with a fresh conversation context.") });
      i++; continue;
    }
    if (openCodeCompaction(e)) {
      items.push({ id, kind: "report", at, tone: e.type === "CompactFailure" ? "error" : "quiet", title: eventTitle(e.type), body: e.detail });
      i++; continue;
    }
    if (e.type === "AgentThinking") {
      // The terminal shows an update as the agent's text; Activity does too.
      if ((e.detail ?? "").trim()) items.push(isThinkingUpdate(e) ? { id, kind: "agent", at, label: tr("Progress"), body: e.detail!.trim(), thinkingUpdate: true } : { id, kind: "thinking", at, body: e.detail });
      i++; continue;
    }
    if (role === "notice") {
      const child = e.child_policy_advisory?.child?.name;
      if (e.type === "Notification" && e.source === "zerus_child_policy" && typeof child === "string" && child) {
        items.push({ id, kind: "system", at, tone: "error", sender: tr("Child provider refusal"),
          mentions: [{ name: child, sessionId: e.child_policy_advisory?.child.session_id, conversation: e.child_policy_advisory?.child.conversation_id }],
          body: tr("The provider blocked a request in %1.", child) });
        i++; continue;
      }
      const assignment = e.advisor_assignment;
      if (e.type === "Notification" && e.source === "zerus_advisor" && assignment?.advisor_name) {
        const name = assignment.advisor_name;
        const body = assignment.change === "assigned" ? tr("Assigned %1", name)
          : assignment.change === "changed" ? tr("Changed to %1", name)
          : tr("Removed advisor %1", name);
        items.push({ id, kind: "system", at, tone: "peer", mentions: [{ name, reference: assignment.advisor_reference }], sender: tr("Advisor"), body });
        i++; continue;
      }
      const advisor = e.advisor_consultation;
      if (e.type === "Notification" && e.source === "zerus_advisor" && advisor && typeof advisor.advisor_name === "string" && advisor.advisor_name) {
        // The session Activity projection of one consultation record: the
        // outcome and both sides' exact identity — the requesting session and
        // the advisor session — named the way the task history names them.
        // Advisory metadata only: it changes no stage and settles no wait.
        const requester =
          typeof advisor.requester_name === "string" && advisor.requester_name
            ? tr("Requested by %1", advisor.requester_name)
            : undefined;
        items.push({ id, kind: "system", at, tone: "peer", sender: tr("Advisor consultation"),
          mentions: [{ name: advisor.advisor_name, reference: advisor.advisor_reference },
            ...(requester ? [{ name: advisor.requester_name, reference: advisor.requester_reference }] : [])],
          body: [
            `${advisorOutcomeLabel(advisor.outcome)} — ${tr("with %1 (%2)", advisor.advisor_name, advisor.advisor_agent)}`,
            ...(requester ? [requester] : []),
            tr("Account %1", advisor.advisor_account || tr("Not reported")),
            tr("Checkpoint %1; wait %2", advisor.checkpoint, advisor.wait_id),
          ].join("  \n") });
        i++; continue;
      }
      const report = typeof e.report === "string" ? e.report : "";
      const mentions = typeof e.sender === "string" && e.sender ? [{ name: e.sender, reference: e.sender_reference }] : undefined;
      if (e.origin === "subagent_report") items.push({ id, kind: "report", at, tone: "peer", mentions, title: preview(e.detail) || tr("Subagent report"), body: report || e.detail, sender: e.sender || undefined });
      else if (e.origin === "peer_message") {
        // A session's message may carry a team header (Qt reads it inside the envelope).
        const notice = systemNotice(report || e.detail || "");
        items.push({ id, kind: "system", at, tone: "peer", mentions, mentionsInHeader: true, sender: notice?.from ?? tr("Message from %1", e.sender ?? tr("another session")), body: report || e.detail, notice,
          teamNotice: notice ? notice.from !== "You" : true });
      } else items.push({ id, kind: "system", at, sender: tr("Background task"), body: report || e.detail, teamNotice: false, background: e.origin !== "cache_keepalive" });
      i++; continue;
    }
    if (role === "user" && e.source === "hgs_voice") {
      items.push(media(e, id));
      i++; continue;
    }
    if (e.type === "LocalMessage" && role === "user") {
      // Use the original local submission time even while its status is changing.
      const row = e.local as LocalMessage;
      items.push({ id: `local-${row.id}`, kind: "user", at, body: row.text, attachments: attachments(e), local: localItem(row, summary) });
      i++; continue;
    }
    // Task 208: what Zerus pasted into the session (a team message, a doorbell)
    // is a system notice with its sender, never "You" (ActivityView.cpp teamMessage).
    if (role === "user" && e.type !== "QuestionAnswered" && !e.question_replies?.length) {
      const notice = systemNotice(e.detail ?? "");
      if (notice) {
        items.push({ id, kind: "system", at, sender: notice.from, body: notice.full, notice, attachments: attachments(e), teamNotice: notice.from !== "You" });
        i++; continue;
      }
    }
    if (role) {
      let receipt: string | undefined;
      let receiptHint: string | undefined;
      let receiptUnconfirmed = false;
      let receiptQueued = false;
      let inbox: InboxItem | undefined;
      let displayTime = at;
      // OpenCode reports its inbox: a waiting message is queued, and after
      // Stop it stays there, not delivered, until it is sent or removed
      // (ActivityView.cpp:1036-1038, 1072-1087).
      const delivery = role === "user" ? e.delivery_state : undefined;
      if (role === "user" && agyOffer(e)) {
        receiptUnconfirmed = delivery !== "submitted";
        receipt = receiptUnconfirmed ? tr("Delivery not confirmed") : tr("Sent");
      } else if (role === "user" && (codexTerminalReceiptId(e) || (e as DisplayEvent)[TERMINAL_ACK]
        || (e.source === "hgs_delivery" && (e.codex_terminal === true || e.claude_terminal === true || e.claude_queued_outbox === true)))) {
        receipt = tr("Sent");
        receiptHint = tr(TERMINAL_SUBMITTED);
      } else if (delivery === "queued" || delivery === "not_delivered") {
        receipt = delivery === "queued" ? tr("Queued") : tr("Not delivered");
        const messageId = typeof e.message_id === "string" ? e.message_id : "";
        const allowed = Array.isArray(summary?.allowed_actions) && summary.allowed_actions.includes("remove_queued");
        inbox = { state: delivery, messageId, run: String(summary?.run_id ?? ""), conversation: String(summary?.conversation_id ?? ""),
          removable: delivery === "not_delivered" && !!messageId && allowed };
        const stamp = e.queued_at;
        displayTime = e.source === "opencode_native" && /^msg_[a-zA-Z0-9_-]{1,124}$/.test(messageId)
          && !!inbox.conversation && !!inbox.run && typeof stamp === "number" && stamp > 0 && stamp <= 8.64e12
          ? tr("Queued at %1", timeText(stamp)) : tr("Queue time unavailable");
      } else if (role === "user") {
        let accepted = e.type !== "UserPromptQueued";
        for (let j = i + 1; !accepted && j < events.length; j++) {
          const next = events[j];
          if ((next.type === "UserPromptSubmit" || next.type === "TurnStarted") && next.detail === e.detail) accepted = true;
        }
        receiptQueued = !accepted;
        receipt = accepted ? tr("Sent") : tr("Queued at this time");
      }
      // An answer to a question card, or a message holding Codex replies (ActivityView.cpp:1036-1038).
      const replies = role === "user" && e.question_replies?.length ? e.question_replies : undefined;
      // Qt's order: a queued prompt first, then an answer (ActivityView.cpp:1036-1038).
      const label = role !== "user" ? undefined : e.type === "UserPromptQueued" ? tr("You (queued)")
        : e.type === "QuestionAnswered" || replies ? tr("You (answer)") : undefined;
      items.push({ id, kind: role === "user" ? "user" : "agent", at: displayTime, body: role === "user" ? ownMessageText(e) : e.detail ?? "",
        ...(role === "user" ? { bodyTruncated: ownMessageTruncated(e) } : {}), ...(receiptQueued && { receiptQueued }),
        echoBody: typeof e.attachment_echo === "string" ? e.attachment_echo : undefined,
        attachments: attachments(e), receipt, ...(receiptHint ? { receiptHint, terminalReceipt: true } : {}), label, replies, ...(receiptUnconfirmed ? { receiptUnconfirmed } : {}), ...(inbox ? { inbox } : {}) });
      i++; continue;
    }
    // Adjacent operational events form one group; messages and attention stay boundaries.
    const group = [e];
    i++;
    while (i < events.length && group.length < GROUP_LIMIT && events[i].type !== "AgentThinking" && events[i].type !== "SessionCleared" && !routeOf(events[i]) && !(events[i] as QueueReceiptEvent)[CODEX_QUEUE_RECEIPT] && !openCodeCompaction(events[i])
      && (detailed || !isDetailedActivityEvent(events[i]))
      && events[i].inherited_from === e.inherited_from
      && !messageRole(events[i]) && !attention(e) && !attention(events[i])) group.push(events[i++]);
    const tools: string[] = [];
    let calls = 0;
    for (const g of group) {
      if (g.tool && !tools.includes(g.tool)) tools.push(g.tool);
      if (g.type === "PreToolUse") calls++;
    }
    const last = group[group.length - 1];
    const toolEvents = group.map(toolEvent);
    // The pictures the group's finished tools worked with, previewed under it.
    const pictures = toolMedia(group.filter((g) => g.type === "PostToolUse").map((g) => ({ tool: g.tool ?? "", detail: g.detail ?? "" })));
    const shown = pictures.length ? pictures : undefined;
    const shownTools = tools.slice(0, 3).join(", ") + (tools.length > 3 ? " …" : "");
    if (group.length === 1) {
      items.push({ id, kind: "tool", at: timeText(last.at), title: `${eventTitle(e.type)}${e.tool ? ` / ${e.tool}` : ""}`, body: preview(e.detail), events: toolEvents, warn: attention(e), media: shown, tone: e.type === "PermissionRequest" ? "review" : e.type === "PostToolUseFailure" || e.type === "StopFailure" ? "error" : "quiet" });
    } else {
      const running = group.filter(event => event.type === "ToolProgress").length;
      const count = calls === 1 ? tr("1 tool call") : tr("%1 tool calls", calls);
      const title = running > 0 && calls > 0 ? tr("%1, %2 running", count, running)
        : calls > 0 ? tr("%1, %2 events", count, group.length) : tr("%1 activity events", group.length);
      items.push({ id, kind: "tools", at: timeText(last.at), title, body: shownTools || preview(last.detail), events: toolEvents, warn: group.some(attention), media: shown });
    }
  }
  inherit();
  return items;
}

type OutboxIdentity = Pick<OutboxItem, "run_id" | "conversation_id"> & { terminalOnly?: "queue" | "local" };
interface OriginalChanges {
  detailed?: boolean;
  removed?: readonly string[];
  removedNative?: readonly string[];
  terminalOnly?: readonly TerminalOutboxReceipt[];
  /** Selected live target, independent of the history frame being painted. */
  terminalScope?: OutboxIdentity;
}

/** Only a bound receipt can take over a queued row's display identity. */
function codexTerminalReceiptId(event: ActivityEvent): string | undefined {
  if (event.type !== "UserPromptSubmit" || (event.source && event.source !== "journal")
    || childEvent(event) || !ordinaryTurn(event)
    || typeof event.run_id !== "string" || !event.run_id
    || typeof event.conversation_id !== "string" || !event.conversation_id) return undefined;
  const request = event.codex_terminal_request_id;
  return typeof request === "string"
    && /^[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}$/.test(request)
    && request !== "00000000-0000-0000-0000-000000000000" ? request : undefined;
}

function agyTerminalReceiptId(event: ActivityEvent): string | undefined {
  if (event.type !== "UserPromptSubmit" || (event.source && event.source !== "journal")
    || childEvent(event) || !ordinaryTurn(event)
    || typeof event.run_id !== "string" || !event.run_id
    || typeof event.conversation_id !== "string" || !event.conversation_id) return undefined;
  const request = event.agy_terminal_request_id;
  return typeof request === "string"
    && /^[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}$/.test(request)
    && request !== "00000000-0000-0000-0000-000000000000" ? request : undefined;
}

function outboxReceiptId(event: ActivityEvent): string | undefined {
  if (event.inherited_from) return codexTerminalReceiptId(event);
  if (childEvent(event) || !ordinaryTurn(event) || messageRole(event) !== "user" || !PROMPTS.has(event.type ?? "")) return undefined;
  const id = codexTerminalReceiptId(event) ?? agyTerminalReceiptId(event) ?? (opencodePromptId(event) ? event.request_id
    : event.source === "hgs_delivery" ? event.message_id
    : event.type === "TurnStarted" && event.turn_origin === "user" && typeof event.kimi_request_id === "string"
      && Number.isSafeInteger(event.kimi_turn_id) && event.kimi_conversation_id === event.conversation_id
      ? event.kimi_request_id
    : event.dsh_message_id && typeof event.dsh_request_id === "string" && dshPromptMatch(event, event.dsh_request_id, event.dsh_message_id, event.conversation_id)
      ? event.dsh_request_id
    : event.claude_prompt_id && typeof event.claude_outbox_request_id === "string"
      && claudePromptMatch(event, event.claude_outbox_request_id, event.claude_prompt_id, event.run_id, event.conversation_id)
      ? event.claude_outbox_request_id : undefined);
  return typeof id === "string" ? id : undefined;
}

function exactOutboxScope(event: ActivityEvent, target: OutboxIdentity, summary?: Record<string, unknown>): boolean {
  if (!target.run_id || (event.run_id ?? summary?.run_id) !== target.run_id) return false;
  const conversation = event.conversation_id ?? summary?.conversation_id;
  if (!target.conversation_id) {
    // A first-turn Antigravity message is sent before native conversation_id exists;
    // its unique agy_terminal_request_id on the same run_id binds it to that first turn.
    return !!agyTerminalReceiptId(event) && typeof conversation === "string" && !!conversation;
  }
  return conversation === target.conversation_id;
}

/** Use native evidence over a transport receipt. Two different native claims
 * for the same original cannot establish a presentation binding. */
function bindOriginals(events: readonly ActivityEvent[], targets: ReadonlyMap<string, OutboxIdentity>,
  summary: Record<string, unknown> | undefined, conflicts: Set<string>, direct: ReadonlyMap<string, DirectProof>): ActivityEvent[] {
  const matches = new Map<string, number[]>();
  for (const [index, event] of events.entries()) {
    const request = outboxReceiptId(event);
    const target = request && targets.get(request);
    if (!request || !target || !exactOutboxScope(event, target, summary)) continue;
    const proof = direct.get(request);
    // A native attachment already owns this article. Its transport copies
    // are compared against the witness when placing independent receipts.
    if (proof && event.source === "hgs_delivery" && (proof.receipt || !sameDirectReceipt(event, proof))) continue;
    const found = matches.get(request);
    if (found) found.push(index); else matches.set(request, [index]);
  }
  const adopted = new Map<number, string>();
  const hidden = new Set<number>();
  const terminalCopies = new Set<number>();
  for (const [request, indices] of matches) {
    const native = indices.filter(i => events[i].source !== "hgs_delivery");
    const candidates = native.length ? native : indices;
    if (targets.get(request)?.terminalOnly) {
      for (const index of indices) if (events[index].source === "hgs_delivery") terminalCopies.add(index);
    }
    if (new Set(candidates.map(i => eventKey(events[i]))).size !== 1) {
      conflicts.add(`local-${request}`);
      continue;
    }
    adopted.set(candidates[0], `local-${request}`);
    for (const index of indices) if (index !== candidates[0]) hidden.add(index);
  }
  return events.flatMap((event, index) => {
    if (hidden.has(index)) return [];
    const id = adopted.get(index);
    const copy: DisplayEvent = terminalCopies.has(index) ? { ...event, [TERMINAL_ACK]: true } : event;
    return [id ? { ...copy, activity_display_key: id } : copy];
  });
}

interface OriginalRow {
  item: ActivityItem;
  anchors: string[];
  index: number;
  at: number;
}

const outgoing = (item: TranscriptItem): item is ActivityItem =>
  item.kind === "user" || (item.kind === "receipt" && !item.route);

const TERMINAL_RECEIPT = Symbol("transport-only Activity receipt");
type TerminalReceiptItem = ActivityItem & { [TERMINAL_RECEIPT]?: true };

const TERMINAL_ECHO_SECONDS = 2;

/** Group presentation only. Every selected native prompt still has one row,
 * and the original's delivery label and actions come from its own record. */
function groupCodexActivity(items: TranscriptItem[], events: readonly ActivityEvent[],
  summary?: Record<string, unknown>, scope?: OutboxIdentity, discarded?: ReadonlySet<string>): TranscriptItem[] {
  const matches = Array.isArray(summary?.codex_busy_activity_matches) ? summary.codex_busy_activity_matches.slice(0, 64) : [];
  const run = summary?.run_id, conversation = summary?.conversation_id;
  const hasFiles = Array.isArray(summary?.attachment_messages) && summary.attachment_messages.some(row => row?.codex_terminal === true);
  if (!run || !conversation || (!matches.length && !hasFiles)
    || (scope && (scope.run_id !== run || scope.conversation_id !== conversation))) return items;
  const prompts = events.filter(event => event.type === "UserPromptSubmit"
    && (!event.source || event.source === "journal") && event.run_id === run
    && (!event.conversation_id || event.conversation_id === conversation)
    && !event.inherited_from && !childEvent(event) && ordinaryTurn(event)
    && !codexTerminalReceiptId(event) && !event.activity_display_key);
  const promptIds = new Set(prompts.map(eventKey));
  const byId = new Map(items.map(item => [item.id, item]));
  const groups = new Map<string, TranscriptItem>(), consumed = new Set<string>(), requests = new Set<string>();
  const group = (request: string, nativeId: string, files: boolean, receipt?: ActivityEvent) => {
    const native = byId.get(nativeId);
    if (!promptIds.has(nativeId) || native?.kind !== "user" || consumed.has(nativeId)) return;
    const original = byId.get(`local-${request}`) ?? byId.get(`r${request}`);
    // Never use the echo as an original or as authority to read a file.
    if (original?.kind !== "user" || (files && !original.attachments?.length)) return;
    if (receipt && (original.body !== receipt.detail || original.outbox || original.local?.uncertain
      || original.local?.error || original.receiptUnconfirmed || original.attachments?.length !== receipt.attachments?.length
      || original.attachments?.some((file, i) => file.request_id !== request || file.index !== i))) return;
    groups.set(original.id, { ...original,
      codexBusyMatch: { body: native.body, bodyTruncated: native.bodyTruncated, at: native.at },
    });
    consumed.add(nativeId);
    requests.add(request);
  };
  for (const match of matches) {
    const request = match?.request_id;
    const submittedAt = match?.submitted_at;
    if (typeof request !== "string" || !/^[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}$/.test(request)
      || discarded?.has(request) || requests.has(request)
      || !Number.isSafeInteger(match.native_seq) || match.native_seq <= 0
      || typeof submittedAt !== "number" || !Number.isFinite(submittedAt) || submittedAt <= 0
      || typeof match.has_files !== "boolean") continue;
    group(request, `s${match.native_seq}`, match.has_files);
  }

  // Only a separate, validated receipt can group an unbound echo. A
  // receipt already joined to an exact hook must leave other inputs alone.
  const copies = new Map<string, ActivityEvent | undefined>();
  for (const receipt of hasFiles ? events : []) {
    const raw = receipt.submitted_text, request = receipt.message_id;
    if (receipt.source !== "hgs_delivery" || receipt.codex_terminal !== true || receipt.codex_outbox
      || !request || receipt.attachment_request_id !== request || !ordinaryTurn(receipt) || childEvent(receipt)
      || receipt.run_id !== run || receipt.conversation_id !== conversation || eventAt(receipt) <= 0
      || typeof raw !== "string" || !raw || !receiptFiles(request, receipt.attachments)) continue;
    copies.set(raw, copies.has(raw) ? undefined : receipt);
  }
  if (copies.size) {
    const unique = new Map<ActivityEvent, string | undefined>();
    for (const event of prompts) {
      if (!event.codex_activity_turn || !Number.isSafeInteger(event.seq) || event.seq! <= 0 || event.message_text_truncated !== false
        || event.codex_client_id || event.codex_terminal_request_id || event.attachment_request_id || event.attachments?.length) continue;
      const receipt = copies.get(ownMessageText(event));
      if (!receipt || eventAt(event) < eventAt(receipt) || eventAt(event) - eventAt(receipt) > TERMINAL_ECHO_SECONDS) continue;
      unique.set(receipt, unique.has(receipt) ? undefined : eventKey(event));
    }
    for (const [receipt, nativeId] of unique) {
      const request = receipt.message_id!;
      if (nativeId && !requests.has(request) && !discarded?.has(request)
        && echoMatchesFiles(String(receipt.submitted_text), receipt.attachments)) group(request, nativeId, true, receipt);
    }
  }
  return groups.size ? items.flatMap(item => groups.get(item.id) ?? (consumed.has(item.id) ? [] : [item])) : items;
}

/** Presentation only. Keep the delivery record unchanged. A Kimi terminal
 * send may have no request binding on its TurnStarted. Keep the original in
 * place and expose the independent input in Detailed output. */
function compactTransportCopies(items: TranscriptItem[], events: readonly ActivityEvent[],
  receipts: readonly TerminalOutboxReceipt[], local: readonly LocalMessage[], detailed: boolean,
  summary?: Record<string, unknown>, scope?: OutboxIdentity): TranscriptItem[] {
  if (!scope?.run_id || !scope.conversation_id || scope.run_id !== summary?.run_id || scope.conversation_id !== summary?.conversation_id
    || (!receipts.length && !local.length)) return items;
  const pending = new Map(receipts.map(receipt => ["local-" + receipt.request_id, receipt]));
  const sent = new Map(local.filter(row => row.status === "sent" && !row.uncertain && !!row.id && row.message_id === row.id
    && !row.attachments.length && !row.claude_native_input && (row.codex_task_queue_id
      ? row.source === OUTBOX_SOURCE || row.source === "zerus_terminal_status"
      : (!row.source || row.source === OUTBOX_SOURCE) && (row.submitted_text == null || row.submitted_text === row.text)))
    .map(row => [row.id, row]));
  if (!pending.size && !sent.size) return items;
  type Original = { id: string; at: number; kind: "queue" | "direct" | "terminal"; next?: string };
  const originals = new Map<string, Original[]>();
  const shown = new Set<string>();
  for (const [i, item] of items.entries()) {
    if (item.kind !== "user") continue;
    shown.add(item.id);
    if (!item.body || item.codexBusyMatch || item.attachments?.length) continue;
    const original = item.local && sent.get(item.local.id);
    const receipt = terminalReceipt(item) ? pending.get(item.id) : undefined;
    const source = original ?? receipt;
    const at = original?.submitted_at ?? receipt?.queued_at;
    if (!source || source.run_id !== scope.run_id || source.conversation_id !== scope.conversation_id
      || source.attachments.length || source.text !== item.body || typeof at !== "number" || !Number.isFinite(at) || at <= 0) continue;
    const entry: Original = { id: item.id, at, kind: original?.codex_task_queue_id ? "queue" : original ? "direct" : "terminal", next: items[i + 1]?.id };
    const same = originals.get(item.body);
    if (same) same.push(entry); else originals.set(item.body, [entry]);
  }
  if (!originals.size) return items;
  const unique = new Map<Original, { id: string; kimi: boolean; at: number } | null>();
  for (const event of events) {
    const kimi = event.type === "TurnStarted" && event.turn_origin === "user" && event.kimi_conversation_id === scope.conversation_id
      && typeof event.kimi_turn_id === "number" && Number.isSafeInteger(event.kimi_turn_id) && event.kimi_turn_id >= 0
      && !event.kimi_request_id && !event.request_id && !event.message_id && !event.attachment_request_id
      && !!event.message_text && !event.question_replies?.length;
    if (!kimi && (event.type !== "UserPromptSubmit" || !event.codex_activity_turn)) continue;
    if ((event.source && event.source !== "journal") || event.run_id !== scope.run_id || !exactOutboxScope(event, scope, summary)
      || childEvent(event) || !ordinaryTurn(event) || event.activity_display_key || outboxReceiptId(event)
      || event.codex_client_id || event.message_text_truncated !== false || event.attachments?.length || !shown.has(eventKey(event))) continue;
    const at = eventAt(event);
    const matches = originals.get(ownMessageText(event))?.filter(row => row.kind !== (kimi ? "queue" : "direct")
      && at >= row.at && at - row.at <= (row.kind === "queue" ? NEAREST : TERMINAL_ECHO_SECONDS)) ?? [];
    for (const row of matches) unique.set(row, matches.length === 1 && !unique.has(row) ? { id: eventKey(event), kimi, at } : null);
  }
  const compact = new Map<string, Partial<ActivityItem> | null>();
  for (const [row, prompt] of unique) {
    if (!prompt) continue;
    if (prompt.kimi) {
      compact.set(row.id, { kimiInputAt: timeText(prompt.at) });
      compact.set(prompt.id, detailed ? { compactNativeInput: "kimi" } : null);
    } else if (row.kind === "terminal") compact.set(row.id, { compactTerminalReceipt: true });
    else if (row.next === prompt.id) compact.set(prompt.id, { compactNativeInput: "codex" });
  }
  return compact.size ? items.flatMap(item => {
    const change = compact.get(item.id);
    return change === null ? [] : change && item.kind === "user" ? { ...item, ...change } : item;
  }) : items;
}
/** Resolve a direct terminal receipt through the typed Claude transcript. */
function directClaudePromptMatcher(events: readonly ActivityEvent[], summary: Record<string, unknown>) {
  const conversation = summary.conversation_id;
  const prompts = events.filter(event => event.type === "UserPromptSubmit" && ordinaryTurn(event)
    && !childEvent(event) && event.conversation_id === conversation);
  const bodies = Array.isArray(summary.user_message_bodies)
    ? (summary.user_message_bodies as ActivityEvent[]).filter(body => body.type === "UserMessageBody"
      && body.source === "claude_transcript" && ordinaryTurn(body) && !childEvent(body)
      && body.conversation_id === conversation) : [];
  return (run: string, { uuid, prompt_id: prompt }: ClaudeNativeInput, requirePair = false,
    displayKey?: string, witnessed?: ActivityEvent): ActivityEvent | undefined => {
    const nativeBodies = bodies.filter(body => body.message_id === uuid || body.claude_prompt_id === prompt);
    const exactBody = nativeBodies.length === 1
      && nativeBodies[0].message_id === uuid && nativeBodies[0].claude_prompt_id === prompt;
    if (nativeBodies.length && !exactBody) return;
    const matches = prompts.filter(event => event.source === "claude_transcript"
      ? event.message_id === uuid || event.claude_prompt_id === prompt
      : (!event.source || event.source === "journal") && event.claude_prompt_id === prompt);
    if (matches.length !== 1) return;
    const [event] = matches;
    if (event.run_id !== run || event.claude_outbox_request_id
      || (event.activity_display_key && event.activity_display_key !== displayKey)) return;
    if (event.source === "claude_transcript"
      ? event.message_id !== uuid || (event.claude_prompt_id !== undefined && event.claude_prompt_id !== prompt)
        || (requirePair && !exactBody && event.claude_prompt_id !== prompt)
      : !exactBody && event !== witnessed) return;
    return event;
  };
}

type DirectClaudeAttachment = ActivityEvent & { message_id: string };
type DirectProof = { request: string; input: ClaudeNativeInput; run: string; conversation: string; receipt?: DirectClaudeAttachment };
type RememberDirectProof = (event: ActivityEvent, proof: DirectProof) => void;
type CachedDirectProof = (event: ActivityEvent, request: string, input: ClaudeNativeInput, run: string) => boolean;
const sameClaudeInput = (a: ClaudeNativeInput | null | undefined, b: ClaudeNativeInput) =>
  a?.uuid === b.uuid && a?.prompt_id === b.prompt_id;

function sameDirectReceipt(event: ActivityEvent, proof: DirectProof) {
  return event.source === "hgs_delivery" && event.type === "UserPromptSubmit" && ordinaryTurn(event) && !childEvent(event)
    && event.claude_terminal === true && event.claude_outbox !== true && event.message_id === proof.request
    && event.run_id === proof.run && event.conversation_id === proof.conversation
    && sameClaudeInput(event.claude_native_input, proof.input)
    && (!proof.receipt || (receiptFiles(proof.request, event.attachments) && sameAttachmentContents(event, proof.receipt)));
}

function sameAttachmentContents(receipt: ActivityEvent, witnessed: DirectClaudeAttachment) {
  const files = receipt.attachments, saved = witnessed.attachments;
  return receipt.detail === witnessed.detail && receipt.submitted_text === witnessed.submitted_text
    && !!files && !!saved && files.length === saved.length && files.every((file, index) => {
      const original = saved[index];
      return file.request_id === original.request_id && file.index === original.index && file.name === original.name
        && file.mime === original.mime && file.reference === original.reference && file.bytes === original.bytes;
    });
}

function directClaudeAttachmentReceipts(summary?: Record<string, unknown>): DirectClaudeAttachment[] {
  const receipts = Array.isArray(summary?.attachment_messages) ? summary.attachment_messages as ActivityEvent[] : [];
  return receipts.filter((receipt): receipt is DirectClaudeAttachment => receipt.source === "hgs_delivery"
    && receipt.type === "UserPromptSubmit" && receipt.claude_terminal === true && receipt.claude_outbox !== true
    && typeof receipt.message_id === "string" && !!receipt.message_id
    && ordinaryTurn(receipt) && !childEvent(receipt));
}

/** Project files only against an exact native prompt or its witnessed journal row. */
function mergeDirectClaudeAttachments(given: readonly ActivityEvent[], receipts: readonly DirectClaudeAttachment[],
  summary?: Record<string, unknown>, scope?: OutboxIdentity, remember?: RememberDirectProof,
  cached?: CachedDirectProof, prior?: ReadonlyMap<string, DirectProof>): readonly ActivityEvent[] {
  const conversation = summary?.conversation_id;
  if (!summary || typeof conversation !== "string" || !conversation || !receipts.length
    || (scope && (!scope.run_id || scope.conversation_id !== conversation))) return given;
  const matchPrompt = directClaudePromptMatcher(given, summary);
  const events = [...given];
  for (const receipt of receipts) {
    const { message_id: request, run_id: run, claude_native_input: input } = receipt;
    if (typeof run !== "string" || !run || receipt.conversation_id !== conversation
      || eventAt(receipt) <= 0 || !receipt.attachments?.length || !receiptFiles(request, receipt.attachments)
      || receipts.filter(other => other.message_id === request).length !== 1) continue;
    const proof = prior?.get(request);
    const eligible = !proof || sameDirectReceipt(receipt, proof);
    const copies = events.filter(event => {
      if (!eligible) return false;
      if (event.type === "LocalMessage" && event.local) {
        const row = event.local as LocalMessage;
        return row.id === request && row.message_id === request && row.run_id === run
          && row.conversation_id === conversation && row.status === "sent" && !row.uncertain && !row.source
          && (!row.claude_native_input || (!!input && sameClaudeInput(row.claude_native_input, input)));
      }
      return event.source === "hgs_delivery" && event.message_id === request
        && event.run_id === run && event.conversation_id === conversation
        && (!input || sameClaudeInput(event.claude_native_input, input))
        && (!proof?.receipt || sameDirectReceipt(event, proof));
    });
    const localCopies = copies.filter(event => event.type === "LocalMessage");
    const durableCopies = copies.filter(event => event.source === "hgs_delivery");
    if (localCopies.length > 1 || durableCopies.length > 1) continue;
    const [localCopy] = localCopies, [durableCopy] = durableCopies;
    const competing = input && receipts.some(other => other !== receipt && other.conversation_id === conversation
      && (other.claude_native_input?.uuid === input.uuid || other.claude_native_input?.prompt_id === input.prompt_id));
    const native = eligible && input?.uuid && input.prompt_id && !competing
      ? matchPrompt(run, input, true, `local-${request}`) ?? events.find(event => cached?.(event, request, input, run)) : undefined;
    const copy = localCopy ?? durableCopy;
    if (native && (!native.attachment_request_id || native.attachment_request_id === request)
      && (!native.attachments?.length || receiptFiles(request, native.attachments))) {
      const key = localCopy ? `local-${request}` : typeof durableCopy?.activity_display_key === "string"
        ? durableCopy.activity_display_key : undefined;
      events[events.indexOf(native)] = { ...withReceiptFiles(native, receipt),
        ...(key ? { activity_display_key: key } : {}) };
      if (key && input) remember?.(native, { request, input, run, conversation, receipt });
      for (const original of copies) events.splice(events.indexOf(original), 1);
    } else {
      const original = { ...receipt, attachment_request_id: request };
      if (copy && !proof?.receipt) {
        const key = localCopy ? `local-${request}` : copy.activity_display_key;
        events[events.indexOf(copy)] = { ...original, activity_display_key: key };
        if (localCopy && durableCopy) events.splice(events.indexOf(durableCopy), 1);
      } else {
        const key = eventKey(receipt);
        const existing = events.findIndex(event => event.source === "hgs_delivery" && eventKey(event) === key);
        if (existing < 0) {
          const next = events.findIndex(event => eventAt(event) > eventAt(receipt));
          events.splice(next < 0 ? events.length : next, 0, original);
        } else if (proof?.receipt && !eligible && sameDirectReceipt(events[existing], proof)) {
          // Show the conflicting summary claim separately. The verified article
          // already represents the exact copy delivered in the live window.
          events[existing] = original;
        }
      }
    }
  }
  return events;
}

/** A proven native prompt takes over the original's content, not its key or place. */
function hideProvenClaudeCopies(items: TranscriptItem[], events: readonly ActivityEvent[],
  summary: Record<string, unknown> | undefined, local: readonly LocalMessage[],
  scope?: OutboxIdentity, remember?: RememberDirectProof): TranscriptItem[] {
  const run = summary?.run_id, conversation = summary?.conversation_id;
  if (!summary || typeof run !== "string" || !run || typeof conversation !== "string" || !conversation
    || (scope && (typeof scope.run_id !== "string" || !scope.run_id || scope.conversation_id !== conversation))) return items;
  // A resumed conversation keeps its journal and can retain the outgoing
  // row. The receipt and prompt must agree on their original run.
  const claims = local.flatMap(row => row.claude_native_input && row.status === "sent" && !row.uncertain
    && !row.source && !row.attachments.length && typeof row.run_id === "string" && row.run_id
    && row.conversation_id === conversation
    ? [{ row, ...row.claude_native_input }] : []);
  if (!claims.length) return items;
  const matchPrompt = directClaudePromptMatcher(events, summary);
  const visible = new Map(items.map(item => [item.id, item]));
  const hidden = new Set<string>(), settled = new Map<string, ActivityItem>();
  for (const claim of claims) {
    const { row, uuid, prompt_id: prompt } = claim;
    if (claims.some(other => other !== claim && (other.uuid === uuid || other.prompt_id === prompt))) continue;
    const event = matchPrompt(row.run_id, claim);
    if (!event) continue;
    const native = visible.get(eventKey(event));
    const id = `local-${row.id}`;
    const original = visible.get(id);
    if (native?.kind === "user" && !native.local && !native.outbox && original?.kind === "user") {
      settled.set(id, { ...native, id, at: original.at || native.at });
      hidden.add(native.id);
      remember?.(event, { request: row.id, input: { uuid, prompt_id: prompt }, run: row.run_id, conversation: row.conversation_id });
    }
  }
  return settled.size ? items.flatMap(item => settled.get(item.id) ?? (hidden.has(item.id) ? [] : [item])) : items;
}

const terminalReceipt = (item: ActivityItem) => (item as TerminalReceiptItem)[TERMINAL_RECEIPT] === true;
const evidenceOrder = (item: ActivityItem) => item.outbox ? 0 : item.local || terminalReceipt(item) ? 1 : 2;
type SeparateReceipt = { original: string; duplicate: boolean };

/** Remember only outgoing originals visible to this Activity. The composer
 * and journal are separate readers: neither one's absence releases a row.
 * Use preceding journal rows as its insertion point, not a later echo's time. */
function placeOriginals(positions: Map<string, OriginalRow>, items: readonly TranscriptItem[],
  active: ReadonlyMap<string, number>, removed: ReadonlySet<string>, conflicts: ReadonlySet<string>,
  journalTimes: ReadonlyMap<string, number>, separateReceipts: ReadonlyMap<string, SeparateReceipt>): TranscriptItem[] {
  for (const request of removed) positions.delete(`local-${request}`);
  // Keep the still-visible composer rows even as old settled positions age out.
  let excess = positions.size - 50;
  for (const id of positions.keys()) {
    if (excess <= 0) break;
    if (!active.has(id)) {
      positions.delete(id);
      excess--;
    }
  }
  const projected = new Map<string, ActivityItem>();
  const ordinary: TranscriptItem[] = [];
  const insertion = new Map<string, number>();
  const originals = new Map<string, ActivityItem>();
  const receipts = new Map<string, TranscriptItem[]>();
  for (const item of items) {
    const original = separateReceipts.get(item.id)?.original;
    if (original && positions.has(original)) {
      const evidence = receipts.get(original);
      if (evidence) evidence.push(item); else receipts.set(original, [item]);
      continue;
    }
    if (!outgoing(item) || (!active.has(item.id) && !positions.has(item.id))) {
      ordinary.push(item);
    } else {
      const previous = projected.get(item.id);
      if (!previous || evidenceOrder(item) > evidenceOrder(previous)) projected.set(item.id, item);
      if (!insertion.has(item.id) || item.outbox || terminalReceipt(item)) insertion.set(item.id, ordinary.length);
      if (item.outbox || terminalReceipt(item)) originals.set(item.id, item);
    }
  }
  // An undated legacy head has no wall-clock anchor. Place it with the
  // next dated FIFO entry rather than after that entry and newer history.
  const nextQueueTime = new Map<string, number>();
  let nextDated = 0;
  for (const [id, row] of [...originals].reverse()) {
    if (!row.outbox) continue;
    const at = active.get(id) ?? 0;
    if (at > 0) nextDated = at;
    else if (nextDated > 0) nextQueueTime.set(id, nextDated);
  }
  for (const [id, queuedAt] of active) {
    const at = nextQueueTime.get(id) ?? queuedAt;
    const item = projected.get(id);
    if (item && !positions.has(id)) {
      let index = insertion.get(id) ?? ordinary.length;
      // A restored queue can arrive after a newer reply or a context placeholder.
      // Only a journal observation can supply the time of preceding history.
      if (originals.has(id) && at > 0) {
        const prior = ordinary.findLastIndex(row => {
          const time = journalTimes.get(row.id) ?? 0;
          return time > 0 && time <= at;
        });
        index = prior + 1;
        if (prior < 0 && ordinary[0]?.kind === "context") index = 1;
      }
      const anchors = ordinary.slice(Math.max(0, index - 8), index).reverse().map(item => item.id);
      // Seed the original time and file metadata even if the exact journal
      // copy was already present on the first frame.
      positions.set(id, { item: originals.get(id) ?? item, anchors, index, at });
    }
  }
  const indexOf = new Map(ordinary.map((item, index) => [item.id, index]));
  const slots = new Map<number, { at: number; rows: TranscriptItem[] }[]>();
  for (const [id, original] of positions) {
    let item = projected.get(id);
    if (!item && original.item.local?.error && !active.has(id)) {
      // Delete and Retry retire a failed local row explicitly.
      positions.delete(id);
      ordinary.push(...(receipts.get(id) ?? []));
      continue;
    }
    if (!item && conflicts.has(id)) {
      const { id, kind, at, body, attachments } = original.item;
      item = { id, kind, at, body, attachments, receipt: tr("Delivery not confirmed"), receiptUnconfirmed: true };
    }
    if (item && (item.local?.error || conflicts.has(id) || evidenceOrder(item) >= evidenceOrder(original.item))) {
      const old = original.item;
      const files = item.attachments?.map((file, index) => {
        const previous = old.attachments?.[index];
        return previous?.name === file.name ? { ...previous, ...file } : file;
      }) ?? old.attachments;
      item = { ...item, at: old.at || item.at, queuedAt: old.queuedAt ?? item.queuedAt, attachments: files,
        echoBody: old.attachments?.length ? undefined : item.echoBody };
      original.item = item;
    } else {
      item = original.item;
      if (item.outbox?.state === "waiting") item = { ...item, outbox: { ...item.outbox, state: "reserved" } };
    }
    const anchor = original.anchors.find(key => indexOf.has(key));
    let index = anchor === undefined ? Math.min(original.index, ordinary.length) : indexOf.get(anchor)! + 1;
    const queued = originals.get(id)?.outbox || item.outbox;
    // History can fill in or replace the old window. A saved index may now
    // point into newer traffic. Bound dated receipts by the journal while
    // the composer remains authoritative for the order of its pending queue.
    if (original.at > 0) {
      const observed = journalTimes.get(id) ?? 0;
      if (observed > 0) original.at = Math.min(original.at, observed);
      const newer = queued ? -1 : ordinary.findIndex(row => (journalTimes.get(row.id) ?? 0) > original.at);
      const limit = newer < 0 ? ordinary.length : newer;
      const prior = ordinary.findLastIndex((row, atIndex) => {
        const time = journalTimes.get(row.id) ?? 0;
        return atIndex < limit && time > 0 && time < original.at;
      });
      const forkMarker = ordinary[prior + 1]?.id.startsWith("forked-") ? 1 : 0;
      index = Math.min(limit, Math.max(index, prior + 1 + forkMarker));
    }
    original.index = index;
    const settled = item.receipt && !item.receiptUnconfirmed && evidenceOrder(item) === 2;
    const evidence = receipts.get(id)?.filter(row => !settled || !separateReceipts.get(row.id)?.duplicate) ?? [];
    const entry = { at: queued ? 0 : original.at, rows: [item, ...evidence] };
    const slot = slots.get(index);
    if (slot) slot.push(entry); else slots.set(index, [entry]);
  }
  const result: TranscriptItem[] = [];
  for (let index = 0; index <= ordinary.length; index++) {
    const slot = slots.get(index);
    if (slot) {
      // Receipts may reach the same slot out of order. Sort dated receipts
      // in their slots and leave pending or undated entries in place.
      const dated = slot.filter(entry => entry.at > 0).sort((a, b) => a.at - b.at);
      let nextDated = 0;
      for (const entry of slot) result.push(...(entry.at > 0 ? dated[nextDated++] : entry).rows);
    }
    if (index < ordinary.length) result.push(ordinary[index]);
  }
  return result;
}

/** One display target only. Remember at most 50 local receipts and 1000 small
 * journal/display-key bindings; never retain another session's transcript.
 * Rust may drop its local row before the corresponding activity batch arrives. */
export function createTranscriptProjection() {
  const recent = new Map<string, LocalMessage>(), bindings = new Map<string, string>(), outboxRequests = new Map<string, OutboxIdentity>();
  const positions = new Map<string, OriginalRow>();
  const directProofs = new Map<string, DirectProof>();
  const trim = <T>(map: Map<string, T>, limit: number) => { while (map.size > limit) map.delete(map.keys().next().value!); };
  const trimBindings = () => {
    for (const [key, proof] of directProofs) {
      if (positions.has(`local-${proof.request}`)) continue;
      directProofs.delete(key);
      bindings.delete(key);
    }
    while (bindings.size > 1000) { const key = bindings.keys().next().value!; bindings.delete(key); directProofs.delete(key); }
  };
  return {
    reset() { recent.clear(); bindings.clear(); outboxRequests.clear(); positions.clear(); directProofs.clear(); },
    build(given: readonly ActivityEvent[], summary?: Record<string, unknown>, local: readonly LocalMessage[] = [],
      routes: readonly RouteActivity[] = [], outbox: readonly OutboxItem[] = [], changes: OriginalChanges = {}): TranscriptItem[] {
      const detailed = changes.detailed ?? true;
      const detached = detachedHistory(summary, detailed);
      if (detached) return detached;
      const discarded = new Set(changes.removed);
      const nativeDiscarded = new Set(changes.removedNative);
      local = local.filter(row => !discarded.has(row.id));
      given = given.filter(event => !nativeDiscarded.has(opencodePromptId(event) ?? ""));
      const scope = changes.terminalScope;
      if (scope) {
        const foreign = (row: OutboxIdentity) => row.run_id !== scope.run_id || row.conversation_id !== scope.conversation_id;
        for (const [id, row] of recent) if (row.source === "zerus_terminal_status" && foreign(row)) discarded.add(id);
        for (const [id, row] of outboxRequests) if (row.terminalOnly && foreign(row)) discarded.add(id);
      }
      for (const id of discarded) recent.delete(id);
      const sent = new Set(local.filter(row => row.status === "sent").map(row => row.id));
      const queued = outbox.filter(row => !sent.has(row.request_id) && !discarded.has(row.request_id));
      const terminalOnly = (changes.terminalOnly ?? []).filter(row => !discarded.has(row.request_id)
        && !!row.run_id && !!row.conversation_id);
      for (const item of outbox) if (!item.target_changed && !discarded.has(item.request_id)) {
        outboxRequests.set(item.request_id, { run_id: item.run_id, conversation_id: item.conversation_id });
      }
      for (const row of local) if (row.source !== "hgs_voice" && (row.status !== "error" || row.uncertain)) {
        outboxRequests.set(row.id, { run_id: row.run_id, conversation_id: row.conversation_id,
          terminalOnly: row.source === "zerus_terminal_status" ? "local" : undefined });
      }
      for (const row of terminalOnly) outboxRequests.set(row.request_id, {
        run_id: row.run_id, conversation_id: row.conversation_id, terminalOnly: "queue",
      });
      for (const id of discarded) outboxRequests.delete(id);
      const live = new Set([...outbox.map(row => row.request_id), ...local.map(row => row.id),
        ...terminalOnly.map(row => row.request_id)]);
      let excess = [...outboxRequests.keys()].filter(id => !live.has(id)).length - 50;
      for (const id of outboxRequests.keys()) {
        if (excess <= 0) break;
        if (!live.has(id)) { outboxRequests.delete(id); excess--; }
      }
      for (const row of local) { recent.set(row.id, row); }
      trim(recent, 50);
      const present = new Set(local.map(row => row.id));
      const bound = new Set(bindings.values());
      const missing = [...recent.values()].filter(row => !present.has(row.id) && row.status !== "error" && row.source !== "hgs_voice"
        // A retired in-flight row has no receipt identity. If Rust removed
        // it against native history, redisplaying it would duplicate that history.
        && (row.source !== OPENCODE_SOURCE || row.status === "sent"));
      // A confirmed local receipt can leave Rust's view one batch before its
      // journal event. Keep that one row through the handoff, without actions.
      const waiting = missing.filter(row => !bound.has(`local-${row.id}`));
      const bindingOnly = missing.filter(row => bound.has(`local-${row.id}`));
      const exact = new Set([...outboxRequests.keys(), ...recent.keys()]);
      const history = mergeMessages(given, summary);
      let provider = agyDelivery(mergeAttachmentMessages(mergeProvider(history, summary), summary, undefined, exact));
      // The direct terminal row can retire against an exact attachment receipt
      // before any matching prompt event appears in the journal window.
      const attachmentPage = Array.isArray(summary?.attachment_messages) ? summary.attachment_messages as ActivityEvent[] : [];
      if (attachmentPage.length) {
        const recorded = new Set(provider.flatMap(event => {
          const id = outboxReceiptId(event), target = id && outboxRequests.get(id);
          return id && target && exactOutboxScope(event, target, summary) ? [id] : [];
        }));
        const copies = new Map<string, ActivityEvent | undefined>();
        for (const event of attachmentPage) {
          const id = outboxReceiptId(event), target = id && outboxRequests.get(id);
          if (!id || !target || target.terminalOnly !== "local" || recorded.has(id)
            || event.codex_terminal === true || event.source !== "hgs_delivery" || !exactOutboxScope(event, target, summary)
            || !event.attachments?.length || !receiptFiles(id, event.attachments)) continue;
          copies.set(id, copies.has(id) ? undefined : event);
        }
        if (copies.size) provider = [...provider, ...[...copies.values()].filter(event => event !== undefined)];
      }
      const conflicts = new Set<string>();
      const keyFor = (event: ActivityEvent, key: string) =>
        JSON.stringify([event.run_id ?? summary?.run_id, event.conversation_id ?? summary?.conversation_id, key]);
      const prior = new Map([...directProofs.values()].filter(proof => positions.has(`local-${proof.request}`))
        .map(proof => [proof.request, proof]));
      const remember: RememberDirectProof = (event, proof) => {
        const key = keyFor(event, eventKey(event));
        bindings.set(key, `local-${proof.request}`);
        directProofs.set(key, proof);
      };
      const matchPrompt = summary && directProofs.size ? directClaudePromptMatcher(provider, summary) : undefined;
      const proofAllowed = (event: ActivityEvent, id: string, proof: DirectProof) => {
        if (!positions.has(id) || event.conversation_id !== proof.conversation) return false;
        const current = recent.get(proof.request);
        if (current && (current.status !== "sent" || current.uncertain || current.source
          || current.run_id !== proof.run || current.conversation_id !== proof.conversation
          || (current.claude_native_input ? !sameClaudeInput(current.claude_native_input, proof.input) : !proof.receipt))) return false;
        for (const row of recent.values()) {
          if (row.id !== proof.request && row.claude_native_input
            && (row.claude_native_input.uuid === proof.input.uuid || row.claude_native_input.prompt_id === proof.input.prompt_id)) return false;
        }
        return matchPrompt?.(proof.run, proof.input, !!proof.receipt, id, event) === event;
      };
      const cached: CachedDirectProof = (event, request, input, run) => {
        const key = keyFor(event, eventKey(event)), id = `local-${request}`, proof = directProofs.get(key);
        return event.activity_display_key === id && proof?.request === request
          && proof.run === run && sameClaudeInput(proof.input, input);
      };
      // The exact Codex prompt can beat the attachment page (and that page
      // can later rotate out). Its terminal text includes private host paths.
      // Keep the author's text on the already bound row. Only a receipt can
      // supply an openable file reference, never a path from the prompt.
      const attachmentText = new Map<string, string>();
      for (const row of [...queued, ...terminalOnly]) {
        if ("target_changed" in row && row.target_changed) continue;
        if (row.attachments?.length && row.text !== undefined) attachmentText.set(row.request_id, row.text);
      }
      const aliased = bindOriginals(provider, outboxRequests, summary, conflicts, prior).map(event => {
        const request = codexTerminalReceiptId(event);
        if (request && outboxRequests.has(request) && event.activity_display_key === `local-${request}` && !event.attachments?.length
          && !conflicts.has(event.activity_display_key) && !event.inherited_from && (!event.attachment_request_id || event.attachment_request_id === request)) {
          const previous = positions.get(event.activity_display_key)?.item;
          const text = attachmentText.get(request) ?? (previous?.attachments?.length
            ? previous.outbox ? previous.outbox.text : previous.body : undefined);
          if (text !== undefined) return { ...event, detail: text, message_text: text, message_text_truncated: false };
        }
        if (event.activity_display_key || outboxReceiptId(event)) return event;
        const key = keyFor(event, eventKey(event)), id = bindings.get(key);
        if (!id || conflicts.has(id)) return event;
        const proof = directProofs.get(key);
        if (proof && !proofAllowed(event, id, proof)) return event;
        // A receipt can leave the window or be replaced by a conflicting claim.
        // Keep the files on the native row that previously proved their request.
        return { ...(proof?.receipt ? withReceiptFiles(event, proof.receipt) : event), activity_display_key: id };
      });
      const directClaude = directClaudeAttachmentReceipts(summary);
      let events = mergeLocal(aliased, [...local, ...waiting].filter(row => !conflicts.has(`local-${row.id}`)),
        bindingOnly.filter(row => !conflicts.has(`local-${row.id}`)), true, new Set(directClaude.map(receipt => receipt.message_id)));
      events = events.map(event => {
        const key = keyFor(event, typeof event.activity_journal_key === "string" ? event.activity_journal_key : eventKey(event));
        if (typeof event.activity_display_key === "string") bindings.set(key, event.activity_display_key);
        return event;
      });
      if (conflicts.size) events.push(...local.filter(row => conflicts.has(`local-${row.id}`)).map(localEvent));
      const files = mergeDirectClaudeAttachments(mergeAttachmentMessages(events, summary, undefined, exact),
        directClaude, summary, scope, remember, cached, prior);
      const timeline = mergeRoutes(files, routes);
      const originals = [...local, ...missing];
      const verified = mergeCodexQueueReceipts(timeline, summary, originals, receiptFiles);
      const items = transcriptItems(verified, summary, !provider.length, detailed);
      // Waiting entries appear at the live end in FIFO order. Legacy
      // entries without a timestamp keep their place as well.
      for (const row of queued) items.push({ id: `local-${row.request_id}`, kind: "user", at: timeText(row.queued_at), queuedAt: row.queued_at,
        body: row.text ?? row.preview, attachments: attachments({ attachments: row.attachments }), outbox: row });
      for (const row of terminalOnly) {
        const receipt: TerminalReceiptItem = {
          id: `local-${row.request_id}`, kind: "user", at: timeText(row.queued_at ?? undefined),
          body: row.text ?? row.preview, attachments: attachments({ attachments: row.attachments }),
          receipt: tr("Sent"), receiptHint: tr(TERMINAL_SUBMITTED), terminalReceipt: true, [TERMINAL_RECEIPT]: true,
        };
        items.push(receipt);
      }
      const active = new Map([
        ...terminalOnly.map(row => [`local-${row.request_id}`, row.queued_at ?? 0] as const),
        ...queued.map(row => [`local-${row.request_id}`, row.queued_at ?? 0] as const),
        ...local.filter(row => row.source !== "hgs_voice").map(row => [`local-${row.id}`, row.submitted_at] as const),
      ]);
      if (!active.size && !positions.size) {
        trimBindings();
        return groupCodexActivity(items, verified, summary, scope, discarded);
      }
      // Native transcript rows have occurrence times even without journal
      // sequence numbers. They also anchor outgoing rows inserted around them.
      const journalTimes = new Map(provider.filter(event => opencodePromptId(event)
        || (eventAt(event) > 0 && PROVIDER_SOURCES.has(event.source ?? ""))
        || (Number.isSafeInteger(event.seq) && event.seq! > 0
          && (!event.source || event.source === "journal" || event.source === "dsh_native"
            || (event.source === "zerus_advisor" && event.type === "Notification"
              && (event.advisor_assignment || event.advisor_consultation)))))
        .map(event => [keyFor(event, eventKey(event)), eventAt(event)]));
      const displayTimes = new Map<string, number>(), separateReceipts = new Map<string, SeparateReceipt>();
      for (const event of verified) {
        const key = eventKey(event);
        const display = typeof event.activity_display_key === "string" ? event.activity_display_key : key;
        if ((event as QueueReceiptEvent)[CODEX_QUEUE_RECEIPT]) {
          displayTimes.set(display, eventAt(event));
          continue;
        }
        if (event.source === "hgs_delivery") {
          if (event.message_id && display === key) {
            const proof = prior.get(event.message_id);
            separateReceipts.set(display, {
              original: `local-${event.message_id}`, duplicate: !!proof?.receipt && sameDirectReceipt(event, proof),
            });
          }
          continue;
        }
        const at = journalTimes.get(keyFor(event, typeof event.activity_journal_key === "string" ? event.activity_journal_key : key));
        if (at !== undefined) displayTimes.set(display, at);
      }
      const placed = placeOriginals(positions, items, active, discarded, conflicts, displayTimes, separateReceipts);
      const grouped = groupCodexActivity(placed, verified, summary, scope, discarded);
      const projected = hideProvenClaudeCopies(grouped, verified, summary, originals, scope, remember);
      trimBindings();
      return compactTransportCopies(projected, verified, terminalOnly, originals, detailed, summary, scope);
    },
  };
}

/**
 * The projections of one open Activity: the session's and its open child's.
 * Each starts over when its own display target changes, so a child shows no
 * other row's receipts and a brief visit to a child leaves its parent's handoff
 * in place. Showing another session drops both; the bound is each projection's.
 */
export function createActivityProjections() {
  const session = createTranscriptProjection(), child = createTranscriptProjection();
  let sessionTarget: string | undefined, childTarget: string | undefined;
  return (isChild: boolean, target: string | undefined, ...view: Parameters<typeof session.build>) => {
    if (isChild && target !== childTarget) { child.reset(); childTarget = target; }
    if (!isChild && target !== sessionTarget) { session.reset(); child.reset(); sessionTarget = target; }
    return (isChild ? child : session).build(...view);
  };
}
