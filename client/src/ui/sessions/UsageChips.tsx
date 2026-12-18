import { createEffect, createMemo, createSignal, onCleanup, onMount, Show } from "solid-js";
import { steadyTitle } from "../lib/steady-title";
import { AgentBadge } from "./SessionCard";
import { Dropdown } from "../lib/Dropdown";
import { Icon } from "../lib/icons";
import { ChipPopover } from "./ChipPopover";
import { UsageMeters, type UsageIndicator } from "../components/UsageMeter";
import { useNow } from "../../store/latest";
import { followSessionUsage, footerUsage, refreshSessionUsage, sessionUsage, startSessionUsage, stopSessionUsage } from "../../store/sessionUsage";
import { accountsPage, targetAccountMachine, setRequestedProfile, loadAccounts } from "../../store/accounts";
import { requestAccountSwitch, switchable } from "../../store/accountSwitch";
import { accountNameForId } from "../provider-selection";
import { setPage } from "../../store/ui";
import { openInspector } from "../../store/inspector";
import { setSetting, settingsLoaded, text } from "../../store/settings";
import { PLAN_KEYS, planChoices, planScope, withPlanChoice } from "./session-plan-keys";
import { composer } from "../../store/composer";
import { computerOffline } from "../../store/catalog";
import { followedFor } from "../../store/actions";
import { accountTooltip, exhausted, rateLimitNotice, usageRetryWaiting, usageChipView, usageLoading, windowsAt } from "../lib/usage";
import { recoveryInspection, recoveryUsageNotice } from "./recovery-ui";
import { footerUsageSummary, footerUsageTitle } from "./session-usage-ui";
import type { Session } from "./types";
import { useLocalSpeed, type LocalAccount } from "../lib/localSpeed";
import { tr } from "../../i18n";

const toneClass = (tone: string) => tone === "danger" ? "danger" : tone === "warning" ? "warn" : tone === "success" ? "ok" : "";

/** The session's account as a local model account: its profile when listed (for its gateway), else its id. */
function sessionAccount(session: Session): LocalAccount[] {
  const provider = session.accountProvider || session.agent;
  const id = session.accountId || `native-${provider}`;
  const profile = accountsPage().accounts.flatMap((group) => group.members)
    .find((member) => member.host === session.computer && member.provider === provider && member.id === id);
  return [profile ?? { id }];
}

