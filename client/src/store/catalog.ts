import { batch, createMemo, createSignal, untrack } from "solid-js";
import { createCatalogParents } from "./catalogParents";
import { createTaskTargets } from "./taskTargets";
import { checkTerminalReplacement, saveTerminal, terminalParent } from "./discovered";
import { applyMachines, machineCards } from "./machines";
import { gitFor, gitPath } from "./gitStatus";
import { createStore, produce, reconcile, unwrap } from "solid-js/store";
import type { Batch, ComputerId, RowOut, ViewRow } from "../types";
import type { AgentKind, Session, Status } from "../ui/sessions/types";
import { marks as appMarks, replyKey, type RowMarks } from "./marks";
import { connectionOf } from "./overview";
import { childRows } from "../ui/sessions/subagents";
import { keepWarmOf } from "../ui/sessions/keep-warm";
import { draftKey, nameDraftKey } from "./draftKeys";
import { tr } from "../i18n";
import { settings } from "./settings";
import { sessionNoticeMode } from "../ui/sessions/leadNotices";
import { createGitProjection } from "./git";
import { anchorRetry, type RetryState } from "./retry";
import { desktopService } from "./desktopService";

/** Task 244: a lead's reply to a turn only the team's pastes opened is not
 * unread unless the lead's mode for team notices is Full (no mark, count or
 * Waiting reply badge); the owner's own turns stay as they are. */
export function quietTeamReply(computer: ComputerId, key: string, v: Pick<ViewRow, "team_lead" | "reply_team_notice">,
  values: Record<string, unknown> = settings): boolean {
  return !!v.team_lead && !!v.reply_team_notice
    && sessionNoticeMode(values["teams/leadNoticeSessions"], rowId(computer, key), values["teams/leadNotices"]) !== "full";
}

// The catalog: every live session row of every computer, keyed by
// computer + "\n" + catalog key. A batch is one reactive transaction. An
// upsert reconciles into the existing row object, so unchanged rows keep their
// identity and a changed row updates only the DOM bound to its changed fields
// (rebuilding rows on every delta made the round 1 mockup flicker). A replace
// swaps one computer's rows in the same transaction: the old rows stay on
// screen until the replacement exists, never an empty list in between.

export const rowId = (computer: ComputerId, key: string) => `${computer}\n${key}`;
const computerOf = (id: string) => id.slice(0, id.indexOf("\n"));

export interface ComputerState {
  id: ComputerId;
  /** probing, unsupported, live, polled, reconnecting or ended. */
  status: string;
  /** Restart attempt while reconnecting. */
  attempt: number;
  /** This app's own supervisor's restart schedule, anchored on arrival. */
  retry?: RetryState;
}

export interface CatalogState {
  rows: Record<string, Session>;
  /** Arrival order. The list groups rows by the organization's projects and ranks, ties in this order (ui/sessions/model.ts). */
  order: string[];
  computers: Record<ComputerId, ComputerState>;
  /** Task 235: computers whose rows are the last list on disk (when it was saved, epoch seconds) until their live listing replaces them. */
  stale: Record<ComputerId, number>;
}

const KINDS = new Set<Status>(["attention", "working", "background", "scheduled", "ready", "error", "offline", "paused", "waiting", "starting", "ended"]);
const AGENTS = new Set<AgentKind>(["claude", "codex", "kimi", "qwen", "hermes", "cursor", "deepseek", "opencode", "ollama", "agy", "sh"]);

/** The presentation kind of a view row; Qt gives `sh` its own Shell badge. */
export function agentKind(agent: string | undefined): AgentKind {
  const a = (agent ?? "").toLowerCase();
  if (a === "dsh") return "deepseek";
  if (["bash", "zsh", "fish", "dash", "ksh", "mksh", "tcsh", "csh", "shell"].includes(a)) return "sh";
  return AGENTS.has(a as AgentKind) ? (a as AgentKind) : "unknown";
}

/**
 * The presentation status. The core sends a status kind; raw listing
 * vocabularies (activity, phase) are accepted too, so a row always lands in
 * one of the list's states.
 */
export function statusOf(v: ViewRow): Status {
  const s = (v.status ?? "").toLowerCase();
  const phase = (v.phase ?? "").toLowerCase();
  if (v.attention === true || s === "attention" || phase === "approval" || phase === "input") return "attention";
  if (KINDS.has(s as Status)) return s as Status;
  switch (s) {
    case "busy": case "tool": case "compacting": return "working";
    case "archived": return "ended";
    case "stopped": case "saved": return "paused";
    case "interrupted": case "exited": return "error";
  }
  switch (phase) {
    case "working": case "tool": case "compacting": return "working";
    case "starting": return "starting";
    case "error": case "interrupted": return "error";
  }
  return "ready";
}

/** Captions as in Qt (SessionPresentation::status), for the states a view row carries. */
export function captionOf(status: Status, v: ViewRow): string {
  const phase = (v.phase ?? "").toLowerCase();
  switch (status) {
    case "attention": return phase === "approval" ? tr("Needs approval") : phase === "input" ? tr("Needs input") : tr("Needs attention");
    case "working": return phase === "tool" ? tr("Using a tool") : phase === "compacting" ? "Compacting" : "Working";
    case "background": return "Background";
    case "scheduled": return "Scheduled";
    case "ready": return v.unread ? tr("New reply") : "Ready";
    case "error": return phase === "interrupted" ? "Interrupted" : "Error";
    case "offline": return "Offline";
    case "paused": return "Paused";
    case "waiting": return tr("Waiting for result");
    case "starting": return "Starting";
    case "ended": return "Archived";
  }
}

