import "./outlook.css";
import { For, Show, createMemo, createSignal } from "solid-js";
import { tr, uiLanguage } from "../../i18n";
import { Icon } from "../lib/icons";
import { TextInput } from "../lib/TextField";
import { fromProjected, period, providerName, remaining } from "../lib/usage";
import { bucketDay, clock, dateLabel, stamp } from "./time";
import type { AccountLimit, Allowance, tokenOutlook } from "./forecast";
import { Pager } from "./Pager";
import { AgentTile } from "../sessions/SessionCard";
import { agentKind } from "../../store/catalog";

const percent = (n: number) => {
  const tiny = n > 0 && n < 0.1;
  return (tiny ? "<" : "") + (tiny ? 0.1 : n).toLocaleString(uiLanguage(), { maximumFractionDigits: 1 }) + "%";
};

export function ChartForecast(p: {
  prediction: NonNullable<ReturnType<typeof tokenOutlook>>;
  showFuture: boolean;
  toggle: () => void;
}) {
  const hint = createMemo(() => {
    const prediction = p.prediction;
    if (prediction.kind === "week")
      return tr("Based on %1 full days. Weekends use a separate average when possible.", prediction.sample);
    return prediction.kind === "rolling"
      ? tr("At the recorded pace over the last 24 hours.")
      : tr("At today's pace since midnight.");
  });
  const value = () => (
    <b title={p.prediction.tokens.toLocaleString(uiLanguage()) + " " + tr("Tokens")}>
      ≈{p.prediction.tokens.toLocaleString(uiLanguage(), { notation: "compact", maximumFractionDigits: 1 })}
    </b>
  );
  return (
    <div class="tu-estimate" title={hint()}>
      <Show
        when={p.prediction.kind === "week"}
        fallback={
          <>
            {p.prediction.kind === "rolling" ? tr("Next 24 hours") : tr("By midnight")} {value()}
          </>
        }
      >
        <button
          type="button"
          class="tu-projection-toggle"
          aria-pressed={p.showFuture}
          aria-label={
            tr("Forecast") + " / " + tr("Next 7 days") + " / " + p.prediction.tokens.toLocaleString(uiLanguage())
          }
          onClick={p.toggle}
        >
          {tr("Next 7 days")} {value()}
        </button>
      </Show>
    </div>
  );
}

function windowLabel(row: Allowance, now: number) {
  const w = fromProjected(row.w, now);
  const m = w.minutes;
  if (!m) return period(w);
  const duration = m % 1440 === 0 ? tr("%1d", m / 1440) : m % 60 === 0 ? tr("%1h", m / 60) : tr("%1m", m);
  return w.label ? w.label + " / " + duration : duration;
}

function Quota(p: {
  row: Allowance;
  now: number;
  utc: boolean;
  extra?: boolean;
  count?: number;
  expanded?: boolean;
  toggle?: () => void;
}) {
  const r = () => p.row;
  const danger = () => r().exhausted !== undefined;
  const when = (t: number) => dateLabel(bucketDay(t * 1000, p.utc)) + " " + clock(t * 1000, p.utc);
  const profile = () => r().profile;
  const budget = () => r().daily;
  const hasPace = () => budget() !== undefined && r().pacePerDay !== undefined && r().left > 0;
  // Same units on both sides of the marker, even in the final partial day.
  const rate = () => (r().pacePerDay ?? 0) * Math.min(1, (r().reset - p.now) / 86400);
  const scale = () => Math.max(rate(), budget() ?? 0, 1) * 1.12;
  const estimate = () => r().projected;
  const reset = () => r().reset;
  const window = () => windowLabel(r(), p.now);
  const identity = () => (
    <>
      <AgentTile agent={agentKind(profile().agent)} size={19} />
      <span class="tu-limit-cell">
        <b class="ell">{profile().label}</b>
        <span class="tu-inline">
          <span class="ell">{window()}</span>
          <Show when={p.count}>
            <span class="tu-count">+{p.count}</span>
          </Show>
        </span>
      </span>
    </>
  );
  return (
    <div class="tu-limit-grid tu-limit-row" classList={{ "tu-extra-limit": p.extra, "tu-at-risk": danger() }}>
      <div class="tu-limit-who" title={providerName(profile().agent) + " / " + profile().label + " / " + window()}>
        <Show when={!p.extra} fallback={<span class="tu-sub-window">{window()}</span>}>
          <Show when={p.count} fallback={<div class="tu-inline">{identity()}</div>}>
            <button type="button" class="tu-inline" aria-expanded={p.expanded} onClick={p.toggle}>
              {identity()}
              <Icon name={p.expanded ? "chevron-down" : "chevron-right"} size={14} />
            </button>
          </Show>
        </Show>
      </div>
      <div
        class="tu-limit-cell"
        title={tr("Full account limit. Checked %1", stamp(r().profile.checked! * 1000, p.utc))}
      >
        <b>{tr("%1 used", percent(r().w.used))}</b>
        <span>{tr("%1 left", percent(r().left))}</span>
      </div>
      <div
        class="tu-limit-cell tu-budget"
        title={tr("Remaining quota spread evenly to reset. The line marks the allowance and the bar shows your pace.")}
      >
        <span class="tu-inline">
          <b>{percent(budget() ?? r().left)}</b>
          <span>{budget() === undefined || reset() - p.now <= 86400 ? tr("Until reset") : tr("Daily allowance")}</span>
        </span>
        <Show when={hasPace()}>
          <span class="tu-inline tu-rate" title={tr("Pace %1 / allowance %2", percent(rate()), percent(budget()!))}>
            {tr("Pace %1", percent(rate()))}
            <span class="tu-gauge">
              <i style={{ width: (100 * rate()) / scale() + "%" }} />
              <em style={{ left: (100 * budget()!) / scale() + "%" }} />
            </span>
          </span>
        </Show>
      </div>
      <div
        class="tu-limit-cell tu-demand"
        title={tr("Projected demand at the current pace, as a percentage of the entire limit.")}
      >
        <b>
          <span class="tu-limit-caption">{tr("At reset")} </span>
          {estimate() === undefined ? "—" : (r().w.used === 100 ? "" : "≈") + percent(estimate()!)}
        </b>
        <span title={r().exhausted ? stamp(r().exhausted! * 1000, p.utc) : undefined}>
          {r().w.used === 100
            ? tr("Limit reached")
            : r().exhausted !== undefined
              ? r().exhausted! <= p.now
                ? tr("May be exhausted")
                : tr("Runs out %1", when(r().exhausted!))
              : estimate() === undefined
                ? tr("Too early")
                : tr("On track")}
        </span>
      </div>
      <div class="tu-limit-cell" title={stamp(reset() * 1000, p.utc)}>
        <b>
          <span class="tu-limit-caption">{tr("Resets")} </span>
          {when(reset())}
        </b>
        <span>{remaining((reset() - p.now) / 60)}</span>
      </div>
    </div>
  );
}

