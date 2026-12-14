import { For, Show, createEffect, createMemo, createSignal, onCleanup } from "solid-js";
import { tr } from "../../i18n";
import { Icon } from "../lib/icons";
import { useModel, windowPort } from "./ProposalCards";
import { ReportDecision, TaskReportRead, reportLine, reportRows, type ReportRow } from "./decisions";
import { teamResultDownload, teamResultRead, teamTaskRead } from "../../bridge";
import type { ComputerId, TeamReportResult, TeamView } from "../../types";
import { TextInput } from "../lib/TextField";

// The reports the lead or the owner decides in the Team tab (task 11, Qt
// TeamPanel): an escalated report is accepted or rejected with the member's
// comment; an attempt without a report takes the member's last reply (task #362:
// the lead and the member's sub-lead may take it too, so the block stays in the
// lead's session; a member cannot use its own). Each sends once; a refusal says
// why on its row.

function Report(props: { computer: ComputerId; team: TeamView; row: ReportRow; onOpenReport?: (id: number) => void }) {
  const { model, tick } = useModel((changed) => new ReportDecision(windowPort, { computer: props.computer, team: props.team.id, teamName: props.team.name }, changed));
  const read = () => (tick(), model);
  const [comment, setComment] = createSignal("");
  const [rejecting, setRejecting] = createSignal(false);
  return (
    <div class="team-report" data-task={props.row.task} data-kind={props.row.kind}>
      <div class="team-report-line">
        <Icon name={props.row.kind === "report" ? "message-square" : "hourglass"} size={13} />
        <span class="ell" title={reportLine(props.row)}>{reportLine(props.row)}</span>
        <span class="grow" />
        <Show when={props.row.kind === "report"} fallback={
          <button class="btn small primary" disabled={read().sending} onClick={() => void model.useLastReply(props.row)}>{tr("Use last reply as report")}</button>
        }>
          <Show when={props.onOpenReport}>
            <button class="btn small" onClick={() => props.onOpenReport?.(props.row.task)}>{tr("Open report")}</button>
          </Show>
          <button class="btn small" disabled={read().sending} onClick={() => setRejecting(!rejecting())}>{tr("Reject…")}</button>
          <button class="btn small primary" disabled={read().sending} onClick={() => void model.accept(props.row)}>{tr("Accept")}</button>
        </Show>
      </div>
      <Show when={rejecting() && props.row.kind === "report"}>
        <div class="team-proposal-answers">
          <TextInput class="field" maxlength={4000} placeholder={tr("What should the member change?")} value={comment()} disabled={read().sending}
            onInput={(event) => setComment(event.currentTarget.value)} />
          <button class="btn small danger" disabled={read().sending || !comment().trim()} onClick={() => void model.reject(props.row, comment())}>{tr("Reject")}</button>
        </div>
      </Show>
      <Show when={read().notice}><div class="team-proposal-notice" role="status">{read().notice}</div></Show>
    </div>
  );
}

function ResultEvidence(props: { computer: ComputerId; team: string; task: number; result: TeamReportResult }) {
  const [busy, setBusy] = createSignal(false);
  const [body, setBody] = createSignal<string>();
  const [error, setError] = createSignal("");
  const [saved, setSaved] = createSignal("");
  const request = async (kind: "diff" | "log" | "artifact", artifact = "") => {
    if (busy()) return;
    setBusy(true); setError(""); setBody(undefined); setSaved("");
    const { computer, team, task, result } = props;
    try {
      if (kind === "artifact") {
        setSaved(await teamResultDownload(computer, team, task, result.attempt, result.id, artifact) ?? "");
      } else {
        setBody(await teamResultRead(computer, team, task, result.attempt, result.id, kind));
      }
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setBusy(false);
    }
  };
  return (
    <details>
      <summary>{tr("Attempt %1, revision %2", props.result.number, props.result.revision.slice(0, 12))}</summary>
      <p><code>{props.result.revision}</code> <span>{props.result.branch}</span></p>
      <div class="team-report-line">
        <button class="btn small" disabled={busy()} onClick={() => void request("diff")}>{tr("Open diff")}</button>
        <Show when={props.result.job}>
          <button class="btn small" disabled={busy()} onClick={() => void request("log")}>{tr("Open job log")}</button>
        </Show>
      </div>
      <For each={props.result.artifacts}>{(artifact) => (
        <p><button class="btn small" disabled={busy()} onClick={() => void request("artifact", artifact)}>
          {tr("Download %1", artifact)}
        </button></p>
      )}</For>
      <Show when={error()}><p role="alert" class="error-text">{error()}</p></Show>
      <Show when={saved()}><p role="status">{saved()}</p></Show>
      <Show when={body() !== undefined}><pre style={{ "white-space": "pre-wrap", "overflow-wrap": "anywhere" }}>{body() || tr("Nothing to display")}</pre></Show>
    </details>
  );
}

