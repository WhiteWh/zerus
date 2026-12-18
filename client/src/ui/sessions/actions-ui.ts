import type { Details } from "../../types";
import type { BatchAnswer, BatchConfirmation } from "./selection";
import { isRetiredAgy, processMayBeLive, type Session } from "./types";
import { tr, trNoop } from "../../i18n";

// Which session actions are offered and with which words, after the Qt
// SessionsWindow: the header actions (3884-3912), the context menu
// (5265-5380), the composer's Stop (3992-3999), the rename dialog (5698-5757,
// SessionTag.h) and the Terminate confirmation (5758-5828). Pure: the
// components only render it.

/** The session fields the action rules read: a catalog row, or a snapshot of one. */
export type ActionRow = Pick<Session,
  | "key" | "computer" | "name" | "machine" | "cmd" | "backend" | "state" | "tracked" | "resumable" | "activity" | "processState"
  | "archiveId" | "attention" | "unread" | "sharedRead" | "allowed" | "archiveReason" | "terminateReason" | "forgetReason" | "restoreReason" | "phase"
  | "restorePending" | "startupRetryAvailable" | "nativeReadiness"
  | "discovered" | "launchId" | "runId" | "conversationId" | "replyId" | "attentionSignature" | "created" | "fingerprint" | "sessionId"
  | "cwdPath" | "terminalSupported" | "terminalReported" | "terminalAttachSupported" | "terminalAttachReported"
  | "muted" | "sharedNotifications" | "notificationRevision" | "notificationConflict" | "gitWorktree" | "gitMetadataState"> & Partial<Pick<Session, "gitRoot">>;

/** A plain copy of the action fields, as they were when a menu or dialog opened. */
export function snapshotOf(s: ActionRow): ActionRow {
  return {
    key: s.key, computer: s.computer, name: s.name, machine: s.machine, cmd: s.cmd, backend: s.backend, state: s.state, tracked: s.tracked,
    resumable: s.resumable, activity: s.activity, processState: s.processState, archiveId: s.archiveId, attention: s.attention,
    unread: s.unread, sharedRead: s.sharedRead, allowed: s.allowed, archiveReason: s.archiveReason, terminateReason: s.terminateReason, forgetReason: s.forgetReason,
    restoreReason: s.restoreReason, restorePending: s.restorePending, startupRetryAvailable: s.startupRetryAvailable,
    nativeReadiness: s.nativeReadiness && { ...s.nativeReadiness },
    phase: s.phase, launchId: s.launchId, runId: s.runId, conversationId: s.conversationId, replyId: s.replyId, attentionSignature: s.attentionSignature,
    discovered: s.discovered && { ...s.discovered }, created: s.created, fingerprint: s.fingerprint, sessionId: s.sessionId,
    cwdPath: s.cwdPath, terminalSupported: s.terminalSupported, terminalReported: s.terminalReported,
    terminalAttachSupported: s.terminalAttachSupported, terminalAttachReported: s.terminalAttachReported,
    muted: s.muted, sharedNotifications: s.sharedNotifications, notificationRevision: s.notificationRevision,
    notificationConflict: s.notificationConflict,
    gitWorktree: s.gitWorktree, gitRoot: s.gitRoot, gitMetadataState: s.gitMetadataState,
  };
}

// Mute and Unmute (SessionsWindow.cpp 5310-5323, 5401-5414; SessionNotifications.h).

/** Pending shared notification changes allowed in all. */
export const MAX_PENDING_NOTIFICATIONS = 16;
export const MUTE_OFFLINE = trNoop("Connect to this session's host to change shared notifications.");
export const MUTE_HOST = trNoop("Update hgs on this session's host to support shared notification preferences.");
export const MUTE_IDENTITY = trNoop("Refresh this session's identity before changing shared notifications.");
export const MUTE_CONFLICT = trNoop("Conflicting shared notification preferences. Refresh the session.");
export const MUTE_PENDING = trNoop("A shared notification change is pending. Wait for its result.");
export const MUTE_ALLOW = trNoop("Allow future notifications for this session on all devices");
export const MUTE_SILENCE = trNoop("Mute notifications for this session on all devices");

