import { rememberList, viewSlot, type ListPosition } from "../view-memory";
import { CatalogHeader, CatalogSidebar } from "../components/CatalogSidebar";
import { CatalogSearch } from "../components/CatalogSearch";
import { Dropdown } from "../lib/Dropdown";
import { TextInput } from "../lib/TextField";
import { For, Index, Show, Switch, Match, createEffect, createMemo, createSignal, lazy, Suspense, on, onCleanup } from "solid-js";
import { accountCards, keepAccountList } from "./account-list";
import { AGENT_LABEL, Icon } from "../lib/icons";
import { MachineTile } from "../components/MachineTile";
import { MachineLabel } from "../components/MachineLabel";
import { Actions, Spinner, Status } from "../components/Status";
import { AccountGlyph, AgentBadge, AgentTile, ProviderGlyph } from "../sessions/SessionCard";
import { accountAppearance, accountMark } from "../../store/accountMarks";
import { settings } from "../../store/settings";
import type { Account, Profile, AccountHost, LocalUsage, ModelUsage, Spend, Subscription, SubscriptionState } from "../../types";
import type { UsageKeyAction } from "../../bridge";
import { agentKind, catalog } from "../../store/catalog";
import { machineCards } from "../../store/machines";
import { accountDestination, accountMachine, accountsPage, activeAccounts, loadAccounts, requestedProfile, setAccountMachine, setRequestedProfile } from "../../store/accounts";
import { connectionOf, osOf } from "../../store/overview";
import { useNow } from "../../store/latest";
import { setPage, showProfileUsage } from "../../store/ui";
import { balanceCompact, balanceKind, balanceLow, balanceTitle, clock, providerName, rateLimitNotice, stateText, windowsAt } from "../lib/usage";
import { UsageMeters } from "../components/UsageMeter";
import { compactCount, exactCount, localUsageGroups, localUsageNotes, spendNotes, spendRows } from "../lib/deepseek-usage";
import { accountManagement } from "../../store/accountManagement";
import { accountSetup } from "../../store/accountSetup";
import { accountUsageKeys } from "../../store/accountUsageKeys";
import {accountDistribution} from "../../store/accountDistribution";
import { creditsText, loginLabel, memberStateLabel, memberStateText, memberOf, panelWindow, profileTags, summaryLine, tone, visibleAccounts, visibleMembers, accountSignState, noAccountsMatch, signState, signedCounts, type SignFilter, identityFields, type AccountSort } from "./accounts-ui";
import { useLocalSpeed } from "../lib/localSpeed";
import { tr } from "../../i18n";
import { trText } from "../../text";
import { toast } from "../../store/notices";

// Agent accounts (AccountsPage.cpp), ported from design/webui/src/screens/Accounts.tsx:
// profiles grouped by provider identity across machines; choosing a machine
// tag selects that machine's profile. Catalog edits use native snapshots;
// setup and distribution share that writer and the existing terminal backend.
// After the accounts, the Subscriptions list shows the usage-plan keys of the
// same machines, each with its plan's limits.

const AccountDistributionDialog=lazy(()=>import("./AccountDistributionDialog"));
const AccountMarkDialog=lazy(()=>import("./AccountMarkDialog"));
const AccountSetupDialog = lazy(() => import("./AccountSetupDialog"));
const OpenCodeBindDialog = lazy(() => import("./OpenCodeBindDialog"));
const [bindPrompt, setBindPrompt] = createSignal<{ host: string; machine: string; home: string } | null>(null);
const [bindNotice, setBindNotice] = createSignal("");
const AccountUsageKeyDialog = lazy(() => import("./AccountUsageKeyDialog"));
const managementBusy=()=>accountManagement.busy()||accountSetup.busy()||accountDistribution.busy()||accountUsageKeys.busy();
const closeManagement=()=>{accountManagement.close();accountSetup.close();accountDistribution.close();accountUsageKeys.close();};
const clearManagementNotice=()=>{accountManagement.clearNotice();accountSetup.clearNotice();accountDistribution.clearNotice();accountUsageKeys.clearNotice();};
const openCatalog=(...args:Parameters<typeof accountManagement.open>)=>{accountSetup.close();accountDistribution.close();accountUsageKeys.close();accountSetup.clearNotice();accountDistribution.clearNotice();accountUsageKeys.clearNotice();return accountManagement.open(...args);};
const AccountDefaultsDialog = lazy(() => import("./AccountDefaultsDialog"));
const AccountPermissionsDialog = lazy(() => import("./AccountPermissionsDialog"));
const AccountCatalogDialog = lazy(() => import("./AccountCatalogDialog"));

const [selectedAccount, setSelectedAccount] = createSignal<string | undefined>();
const [selectedProfile, setSelectedProfile] = createSignal<string | undefined>();
// U25 (spec 9): All / Signed in / Signed out, counted on the machine filter (AccountsPage.cpp:276-290).
const [signFilter, setSignFilter] = createSignal<SignFilter>("all");

/** A signed-out or expired account's pill beside its provider (AccountsPage.cpp:190-195). */
function SignPill(props: { state: "in" | "out" | "expired" }) {
  return (
    <Show when={props.state !== "in"}>
      <span class="acct-sign" data-state={props.state} title={props.state === "expired" ? tr("Sign-in expired") : tr("Signed out")}>
        {props.state === "expired" ? tr("Expired") : tr("Signed out")}
      </span>
    </Show>
  );
}
/** The picked subscription's key; while one is set, the main pane shows it, not an account. */
const [selectedSubscription, setSelectedSubscription] = createSignal<string | undefined>();

// The session-card preference applies only there. Accounts always shows the
// chosen emoji, including on desktops that use initials on session cards.
function accountBadge(a: Account) {
  const mark = accountMark(a, settings);
  return mark.emoji && !mark.isEmoji ? { ...mark, isEmoji: true, glyph: mark.emoji } : mark;
}

/** The id tag that tells apart two profiles of one account on the same machine. */
function ProfileTag(props: { tag?: string; id: string }) {
  return <Show when={props.tag}><span class="acct-pid tabular" title={tr("Profile %1", props.id)}>{props.tag}</span></Show>;
}

