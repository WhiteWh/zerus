import { bus as noticeBus } from "./notices";
import { batch, createMemo, createRoot, createSignal } from "solid-js";
import * as bridge from "../bridge";
import { notify } from "./actions";
import { suggestions } from "./suggestions";
import { anyHidden, documentVisibility, type PageVisibility } from "./visibility";
import type { Timers } from "./terminal";
import type { Answer, ClearControl, ColdPrompt, ComposerView, InboxRemoveReply, Inspect, SendReply, SessionRef, StartQuestion } from "../types";
import { DRAFT_KEPT, earlierInputDraftStatus, EARLIER_INPUT_UNOBSERVED, sendErrorText } from "../ui/sessions/send-error";
import { trNoop, tr } from "../i18n";

// The open composer (Qt MessageComposer) over the Rust hub. The webview owns
// the text while the user types: edits go to Rust 250 ms after the last key,
// on blur and before any attach, paste, remove or send, each with a growing
// `rev` and the `text_epoch` the text is based on (Rust ignores an edit over
// older text). While the view has an error, an uncertain mark or a failed
// local row every key goes at once, since Rust may change the text itself
// then. Rust owns the attachments and the delivery state, and a growing
// `text_epoch` hands the text back (a load, an attach or remove, an Undo, a
// delivery's end, a refused change).
//
// The editor is read-only (Qt's `locked`, MessageComposer.cpp:1148-1149):
// while another session's composer opens; while an attach or paste runs (one
// at a time, as Qt's synchronous attach); during a remove or Undo until a
// view with a higher epoch arrives; while a send or an answer is on its way
// and until Rust's view takes the lock over (sending, waiting) or hands the
// text back; while the cold cache or start question is open (it keeps the
// epoch, so closing it unlocks); while Rust says the draft is not loaded, is
// sending, attaching or waiting; and while the session status blocks input.
//
// Every call keeps the handle it started on. A reply that arrives after
// another composer opened changes nothing there: its notice still shows, a
// question it asks is answered Cancel, and the rest is dropped.

export const EDIT_MS = 250;
export const MAX_TEXT_BYTES = 64 * 1024;
/** Qt refuses a pasted image above this many pixels (MessageComposer.cpp:394; core `MAX_IMAGE_PIXELS`). */
export const MAX_PIXELS = 32_000_000;
export const TOO_LONG = trNoop("Message exceeds 64 KiB.");
export const CHECKING_SESSION = trNoop("Checking the session…");
/**
 * The draft store's refused-save error, `drafts::NOT_RECORDED` in client
 * core: the one core status text shown translated, since it tells the user
 * what to do. Other core status text keeps its source form.
 */
export const DRAFTS_NOT_RECORDED = trNoop("Drafts are not being saved: their earlier versions could not be recorded. Check access to the Zerus data folder, then use Retry in Saved drafts.");
const QUEUE_SAVE_REFUSED = trNoop("The draft could not be queued. Its text is still in the editor.");
const QUEUE_FULL = trNoop("The local message queue is full. The draft is still in the editor.");
const RESTORE_EDIT_FAILED = trNoop("The latest draft edit could not be saved. Restore was refused and the original is still queued.");
const QUEUE_EDIT_FAILED = trNoop("The latest draft edit could not be saved. The queue was left unchanged.");
const RETURNED_FOLLOW_UPS = trNoop("The queued follow-ups are back in Codex's input as an unsent draft. Submit or clear them in Terminal.");
const COMPOSER_STATUS_SOURCES: readonly string[] = [
  DRAFTS_NOT_RECORDED,
  RETURNED_FOLLOW_UPS,
  trNoop("The compaction result is still unknown. Check Terminal."),
  QUEUE_SAVE_REFUSED,
  QUEUE_FULL,
  CHECKING_SESSION,
  trNoop("This session cannot queue messages in Zerus. Wait for the agent to become ready."),
  trNoop("The original session changed. The draft is still in the editor."),
  trNoop("Queued in Codex"),
  trNoop("The queue changed. Review the current messages before trying again."),
  trNoop("The local message queue is full."),
  TOO_LONG,
  trNoop("Submitted to OpenCode"),
  trNoop("Update hgs on this computer to queue messages. The draft stays in the editor."),
];
const coreText = (text: string) => COMPOSER_STATUS_SOURCES.includes(text) ? tr(text) : sendErrorText(text);
const TOO_LARGE = trNoop("Image is too large. Use an image below 32 megapixels.");
const UNREADABLE = trNoop("Could not read the pasted image.");
/** How long the disabled Send's hint shows (Qt's QToolTip, MessageComposer.cpp:817). */
const HINT_MS = 5000;

