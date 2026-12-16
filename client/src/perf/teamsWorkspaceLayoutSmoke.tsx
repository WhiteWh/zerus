// Actual browser geometry for the production TeamWorkspace. Native calls are
// unavailable; action/read callbacks only record local test arguments.
import "../ui/styles/base.css";
import "../ui/styles/app.css";
import "../ui/styles/detail.css";
import "../ui/styles/client.css";
import "../ui/styles/screens.css";
import { createComponent, createSignal } from "solid-js";
import { render } from "solid-js/web";
import { installUiLanguage, uiLanguage } from "../i18n";
import { setSetting, settingsReady } from "../store/settings";
import { chooseDropdown } from "./dropdown";
import { TeamCatalogEditor } from "../ui/teams/TeamCatalogEditor";
import { TeamsListPage } from "../ui/teams/TeamRowMenu";
import { teams } from "../store/teams";
import { applyMachines } from "../store/machines";
import { emptyBatch, type MachineMeta } from "../types";
import archived from "../ui/screens/fixtures/team-page-archived.json";
import teamLists from "../ui/screens/fixtures/teams-screen.json";
import { createCatalogEditor } from "../store/catalogEditor";
import { NewTeam } from "../ui/teams/NewTeam";
import { catalog, projectsView } from "../ui/teams/fixtures";
import schema from "../../core/src/teams/fixtures/catalog-editor-schema.json";
import builtin from "../../../crates/team-plan/fixtures/catalog-builtin.json";
import { TeamWorkspace } from "../ui/teams/TeamTab";
import { workspaceLayoutView } from "../ui/teams/fixtures/layout";
import { applySkin, skins } from "../skin/runtime";
import { setOpenTeamNode } from "../ui/teams/openNode";