function AccountRow(props: { a: Account; now: number; selected: boolean }) {
  const on = () => props.selected;
  const tags = createMemo(() => profileTags(props.a));
  const sign = () => accountSignState(props.a, accountMachine());
  const local = useLocalSpeed(() => props.a.members);
  const pick = () => {
    closeManagement();clearManagementNotice();
    setSelectedSubscription(undefined);
    setRequestedProfile(undefined);
    setSelectedAccount(props.a.key);
    setSelectedProfile(memberOf(props.a, undefined, accountMachine())?.key);
  };
  return (
    <button class="acct-row" classList={{ on: on() }} aria-current={on()} title={props.a.members.map((m) => `${m.machine}${tags().has(m.key) ? ` ${tags().get(m.key)}` : ""}: ${trText(m.permission_label)}`).join("\n")} onClick={pick}>
      {/* Keep the same large agent tile and small account mark as session cards. */}
      <span class="acct-av" role="img" aria-label={AGENT_LABEL[agentKind(props.a.provider)]}><AgentTile agent={agentKind(props.a.provider)} /></span>
      <span class="acct-l1">
        <AccountGlyph mark={accountBadge(props.a)} />
        <b class="ell grow">{props.a.label}</b>
        <SignPill state={sign()} />
        <AgentBadge agent={agentKind(props.a.provider)} />
      </span>
      <span class="row acct-row-tags">
        <span class="row acct-machines">
          <For each={props.a.members.slice(0, 3)}>{(m) => <span class="acct-mchip" classList={{ off: signState(m) !== "in" }}><MachineLabel alias={m.machine} dimmed={!m.online} /><ProfileTag tag={tags().get(m.key)} id={m.id} /></span>}</For>
          <Show when={props.a.members.length > 3}><span class="dim">+{props.a.members.length - 3}</span></Show>
        </span>
        <span class="grow" />
        <span class="acct-perm" classList={{ bypass: props.a.members.length > 0 && props.a.members.every((m) => m.permission === "bypass") }}>{trText(props.a.permission)}</span>
      </span>
      {/* The detail's usage windows in the Overview card's compact meters; the reset shows from 90%.
          An account without windows but with a balance (a DeepSeek API key) shows the balance there instead. */}
      {/* A local model account (GB10) shows its model's speed instead (owner, 2026-11-15). */}
      <Show when={local.server()} fallback={
        <Show when={props.a.usage.windows.length || balanceCompact(props.a.usage)}>
          <span class="acct-row-usage"><UsageMeters windows={windowsAt(props.a.usage.windows, props.now)} compact resetFrom={90} summary={balanceCompact(props.a.usage)} summaryTitle={balanceTitle(props.a.usage)} /></span>
        </Show>
      }>
        <span class="acct-row-usage"><UsageMeters windows={[]} compact summary={local.text()} summaryTitle={local.title()} /></span>
      </Show>
      <Show when={balanceLow(props.a.usage)}><span class="acct-balance-low">{tr("Balance too low for API calls")}</span></Show>
      <Show when={rateLimitNotice(props.a.usage, props.now)}><span class="dim">{rateLimitNotice(props.a.usage, props.now)}</span></Show>
    </button>
  );
}

/** An account's limits, or a subscription's: those are the plan's, so the panel is titled for the plan and keeps a single status line of its own. */
function UsagePanel(props: { a: Account } | { s: Subscription }) {
  // Resets and pace re-render every 15 s while shown; nothing else runs on a timer.
  const now = useNow(15_000);
  const subscription = () => ("s" in props ? props.s : undefined);
  const u = () => ("a" in props ? props.a : props.s).usage;
  return (
    <section class="acct-usage box">
      <div class="row">
        <h3>{subscription() ? tr("Plan usage") : tr("Account usage")}</h3>
        <span class="grow" />
        <Show when={u().checked_at !== null}><span class="dim">{u().seeded ? tr("Checked %1", clock(u().checked_at!)) : tr("Updated %1", clock(u().checked_at!))}</span></Show>
      </div>
      <p class="muted">{subscription() ? tr("One quota is shared by every tool and computer that uses this plan.") : tr("Shared by sessions using this account.")}</p>
      <Show when={subscription()} fallback={<>
        <Show when={u().offline}><Status>{tr("Machine is offline. Showing the last available account data.")}</Status></Show>
        <Show when={u().refreshing}><Status kind="busy">{tr("Updating… Previous values remain visible.")}</Status></Show>
        <Show when={!u().refreshing && u().refresh_error && (u().provider !== "cursor" || u().windows.length > 0)}><Status kind="warn">{tr("Update failed. Showing the last available values.")}</Status></Show>
        <Show when={rateLimitNotice(u(), now())}><Status kind="warn">{rateLimitNotice(u(), now())}</Status></Show>
        <Show when={!u().windows.length && !u().balances.length && !u().offline}><p>{stateText(u())}</p></Show>
      </>}>
        {/* A subscription's own state is the line beside its actions; the account's sign-in texts do not apply to it. */}
        <Show when={u().refreshing}><Status kind="busy">{tr("Updating… Previous values remain visible.")}</Status></Show>
      </Show>
      <For each={u().windows}>{(p) => {
        const w = () => panelWindow(p, now());
        return (
          <div class="acct-window">
            <div class="row"><b class="tabular">{w().period}</b><span class="tabular">{w().usedText}</span></div>
            <div class="acct-meter rails">
              <div class="acct-bar" classList={{ warn: w().tone === "warning", danger: w().tone === "critical" }}><i style={{ "--w": `${w().used}%` }} /></div>
              <Show when={w().elapsed !== undefined}>
                <div class="acct-bar elapsed" title={tr("%1% of the window elapsed", Math.round(w().elapsed!))}><i style={{ "--w": `${w().elapsed}%` }} /></div>
              </Show>
            </div>
            <div class="row dim">
              <Show when={w().resets}><span>{w().resets}</span></Show>
              <Show when={u().seeded && u().checked_at !== null}><span>{tr("Checked %1", clock(u().checked_at!))}</span></Show>
              <span class="grow" />
              <span class="acct-pace">{w().forecast}</span>
            </div>
          </div>
        );
      }}</For>
      <Show when={balanceLow(u())}><Status kind="warn">{tr("DeepSeek reports the balance is too low for API calls.")}</Status></Show>
      <For each={u().balances}>{(b) => (
        <div class="row acct-balance" classList={{ total: b.kind === "Total" }}>
          <span>{balanceKind(b.kind)}</span>
          <span class="grow" />
          <span class="tabular">{`${b.balance} ${b.currency}`}</span>
        </div>
      )}</For>
      <Show when={u().spend}>{(spend) => <SpendSection spend={spend()} />}</Show>
      <Show when={u().local_usage}>{(usage) => <LocalUsageSection usage={usage()} />}</Show>
      <Show when={creditsText(u().credits)}>{(text) => <p>{text()}</p>}</Show>
    </section>
  );
}

/** Account-wide spend from the DeepSeek balance readings. */
function SpendSection(props: { spend: Spend }) {
  return (
    <div class="acct-spend">
      <h4>{tr("Spending")}</h4>
      <For each={spendRows(props.spend)}>{(row) => (
        <div class="row acct-balance"><span>{row.label}</span><span class="grow" /><span class="tabular" title={row.title}>{row.value}</span></div>
      )}</For>
      <For each={spendNotes(props.spend)}>{(note) => <p class="muted acct-note">{note}</p>}</For>
    </div>
  );
}

function UsageRows(props: { rows: ModelUsage[] }) {
  const cell = (n: number) => <td class="tabular" title={exactCount(n)}>{compactCount(n)}</td>;
  return <For each={props.rows}>{(m) => <tr><th scope="row" class="ell" title={m.model}>{m.model}</th>{cell(m.requests)}{cell(m.cache_hit)}{cell(m.cache_miss)}{cell(m.output)}</tr>}</For>;
}

/** Requests and tokens of this computer's DeepSeek sessions, from their local logs. */
function LocalUsageSection(props: { usage: LocalUsage }) {
  const groups = createMemo(() => localUsageGroups(props.usage));
  const head = (first: string) => (
    <thead><tr><th scope="col">{first}</th><th scope="col">{tr("Requests")}</th><th scope="col">{tr("Cache read")}</th><th scope="col">{tr("Uncached input")}</th><th scope="col">{tr("Output")}</th></tr></thead>
  );
  return (
    <div class="acct-local">
      <h4>{tr("This computer's DeepSeek sessions")}</h4>
      <p class="muted acct-note">{tr("Requests and tokens from session logs on this computer. Other computers and tools are not included.")}</p>
      <For each={localUsageNotes(props.usage)}>{(note) => <p class="muted acct-note">{note}</p>}</For>
      <Show when={groups().month.length} fallback={<p class="muted acct-note">{tr("No requests on this computer this month.")}</p>}>
        <table class="acct-usage-table">
          {head(tr("Model"))}
          <tbody>
            <tr class="group"><th scope="colgroup" colSpan={5}>{tr("Today")}</th></tr>
            <Show when={groups().today.length} fallback={<tr><td colSpan={5} class="muted">{tr("No requests today.")}</td></tr>}>
              <UsageRows rows={groups().today} />
            </Show>
            <tr class="group"><th scope="colgroup" colSpan={5}>{tr("This month")}</th></tr>
            <UsageRows rows={groups().month} />
          </tbody>
        </table>
        <details class="acct-days">
          <summary>{tr("By day")}</summary>
          <table class="acct-usage-table">
            {head(tr("Day"))}
            <tbody><UsageRows rows={groups().days} /></tbody>
          </table>
        </details>
      </Show>
    </div>
  );
}

