import { For, Show, createSignal, onCleanup, onMount } from "solid-js";
import { tr } from "../../i18n";
import { TextInput } from "../lib/TextField";
import { projectTools, projectToolsError, type PairingRequest } from "./project-tools";
import "../styles/project-tools.css";

export default function ProjectToolsPairingDialog(props: { project: string; origin: HTMLElement; close(): void }) {
  const [requests, setRequests] = createSignal<PairingRequest[]>();
  const [selected, setSelected] = createSignal<string>();
  const [code, setCode] = createSignal("");
  const [error, setError] = createSignal("");
  const [busy, setBusy] = createSignal(false);
  const choice = () => requests()?.find((request) => request.attempt === selected());
  let dialog!: HTMLDialogElement;
  let disposed = false;

  const work = async (action?: { operation: "approve" | "cancel"; attempt: string; code?: string }) => {
    if (busy()) return;
    setBusy(true);
    setError("");
    try {
      if (action) await projectTools.enrollment(props.project, action);
      const reply = await projectTools.enrollment<{ requests: PairingRequest[] }>(props.project, { operation: "list" });
      if (disposed) return;
      setRequests(reply.requests);
      if (action?.operation === "cancel") setSelected(undefined);
    } catch (failure) {
      if (!disposed) setError(projectToolsError(failure).message);
    } finally {
      if (!disposed) { setCode(""); setBusy(false); }
    }
  };
  const close = () => { if (!busy()) props.close(); };
  onMount(() => { dialog.showModal(); void work(); });
  onCleanup(() => {
    disposed = true;
    dialog.close();
    queueMicrotask(() => props.origin.isConnected && props.origin.focus());
  });

  return <dialog ref={dialog} class="dlg su-dlg project-tools" aria-labelledby="project-tools-pairing-title"
    onCancel={(event) => { event.preventDefault(); close(); }}>
    <div class="dlg-head"><h2 id="project-tools-pairing-title">{tr("Incoming Project tools pairings")}</h2></div>
    <div class="dlg-body project-tools-body">
      <Show when={error()}><p role="alert" class="danger">{error()}</p></Show>
      <Show when={requests()?.length}><ul class="project-tools-list">
        <For each={requests()}>{(request) => <li>
          <div class="grow"><strong>{request.project}</strong><span class="mono">{request.checkout}</span></div>
          <button class="btn small" disabled={busy()} onClick={() => { setSelected(request.attempt); setCode(""); }}>
            {tr("Review pairing")}
          </button>
        </li>}</For>
      </ul></Show>
      <Show when={requests()?.length === 0}><p>{tr("There are no pairing requests for this project.")}</p></Show>
      <Show when={choice()} keyed>{(request) => <section aria-label={tr("Pairing scope")}>
        <dl class="project-tools-scope">
          <dt>{tr("Project")}</dt><dd>{request.project}</dd>
          <dt>{tr("Project computer ID")}</dt><dd class="mono">{request.executor}</dd>
          <dt>{tr("Checkout")}</dt><dd class="mono">{request.checkout}</dd>
        </dl>
        <Show when={!request.approved} fallback={<p role="status">{tr("Approved. Select Check pairing on the project computer.")}</p>}>
          <label>{tr("Verification code from the project desktop")}
            <TextInput class="field mono" type="password" autocomplete="off" maxLength={32} disabled={busy()}
              value={code()} onInput={(event) => setCode(event.currentTarget.value)} />
          </label>
          <button class="btn primary" disabled={busy() || !/^[a-f0-9]{32}$/u.test(code().trim())}
            onClick={() => void work({ operation: "approve", attempt: request.attempt, code: code().trim() })}>{tr("Approve pairing")}</button>
        </Show>
        <button class="btn small" disabled={busy()}
          onClick={() => void work({ operation: "cancel", attempt: request.attempt })}>{tr("Cancel pairing request")}</button>
      </section>}</Show>
    </div>
    <div class="dlg-foot">
      <button class="btn" disabled={busy()} onClick={() => void work()}>{tr("Refresh")}</button>
      <button class="btn" disabled={busy()} onClick={close}>{tr("Close")}</button>
    </div>
  </dialog>;
}