/** SessionNotifications::identity: non-empty, at most `maximum` UTF-8 bytes, no control character. */
export function identityOk(value: string | undefined, maximum: number): boolean {
  if (!value || new TextEncoder().encode(value).length > maximum) return false;
  for (const ch of value) { const c = ch.codePointAt(0)!; if (c < 32 || c === 127) return false; }
  return true;
}

export const notificationIdentityOk = (s: Pick<ActionRow, "runId" | "conversationId">) => identityOk(s.runId, 128) && identityOk(s.conversationId, 256);

/** What the pending changes block: one per conversation of a computer, sixteen in all. */
export interface PendingNotifications { conversation: boolean; total: number }

export interface NotificationsState { label: "Mute" | "Unmute"; enabled: boolean; hint: string }

/**
 * The Mute entry of a row's context menu: undefined for an archived row. The
 * hint is the reason it is off (Qt's order: offline, no shared notifications,
 * identity, conflict, pending) or what the entry does.
 */
export function notificationsState(s: ActionRow, online: boolean, pending: PendingNotifications): NotificationsState | undefined {
  if (s.state === "archived") return undefined;
  const full = pending.conversation || pending.total >= MAX_PENDING_NOTIFICATIONS;
  const enabled = online && !!s.sharedNotifications && !s.notificationConflict && notificationIdentityOk(s) && !full;
  const hint = !online ? MUTE_OFFLINE
    : !s.sharedNotifications ? MUTE_HOST
    : !notificationIdentityOk(s) ? MUTE_IDENTITY
    : s.notificationConflict ? MUTE_CONFLICT
    : full ? MUTE_PENDING
    : s.muted ? MUTE_ALLOW : MUTE_SILENCE;
  return { label: s.muted ? trNoop("Unmute") : trNoop("Mute"), enabled, hint };
}

/**
 * The click-time check: the entry is still available on the live row, the run
 * is the one the menu showed, and the shared preferences have not changed since.
 */
export function notificationsStillAllowed(live: ActionRow, shown: ActionRow, online: boolean, pending: PendingNotifications): boolean {
  return !!notificationsState(live, online, pending)?.enabled && live.runId === shown.runId
    && live.notificationRevision === shown.notificationRevision && !!live.muted === !!shown.muted;
}

export interface MenuState {
  change: { label: "Pause session" | "Resume session" | "Restore session" | "Updating…"; enabled: boolean; reason?: string };
  rename: boolean;
  archive: { visible: boolean; enabled: boolean; reason?: string };
  end: {
    label: "Stop and archive…" | "Terminate session…" | "Forget saved session…" | "Forget archived session…";
    icon: "archive" | "circle-stop" | "trash";
    enabled: boolean;
    reason?: string;
  };
  /** Qt's composer Stop: shown while the turn works, enabled when the host can interrupt it. */
  stop: { visible: boolean; enabled: boolean; reason?: string };
  stopSaved: { visible: boolean; enabled: boolean; reason?: string };
}

export interface MenuOptions {
  /** Archive requires an online machine in the row's context menu. */
  context?: boolean;
  /** The write in flight is this session's interrupt. */
  interrupting?: boolean;
  /**
   * A selection batch runs (Qt's m_pending, store/batch.ts): every write entry
   * is off, and the header's change entry reads Updating….
   */
  batchRunning?: boolean;
  /** An archived row's name is taken by a live row of its computer (Qt's archiveNameOccupied): no Restore. */
  occupied?: boolean;
}

const NO_REASON = trNoop("This native adapter does not support this action in the current session state.");
const WORKING = ["working", "tool", "compacting"];

type LifecycleRow = Pick<ActionRow, "cmd"> & Partial<Pick<ActionRow,
  "backend" | "computer" | "tracked" | "nativeReadiness" | "sessionId" | "runId" | "conversationId">>;

