import { For, Show, createMemo } from "solid-js";
import { tr, trNoop } from "../../i18n";
import { InspectorCard } from "./InspectorCard";

const triggers = [
  ["user_input", trNoop("User input")],
  ["queued_input", trNoop("Queued input")],
  ["agent_message", trNoop("Agent message")],
  ["external_job", trNoop("External job")],
  ["timer", trNoop("Timer")],
  ["keep_warm", trNoop("Keep-warm")],
  ["recovery", trNoop("Automatic recovery")],
  ["background", trNoop("Background work")],
  ["unknown", trNoop("Unknown trigger")],
] as const;

const object = (value: unknown): Record<string, unknown> =>
  value !== null && typeof value === "object" && !Array.isArray(value) ? value as Record<string, unknown> : {};
const count = (value: unknown) =>
  typeof value === "number" && Number.isSafeInteger(value) && value >= 0 ? value.toLocaleString() : "—";

export function SessionUsageBreakdown(props: { usage: unknown; wait: unknown }) {
  const view = createMemo(() => object(props.usage));
  const latest = createMemo(() => triggers.find(([key]) => key === view().last_trigger)?.[1]);
  const rows = createMemo(() => {
    const buckets = object(view().usage_by_trigger);
    return triggers.flatMap(([key, title]) => key in buckets ? [{ label: tr(title), values: object(buckets[key]) }] : []);
  });
  const holds = createMemo(() => {
    const items = object(props.wait).items;
    return Array.isArray(items) ? items.slice(0, 4).map(object).flatMap((item) =>
      item.external_delivery === "budget_deferred" && typeof item.external_hold_reason === "string"
        ? [{ label: typeof item.label === "string" ? item.label : tr("External job"), reason: item.external_hold_reason }]
        : []) : [];
  });
  const sources = createMemo(() => {
    const inputs = object(view().context_inputs);
    const labels = [
      ["zerus", trNoop("Zerus")], ["beads", trNoop("Beads")],
      ["memory", trNoop("Shared memory")], ["hook", trNoop("Native hook")],
    ] as const;
    return labels.flatMap(([key, title]) => key in inputs ? [{ label: tr(title), values: object(inputs[key]) }] : []);
  });
  return (
    <Show when={rows().length || sources().length || holds().length}>
      <InspectorCard id="details-usage-breakdown" class="session-usage-breakdown" title={tr("Request usage and context")}>
        <Show when={latest()}>{(trigger) =>
          <div class="hint">{tr("Latest trigger: %1", tr(trigger()))}</div>
        }</Show>
        <Show when={rows().length}>
          <div class="act-table-wrap"><table class="usage">
            <thead><tr>
              <th>{tr("Trigger")}</th><th>{tr("Requests")}</th>
              <th>{tr("Cached input")}</th><th>{tr("Fresh input")}</th><th>{tr("Output")}</th>
            </tr></thead>
            <tbody><For each={rows()}>{(row) =>
              <tr><td>{row.label}</td><td>{count(row.values.requests)}</td>
                <td>{count(row.values.cache_read)}</td><td>{count(row.values.uncached_input)}</td>
                <td>{count(row.values.output)}</td></tr>
            }</For></tbody>
          </table></div>
          <div class="hint">{view().trigger_usage_partial === true
            ? tr("Observed requests from part of the native history.")
            : tr("Observed native requests for this conversation.")}</div>
        </Show>
        <For each={holds()}>{(hold) =>
          <div class="hint">{tr("Deferred external result: %1", hold.label)} {hold.reason}</div>
        }</For>
        <For each={sources()}>{(source) =>
          <div class="hint">
            {tr("%1: largest observed context %2 bytes", source.label, count(source.values.largest_bytes))}
            <Show when={source.values.truncation_observed === true}> {tr("Truncated output observed.")}</Show>
          </div>
        }</For>
      </InspectorCard>
    </Show>
  );
}
