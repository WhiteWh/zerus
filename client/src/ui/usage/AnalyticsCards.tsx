import { createSignal, For, Index, Show, type JSX } from "solid-js";
import { tr, trc } from "../../i18n";
import { machineCards } from "../../store/machines";
import { MachineLabel } from "../components/MachineLabel";
import { Icon } from "../lib/icons";
import {
  displayRoute,
  localNumber,
  measure,
  type ComputerReport,
  type Histogram,
  type Report,
  type Row,
  timeText,
  type VoiceReport,
} from "../screens/settings/analytics-text";
import { providers } from "./report";
import "./analytics.css";

export const providerName = (id: string) => providers[id] || tr("Other");
export const machineName = (route: string) => route || machineCards[""]?.host || displayRoute(route);
// Translate only the finite categories accepted by the core.
const codeNames = (): Record<string, string> => ({
  http_authentication: tr("Authentication"),
  http_rate_limited: tr("Rate limit"),
  http_status: tr("HTTP error"),
  http_response_invalid: tr("Invalid response"),
  http_address_blocked: tr("Blocked address"),
  http_timeout: tr("Request timed out"),
  http_connection: tr("Connection failed"),
  inference_failed: tr("Transcription failed"),
  service_restarted: tr("Service restarted"),
  collection_disabled: tr("Collection off"),
  history_purged: tr("History cleared"),
  retention_boundary: tr("Retention limit"),
  quota_exhausted: tr("Quota exhausted"),
  observation_gap: tr("Missing observations"),
  clock_discontinuity: tr("Clock change"),
  missing_identity: tr("Missing computer identity"),
  unsupported_provider: tr("Unsupported provider"),
  turns: tr("Turns"),
  delivery: tr("Delivery"),
  recovery: tr("Recovery"),
  failures: tr("Failures"),
  tokens: tr("Tokens"),
  cost: tr("Cost"),
  background_jobs: tr("Background jobs"),
  ...timings(),
});
const codeLabel = (code: string) => codeNames()[code] ?? tr("Unknown");
const mean = (h: Histogram) => tr("%1 ms", localNumber(h.sum / h.count, 1));

function Stat(props: { label: string; children: JSX.Element }) {
  return (
    <div>
      <dt>{props.label}</dt>
      <dd>{props.children}</dd>
    </div>
  );
}

function Stats(props: { title: string; children: JSX.Element }) {
  return (
    <section>
      <h4>{props.title}</h4>
      <dl>{props.children}</dl>
    </section>
  );
}

// Missing counters cannot be inferred from other days or machines. Keep explicit zeroes.
function Counts(props: { title: string; labels: Record<string, string>; values: Record<string, number> }) {
  const keys = () => Object.keys(props.labels).filter((k) => k in props.values);
  return (
    <Show when={keys().length}>
      <Stats title={props.title}>
        <For each={keys()}>{(k) => <Stat label={props.labels[k]}>{measure(props.values, k)}</Stat>}</For>
      </Stats>
    </Show>
  );
}

function MachineHead(props: { route: string; current?: boolean; enabled?: boolean; partial?: boolean }) {
  return (
    <div class="an-head">
      <MachineLabel alias={machineName(props.route)} />
      <Show when={props.partial}>
        <span class="an-warn">{tr("Partial data")}</span>
      </Show>
      <Show when={props.enabled !== undefined}>
        <span class="an-collection">{props.enabled ? tr("Collection on") : tr("Collection off")}</span>
      </Show>
      <span class="an-state" classList={{ current: props.current }}>
        {props.current === undefined
          ? tr("Unavailable")
          : props.current
            ? trc("analytics", "Current")
            : trc("analytics", "Last known (excluded)")}
      </span>
    </div>
  );
}