export function lifecycleReady(s: LifecycleRow, op: "stop" | "pause" | "terminate"): boolean {
  const proof = s.nativeReadiness;
  return s.computer === "" && s.tracked === true && s.cmd === "codex" && proof?.version === 1
    && proof[op] === true && proof.session_id === s.sessionId
    && proof.run_id === s.runId && proof.conversation_id === s.conversationId;
}

/** Exact native lifecycle capabilities supplement the reported actions for the verified operation. */
export function allowedOp(s: LifecycleRow & Pick<ActionRow, "allowed"> & Partial<Pick<ActionRow, "processState">>, op: string, details?: Details): boolean {
  if (isRetiredAgy(s, details)) return false;
  if ((op === "pause" || op === "terminate") && lifecycleReady(s, op)) return true;
  if (op === "terminate" && s.processState === "unverified") return false;
  if (details?.allowed_actions) return details.allowed_actions.includes(op);
  if (s.allowed !== undefined) return s.allowed.split(" ").includes(op);
  return s.cmd !== "opencode" || op === "rename" || op === "forget";
}

const reasonFor = (s: ActionRow, op: "archive" | "terminate" | "forget" | "restore", details?: Details) =>
  (isRetiredAgy(s, details) ? trNoop("Legacy Antigravity sessions are read-only.") : undefined)
  || (op === "terminate" && s.processState === "unverified" ? trNoop("Session availability unverified") : undefined)
  || details?.action_reasons?.[op]
  || (op === "archive" ? s.archiveReason : op === "terminate" ? s.terminateReason : op === "restore" ? s.restoreReason : s.forgetReason)
  || NO_REASON;

/** An OpenCode session that allows forget and not terminate: Forget removes only its Zerus binding. */
export const forgetsBindingOnly = (s: Pick<ActionRow, "allowed" | "cmd">, details?: Details) =>
  s.cmd === "opencode" && allowedOp(s, "forget", details) && !allowedOp(s, "terminate", details);

/** Whether the end entry terminates a live session (else it forgets one). */
export const terminates = (s: Pick<ActionRow, "state" | "allowed" | "cmd">, details?: Details) =>
  s.state === "running" && !forgetsBindingOnly(s, details);

/** The same session types stop into Archive from the termination confirmation. */
const archivesOnTerminate = (s: Pick<ActionRow, "tracked" | "cmd"> & Partial<Pick<ActionRow, "backend">>) =>
  s.tracked && s.backend !== "agy" && ["codex", "claude", "kimi", "qwen", "hermes", "cursor", "agy"].includes(s.cmd);

