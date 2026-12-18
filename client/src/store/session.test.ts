import { describe, expect, it, vi } from "vitest";
import { createComputed, createRoot } from "solid-js";
import * as bridge from "../bridge";
import { archive } from "./archive";
import { activity, receive } from "./session";
import { composer } from "./composer";
import { questions } from "./questions";
import { tasks } from "./tasks";
import { notices } from "./actions";
import { detailTab, listedByFilter, setDetailTab, setSelectedKey, setStateFilter } from "./ui";
import { catalog } from "./catalog";
import { grouping, groupOf, groups } from "./organization";
import { composerView as view, rowOut } from "./testing";
import { emptyBatch, type ComposerView, type GroupingOut, type ArchivePage } from "../types";

// The wiring reads the page's query (`?select=`, store/ui.ts); the tests run without a page.
vi.hoisted(() => { vi.stubGlobal("location", new URL("http://localhost/")); });

const loaded = (): GroupingOut => ({
  loaded: true, default_project: "ungrouped", ready: true, reason: null, busy: false, status: "", status_error: false, conflicts: 0,
  headers: [
    { id: "alpha", name: "Alpha", color: null, accessible: true, collapsed: false, is_default: false, palette: 0 },
    { id: "ungrouped", name: "General", color: null, accessible: true, collapsed: false, is_default: true, palette: 1 },
  ],
});

describe("receive", () => {
  it("binds the native composer to the resumed key before its first Activity frame", async () => {
    let opened!: () => void;
    const ready = new Promise<void>((resolve) => { opened = resolve; });
    const open = vi.spyOn(composer, "open").mockImplementation(async (session) => {
      if (session?.key === "run:resume-new") await ready;
    });
    const follow = vi.spyOn(bridge.activityPort, "follow").mockResolvedValue();
    const unfollow = vi.spyOn(bridge.activityPort, "unfollow").mockResolvedValue();
    const turn = async () => { for (let i = 0; i < 8; i++) await Promise.resolve(); };
    try {
      const old = { ...rowOut("", 991, { name: "claude/sample-project/resume-status", run_id: "991", conversation_id: "same", state: "paused" }), key: "run:resume-old" };
      receive({ ...emptyBatch(), upserts: [old] });
      setSelectedKey("\nrun:resume-old");
      await turn();
      expect(follow.mock.calls.map(([request]) => request.key)).toContain("run:resume-old");
      follow.mockClear();
      receive({ ...emptyBatch(), upserts: [{ ...old, key: "run:resume-new", row: { ...old.row, state: "running" } }],
        removes: [{ computer: "", key: old.key, reason: "replaced" }] });
      await turn();
      expect(open.mock.calls.at(-1)?.[0]?.key).toBe("run:resume-new");
      expect(open.mock.calls.at(-1)?.[0]).toMatchObject({ run_id: "991", conversation_id: "same" });
      expect(activity.target()?.key).toBe("run:resume-new");
      expect(follow).not.toHaveBeenCalled();
      opened();
      await turn();
      expect(follow.mock.calls.map(([request]) => request.key)).toEqual(["run:resume-new"]);
    } finally {
      opened();
      setSelectedKey(undefined);
      receive({ ...emptyBatch(), removes: ["run:resume-old", "run:resume-new"].map(key => ({ computer: "", key })) });
      await turn();
      open.mockRestore();
      follow.mockRestore();
      unfollow.mockRestore();
    }
  });

  it("routes the followed project's task list from a batch", async () => {
    const read = vi.spyOn(bridge, "followTasks").mockResolvedValue(undefined);
    tasks.follow("project-task-test");
    receive({ ...emptyBatch(), tasks: [{ computer: "", key: "project-task-test", kind: "list", payload: {
      project: { id: "project-task-test" }, tasks: [{ uuid: "task-1", stage: "todo", text: "Board task" }], damaged: [],
    } }] });
    expect(tasks.tasks().map((t) => t.title)).toEqual(["Board task"]);
    tasks.follow(undefined);
    for (let i = 0; i < 6; i++) await Promise.resolve();
    read.mockRestore();
  });
  it("applies a batch's rows and its grouping in one reactive update", () => createRoot((dispose) => {
    const seen: string[] = [];
    createComputed(() => { seen.push(`${catalog.order.length} ${grouping().loaded} ${groupOf("\nrun:1")}`); });
    seen.length = 0;
    receive({ ...emptyBatch(), upserts: [rowOut("", 1)], groups: [{ computer: "", key: "run:1", group: "alpha", rank: 1 }], grouping: loaded() });
    // One run with everything applied: never the new row in the default project, nor the headers without the row.
    expect(seen).toEqual(["1 true alpha"]);
    dispose();
  }));
});

