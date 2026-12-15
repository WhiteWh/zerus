import { For, Index, Match, Show, Switch, createEffect, createMemo, createSignal, onCleanup, onMount } from "solid-js";
import { Icon } from "../lib/icons";
import { ProviderGlyph } from "../sessions/SessionCard";
import { agentKind } from "../../store/catalog";
import { menuItemActivates } from "../sessions/actions-ui";
import { menu, visibleMenu, setMenu, type MenuEntry, type ProjectOptions } from "../../store/ui";
import { bus, dismissNotice, noticeDuration, notices } from "../../store/notices";
import { tr } from "../../i18n";

/** WebKit can collapse a non-editable selection during focus(). Restore
 * the original direction synchronously, before Activity releases its rows. */
function focusMenuItem(item: HTMLElement | null, preventScroll = false) {
  if (!item) return;
  const selection = visibleMenu()?.copySelection && document.getSelection();
  if (!selection || selection.isCollapsed) return item.focus({ preventScroll });
  const { anchorNode, anchorOffset, focusNode, focusOffset } = selection;
  item.focus({ preventScroll });
  if (selection.isCollapsed && anchorNode?.isConnected && focusNode?.isConnected) {
    selection.setBaseAndExtent(anchorNode, anchorOffset, focusNode, focusOffset);
  }
}

/** Context and dropdown menus share one positioned popover. */
export function MenuLayer() {
  let el: HTMLDivElement | undefined;
  createEffect(() => {
    if (!menu()) return;
    const close = (e: Event) => {
      if (e instanceof KeyboardEvent && e.key !== "Escape") return;
      if (e instanceof MouseEvent && el?.contains(e.target as Node)) return;
      setMenu(undefined);
    };
    const t = setTimeout(() => {
      addEventListener("mousedown", close);
      addEventListener("keydown", close);
      addEventListener("blur", close);
    });
    onCleanup(() => {
      clearTimeout(t);
      removeEventListener("mousedown", close);
      removeEventListener("keydown", close);
      removeEventListener("blur", close);
    });
  });
  const onKey = (e: KeyboardEvent) => {
    const copy = visibleMenu()?.copySelection;
    if (copy && (e.ctrlKey || e.metaKey) && !e.shiftKey && !e.altKey && (e.key.toLowerCase() === "c" || e.code === "KeyC")) {
      e.preventDefault();
      setMenu(undefined);
      copy();
      return;
    }
    if (e.key !== "ArrowDown" && e.key !== "ArrowUp") return;
    e.preventDefault();
    const items = [...(el?.querySelectorAll<HTMLElement>(".menu-item:not([aria-disabled=true])") ?? [])];
    const i = items.indexOf(document.activeElement as HTMLElement);
    focusMenuItem(items[(i + (e.key === "ArrowDown" ? 1 : -1) + items.length) % items.length]);
  };
  return (
    <Show when={visibleMenu()}>
      {(m) => (
        <MenuPopup menu={m} reference={(node) => { el = node; }} onKey={onKey} />
      )}
    </Show>
  );
}

/** Measure the final layout while hidden; never measure an animated transform. */
function MenuPopup(props: { menu: () => NonNullable<ReturnType<typeof visibleMenu>>; reference: (el: HTMLDivElement) => void; onKey: (e: KeyboardEvent) => void }) {
  let el!: HTMLDivElement;
  // Item replies update the existing slots without measuring or moving the
  // open menu. Only a new anchor changes its placement.
  const x = createMemo(() => props.menu().x), y = createMemo(() => props.menu().y);
  createEffect(() => {
    el.style.left = `${Math.max(8, Math.min(x(), innerWidth - el.offsetWidth - 8))}px`;
    el.style.top = `${Math.max(8, Math.min(y(), innerHeight - el.offsetHeight - 8))}px`;
    el.style.visibility = "visible";
  });
  onMount(() => focusMenuItem(el.querySelector<HTMLElement>(".menu-item:not([aria-disabled=true])"), true));
  return (
    <div class="menu" classList={{ "project-menu": !!props.menu().projects }} role="menu" data-shortcut-context="none" ref={(node) => { el = node; props.reference(node); }} style={{ visibility: "hidden" }} onKeyDown={props.onKey}
      onMouseDown={e => { if (props.menu().copySelection) e.preventDefault(); }}>
      <Show when={props.menu().projects} fallback={<MenuItems items={props.menu().items} />}>
        {(options) => <ProjectMenu options={options()} items={props.menu().items} />}
      </Show>
    </div>
  );
}

