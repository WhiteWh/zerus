// @vitest-environment happy-dom
import { afterEach, expect, it, vi } from "vitest";
import { chooseDropdown } from "../../perf/dropdown";
import { createComponent, createSignal } from "solid-js";
import { render } from "solid-js/web";
import { taskDetails, type TaskDetail } from "../../store/taskDetails";
import reviewRows from "./fixtures/task-review-assignment.json";
const state = vi.hoisted(() => ({ detail: undefined as TaskDetail | undefined, error: "", offline: "", project: "orchard", locale: "en" as "en" | "ru", projected: false, classify: vi.fn(), quickReview: vi.fn(), submit: vi.fn(), teamRead: vi.fn(), teamLive: vi.fn(), teamListed: vi.fn(), setTeamFailure: (_failed: boolean) => {}, read: vi.fn(), setLinkError: (_message: string) => {} }));
vi.mock("../../i18n", async (original) => {
  const module = await original<typeof import("../../i18n")>();
  const catalog = (await import("../../i18n.ru.json")).default;
  return { ...module, tr: (source: string, ...args: import("../../i18n").TranslationArgument[]) =>
    module.translateWithCatalog(catalog, state.locale, source, ...args) };
});
vi.mock("../../bridge", async (original) => ({ ...await original<typeof import("../../bridge")>(), onTaskExecutors: async () => () => {}, attachmentPin: vi.fn(), attachmentUnpin: vi.fn(), inTauri: () => false, openTaskAttachment: vi.fn(), readTaskDetails: vi.fn(), classifyTaskReview: state.classify, changeTaskQuickReview: state.quickReview }));
vi.mock("../../store/ui", () => ({ selected: () => undefined, setMenu: vi.fn(), setDetailTab: vi.fn(), setSelectedKey: vi.fn(), now: () => Date.now() }));
vi.mock("../../store/taskBoard", () => ({ writingTask: () => undefined, setWritingTask: vi.fn() }));
vi.mock("../../store/taskAssignment", () => ({ openTaskAssignment: vi.fn() }));
vi.mock("../../store/taskExecutors", () => ({ pendingExecutor: () => undefined, taskExecutors: { follow: vi.fn(), refresh: vi.fn() }, setTaskExecutorReview: vi.fn() }));
vi.mock("../../store/taskStart", () => ({ taskStarts: { follow: vi.fn() }, supportsTaskStart: () => false, taskStartBlocker: () => undefined, pendingStart: () => undefined, reviewTaskStart: vi.fn() }));
vi.mock("../../store/taskCancel", () => ({ PAUSE_REASON: "Individual-task pause is unavailable.", requestAttemptCancellation: vi.fn() }));
vi.mock("../../store/taskDetails", async (original) => {
  const module = await original<typeof import("../../store/taskDetails")>();
  const real = module.createTaskDetails((project, task, cursor) => state.read(project, task, cursor));
  return { ...module, taskDetails: {
    ...real,
    data: () => state.projected ? real.data() : state.detail,
    error: () => state.projected ? real.error() : state.error,
    select: (project?: string, uuid?: string) => { if (state.projected) real.select(project, uuid); },
  } };
});
vi.mock("../../store/tasks", async () => {
  const { createSignal } = await import("solid-js");
  const [linkError, setLinkError] = createSignal("");
  state.setLinkError = setLinkError;
  return { tasks: { error: () => linkError() || state.offline, project: () => state.project } };
});
vi.mock("../../store/taskFiles", () => ({ taskFileCard: vi.fn(), taskFiles: {} }));
vi.mock("../../store/taskNavigation", () => ({ taskRenameRequest: () => undefined, setTaskRenameRequest: vi.fn(), taskDescriptionRequest: () => undefined, setTaskDescriptionRequest: vi.fn() }));
vi.mock("../../store/taskEditor", () => ({ taskEditor: {
  view: () => ({ project: state.project, task: state.detail?.uuid, mode: "note", recovery: false }),
  locked: () => false, submit: state.submit,
} }));
vi.mock("../../store/machines", async (original) => ({ ...await original<typeof import("../../store/machines")>(), machineCards: {
  "": { machine_id: "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa" },
  peer: { machine_id: "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb" },
} }));
vi.mock("../../store/taskContext", () => ({ projectSessions: () => [
  { key: "local", computer: "", agent: "codex", name: "codex/local-checker", title: "local-checker", runId: "local-run", status: "ready", caption: "Ready" },
  { computer: "peer", name: "codex/peer-checker", runId: "peer-run" },
] }));
vi.mock("../../store/teams", async () => {
  const { createSignal } = await import("solid-js");
  const [failed, setFailed] = createSignal(false);
  state.setTeamFailure = setFailed;
  return { teams: { currentTeam: state.teamLive, listed: () => state.teamListed() ?? [],
    available: () => true, readFailureFor: () => failed() ? { code: "storage_error" } : null,
    readTeamSnapshot: state.teamRead } };
});
vi.mock("../teams/team-navigation", () => ({ openTeamPage: vi.fn() }));
vi.mock("./TaskWorkflow", () => ({ TaskWorkflow: () => null }));
vi.mock("./TaskTitle", () => ({ TaskTitle: () => null }));
vi.mock("./TaskInput", () => ({ TaskInput: () => null }));
vi.mock("../sessions/Activity", () => ({ Body: () => null }));
import { TaskInspector } from "./TaskInspector";
import { TaskId } from "./TaskShortcuts";
import { taskItem } from "./tasks-ui";
import { reviewOutcome } from "./TaskReviewOutcome";

