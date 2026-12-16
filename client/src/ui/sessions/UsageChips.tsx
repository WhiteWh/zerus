import { createEffect, createMemo, createSignal, onCleanup, onMount, Show } from "solid-js";
import { steadyTitle } from "../lib/steady-title";
import { AgentBadge } from "./SessionCard";
import { Dropdown } from "../lib/Dropdown";
import { Icon } from "../lib/icons";
import { ChipPopover } from "./ChipPopover";
import { UsageMeters, type UsageIndicator } from "../components/UsageMeter";
import { useNow } from "../../store/latest";
import { followSessionUsage, footerUsage, refreshSessionUsage, sessionUsage, startSessionUsage, stopSessionUsage } from "../../store/sessionUsage";
import { targetAccountMachine, setRequestedProfile, loadAccounts } from "../../store/accounts";
import { setPage } from "../../store/ui";
import { openInspector } from "../../store/inspector";
import { setSetting, settingsLoaded, text } from "../../store/settings";
import { PLAN_KEYS, planChoices, planScope, withPlanChoice } from "./session-plan-keys";
import { composer } from "../../store/composer";
import { computerOffline } from "../../store/catalog";
import { followedFor } from "../../store/actions";
import { accountTooltip, exhausted, exhaustedSummary, rateLimitNotice, usageRetryWaiting, usageChipPercent, usageLoading, windowsAt } from "../lib/usage";
import { recoveryInspection, recoveryUsageNotice } from "./recovery-ui";
import { footerUsageSummary, footerUsageTitle } from "./session-usage-ui";
import type { Session } from "./types";
import { tr } from "../../i18n";

const toneClass = (tone: string) => tone === "danger" ? "danger" : tone === "warning" ? "warn" : tone === "success" ? "ok" : "";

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
  const online = () => !computerOffline(props.session.computer);
  const keys = () => u().plan_keys ?? [];
  const defaultLabel = () => {
    const key = keys().find(k => k.opencode);
    return key ? tr("Default (%1)", key.label) : tr("No default");
  };
  const openAccount = () => {
    const s = props.session;
    targetAccountMachine(s.computer);
    setRequestedProfile(u().id ? `${s.computer}\u001f${u().id}` : undefined);
    setPage("accounts");
    void loadAccounts();
  };
  // The account tooltip holds still under the pointer (zerus-5ryrx).
  const accountTip = steadyTitle(() => accountTooltip(u(), now()));
  const refreshTip = steadyTitle(() => (usageRetryWaiting(u(), now()) ? rateLimitNotice(u(), now(), true)
    : u().refreshing ? tr("Updating account usage…") : tr("Refresh usage")));
  return (
    <Show when={props.session.tracked && !props.session.archiveId}>
      <span class="session-usage-strip">
        <button type="button" class="sb-usage account-usage" title={accountTip.title()} onPointerEnter={accountTip.enter} onPointerLeave={accountTip.leave} aria-label={`${tr("Account usage")}\n${exhausted(u(), now())}\n${accountTooltip(u(), now())}`} onClick={openAccount}>
          <AgentBadge agent={props.session.agent} />
          <UsageMeters windows={windowsAt(u().windows, now())} loading={usageLoading(u())} summary={footerUsageSummary(u())} summaryTitle={footerUsageTitle(u())} indicator={text("workspace/usageIndicator") as UsageIndicator} />
          <Show when={rateLimitNotice(u(), now())}><span class="dim">{rateLimitNotice(u(), now())}</span></Show>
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
      </span>
    </Show>
  );
}

/** The mockup's usage chip and the existing cached/offline warning popover. */
export function UsageLimitChip(props: { session: Session; compact: boolean }) {
  const now = useNow(30_000);
  const [open, setOpen] = createSignal(false);
  const [keyboard, setKeyboard] = createSignal(false);
  let chip!: HTMLButtonElement;
  const u = sessionUsage;
  const details = () => recoveryInspection(props.session, followedFor(props.session.key));
  const exhaustedText = () => exhausted(u(), now());
  const notice = () => recoveryUsageNotice(props.session, details(), u(), !computerOffline(props.session.computer), now());
  const warning = () => exhaustedText() || notice();
  const percent = () => usageChipPercent(u(), now());
  const summary = () => exhaustedSummary(u(), now());
  const label = () => percent() !== undefined ? tr("Usage %1%", percent()!) : summary()?.label ?? tr("Usage available");
  createEffect(() => { if (percent() === undefined && !warning()) setOpen(false); });
  return (
    <Show when={percent() !== undefined || warning()}>
      <span class="att-anchor cmp-alert">
        <button ref={chip} type="button" class={`tchip ${percent() !== undefined ? "warn" : exhaustedText() ? "danger" : ""}`} classList={{ on: open() }} aria-haspopup="dialog" aria-expanded={open()}
          aria-label={label()} title={warning() || label()}
          onClick={(event) => { setKeyboard(event.detail === 0); setOpen(!open()); }}>
          <Icon name={percent() !== undefined ? "gauge" : "attention"} size={13} />
          <Show when={percent() !== undefined} fallback={<Show when={props.compact} fallback={<>{(summary()?.label ?? tr("Usage available"))}<Show when={summary()?.remaining}><span class="usage-reset">{summary()!.remaining}</span></Show></>}>
            {summary()?.shortLabel ?? tr("Usage")}
          </Show>}>
            {props.compact ? `${percent()}%` : label()}
          </Show>
        </button>
        <ChipPopover fitComposer open={open()} anchor={chip} label={tr("Account usage limit")} keyboard={keyboard()} class="usage-limit-pop" onClose={(focus) => { setOpen(false); if (focus) chip.focus(); }}>
          <p class="usage-warning">{warning() || label()}</p>
          <div class="cache-actions"><button type="button" class="btn small" disabled={computerOffline(props.session.computer) || u().refreshing} onClick={() => void refreshSessionUsage(true)}>{tr("Refresh usage")}</button></div>
        </ChipPopover>
      </span>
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
