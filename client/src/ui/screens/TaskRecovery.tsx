import { Show, createEffect, createMemo, createSignal, on, onCleanup, onMount } from "solid-js";
import { readTaskDetails } from "../../bridge";
import { tr } from "../../i18n";
import { change, notify, withRecoveryArchive } from "../../store/actions";
import { catalog } from "../../store/catalog";
import { archivedSession } from "../../store/archive";
import { archiveEvidence, checkArchive } from "../../store/taskArchives";
import { findTaskSession, projectSessions } from "../../store/taskContext";
import { taskDetails } from "../../store/taskDetails";
import { currentInterruption, resolveTask } from "../../store/taskRecovery";
import { writingTask } from "../../store/taskBoard";
import { restoreSession } from "../../store/restores";
import { selected } from "../../store/ui";
import { archiveNameOccupied, menuState, snapshotOf } from "../sessions/actions-ui";
import type { Session } from "../sessions/types";
import { Icon } from "../lib/icons";
import { TaskSessionSelect } from "./TaskSessionSelect";
import { continuityLabel, recoverable, recoveryKey } from "./task-continuity";
import { sessionIdentity, taskItem, type Task } from "./tasks-ui";

type Choice = "resume" | "reassign" | "requeue" | "done" | "cancel";
const label = (choice: Choice) => {
  switch (choice) {
    case "resume": return tr("Resume session");
    case "reassign": return tr("Reassign");
    case "requeue": return tr("Back to To do");
    case "done": return tr("Mark done");
    case "cancel": return tr("Cancel task");
  }
};

