import type { Session } from "./types";

/** The last catalog row read in this scan. */
export interface CandidateCursor {
  key: string;
  index: number;
}

export interface CandidateScanPage {
  /** Matches in the caller's session order. */
  rows: Session[];
  /** Resume the scan after this catalog row id; undefined once the scan
   *  reached the end of the catalog. */
  cursor?: CandidateCursor;
  /** True when the scan reached the end of the catalog. */
  done: boolean;
}

export function exactSessionMatch(row: Session, needle: string): boolean {
  return !!needle && [row.name, row.title, row.sessionId, row.conversationId, row.runId, row.launchId]
    .some((value) => value?.toLowerCase() === needle);
}

export function matchesSession(row: Session, needle: string, computers: boolean): boolean {
  if (!needle) return true;
  return [row.name, row.title, row.sessionId, row.conversationId, row.runId, row.launchId,
    computers && row.computer, computers && row.machine].some(value => value && value.toLowerCase().includes(needle));
}

/** Read at most `bound` rows, even for an empty result. A saved-session
 * scope requires durable IDs. Other callers provide their own eligible
 * rows, e.g. task targets can also use run and launch IDs. */
export function candidateScan(
  order: readonly Session[],
  scope: { savedOn?: string; exclude?: string; showComputer?: boolean },
  needle: string,
  bound: number,
  after?: CandidateCursor,
  limit = bound,
): CandidateScanPage {
  // An append leaves the cursor valid. A replacement or removal can shift
  // it, so restart the bounded scan and let the caller retain its matches.
  const start = after && order[after.index]?.key === after.key ? after.index + 1 : 0;
  const out: Session[] = [];
  let read = 0;
  let index = start;
  while (index < order.length && read < bound && out.length < limit) {
    const row = order[index];
    read += 1;
    index += 1;
    if (row.archiveId || row.state === "archived") continue;
    if (scope.savedOn !== undefined && (!row.sessionId || row.computer !== scope.savedOn || row.sessionId === scope.exclude)) continue;
    if (matchesSession(row, needle, !!scope.showComputer)) out.push(row);
  }
  const done = index >= order.length;
  return {
    rows: out,
    done,
    cursor: done ? undefined : index > start ? { key: order[index - 1].key, index: index - 1 } : after,
  };
}