function MenuItems(props: { items: MenuEntry[] }) {
  return <Index each={props.items}>{(item) => <MenuItem item={item} />}</Index>;
}

// The heading and All projects stay fixed. Only materialize the viewport,
// a small overscan and the focused button, even when scrolling by mouse.
function ProjectMenu(props: { options: ProjectOptions; items: MenuEntry[] }) {
  const height = 28, page = 12;
  let scroll!: HTMLDivElement, header!: HTMLDivElement;
  const [offset, setOffset] = createSignal(0);
  const [focused, setFocused] = createSignal(-1);
  const indices = createMemo(() => {
    const n = props.options.length;
    const start = Math.max(0, Math.min(offset(), n - page) - 3);
    const end = Math.min(n, start + page + 6);
    const result = Array.from({ length: end - start }, (_, i) => start + i);
    const keep = focused();
    if (keep >= 0 && keep < start) result.unshift(keep);
    if (keep >= end && keep < n) result.push(keep);
    return result;
  });
  const navigate = (e: KeyboardEvent) => {
    const last = props.options.length - 1;
    const current = focused();
    const step = Math.max(1, Math.floor(scroll.clientHeight / height));
    let next: number;
    switch (e.key) {
      case "ArrowDown": next = current >= last ? -1 : current + 1; break;
      case "ArrowUp": next = current < 0 ? last : current - 1; break;
      case "Home": next = -1; break;
      case "End": next = last; break;
      case "PageUp": next = Math.max(-1, current - step); break;
      case "PageDown": next = Math.min(last, current + step); break;
      default: return;
    }
    e.preventDefault();
    e.stopPropagation();
    const top = Math.max(0, next * height);
    scroll.scrollTop = Math.max(top + height - scroll.clientHeight, Math.min(top, scroll.scrollTop));
    setOffset(Math.floor(scroll.scrollTop / height));
    const button = next < 0 ? header.querySelector("button") : scroll.querySelector(`[data-choice="${next}"] button`);
    (button as HTMLElement | null)?.focus({ preventScroll: true });
  };
  return <div onKeyDown={navigate}>
    <div ref={header} onFocusIn={() => setFocused(-1)}><MenuItems items={props.items} /></div>
    <div class="project-menu-scroll" ref={scroll} style={{ "max-height": `min(${page * height}px, calc(100vh - 110px))` }}
      onScroll={() => setOffset(Math.floor(scroll.scrollTop / height))}>
      <div style={{ position: "relative", height: `${props.options.length * height}px` }}>
        <For each={indices()}>{i => <div data-choice={i} style={{ position: "absolute", top: `${i * height}px`, width: "100%", height: `${height}px` }}
          onFocusIn={() => setFocused(i)}>
          <MenuItem item={createMemo(() => props.options.at(i))} position={i + 1} size={props.options.length} />
        </div>}</For>
      </div>
    </div>
  </div>;
}

