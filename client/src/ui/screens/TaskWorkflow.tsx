import { supportsTaskStart } from "../../store/taskStart";
import { TaskStartButton } from "./TaskStartButton";
import { createTaskReason } from "./TaskReason";
import { canCancel, requestTaskCancellation } from "../../store/taskCancel";
import { For, Show, createEffect, on } from "solid-js";
import { ACTION_ICON, ACTION_LABEL, actionLabel, actOnTask, boardActions, primaryAction, writingTask } from "../../store/taskBoard";
import { ordinaryReviewReturn, reportReviewOnly, type Task } from "./tasks-ui";
import { Icon } from "../lib/icons";
import { tr } from "../../i18n";

/** The mockup's workflow commands, without the menu-only Move to top. */
export function TaskWorkflow(props: { project: string; task: Task }) {
  const { show: showReason, clear: clearReason, Tip: ReasonTip } = createTaskReason();
  createEffect(on(() => `${props.project}\n${props.task.uuid}`, clearReason));
  return <><div class="tv-commands" role="group" aria-label={tr("Task workflow")}><For each={boardActions(props.task.stage).filter((a) => a !== "top" && (a !== "accept" || !reportReviewOnly(props.task)) && (a !== "back_to_todo" || ordinaryReviewReturn(props.task)))}>{(action) => <button class="btn small tv-cmd" classList={{ "is-primary": action === primaryAction(props.task.stage) }} aria-label={actionLabel(action)} title={actionLabel(action)} disabled={!props.task.writable || !!writingTask()} onClick={() => void actOnTask(props.project, props.task, { kind: action })}><Icon name={ACTION_ICON[action]} size={13} />{actionLabel(action)}</button>}</For><Show when={supportsTaskStart(props.task) && ["todo", "backlog"].includes(props.task.stage)}><TaskStartButton project={props.project} task={props.task} showReason={showReason} /></Show><Show when={props.task.stage === "active"}><button class="btn small tv-cmd" aria-label={tr("Cancel task…")} title={tr("Cancel task…")} disabled={!canCancel(props.task) || !!writingTask()} onClick={(e) => requestTaskCancellation(props.project, props.task, e.currentTarget)}><Icon name="x" size={13} />{tr("Cancel task…")}</button></Show></div><ReasonTip /></>;
}
