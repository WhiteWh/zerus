import { beforeEach, expect, it, vi } from "vitest";
import { taskItem, type Task } from "../ui/screens/tasks-ui";
import type { Session } from "../ui/sessions/types";
import { resolveTask } from "./taskRecovery";
import { archiveEvidence, checkArchive } from "./taskArchives";

const api = vi.hoisted(() => ({
  assign: vi.fn(), read: vi.fn(), current: undefined as Task | undefined, target: undefined as Session | undefined,
  busy: false, state: "missing", fresh: true,
}));
vi.mock("../bridge", () => ({ assignTask: api.assign, readTaskExecutorArchive: api.read }));
vi.mock("./catalog", () => ({ catalog: { rows: { get target() { return api.target; } } }, computerFresh: () => api.fresh }));
vi.mock("./organization", () => ({ groupOf: () => "project" }));
vi.mock("./tasks", () => ({ tasks: { project: () => "project", error: () => "", find: () => api.current } }));
vi.mock("./taskContext", () => ({ findTaskSession: () => () => undefined, withExecutor: (task: Task) => ({ ...task, continuity: api.state }) }));
vi.mock("./taskBoard", () => ({ writingTask: () => api.busy, setWritingTask: (id?: string) => { api.busy = !!id; } }));
const session = { machine: "node", session: "codex/example", host: "", session_id: "run_id:old", resolved: false };
const task: Task = { ...taskItem({
  uuid: "task", stage: "active", session, history_revision: "a".repeat(64), stage_at: 20, dispatch_id: "original",
  execution: { attempts: 0, requirement: 1, conflict: false, has_unknown: false, has_unexplained: false,
    current: { legacy: true, id: "", generation: 0, origin: "start", requirement: 1, phase: "running",
      executor: session, at: 20, began_at: 20, progress_at: null, request_id: "" } },
}), continuity: "missing" };
const target = { key: "target", computer: "", catalogKey: "run:two", runId: "two", conversationId: "c", name: "codex/next", tracked: true, state: "running" } as Session;
beforeEach(() => {
  vi.clearAllMocks();
  Object.assign(api, { current: task, busy: false, state: "missing", fresh: true, target });
});
it("makes one guarded assignment without sending or adopting a changed executor", async () => {
  await resolveTask("project", task, "requeue", target);
  expect(api.assign).toHaveBeenCalledExactlyOnceWith("project", "task", expect.objectContaining({ run_id: "two" }),
    "run:two", "run_id:two", "session", expect.objectContaining({ history_revision: task.historyRevision,
      machine: "node", session_id: "run_id:old", dispatch_id: "original", decision: "requeue" }));
  expect(api.busy).toBe(false);
  api.target = { ...target, runId: "different" };
  await expect(resolveTask("project", task, "requeue", target)).rejects.toThrow();
  expect(api.assign).toHaveBeenCalledTimes(1);
});
it("rechecks the task, catalog and writing lane at confirmation", async () => {
  for (const state of ["working", "idle", "offline", "delivery"]) {
    api.state = state;
    await expect(resolveTask("project", task, "done")).rejects.toThrow();
  }
  api.state = "stopped";
  api.current = { ...task, historyRevision: "b".repeat(64) };
  await expect(resolveTask("project", task, "cancel")).rejects.toThrow();
  api.current = task;
  api.busy = true;
  await expect(resolveTask("project", task, "cancel")).rejects.toThrow();
  expect(api.assign).not.toHaveBeenCalled();
});
it("coalesces reads, rejects a name collision and rechecks before Restore", async () => {
  const match = { archive_id: "record", state: "archived", name: session.session, run_id: "old" };
  api.read.mockResolvedValueOnce({ ...match, run_id: "replacement" }).mockResolvedValueOnce(match).mockRejectedValueOnce(Error());
  await Promise.all([checkArchive(task), checkArchive(task)]);
  expect(api.read).toHaveBeenCalledExactlyOnceWith("", "node", session.session, "run_id:old");
  expect(archiveEvidence(task)).toBe("unknown");
  await checkArchive(task, true);
  expect(archiveEvidence(task)).toEqual(match);
  await checkArchive(task, true);
  expect(archiveEvidence(task)).toBe("unknown");
});
