import { For, Index, Show, createMemo, createSignal, onCleanup } from "solid-js";
import { tr } from "../../i18n";
import { agentKind } from "../../store/catalog";
import { AnchoredPanel } from "../components/RangePanel";
import { Icon } from "../lib/icons";
import { TextInput } from "../lib/TextField";
import { AgentTile, MachineBadge } from "../sessions/SessionCard";
import { Pager } from "../usage/Pager";
import { facets, countSelected, emptySelection, type Facet, type Selection, type LimitRow } from "./overview-limits";

const titles = () => ({ account: tr("Accounts"), provider: tr("Providers"), machine: tr("Machines"), status: tr("Limit status") });
const states = () => ({ risk: tr("At risk"), normal: tr("On track"), none: tr("No live limits") });

type Option = { id: string; label: string; row?: LimitRow };
function options(rows: LimitRow[], key: Facet) {
  const items = new Map<string, Option>();
  for (const row of rows) {
    const a = row.account;
    if (key === "account") items.set(a.key, { id: a.key, label: a.label, row });
    if (key === "provider") items.set(a.provider, { id: a.provider, label: row.provider });
    if (key === "machine") for (const m of row.members) items.set(m.host, { id: m.host, label: m.machine });
    if (key === "status") items.set(row.status, { id: row.status, label: states()[row.status] });
  }
  return items;
}

function Choice(p: { k: Facet; option: Option; meta?: boolean }) {
  const provider = () => p.k === "provider" ? p.option.id : p.option.row?.account.provider;
  return <Show when={p.k === "machine"} fallback={<>
    <Show when={provider()}>{id => <AgentTile agent={agentKind(id())} size={p.meta ? 34 : 20} />}</Show>
    <span class="tu-entity">
      <span class="tu-name"><span class="ell" title={p.option.label}>{p.option.label}</span></span>
      <Show when={p.meta && p.option.row}>{row =>
        <span class="tu-meta">
          <span class="sr-only">{row().provider}</span>
          <For each={row().members}>{m => <MachineBadge alias={m.machine} computer={m.host} />}</For>
        </span>
      }</Show>
    </span>
  </>}><MachineBadge alias={p.option.label} computer={p.option.id} /></Show>;
}

function Picker(p: { rows: LimitRow[]; filters: Selection; start: Facet; anchor: HTMLButtonElement; apply(f: Selection): void; close(): void }) {
  const [key, setKey] = createSignal(p.start);
  const [draft, setDraft] = createSignal(p.filters);
  const [find, search] = createSignal("");
  const [selected, only] = createSignal(false);
  const [offset, setOffset] = createSignal(0);
  const size = 10;
  const picked = () => draft()[key()];
  const change = (values: string[]) => setDraft({ ...draft(), [key()]: values });
  const choices = createMemo(() => {
    const term = find().trim().toLowerCase();
    return [...options(p.rows, key()).values()].filter(o =>
      (!selected() || picked().includes(o.id)) && (o.row?.search ?? o.label.toLowerCase()).includes(term))
      .sort((a, b) => a.label.localeCompare(b.label));
  });
  const at = () => Math.min(offset(), Math.max(0, Math.ceil(choices().length / size) - 1) * size);
  const reset = () => { only(false); search(""); setOffset(0); };
  const anchor = p.anchor;
  onCleanup(() => { if (anchor.isConnected) anchor.focus({ preventScroll: true }); });
  return <AnchoredPanel title={tr("Filters")} class="tu-picker ov-picker" anchor={p.anchor}
    mount={p.anchor.closest("dialog") ?? undefined} close={p.close}>
    <div class="tu-line"><b>{tr("Filters")}</b>
      <button class="icon-btn" aria-label={tr("Close")} onClick={p.close}><Icon name="x" size={16} /></button>
    </div>
    <div class="tu-picker-body">
      <nav><For each={facets}>{k =>
        <button class="archive-preset" aria-pressed={key() === k} onClick={() => { setKey(k); reset(); }}>{titles()[k]}
          <Show when={draft()[k].length}>{n => <span class="tu-count">{n()}</span>}</Show>
        </button>
      }</For></nav>
      <div class="tu-options">
        <div class="tu-line">
          <TextInput class="field" historyKey={key()} type="search" aria-label={tr("Search")} placeholder={tr("Search")}
            value={find()} onInput={e => { search(e.currentTarget.value); setOffset(0); }} />
          <button class="btn" aria-pressed={selected()} onClick={() => { only(!selected()); setOffset(0); }}>
            {tr("Selected")}<span class="tu-count">{picked().length}</span>
          </button>
        </div>
        <div class="tu-choices">
          <Index each={choices().slice(at(), at() + size)} fallback={<span class="muted">{tr("No matches")}</span>}>{o =>
            <label>
              <input type="checkbox" checked={picked().includes(o().id)} onChange={e => {
                change(e.currentTarget.checked ? [...picked(), o().id] : picked().filter(id => id !== o().id));
              }} />
              <Choice k={key()} option={o()} meta />
            </label>
          }</Index>
        </div>
        <div class="tu-line">
          <button class="btn" onClick={() => { change([]); reset(); }}>{tr("Clear")}</button>
          <Pager count={choices().length} at={at()} size={size} move={setOffset} />
        </div>
      </div>
    </div>
    <div class="tu-line">
      <button class="btn" onClick={() => { setDraft(emptySelection()); reset(); }}>{tr("Reset all")}</button>
      <button class="btn primary" onClick={() => { p.apply(draft()); p.close(); }}>{tr("Apply")}</button>
    </div>
  </AnchoredPanel>;
}