export interface ComposerPort {
  open(session: SessionRef | undefined): Promise<ComposerView | null>;
  edit(handle: number, rev: number, epoch: number, text: string, position: number, anchor: number): Promise<void>;
  pick(handle: number, start: number, end: number): Promise<void>;
  /** Attaches files by path, their references going where `start..end` is (composer_attach). */
  attach(handle: number, paths: string[], start: number, end: number): Promise<void>;
  pasteImage(handle: number, png: Uint8Array, start: number, end: number): Promise<void>;
  send(handle: number, rev: number, epoch: number, text: string, position: number, anchor: number): Promise<SendReply>;
  removeWaiting(handle: number, requestId: string, intent?: import("../types").WaitingRemovalIntent): Promise<ComposerView>;
  confirmWaiting(handle: number, requestId: string): Promise<ComposerView>;
  push(handle: number, rev: number, epoch: number, text: string, position: number, anchor: number): Promise<SendReply>;
  sendNow(queueId: string | null): Promise<boolean>;
  answer(token: number, answer: Answer): Promise<SendReply>;
  remove(handle: number, index: number): Promise<void>;
  undo(handle: number): Promise<void>;
  dismissCompactionNotice(handle: number, requestId: string): Promise<void>;
  allowRetry(handle: number): Promise<void>;
  cancelSend(handle: number): Promise<void>;
  /** Resolves to the Stop's number (0 for none) for a later refusal. */
  interrupted(handle: number): Promise<number | void>;
  /** That Stop's interrupt was refused: its prompt is not given back (zerus-5wmh.13.4, zerus-btmir). */
  interruptFailed(stop: number): Promise<void>;
  clear(handle: number, run: string, conversation: string, dismiss: boolean, delay?: import("./endActionBusy").EndReference): Promise<SendReply>;
  refresh(handle: number): Promise<void>;
  /** Opens a draft attachment by its `zerus-file` path: null when it opened, else a notice; rejects with why not (Task 9). */
  openAttachment(path: string): Promise<string | null>;
  /** A local row's Retry, Delete and Check (src-tauri `local_retry`, `local_delete`, `local_inspect`). */
  localRetry(handle: number, id: string): Promise<SendReply>;
  localDelete(handle: number, id: string): Promise<void>;
  localInspect(handle: number, id: string): Promise<Inspect | null>;
  /** U35 Cancel on a held row, and Send it on the Terminal draft bar (src-tauri composer/held.rs): false when nothing started. */
  heldCancel?(handle: number, requestId: string): Promise<boolean>;
  draftSubmit?(handle: number): Promise<boolean>;
  /** Remove of a not-delivered OpenCode message (src-tauri `inbox_remove`). */
  inboxRemove(handle: number, run: string, conversation: string, messageId: string): Promise<InboxRemoveReply>;
}

/** Image decoding for pastes that are not PNG; tests pass their own. */
export interface Images {
  size(blob: Blob): Promise<{ width: number; height: number }>;
  png(blob: Blob): Promise<Uint8Array>;
}

/** Window notices (store/actions.ts `notify`); tests pass their own. */
export type Notices = (tone: "error" | "info", text: string, sticky: boolean) => void;

const browserImages: Images = {
  async size(blob) {
    const bitmap = await createImageBitmap(blob);
    const size = { width: bitmap.width, height: bitmap.height };
    bitmap.close();
    return size;
  },
  async png(blob) {
    const bitmap = await createImageBitmap(blob);
    const canvas = new OffscreenCanvas(bitmap.width, bitmap.height);
    canvas.getContext("2d")!.drawImage(bitmap, 0, 0);
    bitmap.close();
    return new Uint8Array(await (await canvas.convertToBlob({ type: "image/png" })).arrayBuffer());
  },
};

const realTimers: Timers = { now: () => performance.now(), later: (fn, ms) => { const id = setTimeout(fn, ms); return () => clearTimeout(id); } };
const appNotices: Notices = (tone, text, sticky) => { notify(tone, text, sticky); };
const utf8 = new TextEncoder();

import { draftKey } from "./draftKeys";
export { draftKey, nameDraftKey } from "./draftKeys";

export type Dialog =
  | { kind: "cold"; token: number; prompt: ColdPrompt; queued?: { id: string; preview: string } }
  | { kind: "start"; token: number; question: StartQuestion }
  /** The Clear session dialog keeps the control it showed; the confirm sends its identity back. */
  | { kind: "clear"; control: ClearControl };

/** The status line (Qt's updateControls 1200-1204): text and whether it is in the error colour. */
export interface StatusLine { text: string; error: boolean; multiline?: boolean; compactionNoticeId?: string }

/**
 * The status line from Rust's view, the composer's own error and the length
 * of the text being typed. Rust orders storage error, waiting, the draft's
 * notice and the attachment reason above the length; the session status and
 * the block reason come after it.
 */
export function statusLine(v: ComposerView | undefined, own: string | undefined, tooLong: boolean, hasDraft = !!(v?.text || v?.attachments.length)): StatusLine {
  if (v?.waiting) return { text: v.status, error: v.status_error };
  if (own) return { text: own, error: true };
  if (!v) return tooLong ? { text: tr(TOO_LONG), error: true } : { text: "", error: false };
  const below = v.status === "" || v.status === TOO_LONG || v.status === v.session_status || v.status === v.unavailable_reason;
  if (below && hasDraft && v.ordinary_send_block && !v.uncertain && !v.delivery_pending && !tooLong) {
    return { text: coreText(v.ordinary_send_block), error: false };
  }
  if (hasDraft && v.earlier_input_held && !v.uncertain && !v.delivery_pending) {
    return { text: v.previous_message_pending === true ? tr(DRAFT_KEPT) : tr("%1 %2", tr(DRAFT_KEPT), tr(EARLIER_INPUT_UNOBSERVED)),
      error: true, multiline: true };
  }
  if (v.compaction_notice_id) return {
    text: tr("Compaction was not confirmed. Check Terminal; your draft was kept without sending."),
    error: true, multiline: true, compactionNoticeId: v.compaction_notice_id,
  };
  const definiteDraftStatus = hasDraft && v.status_error && !v.uncertain && !v.delivery_pending
    ? earlierInputDraftStatus(v.status, v.previous_message_pending) : "";
  if (definiteDraftStatus) return { text: definiteDraftStatus, error: v.previous_message_pending !== false, multiline: true };
  if (!below) return { text: coreText(v.status), error: v.status_error };
  if (tooLong) return { text: tr(TOO_LONG), error: true };
  if (hasDraft && v.previous_message_pending === true && !v.offers_native_queue && !v.uncertain && !v.delivery_pending && v.available && !v.session_status) {
    return { text: tr(DRAFT_KEPT), error: false, multiline: true };
  }
  // Rust's length check may still see older text: the next item then.
  const text = v.status === TOO_LONG ? v.session_status || v.unavailable_reason : v.status;
  return { text: text === RETURNED_FOLLOW_UPS ? tr(text) : text,
    error: text !== "" && text === v.session_status && v.session_status_error };
}

/**
 * The composers with a call of one kind under way, as a signal: each call
 * locks only its own composer, also after the user went to another one and
 * back while it runs.
 */
