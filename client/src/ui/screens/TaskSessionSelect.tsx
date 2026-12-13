import { createEffect, createMemo, createSignal, createUniqueId, For, onCleanup, onMount, Show } from "solid-js";
import { Portal } from "solid-js/web";
import { tr } from "../../i18n";
import { Icon } from "../lib/icons";
import { TextInput } from "../lib/TextField";
import type { Session } from "../sessions/types";
import { sessionIdentity } from "./tasks-ui";

const PAGE = 32;
export const taskCandidate = (s?: Session): s is Session =>
  !!s && s.tracked && s.state !== "archived" && !!s.catalogKey && !!sessionIdentity(s);

// A catalog row can change in place. Bind the choice to the identities
// checked by task_form_submit before the draft is reserved.
export const taskSessionKey = (s: Session) => JSON.stringify([
  s.key, s.computer, s.catalogKey, s.name, sessionIdentity(s), s.runId, s.conversationId,
]);
const caption = (s: Session) => (s.title || s.name.split("/").slice(2).join("/") || s.name)
  + (s.computer ? ` @${s.computer}` : "");

function initialPage(sessions: readonly Session[], current?: Session, value?: Session) {
  if (!value || value.key === current?.key) return 0;
  let index = 0;
  for (const session of sessions) {
    if (session.key === current?.key || !taskCandidate(session)) continue;
    if (session.key === value.key) return index - index % PAGE;
    index++;
  }
  return 0;
}

