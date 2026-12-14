import { createContext, createEffect, createSignal, onCleanup, Show, useContext } from "solid-js";
import { composerCheckDelivery } from "../../bridge";
import { tr } from "../../i18n";
import type { ClearedWaiting, DeliveryObservation, QueueBinding } from "../../types";
import { composer } from "../../store/composer";
import { setDetailTab } from "../../store/ui";
import { askedTimeOf, zonedTimeOf } from "../lib/dates";
import { Icon } from "../lib/icons";
import { statusMotion } from "./row-motion";
import type { ActivityItem, OutboxItem } from "./types";

export const OutboxScope = createContext<{ rows: () => readonly OutboxItem[]; inbox?: () => ActivityItem[]; done: () => void }>();

const queuedDate = (at?: number) =>
  at !== undefined && at > 0 && at < 253_402_300_800 ? new Date(at * 1000) : undefined;

export const outboxStamp = (item: OutboxItem) => {
  switch (item.state) {
    case "waiting": return item.requires_confirmation && !item.target_changed ? tr("Confirmation required") : tr("Queued in Zerus");
    case "reserved": return tr("Checking delivery");
    case "unknown": return tr("Delivery not confirmed");
    case "failed": return tr("Not sent");
  }
};

/** One time and one status slot for the lifetime of an outgoing message.
 * The queue actions still disappear as soon as the composer releases them. */
export function DeliveryHeader(props: { item: ActivityItem } | { outbox: OutboxItem }) {
  const it: Partial<ActivityItem> = "item" in props ? props.item : props;
  const queued = () => queuedDate(it.queuedAt ?? it.outbox?.queued_at);
  const label = () => it.outbox ? outboxStamp(it.outbox) : it.local?.stamp ?? it.receipt;
  const hint = () => {
    const match = it.codexBusyMatch;
    const transport = it.local ? it.local.stampHint ?? it.local.stamp : it.receiptHint;
    if (match) return [transport, tr("Codex input at %1", match.at), tr("The match does not confirm delivery of the Zerus send.")]
      .filter(Boolean).join("\n");
    return it.outbox?.state === "waiting" && !it.outbox.requires_confirmation && !it.outbox.target_changed && !it.outbox.blockedBy
      ? tr("Waiting for the agent to become ready") : transport;
  };
  const delivery = () => {
    const queue = it.outbox;
    if (queue?.state === "failed") return "failed";
    if (queue?.state === "unknown" || queue?.blockedBy || queue?.target_changed || it.local?.uncertain || it.receiptUnconfirmed) return "unknown";
    if (it.local?.error) return "failed";
    if (queue || it.inbox || it.receiptQueued) return "waiting";
    return it.receipt || it.local?.stampHint ? "sent" : "waiting";
  };
  let stamp: HTMLSpanElement | undefined;
  statusMotion(() => stamp, label);
  return <>
    <Show when={queued()} fallback={<Show when={it.at || it.outbox}>
      <span class="act-time">{it.outbox ? tr("Queue time unavailable") : it.at}</span>
    </Show>}>{(at) =>
      <time class="act-time" dateTime={at().toISOString()} title={tr("Queued in Zerus at %1", zonedTimeOf(at()))}>
        {askedTimeOf(at())}
      </time>
    }</Show>
    <Show when={label()}>{(text) =>
      <span ref={stamp} data-delivery={delivery()} data-undelivered={it.inbox?.state === "not_delivered" || undefined} class={it.receipt ? "act-receipt" : "act-stamp"} title={hint()}
        classList={{ failed: it.outbox?.state === "unknown" || it.outbox?.state === "failed" || !!it.local?.error || !!it.local?.uncertain,
          sent: !!it.local?.stampHint }}>
        <Icon name={delivery() === "failed" ? "circle-alert" : delivery() === "unknown" ? "circle-question-mark"
          : delivery() === "sent" ? "check" : "clock"} size={11} />
        <span class="ell">{text()}</span>
      </span>
    }</Show>
  </>;
}