export function ArchivedTaskReport(props: { computer: ComputerId; team: string; task: number; onClose: () => void }) {
  const { model, tick } = useModel((changed) => new TaskReportRead(teamTaskRead, changed));
  const read = () => (tick(), model);
  const load = () => void model.open(props.computer, props.team, props.task);
  createEffect(load);
  onCleanup(() => model.close());
  return (
    <section class="team-report" aria-label={tr("Task report")}>
      <div class="team-report-line">
        <b>{read().detail?.task.archived ? tr("Archived task #%1", props.task) : tr("Task #%1 report", props.task)}</b>
        <span class="grow" />
        <button class="btn small" onClick={props.onClose}>{tr("Close")}</button>
      </div>
      <Show when={read().loading}><p role="status">{tr("Reading the report…")}</p></Show>
      <Show when={read().error}>
        <p class="error-text" role="alert">{read().error}</p>
        <button class="btn small" onClick={load}>{tr("Retry")}</button>
      </Show>
      <Show when={read().detail}>{(detail) => (
        <>
          <h3>{detail().task.title}</h3>
          <pre style={{ "white-space": "pre-wrap", "overflow-wrap": "anywhere" }}>{detail().report || tr("No report was recorded for this task")}</pre>
          <Show when={detail().report_truncated}><p>{tr("Only the beginning of this report is shown")}</p></Show>
          <For each={detail().results ?? []}>{(result) => (
            <ResultEvidence computer={props.computer} team={props.team} task={props.task} result={result} />
          )}</For>
        </>
      )}</Show>
    </section>
  );
}

export function TeamReports(props: { computer: ComputerId; team: TeamView; onOpenReport?: (id: number) => void }) {
  const rows = createMemo(() => reportRows(props.team));
  const archived = createMemo(() => props.team.tasks.filter((task) => task.archived));
  const [page, setPage] = createSignal(0);
  const start = () => Math.min(page() * 50, Math.max(0, Math.ceil(archived().length / 50) - 1) * 50);
  return (
    <>
    <Show when={rows().length > 0}>
      <div class="team-reports" role="list" aria-label={tr("Reports")}>
        <For each={rows().map((row) => `${row.kind}:${row.task}`)}>{(key) => (
          <Show when={rows().find((row) => `${row.kind}:${row.task}` === key)}>{(row) => <Report computer={props.computer} team={props.team} row={row()} onOpenReport={props.onOpenReport} />}</Show>
        )}</For>
      </div>
    </Show>
    <Show when={archived().length > 0}>
      <details class="team-reports">
        <summary>{tr("Archived reports (%1)", archived().length)}</summary>
        <For each={archived().slice(start(), start() + 50)}>{(task) => (
          <button class="btn small" onClick={() => props.onOpenReport?.(task.id)}>{`#${task.id} ${task.title}`}</button>
        )}</For>
        <Show when={archived().length > 50}>
          <button class="btn small" disabled={start() === 0} onClick={() => setPage(Math.max(0, page() - 1))}>{tr("Previous")}</button>
          <button class="btn small" disabled={start() + 50 >= archived().length} onClick={() => setPage(page() + 1)}>{tr("Next")}</button>
        </Show>
      </details>
    </Show>
    </>
  );
}
