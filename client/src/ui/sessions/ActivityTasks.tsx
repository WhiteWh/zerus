import { createContext, createMemo, For, Show, useContext, type Accessor } from "solid-js";
import { tr } from "../../i18n";
import { resolveTaskReference } from "../../bridge";
import { notify } from "../../store/actions";
import { taskProject } from "../../store/taskContext";
import { tasks } from "../../store/tasks";
import { openLinkedReference, SHORT_REFERENCE } from "../../store/taskLinks";
import { linkBoard, openTask } from "../../store/taskNavigation";
import { sessionIdentity } from "../screens/tasks-ui";
import { Icon } from "../lib/icons";
import type { Session } from "./types";

export const TaskSession = createContext<Accessor<Session | undefined>>();

/** The active list is bounded by the existing project window. Never link by a
 * session name alone, or infer the task of an arbitrary reply from timing. */
export function ActivityTasks() {
  const session = useContext(TaskSession);
  const links = createMemo(() => {
    const current = session?.(), project = taskProject()?.id;
    const id = current && sessionIdentity(current);
    if (!current || !project || !id || tasks.project() !== project || tasks.error()) return [];
    return tasks.tasks().filter(t => t.stage === "active" && t.executor.known
      && t.executor.host === current.computer && t.executor.id === id)
      .map(t => ({ project, uuid: t.uuid, id: t.id, title: t.title }));
  });
  return <Show when={links().length}>
    <nav class="act-tasks" aria-label={tr("Tasks in progress")}>
      <Icon name="list-todo" size={14} /><span>{tr("In progress")}</span>
      <For each={links()}>{link =>
        <button type="button" class="tchip accent" title={link.title} onClick={() => openTask(link.project, link.uuid)}>
          <span class="mono">{link.id}</span><span class="ell">{link.title}</span><Icon name="arrow-up-right" size={12} />
        </button>}
      </For>
    </nav>
  </Show>;
}

export function dispatchedTask(body?: string) {
  const ref = /^\[Zerus task ([^\r\n\]]+)\](?:\r?\n|$)/.exec(body?.slice(0, 1024) ?? "")?.[1];
  return ref && SHORT_REFERENCE.test(ref) ? ref : undefined;
}

export function ActivityTaskLink(props: { body?: string }) {
  const session = useContext(TaskSession);
  const link = () => {
    const ref = dispatchedTask(props.body);
    const project = ref && session?.() && taskProject();
    if (!project || !ref || ref.includes("/") && ref.slice(0, ref.lastIndexOf("/")) !== project.name) return;
    return { project: project.id, ref };
  };
  return <Show when={link()}>{target =>
    <button type="button" class="tchip accent" title={target().ref} onClick={() => {
      const { project, ref } = target();
      void openLinkedReference(project, ref, { resolve: resolveTaskReference, open: openTask, notify, unchanged: linkBoard() });
    }}><Icon name="list-todo" size={12} />{target().ref.split("/").pop()}</button>}
  </Show>;
}