function MetadataValue(props: { kind: string; label: string; value: string }) {
  return <span class="acct-meta-value ell" classList={{ muted: !props.value }} data-meta={props.kind} title={props.value || tr("Unavailable")} aria-label={`${props.label}: ${props.value || tr("Unavailable")}`}>{props.value || "—"}</span>;
}

function Detail(props: { a: Account }) {
  const m = () => memberOf(props.a, selectedProfile(), accountMachine())!;
  const fields = createMemo(() => identityFields(props.a));
  const identityNote = createMemo(() => {
    const f = fields();
    return !f.name && !f.email && !f.organization && !f.plan && !f.signIn && props.a.identity_note ? trText(props.a.identity_note) : "";
  });
  const metadata = createMemo(() => [
    { kind: "name", label: tr("Name"), value: fields().name },
    { kind: "email", label: tr("Email"), value: fields().email },
    { kind: "organization", label: tr("Organization"), value: fields().organization },
    { kind: "plan", label: tr("Plan"), value: fields().plan },
    { kind: "sign-in", label: tr("Sign-in"), value: fields().signIn },
  ].filter((field) => !!field.value));
  const [moreOpen, setMoreOpen] = createSignal(false);
  const [moreQuery, setMoreQuery] = createSignal("");
  let moreButton: HTMLButtonElement | undefined, moreInput: HTMLInputElement | undefined;
  const closeMore = () => { setMoreOpen(false); if (moreButton?.isConnected) moreButton.focus(); };
  createEffect(() => {
    if (!moreOpen()) return;
    const dismiss = (event: Event) => {
      if (event.target instanceof Node && !moreButton?.parentElement?.contains(event.target)) setMoreOpen(false);
    };
    document.addEventListener("pointerdown", dismiss, true);
    document.addEventListener("focusin", dismiss, true);
    onCleanup(() => {
      document.removeEventListener("pointerdown", dismiss, true);
      document.removeEventListener("focusin", dismiss, true);
    });
  });
  const toggleMore = () => {
    if (moreOpen()) { closeMore(); return; }
    setMoreQuery(""); setMoreOpen(true);
    queueMicrotask(() => {
      // Switching accounts can remove this popup before its opening settles.
      if (moreOpen() && moreInput?.isConnected) moreInput.focus();
    });
  };
  const shown = () => visibleMembers(props.a, m().key);
  const nativeConfig = () => props.a.provider === "opencode" || props.a.provider === "hermes" || props.a.provider === "cursor";
  // zerus-f0uz8: one permission mode for the account unless it keeps one per computer.
  const perComputer = () => !!props.a.permissions_per_computer;
  const defaultable = () => props.a.provider !== "dsh" && props.a.provider !== "agy" && (!nativeConfig() || props.a.provider === "cursor");
  const tags = createMemo(() => profileTags(props.a));
  const [markEditor, setMarkEditor] = createSignal<{ origin: HTMLElement }>();
  // The selected machine, with its profile tag when another profile shares it.
  const where = (profile = m()) => [profile.machine, tags().get(profile.key)].filter(Boolean).join(" ");
  const matches = createMemo(() => {
    const query = moreQuery().trim().toLowerCase();
    return query ? props.a.members.filter(x => [where(x), x.id].some(value => value.toLowerCase().includes(query))) : props.a.members;
  });
  const choose = (key: string) => { setSelectedProfile(key); closeManagement(); clearManagementNotice(); };
  const stepProfile = (event: KeyboardEvent & { currentTarget: HTMLDivElement }) => {
    if (event.altKey || event.ctrlKey || event.metaKey) return;
    const rows = [...event.currentTarget.querySelectorAll<HTMLButtonElement>(".acct-mrow-pick")];
    const at = rows.findIndex((row) => row === event.target);
    // The adjacent Make default buttons keep their own keyboard behavior.
    if (at < 0) return;
    const next = event.key === "ArrowRight" || event.key === "ArrowDown" ? (at + 1) % rows.length
      : event.key === "ArrowLeft" || event.key === "ArrowUp" ? (at + rows.length - 1) % rows.length
      : event.key === "Home" ? 0 : event.key === "End" ? rows.length - 1 : undefined;
    if (next === undefined) return;
    event.preventDefault();
    rows[next].click();
    rows[next].focus();
  };
  return (
    <div class="acct-detail">
      <div class="acct-title">
        <div class="acct-title-main">
          <AgentTile agent={agentKind(props.a.provider)} />
          <span class="sr-only">{AGENT_LABEL[agentKind(props.a.provider)]}</span>
          <AccountGlyph mark={accountBadge(props.a)} size={24} />
          <h2 class="ell" title={props.a.label} aria-label={props.a.label}>{props.a.label}</h2>
          <AgentBadge agent={agentKind(props.a.provider)} />
          <SignPill state={signState(m())} />
          <span class="dim am-hidden" classList={{ shown: accountAppearance(settings, props.a.members).hidden }} title={tr("Hidden on session cards")} aria-label={tr("Hidden on session cards")} aria-hidden={!accountAppearance(settings, props.a.members).hidden}>{tr("Hidden on session cards")}</span>
        </div>
        <div class="acct-title-actions">
          <button class="btn" disabled={managementBusy()} onClick={event=>setMarkEditor({ origin: event.currentTarget })}><Icon name="palette" size={13} />{tr("Color and mark…")}</button>
          <button class="btn" disabled={managementBusy()} onClick={event=>void openCatalog("rename",props.a.key,m().key,event.currentTarget)}><Icon name="pencil" size={13} />{tr("Rename…")}</button>
        </div>
      </div>
      <Show when={markEditor()}>{(editor) => <Suspense><AccountMarkDialog account={props.a} origin={editor().origin} close={() => setMarkEditor(undefined)} /></Suspense>}</Show>
      <div class="acct-identity">
        <Index each={metadata()} fallback={<div class="acct-meta-note muted" data-meta="note" title={identityNote() || tr("Unavailable")} aria-label={`${tr("Identity")}: ${identityNote() || tr("Unavailable")}`}>{identityNote() || tr("Unavailable")}</div>}>
          {(field) => <div class="acct-meta-field"><span class="acct-meta-label" title={field().label}>{field().label}</span><MetadataValue kind={field().kind} label={field().label} value={field().value} /></div>}
        </Index>
      </div>

      <section class="acct-card box">
        <div class="acct-section-head">
          <h3>{tr("Machines")}</h3>
          <Show when={props.a.provider !== "agy" && props.a.provider !== "hermes"}>
            <button class="btn small acct-add" disabled={managementBusy()} onClick={event=>{accountManagement.close();accountSetup.close();accountManagement.clearNotice();accountSetup.clearNotice();void accountDistribution.open(props.a.key,m().key,event.currentTarget);}}><Icon name="plus" size={12} />{tr("Add to machine…")}</button>
          </Show>
        </div>
        {/* One row per profile: the row chooses it; the default is a badge or a separate button beside it. */}
        <div class="acct-mrows" classList={{ defaults: defaultable() }} role="radiogroup" aria-label={tr("Machine profile")} onKeyDown={stepProfile}>
          <For each={shown().map(profile => profile.key)}>{key => {
            const profile = () => props.a.members.find(member => member.key === key)!;
            return <div class="acct-mrow" classList={{ on: key === m().key, off: signState(profile()) !== "in" }}>
              <button class="acct-mrow-pick" role="radio" aria-checked={key === m().key} tabIndex={key === m().key ? 0 : -1} onClick={() => choose(key)}>
                <MachineTile os={osOf(machineCards[profile().host]?.platform)} state={profile().online ? connectionOf(catalog.computers[profile().host]?.status).tile : "offline"} size={22} />
                <MachineLabel alias={profile().machine} dimmed={!profile().online} />
                <ProfileTag tag={tags().get(key)} id={profile().id} />
                <span class="grow" />
                <span class="acct-mstate" data-tone={tone(profile().state)}>{memberStateLabel(profile().state)}</span>
              </button>
              <span class="acct-mrow-default">
                <Show when={profile().is_default} fallback={
                  <Show when={defaultable()}>
                    <button class="btn small" disabled={!profile().online || managementBusy()} title={tr("Use this account for new %1 sessions on %2 when no account is specified. Existing sessions keep their account.", providerName(props.a.provider), profile().machine)} onClick={event=>void openCatalog("default",props.a.key,key,event.currentTarget)}>{tr("Make default")}</button>
                  </Show>
                }>
                  <span class="acct-default" title={tr("Default for new %1 sessions on %2 when no account is chosen", providerName(props.a.provider), profile().machine)}>{tr("Default")}</span>
                </Show>
              </span>
              <button type="button" class="icon-btn acct-remove" disabled={!profile().online || managementBusy()}
                aria-label={tr("Remove %1 from %2", props.a.label, where(profile()))}
                title={tr("Remove from %1…", where(profile()))}
                onClick={event => void openCatalog("remove", props.a.key, key, event.currentTarget, tags().get(key))}>
                <Icon name="trash" size={15} />
              </button>
            </div>;
          }}</For>
        </div>
          <Show when={props.a.members.length > shown().length}>
            <span class="acct-more-anchor">
              <button class="btn small" ref={moreButton} aria-haspopup="dialog" aria-expanded={moreOpen()} onClick={toggleMore}>
                {tr("+%1 more", props.a.members.length - shown().length)}
              </button>
              <Show when={moreOpen()}>
                <div class="acct-more" role="dialog" aria-label={tr("Machines with %1", props.a.label)}
                  onKeyDown={(e) => { if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); closeMore(); } }}>
                  <TextInput class="field" ref={moreInput} type="search" placeholder={tr("Search %1 machines", props.a.members.length)} value={moreQuery()}
                    onInput={(e) => setMoreQuery(e.currentTarget.value)} aria-label={tr("Search machines")} />
                  <div class="acct-more-list">
                    <For each={matches()} fallback={<div class="dim acct-more-empty">{tr("No machine matches.")}</div>}>
                      {(x) => (
                        <button class="acct-more-row" classList={{ on: x.key === m().key, off: signState(x) !== "in" }} onClick={() => { choose(x.key); closeMore(); }}>
                          <MachineTile os={osOf(machineCards[x.host]?.platform)} state={x.online ? connectionOf(catalog.computers[x.host]?.status).tile : "offline"} size={22} />
                          <MachineLabel alias={x.machine} />
                          <ProfileTag tag={tags().get(x.key)} id={x.id} />
                          <span class="grow" />
                          <Show when={x.is_default}><span class="acct-default">{tr("Default")}</span></Show>
                          <span class="dim">{memberStateText(x.state)}</span>
                        </button>
                      )}
                    </For>
                  </div>
                </div>
              </Show>
            </span>
          </Show>
        <div class="acct-status">
          <Status kind={tone(m().state)}>{trText(m().detail)}</Status>
          <Actions>
            <Show when={loginLabel(m())}>{(label) => <button class="btn" disabled={!m().online||!m().installed||managementBusy()} title={m().provider==="dsh"?tr("Save a DeepSeek API key on %1.", m().machine):undefined} onClick={event=>{accountManagement.close();accountManagement.clearNotice();void accountSetup.open(m().provider==="dsh"?"key":"login",event.currentTarget,props.a.key,m().key);}}><Icon name="key-round" size={13} />{label()}</button>}</Show>
            <Show when={!m().installed}><button class="btn" disabled={!m().online||m().provider==="opencode"||managementBusy()} onClick={event=>{accountManagement.close();accountManagement.clearNotice();void accountSetup.open("install",event.currentTarget,props.a.key,m().key);}}><Icon name="download" size={13} />{tr("Install agent…")}</button></Show>
            <Show when={m().provider==="dsh"&&m().installed&&m().harness?.update}>{(update) => <button class="btn" disabled={!m().online||managementBusy()} title={tr("Installed: DeepSeek Harness %1", m().harness!.version)} onClick={event=>{accountManagement.close();accountManagement.clearNotice();void accountSetup.open("install",event.currentTarget,props.a.key,m().key);}}><Icon name="download" size={13} />{tr("Update DeepSeek Harness to %1…", update())}</button>}</Show>
            <Show when={m().provider==="dsh"&&m().installed&&m().harness?.note}>{(note) => <span class="dim" title={note()}>{tr("DeepSeek Harness %1", m().harness!.version)}</span>}</Show>
            <Show when={m().opencode?.stopped}>
              <button class="btn" disabled={!m().online||managementBusy()} onClick={event=>{accountManagement.close();accountManagement.clearNotice();void accountSetup.open("start",event.currentTarget,props.a.key,m().key);}}><Icon name="play" size={13} />{tr("Start OpenCode on %1", m().machine)}</button>
            </Show>
            <Show when={m().id==="native-opencode"&&!!m().home&&m().online}>
              <button class="btn" disabled={managementBusy()} onClick={()=>{setBindNotice("");setBindPrompt({host:m().host,machine:m().machine,home:m().home});}}><Icon name="link" size={13} />{tr("Bind existing conversation…")}</button>
            </Show>
          </Actions>
        </div>
        <Show when={m().opencode}>{(oc) => (
          <>
            <Show when={oc().providers.length}>
              <div class="acct-oc" aria-label={tr("OpenCode providers")}>
                <For each={oc().providers}>{(p) => (
                  <div class="acct-oc-row"><span class="grow">{p.label}</span><span class="muted tabular">{p.models}</span><span class="dim">{p.connection}</span></div>
                )}</For>
              </div>
            </Show>
            <Show when={oc().truncated}><p class="dim">{tr("Showing the first %1 providers.", oc().providers.length)}</p></Show>
            <Show when={oc().stale_catalog_at !== null}>
              <p class="dim">{tr("Last known catalog from %1.", new Date(oc().stale_catalog_at! * 1000).toLocaleString(undefined, { dateStyle: "short", timeStyle: "short" }))}</p>
            </Show>
          </>
        )}</Show>
      </section>
      <section class="acct-card acct-settings box">
        <div class="acct-section-head">
          <h3>{tr("Session defaults")}</h3>
          <Show when={props.a.members.length > 1}><span class="muted ell" title={where()}>{tr("Profile on %1", where())}</span></Show>
        </div>
        <div class="acct-setting">
          <span title={trText(m().permission_hint)}>
            {perComputer() ? tr("Permissions on %1:", m().machine) : tr("Permissions:")} <b classList={{ danger: m().permission === "bypass" }}>{trText(m().permission_label)}</b>
            <span class="muted acct-src">{m().permission_default ? tr("Zerus default") : (m().permission_source ? m().permission_source === "zerus" : m().permission_mode === "bypass") ? tr("set in Zerus") : tr("from provider settings")}</span>
          </span>
          <span class="acct-actions">
            <Show when={!perComputer() && props.a.permission_differs && !nativeConfig()}>
              <span class="acct-differs">{tr("Differs between computers")}</span>
            </Show>
            <Show when={!nativeConfig()}><button class="btn small" aria-label={tr("Change permissions")} disabled={!m().online || managementBusy()} title={perComputer() ? tr("Change permission defaults on %1", m().machine) : tr("Change permission defaults on every computer with this account")} onClick={event=>void openCatalog("permissions",props.a.key,m().key,event.currentTarget)}>{tr("Change…")}</button></Show>
          </span>
        </div>
        <Show when={!nativeConfig()}>
          <div class="acct-setting">
            <span class="dim">{perComputer() ? tr("Permissions are kept per computer.") : tr("Permissions are shared by every computer with this account.")}</span>
            <button class="btn small" disabled={!m().online || managementBusy()} onClick={event=>void openCatalog("scope",props.a.key,m().key,event.currentTarget)}>{perComputer() ? tr("Share across computers…") : tr("Keep per computer…")}</button>
          </div>
        </Show>
        <Show when={m().compact_on_expiry_supported && m().provider === "kimi"}>
          <div class="acct-setting"><span>{tr("Compact after cache expiry")}: <b>{m().compact_on_expiry !== false ? tr("On") : tr("Off")}</b></span><button class="btn small" disabled={!m().online || managementBusy()} onClick={event=>void openCatalog("cache_expiry",props.a.key,m().key,event.currentTarget)}>{tr("Change…")}</button></div>
        </Show>
        <Show when={m().model_supported}>
          <div class="acct-setting">
            <span>{trText(m().model_text)}</span>
            <span class="acct-actions">
              <Show when={props.a.model_differs}>
                <span class="acct-differs">{tr("Differs between computers")}</span>
              </Show>
              <button class="btn small" disabled={!m().online || managementBusy()} onClick={event=>void openCatalog("model",props.a.key,m().key,event.currentTarget)}>{tr("Model and effort…")}</button>
            </span>
          </div>
        </Show>
      </section>
      <Show when={m().id}>
        <button type="button" class="btn" onClick={()=>showProfileUsage(m())}><Icon name="analytics" size={16}/>{tr("Token usage")}</button>
      </Show>
      <UsagePanel a={props.a} />
    </div>
  );
}

