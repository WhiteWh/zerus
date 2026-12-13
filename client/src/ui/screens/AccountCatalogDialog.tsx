import { TextInput } from "../lib/TextField";
import { Show, createSignal, onMount, onCleanup } from "solid-js";
import { Icon } from "../lib/icons";
import type { AccountPrompt } from "../../store/accountManagement";
import { tr } from "../../i18n";

/** Mockup SettingsDialogs RenameDialog and accounts-remove Confirm. */
export default function AccountCatalogDialog(props: { prompt: AccountPrompt; close(handle: string): void; confirm(label: string, handle: string): void }) {
  const view = props.prompt, rename = view.kind === "rename";
  const [label, setLabel] = createSignal(view.label);
  let dialog!: HTMLDialogElement;
  onMount(() => {
    dialog.showModal();
    queueMicrotask(() => { const first=dialog.querySelector<HTMLElement>("[data-initial]");first?.focus();if(first instanceof HTMLInputElement)first.select(); });
  });
  onCleanup(() => { dialog.close(); if(view.origin.isConnected)view.origin.focus(); });
  const confirm=() => { if(!rename || (label().trim() && label().trim() !== view.label))props.confirm(label().trim(),view.handle); };
  const submit=(event: Event) => { event.preventDefault(); if(rename)confirm();else props.close(view.handle); };
  return <dialog ref={dialog} class="dlg" aria-labelledby="account-catalog-title" style={{width:rename ? "420px" : "460px"}}
    onCancel={(event)=>{event.preventDefault();props.close(view.handle);}} onClose={()=>props.close(view.handle)}>
    <form onSubmit={submit}>
      <div class="dlg-head"><Icon name={rename ? "pencil" : "triangle-alert"} size={18} class={rename ? "accent" : "danger"} />
        <h2 id="account-catalog-title">{rename ? tr("Rename account") : tr("Remove account from Zerus")}</h2><span class="grow" />
        <button type="button" class="icon-btn" aria-label={tr("Close")} onClick={()=>props.close(view.handle)}><Icon name="x" size={16}/></button>
      </div>
      <div class="dlg-body">
        <Show when={rename} fallback={<div class="confirm-body">
          <p class="acct-confirm-name"><b>{tr("Remove “%1” from %2?", view.label, [view.machine, view.profileTag].filter(Boolean).join(" "))}</b></p>
          <p>{tr("This profile will disappear from Accounts and New session on every desktop connected to %1.", view.machine)}</p>
          <p class="muted">{view.provider === "opencode"
            ? tr("OpenCode configuration, provider credentials and existing sessions will stay on %1.", view.machine)
            : tr("Saved sign-in details, existing sessions and profiles on other machines will stay intact.")}</p>
          <p class="muted">{tr("You can restore this profile with Add account.")}</p>
        </div>}>
          <div class="form-row"><label for="rn-name">{tr("Account name")}</label><TextInput id="rn-name" class="field" data-initial maxlength={160} value={label()} onInput={event=>setLabel(event.currentTarget.value)}/></div>
        </Show>
      </div>
      <div class="dlg-foot"><span class="spacer" />
        <Show when={rename} fallback={<>
          <button type="button" class="btn" data-initial autofocus onClick={()=>props.close(view.handle)}>{tr("Cancel")}</button>
          <button type="button" class="btn solid-danger" onClick={confirm}>{tr("Remove from %1", view.machine)}</button>
        </>}>
          <button type="button" class="btn" onClick={()=>props.close(view.handle)}>{tr("Cancel")}</button>
          <button type="submit" class="btn primary" disabled={!label().trim() || label().trim() === view.label}>{tr("Save")}</button>
        </Show>
      </div>
    </form>
  </dialog>;
}
