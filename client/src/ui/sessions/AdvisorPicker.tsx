import { createEffect, createSignal, For, on, Show } from "solid-js";
import { Portal } from "solid-js/web";
import { selectAdvisor } from "../../bridge";
import { tr } from "../../i18n";
import { advisorKeys, catalog } from "../../store/catalog";
import { TextInput } from "../lib/TextField";
import { Icon } from "../lib/icons";
import { candidateScan, type CandidateCursor } from "./advisor-view";
import type { Session } from "./types";

const SESSION_ID = /^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/i;
const PAGE = 48;

export function AdvisorPicker(props: {
  computer: string;
  requester: string;
  onClose: () => void;
  onAssigned: () => void;
}) {
  let dialog!: HTMLDialogElement;
  const [query, setQuery] = createSignal("");
  const [chosen, setChosen] = createSignal<string>();
  const [candidates, setCandidates] = createSignal<Session[]>([]);
  const [done, setDone] = createSignal(false);
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal("");
  const typed = () => {
    const text = query().trim();
    if (text.startsWith("zerus://session?")) return text;
    const exact = candidates().filter((row) => row.conversationId === text || row.sessionId === text.toLowerCase());
    if (exact.length) return done() && exact.length === 1 ? exact[0].sessionId : undefined;
    return SESSION_ID.test(text) ? text.toLowerCase() : undefined;
  };
  let cursor: CandidateCursor | undefined;
  const scan = (keys: readonly string[], needle: string) => {
    const page = candidateScan(keys, catalog.rows, props.computer, needle, PAGE, cursor, props.requester);
    cursor = page.cursor;
    setDone(page.done);
    setCandidates((rows) => [...rows, ...page.rows]);
  };
  createEffect(on([advisorKeys, query], ([keys, needle]) => {
    cursor = undefined;
    setCandidates([]);
    scan(keys, needle.trim().toLowerCase());
  }));
  const assign = async () => {
    const target = chosen() ?? typed();
    if (!target || busy()) return;
    setBusy(true);
    setError("");
    try {
      await selectAdvisor(props.computer, props.requester, target);
      props.onAssigned();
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
        <form onSubmit={(event) => { event.preventDefault(); void assign(); }}>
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
            <div class="parent-choices" role="listbox" aria-label={tr("Advisor sessions")}>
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
                : tr("Mark a session on this computer as an advisor to select it here.")}</p>
            </Show>
            <Show when={!done()}>
              <button type="button" class="btn small" onClick={() => scan(advisorKeys(), query().trim().toLowerCase())}>{tr("Show more")}</button>
            </Show>
            <Show when={error()}>{(message) => <p role="alert" class="warn-text">{message()}</p>}</Show>
          </div>
          <div class="dlg-foot">
            <span class="spacer" />
            <button type="button" class="btn" disabled={busy()} onClick={props.onClose}>{tr("Cancel")}</button>
            <button type="submit" class="btn primary" disabled={busy() || !(chosen() ?? typed())}>{tr("Assign advisor")}</button>
          </div>
        </form>
      </dialog>
    </Portal>
  );
}