/** What names a subscription: the person's label for its key, else the plan's name. */
const subscriptionName = (s: Subscription) => s.label || (s.key_hint ? `${s.name} (${s.key_hint})` : s.name);

/** The status line's tone for a subscription's own state, like a member's (`tone`). */
const subscriptionTone = (state: SubscriptionState): "ok" | "busy" | "muted" | "warn" =>
  state === "ready" ? "ok" : state === "checking" ? "busy" : state === "offline" ? "muted" : "warn";

/** One usage-plan key of one computer: its key tile, what names it, the plan's tier, the machine and its limits. */
function SubscriptionRow(props: { s: Subscription; now: number; selected: boolean }) {
  const on = () => props.selected;
  const tier = () => props.s.usage.identity.plan;
  const pick = () => {
    closeManagement();clearManagementNotice();
    setRequestedProfile(undefined);
    setSelectedSubscription(props.s.key);
  };
  return (
    <button class="acct-row acct-sub-row" classList={{ on: on() }} aria-current={on()} onClick={pick}>
      <span class="acct-av"><Icon name="key-round" size={18} /></span>
      <span class="acct-l1"><b class="ell grow" title={subscriptionName(props.s)}>{subscriptionName(props.s)}</b></span>
      <Show when={tier()}><span class="acct-sub-tier ell">{tier()}</span></Show>
      <span class="row acct-row-tags">
        <span class="row acct-machines"><span class="acct-mchip"><MachineLabel alias={props.s.machine} dimmed={!props.s.online} /></span></span>
      </span>
      {/* The plan's limits in the Overview card's compact meters; the reset shows from 90%. */}
      <Show when={props.s.usage.windows.length}>
        <span class="acct-row-usage"><UsageMeters windows={windowsAt(props.s.usage.windows, props.now)} compact resetFrom={90} /></span>
      </Show>
    </button>
  );
}

