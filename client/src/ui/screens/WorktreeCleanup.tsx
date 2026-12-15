import { Dropdown } from "../lib/Dropdown";
import { catalog } from "../../store/catalog";
import { setPage, setSelectedKey, setDetailTab } from "../../store/ui";
import { For, Show, createEffect, createMemo, createResource, createSignal, onCleanup, onMount, untrack } from "solid-js";
import { MachineLabel } from "../components/MachineLabel";
import { Icon } from "../lib/icons";
import type { Inspection, ProgramStopResult } from "../../store/terminationCleanup";
import { terminationCleanupInspect } from "../../bridge";
import { cleanup, cleanupDialog, closeCleanup, openCleanup, clearCleanupResults, dismissCleanup, groupCleanupRows, checkCleanup, inspectStop, removeCleanup, emptyConsents, type CleanupRow } from "../../store/terminationCleanup";
import { activityLabel } from "../../store/backgroundTasks";
import { anyCleanupRestore, cleanupRestoring, restoreCleanupRow } from "../../store/cleanupNotices";
import { tr } from "../../i18n";
import { SessionPicker } from "../sessions/SessionPicker";
import type { Session } from "../sessions/types";
import { RemoveAnywayDialog } from "../sessions/RemoveAnywayDialog";
import { ForceStopDialog } from "../sessions/ForceStopDialog";
import { programReviewMessage } from "../sessions/program-review";
import { cleanupBlockers } from "./cleanup-blockers";
import { ArchiveSessionsDialog, CleanupBlockersPanel } from "./CleanupBlockersPanel";

const labels = { removed: "Removed", review: "Review", unknown: "Unknown", ready: "Ready", checking: activityLabel("checking"), removing: activityLabel("removing"), stopping: activityLabel("stopping") };

function stopResult(result: ProgramStopResult | undefined, hasRequest: boolean) {
  switch (result ?? (hasRequest ? "unconfirmed" : "request_unavailable")) {
    case "request_unavailable": return tr("The original stop request is unavailable.");
    case "receipt_missing": return tr("There is no recorded result for the original stop.");
    case "status_unavailable": return tr("Zerus could not read the original stop result.");
    case "unconfirmed": return tr("The program stop is unconfirmed.");
    case "complete": return tr("The original program stop completed. The folder was kept.");
    case "incomplete": return tr("Some programs were still running after the original stop. The folder was kept.");
    case "refused": return tr("The original program stop was refused. The folder was kept.");
  }
}
/** setup-batch-cleanup, Terminate variant. Opening displays recorded outcomes. */
export default function WorktreeCleanup() {
  return <Show when={cleanupDialog()?.manual} keyed fallback={<CleanupReview />}>
    {(id) => <RemoveAnywayDialog id={id} close={closeCleanup} />}
  </Show>;
}

