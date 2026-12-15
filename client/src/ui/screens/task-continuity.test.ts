import { describe, expect, it } from "vitest";
import { activeGroups, continuity, interrupted, recoverable, recoveryKey } from "./task-continuity";
import { taskItem, taskSessions } from "./tasks-ui";
import type { Session } from "../sessions/types";

const session = { machine: "original", session_id: "launch_id:first", session: "codex/example", host: "", resolved: false };
const task = taskItem({
  uuid: "task", stage: "active", session, history_revision: "a".repeat(64), stage_at: 20, dispatch_id: "saved",
  execution: { attempts: 0, requirement: 1, conflict: false, has_unknown: false, has_unexplained: false,
    current: { legacy: true, id: "", generation: 0, origin: "start", requirement: 1, phase: "running",
      executor: session, at: 20, began_at: 20, progress_at: null, request_id: "" } },
});
const live = { computer: "", name: "codex/example", tracked: true, launchId: "first", state: "running", status: "ready" } as Session;

describe("unfinished task continuity", () => {
  it("only spins for fresh native work, not an idle conversation or an unavailable host", () => {
    expect(continuity(task, live, true, false)).toBe("idle");
    for (const status of ["working", "background"] as const) {
      expect(continuity(task, { ...live, status }, true, false)).toBe("working");
    }
    const paused = { ...live, state: "paused" } as Session;
    expect(continuity(task, paused, true, true)).toBe("offline");
    expect(continuity(task, paused, false, false)).toBe("unverified");
    expect(continuity(task, paused, true, false)).toBe("paused");
    expect(continuity(task, { ...live, state: "stopped" }, true, false)).toBe("stopped");
    expect(continuity(task, { ...live, processState: "exited" }, true, false)).toBe("stopped");
    expect(continuity(task, { ...live, state: "archived" }, true, false)).toBe("archived");
    expect(continuity({ ...task, stage: "review" }, paused, true, false)).toBeUndefined();
  });

  it("never adopts a reused name or treats a project filter or peer outage as a missing session", () => {
    const replacement = { ...live, launchId: "later" };
    expect(taskSessions([replacement])(task.executor)).toBeUndefined();
    expect(continuity(task, replacement, true, false)).toBe("unverified");
    expect(continuity(task, undefined, true, false)).toBe("missing");
    expect(continuity({ ...task, executor: { ...task.executor, unresolved: undefined } }, undefined, true, false)).toBe("archive-check");
    const remote = { ...task, executor: { ...task.executor, host: "peer" } };
    expect(interrupted(continuity(remote, undefined, true, false))).toBe(false);
    expect(interrupted(continuity(remote, undefined, false, true))).toBe(false);
  });

  it("keeps review first and partitions the loaded rows in their original order", () => {
    const given = ["working", "paused", "idle", "archived", "offline"].map((state, index) =>
      ({ ...task, uuid: String(index), continuity: state as typeof task.continuity }));
    const grouped = activeGroups([...given, { ...task, uuid: "review", stage: "review" }]);
    expect(grouped.all.map(t => t.uuid)).toEqual(["review", "1", "3", "0", "2", "4"]);
    expect(grouped.active.map(t => t.uuid)).toEqual(["0", "2", "4"]);
  });

  it("fences stale evidence, unresolved delivery, workers and teams", () => {
    expect(recoverable(task)).toBe(true);
    for (const change of [{ historyRevision: "new" }, { dispatchId: "new" }, { stageAt: 21 },
      { executor: { ...task.executor, machine: "peer" } }]) {
      expect(recoveryKey({ ...task, ...change })).not.toBe(recoveryKey(task));
    }
    const held = { ...task, execution: { ...task.execution!, has_unknown: true } };
    expect(continuity(held, undefined, true, false)).toBe("delivery");
    for (const changed of [held, { ...task, execution: undefined }, { ...task, teamRouted: true as const },
      { ...task, worker: "subagent" }, { ...task, writable: false }]) expect(recoverable(changed)).toBe(false);
  });
});