/** The picked usage-plan key: which plan it is, how its limits stand, and the actions on the key. */
function SubscriptionDetail(props: { s: Subscription }) {
  const s = () => props.s;
  // The reported tier, else the plan's name when the title alone does not name the plan.
  const plan = () => s().usage.identity.plan || s().name;
  const edit = (action: UsageKeyAction, origin: HTMLButtonElement) => {
    closeManagement();clearManagementNotice();
    void accountUsageKeys.open(s().key, action, origin);
  };
  // The key is edited through its computer's `hgs`, which must be reachable.
  const editable = () => s().online && !managementBusy();
  return (
    <div class="acct-detail">
      <div class="acct-title">
        <div class="acct-title-main">
          <Icon name="key-round" size={16} class="dim" />
          <h2 class="ell" title={subscriptionName(s())} aria-label={subscriptionName(s())}>{subscriptionName(s())}</h2>
        </div>
      </div>
      <Show when={plan() !== subscriptionName(s())}><p class="muted">{tr("Plan: %1", plan())}</p></Show>
      <Show when={(s().key_count ?? 0) > 1 && s().opencode}>
        <p class="muted">{tr("OpenCode sessions show these limits by default. Choose a different key in the session footer.")}</p>
      </Show>
      <div class="acct-status">
        <Show when={s().detail}>{(line) => <Status kind={subscriptionTone(s().state)}>{trText(line())}</Status>}</Show>
        <Actions class="acct-sub-actions">
          <Show when={(s().key_count ?? 0) > 1 && !s().opencode}>
            <button type="button" class="btn" disabled={!editable()} onClick={event => {
              // This button goes away on success, possibly after the reply.
              // Move keyboard focus before the asynchronous changes and leave later navigation alone.
              event.currentTarget.closest(".acct-page")?.querySelector<HTMLElement>(".acct-sub-row[aria-current='true']")?.focus({ preventScroll: true });
              edit("use", event.currentTarget);
            }}>{tr("Set as default for OpenCode limits")}</button>
          </Show>
          <button class="btn" disabled={!editable()} onClick={(event) => edit("replace", event.currentTarget)}><Icon name="key-round" size={13} />{tr("Replace…")}</button>
          <button class="btn danger" disabled={!editable()} onClick={(event) => edit("remove", event.currentTarget)}><Icon name="trash" size={13} />{tr("Remove…")}</button>
        </Actions>
      </div>
      <UsagePanel s={s()} />
    </div>
  );
}

function AccountFilterLabel(props: { label: string; short?: string; icon: string; provider?: string }) {
  return <>
    <span class="acct-filter-icon" style={{ color: props.provider ? `var(--z-agent-${agentKind(props.provider)})` : undefined }}>
      <Show when={props.provider} fallback={<Icon name={props.icon} size={14} />}>
        {(provider) => <ProviderGlyph agent={agentKind(provider())} size={14} />}
      </Show>
    </span>
    <span class="acct-filter-label ell" classList={{ "has-short": !!props.short }}>{props.label}</span>
    <Show when={props.short}><span class="acct-filter-short ell">{props.short}</span></Show>
  </>;
}

