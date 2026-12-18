import { createContext, createEffect, createSignal, createUniqueId, For, onCleanup, onMount, Show, useContext, type JSX } from "solid-js";
import { composerCheckDelivery } from "../../bridge";
import { tr } from "../../i18n";
import type { ClearedWaiting, DeliveryObservation, QueueBinding, WaitingRemovalIntent } from "../../types";
import { composer } from "../../store/composer";
import { setDetailTab } from "../../store/ui";
import { askedTimeOf, zonedTimeOf } from "../lib/dates";
import { Icon } from "../lib/icons";
import { statusMotion } from "./row-motion";
import type { ActivityItem, OutboxItem } from "./types";

export const OutboxScope = createContext<{
  rows: () => readonly OutboxItem[];
  inbox?: () => ActivityItem[];
  done?: () => void;
  removed?: (id: string) => void;
  leave?: () => void;
}>();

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
export function DeliveryHeader(props: { item: ActivityItem } | { outbox: OutboxItem; review?: boolean }) {
  const scope = useContext(OutboxScope);
  const it: Partial<ActivityItem> = "item" in props ? props.item : props;
  const queued = () => queuedDate(it.queuedAt ?? it.outbox?.queued_at);
  const cold = () => !("review" in props && props.review) && it.outbox?.state === "waiting"
    && composer.view()?.cold_queue?.request_id === it.outbox.request_id;
  const compacting = () => it.outbox?.state === "reserved" && composer.view()?.queue_compacting
    && composer.waitingMessages()[0]?.request_id === it.outbox.request_id;
  const label = () => cold() ? tr("Review cold cache") : compacting() ? tr("Compacting…")
    : it.outbox ? outboxStamp(it.outbox)
    : it.local?.transport === "codex-queue" ? tr("Queued in Codex")
    : it.local?.transport === "terminal" || it.terminalReceipt ? tr("Sent to terminal")
    : it.local?.stamp ?? it.receipt;
  const hint = () => {
    if (cold()) return tr("Choose how to send this queued message.");
    if (compacting()) return tr("Waiting for compaction before sending this message.");
    const match = it.codexBusyMatch;
    const transport = it.local ? it.local.stampHint ?? it.local.stamp : it.receiptHint;
    const input = match ? tr("Codex input at %1", match.at) : it.kimiInputAt ? tr("Kimi input at %1", it.kimiInputAt) : undefined;
    if (input) return [transport, input, tr("The match does not confirm delivery of the Zerus send.")]
      .filter(Boolean).join("\n");
    return it.outbox?.state === "waiting" && !it.outbox.requires_confirmation && !it.outbox.target_changed && !it.outbox.blockedBy
      ? tr("Waiting for the agent to become ready") : transport;
  };
  const delivery = () => {
    const queue = it.outbox;
    if (queue?.state === "failed") return "failed";
    if ("outbox" in props && queue?.state === "waiting") return "waiting";
    if (queue?.state === "unknown" || queue?.blockedBy || queue?.target_changed || it.local?.uncertain || it.receiptUnconfirmed) return "unknown";
    if (it.local?.error) return "failed";
    if (queue || it.inbox || it.receiptQueued || it.local?.transport === "codex-queue") return "waiting";
    return it.receipt || it.local?.sent ? "sent" : "waiting";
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
          sent: !!it.local && delivery() === "sent" }}>
        <Icon name={delivery() === "failed" ? "circle-alert" : delivery() === "unknown" ? "circle-question-mark"
          : delivery() === "sent" ? "check" : "clock"} size={11} />
        <Show when={cold()} fallback={<span class="ell">{text()}</span>}>
          <button type="button" class="act-cold-queue ell" disabled={composer.operationLocked()}
            onClick={() => {
              const id = it.outbox!.request_id;
              scope?.leave?.();
              composer.reviewColdQueue(id);
            }}>{text()}</button>
        </Show>
      </span>
    }</Show>
  </>;
}

/** Native top layer keeps the rows and their scroll anchor in place. */
function QueueReview(props: {
  item: OutboxItem; title: string; cancel: () => void; children: JSX.Element; actions: JSX.Element;
}) {
  const titleId = createUniqueId(), bodyId = createUniqueId();
  let dialog!: HTMLDialogElement;
  let cancel!: HTMLButtonElement;
  onMount(() => {
    dialog.showModal();
    cancel.focus({ preventScroll: true });
  });
  onCleanup(() => { if (dialog.open) dialog.close(); });
  return <dialog ref={dialog} class="dlg act-outbox-confirm" role="alertdialog" aria-labelledby={titleId}
    aria-describedby={bodyId} data-shortcut-context="none"
    onCancel={e => { e.preventDefault(); e.stopPropagation(); props.cancel(); }}
    onKeyDown={e => {
      if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); props.cancel(); }
    }}>
    <div class="dlg-head">
      <span class="queue-review-icon"><Icon name="trash" size={18} /></span>
      <h2 id={titleId}>{props.title}</h2>
    </div>
    <div class="dlg-body">
      <div class="queue-review-message">
        <div class="queue-meta"><DeliveryHeader outbox={props.item} review /></div>
        <div class="wrap-pre">{props.item.text ?? props.item.preview}</div>
        <For each={props.item.attachments}>{file => <div class="queue-review-file">
          <Icon name="paperclip" size={14} />{file.name}
        </div>}</For>
      </div>
      <div id={bodyId} class="queue-review-detail">{props.children}</div>
    </div>
    <div class="dlg-foot">
      <button type="button" class="btn" ref={cancel} data-initial onClick={props.cancel}>{tr("Cancel")}</button>
      {props.actions}
    </div>
  </dialog>;
}