function CleanupReview() {
  let dialog!: HTMLDialogElement;
  const origin = cleanupDialog()?.origin;
  const [selected, setSelected] = createSignal(cleanupDialog()?.selected);
  const [details, setDetails] = createSignal(false);
  const [consents, setConsents] = createSignal(emptyConsents());
  const [inspect, setInspect] = createSignal<CleanupRow>();
  const [force, setForce] = createSignal<CleanupRow>();
  const [manual, setManual] = createSignal<CleanupRow>();
  const [archiving, setArchiving] = createSignal<string[]>();
  const [archived, setArchived] = createSignal<{ folder: string; count: number }>();
  const folders = createMemo(() => groupCleanupRows(cleanup().rows));
  const currentFolder = () => folders().find((folder) => folder.rows.some((row) => row.id === selected())) ?? folders()[0];
  const current = () => {
    const folder = currentFolder();
    return folder?.rows.some((row) => row.program_stop_check)
      ? folder.rows.find((row) => row.id === selected()) ?? folder.primary
      : folder?.primary;
  };
  const retainedStop = () => current()?.program_stop_check;
  // Read-only current blocker evidence never updates native removal fingerprints.
  // A plain signal, not a resource: a pending read must never suspend the
  // review (App.tsx wraps it in Suspense). One read runs at a time; a reply
  // lands only while its exact row, revision and path are still selected.
  const liveKey = createMemo(() => {
    const row = current();
    return row && !cleanupDialog()?.decision && !row.busy && (retainedStop()?.can_check ?? ["kept", "review"].includes(row.status))
      ? JSON.stringify([row.id, cleanup().revision, row.path]) : undefined;
  });
  const [live, setLive] = createSignal<{ key: string; state: "loading" | "ready" | "failed"; review?: Inspection["review"]; stop?: ProgramStopResult }>();
  let reading = false, disposed = false;
  const read = () => {
    const key = liveKey();
    if (!key || reading || disposed) return;
    const [id, , path] = JSON.parse(key) as [string, number, string];
    reading = true;
    setLive({ key, state: "loading" });
    const settle = (result: { state: "ready" | "failed"; review?: Inspection["review"]; stop?: ProgramStopResult }) => {
      reading = false;
      if (liveKey() === key) setLive({ key, ...result });
      else read(); // The selection moved on; read the row selected now.
    };
    (retainedStop() ? inspectStop(id) : terminationCleanupInspect(id)).then(
      (inspection) => settle(inspection.path === path
        ? { state: inspection.inspection_failed ? "failed" : "ready", review: inspection.review, stop: inspection.program_stop_result ?? undefined }
        : { state: "failed" }),
      () => settle({ state: "failed" }));
  };
  createEffect(() => {
    const key = liveKey();
    if (key && untrack(live)?.key !== key) { setLive({ key, state: "loading" }); read(); }
  });
  onCleanup(() => { disposed = true; });
  const liveState = () => { const current = live(); return current && current.key === liveKey() ? current : undefined; };
  const liveReview = () => { const current = liveState(); return current?.state === "ready" ? current.review : undefined; };
  const blockers = createMemo(() => {
    const rows = currentFolder()?.rows ?? [];
    const exact = current();
    return cleanupBlockers(rows.filter((row) => row.status === "unknown" ||
      (exact?.program_stop_check ? row.id === exact.id : !row.program_stop_check)), liveReview());
  });
  const canCheckStop = () => !!retainedStop()?.can_check && blockers().next.kind === "observe_stop" && liveState()?.state !== "loading";
  const stopMessage = () => {
    const stop = retainedStop();
    if (!stop) return undefined;
    if (stop.releasing) return tr("Waiting for Zerus to release the working folder…");
    const helper = current()?.program_retirement === "holder_unavailable" ? tr("The retained program helper is unavailable.") : undefined;
    const action = !stop.can_check || liveState()?.state === "failed"
      ? tr("Zerus cannot verify this folder on its original computer. Open Worktrees to inspect it there.")
      : stop.can_review ? tr("Choose Remove folder to check the folder and confirm removal.") : "";
    return [stopResult(liveState()?.stop, stop.has_request), helper, action].filter(Boolean).join(" ");
  };
  const blockerIndex = createMemo(() => {
    const computers = new Set(currentFolder()?.rows.map((row) => row.computer));
    const names = new Set(blockers().sessions);
    const matches = new Map<string, (typeof catalog.rows)[string][]>();
    for (const row of Object.values(catalog.rows)) if (computers.has(row.computer) && names.has(row.name)) {
      const found = matches.get(row.name) ?? []; found.push(row); matches.set(row.name, found);
    }
    return matches;
  });
  const blockerSession = (name: string) => { const matches = blockerIndex().get(name); return matches?.length === 1 ? matches[0] : undefined; };
  const openBlocker = (name: string) => { const row = blockerSession(name); if (row) { closeCleanup(); setSelectedKey(row.key); setDetailTab("activity"); setPage("sessions"); } };
  const dismissCurrent = () => {
    const folder = currentFolder(); if (!folder) return;
    const row = folder.rows.find((row) => row.status === "unknown") ?? folder.primary;
    void dismissCleanup(row.id);
  };
  const targets = createMemo(() => folders().filter((folder) => folder.status !== "unknown" && folder.primary.ready));
  const consented = () => (!cleanup().required.local_files || consents().local_files) && (!cleanup().required.discard_changes || consents().discard_changes) && (!cleanup().required.unchecked_processes || consents().unchecked_processes);
  // The backend's removal action covers every ready folder at this
  // revision. Never present a single-folder decision for a broader write.
  const decision = createMemo(() => {
    const initial = cleanupDialog()?.decision;
    if (!initial) return;
    const { id, path, branch, folder_key } = initial.row;
    if (cleanup().rows.some((r) => r.id !== id && (r.ready || r.folder_key === folder_key && r.status === "unknown"))) return;
    const row = cleanup().rows.find((r) => r.id === id);
    if (!row || row.path !== path || row.branch !== branch || row.folder_key !== folder_key || row.program_stop_check || row.can_force) return;
    // Keep the summary mounted during the fresh review. Its old counts
    // are for display only and never enable the Remove button.
    if (row.busy && ["checking", "removing"].includes(row.status) ||
        row.status === "kept" && cleanup().revision === initial.revision) return initial.row;
    if (row.ready && row.status === "ready" && row.local_files) return row;
  });
  const deciding = () => decision()?.ready && decision()?.status === "ready" && targets().length === 1;
  createEffect(() => {
    const active = cleanupDialog()?.decision;
    if (!active || decision()) return;
    const result = cleanup().rows.find((row) => row.id === active.row.id);
    if (result?.status === "removed") closeCleanup();
    else openCleanup(active.row.id);
  });
  const FileConsents = () => (
    <Show when={!retainedStop()}><div class="bc-consent">
          <Show when={targets().length && cleanup().required.local_files}><label class="check"><input type="checkbox" checked={consents().local_files} disabled={cleanup().busy} onChange={(e) => setConsents({ ...consents(), local_files: e.currentTarget.checked })} />{tr("Delete the local files outside Git too")}</label></Show>
          <Show when={targets().length && cleanup().required.discard_changes}><label class="check"><input type="checkbox" checked={consents().discard_changes} disabled={cleanup().busy} onChange={(e) => setConsents({ ...consents(), discard_changes: e.currentTarget.checked })} />{tr("Permanently discard uncommitted and untracked files")}</label></Show>
          <Show when={targets().length && cleanup().required.unchecked_processes}><label class="check" title={tr("Accept this uncertainty for this folder for five minutes. Known programs and sessions using the folder still prevent removal.")}><input type="checkbox" checked={consents().unchecked_processes} disabled={cleanup().busy} onChange={(e) => setConsents({ ...consents(), unchecked_processes: e.currentTarget.checked })} />{tr("Remove even if some running programs cannot be checked")}</label></Show>
        </div></Show>
  );
  const retirementHint = (row: CleanupRow) => !row.program_stop_check && ["expired", "source_unavailable", "holder_unavailable", "offer_unavailable"].includes(row.program_retirement ?? "") ? programReviewMessage(row.program_retirement) : undefined;
  // The mockup's one-line Result: the outcome and a short cause; the full
  // recorded reasons stay in the tooltip and the blocker groups below.
  const stopHint = (row: CleanupRow) => {
    const result = current()?.id === row.id ? liveState()?.stop : undefined;
    return result ? stopResult(result, true) : tr("The program stop is unconfirmed.");
  };
  const resultHint = (rows: CleanupRow[], row: CleanupRow) => row.program_stop_check && !rows.some((member) => member.status === "unknown") ? stopHint(row)
    : rows.some((row) => row.sessions?.length) ? tr("Other Zerus sessions use this folder")
    : rows.some((row) => row.processes?.length) ? tr("Running programs use this folder")
    : rows.flatMap((row) => [...row.reason.split("\n"), retirementHint(row) ?? ""]).map((line) => line.trim()).find(Boolean) ?? "";
  const notes = () => [...new Set(currentFolder()?.rows.map(retirementHint).filter((hint): hint is string => !!hint) ?? [])];
  const archivedCount = () => { const done = archived(); return done && done.folder === currentFolder()?.key ? done.count : undefined; };
  const summary = () => tr("%1 removed  %2 kept  %3 unknown", cleanup().removed, cleanup().kept, cleanup().unknown);
  createEffect(() => { cleanup().revision; setConsents(emptyConsents()); });
  createEffect(() => { const id = cleanupDialog()?.selected; if (id) setSelected(id); });
  onMount(() => { dialog.showModal(); queueMicrotask(() => dialog.querySelector<HTMLElement>('[autofocus], .dlg-body [role="combobox"]')?.focus()); });
  onCleanup(() => { dialog.close(); queueMicrotask(() => { if (origin?.isConnected) origin.focus(); }); });
  return <>
    <dialog ref={dialog} class="dlg su-dlg worktree-cleanup" style={{ width: "min(780px, calc(100vw - 32px))", position: "fixed", inset: "0", margin: "auto" }} aria-labelledby="cleanup-title" onCancel={closeCleanup} onClose={closeCleanup}>
      <Show when={decision()} fallback={<>
      <div class="dlg-head"><Icon name="trash" size={18} class="accent" /><h2 id="cleanup-title">{tr("Remove working folders")}</h2><span class="grow" /><button class="icon-btn" aria-label={tr("Close")} onClick={closeCleanup}><Icon name="x" size={16} /></button></div>
      <div class="dlg-body bc-body">
        <Show when={cleanup().rows.length || cleanup().kept || cleanup().unknown} fallback={<p class="muted" role="status">{tr("No working folders need review.")}</p>}>
        <h3 class="section-title">{folders().length === 1 ? tr("Review 1 selected worktree") : tr("Review %1 selected worktrees", folders().length)}</h3>
        <p class="muted">{tr("Conversations and branches are kept. Removing a working folder permanently deletes its local files.")}</p>
        <table class="su-table bc-table"><thead><tr><th>{tr("Folder / branch")}</th><th>{tr("Computer")}</th><th>{tr("Size")}</th><th>{tr("Result")}</th></tr></thead><tbody><For each={folders()}>{(folder) => { const row = folder.primary; return (
          <tr classList={{ on: currentFolder()?.key === folder.key }} onClick={() => setSelected(row.id)} title={row.path}>
            <td><div class="ell"><b>{row.label}</b></div><div class="mono dim ell">{row.branch}</div>
              <Show when={folder.rows.length > 1 && folder.rows.some((member) => member.program_stop_check)}
                fallback={<For each={folder.sources}>{(source) => <div class="hint cleanup-source">{source.name}</div>}</For>}>
                <For each={folder.rows.filter((member) => member.source)}>{(member) =>
                  <button type="button" class="btn small cleanup-source" aria-pressed={current()?.id === member.id} onClick={(event) => {
                    event.stopPropagation(); setSelected(member.id);
                  }}>{member.source!.name}</button>
                }</For>
              </Show>
            </td><td><MachineLabel alias={row.machine} class="mbadge" /></td><td class="tabular">{row.size}</td>
            <td title={[...new Set(folder.rows.flatMap((member) => [member.program_stop_check ? stopHint(member) : member.reason, retirementHint(member)]).filter(Boolean))].join("\n")}><div class="bc-result" data-outcome={folder.status}><Show when={folder.status === "checking" || folder.status === "removing"}><Icon name="loader-circle" size={12} class="su-spin" /></Show><b>{folder.status === "kept" ? tr("Kept") : labels[folder.status]}</b><Show when={folder.status !== "removed"}><span class="hint ell wtc-reason">{resultHint(folder.rows, currentFolder()?.key === folder.key ? current() ?? row : row)}</span></Show></div></td>
          </tr>
        ); }}</For></tbody></table>
        <div class="row bc-actions">
          <Show when={retainedStop()?.can_review}><button class="btn small danger" disabled={cleanup().busy || anyCleanupRestore()} onClick={() => setManual(current())}>{tr("Remove folder…")}</button></Show>
          <Show when={!retainedStop() && currentFolder()?.rows.find((row) => row.can_remove_anyway)}>{(row) => <button class="btn small danger" disabled={cleanup().busy || anyCleanupRestore()} onClick={() => setManual(row())}>{tr("Remove anyway…")}</button>}</Show>
          <button class="btn small" disabled={retainedStop() ? !canCheckStop() : cleanup().busy || anyCleanupRestore() || !current()?.can_check} onClick={() => {
            const row = current();
            if (retainedStop()) { if (canCheckStop()) read(); }
            else if (row?.can_check) void checkCleanup(row.id);
          }}>{tr("Check again")}</button>
          <For each={retainedStop() ? [] : currentFolder()?.rows.filter((row) => row.can_force)}>{(row) => <button class="btn small danger" disabled={cleanup().busy || anyCleanupRestore()} onClick={() => setForce(row)} title={row.source?.name ?? row.label}>{tr("Force stop…")}<Show when={(currentFolder()?.rows.filter((member) => member.can_force).length ?? 0) > 1}>{" "}<span class="ell bc-name">{row.source?.name ?? row.label}</span></Show></button>}</For>
          <button class="btn small" disabled={!current() || cleanup().busy || anyCleanupRestore()} onClick={() => setInspect(current())}>{tr("View files and commits…")}</button>
          <For each={currentFolder()?.rows.filter((row) => row.restore)}>{(row) => <button class="btn small primary" disabled={cleanup().busy || cleanupRestoring(row.restore!)} onClick={() => void restoreCleanupRow(row)} title={row.source?.name ?? row.label}><Icon name="play" size={13} />{tr("Restore session")}<Show when={(currentFolder()?.rows.filter((member) => member.restore).length ?? 0) > 1}>{" "}<span class="ell bc-name">{row.source?.name ?? row.label}</span></Show></button>}</For>
          <Show when={currentFolder()?.rows.every((row) => row.can_dismiss && !row.busy && !row.can_force)}><button class="btn small" disabled={anyCleanupRestore()} onClick={dismissCurrent}>{tr("Dismiss")}</button></Show>
          <button class="btn small" classList={{ on: details() }} aria-pressed={details()} onClick={() => setDetails(!details())}>{tr("Details")}</button><span class="grow" />
        </div>
        <Show when={current() && !current()!.busy && !["removed", "checking", "removing", "stopping"].includes(currentFolder()?.status ?? "removed")}>
          <CleanupBlockersPanel blockers={blockers()} live={liveState()?.state} stopMessage={stopMessage()} session={blockerSession} open={openBlocker} archive={(names) => setArchiving(names)} viewFiles={() => setInspect(current())}
            notes={notes()} archived={archivedCount()} disabled={cleanup().busy || anyCleanupRestore()} />
        </Show>
        <Show when={details()}><For each={currentFolder()?.rows}>{(row) => <pre class="bc-details mono">{row.details}</pre>}</For></Show>
        <FileConsents />
        <Show when={cleanup().cleaning ?? cleanup().busy}><progress aria-label={tr("Removing working folders")} /></Show>
        </Show>
      </div>
      <div class="dlg-foot">
        <span class="bc-summary tabular" role="status">{summary()}<Show when={cleanup().unknown}><span class="warn bc-note">{tr("An unknown result will not be retried.")}</span></Show></span>
        <span class="grow" />
        <Show when={cleanup().can_clear}><button type="button" class="btn" disabled={anyCleanupRestore()} title={tr("Folders and archives are kept. Unfinished program stops and unknown outcomes stay in review.")} onClick={() => void clearCleanupResults()}>{tr("Clear settled results")}</button></Show>
        <Show when={!retainedStop() && targets().length}><button type="button" class="btn solid-danger" disabled={cleanup().busy || anyCleanupRestore() || !consented()} onClick={() => void removeCleanup(consents())}>{tr("Remove %1 folders", targets().length)}</button></Show>
        <button type="button" class="btn primary" autofocus onClick={closeCleanup}>{tr("Close")}</button>
      </div>
      </>}>{(row) => <>
        <div class="dlg-head"><Icon name="folder" size={18} /><h2 id="cleanup-title">{tr("Keep this working folder?")}</h2></div>
        <div class="dlg-body bc-body">
          <div class="dlg-detail"><MachineLabel alias={row().machine} /> <span class="mono">{row().path}</span></div>
          <p>{tr("The session is archived. The branch %1 will be kept.", row().branch)}</p>
          <p class="tabular">{tr("Changed: %1, untracked: %2, local files or folders outside Git: %3",
            row().local_files!.changed, row().local_files!.untracked, row().local_files!.ignored)}</p>
          <button type="button" class="btn small" disabled={!deciding()} onClick={() => setInspect(row())}>{tr("Inspect files and commits…")}</button>
          <Show when={deciding()} fallback={<p role="status" class="hint"><Icon name="loader-circle" size={12} class="su-spin" /> {cleanup().rows.some((r) => r.id === row().id && r.status === "removing") ? tr("Removing working folder…") : tr("Checking working folder…")}</p>}>
            <FileConsents />
          </Show>
        </div>
        <div class="dlg-foot">
          <button type="button" class="btn solid-danger" disabled={!deciding() || cleanup().busy || anyCleanupRestore() || !consented()}
            onClick={() => void removeCleanup(consents())}>{tr("Remove folder")}</button>
          <span class="grow" />
          <button type="button" class="btn primary" autofocus disabled={!deciding() || cleanup().busy} onClick={() => {
            const id = row().id;
            closeCleanup();
            void dismissCleanup(id);
          }}>{tr("Keep folder")}</button>
        </div>
      </>}</Show>
    </dialog>
    <Show when={inspect()}>{(row) => <CleanupInspection row={row()} close={() => setInspect(undefined)} />}</Show>
    <Show when={manual()}>{(row) => <RemoveAnywayDialog id={row().id} close={() => setManual(undefined)} />}</Show>
    <Show when={force()}>{(row) => <ForceStopDialog id={row().id} label={row().label} close={() => setForce(undefined)} />}</Show>
    <Show when={archiving()}>{(names) => <ArchiveSessionsDialog names={names()} session={blockerSession} close={() => setArchiving(undefined)}
      archived={(count) => { const folder = currentFolder()?.key; if (folder) setArchived({ folder, count }); }} />}</Show>
  </>;
}