const tick = async () => { for (let n = 0; n < 15; n++) await Promise.resolve(); };
let dispose: (() => void) | undefined;
afterEach(() => { dispose?.(); document.body.replaceChildren(); state.error = ""; state.offline = ""; state.project = "orchard"; state.locale = "en"; state.projected = false; state.read.mockReset(); state.classify.mockReset(); state.quickReview.mockReset(); state.submit.mockReset(); state.teamRead.mockReset(); state.teamLive.mockReset(); state.teamListed.mockReset(); state.setTeamFailure(false); state.setLinkError(""); });
function mount(reviewRow?: unknown, projected = false) {
  const task = taskItem(reviewRow ?? { uuid: "task", id: "T-234567", stage: "active", writable: false });
  const execution = reviewRow ? undefined : { requirement: 3, attempts: 1, current: null, conflict: false, has_unknown: true, has_unexplained: false };
  state.detail = { ...task, execution,
    files: [], log: [], total: 0, started: false, dispatch: "", unknownAttempts: [] };
  state.projected = projected;
  const host = document.createElement("div"); document.body.append(host);
  const project = projected ? state.project : "orchard";
  dispose = render(() => createComponent(TaskInspector, { project, task, executorAvailable: false, openExecutor: vi.fn() }), host);
  return host;
}
it("copies the visible ID and returns to the current Activity even with an unavailable executor", async () => {
  const ui = await import("../../store/ui");
  const bridge = await import("../../bridge");
  const copy = vi.spyOn(bridge, "copyText").mockResolvedValue();
  try {
    state.locale = "ru";
    const host = mount();
    const id = host.querySelector<HTMLButtonElement>(".tv-id")!;
    expect(id.title).toBe("Скопировать ID задачи T-234567");
    id.click(); await tick();
    expect(copy).toHaveBeenCalledExactlyOnceWith("T-234567");
    expect(id.title).toBe("Скопировано");
    expect(host.querySelector<HTMLButtonElement>(".tv-assign")!.disabled).toBe(true);
    const back = host.querySelector<HTMLButtonElement>(".tv-activity")!;
    expect(back.textContent).toBe("Активность");
    back.click();
    expect(ui.setDetailTab).toHaveBeenCalledExactlyOnceWith("activity");
    expect(ui.setSelectedKey).not.toHaveBeenCalled();
  } finally { copy.mockRestore(); }
});

