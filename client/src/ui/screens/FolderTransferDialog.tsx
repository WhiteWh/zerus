import { For, Show, createEffect, createMemo, createSignal, on, onCleanup, onMount } from "solid-js";
import { tr } from "../../i18n";
import { machineCards } from "../../store/machines";
import type { Folder, Project } from "../../types";
import { MachineLabel } from "../components/MachineLabel";
import { ProjectLabel } from "../components/ProjectLabel";
import { projectWindow } from "../components/project-window";
import { Icon } from "../lib/icons";
import { TextInput } from "../lib/TextField";
import { liveWindowsFolder } from "../sessions/folder-launch";
import { same } from "../sessions/paths";
import { hasOriginal } from "./project-folders";

export interface FolderTransfer {
  source: Project;
  folder: Folder;
  copy: boolean;
  origin: HTMLElement;
}

const rowHeight = 40, page = 8;
const optionId = (index: number) => "folder-target-" + index;
const projectTitle = (p?: Project) => p && p.name + "\n" + p.id;

/** Preserve catalog order within each rank. An exact pasted ID or name
 * should win over the hundreds of projects that might contain it. */
function matches(projects: Project[], query: string) {
  const term = query.trim().toLowerCase();
  if (!term) return projects;
  const exact: Project[] = [], prefix: Project[] = [], rest: Project[] = [];
  for (const project of projects) {
    const name = project.name.toLowerCase(), id = project.id.toLowerCase();
    if (name === term || id === term) exact.push(project);
    else if (name.startsWith(term)) prefix.push(project);
    else if (name.includes(term) || id.includes(term)) rest.push(project);
  }
  return exact.concat(prefix, rest);
}