applySkin(skins[0]);
document.documentElement.dataset.motion = "off";
const host = document.getElementById("fixture")!;
const [view, setView] = createSignal(workspaceLayoutView());
const operations: unknown[] = [], pages: unknown[] = [];
const dispose = render(() => createComponent(TeamWorkspace, {
  get view() { return view(); }, busy: false, failure: null,
  onAction: (...args) => operations.push(args), onPage: (cursor) => pages.push(cursor),
  onAddTask: () => operations.push("add"),
  onSettingsSave: async () => { operations.push("save"); throw Error("Read-only layout fixture"); },
}), host);
const checks: { name: string; ok: boolean }[] = [], failures: string[] = [], measurements: unknown[] = [];
const check = (name: string, ok: unknown) => { checks.push({ name, ok: !!ok }); if (!ok) failures.push(name); };
const pause = () => new Promise<void>((resolve) => setTimeout(resolve, 80));
const near = (a: number, b: number) => Math.abs(a - b) <= 2;
const pick = <T extends Element = HTMLElement>(selector: string) => host.querySelector<T>(selector)!;
const button = (label: string) => [...host.querySelectorAll<HTMLButtonElement>("button")].find((b) => b.textContent === label)!;
const box = (element: Element) => { const r = element.getBoundingClientRect(); return { x: r.x, y: r.y, width: r.width, height: r.height, right: r.right, bottom: r.bottom }; };
const detail = () => host.querySelector<HTMLElement>("[data-team-detail]");
const close = () => pick<HTMLButtonElement>('[data-team-detail] button[aria-label="Close"]');
const key = (element: Element, init: KeyboardEventInit = {}) => element.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true, ...init }));
const clickCard = (node = 1) => { const card = pick<HTMLButtonElement>(`.team-task-card[data-node="${node}"]`); card.focus({ preventScroll: true }); card.click(); return card; };
const emit = (value: unknown) => (window as unknown as { webkit: { messageHandlers: { proof: { postMessage: (message: string) => void } } } }).webkit.messageHandlers.proof.postMessage(JSON.stringify(value));
const resumes = new Map<string, () => void>();
const snapshot = (name: string) => new Promise<void>((resolve, reject) => {
  const timeout = setTimeout(() => reject(Error(`Snapshot ${name} timed out`)), 15000);
  resumes.set(name, () => { clearTimeout(timeout); resumes.delete(name); resolve(); });
  emit({ type: "snapshot", name });
});
(window as unknown as { teamsLayoutProof: { resume: (name: string) => void } }).teamsLayoutProof = { resume: (name) => resumes.get(name)?.() };
async function size(width: number, height: number) { host.style.width = `${width}px`; host.style.height = `${height}px`; await pause(); }
function geometry(name: string) {
  const board = pick<HTMLElement>("[data-team-board]"), canvas = pick<HTMLElement>(".team-canvas"), workspace = pick<HTMLElement>("[data-team-tab]");
  const b = box(board), c = box(canvas), w = box(workspace), toolbar = box(pick(".team-toolbar"));
  const style = getComputedStyle(board);
  const nativeGutter = board.offsetHeight - board.clientHeight - parseFloat(style.borderTopWidth || "0") - parseFloat(style.borderBottomWidth || "0");
  const record = { name, outerWidth: window.innerWidth, workspace: w, board: b, canvas: c, toolbar,
    boardClient: [board.clientWidth, board.clientHeight], boardScroll: [board.scrollWidth, board.scrollHeight],
    offsets: [board.scrollLeft, board.scrollTop], horizontalNativeGutter: nativeGutter,
    boardOverflow: [style.overflowX, style.overflowY], canvasOverflow: getComputedStyle(canvas).overflow,
    workspaceOverflow: workspace.scrollHeight - workspace.clientHeight };
  measurements.push(record);
  check(`${name}: Board viewport reaches available bottom`, near(b.bottom, c.bottom));
  check(`${name}: Board viewport fills available height`, near(b.height, c.height));
  check(`${name}: toolbar stays inside workspace`, toolbar.bottom <= w.bottom + 2);
  check(`${name}: workspace height does not grow with cards/detail`, workspace.scrollHeight <= workspace.clientHeight + 2);
  return record;
}
async function run() {
  try {
    await document.fonts.ready; await size(1100, 650);
    const short = geometry("wide-short");
    check("wide short has real horizontal overflow", short.boardScroll[0] > short.boardClient[0]);
    check("sparse cards leave space within the viewport", pick<HTMLElement>(".team-column-cards").getBoundingClientRect().bottom < short.board.bottom - 100);
    check("sparse Board does not need vertical scrolling", short.boardScroll[1] <= short.boardClient[1] + 2);
    await snapshot("wide-short");
    const member = pick(".team-member-card");
    const memberTrigger = pick<HTMLButtonElement>(".team-member-more");
    memberTrigger.focus({ preventScroll: true });
    setView(structuredClone(view())); await pause();
    check("polling preserves keyboard focus on member actions", document.activeElement === memberTrigger);
    check("polling preserves the member card", member && pick(".team-member-card") === member);
    clickCard(); await pause();
    const selected = geometry("wide-selected");
    check("detail is in the right inspector", !!detail()?.closest("[data-team-inspector]") && !pick(".team-canvas").contains(detail()));
    check("wide selection keeps Board region stable", near(short.board.width, selected.board.width) && near(short.board.height, selected.board.height));
    await snapshot("wide-selected");
    if (new URLSearchParams(location.search).get("scope") === "baseline") return;

    close().click(); await pause();
    setView(workspaceLayoutView("many")); await pause();
    const many = geometry("many-cards"); const board = pick<HTMLElement>("[data-team-board]");
    check("many cards scroll vertically inside Board", board.scrollHeight > board.clientHeight + 500);
    board.scrollTop = 240; board.scrollLeft = 100; await pause();
    check("real Board scroll offsets move on both axes", board.scrollTop > 0 && board.scrollLeft > 0);
    const before = [board.scrollLeft, board.scrollTop]; const sameBoard = board;
    clickCard(); await pause(); close().click(); await pause();
    check("selection and Close preserve Board node and offsets", pick("[data-team-board]") === sameBoard && before[0] === board.scrollLeft && before[1] === board.scrollTop);
    geometry("many-after-close"); await snapshot("many-scrolled");
    check("long columns keep the same available viewport", near(many.board.height, box(board).height));

    setView(workspaceLayoutView("long-detail")); await pause(); clickCard(); await pause();
    const body = pick<HTMLElement>(".team-task-detail-body"); body.scrollTop = body.scrollHeight; await pause();
    check("long task detail has its own real scrolling region", body.scrollHeight > body.clientHeight && body.scrollTop > 0);
    check("detail scroll does not move its Close offscreen", box(close()).bottom <= box(pick("[data-team-inspector]")).bottom);
    geometry("long-detail"); await snapshot("long-detail"); close().click(); await pause();

    setView(workspaceLayoutView()); await size(650, 560);
    const narrow = geometry("narrow-unselected");
    check("narrow workspace is tested within a wide outer window", window.innerWidth >= 1200 && box(host).width <= 650);
    const trigger = clickCard(); await pause();
    const pane = pick<HTMLElement>("[data-team-inspector]"); const n = geometry("narrow-selected");
    check("container-narrow task inspector is an overlay", pane.getAttribute("role") === "dialog" && pane.hasAttribute("data-team-inspector-overlay"));
    check("overlay does not resize Board", near(narrow.board.width, n.board.width) && near(narrow.board.height, n.board.height));
    check("overlay receives keyboard focus", document.activeElement === close());
    await snapshot("narrow-overlay"); close().click(); await pause();
    check("Close returns focus without scrolling", document.activeElement === trigger);
    const members = pick<HTMLButtonElement>("[data-team-members-toggle]"); members.focus(); members.click(); await pause();
    check("Members remain accessible with no selection", pick<HTMLElement>("[data-team-members]").hidden === false && pane.hasAttribute("data-team-inspector-overlay"));
    const memberClose = pick<HTMLButtonElement>('[data-team-members] button[aria-label="Close"]'); key(memberClose); await pause();
    check("Members overlay Escape returns focus", document.activeElement === members && !pane.hasAttribute("data-team-inspector-overlay"));

    clickCard(); await pause(); pick<HTMLButtonElement>('[data-task-action="return"]').click();
    const input = pick<HTMLInputElement>(".team-reason input"); input.value = "Unsent synthetic reason"; input.dispatchEvent(new Event("input", { bubbles: true })); input.focus();
    key(input); check("editable input owns Escape", !!detail());
    key(close(), { isComposing: true }); check("composing Escape is not stolen", !!detail());
    const menu = document.createElement("div"); menu.setAttribute("role", "menu"); document.body.append(menu); key(close());
    check("external menu owns Escape", !!detail()); menu.remove();
    const modal = document.createElement("dialog"); document.body.append(modal); modal.showModal(); key(close());
    check("external native modal owns Escape", !!detail()); modal.close(); modal.remove(); input.focus();
    await size(1100, 560); check("resize to split inspector preserves edited focus", document.activeElement === input);
    await size(650, 560); check("resize to overlay preserves edited focus", document.activeElement === input && input.value === "Unsent synthetic reason");
    close().focus(); key(close()); await pause(); check("overlay Escape dismisses and returns focus", !detail() && document.activeElement === trigger);

    await size(650, 310); geometry("short-height"); clickCard(); await pause();
    check("short-height overlay keeps Close in bounds", box(close()).bottom <= box(host).bottom && box(close()).y >= box(host).y);
    await snapshot("short-height"); close().click(); await pause();
    setView(workspaceLayoutView("empty")); await pause(); geometry("empty-queue"); await snapshot("empty-queue");

    setView(workspaceLayoutView()); await size(650, 560); button("Graph").click(); await pause();
    pick<HTMLButtonElement>('[data-plan-task="1"] .team-plan-card').click(); await pause();
    const graph = pick<HTMLElement>("[data-team-graph]"); graph.querySelector<HTMLButtonElement>(".team-plan-port.output")!.click(); key(graph);
    check("graph gesture owns first Escape", !!detail() && !graph.querySelector('[role="status"] button'));
    key(graph); await pause(); check("second graph Escape dismisses inspector", !detail());
    button("Board").click(); await pause(); clickCard(); await pause(); pick("[data-team-board]").dispatchEvent(new MouseEvent("click", { bubbles: true, button: 0 }));
    check("blank Board dismissal stays local", !detail());
    const base = view(); const stage = base.groups.flatMap((group) => group.cards).find((card) => card.node === 1)!.stages[0];
    setOpenTeamNode({ team: base.bar.id, node: stage.node }); await pause();
    check("programmatic stage Open task retains its parent and focus marker", !!detail() && !!host.querySelector(`[data-stage-focus][aria-current="true"]`));
    close().click(); await pause(); setView(workspaceLayoutView()); await pause(); check("same-team refresh does not reopen dismissed inspector", !detail());
    check("all layout/dismissal controls cause zero task mutations or reads", operations.length === 0 && pages.length === 0);
    clickCard(); await pause();
    const accept = () => pick<HTMLButtonElement>('[data-task-action="accept"]');
    check("missing evidence blocks acceptance", accept().disabled && !!pick("[data-evidence-retry]"));
    // The smoke page has a rejecting invoke stub. Provide only a synthetic
    // read for this team, task and revision, keeping all writes unavailable.
    const expected = view();
    const bridge = (window as unknown as { __TAURI_INTERNALS__: { invoke: (cmd: string, args: { team: string; node: number }) => Promise<unknown> } }).__TAURI_INTERNALS__;
    const refuse = bridge.invoke;
    bridge.invoke = async (cmd, args) => {
      if (cmd !== "teams_task_evidence" || args.team !== expected.bar.id || args.node !== 1) return refuse(cmd, args);
      return { team: args.team, node: args.node, revision: view().revision, generation: 2, stages: [], more_stages: false,
        report: { outcome: "ready", attempt: "00000000-0000-4000-8000-000000000022", text: "Synthetic result",
          commit: "a".repeat(40), generation: view().revision === expected.revision ? 1 : 2, member: "m1", notes: [], text_truncated: false } };
    };
    try {
      pick<HTMLButtonElement>("[data-evidence-retry]").click(); await pause();
      check("a previous ready report stays readable but blocks acceptance", accept().disabled && !!host.querySelector("[data-report-history]") && !!host.querySelector("[data-evidence-report]"));
      setView({ ...expected, revision: expected.revision + 1 }); await pause();
    }
    finally { bridge.invoke = refuse; }
    check("fresh matching evidence allows acceptance", !accept().disabled);
    accept().click();
    check("real Accept button keeps its exact callback", JSON.stringify(operations) === JSON.stringify([["accept", { node: 1 }]]));
    pick<HTMLButtonElement>('[data-task-action="return"]').click();
    const reason = pick<HTMLInputElement>(".team-reason input"); reason.value = "Synthetic follow-up"; reason.dispatchEvent(new Event("input", { bubbles: true })); button("Send").click();
    check("real Return flow keeps its exact callback", JSON.stringify(operations.at(-1)) === JSON.stringify(["return", { node: 1, reason: "Synthetic follow-up" }]));
    await size(1120, 770);
    pick<HTMLButtonElement>("[data-team-graph-mode]").click(); await pause();
    check("graph opens from the board", pick("[data-team-graph]"));
    await snapshot("graph");
    pick<HTMLButtonElement>("[data-team-settings-open]").click(); await pause();
    const settings = pick<HTMLDialogElement>("[data-team-settings]");
    const grant = pick<HTMLInputElement>("[data-autonomy=answer_recommended]");
    const timer = pick<HTMLButtonElement>('[aria-label="Layout questions"]');
    const beforeToggle = box(timer);
    grant.click(); await pause();
    check("toggling recommendations keeps the timer in place", timer.disabled !== grant.checked && near(box(timer).y, beforeToggle.y));
    const routing = pick<HTMLButtonElement>("[data-setting=routing]");
    routing.scrollIntoView({ block: "center" }); routing.click(); await pause();
    check("themed settings choices open inside the dialog", settings.open && routing.getAttribute("aria-expanded") === "true");
    await snapshot("settings-menu");
    key(routing); await pause();
    check("Escape closes only the settings list", settings.open && routing.getAttribute("aria-expanded") === "false");
    pick<HTMLButtonElement>("[data-team-settings] [data-initial]").click();
    dispose();
    await catalogLayout();
  } catch (error) { failures.push(String(error)); }
  finally { emit({ type: "result", ok: failures.length === 0, label: "readonly production TeamWorkspace with product-derived bounded synthetic views", engine: navigator.userAgent, checks, failures, measurements, operations, pages }); }
}
void run();