/** Inspection reports names, including sessions no longer in the catalog.
 * Keep those names visible. Only an unambiguous local match can be opened. */
function RelatedSessions(props: { computer: string; names: string[]; close: () => void }) {
  const [selected, setSelected] = createSignal<Session>();
  const related = createMemo(() => {
    const names = new Set(props.names.filter(name => typeof name === "string"));
    const matches = new Map<string, Session | null>();
    for (const row of Object.values(catalog.rows)) {
      if (row.computer === props.computer && names.has(row.name) && !row.archiveId && row.state !== "archived")
        matches.set(row.name, matches.has(row.name) ? null : row);
    }
    const rows: Session[] = [], missing: string[] = [];
    for (const name of names) {
      const row = matches.get(name);
      if (row) rows.push(row);
      else missing.push(name);
    }
    return { rows, missing };
  });
  const open = (row?: Session) => {
    if (!row || !related().rows.includes(row)) return;
    props.close();
    closeCleanup();
    setSelectedKey(row.key);
    setDetailTab("activity");
    setPage("sessions");
  };
  return <>
    <Show when={related().rows.length} fallback={
      <Show when={!related().missing.length}><div class="ip-state">{tr("No related sessions.")}</div></Show>
    }>
      <SessionPicker sessions={related().rows} label={tr("Related sessions")} placeholder={tr("Find a session")}
        onSelection={row => setSelected(row)} onOpen={open} />
      <button class="btn small" disabled={!selected()} onClick={() => open(selected())}>{tr("Open session")}</button>
    </Show>
    <For each={related().missing}>{name => <span class="dim ell" title={name}>{name} ({tr("Unavailable")})</span>}</For>
  </>;
}

