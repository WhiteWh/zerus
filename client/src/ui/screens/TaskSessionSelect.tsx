import { createEffect, createMemo, createSignal, createUniqueId, onCleanup, onMount, Show } from "solid-js";
import { Portal } from "solid-js/web";
import { tr } from "../../i18n";
import { Icon } from "../lib/icons";
import { SessionPicker } from "../sessions/SessionPicker";
import type { Session } from "../sessions/types";
import { sessionIdentity } from "./tasks-ui";

export const taskCandidate = (s?: Session): s is Session =>
  !!s && s.tracked && s.state !== "archived" && !!s.catalogKey && !!sessionIdentity(s);

// A catalog row can change in place. Bind the choice to the identities
// checked by task_form_submit before the draft is reserved.
export const taskSessionKey = (s: Session) => JSON.stringify([
  s.key, s.computer, s.catalogKey, s.name, sessionIdentity(s), s.runId, s.conversationId,
]);
const caption = (s: Session) => (s.title || s.name.split("/").slice(2).join("/") || s.name)
  + (s.computer ? ` @${s.computer}` : "");

/** The same project projection as the board, paged only while the menu is open. */
export function TaskSessionSelect(props: {
  sessions: readonly Session[]; current?: Session; value?: Session; disabled: boolean;
  review?: boolean; required?: boolean;
  onChange: (session?: Session) => void;
}) {
  const id = createUniqueId();
  const label = () => props.review ? tr("Check assignee") : tr("Task executor");
  const empty = () => props.review ? tr("Choose a session") : props.required ? tr("Choose an executor.") : tr("Unassigned");
  let trigger!: HTMLButtonElement;
  const [open, setOpen] = createSignal(false);
  const close = (focus = true) => {
    setOpen(false);
    if (focus && trigger.isConnected && !trigger.disabled) trigger.focus({ preventScroll: true });
  };
  createEffect(() => { if (props.disabled) close(false); });

  const Menu = () => {
    let menu!: HTMLDivElement;
    // Review has a separate local, unambiguous identity check. The new
    // task menu also offers Activity, even before the board has loaded.
    const rows = createMemo(() => props.review ? props.sessions
      : props.sessions.filter(s => s.key !== props.current?.key && taskCandidate(s)));
    const choose = (session?: Session) => { if (!props.disabled) props.onChange(session); close(); };
    const keydown = (event: KeyboardEvent) => {
      if (!event.isComposing && event.key === "Escape") { event.preventDefault(); event.stopPropagation(); close(); }
    };
    const place = () => {
      const rect = trigger.getBoundingClientRect();
      const below = innerHeight - rect.bottom - 12, above = rect.top - 12;
      menu.style.width = `${Math.min(innerWidth - 16, Math.max(rect.width, 460))}px`;
      menu.style.height = `${Math.min(380, Math.max(above, below))}px`;
      menu.style.left = `${Math.max(8, Math.min(rect.left, innerWidth - menu.offsetWidth - 8))}px`;
      menu.style.top = `${Math.max(8, below >= menu.offsetHeight || below >= above ? rect.bottom + 4 : rect.top - menu.offsetHeight - 4)}px`;
    };
    onMount(() => {
      place();
      menu.querySelector("input")?.focus({ preventScroll: true });
      const outside = (e: Event) => {
        if (!menu.contains(e.target as Node) && !trigger.contains(e.target as Node)) close(false);
      };
      const blur = () => close(false);
      const observer = new ResizeObserver(place);
      observer.observe(menu); observer.observe(trigger);
      window.addEventListener("resize", place);
      window.addEventListener("blur", blur);
      document.addEventListener("scroll", outside, true);
      document.addEventListener("pointerdown", outside, true);
      document.addEventListener("focusin", outside, true);
      onCleanup(() => {
        observer.disconnect();
        window.removeEventListener("resize", place);
        window.removeEventListener("blur", blur);
        document.removeEventListener("scroll", outside, true);
        document.removeEventListener("pointerdown", outside, true);
        document.removeEventListener("focusin", outside, true);
      });
    });
    return <div ref={menu} class="menu tk-session-menu" data-shortcut-context="none" onKeyDown={keydown}>
      <SessionPicker listId={id} sessions={rows()} pinned={props.current} value={props.value} disabled={props.disabled}
        marker={row => row.key === props.current?.key ? tr("Activity") : undefined}
        label={label()} placeholder={props.review ? tr("Find a session on this computer") : tr("Find a session")}
        empty={props.review ? tr("No verified sessions on this computer.") : undefined}
        showComputer={!props.review} unassigned={!props.review && !props.required} onChoose={choose} />
    </div>;
  };

  return <>
    <button ref={trigger} class="field dropdown-trigger" type="button" role="combobox" aria-label={label()}
      aria-haspopup="listbox" aria-expanded={open()} aria-controls={id} disabled={props.disabled}
      title={props.value?.name ?? (props.review || props.required ? empty() : tr("Assign later or start with the selected session."))}
      onClick={() => open() ? close() : setOpen(true)} onKeyDown={e => {
        if (e.key === "ArrowDown" || e.key === "ArrowUp") { e.preventDefault(); setOpen(true); }
      }}>
      <span class="dropdown-label"><span class="ell">{props.value ? caption(props.value) : empty()}</span></span>
      <Icon name="chevron-down" size={14} class="dropdown-chevron" />
    </button>
    <Show when={open()}><Portal mount={trigger.closest("dialog") ?? document.body}><Menu /></Portal></Show>
  </>;
}
