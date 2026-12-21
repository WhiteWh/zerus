import { viewSlot } from "../view-memory";
import { AnalyticsScreen, type TokenProps } from "./AnalyticsScreen";
import { Pager } from "./Pager";
import { ChartForecast, AccountLimits } from "./Outlook";
import { historyFloor, limitOutlook, tokenOutlook, weekBands, updateLimits, weeklyReset } from "./forecast";
import { accountsView } from "../../bridge";
import {
  batch,
  For,
  Index,
  Show,
  createEffect,
  createMemo,
  createSignal,
  onCleanup,
  onMount,
  untrack,
  type JSX,
} from "solid-js";
import { tr, uiLanguage } from "../../i18n";
import { agentKind } from "../../store/catalog";
import { headerOf } from "../../store/organization";
import { MachineLabel } from "../components/MachineLabel";
import { ProjectLabel } from "../components/ProjectLabel";
import { AgentTile } from "../sessions/SessionCard";
import { AnchoredPanel, RangePanel } from "../components/RangePanel";
import { TextInput } from "../lib/TextField";
import { Icon } from "../lib/icons";
import { openSettings } from "../screens/settings/sections";
import {
  accountName,
  providers,
  categories,
  dimensions,
  tableSize,
  optionSize,
  type Count,
  type Label,
  type Filters,
  type Group,
  type Query,
  type Result,
  type Coverage,
} from "./report";
import {
  bounds,
  bucketDay,
  caption,
  clock,
  dateLabel,
  defaultInterval,
  presets,
  range,
  stamp,
  valid,
  type Interval,
  type Period,
  revisit,
  type Range,
} from "./time";
import { loader } from "./data";
import { reference } from "./reference";
import { setMenu, setPage } from "../../store/ui";
import { ProfileNameDialog } from "./ProfileNameDialog";
import { accountHint, readAliases } from "./profileLabels";
import type { UsageProfile } from "../../store/ui";
import "./usage.css";

const color = ["#78b6f5", "#bc96ed", "#66cca9", "#eab16e", "#99a5b7"];
const parts = () => [tr("Input"), tr("Output"), tr("Cache read"), tr("Cache write"), tr("Unclassified")];
const titles = () => ({
  session: tr("Sessions"),
  account: tr("Accounts"),
  machine: tr("Machines"),
  project: tr("Projects"),
  provider: tr("Providers"),
  model: tr("Models"),
  component: tr("Categories"),
});
const quick = () => [tr("24 hours"), tr("Today"), tr("Yesterday"), tr("7 days"), tr("30 days")];
const number = (n: Count | undefined) => (n == null ? "—" : n.toLocaleString(uiLanguage()));
const short = (n: number) => n.toLocaleString(uiLanguage(), { notation: "compact", maximumFractionDigits: 1 });
const share = (n: Count | undefined, d: number) =>
  d && n != null ? (n / d).toLocaleString(uiLanguage(), { style: "percent", maximumFractionDigits: 1 }) : "—";
const groups: Group[] = [...dimensions, "component"];
const total = (v: Count[]) => v.reduce<number>((s, n) => s + (n ?? 0), 0);
const empty = (interval: Interval): Query => ({
  time: [],
  interval,
  focus: -1,
  group: "account",
  color: "component",
  filters: {},
  page: 0,
  search: "",
  sort: "total",
  desc: true,
  facet: "account",
  find: "",
  selected: false,
  choices: [],
  offset: 0,
  unknown: tr("Unknown"),
  unassigned: tr("Unassigned"),
});
const enabled = (f: Filters, i: number) => !f.component?.length || f.component.includes(String(i));
function CountBadge(p: { n: number }) {
  return <span class="tu-count">{p.n}</span>;
}
const unassignedHint = () => tr("Zerus could not identify a single account for these tokens. The profile was missing or changed between readings.");

function Entity(p: { k: Group; l: Label; meta?: boolean }) {
  const project = () => headerOf(p.k === "project" ? p.l.id : p.l.project || "");
  return (
    <span class="tu-entity">
      <span class="tu-name" title={p.k !== "account" ? p.l.name : p.l.id ? accountHint(p.l) : unassignedHint()}>
        <Show when={p.k === "account" && (p.l.mark || !p.l.agent)}>
          <span class="tu-mark" style={{ background: p.l.color || "var(--z-color-muted)" }}>
            {p.l.mark || "?"}
          </span>
        </Show>
        <Show when={p.l.agent && (p.k !== "account" || !p.l.mark)}>
          <AgentTile agent={agentKind(p.l.agent)} size={20} />
        </Show>
        <Show
          when={p.k === "machine"}
          fallback={
            <Show
              when={p.k === "project" && project()}
              fallback={<span class="ell">{p.k === "component" ? parts()[Number(p.l.id)] : p.l.name}</span>}
            >
              {(h) => <ProjectLabel project={{ ...h(), folders: [] }} small />}
            </Show>
          }
        >
          <MachineLabel alias={p.l.name} />
        </Show>
      </span>
      <Show when={p.meta && (p.l.machine || p.k === "account" || p.l.project)}>
        <span class="tu-meta">
          <Show when={p.k === "account" && p.l.agent}>
            {(a) => (
              <>
                <Show when={p.l.mark}><AgentTile agent={agentKind(a())} size={18} /></Show>
                {providers[a()] || a()}
              </>
            )}
          </Show>
          <Show when={p.l.machine}>{(m) => <MachineLabel alias={m()} />}</Show>
          <Show when={p.k === "session" && project()}>
            {(h) => <ProjectLabel project={{ ...h(), folders: [] }} small />}
          </Show>
        </span>
      </Show>
    </span>
  );
}
function PeriodPicker(p: { value: Range; anchor: HTMLButtonElement; apply: (r: Range) => void; close: () => void }) {
  const [draft, set] = createSignal(p.value);
  const preset = (period: Period) => set(range(period, Date.now(), draft().utc));
  return (
    <RangePanel
      anchor={p.anchor}
      id="usage"
      title={tr("Date range")}
      min="1970-01-02"
      max={bucketDay(draft().now, draft().utc)}
      fromLabel={tr("From")}
      untilLabel={tr("Through")}
      from={draft().from}
      until={draft().until}
      edit={(k, v) => set((r) => ({ ...r, period: "custom", [k]: v }))}
      presets={quick()}
      active={presets.indexOf(draft().period)}
      stage={(i) => preset(presets[i])}
      valid={valid(draft())}
      invalid={!valid(draft())}
      hint={!valid(draft()) ? tr("Choose up to 30 days.") : undefined}
      close={p.close}
      apply={() => {
        p.apply(draft());
        p.close();
      }}
    >
      <div class="tu-segment">
        <For each={[false, true]}>
          {(utc) => (
            <button
              aria-pressed={draft().utc === utc}
              onClick={() => set((r) => (r.period === "custom" ? { ...r, utc } : range(r.period, Date.now(), utc)))}
            >
              {utc ? "UTC" : tr("Local time")}
            </button>
          )}
        </For>
      </div>
    </RangePanel>
  );
}
function Metric(p: { label: string; value: string; children: JSX.Element }) {
  return (
    <div class="tu-metric">
      <span class="ell">{p.label}</span>
      <b class="ell" title={p.value}>
        {p.value}
      </b>
      <span class="ell">{p.children}</span>
    </div>
  );
}