export function menuState(s: ActionRow, online: boolean, updating: boolean, details?: Details, options: MenuOptions = {}): MenuState {
  const available = online && !updating && !options.batchRunning;
  const archived = s.state === "archived";
  const running = s.state === "running";
  const idle = s.activity === "idle" || !!details?.auth_required;
  // An unconfirmed fresh run has no resumable history yet. Only an explicit
  // native Pause capability may offer its existing exact-process stop path.
  const firstTurnPause = !s.conversationId && !details?.conversation_id
    && (details?.allowed_actions != null ? details.allowed_actions.includes("pause") : s.allowed?.split(" ").includes("pause") === true);
  const canPause = running && (lifecycleReady(s, "pause") || (processMayBeLive(s.processState)
    && (firstTurnPause || (s.resumable && idle && (!details || details.expected_id === "" || details.resume_message_can_send)))));
  // Restore (Qt canChange 5302-5304). The client's right-click selects the row
  // first, so its context menu is Qt's selected-row case, which reuses the
  // header's m_changeAction (5360). It also follows the computer's restore
  // decision, as batch Restore does: an archive that ended before its first
  // message saved no conversation (zerus-wyrqg).
  const restorable = allowedOp(s, "restore", details);
  const change = archived
    ? available && s.resumable && !!s.archiveId && (!options.occupied || !!s.restorePending) && restorable
    : available && ((canPause && allowedOp(s, "pause", details))
      || (!running && s.resumable && allowedOp(s, "resume", details)));
  const [agent, project] = s.name.split("/", 2);

  const archives = archivesOnTerminate(s);
  const currentDetails = details?.run_id === s.runId && details?.conversation_id === s.conversationId;
  const stopSavedSupported = (currentDetails ? details?.allowed_actions : undefined)?.includes("stop_saved")
    ?? s.allowed?.split(" ").includes("stop_saved") ?? false;
  const stopSavedVisible = !isRetiredAgy(s, details) && running && archives && !!s.runId && !!s.conversationId && s.resumable;
  const end: MenuState["end"] = terminates(s, details)
    ? {
      label: archives ? trNoop("Stop and archive…") : trNoop("Terminate session…"),
      icon: archives ? "archive" : "circle-stop",
      enabled: available && allowedOp(s, "terminate", details),
      reason: allowedOp(s, "terminate", details) ? undefined : reasonFor(s, "terminate", details),
    }
    : archived
      ? { label: trNoop("Forget archived session…"), icon: "trash", enabled: available && allowedOp(s, "forget", details) && !!s.archiveId, reason: allowedOp(s, "forget", details) ? undefined : reasonFor(s, "forget", details) }
      : { label: trNoop("Forget saved session…"), icon: "trash", enabled: available && allowedOp(s, "forget", details), reason: allowedOp(s, "forget", details) ? undefined : reasonFor(s, "forget", details) };

  // Stop follows the inspected turn (Qt's m_details); without details it stays off.
  const phase = details?.phase || s.phase || "";
  const working = !isRetiredAgy(s, details) && WORKING.includes(phase) && running && (s.processState !== "unverified" || lifecycleReady(s, "stop"));
  const interruptible = !!details?.interrupt_supported;
  const stop: MenuState["stop"] = {
    visible: working,
    enabled: working && online && interruptible && !options.interrupting,
    reason: options.interrupting ? trNoop("Interrupt is being sent…") : !online ? trNoop("Machine is offline")
      : !interruptible ? trNoop("Interrupt is unavailable. Open Terminal to stop this turn.") : undefined,
  };

  return {
    change: {
      label: updating || (options.batchRunning && !options.context) ? trNoop("Updating…") : archived ? trNoop("Restore session") : running ? trNoop("Pause session") : trNoop("Resume session"),
      enabled: change,
      reason: archived && !restorable ? reasonFor(s, "restore", details) : undefined,
    },
    rename: allowedOp(s, "rename", details) && available && !!agent && !!project && (!archived || !!s.archiveId),
    archive: {
      visible: s.cmd === "opencode"
        ? !archived && (allowedOp(s, "archive", details)
          || reasonFor(s, "archive", details) === trNoop("OpenCode still has a running child session. End its work in OpenCode before archiving."))
        : s.cmd !== "deepseek" && !isRetiredAgy(s, details) && (s.state === "paused" || s.state === "stopped"),
      enabled: (!options.context || online) && !updating && !options.batchRunning && allowedOp(s, "archive", details),
      reason: reasonFor(s, "archive", details),
    },
    end,
    stop,
    stopSaved: {
      visible: stopSavedVisible,
      enabled: stopSavedVisible && available && stopSavedSupported && processMayBeLive(s.processState),
      reason: stopSavedSupported ? undefined : trNoop("This computer cannot stop this session into Saved."),
    },
  };
}

/**
 * The Terminate confirmation and the call behind it: a tracked Codex, Claude
 * or Kimi session stops into Archive (`terminate --expected-run-id`), any
 * other live session is killed (`kill`).
 */
export function terminateCopy(s: Pick<ActionRow, "tracked" | "cmd" | "machine">): { title: string; text: string; detail: string; confirm: string; action: "terminate" | "kill" } {
  const archives = archivesOnTerminate(s);
  return {
    title: tr("Terminate session?"),
    text: archives
      ? tr("Running processes will stop. You can find the conversation in Archive.")
      : tr("Running processes will stop. Zerus cannot archive this session. The agent keeps its own conversation history."),
    detail: tr("Computer: %1", s.machine),
    confirm: archives ? tr("Stop and archive") : tr("Terminate session"),
    action: archives ? "terminate" : "kill",
  };
}

