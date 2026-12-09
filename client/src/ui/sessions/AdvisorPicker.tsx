import { createEffect, createMemo, createSignal, For, on, onCleanup, Show } from "solid-js";
import { Portal } from "solid-js/web";
import { clearAdvisor, selectAdvisor } from "../../bridge";
import { tr } from "../../i18n";
import { catalog } from "../../store/catalog";
import { grouping } from "../../store/organization";
import { TextInput } from "../lib/TextField";
import { Icon } from "../lib/icons";
import { candidateScan, exactAdvisorMatch, type CandidateCursor } from "./advisor-view";
import { listRows, membersByGroup } from "./model";
import type { Session } from "./types";

const SESSION_ID = /^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/i;
const PAGE = 32;
const SCAN_BUDGET = 256;

export function AdvisorPicker(props: {
  computer: string;
  requester: string;
  assigned: boolean;
  onClose: () => void;
  onChanged: () => void;
}) {
  let dialog!: HTMLDialogElement;
  let results!: HTMLDivElement;
  const [query, setQuery] = createSignal("");
  const [chosen, setChosen] = createSignal<string>();
  const [candidates, setCandidates] = createSignal<Session[]>([]);
  const [done, setDone] = createSignal(false);
  const [searching, setSearching] = createSignal(false);
  const [limit, setLimit] = createSignal(PAGE);
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal("");
  const typed = () => {
    const text = query().trim();
    if (text.startsWith("zerus://session?")) return text;
    const exact = candidates().filter((row) => row.conversationId === text || row.sessionId === text.toLowerCase());
    if (exact.length) return !searching() && exact.length === 1 ? exact[0].sessionId : undefined;
    return SESSION_ID.test(text) ? text.toLowerCase() : undefined;
  };
  const target = () => {
    const selection = chosen();
    return selection && candidates().some((row) => row.sessionId === selection) ? selection : typed();
  };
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

  createEffect(on([order, query, limit], ([keys, input, visibleLimit]) => {
    const needle = input.trim().toLowerCase();
    const exact: Session[] = [];
    const partial: Session[] = [];
    let cursor: CandidateCursor | undefined;
    let timer: ReturnType<typeof setTimeout> | undefined;
    setSearching(true);
    setDone(false);
    const scan = () => {
      const page = candidateScan(
        keys, catalog.rows, props.computer, needle, SCAN_BUDGET, cursor, props.requester,
        needle ? SCAN_BUDGET : visibleLimit + 1 - partial.length,
      );
      cursor = page.cursor;
      for (const session of page.rows) {
        const bucket = exactAdvisorMatch(session, needle) ? exact : partial;
        if (bucket.length <= visibleLimit) bucket.push(session);
      }
      if (!page.done && (needle || partial.length <= visibleLimit)) {
        timer = setTimeout(scan, 0);
        return;
      }
      setCandidates([...exact, ...partial].slice(0, visibleLimit));
      setDone(page.done && exact.length + partial.length <= visibleLimit);
      setSearching(false);
    };
    scan();
    onCleanup(() => clearTimeout(timer));
  }));
  const save = async (target: string | null) => {
    if (busy()) return;
    setBusy(true);
    setError("");
    try {
      if (target === null) await clearAdvisor(props.computer, props.requester);
      else await selectAdvisor(props.computer, props.requester, target);
      props.onChanged();
    } catch (error) {
      setError(String(error));
    } finally {
      setBusy(false);
    }
  };

  return (
    <Portal ref={() => dialog.showModal()}>
      <dialog ref={dialog} class="dlg advisor-picker" aria-labelledby="advisor-picker-title"
        onCancel={(event) => { if (busy()) event.preventDefault(); }} onClose={props.onClose}>
        <form onSubmit={(event) => {
          event.preventDefault();
          const selection = target();
          if (selection) void save(selection);
        }}>
          <div class="dlg-head">
            <Icon name="bot" size={18} class="accent" />
            <h2 id="advisor-picker-title">{tr("Choose an advisor")}</h2>
          </div>
          <div class="advisor-picker-search">
            <TextInput class="dlg-input" type="search" autofocus
              aria-label={tr("Find an advisor by session name or ID")}
              placeholder={tr("Find an advisor by session name or ID")}
              value={query()} onInput={(event) => {
                setChosen(undefined);
                setError("");
                setCandidates([]);
                setLimit(PAGE);
                results.scrollTop = 0;
                setQuery(event.currentTarget.value);
              }} />
          </div>
          <div class="advisor-picker-body">
            <div ref={results} class="advisor-picker-results">
              <div role="listbox" aria-label={tr("Advisor sessions")} aria-busy={searching()}>
                <For each={candidates()}>{(session) => (
                  <button type="button" class="menu-item advisor-picker-option" role="option"
                    aria-selected={chosen() === session.sessionId}
                    classList={{ on: chosen() === session.sessionId }}
                    onClick={() => { setChosen(session.sessionId); setError(""); }}>
                    <span class="ell">{session.title}</span>
                    <span class="dim ell">{session.name}</span>
                  </button>
                )}</For>
              </div>
              <Show when={!candidates().length && (searching() || (done() && !typed()))}>
                <p class="advisor-picker-empty dim" role="status">{searching()
                  ? tr("Loading…")
                  : query().trim()
                    ? tr("No advisor matches this session name or ID.")
                    : tr("No other saved session on this computer.")}</p>
              </Show>
            </div>
            <Show when={!done() && !searching()}>
              <button type="button" class="btn small" onClick={() => setLimit((count) => count + PAGE)}>{tr("Show more")}</button>
            </Show>
            <Show when={error()}>{(message) => <p role="alert" class="advisor-picker-error warn-text">{message()}</p>}</Show>
          </div>
          <div class="dlg-foot">
            <Show when={props.assigned}>
              <button type="button" class="btn" disabled={busy()} onClick={() => void save(null)}>{tr("Clear advisor")}</button>
            </Show>
            <span class="spacer" />
            <button type="button" class="btn" disabled={busy()} onClick={props.onClose}>{tr("Cancel")}</button>
            <button type="submit" class="btn primary" disabled={busy() || !target()}>{tr("Assign advisor")}</button>
          </div>
        </form>
      </dialog>
    </Portal>
  );
}