describe("composer events and the question card", () => {
  it("bridges only an actual send to the next active status of the selected run", async () => {
    const idle = rowOut("", 993, { state: "running", run_id: "993", conversation_id: "old" });
    const key = "\n" + idle.key, draft = "\n" + idle.row.name;
    const initial = view(draft);
    const open = vi.spyOn(bridge, "composerOpen").mockResolvedValue(initial);
    const mark = () => receive({ ...emptyBatch(), draft_keys: [draft] });
    const clear = (composer: ComposerView) => receive({ ...emptyBatch(), draft_keys: [], composer });
    const active = () => listedByFilter(catalog.rows[key], "active");
    try {
      receive({ ...emptyBatch(), computers: [{ computer: "", status: "live", attempt: 0 }], upserts: [idle] });
      setSelectedKey(key);
      for (let i = 0; i < 10; i++) await Promise.resolve();
      mark();
      expect(active()).toBe(true);
      clear(initial);
      expect(active(), "manual erase").toBe(false);
      mark();
      clear({ ...initial, sending: true });
      expect(catalog.rows[key].draft).toBe(false);
      expect(listedByFilter(catalog.rows[key], "attention")).toBe(false);
      expect(active()).toBe(true);
      const confirmed = { ...initial, text_epoch: 2, confirmed_send_epoch: 2 };
      receive({ ...emptyBatch(), composer: confirmed });
      expect(active()).toBe(true);
      receive({ ...emptyBatch(), upserts: [{ ...idle, row: { ...idle.row, status: "working" } }] });
      expect(active()).toBe(true);
      receive({ ...emptyBatch(), upserts: [idle] });
      expect(active(), "work has finished").toBe(false);
      mark();
      clear(confirmed);
      expect(active(), "manual erase after a previous confirmation").toBe(false);
      mark();
      clear({ ...confirmed, text_epoch: 3, confirmed_send_epoch: 3 });
      expect(active(), "single-frame confirmation").toBe(true);
      mark();
      const queued: ComposerView = { ...initial, text_epoch: 4, waiting_in_zerus: [{ request_id: "one", preview: "hello", state: "waiting" }] };
      // The command reply arrives first. The same view in the batch must
      // neither lose the transition nor reuse it on the next manual edit.
      composer.apply(queued);
      clear(queued);
      expect(active(), "queued before the draft frame").toBe(true);
      mark();
      clear(queued);
      expect(active(), "manual erase while an older message is queued").toBe(false);
      vi.useFakeTimers();
      mark();
      clear({ ...queued, sending: true });
      vi.advanceTimersByTime(6000);
      expect(active(), "delivery still pending").toBe(true);
      receive({ ...emptyBatch(), composer: queued });
      vi.advanceTimersByTime(5000);
      expect(active(), "no working status arrived").toBe(false);
      mark();
      clear({ ...queued, sending: true });
      receive({ ...emptyBatch(), upserts: [{ ...idle, row: { ...idle.row, conversation_id: "new" } }] });
      expect(active(), "a different conversation reused the key").toBe(false);
      mark();
      clear({ ...queued, sending: true });
      expect(active()).toBe(true);
      setSelectedKey(undefined);
      expect(active()).toBe(false);
    } finally {
      vi.useRealTimers();
      setSelectedKey(undefined);
      receive({ ...emptyBatch(), removes: [{ computer: "", key: idle.key }], draft_keys: [] });
      open.mockRestore();
    }
  });

  it("a notice is Qt's showNotice: an error stays unless it is transient", () => {
    receive({ ...emptyBatch(), composer_events: [
      { kind: "notice", text: "Codex is installing its update in Terminal.", error: false, transient: false },
      { kind: "notice", text: "Answer delivery timed out.", error: true, transient: false },
      { kind: "notice", text: "The native queue is no longer visible.", error: true, transient: true },
    ] });
    const shown = notices().slice(-3).map((n) => [n.tone, n.text, n.sticky]);
    expect(shown).toEqual([
      ["info", "Codex is installing its update in Terminal.", false],
      ["error", "Answer delivery timed out.", true],
      ["error", "The native queue is no longer visible.", false],
    ]);
  });

  it("an open-Terminal request shows the Terminal tab of its own composer only", () => {
    setDetailTab("activity");
    composer.apply(view("studio\nclaude/sample-project/review"));
    receive({ ...emptyBatch(), composer_events: [{ kind: "open_terminal", key: "studio\nclaude/sample-project/other" }] });
    expect(detailTab()).toBe("activity");
    receive({ ...emptyBatch(), composer_events: [{ kind: "open_terminal", key: "studio\nclaude/sample-project/review" }] });
    expect(detailTab()).toBe("terminal");
    setDetailTab("activity");
  });

  it("the card follows the composer's view", () => {
    const card = { card: "question\nk", revision: 1, epoch: 1, asked: "", asked_tip: "", terminal_label: { source: "Open Terminal" }, native_ui: true, view: {} };
    composer.apply(view("studio\nclaude/sample-project/review", card as ComposerView["question"]));
    expect(questions.view()?.card).toBe("question\nk");
    composer.apply(view("studio\nclaude/sample-project/review"));
    expect(questions.view()).toBeUndefined();
  });
});

it("routes archived placement through receive without retaining it in live groups", async () => {
  let answer!: (p: ArchivePage) => void;
  const read = vi.spyOn(bridge, "archivePage").mockImplementation(() => new Promise((resolve) => { answer = resolve; }));
  receive({ ...emptyBatch(), computers: [{ computer: "", status: "live", attempt: 0 }] });
  setStateFilter("archived");
  archive.refresh();
  const request = read.mock.calls.at(-1)![5];
  const key = "archive:10000000-0000-4000-8000-000000000001";
  receive({ ...emptyBatch(), groups: [{ computer: "", key, group: "alpha", rank: 30, archive_request: request }] });
  answer({ rows: [{ name: "codex/sample-project/review", state: "archived", archive_id: key.slice(8), group: "ungrouped", rank: 0 }], total: 1, position: 0, next_cursor: "", previous_cursor: null });
  for (let i = 0; i < 10; i++) await Promise.resolve();
  expect(archive.row(`\n${key}`)).toMatchObject({ group: "alpha", rank: 30 });
  expect(groups[`\n${key}`]).toBeUndefined();
  expect(groupOf(`\n${key}`)).toBe("alpha");
  setStateFilter("all");
  read.mockRestore();
});