function AccountConnection(props: { offline: readonly AccountHost[]; allOffline: boolean; notices: readonly string[] }) {
  const label = () => props.allOffline ? tr("Offline") : props.offline.length ? tr("%1 offline", props.offline.length) : tr("Account updates failed");
  return <details class="acct-connection" onFocusOut={(event) => {
    if (event.relatedTarget instanceof Node && !event.currentTarget.contains(event.relatedTarget)) event.currentTarget.open = false;
  }} onKeyDown={(event) => {
    if (event.key !== "Escape" || !event.currentTarget.open) return;
    event.preventDefault(); event.stopPropagation();
    event.currentTarget.open = false;
    event.currentTarget.querySelector("summary")?.focus();
  }}>
    <summary class="acct-connection-chip" title={label()}>
      <Icon name={props.offline.length ? "wifi-off" : "triangle-alert"} size={14} />
      <span class="ell">{label()}</span>
      <Icon name="chevron-down" size={12} />
    </summary>
    <div class="acct-connection-body">
      <ul>
        <For each={props.offline}>{(host) => <li><b>{host.label}</b><span>{tr("Offline")}</span></li>}</For>
        <For each={props.notices}>{(notice) => <li>{notice}</li>}</For>
      </ul>
      <button type="button" class="btn small" onClick={() => setPage("machines")}><Icon name="monitor" size={14} />{tr("Open Machines")}</button>
    </div>
  </details>;
}

const useAccountsView = viewSlot(() => ({
  query: "", provider: "*", sort: "agent" as AccountSort, list: {} as ListPosition, destination: accountDestination,
}));