const pageSize = 40;

export function AccountLimits(p: {
  accounts: AccountLimit[];
  count: number;
  utc: boolean;
  now: number;
  refresh: () => void;
  refreshing: boolean;
  failed: boolean;
}) {
  const [query, setQuery] = createSignal("");
  const [riskOnly, setRiskOnly] = createSignal(false);
  const [expanded, setExpanded] = createSignal<string>();
  const [offset, setOffset] = createSignal(0);
  let list: HTMLDivElement | undefined;
  const risks = createMemo(() => p.accounts.filter((a) => a.primary.exhausted !== undefined));
  const results = createMemo(() => {
    const rows = riskOnly() ? risks() : p.accounts;
    const search = query().trim().toLowerCase();
    return search
      ? rows.filter(({ primary: { profile } }) =>
          (profile.label + " " + providerName(profile.agent)).toLowerCase().includes(search),
        )
      : rows;
  });
  const at = () => Math.min(offset(), Math.max(0, Math.ceil(results().length / pageSize) - 1) * pageSize);
  const move = (n: number) => {
    if (list) list.scrollTop = 0;
    setOffset(n);
    setExpanded(undefined);
  };
  // Keep the keyed buttons and keyboard focus while the rates refresh.
  const visible = createMemo(
    () =>
      new Map(
        results()
          .slice(at(), at() + pageSize)
          .map((a) => [a.primary.profile.group, a]),
      ),
  );
  return (
    <section class="tu-box tu-limits" aria-label={tr("Account limits")} aria-busy={p.refreshing}>
      <div class="tu-limit-tools">
        <h3 class="tu-inline">
          {tr("Account limits")}
          <span class="tu-count">{p.count}</span>
        </h3>
        <Show when={riskOnly() || (risks().length > 0 && p.accounts.length > 1)}>
          <button
            type="button"
            class="tu-risk-filter tu-inline"
            aria-pressed={riskOnly()}
            onClick={() => {
              setRiskOnly((v) => !v);
              move(0);
            }}
          >
            {tr("At risk")} <span class="tu-count">{risks().length}</span>
          </button>
        </Show>
        <Show when={p.failed || p.accounts.length < p.count}>
          <span role="status" class="tu-inline">
            {p.failed ? tr("Could not refresh account limits") : tr("No recent limits")}
            <Show when={!p.failed && p.accounts.length > 0}>
              <span class="tu-count">{p.count - p.accounts.length}</span>
            </Show>
          </span>
        </Show>
        <div class="tu-limit-controls tu-inline">
          <Show when={p.accounts.length > 5 || query()}>
            <TextInput
              class="field"
              type="search"
              placeholder={tr("Search accounts")}
              aria-label={tr("Search accounts")}
              value={query()}
              onInput={(e) => {
                setQuery(e.currentTarget.value);
                move(0);
              }}
            />
          </Show>
          <Show when={results().length > pageSize}>
            <Pager count={results().length} at={at()} size={pageSize} move={move} />
          </Show>
          <button
            class="icon-btn"
            disabled={p.refreshing}
            onClick={p.refresh}
            aria-label={tr("Refresh all account limits")}
            title={tr("Refresh all account limits")}
          >
            <span class="an-refresh" classList={{ "su-spin": p.refreshing }}>
              <Icon name="refresh-cw" size={14} />
            </span>
          </button>
        </div>
      </div>
      <Show when={p.accounts.length}>
        <div class="tu-limit-list" ref={list}>
          <div class="tu-limit-grid tu-limit-head">
            <span>{tr("Account")}</span>
            <span>{tr("Usage")}</span>
            <span>{tr("Allowance")}</span>
            <span>{tr("At reset")}</span>
            <span>{tr("Resets")}</span>
          </div>
          <For each={[...visible().keys()]} fallback={<div class="tu-limits-empty">{tr("No matches")}</div>}>
            {(key) => {
              const item = () => visible().get(key)!;
              return (
                <div class="tu-limit-group">
                  <Quota
                    row={item().primary}
                    now={p.now}
                    utc={p.utc}
                    count={item().others.length}
                    expanded={expanded() === key}
                    toggle={() => setExpanded((old) => (old === key ? undefined : key))}
                  />
                  <Show when={expanded() === key}>
                    <For each={item().others}>{(r) => <Quota row={r} now={p.now} utc={p.utc} extra />}</For>
                  </Show>
                </div>
              );
            }}
          </For>
        </div>
      </Show>
    </section>
  );
}
