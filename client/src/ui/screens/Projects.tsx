import { rememberList, viewSlot, type ListPosition } from "../view-memory";
import { CatalogHeader, CatalogSidebar } from "../components/CatalogSidebar";
import { CatalogSearch } from "../components/CatalogSearch";
import { TextInput } from "../lib/TextField";
import { ProjectLabel } from "../components/ProjectLabel";
import ProjectColorDialog from "./ProjectColorDialog";
import ProjectCatalogDialog from "./ProjectCatalogDialog";
import { For, Show, Suspense, lazy, createEffect, createMemo, createResource, createSignal, on, onMount, onCleanup, untrack } from "solid-js";
import { Icon } from "../lib/icons";
import { MachineLabel } from "../components/MachineLabel";
import type { EditOutcome, Folder, Project } from "../../types";
import * as organization from "../../store/organization";
import { projectToShow, setProjectToShow } from "../../store/organization";
import { projectsPage } from "../../store/projects";
import { flag, num, setSetting, settingsLoaded } from "../../store/settings";
import { setMenu, setPage as openScreen, setSelectedKey, type MenuEntry } from "../../store/ui";
import { PROJECT_EDITING } from "./reasons";
import { machineCards } from "../../store/machines";
import { IronRulesPanel } from "../sessions/IronRulesPanel";
import { ProjectMemoryPanel } from "./ProjectMemoryPanel";
import { folderButton, folderExists, folderLaunch, folderMenuEntry, newSessionInFolder } from "../sessions/newsession-view";
import { copy } from "../../store/actions";
import { countsText, nextSort, projectCounts, projectSessions, showAskedProject, shownProjects, sortFolders, type Sort, type SortColumn } from "./projects-ui";
import { createProjectFolders } from "./project-folders";
const ProjectToolsDialog = lazy(() => import("./ProjectToolsDialog"));
const ProjectToolsPairingDialog = lazy(() => import("./ProjectToolsPairingDialog"));
import type { ProjectToolsBinding } from "./project-tools";
import type { FolderTransfer } from "./FolderTransferDialog";
const ProjectSwarmDialog = lazy(() => import("./ProjectSwarmDialog"));
const WorktreeOverviewDialog = lazy(() => import("./WorktreeOverviewDialog"));
const ProjectWorktrees = lazy(() => import("./ProjectWorktrees"));
const ProjectCloneDialog = lazy(() => import("./ProjectCloneDialog"));
const ProjectFolderDialog = lazy(() => import("./ProjectFolderDialog"));
const FolderTransferDialog = lazy(() => import("./FolderTransferDialog"));
import { catalogName, createCatalogEdits } from "./project-catalog";
import { tr } from "../../i18n";
import { legacyProjectStatus } from "../../store/legacyProjects";
import { orderedRows } from "../../store/catalog";
import { groups } from "../../store/organization";
import { teams } from "../../store/teams";
import { POINTER_DRAG, pointerDrag } from "../lib/pointerDrag";

// Projects (ProjectsDialog.cpp), ported from design/webui/src/screens/Projects.tsx:
// the shared project catalog the Sessions list groups by (the organization
// topic, with this device's default project and the project sync status), its
// folders on each computer. The color popup uses the shared catalog writer and
// local presentation settings. Catalog edits share the Sessions list's
// organization writer. Folder/default and Swarm controls have separate work.

const [selectedProject, setSelectedProject] = createSignal<string | undefined>();
const [selectedFolder, setSelectedFolder] = createSignal<string>();
const allSwarm = () => flag("workspace/allSwarmProjects");
const setAllSwarm = (value: boolean) => { void setSetting("workspace/allSwarmProjects", value); };

const disabled = (label: string, icon: string, hint: string): MenuEntry => ({ label, icon, disabled: true, hint });
/** No folder selected: Qt's selectedFolder() is an empty folder. */
const NO_FOLDER: Folder = { id: "", key: "", name: "", path: "", computer: "", machine: "" };

/** InlineProjectName in the mockup: commit on Enter/blur, Escape reverts. */
function ProjectName(props: { project: Project; enabled: boolean; describedBy?: string; rename(id: string, value: string): Promise<EditOutcome | undefined> | undefined }) {
  const [value, setValue] = createSignal(props.project.name);
  let editing: { id: string; name: string } | undefined;
  createEffect(() => { const p = props.project; if (!editing || p.id !== editing.id) { editing = undefined; setValue(p.name); } });
  const commit = () => {
    const started = editing;
    editing = undefined;
    if (!started) return;
    const name = catalogName(value());
    if (!name || started.id !== props.project.id) { setValue(props.project.name); return; }
    setValue(name);
    void props.rename(started.id, name)?.then((result) => { if (!result || result.outcome === "refused") setValue(props.project.name); });
  };
  return <TextInput id="proj-name" historyKey={props.project.id} class="field proj-name" maxLength={80} value={value()} readOnly={!props.enabled} aria-describedby={props.describedBy}
    onFocus={() => { editing = { id: props.project.id, name: props.project.name }; }}
    onInput={(event) => setValue(event.currentTarget.value)} onBlur={commit}
    onKeyDown={(event) => {
      if (event.key === "Enter") { event.preventDefault(); commit(); event.currentTarget.blur(); }
      else if (event.key === "Escape") { event.preventDefault(); editing = undefined; setValue(props.project.name); event.currentTarget.blur(); }
    }} />;
}