export function AccountsScreen() {
  onCleanup(() => { closeManagement(); clearManagementNotice(); });
  // An edit can remove the selected row or change its identity. Never render
  // its result inside the next account or let it alter the list geometry.
  for (const store of [accountManagement, accountSetup, accountDistribution]) {
    createEffect(on(store.notice, text => {
      if (!text) return;
      toast(tr("Agent accounts"), text);
      store.clearNotice();
    }));
  }
  const view = accountsPage;
  const saved = useAccountsView();
  const returning = saved.destination === accountDestination && !requestedProfile();
  const [query, setQuery] = createSignal(returning ? saved.query : "");
  const [provider, setProvider] = createSignal(returning ? saved.provider : "*");
  const [sort, setSort] = createSignal(saved.sort);
  onCleanup(() => Object.assign(saved, { query: query(), provider: provider(), sort: sort(), destination: accountDestination }));
  const accounts = createMemo(() => activeAccounts(view().accounts));
  const providerOptions = createMemo(() => {
    const values = new Set(accounts().map((a) => a.provider));
    if (provider() !== "*") values.add(provider());
    return [...values].sort((a, b) => providerName(a).localeCompare(providerName(b)));
  });
  const filtered = () => !!query().trim() || provider() !== "*" || accountMachine() !== "*" || signFilter() !== "all";
  const changed = () => { closeManagement(); clearManagementNotice(); setSelectedSubscription(undefined); };
  /** "Clear filters": every machine, agent and sign-in state again, and no search (AccountsPage.cpp:315-318). */
  const clearFilters = () => { changed(); setQuery(""); setProvider("*"); setSignFilter("all"); setAccountMachine("*"); };
  const visible = createMemo(() => visibleAccounts({ ...view(), accounts: accounts() }, accountMachine(), { query: query(), provider: provider(), sort: sort(), sign: signFilter() }));
  const counts = createMemo(() => signedCounts(view(), accountMachine()));
  const cards = accountCards(visible);
  // The view also exposes keyless sources as targets for the header's Add key action.
  const planSources = createMemo(() => (view().subscriptions ?? [])
    .filter(s => accountMachine() === "*" || s.host === accountMachine()));
  // Every saved key of the same plan on a computer offers the same Add action.
  const addTargets = createMemo(() => {
    const targets = new Map<string, Subscription>();
    for (const s of planSources()) {
      if (s.key_count == null ? s.key_saved : s.key_count >= 16) continue;
      const key = s.key_count == null ? s.key : [s.host, s.id, "new"].join("\u001f");
      if (!targets.has(key)) targets.set(key, s);
    }
    return [...targets].map(([key, s]) => ({ key, online: s.online, machine: s.machine, name: s.name || s.id }));
  });
  const addTarget = createMemo(() => addTargets().find(s => s.online) ?? addTargets()[0]);
  const plans = createMemo(() => new Map(planSources().filter(s => s.key_saved).map(s => [s.key, s])));
  const pickedSubscription = () => {
    const key = selectedSubscription();
    return key === undefined ? undefined : plans().get(key);
  };
  const offline = createMemo(() => view().hosts.filter((host) => !host.online));
  const allOffline = () => !!offline().length && offline().length === view().hosts.length;
  const connectionIssue = () => offline().length > 0 || view().notices.length > 0;
  const unavailable = () => allOffline() || (view().notices.length > 0 && !view().busy);
  const missingAccounts = () => unavailable() && accounts().length === 0;
  const controlsDisabled = () => !!view().no_hosts;
  const cachedMachineName = () => accounts().flatMap((a) => a.members).find((member) => member.host === accountMachine())?.machine;
  const machineOptions = createMemo(() => {
    const options = [
      { value: "*", label: tr("All machines"), icon: "monitor" },
      ...view().hosts.map((host) => ({ value: host.computer, label: host.label, icon: host.online ? "monitor" : "wifi-off" })),
    ];
    const selected = accountMachine();
    if (!options.some((option) => option.value === selected))
      options.push({ value: selected, label: cachedMachineName() ?? tr("Unavailable"), icon: "wifi-off" });
    return options.map(({ value, label, icon }) => ({ value, textValue: label, label: () => <AccountFilterLabel label={label} short={value === "*" ? tr("Machines") : undefined} icon={icon} /> }));
  });
  const agentOptions = createMemo(() => [
    { value: "*", label: tr("All agents"), provider: undefined },
    ...providerOptions().map((value) => ({ value, label: providerName(value), provider: value })),
  ].map(({ value, label, provider }) => ({ value, textValue: label, label: () => <AccountFilterLabel label={label} short={value === "*" ? tr("Agents") : undefined} icon="users" provider={provider} /> })));
  const sortOptions = createMemo(() => [
    { value: "agent", label: tr("Agent type, then name"), icon: "list-tree" },
    { value: "name", label: tr("Account name"), icon: "arrow-down" },
  ].map(({ value, label, icon }) => ({ value, textValue: label, label: () => <AccountFilterLabel label={label} icon={icon} /> })));
  const sortLabel = () => sortOptions().find((option) => option.value === sort())?.textValue;
  // The rows' reset times re-render every 15 s; one timer serves every row.
  const now = useNow(15_000);
  let pane: HTMLElement | undefined;
  let list: HTMLDivElement | undefined;
  const layout = keepAccountList(() => list, view, now);
  const reveal = () => {
    layout.cancel();
    list?.querySelector<HTMLElement>(".acct-row.on")?.scrollIntoView({ block: "nearest" });
  };
  // Only deliberate navigation reveals the selection. A catalog or usage
  // update can change even the selected account's key without a gesture.
  createEffect(on([query, provider, accountMachine, sort], reveal));
  // A dashboard snapshot can arrive before the full account catalog.
  rememberList(saved.list, () => list, returning, () => view().snapshot && (cards().size > 0 || plans().size > 0));
  // An Overview card asks for a profile: select its account once it is listed.
  createEffect(() => {
    const key = requestedProfile();
    const account = key ? accounts().find((a) => a.members.some((m) => m.key === key)) : undefined;
    if (!account) return;
    // Explicit account navigation must not be hidden by this pane's text/agent filters.
    setQuery(""); setProvider("*");
    closeManagement();accountManagement.clearNotice();accountUsageKeys.clearNotice();
    setSelectedSubscription(undefined);
    setSelectedAccount(account.key);
    setSelectedProfile(key);
    setRequestedProfile(undefined);
    queueMicrotask(reveal);
  });
  // An Add can finish before the updated view reaches the webview.
  const [awaitingSaved, setAwaitingSaved] = createSignal<string>();
  const [focusAfterEdit, setFocusAfterEdit] = createSignal<{ subscription: string; action: "add" | "remove" }>();
  createEffect(on(accountUsageKeys.prompt, (prompt) => {
    if (prompt) setFocusAfterEdit(undefined);
  }, { defer: true }));
  createEffect(on(accountUsageKeys.applied, (applied) => {
    const prompt = accountUsageKeys.prompt();
    if (!applied || !prompt || (prompt.action !== "add" && prompt.action !== "remove")) return;
    const subscription = accountUsageKeys.savedRow() ?? prompt.subscription;
    setFocusAfterEdit({ subscription, action: prompt.action });
    if (prompt.action === "add") {
      setQuery("");
      setAwaitingSaved(subscription);
      setSelectedSubscription(subscription);
    }
  }, { defer: true }));
  // Clear a pick that is no longer listed, except while its successful Add is arriving.
  createEffect(() => {
    const key = selectedSubscription();
    if (key !== undefined && !pickedSubscription()) {
      if (key === awaitingSaved() && planSources().some(s => s.key === key || key.startsWith(`${s.host}\u001f${s.id}\u001f`))) return;
      setSelectedSubscription(undefined);
    }
    setAwaitingSaved(undefined);
  });
  // The dialog may close before the view adds its focus target or removes its origin.
  createEffect(() => {
    const edit = focusAfterEdit();
    if (!edit) return;
    const adding = edit.action === "add";
    const source = planSources().find(s => s.key === edit.subscription);
    if (!!source?.key_saved !== adding) return;
    queueMicrotask(() => {
      if (focusAfterEdit() !== edit || !pane?.isConnected) return;
      setFocusAfterEdit(undefined);
      const active = document.activeElement;
      if (active && active !== document.body && active.isConnected && !active.matches("[data-usage-key-add]")) return;
      if (adding && selectedSubscription() !== edit.subscription) return;
      const selector = adding ? ".acct-sub-row[aria-current='true']" : "[data-usage-key-add]";
      pane.querySelector<HTMLElement>(selector)?.focus();
    });
  });
  // A stale profile must never transfer controls to another member of the
  // same account. Wait for the requested key or a deliberate new selection.
  const profileMissing = createMemo(() => {
    const key = requestedProfile() ?? selectedProfile();
    return !!key && !!accounts().length && !accounts().some(a => a.members.some(m => m.key === key));
  });
  const current = createMemo(() => pickedSubscription() || profileMissing() ? undefined
    : visible().find((a) => a.members.some(m => m.key === selectedProfile()))
      ?? visible().find((a) => a.key === selectedAccount())
      ?? visible()[0]);
  const filterName = () => view().hosts.find((h) => h.computer === accountMachine())?.name ?? cachedMachineName() ?? tr("Unavailable");
  let details: HTMLDivElement | undefined;
  createEffect(on(() => pickedSubscription()?.key ?? current()?.key, () => {
    if (details) details.scrollTop = 0;
  }));
  const step = (e: KeyboardEvent) => {
    const rows = [...(list?.querySelectorAll<HTMLButtonElement>(".acct-row") ?? [])];
    const at = rows.findIndex((r) => r === document.activeElement);
    const next = e.key === "ArrowDown" ? at + 1 : e.key === "ArrowUp" ? at - 1 : e.key === "Home" ? 0 : e.key === "End" ? rows.length - 1 : undefined;
    if (next === undefined || !rows.length) return;
    e.preventDefault();
    layout.cancel();
    const row = rows[Math.max(0, Math.min(rows.length - 1, next))];
    row.focus();
    row.click();
  };
  return (
    <div class="catalog-layout acct-page">
      <CatalogSidebar ref={element => { pane = element; }} class="acct-pane" label={tr("Agent accounts")}>
        <div class="acct-panel">
          <div class="acct-toolbar">
            <CatalogHeader class="acct-head" title={tr("Accounts")}>
              <span class="grow" />
              <button type="button" class="icon-btn acct-refresh" aria-label={tr("Refresh accounts")} aria-busy={view().busy} disabled={view().busy || managementBusy()}
                title={view().busy ? tr("Updating accounts… %1 remaining", view().pending) : tr("Refresh accounts")} onClick={() => void loadAccounts(true)}>
                <Show when={!view().busy} fallback={<Spinner />}><Icon name="refresh-cw" size={16} /></Show>
              </button>
              <button type="button" class="btn primary catalog-add acct-header-add" aria-label={tr("Add account")} title={view().no_hosts ?? (allOffline() ? tr("All machines are offline") : tr("Add account"))}
                disabled={controlsDisabled() || allOffline() || managementBusy()} onClick={event=>{accountManagement.close();accountUsageKeys.close();accountManagement.clearNotice();accountUsageKeys.clearNotice();void accountSetup.open("add",event.currentTarget,"","",accountMachine());}}>
                <Icon name="add" size={16} /><span>{tr("Add account")}</span>
              </button>
              <Show when={addTarget()}>{target =>
                <button type="button" class="btn acct-header-add-key" data-usage-key-add aria-label={tr("Add key")}
                  title={target().online ? tr("Add key") : tr("%1 is offline.", target().machine)}
                  disabled={!target().online || managementBusy()} onClick={event => {
                    closeManagement(); clearManagementNotice();
                    void accountUsageKeys.open(target().key, "add", event.currentTarget);
                  }}>
                  <Icon name="key-round" size={16} />
                </button>
              }</Show>
            </CatalogHeader>
            <CatalogSearch label={tr("Search accounts")} value={query()} disabled={controlsDisabled()}
              onChange={value => { changed(); setQuery(value); }}
              openFirst={() => {
                const row = list?.querySelector<HTMLButtonElement>(".acct-row");
                if (row) { layout.cancel(); row.focus(); row.click(); }
              }} />
            <div class="acct-filters">
              <Dropdown class="acct-filter" title={machineOptions().find(option => option.value === accountMachine())?.textValue} aria-label={tr("Machine")} value={accountMachine()} disabled={controlsDisabled()}
                onChange={(value) => { changed(); setAccountMachine(value); }} options={machineOptions()} />
              <Dropdown class="acct-provider-filter" title={agentOptions().find(option => option.value === provider())?.textValue} aria-label={tr("Agent")} value={provider()} disabled={controlsDisabled()}
                onChange={(value) => { changed(); setProvider(value); }} options={agentOptions()} />
              <Dropdown class="acct-sort" aria-label={tr("Sort accounts")} title={sortLabel()} value={sort()} disabled={controlsDisabled()}
                onChange={(value) => { changed(); setSort(value === "name" ? "name" : "agent"); }} options={sortOptions()} />
            </div>
            <div class="acct-signs" role="group" aria-label={tr("Sign-in state")}>
              <button type="button" class="btn small" classList={{ on: signFilter() === "all" }} aria-pressed={signFilter() === "all"} disabled={controlsDisabled()}
                onClick={() => setSignFilter("all")}>{tr("All")}</button>
              <button type="button" class="btn small" classList={{ on: signFilter() === "in" }} aria-pressed={signFilter() === "in"} disabled={controlsDisabled()}
                onClick={() => setSignFilter("in")}>{tr("Signed in %1", counts().in)}</button>
              <button type="button" class="btn small" classList={{ on: signFilter() === "out" }} aria-pressed={signFilter() === "out"} disabled={controlsDisabled()}
                onClick={() => setSignFilter("out")}>{tr("Signed out %1", counts().out)}</button>
            </div>
            <div class="acct-count">
              <span class="muted ell grow tabular" title={view().snapshot ? summaryLine(view(), visible().length) : undefined}>
                <Show when={view().snapshot && !controlsDisabled() && !missingAccounts()}>
                  {visible().length === 1 ? tr("1 account") : tr("%1 accounts", visible().length)}
                </Show>
              </span>
              <Show when={view().busy && view().snapshot && !connectionIssue()}><span class="muted ell">{tr("Updating…")}</span></Show>
              <Show when={connectionIssue()}><AccountConnection offline={offline()} allOffline={allOffline()} notices={view().notices} /></Show>
              <Show when={filtered() && !controlsDisabled()}><button type="button" class="icon-btn small" aria-label={tr("Clear filters")} title={tr("Clear filters")} onClick={clearFilters}><Icon name="x" size={14} /></button></Show>
            </div>
          </div>
          <Show when={accountUsageKeys.notice()}>{(text) => <Status kind="ok">{trText(text())}</Status>}</Show>
          <div class="acct-scroll" ref={list} onKeyDown={step} onScroll={layout.onScroll}>
            <Show when={!view().no_hosts}>
              {/* Two lists of their own: the accounts, then the subscriptions under their caption. */}
              <div role="list" aria-label={tr("Agent accounts")}>
                <Show when={view().snapshot || unavailable()} fallback={<div class="acct-loading muted" role="status">{tr("Loading accounts…")}</div>}>
                  <Show when={visible().length} fallback={<Show when={!missingAccounts()}>
                    <div class="acct-none">
                      <p class="muted">{filtered() && noAccountsMatch(view()) ? tr("No accounts match these filters.") : accountMachine() === "*" ? tr("No accounts.") : tr("No accounts on %1.", filterName())}</p>
                      <Show when={filtered() && noAccountsMatch(view())}><button type="button" class="btn small" onClick={clearFilters}>{tr("Clear filters")}</button></Show>
                    </div>
                  </Show>}>
                    <For each={[...cards().keys()]}>{key => {
                      const account = () => cards().get(key)!;
                      return <div role="listitem" data-view-key={account().key}><AccountRow a={account()} now={now()} selected={current()?.key === account().key} /></div>;
                    }}</For>
                  </Show>
                  <Show when={view().truncated > 0}><p class="dim acct-none">{tr("%1 more accounts are not shown.", view().truncated)}</p></Show>
                </Show>
              </div>
              {/* The Subscriptions list is its own: it follows the machine filter, and a search names accounts only. */}
              <Show when={plans().size && !query().trim()}>
                <p class="acct-sub-head">{tr("Subscriptions")}</p>
                <div role="list" aria-label={tr("Subscriptions")}>
                  <For each={[...plans().keys()]}>{key =>
                    <div role="listitem"><SubscriptionRow s={plans().get(key)!} now={now()} selected={selectedSubscription() === key} /></div>
                  }</For>
                </div>
              </Show>
            </Show>
          </div>
        </div>
      </CatalogSidebar>
      <main class="acct-main">
        <div class="acct-main-scroll" ref={details}>
          <Show when={!view().no_hosts} fallback={
            <div class="empty acct-empty"><Icon name="user-round-cog" size={28} /><h3>{tr("No machine keeps agent accounts")}</h3>
              <p>{view().no_hosts}</p>
              <button class="btn" onClick={() => setPage("machines")}>{tr("Open Machines")}</button></div>
          }>
            <Show when={view().snapshot && pickedSubscription()} fallback={
              <Show when={view().snapshot && current()} fallback={<Show when={missingAccounts()} fallback={
                <Show when={view().snapshot}>
                  <div class="empty acct-empty">
                    <Icon name={filtered() ? "search" : "user-round-cog"} size={28} />
                    <h3>{profileMissing() ? tr("Profile unavailable. Select another account.")
                      : filtered() ? tr("No accounts match these filters.") : tr("Add your first account")}</h3>
                    <Show when={!filtered() && !profileMissing()}><button class="btn primary" disabled={managementBusy() || allOffline()}
                      onClick={event => void accountSetup.open("add", event.currentTarget, "", "", accountMachine())}>
                      <Icon name="add" size={16} />{tr("Add account")}</button>
                    </Show>
                    <Show when={filtered()}>
                      <button class="btn" onClick={clearFilters}>{tr("Clear filters")}</button>
                    </Show>
                  </div>
                </Show>
              }>
                <div class="empty acct-empty"><Icon name={allOffline() ? "wifi-off" : "triangle-alert"} size={28} />
                  <h3>{allOffline() ? tr("All machines are offline") : tr("Account updates failed")}</h3>
                  <button type="button" class="btn" onClick={() => setPage("machines")}>{tr("Open Machines")}</button>
                </div>
              </Show>}>
                {(a) => <Show when={a().key} keyed><Detail a={a()} /></Show>}
              </Show>
            }>
              {(s) => <SubscriptionDetail s={s()} />}
            </Show>
          </Show>
        </div>
      </main>
      <Show when={accountDistribution.prompt()}>{prompt=><Suspense><AccountDistributionDialog prompt={prompt()}/></Suspense>}</Show>
      <Show keyed when={accountSetup.prompt()}>{prompt=><Suspense><AccountSetupDialog prompt={prompt} busy={accountSetup.busy()} close={accountSetup.close} confirm={(values,handle)=>void accountSetup.confirm(values,handle)}/></Suspense>}</Show><Show when={bindNotice()}>{text=><Status kind="ok">{text()}</Status>}</Show>
      <Show when={accountUsageKeys.prompt()}>{prompt => <Suspense>
        <AccountUsageKeyDialog prompt={prompt()} busy={accountUsageKeys.busy()} applied={accountUsageKeys.applied}
          targets={addTargets().filter(t => t.online)}
          changeTarget={(key, handle) => accountUsageKeys.open(key, "add", prompt().origin, handle)}
          close={accountUsageKeys.close} confirm={(values,handle)=>void accountUsageKeys.confirm(values,handle)}/>
      </Suspense>}</Show>
      <Show when={bindPrompt()}>{p=><Suspense><OpenCodeBindDialog host={p().host} machine={p().machine} agentHome={p().home} close={()=>setBindPrompt(null)} bound={(name)=>{setBindPrompt(null);setBindNotice(tr("Existing OpenCode conversation is bound as %1. Native history was preserved.",name));void loadAccounts();}}/></Suspense>}</Show>
      <Show when={accountManagement.prompt()}>{prompt=><Suspense><Switch><Match when={prompt().kind==="permissions" && prompt().permissions}>{editor=><AccountPermissionsDialog prompt={prompt()} editor={editor()} close={accountManagement.close} confirm={(values,handle)=>void accountManagement.confirm(values,handle)}/>}</Match><Match when={prompt().kind==="permissions" || prompt().kind==="model" || prompt().kind==="scope" || prompt().kind==="cache_expiry"}><AccountDefaultsDialog prompt={prompt()} close={accountManagement.close} confirm={(values,handle)=>void accountManagement.confirm(values,handle)}/></Match><Match when={true}><AccountCatalogDialog prompt={prompt()} close={accountManagement.close} confirm={(label,handle)=>void accountManagement.confirm(label,handle)}/></Match></Switch></Suspense>}</Show>
    </div>
  );
}