/**
 * The Forget saved session confirmation (terminateSession, 5767-5780): a
 * plain saved session, or an OpenCode binding that only Zerus forgets.
 */
export function forgetCopy(s: Pick<ActionRow, "name" | "machine">, binding: boolean): { title: string; text: string; detail: string; confirm: string } {
  return {
    title: tr("Forget saved session?"),
    text: binding
      ? tr("Forget %1 in Zerus? The conversation stays in OpenCode; only Zerus forgets it.", s.name)
      : tr("Remove %1 from HGS? The agent’s native conversation history is kept.", s.name),
    detail: tr("Computer: %1", s.machine),
    confirm: tr("Forget saved session"),
  };
}

/** The Forget archived session confirmation (terminateSession, 5771-5774 and 5788-5789): one archived instance only. */
export function forgetArchivedCopy(s: Pick<ActionRow, "name" | "machine">): { title: string; text: string; detail: string; confirm: string } {
  return {
    title: tr("Forget archived session?"),
    text: tr("Remove this archived instance of %1 from HGS? Other sessions with this name and the agent’s native conversation history are kept.", s.name),
    detail: tr("Computer: %1", s.machine),
    confirm: tr("Forget archived session"),
  };
}

/** The fields a name check reads from a row. */
type Named = Pick<Session, "computer" | "name">;
type Listed = Named & Pick<Session, "state">;

/** A session's computer and name, the key Qt's restores and archiveNameOccupied compare. */
export const nameKey = (s: Named) => `${s.computer}\n${s.name}`;

/**
 * Qt's archiveNameOccupied (SessionsWindow.cpp 3148-3154): a live (not
 * archived) row of the same computer has the archived row's name. One scan of
 * `rows`; a check of many rows builds `liveNameIndex` once instead.
 */
export function archiveNameOccupied(s: Named, rows: Readonly<Record<string, Listed | undefined>>): boolean {
  for (const id in rows) {
    const r = rows[id];
    if (r && r.state !== "archived" && r.computer === s.computer && r.name === s.name) return true;
  }
  return false;
}

/** The `nameKey` of every live row, for archiveNameOccupied over many rows: `index.has(nameKey(s))`. */
export function liveNameIndex(rows: Readonly<Record<string, Listed | undefined>>): Set<string> {
  const index = new Set<string>();
  for (const id in rows) {
    const r = rows[id];
    if (r && r.state !== "archived") index.add(nameKey(r));
  }
  return index;
}

/** The fixed part of a name (agent and project, with the slash after them) and the tag the rename dialog edits. */
export function renameParts(name: string): { prefix: string; tag: string } {
  const parts = name.split("/");
  return { prefix: `${parts.slice(0, 2).join("/")}/`, tag: parts.slice(2).join("/") };
}

