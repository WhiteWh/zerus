import { createSignal, onCleanup, onMount, Show } from "solid-js";
import { tr } from "../../i18n";
import { TextInput } from "../lib/TextField";
import { accountHint, maxName, saveAlias } from "./profileLabels";
import type { Label } from "./report";

export function ProfileNameDialog(p: {
  label: Label;
  alias?: string;
  close: () => void;
  saved: (aliases: Record<string, string>) => void;
}) {
  let dialog!: HTMLDialogElement;
  let input!: HTMLInputElement;
  const [failed, setFailed] = createSignal(false);
  const original = () => p.label.original || p.label.name;
  onMount(() => {
    dialog.showModal();
    input.focus();
    input.select();
  });
  onCleanup(() => dialog.close());
  function save(value: string) {
    const next = saveAlias(p.label.id, value);
    if (!next) return setFailed(true);
    p.saved(next);
    p.close();
  }
  return (
    <dialog class="dlg tu-profile-dialog" ref={dialog} aria-labelledby="tu-profile-title"
      onCancel={(e) => { e.preventDefault(); p.close(); }}>
      <form onSubmit={(e) => { e.preventDefault(); save(input.value); }}>
        <div class="dlg-head"><h2 id="tu-profile-title">{tr("Display name in Analytics")}</h2></div>
        <div class="dlg-body">
          <div class="ell" title={accountHint(p.label)}>{original()}</div>
          <TextInput class="field" ref={input} aria-label={tr("Display name in Analytics")}
            placeholder={original()} value={p.alias || ""} maxLength={maxName} />
          <small>{tr("Only in Analytics on this computer. The account name stays the same.")}</small>
          <Show when={failed()}><p role="alert">{tr("Could not save the display name.")}</p></Show>
        </div>
        <div class="dlg-foot">
          <Show when={p.alias}><button type="button" class="btn" onClick={() => save("")}>{tr("Reset")}</button></Show>
          <span class="spacer" />
          <button type="button" class="btn" onClick={p.close}>{tr("Cancel")}</button>
          <button type="submit" class="btn primary">{tr("Save")}</button>
        </div>
      </form>
    </dialog>
  );
}
