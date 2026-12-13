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
  return !!needle && [row.name, row.title, row.sessionId, row.conversationId]
    .some((value) => value?.toLowerCase() === needle);
}

/**
 * Search one computer's saved sessions in the supplied order. Read at most
 * `bound` rows, even for an empty result. Resume from the cursor on the next
 * frame. The caller supplies a trimmed, lowercased search string.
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