const text = (value: unknown) => (typeof value === "string" ? value : "");
const optional = (value: unknown) => (typeof value === "string" && value ? value : undefined);

/**
 * One catalog row from a view row, with this device's marks applied (store/marks.ts).
 * Every field is always present so reconcile compares like with like.
 */
export function toSession(computer: ComputerId, key: string, v: ViewRow, marks: Pick<RowMarks, "overlay"> = appMarks): Session {
  const status = statusOf(v);
  const phase = (v.phase ?? "").toLowerCase();
  const known = KINDS.has((v.status ?? "").toLowerCase() as Status) || !v.status;
  const reason = typeof v.attention === "string" ? v.attention : phase === "approval" ? "approval" : phase === "input" ? "question" : "";
  // The core words the caption as Qt does; a status that is not a kind is a caption too.
  const candidate = v.discovered_terminal;
  const discovered = candidate && !v.tracked && !v.session_id && !v.run_id && !v.conversation_id && !v.launch_id
    && (!v.state || v.state === "running") && /^\d{1,10}:\d{1,20}:\d{1,20}$/.test(candidate.id)
    && candidate.id.split(":")[2] === String(v.created) ? { ...candidate, machine: machineCards[computer]?.machine_id || JSON.stringify([computer, v.machine]) } : undefined;
  const caption = discovered ? "tmux" : text(v.caption) || (known ? captionOf(status, v) : text(v.status));
  const summary = discovered ? "" : text(v.summary);
  const attention: Session["attention"] = status === "attention" ? (reason === "approval" ? "approval" : reason === "question" ? "question" : "reply") : undefined;
  const quiet = quietTeamReply(computer, key, v);
  const readiness = v.native_readiness;
  const nativeReadiness = !computer && readiness?.version === 1 &&
    readiness.session_id && readiness.session_id === v.session_id &&
    readiness.run_id && readiness.run_id === v.run_id &&
    readiness.conversation_id && readiness.conversation_id === v.conversation_id
    ? readiness : undefined;
  const base: Session = {
    key: rowId(computer, key),
    catalogKey: key,
    computer,
    name: text(v.name),
    title: discovered ? text(v.name) : text(v.title) || text(v.name),
    machine: text(v.machine) || computer || "this computer",
    rawMachine: text(v.machine),
    project: text(v.project) || "Inbox",
    discovered,
    agent: agentKind(discovered?.program ?? v.agent),
    model: text(v.model),
    effort: optional(v.effort),
    cwd: text(v.folder),
    branch: optional(v.branch),
    worktree: optional(v.worktree),
    gitWorktree: typeof v.git_worktree === "boolean" ? v.git_worktree : undefined,
    git: undefined,
    gitMetadataState: optional(v.git_metadata_state),
    gitDetached: v.git_detached === true,
    status,
    caption,
    phase: phase || undefined,
    summary,
    unread: !!v.unread && !quiet,
    draft: false,
    muted: !!v.muted,
    providerRefusal: v.provider_refusal === "current" || v.provider_refusal === "earlier" ? v.provider_refusal : undefined,
    providerRefusalAt: typeof v.provider_refusal_at === "number" && v.provider_refusal_at > 0 && Number.isFinite(v.provider_refusal_at)
      ? v.provider_refusal_at : undefined,
    attention,
    scheduleNext: undefined,
    backgroundJobs: typeof v.background === "number" ? v.background : undefined,
    sessionState: optional(v.session_state),
    stateReason: v.state_reason,
    build: v.build,
    lastActive: typeof v.last_active === "number" ? v.last_active : undefined,
    replyAt: typeof v.reply_at === "number" ? v.reply_at : undefined,
    cacheTtl: v.cache_ttl,
    services: v.services?.length ? v.services : undefined,
    backgroundCommand: optional(v.background_command),
    subagents: v.subagents ? childRows(v.subagents, v.subagent_counts_complete) : undefined,
    subagentCountsComplete: !!v.subagent_counts_complete,
    reviewLater: false,
    attentionNeeded: typeof v.needs_attention === "boolean" ? v.needs_attention : undefined,
    childAttention: !!v.child_attention,
    optionalQuestions: typeof v.optional_question_count === "number" ? v.optional_question_count : undefined,
    updatedAt: typeof v.updated_at === "number" ? v.updated_at : undefined,
    turnStarted: typeof v.turn_started === "number" && v.turn_started > 0 ? v.turn_started : undefined,
    runId: optional(v.run_id),
    launchId: optional(v.launch_id),
    sessionId: optional(v.session_id),
    sharedFavorite: typeof v.favorite === "boolean" && typeof v.favorite_revision === "number"
      && Number.isSafeInteger(v.favorite_revision) && v.favorite_revision >= 0
      ? { on: v.favorite, revision: v.favorite_revision } : undefined,
    nativeReadiness,
    parent: discovered ? terminalParent(discovered, discovered.machine) : v.parent ?? undefined,
    quiet: !discovered && !!v.quiet,
    conversationId: optional(v.conversation_id),
    terminalConversationId: typeof v.conversation_id === "string" ? v.conversation_id : undefined,
    compactKeys: v.compact_keys,
    cmd: discovered ? "tmux" : text(v.agent),
    accountProvider: discovered ? "" : text(v.account_provider) || (v.agent === "deepseek" ? "dsh" : text(v.agent)),
    accountId: text(v.account_id),
    accountHome: text(v.account_home),
    accountReported: v.account_binding_reported ?? (typeof v.account_id === "string" || typeof v.account_home === "string"),
    backend: optional(v.backend),
    // A row without a state is running, as Qt's HgsClient reads it.
    state: typeof v.state === "string" ? v.state : "running",
    tracked: !!v.tracked,
    resumable: !!v.resumable,
    startupRetryAvailable: v.startup_retry_available === true || undefined,
    activity: text(v.activity),
    processState: text(v.process_state),
    conversationState: text(v.conversation_state),
    archiveId: optional(v.archive_id),
    replyId: optional(v.reply_id),
    attentionSignature: optional(v.attention_signature),
    sharedRead: !!v.shared_read,
    allowed: Array.isArray(v.allowed_actions) ? v.allowed_actions.join(" ") : undefined,
    archiveReason: optional(v.action_reasons?.archive),
    terminateReason: optional(v.action_reasons?.terminate),
    forgetReason: optional(v.action_reasons?.forget),
    restoreReason: optional(v.action_reasons?.restore),
    restorePending: v.restore_pending === true || undefined,
    cwdPath: text(v.cwd),
    cwdCanonical: text(v.cwd_canonical),
    gitRoot: text(v.git_root),
    terminalSupported: v.terminal_supported ?? (v.backend !== "agy" && !["deepseek", "dsh", "opencode"].includes(text(v.agent))),
    terminalReported: !!v.terminal_reported,
    terminalAttachSupported: !!v.terminal_attach_supported,
    terminalAttachReported: !!v.terminal_attach_reported,
    bulkLifecycle: !discovered && (v.bulk_lifecycle_supported ?? (v.backend !== "agy" && text(v.agent) !== "opencode")),
    // The host's values the marks overlay reads.
    created: typeof v.created === "number" ? Math.trunc(v.created) : 0,
    fingerprint: text(v.attention_fingerprint),
    needsAction: !!v.needs_action,
    ackStatus: v.acknowledged_status ? statusOf({ name: "", status: v.acknowledged_status }) : status,
    ackCaption: discovered ? caption : text(v.acknowledged_caption) || caption,
    unreadCandidate: typeof v.unread_candidate === "boolean" ? v.unread_candidate : undefined,
    baseAttentionNeeded: typeof v.needs_attention === "boolean" ? v.needs_attention : undefined,
    baseChildAttention: !!v.child_attention,
    baseNotificationError: !!v.notification_error,
    baseStatus: status,
    baseCaption: caption,
    baseAttention: attention,
    baseUnread: !!v.unread && !quiet,
    quietReply: quiet,
    baseSummary: summary,
    baseMuted: !!v.muted,
    readReplyId: optional(v.read_reply_id),
    localReadReply: !!v.local_read_reply,
    localReadAttention: !!v.local_read_attention,
    readAttentionSignature: optional(v.read_attention_signature),
    sharedNotifications: !!v.shared_notifications,
    notificationRevision: typeof v.notification_revision === "number" ? v.notification_revision : undefined,
    keepWarm: keepWarmOf(v.keep_warm),
    advisorBindingId: optional(v.advisor_binding_id),
    advisorSessionId: optional(v.advisor_session_id),
    advisorConversation: v.advisor_conversation,
    questionRouting: questionRoutingOf(v.question_routing),
  };
  // Task 252: the folder's git status once the list asked for it (store/gitStatus.ts).
  base.git = gitFor(base, computerFresh(computer));
  return Object.assign(base, marks.overlay(base));
}