it("keeps delayed copy feedback on its own ID and reports clipboard failures", async () => {
  const [id, setId] = createSignal("T-000001");
  let resolve!: () => void;
  const pending = new Promise<void>(done => { resolve = done; });
  const bridge = await import("../../bridge");
  const actions = await import("../../store/actions");
  const copy = vi.spyOn(bridge, "copyText").mockReturnValueOnce(pending).mockRejectedValueOnce(new Error());
  const notify = vi.spyOn(actions, "notify").mockReturnValue(0);
  try {
    const host = document.createElement("div"); document.body.append(host);
    dispose = render(() => createComponent(TaskId, { get id() { return id(); } }), host);
    const button = () => host.querySelector("button")!;
    button().click(); button().click();
    expect(copy).toHaveBeenCalledExactlyOnceWith("T-000001");
    setId("T-000002"); resolve(); await tick();
    expect(button().title).toBe("Copy task ID T-000002");
    button().click(); await tick();
    expect(copy).toHaveBeenLastCalledWith("T-000002");
    expect(notify).toHaveBeenCalledWith("error", "The clipboard is unavailable");
    expect(button().classList.contains("copied")).toBe(false);
  } finally { copy.mockRestore(); notify.mockRestore(); }
});

it("the actual inspector renders the selected detail's execution even when the board row has none", () => {
  const host = mount(), view = host.querySelector('[aria-label="Saved execution"]');
  expect(view).not.toBeNull();expect(view?.textContent).toContain("No current attempt recorded.");
  expect(view?.textContent).toContain("Some attempt delivery is unknown.");expect(view?.querySelectorAll("button,a")).toHaveLength(0);
});
it("a disconnected task subscription marks the retained saved evidence as stale", () => {
  state.offline = "connection ended";
  const host = mount();expect(host.querySelector(".tv-execution")?.textContent).toContain("could not be refreshed");
});

it("another project's subscription failure does not mark the selected detail as stale", () => {
  state.project = "another-project";state.offline = "connection ended";
  const host = mount();expect(host.querySelector(".tv-execution")?.textContent).not.toContain("could not be refreshed");
});

it("shows the saved acceptance criterion beside the review owner", () => {
  const host = mount(reviewRows[0]), assignment = host.querySelector('[aria-label="Review assignment"]');
  expect(assignment?.textContent).toContain("Your decision");
  expect(assignment?.textContent).toContain("Acceptance criterion: Approve the sample output");
});

// Older peers omit report-bound quick-review metadata. Keep their reviewer
// compatibility assertions separate from the current native projection below.
const legacyReview = <T extends { quick_review_status?: unknown; review_report_id?: unknown }>(row: T) => {
  const { quick_review_status: _status, review_report_id: _report, ...legacy } = row;
  return legacy;
};

it.each([
  ["en", "Review assignment", "Acceptance criterion: Check the fixture", "Your decision", "Coordinator or reviewer next", "Coordinator to triage"],
  ["ru", "Кто проверяет", "Критерий приёмки: Check the fixture", "Вам на решение", "Дальше проверяет координатор или ревьюер", "Координатору нужно уточнить, что дальше"],
] as const)("uses the legacy detail projection and keeps only the criterion on stale reads in %s", async (locale, heading, criterion, person, technical, triage) => {
  const { details: current } = (await import("./fixtures/task-review-projected.json")).default;
  const details = current.map(legacyReview);
  state.locale = locale;
  state.project = "example-project";
  const expected = [person, technical, triage, undefined, triage, triage];
  for (let n = 0; n < details.length; n++) {
    state.read.mockResolvedValueOnce(details[n]);
    const host = mount(details[n], true);
    await tick();
    expect(state.read).toHaveBeenLastCalledWith(state.project, details[n].uuid, null);
    const assignment = () => host.querySelector(`[aria-label="${heading}"]`);
    if (expected[n] === undefined) expect(assignment()).toBeNull();
    else expect(assignment()?.textContent).toContain(expected[n]);
    if (n === 0 || n === 1) {
      state.read.mockRejectedValueOnce(new Error("fixture refresh failed"));
      taskDetails.refresh(); await tick();
      expect(host.querySelector("[role=alert]")?.textContent).toContain("fixture refresh failed");
      expect(assignment()?.textContent).toContain(criterion);
      expect(assignment()?.textContent).not.toContain(expected[n]);
      state.read.mockResolvedValueOnce(details[n]);
      taskDetails.refresh(); await tick();
      expect(assignment()?.textContent).toContain(expected[n]);
    }
    dispose?.(); host.remove();
  }
});