export function OutboxActions(props: { item: OutboxItem }) {
  const scope = useContext(OutboxScope);
  const [review, setReview] = createSignal<{
    handle: number; requestId: string; binding?: QueueBinding; skipScope?: string; skipBinding?: QueueBinding; cleared?: ClearedWaiting;
  }>();
  const [check, setCheck] = createSignal<{ scope: string; observation?: DeliveryObservation }>();
  let removeButton: HTMLButtonElement | undefined;
  const current = () => scope?.rows().find((row) =>
    row.handle === props.item.handle && row.request_id === props.item.request_id);
  const checkable = () => {
    const row = current();
    return row?.can_check_delivery && row.state === "unknown" ? row : undefined;
  };
  const deliveryScope = (row: OutboxItem) => JSON.stringify([row.handle, row.request_id, row.run_id, row.conversation_id]);
  const confirmationScope = () => {
    const row = current();
    return row && row === scope?.rows()[0] && row.state === "waiting" && row.requires_confirmation
      && !row.target_changed && row.request_id && row.run_id && row.conversation_id
      && deliveryScope(row) === deliveryScope(props.item) ? deliveryScope(row) : undefined;
  };
  const activeCheck = () => {
    const row = checkable(), attempt = check();
    return row && attempt?.scope === deliveryScope(row) ? attempt : undefined;
  };
  createEffect(() => { if (check() && !activeCheck()) setCheck(undefined); });
  onCleanup(() => setCheck(undefined));
  const checking = () => {
    const attempt = activeCheck();
    return !!attempt && attempt.observation === undefined;
  };
  const checkDelivery = async () => {
    const row = checkable();
    if (!row || checking()) return;
    const attempt = { scope: deliveryScope(row) };
    setCheck(attempt);
    const observed = await composerCheckDelivery(row.handle, row.request_id).catch(() => "unresolved" as const);
    if (activeCheck() === attempt) setCheck({ ...attempt, observation: observed });
  };
  const removable = () => !!current() && !composer.operationLocked() && composer.waitingMessages()[0]?.state !== "reserved"
    && !!(cleared() || skippable() || current()?.binding);
  const cleared = () => {
    const item = current();
    return item?.state === "waiting" ? composer.clearedWaitingBinding(item.handle, item.request_id) : undefined;
  };
  const skippable = () => {
    const rows = scope?.rows(), item = current();
    const binding = item && composer.skipWaitingBinding(item.handle, item.request_id);
    return item && rows && rows.length > 1 && rows[0] === item && item.state === "unknown"
      && !item.target_changed && item.run_id && item.conversation_id && binding
      && binding.target.run_id === item.run_id && binding.target.conversation_id === item.conversation_id
      && JSON.stringify(binding.queue) === JSON.stringify(rows.map((row) => [row.request_id, row.state])) ? item : undefined;
  };
  const removalLabel = () => cleared() ? tr("Review queued message…")
    : skippable() ? tr("Skip and continue…") : tr("Remove from Zerus queue…");
  const restorable = () => {
    const item = skippable(), observation = activeCheck()?.observation;
    return item && (observation === "unresolved" || observation === "no_input") ? item : undefined;
  };
  const confirming = () => {
    const action = review(), item = current();
    return action && item?.handle === action.handle && item.request_id === action.requestId
      && JSON.stringify(item.binding) === JSON.stringify(action.binding)
      && JSON.stringify(cleared()) === JSON.stringify(action.cleared)
      && (!action.skipScope || (action.skipBinding && skippable() === item && deliveryScope(item) === action.skipScope
        && JSON.stringify(composer.skipWaitingBinding(item.handle, item.request_id)) === JSON.stringify(action.skipBinding))) ? action : undefined;
  };
  createEffect(() => { if (review() && !confirming()) setReview(undefined); });
  const cancel = () => {
    setReview(undefined);
    removeButton?.focus();
  };
  const remove = (expected: unknown, restore: boolean) => {
    const bound = confirming();
    if (!bound || bound !== expected || !removable()
      || (restore && !bound.cleared && restorable()?.request_id !== bound.requestId)) return;
    setReview(undefined);
    scope?.done();
    if (bound.cleared) {
      void composer.removeWaiting(bound.handle, bound.requestId, { kind: "cleared", binding: bound.cleared, restore });
    } else if (bound.skipScope) {
      if (!bound.skipBinding) return;
      void composer.removeWaiting(bound.handle, bound.requestId,
        { kind: "skip_unknown", binding: bound.skipBinding, ...(restore ? { restore: true } : {}) });
    } else if (bound.binding) {
      void composer.removeWaiting(bound.handle, bound.requestId,
        { kind: "change", binding: bound.binding, action: { kind: "remove" } });
    }
  };
  return <>
    <Show when={cleared()} fallback={<Show when={props.item.target_changed}>
      <p class="act-inbox-hint">{tr("The original session changed.")}</p>
    </Show>}>
      <p class="act-inbox-hint">{tr("This message belongs to the cleared context. Restore it as a draft or remove it.")}</p>
    </Show>
    <Show when={props.item.blockedBy}>{(head) => (
      <p class="act-inbox-hint">{head().confirmation ? tr("Confirm the first message to continue this queue.")
        : head().failed ? tr("The first queued message was not sent and holds this queue. Remove it or send it again: %1", head().preview || tr("Message with files"))
        : tr("Waiting on the first queued message (delivery not confirmed): %1", head().preview || tr("Message with files"))}</p>
    )}</Show>
    <Show when={confirmationScope()}>
      <p class="act-inbox-hint" role="status">{tr("This message has waited 15 minutes. Confirm to send it when the agent is ready.")}</p>
    </Show>
    <Show when={props.item.state === "unknown" && current()?.can_check_terminal}>
      <p class="act-error">{tr("Delivery unknown. Check Terminal before removing this message.")}</p>
    </Show>
    <Show when={props.item.state === "failed"}>
      <p class="act-error">{tr("The agent did not accept this message.")}</p>
    </Show>
    <Show when={checkable()}>
      <div role="status" class="act-inbox-hint">{(() => {
        switch (activeCheck()?.observation) {
          case "accepted": return tr("Native acceptance observed. This does not confirm the model read the message.");
          case "no_input": return tr("Confirmed: no input was offered for this message.");
          case "unresolved": return tr("Delivery remains unconfirmed.");
          default: return "";
        }
      })()}</div>
    </Show>
    <Show when={current()}>
      <div class="act-local-actions act-outbox-actions">
        <Show when={confirmationScope()} keyed>{(expected) =>
          <button type="button" class="btn small primary" data-confirm-waiting={props.item.request_id}
            disabled={composer.operationLocked() || !!confirming()} onClick={() => {
              const item = current();
              if (!item || expected !== confirmationScope() || composer.operationLocked() || confirming()) return;
              void composer.confirmWaiting(item.handle, item.request_id);
            }}>{tr("Confirm send")}</button>
        }</Show>
        <Show when={checkable()}>
          <button type="button" class="btn small" disabled={checking()}
            onClick={() => void checkDelivery()}>{tr("Check delivery")}</button>
        </Show>
        <Show when={current()?.can_check_terminal}>
          <button type="button" class="btn small" onClick={() => {
            if (current()?.can_check_terminal) setDetailTab("terminal");
          }}>{tr("Check Terminal")}</button>
        </Show>
        <button type="button" class={skippable() || cleared() ? "btn small" : "icon-btn small"} ref={removeButton} disabled={!removable()}
          title={removalLabel()} aria-label={removalLabel()} onClick={() => {
            const item = current();
            if (item && removable()) setReview({ handle: item.handle, requestId: item.request_id,
              binding: item.binding, cleared: cleared(),
              skipScope: skippable() === item ? deliveryScope(item) : undefined,
              skipBinding: skippable() === item ? composer.skipWaitingBinding(item.handle, item.request_id) : undefined });
          }}><Show when={skippable() || cleared()} fallback={<Icon name="trash" size={14} />}>{removalLabel()}</Show></button>
      </div>
    </Show>
    <Show when={confirming()}>{(action) =>
      <div class="act-outbox-confirm" role="group" aria-label={action().skipScope ? tr("Skip and continue") : tr("Remove queued message")} onKeyDown={(event) => {
        if (event.key === "Escape") {
          event.stopPropagation();
          cancel();
        }
      }}>
        <p>{action().cleared ? tr("Restore the original as an editable draft. Existing draft content is kept and nothing is sent automatically.")
          : action().skipScope
          ? tr("This original will leave the Zerus queue without being sent again. It may already have reached the agent. Later queued messages can then proceed.")
          : tr("Remove this message from the Zerus queue? This cannot undo delivery to the agent.")}</p>
        <Show when={action().skipScope && restorable()}>
          <p class="act-inbox-hint">{tr("Restore the original as an editable draft. Existing draft content is kept and nothing is sent automatically.")}</p>
        </Show>
        <div class="act-local-actions">
          <button type="button" class="btn small" ref={(node) => queueMicrotask(() => {
            if (node.isConnected) node.focus();
          })} onClick={cancel}>{tr("Cancel")}</button>
          <Show when={action().cleared || action().skipScope && restorable()}>
            <button type="button" class="btn small" disabled={!removable()}
              onClick={() => remove(action(), true)}>{action().cleared ? tr("Restore as draft") : tr("Skip and restore draft")}</button>
          </Show>
          <button type="button" class="btn small" disabled={!removable()}
            onClick={() => remove(action(), false)}>{action().skipScope ? tr("Skip and continue") : tr("Remove queued message")}</button>
        </div>
      </div>
    }</Show>
  </>;
}