/**
 * The host's per-child question route switch, when it reports a valid one: under
 * session-question-routing-v2 with `person_off`, a display-only mirror of the person's
 * latch, whose authority is the child's computer's service (zerus-sa9qn.50).
 */
export function questionRoutingOf(value: unknown): { sendToParent: boolean; revision: number; personOff: boolean } | undefined {
  if (!value || typeof value !== "object") return undefined;
  const v = value as Record<string, unknown>;
  const keys = Object.keys(v).length;
  if (!(keys === 2 || (keys === 3 && typeof v.person_off === "boolean"))) return undefined;
  if (typeof v.send_to_parent !== "boolean" || typeof v.revision !== "number" || !Number.isInteger(v.revision) || v.revision < 0) return undefined;
  return { sendToParent: v.send_to_parent, revision: v.revision, personOff: v.person_off === true };
}

// Keep absent optional fields out of new store rows. Solid creates a
// descriptor for every own key on first proxy access. Reconcile adds
// fields to the same object and removes them again as updates arrive.
function presentFields<T extends object>(row: T): T {
  const result = {} as T;
  for (const key in row) {
    if (Object.hasOwn(row, key) && row[key] !== undefined) result[key] = row[key];
  }
  return result;
}

/** How long a `replaced` removal waits for the new run of the same name. */
const REPLACED_MS = 10_000;

