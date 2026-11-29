import { describe, expect, it } from "vitest";
import { claudeLoopRows } from "./claude-loops";

describe("Claude loop inventory", () => {
  const row = { key: "session", agent: "claude" as const, state: "running" as const, runId: "run", conversationId: "native", sessionId: "binding" };
  const inspection = { run_id: "run", conversation_id: "native", session_id: "binding", runtime_state: "live", process_state: "running",
    claude_loops: [
      { id: "10000001", mode: "fixed", next_at: 210 },
      { id: "10000002", mode: "fixed", next_at: null },
      { id: "10000003", mode: "dynamic_wakeup", next_at: 190 },
    ] };

  it("shows the native IDs and times, without keeping a due dynamic wakeup pending", () => {
    expect(claudeLoopRows(row, inspection, true, 185).map(({ id, mode, nextAt }) => [id, mode, nextAt]))
      .toEqual([["10000003", "dynamic_wakeup", 190], ["10000001", "fixed", 210], ["10000002", "fixed", null]]);
    expect(claudeLoopRows(row, inspection, true, 215).map(({ id, nextAt }) => [id, nextAt]))
      .toEqual([["10000001", null], ["10000002", null]]);
  });

  it("rejects stale run and conversation frames, reused names, ended or offline rows, and ambiguous jobs", () => {
    for (const target of [
      { ...row, runId: "replacement" },
      { ...row, conversationId: "other" },
      { ...row, sessionId: "other" },
      { ...row, state: "stopped" as const },
    ]) expect(claudeLoopRows(target, inspection, true, 185)).toEqual([]);
    expect(claudeLoopRows(row, inspection, false, 185)).toEqual([]);
    expect(claudeLoopRows(row, { ...inspection, process_state: "exited" }, true, 185)).toEqual([]);
    expect(claudeLoopRows(row, { ...inspection, claude_loops: [inspection.claude_loops[0], inspection.claude_loops[0]] }, true, 185)).toEqual([]);
  });
});
