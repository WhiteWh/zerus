import { createEffect, createSignal, For, on, onCleanup, Show } from "solid-js";
import { Portal } from "solid-js/web";
import { clearAdvisor, selectAdvisor } from "../../bridge";
import { tr } from "../../i18n";
import { catalog } from "../../store/catalog";
import { TextInput } from "../lib/TextField";
import { Icon } from "../lib/icons";
import { candidateScan, type CandidateCursor } from "./advisor-view";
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
  const [query, setQuery] = createSignal("");
  const [chosen, setChosen] = createSignal<string>();
  const [candidates, setCandidates] = createSignal<Session[]>([]);
  const [done, setDone] = createSignal(false);
  const [searching, setSearching] = createSignal(false);
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal("");
  const typed = () => {
    const text = query().trim();
    if (text.startsWith("zerus://session?")) return text;
    const exact = candidates().filter((row) => row.conversationId === text || row.sessionId === text.toLowerCase());
    if (exact.length) return done() && exact.length === 1 ? exact[0].sessionId : undefined;
    return SESSION_ID.test(text) ? text.toLowerCase() : undefined;
  };
  const target = () => {
    const selection = chosen();
    return selection && candidates().some((row) => row.sessionId === selection) ? selection : typed();
  };
  let cursor: CandidateCursor | undefined;
  let timer: ReturnType<typeof setTimeout>;
  const readPage = (keys: readonly string[], needle: string) => {
    let remaining = PAGE;
    setSearching(true);
    const scan = () => {
      const page = candidateScan(
        keys, catalog.rows, props.computer, needle, SCAN_BUDGET, cursor, props.requester, remaining,
      );
      cursor = page.cursor;
      if (page.rows.length) setCandidates((rows) => [...rows, ...page.rows]);
      remaining -= page.rows.length;
      setDone(page.done);
      if (page.done || !remaining) setSearching(false);
      else timer = setTimeout(scan, 0);
    };
    scan();
  };
  createEffect(on([() => catalog.order, query], ([keys, needle]) => {
    cursor = undefined;
    setCandidates([]);
    readPage(keys, needle.trim().toLowerCase());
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
      <dialog ref={dialog} class="dlg" aria-labelledby="advisor-picker-title" style={{ width: "540px" }}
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
          <div class="dlg-body col">
            <TextInput class="dlg-input" type="search" autofocus
              aria-label={tr("Find an advisor by session name or ID")}
              placeholder={tr("Find an advisor by session name or ID")}
              value={query()} onInput={(event) => {
                setChosen(undefined);
                setError("");
                setQuery(event.currentTarget.value);
              }} />
            <div class="parent-choices" role="listbox" aria-label={tr("Advisor sessions")} aria-busy={searching()}>
              <For each={candidates()}>{(session) => (
                <button type="button" class="menu-item" role="option"
                  aria-selected={chosen() === session.sessionId}
                  classList={{ on: chosen() === session.sessionId }}
                  onClick={() => { setChosen(session.sessionId); setError(""); }}>
                  <span class="ell">{session.title}</span><span class="grow" />
                  <span class="dim ell">{session.name}</span>
                </button>
              )}</For>
            </div>
            <Show when={done() && !candidates().length && !typed()}>
              <p class="dim">{query().trim()
                ? tr("No advisor matches this session name or ID.")
                : tr("No other saved session on this computer.")}</p>
            </Show>
            <Show when={!done() && !searching()}>
              <button type="button" class="btn small" onClick={() => readPage(catalog.order, query().trim().toLowerCase())}>{tr("Show more")}</button>
            </Show>
            <Show when={error()}>{(message) => <p role="alert" class="warn-text">{message()}</p>}</Show>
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
