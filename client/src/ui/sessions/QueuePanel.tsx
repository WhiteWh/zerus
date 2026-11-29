import { For, Show, createMemo, createSignal } from "solid-js";
import { composer } from "../../store/composer";
import { activity } from "../../store/session";
import { selected, subagentOpen } from "../../store/ui";
import { chord } from "../../store/shortcuts";
import { tr, trNoop } from "../../i18n";
import { Icon } from "../lib/icons";
import { OutgoingMessage } from "./Activity";
import { queuedMessageRemovable, queuePresentation } from "./queue-message";
import { computerOffline } from "../../store/catalog";
import { detailsFor, perform } from "../../store/actions";
import { snapshotOf } from "./actions-ui";
import { teamConfirm } from "../../store/teamConfirm";

const SEND_HINTS = [
  trNoop("Send the queued messages now"),
  trNoop("Steer the agent with the queued messages now"),
  trNoop("Interrupt the current turn and send pending messages now"),
];
const TERMINAL_HINTS = [
  trNoop("Use Terminal to edit or submit these queued follow-ups"),
  trNoop("Return Terminal to an empty input before sending the queue now"),
];

function queueHint(hint: string, canSendNow: boolean): string {
  const source = (canSendNow ? SEND_HINTS : TERMINAL_HINTS).find((known) => known === hint);
  if (source) return tr(source);
  return canSendNow ? hint : tr("Check Terminal for the queued messages.");
}

/** Native pending messages remain distinct from the sent Activity. */
export function QueuePanel() {
  const [removing, setRemoving] = createSignal(false);
  const display = createMemo(() => {
    const queue = composer.queue();
    return queue ? queuePresentation(queue, selected(), composer.view(), activity.target(), activity.summary(), !!subagentOpen()) : undefined;
  }, undefined, { equals: (a, b) => JSON.stringify(a?.items) === JSON.stringify(b?.items)
    && JSON.stringify(a?.scope) === JSON.stringify(b?.scope) });
  const tooltip = (hint: string, canSendNow: boolean) => {
    const keys = canSendNow ? chord("queue.sendNow") : undefined;
    return keys ? hint ? `${hint} (${keys})` : keys : hint;
  };
  // Task #247: Qt's removeQueuedMessage: only OpenCode's not-delivered inbox
  // message, confirmed first; the core refuses a message that is no longer
  // reported as queued.
  const removable = () => {
    const session = selected();
    if (!session) return false;
    const offline = computerOffline(session.computer);
    return queuedMessageRemovable(session, composer.queue(), offline)
      && (detailsFor(session, !offline)?.allowed_actions?.includes("remove_queued") ?? false);
  };
  const remove = async () => {
    const queue = composer.queue(), session = selected();
    if (!queue || !session || !removable() || removing()) return;
    const ok = await teamConfirm.ask({
      name: "removeQueuedConfirm",
      title: tr("Remove queued message"),
      text: tr("Remove this queued message? It is still waiting in OpenCode's queue and runs first with your next message unless you remove it."),
      action: tr("Remove"),
    });
    if (!ok) return;
    setRemoving(true);
    try { await perform(snapshotOf(session), { kind: "remove_queued", message_id: queue.id }); }
    finally { setRemoving(false); }
  };
  return (
    <Show when={composer.queue()}>{(q) => (
      <div class="act-queue" role="region" aria-label={tr("Queued in agent")}>
        <div class="act-queue-head">
          <Icon name="clock" size={15} /><b>{tr("Queued in agent")}</b><span class="grow" />
          <Show when={removable()}>
            <button type="button" class="btn small" data-action="remove-queued" disabled={removing()} onClick={() => void remove()}>
              {removing() ? tr("Removing…") : tr("Remove")}
            </button>
          </Show>
          <button type="button" class="btn small" disabled={!q().enabled} title={tooltip(queueHint(q().hint, q().can_send_now), q().can_send_now)}
            onClick={() => { void composer.sendNow(q().id); }}>{q().label === "Sending…" ? tr("Sending…") : tr("Send queued messages now")}</button>
        </div>
        <Show when={!q().can_send_now}>
          <div class="act-queue-source">{queueHint(q().hint, false)}</div>
        </Show>
        <div class="act-queue-text">
          <For each={display()?.items}>{(item) => <div class="act-queue-message">
            <div class="act-queue-meta">
              <Show when={item.sender}>{(sender) => <span class="act-queue-source">{tr("Sender shown by agent: %1", sender())}</span>}</Show>
              <span class="act-queue-time">{tr("Queue time unavailable")}</span>
            </div>
            <OutgoingMessage item={item} scope={display()?.scope} session={display()?.scope ? selected() : undefined} />
          </div>}</For>
        </div>
      </div>
    )}</Show>
  );
}