/** AccountUsage::Button and RefreshButton in the bottom status bar. */
export function AccountUsageChip(props: { session: Session }) {
  const now = useNow(30_000);
  const scope = () => {
    const s = props.session;
    return s.cmd === "opencode" ? planScope(s.computer, s.conversationId, s.runId) : "";
  };
  const choices = createMemo(() => planChoices(text(PLAN_KEYS)));
  const override = () => scope() ? choices().get(scope()) ?? "" : "";
  onMount(startSessionUsage);
  createEffect(() => {
    const s = props.session;
    const plan = override();
    const target = s.tracked && !s.archiveId ? {
      host: s.computer, name: s.name, run_id: s.runId ?? "", ...(plan ? { plan_key: plan } : {}),
    } : null;
    const profile = s.accountReported && s.accountProvider === s.cmd && s.accountId && s.accountHome
      ? { id: s.accountId, home: s.accountHome } : undefined;
    followSessionUsage(target, s.cmd, profile);
  });
  onCleanup(() => { followSessionUsage(null); stopSessionUsage(); });
  const u = createMemo(() => footerUsage(now()));
  const [open, setOpen] = createSignal(false);
  let chip!: HTMLButtonElement;
  const online = () => !computerOffline(props.session.computer);
  const canSwitch = () => switchable(props.session.accountProvider || props.session.agent);
  const accountName = () => {
    const provider = props.session.accountProvider || props.session.agent;
    const id = props.session.accountId || `native-${provider}`;
    return accountNameForId(accountsPage(), props.session.computer, provider, id)
      || u().id || props.session.accountId || tr("the native account");
  };
  const keys = () => u().plan_keys ?? [];
  const defaultLabel = () => {
    const key = keys().find(k => k.opencode);
    return key ? tr("Default (%1)", key.label) : tr("No default");
  };
  const openAccount = () => {
    setOpen(false);
    const s = props.session;
    targetAccountMachine(s.computer);
    setRequestedProfile(u().id ? `${s.computer}\u001f${u().id}` : undefined);
    setPage("accounts");
    void loadAccounts();
  };
  const openSwitch = () => {
    setOpen(false);
    requestAccountSwitch(props.session.key);
  };
  // The account tooltip holds still under the pointer (zerus-5ryrx).
  const accountTip = steadyTitle(() => accountTooltip(u(), now()));
  const refreshTip = steadyTitle(() => (usageRetryWaiting(u(), now()) ? rateLimitNotice(u(), now(), true)
    : u().refreshing ? tr("Updating account usage…") : tr("Refresh usage")));
  // A local model account: its model's speed instead of limits (owner, 2026-11-15).
  const local = useLocalSpeed(() => sessionAccount(props.session));
  return (
    <Show when={props.session.tracked && !props.session.archiveId}>
      <span class="session-usage-strip">
        <button ref={chip} type="button" class="sb-usage account-usage" title={local.server() ? local.title() : accountTip.title()} onPointerEnter={accountTip.enter} onPointerLeave={accountTip.leave} aria-label={`${tr("Account usage")}\n${local.server() ? local.title() : `${exhausted(u(), now())}\n${accountTooltip(u(), now())}`}`} aria-haspopup="menu" aria-expanded={open()} onClick={() => setOpen(!open())}>
          <AgentBadge agent={props.session.agent} />
          <Show when={local.server()} fallback={<>
            <UsageMeters windows={windowsAt(u().windows, now())} loading={usageLoading(u())} summary={footerUsageSummary(u())} summaryTitle={footerUsageTitle(u())} indicator={text("workspace/usageIndicator") as UsageIndicator} />
            <Show when={rateLimitNotice(u(), now())}><span class="dim">{rateLimitNotice(u(), now())}</span></Show>
          </>}>
            <UsageMeters windows={[]} summary={local.text()} summaryTitle={local.title()} />
          </Show>
        </button>
        <Show when={scope() && keys().length && (keys().length > 1 || override())}>
          <Dropdown class="usage-plan-key" disabled={!online() || !settingsLoaded()}
            aria-label={tr("Plan limits for this session")}
            title={tr("Choose which limits to display for this session. OpenCode keeps its own credentials.")}
            value={override()} options={[
              { value: "", label: defaultLabel() },
              ...(override() && !keys().some(k => k.id === override())
                ? [{ value: override(), disabled: true, label: tr("Key removed") }] : []),
              ...keys().map(key => ({ value: key.id, label: key.label })),
            ]} onChange={id => {
              if (id && !keys().some(k => k.id === id)) return;
              void setSetting(PLAN_KEYS, withPlanChoice(text(PLAN_KEYS), scope(), id));
            }} />
        </Show>
        <button type="button" class="icon-btn small usage-refresh" disabled={!online() || u().refreshing || usageRetryWaiting(u(), now())} aria-label={tr("Refresh usage")}
          title={refreshTip.title()} onPointerEnter={refreshTip.enter} onPointerLeave={refreshTip.leave} onClick={() => void refreshSessionUsage(true)}>
          <span class="usage-refresh-icon" classList={{ "su-spin": u().refreshing }}><Icon name="refresh-cw" size={12} /></span>
        </button>
        <ChipPopover open={open()} anchor={chip} label={tr("Account usage")} keyboard={false} class="usage-limit-pop" onClose={(focus) => { setOpen(false); if (focus) chip.focus(); }}>
          <p class="muted">{tr("This session runs on %1.", accountName())}</p>
          <div class="cache-actions">
            <Show when={canSwitch()}>
              <button type="button" class="btn small" onClick={openSwitch}>{tr("Switch this session's account…")}</button>
            </Show>
            <button type="button" class="btn small ghost" onClick={openAccount}>{tr("Manage accounts…")}</button>
          </div>
        </ChipPopover>
      </span>
    </Show>
  );
}

/**
 * Task #351: the composer's usage chip. It carries the two bars the status bar
 * used to show: the account's windows with the weekly percent and the days to
 * its reset (the 5 h window stays in the tooltip), or a DeepSeek (dsh)
 * session's account balance, or why that balance is unknown.
 */