export function LimitFilters(p: { rows: LimitRow[]; filters: Selection; risk: number; apply(f: Selection): void }) {
  const [picker, setPicker] = createSignal<{ start: Facet; anchor: HTMLButtonElement }>();
  const count = () => countSelected(p.filters);
  return <div class="tu-inline ov-filters">
    <button class="btn tu-accounts" aria-haspopup="dialog" aria-expanded={picker()?.start === "account"}
      onClick={e => setPicker({ start: "account", anchor: e.currentTarget })}>
      {p.filters.account.length ? tr("Accounts") : tr("All accounts")}<Icon name="chevron-down" size={14} />
    </button>
    <button class="btn" aria-haspopup="dialog" aria-expanded={picker()?.start === "machine"}
      onClick={e => setPicker({ start: "machine", anchor: e.currentTarget })}>
      <Icon name="list-filter" size={14} />{tr("Filters")}<Show when={count()}><span class="tu-count">{count()}</span></Show>
    </button>
    <For each={facets}>{k => <Show when={p.filters[k].length}>{n => {
      const labels = createMemo(() => options(p.rows, k));
      const first = () => labels().get(p.filters[k][0]) ?? { id: p.filters[k][0], label: titles()[k] };
      return <button class="btn" title={p.filters[k].map(id => labels().get(id)?.label).join(", ")}
        aria-label={tr("Remove %1 filter", titles()[k])} onClick={() => p.apply({ ...p.filters, [k]: [] })}>
        <Choice k={k} option={first()} /><Show when={n() > 1}><span class="tu-count">{n()}</span></Show><Icon name="x" size={13} />
      </button>;
    }}</Show>}</For>
    <Show when={count()} fallback={<Show when={p.risk > 0}>
      <button class="btn tu-coverage" onClick={() => p.apply({ ...emptySelection(), status: ["risk"] })}>{tr("%1 at risk", p.risk)}</button>
    </Show>}>
      <button class="icon-btn" aria-label={tr("Reset all")} onClick={() => p.apply(emptySelection())}><Icon name="reset" size={15} /></button>
    </Show>
    <Show when={picker()}>{info => <Picker rows={p.rows} filters={p.filters} start={info().start} anchor={info().anchor}
      apply={p.apply} close={() => setPicker(undefined)} />}</Show>
  </div>;
}
