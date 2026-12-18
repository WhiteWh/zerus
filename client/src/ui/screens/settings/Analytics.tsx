import { viewSlot } from "../../view-memory";
import { batch, For, Show, createEffect, createSignal, on, onCleanup, onMount } from "solid-js";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { inTauri } from "../../../bridge";
import { DailyRange } from "./DailyRange";
import { UsageStorage, PolicyNumber, validNumber } from "./UsageStorage";
import { AgentTile } from "../../sessions/SessionCard";
import { agentKind } from "../../../store/catalog";
import { MachineLabel } from "../../components/MachineLabel";
import { Coverage, DayDetail, machineName, providerName, VoiceCards } from "../../usage/AnalyticsCards";
import { Pager } from "../../usage/Pager";
import { Icon } from "../../lib/icons";
import { Actions, Check, Group, Row, Select, Status, Table } from "./ui";
import { tr, trNoop } from "../../../i18n";
import { PROVIDERS, defaultRange, measure, type Report, type Row as Bucket } from "./analytics-text";

// A single core controller owns daily reads, policy epochs and confirmations.
// Only Storage requests changes. Reports can include configured SSH routes.
interface View {
  status: string;
  busy: boolean;
  mutating: boolean;
  can_refresh: boolean;
  can_export: boolean;
  can_change_local: boolean;
  peers: string[];
  peer_limit: boolean;
  selection: string;
  from: string | null;
  through: string | null;
  local: { enabled: boolean; retention_days: number; epoch: string; reads: number } | null;
  report: Report | null;
  purge_pending: boolean;
  shorten_pending: number | null;
}
interface Rows {
  rows: Bucket[];
  offset: number;
  total: number;
}

const AGE_MS = 60_000;
const key = (r: Bucket) => `${r.date}|${r.route}|${r.provider}|${r.producer}`;

const useDailyView = viewSlot(() => ({ period: undefined as ReturnType<typeof defaultRange> | undefined, provider: "" }));

