import { viewSlot } from "../view-memory";
import { For, Show, createEffect, createMemo, createSignal, onCleanup, type Accessor } from "solid-js";
import { tr, trc } from "../../i18n";
import { accountsPage, activeAccounts, loadAccounts, targetAccountMachine, setRequestedProfile } from "../../store/accounts";
import { agentKind } from "../../store/catalog";
import { setPage } from "../../store/ui";
import { UsageMeters } from "../components/UsageMeter";
import { Icon } from "../lib/icons";
import { steadyTitle } from "../lib/steady-title";
import { TextInput } from "../lib/TextField";
import { accountTooltip, balanceTitle, current, dayTime, pace, summaryText, usageLoading, windowText, type UsageWindow } from "../lib/usage";
import { AgentTile, MachineBadge } from "../sessions/SessionCard";
import { Pager } from "../usage/Pager";
import { OverviewDialog } from "./OverviewDialog";
import { LimitFilters } from "./OverviewLimitFilters";
import { emptySelection, filterLimits, limitRow, orderedLimits, sortKeys, type LimitRow, type Sort } from "./overview-limits";
import { movingRows } from "./overview-motion";
import { accountsNote } from "./overview-ui";

const pageSize = 12;
const directorySize = 24;
const limitOffset = (offset: number, count: number, size: number) => Math.min(offset, Math.max(0, Math.ceil(count / size) - 1) * size);
function manage(key?: string) {
  targetAccountMachine("*");
  setRequestedProfile(key);
  setPage("accounts");
}

const useLimitsView = viewSlot(() => ({
  sort: { key: "risk", desc: true } as Sort, offset: 0, first: undefined as string | undefined,
}));

export function overviewLimits(now: Accessor<number>) {
  const view = createMemo(() => {
    const v = accountsPage();
    return { ...v, accounts: activeAccounts(v.accounts), overview: activeAccounts(v.overview) };
  });
  const saved = useLimitsView();
  const [sort, setSort] = createSignal(saved.sort);
  const [offset, setOffset] = createSignal(saved.offset);
  const [directory, show] = createSignal<"all" | "risk">();
  const rows = createMemo(() => view().overview.map(account => limitRow(account, now())));
  const byId = createMemo(() => new Map(rows().map(r => [r.account.key, r])));
  const sorted = createMemo(() => orderedLimits(rows(), sort()));
  const risk = createMemo(() => rows().filter(r => r.status === "risk").length);
  let first = saved.first;
  createEffect(() => {
    if (!first || !sorted().length) return;
    const index = sorted().findIndex(row => row.account.key === first);
    first = undefined;
    if (index >= 0) setOffset(Math.floor(index / pageSize) * pageSize);
  });
  onCleanup(() => {
    saved.sort = sort();
    saved.offset = limitOffset(offset(), sorted().length, pageSize);
    saved.first = sorted()[saved.offset]?.account.key;
  });
  function order(key: Sort["key"]) {
    first = undefined;
    setSort({ key, desc: key === sort().key ? !sort().desc : key !== "name" && key !== "provider" });
    setOffset(0);
  }
  return { view, sort, order, offset, setOffset, directory, show, sorted, byId, risk, now };
}
type Model = ReturnType<typeof overviewLimits>;

function Order(p: { model: Model; reset?: () => void }) {
  const labels = () => ({ risk: tr("Risk"), name: tr("Name"), provider: tr("Provider"), short: "5h", week: "7d" });
  return <div class="ov-sort" role="group" aria-label={tr("Sort accounts")}>
    <For each={sortKeys}>{key => {
      const active = () => p.model.sort().key === key;
      return <button aria-pressed={active()} title={key === "risk" ? tr("Exhausted limits first, then critical, warning and on track. Missing readings stay last.") : labels()[key]}
        onClick={() => { p.model.order(key); p.reset?.(); }}>
        {labels()[key]}<Show when={active()}><span>{p.model.sort().desc ? "↓" : "↑"}</span></Show>
      </button>;
    }}</For>
  </div>;
}

