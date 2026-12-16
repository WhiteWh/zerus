import { For, Show, batch, createMemo, createSignal, onCleanup, onMount } from "solid-js";
import { tr } from "../../i18n";
import { orderedRows } from "../../store/catalog";
import { projectsPage } from "../../store/projects";
import { CatalogSearch } from "../components/CatalogSearch";
import { Icon } from "../lib/icons";
import "../styles/catalog-layout.css";
import { machineCards } from "../../store/machines";
import type { Session } from "../sessions/types";
import { newRequestId, teams, type TeamSummary, type TeamView } from "../../store/teams";
import { setDetailTab, setPage, setSelectedKey } from "../../store/ui";
import { openWorktreeReview } from "../../store/worktreeCleanup";
import { TeamConfirmation } from "./TeamConfirmDialog";
import { openTeamPage } from "./team-navigation";
import { rowSessionKeys, sessionKey } from "./session-binding";

// Each row is spelled out in the native prompt (team-plan DELETE_BATCH).
const BATCH = 10;
type Preview = Pick<TeamView, "members" | "bar"> & { tasks: { node: number; title: string }[] };
function project(view: TeamView): Preview {
  const tasks = view.groups.flatMap(group => group.cards)
    .filter(card => card.kind !== "stage" && card.task && card.title)
    .slice(0, 3).map(({ node, title }) => ({ node, title }));
  return { bar: view.bar, members: view.members, tasks };
}

export const archiveSource = "teams-delete-archives";
export const unresolvedArchives = () => teams.unresolved().filter(entry => entry.call.action.kind === "delete_archived");

