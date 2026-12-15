import { batch, createSignal } from "solid-js";
import { tr } from "../i18n";
import type { ActivityEvent, ActivityOut, ComputerId } from "../types";

// The followed session's Activity: its events (oldest first, one per journal
// row), the latest inspection summary (`state`) and whether the subscription
// ended. Events arrive as `events` (append), `replace` (a new window, from
// DeepSeek and OpenCode or after a gap), `event` (replace by id, higher rev
// wins), `state` and `ended`. Only the selected session is followed.

export interface FollowTarget {
  /** The catalog row id (computer + "\n" + key). */
  id: string;
  computer: ComputerId;
  key: string;
  name: string;
  runId?: string;
  conversationId?: string;
}

export interface FollowRequest {
  computer: ComputerId;
  key: string;
  name: string;
  run_id?: string;
  conversation_id?: string;
  after?: number;
  tail?: number;
}

export interface ActivityPort {
  receiptPage?(target: FollowTarget, cursor: string): Promise<Record<string, unknown>>;
  inheritedHistory?(target: FollowTarget, before?: string, after?: string): Promise<Record<string, unknown>>;
  follow(request: FollowRequest): Promise<void>;
  unfollow(computer: ComputerId, key: string): Promise<void>;
  /**
   * Asks for one page of the followed session's rows before journal seq
   * `before`; the answer arrives as `older` outs. Resolves false when this
   * source cannot page (the caller reads the old way).
   */
  older?(computer: ComputerId, key: string, before: number, limit: number): Promise<boolean>;
}

/**
 * How long a follow may go without its first answer before the Activity says
 * so and offers Retry, instead of reading forever (zerus-bz54l): a remote
 * computer that stopped answering, for example.
 */
export const FIRST_PAGE_MS = 20_000;

/** The newest events a subscription starts with (the server allows 100). */
export const TAIL = 100;
/** The first older read reaches this many journal rows back; empty reads double it. */
const OLDER_SPAN = 200;
/** A read that brings nothing older within this time counts as empty. */
const OLDER_TIMEOUT_MS = 4000;
/** The rows one older page asks for (the server allows 200). */
export const OLDER_PAGE = 100;
/** A page read that is not answered within this time ends without claiming the history is done. */
export const OLDER_PAGE_TIMEOUT_MS = 15_000;
const INHERITED_WINDOW = 400;
type InheritedRow = ActivityEvent & { history_cursor: string };

/** Unwrap the shared read-only history envelope for the desktop projection. */
export function inheritedEvent(value: unknown): ActivityEvent | undefined {
  if (!value || typeof value !== "object") return;
  const row = value as ActivityEvent & { inherited_type?: string };
  if (row.type === "Inherited" && row.inherited_from && typeof row.inherited_type === "string")
    return { ...row, type: row.inherited_type };
}

/** An OpenCode user message keeps the same identity from inbox through history. */
export function opencodePromptId(e: ActivityEvent): string | undefined {
  return e.source === "opencode_native" && e.type === "UserPromptSubmit" && !e.agent_id
    && typeof e.message_id === "string" && /^msg_[a-zA-Z0-9_-]{1,124}$/.test(e.message_id) ? e.message_id : undefined;
}

/** A stable identity for an event: its journal seq, else its own keys. */
export function eventKey(e: ActivityEvent): string {
  const opencode = opencodePromptId(e);
  if (opencode) return `p:opencode:${opencode}`;
  // The Zerus-side notices (advisor consultations, child-policy advisories)
  // carry a stable identity digest of their exact fact. The journal merges
  // them into a native provider window with a synthetic seq that continues
  // after the provider's newest maximum, so every new native event renumbers
  // the notices: a notice keyed on its mutable seq moves its row, takes a key
  // that used to identify another row, and sorts an older notice below later
  // messages. Its own identity is stable, so it keys before the seq branch.
  if (typeof e.source === "string" && e.source.startsWith("zerus_")
      && typeof e.message_id === "string" && e.message_id) return `n:${e.source}:${e.message_id}`;
  if (typeof e.seq === "number" && e.seq > 0) return `s${e.seq}`;
  const voice = e.voice && typeof e.voice.id === "string" ? e.voice.id : "";
  if (e.source === "hgs_voice" && (voice || e.message_id)) return `v${voice || e.message_id}`;
  if (e.activity_key) return `k${e.activity_key}`;
  if (e.source === "codex_transcript" && e.inherited_from && e.conversation_id && e.message_id)
    return `p${e.source}:${e.conversation_id}:${e.type}:${e.message_id}`;
  if (e.message_id && (e.source === "codex_transcript" || e.source === "claude_transcript" || e.source === "kimi_wire" || e.source === "qwen_transcript" || e.source === "agy_transcript")) return `p${e.source}:${e.type}:${e.message_id}`;
  if (e.source === "hgs_delivery" && e.message_id) return `r${e.message_id}`;
  return `t${e.type ?? ""}:${e.at ?? ""}:${(e.detail ?? "").slice(0, 48)}`;
}