export function AnalyticsSection(props: {
  tab?: "tokens" | "activity" | "reliability" | "voice";
  selection?: string;
  profileVisit?: boolean;
}) {
  const storage = !props.tab;
  const selection = () => props.selection ?? "";
  const saved = storage || props.profileVisit ? { period: undefined, provider: "" } : useDailyView();
  const range = (!storage && saved.period) || defaultRange(Date.now());
  const [view, setView] = createSignal<View | undefined>();
  const [from, setFrom] = createSignal(range.from);
  const [through, setThrough] = createSignal(range.through);
  const [provider, setProvider] = createSignal(storage ? "" : saved.provider);
  onCleanup(() => { if (!storage) saved.provider = provider(); });
  const [rows, setRows] = createSignal<Rows | undefined>();
  const [selected, setSelected] = createSignal<string | undefined>();
  const [enabled, setEnabled] = createSignal(false);
  const [retention, setRetention] = createSignal("");
  const [review, setReview] = createSignal<string | undefined>();
  // A call that failed outright; the status line says why until the next view.
  const [failure, setFailure] = createSignal<string | undefined>();
  let localReads = 0;
  const [policyEpoch, setPolicyEpoch] = createSignal<string>();

  // A refresh first invalidates every route in the native controller. Keep the
  // last complete drawing for this exact query until its replacement arrives.
  const [settled, setSettled] = createSignal<Report>();
  const [requested, setRequested] = createSignal(false);
  const [paging, setPaging] = createSignal(false);
  let offset = 0,
    viewSeq = 0,
    rowSeq = 0,
    ready = false,
    gone = false,
    queued = false;
  const current = (v: View) => v.selection === selection() && v.from === from() && v.through === through();
  const readRows = () => {
    const serial = ++rowSeq;
    if (storage || !settled() || working()) return;
    setPaging(true);
    invoke<Rows>("analytics_rows", { provider: provider(), offset }).then(
      (page) => {
        if (gone || serial !== rowSeq) return;
        batch(() => {
          setPaging(false);
          setRows(page);
          offset = page.offset;
          if (!page.rows.some((r) => key(r) === selected())) setSelected(undefined);
        });
      },
      (error) => {
        if (!gone && serial === rowSeq) {
          setPaging(false);
          setRows(undefined);
          setFailure(String(error));
        }
      },
    );
  };
  const failed = (error: unknown) => {
    setFailure(String(error));
    setRequested(false);
  };
  const apply = (next: View) => {
    if (gone) return;
    setFailure(undefined);
    setView(next);
    setRequested(false);
    if (queued && !next.busy && !next.mutating) {
      queued = false;
      refresh();
      return;
    }
    if (current(next) && next.local && next.local.reads !== localReads) {
      localReads = next.local.reads;
      setPolicyEpoch(next.local.epoch);
      setEnabled(next.local.enabled);
      setRetention(String(next.local.retention_days));
    }
    if (storage || next.busy || next.mutating) return;
    const report = current(next) ? next.report : null;
    if (!report || report.from !== from() || report.through !== through()) {
      setPaging(false);
      setSettled(undefined);
      setRows(undefined);
      ++rowSeq;
      return;
    }
    setSettled(report);
    readRows();
  };
  const fetchView = (command = "analytics_view", args?: Record<string, unknown>) => {
    const serial = ++viewSeq;
    void invoke<View>(command, args).then(
      (next) => {
        if (gone || serial !== viewSeq) return;
        // Storage shares this controller with the previous Analytics tab.
        // A refresh while that tab is still reading returns its old query.
        if (!current(next) && (next.busy || next.mutating)) queued = true;
        batch(() => apply(next));
      },
      (error) => {
        if (!gone && serial === viewSeq) failed(error);
      },
    );
  };
  // The clicks that may open a question, still on their way.
  let changing: Promise<unknown> = Promise.resolve();
  const change = <T,>(call: Promise<T>) => {
    changing = Promise.all([changing, call.catch(() => {})]);
    return call;
  };
  const refresh = () => {
    if (gone || !ready) return;
    if (requested() || view()?.busy || view()?.mutating) {
      queued = true;
      return;
    }
    queued = false;
    ++rowSeq;
    setPaging(false);
    setRequested(true);
    setFailure(undefined);
    fetchView("analytics_refresh", { selection: selection(), from: from(), through: through() });
  };
  const reset = () => {
    ++rowSeq;
    setRows(undefined);
    setSettled(undefined);
    setSelected(undefined);
    offset = 0;
    refresh();
  };

  onMount(() => {
    if (!inTauri()) return;
    let stop: (() => void) | undefined;
    // Subscribe before starting the read, including when a tab is reopened
    // while the same controller is already reading another selection.
    const start = () => {
      if (gone) return;
      ready = true;
      if (storage) {
        void invoke<View>("analytics_configure_answer", { confirm: false })
          .then(() => invoke<View>("analytics_purge", { confirm: false }))
          .then(refresh, refresh);
      } else refresh();
    };
    listen<{ refresh: boolean }>("analytics-changed", (e) => {
      // The last rendered view can still be mutating. Read the completion
      // before deciding whether a new summary can start.
      if (e.payload.refresh) queued = true;
      fetchView();
    }).then((off) => {
      if (gone) off();
      else {
        stop = off;
        start();
      }
    }, start);
    const timer = setInterval(() => {
      if (requested()) return;
      if (view()?.busy || view()?.mutating) fetchView();
      else fetchView("analytics_age");
    }, AGE_MS);
    onCleanup(() => {
      gone = true;
      stop?.();
      clearInterval(timer);
      // Whatever the last view showed, once the clicks still on their way
      // have answered: a question asked meanwhile is cancelled too, and a
      // cancel with none open does nothing.
      if (storage)
        void changing
          .then(() =>
            Promise.all([
              invoke("analytics_configure_answer", { confirm: false }),
              invoke("analytics_purge", { confirm: false }),
            ]),
          )
          .catch(() => {});
    });
  });
  const move = (at: number) => {
    offset = at;
    setRows(undefined);
    setSelected(undefined);
    readRows();
  };

  createEffect(on(selection, reset, { defer: true }));
  const detail = () => rows()?.rows.find((r) => key(r) === selected());
  const metrics = () =>
    props.tab === "reliability"
      ? [
          ["turn_interrupted", trNoop("Interrupted turns")],
          ["delivery_failed", trNoop("Failed deliveries")],
          ["recovery_attempt", trNoop("Recovery attempts")],
          ["recovery_succeeded", trNoop("Recovered")],
        ]
      : [
          ["turn_completed", trNoop("Completed turns")],
          ["work_ms", trNoop("Work")],
          ["approval_wait_ms", trNoop("Approval wait")],
          ["input_wait_ms", trNoop("Input wait")],
        ];
  // Checked at the click (Qt's fresh(m_local)) and pinned to the epoch of
  // this computer's read; a shorter retention is asked first
  // (shorten_pending), and the status says why a click does nothing.
  const applyLocal = () => {
    void change(invoke<View>("analytics_configure", { enabled: enabled(), retentionDays: +retention() })).then(
      apply,
      failed,
    );
  };
  // A question's answer; one that failed asks again (the page still
  // holds its question).
  const answer = (command: string) => (yes: boolean) =>
    invoke<View>(command, { confirm: yes }).then(apply, (error) => {
      failed(error);
      throw error;
    });
  const openReview = () => {
    void invoke<string | null>("analytics_review").then((text) => {
      if (text) setReview(text);
    }, failed);
  };
  const metric = (totals: Record<string, number>, key: string) => (key in totals ? measure(totals, key) : "—");
  const working = () =>
    requested() || !!view()?.busy || !!view()?.mutating || (!storage && inTauri() && !view() && !failure());
  const canEdit = () => {
    const v = view();
    return !working() && !!v?.can_change_local && current(v) && !!v.local;
  };
  const loading = () => !settled() && working();
  const loadingRows = () => !rows() && (working() || paging());

  return (
    <>
      <Show when={!storage}>
        <div class="tu-line tu-heading an-heading">
          <h3>
            {props.tab === "activity"
              ? tr("Daily agent work")
              : props.tab === "voice"
                ? tr("Voice processing")
                : tr("Reliability")}
          </h3>
          <div class="tu-inline tu-period">
            <DailyRange
              from={from()}
              through={through()}
              apply={(a, b) => {
                batch(() => {
                  saved.period = { from: a, through: b };
                  setFrom(a);
                  setThrough(b);
                  reset();
                });
              }}
            />
            <button type="button" class="icon-btn" disabled={working()} onClick={refresh} aria-label={tr("Refresh")}>
              <span class="an-refresh" classList={{ "su-spin": working() }}>
                <Icon name="refresh-cw" size={16} />
              </span>
            </button>
            <button
              type="button"
              class="icon-btn"
              disabled={working() || !view()?.can_export || !settled()}
              onClick={openReview}
              title={tr("Review aggregate diagnostics…")}
              aria-label={tr("Review aggregate diagnostics…")}
            >
              <Icon name="file-text" size={16} />
            </button>
          </div>
        </div>
        <Show when={failure()}>{(error) => <Status kind="error">{error()}</Status>}</Show>
        <Show
          when={settled() || loading()}
          fallback={
            <Show when={!failure()}>
              <div class="an-card an-blank">{tr("No current read available.")}</div>
            </Show>
          }
        >
          <div class="an-report" aria-busy={working() || paging()}>
            <Show when={props.tab !== "voice"} fallback={<VoiceCards report={settled()} />}>
              <div class="tu-box">
                <div class="tu-kpis">
                  <For each={metrics()}>
                    {([k, label]) => (
                      <div class="tu-metric">
                        <span>{tr(label)}</span>
                        <b title={settled() ? measure(settled()!.totals, k) : undefined}>
                          <Show when={settled()} fallback={<span class="an-skeleton" aria-hidden="true" />}>
                            {metric(settled()!.totals, k)}
                          </Show>
                        </b>
                      </div>
                    )}
                  </For>
                </div>
              </div>
              <section class="tu-box an-buckets">
                <div class="tu-line an-tools">
                  <h3>{tr("By provider")}</h3>
                  <Select
                    value={provider()}
                    label={trNoop("Provider")}
                    onChange={(v) => {
                      setProvider(v);
                      move(0);
                    }}
                    options={[
                      { value: "", label: tr("All providers") },
                      ...PROVIDERS.map((p) => ({ value: p, label: providerName(p) })),
                    ]}
                  />
                  <div classList={{ "an-pending": !rows() }}>
                    <Pager count={rows()?.total ?? 0} at={rows()?.offset ?? 0} size={50} move={move} />
                  </div>
                </div>
                <div class="an-split">
                  <Table
                    class="an-table"
                    label={props.tab === "reliability" ? trNoop("Reliability") : trNoop("Daily agent work")}
                    rows={rows()?.rows ?? []}
                    rowKey={key}
                    selected={selected()}
                    onSelect={setSelected}
                    empty={
                      <Show when={loadingRows()} fallback={<span class="muted">{tr("No observations")}</span>}>
                        <span class="an-skeleton" aria-hidden="true" />
                      </Show>
                    }
                    columns={[
                      { key: "day", label: trNoop("UTC day"), class: "tabular", render: (r) => r.date },
                      {
                        key: "computer",
                        label: trNoop("Computer"),
                        render: (r) => (
                          <span title={machineName(r.route)}>
                            <MachineLabel alias={machineName(r.route)} />
                            <Show when={!r.current}>
                              <small>{tr(" (last known)")}</small>
                            </Show>
                          </span>
                        ),
                      },
                      {
                        key: "provider",
                        label: trNoop("Provider"),
                        render: (r) => (
                          <span class="tu-inline">
                            <Show when={r.provider !== "other"}>
                              <AgentTile agent={agentKind(r.provider)} size={18} />
                            </Show>
                            {providerName(r.provider)}
                          </span>
                        ),
                      },
                      { key: "producer", label: trNoop("Producer"), render: (r) => r.producer },
                      ...metrics().map(([key, label]) => ({
                        key,
                        label,
                        class: "num",
                        render: (r: Bucket) => (
                          <span title={measure(r.counters, key)}>{metric(r.counters, key)}</span>
                        ),
                      })),
                    ]}
                  />
                  <Show when={detail()}>
                    {(r) => (
                      <DayDetail
                        row={r()}
                        reliability={props.tab === "reliability"}
                        close={() => setSelected(undefined)}
                      />
                    )}
                  </Show>
                </div>
              </section>
            </Show>
            <Show when={settled()}>{(r) => <Coverage report={r()} voice={props.tab === "voice"} />}</Show>
          </div>
        </Show>
      </Show>
      <Show when={storage}>
        <Group
          anchor="analytics" title={trNoop("Analytics")}
          aside={
            <button type="button" class="icon-btn" disabled={working()} onClick={refresh} aria-label={tr("Refresh")}>
              <Icon name="refresh-cw" size={14} />
            </button>
          }
        >
          <Check
            label={trNoop("Collect content-free agent analytics")}
            checked={enabled()}
            disabled={!canEdit()}
            onChange={setEnabled}
          />
          <Row label={trNoop("Daily aggregate retention")}>
            <PolicyNumber
              value={retention()}
              max={90}
              suffix={tr("days")}
              label={tr("Daily aggregate retention")}
              disabled={!canEdit()}
              onChange={setRetention}
            />
          </Row>
          <Actions>
            <button
              type="button"
              class="btn primary"
              disabled={
                !canEdit() ||
                !validNumber(retention(), 90) ||
                (enabled() === view()?.local?.enabled && +retention() === view()?.local?.retention_days)
              }
              onClick={applyLocal}
            >
              {tr("Apply locally")}
            </button>
            <button
              type="button"
              class="btn danger"
              disabled={!canEdit()}
              onClick={() => void change(invoke<View>("analytics_purge_check")).then(apply, failed)}
            >
              <Icon name="trash" size={13} />
              {tr("Purge local history…")}
            </button>
            <Show when={failure() || (!working() && !view()?.can_change_local && view()?.status)}>
              {(text) => <Status kind="muted">{text()}</Status>}
            </Show>
          </Actions>
        </Group>
        <UsageStorage epoch={policyEpoch()} changed={refresh} />
        <Show when={view()?.shorten_pending}>
          {(days) => (
            <Question
              title={tr("Shorten local analytics history?")}
              yes={tr("Shorten retention")}
              text={tr(
                "Keep only the latest %1 UTC days of agent analytics on this computer. Older daily aggregates and older token detail will be deleted. Speech statistics and durable delivery receipts are unaffected.",
                days(),
              )}
              answer={answer("analytics_configure_answer")}
            />
          )}
        </Show>
        <Show when={view()?.purge_pending}>
          <Question
            title={tr("Purge local agent analytics?")}
            yes={tr("Purge local history")}
            text={tr(
              "Permanently delete all retained agent analytics on this computer. Speech statistics, other computers and durable delivery receipts are unaffected. Collection keeps its current enabled/disabled setting.",
            )}
            answer={answer("analytics_purge")}
          />
        </Show>
      </Show>
      <Show when={review()}>
        {(text) => (
          <Review
            text={text()}
            close={(save) => {
              setReview(undefined);
              // Cancel keeps nothing to save; only Save file… writes, after its own dialog.
              void invoke(save ? "analytics_save_review" : "analytics_review_cancel").catch(failed);
            }}
          />
        )}
      </Show>
    </>
  );
}