/** `marks` given: the catalog applies them and they refresh it. Without, rows get the app's overlay and nothing is attached. */
export function createCatalog(given?: RowMarks, onMachines?: (b: Batch) => void) {
  const marks = given ?? appMarks;
  const [catalog, setCatalog] = createStore<CatalogState>({ rows: {}, order: [], computers: {}, stale: {} });
  // Bumped with every change to the rows, their order or the computers, once
  // per batch: whole-catalog aggregates track this instead of each field of
  // every row (zerus-5wmh.66.50).
  const [revision, setRevision] = createSignal(0);
  const git = createGitProjection({
    row: (id) => catalog.rows[id],
    online: (computer) => catalog.computers[computer]?.status === "live",
    patch: (id, value) => { if (catalog.rows[id]) setCatalog("rows", id, "git", value); },
  });
  const changed = () => setRevision((n) => n + 1);
  // `replaced` removals by computer + name, so the next run of that name can
  // inherit selection and drafts (the remove and its upsert may land in
  // different batches).
  const replaced = new Map<string, { id: string; at: number }>();
  const replacedListeners = new Set<(oldId: string, newId: string) => void>();
  const taskTargets = createTaskTargets();
  // Current named rows, for an upsert/removal split in either arrival order.
  const currentNames = new Map<string, Set<string>>();
  // Marks also cover archived rows. Keep them out of successor matching.
  const archivedNames = new Map<string, Set<string>>();
  const namesOf = (s: Session) => s.archiveId || s.state === "archived" ? archivedNames : currentNames;
  // Session references survive renames. Update the index with the catalog,
  // never by walking the session list for a rendered event or a link click.
  const conversations = new Map<string, Set<string>>();
  const parents = createCatalogParents(() => unwrap(catalog), conversations);
  // The footer counts distinct reply keys, including hidden rows. A second
  // run of a conversation can arrive before the first one disappears.
  const unread = new Map<string, number>();
  const [unreadReplyCount, setUnreadReplyCount] = createSignal(0);
  const unreadKey = (s?: Session, state: Pick<Session, "unreadReply" | "reviewLater"> | undefined = s) =>
    s && state?.unreadReply && !state.reviewLater ? replyKey(s.computer, s.cmd, s.conversationId ?? "") : undefined;
  const updateUnread = (before?: string, after?: string) => {
    if (before === after) return;
    if (before) {
      const count = unread.get(before);
      if (count && count > 1) unread.set(before, count - 1);
      else unread.delete(before);
    }
    if (after) unread.set(after, (unread.get(after) ?? 0) + 1);
    setUnreadReplyCount(unread.size);
  };
  given?.attach({
    rows: () => unwrap(catalog.rows),
    unreadReplyCount,
    named: (computer, name) => {
      const key = JSON.stringify([computer, name]);
      return [...(currentNames.get(key) ?? []), ...(archivedNames.get(key) ?? [])];
    },
    conversation: id => conversations.get(id) ?? [],
    patch: (id, fields) => {
      const row = unwrap(catalog).rows[id];
      updateUnread(unreadKey(row), unreadKey(row, fields));
      setCatalog("rows", id, fields);
      changed();
    },
  });
  const activityTarget = (computer: string, name: string, conversation?: string, archive?: string, machineBound = false) => {
    const ids = conversation ? conversations.get(conversation) : currentNames.get(JSON.stringify([computer, name]));
    if (!ids || ids.size > 16) return;
    let found: Session | undefined;
    for (const id of ids) {
      const row = catalog.rows[id];
      if (!row || (!machineBound && row.computer !== computer) || (row.archiveId || "") !== (archive || "")) continue;
      if (found) return;
      found = row;
    }
    return found;
  };
  const appearedAfter = new Map<string, { id: string; name: string }>();
  const nameKey = (row: Session) => JSON.stringify([row.computer, row.name]);
  const forgetCurrent = (id: string, row: Session | undefined) => {
    if (!row) return;
    const names = namesOf(row), identity = nameKey(row), entries = names.get(identity);
    entries?.delete(id);
    if (entries?.size === 0) names.delete(identity);
    if (row.conversationId) {
      const group = conversations.get(row.conversationId);
      group?.delete(id);
      if (!group?.size) conversations.delete(row.conversationId);
    }
  };
  const currentSuccessor = (id: string, row: Session): Session | undefined => {
    const successor = appearedAfter.get(id), next = successor && catalog.rows[successor.id];
    return next && successor.name === nameKey(row) && nameKey(next) === successor.name
      && !next.archiveId && next.state !== "archived" ? next : undefined;
  };
  // A removal without a reason (the background service's journal and its
  // baselines keep only each key's final row) hands selection over only as a
  // coalesced full catalog does: to the unique, known same-conversation run of
  // that name, in either delivery order. Insertion order is age order.
  type Orphan = { id: string; computer: ComputerId; name: string; runId: string; conversationId: string; at: number };
  const orphans = new Map<string, Orphan>();
  const conversationKey = (row: Pick<Orphan, "computer" | "name" | "conversationId">) => JSON.stringify([row.computer, row.name, row.conversationId]);
  const knownRun = (row: Session | undefined): row is Session & { runId: string; conversationId: string } =>
    !!row?.runId && !!row.conversationId && !row.archiveId && row.state !== "archived";
  const uniqueSuccessor = (from: Orphan, gone: ReadonlySet<string>): string | undefined => {
    let found: string | undefined;
    for (const id of currentNames.get(JSON.stringify([from.computer, from.name])) ?? []) {
      const next = catalog.rows[id];
      if (id === from.id || gone.has(id) || !knownRun(next) || next.conversationId !== from.conversationId || next.runId === from.runId) continue;
      if (found) return undefined;
      found = id;
    }
    return found;
  };
  const pruneOrphans = (now: number) => {
    for (const [identity, orphan] of orphans) {
      if (now - orphan.at <= REPLACED_MS) break;
      orphans.delete(identity);
    }
  };
  /** The draft keys of the nonempty drafts (Rust's `draft_keys`): a row's `draft` mark. */
  let drafts = new Set<string>(), childDraftParents = new Set<string>();
  // A row keyed by session ID also counts a draft still under its name key,
  // which moves to the ID key when its composer opens.
  const drafted = (row: Pick<Session, "computer" | "catalogKey" | "name" | "sessionId">) => {
    if (!drafts.size) return false;
    const ref = { computer: row.computer, key: row.catalogKey, name: row.name, archive_id: null, session_id: row.sessionId ?? null };
    return [draftKey(ref), nameDraftKey(ref)].some((owner) => drafts.has(owner) || childDraftParents.has(owner));
  };

  // The durable-identity index (sessionRowId below), maintained
  // incrementally: `owners` maps each indexed row id to the identity key it
  // contributes and `members` groups rows by computer and durable session ID
  // in arrival order. Drafts span conversations, while bindings below still
  // require the exact conversation. A batch's upserted and removed
  // rows update these in place, so the index never rebuilds across the whole
  // catalog, and `identityRev` bumps only when an indexed row actually
  // changed: an unrelated revision — a computer status, a marks or draft
  // change — leaves the cached winners intact.
  const owners = new Map<string, string>();
  const members = new Map<string, string[]>();
  // Consumers can extend an immutable view only if they observed the
  // immediately preceding order. A skipped generation requires a full read.
  let orderStep = { sequence: 0, from: -1 };
  const orderChange = () => orderStep;
  const [identityRev, setIdentityRev] = createSignal(0);
  let snapshot: Map<string, string> | undefined;

  /** A row's durable identity key; undefined when it has no session ID. */
  const identityKeyOf = (row: Pick<Session, "computer" | "sessionId" | "conversationId">) =>
    row.sessionId ? `${row.computer}\n${row.sessionId}\n${row.conversationId || ""}` : undefined;
  const memberKey = (identity: string) => identity.split("\n", 2).join("\n");

  /** Drop one row's membership; the next arrival of its key stays first. */
  const dropMember = (id: string, key: string) => {
    owners.delete(id);
    const bucket = memberKey(key);
    const list = members.get(bucket);
    if (!list) return;
    const at = list.indexOf(id);
    if (at >= 0) list.splice(at, 1);
    if (!list.length) members.delete(bucket);
  };

  /**
   * Give one upserted row its current identity; true when its membership
   * changed. The key already held: first arrival wins as the ordered scan's
   * first match did, so the row joins the members by its catalog position —
   * a row the catalog does not hold yet (fresh this batch) joins last, as the
   * catalog's arrival order appends it.
   */
  const reindex = (id: string, row: Session): boolean => {
    const key = identityKeyOf(row);
    const previous = owners.get(id);
    if (key === previous) return false;
    if (previous !== undefined && key !== undefined && memberKey(previous) === memberKey(key)) {
      owners.set(id, key);
      return true;
    }
    if (previous !== undefined) dropMember(id, previous);
    if (key === undefined) return true;
    const bucket = memberKey(key);
    const list = members.get(bucket);
    if (!list) members.set(bucket, [id]);
    else {
      const at = catalog.order.indexOf(id);
      if (at < 0) list.push(id);
      else {
        let join = list.length;
        for (let index = 0; index < list.length; index += 1) {
          const other = catalog.order.indexOf(list[index]);
          if (other < 0 || other > at) { join = index; break; }
        }
        list.splice(join, 0, id);
      }
    }
    owners.set(id, key);
    return true;
  };

  /** Give up a removed row's membership; true when it held one. */
  const unindex = (id: string): boolean => {
    const key = owners.get(id);
    if (key === undefined) return false;
    dropMember(id, key);
    return true;
  };

  // List membership already tracks arrivals and removals. For an existing
  // card, notify its section only if the saved density identity changed.
  const densityListeners = new Set<(id: string) => void>();
  const sectionDensity = {
    keys: (id: string) => unwrap(catalog).rows[id]?.compactKeys,
    subscribe(listener: (id: string) => void) {
      densityListeners.add(listener);
      return () => densityListeners.delete(listener);
    },
  };
  const put = (id: string, next: Session, fresh: string[], delta = true) => {
    // The streamed projection wins for the rows it follows; the others keep task 252's folder answer from toSession.
    next.git = git.project(next) ?? next.git;
    next.draft = drafted(next);
    if (delta && !catalog.rows[id] && !next.archiveId && next.state !== "archived") {
      const identity = nameKey(next), previous = currentNames.get(identity);
      if (previous?.size === 1) appearedAfter.set(previous.values().next().value!, { id, name: identity });
    }
    const previous = unwrap(catalog.rows[id]);
    updateUnread(unreadKey(previous), unreadKey(next));
    taskTargets.update(previous, next);
    checkTerminalReplacement(previous, next);
    parents.update(previous, next);
    if (previous && densityListeners.size) {
      const a = previous.compactKeys, b = next.compactKeys;
      if (a?.length !== b?.length || a?.[0] !== b?.[0] || a?.[1] !== b?.[1]) {
        for (const listener of densityListeners) listener(id);
      }
    }
    forgetCurrent(id, previous);
    if (next.conversationId) {
      const group = conversations.get(next.conversationId) ?? new Set<string>();
      group.add(id);
      conversations.set(next.conversationId, group);
    }
    if (catalog.rows[id]) setCatalog("rows", id, reconcile(next));
    else {
      setCatalog("rows", id, next);
      fresh.push(id);
    }
    const names = namesOf(next), identity = nameKey(next), entries = names.get(identity) ?? new Set<string>();
    entries.add(id);
    names.set(identity, entries);
  };

  const inheritReplaced = (next: Session) => {
    const named = replaced.get(`${next.computer}\n${next.name}`);
    if (!named || named.id === next.key) return;
    replaced.delete(`${next.computer}\n${next.name}`);
    if (Date.now() - named.at <= REPLACED_MS) for (const listener of replacedListeners) listener(named.id, next.key);
  };

  // The core's order: computers, replaces, removes, upserts (Activity goes to its own store).
  function applyBatch(b: Batch) {
    batch(() => {
      // Task 235: a computer's cached rows are stale until its live listing replaces them.
      for (const [computer, saved] of Object.entries(b.stale ?? {})) setCatalog("stale", computer, saved ?? undefined!);
      for (const c of b.computers) {
        const retry = c.status === "ended" ? undefined : catalog.computers[c.computer]?.retry;
        setCatalog("computers", c.computer, { id: c.computer, status: c.status, attempt: c.attempt ?? 0, retry });
      }
      const arrived = performance.now();
      for (const r of b.retries ?? []) {
        if (!catalog.computers[r.computer]) continue;
        setCatalog("computers", r.computer, "retry", anchorRetry(catalog.computers[r.computer].retry, r, arrived));
      }
      onMachines?.(b);
      const fresh: string[] = [];
      const gone = new Set<string>();
      const upserted: Session[] = [];
      const resumed = new Map<string, string>();
      for (const r of b.replaces) {
        // No previous rows on first load, so no selection to transfer.
        const order = unwrap(catalog.order);
        const keep = order.length ? new Set<string>() : undefined;
        const successors = order.length ? new Map<string, Session | null>() : undefined;
        for (const row of r.rows) {
          const id = rowId(r.computer, row.key);
          keep?.add(id);
          const next = presentFields(toSession(r.computer, row.key, row.row, marks));
          put(id, next, fresh, false);
          upserted.push(next);
          if (successors && next.runId && next.conversationId && !next.archiveId && next.state !== "archived") {
            const identity = JSON.stringify([next.name, next.conversationId]);
            successors.set(identity, successors.has(identity) ? null : next);
          }
        }
        if (!keep || !successors) continue;
        for (const id of order) if (computerOf(id) === r.computer && !keep.has(id)) {
          gone.add(id);
          const previous = catalog.rows[id];
          // Coalescing into a full catalog loses the explicit removal reason.
          // Carry selection only to a unique, known same-conversation run.
          if (!previous?.runId || !previous.conversationId || previous.archiveId || previous.state === "archived") continue;
          const next = successors.get(JSON.stringify([previous.name, previous.conversationId]));
          if (next && next.runId !== previous.runId) resumed.set(id, next.key);
        }
      }
      const reasonless: Orphan[] = [];
      const now = Date.now();
      for (const k of b.removes) {
        const id = rowId(k.computer, k.key);
        const row = catalog.rows[id];
        if (!row) continue;
        if (k.reason === "replaced") {
          replaced.set(`${k.computer}\n${row.name}`, { id, at: now });
          const next = currentSuccessor(id, row);
          if (next) resumed.set(id, next.key);
        } else if (!k.reason && knownRun(row)) {
          reasonless.push({ id, computer: row.computer, name: row.name, runId: row.runId, conversationId: row.conversationId, at: now });
        }
        gone.add(id);
      }
      for (const u of b.upserts) {
        const id = rowId(u.computer, u.key);
        const next = presentFields(toSession(u.computer, u.key, u.row, marks));
        gone.delete(id);
        put(id, next, fresh);
        upserted.push(next);
      }
      // After this batch's upserts, so a successor in the same batch counts.
      pruneOrphans(now);
      const adopted: [string, string][] = [];
      for (const from of reasonless) {
        if (!gone.has(from.id)) continue;
        const to = uniqueSuccessor(from, gone);
        const identity = conversationKey(from);
        orphans.delete(identity);
        if (to) resumed.set(from.id, to);
        else orphans.set(identity, from);
      }
      for (const next of upserted) {
        if (!orphans.size) break;
        if (!knownRun(next)) continue;
        const identity = conversationKey(next), from = orphans.get(identity);
        if (!from || catalog.rows[from.id]) continue;
        const to = uniqueSuccessor(from, gone);
        if (!to) continue;
        orphans.delete(identity);
        adopted.push([from.id, to]);
      }
      // The durable-identity index follows this batch's rows: each upserted
      // row takes its current identity and each removed row gives up its
      // membership, so only the rows that changed are touched. The identity
      // revision bumps with them; the catalog's own revision still bumps for
      // every change, but unrelated revisions never rebuild the index.
      let indexed = false;
      for (const next of upserted) if (reindex(next.key, next)) indexed = true;
      for (const id of gone) if (unindex(id)) indexed = true;
      if (indexed) {
        snapshot = undefined;
        setIdentityRev((n) => n + 1);
      }
      if (gone.size || fresh.length) {
        for (const id of gone) {
          updateUnread(unreadKey(unwrap(catalog.rows[id])));
          taskTargets.update(unwrap(catalog.rows[id]), undefined);
          parents.update(unwrap(catalog.rows[id]), undefined);
          forgetCurrent(id, catalog.rows[id]);
          appearedAfter.delete(id);
        }
        setCatalog(produce((s) => {
          for (const id of gone) delete s.rows[id];
          // put inserts into rows immediately and records an id only on
          // its first insertion. Deletions are deferred until this point.
          // Keep the new order signal without re-indexing every prior page.
          const order = unwrap(catalog.order);
          orderStep = { sequence: orderStep.sequence + 1, from: gone.size ? -1 : order.length };
          if (!gone.size) s.order = order.length ? order.concat(fresh) : fresh;
          else {
            const kept = order.filter(id => !gone.has(id));
            for (const id of fresh) if (!gone.has(id)) kept.push(id);
            s.order = kept;
          }
        }));
      }
      parents.publish();
      for (const [from, to] of resumed) {
        const next = catalog.rows[to];
        if (!next || !gone.has(from) || gone.has(to)) continue;
        const identity = `${next.computer}\n${next.name}`;
        if (replaced.get(identity)?.id === from) replaced.delete(identity);
        for (const listener of replacedListeners) listener(from, to);
      }
      for (const [from, to] of adopted) {
        if (catalog.rows[from] || !catalog.rows[to]) continue;
        for (const listener of replacedListeners) listener(from, to);
      }
      for (const next of upserted) inheritReplaced(next);
      git.apply(b.git ?? [], !!(b.computers.length || b.replaces.length || gone.size), upserted);
      if (b.computers.length || b.replaces.length || b.removes.length || b.upserts.length) changed();
    });
  }

  function onReplaced(listener: (oldId: string, newId: string) => void) {
    replacedListeners.add(listener);
    return () => replacedListeners.delete(listener);
  }

  /**
   * The sessions with a nonempty draft (Qt's SessionDelegate draft status):
   * Rust's draft keys, `computer + "\n" + name` for a live session, or
   * `computer + "\nid:" + session ID` once it has one. Rows that arrive later
   * take their mark from the same set.
   */
  function setDraftKeys(keys: readonly string[]) {
    const previous = drafts;
    drafts = new Set(keys);
    childDraftParents = new Set(keys.filter((key) => key.split("\n").length === 4).map((key) => key.split("\n").slice(0, 2).join("\n")));
    // The hub publishes a bounded set. Resolve only changed owners using
    // the same name and durable-ID indexes that follow renames and restarts.
    const affected = new Set<string>();
    const collect = (key: string) => {
      const parts = key.split("\n");
      if (parts.length !== 2 && parts.length !== 4) return;
      const [computer, name] = parts;
      const identity = JSON.stringify([computer, name]);
      for (const id of currentNames.get(identity) ?? []) affected.add(id);
      for (const id of archivedNames.get(identity) ?? []) affected.add(id);
      if (name.startsWith("id:")) {
        for (const id of members.get(rowId(computer, name.slice(3))) ?? []) affected.add(id);
      }
    };
    for (const key of previous) if (!drafts.has(key)) collect(key);
    for (const key of drafts) if (!previous.has(key)) collect(key);
    batch(() => {
      for (const id of affected) {
        const row = catalog.rows[id];
        if (!row) continue;
        const draft = drafted(row);
        if (row.draft !== draft) { setCatalog("rows", id, "draft", draft); changed(); }
      }
    });
  }

  /**
   * The ordered rows as plain objects, for whole-catalog aggregates such as
   * the Overview's tiles: they track only the catalog's revision, never each
   * field of every row, which would be ten subscriptions per row and batch at
   * tens of thousands of sessions. They are the store's own objects: never
   * mutate them. Their fields are not reactive: render a row through
   * `catalog.rows[row.key]`.
   */
  const plainRows = (): Session[] => {
    revision();
    const state = unwrap(catalog);
    return state.order.map((id) => state.rows[id]).filter(Boolean);
  };
  /** The computers as plain objects, tracking only the catalog's revision; never mutate them. */
  const plainComputers = (): CatalogState["computers"] => {
    revision();
    return unwrap(catalog).computers;
  };

  /** Task 252: maps the rows of one folder again after its git status arrived (or aged).
   * A row the streamed projection (store/git.ts) owns keeps that projection's value. */
  const refreshGit = (computer: ComputerId, path?: string) => {
    let touched = false;
    for (const id of catalog.order) {
      const row = catalog.rows[id];
      if (!row || row.computer !== computer || row.git?.streamed || (path !== undefined && gitPath(row) !== path)) continue;
      const git = gitFor(row, computerFresh(computer));
      if (JSON.stringify(git) === JSON.stringify(row.git)) continue;
      setCatalog("rows", id, "git", git);
      touched = true;
    }
    if (touched) changed();
  };
  /**
   * The catalog row id of each durable session identity — computer, session ID
   * and conversation — in arrival order: a binding's live row is found through
   * this index by its exact durable identity, never a catalog scan for it. The
   * index itself is maintained incrementally from each batch's upserted and
   * removed rows ([`reindex`]/[`unindex`] above); the first reader snapshots the
   * winners only when the identity revision changes, so an unrelated revision —
   * a computer status, a marks or draft change — never rebuilds it, and an
   * earlier snapshot stays stable. The consumer reads the found row through
   * `catalog.rows[id]`, so its fields stay live. First arrival wins, as the
   * ordered scan's first match did. Rows without a durable session ID are not
   * indexed: a binding resolves them by name, never by this identity.
   */
  const sessionRowId = () => {
    identityRev();
    if (snapshot) return snapshot;
    const index = new Map<string, string>();
    for (const list of members.values()) for (const id of list) {
      const key = owners.get(id)!;
      if (!index.has(key)) index.set(key, id);
    }
    snapshot = index;
    return index;
  };

  function setTerminalParent(child: Session, parent: Session | null) {
    const row = catalog.rows[child.key];
    if (!row?.discovered || row.discovered.id !== child.discovered?.id || row.discovered.machine !== child.discovered.machine) return false;
    if (parent && (!parent.sessionId || parent.computer !== child.computer)) return false;
    if (!saveTerminal(row, { parent: parent ? { id: parent.sessionId!, name: parent.name } : null })) return false;
    setCatalog("rows", row.key, "parent", terminalParent(row.discovered, row.discovered.machine));
    return true;
  }

  return { catalog, setTerminalParent, orderChange, lookupParent: parents.lookup, sectionDensity, taskTargets, activityTarget, applyBatch, onReplaced, setDraftKeys, hasDraftKey: (key: string) => drafts.has(key), revision, plainRows, plainComputers, refreshGit, sessionRowId, gitInterests: git.interests, restoreGit: git.restore };
}