/** Ids that tie a closed item to its visible note. */
let menuNotes = 0;
/** Position-based slots retain buttons and focus across async scope counts. */
function MenuItem(props: { item: () => MenuEntry; position?: number; size?: number }) {
  const action = () => { const item = props.item(); return "label" in item ? item : undefined; };
  const heading = () => { const item = props.item(); return "heading" in item ? item.heading : undefined; };
  const noteId = `menu-note-${++menuNotes}`;
  return <Switch>
    <Match when={"separator" in props.item()}><div class="menu-sep" role="separator" /></Match>
    <Match when={heading()}><div class="menu-label">{heading()}</div></Match>
    <Match when={action()}>{(item) => (<>
      <button class="menu-item" classList={{ danger: item().danger }} role={item().checked !== undefined ? "menuitemcheckbox" : "menuitem"}
        aria-posinset={props.position} aria-setsize={props.size}
        aria-checked={item().checked} aria-disabled={item().disabled} title={item().hint ?? (props.position ? item().label : undefined)} aria-describedby={item().note ? noteId : undefined}
        onClick={() => { const entry = item(); if (!menuItemActivates(entry)) return; setMenu(undefined); entry.action?.(); }}>
        <Show when={item().checked !== undefined} fallback={<Show when={item().icon} fallback={<span style={{ width: "14px" }} />}><Icon name={item().icon!} size={14} /></Show>}>
          <Icon name={item().checked && item().checked !== "mixed" ? "check" : "minus"} size={14} style={{ opacity: item().checked ? 1 : 0 }} />
        </Show>
        <Show when={item().agent}><span class="menu-agent" style={{ color: `var(--z-agent-${agentKind(item().agent)})` }}><ProviderGlyph agent={agentKind(item().agent)} size={13} /></span></Show>
        <span>{item().label}</span>
        <Show when={item().kbd}><span class="kbd">{item().kbd}</span></Show>
      </button>
      <Show when={item().note}>{(note) => <div class="menu-note" id={noteId}>{note()}</div>}</Show>
    </>)}</Match>
  </Switch>;
}

/**
 * The window's one notice bus, in the design's bottom-right corner: copies,
 * action results, updates and refusals. Hover and keyboard focus pause
 * the countdown together with the dismissal timer.
 */
export function Toasts() {
  return (
    <div class="toasts" aria-live="polite">
      <For each={notices()}>
        {(n) => {
          const [hovered, setHovered] = createSignal(false);
          const [focused, setFocused] = createSignal(false);
          const held = () => hovered() || focused();
          createEffect(() => bus.hold(n.id, held()));
          return (
            <div class={`toast ${n.tone}`} data-notice-id={n.id} classList={{ sticky: n.sticky }} data-busy={n.busy || undefined} role={n.busy ? "status" : undefined}
              onPointerEnter={() => setHovered(true)} onPointerLeave={() => setHovered(false)}
              onFocusIn={() => setFocused(true)}
              onFocusOut={(event) => { if (!(event.relatedTarget instanceof Node) || !event.currentTarget.contains(event.relatedTarget)) setFocused(false); }}>
              <span class="toast-countdown" aria-hidden="true"
                style={{ "animation-duration": noticeDuration(n) + "ms", "animation-play-state": held() ? "paused" : "running" }} />
              <Show when={(n.sticky || n.tone === "error") && n.dismissible !== false}><button class="icon-btn dismiss" aria-label={tr("Dismiss")} onClick={() => dismissNotice(n.id)}><Icon name="x" size={14} /></button></Show>
              <Show when={n.title}><b><Show when={n.busy}><span class="busy-arc" aria-hidden="true" /></Show>{n.title}</b></Show>
              <span class="note" classList={{ muted: !!n.title }}>{n.text}</span>
              <Show when={n.note?.()}><div class="note muted">{n.note?.()}</div></Show>
              <Show when={n.actions?.length}><div class="toast-actions"><For each={n.actions}>{(action) =>
                <button type="button" class={`btn small ${action.style}`} disabled={action.disabled?.()} onClick={() => { if (!action.disabled?.()) void action.run(); }}>
                  <Show when={action.icon}><Icon name={action.icon!} size={13} /></Show>{typeof action.label === "function" ? action.label() : action.label}
                </button>
              }</For></div></Show>
            </div>
          );
        }}
      </For>
    </div>
  );
}
