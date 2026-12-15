import { batch, createEffect, createMemo, createSignal, createUniqueId, For, on, onCleanup, onMount, Show } from "solid-js";
import { tr } from "../../i18n";
import { TextInput } from "../lib/TextField";
import { Icon } from "../lib/icons";
import { AgentTile, badgeKind, StatusBadge, statusCaption } from "./SessionCard";
import { candidateScan, exactSessionMatch, matchesSession, type CandidateCursor } from "./session-candidates";
import type { Session } from "./types";
import "../styles/session-picker.css";

const PAGE = 32;
const SCAN_BUDGET = 256;

/** The caller supplies eligible rows in display order. Dialogs preview a
 * selection and confirm separately. Menus commit only on click or Enter. */
export function SessionPicker(props: {
  sessions: readonly Session[];
  savedOn?: string;
  exclude?: string;
  marker?: (session: Session) => string | undefined;
  showComputer?: boolean;
  disabled?: boolean;
  label: string;
  placeholder: string;
  empty?: string;
  listId?: string;
  value?: Session;
  pinned?: Session;
  unassigned?: boolean;
  onSelection?: (session: Session | undefined, input: string) => void;
  onChoose?: (session: Session | undefined) => void;
  onOpen?: (session: Session) => void;
}) {
  const id = props.listId ?? createUniqueId();
  let results!: HTMLDivElement, search!: HTMLInputElement;
  const [query, setQuery] = createSignal("");
  const [chosen, setChosen] = createSignal<string>();
  const [candidates, setCandidates] = createSignal<Session[]>([]);
  // The catalog can update rows in place. Do not silently select a replacement
  // with the same name or an identical durable ID on another computer.
  const keyOf = (row?: Session) => row ? JSON.stringify([row.key, row.sessionId, row.runId, row.conversationId, row.launchId]) : "";
  const order = createMemo(() => props.sessions, undefined, {
    equals: (a, b) => a.length === b.length && a.every((row, i) => row === b[i]),
  });
  const initialValue = props.value;
  const initial = initialValue ? order().findIndex(row => row.key === initialValue.key) : -1;
  const [offset, setOffset] = createSignal(initial > 0 ? initial - initial % PAGE : 0);
  const [more, setMore] = createSignal(false);
  const [searching, setSearching] = createSignal(false);

  // Search exact matches before substrings. Keep one page and one lookahead
  // row even for a broad search. A new search cancels any pending scan.
  createEffect(on([order, query, offset, () => props.savedOn, () => props.exclude, () => !!props.showComputer],
    ([rows, input, start, computer, exclude, machines]) => {
      const needle = input.trim().toLowerCase();
      const scope = { savedOn: computer, exclude, showComputer: machines };
      const found: Session[] = [];
      let exact = !!needle, skip = start;
      let cursor: CandidateCursor | undefined;
      let timer: ReturnType<typeof setTimeout> | undefined;
      setSearching(true);
      const scan = () => {
        const page = candidateScan(rows, scope, needle, SCAN_BUDGET, cursor);
        const collect = (exactOnly: boolean) => {
          for (const row of page.rows) {
            if (exactSessionMatch(row, needle) !== exactOnly) continue;
            if (skip > 0) { skip--; continue; }
            found.push(row);
            if (found.length > PAGE) break;
          }
        };
        collect(exact);
        if (exact && page.done && !cursor && found.length <= PAGE) {
          collect(false);
          exact = false;
        }
        if (found.length <= PAGE && (!page.done || exact)) {
          cursor = page.cursor;
          if (page.done) exact = false;
          timer = setTimeout(scan, 0);
          return;
        }
        if (start && !found.length) {
          // A live catalog can lose many pages at once. Jump to the last remaining page.
          const last = Math.max(0, start - skip - 1);
          setOffset(last - last % PAGE);
          return;
        }
        setCandidates(found.slice(0, PAGE));
        setMore(found.length > PAGE);
        setSearching(false);
      };
      scan();
      onCleanup(() => clearTimeout(timer));
    }));

  const options = createMemo(() => {
    const rows: (Session | undefined)[] = [...candidates()];
    const needle = query().trim().toLowerCase();
    if (props.pinned && matchesSession(props.pinned, needle, !!props.showComputer)) rows.unshift(props.pinned);
    if (props.unassigned && !needle) rows.unshift(undefined);
    return rows;
  });
  const selected = createMemo(() => {
    if (searching()) return;
    if (props.onChoose) return props.value;
    if (chosen()) return candidates().find(row => keyOf(row) === chosen());
    const needle = query().trim().toLowerCase();
    // A pasted ID can select a row only when all exact matches fit here.
    if (!needle || offset() || (more() && candidates().every(row => exactSessionMatch(row, needle)))) return;
    const matches = candidates().filter(row => row.sessionId?.toLowerCase() === needle || row.conversationId?.toLowerCase() === needle);
    if (matches.length === 1) return matches[0];
  });
  const active = createMemo(() => {
    const key = chosen() ?? keyOf(selected());
    const index = options().findIndex(row => keyOf(row) === key);
    return props.onChoose && chosen() === undefined && index < 0 && options().length ? 0 : index;
  });
  const optionId = (index: number) => id + "-" + index;
  const activeId = () => active() < 0 ? undefined : optionId(active());
  createEffect(on([selected, () => searching() ? "" : query().trim()], ([row, input]) => props.onSelection?.(row, input)));
  // A project confirmation can take space from the results after a click.
  // Keep the picked row visible without scrolling the surrounding dialog.
  const revealActive = () => {
    const row = results.children[active()] as HTMLElement | undefined;
    if (!row) return;
    if (row.offsetTop < results.scrollTop) results.scrollTop = row.offsetTop;
    else if (row.offsetTop + row.offsetHeight > results.scrollTop + results.clientHeight)
      results.scrollTop = row.offsetTop + row.offsetHeight - results.clientHeight;
  };
  createEffect(on(active, revealActive));
  onMount(() => {
    const observer = new ResizeObserver(revealActive);
    observer.observe(results);
    onCleanup(() => observer.disconnect());
  });
  const changePage = (start: number) => {
    setChosen(undefined);
    setOffset(start);
    results.scrollTop = 0;
    search.focus({ preventScroll: true });
  };
  const choose = (row?: Session) => {
    if (props.disabled || searching()) return;
    if (props.onChoose) props.onChoose(row);
    else setChosen(keyOf(row));
  };
  const move = (event: KeyboardEvent) => {
    if (event.isComposing || props.disabled) return;
    if (event.key === "Enter" && event.target === search && (props.onChoose || props.onOpen)) {
      event.preventDefault();
      event.stopPropagation();
      if (searching() || active() < 0) return;
      const row = options()[active()];
      if (row && props.onOpen) props.onOpen(row);
      else choose(row);
      return;
    }
    const step = event.key === "ArrowDown" ? 1 : event.key === "ArrowUp" ? -1 : 0;
    if (!step) return;
    event.preventDefault();
    event.stopPropagation();
    if (searching() || !options().length) return;
    const last = options().length - 1;
    const i = active() < 0 ? (step > 0 ? 0 : last) : Math.max(0, Math.min(last, active() + step));
    setChosen(keyOf(options()[i]));
    const option = document.getElementById(optionId(i));
    if (event.currentTarget === results) option?.focus({ preventScroll: true });
  };
  return <div class="session-picker">
    <TextInput ref={search} class="dlg-input" type="search" autofocus data-initial role="combobox" aria-expanded="true"
      aria-label={props.placeholder} placeholder={props.placeholder} disabled={props.disabled}
      aria-controls={id} aria-activedescendant={activeId()} aria-autocomplete="list"
      value={query()} onKeyDown={move} onInput={event => {
        if (event.currentTarget.value === query()) return;
        batch(() => {
          setCandidates([]);
          setMore(false);
          changePage(0);
          setQuery(event.currentTarget.value);
        });
      }} />
    <div ref={results} id={id} class="session-picker-results" role="listbox" aria-label={props.label}
      aria-busy={searching()} onKeyDown={move}>
      <For each={options()}>{(session, index) => {
        const picked = () => keyOf(session) === keyOf(selected());
        return <button id={optionId(index())} type="button" class="session-picker-row" role="option"
          disabled={props.disabled || searching()} aria-selected={picked()}
          classList={{ active: !!props.onChoose && active() === index() }}
          tabIndex={active() === index() || (active() < 0 && !index()) ? 0 : -1}
          title={session?.name} onClick={() => choose(session)}
          onDblClick={() => session && props.onOpen?.(session)}>
          <Show when={session} fallback={<>
            <Icon name="users" size={22} />
            <span class="session-picker-label"><span>{tr("Unassigned")}</span>
              <span class="dim">{tr("Assign later or start with the selected session.")}</span></span>
          </>}>{row => <>
            <AgentTile agent={row().agent} size={22} />
            <span class="session-picker-label">
              <span class="ell">{row().title}</span>
              <span class="ell dim">{row().name}</span>
            </span>
            <Show when={props.showComputer && row().computer}><span class="dim ell session-picker-host" title={row().computer}>@{row().computer}</span></Show>
            <Show when={props.marker?.(row())}>{label => <span class="dim">{label()}</span>}</Show>
            <StatusBadge kind={badgeKind(row())} caption={statusCaption(row(), false)} phase={row().caption} />
          </>}</Show>
          <span class="session-picker-check"><Show when={picked()}><Icon name="check" size={15} /></Show></span>
        </button>;
      }}</For>
      <Show when={!options().length}>
        <p class="session-picker-empty dim" role="status">{searching() ? tr("Loading…")
          : query().trim() ? tr("No matching sessions.") : props.empty ?? tr("No matching sessions.")}</p>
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