export function UsageLimitChip(props: { session: Session; compact: boolean }) {
  const now = useNow(30_000);
  // Task #351: the chip is now the only usage reader in the window; the status
  // bar's strip that followed the selected session is gone.
  onMount(startSessionUsage);
  createEffect(() => {
    const s = props.session;
    followSessionUsage(s.tracked && !s.archiveId ? { host: s.computer, name: s.name, run_id: s.runId ?? "" } : null, s.cmd);
  });
  onCleanup(() => { followSessionUsage(null); stopSessionUsage(); });
  const [open, setOpen] = createSignal(false);
  const [keyboard, setKeyboard] = createSignal(false);
  let chip!: HTMLButtonElement;
  const u = sessionUsage;
  const details = () => recoveryInspection(props.session, followedFor(props.session.key));
  const exhaustedText = () => exhausted(u(), now());
  const notice = () => recoveryUsageNotice(props.session, details(), u(), !computerOffline(props.session.computer), now());
  const warning = () => exhaustedText() || notice();
  const view = () => usageChipView(u(), now(), props.session.agent);
  const label = () => warning() || view().label;
  const show = () => !!warning() || (view().kind === "balance"
    ? u().status !== "" && u().status !== "loading"
    : view().windows.length > 0);
  const tooltip = () => warning() || (view().kind === "balance"
    ? [view().balance, view().reason, accountTooltip(u(), now())].filter(Boolean).join("\n")
    : accountTooltip(u(), now()));
  createEffect(() => { if (!show()) setOpen(false); });
  // A local model account: its model's speed instead of limits or balance (owner, 2026-11-15).
  const local = useLocalSpeed(() => sessionAccount(props.session));
  return (
    <Show when={!local.server()} fallback={
      <span class="tchip usage-chip" title={local.title()} aria-label={local.title()}>
        <Icon name="gauge" size={13} />
        <span class="usage-balance tabular">{local.text()}</span>
      </span>
    }>
    <Show when={show()}>
      <span class="att-anchor cmp-alert">
        <button ref={chip} type="button" class={`tchip usage-chip ${warning() ? exhaustedText() ? "danger" : "warn" : ""}`} classList={{ on: open() }} aria-haspopup="dialog" aria-expanded={open()}
          aria-label={label()} title={tooltip()}
          onClick={(event) => { setKeyboard(event.detail === 0); setOpen(!open()); }}>
          <Icon name="gauge" size={13} />
          <Show when={view().kind === "balance"} fallback={
            <UsageMeters windows={view().windows} compact={props.compact} indicator={text("workspace/usageIndicator") as UsageIndicator}
              summary={footerUsageSummary(u())} resetFrom={0} />
          }>
            <span class="usage-balance">{view().balance ?? tr("Balance unknown")}</span>
          </Show>
        </button>
        <ChipPopover fitComposer open={open()} anchor={chip} label={tr("Account usage limit")} keyboard={keyboard()} class="usage-limit-pop" onClose={(focus) => { setOpen(false); if (focus) chip.focus(); }}>
          <p class="usage-warning">{warning() || label()}</p>
          <Show when={view().reason}><p class="muted">{view().reason}</p></Show>
          <div class="cache-actions"><button type="button" class="btn small" disabled={computerOffline(props.session.computer) || u().refreshing} onClick={() => void refreshSessionUsage(true)}>{tr("Refresh usage")}</button></div>
        </ChipPopover>
      </span>
    </Show>
    </Show>
  );
}

/** Context opens the mockup's Details tab and its existing Session usage card. */
export function SessionUsageChip() {
  const context = () => composer.view()?.context;
  return (
    <Show when={context()?.visible}>
      <button type="button" class={`tchip ${toneClass(context()!.tone)}`} title={context()!.tooltip} aria-label={context()!.accessible_name}
        onClick={() => openInspector("details")}>
        <Show when={!context()!.warning} fallback={<Icon name="context-warning" size={13} />}>
          <span class="ctx-ring" style={{ "--p": `${Math.max(0, Math.min(100, context()!.percent ?? 0))}%` }} />
        </Show>
        {context()!.text}
      </button>
    </Show>
  );
}