/** The mockup's read-only setup-inspect surface; the CLI bounds every page. */
export type InspectionRow = Pick<CleanupRow, "id" | "path" | "label" | "computer" | "machine" | "branch" | "reason" | "details">;
export function CleanupInspection(props: { row: InspectionRow; close: () => void; panel?: boolean; enabled?: boolean; read?: (id: string, file?: string, offset?: number) => Promise<Inspection> }) {
  let dialog!: HTMLDialogElement;
  const origin = document.activeElement;
  const [tab, setTab] = createSignal<"changes" | "commits" | "local" | "sessions">("changes");
  const [details, setDetails] = createSignal(false);
  const [mode, setMode] = createSignal("uncommitted");
  const [selectedFile, setSelectedFile] = createSignal(0);
  const [local, setLocal] = createSignal({ file: ".", offset: 0 });
  const [readAt, setReadAt] = createSignal<string>();
  const read = async (id: string, file = "", offset = 0) => {
    const result = await (props.read ? props.read(id, file, offset) : terminationCleanupInspect(id, file, offset));
    if (!file && props.row.id === id) setReadAt(new Date().toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", hour12: false }));
    return result;
  };
  const [data, { refetch }] = createResource(() => props.enabled === false ? undefined : props.row.id, (id) => read(id));
  const [file] = createResource(() => tab() === "local" && !data.loading && !data.error ? { id: props.row.id, ...local() } : undefined, (page) => read(page.id, page.file, page.offset));
  const text = () => mode() === "base" ? data()?.comparison : data()?.changes;
  const body = <section class="su-insp" aria-label={tr("Worktree details")}>
      <header class="ip-head"><h3 class="ell" title={props.row.path}>{props.row.label}</h3><button class="btn small" classList={{ on: details() }} aria-pressed={details()} onClick={() => setDetails(!details())}>{tr("Details")}</button><button class="icon-btn small" aria-label={tr("Read files and commits")} disabled={data.loading} onClick={() => void refetch()}><Icon name="refresh-cw" size={13} /></button></header>
      <p class="ip-brief parts"><span class="mono">{props.row.branch}</span><span>{props.row.reason}</span></p>
      <Show when={details()}><pre class="ip-summary mono">{props.row.details}</pre></Show>
      <div class="tabs ip-tabs" role="tablist"><For each={["changes", "commits", "local", "sessions"] as const}>{(name) => <button class="tab" role="tab" classList={{ on: tab() === name }} aria-selected={tab() === name} onClick={() => setTab(name)}>{name[0].toUpperCase() + name.slice(1)}</button>}</For></div>
      <div class="ip-body"><Show when={props.enabled !== false && !data.loading} fallback={<div class="ip-state">{tr("Loading…")}</div>}><Show when={!data.error} fallback={<div class="ip-state">{String(data.error)}</div>}>
        <Show when={tab() === "changes"}><Dropdown class="field" aria-label={tr("Changes mode")} value={mode()} onChange={(value) => setMode(value)} options={[{ value: "uncommitted", label: tr("Uncommitted changes") }, { value: "base", label: tr("Compare files with base") }]} /><div class="ip-state">{data()?.files?.length ? `${data()?.files?.length} changed files${data()?.files_partial ? " (partial)" : ""}` : tr("No changed files.")}</div><table class="su-table ip-files"><thead><tr><th>{tr("Changed file")}</th><th>{tr("State")}</th></tr></thead><tbody><For each={data()?.files}>{(f, index) => <tr classList={{ on: selectedFile() === index() }} onClick={() => setSelectedFile(index())} onDblClick={() => { setLocal({ file: f.path, offset: 0 }); setTab("local"); }}><td class="mono ell">{f.path}</td><td class="mono">{f.status}</td></tr>}</For></tbody></table><pre class="ip-diff mono">{text()?.text ?? text()?.error ?? ""}</pre></Show>
        <Show when={tab() === "commits"}><pre class="ip-diff mono grow">{data()?.commits?.text ?? data()?.commits?.error ?? tr("No additional commits.")}</pre></Show>
        <Show when={tab() === "local"}><div class="notice warn"><Icon name="triangle-alert" size={14} /><span>{tr("Outside Git. Removing this folder deletes these files too.")}</span></div><div class="row"><button class="btn small" onClick={() => setLocal({ file: ".", offset: 0 })}>{tr("Browse all files")}</button><button class="btn small" disabled={file.loading || file()?.file?.next_offset === undefined} onClick={() => setLocal({ ...local(), offset: file()?.file?.next_offset ?? 0 })}>{tr("Next")}</button></div><Show when={!file.loading} fallback={<div class="ip-state">{tr("Loading…")}</div>}><Show when={!file.error} fallback={<div class="ip-state">{String(file.error)}</div>}><table class="su-table ip-files"><thead><tr><th>{tr("Local file / folder")}</th><th>{tr("Size")}</th></tr></thead><tbody><For each={file()?.file?.entries}>{(f) => <tr onDblClick={() => { if (!f.symlink) setLocal({ file: f.path, offset: 0 }); }}><td class="mono ell">{f.path}{f.directory ? "/" : ""}</td><td>—</td></tr>}</For></tbody></table><Show when={file()?.file?.text !== undefined || file()?.file?.binary}><pre class="ip-diff mono">{file()?.file?.binary ? tr("Binary file; text preview is unavailable.") : file()?.file?.text}{file()?.file?.truncated ? "\nPreview is truncated." : ""}</pre></Show></Show></Show></Show>
        <Show when={tab() === "sessions"}>
          <RelatedSessions computer={props.row.computer} names={data()?.review?.sessions ?? []} close={props.close} />
        </Show>
      </Show></Show></div><div class="ip-status hint parts"><Show when={readAt()}>{(time) => <span>{tr("Updated %1", time())}</span>}</Show><span>{props.row.machine}</span><span>{tr("Local Git refs")}</span></div>
    </section>;
  if (props.panel) return body;
  onMount(() => { dialog.showModal(); queueMicrotask(() => dialog.querySelector<HTMLElement>('[autofocus], .dlg-body [role="combobox"]')?.focus()); });
  onCleanup(() => { dialog.close(); if (origin instanceof HTMLElement && origin.isConnected) origin.focus(); });
  return <dialog ref={dialog} class="dlg su-dlg worktree-inspection" style={{ width: "min(900px, calc(100vw - 48px))", height: "min(680px, calc(100vh - 48px))", position: "fixed", inset: "0", margin: "auto" }} aria-labelledby="cleanup-inspect-title" onCancel={props.close} onClose={props.close}>
    <div class="dlg-head"><Icon name="eye" size={18} class="accent" /><h2 id="cleanup-inspect-title">{tr("Inspect working folder")}</h2><span class="grow" /><button class="icon-btn" aria-label={tr("Close")} onClick={props.close}><Icon name="x" size={16} /></button></div>
    <div class="dlg-body">{body}</div>
  </dialog>;
}