/** The same project projection as the board, paged only while the menu is open. */
export function TaskSessionSelect(props: {
  sessions: readonly Session[]; current?: Session; value?: Session; disabled: boolean;
  onChange: (session?: Session) => void;
}) {
  const id = createUniqueId();
  let trigger!: HTMLButtonElement;
  const [open, setOpen] = createSignal(false);
  const close = (focus = true) => {
    setOpen(false);
    if (focus && trigger.isConnected && !trigger.disabled) trigger.focus({ preventScroll: true });
  };
  createEffect(() => { if (props.disabled) close(false); });

  const Menu = () => {
    let menu!: HTMLDivElement, search: HTMLInputElement | undefined, list!: HTMLDivElement;
    const [query, setQuery] = createSignal("");
    const [start, setStart] = createSignal(initialPage(props.sessions, props.current, props.value));
    const [highlight, setHighlight] = createSignal("");
    const keyOf = (s?: Session) => s ? taskSessionKey(s) : "any";
    const searchable = () => props.sessions.length > 8 || !!query();
    const page = createMemo(() => {
      const current = props.current, needle = query().trim().toLowerCase();
      const matches = (s: Session) => !needle || [s.title, s.name, s.computer, s.machine].some(v => v?.toLowerCase().includes(needle));
      const rows: (Session | undefined)[] = [];
      let skip = start();
      for (const s of props.sessions) {
        if (s.key === current?.key || !taskCandidate(s)) continue;
        if (!matches(s)) continue;
        if (skip > 0) { skip--; continue; }
        rows.push(s);
        if (rows.length > PAGE) break;
      }
      const more = rows.length > PAGE;
      if (more) rows.pop();
      if (current && matches(current)) rows.unshift(current);
      if (!needle) rows.unshift(undefined);
      return { options: rows, more };
    });
    const checked = () => keyOf(props.value);
    const active = createMemo(() => {
      const options = page().options;
      const key = highlight();
      const hovered = key ? options.findIndex(s => keyOf(s) === key) : -1;
      return hovered >= 0 ? hovered : Math.max(0, options.findIndex(s => keyOf(s) === checked()));
    });
    const optionId = (index: number) => id + "-" + index;
    const activeId = () => page().options.length ? optionId(active()) : undefined;
    const choose = (session?: Session) => { if (!props.disabled) props.onChange(session); close(); };
    const changePage = (offset: number) => {
      setStart(Math.max(0, offset)); setHighlight(""); list.scrollTop = 0;
      (search?.isConnected ? search : list).focus({ preventScroll: true });
    };
    const keydown = (event: KeyboardEvent) => {
      if (event.isComposing) return;
      if (event.key === "Escape") { event.preventDefault(); event.stopPropagation(); close(); return; }
      const options = page().options;
      if (event.target !== list && event.target !== search) return;
      if (event.key === "Enter" || event.key === " " && event.target === list) {
        event.preventDefault(); event.stopPropagation();
        if (options.length) choose(options[active()]);
      }
      if (!options.length || !["ArrowUp", "ArrowDown"].includes(event.key)) return;
      event.preventDefault(); event.stopPropagation();
      const next = active() + (event.key === "ArrowDown" ? 1 : -1);
      const index = Math.max(0, Math.min(options.length - 1, next));
      setHighlight(keyOf(options[index]));
      document.getElementById(optionId(index))?.scrollIntoView?.({ block: "nearest" });
    };
    const place = () => {
      const rect = trigger.getBoundingClientRect();
      const below = innerHeight - rect.bottom - 12, above = rect.top - 12;
      menu.style.width = `${Math.min(innerWidth - 16, Math.max(rect.width, 304))}px`;
      menu.style.maxHeight = `${Math.min(380, Math.max(above, below))}px`;
      menu.style.left = `${Math.max(8, Math.min(rect.left, innerWidth - menu.offsetWidth - 8))}px`;
      menu.style.top = `${Math.max(8, below >= menu.offsetHeight || below >= above ? rect.bottom + 4 : rect.top - menu.offsetHeight - 4)}px`;
    };
    onMount(() => {
      place();
      (search ?? list).focus({ preventScroll: true });
      list.querySelector('[aria-selected="true"]')?.scrollIntoView?.({ block: "nearest" });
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
      <Show when={searchable()}>
        <TextInput ref={search} type="search" class="field" placeholder={tr("Find a session…")} aria-label={tr("Find a session")}
          role="combobox" aria-controls={id} aria-expanded="true" aria-activedescendant={activeId()} value={query()}
          onInput={e => { setQuery(e.currentTarget.value); changePage(0); }} />
      </Show>
      <div id={id} ref={list} role="listbox" class="tk-session-list" tabindex="-1" aria-label={tr("Task executor")}
        aria-activedescendant={activeId()}>
        <For each={page().options} fallback={<div class="hint tk-assign-none">{tr("No session matches.")}</div>}>{(option, index) =>
          <button type="button" class="menu-item" role="option" tabindex="-1" id={optionId(index())}
            classList={{ active: index() === active() }} aria-selected={keyOf(option) === checked()} title={option?.name}
            onMouseDown={e => e.preventDefault()} onPointerMove={() => setHighlight(keyOf(option))} onClick={() => choose(option)}>
            <Icon name="check" size={14} style={{ opacity: keyOf(option) === checked() ? 1 : 0 }} />
            <Show when={option} fallback={<span class="tk-mi-text">{tr("Unassigned")}
              <small>{tr("Assign later or start with the selected session.")}</small></span>}>{s =>
              <><span class="tk-mi-text"><span class="ell">{caption(s())}</span>
                <small class="ell">{s().name}</small></span>
                <Show when={s().key === props.current?.key}><span class="tk-activity">{tr("Activity")}</span></Show></>
            }</Show>
          </button>
        }</For>
      </div>
      <Show when={start() || page().more}><div class="tk-assign-nav">
        <button type="button" class="btn small" disabled={!start()} onClick={() => changePage(start() - PAGE)}>{tr("Previous")}</button>
        <span class="dim tabular">{start() / PAGE + 1}</span>
        <button type="button" class="btn small" disabled={!page().more} onClick={() => changePage(start() + PAGE)}>{tr("Next")}</button>
      </div></Show>
    </div>;
  };

  return <>
    <button ref={trigger} class="field dropdown-trigger" type="button" role="combobox" aria-label={tr("Task executor")}
      aria-haspopup="listbox" aria-expanded={open()} aria-controls={id} disabled={props.disabled}
      title={props.value?.name ?? tr("Assign later or start with the selected session.")}
      onClick={() => open() ? close() : setOpen(true)} onKeyDown={e => {
        if (e.key === "ArrowDown" || e.key === "ArrowUp") { e.preventDefault(); setOpen(true); }
      }}>
      <span class="dropdown-label"><span class="ell">{props.value ? caption(props.value) : tr("Unassigned")}</span></span>
      <Icon name="chevron-down" size={14} class="dropdown-chevron" />
    </button>
    <Show when={open()}><Portal><Menu /></Portal></Show>
  </>;
}
