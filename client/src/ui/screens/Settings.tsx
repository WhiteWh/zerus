import { rememberList, viewSlot, type ListPosition } from "../view-memory";
import { For, Show, createEffect, createMemo, createSignal, on, onCleanup, onMount } from "solid-js";
import { Dynamic } from "solid-js/web";
import { CatalogHeader, CatalogSidebar } from "../components/CatalogSidebar";
import { CatalogSearch } from "../components/CatalogSearch";
import { Icon } from "../lib/icons";
import { available, section, setSection, settingsDestination, type SectionId } from "./settings/sections";
import { settingsIndex, type SettingsResult } from "./settings/search";
import { tr } from "../../i18n";
import { teams } from "../../store/teams";

const useSettingsView = viewSlot(() => ({
  query: "", previous: "", previousTop: 0, destination: settingsDestination, id: section(), nav: {} as ListPosition, body: {} as ListPosition,
}));

export function SettingsScreen() {
  onMount(() => { void teams.recheck(); });
  let scroller!: HTMLDivElement, nav!: HTMLElement;
  const saved = useSettingsView();
  const returning = saved.destination === settingsDestination && saved.id === section() && saved.nav.top !== undefined;
  const [query, setQuery] = createSignal(returning ? saved.query : "");
  const [previousSearch, setPreviousSearch] = createSignal(!returning && saved.query ? saved.query : saved.previous);
  if (!returning && saved.query) saved.previousTop = saved.nav.top ?? 0;
  onCleanup(() => Object.assign(saved, {
    query: query(), previous: previousSearch(), id: section(), destination: settingsDestination,
  }));
  const filtering = () => !!query().trim();
  const current = createMemo(() => available().find(s => s.id === section()) ?? available()[0]);
  const index = createMemo(() => settingsIndex(available(), tr));
  const results = createMemo(() => index()(query()));
  const [focused, setFocused] = createSignal<SectionId>();
  const activeTab = () => nav.querySelector<HTMLButtonElement>(`#set-nav-${current().id}`);
  const reveal = () => activeTab()?.scrollIntoView?.({ block: "nearest", behavior: "instant" });
  let marked: HTMLElement | undefined;
  const reset = () => {
    marked?.removeAttribute("data-found");
    marked = undefined;
    scroller.scrollTop = 0;
  };
  const leaveSearch = () => {
    if (filtering()) {
      setPreviousSearch(query());
      saved.previousTop = nav.scrollTop;
    }
    setQuery("");
  };
  const returnToSearch = () => {
    setQuery(previousSearch());
    setPreviousSearch("");
    queueMicrotask(() => {
      nav.scrollTop = saved.previousTop;
      nav.parentElement?.querySelector<HTMLInputElement>("input[type=search]")?.focus({ preventScroll: true });
    });
  };
  // Also handle direct opens from the rail, shortcuts and other pages. Each
  // component owns its first read, including when returning from another page.
  createEffect(on(section, (id, previous) => {
    if (previous === undefined && returning) return;
    if (previous === id) current().refresh?.();
    setFocused(undefined);
    leaveSearch();
    reset();
    queueMicrotask(reveal);
  }));
  rememberList(saved.nav, () => nav, returning);
  rememberList(saved.body, () => scroller, returning);
  createEffect(on(filtering, searching => {
    if (searching) nav.scrollTop = 0;
    else queueMicrotask(reveal);
  }, { defer: true }));

  const select = (id: SectionId) => {
    // A match on the current page is a scroll, not a request to reload a form.
    if (section() !== id) { setSection(id); return; }
    leaveSearch();
    reset();
  };
  const openResult = (result?: SettingsResult) => {
    if (!result) return;
    const { section: target, anchor } = result;
    select(target.id);
    queueMicrotask(() => {
      if (!scroller.isConnected || section() !== target.id) return;
      activeTab()?.focus({ preventScroll: true });
      if (!anchor) return;
      const group = scroller.querySelector<HTMLElement>(`[data-setting="${anchor}"]`);
      if (!group) return;
      marked = group;
      group.dataset.found = "";
      scroller.scrollTop += group.getBoundingClientRect().top - scroller.getBoundingClientRect().top - 14;
    });
  };
  const navButtons = () => [...nav.querySelectorAll<HTMLButtonElement>("button")];
  const onNavKey = (e: KeyboardEvent) => {
    if (e.altKey || e.ctrlKey || e.metaKey || e.isComposing) return;
    if (e.key === "Escape" && filtering()) {
      e.preventDefault(); e.stopPropagation();
      setQuery("");
      queueMicrotask(() => activeTab()?.focus());
      return;
    }
    if (!["ArrowDown", "ArrowUp", "Home", "End"].includes(e.key)) return;
    const list = navButtons(), i = list.indexOf(e.target as HTMLButtonElement);
    if (i < 0) return;
    e.preventDefault();
    // Manual tab activation avoids starting remote reads while passing over a tab.
    list[e.key === "Home" ? 0 : e.key === "End" ? list.length - 1
      : (i + (e.key === "ArrowDown" ? 1 : -1) + list.length) % list.length].focus();
  };
  return (
    <div class="catalog-layout set-page">
      <CatalogSidebar class="catalog-list-pane set-sidebar">
        <CatalogHeader title={tr("Settings")}>
          <Show when={previousSearch() && !filtering()}>
            <button type="button" class="icon-btn" title={tr("Back to search “%1”", previousSearch())}
              aria-label={tr("Back to search “%1”", previousSearch())} onClick={returnToSearch}>
              <Icon name="chevron-left" size={16} />
            </button>
          </Show>
        </CatalogHeader>
        <CatalogSearch label={tr("Search settings")} value={query()} onChange={value => { setPreviousSearch(""); setQuery(value); nav.scrollTop = 0; }}
          openFirst={() => { if (filtering()) openResult(results()[0]); else activeTab()?.focus(); }}
          focusFirst={() => (filtering() ? navButtons()[0] : activeTab())?.focus()} />
        <nav class="set-nav" ref={nav} aria-label={tr("Settings sections")} onKeyDown={onNavKey}>
          <Show when={filtering()} fallback={
            <div role="tablist" aria-label={tr("Settings sections")} aria-orientation="vertical" class="set-nav-list"
              onFocusOut={e => { if (!e.currentTarget.contains(e.relatedTarget as Node | null)) setFocused(undefined); }}>
              <For each={available()}>{(s, i) => <>
                <Show when={s.group !== available()[i() - 1]?.group}>
                  <div class="set-nav-heading eyebrow" aria-hidden="true">{tr(s.group)}</div>
                </Show>
                <button type="button" id={`set-nav-${s.id}`} role="tab" class="set-nav-item" classList={{ on: current().id === s.id }}
                  aria-selected={current().id === s.id} tabindex={(focused() ?? current().id) === s.id ? 0 : -1} aria-controls="set-content"
                  onFocus={() => setFocused(s.id)} onClick={() => select(s.id)}>
                  <Icon name={s.icon} size={16} stroke={1.8} />
                  <span>{tr(s.label)}</span>
                </button>
              </>}</For>
            </div>
          }>
            <div class="set-nav-list">
              <For each={results()} fallback={<div class="catalog-empty" role="status">{tr("No matching settings")}</div>}>
                {result => <button type="button" class="set-nav-item set-result" data-view-key={result.section.id + "/" + result.anchor} onClick={() => openResult(result)}>
                  <Icon name={result.section.icon} size={16} />
                  <span>{tr(result.topic ?? result.section.label)}
                    <Show when={result.topic}><small>{tr(result.section.label)}</small></Show>
                  </span>
                </button>}
              </For>
            </div>
          </Show>
        </nav>
      </CatalogSidebar>
      <div class="catalog-detail set-scroll" ref={scroller} id="set-content" role={filtering() ? "region" : "tabpanel"}
        aria-label={filtering() ? tr(current().label) : undefined} aria-labelledby={filtering() ? undefined : `set-nav-${current().id}`}>
        <div class="set-content"><Dynamic component={current().component} /></div>
      </div>
    </div>
  );
}
