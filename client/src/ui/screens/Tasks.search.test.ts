// @vitest-environment happy-dom
import { afterEach, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import { chooseDropdown } from "../../perf/dropdown";
import { STAGES } from "./tasks-ui";
import type { Session } from "../sessions/types";
import { toSession } from "../../store/catalog";

const f = vi.hoisted(() => ({
  read: vi.fn(), reviewRead: vi.fn(), write: vi.fn(), copy: vi.fn(), project: { id: "example-project", name: "Example", accessible: true },
  setSelected: (_session: Session | undefined) => {}, setOnly: (_only: boolean) => {},
  locale: "en" as "en" | "ru",
}));
vi.mock("../../i18n", async (original) => {
  const module = await original<typeof import("../../i18n")>();
  const catalog = (await import("../../i18n.ru.json")).default;
  return { ...module, tr: (source: string, ...args: import("../../i18n").TranslationArgument[]) =>
    module.translateWithCatalog(catalog, f.locale, source, ...args),
    trc: (context: string, source: string, ...args: import("../../i18n").TranslationArgument[]) =>
      module.translateWithCatalog(f.locale === "ru" ? { ...catalog, [source]: catalog[`${context}\u0004${source}` as keyof typeof catalog] ?? catalog[source as keyof typeof catalog] } : catalog, f.locale, source, ...args) };
});
vi.mock("../../bridge", async (original) => {
  const module = await original<typeof import("../../bridge")>();
  return { ...module, taskBoardAction: f.write, readTaskPage: f.reviewRead, copyText: f.copy };
});
vi.mock("../../store/ui", async (original) => {
  const module = await original<typeof import("../../store/ui")>();
  const { createSignal } = await import("solid-js");
  const [selected, setSelected] = createSignal<Session>();
  f.setSelected = setSelected;
  return { ...module, selected };
});
vi.mock("../../store/settings", async (original) => {
  const module = await original<typeof import("../../store/settings")>();
  const { createSignal } = await import("solid-js");
  const [only, setOnly] = createSignal(false);
  f.setOnly = setOnly;
  return { ...module,
    flag: (key: string) => key === "tasks/onlySession" ? only() : module.flag(key),
    setSetting: async (key: string, value: Parameters<typeof module.setSetting>[1]) => key === "tasks/onlySession" ? void setOnly(!!value) : module.setSetting(key, value),
  };
});
vi.mock("../../store/tasks", async (original) => {
  const module = await original<typeof import("../../store/tasks")>();
  return { ...module, tasks: module.createTasks(async () => {}, f.read) };
});
vi.mock("../../store/taskContext", async () => {
  const { tasks } = await import("../../store/tasks");
  const { STAGES: stages } = await import("./tasks-ui");
  return {
    taskProject: () => f.project,
    projectSessions: () => [], findTaskSession: () => () => undefined, projectTasks: tasks.tasks,
    sessionTaskRows: () => tasks.session.active() ? Object.fromEntries(stages.map((s) => [s, tasks.session.rows(s)])) : undefined,
  };
});
vi.mock("./TaskCreate", () => ({ default: (props: { children: unknown }) => props.children }));
import { tasks } from "../../store/tasks";
import { TasksPanel } from "./Tasks";

let dispose: (() => void) | undefined;
afterEach(() => { dispose?.(); dispose = undefined; tasks.follow(undefined); f.setSelected(undefined); f.setOnly(false); f.locale = "en"; document.body.replaceChildren(); vi.useRealTimers(); vi.clearAllMocks(); });
const tick = async () => { for (let i = 0; i < 15; i++) await Promise.resolve(); };

it("binds the search field to bounded reads, keeps stage tabs and clears an empty result", async () => {
  vi.useFakeTimers();
  f.read.mockResolvedValue({ tasks: [], page: { next: null }, counts: Object.fromEntries(STAGES.map((s) => [s, 0])) });
  tasks.follow(f.project.id);
  const host = document.createElement("div"); document.body.append(host);
  dispose = render(() => createComponent(TasksPanel, {}), host);
  await tick();
  const input = host.querySelector<HTMLInputElement>('input[aria-label="Search tasks"]')!;
  expect(input).not.toBeNull();
  input.value = "T-aaaa01"; input.dispatchEvent(new Event("input", { bubbles: true }));
  expect(f.read).not.toHaveBeenCalled();
  await vi.advanceTimersByTimeAsync(200); await tick();
  expect(f.read).toHaveBeenCalledWith(f.project.id, "review", 50, null, undefined, "T-aaaa01");
  expect(f.read).toHaveBeenCalledWith(f.project.id, "active", 50, null, undefined, "T-aaaa01");
  expect(host.querySelector(".tk-empty")?.textContent).toContain("No tasks match your search");
  expect(host.querySelectorAll('[role="tab"]')).toHaveLength(6);
  host.querySelector<HTMLButtonElement>('[data-filter="todo"]')!.click(); await tick();
  expect(f.read).toHaveBeenLastCalledWith(f.project.id, "todo", 50, null, undefined, "T-aaaa01");
  host.querySelector<HTMLButtonElement>('[aria-label="Clear task search"]')!.click(); await tick();
  expect(host.querySelector<HTMLInputElement>('input[aria-label="Search tasks"]')!.value).toBe("");
  expect(tasks.session.active()).toBe(false);
  expect(host.querySelector('[data-filter="todo"]')?.getAttribute("aria-selected")).toBe("true");
});

it("never opens a global search when Only this session has no stable identity", async () => {
  vi.useFakeTimers();
  f.read.mockResolvedValue({ tasks: [], page: { next: null }, counts: Object.fromEntries(STAGES.map((s) => [s, 0])) });
  const legacy = toSession("", "name:codex/example/legacy", { name: "codex/example/legacy", state: "stopped" });
  expect([legacy.launchId, legacy.runId]).toEqual([undefined, undefined]);
  f.setSelected(legacy); f.setOnly(true);
  tasks.follow(f.project.id);
  const host = document.createElement("div"); document.body.append(host);
  dispose = render(() => createComponent(TasksPanel, {}), host);
  await tick();
  const input = host.querySelector<HTMLInputElement>('input[aria-label="Search tasks"]')!;
  input.value = "Needle"; input.dispatchEvent(new Event("input", { bubbles: true }));
  await vi.advanceTimersByTimeAsync(200); await tick();
  expect(f.read, "an unknown session identity must never become a project-wide query").not.toHaveBeenCalled();
  expect(host.querySelectorAll(".tk-card")).toHaveLength(0);
  expect(host.querySelectorAll(".tk-more")).toHaveLength(0);
  expect(host.querySelector('[aria-label="Only this session"]')?.getAttribute("aria-pressed")).toBe("true");
  expect(host.querySelector(".tk-empty")?.textContent).toContain("This session has no stable identity");
  host.querySelector<HTMLButtonElement>('[data-filter="todo"]')!.click(); await tick();
  expect(f.read).not.toHaveBeenCalled();
  expect([...host.querySelectorAll(".tk-tile-count")].map((el) => el.textContent)).toEqual(["0", "0", "0", "0", "0", "0"]);
  // The explicit Only this session toggle can still open a project-wide search.
  host.querySelector<HTMLButtonElement>('[aria-label="Only this session"]')!.click(); await tick();
  expect(f.read).toHaveBeenLastCalledWith(f.project.id, "todo", 50, null, undefined, "Needle");
});

it("drops in-flight global results when an identity-less session filter is selected, then restores identified scope", async () => {
  vi.useFakeTimers();
  const pending: ((page: unknown) => void)[] = [];
  f.read.mockImplementation(() => new Promise((resolve) => pending.push(resolve)));
  tasks.follow(f.project.id);
  const host = document.createElement("div"); document.body.append(host);
  dispose = render(() => createComponent(TasksPanel, {}), host);
  await tick();
  const input = host.querySelector<HTMLInputElement>('input[aria-label="Search tasks"]')!;
  input.value = "Needle"; input.dispatchEvent(new Event("input", { bubbles: true }));
  await vi.advanceTimersByTimeAsync(200); await tick();
  expect(f.read).toHaveBeenCalledTimes(2);
  f.setSelected(toSession("", "name:codex/example/legacy", { name: "codex/example/legacy", state: "stopped" }));
  f.setOnly(true); await tick();
  for (const resolve of pending) resolve({ tasks: [], page: { next: null }, counts: Object.fromEntries(STAGES.map((s) => [s, 123])) });
  await tick();
  expect(f.read).toHaveBeenCalledTimes(2);
  expect(tasks.session.active()).toBe(false);
  expect([...host.querySelectorAll(".tk-tile-count")].map((el) => el.textContent)).toEqual(["0", "0", "0", "0", "0", "0"]);
  expect(host.querySelector(".tk-empty")?.textContent).toContain("This session has no stable identity");
  f.setSelected(toSession("", "launch:identified", { name: "codex/example/identified", launch_id: "identified" }));
  await tick();
  expect(f.read).toHaveBeenCalledWith(f.project.id, "review", 50, null, { host: "", sessionId: "launch_id:identified" }, "Needle");
  expect(f.read).toHaveBeenCalledWith(f.project.id, "active", 50, null, { host: "", sessionId: "launch_id:identified" }, "Needle");
});

it.each([
  ["en", "In review", "Accept", ["Your decision", "Coordinator or reviewer next", "Coordinator to triage", "Cancelled"]],
  ["ru", "На проверке", "Принять", ["Вам на решение", "Дальше проверяет координатор или ревьюер", "Координатору нужно уточнить, что дальше", "Отменено"]],
] as const)("shows who is expected to review each task in the shared review page in %s", async (locale, stageLabel, acceptLabel, owners) => {
  const reviewRows = (await import("./fixtures/task-review-assignment.json")).default;
  f.locale = locale;
  vi.useFakeTimers();
  f.read.mockImplementation(async (_project, stage) => ({
    tasks: stage === "review" ? reviewRows : [],
    page: { next: null },
    counts: { review: reviewRows.length, active: 0, todo: 0, backlog: 0, done: 0 },
  }));
  tasks.follow(f.project.id);
  const host = document.createElement("div"); document.body.append(host);
  dispose = render(() => createComponent(TasksPanel, {}), host);
  await tick();
  host.querySelector<HTMLButtonElement>('[data-filter="review"]')!.click();
  const input = host.querySelector<HTMLInputElement>('.tk-search input')!;
  input.value = "sample";
  input.dispatchEvent(new Event("input", { bubbles: true }));
  await vi.advanceTimersByTimeAsync(200); await tick();

  expect(host.querySelector('[data-filter="review"]')?.textContent).toContain(stageLabel);
  const cards = [...host.querySelectorAll(".tk-card")];
  expect(cards).toHaveLength(4);
  expect(cards.every(card => card.querySelector(".tk-glyph.st-review svg circle"))).toBe(true);
  expect(cards.map((card) => card.querySelector(".tk-review-owner")?.textContent)).toEqual(owners);
  expect(cards.every((card) => !!card.querySelector(`button[aria-label="${acceptLabel}"]`))).toBe(true);
  expect(f.write).not.toHaveBeenCalled();
  for (const n of [0, 1, 2]) {
    cards[n].querySelector<HTMLButtonElement>(`button[aria-label="${acceptLabel}"]`)!.click();
    await tick();
    expect(f.write).toHaveBeenLastCalledWith(f.project.id, reviewRows[n].uuid, "review", { kind: "accept" });
  }
  expect(f.write).toHaveBeenCalledTimes(3);
});

it.each([
  ["en", "Your decision", "Technical review", "History reconciliation", "Team review"],
  ["ru", "Вам на решение", "Техническая проверка", "Сверка истории", "Проверка командой"],
] as const)("uses projected execution across the normal board and bounded search in %s", async (locale, person, technical, triage, team) => {
  const { stream, search } = (await import("./fixtures/task-review-projected.json")).default;
  expect(search.tasks[4].execution?.conflict).toBe(true);
  expect(search.tasks[4].execution?.has_unknown).toBe(false);
  expect(search.tasks[5].execution?.has_unknown).toBe(true);
  f.locale = locale;
  vi.useFakeTimers();
  let failReview = false;
  f.read.mockImplementation(async (_project, stage) => {
    if (failReview && stage === "review") throw new Error("fixture review refresh failed");
    return stage === "review" ? search : { ...search, tasks: [] };
  });
  tasks.follow(f.project.id);
  tasks.apply([stream]);
  const host = document.createElement("div"); document.body.append(host);
  dispose = render(() => createComponent(TasksPanel, {}), host);
  await tick();
  host.querySelector<HTMLButtonElement>('[data-filter="review"]')!.click();
  const labels = () => [...host.querySelectorAll(".tk-card")].map((card) => card.querySelector(".tk-review-owner")?.textContent);
  const expected = [person, technical, locale === "en" ? "In review" : "На проверке", team, triage, triage];
  expect(labels()).toEqual(expected);
  expect(f.read).not.toHaveBeenCalled();

  // Normal streamed failure withdraws the labels, even though the model
  // keeps the last rows. A fresh stream publication restores them.
  tasks.apply([{ ...stream, kind: "failed", payload: { message: "fixture stream ended" } }]);
  expect(host.querySelector(".tk-review-owner")).toBeNull();
  tasks.apply([stream]);
  expect(labels()).toEqual(expected);

  // Use Current so Review and In progress refresh independently.
  host.querySelector<HTMLButtonElement>('[data-filter="current"]')!.click();
  const input = host.querySelector<HTMLInputElement>(".tk-search input")!;
  input.value = "sample";
  input.dispatchEvent(new Event("input", { bubbles: true }));
  await vi.advanceTimersByTimeAsync(200); await tick();
  expect(f.read).toHaveBeenCalledWith(f.project.id, "review", 50, null, undefined, "sample");
  expect(labels()).toEqual(expected);
  expect(host.querySelector('[data-filter="review"] .tk-tile-count')?.textContent).toBe("6");

  failReview = true;
  tasks.session.changed(); await tick();
  expect(host.querySelector(".tk-line[role=status]")?.textContent).toContain("fixture review refresh failed");
  expect(labels()).toEqual(Array(6).fill(undefined));
  expect(host.querySelector('[data-filter="review"] .tk-tile-count')?.textContent).toBe("6");

  failReview = false;
  tasks.session.changed(); await tick();
  expect(labels()).toEqual(expected);
  expect(host.querySelector(".tk-line[role=status]")).toBeNull();
  expect(f.write).not.toHaveBeenCalled();
});

it("stream reconnect keeps old search routing labels hidden until the scoped Review read completes", async () => {
  const { stream, search } = (await import("./fixtures/task-review-projected.json")).default;
  vi.useFakeTimers();
  const pending: ((page: unknown) => void)[] = [];
  let reconnect = false;
  f.read.mockImplementation(async (_project, stage) => {
    if (stage !== "review") return { ...search, tasks: [] };
    if (reconnect) return new Promise(resolve => { pending.push(resolve); });
    return search;
  });
  tasks.follow(f.project.id);
  tasks.apply([stream]);
  const host = document.createElement("div"); document.body.append(host);
  dispose = render(() => createComponent(TasksPanel, {}), host);
  await tick();
  const input = host.querySelector<HTMLInputElement>('.tk-search input')!;
  input.value = "sample";
  input.dispatchEvent(new Event("input", { bubbles: true }));
  await vi.advanceTimersByTimeAsync(200); await tick();
  expect(host.querySelectorAll(".tk-review-owner")).toHaveLength(6);
  reconnect = true;
  tasks.session.changed(); await tick();
  expect(pending).toHaveLength(1);
  tasks.apply([{ ...stream, kind: "failed", payload: { message: "project stream ended" } }]);
  expect(host.querySelectorAll(".tk-review-owner")).toHaveLength(0);
  tasks.apply([{ ...stream, payload: { ...stream.payload, tasks: [], digest: "reconnected-window" } }]);
  await tick();
  expect(host.querySelectorAll(".tk-review-owner")).toHaveLength(0);
  pending[0](search); await tick();
  expect(pending).toHaveLength(2);
  expect(host.querySelectorAll(".tk-review-owner")).toHaveLength(0);
  pending[1](search); await tick();
  expect(host.querySelectorAll(".tk-review-owner")).toHaveLength(6);
});

it("stream reconnect waits for retained window pages before showing their next-reviewer labels", async () => {
  const { stream, search } = (await import("./fixtures/task-review-projected.json")).default;
  let resolveReview!: (page: unknown) => void;
  let reconnect = false;
  f.read.mockImplementation(async (_project, stage, _limit, after) => {
    expect(stage).toBe("review");
    if (reconnect) return new Promise(resolve => { resolveReview = resolve; });
    expect(after).toBe("review-tail");
    return { ...search, tasks: search.tasks.slice(1) };
  });
  const windowed = { ...stream, payload: { ...stream.payload, tasks: stream.payload.tasks.slice(0, 1),
    window: { window: { stages: { review: { total: 6, next: "review-tail" } } } } } };
  tasks.follow(f.project.id);
  tasks.apply([windowed]);
  const host = document.createElement("div"); document.body.append(host);
  dispose = render(() => createComponent(TasksPanel, {}), host);
  await tick();
  host.querySelector<HTMLButtonElement>('[data-filter="review"]')!.click();
  const showMore = host.querySelector<HTMLButtonElement>(".tk-more")!;
  expect(showMore).not.toBeNull();
  showMore.click(); await tick();
  expect(host.querySelectorAll(".tk-review-owner")).toHaveLength(6);
  tasks.apply([{ ...windowed, kind: "failed", payload: { message: "project stream ended" } }]);
  expect(host.querySelectorAll(".tk-review-owner")).toHaveLength(0);
  reconnect = true;
  tasks.apply([{ ...windowed, payload: { ...windowed.payload, digest: "reconnected-window" } }]);
  await tick();
  expect(typeof resolveReview).toBe("function");
  const tail = () => host.querySelector(`[data-task="${search.tasks[1].uuid}"] .tk-review-owner`);
  expect(tail()).toBeNull();
  expect(host.querySelectorAll(".tk-review-owner")).toHaveLength(1);
  resolveReview(search); await tick();
  expect(tail()?.textContent).toBe("Technical review");
  expect(host.querySelectorAll(".tk-review-owner")).toHaveLength(6);
});

it.each(["older first", "newer first"] as const)("bounds retained tail rereads and accepts only the latest Review window (%s)", async (order) => {
  const { stream, search } = (await import("./fixtures/task-review-projected.json")).default;
  const waiting: { after: string | null, limit: number, reply: (page: unknown) => void }[] = [];
  let delay = false;
  f.read.mockImplementation(async (_project, stage, limit, after) => {
    expect(stage).toBe("review");
    if (delay) return new Promise(reply => waiting.push({ after, limit, reply }));
    expect(after).toBe("initial-tail");
    return { ...search, tasks: search.tasks.slice(1) };
  });
  const windowed = { ...stream, payload: { ...stream.payload, tasks: stream.payload.tasks.slice(0, 1),
    window: { window: { stages: { review: { total: 6, next: "initial-tail" } } } } } };
  tasks.follow(f.project.id);
  tasks.apply([windowed]);
  const host = document.createElement("div"); document.body.append(host);
  dispose = render(() => createComponent(TasksPanel, {}), host);
  await tick();
  host.querySelector<HTMLButtonElement>('[data-filter="review"]')!.click();
  host.querySelector<HTMLButtonElement>(".tk-more")!.click(); await tick();
  const label = (n: number) => host.querySelector(`[data-task="${search.tasks[n].uuid}"] .tk-review-owner`)?.textContent;
  // The separate Show more test pins routing metadata on retained rows.
  expect(host.querySelectorAll(".tk-card")).toHaveLength(6);
  delay = true;
  tasks.apply([{ ...windowed, payload: { ...windowed.payload, digest: "older" } }]);
  tasks.apply([{ ...windowed, kind: "ended", payload: null }]);
  tasks.apply([{ ...windowed, payload: { ...windowed.payload, digest: "current" } }]);
  await tick();
  expect(waiting.map(({ after, limit }) => [after, limit])).toEqual([[null, 6], [null, 6]]);
  expect(label(0)).toBe("Your decision");
  expect(label(1)).toBeUndefined();
  if (order === "older first") {
    waiting[0].reply(search); await tick();
    expect(label(1)).toBeUndefined();
  }
  waiting[1].reply({ ...search, tasks: search.tasks.slice(0, 2), page: { ...search.page, next: "current-tail" } });
  await tick();
  expect(waiting.map(({ after, limit }) => [after, limit])).toEqual([[null, 6], [null, 6], ["current-tail", 4]]);
  expect(label(1)).toBeUndefined();
  waiting[2].reply({ ...search, tasks: [search.tasks[4]] });
  await tick();
  expect(label(1)).toBe("Technical review");
  expect(label(4)).toBe("History reconciliation");
  expect(host.querySelectorAll(".tk-card")).toHaveLength(3);
  if (order === "newer first") {
    waiting[0].reply(search); await tick();
    expect(host.querySelectorAll(".tk-card")).toHaveLength(3);
    expect(label(1)).toBe("Technical review");
    expect(label(5)).toBeUndefined();
  }
});

it.each(["project window", "scoped search"] as const)("Show more preserves the routing of existing rows in %s", async (mode) => {
  const { stream, search } = (await import("./fixtures/task-review-projected.json")).default;
  vi.useFakeTimers();
  const first = search.tasks.slice(0, 4), tail = search.tasks.slice(4);
  if (mode === "scoped search") {
    // Request the normal 50-row head, so the store waits for Show more.
    for (let n = 0; n < 46; n++) first.push({ ...search.tasks[2],
      uuid: `10000000-0000-4000-8000-${String(n).padStart(12, "0")}` });
  }
  f.read.mockImplementation(async (_project, stage, _limit, after) => {
    if (stage !== "review") return { ...search, tasks: [] };
    const counts = { ...search.counts, review: first.length + tail.length };
    if (after) return { ...search, counts, tasks: tail };
    return { ...search, counts, tasks: first, page: { ...search.page, next: "show-more-tail" } };
  });
  const windowed = { ...stream, payload: { ...stream.payload, tasks: first,
    window: { window: { stages: { review: { total: 6, next: "show-more-tail" } } } } } };
  tasks.follow(f.project.id);
  tasks.apply([mode === "project window" ? windowed : stream]);
  const host = document.createElement("div"); document.body.append(host);
  dispose = render(() => createComponent(TasksPanel, {}), host);
  await tick();
  host.querySelector<HTMLButtonElement>('[data-filter="review"]')!.click();
  if (mode === "scoped search") {
    const input = host.querySelector<HTMLInputElement>('.tk-search input')!;
    input.value = "sample";
    input.dispatchEvent(new Event("input", { bubbles: true }));
    await vi.advanceTimersByTimeAsync(200); await tick();
  }
  const labels = () => [...host.querySelectorAll(".tk-card")].map((card) => card.querySelector(".tk-review-owner")?.textContent);
  const expectedHead = ["Your decision", "Technical review", "In review", "Team review"];
  expect(labels().slice(0, 4)).toEqual(expectedHead);
  expect(host.querySelectorAll(".tk-card")).toHaveLength(first.length);
  host.querySelector<HTMLButtonElement>(".tk-more")!.click(); await tick();
  if (mode === "scoped search") {
    expect(host.querySelectorAll(".tk-card")).toHaveLength(2);
    expect(labels()).toEqual(["History reconciliation", "History reconciliation"]);
    host.querySelector<HTMLButtonElement>(".tasks-navigation button")!.click();
    expect(host.querySelectorAll(".tk-card")).toHaveLength(50);
  } else {
    expect(host.querySelectorAll(".tk-card")).toHaveLength(6);
  }
  expect(labels().slice(0, 4)).toEqual(expectedHead);
});


it.each([
  ["en", "Your decision", "Technical review", "Coordinator triage"],
  ["ru", "Вам на решение", "Техническая проверка", "Разбор координатором"],
] as const)("opens the full scoped review queues and leaves old peers' counts blank in %s", async (locale, personLabel, technicalLabel, triageLabel) => {
  const { stream } = (await import("./fixtures/task-review-projected.json")).default;
  const base = stream.payload.tasks[0];
  f.locale = locale;
  const started: ((page: unknown) => void)[] = [];
  f.reviewRead.mockImplementation(() => new Promise((resolve) => started.push(resolve)));
  f.read.mockResolvedValue({ tasks: [], page: { next: null }, counts: Object.fromEntries(STAGES.map((stage) => [stage, 0])) });
  tasks.follow(f.project.id);
  tasks.apply([stream]);
  const host = document.createElement("div"); document.body.append(host);
  dispose = render(() => createComponent(TasksPanel, {}), host);
  await tick();
  expect(host.querySelector(".tk-review-queues")).toBeNull();
  host.querySelector<HTMLButtonElement>('[data-filter="review"]')!.click();
  const queues = () => {
    const trigger = host.querySelector<HTMLButtonElement>(".tk-review-queues")!;
    if (trigger.getAttribute("aria-expanded") !== "true") trigger.click();
    return [...document.querySelectorAll<HTMLButtonElement>('[role="option"]')].slice(1);
  };
  const page = (lane: string, counts: Record<string, number>, rows: unknown[] = [], cursor: string | null = null) => ({
    review_lane: lane, review_counts: { ...counts, team: 0 }, damaged_total: 0,
    revision: "rev-1", tasks: rows, page: { next: cursor, position: 0, total: lane === "all" ? 484 : counts[lane] },
  });
  expect(f.reviewRead).toHaveBeenLastCalledWith(f.project.id, "review", 1, null, undefined, "", "all", undefined);
  started[0](page("all", { person: 123, technical: 50, triage: 311 }));
  await tick();
  expect(queues().map((button) => button.textContent)).toEqual([
    personLabel + " (123)", technicalLabel + " (50)", triageLabel + " (311)",
  ]);

  queues()[0].click(); await tick();
  expect(f.reviewRead).toHaveBeenLastCalledWith(f.project.id, "review", 50, null, undefined, "", "person", undefined);
  started[1](page("person", { person: 2, technical: 50, triage: 311 }, [{ ...base, review_lane: "person" }], "person cursor"));
  await tick();
  expect(host.querySelectorAll(".tk-card")).toHaveLength(1);
  host.querySelector<HTMLButtonElement>(".tasks-navigation button:last-child")!.click(); await tick();
  expect(f.reviewRead).toHaveBeenLastCalledWith(f.project.id, "review", 50, "person cursor", undefined, "", "person", undefined);

  f.setSelected(toSession("", "launch:identified", { name: "codex/example/identified", launch_id: "identified" }));
  f.setOnly(true);
  started[2](page("person", { person: 2, technical: 50, triage: 311 }, [{ ...base, uuid: "stale" }]));
  await tick();
  expect(f.reviewRead).toHaveBeenLastCalledWith(f.project.id, "review", 50, null, { host: "", sessionId: "launch_id:identified" }, "", "person", undefined);
  expect(host.querySelectorAll(".tk-card")).toHaveLength(0);
  // An old CLI can return a successful ordinary page after ignoring the lane flag.
  started[3]({ tasks: [base], page: { next: null } });
  await tick();
  expect(host.querySelectorAll(".tk-card")).toHaveLength(0);
  expect(queues().map((button) => button.textContent)).toEqual([personLabel, technicalLabel, triageLabel]);
  expect(host.querySelector(".tk-line[role=status]")).not.toBeNull();
  f.setOnly(false);
  host.querySelector<HTMLButtonElement>('[data-filter="review"]')!.click();
  await tick();
  expect(host.querySelectorAll(".tk-card").length).toBeGreaterThan(0);
  expect(f.write).not.toHaveBeenCalled();
});

it.each([
  ["en", "Review work", "Ready to accept", "Parked", "History reconciliation", "All ordinary reviews", "Team review"],
  ["ru", "Проверки к выполнению", "Готово к приёмке", "Отложено", "Сверка истории", "Все обычные проверки", "Проверка командой"],
] as const)("shows independent quick scopes and shares outcomes with bounded search in %s", async (locale, work, ready, parked, unresolved, all, team) => {
  const { stream } = (await import("./fixtures/task-review-projected.json")).default;
  const [a, b, c, d, e] = stream.payload.tasks;
  const report = { history_revision: "e".repeat(64), review_report_id: "report:fixture" };
  const rows = [
    { ...a, ...report, quick_review_status: "ready", quick_review: { kind: "ready", evidence: "Existing trace" } },
    { ...b, ...report, quick_review_status: "parked", quick_review: { kind: "parked", reopen_when: "Run a new witness" } },
    { ...c, ...report, quick_review_status: "unclassified" },
    { ...d, quick_review_status: "team" },
    { ...e, quick_review_status: "unresolved", execution: null },
  ];
  const counts = { all: 4, work: 1, ready: 1, parked: 1, check: 0, rework: 0, unclassified: 1, unresolved: 1, team: 1 };
  const expectRows = (lane: string) => lane === "work" ? [rows[2]] : lane === "unresolved" ? [rows[4]]
    : lane === "all" ? rows.filter(r => r.quick_review_status !== "team") : rows.filter(r => r.quick_review_status === lane);
  f.locale = locale;
  vi.useFakeTimers();
  f.reviewRead.mockImplementation(async (_p, _s, _l, _after, _scope, _query, legacy, _before, quick) => ({
    ...(quick ? { quick_review_lane: quick } : { review_lane: legacy,
      review_counts: { person: 0, technical: 0, triage: 4, team: 1 } }),
    revision: "rev-fixture", quick_review_counts: counts, damaged_total: 0, tasks: quick ? expectRows(quick) : rows.slice(0, 1),
    page: { position: 0, total: quick ? expectRows(quick).length : 5, next: null },
  }));
  f.read.mockImplementation(async (_p, stage) => ({
    tasks: stage === "review" ? rows : [], page: { next: null },
    counts: { review: 5, active: 0, todo: 0, backlog: 0, done: 0 },
  }));
  tasks.follow(f.project.id);
  tasks.apply([{ ...stream, payload: { ...stream.payload, tasks: rows } }]);
  const host = document.createElement("div"); document.body.append(host);
  dispose = render(() => createComponent(TasksPanel, {}), host);
  await tick();
  const labels = () => [...host.querySelectorAll(".tk-review-owner")].map(r => r.textContent);
  expect(labels()).toContain(team);
  expect(host.querySelector('[data-filter="current"] .tk-tile-count')?.textContent).toBe("5");
  const aggregate = host.querySelector<HTMLButtonElement>('[data-filter="current"]')!;
  host.querySelector<HTMLButtonElement>('[data-filter="review"]')!.click();
  await tick();
  const queue = async (key: string, label: string, count: number) => {
    const trigger = host.querySelector<HTMLButtonElement>(".tk-review-queues")!;
    chooseDropdown(trigger, key);
    await tick();
    expect(trigger.textContent).toContain(label + " (" + count + ")");
  };
  expect(labels()).toContain(team);
  await queue("all", all, 4); await tick();
  expect(labels().some(v => v?.startsWith(ready))).toBe(true);
  expect(labels()).toContain(parked); expect(labels()).toContain(unresolved);
  expect(labels()).not.toContain(team);
  await queue("work", work, 1); await tick();
  expect(f.reviewRead).toHaveBeenLastCalledWith(f.project.id, "review", 50, null, undefined, "", undefined, undefined, "work");
  expect(host.querySelectorAll(".tk-card")).toHaveLength(1);
  await queue("unresolved", unresolved, 1); await tick();
  expect(labels()).toEqual([unresolved]);

  aggregate.click();
  const input = host.querySelector<HTMLInputElement>(".tk-search input")!;
  input.value = "fixture"; input.dispatchEvent(new Event("input", { bubbles: true }));
  await vi.advanceTimersByTimeAsync(200); await tick();
  expect(labels()).toContain(team);
  const teamRow = host.querySelector(`[data-task="${d.uuid}"]`)!;
  expect(teamRow.querySelector(".tk-primary")).toBeNull();
  expect(f.write).not.toHaveBeenCalled();
});

it("copies the short ID without opening the task or starting a card drag", async () => {
  const { stream } = (await import("./fixtures/task-review-projected.json")).default;
  const { selectedTask } = await import("../../store/taskNavigation");
  const { detailTab } = await import("../../store/ui");
  vi.useFakeTimers();
  tasks.follow(f.project.id);
  tasks.apply([stream]);
  const host = document.createElement("div"); document.body.append(host);
  dispose = render(() => createComponent(TasksPanel, {}), host);
  await tick();
  const card = host.querySelector<HTMLElement>(".tk-card")!;
  const task = stream.payload.tasks.find(row => row.uuid === card.dataset.task)!;
  const button = card.querySelector<HTMLButtonElement>("button.tk-id")!;
  expect(button.getAttribute("aria-label")).toBe(`Copy task ID ${task.id}`);
  const before = [selectedTask(), detailTab()];
  const drag = vi.fn();
  card.addEventListener("pointerdown", drag);
  button.dispatchEvent(new PointerEvent("pointerdown", { bubbles: true }));
  button.click(); await tick();
  expect(drag).not.toHaveBeenCalled();
  expect(f.copy).toHaveBeenCalledExactlyOnceWith(task.id);
  expect([selectedTask(), detailTab()]).toEqual(before);
  expect(button.classList.contains("copied")).toBe(true);
  await vi.advanceTimersByTimeAsync(2000);
  expect(button.classList.contains("copied")).toBe(false);
  expect(button.textContent).toBe(task.id);
});

it("keeps the card nodes across a stage change and opens a pointer menu at the event", async () => {
  const { menu, setMenu } = await import("../../store/ui");
  const { stream } = (await import("./fixtures/task-review-projected.json")).default;
  const rows = stream.payload.tasks;
  const active = { ...rows[0], stage: "active", quick_review_status: undefined };
  tasks.follow(f.project.id);
  tasks.apply([{ ...stream, payload: { ...stream.payload, digest: "before", tasks: [active, ...rows.slice(1)] } }]);
  const host = document.createElement("div"); document.body.append(host);
  dispose = render(() => createComponent(TasksPanel, {}), host);
  await tick();
  const cards = () => [...host.querySelectorAll<HTMLElement>(".tk-card")];
  const before = cards();
  expect(before).toHaveLength(rows.length);
  expect(before.map(row => row.dataset.stage)).toEqual([...rows.slice(1).map(() => "review"), "active"]);
  const anchor = before[2];
  anchor.focus();
  tasks.apply([{ ...stream, payload: { ...stream.payload, digest: "after",
    tasks: rows.map(t => ({ ...t, summary: "Report visible in detail only" })) } }]);
  await tick();
  expect(cards().every(el => before.includes(el))).toBe(true);
  expect(document.activeElement).toBe(anchor);
  expect(host.textContent).not.toContain("Report visible in detail only");
  expect(host.textContent).not.toContain("Review needed");
  anchor.dispatchEvent(new MouseEvent("contextmenu", { clientX: 147, clientY: 263, bubbles: true }));
  expect(menu()).toMatchObject({ x: 147, y: 263 });
  setMenu(undefined);
});

it("puts reviews before running work in Active for the session and search results", async () => {
  vi.useFakeTimers();
  const { stream } = (await import("./fixtures/task-review-projected.json")).default;
  const [a, b, c] = stream.payload.tasks;
  f.setSelected(toSession("", "launch:test", { name: "codex/example/test", launch_id: "test" }));
  f.setOnly(true);
  f.read.mockImplementation(async (_project, stage) => ({
    tasks: stage === "review" ? [b, c] : [{ ...a, stage: "active", quick_review_status: undefined }],
    page: { next: null }, counts: { review: 2, active: 1, todo: 0, backlog: 0, done: 0 },
  }));
  tasks.follow(f.project.id);
  tasks.apply([{ ...stream, payload: { ...stream.payload, window: { window: { stages: { review: { total: 2 }, active: { total: 1 } } } } } }]);
  const host = document.createElement("div"); document.body.append(host);
  dispose = render(() => createComponent(TasksPanel, {}), host);
  await tick();
  const ids = () => [...host.querySelectorAll<HTMLElement>(".tk-card")].map(el => el.dataset.task);
  expect(ids()).toEqual([b.uuid, c.uuid, a.uuid]);
  const input = host.querySelector<HTMLInputElement>(".tk-search input")!;
  input.value = "sample"; input.dispatchEvent(new Event("input", { bubbles: true }));
  await vi.advanceTimersByTimeAsync(200); await tick();
  expect(ids()).toEqual([b.uuid, c.uuid, a.uuid]);
});
