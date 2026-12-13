import { TextInput } from "../lib/TextField";
import { Dropdown } from "../lib/Dropdown";
import { Show, createMemo, createSignal, onMount, onCleanup } from "solid-js";
import { Icon } from "../lib/icons";
import type { UsageKeyPrompt } from "../../store/accountUsageKeys";
import type { UsageKeyValues } from "../../bridge";
import { tr } from "../../i18n";

interface Props {
  prompt: UsageKeyPrompt;
  busy: boolean;
  applied(): boolean;
  targets?: readonly { key: string; name: string; machine: string }[];
  changeTarget?(key: string, handle: string): Promise<void>;
  close(handle: string): void;
  confirm(values: UsageKeyValues, handle: string): void;
}

/** One admitted plan on one computer. Only Add can request a different target.
 * Keep the key form's rows aligned with AccountSetupDialog's API-key variant. */
export default function AccountUsageKeyDialog(props: Props) {
  const view = () => props.prompt;
  const { action, origin } = view(), remove = action === "remove";
  const [name, setName] = createSignal(view().label), [key, setKey] = createSignal("");
  const [account, setAccount] = createSignal("");
  const [switching, setSwitching] = createSignal<string>();
  const saving = () => props.busy && !switching();
  const accounts = () => action === "add" ? view().accounts ?? [] : [];
  const canSave = () => account() ? accounts().some(a => a.id === account() && !a.saved) : !!key().trim();
  const plan = () => tr("%1 on %2", view().name || view().id, view().machine);
  const plans = createMemo(() => {
    if (action !== "add" || !props.changeTarget) return [];
    // A background catalog refresh must never relabel or replace the active handle.
    const options = new Map((props.targets ?? []).map(t => [t.key, tr("%1 on %2", t.name, t.machine)]));
    options.set(view().subscription, plan());
    return [...options].map(([value, label]) => ({ value, label }));
  });
  const sources = createMemo(() => [
    { value: "", label: tr("Paste a key") },
    ...accounts().map((a, i) => ({
      value: a.id, disabled: a.saved,
      heading: i === 0 ? tr("From an account") : undefined,
      label: a.saved ? tr("%1 (already saved)", a.label) : a.label,
    })),
  ]);
  let dialog!: HTMLDialogElement, keyInput: HTMLInputElement | undefined;
  let disposed = false;
  onMount(() => {
    dialog.showModal();
    queueMicrotask(() => dialog.querySelector<HTMLElement>("[data-initial]")?.focus());
  });
  const forgetKey = () => { if (keyInput) keyInput.value = ""; setKey(""); };
  const changeSource = (id: string) => {
    const pick = accounts().find(a => a.id === id && !a.saved);
    if (id && !pick) return;
    forgetKey();
    setAccount(pick?.id ?? "");
    setName(pick?.label ?? "");
  };
  const changePlan = async (target: string) => {
    if (props.busy || !props.changeTarget || !plans().some(p => p.value === target)) return;
    changeSource("");
    setSwitching(target);
    try {
      await props.changeTarget(target, view().handle);
    } finally {
      setSwitching(undefined);
      if (dialog.open && !dialog.contains(document.activeElement)) {
        dialog.querySelector<HTMLElement>("#ak-plan, [data-initial]")?.focus({ preventScroll: true });
      }
    }
  };
  onCleanup(() => {
    disposed = true;
    forgetKey();
    dialog.close();
    const applied = props.applied();
    if (remove && applied) {
      document.querySelector<HTMLElement>("[data-usage-key-add]")?.focus();
      return;
    }
    const row = document.querySelector<HTMLElement>(".acct-sub-row[aria-current='true']");
    const button = origin.isConnected ? origin : undefined;
    const target = action === "add" && applied ? row ?? button : button ?? row;
    (target ?? document.querySelector<HTMLElement>("[data-usage-key-add]"))?.focus();
  });
  const submit = (event: Event) => {
    event.preventDefault();
    if (props.busy || switching()) return;
    // A removal has nothing to submit. Only its Remove key button removes.
    if (remove) { props.close(view().handle); return; }
    if (!canSave()) return;
    props.confirm(account() ? { label: name().trim(), account: account() }
      : { label: name().trim(), api_key: key().trim() }, view().handle);
    forgetKey();
  };
  return <dialog ref={dialog} class="dlg acct-key-dialog" aria-labelledby="accounts-usage-key-title"
    onCancel={(event) => { event.preventDefault(); if (!saving()) props.close(view().handle); }} onClose={() => { if (!disposed) props.close(view().handle); }}>
    <form onSubmit={submit}>
      <div class="dlg-head"><Icon name={remove ? "triangle-alert" : "key-round"} size={18} class="accent" />
        <h2 id="accounts-usage-key-title">{remove ? tr("Remove subscription key")
          : action === "add" ? tr("Add subscription key") : tr("Replace subscription key")}</h2><span class="grow" />
        <button type="button" class="icon-btn" aria-label={tr("Close")} disabled={saving()} onClick={() => props.close(view().handle)}><Icon name="x" size={16} /></button>
      </div>
      <div class="dlg-body"><Show when={remove} fallback={<>
        <p>{tr("Zerus saves the key on the selected computer to check limits. Agents never receive it.")}</p>
        <div class="form-row">
          <Show when={plans().length > 1} fallback={<><label>{tr("Plan")}</label><span class="acct-key-plan">{plan()}</span></>}>
            <label for="ak-plan">{tr("Plan")}</label>
            <Dropdown id="ak-plan" aria-label={tr("Plan")} disabled={props.busy} value={switching() ?? view().subscription}
              options={plans()} onChange={changePlan} />
          </Show>
        </div>
        <Show when={accounts().length > 0}>
          <div class="form-row"><label for="ak-source">{tr("Key source")}</label>
            <Dropdown id="ak-source" aria-label={tr("Key source")} data-initial disabled={props.busy}
              value={account()} options={sources()} onChange={changeSource} />
          </div>
          <Show when={account()}><p class="muted">{tr("Zerus saves a separate copy. Changes to the account will not update this key.")}</p></Show>
        </Show>
        <div class="form-row"><label for="ak-name">{tr("Name (optional)")}</label>
          <TextInput id="ak-name" class="field" maxLength={160} disabled={props.busy} value={name()} onInput={(event) => setName(event.currentTarget.value)} /></div>
        <Show when={!account()}><div class="form-row"><label for="ak-key">{tr("API key")}</label>
          <TextInput ref={keyInput} data-initial id="ak-key" class="field" type="password" maxLength={4096} autocomplete="off" disabled={props.busy} value={key()} onInput={(event) => setKey(event.currentTarget.value)} /></div></Show>
      </>}>
        <div class="confirm-body">
          <p><b>{tr("Remove the saved key from %1?", view().machine)}</b></p>
          <p class="acct-key-plan">{view().name || view().id}<Show when={view().label && view().label !== view().name}> ({view().label})</Show></p>
          <Show when={(view().key_count ?? 0) > 1} fallback={
            <p class="muted">{tr("Sessions using this saved key will stop showing plan limits. Other tools keep their own keys.")}</p>}>
            <p class="muted">{tr("Other keys and accounts will stay unchanged.")}</p>
            <Show when={view().opencode}><p class="muted">{view().key_count === 2
              ? tr("The remaining key becomes the default for OpenCode limits.")
              : tr("Choose another key to show limits in OpenCode sessions.")}</p></Show>
          </Show>
        </div>
      </Show></div>
      <div class="dlg-foot"><span class="spacer" />
        <Show when={remove} fallback={<>
          <button type="button" class="btn" disabled={saving()} onClick={() => props.close(view().handle)}>{tr("Cancel")}</button>
          <button type="submit" class="btn primary" disabled={!canSave() || props.busy}>{switching() ? tr("Loading accounts…") : props.busy ? tr("Saving on %1…", view().machine) : tr("Save on %1", view().machine)}</button>
        </>}>
          <button type="button" class="btn solid-danger" disabled={props.busy} onClick={() => props.confirm({}, view().handle)}>{tr("Remove key")}</button>
          <button type="button" class="btn primary" data-initial autofocus disabled={saving()} onClick={() => props.close(view().handle)}>{tr("Cancel")}</button>
        </Show>
      </div>
    </form>
  </dialog>;
}