// dialog.close() posts a native close event even on unmount. An old dialog
// must never dismiss a newer prompt sharing the same signal.
function closeCurrent<T>(current: () => T | undefined, target: T, close: () => void) {
  return () => { if (current() === target) close(); };
}

interface Removal {
  project: string;
  name: string;
  folder: Folder;
  origin: HTMLElement;
}

function RemoveFolderDialog(props: { target: Removal; enabled: boolean; close(): void; remove(): void }) {
  let dialog!: HTMLDialogElement, cancel!: HTMLButtonElement;
  const { name, folder, origin } = props.target;
  onMount(() => { dialog.showModal(); cancel.focus(); });
  onCleanup(() => { dialog.close(); if (origin.isConnected) origin.focus(); });
  return <dialog ref={dialog} class="dlg" style={{ width: "460px" }} aria-labelledby="remove-folder-title"
    onCancel={props.close} onClose={props.close}>
    <div class="dlg-head">
      <Icon name="folder" size={18} />
      <h2 id="remove-folder-title">{tr("Remove folder from project")}</h2>
      <span class="grow" />
      <button class="icon-btn" aria-label={tr("Close")} onClick={props.close}><Icon name="x" size={16} /></button>
    </div>
    <div class="dlg-body">
      <p class="confirm-body">{tr("Remove %1 from %2? The folder and its files will stay on %3.", folder.name, name, folder.computer)}</p>
      <p class="mono catalog-action-text">{folder.path}</p>
    </div>
    <div class="dlg-foot">
      <span class="spacer" />
      <button class="btn" ref={cancel} autofocus onClick={props.close}>{tr("Cancel")}</button>
      <button class="btn solid-danger" disabled={!props.enabled} onClick={props.remove}>{tr("Remove from project")}</button>
    </div>
  </dialog>;
}

const useProjectsView = viewSlot(() => ({
  query: "", page: 0, sort: { column: "name", ascending: true } as Sort, list: {} as ListPosition,
}));

