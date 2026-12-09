import type { AdvisorBinding, AdvisorWaitEvidence } from "../../bridge";
import { tr } from "../../i18n";
import type { Session } from "./types";

/**
 * The Advisor field's state, from the defined evidence (advisor design spec):
 * an unset advisor is the explicit "none"; a configured binding that no longer
 * resolves is "unresolved"; the two are never the same value. Consulting comes
 * from an open wait with an acknowledged ticket bound to this consultation and
 * the current binding — a generic wait acknowledgement or a native busy flag
 * alone never shows it.
 */
export type AdvisorState =
  | "none"
  | "unresolved"
  | "assigned"
  | "consulting"
  | "busy"
  | "unavailable";

/** The advisor's display identity: the exact session name, agent and account. */
export interface AdvisorIdentityView {
  name: string;
  agent: string;
  account: string;
}

/**
 * The live view of the bound advisor: the catalog row's current identity (it
 * follows a session rename; the record keeps the identity verified at
 * selection), the row's raw process state and activity, the row's current run
 * and the requester's open waits from the durable wait journal. `waitsFailed`
 * marks a wait-journal read that could not be completed: the field then never
 * claims the absence of a wait it could not read.
 */
export interface AdvisorLiveView {
  identity: AdvisorIdentityView;
  processState: string;
  activity: string;
  /** The live advisor row's current run; empty before it is reported. */
  run: string;
  /** The catalog row key of the live advisor session, when the catalog holds
   *  one: the interface opens the reference through it, never through prose. */
  key?: string;
  waits: AdvisorWaitEvidence[];
  waitsFailed?: boolean;
}

export interface AdvisorField {
  state: AdvisorState;
  identity?: AdvisorIdentityView;
  /** The zerus:// reference of the binding, when one is set. */
  reference?: string;
  /** The open wait this field reports, when the journal holds one: its
   *  acknowledgement, deadline and producer match decide whether it is
   *  consulting evidence or an unknown, overdue or stale wait. */
  openWait?: AdvisorWaitEvidence;
  /** The wait journal could not be read for this view: the field's state
   *  comes from the live binding alone, and never claims there is no wait. */
  waitsFailed?: boolean;
  /** The catalog row key of the live advisor session, when the catalog holds
   *  one: the interface opens the reference through it, never through prose. */
  key?: string;
}

/**
 * The Advisor field from a computer's binding and its live view. A null
 * binding is the explicit "none". A binding without a live view (no catalog
 * row) is "unresolved". Otherwise, from the open wait journal: an
 * acknowledged wait that is this consultation's reservation, matches the live
 * binding's conversation, carries the reservation's frozen run, and is within
 * the pilot's 30-minute deadline is "consulting". A run change re-verifies the
 * frozen run: a wait bound to a previous run of the same conversation, or of a
 * live advisor that has changed runs or ended, is no longer consulting evidence
 * and follows the unavailable path until it is settled. A wait past its deadline returns the
 * state to "assigned" while the advisor lives and "unavailable" once it has
 * ended or gone offline — never stuck at consulting — and the manual
 * continuation path applies. Without such a wait the advisor is "busy" while
 * its native session works on unrelated work, "assigned" while it is idle and
 * ready, and "unavailable" once it has ended or gone offline. A wait of
 * another producer is not this advisor's and never changes the field. A wait
 * journal that could not be read never claims the absence of a wait.
 */
/** The pilot deadline: 30 minutes to a first verdict, after which the manual
 * continuation path applies. The same bound the wait journal's evidence uses. */
export const ADVISOR_DEADLINE_SECS = 30 * 60;

/** Whether an open wait is past the pilot's deadline at `now` (Unix seconds).
 * Computed from the wait's own creation time, so the deadline crossing is
 * live on the application clock, never waiting for the next journal read. */
export function advisorOverdue(wait: AdvisorWaitEvidence, now: number): boolean {
  return wait.created > 0 && (wait.deadline ?? (wait.created + ADVISOR_DEADLINE_SECS)) < now;
}

/** One page of the settings picker's bounded candidate scan. */
export interface CandidateCursor {
  key: string;
  index: number;
}

export interface CandidateScanPage {
  /** The scoped matches of the rows this page read, in catalog arrival order. */
  rows: Session[];
  /** Resume the scan after this catalog row id; undefined once the scan
   *  reached the end of the catalog. */
  cursor?: CandidateCursor;
  /** True when the scan reached the end of the catalog. */
  done: boolean;
}

export function exactAdvisorMatch(row: Session, needle: string): boolean {
  return !!needle && [row.name, row.title, row.sessionId, row.conversationId]
    .some((value) => value?.toLowerCase() === needle);
}

/**
 * The settings picker's bounded candidate scan: the catalog rows of one
 * computer and search, paged by a cursor over the catalog's arrival order.
 * Each page reads at most `bound` rows starting after `after` — the last row
 * id the previous page read — so the read bound holds per page: a sparse or
 * no-match query stops at the bound instead of visiting every catalog
 * entry, and a large catalog never costs more than the bound's rows per
 * page. Advancing the cursor ("Show more") pages deeper, so a matching row
 * anywhere in the catalog is eventually reachable instead of only within a
 * fixed prefix of the global order. The bound counts rows *read*, never
 * matches collected. `needle` is the caller's already-lowercased search; a
 * row name matches when it includes it. First arrival wins: a cursor row the
 * catalog no longer holds restarts the scan from its beginning, and the
 * caller's accumulation keeps the already-shown rows in their arrival place.
 * New records arriving are appended behind the cursor and never shift the
 * shown pages.
 */
