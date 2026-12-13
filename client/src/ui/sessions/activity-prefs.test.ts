import { afterEach, describe, expect, it } from "vitest";
import { setSetting } from "../../store/settings";
import { ACTIVITY_FILTERS, activityCategory, filterActivity } from "./activity-prefs";
import { systemNotice } from "./notices";
import type { TranscriptItem } from "./types";

// WhiteWh fork (owner, 2026-12-14): the side panel chooses which kinds of rows Activity shows.
const rows: TranscriptItem[] = [
  { id: "you", kind: "user", at: "", body: "Is it downloaded?" },
  { id: "answer", kind: "agent", at: "", body: "All objects are downloaded." },
  { id: "update", kind: "agent", at: "", body: "Downloading the rest.", thinkingUpdate: true },
  { id: "thought", kind: "thinking", at: "", body: "Reasoning" },
  { id: "tools", kind: "tools", at: "" },
  { id: "denied", kind: "tools", at: "", warn: true },
  { id: "member", kind: "system", at: "", notice: systemNotice("[Zerus team \u00b7 from: Reviewer \u00b7 task: #3] Done."), teamNotice: true },
  { id: "peer", kind: "system", at: "", tone: "peer", mentionsInHeader: true, teamNotice: true, body: "Hello" },
  { id: "doorbell", kind: "system", at: "", notice: systemNotice("[Zerus team] 1 new message") },
  { id: "job", kind: "system", at: "", body: "Shell finished", background: true },
  { id: "subagent", kind: "report", at: "", tone: "peer", body: "Found it" },
  { id: "advisor", kind: "system", at: "", tone: "peer", body: "Assigned" },
  { id: "refusal", kind: "system", at: "", tone: "error", body: "Blocked" },
  { id: "receipt", kind: "receipt", at: "", body: "Sent" },
  { id: "warm", kind: "warm", at: "" },
];

afterEach(async () => { for (const filter of ACTIVITY_FILTERS) await setSetting(filter.setting, false, { persist: false }); });

describe("Activity choices", () => {
  it("sorts every row into its kind; the person's messages, answers and attention rows have none", () => {
    expect(Object.fromEntries(rows.map((row) => [row.id, activityCategory(row) ?? null]))).toEqual({
      you: null, answer: null, update: "updates", thought: "thinking", tools: "tools", denied: null,
      member: "team", peer: "team", doorbell: "zerus", job: "background", subagent: "subagents",
      advisor: "system", refusal: null, receipt: "receipts", warm: "warm",
    });
  });
  it("shows everything by default and hides only the chosen kinds", async () => {
    expect(filterActivity(rows)).toBe(rows);
    await setSetting("workspace/activityHideTeam", true, { persist: false });
    await setSetting("workspace/activityHideZerusNotices", true, { persist: false });
    expect(filterActivity(rows).map((row) => row.id)).toEqual(
      ["you", "answer", "update", "thought", "tools", "denied", "job", "subagent", "advisor", "refusal", "receipt", "warm"]);
  });
  it("has a setting the core knows for each kind", async () => {
    const defaults = (await import("../../store/settings-defaults.json")).default as Record<string, unknown>;
    for (const filter of ACTIVITY_FILTERS) expect(defaults[filter.setting]).toBe(false);
  });
});