/** A destructive question: the action, or Cancel (the default). An answer
 *  that could not be delivered asks again. */
export function Question(props: {
  title: string;
  text: string;
  yes: string;
  answer: (yes: boolean) => Promise<unknown>;
}) {
  let dialog: HTMLDialogElement | undefined;
  const answer = (yes: boolean) => {
    if (dialog?.open) dialog.close();
    props.answer(yes).catch(() => {
      if (dialog?.isConnected && !dialog.open) dialog.showModal();
    });
  };
  onCleanup(() => {
    if (dialog?.open) dialog.close();
  });
  return (
    <dialog
      class="dlg"
      ref={(el) => {
        dialog = el;
        queueMicrotask(() => el.showModal());
      }}
      aria-labelledby="analytics-question-title"
      onCancel={(e) => {
        e.preventDefault();
        answer(false);
      }}
    >
      <div class="dlg-head">
        <h2 id="analytics-question-title">{props.title}</h2>
      </div>
      <div class="dlg-body">{props.text}</div>
      <div class="dlg-foot">
        <span class="spacer" />
        <button type="button" class="btn danger" onClick={() => answer(true)}>
          {props.yes}
        </button>
        <button type="button" class="btn primary" autofocus onClick={() => answer(false)}>
          {tr("Cancel")}
        </button>
      </div>
    </dialog>
  );
}

