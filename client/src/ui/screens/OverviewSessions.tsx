import { resumeIndex, useFeedReturn } from "./overview-return";
import { Icon } from "../lib/icons";
import { For, Show, batch, createMemo, createSignal, onMount } from "solid-js";
import { tr } from "../../i18n";
import { dayTime } from "../lib/usage";
import { catalog } from "../../store/catalog";
import { sessionTitle } from "../../store/rename";
import { setPage, setSelectedKey, setSubagentOpen } from "../../store/ui";
import { AgentTile, MachineBadge, StatusBadge, attentionCaption, badgeKind, captionText, compactDescription, emphasis } from "../sessions/SessionCard";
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

function SessionLine(p: { id: string; now: number; remember?(button: HTMLButtonElement): void }) {
  // A watch upsert can replace a store row. Keep the button attached to
  // its catalog key and read the current projection for all interactions.
  const row = () => catalog.rows[p.id];
  const open = (event: MouseEvent & { currentTarget: HTMLButtonElement }) => {
    if (!row()) return;
    p.remember?.(event.currentTarget);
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
    const attention = attentionCaption(s);
    if (attention) return attention;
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
      <StatusBadge kind={kind()} caption={caption()} title={attentionCaption(row()) ? captionText(row().caption) : undefined} />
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
  const memory = useFeedReturn();
  const [resume, setResume] = createSignal(memory.position);
  const pageSize = 24;
  let body: HTMLDivElement | undefined;
  const bookmark = (group: number) => {
    const saved = resume();
    return saved?.group === group && saved.expanded === p.expanded ? saved : undefined;
  };
  const open = (group: number) => {
    const saved = bookmark(group);
    const rows = p.groups[group];
    if (!rows.length) return;
    const index = saved ? resumeIndex(rows, saved) : 0;
    setOffset(Math.floor(index / pageSize) * pageSize);
    show(group);
    if (!saved) return;
    const id = rows[index].key;
    queueMicrotask(() => {
      if (!body?.isConnected) return;
      const row = Array.from(body.querySelectorAll<HTMLButtonElement>(".ov-cell")).find(el => el.dataset.key === id);
      if (!row) return;
      body.scrollTop += row.getBoundingClientRect().top - body.getBoundingClientRect().top - saved.delta;
      row.focus({ preventScroll: true });
    });
  };
  const close = () => {
    if (bookmark(detail()!)) { memory.position = undefined; setResume(undefined); }
    show(undefined);
  };
  const remember = (id: string, button: HTMLButtonElement) => {
    const index = all().findIndex(row => row.key === id);
    if (!body || index < 0) return;
    memory.position = { group: detail()!, expanded: p.expanded, id, index, next: all()[index + 1]?.key,
      delta: button.getBoundingClientRect().top - body.getBoundingClientRect().top };
  };
  onMount(() => {
    const saved = resume();
    const back = memory.back;
    memory.back = false;
    if (!saved) return;
    if (!bookmark(saved.group) || !p.groups[saved.group].length) {
      memory.position = undefined;
      setResume(undefined);
      if (back) queueMicrotask(() => {
        const heading = list.querySelectorAll<HTMLElement>(".ov-heading h2")[saved.group];
        heading?.focus({ preventScroll: true });
        heading?.scrollIntoView({ block: "nearest" });
      });
    } else if (back) open(saved.group);
  });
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
        if (key.startsWith("m")) return <button class="su-link ov-more" onClick={() => open(g)}
          title={bookmark(g) ? tr("Continue from the last session") : undefined}>
          {tr("View all %1", count())}
          <Show when={bookmark(g)}><Icon name="clock" size={14} /></Show>
        </button>;
        return <div class="ov-heading">
          <h2 tabindex="-1">{titles()[g]}</h2>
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
      <OverviewDialog wide title={titles()[detail()!]} close={close}>
        <div ref={body} class="dlg-body ov-all-sessions">
          <For each={all().slice(start(), start() + pageSize).map(s => s.key)} fallback={<div class="ov-empty">{empty()[detail()!]}</div>}>
            {id => <SessionLine id={id} now={p.now} remember={button => remember(id, button)} />}
          </For>
        </div>
        <div class="dlg-foot"><Pager at={start()} count={all().length} size={pageSize} move={n => {
          setOffset(n);
          if (body) body.scrollTop = 0;
        }} /></div>
      </OverviewDialog>
    </Show>
  </div>;
}
