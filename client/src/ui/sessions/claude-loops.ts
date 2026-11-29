import type { Session } from "./types";

type LoopSession = Pick<Session, "agent" | "state" | "runId" | "conversationId" | "sessionId" | "key">;

export interface ClaudeLoop {
  id: string;
  scope: string;
  mode: "fixed" | "dynamic_wakeup";
  nextAt: number | null;
}

/** Only the latest inspection for the selected live run can supply loop rows. */
export function claudeLoopRows(row: LoopSession | undefined, inspection: Record<string, unknown> | undefined, online: boolean, now: number): ClaudeLoop[] {
  if (!online || row?.agent !== "claude" || row.state !== "running" || !row.runId || !row.conversationId
      || inspection?.run_id !== row.runId || inspection.conversation_id !== row.conversationId
      || (row.sessionId && inspection.session_id !== row.sessionId)
      || inspection.process_state !== "running" || inspection.runtime_state !== "live"
      || (Array.isArray(inspection.stream_truncated) && inspection.stream_truncated.includes("claude_loops"))
      || !Array.isArray(inspection.claude_loops) || inspection.claude_loops.length > 50) return [];
  const scope = JSON.stringify([row.key, row.runId, row.conversationId, row.sessionId]);
  const loops: ClaudeLoop[] = [];
  const seen = new Set<string>();
  for (const value of inspection.claude_loops) {
    const id = value?.id, mode = value?.mode, at = value?.next_at;
    if (typeof id !== "string" || !/^[a-f\d]{8}$/i.test(id) || seen.has(id)
        || (mode !== "fixed" && mode !== "dynamic_wakeup")) return [];
    seen.add(id);
    const nextAt = typeof at === "number" && at > now && at <= 253402300799 ? at : null;
    if (mode === "fixed" || nextAt !== null) loops.push({ id, scope, mode, nextAt });
  }
  return loops.sort((a, b) => (a.nextAt ?? Infinity) - (b.nextAt ?? Infinity) || a.id.localeCompare(b.id));
}
