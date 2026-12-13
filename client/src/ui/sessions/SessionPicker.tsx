import { createEffect, createMemo, createSignal, createUniqueId, For, on, onCleanup, Show } from "solid-js";
import { tr } from "../../i18n";
import { catalog } from "../../store/catalog";
import { grouping } from "../../store/organization";
import { TextInput } from "../lib/TextField";
import { Icon } from "../lib/icons";
import { AgentTile, badgeKind, StatusBadge, statusCaption } from "./SessionCard";
import { listRows, membersByGroup } from "./model";
import { candidateScan, exactSessionMatch, type CandidateCursor } from "./session-candidates";
import type { Session } from "./types";
import "../styles/session-picker.css";

const PAGE = 32;
const SCAN_BUDGET = 256;

/** A read-only view of the session list. Selection never opens a session,
 * expands a group or changes sidebar filters. The caller owns submission. */
export function SessionPicker(props: {
  computer: string;
  exclude?: string;
  current?: string;
  disabled?: boolean;
  label: string;
  placeholder: string;
  onSelection: (session: Session | undefined, input: string) => void;
}) {
  const id = createUniqueId();
  let results!: HTMLDivElement;
  const [query, setQuery] = createSignal("");
  const [chosen, setChosen] = createSignal<string>();
  const [candidates, setCandidates] = createSignal<Session[]>([]);
  const [offset, setOffset] = createSignal(0);
  const [more, setMore] = createSignal(false);
  const [searching, setSearching] = createSignal(false);
  const order = createMemo(() => {
    const keys = new Set<string>();
    for (const row of listRows()) if (row.type === "card") keys.add(row.session.key);
    // Keep sessions hidden by the sidebar's filters or collapsed groups
    // selectable in the same project and rank order.
    const members = membersByGroup();
    for (const header of grouping().headers) {
      for (const session of members.get(header.id) ?? []) keys.add(session.key);
    }
    for (const sessions of members.values()) {
      for (const session of sessions) keys.add(session.key);
    }
    return [...keys];
  }, undefined, { equals: (a, b) => a.length === b.length && a.every((key, index) => key === b[index]) });

  // Scan exact matches first, then substrings. Keep one page even for a
  // broad search. Stop after the first row beyond that page.
  createEffect(on([order, query, offset, () => props.computer, () => props.exclude], ([keys, input, start, computer, exclude]) => {
    const needle = input.trim().toLowerCase();
    const found: Session[] = [];
    let exact = !!needle, skip = start;
    let cursor: CandidateCursor | undefined;
    let timer: ReturnType<typeof setTimeout> | undefined;
    setSearching(true);
    const scan = () => {
      const page = candidateScan(keys, catalog.rows, computer, needle, SCAN_BUDGET, cursor, exclude);
      for (const row of page.rows) {
        if (exactSessionMatch(row, needle) !== exact) continue;
        if (skip > 0) { skip--; continue; }
        found.push(row);
        if (found.length > PAGE) break;
      }
      if (found.length <= PAGE && (!page.done || exact)) {
        cursor = page.cursor;
        if (page.done) exact = false;
        timer = setTimeout(scan, 0);
        return;
      }
      if (start && !found.length) { setOffset(Math.max(0, start - PAGE)); return; }
      setCandidates(found.slice(0, PAGE));
      setMore(found.length > PAGE);
      setSearching(false);
    };
    scan();
    onCleanup(() => clearTimeout(timer));
  }));

  const selected = createMemo(() => {
    if (searching()) return;
    if (chosen()) return candidates().find(row => row.sessionId === chosen());
    const needle = query().trim().toLowerCase();
    if (!needle) return;
    const matches = candidates().filter(row => row.sessionId === needle || row.conversationId?.toLowerCase() === needle);
    if (matches.length === 1) return matches[0];
  });
  const active = () => candidates().findIndex(row => row === selected());
  const optionId = (index: number) => id + "-" + index;
  const activeId = () => active() < 0 ? undefined : optionId(active());
  createEffect(() => props.onSelection(selected(), searching() ? "" : query().trim()));
  const changePage = (start: number) => {
    setChosen(undefined);
    setOffset(start);
    results.scrollTop = 0;
  };
  const move = (event: KeyboardEvent) => {
    if (props.disabled || searching() || event.isComposing || !candidates().length) return;
    const step = event.key === "ArrowDown" ? 1 : event.key === "ArrowUp" ? -1 : 0;
    if (!step) return;
    event.preventDefault();
    const last = candidates().length - 1;
    const i = active() < 0 ? (step > 0 ? 0 : last) : Math.max(0, Math.min(last, active() + step));
    setChosen(candidates()[i].sessionId);
    const option = document.getElementById(optionId(i));
    if (event.currentTarget === results) option?.focus({ preventScroll: true });
    option?.scrollIntoView?.({ block: "nearest" });
  };
  return <div class="session-picker">
    <TextInput class="dlg-input" type="search" autofocus role="combobox" aria-expanded="true"
      aria-label={props.placeholder} placeholder={props.placeholder} disabled={props.disabled}
      aria-controls={id} aria-activedescendant={activeId()} aria-autocomplete="list"
      value={query()} onKeyDown={move} onInput={event => {
        setCandidates([]);
        changePage(0);
        setQuery(event.currentTarget.value);
      }} />
    <div ref={results} id={id} class="session-picker-results" role="listbox" aria-label={props.label}
      aria-busy={searching()} onKeyDown={move}>
      <For each={candidates()}>{(session, index) => {
        const picked = () => session === selected();
        return <button id={optionId(index())} type="button" class="session-picker-row" role="option"
          disabled={props.disabled || searching()} aria-selected={picked()}
          tabIndex={active() === index() || (active() < 0 && !index()) ? 0 : -1}
          title={session.name} onClick={() => setChosen(session.sessionId)}>
          <AgentTile agent={session.agent} size={22} />
          <span class="session-picker-label">
            <span class="ell">{session.title}</span>
            <span class="ell dim">{session.name}</span>
          </span>
          <Show when={props.current === session.sessionId}><span class="dim">{tr("Current")}</span></Show>
          <StatusBadge kind={badgeKind(session)} caption={statusCaption(session, false)} phase={session.caption} />
          <span class="session-picker-check"><Show when={picked()}><Icon name="check" size={15} /></Show></span>
        </button>;
      }}</For>
      <Show when={!candidates().length}>
        <p class="session-picker-empty dim" role="status">{searching() ? tr("Loading…")
          : query().trim() ? tr("No matching sessions.") : tr("No other saved session on this computer.")}</p>
      </Show>
    </div>
    <Show when={offset() || more()}>
      <div class="session-picker-paging">
        <button type="button" class="btn small" disabled={!offset() || searching() || props.disabled}
          onClick={() => changePage(offset() - PAGE)}>{tr("Previous")}</button>
        <span class="dim tabular">{offset() + 1}–{offset() + candidates().length}</span>
        <button type="button" class="btn small" disabled={!more() || searching() || props.disabled}
          onClick={() => changePage(offset() + PAGE)}>{tr("Next")}</button>
      </div>
    </Show>
  </div>;
}
