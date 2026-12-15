import { For, Show, batch, createMemo, createSignal } from "solid-js";
import { tr } from "../../i18n";
import { dayTime } from "../lib/usage";
import { catalog } from "../../store/catalog";
import { sessionTitle } from "../../store/rename";
import { setPage, setSelectedKey, setSubagentOpen } from "../../store/ui";
import { AgentTile, MachineBadge, StatusBadge, badgeKind, captionText, compactDescription, emphasis } from "../sessions/SessionCard";
import { showInSessionList } from "../sessions/ShowInList";
import type { Session } from "../sessions/types";
import { Pager } from "../usage/Pager";
import { OverviewDialog } from "./OverviewDialog";
import { movingRows } from "./overview-motion";

const limits = [4, 6, 3];
const titles = () => [tr("Needs attention"), tr("In progress"), tr("Drafts & waiting")];
const empty = () => [tr("Nothing needs your attention."), tr("No sessions in progress."), tr("No drafts or waiting sessions.")];

function age(now: number, time?: number) {
  if (!time) return "";
  const n = Math.max(0, Math.floor(now - time));
  return n < 60 ? tr("%1s", n) : n < 3600 ? tr("%1m", Math.floor(n / 60)) :
    n < 86400 ? tr("%1h", Math.floor(n / 3600)) : tr("%1d", Math.floor(n / 86400));
}

function SessionLine(p: { id: string; now: number }) {
  // A watch upsert can replace a store row. Keep the button attached to
  // its catalog key and read the current projection for all interactions.
  const row = () => catalog.rows[p.id];
  const open = () => {
    if (!row()) return;
    batch(() => {
      setSubagentOpen(undefined);
      setSelectedKey(p.id);
      setPage("sessions");
      showInSessionList();
    });
  };
  const kind = () => badgeKind(row());
  const caption = () => {
    const s = row();
    if (s.reviewLater) return tr("Review later");
    if (kind() === "draft") return tr("Draft");
    if (kind() === "unread" || kind() === "muted-unread") return tr("New reply");
    if (s.status === "attention") {
      if (s.attention === "approval") return tr("Approval");
      if (s.attention === "question") return tr("Needs input");
    }
    if (s.status === "waiting") return tr("Waiting");
    if (s.childAttention && s.status !== "attention") return tr("Needs attention");
    return captionText(s.caption);
  };
  return <Show when={row()}>
    <button class="ov-cell" data-key={p.id} data-emphasis={emphasis(row())}
      title={compactDescription(row()) + "\n" + row().summary}
      onClick={open}>
      <AgentTile agent={row().agent} />
      <span class="ov-copy">
        <span class="ov-title"><b class="ell">{sessionTitle(row())}</b>
          <Show when={row().project}><span class="muted ell">/ {row().project}</span></Show>
        </span>
        <Show when={row().summary && row().summary !== caption()}><span class="ov-summary ell">{row().summary}</span></Show>
      </span>
      <StatusBadge kind={kind()} caption={caption()} />
      <MachineBadge alias={row().machine} computer={row().computer} />
      <span class="ov-age tabular" title={row().updatedAt ? tr("Updated %1", dayTime(row().updatedAt!, true)) : undefined}>{age(p.now, row().updatedAt)}</span>
    </button>
  </Show>;
}

export function OverviewSessions(p: {
  groups: Session[][]; now: number; scroller(): HTMLElement; expanded: boolean; extra: number; scope(value: boolean): void;
}) {
  let list!: HTMLDivElement;
  const [detail, show] = createSignal<number>();
  const [offset, setOffset] = createSignal(0);
  const open = (g: number) => { setOffset(0); show(g); };
  const pageSize = 24;
  const all = createMemo(() => p.groups[detail() ?? 0]);
  const start = () => Math.min(offset(), Math.max(0, Math.ceil(all().length / pageSize) - 1) * pageSize);
  // Headers and sessions share a single keyed list so moving between groups
  // preserves both the focused element and its current animation position.
  const order = movingRows(() => list, () => p.groups.flatMap((rows, i) => [
    "h" + i,
    ...rows.slice(0, limits[i]).map(row => "s" + row.key),
    ...(!rows.length ? ["e" + i] : rows.length > limits[i] ? ["m" + i] : []),
  ]), p.scroller);
  return <div class="ov-feed">
    <div class="ov-exits" inert aria-hidden="true" />
    <div class="ov-live" ref={list}>
      <For each={order()}>{key => {
        if (key.startsWith("s")) return <SessionLine id={key.slice(1)} now={p.now} />;
        const g = Number(key.slice(1));
        const count = () => p.groups[g].length;
        if (key.startsWith("e")) return <div class="ov-empty">{empty()[g]}</div>;
        if (key.startsWith("m")) return <button class="su-link ov-more" onClick={() => open(g)}>{tr("View all %1", count())}</button>;
        return <div class="ov-heading">
          <h2>{titles()[g]}</h2>
          <button class="ov-count" classList={{ hot: g === 0 && count() > 0 }} aria-label={tr("View all %1", titles()[g])}
            disabled={!count()} onClick={() => open(g)}>{count()}</button>
          <Show when={g === 0}>
            <span class="grow" />
            <div class="tu-segment ov-seg" role="group" aria-label={tr("Sessions to show")}>
              <button aria-pressed={!p.expanded} onClick={() => p.scope(false)}>{tr("Main only")}</button>
              <button aria-pressed={p.expanded} onClick={() => p.scope(true)}>{tr("With sub-sessions")}
                <Show when={p.extra > 0 && !p.expanded}><span> +{p.extra}</span></Show>
              </button>
            </div>
          </Show>
        </div>;
      }}</For>
    </div>
    <Show when={detail() !== undefined}>
      <OverviewDialog wide title={titles()[detail()!]} close={() => show(undefined)}>
        <div class="dlg-body ov-all-sessions">
          <For each={all().slice(start(), start() + pageSize).map(s => s.key)} fallback={<div class="ov-empty">{empty()[detail()!]}</div>}>
            {id => <SessionLine id={id} now={p.now} />}
          </For>
        </div>
        <div class="dlg-foot"><Pager at={start()} count={all().length} size={pageSize} move={n => {
          setOffset(n);
          list.parentElement?.querySelector(".ov-all-sessions")?.scrollTo(0, 0);
        }} /></div>
      </OverviewDialog>
    </Show>
  </div>;
}
