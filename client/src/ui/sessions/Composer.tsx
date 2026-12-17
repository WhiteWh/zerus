import { continueList } from "../lib/list-edit";
import { replaceText, textComposing } from "../lib/text-edit";
import { TextArea } from "../lib/TextField";
import { Show, Suspense, createEffect, createMemo, createSignal, lazy, on, onCleanup, onMount } from "solid-js";
import { createVoice, voicePort } from "../../store/voice";
import { VoiceToolbar, VoicePreview } from "./VoiceControls";
import { pageHidden } from "../../store/visibility";
import { flag } from "../../store/settings";
import { subagentOpen } from "../../store/ui";
import { Icon } from "../lib/icons";
import { CHECKING_SESSION, composer } from "../../store/composer";
import { activity } from "../../store/session";
import { suggestions, suggestedInput } from "../../store/suggestions";
import { contentScale, selected } from "../../store/ui";
import { computerOffline } from "../../store/catalog";
import { detailsFor, followedFor, notify } from "../../store/actions";
import { onCommand, platform } from "../../store/shortcuts";
import { clipboardFiles, clipboardImage } from "../../bridge";
import { pasteClipboardImage, pasteNative, pasteRoute, samePaste, type PasteBinding } from "./paste-files";
import { isRetiredAgy } from "./types";
import { actionEntries } from "./ActionDialogs";
import { ModelSettingsButton } from "./ModelSettings";
import { DeliveryHistoryHint, hasDeliveryHistoryHint } from "./DeliveryHistoryHint";
import { QueuePanel } from "./QueuePanel";
import { AttachmentsChip } from "./Attachments";
import { RecoveryChip } from "./RecoveryChip";
import { SessionUsageChip, UsageLimitChip } from "./UsageChips";
import { captionText, statusOf, workingTime } from "./SessionCard";
import { allowRetryShown, moveFocusOff } from "./composer-ui";
import { activityDetails, focusTranscript, following, jumpToLatest, setActivityDetails, shownSearchPreview, unseen } from "./Activity";
import { jumpButton } from "./search-hit";
import { OwnMessageNavigation } from "./OwnMessageNavigation";
import type { ChipTone } from "../../types";
import { tr } from "../../i18n";
import { CacheChip } from "./CacheChip";
import { ChipPopover } from "./ChipPopover";
import { trText } from "../../text";
import { machineCards } from "../../store/machines";
import type { ReferenceTarget } from "./FileReferenceDialog";
import { sameDraft, styleOfPlatform, withReference, type DraftBinding } from "./file-reference";

// Activity navigation sits between status and usage above the editor.
// The lower toolbar holds draft and send controls.

// Editor height at 100% content scale, 76-720 px, remembered per viewer.
const EDITOR = { initial: 144, min: 76, max: 720 };
const HEIGHT_KEY = "zerus-client-editor-height";
const savedHeight = (() => { try { return Number(localStorage.getItem(HEIGHT_KEY)) || 0; } catch { return 0; } })();
// Reference an existing file loads with its first use (zerus-5wmh.13.5).
const FileReferenceDialog = lazy(() => import("./FileReferenceDialog").then((m) => ({ default: m.FileReferenceDialog })));
const [editorHeight, setEditorHeightRaw] = createSignal(savedHeight >= EDITOR.min ? Math.min(EDITOR.max, savedHeight) : EDITOR.initial);
const setEditorHeight = (h: number) => {
  const v = Math.round(Math.max(EDITOR.min, Math.min(EDITOR.max, h)));
  setEditorHeightRaw(v);
  try { localStorage.setItem(HEIGHT_KEY, String(v)); } catch { /* storage may be unavailable */ }
};
/** Qt's double-click reset removes the stored height (MessageComposer.cpp:288-290). */
const resetEditorHeight = () => {
  setEditorHeightRaw(EDITOR.initial);
  try { localStorage.removeItem(HEIGHT_KEY); } catch { /* storage may be unavailable */ }
};