function VoiceCard(props: { voice: VoiceReport }) {
  const read = () => props.voice.read;
  return (
    <article class="an-card">
      <MachineHead route={props.voice.route} current={read()?.current} enabled={read()?.enabled} />
      <Show when={read()}>
        {(r) => {
          const totals = () => r().totals;
          const errors = () => Object.keys(totals().error_codes).sort();
          return (
            <>
              <Show
                when={Object.keys(totals().counters).length || errors().length}
                fallback={
                  <div class="an-blank">
                    <Icon name="mic" size={20} />
                    {tr("No voice data reported for this period")}
                  </div>
                }
              >
                <div class="an-stats">
                  <Counts
                    title={tr("Requests")}
                    values={totals().counters}
                    labels={{
                      submitted: tr("Submitted"),
                      completed: tr("Completed"),
                      failed: tr("Failed"),
                      cancelled: tr("Cancelled"),
                      uncertain: trc("analytics", "Unconfirmed"),
                    }}
                  />
                  <Counts
                    title={tr("Duration")}
                    values={totals().counters}
                    labels={{
                      audio_ms: tr("Accepted audio"),
                      queue_ms: tr("Total queue time"),
                      processing_ms: tr("Total processing time"),
                    }}
                  />
                  <Show when={errors().length}>
                    <Stats title={tr("Errors by type")}>
                      <For each={errors()}>
                        {(code) => <Stat label={codeLabel(code)}>{localNumber(totals().error_codes[code])}</Stat>}
                      </For>
                    </Stats>
                  </Show>
                </div>
              </Show>
              <Show when={!r().identified}>
                <div class="an-warn">{tr("Computer identity unavailable. Excluded from totals.")}</div>
              </Show>
            </>
          );
        }}
      </Show>
      <Show when={props.voice.error}>
        <div class="an-warn">{props.voice.error}</div>
      </Show>
    </article>
  );
}

export function VoiceCards(props: { report?: Report }) {
  return (
    <div class="an-machines">
      <Show
        when={props.report}
        fallback={
          <div class="an-card" aria-hidden="true">
            <div class="an-head">
              <span class="an-skeleton" />
            </div>
            <div class="an-blank">
              <span class="an-skeleton" />
            </div>
          </div>
        }
      >
        {(report) => (
          <Index each={report().voice} fallback={<div class="an-card an-blank">{tr("No observations")}</div>}>
            {(v) => <VoiceCard voice={v()} />}
          </Index>
        )}
      </Show>
    </div>
  );
}

const timings = (): Record<string, string> => ({
  work_ms: tr("Work"),
  approval_wait_ms: tr("Approval wait"),
  input_wait_ms: tr("Input wait"),
});

export function DayDetail(props: { row: Row; reliability: boolean; close: () => void }) {
  const values = () => props.row.counters;
  const samples = () => Object.keys(props.row.histograms).filter((k) => props.row.histograms[k].count > 0);
  return (
    <aside class="an-card an-day" classList={{ reliability: props.reliability }}>
      <div class="an-head">
        <MachineLabel alias={machineName(props.row.route)} />
        <strong>{providerName(props.row.provider)}</strong>
        <span>{props.row.producer}</span>
        <span>{props.row.date} UTC</span>
        <Show when={!props.row.current}>
          <span class="an-warn">{trc("analytics", "Last known (excluded)")}</span>
        </Show>
        <button type="button" class="icon-btn" onClick={props.close} aria-label={tr("Close")}>
          <Icon name="x" size={14} />
        </button>
      </div>
      <div class="an-stats">
        <Counts
          title={tr("Turns")}
          values={values()}
          labels={{
            turn_started: tr("Started"),
            turn_completed: tr("Completed"),
            turn_interrupted: tr("Interrupted"),
          }}
        />
        <Counts title={tr("Duration")} values={values()} labels={timings()} />
        <Counts
          title={tr("Requests")}
          values={values()}
          labels={{
            approval_requested: tr("Approvals requested"),
            approval_resolved: tr("Approvals resolved"),
            input_requested: tr("Input requested"),
            input_resolved: tr("Input resolved"),
          }}
        />
        <Counts
          title={tr("Tokens")}
          values={values()}
          labels={{
            input_tokens: tr("Input"),
            output_tokens: tr("Output"),
            cache_tokens: tr("Cache"),
            reasoning_tokens: tr("Reasoning"),
          }}
        />
        <div class="an-reliability">
          <Counts
            title={tr("Delivery")}
            values={values()}
            labels={{
              delivery_submitted: tr("Submitted"),
              delivery_failed: tr("Failed"),
              delivery_uncertain: trc("analytics", "Unconfirmed"),
            }}
          />
          <Counts
            title={tr("Recovery")}
            values={values()}
            labels={{
              recovery_attempt: tr("Recovery attempts"),
              recovery_succeeded: tr("Recovered"),
              recovery_exhausted: tr("Attempts exhausted"),
            }}
          />
          <Counts
            title={tr("Failures")}
            values={values()}
            labels={{
              failure_authentication: tr("Authentication"),
              failure_rate_limit: tr("Rate limit"),
              failure_quota: tr("Quota"),
              failure_policy: tr("Policy"),
              failure_network: tr("Network"),
              failure_service: tr("Service"),
              failure_unknown: tr("Unknown"),
            }}
          />
        </div>
        <Show when={samples().length}>
          <Stats title={tr("Average duration")}>
            <For each={samples()}>
              {(k) => {
                const h = () => props.row.histograms[k];
                return (
                  <Stat label={timings()[k]}>
                    {mean(h())} <small>{h().count === 1 ? tr("1 sample") : tr("%n samples", h().count)}</small>
                  </Stat>
                );
              }}
            </For>
          </Stats>
        </Show>
      </div>
      <Show when={!Object.keys(values()).length && !samples().length}>
        <div class="an-blank">{tr("No observations")}</div>
      </Show>
    </aside>
  );
}

