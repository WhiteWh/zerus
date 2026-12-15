import { tr } from "../../i18n";
import type { SearchHit } from "../../store/content-search-model";
import { buildTranscript } from "./transcript";
import type { TranscriptItem } from "./types";

/**
 * A shown search hit's message as Activity renders it (ActivityView.cpp:664,
 * 1090; zerus-5wmh.13.17.5): the hit's own event through the transcript, so
 * a reply is Markdown with links and Copy as Markdown. An excerpt of a
 * longer message is marked, and offers no copy of the whole reply.
 */
export function searchHitItems(hit: SearchHit): TranscriptItem[] {
  return buildTranscript([hit.event]).map((item) => (hit.content_truncated && item.kind !== "media" ? { ...item, excerpt: true } : item));
}

/** Returning from search stays available even if the live list is following. */
export function jumpButton(state: { following: boolean; unseen: number; searchShown: boolean }): { enabled: boolean; caption: string } {
  if (state.searchShown) return { enabled: true, caption: tr("Back to latest activity") };
  return {
    enabled: !state.following,
    caption: state.unseen > 0 ? tr("Jump to latest activity (%1 new)", state.unseen) : tr("Jump to latest activity"),
  };
}