function WindowValue(p: { w?: UsageWindow; available: boolean; stamp: string }) {
  const reading = createMemo(() => p.w && p.available && current(p.w) ? pace(p.w) : undefined);
  const tip = steadyTitle(() => p.w ? [windowText(p.w, true, 0), p.stamp].filter(Boolean).join("\n") : undefined);
  return <span class="ov-value" data-tone={reading()?.tone} title={tip.title()} onPointerEnter={tip.enter} onPointerLeave={tip.leave}>
    <Show when={p.available && p.w} fallback="—">{w => <>
      <span class="sr-only">{windowText(w(), true, 0)}</span>
      <span aria-hidden="true">{reading() ? Math.round(reading()!.used) + "%" : tr("Refresh")}</span>
      <span class="ov-rails" aria-hidden="true">
        <span><Show when={reading()}>{r => <i style={{ transform: `scaleX(${r().used / 100})` }} />}</Show></span>
        <Show when={reading()?.known}><span><i style={{ transform: `scaleX(${reading()!.elapsed})` }} /></span></Show>
      </span>
    </>}</Show>
  </span>;
}

function AccountLine(p: { row: LimitRow; now: number; open(): void }) {
  const a = () => p.row.account;
  const usage = () => a().installed ? a().usage : { ...a().usage, status: "unavailable" };
  const stamp = () => [p.row.stale ? tr("Account data may be out of date.") : "",
    usage().checked_at ? tr("Updated %1", dayTime(usage().checked_at!, true)) : ""].filter(Boolean).join("\n");
  const tip = steadyTitle(() => [p.row.stale && tr("Account data may be out of date."), accountTooltip(usage(), p.now, true)].filter(Boolean).join("\n"));
  const other = () => !p.row.short && !p.row.week && p.row.windows.length > 0;
  return <button class="ov-acard" data-tone={p.row.tone} data-key={a().key}
    title={tip.title()} onPointerEnter={tip.enter} onPointerLeave={tip.leave} onClick={p.open}>
    <span class="ov-identity">
      <AgentTile agent={agentKind(a().provider)} size={40} />
      <span class="sr-only">{p.row.provider}</span>
      <b class="ell">{a().label}</b>
      <span class="ov-hosts">
        <Show when={p.row.stale}>
          <span class="ov-late" title={stamp()}><Icon name="clock" size={14} /><span class="sr-only">{tr("Account data may be out of date.")}</span></span>
        </Show>
        <For each={p.row.members.slice(0, 3)}>{m => <MachineBadge alias={m.machine} computer={m.host} />}</For>
        <Show when={p.row.members.length > 3}><small>+{p.row.members.length - 3}</small></Show>
      </span>
    </span>
    <Show when={p.row.short || p.row.week} fallback={
      <span class="ov-balance">
        <Show when={other()} fallback={<UsageMeters windows={[]} compact loading={usageLoading(usage())} summary={summaryText(usage())} summaryTitle={balanceTitle(usage())} />}>
          <span class="ell">{p.row.available ? windowText(p.row.windows[0], false) : "—"}</span>
        </Show>
      </span>
    }>
      <WindowValue w={p.row.short} available={p.row.available} stamp={stamp()} />
      <WindowValue w={p.row.week} available={p.row.available} stamp={stamp()} />
    </Show>
  </button>;
}

function Rows(p: { rows: LimitRow[]; model: Model; open(key: string): void }) {
  let list!: HTMLDivElement;
  const keys = movingRows(() => list, () => p.rows.map(r => r.account.key));
  return <div class="ov-account-rows" ref={list}>
    <For each={keys()}>{key =>
      <Show when={p.model.byId().get(key)}>{row =>
        <AccountLine row={row()} now={p.model.now()} open={() => p.open(key)} />
      }</Show>
    }</For>
  </div>;
}