function handleSet() {
  const [handles, setHandles] = createSignal<ReadonlySet<number>>(new Set(), { equals: false });
  return {
    has: (h: number) => handles().has(h),
    add: (h: number) => setHandles((all) => new Set(all).add(h)),
    remove: (h: number) => setHandles((all) => { const next = new Set(all); next.delete(h); return next; }),
  };
}

export type ClearDriver = (session: SessionRef | undefined, control: ClearControl, execute: (reference: import("./endActionBusy").EndReference, key: string) => Promise<SendReply>) => Promise<SendReply | undefined>;
export function createComposer(port: ComposerPort, timers: Timers = realTimers, images: Images = browserImages, notices: Notices = appNotices, sent: (key: string) => void = () => {}, delayClear?: ClearDriver) {
  const [view, setView] = createSignal<ComposerView | undefined>();
  const [removedWaiting, setRemovedWaiting] = createSignal<{ key: string; ids: readonly string[] }>();
  const [text, setText] = createSignal("");
  /** `start` is the anchor and `end` the cursor position (Qt's anchor and position); start may follow end. */
  const [selection, setSelection] = createSignal({ start: 0, end: 0 });
  /** The composers whose attach or paste runs. */
  const pending = handleSet();
  /** The composer's own error (a refused paste), Qt's `showError`: it stays until a hand-back, a send or Allow retry. */
  const [error, setError] = createSignal<string | undefined>();
  const [dialog, setDialog] = createSignal<Dialog | undefined>();
  /** The epoch a remove, Undo or refused send waits to see exceeded. */
  const [handBack, setHandBack] = createSignal<number | undefined>();
  /** The composers whose send, Retry or answer call is on its way. */
  const calling = handleSet();
  /** Opens under way: the editor stays read-only, so no key is typed into the composer being left. */
  const [opening, setOpening] = createSignal(0);
  /** Quit has asked for the last text: freeze typing while its bounded handshake runs. */
  const [closing, setClosing] = createSignal(false);
  /** Edits already handed to IPC, including a composer left meanwhile. */
  const edits = new Set<Promise<void>>();
  const editFailures = new Set<number>();
  /** A send started: locked until Rust's view shows it (sending, waiting) or hands the text back. */
  const [starting, setStarting] = createSignal(false);
  /** The disabled Send's hint (Qt shows the status as a tooltip at the editor). */
  const [hint, setHint] = createSignal<string | undefined>();
  const [queuedAnnouncement, setQueuedAnnouncement] = createSignal<number>();
  let rev = 0;
  let epoch = 0;
  // The command reply can consume the editor before the next draft_keys
  // frame. Remember the transition once for the list, never for delivery.
  let submittedDraft: string | undefined;
  let dirty = false;
  /** The last draft offer this webview considered (`takeOffer`). */
  let offered = 0;
  let timer: (() => void) | undefined;
  let hintTimer: (() => void) | undefined;
  /** The draft key of the session last opened; a view of another composer is an older answer. */
  let expected: string | undefined;
  let openedSession: SessionRef | undefined;
  const [retired, setRetired] = createSignal(false);
  const retiredSession = () => !!view() && retired();
  let suggestionKey = "";
  let opens = 0;
  let inFlight = 0;
  /** The newest envelope view while an open runs: it may be older than the open's answer. */
  let held: ComposerView | undefined;

  const handle = () => view()?.handle;
  /** Over 64 KiB of UTF-8, measured once per text: a UTF-16 unit is 1 to 3 bytes, so most texts need no encoding. */
  const tooLong = createMemo(() => {
    const t = text();
    if (t.length * 3 <= MAX_TEXT_BYTES) return false;
    if (t.length > MAX_TEXT_BYTES) return true;
    return utf8.encode(t).length > MAX_TEXT_BYTES;
  });
  const question = () => { const d = dialog(); return d?.kind === "cold" || d?.kind === "start"; };
  /** Qt's `operationLocked`: everything but the session status's lock. */
  const operationLocked = () => {
    const v = view();
    const h = v?.handle;
    return closing() || opening() > 0 || (h !== undefined && (pending.has(h) || calling.has(h))) || handBack() !== undefined || starting() || question()
      || !v?.loaded || v.attaching || v.sending || !!v.recording || !!v.waiting;
  };
  const locked = () => operationLocked() || !!view()?.session_blocks_input;
  const ordered = () => { const s = selection(); return { start: Math.min(s.start, s.end), end: Math.max(s.start, s.end) }; };
  /** Rust may change the text itself: an error, an uncertain mark or a failed local row. */
  const immediate = () => { const v = view(); return !!v && (v.status_error || v.uncertain || v.local.some((row) => row.status === "error")); };
  const hasContent = () => text().trim() !== "" || (view()?.attachments.length ?? 0) > 0;
  const ordinaryInputHeld = () => !!view()?.earlier_input_held || view()?.previous_message_pending === true;
  const waitingMessages = () => opening() > 0 ? [] : view()?.waiting_in_zerus ?? [];
  // Only the visible head can ask. Repeated observations of the same
  // message never reopen a dismissed dialog or reset keyboard focus.
  let offeredQueue: string | undefined;
  function reviewColdQueue(request?: string) {
    const v = view(), head = waitingMessages()[0], ask = v?.cold_queue;
    const ready = ask && head && head.request_id === ask.request_id && head.state === "waiting"
      && !head.target_changed && v.input_visible !== false && !ordinaryInputHeld();
    const d = dialog();
    if (d?.kind === "cold" && d.queued && (!ready || d.token !== ask.token || d.queued.id !== head.request_id)) dropDialog();
    if (!ready || dialog() || operationLocked() || (request ? request !== head.request_id : offeredQueue === head.request_id)) return;
    offeredQueue = head.request_id;
    setDialog({ kind: "cold", token: ask.token, prompt: ask.prompt, queued: { id: head.request_id, preview: head.preview } });
  }
  const canSubmitDraft = () => {
    const v = view();
    if (!v || retiredSession() || !v.loaded || !v.available || v.uncertain || v.input_visible === false || locked() || tooLong() || !hasContent()) return false;
    return !(v.attachments.length > 0 && !v.attachments_available);
  };
  const directSendEnabled = () => canSubmitDraft() && !ordinaryInputHeld() && waitingMessages().length === 0;
  /** Send chooses between immediate submission and the durable local queue in Rust. */
  const sendAvailability = createMemo(() => {
    const offersOutbox = view()?.offers_outbox;
    if (view()?.ordinary_send_block || !(offersOutbox ? canSubmitDraft() : directSendEnabled())) return "unavailable";
    return offersOutbox && waitingMessages()[0]?.state === "reserved" ? "outbox-reserved" : "ready";
  });
  const sendEnabled = () => sendAvailability() === "ready";
  /** Qt adds the push action to this message field only (MessageComposer.cpp:841-853). */
  const pushEnabled = () => !retiredSession() && !closing() && opening() === 0 && !!view() && !view()?.subagent && view()?.input_visible !== false;
  /** The old session's queue must not remain actionable while its successor opens. */
  const queue = () => opening() > 0 ? null : view()?.queue ?? null;
  /** The message a Compact and continue holds (zerus-pabah): like the queue, the open composer's own, never a successor's while it opens. */
  const heldNow = () => opening() > 0 ? null : view()?.held ?? null;
  /** U35: what hgs holds for the open composer's session, never a successor's while it opens. */
  const heldInputs = () => opening() > 0 ? [] : view()?.held_inputs ?? [];
  /** The open run's Terminal draft, likewise. */
  const terminalDraft = () => opening() > 0 ? null : view()?.terminal_draft ?? null;
  /** A held-row Cancel or Send it under the composer it started on; a rejected call says why. */
  async function heldCall(call: (h: number) => Promise<boolean> | undefined) {
    const h = handle();
    if (h === undefined || closing() || opening() > 0) return;
    try { await call(h); }
    catch (e) { notices("error", typeof e === "string" ? e : e instanceof Error ? e.message : String(e), true); }
  }

  /** The composer goes or changes: its open question answers Cancel, as its modal dialog would. */
  function dropDialog() {
    const d = dialog();
    setDialog(undefined);
    if (d && d.kind !== "clear") void port.answer(d.token, { kind: "cancel" }).catch(() => {});
  }

  function apply(next: ComposerView | undefined) {
    let rebaseEdit = false;
    batch(() => {
      if (!next) {
        submittedDraft = undefined;
        timer?.();
        timer = undefined;
        dirty = false;
        setView(undefined);
        setHandBack(undefined);
        setStarting(false);
        setError(undefined);
        dropDialog();
        return;
      }
      const previous = view();
      // Both a command response and a batch can carry the queue. A late
      // response must never undo a reservation, even when it has no binding.
      if (previous?.handle === next.handle && previous.key === next.key
        && (previous.queue_revision ?? 0) > (next.queue_revision ?? 0)) return;
      if (next.handle !== previous?.handle) {
        submittedDraft = undefined;
        offeredQueue = undefined;
        epoch = 0;
        rev = next.rev;
        dirty = false;
        timer?.();
        timer = undefined;
        setHandBack(undefined);
        setStarting(false);
        setError(undefined);
        dropDialog();
      }
      setView(next);
      if (next.text_epoch > epoch) {
        const submitted = previous?.handle === next.handle && previous.key === next.key
          && (next.confirmed_send_epoch === next.text_epoch || next.waiting_in_zerus?.some(
            item => !previous.waiting_in_zerus?.some(old => old.request_id === item.request_id)));
        submittedDraft = submitted ? next.key : undefined;
        rebaseEdit = next.confirmed_send_epoch === next.text_epoch && rev > next.rev && text() !== previous?.text;
        epoch = next.text_epoch;
        setHandBack(undefined);
        setStarting(false);
        rev = Math.max(rev, next.rev);
        dirty = rebaseEdit;
        if (!rebaseEdit) {
          setText(next.text);
          setSelection({ start: next.anchor, end: next.position });
        }
        setError(undefined);
      }
      if (next.sending || next.waiting) setStarting(false);
      takeOffer(next);
      if (!opening()) reviewColdQueue();
    });
    if (rebaseEdit) void flush();
  }

  /**
   * Qt's offerDraft from Rust (zerus-5wmh.13.4): the interrupted prompt goes
   * into this field once, only while it is still empty and nothing typed is
   * on its way (zerus-c0xz8). It then reaches Rust as an ordinary edit, so
   * the text the person typed meanwhile always wins.
   */
  function takeOffer(next: ComposerView) {
    const offer = next.offer;
    if (!offer || offer.id === offered) return;
    offered = offer.id;
    if (dirty || next.text_epoch !== epoch || text().trim() !== "" || next.attachments.length > 0 || operationLocked()) return;
    setText(offer.text);
    setSelection({ start: offer.text.length, end: offer.text.length });
    changed();
  }

  /** A view from the batch envelope: only the composer last opened, and after any open under way. */
  function receive(next: ComposerView) {
    if (inFlight > 0) { held = next; return; }
    if (expected === undefined || (next.key !== expected && next.handle !== handle())) return;
    apply(next);
  }

  async function flush(): Promise<boolean> {
    timer?.();
    timer = undefined;
    const h = handle();
    if (!dirty || h === undefined) return true;
    dirty = false;
    const s = selection();
    let write: Promise<void> | undefined;
    try {
      write = port.edit(h, rev, epoch, text(), s.end, s.start);
      edits.add(write);
      await write;
      return true;
    } catch { editFailures.add(h); return false; }
    finally { if (write) edits.delete(write); }
  }

  /** The page acknowledges quit only after its last edit has reached Rust. */
  async function flushForExit() {
    setClosing(true);
    await flush();
    await Promise.allSettled([...edits]);
  }

  function changed() {
    submittedDraft = undefined;
    rev++;
    const h = handle();
    if (h !== undefined) editFailures.delete(h);
    dirty = true;
    timer?.();
    timer = undefined;
    if (immediate()) void flush();
    else timer = timers.later(() => { void flush(); }, EDIT_MS);
  }

  function showHint(textToShow: string) {
    hintTimer?.();
    setHint(textToShow);
    hintTimer = timers.later(() => { hintTimer = undefined; setHint(undefined); }, HINT_MS);
  }

  /** Opens the Clear session dialog with the control shown now or an unselected row's inspected control. */
  function openClear(inspected?: ClearControl) {
    const control = inspected ?? view()?.clear;
    if (control?.enabled && !dialog()) setDialog({ kind: "clear", control: { ...control } });
  }

  /**
   * A reply of a send, an answer or a clear: `h` is the composer its call
   * started on, `at` the epoch it was made at, `refused` whether a refusal
   * hands the text back. Another composer open by now keeps only the notice;
   * a question for the one left is answered Cancel.
   */
  function reply(r: SendReply, h: number, at: number, refused: boolean) {
    if (h !== handle()) {
      if (r.kind === "notice") notices(r.error ? "error" : "info", coreText(r.text), r.error);
      else if (r.kind === "cold" || r.kind === "start") void port.answer(r.token, { kind: "cancel" }).catch(() => {});
      return;
    }
    const v = view();
    switch (r.kind) {
      case "busy": case "blocked":
        // A refused Send hands its text back under a new epoch; an answer's refusal changes nothing.
        if (refused && epoch === at) setHandBack(at);
        break;
      case "sending":
        if (epoch === at && !v?.sending && !v?.waiting) setStarting(true);
        break;
      case "accepted":
        if (opening() > 0 || r.view.handle !== h) break;
        if (r.view.text_epoch > epoch) apply(r.view);
        if (r.waiting) setQueuedAnnouncement(h);
        break;
      case "cold": setDialog({ kind: "cold", token: r.token, prompt: r.prompt }); break;
      case "start": setDialog({ kind: "start", token: r.token, question: r.question }); break;
      case "clear_context": openClear(); break;
      // Qt's showNotice(text, error): an error stays until dismissed, a plain notice goes (SessionsWindow.cpp:5210).
      case "notice": notices(r.error ? "error" : "info", coreText(r.text), r.error); break;
    }
  }

  /** Runs one attach or paste; a second while one runs does nothing. */
  async function exclusive(work: (h: number) => Promise<void>) {
    const h = handle();
    if (h === undefined || locked()) return;
    pending.add(h);
    try { await flush(); await work(h); } catch { /* outside the app */ } finally { pending.remove(h); }
  }

  /** Remove and Undo change the text in Rust: locked until it hands the text back. */
  async function handBackAfter(call: (h: number) => Promise<void>) {
    const h = handle();
    if (h === undefined || locked()) return;
    await flush();
    const at = epoch;
    setHandBack(at);
    try { await call(h); } catch { if (epoch === at) setHandBack(undefined); }
  }

  /** Panel and window shortcut use this hub command; a push keeps its own handle. */
  async function sendNow(queueId?: string): Promise<boolean> {
    if (closing() || view()?.subagent || retiredSession()) return false;
    if (opening() > 0) {
      notices("info", tr("Nothing queued can be sent now"), false);
      return false;
    }
    try { return await port.sendNow(queueId ?? null); }
    catch (e) { notices("error", typeof e === "string" ? e : e instanceof Error ? e.message : String(e), true); return false; }
  }

  const skipWaitingBinding = (h: number, requestId: string) => {
    const current = view(), binding = current?.skip_waiting;
    return h === handle() && binding?.handle === h && opening() === 0 && binding?.key === current?.key
      && binding?.queue[0]?.[0] === requestId ? binding : undefined;
  };
  const clearedWaitingBinding = (h: number, requestId: string) => {
    const current = view(), binding = current?.cleared_waiting;
    return h === handle() && binding?.handle === h && opening() === 0 && binding.key === current?.key
      && binding.request_id === requestId ? binding : undefined;
  };

  async function confirmWaiting(h: number, requestId: string) {
    const current = view(), head = waitingMessages()[0];
    if (!current || h !== current.handle || current.subagent || retiredSession() || operationLocked()
      || !requestId || head?.request_id !== requestId || head.state !== "waiting"
      || !head.requires_confirmation || head.target_changed || !head.run_id || !head.conversation_id) return;
    calling.add(h);
    try {
      const next = await port.confirmWaiting(h, requestId);
      if (h === handle() && opening() === 0 && current.key === next.key && h === next.handle
        && waitingMessages()[0] === head) apply(next);
    } catch (e) {
      if (h === handle() && opening() === 0) notices("error", coreText(e instanceof Error ? e.message : String(e)), true);
    } finally {
      calling.remove(h);
    }
  }

  async function removeWaiting(h: number, requestId: string, intent?: import("../types").WaitingRemovalIntent) {
    if (!intent || h !== handle() || operationLocked()) return;
    const key = view()?.key;
    const matches = () => h === handle() && !opening() && key === view()?.key
      && (intent.kind !== "change" || JSON.stringify(intent.binding) === JSON.stringify(view()?.queue_binding))
      && (intent.kind !== "discard" || JSON.stringify(intent.binding) === JSON.stringify(view()?.discard_binding));
    if (!matches()) return;
    calling.add(h);
    try {
      // Rust locks the composer during a queue write. Drain the editor's
      // debounce first so it cannot be refused while the queue is saving.
      if (intent.restore || dirty || edits.size || editFailures.has(h)) {
        const refuse = () => notices("error", tr(intent.restore ? RESTORE_EDIT_FAILED : QUEUE_EDIT_FAILED), true);
        if (editFailures.has(h)) { refuse(); return; }
        if (!await flush()) { refuse(); return; }
        const pending = await Promise.allSettled([...edits]);
        if (pending.some((edit) => edit.status === "rejected") || editFailures.has(h)) { refuse(); return; }
        if (!matches()) return;
      }
      const next = await port.removeWaiting(h, requestId, intent);
      if (h === handle() && opening() === 0 && key === next.key && h === next.handle) batch(() => {
        if (!next.waiting_in_zerus?.some(row => row.request_id === requestId)) {
          const prior = removedWaiting();
          setRemovedWaiting({ key: next.key, ids: [...(prior?.key === next.key ? prior.ids : []), requestId].slice(-64) });
        }
        apply(next);
      });
    } catch (e) {
      notices("error", coreText(e instanceof Error ? e.message : String(e)), true);
    } finally {
      calling.remove(h);
    }
  }

  async function sendField(pushing: boolean) {
    const h = handle();
    // Under a required question card the editor is hidden and takes no command (setInputVisible).
    if (h === undefined || calling.has(h) || view()?.input_visible === false || (pushing && !pushEnabled())) return;
    // Rust decides whether an empty/sending push becomes Send now, under
    // the captured handle (MessageComposer.cpp:837 carries the field's key).
    const queuePush = pushing && (view()?.sending || !hasContent());
    if (locked() && !queuePush) return;
    if (!queuePush && !(pushing ? directSendEnabled() : sendEnabled())) {
      // Qt shows the status at the editor when there is something to send (MessageComposer.cpp:814-818).
      const status = statusLine(view(), error(), tooLong(), hasContent()).text;
      if (hasContent() && status) showHint(status);
      return;
    }
    hintTimer?.();
    setHint(undefined);
    setQueuedAnnouncement(undefined);
    // Locked before the flush awaits, so a second Enter meanwhile sends nothing.
    calling.add(h);
    let r: SendReply;
    let at = epoch;
    const captured = { rev, epoch, text: text(), position: selection().end, anchor: selection().start };
    try {
      await flush();
      if (h !== handle() || opening() > 0 || (pushing && !queuePush && ordinaryInputHeld())) {
        calling.remove(h);
        return;
      }
      if (!queuePush) sent(suggestionKey);
      setError(undefined);
      if (pushing) {
        r = await port.push(h, captured.rev, captured.epoch, captured.text, captured.position, captured.anchor);
      } else {
        at = epoch;
        const s = selection();
        r = await port.send(h, rev, at, text(), s.end, s.start);
      }
    } catch (e) {
      calling.remove(h);
      notices("error", typeof e === "string" ? e : e instanceof Error ? e.message : String(e), true);
      return;
    }
    batch(() => { calling.remove(h); reply(r, h, at, true); });
  }

  return {
    view, text, selection, dialog, locked, operationLocked, ordinaryInputHeld, sendEnabled, sendAvailability, pushEnabled, queue, held: heldNow, hint, heldInputs, terminalDraft,
    takeSubmittedDraft() {
      const key = submittedDraft;
      submittedDraft = undefined;
      return key;
    },
    waitingMessages, confirmWaiting, reviewColdQueue, removeWaiting, skipWaitingBinding, clearedWaitingBinding, removedWaiting, opening: () => opening() > 0,
    queuedAnnouncement: () => queuedAnnouncement() !== undefined && queuedAnnouncement() === handle(),
    /** Cancel on a held row: Rust disables it until hgs answers. */
    cancelHeld: (requestId: string) => heldCall((h) => port.heldCancel?.(h, requestId)),
    /** Send it: Enter in Terminal for the draft shown, once. */
    submitDraft: () => heldCall((h) => port.draftSubmit?.(h)),
    /** The status line: Qt's order, with the composer's own error and the typed length. */
    status: (): StatusLine => statusLine(view(), error(), tooLong(), hasContent()),
    apply, receive, retired: retiredSession, setRetired,
    async open(session: SessionRef | undefined) {
      if (closing()) return;
      openedSession = session ? { ...session } : undefined;
      setRetired(false);
      setOpening((n) => n + 1);
      try {
        // The composer being left keeps what was typed: its edit goes first.
        await flush();
        suggestionKey = session?.key ?? "";
        expected = session ? draftKey(session) : undefined;
        const mine = ++opens;
        inFlight++;
        let next: ComposerView | null = null;
        try { next = await port.open(session); } catch { next = null; } finally { inFlight--; }
        if (mine !== opens) return;
        apply(next ?? undefined);
        const later = held;
        held = undefined;
        if (later && inFlight === 0) receive(later);
      } finally {
        setOpening((n) => n - 1);
        if (!opening()) reviewColdQueue();
      }
    },
    input(next: string, start: number, end: number) {
      if (locked() || !view()) return;
      batch(() => { setText(next); setSelection({ start, end }); });
      changed();
    },
    /** The cursor moved: Qt saves the draft with its cursor (rememberCursor). */
    select(start: number, end: number) {
      const s = selection();
      if (s.start === start && s.end === end) return;
      setSelection({ start, end });
      if (!locked() && view()) changed();
    },
    /**
     * Qt's offerDraft (MessageComposer.cpp:614-624, Send report): puts
     * `draft` into the composer of draft key `key` once it is the open,
     * loaded one, with the cursor at its end; nothing is sent. It waits at
     * most `wait` ms for that composer to open. Refused (false) when the
     * draft is empty, the composer never opened, or a draft the user started
     * or a message on its way wins: text, attachments, a send, a recording,
     * a wait, a blocking session status or any other lock.
     */
    async offer(key: string, draft: string, wait = 4000): Promise<boolean> {
      if (!key || !draft.trim()) return false;
      const deadline = timers.now() + wait;
      while (view()?.key !== key || opening() > 0 || !view()?.loaded) {
        if (closing() || timers.now() >= deadline) return false;
        await new Promise<void>((done) => { timers.later(() => done(), 50); });
      }
      const v = view()!;
      if (text().trim() || v.attachments.length > 0 || v.sending || v.recording || v.waiting || v.session_blocks_input || locked()) return false;
      batch(() => { setText(draft); setSelection({ start: draft.length, end: draft.length }); });
      changed();
      return true;
    },
    flush, flushForExit,
    attachFiles: () => exclusive((h) => { const s = ordered(); return port.pick(h, s.start, s.end); }),
    /** Qt's canAttachFiles: the session takes attachments and nothing locks the composer. */
    canAttach: () => !!view()?.attachments_available && !locked(),
    /**
     * Dropped files (MessageComposer::attachDroppedFiles, 961-967): the
     * selection collapses to the cursor and their references go there.
     */
    attachDropped: (paths: string[]) => exclusive((h) => { const at = selection().end; return port.attach(h, paths, at, at); }),
    /**
     * Pasted copied files (Qt's insertFromMimeData): attached in place of the
     * selection the paste was accepted at, taken before the typing is saved,
     * as the read-only field still lets a selection change (zerus-ptyzp).
     */
    attachPasted: (paths: string[]) => { const s = ordered(); return exclusive((h) => port.attach(h, paths, s.start, s.end)); },
    /** A pasted image, in place of the selection at the paste (zerus-ptyzp). */
    async pasteImage(blob: Blob) {
      const s = ordered();
      await exclusive(async (h) => {
        let png: Uint8Array;
        try {
          if (blob.type === "image/png") png = new Uint8Array(await blob.arrayBuffer());
          else {
            const { width, height } = await images.size(blob);
            if (width * height > MAX_PIXELS) { setError(tr(TOO_LARGE)); return; }
            png = await images.png(blob);
          }
        } catch { setError(tr(UNREADABLE)); return; }
        await port.pasteImage(h, png, s.start, s.end);
      });
    },
    remove: (index: number) => handBackAfter((h) => port.remove(h, index)),
    undo: () => handBackAfter((h) => port.undo(h)),
    send: () => sendField(false),
    push: () => sendField(true),
    sendNow,
    /** Answers the open question with its token. The question kept the epoch: closing it unlocks the editor. */
    async answer(answer: Answer) {
      const d = dialog();
      const h = handle();
      if (!d || d.kind === "clear" || h === undefined) return;
      const sends = answer.kind === "cold" && (answer.action === "send" || answer.action === "compact");
      const queuedClear = d.kind === "cold" && d.queued && answer.kind === "cold" && answer.action === "clear"
        ? view()?.clear : undefined;
      if (sends && ordinaryInputHeld()) return;
      batch(() => { setDialog(undefined); calling.add(h); });
      let r: SendReply;
      let at = epoch;
      try {
        await flush();
        if ((sends && (h !== handle() || opening() > 0 || ordinaryInputHeld()))
          || (d.kind === "cold" && d.queued && (view()?.cold_queue?.token !== d.token || opening() > 0))) {
          calling.remove(h);
          return;
        }
        at = epoch;
        r = await port.answer(d.token, answer);
      } catch {
        calling.remove(h);
        return;
      }
      batch(() => {
        calling.remove(h);
        if (r.kind === "clear_context" && d.kind === "cold" && d.queued) {
          // A new conversation can reuse the same editor while the native
          // answer is in flight. Never open its clear confirmation instead.
          const current = view()?.clear;
          if (h === handle() && current?.enabled && !current.dismiss && queuedClear?.enabled
            && current.run === queuedClear.run && current.conversation === queuedClear.conversation
            && waitingMessages()[0]?.request_id === d.queued.id) openClear(queuedClear);
          return;
        }
        reply(r, h, at, false);
      });
    },
    /** Cancel or Escape: a question answers Cancel; the Clear dialog just closes. */
    closeDialog: dropDialog,
    openClear,
    /** The Clear session confirmation: the dialog closes first, since the call answers only once the clear ended (up to 45 s). */
    async confirmClear() {
      const d = dialog();
      setDialog(undefined);
      const h = handle();
      if (h === undefined || d?.kind !== "clear") return;
      const at = epoch;
      let r: SendReply;
      try {
        const execute = (delay?: import("./endActionBusy").EndReference) => port.clear(h, d.control.run, d.control.conversation, d.control.dismiss, delay);
        const result = delayClear ? await delayClear(openedSession, d.control, (ref) => execute(ref)) : await execute();
        if (!result) return;
        r = result;
      } catch (e) {
        notices("error", typeof e === "string" ? e : String(e), true);
        return;
      }
      // Rust answers a Clear with Sending only when its composer was no longer
      // open. A clear starts no send, so it must never arm the send lock: no
      // view would release it (zerus-fsht5).
      if (r.kind === "sending") return;
      reply(r, h, at, false);
    },
    async dismissCompactionNotice(requestId: string) {
      const v = view();
      if (v?.compaction_notice_id === requestId) await port.dismissCompactionNotice(v.handle, requestId).catch(() => {});
    },
    async cancelSend() { const h = handle(); if (h !== undefined) await port.cancelSend(h).catch(() => {}); },
    async allowRetry() {
      const h = handle();
      if (h === undefined) return;
      setError(undefined);
      await port.allowRetry(h).catch(() => {});
    },
    /** Before a Stop interrupts: Rust cancels this composer's start or compaction (Qt 1187-1191) and numbers the Stop. */
    async interrupted(): Promise<number> {
      const h = handle();
      if (h === undefined) return 0;
      return (await port.interrupted(h).catch(() => 0)) || 0;
    },
    /** That Stop's interrupt did not go through: its prompt stays with its turn (Qt 1204), whichever composer is open by then. */
    async interruptFailed(stop: number) { if (stop) await port.interruptFailed(stop).catch(() => {}); },
    /** The status line's Refresh (Qt's sessionRefreshRequested). */
    async refresh() { const h = handle(); if (h !== undefined && !operationLocked()) await port.refresh(h).catch(() => {}); },
    /**
     * Opens attachment `index` (MessageComposer::openAttachment, 1067-1085):
     * nothing while the draft sends. A program shown in the file manager, or
     * an open that failed, shows in the status line, as Qt's showError, while
     * this composer is still the open one.
     */
    async openAttachment(index: number) {
      const v = view(), a = v?.attachments[index];
      if (!v || !a || v.sending) return;
      let notice: string | null;
      try { notice = await port.openAttachment(a.path); } catch (e) { notice = typeof e === "string" ? e : String(e); }
      if (notice && handle() === v.handle) setError(notice);
    },
    /**
     * Retry on a failed local row (Qt's messageAction "retry"): Rust sends a
     * definite failure again as a new submission with a new request id, and
     * never an uncertain one. Its reply keeps the composer it started on, as
     * a send's: a cold question for a composer left meanwhile is answered
     * Cancel, and only a notice still shows.
     */
    async localRetry(id: string) {
      const h = handle();
      if (h === undefined || operationLocked() || ordinaryInputHeld()) return;
      calling.add(h);
      let r: SendReply;
      let at = epoch;
      try {
        await flush();
        if (h !== handle() || opening() > 0 || ordinaryInputHeld()) return;
        at = epoch;
        r = await port.localRetry(h, id);
      } catch (e) {
        notices("error", typeof e === "string" ? e : e instanceof Error ? e.message : String(e), true);
        return;
      } finally {
        calling.remove(h);
      }
      reply(r, h, at, false);
    },
    /** Delete on a failed local row (the view asked first). */
    async localDelete(id: string) { const h = handle(); if (h !== undefined) await port.localDelete(h, id).catch(() => {}); },
    /**
     * Remove of a not-delivered OpenCode message, confirmed for the composer,
     * run and conversation its dialog opened under: Rust checks them and the
     * message again and sends nothing when they changed. Never retried.
     */
    async inboxRemove(opened: number, run: string, conversation: string, messageId: string): Promise<InboxRemoveReply> {
      try {
        return await port.inboxRemove(opened, run, conversation, messageId);
      } catch (e) {
        return { outcome: "uncertain", detail: typeof e === "string" ? e : e instanceof Error ? e.message : String(e) };
      }
    },
    /** Check Terminal or Check native UI on a failed row: where it leads, or nothing once another composer opened. */
    async localInspect(id: string): Promise<Inspect | undefined> {
      const h = handle();
      if (h === undefined) return undefined;
      let routed: Inspect | null = null;
      try { routed = await port.localInspect(h, id); } catch { return undefined; }
      return routed && h === handle() ? routed : undefined;
    },
  };
}