export default function Analytics(props:{profile?:UsageProfile}) {
  return <AnalyticsScreen profile={props.profile} tokens={TokenUsage} />;
}
interface TokenView {
  scope: string;
  period: Range;
  query: Query;
  labels: Map<string, Label>;
  scroll: number;
  future: boolean;
}

const useTokenView = viewSlot<{ report?: TokenView }>(() => ({}));

function TokenUsage(props:TokenProps) {
  let initial = props.profile;
  // Capture the route before Solid disposes a keyed report on a scope change.
  const direct = props.profileVisit;
  const scope = props.scope;
  const saved = useTokenView();
  const report = !direct && saved.report?.scope === scope ? saved.report : undefined;
  const [r, setRange] = createSignal(report ? revisit(report.period, Date.now()) : range("24h", Date.now()));
  const moved = report && (r().period === "24h" || report.period.from !== r().from || report.period.until !== r().until);
  const [q, setQ] = createSignal(report
    ? { ...report.query, focus: moved ? -1 : report.query.focus }
    : empty(defaultInterval(r())));
  const [aliases, setAliases] = createSignal(readAliases());
  const [editing, setEditing] = createSignal<Label>();
  function accountMenu(e: MouseEvent, k: Group, label: Label) {
    if (k !== "account" || !label.id || label.id === "others") return;
    e.preventDefault();
    e.stopPropagation();
    const rect = (e.currentTarget as HTMLElement).getBoundingClientRect();
    const pointer = e.clientX || e.clientY;
    setMenu({
      x: pointer ? e.clientX : rect.left,
      y: pointer ? e.clientY : rect.bottom,
      items: [{ label: tr("Set display name…"), icon: "pencil", action: () => setEditing(label) }],
    });
  }
  const [response, setResponse] = createSignal<Result>();
  const [meta, setMeta] = createSignal<Coverage>();
  const [busy, setBusy] = createSignal(true),
    [error, setError] = createSignal(false);
  const [panel, setPanel] = createSignal<"dates" | "picker" | "info">();
  const [draft, setDraft] = createSignal<Filters>({});
  const [shown, setShown] = createSignal(r());
  const [appliedQuery, setApplied] = createSignal<Query>();
  const problem=()=>meta()?.sources?.some(s=>s.state==="unavailable"||s.state==="limit");
  const overflow=()=>meta()?.sources?.some(s=>s.state==="limit");
  const remote=()=>props.hosts.length>1 || !!props.hosts[0];
  const [hover, setHover] = createSignal(-1);
  const [now, setNow] = createSignal(Date.now());
  const [showFuture, setShowFuture] = createSignal(report?.future ?? true);
  const [refreshing, setRefreshing] = createSignal(false);
  const [limitError, setLimitError] = createSignal(false);
  const [predictedDay, setPredictedDay] = createSignal(-1);
  let disposed = false;
  onCleanup(() => {
    disposed = true;
  });
  async function refreshLimits() {
    if (refreshing()) return;
    setRefreshing(true);
    setLimitError(false);
    try {
      // Only a deliberate request can start provider checks. Follow the
      // existing two-slot Accounts queue briefly, without a subscription.
      let view = await accountsView(true);
      for (let i = 0; i < 8 && view.busy && !disposed; i++) {
        await new Promise((resolve) => setTimeout(resolve, Math.min(3000, 500 * (i + 1))));
        if (disposed) return;
        view = await accountsView(false);
      }
      if (disposed) return;
      setNow(Date.now());
      setMeta((m) => (m?.limits ? { ...m, limits: updateLimits(m.limits, view.accounts) } : m));
    } catch {
      if (!disposed) setLimitError(true);
    } finally {
      if (!disposed) setRefreshing(false);
    }
  }
  let anchor!: HTMLButtonElement;
  const history: { r: Range; q: Query; scroll: number }[] = [];
  let restore = report?.scroll;
  const [canBack, setBack] = createSignal(false);
  const [source, setSource] = createSignal<ReturnType<typeof loader>>();
  const time = () => appliedQuery()?.time ?? [];
  const hourly = () => (appliedQuery()?.interval ?? defaultInterval(shown())) === "hour";
  const canSwitch = () => shown().period !== "24h" && defaultInterval(shown()) === "hour";
  const multipleDays = () => hourly() && shown().period !== "24h" && shown().from !== shown().until;
  const dayBands = createMemo(() => {
    const bands: { day: string; first: number; hours: number }[] = [];
    if (multipleDays()) {
      const edges = time();
      for (let i = 0; i < edges.length - 1; i++) {
        const day = bucketDay(edges[i], shown().utc);
        const last = bands.at(-1);
        if (last?.day === day) last.hours++;
        else bands.push({ day, first: i, hours: 1 });
      }
    }
    return bands;
  });
  const remember = () => {
    history.push({ r: r(), q: q(), scroll: props.page().scrollTop });
    if (history.length > 32) history.shift();
    setBack(true);
  };
  const patch = (change: Partial<Query>) => setQ((old) => ({ ...old, ...change }));
  const narrow = (change: Partial<Query>) => {
    const old = q();
    const next = { ...old, page: 0, ...change };
    // Only changes to the report belong in history. Picker state can change on its own.
    const fields = ["page", "group", "focus", "filters", "color", "search", "sort", "desc", "interval"] as const;
    if (fields.some((key) => old[key] !== next[key])) remember();
    setQ(next);
  };
  function period(next: Range) {
    const old = r();
    const changed = next.period !== old.period || next.utc !== old.utc || next.from !== old.from || next.until !== old.until;
    if (changed || q().focus >= 0 || q().page !== 0) remember();
    patch({ focus: -1, page: 0, interval: changed ? defaultInterval(next) : q().interval });
    setRange(next);
  }
  function switchInterval(interval: Interval) {
    if (q().interval === interval || busy()) return;
    setHover(-1);
    narrow({ interval, focus: -1 });
  }
  function refresh() {
    setRange(revisit(r(), Date.now()));
  }
  function back() {
    const prev = history.pop();
    if (!prev) return;
    restore = prev.scroll;
    setHover(-1);
    setQ(prev.q);
    setRange(prev.r);
    setBack(!!history.length);
  }
  function open(which: "dates" | "picker" | "info", button: HTMLButtonElement, facet: Group = "account") {
    if (panel() && anchor === button) {
      close();
      return;
    }
    anchor = button;
    if (which === "picker") {
      setDraft(q().filters);
      patch({ facet, offset: 0, find: "", selected: false });
    }
    setPanel(which);
  }
  function close() {
    setPanel(undefined);
    anchor?.focus({ preventScroll: true });
  }
  function select(k: Group, v: string) {
    const filters = { ...q().filters };
    if (k === "component") {
      const a = filters.component || [];
      filters.component = a.includes(v) ? a.filter((id) => id !== v) : [...a, v].sort();
      if (!filters.component.length) delete filters.component;
      narrow({ filters, sort: "total", desc: true });
    } else {
      filters[k] = [v];
      narrow({ filters, group: "session", search: "", sort: "total", desc: true });
    }
  }
  const picked = () => draft()[q().facet] || [];
  function editDraft(values: string[]) {
    const next = { ...draft() };
    if (values.length) next[q().facet] = values;
    else delete next[q().facet];
    setDraft(next);
  }
  const names = new Map<string, Label>(report?.labels);
  onCleanup(() => {
    if (direct) return;
    // Keep only the applied controls and one chip label per dimension. Worker
    // slots, picker drafts, result rows and history belong to the old visit.
    const { interval, filters, group, color, focus, page, search, sort, desc } = q();
    const labels = new Map<string, Label>();
    for (const k of applied()) {
      const key = categoryKey(k, filters[k]![0]);
      const label = names.get(key);
      if (label) labels.set(key, { ...label, slot: undefined });
    }
    saved.report = {
      scope, period: r(), labels, scroll: restore ?? props.page().scrollTop, future: showFuture(),
      query: { ...empty(interval), filters, group, color, focus, page, search, sort, desc },
    };
  });
  const count = () => Object.values(q().filters).reduce((n, v) => n + v.length, 0);
  const applied = () => groups.filter((k) => !!q().filters[k]?.length);
  function remove(k: Group) {
    const f = { ...q().filters };
    delete f[k];
    narrow({ filters: f, sort: "total" });
  }
  const when = (i: number) =>
    time()[i + 1] == null
      ? "—"
      : hourly()
        ? clock(time()[i], shown().utc) + "–" + clock(time()[i + 1], shown().utc)
        : dateLabel(bucketDay(time()[i], shown().utc));
  function focus(i: number) {
    if (busy() || appliedQuery()?.interval !== q().interval) return;
    if (hourly()) {
      narrow({ focus: i === q().focus ? -1 : i });
      return;
    }
    if (shown().from === shown().until) {
      switchInterval("hour");
      return;
    }
    const day = bucketDay(time()[i], shown().utc);
    period({ ...r(), from: day, until: day, period: "custom" });
  }
  createEffect(() => {
    const requested = r(),
      times = bounds(requested);
    let coverage: Coverage | undefined;
    let live = true;
    setSource(undefined);
    setBusy(true);
    setError(false);
    setPredictedDay(-1);
    setHover(-1);
    const failed = () => {
      if (live) {
        setError(true);
        setResponse(undefined);
        setMeta(undefined);
        setBusy(false);
      }
    };
    let worker: ReturnType<typeof loader>;
    try {
      worker = loader((rep, query) => {
        if (!live) return;
        batch(() => {
          // A slot only has meaning within its own worker snapshot.
          if (coverage) {
            setMeta(coverage);
            coverage = undefined;
          }
          setShown(requested);
          setApplied(query);
          setResponse(rep);
          setNow(Date.now());
          setBusy(false);
        });
        if (restore !== undefined) {
          props.page().scrollTop = restore;
          restore = undefined;
        }
      }, failed);
    } catch {
      failed();
      return;
    }
    untrack(
      () =>
        void worker
          .load(times, tr("This machine"),props.hosts)
          .then(async (info) => {
            if (!live) return;
            if (initial && info.salt) {
              const { id: raw, provider: agent, label, machine } = initial;
              const id = (info.machine_id || "local") + ":" + await reference(info.salt, "profile", agent, raw);
              if (!live) return;
              names.set(categoryKey("account", id), { id, agent, name: label || raw, machine });
              patch({ filters: { account: [id] }, group: "session" });
            }
            if(info.salt) initial = undefined;
            coverage = info;
            setSource(worker);
          })
          .catch(failed),
    );
    onCleanup(() => {
      live = false;
      worker.stop();
    });
  });
  createEffect(() => {
    const worker = source();
    if (!worker) return;
    const value = {
      ...q(),
      aliases: aliases(),
      time: bounds(r(), q().interval),
      facet: panel() === "picker" ? q().facet : ("component" as const),
      choices: q().selected ? picked() : [],
      unknown: tr("Unknown"),
      unassigned: tr("Unassigned"),
    };
    const timer = setTimeout(() => worker.query(value), value.find || value.search ? 90 : 0);
    onCleanup(() => clearTimeout(timer));
  });
  onMount(() => {
    const tick = setInterval(() => {
      setNow(Date.now());
      if (!document.hidden && !busy() && !panel() && q().focus < 0 && r().period !== "custom") refresh();
    }, 60000);
    onCleanup(() => clearInterval(tick));
  });
  const result = () => response();
  const chartColor = () => result()?.color ?? "component";
  const totalCount = () => result()?.total.total || 0;
  const measured = () => result()?.total.parts.some((v) => v != null);
  const notice = () => {
    if (error()) return tr("Token usage unavailable. Check hgs and refresh.");
    if (!meta()) return;
    if (overflow()) return tr("Too many groups. Select a shorter period or one computer.");
    if (problem()) return tr("Some computers are unavailable. Check coverage.");
    if (!meta()?.enabled) return remote() ? tr("Detailed collection is off.") : tr("Detailed collection is off on this machine.");
  };
  const full = () => result()?.full;
  const inputs = () => [0, 2, 3].reduce((n, i) => n + (full()?.parts[i] ?? 0), 0);
  const focused = () => appliedQuery()?.focus ?? -1;
  const peak = createMemo(() => {
    const bins = result()?.bins ?? [];
    return focused() >= 0 ? focused() : bins.reduce((best, row, i) => (total(row) > total(bins[best]) ? i : best), 0);
  });
  const peakLabel = () => {
    const label = focused() >= 0 ? tr("Selected hour") : hourly() ? tr("Peak hour") : tr("Peak day");
    return multipleDays() && time()[peak()] != null && (totalCount() || focused() >= 0)
      ? label + ", " + dateLabel(bucketDay(time()[peak()], shown().utc))
      : label;
  };
  const recorded = createMemo(() => (result()?.bins || []).map(total));
  const livePeriod = () => shown().until === bucketDay(now(), shown().utc) && !error();
  const prediction = createMemo(() =>
    livePeriod() && meta() ? tokenOutlook(shown(), time(), recorded(), meta()!, hourly()) : undefined,
  );
  const future = createMemo(() => (showFuture() ? (prediction()?.future ?? []) : []));
  const columns = () => recorded().length + future().length;
  const weeks = createMemo(() => (!hourly() && recorded().length > 7 ? weekBands(time(), shown().utc) : []));
  const weekLabel = (first: string, last: string) => {
    const month = (iso: string) =>
      new Date(iso + "T12:00Z").toLocaleString(uiLanguage(), { month: "short", timeZone: "UTC" }).replace(/\.$/, "");
    const span = first.slice(5, 7) === last.slice(5, 7) ? "" : " " + month(first);
    return Number(first.slice(-2)) + span + "–" + Number(last.slice(-2)) + " " + month(last);
  };
  const limits = createMemo(() => limitOutlook(meta()?.limits ?? [], result()?.limitSlots ?? [], now() / 1000));
  const accountCount = createMemo(() => {
    const groups = new Set<string>();
    for (const i of result()?.limitSlots ?? []) {
      const p = meta()?.limits?.[i];
      if (p && (p.windows.length || ["codex", "claude", "kimi", "agy"].includes(p.agent))) groups.add(p.group);
    }
    return groups.size;
  });
  const resetPosition = createMemo(() => {
    const seconds = accountCount() === 1 && weeklyReset(limits());
    if (!livePeriod() || !seconds || !future().length) return;
    const reset = seconds * 1000;
    const edges = [...time(), ...future().map((d) => d.end)];
    const i = edges.findIndex((t) => t > reset);
    return i > 0 ? ((i - 1 + (reset - edges[i - 1]) / (edges[i] - edges[i - 1])) / columns()) * 100 : undefined;
  });
  const ceiling = createMemo(() => Math.max(1, ...recorded(), ...future().map((d) => d.tokens)));
  const visible = () => categories.filter((i) => i < 4 || result()?.other);
  const ring = createMemo(() => {
    let at = 0;
    const denominator = chartColor() === "component" ? full()?.total : totalCount();
    if (!denominator) return "var(--z-color-divider)";
    const arcs = (result()?.legend || []).map(({ value }, i) => {
      const start = at;
      at += ((value ?? 0) / denominator) * 360;
      return (
        color[i] +
        (chartColor() === "component" && !enabled(q().filters, i) ? "45" : "") +
        " " +
        start +
        "deg " +
        at +
        "deg"
      );
    });
    return "conic-gradient(" + arcs.join(",") + ")";
  });
  const readyChoices = () => {
    const a = appliedQuery(),
      b = q();
    return a?.facet === b.facet && a.find === b.find && a.offset === b.offset && a.selected === b.selected;
  };
  const filterOptions = () =>
    q().facet === "component"
      ? visible()
          .map((i) => ({ id: String(i), name: parts()[i] }))
          .filter(
            (l) => (!q().selected || picked().includes(l.id)) && l.name.toLowerCase().includes(q().find.toLowerCase()),
          )
      : readyChoices()
        ? result()?.choices || []
        : [];
  const binTitle = (i: number) =>
    time()[i + 1] == null ? "" : stamp(time()[i], shown().utc) + " – " + stamp(time()[i + 1], shown().utc);
  const categoryKey = (k: Group, id: string) => k + "\n" + id;
  function showDetail(l: Label) {
    names.set(categoryKey("session", l.id), l);
    narrow({
      filters: { ...q().filters, session: [l.id] },
      group: "account",
      color: "component",
      search: "",
      sort: "total",
      desc: true,
    });
    props.page().scrollTop = 0;
  }
  function choose(k: Group, l: Label) {
    if (k === "session") {
      showDetail(l);
      return;
    }
    names.set(categoryKey(k, l.id), l);
    select(k, l.id);
  }
  return (
    <>
      <Show when={editing()} keyed>
        {(l) => <ProfileNameDialog label={l} alias={aliases()[l.id]} close={() => setEditing(undefined)} saved={setAliases} />}
      </Show>
      <div class="tu-line tu-heading">
        <div class="tu-inline tu-token-title">
          <h3>{tr("Token usage")}</h3>
          <Show when={canBack() || props.profile}>
            <button
              type="button"
              class="btn small tu-back"
              title={canBack() ? tr("Restore the previous date range, filters and grouping") : undefined}
              onClick={() => canBack() ? back() : setPage("accounts")}
            >
              <Icon name="chevron-left" size={13} />
              {canBack() ? tr("Previous view") : tr("Back to Accounts")}
            </button>
          </Show>
        </div>
        <div class="tu-inline tu-period">
          <div class="tu-segment">
            <For each={presets}>
              {(p, i) => (
                <button aria-pressed={p === r().period} onClick={() => period(range(p, Date.now(), r().utc))}>
                  {quick()[i()]}
                </button>
              )}
            </For>
          </div>
          <button
            class="archive-period tu-date"
            title={caption(r()) + " " + (r().utc ? "UTC" : tr("Local time"))}
            aria-haspopup="dialog"
            aria-expanded={panel() === "dates"}
            onClick={(e) => open("dates", e.currentTarget)}
          >
            <Icon name="calendar" size={16} />
            <span class="ell">
              {caption(r())}
              {r().utc ? " UTC" : ""}
            </span>
            <Icon name="chevron-down" size={13} />
          </button>
        </div>
      </div>
      <div class="tu-line tu-tools">
        <div class="tu-inline">
          <button
            class="btn tu-accounts"
            aria-haspopup="dialog"
            aria-expanded={panel() === "picker" && anchor?.classList.contains("tu-accounts")}
            onClick={(e) => open("picker", e.currentTarget)}
          >
            {q().filters.account?.length ? tr("Accounts") : tr("All accounts")}
            <Show when={q().filters.account?.length}>{(n) => <CountBadge n={n()} />}</Show>
            <Icon name="chevron-down" size={13} />
          </button>
          <button
            class="btn"
            aria-haspopup="dialog"
            aria-expanded={panel() === "picker" && !anchor?.classList.contains("tu-accounts")}
            onClick={(e) => open("picker", e.currentTarget, "machine")}
          >
            <Icon name="list-filter" size={14} />
            {tr("Filters")}
            <Show when={count()}>
              <CountBadge n={count()} />
            </Show>
          </button>
          <div class="tu-inline tu-strip">
            <Show when={focused() >= 0 && time()[focused()] != null}>
              <button class="btn" title={binTitle(focused())} onClick={() => narrow({ focus: -1 })}>
                {multipleDays() ? dateLabel(bucketDay(time()[focused()], shown().utc)) + " " : ""}{when(focused())}
                <Icon name="x" size={12} />
              </button>
            </Show>
            <For each={applied()}>
              {(k) => {
                const ids = () => q().filters[k] || [];
                const item = () => {
                  const l = names.get(categoryKey(k, ids()[0]));
                  return l && k === "account" ? accountName(l, aliases()) : l;
                };
                return (
                  <button class="btn" onClick={() => remove(k)}>
                    <Show when={item()} fallback={k === "component" ? parts()[Number(ids()[0])] : titles()[k]}>
                      {(l) => <Entity k={k} l={l()} />}
                    </Show>
                    <Show when={ids().length > 1}>
                      <CountBadge n={ids().length} />
                    </Show>
                    <Icon name="x" size={12} />
                  </button>
                );
              }}
            </For>
          </div>
          <Show when={count() || q().focus >= 0}>
            <button
              class="icon-btn"
              title={tr("Reset filters")}
              aria-label={tr("Reset filters")}
              onClick={() => {
                remember();
                setQ(empty(q().interval));
              }}
            >
              <Icon name="rotate-ccw" size={15} />
            </button>
          </Show>
        </div>
        <div class="tu-inline">
          <button class="btn tu-coverage" title={notice()} onClick={(e) => open("info", e.currentTarget)}>
            <Icon name="info" size={14} />
            {tr("Partial data")}
          </button>
          <button class="icon-btn" title={tr("Refresh")} aria-label={tr("Refresh")} disabled={busy()} onClick={refresh}>
            <span class="an-refresh" classList={{ "su-spin": busy() }}><Icon name="refresh-cw" size={16} /></span>
          </button>
          <button
            class="icon-btn"
            title={tr("Storage")}
            aria-label={tr("Storage")}
            onClick={() => openSettings("files")}
          >
            <Icon name="hard-drive" size={16} />
          </button>
        </div>
      </div>
      <section class="tu-box" classList={{ "tu-initial": busy() && !result() }} aria-busy={busy()}>
        <div class="tu-kpis">
          <Metric label={tr("Recorded tokens")} value={number(measured() ? totalCount() : null)}>
            {q().filters.component?.length
              ? tr("Of %1", number(full()?.total))
              : tr("Assigned %1", share(totalCount() - (result()?.unassigned || 0), totalCount()))}
          </Metric>
          <Metric label={tr("Cache reads / input")} value={share(full()?.parts[2], inputs())}>
            {tr("Total input %1", number([0, 2, 3].some((i) => full()?.parts[i] != null) ? inputs() : null))}
          </Metric>
          <Metric label={tr("Top session")} value={share(result()?.top?.total, totalCount())}>
            <Show when={result()?.top}>
              {(top) => (
                <button class="ell" title={top().label.name} onClick={() => showDetail(top().label)}>
                  {top().label.name}
                </button>
              )}
            </Show>
          </Metric>
          <Metric
            label={peakLabel()}
            value={totalCount() || focused() >= 0 ? when(peak()) : "—"}
          >
            <Show when={measured() && result()?.bins[peak()]}>
              {(bin) => (
                <button onClick={() => focus(peak())}>
                  {focused() >= 0 ? tr("Clear hour") : number(total(bin()))}
                </button>
              )}
            </Show>
          </Metric>
        </div>
        <div class="tu-chart">
          <div class="tu-main">
            <div class="tu-line tu-chart-head">
              <div class="tu-chart-caption">
                <Show when={canSwitch()} fallback={<h3>{hourly() ? tr("By hour") : tr("By day")}</h3>}>
                  <div class="tu-segment tu-interval" role="group" aria-label={tr("Chart interval")}>
                    <For each={["hour", "day"] as const}>
                      {(interval) => (
                        <button
                          aria-pressed={q().interval === interval}
                          disabled={busy()}
                          onClick={() => switchInterval(interval)}
                        >
                          {interval === "hour" ? tr("By hour") : tr("By day")}
                        </button>
                      )}
                    </For>
                  </div>
                </Show>
                <Show when={prediction()}>
                  {(value) => (
                    <ChartForecast
                      prediction={value()}
                      showFuture={showFuture()}
                      toggle={() => {
                        setPredictedDay(-1);
                        setShowFuture((v) => !v);
                      }}
                    />
                  )}
                </Show>
              </div>
              <div class="tu-segment">
                <For each={["component", "account", "session", "machine"] as const}>
                  {(k) => (
                    <Show when={k !== "machine" || (result()?.machineCount ?? 0) > 1}>
                      <button aria-pressed={k === chartColor()} onClick={() => patch({ color: k })}>
                        {titles()[k]}
                      </button>
                    </Show>
                  )}
                </For>
              </div>
            </div>
            <div class="tu-plot" classList={{ "tu-multiday": multipleDays() }}>
              <Show when={notice() && !meta()?.entries}>
                <div class="tu-notice" role="status">
                  <span>{notice()}</span>
                  <Show when={remote() || problem()} fallback={
                    <button class="btn" onClick={() => openSettings("files")}>{tr("Storage")}</button>
                  }>
                    <button class="btn" onClick={(e) => open("info", e.currentTarget)}>{tr("Coverage")}</button>
                  </Show>
                </div>
              </Show>
              <For each={[0, 25, 50, 75, 100]}>
                {(p) => (
                  <div class="tu-grid" style={{ bottom: p + "%" }}>
                    <span>{ceiling() === 1 ? "" : short((p * ceiling()) / 100)}</span>
                  </div>
                )}
              </For>
              <For each={dayBands()}>
                {(band) => (
                  <div class="tu-day-band" aria-hidden="true" style={{
                    left: (100 * band.first / (time().length - 1)) + "%",
                    width: (100 * band.hours / (time().length - 1)) + "%",
                  }}>
                    <span>{dateLabel(band.day)}</span>
                  </div>
                )}
              </For>
              <For each={weeks()}>
                {(week, index) => {
                  const days = () => (week.count === 1 ? week.from.slice(-2) : weekLabel(week.from, week.until));
                  const sum = () =>
                    recorded()
                      .slice(week.first, week.first + week.count)
                      .reduce((a, b) => a + b, 0);
                  const label = () => dateLabel(week.from) + " – " + dateLabel(week.until) + " / " + number(sum());
                  return (
                    <div
                      class="tu-week"
                      classList={{
                        alternate: index() % 2 === 1,
                        active: hover() >= week.first && hover() < week.first + week.count,
                        "tip-end": week.first + week.count / 2 > columns() / 2,
                      }}
                      style={{
                        left: (100 * week.first) / columns() + "%",
                        width: (100 * week.count) / columns() + "%",
                      }}
                    >
                      <button
                        aria-label={label()}
                        disabled={busy()}
                        onClick={() => period({ ...shown(), period: "custom", from: week.from, until: week.until })}
                      >
                        <span class="tu-long-week">{days()}</span>
                        <span class="tu-short-week">
                          {week.count === 1 ? week.from.slice(-2) : week.from.slice(-2) + "–" + week.until.slice(-2)}
                        </span>
                        <span class="tu-tiny-week">{Number(week.from.slice(-2))}</span>
                      </button>
                      <span class="tu-week-tip">{label()}</span>
                    </div>
                  );
                }}
              </For>
              <div class="tu-bars">
                <Index each={result()?.bins}>
                  {(values, i) => {
                    const selected = () => i === focused();
                    const visibleTick = () => multipleDays()
                      ? dayBands().some((band) => band.first === i) || ["06", "12", "18"].includes(label())
                      : i % Math.ceil((time().length - 1) / 8) === 0;
                    const label = () =>
                      time()[i] == null
                        ? ""
                        : hourly()
                          ? clock(time()[i], shown().utc).slice(0, shown().period === "24h" ? 5 : 2)
                          : bucketDay(time()[i], shown().utc).slice(-2);
                    return (
                      <button
                        class="tu-bar"
                        aria-pressed={selected()}
                        disabled={time()[i] > shown().now}
                        aria-label={binTitle(i) + " " + number(total(values()))}
                        classList={{
                          ghost: focused() >= 0 && !selected(),
                          partial: time()[i] < shown().now && time()[i + 1] > shown().now,
                          missing: !!meta() && time()[i + 1] <= historyFloor(meta()!),
                        }}
                        onMouseEnter={() => setHover(i)}
                        onMouseLeave={() => setHover(-1)}
                        onFocus={() => setHover(i)}
                        onBlur={() => setHover(-1)}
                        onClick={() => focus(i)}
                      >
                        <span class="tu-stack">
                          <Index each={values()}>
                            {(n, j) => (
                              <i style={{ height: ((n() || 0) / ceiling()) * 100 + "%", background: color[j] }} />
                            )}
                          </Index>
                        </span>
                        <Show when={!weeks().length && visibleTick()}>
                          <small>{label()}</small>
                        </Show>
                      </button>
                    );
                  }}
                </Index>
                <For each={future()}>
                  {(d, i) => (
                    <div
                      class="tu-future"
                      tabindex="0"
                      role="img"
                      aria-label={tr("Forecast") + " / " + dateLabel(d.day) + " / " + number(d.tokens)}
                      onMouseEnter={() => setPredictedDay(i())}
                      onMouseLeave={() => setPredictedDay(-1)}
                      onFocus={() => setPredictedDay(i())}
                      onBlur={() => setPredictedDay(-1)}
                    >
                      <Show when={d.tokens}>
                        <i style={{ height: (100 * d.tokens) / ceiling() + "%" }} />
                      </Show>
                      <Show when={i() === 0}>
                        <span>{tr("Forecast")}</span>
                      </Show>
                    </div>
                  )}
                </For>
              </div>
              <Show when={future()[predictedDay()] && !panel() ? future()[predictedDay()] : undefined}>
                {(d) => (
                  <div class="tu-tooltip left">
                    <b>{dateLabel(d().day)}</b>
                    <div class="tu-line">
                      {tr("Forecast")}
                      <span>≈{number(d().tokens)}</span>
                    </div>
                  </div>
                )}
              </Show>
              <Show when={resetPosition() !== undefined}>
                <div class="tu-reset" style={{ left: resetPosition() + "%" }}>
                  <span>{tr("Resets")}</span>
                </div>
              </Show>
              <Show when={hover() >= 0 && result()?.bins[hover()] && !panel()}>
                <div class="tu-tooltip" classList={{ left: hover() > time().length / 2 }}>
                  <b>{binTitle(hover())}</b>
                  <For each={result()?.legend}>
                    {(item, i) => (
                      <Show when={result()?.bins[hover()]?.[i()] != null}>
                        <div class="tu-line">
                          <span class="ell">
                            {chartColor() === "component"
                              ? parts()[i()]
                              : item.label.id === "others"
                                ? tr("Others")
                                : item.label.name}
                          </span>
                          {number(result()?.bins[hover()]?.[i()])}
                        </div>
                      </Show>
                    )}
                  </For>
                </div>
              </Show>
            </div>
          </div>
          <aside class="tu-legend">
            <div class="tu-line">
              <h3>{chartColor() === "component" ? tr("Token breakdown") : titles()[chartColor()]}</h3>
              <div class="tu-inline">
                <Show when={q().filters.component?.length}>
                  <button
                    class="icon-btn"
                    title={tr("All categories")}
                    aria-label={tr("All categories")}
                    onClick={() => remove("component")}
                  >
                    <Icon name="rotate-ccw" size={14} />
                  </button>
                </Show>
                <button class="icon-btn" aria-label={tr("Details")} onClick={(e) => open("info", e.currentTarget)}>
                  <Icon name="info" size={15} />
                </button>
              </div>
            </div>
            <div class="tu-donut" style={{ background: ring() }}>
              <div>
                <b>{totalCount() ? short(totalCount()) : "—"}</b>
                <small>
                  {chartColor() === "component" && q().filters.component?.length
                    ? share(totalCount(), full()?.total || 0)
                    : tr("Tokens")}
                </small>
              </div>
            </div>
            <div class="tu-keys">
              <Index each={result()?.legend}>
                {(item, i) => (
                  <Show when={chartColor() !== "component" || i < 4 || result()?.other}>
                    <button
                      class="tu-series"
                      onContextMenu={(e) => accountMenu(e, chartColor(), item().label)}
                      classList={{ dim: chartColor() === "component" && !enabled(q().filters, i) }}
                      aria-pressed={chartColor() === "component" && !!q().filters.component?.includes(String(i))}
                      onClick={() => {
                        const k = chartColor();
                        if (item().label.id === "others" && k !== "component") narrow({ group: k, search: "" });
                        else choose(k, item().label);
                      }}
                    >
                      <span class="tu-inline">
                        <i style={{ background: color[i] }} />
                        {item().label.id === "others" ? tr("Others") : <Entity k={chartColor()} l={item().label} />}
                      </span>
                      <b>{number(item().value)}</b>
                      <span>{share(item().value, chartColor() === "component" ? full()?.total || 0 : totalCount())}</span>
                    </button>
                    <Show when={i === 1 && chartColor() === "component"}>
                      <div class="tu-series tu-reason">
                        <span class="ell">↳ {tr("Reasoning")}</span>
                        <b>{number(full()?.reason)}</b>
                        <span>{share(full()?.reason, full()?.total || 0)}</span>
                      </div>
                    </Show>
                  </Show>
                )}
              </Index>
            </div>
          </aside>
        </div>
      </section>
      <Show when={livePeriod() && accountCount() > 0}>
        <AccountLimits
          accounts={limits()}
          count={accountCount()}
          now={now() / 1000}
          utc={shown().utc}
          refreshing={refreshing()}
          refresh={refreshLimits}
          failed={limitError()}
        />
      </Show>
      <section class="tu-box" aria-busy={busy()}>
        <div class="tu-line tu-tabletop">
          <div class="tu-inline">
            <h3>{tr("Breakdown")}</h3>
            <Show when={q().filters.session?.length === 1 && result()?.top}>
              {(top) => <Entity k="session" l={top().label} meta />}
            </Show>
          </div>
          <div class="tu-segment">
            <For each={dimensions}>
              {(k) => (
                <button
                  aria-pressed={q().group === k}
                  onClick={() => narrow({ group: k, search: "", sort: "total", desc: true })}
                >
                  {titles()[k]}
                </button>
              )}
            </For>
          </div>
        </div>
        <div class="tu-line tu-tabletop">
          <TextInput
            historyKey={q().group}
            type="search"
            class="field"
            placeholder={tr("Search rows")}
            aria-label={tr("Search rows")}
            value={q().search}
            onInput={(e) => patch({ search: e.currentTarget.value, page: 0 })}
          />
          <Pager count={result()?.groupCount || 0} at={q().page} size={tableSize} move={(page) => patch({ page })} />
        </div>
        <div class="tu-scroll">
          <table>
            <thead>
              <tr>
                <For each={["name", "total", "share", ...visible().map(String)]}>
                  {(k) => {
                    const sort = k === "share" ? "total" : k;
                    return (
                      <th>
                        <button
                          disabled={!isNaN(+sort) && !enabled(q().filters, +sort)}
                          onClick={() =>
                            patch({ sort, desc: q().sort === sort ? !q().desc : sort !== "name", page: 0 })
                          }
                        >
                          {k === "name"
                            ? titles()[q().group]
                            : k === "total"
                              ? tr("Tokens")
                              : k === "share"
                                ? tr("Share")
                                : parts()[+k]}
                          {k === q().sort ? (q().desc ? " ↓" : " ↑") : ""}
                        </button>
                      </th>
                    );
                  }}
                </For>
              </tr>
            </thead>
            <tbody>
              <Index each={result()?.groups}>
                {(g) => (
                  <tr
                    tabIndex={0}
                    onContextMenu={(e) => accountMenu(e, appliedQuery()!.group, g().label)}
                    onClick={() => choose(appliedQuery()!.group, g().label)}
                    onKeyDown={(e) => {
                      if (e.key === "Enter") choose(appliedQuery()!.group, g().label);
                    }}
                  >
                    <td>
                      <Entity k={appliedQuery()!.group} l={g().label} meta />
                    </td>
                    <td>
                      <b>{number(g().total)}</b>
                    </td>
                    <td>
                      <div class="tu-share">
                        <span>
                          <i style={{ width: (100 * g().total) / (totalCount() || 1) + "%" }} />
                        </span>
                        {share(g().total, totalCount())}
                      </div>
                    </td>
                    <For each={visible()}>{(i) => <td>{number(g().parts[i])}</td>}</For>
                  </tr>
                )}
              </Index>
            </tbody>
          </table>
        </div>
        <Show when={!result()?.groupCount}>
          <div class="tu-empty"><Show when={!busy() || result()} fallback={<span class="an-skeleton" aria-hidden="true" />}>
            {q().search ? tr("No matches") : meta()?.enabled && meta()?.entries === 0 ? tr("Waiting for token usage") : tr("No observations")}
          </Show></div>
        </Show>
      </section>
      <Show when={panel() === "dates"}>
        <PeriodPicker anchor={anchor} value={r()} close={close} apply={period} />
      </Show>
      <Show when={panel() === "info"}>
        <AnchoredPanel anchor={anchor} title={tr("Coverage")} close={close}>
          <div class="tu-line">
            <b>{tr("Coverage")}</b>
            <button class="icon-btn" aria-label={tr("Close")} onClick={close}>
              <Icon name="x" size={14} />
            </button>
          </div>
          <Show when={notice()}>{message => <span class="an-warn">{message()}</span>}</Show>
          <div class="tu-sources">
            <For each={meta()?.sources}>{s=><div class="tu-line">
              <MachineLabel alias={s.host} />
              <span>{s.state==="duplicate"?tr("Already included"):s.state==="unavailable"?tr("Unavailable"):
                s.state==="limit"?tr("Too many groups"):!s.enabled?tr("Collection off"):!s.entries?tr("No observations"):tr("%n days",s.days||0)}</span>
            </div>}</For>
          </div>
          <Show when={(meta()?.trimmed || 0) > 0 && meta()?.trimmed}>
            {(at) => <span>{tr("History trimmed through %1", stamp(at(), r().utc))}</span>}
          </Show>
          <Show when={meta()?.first}>
            {(at) => (
              <div class="tu-line">
                {tr("First observation")}
                {stamp(at(), r().utc)}
              </div>
            )}
          </Show>
          <Show when={meta()?.last}>
            {(at) => (
              <div class="tu-line">
                {tr("Last observation")}
                {stamp(at(), r().utc)}
              </div>
            )}
          </Show>
          <div class="tu-line">
            {tr("Detail retention")}
            {tr("%n days", meta()?.days ?? 0)}
          </div>
          <div class="tu-line" title={unassignedHint()}>
            {tr("Unassigned")}
            {number(result()?.unassigned)}
          </div>
          <div class="tu-line">
            {tr("Output with reasoning detail")}
            {share(full()?.covered, full()?.parts[1] || 0)}
          </div>
          <p>
            {tr("Reported usage only. Input excludes cache reads and writes. Output includes reasoning. Labels use the current catalog.",
            )}
          </p>
        </AnchoredPanel>
      </Show>
      <Show when={panel() === "picker"}>
        <AnchoredPanel anchor={anchor} title={tr("Filters")} close={close} class="tu-picker">
          <div class="tu-line">
            <b>{tr("Filters")}</b>
            <button class="icon-btn" aria-label={tr("Close")} onClick={close}>
              <Icon name="x" size={16} />
            </button>
          </div>
          <div class="tu-picker-body">
            <nav>
              <For each={groups}>
                {(k) => (
                  <button
                    class="archive-preset"
                    aria-pressed={q().facet === k}
                    onClick={() => patch({ facet: k, find: "", selected: false, offset: 0 })}
                  >
                    {titles()[k]}
                    <Show when={draft()[k]?.length}>{(n) => <CountBadge n={n()} />}</Show>
                  </button>
                )}
              </For>
            </nav>
            <div class="tu-options">
              <div class="tu-line">
                <TextInput
                  historyKey={q().facet}
                  class="field"
                  placeholder={tr("Search")}
                  aria-label={tr("Search")}
                  type="search"
                  value={q().find}
                  onInput={(e) => patch({ find: e.currentTarget.value, offset: 0 })}
                />
                <button
                  class="btn"
                  aria-pressed={q().selected}
                  onClick={() => patch({ selected: !q().selected, offset: 0 })}
                >
                  {tr("Selected")}
                  <CountBadge n={picked().length} />
                </button>
              </div>
              <div class="tu-choices">
                <Index each={filterOptions()}>
                  {(l) => (
                    <label>
                      <input
                        type="checkbox"
                        checked={picked().includes(l().id)}
                        onChange={(e) => {
                          names.set(categoryKey(q().facet, l().id), l());
                          editDraft(
                            e.currentTarget.checked ? [...picked(), l().id] : picked().filter((id) => id !== l().id),
                          );
                          if (q().selected) patch({ offset: 0 });
                        }}
                      />
                      <Entity k={q().facet} l={l()} meta />
                    </label>
                  )}
                </Index>
              </div>
              <div class="tu-line">
                <button
                  class="btn"
                  onClick={() => {
                    editDraft([]);
                    patch({ offset: 0, selected: false });
                  }}
                >
                  {tr("Clear")}
                </button>
                <Pager
                  count={q().facet === "component" ? filterOptions().length : result()?.optionCount || 0}
                  at={q().offset}
                  size={optionSize}
                  move={(offset) => patch({ offset })}
                />
              </div>
            </div>
          </div>
          <div class="tu-line">
            <button
              class="btn"
              onClick={() => {
                setDraft({});
                patch({ offset: 0, find: "", selected: false });
              }}
            >
              {tr("Reset all")}
            </button>
            <button
              class="btn primary"
              onClick={() => {
                narrow({ filters: draft(), sort: "total", desc: true, selected: false, find: "", offset: 0 });
                close();
              }}
            >
              {tr("Apply")}
            </button>
          </div>
        </AnchoredPanel>
      </Show>
    </>
  );
}