/** The app's catalog. Tests build their own with `createCatalog`. */
export const { catalog, setTerminalParent, orderChange, lookupParent, sectionDensity, taskTargets, activityTarget, revision, applyBatch, onReplaced, setDraftKeys, hasDraftKey, plainRows, plainComputers, refreshGit, sessionRowId, gitInterests, restoreGit } = createCatalog(appMarks, applyMachines);

// Membership changes replace order. Existing rows reconcile in place, so
// consumers still get reactive rows without a signal per array slot and id.
let seenOrder = 0;
export const orderedRows = createMemo<Session[]>((previous) => {
  const order = unwrap(catalog.order);
  const { sequence, from } = orderChange();
  const append = seenOrder + 1 === sequence && from === previous.length;
  seenOrder = sequence;
  return untrack(() => {
    const rows = (append ? order.slice(from) : order).map(id => catalog.rows[id]).filter(Boolean);
    return append ? previous.concat(rows) : rows;
  });
}, []);

// Fleet labels use the first arrival on each computer. A computer with
// no rows must not force a full scan on every page. The computer is part
// of the immutable key. Keep the reactive row so its name can change.
export function firstComputerRows(state: CatalogState, change: typeof orderChange) {
  let sequence = 0;
  return createMemo<Map<ComputerId, Session>>(previous => {
    const order = unwrap(state.order), step = change();
    const append = step.sequence === sequence + 1 && step.from >= 0;
    sequence = step.sequence;
    let first = append ? previous : new Map<ComputerId, Session>();
    for (let i = append ? step.from : 0; i < order.length; i++) {
      const computer = computerOf(order[i]);
      if (first.has(computer)) continue;
      if (first === previous) first = new Map(previous);
      first.set(computer, untrack(() => state.rows[order[i]]));
    }
    return first;
  }, new Map());
}

/** A computer whose stream is down shows its rows as last known. */
export function computerOffline(computer: ComputerId): boolean {
  const status = catalog.computers[computer]?.status;
  return status === "reconnecting" || status === "ended";
}

export function localCatalogDelayed(computer: ComputerId): boolean {
  return computer === "" && desktopService.localCatalogDelayed();
}

/** Whether the catalog reports a live or polled connection. */
export function computerConnected(computer: ComputerId): boolean {
  return connectionOf(catalog.computers[computer]?.status).fresh;
}

/**
 * Whether the window can treat this computer's catalog observations as current.
 */
export function computerFresh(computer: ComputerId): boolean {
  return computerConnected(computer) && !localCatalogDelayed(computer);
}

export type { RowOut };
