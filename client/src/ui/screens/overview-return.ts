import { viewSlot } from "../view-memory";

export interface FeedPosition {
  group: number;
  expanded: boolean;
  id: string;
  next?: string;
  index: number;
  delta: number;
}

// Opening the logo never requests a dialog. Only the session's Back button does.
export const useFeedReturn = viewSlot<{ position?: FeedPosition; back?: boolean }>(() => ({}));

export function resumeIndex(rows: readonly { key: string }[], position: FeedPosition) {
  const match = rows.findIndex(row => row.key === position.id);
  if (match >= 0) return match;
  const next = rows.findIndex(row => row.key === position.next);
  return next >= 0 ? next : Math.min(position.index, rows.length - 1);
}