export type ComposerStore = ReturnType<typeof createComposer>;

export const composer = createRoot(() => createComposer({
  open: bridge.composerOpen, edit: bridge.composerEdit, pick: bridge.composerPick, attach: (h, paths, start, end) => bridge.composerAttach(h, paths, start, end), pasteImage: bridge.composerPasteImage,
  send: bridge.sendMessage, removeWaiting: bridge.composerRemoveWaiting, confirmWaiting: (h, id) => bridge.composerConfirmWaiting(h, id),
  push: (...args) => bridge.sendPush(...args), sendNow: (id) => bridge.queueSendNow(id), answer: bridge.sendAnswer, remove: bridge.composerRemove, undo: bridge.composerUndoRemove,
  dismissCompactionNotice: bridge.composerDismissCompactionNotice,
  allowRetry: bridge.composerAllowRetry, cancelSend: bridge.sendCancel, interrupted: bridge.sendInterrupted, interruptFailed: bridge.sendInterruptFailed, clear: bridge.clearContext,
  refresh: bridge.composerRefresh, openAttachment: (path) => bridge.attachmentOpenDraft(path), localRetry: bridge.localRetry, localDelete: bridge.localDelete, localInspect: bridge.localInspect,
  // Read at call time: a test's partial bridge mock need not define them.
  heldCancel: (...args) => bridge.heldCancel(...args), draftSubmit: (...args) => bridge.terminalDraftSubmit(...args),
  inboxRemove: bridge.inboxRemove,
}, realTimers, browserImages, appNotices, suggestions.dismiss, async (session, control, execute) => {
  const [{ endActions }, { catalog, rowId }, { captureEnd, sameEnd }] = await Promise.all([import("./endActions"), import("./catalog"), import("./endActionBusy")]);
  const row = session ? catalog.rows[rowId(session.computer, session.key)] : undefined;
  if (!row || row.runId !== control.run || row.conversationId !== control.conversation) return;
  const captured = { ...row };
  return endActions.schedule([captureEnd(captured, { kind: "clear_context", dismiss_prompt: control.dismiss })], async ([ref], key) => {
    const reply = await execute(ref, key);
    if (reply.kind !== "notice") return reply;
    const changed = reply.error && reply.text === "The session state changed. Open its actions again.";
    noticeBus.notify(changed || !reply.error ? "info" : "error", changed ? tr("Clear cancelled: the session changed.") : reply.text, !changed && reply.error, key);
  }, { current: () => sameEnd(captured, catalog.rows[captured.key]) });
}));

/**
 * Typing not yet flushed goes to Rust when the window hides or the page goes:
 * `visibilities` report hiding (the page's and Rust's window-visibility
 * event), `page` fires pagehide.
 */
export function flushWhenHidden(flush: () => void, visibilities: PageVisibility[], page?: { addEventListener(type: "pagehide", listener: () => void): void }) {
  for (const v of visibilities) v.onChange(() => { if (v.hidden()) flush(); });
  page?.addEventListener("pagehide", () => flush());
}

flushWhenHidden(() => { void composer.flush(); }, [documentVisibility, bridge.windowVisibility], typeof window === "undefined" ? undefined : window);

/**
 * Rust checks a send the desktop service still holds only while the window
 * shows: `visibilities` combined, reported now and on every change.
 */
export function reportVisibility(report: (hidden: boolean) => void, visibilities: PageVisibility[]) {
  const visibility = anyHidden(...visibilities);
  report(visibility.hidden());
  visibility.onChange(() => report(visibility.hidden()));
}

reportVisibility((hidden) => { void bridge.composerVisibility(hidden).catch(() => {}); }, [documentVisibility, bridge.windowVisibility]);
