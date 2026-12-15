import { For, Show, createSignal, onCleanup, onMount } from "solid-js";
import { readTaskPage } from "../../bridge";
import { tr } from "../../i18n";
import { catalog, orderedRows } from "../../store/catalog";
import { groupOf, INBOX } from "../../store/organization";
import { notify } from "../../store/actions";
import type { Outcome } from "../../types";
import { TaskSessionSelect } from "../screens/TaskSessionSelect";
import { recoverable } from "../screens/task-continuity";
import { decodeTaskRows, object, type Task } from "../screens/tasks-ui";
import type { ActionRow } from "./actions-ui";
import type { Session } from "./types";

const LIMIT = 10;
const identity = (s: ActionRow) => s.launchId ? "launch_id:" + s.launchId : s.runId ? "run_id:" + s.runId : "";
export function impactProject(row: ActionRow) {
  if (!row.tracked || !identity(row) || !catalog.rows[row.key]) return;
  const project = groupOf(row.key);
  return project && project !== INBOX ? project : undefined;
}

// One indexed read for the original session only. Never apply a choice to a
// hidden second page, to children or to a later occupant of this name.
export function createTaskImpact(row: ActionRow) {
  const project = impactProject(row);
  const [loading, setLoading] = createSignal(!!project);
  const [failed, setFailed] = createSignal(false);
  const [partial, setPartial] = createSignal(false);
  const [rows, setRows] = createSignal<Task[]>([]);
  const [choice, setChoice] = createSignal<"keep" | "todo" | "assign">("keep");
  const [target, setTarget] = createSignal<Session>();
  const scope = { host: row.computer, sessionId: identity(row) };
  let closed = false;
  onCleanup(() => { closed = true; });
  onMount(() => {
    if (!project) return;
    void readTaskPage(project, "active", LIMIT, null, scope).then(reply => {
      if (closed) return;
      const data = object(reply), page = object(data.page);
      if (!Array.isArray(data.tasks) || data.tasks.length > LIMIT || page.stage !== "active") throw Error();
      const items = decodeTaskRows(data.tasks, "active");
      if (items.length !== data.tasks.length) throw Error();
      setRows(items.filter(t => t.executor.host === scope.host && t.executor.id === scope.sessionId));
      setPartial(!!page.next);
    }).catch(() => { if (!closed) setFailed(true); }).finally(() => { if (!closed) setLoading(false); });
  });

  const blocked = () => loading() || choice() === "assign" && !target();
  const capture = () => {
    const tasks = rows(), keep = blocked() || partial() || choice() === "keep", replacement = choice() === "assign" ? target() : undefined;
    let settled = false;
    return async (out?: Outcome) => {
      if (settled || keep || out?.outcome !== "done" || !project || !tasks.length || !tasks.every(recoverable)) return;
      settled = true;
      let changed = 0;
      try {
        const { submitRecovery } = await import("../../store/taskRecovery");
        for (const task of tasks) {
          await submitRecovery(project, task, "requeue", replacement);
          changed++;
        }
        notify("info", tr("Returned to To do. Nothing was sent."));
      } catch {
        notify("warn", tr("Confirmed %1 of %2 task changes. Check the remaining tasks before trying again.", changed, tasks.length), true);
      }
    };
  };

  const Panel = () => <>
    <Show when={loading()}><p class="hint" role="status">{tr("Checking unfinished tasks…")}</p></Show>
    <Show when={failed()}><p class="hint">{tr("Could not check unfinished tasks. No tasks will be changed.")}</p></Show>
    <Show when={rows().length || partial()}>
      <section class="tk-impact">
        <details open={rows().length <= 3}>
          <summary>{tr("Unfinished tasks in this session (%1)", rows().length + (partial() ? "+" : ""))}</summary>
          <For each={rows()}>{t => <div dir="auto" class="ell dlg-detail" title={t.title}>{t.id} {t.title}</div>}</For>
        </details>
        <Show when={!partial() && rows().every(recoverable)}
          fallback={<p class="hint">{tr("Review these tasks individually in Tasks. Their assignments will be kept.")}</p>}>
          <label><input type="radio" name="task-impact" checked={choice() === "keep"} onChange={() => setChoice("keep")} />{tr("Keep as interrupted")}</label>
          <label><input type="radio" name="task-impact" checked={choice() === "todo"} onChange={() => setChoice("todo")} />{tr("Back to To do")}</label>
          <label><input type="radio" name="task-impact" checked={choice() === "assign"} onChange={() => setChoice("assign")} />{tr("Reassign")}</label>
          <Show when={choice() === "assign"}><TaskSessionSelect required disabled={false} value={target()} onChange={s => setTarget(s && { ...s })}
            sessions={orderedRows().filter(s => s.key !== row.key && groupOf(s.key) === project)} /></Show>
          <Show when={choice() !== "keep"}><p class="hint">{tr("These tasks will return to To do after the session ends. Start them separately.")}</p></Show>
        </Show>
      </section>
    </Show>
  </>;
  return { Panel, capture, blocked };
}
