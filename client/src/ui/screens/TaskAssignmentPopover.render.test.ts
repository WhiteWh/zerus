// @vitest-environment happy-dom
import { afterEach, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import TaskAssignmentPopover from "./TaskAssignmentPopover";
import type { Session } from "../sessions/types";

const fixture = vi.hoisted(() => ({
  rows: [] as Session[], assign: vi.fn(), close: vi.fn(),
  request: { project: "example", origin: document.createElement("button"),
    task: { targetKind: "session", target: { host: "peer", id: "run_id:shared" } } },
}));
vi.mock("../../store/taskAssignment", () => ({
  taskAssignmentPopover: () => fixture.request, setTaskAssignmentPopover: fixture.close,
  canAssign: (_task: unknown, _project: string, row: Session) => row.tracked, assign: fixture.assign,
}));
vi.mock("../../store/taskContext", () => ({
  projectSessions: () => fixture.rows, taskProject: () => ({ id: "example" }),
}));
vi.mock("../../store/ui", () => ({ selected: () => fixture.rows[0], now: () => Date.now() }));
let dispose: (() => void) | undefined;
afterEach(() => { dispose?.(); document.body.replaceChildren(); vi.clearAllMocks(); });

it("uses the shared picker and assigns only the explicitly chosen computer", async () => {
  const local = { key: "local", name: "codex/example/work", title: "work", agent: "codex", status: "ready",
    caption: "Ready", computer: "", runId: "shared", tracked: true } as Session;
  const peer = { ...local, key: "remote", computer: "peer" };
  fixture.rows = [local, peer, { ...local, key: "excluded", tracked: false }];
  document.body.append(fixture.request.origin);
  dispose = render(() => createComponent(TaskAssignmentPopover, {}), document.createElement("div"));
  document.querySelector<HTMLButtonElement>('[aria-haspopup="true"]')!.click();
  await Promise.resolve();
  const search = document.querySelector<HTMLInputElement>(".tk-assign-sub .session-picker input")!;
  expect(document.activeElement).toBe(search);
  const rows = () => [...document.querySelectorAll(".session-picker-row")];
  expect(rows()).toHaveLength(2);
  expect(rows()[0].textContent).not.toContain("Current");
  expect(rows()[1].textContent).toContain("Current");
  search.value = "PEER";
  search.dispatchEvent(new Event("input", { bubbles: true }));
  expect(rows()).toHaveLength(1);
  expect(fixture.assign).not.toHaveBeenCalled();
  search.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
  expect(fixture.assign).toHaveBeenCalledExactlyOnceWith("example", fixture.request.task, peer, "session");
  expect(fixture.close).toHaveBeenCalledExactlyOnceWith(undefined);
});
