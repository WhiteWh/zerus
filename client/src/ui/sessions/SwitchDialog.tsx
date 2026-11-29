import { Show, createEffect, createMemo, createSignal, on, onCleanup, onMount } from "solid-js";
import { Icon } from "../lib/icons";
import { TextInput } from "../lib/TextField";
import { Dropdown } from "../lib/Dropdown";
import { AgentTile } from "./SessionCard";
import type { ActionRow } from "./actions-ui";
import { tagProblem } from "./actions-ui";
import { notify, perform } from "../../store/actions";
import { launchAccountRows, launchAccounts, launchAccountsClose, onLaunchAccountsChanged } from "../../bridge";
import type { Account, LaunchAccounts } from "../../types";
import { agentKind, catalog } from "../../store/catalog";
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
  const [agent, setAgent] = createSignal<string>(SWITCH_AGENTS.find((a) => a === current) ?? SWITCH_AGENTS[0]);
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
    onCleanup(() => { closed = true; stop(); void launchAccountsClose(); });
  });
  const accounts = createMemo(() => switchAccounts(groups() ?? [], agent(), { agent: current, account: currentAccount }));
  const [account, setAccount] = createSignal("");
  const [archive, setArchive] = createSignal(true);
  createEffect(on([accounts, agent], ([list]) => {
    const chosen = list.find((a) => a.id === account());
    if (!chosen || chosen.signedOut) setAccount(initialAccount(list));
  }));
  const loading = () => groups() === undefined;
  const chosen = () => accounts().find((a) => a.id === account());
  const refusal = () => chosen()?.current ? tr("This session already uses this account.")
    : chosen()?.signedOut ? tr("%1 has no signed-in account on this computer.", agentLabel(agent())) : "";
  const accountOptions = () => loading() ? [{ value: "", label: tr("Loading accounts…"), disabled: true }]
    : accounts().length ? accounts().map((a) => ({ value: a.id, label: a.signedOut ? tr("%1 (signed out)", a.label) : a.label, disabled: a.signedOut }))
    : [{ value: "", label: tr("Default account") }];
  const problem = () => tagProblem(tag());
  const blocked = () => !!problem() || loading() || !!refusal() || !!error();
  const submit = (event: Event) => {
    event.preventDefault();
    if (blocked()) return;
    props.close();
    notify("info", tr("Starting %1 for %2…", agentLabel(agent()), props.row.name));
    void perform(props.row, { kind: "switch", agent: agent(), account_id: account() || null, tag: tag(), archive: archive() });
  };
  return (
    <form onSubmit={submit}>
      <div class="dlg-head"><Icon name="user-round-cog" size={18} class="accent" />
        <h2 id="action-dlg-title">{tr("Switch agent or account")}</h2><span class="grow" />
        <button type="button" class="icon-btn" title={tr("Close")} aria-label={tr("Close")} onClick={props.close}><Icon name="x" size={15} /></button></div>
      <div class="dlg-body">
        <p class="muted">{switchMoves(agent(), current) ? tr("This conversation continues in a new session with the other account, with all its history.")
          : tr("A new session continues this work in the same folder. Its agent first studies what this session's agent did.")}</p>
        <div class="form-row"><label for="switch-tag">{tr("New session name")}</label>
          <TextInput id="switch-tag" class="field" data-initial autofocus value={tag()} onInput={(event) => setTag(event.currentTarget.value)} /></div>
        <Show when={problem()}><div class="hint dlg-error">{problem()}</div></Show>
        <div class="form-row"><label for="switch-agent">{tr("Agent")}</label>
          <Dropdown id="switch-agent" class="field" value={agent()} onChange={setAgent}
            options={SWITCH_AGENTS.map((a) => ({ value: a, textValue: agentLabel(a), label: () => <><AgentTile agent={agentKind(a)} size={20} /><span>{agentLabel(a)}</span></> }))} /></div>
        <div class="form-row"><label for="switch-account">{tr("Account")}</label>
          <Dropdown id="switch-account" class="field" value={account()} onChange={setAccount} options={accountOptions()} /></div>
        <Show when={refusal() || error()}><div class="hint dlg-error">{refusal() || error()}</div></Show>
        <Show when={error()}><button type="button" class="btn" onClick={loadAccounts}>{tr("Retry")}</button></Show>
        <label class="check-row"><input type="checkbox" checked={archive()} onChange={(event) => setArchive(event.currentTarget.checked)} /> {tr("Archive original session")}</label>
      </div>
      <div class="dlg-foot"><span class="spacer" /><button type="button" class="btn" onClick={props.close}>{tr("Cancel")}</button>
        <button type="submit" class="btn primary" disabled={blocked()}>{tr("Switch")}</button></div>
    </form>
  );
}