const COMPACT_WIDTH = 690;
const STACKED_WIDTH = 520;

const USUAL_STOP = () => tr("Interrupt the current turn, like Escape in Terminal. The session stays open; queued messages follow the agent's native behavior.");
const CANCEL_SEND = () => tr("Cancel the pending send and unlock the message for editing. Compaction or startup continues; use Stop to interrupt the agent.");
const CANCEL_LOCKED = () => tr("The desktop service is finishing this send; it can't be cancelled here.");
const STILL_SENDING = "The desktop service is still sending this message. Its result appears here when it finishes.";

/**
 * Drag the upper edge up to grow the field,
 * double-click or Home to reset, Up and Down resize by 20 px. Activity keeps
 * at least 120 px.
 */
function ResizeHandle(props: { hidden: boolean }) {
  const [dragging, setDragging] = createSignal(false);
  let release: (() => void) | undefined;
  onCleanup(() => release?.());
  const limit = (el: HTMLElement) => {
    const pane = el.closest(".activity-wrap")?.getBoundingClientRect();
    const editor = el.closest(".composer")?.querySelector(".cmp-editor")?.getBoundingClientRect();
    if (!pane || !editor) return EDITOR.max;
    const activity = pane.height - (el.closest(".cmp-col")?.getBoundingClientRect().height ?? 0);
    return Math.max(EDITOR.min, Math.min(EDITOR.max, (editor.height + Math.max(0, activity - 120)) / contentScale()));
  };
  const down = (e: PointerEvent) => {
    if (e.button !== 0 || dragging()) return;
    const el = e.currentTarget as HTMLElement;
    el.setPointerCapture(e.pointerId);
    const startY = e.clientY, start = editorHeight(), max = limit(el);
    setDragging(true);
    const move = (m: PointerEvent) => setEditorHeight(Math.min(max, start + (startY - m.clientY) / contentScale()));
    const up = () => {
      release = undefined;
      setDragging(false);
      el.removeEventListener("pointermove", move);
      el.removeEventListener("lostpointercapture", up);
    };
    release = up;
    el.addEventListener("pointermove", move);
    el.addEventListener("lostpointercapture", up);
  };
  const key = (e: KeyboardEvent) => {
    const el = e.currentTarget as HTMLElement;
    if (e.key === "Home") resetEditorHeight();
    else if (e.key === "ArrowUp") setEditorHeight(Math.min(limit(el), editorHeight() + 20));
    else if (e.key === "ArrowDown") setEditorHeight(editorHeight() - 20);
    else return;
    e.preventDefault();
  };
  return (
    <div class="cmp-resize" classList={{ dragging: dragging() }} hidden={props.hidden} tabindex="0" role="separator" aria-orientation="horizontal"
      aria-label={tr("Message field height")} aria-valuemin={EDITOR.min} aria-valuemax={EDITOR.max} aria-valuenow={editorHeight()}
      onPointerDown={down} onDblClick={resetEditorHeight} onKeyDown={key}>
      <i class="cmp-grip" aria-hidden="true" />
    </div>
  );
}