it("keeps the prior review owner hidden across superseded detail reads", async () => {
  const { details: current } = (await import("./fixtures/task-review-projected.json")).default;
  const details = current.map(legacyReview);
  const { createSignal } = await import("solid-js");
  const old = details[1], done = { ...old, stage: "done", review_assignment: undefined };
  state.project = old.project;
  state.projected = true;
  state.read.mockResolvedValueOnce(old);
  const pending: ((value: unknown) => void)[] = [];
  state.read.mockImplementation(() => new Promise(resolve => { pending.push(resolve); }));
  const [task, updateTask] = createSignal(taskItem({ ...old, history_revision: "one" }));
  const host = document.createElement("div"); document.body.append(host);
  dispose = render(() => createComponent(TaskInspector, {
    project: old.project, get task() { return task(); }, executorAvailable: false, openExecutor: vi.fn(),
  }), host);
  await tick();
  const label = () => host.querySelector('[aria-label="Review assignment"]')?.textContent;
  expect(label()).toContain("Coordinator or reviewer next");
  taskDetails.refresh();
  state.setLinkError("project stream ended");
  updateTask(taskItem({ ...done, history_revision: "two" }));
  state.setLinkError("");
  await tick();
  expect(pending).toHaveLength(1);
  expect(label()).not.toContain("Coordinator or reviewer next");
  pending[0](old); await tick();
  expect(pending).toHaveLength(2);
  expect(label()).not.toContain("Coordinator or reviewer next");
  pending[1](done); await tick();
  expect(label()).toBeUndefined();
});


it.each([
  ["en", "Choose next reviewer", "Acceptance criterion", "Save reviewer"],
  ["ru", "Выбрать следующего проверяющего", "Критерий приёмки", "Сохранить проверяющего"],
] as const)("classifies a legacy settled ordinary report with its exact revision in %s", async (locale, chooseLabel, criterionLabel, saveLabel) => {
  const { details: current } = (await import("./fixtures/task-review-projected.json")).default;
  const details = current.map(legacyReview);
  const before = { ...details[2], review_lane: "triage", review_editable: true, history_revision: "a".repeat(64) };
  const after = { ...before, review_lane: "person", history_revision: "b".repeat(64),
    review_assignment: { owner: "person", criterion: "Read the release output" } };
  state.project = before.project;
  state.locale = locale;
  state.read.mockResolvedValueOnce(before).mockResolvedValue(after);
  state.classify.mockResolvedValue(undefined);
  const host = mount(before, true);
  await tick();
  const button = (text: string) => [...host.querySelectorAll<HTMLButtonElement>("button")].find((item) => item.textContent === text)!;
  button(chooseLabel).click();
  chooseDropdown(host.querySelector<HTMLButtonElement>(".tv-review-editor [role=combobox]")!, "person");
  const field = host.querySelector<HTMLInputElement>(".tv-review-editor input")!;
  expect(field.closest("label")?.textContent).toContain(criterionLabel);
  expect(button(saveLabel).disabled).toBe(true);
  field.value = "Read the release output";
  field.dispatchEvent(new Event("input", { bubbles: true }));
  const form = host.querySelector<HTMLFormElement>(".tv-review-editor")!;
  form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
  form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
  await tick();
  expect(state.classify).toHaveBeenCalledExactlyOnceWith(before.project, before.uuid, before.history_revision, "person", "Read the release output");
  expect(host.querySelector(".tv-review-editor")).toBeNull();
  expect(host.querySelector(".tv-stage.st-review svg circle")).not.toBeNull();
  expect(host.textContent).toContain("Read the release output");
});