export default function FolderTransferDialog(props: {
  target: FolderTransfer; projects: Project[]; enabled: boolean; reason?: string;
  close(): void; confirm(id: string): void;
}) {
  const { source, folder, copy, origin } = props.target;
  let dialog!: HTMLDialogElement, search!: HTMLInputElement, list!: HTMLDivElement;
  const [query, setQuery] = createSignal("");
  const [offset, setOffset] = createSignal(0);
  const [selected, setSelected] = createSignal<string>();
  const destinations = createMemo(() => props.projects.filter(p => p.accessible && p.id && p.id !== source.id));
  const results = createMemo(() => matches(destinations(), query()));
  // Mirror the native transfer's physical-computer check, including old
  // catalogs with only a machine name. The writer still checks the live link.
  const linked = (project: Project) => project.folders.some(f =>
    (folder.machine_id && f.machine_id ? folder.machine_id === f.machine_id : folder.machine === f.machine)
    && same(folder.path, f.path, liveWindowsFolder(folder, machineCards[""]) ? "windows" : "posix"));
  const blocked = (p: Project) => copy && linked(p);
  const problem = createMemo(() => {
    if (!hasOriginal(props.projects.find(p => p.id === source.id && p.accessible), folder))
      return tr("This project folder changed. Select it again.");
    if (!props.enabled) return props.reason ?? tr("Folder management is unavailable for this computer.");
  });
  // Keep the destination by ID across a live reorder. Never fall through
  // to the next result if the selected project is removed or loses access.
  const active = createMemo(() => {
    const id = selected();
    return id ? results().findIndex(p => p.id === id && !blocked(p)) : -1;
  });
  const chosen = () => results()[active()];
  const indices = createMemo(() => projectWindow(results().length, offset(), page, active()));
  const confirm = () => {
    const project = chosen();
    if (project && !problem()) props.confirm(project.id);
  };
  const filter = (text: string) => {
    setQuery(text);
    list.scrollTop = 0;
    setOffset(0);
    // A linked exact match must not silently target a different project.
    const first = results()[0];
    setSelected(text.trim() && first && !blocked(first) ? first.id : undefined);
  };
  const navigate = (event: KeyboardEvent) => {
    if (event.isComposing || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;
    if (event.key === "Escape" && query()) {
      event.preventDefault(); event.stopPropagation(); filter(""); return;
    }
    if (event.key === "Enter") {
      event.preventDefault(); event.stopPropagation();
      if (!event.repeat) confirm();
      return;
    }
    const step = event.key === "ArrowDown" || event.key === "PageDown" ? 1
      : event.key === "ArrowUp" || event.key === "PageUp" ? -1 : 0;
    if (!step) return;
    event.preventDefault(); event.stopPropagation();
    const last = results().length - 1;
    const jump = event.key.startsWith("Page") ? Math.max(1, Math.floor(list.clientHeight / rowHeight)) : 1;
    let i = active() < 0 ? (step > 0 ? 0 : last) : Math.max(0, Math.min(last, active() + step * jump));
    while (results()[i] && blocked(results()[i])) i += step;
    if (results()[i]) setSelected(results()[i].id);
  };
  createEffect(on(active, i => {
    if (i < 0) return;
    const top = i * rowHeight;
    list.scrollTop = Math.max(top + rowHeight - list.clientHeight, Math.min(top, list.scrollTop));
    setOffset(Math.floor(list.scrollTop / rowHeight));
  }));
  onMount(() => { dialog.showModal(); search.focus(); });
  onCleanup(() => { dialog.close(); if (origin.isConnected) origin.focus({ preventScroll: true }); });

  return <dialog ref={dialog} class="dlg folder-transfer" aria-labelledby="folder-transfer-title"
    aria-describedby="folder-transfer-effect" onCancel={props.close} onClose={props.close}>
    <div class="dlg-head">
      <Icon name={copy ? "folder" : "arrow-right"} size={18} class="accent" />
      <h2 id="folder-transfer-title">{copy ? tr("Copy to project") : tr("Move to project")}</h2>
      <span class="grow" />
      <button class="icon-btn" aria-label={tr("Close")} onClick={props.close}><Icon name="x" size={16} /></button>
    </div>
    <div class="dlg-body">
      <div class="ft-source">
        <div class="row" title={projectTitle(source)}>
          <ProjectLabel project={source} small />
          <strong class="ell" title={folder.name}>{folder.name}</strong>
          <MachineLabel alias={folder.computer || folder.machine} />
        </div>
        <span class="mono muted ell" title={folder.path}>{folder.path}</span>
      </div>
      <p class="hint" id="folder-transfer-effect" role="status" classList={{ danger: !!problem() }}>
        {problem() ?? (copy ? tr("Both projects will link to this folder. Files and sessions stay in place.")
          : tr("Move only the folder link. Files and sessions stay in place."))}
      </p>
      <div class="row">
        <div class="catalog-search grow">
          <Icon name="search" size={16} />
          <TextInput class="field" ref={search} type="search" autofocus role="combobox" aria-expanded="true"
            aria-label={tr("Search projects by name or ID")} placeholder={tr("Search projects by name or ID")}
            aria-autocomplete="list" aria-controls="folder-targets" aria-activedescendant={active() >= 0 ? optionId(active()) : undefined}
            value={query()} onInput={event => filter(event.currentTarget.value)} onKeyDown={navigate} />
          <Show when={query()}><button class="icon-btn small" aria-label={tr("Clear search")}
            onClick={() => { filter(""); search.focus(); }}><Icon name="x" size={14} /></button></Show>
        </div>
        <span class="ft-count muted tabular" role="status"
          style={{ "min-width": (2 * String(destinations().length).length + 3) + "ch" }}>{results().length} / {destinations().length}</span>
      </div>
      <div class="ft-list" ref={list} id="folder-targets" role="listbox" aria-label={tr("Projects")}
        style={{ height: Math.max(2, Math.min(page, destinations().length)) * rowHeight + "px" }}
        onScroll={() => setOffset(Math.floor(list.scrollTop / rowHeight))}>
        <Show when={results().length} fallback={<p class="catalog-empty" role="status">
          {destinations().length ? tr("No matching projects") : tr("No other projects available")}
        </p>}>
          <div style={{ position: "relative", height: results().length * rowHeight + "px" }}>
            <For each={indices()}>{i => <Show when={results()[i]}>{project => {
              const exists = createMemo(() => linked(project()));
              return <button class="ft-option" type="button" id={optionId(i)} role="option" tabindex="-1"
                aria-selected={active() === i} aria-posinset={i + 1} aria-setsize={results().length}
                style={{ top: i * rowHeight + "px", height: rowHeight + "px" }}
                title={projectTitle(project())} disabled={copy && exists()}
                onMouseDown={event => event.preventDefault()}
                onClick={() => { setSelected(project().id); search.focus({ preventScroll: true }); }}>
                <ProjectLabel project={project()} />
                <span class="mono ell dim">{project().id}</span>
                <Show when={exists()}><span class="muted">{tr("Already linked")}</span></Show>
                <span class="ft-check"><Show when={active() === i}><Icon name="check" size={16} /></Show></span>
              </button>;
            }}</Show>}</For>
          </div>
        </Show>
      </div>
    </div>
    <div class="dlg-foot">
      <div class="ft-selected row grow" title={projectTitle(chosen())}>
        <Show when={chosen()}>{p => <>
          <Icon name="arrow-right" size={14} class="muted" />
          <ProjectLabel project={p()} small />
        </>}</Show>
      </div>
      <button class="btn" onClick={props.close}>{tr("Cancel")}</button>
      <button class="btn primary" disabled={!chosen() || !!problem()} onClick={confirm}>{copy ? tr("Copy") : tr("Move")}</button>
    </div>
  </dialog>;
}