const codes = (values: string[]) => values.map(codeLabel).join(", ");
function ComputerCoverage(props: { computer: ComputerReport }) {
  const c = () => props.computer;
  return (
    <article class="an-card">
      <MachineHead route={c().route} current={c().current} enabled={c().collecting} partial={c().partial} />
      <Show when={c().error}>
        <div class="an-warn">{c().error}</div>
      </Show>
      <div class="an-stats">
        <Stats title={tr("Report")}>
          <Stat label={trc("analytics", "Generated")}>{timeText(c().generated_at)}</Stat>
          <Stat label={tr("Revision")}>{localNumber(c().revision)}</Stat>
          <Stat label={tr("Start")}>{timeText(c().start)}</Stat>
          <Stat label={tr("End")}>{timeText(c().end)}</Stat>
          <Show when={c().waits}>
            {(w) => (
              <Stat label={tr("Unresolved waits")}>
                {localNumber(w().observed)}
                <Show when={!w().complete}>
                  <small class="an-warn">{tr("Incomplete observation")}</small>
                </Show>
              </Stat>
            )}
          </Show>
          <Show when={c().gaps.length}>
            <Stat label={tr("Gaps")}>{codes(c().gaps)}</Stat>
          </Show>
          <Show when={c().unsupported.length}>
            <Stat label={tr("Unsupported")}>{codes(c().unsupported)}</Stat>
          </Show>
        </Stats>
        <Stats title={tr("By provider")}>
          <For each={c().providers}>
            {(p) => (
              <Stat label={providerName(p.provider)}>
                {p.partial === null ? tr("Unknown") : p.partial ? tr("Partial data") : tr("Reported")}
                <Show when={p.unsupported?.length}>
                  <small>{tr("Missing support for %1", codes(p.unsupported!))}</small>
                </Show>
              </Stat>
            )}
          </For>
        </Stats>
      </div>
    </article>
  );
}

// These totals count unique agent reports. Speech reads can have a different freshness.
export function Coverage(props: { report: Report; voice: boolean }) {
  const r = () => props.report;
  const [open, setOpen] = createSignal(false);
  return (
    <details class="an-read" onToggle={(e) => setOpen(e.currentTarget.open)}>
      <summary>
        {props.voice ? tr("Agent coverage") : tr("Coverage")}
        <span class="tu-count">
          {r().present}/{r().routes}
        </span>
      </summary>
      <Show when={open()}>
        <Show when={r().peer_limit}>
          <div class="an-warn">
            {tr("This view includes at most 32 configured computers. Additional configured routes are omitted.")}
          </div>
        </Show>
        <div class="an-card an-stats">
          <Stats title={tr("Scope")}>
            <Stat label={tr("UTC range")}>
              {r().from} – {r().through}
            </Stat>
            <Stat label={tr("Selected routes")}>{localNumber(r().routes)}</Stat>
            <Stat label={tr("Current computers")}>{localNumber(r().present)}</Stat>
          </Stats>
          <Stats title={tr("Current totals")}>
            <Stat label={tr("Completed turns")}>{measure(r().totals, "turn_completed")}</Stat>
            <Stat label={tr("Work")}>{measure(r().totals, "work_ms")}</Stat>
          </Stats>
          <Stats title={tr("Work duration")}>
            <Stat label={tr("Samples")}>{r().work ? localNumber(r().work!.count) : tr("Unavailable")}</Stat>
            <Stat label={tr("Weighted mean")}>{r().work?.count ? mean(r().work!) : tr("Unavailable")}</Stat>
          </Stats>
        </div>
        <div class="an-machines">
          <Index each={r().missing}>
            {(m) => (
              <article class="an-card">
                <MachineHead route={m().route} />
                <div class="an-warn">{m().error}</div>
              </article>
            )}
          </Index>
          <Index each={r().computers}>{(c) => <ComputerCoverage computer={c()} />}</Index>
        </div>
      </Show>
    </details>
  );
}