export function ArchiveCleanup(props: { rows: TeamSummary[]; single?: boolean; close: () => void }) {
  // Pin the reviewed page. Never add teams that arrived while the dialog was open.
  const rows = props.rows;
  const [picked, setPicked] = createSignal(new Set<string>(props.single ? [rows[0].id] : []));
  const [views, setViews] = createSignal(new Map<string, Preview | null>());
  const selected = () => rows.filter(row => picked().has(row.id));
  const current = createMemo(() => new Map((teams.listPage() ?? teams.list())?.teams.map(item => [item.id, item])));
  const stale = (row: TeamSummary) => {
    const item = current().get(row.id);
    return item?.status !== "archived" || item.revision !== row.revision || item.name !== row.name;
  };
  const [detail, setDetail] = createSignal<TeamSummary>();
  const inspected = createMemo(() => {
    const row = detail();
    return row ? views().get(row.id) : undefined;
  });
  const [query, setQuery] = createSignal("");
  const [onlySelected, setOnlySelected] = createSignal(false);
  const projects = createMemo(() => new Map(projectsPage().projects.map(p => [p.id, p.name])));
  const projectName = (row: TeamSummary) => projects().get(row.project) || row.project;
  const filtered = createMemo(() => {
    if (onlySelected()) return selected();
    const text = query().trim().toLowerCase();
    return text ? rows.filter(row => [row.name, row.id, row.project, projectName(row)].some(value => value.toLowerCase().includes(text))) : rows;
  });
  const hidden = () => filtered().filter(row => picked().has(row.id)).length !== picked().size;
  const remaining = () => BATCH - picked().size;
  const candidates = createMemo(() => filtered().filter(row => !picked().has(row.id) && !stale(row)));
  let list!: HTMLDivElement, panel!: HTMLDivElement, trigger: HTMLButtonElement | undefined, offset = 0;
  function filter(text: string, selectedOnly = false) {
    setQuery(text);
    setOnlySelected(selectedOnly);
    list.scrollTop = 0;
  }
  const showSelected = () => filter("", true);
  function selectVisible() {
    const firstBatch = candidates().length > remaining();
    if (firstBatch && picked().size) return;
    pick(new Set([...picked(), ...candidates().slice(0, remaining()).map(row => row.id)]));
    if (firstBatch) showSelected();
  }
  function open(row: TeamSummary, origin: HTMLButtonElement) {
    trigger = origin;
    offset = list.scrollTop;
    panel.style.setProperty("--archive-height", panel.clientHeight + "px");
    setDetail(row);
    panel.closest("dialog")?.querySelector<HTMLButtonElement>("[data-initial]")?.focus({ preventScroll: true });
    void preview();
  }
  function back() {
    if (!detail()) return props.close();
    setDetail(undefined);
    prune();
    list.scrollTop = offset;
    trigger?.focus({ preventScroll: true });
  }
  // Resolve links only for the open team. Checking a box must not walk the session catalog.
  const sessions = createMemo(() => {
    const wanted = new Set(inspected()?.members.map(m => sessionKey(m.session)).filter(Boolean));
    const matches = new Map<string, Session>();
    if (wanted.size) for (const row of orderedRows()) {
      for (const key of rowSessionKeys(row)) if (wanted.has(key)) matches.set(key, row);
    }
    return matches;
  });
  let reading = false, disposed = false;
  onCleanup(() => { disposed = true; });
  // Borrow the single followed team sequentially, for the open team and the selection.
  async function preview() {
    if (reading) return;
    reading = true;
    try {
      while (!disposed) {
        const row = [detail(), ...selected()].find(item => item && !views().has(item.id) && !stale(item));
        if (!row) break;
        const view = await teams.readTeamSnapshot(row.id, row.revision, true).catch(() => undefined);
        if (disposed) return;
        const result = view?.bar.id === row.id && view.bar.status === "archived" && view.revision === row.revision
          && view.bar.name === row.name ? project(view) : null;
        if (picked().has(row.id) || detail()?.id === row.id) setViews(old => new Map(old).set(row.id, result));
      }
    } finally { reading = false; }
  }
  onMount(() => { void preview(); });
  function prune() {
    setViews(old => new Map([...old].filter(([id]) => picked().has(id) || detail()?.id === id)));
  }
  function pick(ids: Set<string>) {
    if (ids.size > BATCH) return;
    setPicked(ids);
    if (!ids.size) setOnlySelected(false);
    prune();
    void preview();
  }
  function retry(row: TeamSummary) {
    setViews(old => { const next = new Map(old); next.delete(row.id); return next; });
    void preview();
  }
  const ready = () => picked().size > 0 && !unresolvedArchives().length && !teams.busy()
    && selected().every(row => {
      const view = views().get(row.id);
      return view && !view.bar.archive_cleanup_pending && !stale(row);
    });
  function submit() {
    if (detail() || hidden() || !ready()) return;
    const targets = selected().map(({ id, name, revision }) => ({ id, name, revision }));
    const first = targets[0];
    props.close();
    void teams.run({ team: first.id, team_name: first.name, expected_revision: first.revision,
      request_id: newRequestId(), action: { kind: "delete_archived", targets } }, archiveSource);
  }
  function Row(row: TeamSummary) {
    const checked = () => picked().has(row.id);
    const disabled = () => !checked() && (!remaining() || stale(row));
    const state = () => {
      if (stale(row)) return tr("Changed");
      if (!checked()) return "";
      const view = views().get(row.id);
      if (view === null) return tr("Unavailable");
      return view?.bar.archive_cleanup_pending ? tr("Pending work") : "";
    };
    const number = (value: number, more: boolean) => String(value) + (more ? "+" : "");
    const label = () => tr("Team details for %1", row.name);
    return <section class="cleanup-team" classList={{ chosen: checked(), limited: disabled() }}>
      <label class="check cleanup-choice">
        <Show when={!props.single}><input type="checkbox" checked={checked()} disabled={disabled()}
          onChange={event => {
            const next = new Set(picked());
            if (event.currentTarget.checked) next.add(row.id); else next.delete(row.id);
            pick(next);
          }} /></Show>
        <span class="archive-identity">
          <b title={row.name}>{row.name}</b>
          <small><span title={row.project}>{projectName(row)}</span><code title={row.id}>{row.id.slice(-8)}</code></small>
        </span>
        <Show when={checked() && !stale(row) && !views().has(row.id)}>
          <span class="archive-reading su-spin" role="status" title={tr("Reading team…")} aria-label={tr("Reading team…")}><Icon name="loader-circle" size={14} /></span>
        </Show>
        <Show when={state()} fallback={<Show when={row.progress}>{progress => {
          const tasks = number(progress().tasks, progress().tasks_more);
          const members = number(progress().members, progress().members_more);
          return <span class="archive-counts">
            <span title={tr("%1 tasks", tasks)} aria-label={tr("%1 tasks", tasks)}><Icon name="list-todo" size={14} />{tasks}</span>
            <span title={tr("Members (%1)", members)} aria-label={tr("Members (%1)", members)}><Icon name="users" size={14} />{members}</span>
          </span>;
        }}</Show>}>
          <span class="archive-state warn" role="status">{state()}</span>
        </Show>
      </label>
      <button type="button" class="icon-btn archive-inspect" title={label()} aria-label={label()} onClick={e => open(row, e.currentTarget)}>
        <Icon name="chevron-right" size={16} />
      </button>
    </section>;
  }
  const focusFirst = () => list.querySelector<HTMLElement>("input:enabled, .archive-inspect")?.focus();
  return <TeamConfirmation name="delete-archives" title={detail()?.name ?? tr("Delete archived teams?")}
    text={detail() ? tr("Team ID: %1", detail()!.id) : tr("Team history will be removed permanently. Tasks, sessions, worktrees, branches and audit records stay.")}
    action={tr("Delete permanently")} disabled={!ready()} onCancel={back} onConfirm={submit}
    inspecting={!!detail()} reviewSelection={hidden() ? showSelected : undefined}>
    <div ref={panel} class="team-cleanup archive-cleanup">
      <div class="archive-picker" hidden={!!detail()}>
        <Show when={unresolvedArchives().length}><p role="alert">{tr("Check the previous deletion result on the Teams page first.")}</p></Show>
        <Show when={!props.single}>
          <Show when={rows.length > 6}><CatalogSearch label={tr("Search this page by team, project or ID")} value={query()}
            onChange={filter} openFirst={focusFirst} /></Show>
          <div class="cleanup-tools">
            <button type="button" class="btn small" classList={{ on: onlySelected() }} aria-pressed={onlySelected()}
              disabled={!picked().size} title={tr("Show selected")} onClick={() => filter("", !onlySelected())}>
              <Icon name="list-filter" size={14} />{tr("Selected %1 of %2", picked().size, rows.length)}
            </button>
            <Show when={rows.length > BATCH && picked().size && (onlySelected() || candidates().length > remaining())}
              fallback={<button class="btn ghost small" disabled={!remaining() || !candidates().length} onClick={selectVisible}>
                {candidates().length > remaining() ? tr("Select first %1", BATCH) : query().trim() ? tr("Select matches") : tr("Select all")}
              </button>}>
              <span class="dim archive-limit">{tr("Up to %1 at once", BATCH)}</span>
            </Show>
            <button type="button" class="btn ghost small archive-clear" disabled={!picked().size} onClick={() => pick(new Set())}
              title={tr("Clear selection")} aria-label={tr("Clear selection")}><Icon name="x" size={14} /><span>{tr("Clear selection")}</span></button>
          </div>
        </Show>
        <div ref={list} class="archive-list" style={{ "--archive-rows": Math.min(8, rows.length) }}>
          <For each={filtered()} fallback={<p class="catalog-empty">{tr("No matching teams")}</p>}>{Row}</For>
        </div>
      </div>
      <Show when={detail()} keyed>{row => <div class="archive-details">
        <div class="archive-project">{projectName(row)}</div>
        <Show when={!stale(row)} fallback={<p role="alert">{tr("This team changed. Close this dialog and review the current list.")}</p>}>
          <Show when={inspected()} fallback={<Show when={views().has(row.id)} fallback={<p class="dim" role="status">{tr("Reading team…")}</p>}>
            <span class="dim">{tr("The team preview is unavailable.")}</span>{" "}
            <button class="btn small" onClick={() => retry(row)}>{tr("Retry")}</button>
          </Show>}>{view => {
            const members = view().members.filter(m => m.session || m.worktree);
            const nodes = view().bar.counts.nodes;
            const tasks = row.progress ? String(row.progress.tasks) + (row.progress.tasks_more ? "+" : "") : Object.values(nodes).reduce((a,b) => a+b, 0);
            return <div class="cleanup-preview">
              <Show when={view().bar.archive_cleanup_pending}><p class="warn" role="alert">
                {tr("This team still has pending work or decisions. Check its status before deleting it.")}{" "}
                <button class="btn small" onClick={() => retry(row)}>{tr("Check again")}</button>
              </p></Show>
              <div class="cleanup-stats">
                <button class="btn small ghost" onClick={() => { props.close(); openTeamPage(row.id); }}>{tr("View tasks (%1)", tasks)}</button>
                <span>{tr("Sessions (%1)", members.filter(m => m.session).length)}</span>
                <Show when={view().bar.integration_branch}><code>{view().bar.integration_branch}</code></Show>
              </div>
              <For each={view().tasks}>{task => <div class="cleanup-task">
                <span class="dim">#{task.node}</span> {task.title}
              </div>}</For>
              <For each={members}>{member => {
                const session = () => sessions().get(sessionKey(member.session));
                const folder = () => member.worktree || session()?.cwdPath;
                const computer = () => session()?.computer ?? (member.session?.machine && member.session.machine === machineCards[""]?.machine_id ? "" : undefined);
                return <div class="cleanup-session">
                  <span>
                    <Show when={session()} fallback={<>
                      <b>{member.lead ? tr("Lead") : member.role}</b> {member.agent}
                      <Show when={member.session}><small>{member.session!.session_id}</small></Show>
                    </>}>{s => <button class="btn ghost small" onClick={() => {
                      const key = s().key;
                      props.close();
                      batch(() => { setPage("sessions"); setSelectedKey(key); setDetailTab("activity"); });
                    }}>{s().name}</button>}</Show>
                    <small>{folder() || session()?.cwd}</small>
                  </span>
                  <Show when={folder() && computer() !== undefined}><button class="btn small" onClick={() => {
                    const host = computer(), path = folder();
                    if (host === undefined || !path) return;
                    props.close();
                    void openWorktreeReview(host, path, path);
                  }}>{tr("Review worktree…")}</button></Show>
                </div>;
              }}</For>
            </div>;
          }}</Show>
        </Show>
      </div>}</Show>
    </div>
  </TeamConfirmation>;
}