export function candidateScan(
  order: readonly string[],
  rows: Record<string, Session | undefined>,
  which: string,
  needle: string,
  bound: number,
  after?: CandidateCursor,
  requester?: string,
  limit = bound,
): CandidateScanPage {
  // An append leaves the cursor valid. A replacement or removal can shift
  // it, so restart the bounded scan and let the caller retain its matches.
  const start = after && order[after.index] === after.key ? after.index + 1 : 0;
  const out: Session[] = [];
  let read = 0;
  let index = start;
  while (index < order.length && read < bound && out.length < limit) {
    const row = rows[order[index]];
    read += 1;
    if (row?.sessionId && row.computer === which && row.sessionId !== requester
      && !row.archiveId && row.state !== "archived"
      && (!needle || row.name.toLowerCase().includes(needle) || row.title.toLowerCase().includes(needle) || row.sessionId.includes(needle)
        || row.conversationId?.toLowerCase().includes(needle))) out.push(row);
    index += 1;
  }
  const done = index >= order.length;
  return {
    rows: out,
    done,
    cursor: done ? undefined : index > start ? { key: order[index - 1], index: index - 1 } : after,
  };
}

export function advisorFieldOf(
  binding: AdvisorBinding | null | undefined,
  live: AdvisorLiveView | null | undefined = null,
  now = 0,
): AdvisorField {
  if (!binding) return { state: "none" };
  const identity: AdvisorIdentityView = live?.identity ?? {
    name: binding.advisor.name,
    agent: binding.advisor.agent,
    account: binding.advisor.account,
  };
  const reference = binding.advisor.reference || undefined;
  const key = live?.key || undefined;
  if (!live) return { state: "unresolved", identity, reference };
  // The open wait this field reports: the acknowledged advisor reservation
  // whose scope is the current task attempt or composer turn, preferred over
  // superseded waits. When neither binds the current scope, the most
  // recent acknowledged advisor wait is still surfaced — as the unknown one,
  // never as consulting. Recovery is by exact consultation and live binding:
  // the wait's producer must carry the reservation's frozen advisor evidence
  // and a frozen run (the journal's own check), the live advisor must still
  // run at that same frozen run, the reservation must bind the exact current
  // attempt or turn, and its deadline must not have passed.
  const current = (wait: AdvisorWaitEvidence) => wait.binds_current_attempt || wait.binds_current_turn;
  const openWait =
    live.waits.find(
      (wait) => wait.acknowledged && wait.advisor_wait && current(wait),
    ) ?? live.waits.find((wait) => wait.acknowledged && wait.advisor_wait);
  const alive = live.processState === "running";
  if (openWait) {
    // An ended advisor, a changed producer, or a wait bound to a previous run
    // of the same conversation retires it: it is no longer consulting evidence
    // and follows the unavailable path until settled.
    if (
      !alive ||
      !openWait.producer_match ||
      !live.run ||
      openWait.producer_run !== live.run
    ) {
      return {
        state: "unavailable",
        identity,
        reference,
        openWait,
        waitsFailed: live.waitsFailed,
        key,
      };
    }
    // A superseded attempt (the reservation no longer binds the task's exact
    // current attempt) or a wait past its deadline applies the manual
    // continuation path: the state returns to assigned and the open wait stays
    // explicitly unknown, never stuck at consulting and never replayed.
    if (
      !current(openWait) ||
      openWait.overdue ||
      advisorOverdue(openWait, now)
    ) {
      return {
        state: "assigned",
        identity,
        reference,
        openWait,
        waitsFailed: live.waitsFailed,
        key,
      };
    }
    return { state: "consulting", identity, reference, openWait, waitsFailed: live.waitsFailed, key };
  }
  const state: AdvisorState = alive
    ? live.activity === "busy"
      ? "busy"
      : "assigned"
    : "unavailable";
  return { state, identity, reference, waitsFailed: live.waitsFailed, key };
}

/** The state word shown in the interface; "none" and "unresolved" are distinct. */
export function advisorStateLabel(state: AdvisorState): string {
  switch (state) {
    case "none":
      return tr("none");
    case "unresolved":
      return tr("unresolved");
    case "assigned":
      return tr("assigned");
    case "consulting":
      return tr("consulting");
    case "busy":
      return tr("busy");
    case "unavailable":
      return tr("unavailable");
  }
}

/** The outcome fact of one advisor consultation record, in the interface's
 * words. Shared by the task history and the session Activity projection so
 * both name the outcome the same way; advisory metadata only. */
export function advisorOutcomeLabel(outcome: string): string {
  switch (outcome) {
    case "consulted": return tr("consulted");
    case "unavailable": return tr("unavailable");
    case "cancelled": return tr("cancelled");
    case "late": return tr("late");
    default: return outcome;
  }
}
