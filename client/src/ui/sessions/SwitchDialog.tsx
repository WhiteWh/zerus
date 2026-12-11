import { Show, createEffect, createMemo, createSignal, on, onCleanup, onMount } from "solid-js";
import { Icon } from "../lib/icons";
import { TextInput } from "../lib/TextField";
import { AccountPicker } from "./AccountPicker";
import { launchAccountText } from "./newsession-ui";
import type { ActionRow } from "./actions-ui";
import { tagProblem } from "./actions-ui";
import { notify, perform } from "../../store/actions";
import { launchAccountRows, launchAccounts, launchAccountsClose, onLaunchAccountsChanged } from "../../bridge";
import type { Account, LaunchAccounts } from "../../types";
import { catalog } from "../../store/catalog";
import { now } from "../../store/ui";
import { SWITCH_AGENTS, agentLabel, defaultTag, initialAccount, switchAccounts, switchMoves } from "./switch-ui";
import { tr } from "../../i18n";

/**
 * Switch (`hgs switch`): a new session in the same folder with the agent and
 * account chosen here, whose first message tells it to study what this
 * session's agent did. This session is archived unless the box is cleared.
 */
export default function SwitchDialog(props: { row: ActionRow; close(): void }) {
  const current = props.row.cmd ?? "";
  const currentAccount = catalog.rows[props.row.key]?.accountId ?? "";
  const [tag, setTag] = createSignal(defaultTag(props.row.name));
  const [selection, select] = createSignal({ provider: SWITCH_AGENTS.find((a) => a === current) ?? SWITCH_AGENTS[0], id: "" });
  // New session's account rows of the session's computer: its catalog, then
  // the limits that tell which accounts are signed out, followed while open.
  const [groups, setGroups] = createSignal<Account[]>();
  const [error, setError] = createSignal("");
  let closed = false;
  let generation = 0;
  const failureText = (failure: unknown) => String(failure) || tr("Accounts are unavailable.");
  const arrived = (answer: LaunchAccounts) => {
    if (answer.error) { setGroups(answer.loaded ? answer.groups : []); setError(answer.error); }
    else if (answer.loaded) { setGroups(answer.groups); setError(""); }
  };
  const loadAccounts = () => {
    const currentGeneration = ++generation;
    setGroups(undefined);
    setError("");
    void launchAccounts(props.row.computer, false, null).then(
      (answer) => { if (!closed && generation === currentGeneration) arrived(answer); },
      (failure) => { if (!closed && generation === currentGeneration) { setGroups([]); setError(failureText(failure)); } },
    );
  };
  onMount(() => {
    const computer = props.row.computer;
    const stop = onLaunchAccountsChanged((changed) => {
      if (changed === computer) {
        const currentGeneration = ++generation;
        void launchAccountRows(computer).then(
          (answer) => { if (!closed && generation === currentGeneration) arrived(answer); },
          (failure) => { if (!closed && generation === currentGeneration) setError(failureText(failure)); },
        );
      }
    });
    loadAccounts();
    onCleanup(() => { closed = true; stop(); void launchAccountsClose().catch(() => {}); });
  });
  const accounts = createMemo(() => {
    const groupsNow = groups();
    if (!groupsNow || (!groupsNow.length && error())) return [];
    return SWITCH_AGENTS.flatMap((provider) => {
      const options = switchAccounts(groupsNow, provider, { agent: current, account: currentAccount });
      if (!options.length) {
        // Keep the provider's default launch choice if the catalog has no
        // profiles for it. For the source agent there is no proven alternative.
        options.push({ id: "", label: tr("Default account"), signedOut: false, isDefault: true, current: provider === current });
      }
      return options.map((account) => ({ ...account, provider }));
    });
  });
  const selected = () => accounts().findIndex((a) => a.provider === selection().provider && a.id === selection().id);
  const chosen = () => accounts()[selected()];
  const agent = () => selection().provider;
  const [archive, setArchive] = createSignal(true);
  createEffect(on(accounts, (list) => {
    if (!chosen() || chosen()?.signedOut) {
      const provider = agent();
      select({ provider, id: initialAccount(list.filter((a) => a.provider === provider)) });
    }
  }));
  const minute = createMemo(() => Math.floor(now() / 60) * 60);
  const accountRows = createMemo(() => accounts().map((account) => ({
    key: `${account.provider}\n${account.id}`,
    provider: account.provider,
    shell: false,
    usage: account.usage,
    disabled: account.signedOut,
    mark: [
      account.current ? tr("Current account") : "",
      account.signedOut ? tr("Signed out") : "",
    ].filter(Boolean).join("\n"),
    ...launchAccountText(account, account.usage, {
      now: minute(), visibleName: !account.id || account.useLabel ? account.label : undefined,
    }),
  })));
  const loading = () => groups() === undefined;
  const refusal = () => chosen()?.current ? tr("This session already uses this account.")
    : chosen()?.signedOut ? tr("%1 has no signed-in account on this computer.", agentLabel(agent())) : "";
  const problem = () => tagProblem(tag());
  const blocked = () => !!problem() || loading() || !chosen() || !!refusal() || !!error();
  let form!: HTMLFormElement;
  const submit = (event: Event) => {
    event.preventDefault();
    if (blocked()) return;
    const { provider, id } = selection();
    props.close();
    notify("info", tr("Starting %1 for %2…", agentLabel(provider), props.row.name));
    void perform(props.row, { kind: "switch", agent: provider, account_id: id || null, tag: tag(), archive: archive() });
  };
  return (
    <form ref={form} onSubmit={submit}>
      <div class="dlg-head"><Icon name="user-round-cog" size={18} class="accent" />
        <h2 id="action-dlg-title">{tr("Switch agent or account")}</h2><span class="grow" />
        <button type="button" class="icon-btn" title={tr("Close")} aria-label={tr("Close")} onClick={props.close}><Icon name="x" size={15} /></button></div>
      <div class="dlg-body">
        <p class="muted">{switchMoves(agent(), current) ? tr("This conversation continues in a new session with the other account, with all its history.")
          : tr("A new session continues this work in the same folder. Its agent first studies what this session's agent did.")}</p>
        <div class="form-row"><label for="switch-tag">{tr("New session name")}</label>
          <TextInput id="switch-tag" class="field" data-initial autofocus value={tag()} onInput={(event) => setTag(event.currentTarget.value)} /></div>
        <Show when={problem()}><div class="hint dlg-error">{problem()}</div></Show>
        <div class="form-row switch-account-row">
          <label>{tr("Account and agent")}</label>
          <AccountPicker id="switch-account" rows={accountRows()} selected={selected()} enabled={!loading() && !error()}
            onChoose={(index) => { const { provider, id } = accounts()[index]; select({ provider, id }); }}
            onSubmit={() => form.requestSubmit()} />
          <Show when={loading()}><div class="hint" role="status">{tr("Loading accounts…")}</div></Show>
        </div>
        <Show when={error() || refusal()}><div class="hint dlg-error">{error() || refusal()}</div></Show>
        <Show when={error()}><button type="button" class="btn" onClick={loadAccounts}>{tr("Retry")}</button></Show>
        <label class="check-row"><input type="checkbox" checked={archive()} onChange={(event) => setArchive(event.currentTarget.checked)} /> {tr("Archive original session")}</label>
      </div>
      <div class="dlg-foot"><span class="spacer" /><button type="button" class="btn" onClick={props.close}>{tr("Cancel")}</button>
        <button type="submit" class="btn primary" disabled={blocked()}>{tr("Switch")}</button></div>
    </form>
  );
}