/** Review aggregate diagnostics: the exact text Save file… saves. */
function Review(props: { text: string; close: (save: boolean) => void }) {
  let dialog: HTMLDialogElement | undefined;
  const close = (save: boolean) => {
    if (dialog?.open) dialog.close();
    props.close(save);
  };
  onCleanup(() => {
    if (dialog?.open) dialog.close();
  });
  return (
    <dialog
      class="dlg wide"
      ref={(el) => {
        dialog = el;
        queueMicrotask(() => el.showModal());
      }}
      aria-labelledby="analytics-review-title"
      onCancel={(e) => {
        e.preventDefault();
        close(false);
      }}
    >
      <div class="dlg-head">
        <h2 id="analytics-review-title">{tr("Review aggregate diagnostics")}</h2>
      </div>
      <div class="dlg-body">
        {tr(
          "Review these aggregate fields before saving a local JSON file. Computer numbers are anonymous within this file. This export includes no logs, message content, account details or native identifiers, and is never uploaded automatically.",
        )}
        <pre class="an-json" aria-label={tr("Aggregate diagnostics")}>
          {props.text}
        </pre>
      </div>
      <div class="dlg-foot">
        <span class="spacer" />
        <button type="button" class="btn" onClick={() => close(true)}>
          {tr("Save file…")}
        </button>
        <button type="button" class="btn primary" autofocus onClick={() => close(false)}>
          {tr("Cancel")}
        </button>
      </div>
    </dialog>
  );
}