export default function TaskRecovery(props: { project: string; task: Task }) {
  const [pending, setPending] = createSignal<{ choice: Choice; task: Task; project: string; source?: Session }>();
  const row = () => findTaskSession()(props.task.executor);
  const proof = () => props.task.continuity === "missing" || props.task.continuity === "archived" ? archiveEvidence(props.task) : null;
  createEffect(on(() => recoveryKey(props.task), () => void checkArchive(props.task)));
  const source = createMemo(() => {
    const s = row();
    if (s && s.state !== "running" && menuState(s, true, false, undefined).change.enabled) return s;
    const a = proof();
    if (a && a !== "unknown") {
      const archived = archivedSession(props.task.executor.host!, a.machine || "", a);
      if (menuState(archived, true, false, undefined, { occupied: archiveNameOccupied(archived, catalog.rows) }).change.enabled) return archived;
    }
  });
  const evidence = () => {
    const detail = taskDetails.data();
    if (!detail || detail.uuid !== props.task.uuid || taskDetails.error() || taskDetails.before()) return;
    return [...detail.log].reverse().find(e => ["report", "progress", "comment"].includes(e.kind) && e.text.trim());
  };
  const enabled = () => recoverable(props.task) && !writingTask() && !taskDetails.loading()
    && !taskDetails.error() && taskDetails.data()?.uuid === props.task.uuid && taskDetails.data()?.historyRevision === props.task.historyRevision;
  const open = (choice: Choice) => {
    if (!enabled()) return;
    const origin = source();
    if (choice === "resume" && !origin) return;
    setPending({ choice, project: props.project, task: { ...props.task, executor: { ...props.task.executor } },
      source: choice === "resume" && origin ? { ...origin } : undefined });
  };
  const Confirm = () => {
    const { choice, task, project, source: captured } = pending()!;
    const [target, setTarget] = createSignal<Session>();
    const [launch, setLaunch] = createSignal(false);
    const [error, setError] = createSignal("");
    const [saving, setSaving] = createSignal(false);
    const eligible = (s?: Session) => s && (s.computer !== task.executor.host || sessionIdentity(s) !== task.executor.id);
    const current = () => eligible(selected()) ? selected() : undefined;
    const close = () => { if (!saving()) setPending(undefined); };
    let dialog!: HTMLDialogElement;
    onMount(() => dialog.showModal());
    onCleanup(() => { if (dialog.open) dialog.close(); });
    const commit = async () => {
      if (saving() || error() || choice === "reassign" && !target()) return;
      if (!enabled() || props.project !== project || recoveryKey(task) !== recoveryKey(props.task)) {
        setError(tr("The task or session changed. Nothing was changed."));
        return;
      }
      setSaving(true);
      try {
        if (choice === "resume") {
          if (captured?.archiveId) {
            const check = checkArchive(task, true);
            if (!check) throw Error(tr("Session unverified"));
            await check;
          }
          const latest = taskItem(await readTaskDetails(project, task.uuid, null));
          const live = source();
          if (!dialog.isConnected || !captured || !live || !currentInterruption(project, task)
            || !recoverable(latest) || recoveryKey(latest) !== recoveryKey(task)
            || captured.key !== live.key || captured.name !== live.name || captured.archiveId !== live.archiveId
            || captured.runId !== live.runId || captured.conversationId !== live.conversationId || captured.state !== live.state)
            throw Error(tr("The task or session changed. Nothing was changed."));
          if (captured.archiveId) await withRecoveryArchive(captured, restoreSession);
          else await change(snapshotOf(captured));
        } else {
          await resolveTask(project, task, choice === "reassign" ? "requeue" : choice, target(), launch());
          notify("info", choice === "reassign" || choice === "requeue" ? tr("Returned to To do. Nothing was sent.") : tr("Task closed."));
        }
        setPending(undefined);
      } catch (e) { setError(String(e)); }
      finally { setSaving(false); }
    };
    return <dialog ref={dialog} class="dlg tk-recover-dialog" aria-labelledby="tk-recover-title"
      onCancel={e => { e.preventDefault(); close(); }}>
      <div class="dlg-head"><Icon name="triangle-alert" size={16} /><h2 id="tk-recover-title">{label(choice)}</h2></div>
      <div class="dlg-body">
        <b>{task.id} {task.title}</b>
        <p>{choice === "resume" ? tr("Resume the original conversation. No task message will be sent again.")
          : choice === "done" ? tr("Confirm that the work is complete. The task will close with your decision in its history.")
          : choice === "cancel" ? tr("Close as cancelled without sending a message. The history and files will be kept.")
          : tr("End this assignment and return the task to To do. History and files stay with it. Start is a separate action.")}</p>
        <Show when={choice === "reassign"}>
          <TaskSessionSelect required value={target()} current={current()} sessions={projectSessions().filter(eligible)}
            disabled={saving()} onChange={s => setTarget(s && { ...s })} />
          <label><input type="checkbox" checked={launch()} onChange={e => setLaunch(e.currentTarget.checked)} />
            {tr("Start in a new session under this one")}</label>
        </Show>
        <Show when={error()}><div role="alert" class="notice danger">{error()}</div></Show>
      </div>
      <div class="dlg-foot">
        <button type="button" class="btn" autofocus disabled={saving()} onClick={close}>{tr("Go back")}</button>
        <button type="button" class="btn" classList={{ "solid-danger": choice === "cancel", primary: choice !== "cancel" }}
          disabled={saving() || !!error() || !enabled() || choice === "reassign" && !target()} onClick={commit}>{label(choice)}</button>
      </div>
    </dialog>;
  };
  return <section class="tk-recovery">
    <strong>{proof() === undefined ? tr("Checking archive…") : proof() === "unknown" ? tr("Session unverified") :
      proof() ? tr("Session archived") : continuityLabel(props.task.continuity)}</strong>
    <Show when={evidence()} fallback={<span>{tr("Check the task history before continuing.")}</span>}>{e =>
      <div class="tk-evidence" title={e().text}>{e().actor} — {e().text}</div>
    }</Show>
    <Show when={recoverable(props.task)} fallback={<span>{tr("Review the original execution before changing this task.")}</span>}>
      <div class="tk-recovery-actions">
        <Show when={source()}><button class="btn small primary" disabled={!enabled()} onClick={() => open("resume")}>
          {source()?.archiveId ? tr("Restore session") : label("resume")}</button></Show>
        <button class="btn small" disabled={!enabled()} onClick={() => open("reassign")}>{label("reassign")}</button>
        <button class="btn small" disabled={!enabled()} onClick={() => open("requeue")}>{label("requeue")}</button>
        <Show when={props.task.reviewAssignment?.owner !== "technical"}><button class="btn small" disabled={!enabled()} onClick={() => open("done")}>{label("done")}</button></Show>
        <button class="btn small ghost" disabled={!enabled()} onClick={() => open("cancel")}>{label("cancel")}…</button>
      </div>
    </Show>
    <Show when={pending()}><Confirm /></Show>
  </section>;
}