function withOpenCodeProof(previous: ActivityEvent | undefined, incoming: ActivityEvent): ActivityEvent {
  if (!previous
    || (incoming.run_id !== undefined && previous.run_id !== undefined && incoming.run_id !== previous.run_id)
    || (incoming.conversation_id !== undefined && previous.conversation_id !== undefined && incoming.conversation_id !== previous.conversation_id)
    || (incoming.request_id !== undefined && previous.request_id !== undefined && incoming.request_id !== previous.request_id)) return incoming;
  // A later-arriving inbox snapshot cannot move a witnessed history message
  // back into the inbox. Keep a request annotation only for this native ID.
  const row = previous.delivery_state === undefined && incoming.delivery_state !== undefined
    ? previous : incoming;
  const other = row === previous ? incoming : previous;
  return row.request_id === undefined && typeof other.request_id === "string" && other.request_id
    ? { ...row, request_id: other.request_id } : row;
}

/** An event's journal seq, when it has one (above 0). */
export const seqOf = (e: ActivityEvent) => (typeof e.seq === "number" && e.seq > 0 ? e.seq : undefined);

function payloadEvents(payload: unknown): { events: ActivityEvent[]; cursor?: number } {
  if (Array.isArray(payload)) return { events: payload as ActivityEvent[] };
  const p = (payload ?? {}) as { events?: unknown; cursor?: unknown };
  return { events: Array.isArray(p.events) ? (p.events as ActivityEvent[]) : [], cursor: typeof p.cursor === "number" ? p.cursor : undefined };
}

/** Orders events by journal seq; events without one keep their arrival place. */
function ordered(map: Map<string, ActivityEvent>): ActivityEvent[] {
  const list = [...map.values()];
  if (list.every((e) => seqOf(e) !== undefined)) list.sort((a, b) => seqOf(a)! - seqOf(b)!);
  return list;
}

/**
 * Task #437 (owner, 2026-11-09): a keep-warm turn never shows in Activity,
 * history, a notification, an unread reply or a last-message preview. The host
 * marks it (`turn_origin`/`origin`); a history written before the marks keeps
 * the ping's envelope in the detail.
 */
export function keepWarmEvent(event: ActivityEvent): boolean {
  const e = event as { turn_origin?: unknown; origin?: unknown; detail?: unknown };
  if (e.turn_origin === "keep_warm" || e.origin === "cache_keepalive" || e.origin === "keep_warm") return true;
  return typeof e.detail === "string" && e.detail.startsWith("<zerus-cache-keepalive>");
}

