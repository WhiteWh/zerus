import { batch, createEffect, createSignal, on, onCleanup, Show } from "solid-js";
import { inTauri } from "../../../bridge";
import { tr, trNoop } from "../../../i18n";
import { Icon } from "../../lib/icons";
import type { Status as UsageStatus } from "../../usage/report";
import { policy } from "../../usage/api";
import { TextInput } from "../../lib/TextField";
import { Actions, Check, Group, Row, Status } from "./ui";
import { Question } from "./Analytics";
import { formatDataSize } from "./files-size";

export const validNumber = (v: string, max: number) => /^\d+$/.test(v) && +v >= 1 && +v <= max;

export function PolicyNumber(props: {
  value: string;
  max: number;
  suffix: string;
  disabled: boolean;
  label: string;
  onChange: (value: string) => void;
}) {
  return (
    <span class="set-number">
      <TextInput
        class="field tabular"
        type="number"
        min={1}
        max={props.max}
        required
        value={props.value}
        disabled={props.disabled}
        aria-label={props.label}
        aria-invalid={!props.disabled && !validNumber(props.value, props.max)}
        onInput={(e) => props.onChange(e.currentTarget.value)}
      />
      <span class="set-suffix">{props.suffix}</span>
    </span>
  );
}

/** Local only. The CLI revalidates the policy epoch inside the transaction.
 * A failed delivery is never replayed, even after a successful refresh. */
export function UsageStorage(props: { epoch?: string; changed: () => void }) {
  const [view, setView] = createSignal<UsageStatus>();
  const [busy, setBusy] = createSignal(false),
    [error, setError] = createSignal(false);
  const [enabled, setEnabled] = createSignal(false),
    [days, setDays] = createSignal(""),
    [limit, setLimit] = createSignal("");
  const [review, setReview] = createSignal<"configure" | "clear">();
  let disposed = false;
  onCleanup(() => { disposed = true; });

  const refresh = async (request?: object) => {
    if (disposed || !inTauri() || busy()) return;
    setBusy(true);
    let observed = props.epoch;
    try {
      let data = await policy(request);
      // The summary and detail reads start in parallel. If a new summary
      // overtook this call, reconcile once per changed epoch with a read
      // only. Never resubmit the original configure or clear operation.
      while (!disposed && props.epoch && props.epoch !== observed && props.epoch !== data.epoch) {
        observed = props.epoch;
        data = await policy();
      }
      if (disposed) return;
      batch(() => {
        setView(data);
        setDays(String(data.days));
        setEnabled(data.enabled);
        setLimit(String(data.mib));
        setError(false);
      });
    } catch {
      if (!disposed) setError(true);
    } finally {
      if (!disposed) setBusy(false);
    }
  };
  createEffect(on(() => props.epoch, (epoch) => {
    if (epoch && epoch === view()?.epoch && !error()) return;
    setReview(undefined);
    void refresh();
  }));

  const blocked = () => busy() || error() || !view();
  const locked = () => blocked() || !view()?.daily;
  const maxDays = () => Math.min(30, view()?.retention ?? 30);
  const valid = () => validNumber(days(), maxDays()) && validNumber(limit(), 1024);
  const changed = () => view()?.enabled !== enabled() || view()?.days !== +days() || view()?.mib !== +limit();
  const answer = async (yes: boolean) => {
    const action = review(),
      epoch = view()?.epoch;
    setReview(undefined);
    if (!yes || !action || !epoch || blocked()) return;
    const values = action === "configure" ? { enabled: enabled(), days: +days(), mib: +limit() } : {};
    await refresh({ action, epoch, confirm: true, ...values });
    if (!disposed) props.changed();
  };
  return (
    <Group
      anchor="token-usage" title={trNoop("Token usage")}
      aside={
        <>
          <Show when={!error() && view()?.daily === false}>
            <small class="muted ell" role="status" title={tr("Enable analytics to collect token usage.")}>
              {tr("Enable analytics to collect token usage.")}
            </small>
          </Show>
          <button
            type="button"
            class="icon-btn"
            disabled={busy()}
            title={tr("Refresh")}
            aria-label={tr("Refresh")}
            onClick={() => void refresh()}
          >
            <Icon name="refresh-cw" size={14} />
          </button>
        </>
      }
    >
      <Row label={trNoop("Local analytics database")}>
        <span class="tabular">{view() ? formatDataSize(view()!.bytes) : "—"}</span>
      </Row>
      <Row label={trNoop("Detailed observations")}>
        <span class="tabular">{view()?.entries.toLocaleString() ?? "—"}</span>
      </Row>
      <Check
        label={trNoop("Collect token usage by profile and session")}
        checked={enabled()}
        onChange={setEnabled}
        disabled={locked()}
      />
      <Row label={trNoop("Detail retention")}>
        <PolicyNumber
          value={days()}
          max={maxDays()}
          suffix={tr("days")}
          label={tr("Detail retention")}
          disabled={locked()}
          onChange={setDays}
        />
      </Row>
      <Row label={trNoop("Detail budget")}>
        <PolicyNumber
          value={limit()}
          max={1024}
          suffix={tr("MiB")}
          label={tr("Detail budget")}
          disabled={locked()}
          onChange={setLimit}
        />
      </Row>
      <Show when={!locked() && !valid()}>
        <Status kind="error">{tr("Enter 1–%1 days and 1–1024 MiB.", maxDays())}</Status>
      </Show>
      <Actions>
        <button
          disabled={locked() || !valid() || !changed()}
          class="btn primary"
          onClick={() => setReview("configure")}
        >
          {tr("Apply")}
        </button>
        <button disabled={blocked() || !view()?.entries} class="btn danger" onClick={() => setReview("clear")}>
          <Icon name="trash" size={14} />
          {tr("Clear detail…")}
        </button>
        <Show when={error()}>
          <Status kind="error">{tr("Token usage unavailable. Check hgs and refresh.")}</Status>
        </Show>
      </Actions>
      <Show when={review()}>
        {(kind) => (
          <Question
            title={kind() === "clear" ? tr("Clear local token usage?") : tr("Apply token usage settings?")}
            text={
              kind() === "clear"
                ? tr("Remove %1 detailed observations from this computer. Daily summaries and conversations are kept.",
                    view()?.entries || 0,
                  )
                : tr("Keep up to %1 days of detail with a %2 MiB budget. Older observations may be deleted. Collection links token counts, times and reported model versions to pseudonymous profile and session IDs on this computer. Turning it off keeps retained detail.",
                    days(),
                    limit(),
                  )
            }
            yes={kind() === "clear" ? tr("Clear detail") : tr("Apply")}
            answer={answer}
          />
        )}
      </Show>
    </Group>
  );
}