export function OutboxActions(props: { item: OutboxItem; panel?: boolean; children?: JSX.Element }) {
  const scope = useContext(OutboxScope);
  const [review, setReview] = createSignal<{
    handle: number; requestId: string; binding?: QueueBinding; discard?: QueueBinding; skipScope?: string; skipBinding?: QueueBinding; cleared?: ClearedWaiting;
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
    && !!(cleared() || skippable() || current()?.binding || current()?.discard);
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
      && JSON.stringify(item.discard) === JSON.stringify(action.discard)
      && JSON.stringify(cleared()) === JSON.stringify(action.cleared)
      && (!action.skipScope || (action.skipBinding && skippable() === item && deliveryScope(item) === action.skipScope
        && JSON.stringify(composer.skipWaitingBinding(item.handle, item.request_id)) === JSON.stringify(action.skipBinding))) ? action : undefined;
  };
  createEffect(() => { if (review() && !confirming()) setReview(undefined); });
  const cancel = () => {
    setReview(undefined);
    removeButton?.focus({ preventScroll: true });
  };
  const remove = (expected: unknown, restore: boolean) => {
    const bound = confirming();
    if (!bound || bound !== expected || !removable()
      || (restore && !bound.cleared && restorable()?.request_id !== bound.requestId)) return;
    setReview(undefined);
    scope?.done?.();
    const submit = (intent: WaitingRemovalIntent) => {
      const result = composer.removeWaiting(bound.handle, bound.requestId, intent);
      if (scope?.removed) void result.then(() => scope.removed?.(bound.requestId));
    };
    if (bound.discard) {
      submit({ kind: "discard", binding: bound.discard });
    } else if (bound.cleared) {
      submit({ kind: "cleared", binding: bound.cleared, restore });
    } else if (bound.skipScope) {
      if (!bound.skipBinding) return;
      submit({ kind: "skip_unknown", binding: bound.skipBinding, ...(restore ? { restore: true } : {}) });
    } else if (bound.binding) {
      submit({ kind: "change", binding: bound.binding, action: { kind: "remove" } });
    }
  };
  return <>
    <Show when={cleared()} fallback={<Show when={props.item.target_changed && !(props.panel && props.item.discard)}>
      <p class="act-inbox-hint">{tr("The original session changed.")}</p>
    </Show>}>
      <p class="act-inbox-hint">{tr("This message belongs to the cleared context. Restore it as a draft or remove it.")}</p>
    </Show>
    <Show when={!props.panel && !props.item.discard && props.item.blockedBy}>{(head) => (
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
    <Show when={!props.panel && props.item.state === "unknown" && current()?.discard}>
      <p class="act-inbox-hint">{tr("Delivery is unconfirmed. Check Activity before removing this message.")}</p>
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
      <div class="act-local-actions act-outbox-actions" classList={{ "queue-more": !!props.panel && !!(checkable() || skippable() || cleared() || current()?.can_check_terminal) }}>
        {props.children}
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
            if (current()?.can_check_terminal) { scope?.leave?.(); setDetailTab("terminal"); }
          }}>{tr("Check Terminal")}</button>
        </Show>
        <button type="button" class={skippable() || cleared() ? "btn small" : props.panel ? "icon-btn queue-trash" : "icon-btn small"} ref={removeButton} disabled={!removable()}
          title={removalLabel()} aria-label={removalLabel()} onClick={() => {
            const item = current();
            if (item && removable()) setReview({ handle: item.handle, requestId: item.request_id,
              binding: item.binding, discard: item.discard, cleared: cleared(),
              skipScope: skippable() === item ? deliveryScope(item) : undefined,
              skipBinding: skippable() === item ? composer.skipWaitingBinding(item.handle, item.request_id) : undefined });
          }}><Show when={skippable() || cleared()} fallback={<Icon name="trash" size={props.panel ? 16 : 14} />}>{removalLabel()}</Show></button>
      </div>
    </Show>
    <Show when={confirming()}>{(action) =>
      <QueueReview item={props.item} cancel={cancel}
        title={action().skipScope ? tr("Skip this message?") : action().cleared ? tr("Review queued message") : tr("Remove queued message?")}
        actions={<>
          <Show when={action().cleared || action().skipScope && restorable()}>
            <button type="button" class="btn primary" disabled={!removable()}
              onClick={() => remove(action(), true)}>{action().cleared ? tr("Restore as draft") : tr("Skip and restore draft")}</button>
          </Show>
          <button type="button" class="btn solid-danger" disabled={!removable()}
            onClick={() => remove(action(), false)}>{action().skipScope ? tr("Skip and continue") : tr("Remove")}</button>
        </>}>
        <p>{action().discard ? tr("Your draft and conversation history will stay intact. Nothing will be sent.")
          : action().cleared ? tr("Restore the original as an editable draft. Existing draft content is kept and nothing is sent automatically.")
          : action().skipScope
          ? tr("This original will leave the Zerus queue without being sent again. It may already have reached the agent. Later queued messages can then proceed.")
          : tr("This removes the message from Queue. It cannot undo delivery to the agent.")}</p>
        <Show when={action().skipScope && restorable()}>
          <p class="act-inbox-hint">{tr("Restore the original as an editable draft. Existing draft content is kept and nothing is sent automatically.")}</p>
        </Show>
      </QueueReview>
    }</Show>
  </>;
}