export function createActivity(port: ActivityPort) {
  // Keep the original subscription token for pending reads and the composer
  // barrier. Only the address used by subsequent calls changes on rename.
  const [target, setTarget] = createSignal<FollowTarget | undefined>();
  const [renamed, setRenamed] = createSignal<FollowTarget | undefined>();
  const address = (t: FollowTarget) => t === target() ? renamed() ?? t : t;
  const currentTarget = () => renamed() ?? target();
  const [events, setEvents] = createSignal<readonly ActivityEvent[]>([]);
  const [summary, setSummary] = createSignal<Record<string, unknown> | undefined>();
  // Transient status needs a state from the current follow. The transcript
  // can retain its last summary while a replacement follow starts.
  const [currentSummary, setCurrentSummary] = createSignal<Record<string, unknown> | undefined>();
  // OpenCode supplies its inbox in the replacement window. Retained Activity
  // cards across a reconnect cannot prove current membership.
  const [currentInbox, setCurrentInbox] = createSignal<ReadonlySet<string>>(new Set());
  function clearCurrent() {
    setCurrentSummary(undefined);
    setCurrentInbox(previous => previous.size ? new Set<string>() : previous);
  }
  const [transcriptSummary, setTranscriptSummary] = createSignal<Record<string, unknown> | undefined>();
  const [displayKey, setDisplayKey] = createSignal<string | undefined>();
  const [inheritedRows, setInheritedRows] = createSignal<readonly InheritedRow[]>([]);
  const [inheritedLoading, setInheritedLoading] = createSignal(false);
  const [inheritedDone, setInheritedDone] = createSignal(false);
  const [inheritedDetached, setInheritedDetached] = createSignal(false);
  const [inheritedError, setInheritedError] = createSignal<string>();
  let inheritedBefore: string | undefined;
  let inheritedEpoch: string | undefined;
  let inheritedGeneration = 0;
  const nativeHistoryAvailable = () => {
    const t = target(), state = currentSummary();
    return !!(port.inheritedHistory && t?.runId && t.conversationId
      && state?.codex_inherited_history === true && state.run_id === t.runId
      && state.conversation_id === t.conversationId);
  };
  const hasEarlierNative = () => nativeHistoryAvailable() && !inheritedDone();
  const hasNewerNative = () => nativeHistoryAvailable() && inheritedDetached();
  function resetInheritedHistory() {
    inheritedGeneration++;
    inheritedBefore = undefined;
    inheritedEpoch = undefined;
    setInheritedRows([]);
    setInheritedLoading(false);
    setInheritedDone(false);
    setInheritedDetached(false);
    setInheritedError(undefined);
  }
  async function loadInheritedHistory(t: FollowTarget, newer = false) {
    const read = port.inheritedHistory;
    if (!read) return;
    const generation = inheritedGeneration;
    const sameTarget = () => t === target() && generation === inheritedGeneration;
    setInheritedLoading(true);
    setInheritedError(undefined);
    try {
      // The first page may repeat the recent Watch window. Skip at most one
      // overlapping page per action to keep the request bounded.
      for (let step = 0; step < (newer ? 1 : 2); step++) {
        const after = newer ? inheritedRows().at(-1)?.history_cursor : undefined;
        const page = newer ? await read(address(t), undefined, after)
          : await read(address(t), inheritedBefore);
        if (!sameTarget()) return;
        if (page.run_id !== t.runId || page.conversation_id !== t.conversationId
            || typeof page.history_epoch !== "string" || !Array.isArray(page.events)
            || (inheritedEpoch && inheritedEpoch !== page.history_epoch)) throw new Error("Unbound inherited activity");
        inheritedEpoch = page.history_epoch;
        const status = page.source_status as Record<string, unknown> | undefined;
        // A provisional page is not a continuous window. Keep the existing
        // rows and cursor until the native and journal indexes have settled.
        if (status?.inherited === "indexing" || status?.inherited_provider === "indexing") return;
        const state = currentSummary();
        const recent = Array.isArray(state?.provider_messages) ? state.provider_messages : [];
        const known = new Set(inheritedRows().map(eventKey));
        for (const value of recent) {
          const row = inheritedEvent(value);
          if (row) known.add(eventKey(row));
        }
        let overlap = true;
        const rows = page.events.map(value => {
          const row = inheritedEvent(value);
          const cursor = (value as { history_cursor?: unknown } | null)?.history_cursor;
          if (!row || typeof cursor !== "string" || !cursor) throw new Error("Unbound inherited row");
          const key = eventKey(row);
          overlap &&= known.has(key) || byKey.has(key);
          return { ...row, history_cursor: cursor };
        });
        const nextBefore = page.has_more_before === true ? page.next_before : undefined;
        if ((!newer && page.has_more_before === true && (typeof nextBefore !== "string" || nextBefore === inheritedBefore))
            || (newer && (rows.some(row => row.history_cursor === after) || (!rows.length && page.has_more_after === true)))) {
          throw new Error("Inherited activity cursor did not advance");
        }
        // Retain the overlap. A later Watch refresh can evict those rows
        // from its recent window without moving this page's cursor.
        const previous = inheritedRows(), ordered = newer ? [...previous, ...rows] : [...rows, ...previous];
        const joined = [...new Map(ordered.map(row => [eventKey(row), row])).values()];
        const evicted = joined.length > INHERITED_WINDOW;
        const kept = newer ? joined.slice(-INHERITED_WINDOW) : joined.slice(0, INHERITED_WINDOW);
        batch(() => {
          setInheritedRows(kept);
          if (newer) {
            if (evicted) {
              inheritedBefore = kept[0]?.history_cursor;
              setInheritedDone(false);
            }
            setInheritedDetached(page.has_more_after === true);
          } else if (evicted) {
            // The retained newest row is now the exclusive anchor for
            // recovering the newer rows. Show only this continuous window.
            setInheritedDetached(true);
          }
        });
        if (newer) return;
        if (typeof nextBefore !== "string") { setInheritedDone(true); return; }
        inheritedBefore = nextBefore;
        if (!overlap || evicted) return;
      }
    } catch {
      if (sameTarget()) setInheritedError(newer ? tr("Could not load newer activity.") : tr("Could not load earlier activity."));
    } finally {
      if (sameTarget()) setInheritedLoading(false);
    }
  }
  function loadNewerNative() {
    const t = target();
    if (t && hasNewerNative() && !inheritedLoading() && inheritedRows().length)
      return loadInheritedHistory(t, true);
  }
  function showLatestNative() {
    if (inheritedDetached()) resetInheritedHistory();
  }
  // Keep at most one earlier receipt page beside the current one.
  const [receiptPage, setReceiptPage] = createSignal<Record<string, unknown>>();
  const [receiptLoading, setReceiptLoading] = createSignal(false);
  const [receiptError, setReceiptError] = createSignal<string>();
  let receiptGeneration = 0;
  function nextReceiptCursor() {
    const t = target(), current = currentSummary();
    if (!t?.runId || !t.conversationId || current?.run_id !== t.runId
        || current?.conversation_id !== t.conversationId || !port.receiptPage) return;
    const meta = (receiptPage() ?? current).codex_queue_projection as Record<string, unknown> | undefined;
    return meta?.has_more === true && typeof meta.next_cursor === "string" ? meta.next_cursor : undefined;
  }
  function resetReceiptPage() {
    receiptGeneration++;
    setReceiptPage(undefined);
    setReceiptError(undefined);
    setReceiptLoading(false);
  }
  async function loadEarlierReceipts() {
    const t = target(), cursor = nextReceiptCursor();
    if (!t || !cursor || !port.receiptPage || receiptLoading()) return;
    const generation = ++receiptGeneration;
    setReceiptLoading(true);
    setReceiptError(undefined);
    try {
      const page = await port.receiptPage(address(t), cursor);
      if (receiptGeneration !== generation) return;
      if (page.run_id !== t.runId || page.conversation_id !== t.conversationId
          || !Array.isArray(page.codex_queued_messages)) throw new Error("Invalid message history page");
      setReceiptPage(page);
    } catch {
      if (receiptGeneration === generation) setReceiptError(tr("Could not load earlier sent messages."));
    } finally {
      if (receiptGeneration === generation) setReceiptLoading(false);
    }
  }
  function historicalReceipt(row: ActivityEvent): ActivityEvent {
    if (row?.native_queue_state !== "queued") return row;
    const { native_queue_state, ...receipt } = row;
    return receipt;
  }
  function displayedReceipts() {
    const current = transcriptSummary(), page = receiptPage(), t = target();
    const recent = current?.codex_queued_messages;
    if (!current || !Array.isArray(recent)) return current;
    const live = current === currentSummary()
      && (!t?.runId || current.run_id === t.runId)
      && (!t?.conversationId || current.conversation_id === t.conversationId);
    // Retained transcript and earlier pages can preserve their receipts.
    // Only this follow's current snapshot describes the live native queue.
    const first = live ? recent : recent.map(historicalReceipt);
    const older = page?.codex_queued_messages;
    if (current.run_id !== page?.run_id || current.conversation_id !== page?.conversation_id || !Array.isArray(older)) {
      return live ? current : { ...current, codex_queued_messages: first };
    }
    const ids = new Set(first.map(row => row?.request_id));
    return { ...current, codex_queued_messages: [...first, ...older.filter(row => !ids.has(row?.request_id)).map(historicalReceipt)] };
  }
  function displayedTranscript() {
    const current = displayedReceipts(), older = inheritedRows();
    return current && older.length ? { ...current, inherited_history: older,
      inherited_history_detached: inheritedDetached() } : current;
  }
  const [ended, setEnded] = createSignal(false);
  const [loaded, setLoaded] = createSignal(false);
  const [loadingOlder, setLoadingOlder] = createSignal(false);
  const [olderDone, setOlderDone] = createSignal(false);
  /** Why the last follow failed (unknown computer, too many followed sessions, ...). */
  const [error, setError] = createSignal<string | undefined>();
  /** The first answer did not come within FIRST_PAGE_MS; Retry subscribes again. */
  const [stalled, setStalled] = createSignal(false);
  let firstPage: ReturnType<typeof setTimeout> | undefined;

  let byKey = new Map<string, ActivityEvent>();
  let stateRev = -1;
  const revs = new Map<string, number>();
  let span = OLDER_SPAN;
  let olderFrom: number | undefined;
  let olderAfter = 0;
  let olderTimer: ReturnType<typeof setTimeout> | undefined;
  /** The next `before` of a page read, from the last `older` answer. */
  let olderCursor: number | undefined;
  /** A token for the page read in flight; a retired read's late answers and timers are ignored. */
  let paging: object | undefined;
  let subscribed: FollowTarget | undefined;
  let observing = false;
  /** Each follow and Retry is one read attempt: a retired one's late timers, failures and steps are ignored. */
  let attempt = 0;
  // One display-only bridge across a run change; routing always uses target().
  let resuming: { conversation: string; previous: Map<string, ActivityEvent>; incoming: Map<string, ActivityEvent>; page: boolean; confirmed: boolean } | undefined;

  const settleResume = () => {
    if (resuming?.confirmed && resuming.page) {
      resuming = undefined;
      setTranscriptSummary(summary());
    }
  };

  const newestSeq = (given: Map<string, ActivityEvent>) => {
    let newest: number | undefined;
    for (const e of given.values()) {
      const seq = seqOf(e);
      if (seq !== undefined && (newest === undefined || seq > newest)) newest = seq;
    }
    return newest;
  };

  const oldestSeq = () => {
    let oldest: number | undefined;
    for (const e of byKey.values()) {
      const s = seqOf(e);
      if (s !== undefined && (oldest === undefined || s < oldest)) oldest = s;
    }
    return oldest;
  };

  const reset = () => {
    byKey = new Map();
    stateRev = -1;
    revs.clear();
    resuming = undefined;
    span = OLDER_SPAN;
    olderFrom = undefined;
    olderCursor = undefined;
    paging = undefined;
    clearTimeout(olderTimer);
    clearTimeout(firstPage);
    batch(() => {
      setStalled(false);
      setEvents([]);
      setSummary(undefined);
      setTranscriptSummary(undefined);
      setDisplayKey(undefined);
      setEnded(false);
      setLoaded(false);
      setLoadingOlder(false);
      setOlderDone(false);
      setError(undefined);
    });
  };

  /** The exact session a subscription follows; its key must stay the catalog key. */
  const request = (t: FollowTarget, after?: number): FollowRequest => ({
    computer: t.computer, key: t.key, name: address(t).name,
    run_id: t.runId ?? (t.key.startsWith("run:") ? t.key.slice(4) : undefined),
    conversation_id: t.conversationId, after, tail: TAIL,
  });

  /** Move routing now; subscribe after the native composer binds this run's key. */
  function follow(next: FollowTarget | undefined, opened?: Promise<void>) {
    const prev = target();
    if (prev?.id === next?.id) {
      if (prev && next && currentTarget()?.name !== next.name) {
        setRenamed(prev.name === next.name ? undefined : { ...prev, name: next.name });
      }
      return;
    }
    resetReceiptPage();
    resetInheritedHistory();
    const conversation = summary()?.conversation_id || prev?.conversationId;
    const continuing = !!prev && !!next && prev.computer === next.computer && address(prev).name === next.name
      && typeof conversation === "string" && !!conversation && next.conversationId === conversation;
    // A second resume must not promote an unconfirmed intermediate run's
    // incoming page into the retained conversation or its resume cursor.
    const retained = resuming && !resuming.confirmed ? resuming.previous : byKey;
    const after = continuing ? newestSeq(retained) : undefined;
    const mine = ++attempt;
    subscribed = undefined;
    observing = false;
    if (prev) void port.unfollow(prev.computer, prev.key).catch(() => {});
    batch(() => {
      clearCurrent();
      if (continuing) {
        if (retained !== byKey) { byKey = new Map(retained); setEvents(ordered(byKey)); }
        resuming = { conversation, previous: new Map(retained), incoming: new Map(), page: false, confirmed: false };
        stateRev = -1;
        revs.clear();
        clearTimeout(olderTimer);
        olderFrom = undefined;
        olderCursor = undefined;
        paging = undefined;
        setSummary(undefined);
        setEnded(false);
        setLoadingOlder(false);
        setError(undefined);
        // The earlier run's stall is not this run's: its read has not started yet.
        clearTimeout(firstPage);
        setStalled(false);
      } else {
        reset();
        setDisplayKey(next?.id);
      }
      setRenamed(undefined);
      setTarget(next);
    });
    const subscribe = () => {
      if (!next || target() !== next || attempt !== mine) return;
      subscribed = next;
      observing = true;
      watchFirstPage(next, mine);
      void port.follow(request(next, after)).catch((reason) => {
        if (target() === next && attempt === mine) followFailed(reason);
      });
    };
    // A failed composer does not prevent read-only Activity. The await orders
    // subscription delivery only; it supplies no native readiness or authority.
    if (opened) void opened.then(subscribe, subscribe);
    else subscribe();
  }

  function followFailed(reason: unknown) {
    observing = false;
    batch(() => {
      clearCurrent();
      setError(String(reason));
      setLoaded(true);
    });
  }

  /** A follow whose first answer does not come in time ends in a visible state, not in reading forever. */
  function watchFirstPage(next: FollowTarget, mine: number) {
    clearTimeout(firstPage);
    setStalled(false);
    firstPage = setTimeout(() => { if (target() === next && attempt === mine && !loaded()) setStalled(true); }, FIRST_PAGE_MS);
  }

  /**
   * Retry after a stalled first page (zerus-lxt6o): one new attempt for the
   * same session. Only a stalled subscription that passed its composer
   * barrier retries; the native side may deduplicate an unchanged follow, so
   * it subscribes again only once the earlier one's unfollow settled.
   */
  function retry() {
    const t = target();
    if (!t || loaded() || !stalled() || subscribed !== t) return;
    refollow(t, request(t));
  }

  /** Refresh a checked request's current Activity without dropping its transcript. */
  function refresh(selected: FollowTarget | undefined, run: string, conversation: string): boolean {
    const state = currentSummary(), t = target();
    if (!t || selected !== currentTarget() || subscribed !== t || !run || !conversation
      || state?.run_id !== run || state.conversation_id !== conversation
      || (t.runId && t.runId !== run) || (t.conversationId && t.conversationId !== conversation)) return false;
    refollow(t, { ...request(t), run_id: run, conversation_id: conversation });
    return true;
  }

  function refollow(t: FollowTarget, spec: FollowRequest) {
    const mine = ++attempt;
    const current = () => target() === t && attempt === mine;
    observing = false;
    clearCurrent();
    clearTimeout(firstPage);
    setStalled(false);
    const again = () => {
      if (!current()) return;
      stateRev = -1;
      revs.clear();
      subscribed = t;
      observing = true;
      watchFirstPage(t, mine);
      void port.follow({ ...spec, name: address(t).name }).catch((reason) => {
        if (current()) followFailed(reason);
      });
    };
    void port.unfollow(t.computer, t.key).then(again, again);
  }

  /** The finish of an older read: it either moved the oldest event back or doubles the reach. */
  const settleOlder = () => {
    if (olderFrom === undefined) return;
    clearTimeout(olderTimer);
    const oldest = oldestSeq();
    const asked = olderAfter;
    if (oldest === undefined || oldest >= olderFrom) {
      if (asked === 0) setOlderDone(true);
      span *= 2;
    }
    olderFrom = undefined;
    setLoadingOlder(false);
  };

  /** The previous way: resume the subscription from further back, by a guessed span or from a visited window's start. */
  function legacyOlder(t: FollowTarget, oldest: number, savedAfter?: number) {
    olderFrom = oldest;
    setLoadingOlder(true);
    const after = savedAfter !== undefined && Number.isSafeInteger(savedAfter)
      ? Math.max(0, Math.min(oldest - 1, savedAfter)) : Math.max(0, oldest - span);
    olderAfter = after;
    olderTimer = setTimeout(settleOlder, OLDER_TIMEOUT_MS);
    void port.follow(request(t, after)).catch(settleOlder);
  }

  /**
   * Reads the rows before the oldest one shown: one page read when the server
   * offers it, else the legacy way; a visited window is restored the legacy way.
   */
  function loadOlder(savedAfter?: number) {
    const t = target();
    const oldest = oldestSeq();
    if (t && subscribed === t && !loadingOlder() && !inheritedLoading() && savedAfter === undefined && hasEarlierNative())
      return loadInheritedHistory(t);
    if (!t || subscribed !== t || loadingOlder() || inheritedLoading() || inheritedDetached() || olderDone() || oldest === undefined) return;
    if (oldest <= 1) { setOlderDone(true); return; }
    if (!port.older || savedAfter !== undefined) { legacyOlder(t, oldest, savedAfter); return; }
    const token = {};
    const mine = attempt;
    paging = token;
    setLoadingOlder(true);
    const before = olderCursor !== undefined ? Math.min(olderCursor, oldest) : oldest;
    const current = () => paging === token && target() === t && attempt === mine;
    clearTimeout(olderTimer);
    olderTimer = setTimeout(() => {
      if (paging !== token) return;
      paging = undefined;
      setLoadingOlder(false);
    }, OLDER_PAGE_TIMEOUT_MS);
    const fallBack = () => {
      if (!current()) return;
      paging = undefined;
      clearTimeout(olderTimer);
      setLoadingOlder(false);
      legacyOlder(t, oldest);
    };
    port.older(t.computer, t.key, before, OLDER_PAGE).then((sent) => { if (!sent) fallBack(); }, fallBack);
  }

  function applyActivity(outs: ActivityOut[]) {
    const t = target();
    if (!t) return;
    let changed = false;
    let older = false;
    batch(() => {
      for (const out of outs) {
        if (out.computer !== t.computer || out.key !== t.key) continue;
        switch (out.kind) {
          case "events": {
            const { events: list } = payloadEvents(out.payload);
            for (const e of list) {
              if (keepWarmEvent(e)) continue;
              const key = eventKey(e);
              const row = opencodePromptId(e) ? withOpenCodeProof(byKey.get(key), e) : e;
              byKey.set(key, row);
              resuming?.incoming.set(key, row);
            }
            if (resuming) { resuming.page = true; settleResume(); }
            changed = true;
            older = true;
            setLoaded(true);
            break;
          }
          case "older": {
            const p = (out.payload ?? {}) as { events?: ActivityEvent[]; cursor?: number; last?: boolean; more?: boolean };
            for (const e of Array.isArray(p.events) ? p.events : []) {
              if (keepWarmEvent(e)) continue;
              byKey.set(eventKey(e), e);
            }
            changed = true;
            if (typeof p.cursor === "number") olderCursor = p.cursor;
            if (p.last === true && paging !== undefined) {
              paging = undefined;
              clearTimeout(olderTimer);
              setLoadingOlder(false);
              if (p.more !== true) setOlderDone(true);
            }
            break;
          }
          case "replace": {
            const { events: all } = payloadEvents(out.payload);
            const list = all.filter((e) => !keepWarmEvent(e));
            const incoming = new Map<string, ActivityEvent>();
            for (const e of list) {
              const key = eventKey(e);
              incoming.set(key, opencodePromptId(e) ? withOpenCodeProof(incoming.get(key) ?? byKey.get(key), e) : e);
            }
            if (observing && subscribed === t && t.name.startsWith("opencode/")) {
              const pending = new Set<string>();
              for (const row of incoming.values()) {
                const id = opencodePromptId(row);
                if (id && !row.inherited_from && (!row.run_id || row.run_id === t.runId)
                  && (!row.conversation_id || row.conversation_id === t.conversationId)
                  && (row.delivery_state === "queued" || row.delivery_state === "not_delivered")) pending.add(id);
                if (pending.size >= 256) break;
              }
              setCurrentInbox(pending);
            }
            if (resuming) {
              resuming.incoming = incoming;
              resuming.page = list.length > 0;
              byKey = new Map([...resuming.previous, ...incoming]);
              settleResume();
            } else byKey = incoming;
            changed = true;
            setLoaded(true);
            // A replaced window has no older pages to read by seq. A journal
            // window that replaced the shown one (a gap) starts its pages
            // again from its own oldest row: the earlier cursor lies further
            // back and would skip what the replacement dropped.
            olderCursor = undefined;
            setOlderDone(oldestSeq() === undefined);
            break;
          }
          case "event": {
            const p = (out.payload ?? {}) as { id?: string; rev?: number; event?: ActivityEvent };
            if (!p.event || !p.id) break;
            if (keepWarmEvent(p.event)) break;
            const rev = typeof p.rev === "number" ? p.rev : 0;
            if ((revs.get(p.id) ?? -1) >= rev) break;
            revs.set(p.id, rev);
            const native = opencodePromptId(p.event);
            const existing = native ? undefined : [...byKey.entries()].find(([, e]) => e.id === p.id || e.activity_key === p.id);
            const key = native ? eventKey(p.event) : existing?.[0] ?? `i${p.id}`;
            const row = native ? withOpenCodeProof(byKey.get(key), p.event) : p.event;
            byKey.set(key, row);
            if (resuming) { resuming.incoming.set(key, row); resuming.page = true; settleResume(); }
            changed = true;
            break;
          }
          case "state": {
            // A retiring route may still have state in flight. Keep the
            // transcript and wait for the replacement route to be ready.
            if (subscribed === t && !observing) break;
            const p = (out.payload ?? {}) as { value?: Record<string, unknown>; rev?: number };
            const rev = typeof p.rev === "number" ? p.rev : stateRev + 1;
            if (rev < stateRev) break;
            stateRev = rev;
            setSummary(p.value);
            if (observing && subscribed === t) setCurrentSummary(p.value);
            if (resuming && typeof p.value?.conversation_id === "string" && p.value.conversation_id) {
              if (p.value.conversation_id !== resuming.conversation) {
                byKey = resuming.incoming;
                resuming = undefined;
                setDisplayKey(t.id);
                changed = true;
              } else resuming.confirmed = true;
            }
            if (resuming) settleResume();
            else setTranscriptSummary(p.value);
            break;
          }
          case "connection": {
            const p = (out.payload ?? {}) as { ready?: boolean; pending?: boolean; code?: string };
            // Transport replacement can restart native state revisions. Keep
            // the last transcript visible until its native snapshot arrives.
            stateRev = -1;
            observing = p.ready === true && p.pending !== true;
            clearCurrent();
            if (!p.pending) setError(p.ready ? undefined : tr("Activity is unavailable from the desktop service. Retry to reconnect."));
            if (!p.ready && !p.pending) {
              setLoaded(true);
              clearTimeout(olderTimer);
              olderFrom = undefined;
              paging = undefined;
              setLoadingOlder(false);
            }
            break;
          }
          case "ended":
            observing = false;
            clearCurrent();
            setEnded(true);
            setLoaded(true);
            break;
        }
      }
      if (changed) setEvents(ordered(byKey));
    });
    if (older && olderFrom !== undefined) settleOlder();
  }

  /** The followed session's conversation: its inspection's, else the row's (Qt's m_details conversation_id). */
  const attachmentScope = () => {
    const t = target();
    if (!t) return undefined;
    const inspected = summary()?.conversation_id;
    const conversation = typeof inspected === "string" && inspected ? inspected : t.conversationId ?? "";
    return { computer: t.computer, name: address(t).name, conversation_id: conversation, archive_id: null };
  };

  return { target: currentTarget, displayKey, events, summary, currentSummary, currentInbox, transcriptSummary: displayedTranscript, nextReceiptCursor, loadEarlierReceipts, receiptLoading, receiptError, hasReceiptPage: () => !!receiptPage(), resetReceiptPage, ended, loaded,
    loadingOlder: () => loadingOlder() || inheritedLoading(), olderDone: () => (inheritedDetached() || olderDone()) && !hasEarlierNative(),
    hasEarlierNative, hasNewerNative, loadNewerNative, showLatestNative, inheritedError, error, stalled, retry, refresh, follow, loadOlder, applyActivity, attachmentScope };
}

export type ActivityStore = ReturnType<typeof createActivity>;