export function Composer() {
  const s = () => selected()!;
  const v = () => composer.view();
  const voice = createVoice(voicePort);
  onCleanup(() => { void voice.close(); });
  const child = () => !!v()?.subagent;
  // Reference an existing file (zerus-5wmh.13.5): bound to the draft it opened on.
  const [reference, setReference] = createSignal<DraftBinding & { target: ReferenceTarget }>();
  const openReference = () => {
    const view = v(), session = s();
    if (!view || composer.locked()) return;
    const card = machineCards[session.computer];
    setReference({ handle: view.handle, key: view.key, epoch: view.text_epoch, target: {
      local: session.computer === "", machine: session.machine, host: session.computer, style: styleOfPlatform(card?.platform) } });
  };
  /**
   * The sentence goes in as an ordinary edit, only into the draft the dialog
   * opened on: the same composer and text, and no send, attach or remove
   * under way. Otherwise nothing is inserted, as Qt's current() check.
   */
  const insertReference = (bound: DraftBinding, sentence: string): string | undefined => {
    if (!sameDraft(composer.view(), bound, composer.locked())) return undefined;
    const selection = composer.selection();
    const placed = withReference(composer.text(), selection.start, selection.end, sentence);
    if (!placed) return tr("Message exceeds 64 KiB.");
    composer.input(placed.text, placed.cursor, placed.cursor);
    requestAnimationFrame(() => { if (!editor.isConnected) return; editor.focus(); editor.setSelectionRange(placed.cursor, placed.cursor); });
    return undefined;
  };
  const online = () => !computerOffline(s().computer);
  const details = createMemo(() => detailsFor(s(), online(), followedFor(s().key)));
  createEffect(() => {
    const view = v(), row = s(), d = details();
    voice.follow(view ? { handle: view.handle, key: view.key, visible: !pageHidden() && !subagentOpen() && view.input_visible,
      revision: JSON.stringify([view.loaded, view.sending, view.waiting, view.attaching, view.available, view.block_reason, view.inspect_error, row.runId, row.conversationId, d?.run_id, d?.conversation_id,
        flag("speech/video_mode"), flag("speech/preview_before_send")]) } : undefined);
  });
  const act = createMemo(() => actionEntries(s(), details()));
  const liveState = createMemo(() => {
    const row = s(), state = activity.currentSummary();
    return activity.target()?.id === row.key && row.runId && row.conversationId
      && state?.run_id === row.runId && state.conversation_id === row.conversationId ? state : undefined;
  });
  const liveChild = () => s().subagents?.find(agent => agent.id === subagentOpen());
  const kind = () => {
    const status = statusOf(s());
    return status === "offline" || !subagentOpen() ? status : liveChild()?.state ?? "unknown";
  };
  // Qt's compaction indicator (ActivityView.cpp 1899-1901) over the details it is given (3974-3975: an
  // offline host, a failed read or a session not running reads as unavailable).
  const compacting = createMemo(() => {
    const state = liveState();
    return !subagentOpen() && s().tracked && online() && !v()?.inspect_error && s().state === "running" && state?.phase === "compacting"
      && state.runtime_state === "live" && state.process_state === "running" && state.state !== "archived";
  });
  const active = () => kind() === "working" || kind() === "background" || compacting();
  const liveCaption = () => {
    const status = kind();
    if (status === "offline") return tr("Offline");
    if (compacting()) return tr("Compacting context…");
    if (status === "working") return tr("Working");
    if (status === "background") return tr("Background");
    if (!subagentOpen()) return captionText(s().caption);
    switch (status) {
      case "attention": return tr("Needs attention");
      case "error": return tr("Error");
      case "paused": return tr("Paused");
      case "ended": return tr("Stopped");
      case "ready": return tr("Ready");
      default: return tr("Status unknown");
    }
  };
  const detail = () => {
    if (!activityDetails() || !active()) return "";
    const state = liveState();
    const detail = subagentOpen() ? liveChild()?.summary : state?.current_tool || state?.activity_summary || s().summary;
    return typeof detail === "string" && detail !== liveCaption() ? detail : "";
  };
  const elapsed = () => subagentOpen() ? undefined : workingTime(s());
  createEffect(() => {
    const row = s(), state = followedFor(row.key).value ?? {};
    const raw = state.prompt_suggestion as { text?: unknown; at?: unknown } | undefined;
    const phase = typeof state.phase === "string" ? state.phase : row.phase;
    const active = !child() && phase === "idle" && online() && row.state === "running";
    suggestions.set(row.catalogKey, active && typeof raw?.text === "string" ? raw.text : "", typeof raw?.at === "number" ? raw.at : 0);
  });
  const suggestion = () => child() ? undefined : suggestions.get(s().catalogKey, !!v()?.sending || !!v()?.waiting);
  const [width, setWidth] = createSignal(Infinity);
  const compact = () => width() < COMPACT_WIDTH * contentScale();
  const stacked = () => width() < STACKED_WIDTH * contentScale();
  const narrowStatus = () => width() < 370;
  const [inlineActivity, setInlineActivity] = createSignal(false);
  let root!: HTMLDivElement;
  let sessionStatus!: HTMLDivElement;
  let navigationRow!: HTMLDivElement;
  let navigation!: HTMLDivElement;
  let metrics!: HTMLDivElement;
  let editor!: HTMLTextAreaElement;

  /** The cursor as Qt keeps it: the anchor and the position. */
  const caret = () => editor.selectionDirection === "backward"
    ? { anchor: editor.selectionEnd, position: editor.selectionStart }
    : { anchor: editor.selectionStart, position: editor.selectionEnd };
  const remember = () => { const c = caret(); composer.select(c.anchor, c.position); };
  const mentionAttachment = (reference: string) => {
    if (!input() || composer.locked() || !editor.isConnected || textComposing(editor)
      || !v()?.attachments.some(a => a.reference === reference)) return;
    const text = composer.text(), { start, end } = composer.selection();
    const from = Math.min(start, end), to = Math.max(start, end);
    const placed = withReference(text, from, to, to === text.length ? reference + " " : reference);
    editor.focus({ preventScroll: true });
    if (!placed) { notify("info", tr("Message exceeds 64 KiB.")); return; }
    // Keep this a single native undo step, including the replaced selection.
    editor.setSelectionRange(from, to);
    document.execCommand?.("insertText", false, placed.text.slice(from, placed.cursor));
    if (composer.text() !== placed.text) composer.input(placed.text, placed.cursor, placed.cursor);
    editor.setSelectionRange(placed.cursor, placed.cursor);
  };
  // WebKit can leave the caret offscreen after insertText, notably for
  // multiline edits. Follow only a collapsed caret at the end of this edit.
  let revealFrame: number | undefined;
  onCleanup(() => { if (revealFrame !== undefined) cancelAnimationFrame(revealFrame); });
  const editDraft = (event: InputEvent & { currentTarget: HTMLTextAreaElement }) => {
    const field = event.currentTarget, c = caret();
    composer.input(field.value, c.anchor, c.position);
    if (revealFrame !== undefined || event.isComposing || c.anchor !== c.position || c.position !== field.textLength
      || document.activeElement !== field) return;
    revealFrame = requestAnimationFrame(() => {
      revealFrame = undefined;
      if (field !== editor || document.activeElement !== field || textComposing(field)
        || field.selectionStart !== field.selectionEnd || field.selectionEnd !== field.textLength) return;
      field.scrollTop = field.scrollHeight;
    });
  };
  // A text Rust hands back (a higher epoch, another composer) brings its cursor; other views leave the field alone.
  const handedBack = createMemo(() => `${v()?.handle ?? ""}:${v()?.text_epoch ?? ""}`);
  createEffect(on(handedBack, () => {
    const sel = composer.selection();
    const start = Math.min(sel.start, sel.end), end = Math.max(sel.start, sel.end);
    try { editor.setSelectionRange(start, end, sel.start <= sel.end ? "forward" : "backward"); } catch { /* not rendered */ }
  }));

  const stopTurn = () => {
    if (child()) return false;
    const stop = act().stop;
    if (!stop.shown || stop.disabled) return false;
    // A refused interrupt keeps its turn's prompt with the turn (Qt 1204), bound to this Stop.
    void composer.interrupted().then((stopped) => stop.interrupt().then((out) => { if (out && out.outcome !== "done") void composer.interruptFailed(stopped); }));
    return true;
  };
  const onKey = (e: KeyboardEvent) => {
    if (e.defaultPrevented || e.isComposing || e.keyCode === 229 || textComposing(editor)) return;
    if (e.key === "Tab" && !e.shiftKey && !e.ctrlKey && !e.altKey && !e.metaKey) {
      const next = suggestedInput(composer.text(), suggestion() ?? "", composer.locked());
      if (next && replaceText(editor, next)) {
        e.preventDefault();
        editor.setSelectionRange(next.length, next.length);
        composer.select(next.length, next.length);
      }
      return;
    }
    if (e.key === "Enter" && !e.shiftKey) { e.preventDefault(); void composer.send(); return; }
    // Like Escape in Terminal: stop a working turn, otherwise leave the field (ComposeEdit::keyPressEvent).
    if (e.key === "Escape") { e.preventDefault(); if (!stopTurn()) editor.blur(); }
  };
  /**
   * Qt's insertFromMimeData (MessageComposer.cpp 186-196): copied local files
   * are attached, otherwise an image is pasted, otherwise the text. A paste
   * without files stays the webview's own. Files without their paths ask the
   * native clipboard (bounded, off the UI thread); its answer applies only to
   * the draft the paste was made in. On Linux an empty event asks the native
   * clipboard for its image the same way: WebKitGTK passes no image.
   */
  const onPaste = (e: ClipboardEvent) => {
    if (!e.clipboardData) return;
    const route = pasteRoute(e.clipboardData, platform === "windows", platform === "linux");
    if (route.kind === "text") return;
    e.preventDefault();
    if (route.kind === "paths") { void composer.attachPasted(route.paths); return; }
    const view = v();
    if (!view) return;
    const at = composer.selection();
    const bound: PasteBinding = { handle: view.handle, key: view.key, epoch: view.text_epoch, text: composer.text(), start: at.start, end: at.end };
    const current = () => samePaste(composer.view(), bound, composer.locked(), composer.text(), composer.selection());
    if (route.kind === "image") {
      void pasteClipboardImage({ read: clipboardImage, current, image: (file) => { void composer.pasteImage(file); } });
      return;
    }
    void pasteNative(route, {
      native: clipboardFiles,
      current,
      attach: (paths) => { void composer.attachPasted(paths); },
      image: (file) => { void composer.pasteImage(file); },
      text: (text) => { if (document.activeElement === editor) document.execCommand("insertText", false, text); },
    });
  };

  onMount(() => {
    const stopVoice = (event: KeyboardEvent) => {
      if (!voice.shown()?.recording || event.isComposing || document.querySelector("dialog[open]")) return;
      if (event.code !== "Space" && event.key !== "Escape") return;
      event.preventDefault(); event.stopImmediatePropagation();
      void voice.input({ kind: "stop", forget_send: false });
    };
    const blurVoice = () => { if (voice.shown()?.recording) void voice.input({ kind: "stop", forget_send: true }); };
    addEventListener("keydown", stopVoice, true); addEventListener("blur", blurVoice);
    onCleanup(() => { removeEventListener("keydown", stopVoice, true); removeEventListener("blur", blurVoice); });
    // Composer chords go through the window router (store/shortcuts.ts) while the focus is in the field.
    const stops = [onCommand("message.send", () => { void composer.send(); }, () => editor)];
    if (root.clientWidth) setWidth(root.clientWidth);
    // Measure the slot and the three groups before paint. Their widths stay
    // independent of the chosen row, unlike the composer's height.
    let resizeFrame: number | undefined;
    const observer = typeof ResizeObserver === "undefined" ? undefined : new ResizeObserver(() => {
      // Changing toolbar breakpoints can resize the groups themselves.
      if (resizeFrame === undefined && root.clientWidth !== width()) {
        resizeFrame = requestAnimationFrame(() => { resizeFrame = undefined; setWidth(root.clientWidth); });
      }
      const available = navigationRow.getBoundingClientRect().width;
      const side = Math.max(sessionStatus.getBoundingClientRect().width, metrics.getBoundingClientRect().width);
      setInlineActivity(2 * side + navigation.getBoundingClientRect().width <= available);
    });
    for (const element of [navigationRow, sessionStatus, navigation, metrics]) observer?.observe(element, { box: "border-box" });
    onCleanup(() => {
      for (const stop of stops) stop();
      observer?.disconnect();
      if (resizeFrame !== undefined) cancelAnimationFrame(resizeFrame);
      void composer.flush();
    });
  });
  createEffect(() => {
    if (!composer.pushEnabled()) return;
    // Remove the action when disabled, so Cut keeps its keys (Qt 841-853).
    const stop = onCommand("message.push", () => { void composer.push(); }, () => editor);
    onCleanup(stop);
  });

  const retired = () => isRetiredAgy(s(), details());
  const status = () => {
    const current = composer.status();
    return retired() && !current.text
      ? { ...current, text: tr("Legacy Antigravity sessions are read-only.") } : current;
  };
  const statusDetail = () => {
    const text = status().text, session = v()?.session_status ?? "";
    return session && session !== text ? `${text}\n${session}` : text;
  };
  // Preserve all four slots as following, unread counts and search change.
  const jump = createMemo(() => jumpButton({ following: following(), unseen: unseen(), searchShown: !!shownSearchPreview() }));
  const editorTip = () => v()?.waiting ?? (v()?.session_blocks_input ? v()!.session_status : undefined);
  // A required question card stands in for the editor, its grip and the action row; the toolbar stays (setInputVisible, 1126-1131).
  // They stay mounted and only hide, as Qt's setVisible: the editor's command, observer and flush need it.
  const input = () => v()?.input_visible !== false;
  const sendLabel = () => v()?.sending || v()?.waiting ? trText(v()!.send_label) : tr("Send");
  const outboxReserved = () => composer.sendAvailability() === "outbox-reserved";
  const checkingCaption = () => tr("Checking the session…");
  const checking = () => !status().error && (status().text === CHECKING_SESSION || status().text === checkingCaption());
  const historyHint = () => hasDeliveryHistoryHint(v(), composer.text());
  const draftStatus = () => input() && !checking() && (status().text || (historyHint() ? tr("This text may already have been delivered") : ""));
  // Only abbreviate the ordinary service notice under the held preview.
  // Its popover still has the full status, including any session information.
  const heldSend = () => !!composer.held() && !!v()?.cancel_locked && !child() && !subagentOpen();
  const noticeLabel = (text: string) => {
    if (!heldSend() || status().error || v()?.status !== STILL_SENDING) return text;
    if (narrowStatus()) return tr("Waiting");
    return compacting() ? tr("Compacting context…") : tr("Waiting to send…");
  };
  const warning = () => !!v()?.waiting || !!v()?.ordinary_send_block || historyHint();
  const [noticeOpen, setNoticeOpen] = createSignal(false);
  const [noticeKeyboard, setNoticeKeyboard] = createSignal(false);
  let noticeButton!: HTMLButtonElement;
  let queueButton: HTMLButtonElement | undefined;
  createEffect(on([() => v()?.key, () => !!draftStatus()], () => setNoticeOpen(false)));
  return (
    <div class="composer session-composer" ref={root} data-shortcut-context="composer" classList={{ blocked: !!v()?.session_blocks_input, compact: compact(), stacked: stacked(), "narrow-status": narrowStatus() }}>
      <ResizeHandle hidden={!input()} />
      <div class="cmp-status-row" classList={{ "inline-activity": inlineActivity() }}>
        <div class="cmp-session-status" ref={sessionStatus} classList={{
          attention: draftStatus() ? warning() && !status().error : kind() === "attention",
          error: draftStatus() ? status().error : kind() === "error",
        }}>
          <span class="cmp-work-indicator" aria-hidden="true">
            <Show when={active() && !draftStatus()} fallback={<i class="cmp-status-dot" />}>
              <span class="cmp-working-flower">✻</span>
            </Show>
          </span>
          <Show when={draftStatus()} fallback={
            <>
              <span class="cmp-live-label ell" role="status" title={liveCaption()}>{liveCaption()}</span>
              <Show when={elapsed()}>{time => <span class="cmp-elapsed" title={tr("Elapsed time")}>{time()}</span>}</Show>
              <Show when={detail()}>{label => <span class="cmp-live-detail ell" title={label()}>{label()}</span>}</Show>
            </>
          }>{notice => (
            <div class="cmp-draft-status" classList={{ "cmp-status": !status().multiline, error: status().error,
              waiting: !status().error && warning() }}>
              <button type="button" class="cmp-draft-notice" ref={noticeButton} title={statusDetail() || notice()}
                aria-haspopup="dialog" aria-expanded={noticeOpen()} onClick={(event) => {
                  setNoticeKeyboard(event.detail === 0);
                  setNoticeOpen(!noticeOpen());
                }}>
                <span class="ell" role="status">{noticeLabel(notice())}</span>
              </button>
              <Show when={v()?.discard_binding && !child() && !subagentOpen()}>
                <button type="button" class="cmp-open-queue" aria-haspopup="dialog"
                  onClick={() => queueButton?.click()}>{tr("Open Queue")}</button>
              </Show>
              <Show when={status().compactionNoticeId} keyed>{(requestId) =>
                <button type="button" class="icon-btn small" title={tr("Dismiss compaction notice")} aria-label={tr("Dismiss compaction notice")}
                  onClick={(event) => {
                    if (document.activeElement === event.currentTarget) editor.focus();
                    void composer.dismissCompactionNotice(requestId);
                  }}><Icon name="x" size={13} /></button>
              }</Show>
              <ChipPopover open={noticeOpen()} anchor={noticeButton} label={notice()} keyboard={noticeKeyboard()} class="cmp-notice-pop"
                onClose={(focus) => { setNoticeOpen(false); if (focus) noticeButton.focus(); }}>
                <p>{statusDetail() || notice()}</p>
                <Show when={status().text && historyHint()}><DeliveryHistoryHint view={v()} text={composer.text()} shown={input()} /></Show>
              </ChipPopover>
            </div>
          )}</Show>
        </div>
        <div class="cmp-activity-row" ref={navigationRow}>
          <div class="cmp-activity-controls" ref={navigation} role="group" aria-label={tr("Activity")}>
            <button type="button" class="tchip icon" classList={{ accent: activityDetails() }} aria-pressed={activityDetails()}
              aria-label={tr("Detailed output")} title={tr("Detailed output")} onClick={() => setActivityDetails(!activityDetails())}>
              <Icon name={activityDetails() ? "eye" : "eye-off"} size={15} />
            </button>
            <OwnMessageNavigation />
            <button type="button" class="tchip icon" title={jump().caption} aria-label={jump().caption} disabled={!jump().enabled}
              onClick={(e) => { if (document.activeElement === e.currentTarget) moveFocusOff(focusTranscript, editor); jumpToLatest(); }}>
              <Icon name="chevrons-down" size={15} />
            </button>
          </div>
        </div>
        <div class="cmp-metrics" ref={metrics}>
          <Show when={!child()}>
            <RecoveryChip session={s()} compact={compact()} statusLabel={draftStatus() ? undefined : liveCaption()} />
            <UsageLimitChip session={s()} compact={compact()} />
            <Show when={v()}><CacheChip compact={width() < 320 || (heldSend() && narrowStatus())} /></Show>
          </Show>
          <SessionUsageChip />
        </div>
      </div>
      <VoicePreview voice={voice} />
      {/* A draft handback replaces the textarea to reset native undo. Keep its
          slot through the swap or WebKit can expand Activity and clamp its
          scroll position before the new editor is attached. */}
      <div hidden={!input()} style={{ height: `${editorHeight() * contentScale()}px` }}>
        <TextArea ref={editor} historyKey={handedBack()} class="cmp-editor" hidden={!input()} style={{ height: "100%" }} aria-label={tr("Message to selected agent")}
          placeholder={suggestion() || tr("Message this agent…")} readOnly={composer.locked()} disabled={!v()} value={composer.text()} title={editorTip()}
          onInput={editDraft}
          onSelect={remember} onKeyUp={remember} onMouseUp={remember}
          onBlur={() => { void composer.flush(); }} onKeyDown={onKey} onBeforeInput={continueList} onPaste={onPaste} />
      </div>
      <Show when={input() && composer.hint()}><div class="cmp-hint" role="status">{composer.hint()}</div></Show>
      <Show when={reference()} keyed>{(bound) => (
        <Suspense><FileReferenceDialog target={bound.target} insert={(sentence) => insertReference(bound, sentence)} close={() => setReference(undefined)} /></Suspense>
      )}</Show>
      <div class="cmp-toolbar">
        <div class="cmp-toolbar-tools">
          <AttachmentsChip canPick={input()} mention={mentionAttachment} />
          <span class="cmp-files" hidden={!input()}>
            <button type="button" class="icon-btn cmp-attach cmp-reference" disabled={!v() || composer.locked()} aria-label={tr("Reference an existing file")}
              title={tr("Reference an existing file")} onClick={openReference}><Icon name="file-text" size={16} /></button>
          </span>
          <Show when={!child() && !subagentOpen()}><QueuePanel button={el => { queueButton = el; }} /></Show>
          <VoiceToolbar voice={voice} />
          <Show when={!child() && v()?.cancel_send}>
            <button type="button" class="tchip link" classList={{ icon: heldSend() }} aria-label={tr("Cancel send")}
              disabled={v()?.cancel_locked} title={v()?.cancel_locked ? CANCEL_LOCKED() : CANCEL_SEND()}
              onClick={() => { void composer.cancelSend(); editor.focus(); }}>
              <Show when={heldSend()} fallback={tr("Cancel send")}><Icon name="lock" size={13} /></Show>
            </button>
          </Show>
        </div>
        <div class="cmp-actions" hidden={!input()}>
          <Show when={v()?.session_status && v()!.session_status_error}>
            <button type="button" class="icon-btn cmp-attach" aria-label={tr("Refresh this session")} title={`${tr("Refresh this session")}\n${v()!.session_status}`}
              disabled={composer.operationLocked()} onClick={() => { void composer.refresh(); }}><Icon name="refresh-cw" size={17} /></button>
          </Show>
          <Show when={!retired() && allowRetryShown(v(), composer.operationLocked())}>
            <button type="button" class="btn ghost" title={tr("Check the terminal before sending again to avoid a duplicate message")}
              onClick={() => { void composer.allowRetry(); editor.focus(); }}><Icon name="refresh-cw" size={13} />{tr("Allow retry")}</button>
          </Show>
          <Show when={!child() && !retired()}><ModelSettingsButton /></Show>
          <Show when={!child() && act().stop.shown}>
            <button type="button" class="btn cmp-stop" aria-label={tr("Stop current turn")} title={act().stop.hint ?? USUAL_STOP()} disabled={act().stop.disabled}
              onClick={() => { stopTurn(); }}><Icon name="square" size={12} /><span>{tr("Stop")}</span></button>
          </Show>
          <button type="button" class="btn primary cmp-send" aria-label={tr("Send")} disabled={!composer.sendEnabled()}
            aria-busy={outboxReserved() || undefined} classList={{ "outbox-reserved": outboxReserved() }}
            title={v()?.waiting || (outboxReserved() ? tr("Sending…") : checking() ? checkingCaption()
              : v()?.ordinary_send_block || status().multiline ? status().text : sendLabel())}
            onClick={() => { void composer.send(); }}><span class="ell">{sendLabel()}</span><Icon name="arrow-up" size={17} stroke={2.4} /></button>
        </div>
      </div>
    </div>
  );
}