it.each(["en", "ru"] as const)("renders the current native review projection and disables stale verdicts in %s", async (locale) => {
  const { details } = (await import("./fixtures/task-review-projected.json")).default;
  state.locale = locale;
  state.project = "example-project";
  const heading = locale === "en" ? "Review outcome" : "Итог проверки";
  const needed = locale === "en" ? "Review needed" : "Нужна проверка";
  const reconcile = locale === "en" ? "Review history must be reconciled before a verdict can be recorded." : "Чтобы записать итог проверки, сначала сверьте историю.";
  const edit = locale === "en" ? "Mark ready" : "К приёмке";
  for (const n of [0, 1, 2, 4, 5]) {
    state.read.mockResolvedValueOnce(details[n]);
    const host = mount(details[n], true);
    await tick();
    const outcome = () => host.querySelector(`[aria-label="${heading}"]`);
    expect(outcome()).not.toBeNull();
    const button = () => [...outcome()!.querySelectorAll<HTMLButtonElement>("button")].find(item => item.textContent === edit);
    if (n < 3) {
      expect(outcome()?.textContent).not.toContain(needed);
      expect(button()?.disabled).toBe(false);
      state.read.mockRejectedValueOnce(new Error("fixture refresh failed"));
      taskDetails.refresh(); await tick();
      expect(host.querySelector("[role=alert]")?.textContent).toContain("fixture refresh failed");
      expect(button()?.disabled).toBe(true);
    } else {
      expect(outcome()?.textContent).toContain(reconcile);
      expect(button()).toBeUndefined();
    }
    expect(state.classify).not.toHaveBeenCalled();
    expect(state.quickReview).not.toHaveBeenCalled();
    dispose?.(); host.remove();
  }
});