async function catalogLayout() {
  const refuse = async (): Promise<never> => { throw Error("Read-only catalog fixture"); };
  const editor = createCatalogEditor({
    async load() { return { revision: "r1", person: {}, builtin, catalog: builtin, schema_fields: schema }; },
    validate: refuse, import: refuse, importFile: refuse, exportFile: refuse, save: refuse, receipt: refuse,
  });
  const closeEditor = render(() => createComponent(TeamCatalogEditor, { editor, onBack: () => {} }), host);
  const fits = () => [host, pick(".cat-editor"), pick(".cat-form"), pick(".cat-item")].every(e => e.scrollWidth <= e.clientWidth + 1);
  await size(1360, 705);
  check("wide editor fits", fits());
  pick<HTMLButtonElement>(".cat-row:nth-child(3)").click(); await pause();
  await snapshot("catalog-role");
  const name = pick<HTMLInputElement>('[data-field="name"] input'), prompt = pick("textarea"), top = box(prompt).y;
  name.focus(); name.value = "Test specialist"; name.dispatchEvent(new Event("input", { bubbles: true })); await pause();
  check("first edit preserves focus and position", document.activeElement === name && editor.dirty() && near(top, box(prompt).y));
  const account = pick<HTMLButtonElement>('[aria-label="Account choice"]');
  const model = pick('[data-field="model"]'), modelY = box(model).y;
  account.click(); await pause(); await snapshot("catalog-menu");
  chooseDropdown(account, "named"); await pause();
  check("account mode leaves fields in place and closes popup", near(modelY, box(model).y) && account.getAttribute("aria-expanded") === "false"
    && !pick<HTMLInputElement>('[data-field="account"] input').disabled);
  button("Pipelines").click(); await pause();
  check("pipeline references use themed triggers", !host.querySelector("select") && pick('[role="combobox"][aria-label="Implementer"]'));
  await snapshot("catalog-pipeline");
  for (const width of [760, 560, 390]) {
    await size(width, 630);
    check(`pipeline fits at ${width}`, fits());
    if (width === 560) await snapshot("catalog-narrow");
    button("Templates").click(); await pause();
    check(`template fits at ${width}`, fits());
    const form = pick(".cat-form");
    form.scrollTop = form.scrollHeight; await pause();
    const offset = form.scrollTop;
    pick<HTMLInputElement>('.cat-group:last-child input[type="checkbox"]').click(); await pause();
    check(`template edit preserves scroll at ${width}`, offset > 0 && form.scrollTop === offset);
    button("Roles").click(); await pause();
    check(`role fits and resets scroll at ${width}`, fits() && form.scrollTop === 0);
    button("Pipelines").click();
  }
  button("Templates").click();
  await size(1140, 750); await snapshot("catalog-template");
  await settingsReady; installUiLanguage();
  await setSetting("workspace/language", "ru", { persist: false });
  applySkin(skins[1]); await pause();
  check("Russian catalog is active", uiLanguage() === "ru");
  for (const width of [620, 390]) {
    await size(width, 700);
    check(`Russian template fits at ${width}`, fits());
    pick<HTMLButtonElement>('[role="tab"]:first-child').click(); await pause();
    const [agent, mode] = host.querySelectorAll<HTMLButtonElement>('[role="combobox"]');
    check(`Russian role fits at ${width}`, fits() && agent.value === "claude");
    const roleName = pick<HTMLInputElement>('[data-field="name"] input'), roleTop = box(roleName).y;
    roleName.value = "Synthetic long name ".repeat(20); roleName.dispatchEvent(new Event("input", { bubbles: true }));
    check(`a long name keeps the form in place at ${width}`, near(roleTop, box(roleName).y) && fits());
    roleName.value = "Developer"; roleName.dispatchEvent(new Event("input", { bubbles: true }));
    mode.click(); await pause();
    if (width === 620) await snapshot("catalog-light-ru");
    key(mode);
    pick<HTMLButtonElement>('[role="tab"]:nth-child(3)').click();
  }
  editor.replace({
    roles: [{ id: "worker", name: "Implementation", pipeline: "ship" }, { id: "independent", name: "Review" }],
    pipelines: [{ id: "ship", name: "Release pipeline", implementer: "worker" }],
    templates: [{ id: "sprint", name: "Sprint", default_pipeline: "ship" }],
  });
  editor.remove("roles", "worker");
  await pause();
  const dialog = pick<HTMLDialogElement>("dialog.team-confirm");
  check("catalog removal previews the complete cycle", dialog.querySelectorAll("input:checked").length === 3);
  check("cleanup dialog fits", dialog.scrollWidth <= dialog.clientWidth + 1);
  await snapshot("catalog-cleanup");
  dialog.querySelector<HTMLButtonElement>("[data-initial]")!.click();
  check("cancelling removal preserves the catalog draft", editor.working().pipelines!.length === 1);
  closeEditor();
  const row = archived.list.teams[0];
  applyMachines({ ...emptyBatch(), machines: [{ computer: "", machine: { machine_id: row.home } as MachineMeta }] });
  await teams.openTeam(row.id).catch(() => {});
  teams.apply([{ computer: "", key: "list", kind: "list", payload: archived.list },
    { computer: "", key: "team:" + row.id, kind: "team", payload: archived.team }]);
  const closeList = render(() => createComponent(TeamsListPage, {}), host);
  pick<HTMLButtonElement>("[data-teams-archived]").click();
  const rows = [...teamLists.running.teams, teamLists.archived.teams[0], row];
  teams.apply([{ computer: "", key: "list", kind: "list", payload: { ...archived.list, teams: rows } }]);
  applySkin(skins[0]);
  const scroll = pick(".centered-page"), column = pick(".page-column");
  for (const width of [2504, 1100, 390]) {
    await size(width, 700);
    const c = box(column), header = box(pick(".teams-screen-head"));
    const entries = [...host.querySelectorAll(".teams-row")].map(box);
    measurements.push({ name: "team-list-" + width, column: c, header, entries });
    check(`centered team list at ${width}`, near(c.x - box(scroll).x, (scroll.clientWidth - c.width) / 2)
      && near(c.width, Math.min(1440, scroll.clientWidth - 24)));
    check(`team list fits at ${width}`, scroll.scrollWidth <= scroll.clientWidth + 1
      && entries.length === rows.length && entries.every(r => near(r.x, header.x) && near(r.right, header.right)));
    if (width === 2504) {
      if (window.innerWidth >= width + 32) await snapshot("team-list-wide");
      await setSetting("client/teamsWidth", 1320, { persist: false });
      await setSetting("client/teamsFullWidth", true, { persist: false });
      check("full-width team list uses the pane", near(box(column).width, scroll.clientWidth) && !pick(".page-edge"));
      await setSetting("client/teamsFullWidth", false, { persist: false });
      check("leaving full width restores the chosen team width", near(box(column).width, 1320));
    }
  }
  await size(2504, 700);
  check("narrow window preserves the chosen team width", near(box(column).width, 1320));
  await setSetting("client/teamsWidth", 1440, { persist: false });
  applySkin(skins[1]);
  teams.apply([{ computer: "", key: "list", kind: "list", payload: archived.list }]);
  await size(390, 700);
  check("narrow Russian archive fits", scroll.scrollWidth <= scroll.clientWidth + 1);
  await snapshot("archive-list");
  pick<HTMLButtonElement>("[data-clean-archives]").click();
  pick<HTMLInputElement>(".cleanup-choice input").click();
  await pause();
  check("checking an archive keeps the roster closed", !pick(".cleanup-session"));
  check("archive preview offers confirmation only when read", !pick<HTMLButtonElement>(".solid-danger").disabled);
  const inspect = pick<HTMLButtonElement>(".archive-inspect");
  inspect.click();
  await pause();
  check("archive preview names the exact session", host.textContent?.includes(row.lead_session.session_id));
  check("archive worktree has a separate review", pick(".cleanup-session button") && host.textContent?.includes("/workspace/example-team-lead"));
  check("inspection cannot delete the selection", !pick(".solid-danger"));
  await snapshot("archive-cleanup");
  pick<HTMLButtonElement>("[data-initial]").click();
  await pause();
  check("leaving the preview restores focus", document.activeElement === inspect);
  pick<HTMLButtonElement>("[data-initial]").click();
  applySkin(skins[0]);
  host.style.width = "calc(100vw - 32px)";
  const archiveRows = Array.from({ length: 42 }, (_, i) => ({
    ...row, name: ["Release checks", "Mobile", "Mobile", "Design system", "Project dashboard", "Indexing", "Build tools"][i] ?? `Iteration ${i + 1}`,
    project: i === 4 ? "A long project title ".repeat(6) : "example-project",
    id: row.id.slice(0, -4) + (1000 + i).toString(),
    progress: { ...row.progress, tasks: (i * 3 + 4) % 7, members: i % 2 ? 1 : 5 },
  }));
  for (const count of [3, 42]) {
    teams.apply([{ computer: "", key: "list", kind: "list", payload: { ...archived.list, teams: archiveRows.slice(0, count) } }]);
    pick<HTMLButtonElement>("[data-clean-archives]").click();
    await pause();
    const scroll = pick(".archive-list"), popup = pick("dialog.team-confirm");
    const boxes = host.querySelectorAll<HTMLInputElement>(".cleanup-choice input");
    const before = box(popup), footer = box(pick(".dlg-foot"));
    if (count > 3) scroll.scrollTop = 520;
    const top = scroll.scrollTop;
    const first = count > 3 ? 11 : 0;
    for (let i = first; i < first + 3; i++) {
      boxes[i].click();
      const { id, name } = archiveRows[i];
      teams.apply([{ computer: "", key: "team:" + id, kind: "team", payload: { ...archived.team, bar: { ...archived.team.bar, id, name } } }]);
      await pause();
    }
    check(`selection and reads preserve list position with ${count} archives`, near(top, scroll.scrollTop) && near(box(popup).height, before.height)
      && near(footer.y, box(pick(".dlg-foot")).y) && !pick(".cleanup-session"));
    check(`archive list fits with ${count} teams`, popup.scrollWidth <= popup.clientWidth + 1 && scroll.scrollWidth <= scroll.clientWidth + 1
      && (count === 3 ? scroll.scrollHeight <= scroll.clientHeight + 1 : scroll.scrollHeight > scroll.clientHeight));
    check(`archive selection verified with ${count} teams`, !pick<HTMLButtonElement>(".solid-danger").disabled);
    await snapshot("archive-list-" + count);
    check(`archive controls fit at ${window.innerWidth} px with ${count} teams`, popup.scrollWidth <= popup.clientWidth + 1
      && scroll.scrollWidth <= scroll.clientWidth + 1 && box(pick(".dlg-foot")).bottom <= window.innerHeight && box(scroll).height >= 50);
    const arrow = host.querySelectorAll<HTMLButtonElement>(".archive-inspect")[first];
    arrow.click(); await pause();
    pick<HTMLButtonElement>("[data-initial]").click(); await pause();
    check(`details return to the same position with ${count} archives`, near(top, scroll.scrollTop) && document.activeElement === arrow);
    pick<HTMLButtonElement>("[data-initial]").click();
  }
  teams.apply([{ computer: "", key: "list", kind: "list", payload: archived.list }]);
  closeList();
  await teams.closeTeam().catch(() => {});
  applySkin(skins[0]);
  await setSetting("workspace/language", "en", { persist: false });
  await size(740, 800);
  const closeNew = render(() => createComponent(NewTeam, {
    catalog, busy: false, machineId: "00000000-0000-4000-8000-0000000000aa",
    defaultProject: "", defaultFolder: "/workspace/example", projects: projectsView.projects,
    onOpenCatalog: () => {}, onBrowseFolder: refuse, onSaveTemplate: refuse, onCreate: refuse, onClose: () => {},
    onCheckFolder: async () => ({ git: true, head: "0123456789abcdef0123456789abcdef01234567", branch: "main", reason: "" }),
  }), host);
  await pause();
  const templates = pick(".nt-templates");
  const templateY = box(templates).y;
  pick<HTMLButtonElement>("[data-check-folder]").click(); await pause();
  check("folder result keeps templates in place", pick("[data-folder-ok]") && near(box(templates).y, templateY));
  await snapshot("new-team");
  await size(420, 610);
  const body = pick(".nt-body");
  check("narrow creation form fits", body.scrollWidth <= body.clientWidth + 1);
  await snapshot("new-narrow");
  pick("[data-permissions]").scrollIntoView({ block: "start" });
  await pause(); await snapshot("new-permissions");
  closeNew();
}