function Directory(p: { model: Model; open(key: string): void }) {
  const m = p.model;
  const [offset, setOffset] = createSignal(0);
  const [query, search] = createSignal("");
  const [filters, apply] = createSignal({ ...emptySelection(), status: m.directory() === "risk" ? ["risk"] : [] });
  const filtered = createMemo(() => filterLimits(m.sorted(), filters(), query()));
  const start = () => limitOffset(offset(), filtered().length, directorySize);
  let scroll!: HTMLDivElement;
  const move = (n: number) => { setOffset(n); scroll.scrollTop = 0; };
  return <OverviewDialog wide title={tr("Account limits")} close={() => m.show(undefined)}>
    <LimitFilters rows={m.sorted()} filters={filters()} risk={m.risk()} apply={f => { apply(f); move(0); }} />
    <div class="ov-directory">
      <div class="tu-line">
        <TextInput class="field" type="search" aria-label={tr("Search accounts")} placeholder={tr("Search accounts")}
          value={query()} onInput={e => { search(e.currentTarget.value); move(0); }} />
        <Pager count={filtered().length} at={start()} size={directorySize} move={move} />
      </div>
      <Order model={m} reset={() => move(0)} />
      <div ref={scroll} class="ov-directory-scroll">
        <Rows model={m} rows={filtered().slice(start(), start() + directorySize)} open={p.open} />
        <Show when={!filtered().length}><p class="ov-empty">{tr("No matches")}</p></Show>
      </div>
    </div>
    <div class="dlg-foot">
      <span class="hint">{tr("The upper bar shows usage. The lower bar shows elapsed time.")}</span>
      <span class="grow" /><button class="su-link" onClick={() => manage()}>{tr("Manage accounts")}<Icon name="chevron-right" size={14} /></button>
    </div>
  </OverviewDialog>;
}

export function OverviewLimits(p: { model: Model }) {
  const m = p.model;
  const [detail, open] = createSignal<string>();
  const total = () => m.sorted().length;
  const offset = () => limitOffset(m.offset(), total(), pageSize);
  const note = createMemo(() => accountsNote(m.view()));
  return <aside class="ov-limits">
    <div class="ov-heading">
      <h2 title={tr("Account limits")} aria-label={tr("Account limits")}>
        <span class="ov-limits-full">{tr("Account limits")}</span>
        <span class="ov-limits-short">{trc("account usage", "Limits")}</span>
      </h2><span class="ov-count">{total()}</span>
      <Show when={m.risk()}><button class="btn tu-coverage" onClick={() => m.show("risk")}>{tr("%1 at risk", m.risk())}</button></Show>
      <span class="grow" />
      <button class="icon-btn" data-tip={tr("Refresh account limits")} aria-label={tr("Refresh account limits")} disabled={m.view().busy} onClick={() => void loadAccounts(true)}>
        <Icon name="refresh-cw" size={15} class={m.view().busy ? "su-spin" : undefined} />
      </button>
      <button class="su-link" onClick={() => total() ? m.show("all") : manage()}>{tr("View all")} <Icon name="chevron-right" size={14} /></button>
    </div>
    <Show when={!note()} fallback={<button class="ov-empty" onClick={() => manage()}>{note()}</button>}>
      <div class="ov-preview">
        <Order model={m} />
        <Rows model={m} rows={m.sorted().slice(offset(), offset() + pageSize)} open={open} />
        <Show when={total() > pageSize}>
          <div class="ov-pages"><Pager count={total()} at={offset()} size={pageSize} move={m.setOffset} /></div>
        </Show>
      </div>
    </Show>
    <Show when={m.view().truncated}><button class="su-link" onClick={() => manage()}>{tr("Manage accounts")}</button></Show>
    <Show when={m.directory()}><Directory model={m} open={open} /></Show>
    <Show when={detail() !== undefined && m.byId().get(detail()!)}>{row =>
      <OverviewDialog title={row().account.label} icon={<AgentTile agent={agentKind(row().account.provider)} size={40} />}
        close={() => open(undefined)}>
        <div class="dlg-body">
          <div class="ov-hosts"><For each={row().members}>{member => <MachineBadge alias={member.machine} computer={member.host} />}</For></div>
          <p class="su-pre">{accountTooltip(row().account.usage, m.now(), true)}</p>
        </div>
        <div class="dlg-foot"><button class="btn primary" onClick={() => manage(row().members[0]?.key)}>{tr("Manage accounts")}</button></div>
      </OverviewDialog>
    }</Show>
  </aside>;
}
