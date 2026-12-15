import { Show, createSignal, onMount, onCleanup } from "solid-js";
import { terminationCleanupManualOffer, terminationCleanupManualConfirm, terminationCleanupManualCancel } from "../../bridge";
import { applyCleanup, emptyConsents, type ManualCleanupView } from "../../store/terminationCleanup";
import { FileSummary } from "./RemovalFiles";
import { TerminationPrograms } from "./TerminationPrograms";
import { tr } from "../../i18n";

/** Each read obtains a new single-use native confirmation. No paths or
 * previous consents travel from the preview or a prior review. */
export function RemoveAnywayDialog(props: { id: string; close: () => void }) {
  let dialog!: HTMLDialogElement;
  const id = props.id;
  const [offer, setOffer] = createSignal<ManualCleanupView>();
  const [consents, setConsents] = createSignal(emptyConsents());
  const [sending, setSending] = createSignal(false);
  const [error, setError] = createSignal("");
  const [expired, setExpired] = createSignal(false);
  let consumed = false, closed = false, reading = false, deadline = Infinity;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const cancel = () => { if (!sending()) props.close(); };
  const expire = () => { if (!consumed && performance.now() >= deadline) setExpired(true); };
  const release = async (v: ManualCleanupView) => { try { await terminationCleanupManualCancel(v.confirmation); } catch { /* No confirmation is issued. */ } };
  const check = async () => {
    if (closed || reading || consumed) return;
    reading = true;
    const previous = offer();
    clearTimeout(timer);
    deadline = Infinity;
    setConsents(emptyConsents());
    setError("");
    setOffer(undefined);
    setExpired(false);
    try {
      if (previous) await release(previous);
      if (closed) return;
      const start = performance.now();
      const next = await terminationCleanupManualOffer(id);
      if (closed) { await release(next); return; }
      if (next.ready) {
        deadline = start + 300_000;
        expire();
        timer = setTimeout(expire, Math.max(0, Math.ceil(deadline - performance.now())));
      }
      setOffer(next);
    } catch (e) { if (!closed) setError(String(e)); }
    finally { reading = false; }
  };
  const allowed = () => {
    const v = offer(), c = consents();
    return v?.ready && !expired() && !sending() && !error() && (!v.required.local_files || c.local_files)
      && (!v.required.discard_changes || c.discard_changes) && (!v.required.unchecked_processes || c.unchecked_processes);
  };
  const confirm = async () => {
    expire();
    const v = offer();
    if (!v || !allowed() || consumed || closed) return;
    consumed = true;
    setSending(true);
    try { applyCleanup(await terminationCleanupManualConfirm(id, v.confirmation, consents())); props.close(); }
    catch (e) { setError(String(e)); }
    finally { setSending(false); }
  };
  onMount(() => {
    dialog.showModal();
    dialog.querySelector<HTMLButtonElement>("[data-initial]")?.focus();
    window.addEventListener("focus", expire);
    document.addEventListener("visibilitychange", expire);
    void check();
  });
  onCleanup(() => {
    closed = true;
    clearTimeout(timer);
    window.removeEventListener("focus", expire);
    document.removeEventListener("visibilitychange", expire);
    dialog.close();
    const v = offer();
    if (v && !consumed) void release(v);
  });
  return <dialog ref={dialog} class="dlg su-dlg manual-removal" aria-labelledby="manual-remove-title" onCancel={(event) => { event.preventDefault(); cancel(); }}>
    <div class="dlg-head"><h2 id="manual-remove-title">{offer()?.launch_owned === false ? tr("Remove this working folder anyway?") : tr("Remove this working folder?")}</h2></div>
    <div class="dlg-body">
      <Show when={!offer() && !error()}><p role="status">{tr("Checking the folder…")}</p></Show>
      <Show when={offer()} keyed>{v => <>
        <p class="mono cleanup-source" dir="auto">{v.path}</p>
        <div class="manual-facts">
          <span>{tr("Computer: %1", v.computer)}</span>
          <span>{v.branch && v.branch !== "—" ? tr("Branch kept: %1", v.branch) : tr("Detached HEAD")}</span>
          <span>{tr("Size: %1", v.size)}</span>
        </div>
        <p class="warn">{v.launch_owned
          ? tr("Removing this folder permanently deletes its local files. The branch and conversation are kept.")
          : tr("Local files will be deleted permanently. The conversation stays in Archive. You may need to recreate the folder before restoring it.")}</p>
        <FileSummary data={v} id={id} path={v.path} />
        <TerminationPrograms programs={v.processes} blockers={{count: Math.max(v.process_count || 0, v.processes.length), sessions: v.sessions}} />
        <Show when={v.reason}><details open={!v.ready && !v.process_count && !v.sessions.length}><summary>{tr("Details")}</summary><p style={{"white-space": "pre-wrap"}}>{v.reason}</p></details></Show>
        <Show when={!v.ready && (v.sessions.length || v.process_count || v.processes.length)}><p class="warn">{tr("Stop the listed programs and sessions first, then review this folder again. No folder will be removed from this review.")}</p></Show>
        <Show when={v.ready && !expired()}>
          <Show when={v.required.local_files}><label class="check"><input type="checkbox" disabled={sending() || consumed} checked={consents().local_files} onChange={(e) => setConsents({...consents(), local_files: e.currentTarget.checked})} />{tr("Delete the reviewed local files outside Git too")}</label></Show>
          <Show when={v.required.discard_changes}><label class="check"><input type="checkbox" disabled={sending() || consumed} checked={consents().discard_changes} onChange={(e) => setConsents({...consents(), discard_changes: e.currentTarget.checked})} />{tr("Permanently discard uncommitted and untracked files")}</label></Show>
          <Show when={v.required.unchecked_processes}><label class="check"><input type="checkbox" disabled={sending() || consumed} checked={consents().unchecked_processes} onChange={(e) => setConsents({...consents(), unchecked_processes: e.currentTarget.checked})} />{tr("I checked this folder is not in use; accept hidden program paths for five minutes")}</label></Show>
        </Show>
      </>}</Show>
      <Show when={expired()}><p role="status">{tr("This review expired. Check the folder again.")}</p></Show>
      <Show when={error()}><p role="alert">{error()} <Show when={consumed}>{tr("Close and review the recorded outcome. This confirmation will not be replayed.")}</Show></p></Show>
    </div>
    <div class="dlg-foot">
      <button class="btn" disabled={sending() || consumed || !offer() && !error()} onClick={() => void check()}>{tr("Check again")}</button>
      <span class="grow" />
      <button class="btn" data-initial disabled={sending()} onClick={cancel}>{tr("Cancel")}</button>
      <button class="btn solid-danger" disabled={!allowed()} onClick={() => void confirm()}>{tr("Remove working folder")}</button>
    </div>
  </dialog>;
}
