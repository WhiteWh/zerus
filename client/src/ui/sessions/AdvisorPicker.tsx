import { createSignal, Show } from "solid-js";
import { Portal } from "solid-js/web";
import { clearAdvisor, replaceAdvisor, selectAdvisor, type AdvisorUsage } from "../../bridge";
import { tr } from "../../i18n";
import { Icon } from "../lib/icons";
import { sessionPickerOrder } from "./session-picker-order";
import { SessionPicker } from "./SessionPicker";

const SESSION_ID = /^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/i;
export const usageLabel = (count: number) => count === 1 ? tr("Used by 1 session") : tr("Used by %n sessions", count);

export function AdvisorPicker(props: {
  computer: string;
  requester: string;
  assigned: boolean;
  current?: string;
  replacement?: AdvisorUsage & { name: string };
  onClose: () => void;
  onChanged: (replaced?: number) => void;
}) {
  let dialog!: HTMLDialogElement;
  const [chosen, setChosen] = createSignal<{ reference: string; name: string }>();
  const [review, setReview] = createSignal(false);
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal("");
  const group = props.replacement;
  const save = async (target: string | null) => {
    if (busy()) return;
    if (group && !review()) { setReview(true); return; }
    setBusy(true);
    setError("");
    try {
      if (group && target) {
        const count = await replaceAdvisor(props.computer, props.requester, target, group.revision);
        props.onChanged(count);
      } else if (!group) {
        if (target === null) await clearAdvisor(props.computer, props.requester);
        else await selectAdvisor(props.computer, props.requester, target);
        props.onChanged();
      }
    } catch (reason) {
      setError(String(reason));
    } finally {
      setBusy(false);
    }
  };

  return (
    <Portal ref={() => dialog.showModal()}>
      <dialog ref={dialog} class="dlg session-picker-dialog advisor-picker" aria-labelledby="advisor-picker-title"
        onCancel={(event) => { if (busy()) event.preventDefault(); }} onClose={props.onClose}>
        <form onSubmit={event => {
          event.preventDefault();
          const selection = chosen();
          if (selection) void save(selection.reference);
        }}>
          <div class="dlg-head">
            <Icon name="bot" size={18} class="accent" />
            <h2 id="advisor-picker-title">{group ? tr("Replace advisor") : tr("Choose an advisor")}</h2>
          </div>
          <div class="advisor-picker-body">
            <Show when={group}>{group =>
              <div class="advisor-picker-summary">
                <strong>{group().name}</strong>
                <span class="dim">{usageLabel(group().count)}</span>
              </div>
            }</Show>
            <Show when={!review()} fallback={
              <div class="advisor-picker-review">
                <Icon name="arrow-down" size={18} />
                <strong>{chosen()?.name}</strong>
                <p>{tr("Future consultations from these sessions will go to the new advisor. Requests already sent stay with the original advisor.")}</p>
              </div>
            }>
              <SessionPicker sessions={sessionPickerOrder()} savedOn={props.computer} exclude={props.requester}
                marker={row => row.sessionId === props.current ? tr("Current") : undefined}
                empty={tr("No other saved session on this computer.")}
                disabled={busy()} label={tr("Advisor sessions")} placeholder={tr("Find an advisor by session name or ID")}
                onSelection={(row, text) => {
                  setError("");
                  // Bulk changes require a visible saved session for the review.
                  const typed = SESSION_ID.test(text) ? text.toLowerCase() : text.startsWith("zerus://session?") ? text : "";
                  const reference = row?.sessionId || (!group && typed !== props.requester ? typed : "");
                  setChosen(reference ? { reference, name: row?.name ?? text } : undefined);
                }} />
            </Show>
            <Show when={error()}>{message => <p role="alert" class="advisor-picker-error warn-text">{message()}</p>}</Show>
          </div>
          <div class="dlg-foot">
            <Show when={!group && props.assigned}>
              <button type="button" class="btn" disabled={busy()} onClick={() => void save(null)}>{tr("Clear advisor")}</button>
            </Show>
            <Show when={review()}>
              <button type="button" class="btn" disabled={busy()} onClick={() => { setReview(false); setError(""); }}>{tr("Back")}</button>
            </Show>
            <span class="spacer" />
            <button type="button" class="btn" disabled={busy()} onClick={props.onClose}>{tr("Cancel")}</button>
            <button type="submit" class="btn primary" disabled={busy() || !chosen() || (review() && !!error())}>
              {group ? review() ? tr("Replace advisor") : tr("Review changes") : tr("Assign advisor")}
            </button>
          </div>
        </form>
      </dialog>
    </Portal>
  );
}
