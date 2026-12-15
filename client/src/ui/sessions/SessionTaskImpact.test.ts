// @vitest-environment happy-dom
import { afterEach, expect, it, vi } from "vitest";
import { render } from "solid-js/web";
import { createComponent } from "solid-js";
import type { Outcome } from "../../types";
import type { ActionRow } from "./actions-ui";
import { createTaskImpact } from "./SessionTaskImpact";

const api = vi.hoisted(() => ({ read: vi.fn(), write: vi.fn(), notify: vi.fn() }));
vi.mock("./SessionPicker", () => ({ SessionPicker: () => null }));
vi.mock("../../bridge", () => ({ readTaskPage: api.read }));
vi.mock("../../store/actions", () => ({ notify: api.notify }));
vi.mock("../../store/organization", () => ({ groupOf: () => "project", INBOX: "ungrouped" }));
vi.mock("../../store/catalog", () => ({ catalog: { rows: { key: {} } }, orderedRows: () => [] }));
vi.mock("../../store/taskRecovery", () => ({ submitRecovery: api.write }));
const row = { key: "key", tracked: true, computer: "", launchId: "one", runId: "run" } as ActionRow;
const session = { machine: "node", session_id: "launch_id:one", session: "codex/example", host: "", resolved: true };
const item = {
  uuid: "task", stage: "active", title: "Check layout", session, history_revision: "a".repeat(64), stage_at: 1, dispatch_id: "start",
  execution: { attempts: 0, requirement: 1, conflict: false, has_unknown: false, has_unexplained: false,
    current: { legacy: true, id: "", generation: 0, origin: "start", requirement: 1, phase: "running",
      executor: session, at: 1, began_at: 1, progress_at: null, request_id: "" } },
};
let dispose: () => void;
afterEach(() => { dispose(); document.body.replaceChildren(); vi.clearAllMocks(); });
const mount = async (partial = false) => {
  api.read.mockResolvedValue({ page: { stage: "active", next: partial ? "more" : null },
    tasks: [item, { ...item, uuid: "other", title: "Another execution", session: { ...session, session_id: "launch_id:old" } }] });
  let impact!: ReturnType<typeof createTaskImpact>;
  dispose = render(() => {
    impact = createTaskImpact(row);
    return createComponent(impact.Panel, {});
  }, document.body);
  expect(impact.blocked()).toBe(true);
  await vi.waitFor(() => expect(impact.blocked()).toBe(false));
  return impact;
};
const outcome = (outcome: string) => ({ outcome } as Outcome);

it("previews only the original executor and keeps every assignment by default", async () => {
  const panel = await mount();
  expect(api.read).toHaveBeenCalledWith("project", "active", 10, null, { host: "", sessionId: "launch_id:one" });
  expect(document.body.textContent).toContain("Check layout");
  expect(document.body.textContent).not.toContain("Another execution");
  await panel.capture()(outcome("done"));
  expect(api.write).not.toHaveBeenCalled();
});
it("requires a target before reassignment and never acts on an uncertain end or replays success", async () => {
  const panel = await mount();
  const radios = document.querySelectorAll<HTMLInputElement>("input[type=radio]");
  radios[2].click();
  expect(panel.blocked()).toBe(true);
  radios[1].click();
  expect(panel.blocked()).toBe(false);
  await panel.capture()(outcome("unknown"));
  expect(api.write).not.toHaveBeenCalled();
  const finish = panel.capture();
  await finish(outcome("done"));
  await finish(outcome("done"));
  expect(api.write).toHaveBeenCalledExactlyOnceWith("project", expect.objectContaining({ uuid: "task", dispatchId: "start" }), "requeue", undefined);
});
it("leaves a partial result for individual review", async () => {
  const panel = await mount(true);
  expect(document.querySelector("input[type=radio]")).toBeNull();
  await panel.capture()(outcome("done"));
  expect(api.write).not.toHaveBeenCalled();
});
