import { flag, setSetting } from "../../store/settings";
import { trNoop } from "../../i18n";
import type { TranscriptItem } from "./types";

/** Activity's Detailed output: tools, thinking and every step of a turn (on by default in the fork). */
const activityDetailsKey = "workspace/activityDetailedOutput";
export const activityDetails = () => flag(activityDetailsKey);
export const setActivityDetails = (enabled: boolean) => { void setSetting(activityDetailsKey, enabled); };

/**
 * WhiteWh fork (owner, 2026-12-14): what Activity shows, chosen per kind of
 * row in the side panel's Activity card. Each kind has a "hide" setting that
 * is off by default, so a missing or unread setting never hides anything.
 * Questions, approvals, failures and the person's own messages always show.
 */
export type ActivityCategory =
  | "updates" | "thinking" | "tools" | "warm"
  | "team" | "zerus" | "background" | "subagents" | "system" | "receipts";

export interface ActivityFilter {
  category: ActivityCategory;
  setting: string;
  label: string;
  hint: string;
  /** Shown only with Detailed output; its choice applies inside it. */
  detailed?: boolean;
}

export const ACTIVITY_FILTERS: readonly ActivityFilter[] = [
  { category: "updates", setting: "workspace/activityHideUpdates", label: trNoop("Agent's terminal updates"),
    hint: trNoop("Lines the agent shows in its terminal while it works, including answers given during a turn.") },
  { category: "thinking", setting: "workspace/activityHideThinking", label: trNoop("Thinking"), detailed: true,
    hint: trNoop("The agent's folded reasoning.") },
  { category: "tools", setting: "workspace/activityHideTools", label: trNoop("Tool calls"), detailed: true,
    hint: trNoop("Commands, file reads and edits; approvals and failures always show.") },
  { category: "warm", setting: "workspace/activityHideWarm", label: trNoop("Cache keep-warm turns"), detailed: true,
    hint: trNoop("Turns Zerus runs to keep the prompt cache warm.") },
  { category: "team", setting: "workspace/activityHideTeam", label: trNoop("Team members' messages"),
    hint: trNoop("Messages, reports and tasks from the lead, team members and other sessions.") },
  { category: "zerus", setting: "workspace/activityHideZerusNotices", label: trNoop("Zerus notices"),
    hint: trNoop("What Zerus pastes into the session: task envelopes, doorbells and build notices.") },
  { category: "background", setting: "workspace/activityHideBackground", label: trNoop("Background tasks"),
    hint: trNoop("Notices of the agent's background jobs and shells.") },
  { category: "subagents", setting: "workspace/activityHideSubagents", label: trNoop("Subagent reports"),
    hint: trNoop("What the agent's subagents report back.") },
  { category: "system", setting: "workspace/activityHideSystem", label: trNoop("Other notifications"),
    hint: trNoop("Advisors, provider refusals and compaction reports.") },
  { category: "receipts", setting: "workspace/activityHideReceipts", label: trNoop("Delivery receipts"),
    hint: trNoop("Lines about messages and questions delivered to the agent; failures always show.") },
];

const SETTING = new Map(ACTIVITY_FILTERS.map((filter) => [filter.category, filter.setting]));
export const activityShows = (category: ActivityCategory) => !flag(SETTING.get(category)!);
export const setActivityShows = (category: ActivityCategory, shown: boolean) => { void setSetting(SETTING.get(category)!, !shown); };

/** The kind of row an Activity item is, or undefined for rows that always show. */
export function activityCategory(item: TranscriptItem): ActivityCategory | undefined {
  if (item.kind === "media" || item.warn || item.tone === "error") return undefined;
  switch (item.kind) {
    case "agent": return item.thinkingUpdate ? "updates" : undefined;
    case "thinking": return "thinking";
    case "tool": case "tools": return "tools";
    case "warm": return "warm";
    case "receipt": return "receipts";
    case "folded": return "team";
    case "report": return item.tone === "peer" ? "subagents" : "system";
    case "system":
      if (item.notice) return item.notice.zerus ? "zerus" : item.notice.from === "You" ? undefined : "team";
      if (item.teamNotice || item.mentionsInHeader) return "team";
      if (item.background) return "background";
      return "system";
  }
  return undefined;
}

/** The items the person's Activity choices keep; the same array when nothing is hidden. */
export function filterActivity(items: TranscriptItem[]): TranscriptItem[] {
  const hidden = ACTIVITY_FILTERS.filter((filter) => flag(filter.setting)).map((filter) => filter.category);
  if (!hidden.length) return items;
  return items.filter((item) => { const category = activityCategory(item); return !category || !hidden.includes(category); });
}