it.each([
  ["en", "Mark ready", "Save review outcome", "Accept result", "Report under review", "View report in History"],
  ["ru", "К приёмке", "Сохранить итог проверки", "Принять результат", "Отчёт на проверке", "Показать отчёт в истории"],
] as const)("uses the exact report in ordinary review forms and History in %s", async (locale, open, save, accept, reportChip, history) => {
  const { details } = (await import("./fixtures/task-review-projected.json")).default;
  const original = { ...details[2], review_report_id: "scoped-report:one", quick_review_status: "unclassified",
    history_revision: "a".repeat(64), log: [{ id: "scoped-report:one", kind: "report", text: "Synthetic result" }] };
  const newer = { ...original, history_revision: "b".repeat(64), review_report_id: "scoped-report:two",
    log: [...original.log, { id: "scoped-report:two", kind: "report", text: "New synthetic result" }] };
  const ready = { ...newer, history_revision: "c".repeat(64), quick_review_status: "ready",
    quick_review: { kind: "ready", evidence: "The retained trace proves the criterion." } };
  state.project = original.project; state.locale = locale;
  state.read.mockResolvedValue(original);
  state.quickReview.mockResolvedValue(undefined);
  const host = mount(original, true);
  await tick();
  const button = (label: string) => [...host.querySelectorAll<HTMLButtonElement>("button")].find(b => b.textContent === label)!;
  const submit = () => host.querySelector("form.tv-review-editor")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
  const enter = (value: string) => {
    const field = host.querySelector<HTMLTextAreaElement>(".tv-review-editor textarea")!;
    field.value = value; field.dispatchEvent(new Event("input", { bubbles: true }));
  };
  button(open).click();
  button(locale === "en" ? "Assign check" : "Назначить проверку").click();
  const assignee = host.querySelector<HTMLButtonElement>(".tv-review-editor [role=combobox]")!;
  assignee.click();
  const choices = [...document.querySelectorAll<HTMLButtonElement>(".tk-session-menu .session-picker-row")];
  expect(choices.map(v => v.title)).toEqual(["codex/local-checker"]);
  enter("Check the published result.");
  expect(button(save).disabled).toBe(true);
  choices[0].click();
  expect(button(save).disabled).toBe(false);
  state.quickReview.mockRejectedValueOnce("hgs: The selected review assignee is unavailable.");
  submit(); await tick();
  expect(host.querySelector(".tv-doc [role=alert]")?.textContent).toContain(locale === "en"
    ? "The selected session could not be verified."
    : "Не удалось подтвердить выбранную сессию.");
  expect(host.querySelector<HTMLTextAreaElement>(".tv-review-editor textarea")?.value).toBe("Check the published result.");
  expect(state.quickReview).toHaveBeenCalledWith(original.project, original.uuid, expect.objectContaining({
    disposition: { kind: "check", criterion: "Check the published result.",
      assignee: { machine: "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa", session_id: "run_id:local-run" } },
  }));
  state.quickReview.mockClear();
  state.read.mockResolvedValue(newer);
  taskDetails.refresh(); await tick();
  expect(button(save).disabled).toBe(true);
  submit();
  expect(state.quickReview).not.toHaveBeenCalled();

  host.querySelector<HTMLButtonElement>(".tv-review-buttons button:last-child")!.click();
  button(open).click();
  enter(ready.quick_review.evidence);
  state.read.mockResolvedValue(ready);
  submit(); await tick();
  expect(state.quickReview).toHaveBeenCalledExactlyOnceWith(ready.project, ready.uuid,
    { op: "set", history_revision: newer.history_revision, report_id: newer.review_report_id, disposition: ready.quick_review });
  button(history).click(); await tick();
  expect([...host.querySelectorAll("[data-reviewed-report]")].map(row => row.getAttribute("data-reviewed-report"))).toEqual([newer.review_report_id]);
  expect(host.querySelector("[data-reviewed-report]")?.textContent).toContain(reportChip);
  host.querySelector<HTMLButtonElement>(".tv-tabs button")!.click();
  button(accept).click(); await tick();
  expect(state.quickReview).toHaveBeenLastCalledWith(ready.project, ready.uuid,
    { op: "accept", history_revision: ready.history_revision, report_id: ready.review_report_id });
});




it("pins the manual review checkbox to the displayed active revision", async () => {
  const { details } = (await import("./fixtures/task-review-projected.json")).default;
  const before = { ...details[2], stage: "active", quick_review_status: undefined, review_report_id: undefined, review_lane: undefined, review_editable: false, history_revision: "a".repeat(64) };
  const after = { ...before, history_revision: "b".repeat(64),
    review_assignment: { owner: "person", criterion: "Review the result before closing." } };
  state.project = before.project;
  state.read.mockResolvedValueOnce(before).mockResolvedValue(after);
  state.classify.mockResolvedValue(undefined);
  const host = mount(before, true);
  await tick();
  const checkbox = () => host.querySelector<HTMLInputElement>(".tk-manual input")!;
  expect(checkbox().checked).toBe(false);
  checkbox().click(); await tick();
  expect(state.classify).toHaveBeenCalledExactlyOnceWith(before.project, before.uuid, before.history_revision,
    "person", after.review_assignment.criterion);
  expect(checkbox().checked).toBe(true);
  checkbox().click(); await tick();
  expect(state.classify).toHaveBeenLastCalledWith(before.project, before.uuid, after.history_revision, "unspecified", "");
});
