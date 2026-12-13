// @vitest-environment happy-dom
import { render } from "solid-js/web";
import { createComponent, createSignal } from "solid-js";
import { expect, it, vi } from "vitest";
import { taskItem } from "../screens/tasks-ui";
import { ActivityTaskLink, ActivityTasks, dispatchedTask, TaskSession } from "./ActivityTasks";
import type { Session } from "./types";

const f = vi.hoisted(() => ({ open: vi.fn(), resolve: vi.fn() }));
vi.mock("../../store/actions", () => ({ notify: vi.fn() }));
vi.mock("../../bridge", () => ({ resolveTaskReference: f.resolve }));
vi.mock("../../store/taskNavigation", () => ({ openTask: f.open, linkBoard: () => () => true }));
vi.mock("../../store/taskContext", () => ({ taskProject: () => ({ id: "p", name: "sample" }) }));
vi.mock("../../store/tasks", () => ({ tasks: { project: () => "p", error: () => "", tasks: () => rows() } }));

const [rows, setRows] = createSignal<ReturnType<typeof taskItem>[]>([]);
it("links each active executor by stable host and identity and withdraws finished work", async () => {
  const agent = { computer: "", runId: "r", name: "codex/example" } as Session;
  const [session, setSession] = createSignal<Session | undefined>(agent);
  const card = (uuid: string, host: string, id: string, stage = "active") => taskItem({
    stage, uuid, id: "T-" + uuid, title: uuid, session: { host, session_id: id, session: agent.name },
  });
  setRows([card("local1", "", "run_id:r"), card("local2", "", "run_id:r"),
    card("other1", "other", "run_id:r"), card("other2", "", ""), card("other3", "", "run_id:old")]);
  const host = document.createElement("div");
  document.body.append(host);
  const dispose = render(() => createComponent(TaskSession.Provider, {
    value: session,
    get children() { return [
      createComponent(ActivityTasks, {}),
      createComponent(ActivityTaskLink, { body: "[Zerus task sample/T-abc123]\nDescription" }),
      createComponent(ActivityTaskLink, { body: "[Zerus task other/T-abc123]\nDescription" }),
    ]; },
  }), host);
  try {
    expect(host.querySelectorAll("button")).toHaveLength(3);
    host.querySelector<HTMLButtonElement>("nav button")!.click();
    expect(f.open).toHaveBeenCalledWith("p", "local1");
    setRows([card("local1", "", "run_id:r", "done")]);
    expect(host.querySelector("nav")).toBeNull();
    f.resolve.mockResolvedValueOnce("confirmed");
    host.querySelector("button")!.click();
    await Promise.resolve();
    expect(f.resolve).toHaveBeenCalledWith("p", "sample/T-abc123");
    expect(f.open).toHaveBeenCalledWith("p", "confirmed");
    setSession(undefined);
    expect(host.querySelector("button")).toBeNull();
    expect(dispatchedTask("An example [Zerus task sample/T-abc123]")).toBeUndefined();
    expect(dispatchedTask("[Zerus task sample/T-abc123 cancelled]")).toBeUndefined();
  } finally { dispose(); host.remove(); }
});