/** SessionTag::problem: why a tag is not accepted, undefined when it is. */
export function tagProblem(tag: string): string | undefined {
  if (!tag) return tr("Enter a session name.");
  if (tag !== tag.trim()) return tr("Remove spaces at the beginning or end.");
  if (/[/:.\p{Cc}]/u.test(tag)) return tr("Names cannot contain /, : or . or control characters.");
  if (/[`$;&|<>(){}\[\]*?!#~\\'",\u2018-\u201e\p{Cf}]/u.test(tag)) return tr("Names cannot contain shell syntax or invisible formatting characters.");
  return undefined;
}

/** The rename dialog's check: the tag rule, then a live name already used on that computer. */
export function renameProblem(tag: string, s: Pick<ActionRow, "key" | "computer" | "name" | "machine" | "state">,
  rows: Iterable<Pick<Session, "key" | "computer" | "name" | "state">>): string | undefined {
  const invalid = tagProblem(tag);
  if (invalid) return invalid;
  if (s.state === "archived") return undefined;
  const name = renameParts(s.name).prefix + tag;
  for (const other of rows) {
    if (other.computer === s.computer && other.key !== s.key && other.state !== "archived" && other.name === name) {
      return tr("This name is already in use on %1.", s.machine);
    }
  }
  return undefined;
}

const text = (v: unknown) => (typeof v === "string" ? v : "");

/** The inspection fields the action rules read, from an inspect reply or an Activity `state` value. */
export function detailsFromInspection(value: unknown): Details | undefined {
  if (!value || typeof value !== "object" || Array.isArray(value)) return undefined;
  const v = value as Record<string, unknown>;
  const reasons: Record<string, string> = {};
  if (v.action_reasons && typeof v.action_reasons === "object") {
    for (const [op, reason] of Object.entries(v.action_reasons as Record<string, unknown>)) if (typeof reason === "string") reasons[op] = reason;
  }
  return {
    ...(typeof v.backend === "string" && v.backend ? { backend: v.backend } : {}),
    run_id: text(v.run_id),
    conversation_id: text(v.conversation_id),
    auth_required: v.auth_required === true,
    startup_retry_available: typeof v.startup_retry_available === "boolean" ? v.startup_retry_available : undefined,
    expected_id: text(v.expected_id),
    resume_message_can_send: v.resume_message_can_send === true,
    fork_supported: v.fork_supported === true,
    fork_reason: text(v.fork_reason),
    ...(typeof v.compact_context_supported === "boolean" ? { compact_context_supported: v.compact_context_supported } : {}),
    ...(typeof v.compact_context_reason === "string" ? { compact_context_reason: v.compact_context_reason } : {}),
    ...("fork_parent_id" in v ? { fork_parent_id: typeof v.fork_parent_id === "string" ? v.fork_parent_id : null } : {}),
    allowed_actions: Array.isArray(v.allowed_actions) ? v.allowed_actions.filter((a): a is string => typeof a === "string") : null,
    action_reasons: reasons,
    interrupt_supported: v.interrupt_supported === true,
    turn_started: typeof v.turn_started === "number" ? v.turn_started : 0,
    phase: text(v.phase),
    cwd: typeof v.cwd === "string" ? v.cwd : null,
    terminal_supported: typeof v.terminal_supported === "boolean" ? v.terminal_supported : null,
    terminal_attach_supported: typeof v.terminal_attach_supported === "boolean" ? v.terminal_attach_supported : null,
  };
}

/** NativeSessionCapabilities::terminal: whether the session has a terminal to attach to. */
export function terminal(s: Pick<ActionRow, "cmd" | "terminalSupported" | "terminalReported" | "terminalAttachSupported" | "terminalAttachReported"> & Partial<Pick<ActionRow, "backend">>, details?: Details): boolean {
  if (isRetiredAgy(s, details)) return false;
  if (s.cmd === "dsh" || s.cmd === "deepseek") return false;
  if (s.cmd === "opencode") {
    if (typeof details?.terminal_attach_supported === "boolean") return details.terminal_attach_supported;
    if (s.terminalAttachReported) return s.terminalAttachSupported;
  }
  if (typeof details?.terminal_supported === "boolean") return details.terminal_supported;
  if (s.cmd === "opencode" && !s.terminalReported) return false;
  return s.terminalSupported;
}

/**
 * Whether a saved session's agent gives a terminal once it runs again: the
 * CLI reports `terminal_supported` only for a live pane, never for a paused
 * or stopped row (zerus-5o1ns). DeepSeek and retired Antigravity records have
 * none, OpenCode attaches by its own capability, and every other agent does;
 * the resumed row's own `terminal` check runs before anything opens.
 */
export function terminalAfterResume(s: Pick<ActionRow, "cmd" | "terminalAttachSupported" | "terminalAttachReported"> & Partial<Pick<ActionRow, "backend">>, details?: Details): boolean {
  if (isRetiredAgy(s, details)) return false;
  if (s.cmd === "dsh" || s.cmd === "deepseek") return false;
  if (s.cmd === "opencode") {
    if (typeof details?.terminal_attach_supported === "boolean") return details.terminal_attach_supported;
    return s.terminalAttachReported && s.terminalAttachSupported;
  }
  return true;
}

/** The selected child identity, when its conversation has been inspected. */
export interface ChildIdentity { id: string; conversationId?: string; cwd?: string }

/** A Zerus-created shell has a launch, but no provider conversation or run. */
export function shellLaunch(s: ActionRow): string | undefined {
  const id = s.launchId;
  return s.cmd === "sh" && s.name.startsWith("sh/") && !s.tracked && !s.archiveId && s.state === "running"
    && !s.runId && !s.conversationId && s.created > 0 && id && /[1-9a-f]/.test(id)
    && /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/.test(id) ? id : undefined;
}

/** Qt's header and Details identity (SessionsWindow.cpp:4163-4173). */
export function sessionIdentity(s: ActionRow, details?: Pick<Details, "run_id" | "conversation_id">, child?: ChildIdentity) {
  const launch = !child && shellLaunch(s);
  if (launch) return { value: launch, title: trNoop("Launch ID"), caption: tr("Copy launch ID") };
  const conversation = child ? child.conversationId ?? "" : details?.conversation_id ?? s.conversationId ?? "";
  const fallback = child ? child.id : details?.run_id ?? s.runId ?? "";
  const value = conversation || fallback;
  const title = conversation || !fallback ? trNoop("Session ID") : child ? trNoop("Agent ID") : trNoop("Run ID");
  const caption = title === "Session ID" ? tr("Copy session ID") : title === "Agent ID" ? tr("Copy agent ID") : tr("Copy run ID");
  return { value, title, caption };
}

export interface CopyState {
  command: { label: "Copy connect command" | "Copy restore command"; enabled: boolean };
  reference: boolean;
  /** The folder to copy: the selected session's details first, else the row's (Qt's selectedDirectory). */
  folder: { enabled: boolean; path: string };
}

/** The copy entries (SessionsWindow.cpp 5306-5307, 5374-5376): Copy session name is always enabled. */
export function copyState(s: ActionRow, online: boolean, details?: Details): CopyState {
  const archived = s.state === "archived";
  const path = details?.cwd ?? s.cwdPath;
  return {
    command: { label: archived ? trNoop("Copy restore command") : trNoop("Copy connect command"), enabled: !isRetiredAgy(s, details) && (archived ? !!s.archiveId : terminal(s, details)) },
    reference: online && !!s.runId,
    folder: { enabled: path !== "", path },
  };
}

// Start fresh (SessionsWindow.cpp 4672-4704, 5333-5340).

export const FRESH_HINT = trNoop("Start with a new conversation and the same folder, account and model");
export const FRESH_TIP = trNoop("Start this stopped session with a new conversation and the same folder, account and model.");
/** Qt's refusal when running-ness changed since the menu opened (shared with the store). */
export const STATE_CHANGED = trNoop("The session state changed. Open its actions again.");
export const FRESH_CHANGED = trNoop("The session changed. Open its actions again.");

/** The header's Start fresh or Clear session slot (Qt 3808-3809): only in the main context, never with a subagent open. */
export function headerClearSlot(mainContext: boolean, state: ActionRow["state"]): "fresh" | "clear" | undefined {
  if (!mainContext || state === "archived") return undefined;
  return state === "paused" || state === "stopped" ? "fresh" : "clear";
}

/**
 * Qt's canStartStopped: online, paused or stopped, tracked, a Codex, Claude or
 * Kimi session, no write pending for it and no selection batch running
 * (`batchRunning`, Qt's m_pending). Qt's other blockers (terminating,
 * compacting, composer sending, rename in flight) have no client state yet.
 */
export function canStartStopped(s: Pick<ActionRow, "state" | "tracked" | "cmd"> & Partial<Pick<ActionRow, "backend">>, online: boolean, updating: boolean, batchRunning = false): boolean {
  return online && (s.state === "paused" || s.state === "stopped") && s.tracked && s.backend !== "agy" && ["codex", "claude", "kimi", "qwen", "hermes", "cursor", "agy"].includes(s.cmd)
    && !updating && !batchRunning;
}

/** The Start fresh entry of a paused or stopped row: undefined for any other row. */
export function freshEntry(s: ActionRow, online: boolean, updating: boolean, batchRunning = false): { enabled: boolean; hint: string } | undefined {
  if (s.state !== "paused" && s.state !== "stopped") return undefined;
  return { enabled: canStartStopped(s, online, updating, batchRunning), hint: FRESH_HINT };
}

export function freshCopy(s: Pick<ActionRow, "name" | "machine">): { title: string; text: string; confirm: string } {
  return {
    title: tr("Start fresh?"),
    text: tr("Start %1 on %2 with a new conversation?\n\nThe agent starts in the same folder with the same account and model, without the current conversation context. Earlier messages stay readable in Activity and in the agent’s native history, but Resume will no longer continue them.", s.name, s.machine),
    confirm: tr("Start fresh"),
  };
}

/** The confirmation check: the live row is the one the dialog named and still qualifies. */
export function freshStillValid(live: ActionRow, shown: ActionRow, online: boolean, updating: boolean, batchRunning = false): boolean {
  return live.key === shown.key && live.runId === shown.runId && live.conversationId === shown.conversationId
    && canStartStopped(live, online, updating, batchRunning);
}

/**
 * Qt's click-time check for Forget: running-ness must be as when the menu
 * opened ("changed"), else the dialog names the live row, with the run and
 * conversation in view (the selected row's details win).
 */
export function forgetOpening(menuRow: ActionRow, live: ActionRow, details?: Details): "changed" | { row: ActionRow; bound: ForgetScope } {
  if ((live.state === "running") !== (menuRow.state === "running")) return "changed";
  const row = snapshotOf(live);
  const binding = row.state !== "archived" && forgetsBindingOnly(row, details);
  return { row, bound: { binding, run: details ? details.run_id : row.runId ?? "", conversation: details ? details.conversation_id : row.conversationId ?? "" } };
}

export type DialogKind = "rename" | "terminate" | "stop_saved" | "fresh" | "forget" | "batch" | "fork" | "switch" | "resume_terminal";
/** What a forget dialog named: whether it forgets an OpenCode binding, and the run and conversation then in view. */
export interface ForgetScope { binding: boolean; run: string; conversation: string }
export type DialogOpen =
  | { kind: "fork"; row: ActionRow; details: Details }
  | { kind: "rename" | "terminate" | "stop_saved" | "fresh" | "archive" | "switch"; row: ActionRow }
  | { kind: "forget"; row: ActionRow; bound: ForgetScope }
  | { kind: "batch"; copy: BatchConfirmation; answer: (confirmed: BatchAnswer) => void }
  /** Resume and open terminal (store/sessionTerminal.ts): `answer` gets true for the confirm button, false otherwise. */
  | { kind: "resume_terminal"; row: ActionRow; answer: (confirmed: boolean) => void };
export type DialogState = DialogOpen | undefined;
export type DialogEvent = ({ type: "open" } & DialogOpen) | { type: "close" };

/** One dialog at a time: opening replaces whatever is open, closing clears it. */
export function dialogReducer(_state: DialogState, event: DialogEvent): DialogState {
  if (event.type !== "open") return undefined;
  if (event.kind === "batch") return { kind: "batch", copy: event.copy, answer: event.answer };
  if (event.kind === "resume_terminal") return { kind: "resume_terminal", row: event.row, answer: event.answer };
  if (event.kind === "fork") return { kind: "fork", row: event.row, details: event.details };
  return event.kind === "forget" ? { kind: "forget", row: event.row, bound: event.bound } : { kind: event.kind, row: event.row };
}

/** A disabled menu item neither closes the menu nor runs its action. */
export const menuItemActivates = (item: { disabled?: boolean }) => !item.disabled;
