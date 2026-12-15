import { SessionPicker } from "../sessions/SessionPicker";
import { Show, createEffect, createMemo, createSignal, onCleanup, onMount } from "solid-js";
import { Portal } from "solid-js/web";
import { assign, canAssign, taskAssignmentPopover, setTaskAssignmentPopover } from "../../store/taskAssignment";
import { projectSessions, taskProject } from "../../store/taskContext";
import { selected } from "../../store/ui";
import { sessionIdentity, sessionLabel } from "./tasks-ui";
import { Icon } from "../lib/icons";
import type { Session } from "../sessions/types";
import { tr } from "../../i18n";

/** The approved Task executor menu, including its paged specific-session column. */
export default function TaskAssignmentPopover() {
  const request = taskAssignmentPopover()!, parent = selected() ? { ...selected()! } : undefined;
  const [sub, setSub] = createSignal(false);
  let el!: HTMLDivElement, returnFocus = false;
  const close = (focus = true) => { returnFocus = focus; if (taskAssignmentPopover() === request) setTaskAssignmentPopover(undefined); };
  const choose = (row?: Session, mode: "session" | "subagent" | "new_session" = "session") => { void assign(request.project, request.task, row ? { ...row } : undefined, mode); close(); };
  const rows = createMemo(() => sub() ? projectSessions().filter(s => canAssign(request.task, request.project, s)) : []);
  const parentLabel = () => parent ? sessionLabel({ host: parent.computer, name: parent.name, id: sessionIdentity(parent), known: true }) : tr("Unassigned");
  const current = (s: Session) => request.task.targetKind === "session" && request.task.target.host === s.computer && request.task.target.id === sessionIdentity(s);
  createEffect(() => { if (taskProject()?.id !== request.project || selected()?.key !== parent?.key) close(false); });
  createEffect(() => { sub(); const anchor = request.origin.getBoundingClientRect(), r = el.getBoundingClientRect(); el.style.left = `${Math.max(8, Math.min(anchor.left, innerWidth - r.width - 8))}px`; el.style.top = `${Math.max(8, Math.min(anchor.bottom + 4, innerHeight - r.height - 8))}px`; });
  createEffect(() => { if (sub()) queueMicrotask(() => el.querySelector("input")?.focus()); });
  onMount(() => {
    el.querySelector<HTMLElement>("button:not(:disabled)")?.focus();
    const outside = (e: PointerEvent) => { if (!el.contains(e.target as Node)) close(false); };
    addEventListener("pointerdown", outside); onCleanup(() => removeEventListener("pointerdown", outside));
  });
  onCleanup(() => { if (returnFocus) queueMicrotask(() => { if (request.origin.isConnected) request.origin.focus(); }); });
  return <Portal><div ref={el} class="menu tk-pop tk-assign" role="menu" aria-label={tr("Task executor")} data-shortcut-context="none" onKeyDown={(e) => {
    if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); close(); }
    if ((e.key === "ArrowDown" || e.key === "ArrowUp") && (e.target as HTMLElement).closest(".tk-assign-main")) { e.preventDefault(); const buttons = [...el.querySelectorAll<HTMLButtonElement>("button.menu-item:not(:disabled)")], i = buttons.indexOf(document.activeElement as HTMLButtonElement); buttons[(i + (e.key === "ArrowDown" ? 1 : -1) + buttons.length) % buttons.length]?.focus(); }
  }}><div class="tk-assign-cols"><div class="tk-assign-main">
    <button class="menu-item tk-mi" disabled={!parent || !canAssign(request.task, request.project, parent)} onClick={() => choose(parent)}><Icon name="monitor" size={14} /><span class="tk-mi-text"><span>Main session: {parentLabel()}</span><Show when={!parent}><small>{tr("Open the session to send this task to")}</small></Show></span></button>
    <div class="menu-label">{tr("New executor, created when the task starts")}</div>
    <button class="menu-item tk-mi" disabled={!parent || !canAssign(request.task, request.project, parent)} onClick={() => choose(parent, "subagent")}><Icon name="bot" size={14} /><span class="tk-mi-text">{tr("Subagent")}</span></button>
    <button class="menu-item tk-mi" disabled={!parent || !canAssign(request.task, request.project, parent)} onClick={() => choose(parent, "new_session")}><Icon name="plus" size={14} /><span class="tk-mi-text">{tr("New session")}</span></button>
    <div class="menu-sep" />
    <button class="menu-item tk-mi" onClick={() => choose()}><Icon name="users" size={14} /><span class="tk-mi-text">{tr("Unassigned")}<small>{tr("Assign later or start with the selected session.")}</small></span></button>
    <button class="menu-item tk-mi" classList={{ open: sub() }} aria-haspopup="true" aria-expanded={sub()} onClick={() => setSub(!sub())} onKeyDown={(e) => { if (e.key === "ArrowRight") { e.preventDefault(); setSub(true); } }}><Icon name="list-filter" size={14} /><span class="tk-mi-text">{tr("Specific session")}</span><Icon name="chevron-right" size={13} class="tk-mi-end" /></button>
  </div>
    <Show when={sub()}>
      <div class="tk-assign-sub" role="group" aria-label={tr("Specific session")} onKeyDown={e => {
        if (e.key === "ArrowLeft" && e.target instanceof HTMLInputElement && !e.target.value) {
          e.preventDefault();
          setSub(false);
          el.querySelector<HTMLElement>("[aria-haspopup=true]")?.focus();
        }
      }}>
        <SessionPicker sessions={rows()} showComputer label={tr("Specific session")} placeholder={tr("Find a session")}
          marker={row => current(row) ? tr("Current") : undefined} onChoose={row => { if (row) choose(row); }} />
      </div>
    </Show>
  </div></div></Portal>;
}