export function ProjectsScreen() {
  const view = projectsPage;
  const [tools, setTools] = createSignal<{ binding: ProjectToolsBinding; origin: HTMLElement }>();
  const [pairings, setPairings] = createSignal<{ project: string; origin: HTMLElement }>();
  const [colorProject, setColorProject] = createSignal<{ project: Project; origin: HTMLElement }>();
  const [defaultBusy, setDefaultBusy] = createSignal(false);
  const chooseDefault = async (id: string) => { setDefaultBusy(true); try { await organization.setDefaultProject(id); } finally { if (!left) setDefaultBusy(false); } };
  const saved = useProjectsView();
  const returning = !projectToShow() && saved.list.top !== undefined;
  const [sort, setSort] = createSignal(saved.sort);
  const projects = createMemo(() => shownProjects(view(), allSwarm()));
  const byId = createMemo(() => new Map(projects().map(p => [p.id, p])));
  const project = createMemo(() => byId().get(selectedProject() ?? "") ?? projects().find((p) => p.accessible));
  const [query, setQuery] = createSignal(returning ? saved.query : "");
  const filter = () => query().trim().toLocaleLowerCase();
  const folderMatches = (folder: Folder, term: string) =>
    [folder.name, folder.computer, folder.path].some(value => value.toLocaleLowerCase().includes(term));
  const listed = createMemo(() => {
    const term = filter();
    if (!term) return projects();
    const matches = (value: string) => value.toLocaleLowerCase().includes(term);
    return projects().filter(p => matches(p.name) || matches(p.id)
      || p.folders.some(folder => folderMatches(folder, term)));
  });
  const pageSize = 200;
  const [page, setPage] = createSignal(returning ? saved.page : 0);
  const position = createMemo(() => new Map(listed().map((p, index) => [p.id, index])));
  const lastPage = () => Math.max(0, Math.ceil(listed().length / pageSize) - 1);
  const offset = () => Math.min(page(), lastPage()) * pageSize;
  const pageIds = createMemo(() => listed().slice(offset(), offset() + pageSize).map(p => p.id));
  const pageEnd = () => listed()[offset() + pageSize]?.id;
  const tabStop = createMemo(() => pageIds().includes(project()?.id ?? "")
    ? project()?.id : pageIds().find(id => byId().get(id)?.accessible));
  let detail!: HTMLElement;
  let projectList: HTMLUListElement | undefined;
  const selectedPosition = createMemo(() => position().get(project()?.id ?? "") ?? 0);
  createEffect(on(selectedPosition, index => setPage(Math.floor(index / pageSize)), { defer: returning }));
  onCleanup(() => Object.assign(saved, { query: query(), sort: sort(), page: offset() / pageSize }));
  createEffect(on(() => project()?.id, () => {
    detail.scrollTop = 0;
    queueMicrotask(() => projectList?.querySelector(".proj-item.on")?.scrollIntoView({ block: "nearest" }));
  }));
  createEffect(on([offset, filter], () => { if (projectList) projectList.scrollTop = 0; }));
  rememberList(saved.list, () => projectList, returning, () => !!pageIds().length);
  const [dragSplit, setSplit] = createSignal<number>();
  const split = () => Math.max(160, Math.min(Math.max(160, window.innerHeight - 360), dragSplit() ?? num("workspace/projectFolderSplit")));
  let stopSplit: (() => void) | undefined;
  const startSplit = (event: PointerEvent) => {
    stopSplit?.(); const startY = event.clientY, start = split();
    const move = (next: PointerEvent) => setSplit(Math.max(160, Math.min(window.innerHeight - 360, start + next.clientY - startY)));
    const end = () => {removeEventListener("pointermove", move); removeEventListener("pointerup", end); removeEventListener("pointercancel", end); stopSplit = undefined; void setSetting("workspace/projectFolderSplit", split()); setSplit(undefined);};
    stopSplit = end; addEventListener("pointermove", move); addEventListener("pointerup", end); addEventListener("pointercancel", end);
  };
  onCleanup(() => stopSplit?.());
  const [swarmOrigin, setSwarmOrigin] = createSignal<{ element: HTMLElement; connect: boolean; preferred?: string }>();
  const [overviewOrigin, setOverviewOrigin] = createSignal<HTMLElement>();
  const [cloneOrigin, setCloneOrigin] = createSignal<HTMLElement>();
  const folderEdits = createProjectFolders(() => view().projects, setSelectedFolder);
  const toolsBinding = (): ProjectToolsBinding | undefined => {
    const p = project(), folder = selected();
    const local = machineCards[""]?.host;
    return p?.accessible && folder?.id && folder.machine_id && folder.machine === local
      ? { project_id: p.id, folder_id: folder.id, machine_id: folder.machine_id }
      : undefined;
  };
  const openTools = (origin: HTMLElement) => {
    const binding = toolsBinding();
    if (binding) setTools({ binding, origin });
  };
  const folders = createMemo(() => sortFolders(project()?.folders ?? [], sort()));
  const selected = () => project()?.folders.find(f => f.key === selectedFolder()) ?? folders()[0]?.folder;
  const [removal, setRemoval] = createSignal<Removal>();
  const [transfer, setTransfer] = createSignal<FolderTransfer>();
  const reviewRemoval = (p: Project, folder: Folder, origin: HTMLElement) => {
    if (folderEdits.enabled(p.id, folder)) setRemoval({ project: p.id, name: p.name, folder: { ...folder }, origin });
  };
  const selectRow = (event: KeyboardEvent, key: string) => {
    if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;
    const rows = folders(), index = rows.findIndex(row => row.folder.key === key);
    const next = event.key === "ArrowDown" ? index + 1 : event.key === "ArrowUp" ? index - 1
      : event.key === "Home" ? 0 : event.key === "End" ? rows.length - 1
      : event.key === "Enter" || event.key === " " ? index : undefined;
    if (next === undefined) return;
    event.preventDefault();
    if (!rows[next]) return;
    const target = event.currentTarget as HTMLTableRowElement;
    setSelectedFolder(rows[next].folder.key);
    target.parentElement?.querySelectorAll("tr")[next]?.focus();
  };
  let left = false;
  onCleanup(() => { left = true; setMenu(undefined); });
  const choose = (p: Project) => {
    const term = filter();
    const byFolder = term && ![p.id, p.name].some(value => value.toLocaleLowerCase().includes(term));
    setSelectedProject(p.id);
    setSelectedFolder(byFolder ? p.folders.find(f => folderMatches(f, term))?.key : undefined);
    queueMicrotask(() => detail.querySelector(".proj-table tr.on")?.scrollIntoView({ block: "nearest" }));
  };
  const turnPage = (by: -1 | 1) => {
    const next = Math.min(lastPage(), Math.max(0, Math.floor(offset() / pageSize) + by));
    setPage(next);
    const first = listed().slice(offset(), offset() + pageSize).find(p => p.accessible);
    if (first) choose(first);
  };
  const edits = createCatalogEdits({ ...organization, projects: () => view().projects,
    select: (id) => { setQuery(""); setSelectedProject(id); setSelectedFolder(undefined); } });
  // Moving a keyed DOM node can blur it in WebKit. Preserve the keyboard
  // origin through our reorder only; another user input cancels the handoff.
  let moveFocus: { element: HTMLElement; order: string } | undefined;
  const order = createMemo(() => projects().map((p) => p.id).join("\n"));
  const clearMoveFocus = () => { moveFocus = undefined; };
  addEventListener("pointerdown", clearMoveFocus, true);
  addEventListener("keydown", clearMoveFocus, true);
  onCleanup(() => { removeEventListener("pointerdown", clearMoveFocus, true); removeEventListener("keydown", clearMoveFocus, true); });
  createEffect(on(order, (next) => {
    const saved = moveFocus;
    if (!saved || next === saved.order) return;
    queueMicrotask(() => {
      if (moveFocus !== saved) return;
      moveFocus = undefined;
      if (!left && saved.element.isConnected && (document.activeElement === document.body || document.activeElement === saved.element)) saved.element.focus();
    });
  }, { defer: true }));
  const move = (id: string, by: -1 | 1) => {
    if (filter()) return;
    const element = document.activeElement, before = order();
    const pending = edits.move(id, by);
    if (pending && element instanceof HTMLElement && element.dataset.id === id) {
      const saved = moveFocus = { element, order: before };
      void pending.then((result) => { if (result?.outcome === "refused" && moveFocus === saved) moveFocus = undefined; });
    }
  };
  const editHint = () => {
    const group = organization.grouping();
    return group.ready ? undefined : legacyProjectStatus(group.reason ?? tr("Project sync is starting."));
  };
  const editDescription = () => editHint() ? "project-edit-readiness" : undefined;
  const [dragging, setDragging] = createSignal<string>();
  const [dropBefore, setDropBefore] = createSignal<string>();
  const endDrag = () => { setDragging(undefined); setDropBefore(undefined); };
  const drop = (event: DragEvent, before?: string) => {
    if (!dragging() || filter()) return;
    event.preventDefault(); event.stopPropagation();
    void edits.drop(dragging()!, before ?? pageEnd()); endDrag();
  };
  /** The same reorder by a pointer drag where the webview gets no HTML5 drag events (lib/pointerDrag). */
  const pointerReorder = (e: PointerEvent, id: string) => {
    const list = (e.currentTarget as Element).closest<HTMLElement>(".proj-list");
    if (filter() || !POINTER_DRAG || !list || !edits.canEdit(id)) return;
    // Before an editable project, or the end of the list; nothing outside it.
    const target = (x: number, y: number): { before?: string } | undefined => {
      const el = document.elementFromPoint(x, y);
      if (!el || !list.contains(el)) return;
      const before = el.closest<HTMLElement>("li[data-id]")?.dataset.id;
      return before && edits.canEdit(before) ? { before } : { before: pageEnd() };
    };
    const stop = () => { endDrag(); document.body.classList.remove("pointer-dragging"); };
    pointerDrag(e, {
      start: () => { setDragging(id); document.body.classList.add("pointer-dragging"); return true; },
      move: (x, y) => setDropBefore(target(x, y)?.before),
      drop: (x, y) => { const at = target(x, y); stop(); if (at && !filter()) void edits.drop(id, at.before); },
      cancel: stop,
      scroller: () => list,
    });
  };
  // ProjectsDialog.cpp:520-522: the Folders button's New session… follows the selected folder.
  const launchFolder = () => selected() ?? NO_FOLDER;
  // Read again only for another folder or once this computer's identity arrives; the last answer shows meanwhile.
  const launchPlace = () => `${launchFolder().machine}\n${launchFolder().path}\n${machineCards[""]?.host ?? ""}`;
  const [launchExists] = createResource(launchPlace, () => folderExists(untrack(launchFolder)));
  // .latest still suspends before the first answer: read it only once resolved,
  // so the page (inside App's Suspense) never detaches; unknown meanwhile, as for
  // other computers, and New session re-checks the folder when it opens.
  const launchKnown = () => launchExists.state === "ready" || launchExists.state === "refreshing" ? launchExists.latest : undefined;
  const launchButton = () => folderButton(folderLaunch(launchFolder(), launchKnown()), launchFolder().machine);
  const launchReason = () => launchButton().disabled ? launchButton().tip : undefined;
  const launchSelected = () => { const p = project(), f = selected(); if (p && f) void newSessionInFolder(p.id, f); };
  // N6 (Qt ProjectsDialog): the project's sessions with their states, the
  // counts line and each project row's session count.
  const projectRows = createMemo(() => projectSessions(project()?.id ?? "", orderedRows(), groups));
  const projectTeams = createMemo(() => teams.list("")?.teams ?? []);
  const counts = createMemo(() => projectCounts(project()?.id ?? "", projectRows(), projectTeams()));
  const countsFor = (id: string) => projectCounts(id, projectSessions(id, orderedRows(), groups), projectTeams());
  const openSession = (key: string) => { setSelectedKey(key); openScreen("sessions"); };
  showAskedProject(projectToShow, () => setProjectToShow(undefined), view, p => { setQuery(""); choose(p); });

  let menuAsked = 0;
  const folderMenu = async (e: MouseEvent, index: number) => {
    e.preventDefault();
    setSelectedFolder(project()?.folders[index]?.key);
    const origin = e.currentTarget as HTMLElement;
    const rect = origin.getBoundingClientRect();
    const x = e.clientX || rect.left, y = e.clientY || rect.bottom;
    const current = project();
    const folder = current?.folders[index] ?? NO_FOLDER;
    const asked = ++menuAsked;
    // ProjectsDialog.cpp:556-558, checked as the menu opens: this computer's folder must exist.
    const launch = folderMenuEntry(folderLaunch(folder, await folderExists(folder)));
    // Opened for that row only: not once Projects was left, another row was chosen or a newer menu was asked.
    const now = project()?.folders.find((f) => f.key === folder.key) ?? NO_FOLDER;
    if (left || asked !== menuAsked || project()?.id !== current?.id || selected()?.key !== folder.key
      || now.key !== folder.key || now.machine !== folder.machine || now.path !== folder.path) return;
    const hasDestination = projects().some(p => p.accessible && p.id && p.id !== current?.id);
    const destinationEntry = (copy: boolean): MenuEntry => ({
      label: copy ? tr("Copy to project…") : tr("Move to project…"),
      icon: copy ? "folder" : "arrow-right",
      disabled: !current || !hasDestination || !folderEdits.enabled(current.id, folder),
      hint: hasDestination ? editHint() : tr("No other projects available"),
      action: () => {
        if (current && folderEdits.enabled(current.id, folder))
          setTransfer({ source: current, folder: { ...folder }, copy, origin });
      },
    });
    setMenu({ x, y, items: [
      { label: tr("New session…"), icon: "plus", ...launch, action: () => { if (current) void newSessionInFolder(current.id, folder); } },
      { label: tr("Open folder"), icon: "folder-open", disabled: !current || !folderEdits.enabled(current.id, folder) || folder.machine !== machineCards[""]?.host || launch.disabled, action: () => { if (current) void folderEdits.openFolder(current.id, folder); } },
      // ProjectsDialog.cpp:565-566: always enabled, copies the path the row shows.
      { label: tr("Copy folder path"), icon: "copy", hint: folder.path, action: () => { void copy(folder.path); } },
      { separator: true },
      destinationEntry(true),
      destinationEntry(false),
      { separator: true },
      { label: tr("Edit folder…"), icon: "pencil", disabled: !current || !folderEdits.enabled(current.id, folder), action: () => { if (current) void folderEdits.open(current.id, folder, origin); } },
      { label: tr("Remove folder from project"), icon: "minus", disabled: !current || !folderEdits.enabled(current.id, folder), action: () => { if (current) reviewRemoval(current, folder, origin); } },
      { label: tr("Add folder…"), icon: "plus", disabled: !current || !folderEdits.enabled(current.id), action: () => { if (current) void folderEdits.open(current.id, undefined, origin); } },
    ] });
  };

  const listMenu = (e: MouseEvent, id?: string) => {
    e.preventDefault();
    const origin = e.currentTarget as HTMLElement;
    const p = id === undefined ? undefined : byId().get(id);
    if (p) choose(p);
    setMenu({ x: e.clientX, y: e.clientY, items: [
      { label: tr("New project…"), icon: "plus", disabled: !edits.enabled(), hint: editHint(), action: () => edits.openNew(origin) },
      ...(p ? [{ separator: true } as const,
        { label: tr("Move project up"), icon: "arrow-up", kbd: "Alt+↑", disabled: !!filter() || !edits.canEdit(p.id) || projects().findIndex((x) => x.id === p.id) <= 0, hint: editHint(), action: () => move(p.id, -1) },
        { label: tr("Move project down"), icon: "arrow-down", kbd: "Alt+↓", disabled: !!filter() || !edits.canEdit(p.id) || projects().findIndex((x) => x.id === p.id) >= projects().length - 1, hint: editHint(), action: () => move(p.id, 1) },
      ] : []),
    ] });
  };

  const openProject = (next?: Project) => {
    if (!next) return;
    choose(next);
    queueMicrotask(() => projectList?.querySelector<HTMLButtonElement>(".proj-item.on")?.focus());
  };
  const onListKey = (e: KeyboardEvent) => {
    if (e.ctrlKey || e.metaKey || e.shiftKey) return;
    const arrows = e.key === "ArrowUp" || e.key === "ArrowDown";
    if (!arrows && (e.altKey || (e.key !== "Home" && e.key !== "End"))) return;
    e.preventDefault();
    const id = (e.target as HTMLElement).dataset.id;
    if (e.altKey) { if (id) move(id, e.key === "ArrowUp" ? -1 : 1); return; }
    const list = listed().filter(p => p.accessible);
    const i = list.findIndex(p => p.id === id);
    const next = e.key === "Home" ? 0 : e.key === "End" ? list.length - 1 : i + (e.key === "ArrowUp" ? -1 : 1);
    openProject(list[next]);
  };

  const header = (column: SortColumn, label: string) => (
    <th aria-sort={sort().column === column ? (sort().ascending ? "ascending" : "descending") : "none"}>
      <button class="su-th" title={tr("Click a column heading to sort folders.")} onClick={() => { setSelectedFolder(selected()?.key); setSort(s => nextSort(s, column)); }}>
        {label}<Show when={sort().column === column}><Icon name={sort().ascending ? "arrow-up" : "arrow-down"} size={11} /></Show>
      </button>
    </th>
  );

  return (
    <div class="catalog-layout projects">
      <CatalogSidebar class="catalog-list-pane">
        <CatalogHeader title={tr("Projects")}>
          <span class="grow" />
          <button class="btn primary catalog-add" aria-label={tr("New project…")} disabled={!edits.enabled()} title={editHint() || tr("New project…")} aria-describedby={editDescription()} onClick={(event) => edits.openNew(event.currentTarget)}><Icon name="plus" size={16} /><span>{tr("New project…")}</span></button>
        </CatalogHeader>
        <CatalogSearch label={tr("Search projects and folders")} value={query()} onChange={value => { setQuery(value); setPage(0); }}
          openFirst={() => openProject(listed().find(p => p.accessible))} />
        <ul ref={projectList} class="proj-list" role="listbox" aria-label={tr("Projects")} tabindex="-1" data-shortcut-claims="Alt+Up Alt+Down" onKeyDown={onListKey}
          onDragOver={(event) => { if (dragging()) { event.preventDefault(); setDropBefore(undefined); } }} onDrop={(event) => drop(event)}
          onContextMenu={(e) => { if (e.target === e.currentTarget) listMenu(e); }}>
          <For each={pageIds()}>{(id) => {
            const p = createMemo<Project>((last) => byId().get(id) ?? last, untrack(() => byId().get(id)!));
            return (
            <li role="option" aria-setsize={listed().length} aria-posinset={(position().get(id) ?? 0) + 1} data-id={p().id} aria-selected={p().id === project()?.id} classList={{ "drop-before": dropBefore() === p().id }}
              onDragOver={(event) => { if (dragging() && edits.canEdit(p().id)) { event.preventDefault(); event.stopPropagation(); setDropBefore(p().id); } }} onDrop={(event) => drop(event, p().id)}>
              <Show when={p().accessible} fallback={<div class="proj-item remote" title={p().name}><ProjectLabel project={p()} /></div>}>
                <button class="proj-item" classList={{ on: p().id === project()?.id, dragging: dragging() === p().id }} data-id={p().id} data-view-key={p().id} tabindex={p().id === tabStop() ? 0 : -1}
                  draggable={!filter() && !POINTER_DRAG && edits.canEdit(p().id)} onPointerDown={(event) => pointerReorder(event, p().id)} onDragStart={(event) => { if (filter() || !edits.canEdit(p().id)) { event.preventDefault(); return; } setDragging(p().id); event.dataTransfer?.setData("application/x-zerus-project", p().id); if (event.dataTransfer) event.dataTransfer.effectAllowed = "move"; }} onDragEnd={endDrag}
                  title={filter() ? p().name : `${p().is_default ? tr("%1, default project for sessions started outside Zerus", p().name) : p().name}\n${tr("Drag to reorder, or use Alt+Up / Alt+Down.")}`}
                  onClick={() => choose(p())} onContextMenu={(e) => listMenu(e, p().id)}>
                  <ProjectLabel project={p()} />
                  {/* Owner, 2026-11-09: every row keeps the count's column, so a project without sessions lines up with the rest. */}
                  <span class="proj-count" classList={{ empty: !countsFor(p().id).sessions }} title={countsFor(p().id).sessions ? countsText(countsFor(p().id)) : undefined}>{countsFor(p().id).sessions || ""}</span>
                </button>
              </Show>
            </li>
          ); }}</For>
        </ul>
        <Show when={view().loaded && !listed().length}>
          <p class="catalog-empty" role="status">{filter() ? tr("No matching projects") : tr("No projects yet")}</p>
        </Show>
        <Show when={lastPage() > 0}>
          <div class="row proj-pages">
            <button class="btn small" disabled={!offset()} onClick={() => turnPage(-1)}>{tr("Previous")}</button>
            <span class="grow muted tabular">{offset() + 1}–{offset() + pageIds().length} / {listed().length}</span>
            <button class="btn small" disabled={!pageEnd()} onClick={() => turnPage(1)}>{tr("Next")}</button>
          </div>
        </Show>
        <div class="proj-swarm">
          <div class="catalog-actions">
            <button class="btn small" disabled={!organization.grouping().ready} aria-describedby={editDescription()} onClick={(e) => setOverviewOrigin(e.currentTarget)}><Icon name="folder-git-2" size={14} />{tr("Worktrees…")}</button>
            <button class="btn small" disabled={!view().loaded} onClick={(e) => setSwarmOrigin({ element: e.currentTarget, connect: false })}><Icon name="network" size={14} />{tr("Swarm…")}</button>
          </div>
          <label class="check" title={tr("Include projects on computers without a configured connection here.")}>
            <input type="checkbox" checked={allSwarm()} onChange={(e) => setAllSwarm(e.currentTarget.checked)} />{tr("All swarm projects")}
          </label>
          <span class="muted" classList={{ danger: view().status_error }}>{legacyProjectStatus(view().status)}</span>
          <Show when={editHint()}>{(reason) => <span id="project-edit-readiness" class="muted" role="status" title={reason()}>{reason()}</span>}</Show>
        </div>
      </CatalogSidebar>

      <main class="catalog-detail" ref={detail}>
        <Show when={view().notice}>{(notice) => (
          <div class="notice proj-guide">
            <Icon name="link" size={14} />
            <span class="grow">{notice()}</span>
            <button class="btn small" disabled={!view().loaded} onClick={(e) => setSwarmOrigin({ element: e.currentTarget, connect: true, preferred: view().unconnected[0] })}>{tr("Connect project catalogs…")}</button>
          </div>
        )}</Show>

        <Show when={project()} fallback={<p class="catalog-empty">{tr("Organize sessions and folders across your computers. A folder can be used by several projects.")}</p>}>{p => (
          <section class="catalog-content proj-right" aria-label={tr("Project")}>
            <div class="catalog-title">
              <h2><ProjectLabel project={p()} class="proj-preview" /></h2>
              <div class="catalog-actions">
                <button class="btn" disabled={!p().accessible} onClick={() => openScreen("newteam")}><Icon name="users" size={14} />{tr("New team…")}</button>
                <button class="btn" disabled={!p().accessible || !settingsLoaded()} onClick={(event) => setColorProject({ project: { ...p() }, origin: event.currentTarget })}><Icon name="palette" size={14} />{tr("Edit color…")}</button>
                <button class="btn catalog-remove" disabled={!edits.canEdit(p().id) || view().projects.filter((p) => p.accessible).length < 2} title={editHint()} aria-describedby={editDescription()}
                  onClick={(event) => edits.openDelete(p().id, event.currentTarget)}><Icon name="trash" size={14} />{tr("Delete project…")}</button>
              </div>
            </div>
            <div class="catalog-box proj-settings">
              <div class="catalog-actions">
                <label for="proj-name">{tr("Name")}</label>
                <ProjectName project={p()} enabled={edits.canEdit(p().id)} describedBy={editDescription()} rename={edits.rename} />
                <button class="btn small ghost proj-id" title={tr("Copy project ID") + " (" + p().id + ")"} aria-label={tr("Copy project ID")} onClick={() => void copy(p().id)}>
                  {tr("ID")}<span class="mono ell proj-id-val">{p().id}</span><Icon name="copy" size={13} />
                </button>
              </div>
              <label class="check proj-default" title={editHint()}>
                <input type="radio" checked={p().is_default} disabled={defaultBusy() || !edits.canEdit(p().id)} aria-describedby={editDescription()}
                  onChange={(event) => { const checked = event.currentTarget.checked; event.currentTarget.checked = p().is_default; if (checked && !p().is_default) void chooseDefault(p().id); }} />{tr("Default for sessions started outside Zerus")}
              </label>
            </div>
            <div class="catalog-box proj-rules">
              <label>{tr("Iron rules")}</label>
              <IronRulesPanel context={{ computer: "", project: p().id }} />
            </div>
            <div class="catalog-box proj-memory-row">
              <label>{tr("Project memory")}</label>
              <ProjectMemoryPanel project={p().id} enabled={p().accessible} />
            </div>
            <div class="proj-folders">
              <div class="catalog-actions proj-fhead">
                <h2 class="grow">{tr("Folders")}</h2>
                <button class="btn small" disabled={!folderEdits.enabled(p().id)} aria-describedby={editDescription()} onClick={(e) => void folderEdits.open(p().id, undefined, e.currentTarget)}><Icon name="plus" size={13} />{tr("Add folder…")}</button>
                <button class="btn small" disabled={!organization.grouping().ready} aria-describedby={editDescription()} onClick={(e) => setCloneOrigin(e.currentTarget)}><Icon name="download" size={12} />{tr("Clone repository…")}</button>
              </div>
              <div class="su-tablewrap" style={{ height: Math.max(112, split() - 78) + "px" }}>
                <Show when={folders().length} fallback={<p class="catalog-empty">{tr("Add a folder or clone a repository to start a session in this project.")}</p>}>
                  <table class="su-table proj-table">
                    <thead><tr>{header("name", tr("Name"))}{header("machine", tr("Computer"))}{header("path", tr("Folder"))}</tr></thead>
                    <tbody>
                      <For each={folders()}>{(row) => (
                        <tr classList={{ on: selected()?.key === row.folder.key }} tabindex={selected()?.key === row.folder.key ? 0 : -1}
                          onKeyDown={event => selectRow(event, row.folder.key)} aria-selected={selected()?.key === row.folder.key}
                          onClick={() => setSelectedFolder(row.folder.key)} onContextMenu={(e) => folderMenu(e, row.index)}>
                          <td class="ell" title={row.folder.name}>{row.folder.name}</td>
                          <td><MachineLabel alias={row.folder.computer} /></td>
                          <td class="mono ell" title={row.folder.path}>{row.folder.path}</td>
                        </tr>
                      )}</For>
                    </tbody>
                  </table>
                </Show>
              </div>
              <div class="catalog-actions proj-factions">
                <button class="btn small" disabled={!toolsBinding()}
                  title={toolsBinding() ? undefined : tr("Open Project tools on the selected folder's computer.")}
                  onClick={(event) => openTools(event.currentTarget)}>{tr("Project tools")}</button>
                <button class="btn small" disabled={!p().accessible}
                  onClick={(event) => setPairings({ project: p().id, origin: event.currentTarget })}>{tr("Incoming Project tools pairings")}</button>
                <button class="btn small primary" disabled={launchButton().disabled} title={launchButton().tip} aria-describedby={launchReason() ? "project-folder-launch-reason" : undefined} onClick={launchSelected}><Icon name="plus" size={12} />{tr("New session…")}</button>
                <button class="btn small" disabled={!folderEdits.enabled(p().id, selected()) || !selected() || selected()?.machine !== machineCards[""]?.host || launchButton().disabled} title={selected()?.machine !== machineCards[""]?.host ? tr("Only folders on this computer can be opened here.") : undefined} onClick={() => { const f = selected(); if (f) void folderEdits.openFolder(p().id, { ...f }); }}><Icon name="folder-open" size={12} />{tr("Open folder")}</button>
                <span class="grow" />
                <button class="btn small" disabled={!folderEdits.enabled(p().id, selected()) || !selected()} aria-describedby={editDescription()} onClick={(e) => { const f = selected(); if (f) void folderEdits.open(p().id, { ...f }, e.currentTarget); }}><Icon name="pencil" size={13} />{tr("Edit folder…")}</button>
                <div class="catalog-actions">
                  <button class="btn small catalog-remove" disabled={!folderEdits.enabled(p().id, selected()) || !selected()} title={tr("Remove this folder from the project. Files stay in place.")} aria-describedby={editDescription()} onClick={event => { const f = selected(); if (f) reviewRemoval(p(), f, event.currentTarget); }}><Icon name="minus" size={13} />{tr("Unlink folder…")}</button>
                  <button class="icon-btn small" aria-label={tr("More folder actions")} title={tr("More folder actions")} disabled={!selected()}
                    onClick={event => {
                      const index = p().folders.findIndex(f => f.key === selected()?.key);
                      if (index >= 0) void folderMenu(event, index);
                    }}><Icon name="ellipsis" size={15} /></button>
                </div>
              </div>
              <span id="project-folder-launch-reason" class="muted catalog-action-text" role="status">{launchReason()}</span>
            </div>
            <div class="proj-sessions" aria-label={tr("Sessions")}>
              <div class="catalog-actions proj-fhead">
                <h2>{tr("Sessions")}</h2>
                <span class="grow muted proj-counts" title={countsText(counts())}>{countsText(counts())}</span>
              </div>
              <Show when={projectRows().length} fallback={<p class="catalog-empty">{tr("No sessions in this project yet.")}</p>}>
                <ul class="proj-session-list">
                  <For each={projectRows()}>{(s) => (
                    <li><button class="proj-session" onClick={() => openSession(s.key)} title={`${s.name}\n${s.caption}`}>
                      <span class="ell grow">{s.title}</span>
                      <span class="muted ell">{s.caption}</span>
                    </button></li>
                  )}</For>
                </ul>
              </Show>
            </div>
            <Show when={!!selected()}>
              <div class="su-hsplit" role="separator" aria-orientation="horizontal" title={tr("Drag to resize folders and worktrees.")} onPointerDown={startSplit} />
              <Suspense><ProjectWorktrees folder={selected()} project={p().id} /></Suspense>
            </Show>
          </section>
        )}</Show>
      </main>
      <Suspense><Show when={transfer()} keyed>{target => (
        <FolderTransferDialog target={target} projects={projects()} enabled={folderEdits.enabled(target.source.id, target.folder)} reason={editHint()}
          close={closeCurrent(transfer, target, () => setTransfer(undefined))} confirm={id => {
            setTransfer(undefined);
            void folderEdits.transfer(target.source.id, target.folder, id, target.copy);
          }} />
      )}</Show></Suspense>
      <Show when={removal()} keyed>{target => (
        <RemoveFolderDialog target={target} enabled={folderEdits.enabled(target.project, target.folder)}
          close={closeCurrent(removal, target, () => setRemoval(undefined))} remove={() => {
            setRemoval(undefined);
            void folderEdits.remove(target.project, target.folder);
          }} />
      )}</Show>
      <Suspense><Show when={tools()} keyed>{(target) =>
        <ProjectToolsDialog binding={target.binding} origin={target.origin}
          sessions={() => projectSessions(target.binding.project_id, orderedRows(), groups)} close={closeCurrent(tools, target, () => setTools(undefined))} />
      }</Show></Suspense>
      <Suspense><Show when={pairings()} keyed>{(target) =>
        <ProjectToolsPairingDialog project={target.project} origin={target.origin} close={closeCurrent(pairings, target, () => setPairings(undefined))} />
      }</Show></Suspense>
      <Suspense><Show when={swarmOrigin()} keyed>{(origin) => <ProjectSwarmDialog projects={view().projects} connect={origin.connect} preferred={origin.preferred} origin={origin.element} close={closeCurrent(swarmOrigin, origin, () => setSwarmOrigin(undefined))} />}</Show></Suspense>
      <Suspense><Show when={overviewOrigin()} keyed>{(origin) => <WorktreeOverviewDialog projects={view().projects} all={allSwarm()} origin={origin} close={closeCurrent(overviewOrigin, origin, () => setOverviewOrigin(undefined))} />}</Show></Suspense>
      <Suspense><Show when={cloneOrigin()} keyed>{(origin) => <ProjectCloneDialog project={project()?.id ?? "ungrouped"} preferred={selected()?.machine} projects={view().projects} origin={origin} close={closeCurrent(cloneOrigin, origin, () => setCloneOrigin(undefined))} placed={(project, folder) => {setQuery(""); setSelectedProject(project); setSelectedFolder(folder);}} />}</Show></Suspense>
      <Suspense><Show when={folderEdits.prompt()} keyed>{(prompt) => <ProjectFolderDialog prompt={prompt} busy={folderEdits.busy()} folders={view().projects.find((p) => p.id === prompt.project)?.folders ?? []} close={closeCurrent(folderEdits.prompt, prompt, folderEdits.close)} save={(place, path, name) => { void folderEdits.save(place, path, name); }} />}</Show></Suspense>
      <Show when={colorProject()} keyed>{color => <ProjectColorDialog project={color.project} origin={color.origin}
        close={closeCurrent(colorProject, color, () => setColorProject(undefined))} />}</Show>
      <Show when={edits.prompt()} keyed>{(prompt) => <ProjectCatalogDialog prompt={prompt} enabled={edits.enabled()}
        close={closeCurrent(edits.prompt, prompt, edits.close)} create={(name) => { void edits.submitNew(name); }} remove={(destination) => { void edits.confirmDelete(destination); }} />}</Show>
    </div>
  );
}
