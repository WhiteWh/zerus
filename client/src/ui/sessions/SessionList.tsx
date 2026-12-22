import { ResizeHandle } from "../components/ResizeHandle";
import { sessionTitle } from "../../store/rename";
import { TextInput } from "../lib/TextField";
import { ListingIssues } from "./ListingIssues";
import { steadyTitle } from "../lib/steady-title";
import { demandWriter, windowLimit } from "./catalog-demand";
import { advisorBinding, catalogDemand, inspectSession, sessionListPreview, setKeepWarm, windowVisibility } from "../../bridge";
import { openSession } from "../../store/desk";
import { terminal } from "../../store/terminal";
import { saveTerminal, terminalHidden } from "../../store/discovered";
import { parentEntries } from "./session-extra-entries";
import { sessionTerminalEntry } from "../../store/sessionTerminal";
import { rowFolderEntry } from "../../store/sessionFolders";
import { groupOf } from "../../store/organization";
import { taskDragOver, taskDrop } from "../../store/taskAssignment";
import { For, Show, Suspense, batch, createMemo, createEffect, createSignal, lazy, on, onCleanup } from "solid-js";
import { anchoredTop, listViewport } from "./list-viewport";
import { Icon } from "../lib/icons";
import { tr, trNoop } from "../../i18n";
import { listRows, hasParents, listedSessionIgnoringCollapse, membersByGroup, listParts, shownSummary, machineChoices, projectChoices, filterCounts as counts, pickerCounts, hiddenFormerParentKey, setHiddenFormerParentKey, type Container, type Row } from "./model";
import { parentBadgeText,
  SessionCard, ChildCard, CompactCard, ContainerCard, teamSummary, AgentBadge, AdvisorMark, StatusBadge, badgeKind, statusCaption, stripCaption,
  emphasis, childStatus, captionText, openCodeAvailabilityCaption, refusalCaption, gitTooltip, paletteIndex, folderOf, ProviderGlyph,
} from "./SessionCard";
import { agentKind, catalog, computerConnected, computerFresh, computerOffline, sessionRowId } from "../../store/catalog";
import { desktopService, serviceRepairAvailable } from "../../store/desktopService";
import { StateRefusalDetail, TakeoverRefusalDetail, servicePausedEmpty, stateRefusal, takeoverRefused } from "../components/DesktopServiceStatus";
import { CleanupReviewButton } from "../screens/CleanupChip";
import { visibleUnreadReply } from "../../store/attention";
import { optionalQuestionCount } from "./optional-questions";
import { currentChildren } from "./subagents";
import { setSetting, settings, settingsReady } from "../../store/settings";
import { sessionsToggleTick, unifiedChrome } from "../../store/ui";
import { compactSessionRows, expandSessionsOnHover } from "./session-prefs";
import { archiveCount, archiveTip } from "../../store/archive";
import { ArchiveBar, datePanelOpen } from "./ArchiveBar";
import { detailsFor, errorText, followedFor, notify, updating } from "../../store/actions";
import { STATE_CHANGED } from "./actions-ui";
import { running } from "../../store/batch";
import { grouping, headerOf, moveProject, setProjectCollapsed, setProjectToShow, sortProject } from "../../store/organization";
import { TOOL_WIDTH, clearArchiveMenuEntry, machineMenu, moveRefusal, runSelection, selectedRows, selectionContextMenu, selectionCount } from "./selection-live";
import { visibleSelected } from "./selection-ui";
import { anyUnmuted, barTools, selectionBarTools, toolMenuEntries } from "./selection-ui";
import { archiveFolder } from "./selection";
import { actionEntries, sessionEndEntries, copyEntries, freshActionEntry, muteEntry, switchEntry } from "./ActionDialogs";
import { markAllEntry, markAllTip, markEntry, markProjectEntry, runMarkAll } from "./mark-entries";
import { keepWarmOf } from "./keep-warm";
import { confirmKeepWarm, currentKeepWarm, keepWarmTarget } from "./keep-warm-state";
import { moveEntry, openCreateProjectDialog, openDeleteProjectDialog, openRenameProjectDialog } from "./OrganizationDialogs";
import { backgroundEntries } from "./background-menu";
import { chipColor, headerEntries, projectColor, type FilterChip } from "./organization-ui";
import { headerFrames } from "./folder-frames";
import { newSessionForProject, newSessionFromCold, newSessionFromPanel } from "./newsession-view";
import { poolMenuEntries } from "./project-pool";
import { openChip } from "./row-actions";
import { CreationCard, CreationTile } from "./CreationCard";
import { accessibleText as creationText } from "./creations-ui";
import { creationCount, creationFooter, creationStatusMenu } from "../../store/creations";
import {
  now, selectedKey, setSelectedKey, setExpandedChildren, expandedChildren, selectedProject, selectProject,
  setCompactRows, compactRows, expandCompactRows, stateFilter, setStateFilter, search, setSearch, stripMode, setStripMode, STRIP_WIDTH,
  setMenu, visibleMenu, machineFilter, setMachineFilter, projectFilter, setProjectFilter, accountFilterSet, setAccountFilter, folderFilter, setFolderFilter, setPage,
  multi, peek, setPeek, setSubagentOpen, sessionsWidth, menu, subagentOpen, teamsCollapsed, setTeamCollapsed as setTeamsCollapsed,
  revealing, setRevealing, setDetailTab, showLatestActivity,
  type StateFilter, type MenuEntry,
} from "../../store/ui";
import type { Session } from "./types";
import { filterAccounts, selectedFilterAccounts, chooseFilterAccounts, toggleFilterAccount, openFilterAccounts, cancelFilterAccountReads } from "../../store/accountFilters";
import { loadMarkCatalogs } from "../../store/accounts";
import { clearFolderScope } from "../../store/folderFilter";
import { compactNewChildren } from "../../store/childRowsWatch";
import { setTeamCollapsed } from "../../store/teamCollapse";
import { favorite, favoriteIdentity, setFavorite } from "../../store/favorites";
import { FavoriteMark } from "./FavoriteMark";
import { leaf, native } from "./paths";
import { appendAccountChoices, bindingState, type AccountChoice } from "./scope-filters";
import type { ClearControl, SessionRef } from "../../types";
import { motionReduced } from "../motion";
import { hold, MORPH } from "./row-motion";
import { listLayout, sameLayout } from "./list-layout";
import { listMotion } from "./list-motion";
import { showInSessionList } from "./ShowInList";
import { composer } from "../../store/composer";
import { composerClearControl } from "../../bridge";
import { flag } from "../../store/settings";
import { bulkSelect, clearMulti, multiCount, rangeStep, setAnchor, type RangeKey, dragItem, setDragItem, drop, setDrop, endDrag, placement, applyDrop, SESSION_MIME, type DragItem, type Drop } from "./organize";
import { POINTER_DRAG, pointerDrag } from "../lib/pointerDrag";
import { listReveal, setListReveal, listRevealPulse, setListRevealPulse, listRevealNotice, setListRevealNotice } from "../../store/listReveal";

import { followGitRows } from "../../store/gitInterests";
import { rememberViewport } from "../../store/restoreViewport";
import { pageHidden } from "../../store/visibility";
import { page } from "../../store/ui";
import "../styles/content-search.css";
import { lazyView } from "../lazy-view";
import { LazyBoundary } from "../lazy-boundary";
// The search results replace the list only while searching (zerus-ycycu).
const SearchResults = lazyView(() => import("./SearchResults"), (m) => m.SearchResults);

const SavedDraftsDialog = lazy(() => import("./SavedDrafts").then((m) => ({ default: m.SavedDraftsDialog })));

// Five state filters, in SessionsWindow order, then the scope filters.
const FILTERS: { id: StateFilter; icon: string; tip: string; count: () => string; tipText?: () => string }[] = [
  { id: "all", icon: "all", tip: trNoop("All sessions"), count: () => String(counts().all) },
  { id: "attention", icon: "attention", tip: trNoop("Needs attention"), count: () => String(counts().attention) },
  { id: "active", icon: "active", tip: trNoop("Active: working, scheduled, waiting, needs attention or a draft"), count: () => String(counts().active) },
  { id: "paused", icon: "paused", tip: trNoop("Saved sessions (paused or stopped)"), count: () => String(counts().paused) },
  { id: "archived", icon: "archived", tip: trNoop("Archive"), count: archiveCount, tipText: archiveTip },
];

const filterTone = (id: StateFilter) => ({
  "t-attention": id === "attention" && counts().attention > 0,
  "t-active": id === "active" && counts().active > 0,
});

const openMenu = (e: MouseEvent, items: MenuEntry[], sessionKey?: string) => {
  e.preventDefault();
  e.stopPropagation();
  setMenu({ x: e.clientX, y: e.clientY, items, sessionKey });
};

// Card <-> compact row. The swap is instant in Qt; here it morphs in 220 ms so
// the title never jumps: the card's height eases to the new size, the title and
// badges glide from their old place (FLIP, transform only), the detail lines
// fade, and the rows below slide with the same timing (FLIP on the independent
// translate property, so the virtualizer's own transform stays free).
const FLIP = [".sc-title", ".sbadge", ".agent-badge", ".sc-mute"];
const DETAIL_LINES = ".sc-l2, .sc-l3, .sc-foot";
let morphTimer: number | undefined;
let held: Animation[] = [];
/** Faded copies of a collapsing card's detail lines, removed by endMorph. */
let fading: HTMLElement[] = [];

function endMorph() {
  for (const a of held) a.cancel();
  for (const g of fading) g.remove();
  clearTimeout(morphTimer);
  held = [];
  fading = [];
  for (const card of document.querySelectorAll(".sp-scroll .scard.morph")) card.classList.remove("morph");
}

function setRowCompact(key: string, compact: boolean) {
  if (!!compactRows[key] === compact) return;
  const row = document.querySelector<HTMLElement>(`.sp-scroll .vrow[data-key="${CSS.escape(key)}"]`);
  const card = row?.querySelector<HTMLElement>(".scard");
  if (!row || !card || stripMode() || motionReduced()) { setCompactRows(key, compact); return; }
  const before = FLIP.map((sel) => row.querySelector(sel)?.getBoundingClientRect());
  const from = card.getBoundingClientRect().height;
  const ghosts = compact ? [...card.querySelectorAll<HTMLElement>(DETAIL_LINES)].map((n) => n.cloneNode(true) as HTMLElement) : [];
  clearTimeout(morphTimer);
  setCompactRows(key, compact); // Solid updates the rows synchronously.
  const next = row.querySelector<HTMLElement>(".scard");
  if (next) {
    const to = next.getBoundingClientRect().height;
    next.classList.add("morph");
    held.push(hold(next, { height: `${from}px` }, { height: `${to}px` }));
    FLIP.forEach((sel, i) => {
      const el = row.querySelector<HTMLElement>(sel), a = before[i];
      if (!el || !a) return;
      const b = el.getBoundingClientRect();
      if (a.left !== b.left || a.top !== b.top) held.push(hold(el, { transform: `translate(${a.left - b.left}px, ${a.top - b.top}px)` }, { transform: "none" }));
    });
    if (compact) {
      for (const g of ghosts) {
        g.setAttribute("aria-hidden", "true");
        g.style.pointerEvents = "none";
        next.append(g);
        held.push(hold(g, { opacity: 1 }, { opacity: 0 }, 0, 120, "ease-out"));
        fading.push(g);
      }
    } else {
      next.querySelectorAll<HTMLElement>(DETAIL_LINES).forEach((n) => held.push(hold(n, { opacity: 0 }, { opacity: 1 }, 60, 160, "ease-out")));
    }
  }
  morphTimer = window.setTimeout(endMorph, MORPH.duration + 40);
}

type ClearRead = { id: string; checking: boolean; control?: ClearControl; pending?: Promise<void> };
let clearRead: ClearRead | undefined;
const [clearRevision, setClearRevision] = createSignal(0);
const clearReadIdentity = (s: Session) => `${s.key}\n${s.runId}\n${s.conversationId}\n${s.state}\n${!computerOffline(s.computer)}`;

function clearReadFor(s: Session) {
  clearRevision();
  const online = !computerOffline(s.computer);
  const id = clearReadIdentity(s);
  if (clearRead?.id !== id || (!clearRead.checking && !clearRead.control)) {
    clearRead = { id, checking: true };
    if (!catalog.rows[s.key] || !online) {
      clearRead = { id, checking: false };
    } else {
      const session: SessionRef = { computer: s.computer, key: s.catalogKey, name: s.name, archive_id: s.archiveId ?? null, session_id: s.sessionId ?? null, run_id: s.runId ?? "", conversation_id: s.conversationId ?? "" };
      const read = clearRead;
      read.pending = composerClearControl(session).then((control) => {
        read.checking = false;
        read.control = control ?? undefined;
        if (clearRead?.id !== id) return;
        setClearRevision((n) => n + 1);
      }).catch(() => {
        read.checking = false;
        if (clearRead?.id !== id) return;
        setClearRevision((n) => n + 1);
      });
    }
  }
  return clearRead;
}

/**
 * The menu's Clear session (Qt's SessionMenuAction::Clear): the selected row
 * uses the composer's control. An unselected row gets its own inspection and
 * Qt's checking tooltip, then selects and opens the same guarded dialog.
 */
function clearEntry(s: Session, prepared?: ClearRead): MenuEntry {
  const selected = s.key === selectedKey() && !subagentOpen() && !!composer.view()?.clear;
  const read = selected ? undefined : prepared ?? clearReadFor(s);
  const control = selected ? composer.view()?.clear : read?.control;
  return {
    label: tr("Clear session…"), icon: "clear",
    disabled: selected ? !control?.enabled : read?.checking || !control?.enabled,
    hint: selected ? control?.reason || undefined : read?.checking ? tr("Checking whether this session can be cleared…") : control?.reason || undefined,
    action: () => {
      if (catalog.rows[s.key]?.state !== s.state) { notify("error", tr(STATE_CHANGED), true); return; }
      if (selected) { composer.openClear(); return; }
      if (!read?.control?.enabled || clearRead?.id !== read.id) return;
      const session: SessionRef = { computer: s.computer, key: s.catalogKey, name: s.name, archive_id: s.archiveId ?? null, session_id: s.sessionId ?? null, run_id: s.runId ?? "", conversation_id: s.conversationId ?? "" };
      const control = read.control;
      setSelectedKey(s.key);
      setSubagentOpen(undefined);
      void composer.open(session).then(() => {
        if (selectedKey() === s.key && clearRead?.id === read.id) composer.openClear(control);
      });
    },
  };
}

/**
 * Keep cache warm (Qt's contextKeepCacheWarm): checked while the host keeps the
 * session's cache warm; on from here is one hour, the hours stay as set in
 * Details. No confirmation, as in Qt. The change goes through the same host
 * call, with the confirmed revision, as Details' row (KeepWarmRow).
 */
function keepWarmEntry(s: Session): MenuEntry {
  const state = currentKeepWarm(s, undefined);
  const on = !!state?.enabled;
  const usable = !computerOffline(s.computer) && !!state && !!s.runId && !!s.conversationId;
  return {
    label: tr("Keep cache warm"), icon: "zap", checked: on, disabled: !usable || (!on && state?.supported === false),
    hint: state?.supported === false && !on ? tr(state.reason) : tr("Send the idle agent a one-word service message before its prompt cache expires"),
    action: () => {
      if (!state) return;
      const target = { computer: s.computer, name: s.name, run_id: s.runId ?? "", conversation_id: s.conversationId ?? "" };
      void setKeepWarm(target, on ? { kind: "off" } : { kind: "hours", hours: 1 }, state.revision)
        .then((result) => { const next = keepWarmOf(result); if (next) confirmKeepWarm(keepWarmTarget(s), next); })
        .catch((failure) => notify("error", tr(errorText(failure)), true));
    },
  };
}

export function sessionMenu(s: Session, inspected?: import("../../types").Details, preparedClear?: ClearRead): MenuEntry[] {
  const details = inspected ?? (s.key === selectedKey() && !subagentOpen() ? detailsFor(s, !computerOffline(s.computer), followedFor(s.key)) : undefined);
  const act = actionEntries(s, undefined, { context: true });
  if (s.discovered) {
    const id = s.discovered.id;
    const current = () => catalog.rows[s.key]?.discovered?.id === id;
    return [
      { label: tr("Open terminal"), icon: "square-terminal", disabled: computerOffline(s.computer) || !s.terminalSupported,
        action: () => { if (current()) selectSession(s.key); } },
      moveEntry(s), ...parentEntries(s),
      { label: tr("Hide from list"), icon: "minus", action: () => {
        if (!current() || !saveTerminal(s, { hidden: true })) return;
        if (selectedKey() === s.key) { setSelectedKey(undefined); setSubagentOpen(undefined); }
      } },
      { separator: true }, act.end,
    ];
  }
  const cp = copyEntries(s, details);
  const mute = muteEntry(s), mark = markEntry(s), fresh = freshActionEntry(s);
  const archived = s.state === "archived";
  // A retired provider (Antigravity) offers no lifecycle at all.
  const saved = (s.state === "paused" || s.state === "stopped") && s.backend !== "agy" && details?.backend !== "agy";
  const favoriteKey = favoriteIdentity(s), wasFavorite = favorite(s);
  return [
    // Keep attention actions first, with Mark before Mute; Keep cache warm follows Mute (Qt).
    ...(archived ? [] : [...(mark ? [mark] : []), ...(mute ? [mute] : []), keepWarmEntry(s), { separator: true } as const]),
    ...(archived ? [] : [{ label: wasFavorite ? tr("Remove from favorites") : tr("Add to favorites"), icon: "star", disabled: !favoriteKey,
      action: () => {
        const current = catalog.rows[s.key];
        if (favoriteKey && favoriteIdentity(current) === favoriteKey && favorite(current) === wasFavorite)
          void setFavorite(current, !wasFavorite).catch((error) => notify("error", String(error), true));
      } }]),
    { label: compactRows[s.key] ? tr("Expand session row") : tr("Compact session row"), icon: compactRows[s.key] ? "expand-row" : "compact-row", action: () => setRowCompact(s.key, !compactRows[s.key]) },
    { separator: true },
    // A saved session resumes in the background, or with its terminal opened.
    ...(saved ? [act.change] : []),
    ...(archived ? [] : [sessionTerminalEntry(s, details)]),
    rowFolderEntry(s, details),
    cp.command,
    cp.id,
    { separator: true },
    ...(fresh ? [fresh] : archived ? [] : [clearEntry(s, preparedClear)]),
    act.rename,
    moveEntry(s),
    ...(archived ? [] : [switchEntry(s)]),
    { separator: true },
    ...sessionEndEntries(act),
  ];
}

/** The folder action reuses this opening's inspection without a separate filesystem probe. */
function openSessionMenu(e: MouseEvent, s: Session) {
  let details = s.key === selectedKey() && !subagentOpen() ? detailsFor(s, !computerOffline(s.computer), followedFor(s.key)) : undefined;
  const items = sessionMenu(s, details), read = clearRead?.id === clearReadIdentity(s) ? clearRead : undefined;
  let update: ReturnType<typeof setMenu>;
  const snapshot = () => sessionMenu(s, details, read);
  const refresh = () => update?.(snapshot());
  const inspected = !details && !computerOffline(s.computer)
    ? inspectSession({ computer: s.computer, name: s.name, run_id: s.runId ?? "", conversation_id: s.conversationId ?? "" }, s.archiveId ?? null).catch(() => undefined).then((value) => { details = value ?? undefined; refresh(); })
    : Promise.resolve();
  const cleared = read?.pending?.then(refresh);
  e.preventDefault();
  e.stopPropagation();
  update = setMenu({ x: e.clientX, y: e.clientY, items, sessionKey: s.key }, Promise.all([inspected, cleared]).then(snapshot));
}

/**
 * An ended parent's container (zerus-sa9qn.17): Open, Resume or Restore, and
 * Move to archive of its own listed row through the row's existing entries;
 * for a parent known only from its children, a name search and a display toggle.
 */
export function containerMenu(c: Container): MenuEntry[] {
  const row = c.key ? catalog.rows[c.key] : undefined;
  if (row) {
    const act = actionEntries(row, undefined, { context: true });
    return [{ label: tr("Open"), icon: "chevron-right", action: () => setSelectedKey(row.key) }, act.change, ...(act.archive ? [act.archive] : [])];
  }
  if (c.key) return [{ label: tr("Open"), icon: "chevron-right", disabled: true, hint: tr("This parent session is no longer listed on %1.", c.machine), action: () => {} }];
  const items: MenuEntry[] = [{ label: tr("Search Archive for parent"), icon: "archive", action: () => batch(() => {
    setProjectFilter([]); setAccountFilter([]); setFolderFilter(undefined);
    setSearch(Array.from(c.name).slice(0, 256).join("")); setStateFilter("archived");
  }) }];
  if (c.formerParentKey) items.push({ label: tr("Hide parent container"), action: () => setHiddenFormerParentKey(c.formerParentKey) });
  return items;
}

/** A context target is independent of the open conversation and selection. */
export function sessionContextMenu(e: MouseEvent, s: Session) {
  // macOS turns Control-click into a context click; keep its selection meaning.
  if (e.ctrlKey && e.button === 0 && IS_MAC) { e.preventDefault(); e.stopPropagation(); selectSession(s.key, e); return; }
  if (multi[s.key] && selectedRows(listRows()).length > 1) { openMenu(e, selectionContextMenu(listRows())); return; }
  openSessionMenu(e, s);
}

/**
 * A cold card's buttons (SessionsWindow.cpp:1749): "+ New" starts a session in the same
 * folder and machine, with its agent and the name "<name>-2"; "Resume" selects the card
 * and puts the cursor in the composer, since the first message rebuilds the cache.
 */
function coldAction(s: Session, action: "new" | "resume") {
  if (action === "new") { void newSessionFromCold(s.accountProvider || s.cmd, groupOf(s.key), s.computer, s.cwdPath, `${s.title}-2`); return; }
  setSelectedKey(s.key);
  setSubagentOpen(undefined);
  notify("info", tr("Continuing %1, the first message rebuilds the cache", s.title));
  queueMicrotask(() => document.querySelector<HTMLTextAreaElement>(".cmp-editor")?.focus());
}

/** The project header's menu (SessionsWindow.cpp:2568-2616); its rules are organization-ui.ts's. */
function headerMenu(project: string): MenuEntry[] {
  return [...headerEntries(grouping(), project, {
    newSession: () => newSessionForProject(project),
    filter: () => setProjectFilter([project]),
    markRead: () => markProjectEntry(project, membersByGroup().get(project) ?? []),
    collapse: (collapsed) => setProjectCollapsed(project, collapsed),
    rename: () => openRenameProjectDialog(project),
    settings: () => { setProjectToShow(project); setPage("projects"); },
    move: (before) => { void moveProject(project, before); },
    sort: () => { void sortProject(project); },
    remove: () => openDeleteProjectDialog(project),
  }), ...poolMenuEntries(project)];
}

function batchMenu(): MenuEntry[] {
  const hidden = Object.values(catalog.rows).filter(terminalHidden);
  return [
    ...machineMenu(),
    ...(hidden.length ? [{ label: tr("Show hidden terminals (%1)", hidden.length), icon: "square-terminal",
      action: () => { for (const row of hidden) if (terminalHidden(row)) saveTerminal(row, { hidden: false }); } }] : []),
    { label: tr("Expand all collapsed"), icon: "expand-row", action: expandCompactRows },
    markAllEntry(),
    clearArchiveMenuEntry(),
  ];
}

/** Project header: 40 px row, 32 px band (radius 6), Qt chevron, icon and counters. */
function Header(props: { row: Extract<Row, { type: "header" }>; list?: RowSource }) {
  const name = () => props.row.name;
  const open = () => !props.row.collapsed;
  return (
    <>
    <button onDragOver={(e) => taskDragOver(e, props.row.project)} onDrop={(e) => taskDrop(e, props.row.project)} class="group-band entity" style={{ "--entity": projectColor(props.row) }} draggable={POINTER_DRAG ? undefined : "true"} onDragStart={(e) => startDrag(e, { kind: "group", id: props.row.project })}
      onPointerDown={(e) => { if (props.list) pointerOrganize(e, { kind: "group", id: props.row.project }, props.list); }}
      aria-expanded={open()} aria-current={selectedProject() === props.row.project ? "true" : undefined}
      classList={{ selected: selectedProject() === props.row.project }}
      onClick={(e) => {
        // WhiteWh fork: the chevron collapses, the rest of the band selects the project (its panel).
        if ((e.target as Element).closest(".gb-chev")) setProjectCollapsed(props.row.project, !props.row.collapsed);
        else selectProject(props.row.project);
      }}
      onContextMenu={(e) => openMenu(e, headerMenu(props.row.project))}
      title={tr("%1: %2 shown, %3 need a response, %4 working, %5 unread replies. Click to open the project; click the arrow to collapse or expand; drag to reorder.", name(), props.row.total, props.row.attention, props.row.working, props.row.unread)}>
      <svg class="gb-chev" width="10" height="10" viewBox="0 0 10 10" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
        <path d={open() ? "M1 3L5 7L9 3" : "M3 1L7 5L3 9"} />
      </svg>
      <Icon name="projects" size={16} class="gb-icon" />
      <span class="gb-name ell">{name()}</span>
      <Show when={props.row.working}><span class="gb-count working">● {props.row.working}</span></Show>
      <Show when={props.row.unread}><span class="gb-count hot">● {props.row.unread}</span></Show>
      <Show when={props.row.attention}><span class="gb-count hot">! {props.row.attention}</span></Show>
      <span class="gb-count total">{props.row.total}</span>
    </button>
    {/* U25 (spec 2.1): a project's '+' opens New session for that project. */}
    <button type="button" class="gb-add icon-btn small" title={tr("New session in %1", name())} aria-label={tr("New session in %1", name())}
      onClick={(e) => { e.stopPropagation(); void newSessionForProject(props.row.project); }} onDblClick={(e) => e.stopPropagation()}><Icon name="plus" size={14} /></button>
    </>
  );
}

function selectSession(key: string, e?: MouseEvent) {
  const additive = !!e && (e.ctrlKey || e.metaKey);
  if (e && (additive || e.shiftKey)) {
    bulkSelect(key, additive, e.shiftKey);
    return;
  }
  clearMulti();
  setAnchor(key);
  setSelectedKey(key);
  setSubagentOpen(undefined);
  const row = catalog.rows[key];
  if (row?.discovered && row.terminalSupported && !computerOffline(row.computer)) {
    terminal.opened();
    setDetailTab("terminal");
  }
  if (peek()) setPeek(false);
}


/** The lead strip opens its existing session directly on the Team tab. */
export function openSessionTeam(key: string) {
  selectSession(key);
  setDetailTab("team");
}

type ScopeChoice = { id: string; label: string; count: number; provider?: string; bindings?: string[] };
type ScopeLabel = "machines" | "projects" | "accounts";
const SCOPE_TEXT: Record<ScopeLabel, { choose: string; all: string; filter: string; selected: string; any: string }> = {
  machines: { choose: trNoop("Choose machines"), all: trNoop("All machines"), filter: trNoop("Filter sessions by machines"), selected: trNoop("%1 machines selected; click to change"), any: trNoop("All machines: choose one or more") },
  projects: { choose: trNoop("Choose projects"), all: trNoop("All projects"), filter: trNoop("Filter sessions by projects"), selected: trNoop("%1 projects selected; click to change"), any: trNoop("All projects: choose one or more") },
  accounts: { choose: trNoop("Choose accounts"), all: trNoop("All accounts"), filter: trNoop("Filter sessions by accounts"), selected: trNoop("%1 accounts selected; click to change"), any: trNoop("All accounts: choose one or more") },
};
function ScopeButton(props: { icon: string; label: ScopeLabel; selected: string[]; set: (v: string[]) => void; open?: () => void; total?: number; choices: ScopeChoice[] }) {
  let ownItems: MenuEntry[] | undefined;
  let shown: ScopeChoice[] = [];
  const syncChoices = () => { shown = props.label === "accounts" ? appendAccountChoices(shown as AccountChoice[], props.choices as AccountChoice[]) as ScopeChoice[] : props.choices; };
  const choice = (c: ScopeChoice): MenuEntry => {
    const checked = c.bindings ? bindingState(c as AccountChoice, accountFilterSet()) : props.selected.includes(c.id);
    const count = c.bindings ? c.bindings.reduce((n, b) => n + (pickerCounts().account.get(b) ?? 0), 0) : c.count;
    return { label: `${c.label} (${count})`, agent: c.provider ? agentKind(c.provider) : undefined, checked,
      action: () => c.bindings ? toggleFilterAccount(c as AccountChoice, checked !== true) : props.set(props.selected.includes(c.id) ? props.selected.filter((x) => x !== c.id) : [...props.selected, c.id]) };
  };
  const display = (x: number, y: number) => {
    const snapshot = shown;
    const projects = props.label === "projects" && snapshot.length > 12
      ? { length: snapshot.length, at: (i: number): MenuEntry => snapshot[i] ? choice(snapshot[i]) : { separator: true } } : undefined;
    ownItems = [
      { heading: tr(SCOPE_TEXT[props.label].choose) },
      { label: `${tr(SCOPE_TEXT[props.label].all)} (${props.total ?? snapshot.reduce((a, c) => a + c.count, 0)})`, action: () => props.set([]) },
      { separator: true },
      ...(projects ? [] : snapshot.map(choice)),
    ];
    setMenu({ x, y, items: ownItems, projects });
  };
  // Account replies may arrive while the menu is open. on() leaves the menu snapshot untracked.
  createEffect(on(() => [props.choices, props.selected, props.total], () => {
    const m = menu();
    if (ownItems && m?.items === ownItems) { syncChoices(); display(m.x, m.y); }
  }));
  return (
    <button class="scope-btn" aria-label={tr(SCOPE_TEXT[props.label].filter)} classList={{ on: props.selected.length > 0 }} data-tip={props.selected.length ? tr(SCOPE_TEXT[props.label].selected, props.selected.length) : tr(SCOPE_TEXT[props.label].any)}
      onClick={(e) => { e.preventDefault(); e.stopPropagation(); props.open?.(); shown = props.choices; display(e.clientX, e.clientY); }}>
      <Icon name={props.icon} size={14} />
      <Show when={props.selected.length}><span class="tabular">{props.selected.length}</span></Show>
    </button>
  );
}

function FilterChips() {
  const chips = (): FilterChip[] => [
    ...machineFilter().map((m) => ({ id: m, label: m, kind: "m" as const })),
    ...projectFilter().map((p) => ({ id: p, label: headerOf(p)?.name ?? p, kind: "p" as const })),
    ...selectedFilterAccounts().map((a) => ({ id: a.id, label: a.label, kind: "a" as const, provider: a.provider })),
  ];
  const remove = (c: FilterChip) =>
    c.kind === "m" ? setMachineFilter(machineFilter().filter((x) => x !== c.id)) : c.kind === "p" ? setProjectFilter(projectFilter().filter((x) => x !== c.id))
      : (() => { const account = selectedFilterAccounts().find((a) => a.id === c.id); if (account) toggleFilterAccount(account, false); })();
  return (
    <Show when={chips().length}>
      <div class="filter-chips">
        <For each={chips()}>{(c) => (
          <button class="fchip-sel entity" style={{ "--entity": chipColor(c, headerOf, paletteIndex) }} title={tr("Remove filter")} onClick={() => remove(c)}>
            <Show when={c.provider}><span class="menu-agent" style={{ color: `var(--z-agent-${agentKind(c.provider)})` }}><ProviderGlyph agent={agentKind(c.provider)} size={12} /></span></Show>
            <span class="ell">{c.label}</span><Icon name="x" size={11} />
          </button>
        )}</For>
      </div>
    </Show>
  );
}

function SelectionBar(props: { list: RowSource }) {
  const [width, setWidth] = createSignal(0);
  const observe = (el: HTMLElement) => {
    const ro = new ResizeObserver(() => setWidth(el.clientWidth));
    ro.observe(el);
    onCleanup(() => ro.disconnect());
  };
  const rows = createMemo(() => visibleSelected(props.list.rows(), multi, props.list.indexOf));
  const tools = createMemo(() => barTools(selectionCount(rows()), rows().length, running(), anyUnmuted(rows()), moveRefusal()));
  const split = createMemo(() => selectionBarTools(tools(), Math.max(1, Math.floor(width() / TOOL_WIDTH))));
  const archiveLabel = () => rows().some(s => (s.state === "paused" || s.state === "stopped") && archiveFolder(s))
    ? tr("Archive and clean up") : tr("Move to archive");
  // Each tool keeps its button while the catalog refreshes (zerus-92hkz): the
  // list is keyed by action and the button reads its current tool, so a
  // refresh that changes nothing the bar shows replaces no button and
  // WebKitGTK keeps the hovered button's tooltip.
  const shownActions = createMemo(() => split().shown.map((t) => t.action), [], { equals: (a, b) => a.length === b.length && a.every((x, i) => x === b[i]) });
  const toolOf = createMemo(() => new Map(split().shown.map((t) => [t.action, t])));
  return (
    <Show when={rows().length > 1}>
      <div class="selection-bar" role="toolbar" aria-label={tr("Selected sessions")}>
        <div class="row"><b>{tr("%1 selected", rows().length)}</b><span class="grow" /><button class="icon-btn small" title={tr("Deselect all")} aria-label={tr("Deselect all")} onClick={clearMulti}><Icon name="x" size={14} /></button></div>
        <div class="row sel-actions" ref={observe}>
          <For each={shownActions()}>
            {(action) => {
              const t = () => toolOf().get(action)!;
              return <button class="icon-btn" title={t().hint} aria-label={t().hint} disabled={!t().enabled} data-text={t().text} onClick={() => runSelection(rows(), action)}><Icon name={t().icon} size={18} /></button>;
            }}
          </For>
          <Show when={split().more.length}>
            <button class="icon-btn" title={tr("More actions for selected sessions")} aria-label={tr("More actions for selected sessions")} aria-haspopup="menu"
              onClick={(e) => openMenu(e, toolMenuEntries(split().more, (a) => runSelection(rows(), a)))}><Icon name="more" size={18} /></button>
          </Show>
        </div>
        <Show when={split().archive}>{(archive) =>
          <button type="button" class="btn primary sel-archive" title={archive().hint} disabled={!archive().enabled}
            data-text={archive().text} onClick={() => runSelection(rows(), "archive")}>
            <Icon name="archive" size={16} /><span>{archiveLabel()}</span><b>{archive().count}</b>
          </button>
        }</Show>
      </div>
    </Show>
  );
}

const OPEN_MS = 220; // SessionPanelDock: 220 ms, OutCubic
const OUT_CUBIC = "cubic-bezier(.33, 1, .68, 1)";

/** Stable row keys keep a hovered card mounted through catalog deltas. */
function useRows(strip: boolean) {
  const motion = listMotion();
  let play: (() => void) | undefined;
  onCleanup(motion.cancel);
  createEffect(() => { if (motionReduced()) motion.cancel(); });
  const rows = listRows;
  const measure = listLayout(strip);
  const dimensions = createMemo(() => measure(listParts(rows())), undefined, { equals: sameLayout });
  const scope = createMemo(() => JSON.stringify([stateFilter(), machineFilter(), projectFilter(), [...accountFilterSet()], folderFilter(), search().trim()]));
  const viewport = listViewport(dimensions);
  let restoreOffset: number | undefined;
  // Capture from the old layout before changing the spacer.
  // WebKit can otherwise drop its anchor when an insert and removal share a batch.
  const layout = createMemo(on([dimensions, scope], ([next, scope], previous): ReturnType<typeof dimensions> => {
    restoreOffset = undefined;
    play = undefined;
    if (!previous || previous[1] !== scope) { viewport.resetBuffer(); motion.cancel(); return next; }
    const old = previous[0];
    // One owner for row translations, including height-only changes (team
    // summaries, compact rows). A second change can interrupt either kind.
    const el = viewport.element();
    if (!el) return next;
    play = motion.prepare(el, old, next);
    if (el.scrollTop > 0 && stateFilter() !== "archived") {
      restoreOffset = anchoredTop(old, next, el.scrollTop, el.clientHeight);
      // Render the target range in this commit. Waiting for the scroll
      // event can unmount all surviving nodes on a large prepend or trim.
      if (restoreOffset !== undefined) viewport.predict(restoreOffset);
    }
    return next;
  }));
  createEffect(on(layout, () => {
    if (restoreOffset !== undefined) viewport.scrollToOffset(restoreOffset);
    play?.();
    play = undefined;
  }));
  const indexOf = (id: string) => layout().get(id);
  const byId = (id: string) => rows()[indexOf(id) ?? -1];
  // Read keys and range together. Applying the previous indexes to a new
  // layout briefly drops surviving DOM nodes after a large prepend or trim.
  const keys = createMemo<string[]>(() => viewport.keys(layout()),
    [], { equals: (a, b) => a.length === b.length && a.every((k, i) => k === b[i]) });
  const gitKeys = createMemo(() => keys().flatMap((id) => {
    const row = byId(id);
    return row?.type === "card" ? [row.session.key] : row?.type === "child" ? [row.parent.key] : [];
  }), [], { equals: (a, b) => a.length === b.length && a.every((key, i) => key === b[i]) });
  const heightOf = (id: string) => {
    const index = indexOf(id);
    return index === undefined ? 94 : layout().height(index);
  };
  const startOf = (id: string) => layout().start(indexOf(id) ?? 0);
  if (!strip) rememberViewport(gitKeys, viewport.offset, startOf, heightOf, (id, offset) => {
    const index = indexOf(id);
    if (index === undefined || !viewport.element()?.clientHeight) return false;
    const next = Math.max(0, layout().start(index) + offset);
    viewport.scrollToOffset(next);
    return Math.abs(viewport.offset() - next) < 1;
  });
  const totalSize = () => layout().total;
  // One frame per project, around its header row alone (owner, 2026-11-09).
  const frames = createMemo(() => {
    const shape = layout();
    return headerFrames(rows(), rows().map((_, index) => shape.height(index)));
  });
  return { ref: viewport.ref, rows, scrollToIndex: viewport.scrollToIndex, byId, keys, gitKeys, startOf, layout, heightOf, indexOf, totalSize, frames };
}

/** The panel slide in flight, and the timer that ends it. */
let sliding: { animation: Animation; timer: number } | undefined;
/** Every slide request takes the next number; a queued opening runs only
 * while its number is still the latest (see slideOpenLater). */
let slideRequest = 0;

/**
 * Slides the full panel out from under the strip (transform only). Like the
 * row morph, the slide never ends by itself (zerus-attm): vblank-paced 144 Hz
 * WebKitGTK presented the pre-slide layer for one frame when it did, a closed
 * panel flashing back open. It holds its end until OPEN_MS + 40, then is
 * cancelled with `done` (which hides a closed panel) in the same task. A new
 * slide replaces the one in flight; that one's `done` is not run.
 */
function slide(el: HTMLElement | undefined, width: number, opening: boolean, done?: () => void) {
  slideRequest++;
  if (sliding) {
    clearTimeout(sliding.timer);
    sliding.animation.cancel();
    sliding = undefined;
  }
  if (!el || motionReduced()) { done?.(); return; }
  const hidden = { transform: `translateX(${-(width - STRIP_WIDTH)}px)`, opacity: opening ? 0.6 : 0 };
  const shown = { transform: "translateX(0)", opacity: 1 };
  const animation = opening ? hold(el, hidden, shown, 0, OPEN_MS, OUT_CUBIC) : hold(el, shown, hidden, 0, OPEN_MS, OUT_CUBIC);
  const timer = window.setTimeout(() => {
    if (sliding?.animation !== animation) return;
    sliding = undefined;
    animation.cancel();
    done?.();
  }, OPEN_MS + 40);
  sliding = { animation, timer };
}

/**
 * Opens the panel in the next frame, once it is shown. A newer slide request
 * before then (a close in the same turn, say) supersedes it: it never runs,
 * so it cannot cancel that close and leave the panel open (#1158 review).
 */
function slideOpenLater(el: () => HTMLElement | undefined, width: () => number) {
  const request = ++slideRequest;
  requestAnimationFrame(() => { if (request === slideRequest) slide(el(), width(), true); });
}

const publishDemand = demandWriter(value => catalogDemand(value));

export function SessionList() {
  compactNewChildren(hasParents);
  const refreshAccounts = () => { void openFilterAccounts().catch(() => {}); };
  onCleanup(cancelFilterAccountReads);
  // Account marks need each live computer's account catalog (bindings only, no
  // profile inspects): read only a newly live computer's, once (zerus-j648h).
  const markCatalogs = new Set<string>();
  createEffect(() => {
    const fresh = Object.values(catalog.computers).filter((c) => c.status === "live" || c.status === "polled").map((c) => c.id).filter((id) => !markCatalogs.has(id));
    if (!fresh.length) return;
    fresh.forEach((id) => markCatalogs.add(id));
    void loadMarkCatalogs(fresh).catch(() => {});
  });
  const accountChoices = createMemo(() => filterAccounts().map((a) => ({ ...a, count: a.bindings.reduce((n, b) => n + (pickerCounts().account.get(b) ?? 0), 0) })));
  const list = useRows(false);
  onCleanup(endMorph);
  createEffect(() => { if (motionReduced()) endMorph(); });
  const [stripGitRows, setStripGitRows] = createSignal<string[]>([]);
  const [gitWindowHidden, setGitWindowHidden] = createSignal(windowVisibility.hidden());
  onCleanup(windowVisibility.onChange(() => setGitWindowHidden(windowVisibility.hidden())));
  createEffect(on(() => page() !== "sessions" || pageHidden() || gitWindowHidden() ? [] : [...new Set([
    ...(selectedKey() ? [selectedKey()!] : []),
    ...(!stripMode() || peek() ? list.gitKeys() : stripGitRows()),
  ])].slice(0, 48), followGitRows));
  onCleanup(() => followGitRows([]));
  const demandLimit = createMemo(() => {
    const last = list.keys().at(-1);
    return windowLimit(last ? list.indexOf(last) ?? 0 : 0);
  });
  createEffect(() => {
    if (page() !== "sessions" || pageHidden() || gitWindowHidden() || stateFilter() === "archived") {
      publishDemand(null);
      return;
    }
    publishDemand({
      window: { filter: stateFilter(), query: search().trim(), accounts: [...accountFilterSet()], folder: folderFilter() },
      machines: machineFilter(), projects: projectFilter(), limit: demandLimit(),
    });
  });
  onCleanup(() => publishDemand(null));
  // Reveal the selected row once it exists. A creation card can be replaced
  // by its live session before the frame, invalidating the earlier scroll.
  createEffect(on([revealing, selectedKey, () => revealing() ? list.indexOf(revealing()!) : undefined], ([id, selected, index]) => {
    if (!id) return;
    if (selected !== id) { setRevealing(undefined); return; }
    if (index === undefined) return;
    const frame = requestAnimationFrame(() => {
      if (revealing() !== id || selectedKey() !== id) return;
      setRevealing(undefined);
      list.scrollToIndex(index, { align: "auto" });
    });
    onCleanup(() => cancelAnimationFrame(frame));
  }));
  let panel: HTMLDivElement | undefined;
  let section: HTMLElement | undefined;
  const [panelVisible, setPanelVisible] = createSignal(!stripMode());
  let locateFrame: number | undefined;
  let pulseTimer: ReturnType<typeof setTimeout> | undefined;
  let noticeTimer: ReturnType<typeof setTimeout> | undefined;
  createEffect(on([listReveal, list.rows, selectedKey, subagentOpen], ([request, , key, child]) => {
    if (locateFrame !== undefined) cancelAnimationFrame(locateFrame);
    locateFrame = undefined;
    if (!request) return;
    if (request.key !== key || request.child !== child) { setListReveal(undefined); return; }
    setPeek(false); setStripMode(false); setPanelVisible(true);
    if (list.indexOf(request.row) === undefined) return;
    locateFrame = requestAnimationFrame(() => {
      locateFrame = undefined;
      if (listReveal()?.serial !== request.serial || selectedKey() !== request.key || subagentOpen() !== request.child) return;
      const index = list.indexOf(request.row);
      if (index === undefined) return;
      list.scrollToIndex(index, { align: "center" });
      setListRevealPulse({ row: request.row, serial: request.serial });
      setListReveal(undefined);
      clearTimeout(pulseTimer);
      pulseTimer = setTimeout(() => setListRevealPulse(undefined), 1500);
      clearTimeout(noticeTimer);
      noticeTimer = setTimeout(() => setListRevealNotice(undefined), 5000);
    });
  }));
  onCleanup(() => {
    if (locateFrame !== undefined) cancelAnimationFrame(locateFrame);
    clearTimeout(pulseTimer); clearTimeout(noticeTimer); setListRevealPulse(undefined); setListRevealNotice(undefined);
  });
  const [searchFocused, setSearchFocused] = createSignal(false);
  const [savedOpen, setSavedOpen] = createSignal(false);
  const showSavedDrafts = async (from: HTMLElement) => {
    const handle = subagentOpen() ? undefined : composer.view()?.handle;
    setSavedOpen(true);
    const { openSavedDrafts } = await import("./SavedDrafts");
    openSavedDrafts(from, handle);
  };

  // Task 243: the Compact skins' title bar hides the list completely (no strip), as Qt.
  const unified = unifiedChrome;
  // Docked <-> strip: the conversation resizes once; the panel animates above it.
  const toggleDock = () => {
    clearMulti();
    if (!stripMode()) {
      setStripMode(true);
      setPanelVisible(true);
      slide(panel, sessionsWidth(), false, () => { if (stripMode() && !peek()) setPanelVisible(false); });
    } else {
      setPeek(false);
      setStripMode(false);
      setPanelVisible(true);
      slideOpenLater(() => panel, sessionsWidth);
    }
    // Remembered as Qt's SessionPanelDock does (the same key).
    void setSetting("workspace/sessionsCollapsed", stripMode());
  };
  // The saved state, without sliding into it (Qt SessionPanelDock::restore).
  void settingsReady.then(() => {
    if (settings["workspace/sessionsCollapsed"] === true && !stripMode()) { setStripMode(true); setPanelVisible(false); }
  }).catch(() => {});
  createEffect(on(sessionsToggleTick, () => toggleDock(), { defer: true }));
  // Peek: the full panel lies over the conversation; the strip stays put.
  createEffect(on(peek, (open, was) => {
    if (!stripMode() || open === was) return;
    if (open) { setPanelVisible(true); slideOpenLater(() => panel, sessionsWidth); }
    else slide(panel, sessionsWidth(), false, () => { if (!peek() && stripMode()) setPanelVisible(false); });
  }, { defer: true }));

  // Hover expand (Settings > Sessions, "Expand the collapsed session list on
  // hover"): opens after 150 ms of rest on the strip; closes once the pointer
  // has been outside for 350 ms. Menus and an active search keep it open.
  let enterTimer: number | undefined, leaveTimer: number | undefined;
  let hoverOpened = false;
  const keepOpen = () => !!menu() || !!dragItem() || searchFocused() || search().length > 0 || datePanelOpen();
  const onStripEnter = () => {
    clearTimeout(leaveTimer);
    if (!stripMode() || peek() || !expandSessionsOnHover()) return;
    enterTimer = window.setTimeout(() => { if (stripMode() && !peek() && expandSessionsOnHover()) { hoverOpened = true; setPeek(true); } }, 150);
  };
  const onSectionEnter = () => clearTimeout(leaveTimer);
  const onSectionLeave = () => {
    clearTimeout(enterTimer);
    if (!peek() || !hoverOpened) return;
    const check = () => { if (keepOpen()) leaveTimer = window.setTimeout(check, 100); else { hoverOpened = false; setPeek(false); } };
    leaveTimer = window.setTimeout(check, 350);
  };
  const onKeyEsc = (e: KeyboardEvent) => {
    if (e.key !== "Escape") return;
    if (peek()) { hoverOpened = false; setPeek(false); }
    // Esc ends a bulk selection, unless a menu or dialog takes it first.
    else if (multiCount() && !menu() && !document.querySelector("dialog[open]")) clearMulti();
  };
  addEventListener("keydown", onKeyEsc);
  const outside = (e: PointerEvent) => { if (peek() && section && !section.contains(e.target as Node) && !(e.target as Element).closest?.(".menu")) { hoverOpened = false; setPeek(false); } };
  addEventListener("pointerdown", outside);
  // Turning hover expansion off closes a peek it opened, keeping one the
  // owner opened by hand.
  createEffect(() => { if (!expandSessionsOnHover() && hoverOpened && peek()) { hoverOpened = false; setPeek(false); } });
  onCleanup(() => { removeEventListener("keydown", onKeyEsc); removeEventListener("pointerdown", outside); clearTimeout(enterTimer); clearTimeout(leaveTimer); });

  // Qt's SessionList::keyPressEvent (SessionList.cpp:585-632) and its Enter (SessionsWindow.cpp:565,5499-5504).
  const onKey = (e: KeyboardEvent) => {
    if ((e.target as Element).closest?.("input,textarea,[contenteditable]")) return;
    const rows = list.rows();
    const key = selectedKey();
    const current = key ? list.indexOf(key) : undefined;
    const projectHeader = (key: string) => {
      const row = list.byId("h:" + groupOf(key));
      return row?.type === "header" ? row : undefined;
    };
    // Step locally. Headers and ended-parent containers cannot take selection.
    const seek = (start: number, step: number) => {
      for (let i = start; i >= 0 && i < rows.length; i += step) {
        const row = rows[i];
        if (row.type !== "header" && row.type !== "container") return row;
      }
    };
    const scrollTo = (id: string) => {
      const index = list.indexOf(id);
      if (index !== undefined) list.scrollToIndex(index, { align: "auto" });
    };
    const move = (next: Row | undefined) => {
      if (!next) return;
      const key = next.type === "child" ? next.parent.key : next.id;
      setSelectedKey(key);
      // A plain move on a card starts the next Shift range there (SessionList.cpp:629-631).
      if (next.type === "card") setAnchor(key);
      scrollTo(next.id);
    };
    const vertical = e.key === "ArrowDown" || e.key === "ArrowUp" || e.key === "Home" || e.key === "End";
    if (vertical && e.shiftKey) {
      e.preventDefault();
      const reached = rangeStep(e.key as RangeKey, e.ctrlKey || e.metaKey);
      if (reached !== undefined) scrollTo(reached);
    } else if (e.key === "Home" || e.key === "End") {
      e.preventDefault();
      move(e.key === "Home" ? seek(0, 1) : seek(rows.length - 1, -1));
    } else if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      const step = e.key === "ArrowDown" ? 1 : -1;
      const header = current === undefined && key ? projectHeader(key) : undefined;
      // A hidden current row starts at its collapsed project heading.
      const from = header?.collapsed ? list.indexOf(header.id) : current;
      if (from === undefined) move(seek(0, 1));
      else move(seek(from + step, step) ?? (current === undefined ? undefined : rows[current]));
    } else if (e.key === "ArrowRight" || e.key === "ArrowLeft") {
      const right = e.key === "ArrowRight";
      const project = (key: string) => {
        const header = projectHeader(key);
        if (header && header.collapsed === right) setProjectCollapsed(header.project, !right);
      };
      if (current === undefined) {
        const header = right && key ? projectHeader(key) : undefined;
        if (header?.collapsed) { e.preventDefault(); setProjectCollapsed(header.project, false); }
        return;
      }
      const r = rows[current];
      if (r.type === "child") { if (!right) setSelectedKey(r.parent.key); }
      else if (r.type === "card") {
        if (r.compactRow && right) setRowCompact(r.session.key, false);
        // A Teams lead: Right shows its members, Left folds them.
        else if (r.teamSummary && r.expandable && teamsCollapsed(r.teamSummary.id) === right) setTeamsCollapsed(r.teamSummary.id, !right);
        // Child sessions (zerus-sa9qn.2): Right expands, Left collapses, then moves to the parent.
        else if (r.team && r.team.collapsed === right) setTeamCollapsed(r.session.key, !right);
        else if (!right && r.parentKey && catalog.rows[r.parentKey]) setSelectedKey(r.parentKey);
        else if (!r.expandable && !r.team) project(r.session.key);
      }
    } else if (e.key === "Enter" && e.target === e.currentTarget && current !== undefined && rows[current].type !== "creation" && !e.shiftKey && !e.ctrlKey && !e.metaKey && !e.altKey) {
      // Qt's itemActivated: the Activity tab at its latest message. A focused
      // button in the list (a project header) keeps its own Enter.
      e.preventDefault();
      showLatestActivity();
    } else if (e.key === "Escape") {
      clearMulti();
    }
  };

  const toggleGlyph = () => (!stripMode() ? "collapse-sessions" : peek() ? "pin" : "expand-sessions");
  const toggleCaption = () => (!stripMode() ? tr("Collapse session list") : peek() ? tr("Keep session list open") : tr("Expand session list"));

  return (
    <section class="sessions-pane" ref={section} classList={{ strip: stripMode(), peek: stripMode() && peek() }} aria-label={tr("Sessions")}
      style={{ "--pane-w": stripMode() ? (unified() ? "0px" : `${STRIP_WIDTH}px`) : `${sessionsWidth()}px`, "--panel-w": `${sessionsWidth()}px` }}
      data-hidden={stripMode() && unified() ? "" : undefined}
      onPointerEnter={onSectionEnter} onPointerLeave={onSectionLeave}>
      <Show when={stripMode() && !unified()}><Strip onEnter={onStripEnter} onToggle={toggleDock} onGitRows={setStripGitRows} /></Show>
      <div class="sp-panel" ref={panel} classList={{ overlay: stripMode() }} hidden={!panelVisible()}
        onContextMenu={(e) => { if ((e.target as Element).closest("input,textarea")) return; openMenu(e, backgroundEntries({ newSession: newSessionFromPanel, newProject: openCreateProjectDialog })); }}>
        <header class="sp-head">
          <h1>{stateFilter() === "archived" ? tr("Archive") : tr("Sessions")}</h1>
          <span class="grow" />
          {/* Task #361: Qt's list header holds New session, the collapse toggle and
              the batch menu only; a new team starts at "+ New team" on the tab row. */}
          <button class="icon-btn hd" data-tip={tr("New session")} aria-label={tr("New session")} onClick={newSessionFromPanel}><Icon name="add" size={18} /></button>
          <button class="icon-btn hd" data-tip={toggleCaption()} onClick={toggleDock}><Icon name={toggleGlyph()} size={18} /></button>
          <button class="icon-btn hd" data-tip={tr("Session and machine actions")} onClick={(e) => openMenu(e, batchMenu())}><Icon name="more" size={18} /></button>
        </header>
        <div class="sp-search">
          <TextInput class="field" type="search" maxLength={256} placeholder={stateFilter() === "archived" ? tr("Search archive names and IDs…") : tr("Search sessions, IDs and messages…")} value={search()}
            onInput={(e) => setSearch(e.currentTarget.value)} onFocus={() => setSearchFocused(true)} onBlur={() => setSearchFocused(false)}
            onKeyDown={(e) => {
              if (e.key === "Escape") setSearch("");
              else if (e.key === "ArrowDown" && search().trim()) {
                e.preventDefault(); const results = document.querySelector<HTMLElement>(".content-search-list");
                results?.focus(); results?.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true }));
              }
            }} aria-label={tr("Search sessions")} />
        </div>
        <div class="sp-filters" role="toolbar" aria-label={tr("State filter")}>
          <For each={FILTERS}>
            {(f) => (
              <button class="fchip" classList={{ on: stateFilter() === f.id, ...filterTone(f.id) }} data-tip={f.tipText?.() ?? `${tr(f.tip)} / ${f.count()}`}
                aria-pressed={stateFilter() === f.id} onClick={() => setStateFilter(f.id)}>
                <Icon name={f.icon} size={16} />
                <span class="tabular">{f.count()}</span>
              </button>
            )}
          </For>
          <ScopeButton icon="machines" label="machines" selected={machineFilter()} set={setMachineFilter} choices={machineChoices()} />
          <ScopeButton icon="projects" label="projects" selected={projectFilter()} set={setProjectFilter} choices={projectChoices()} />
          <ScopeButton icon="accounts" label="accounts" selected={selectedFilterAccounts().map((a) => a.id)} set={chooseFilterAccounts} choices={accountChoices()} total={[...pickerCounts().account.values()].reduce((n, v) => n + v, 0)} open={refreshAccounts} />
        </div>
        <FilterChips />
        <Show when={stateFilter() !== "archived" && hiddenFormerParentKey()}>
          <div class="filter-chips"><button class="fchip-sel" onClick={() => setHiddenFormerParentKey(undefined)}>{tr("Show hidden parent container")}</button></div>
        </Show>
        <ListingIssues />
        <Show when={listRevealNotice()}>{(notice) => <div class="sp-reveal-notice" role="status">{notice()}</div>}</Show>
        <Show when={folderFilter()}>{(folder) => <div class="filter-chips"><button class="fchip-sel" title={`${native(folder().path, folder().style)}${tr("\nClear folder filter")}`} onClick={clearFolderScope}>{tr("Folder: %1", leaf(folder().path, folder().style))}<Icon name="x" size={11} /></button></div>}</Show>

        <Show when={stateFilter() === "archived"}><ArchiveBar /></Show>
        <Show when={search().trim()} fallback={
          <div class="sp-scroll" data-density={compactSessionRows() ? "compact" : "normal"} classList={{ organizing: !!dragItem(), "keep-scroll": stateFilter() !== "archived" }} ref={list.ref} tabindex="0" onKeyDown={onKey} role="tree"
            onDragOver={(e) => organizeOver(e, list)} onDrop={(e) => organizeDrop(e)} onDragLeave={(e) => { if (!(e.currentTarget as Element).contains(e.relatedTarget as Node)) setDrop(undefined); }}
            aria-label={tr("Agent sessions; Ctrl-click to select several; drag to organize, left/right to collapse or expand a group")}>
            <div class="sp-rows" role="presentation" style={{ height: `${list.totalSize()}px`, position: "relative" }}>
              <For each={list.frames()}>{(frame) => (
                <div class="group-frame" data-frame={frame.id} aria-hidden="true" style={{ transform: `translateY(${frame.top}px)`, height: `${frame.height}px`, "--frame": frame.frame }} />
              )}</For>
              <DropIndicator />
              <For each={list.keys()}>{(id) => <ListRow id={id} list={list} />}</For>
            </div>
            <Show when={!list.rows().length}>
              <Show when={catalog.order.length > 0 || creationCount() > 0 || stateFilter() === "archived"} fallback={<ListPlaceholder />}>
                <NoMatches />
              </Show>
            </Show>
          </div>
        }>
          <LazyBoundary loading={<div class="lazy-waiting">{tr("Loading…")}</div>}><SearchResults /></LazyBoundary>
        </Show>
        <Show when={!search().trim()}><SelectionBar list={list} /></Show>
        <footer class="sp-foot">
          {/* The filters above already say what is listed (owner, 2026-11-07): only creations or no matches. */}
          <span class="tabular ell">{search().trim() ? "" : creationFooter(false) || (catalog.order.length && !shownSummary().shown ? tr("No matching sessions") : "")}</span>
          <span class="grow" />
          <CleanupReviewButton />
          <button class="icon-btn small" data-tip={tr("Session creation status")} onClick={(e) => openMenu(e, creationStatusMenu())}><Icon name="clock" size={16} /></button>
          <button class="icon-btn small" title={markAllTip(markAllEntry())} disabled={markAllEntry().disabled} onClick={() => runMarkAll()}><Icon name="read-all" size={16} /></button>
          {/* The open composer is the dialog's target, none while a subagent shows (SessionsWindow.cpp:485-489). */}
          <button class="icon-btn small" data-tip={tr("Saved drafts: recover local drafts, including those from ended sessions")} aria-label={tr("Saved drafts")}
            onClick={(e) => { void showSavedDrafts(e.currentTarget); }}><Icon name="drafts" size={16} /></button>
        </footer>
      </div>
      <Show when={!stripMode()}><ResizeHandle /></Show>
      <Show when={savedOpen()}><Suspense><SavedDraftsDialog /></Suspense></Show>
    </section>
  );
}

// --- Organising by drag (SessionList.cpp placement/dropEvent) ---------------

const IS_MAC = /Mac|iPhone|iPad/.test(navigator.platform);

function startDrag(e: DragEvent, item: DragItem) {
  if (!e.dataTransfer) return;
  e.dataTransfer.setData(SESSION_MIME, JSON.stringify(item));
  e.dataTransfer.effectAllowed = "move";
  setDragItem(item);
  addEventListener("dragend", endDrag, { once: true });
}

function organizeOver(e: DragEvent, list: RowSource) {
  const item = dragItem();
  if (!item) return;
  e.preventDefault();
  if (e.dataTransfer) e.dataTransfer.dropEffect = "move";
  const scroller = e.currentTarget as HTMLElement;
  const y = e.clientY - scroller.getBoundingClientRect().top + scroller.scrollTop;
  const over = (e.target as Element).closest<HTMLElement>(".vrow")?.dataset.key;
  setDrop(placement(list.rows(), list.layout(), over, y, item));
}

function organizeDrop(e: DragEvent) {
  const item = dragItem(), target = drop();
  if (!item || !target) return;
  e.preventDefault();
  applyDrop(item, target);
  endDrag();
}

/** Where a pointer at client (x, y) would drop `item`: no target outside the list. */
function placementAt(list: RowSource, scroller: HTMLElement, x: number, y: number, item: DragItem): Drop | undefined {
  const box = scroller.getBoundingClientRect();
  if (x < box.left || x > box.right || y < box.top || y > box.bottom) return undefined;
  const over = document.elementFromPoint(x, y)?.closest<HTMLElement>(".vrow")?.dataset.key;
  return placement(list.rows(), list.layout(), over, y - box.top + scroller.scrollTop, item);
}

/** The same organisation by a pointer drag where the webview gets no HTML5 drag events (lib/pointerDrag). */
function pointerOrganize(e: PointerEvent, item: DragItem, list: RowSource) {
  if (!POINTER_DRAG) return;
  const scroller = (e.currentTarget as Element).closest<HTMLElement>(".sp-scroll, .strip-scroll");
  if (!scroller) return;
  const stop = () => { endDrag(); document.body.classList.remove("pointer-dragging"); };
  pointerDrag(e, {
    start: () => { setDragItem(item); document.body.classList.add("pointer-dragging"); return true; },
    move: (x, y) => setDrop(placementAt(list, scroller, x, y, item)),
    drop: (x, y) => { const target = placementAt(list, scroller, x, y, item); stop(); if (target) applyDrop(item, target); },
    cancel: stop,
    scroller: () => scroller,
  });
}

/** Qt's drop indicator: a 2 px accent line between rows, or a frame around a project header. */
function DropIndicator() {
  return (
    <Show when={drop()}>{(d) => (
      <Show when={d().box} fallback={<i class="drop-line" style={{ transform: `translateY(${(d().line ?? 0) - 1}px)`, left: `${d().inset ?? 12}px`, right: `${d().inset ?? 12}px` }} />}>
        {(b) => <i class="drop-box" style={{ transform: `translateY(${b().top}px)`, height: `${b().height}px` }} />}
      </Show>
    )}</Show>
  );
}

type RowSource = ReturnType<typeof useRows>;

/** Child session indentation: 26 px per level, at most three levels (spec 3.3). */
const MAX_INDENT_DEPTH = 3;
const indentOf = (depth = 0) => Math.min(Math.max(depth, 1), MAX_INDENT_DEPTH) * 26 - 26;
const cardLevel = (row: Row | undefined) => (row?.type === "card" || row?.type === "child") && row.depth ? row.depth + 1 : undefined;

/** Name the tree item itself; webviews do not reliably derive it from the card's groups.
 * Keep the working clock out so every timer tick does not rename the focused item. */
export function sessionRowName(row: Row | undefined): string | undefined {
  if (!row) return undefined;
  if (row.type === "header") return row.name;
  if (row.type === "creation") return [creationText(row.creation), row.creation.target].filter(Boolean).join(", ");
  if (row.type === "child") return [row.child.name,
    childStatus(row.child, currentChildren(row.parent, !computerOffline(row.parent.computer))).caption,
    folderOf(row.parent) || row.parent.project, row.parent.machine].filter(Boolean).join(", ");
  if (row.type === "container") return [row.container.title, row.container.state === "archived" ? tr("Archived") : tr("Ended"), row.container.machine,
    row.team ? tr(row.team.collapsed ? "%1 child sessions, collapsed" : "%1 child sessions, expanded", row.team.total) : ""].filter(Boolean).join(", ");
  const s = row.session;
  const state = s.providerRefusal === "current" ? statusCaption(s, false)
    : computerOffline(s.computer) ? tr("Offline") : s.status === "ready" && s.draft ? tr("Draft") : openCodeAvailabilityCaption(s) ?? captionText(s.caption);
  const refusal = refusalCaption(s);
  return [sessionTitle(s), state, refusal === state ? "" : refusal, folderOf(s) || s.project, s.machine,
    row.team ? tr(row.team.collapsed ? "%1 child sessions, collapsed" : "%1 child sessions, expanded", row.team.total) : "",
    s.subagents?.length ? tr("Subagents: %1", s.subagents.length) : ""].filter(Boolean).join(", ");
}

function cardDescription(row: Row | undefined): string | undefined {
  if (row?.type !== "card") return undefined;
  const parts: string[] = [];
  if (row.session.advisorBindingId) parts.push(tr("Has an advisor"));
  if (row.fromParent) parts.push(parentBadgeText(row.fromParent, !row.session.discovered && row.session.parent?.state === "live"));
  else if (row.depth && row.parentKey) parts.push(tr("Child of %1, level %2", catalog.rows[row.parentKey]?.title ?? "", row.depth + 1));
  if (row.team) {
    parts.push(row.team.collapsed ? tr("%1 child sessions, collapsed", row.team.total) : tr("%1 child sessions, expanded", row.team.total));
    parts.push(...teamSummary(row.team));
  }
  return parts.length ? parts.join("\n") : undefined;
}

let advisorOpenSerial = 0;
async function openAdvisorSession(session: Session): Promise<void> {
  const { computer, sessionId, advisorBindingId } = session;
  if (!sessionId || !advisorBindingId) return;
  const serial = ++advisorOpenSerial;
  const initialPage = page();
  const initialSelection = selectedKey();
  const current = () => serial === advisorOpenSerial && page() === initialPage && selectedKey() === initialSelection;
  try {
    const { binding } = await advisorBinding(computer, sessionId);
    if (!current()) return;
    const advisor = binding?.id === advisorBindingId ? binding.advisor : undefined;
    const key = advisor && sessionRowId().get(
      `${computer}\n${advisor.session_id}\n${advisor.conversation}`,
    );
    const target = key ? catalog.rows[key] : undefined;
    if (!target || target.state === "archived") {
      notify("warn", tr("The session is no longer available."), false, "advisor-open", tr("Advisor"));
      return;
    }
    openSession({ computer: target.computer, key: target.catalogKey, attention: true, preserveFilters: true },
      { keepFiltersIf: listedSessionIgnoringCollapse });
    if (selectedKey() === key) showInSessionList();
  } catch (error) {
    if (current()) notify("error", String(error), false, "advisor-open", tr("Advisor"));
  }
}

/** One virtual row, bound to its id: content updates in place while the row exists. */
function ListRow(props: { id: string; list: RowSource }) {
  const row = () => props.list.byId(props.id);
  const top = () => props.list.startOf(props.id);
  const expandedParentDepth = () => {
    const parent = row();
    return parent?.type === "card" && parent.expanded ? parent.depth ?? 0 : undefined;
  };
  const childBranchIndent = () => {
    const depth = expandedParentDepth();
    return depth === undefined ? undefined : `${indentOf(depth + 1)}px`;
  };
  const openActivity = () => { setSelectedKey(props.id); setSubagentOpen(undefined); showLatestActivity(); };
  const pulse = () => listRevealPulse()?.row === props.id ? listRevealPulse() : undefined;
  return (
    <div class="vrow" data-type={row()?.type} data-key={props.id}
      style={{ transform: `translateY(${top()}px)`, height: `${props.list.heightOf(props.id)}px`, "--child-branch-indent": childBranchIndent() }}
      classList={{ "has-kids-open": expandedParentDepth() !== undefined, "child-branch-at-cap": (expandedParentDepth() ?? 0) >= MAX_INDENT_DEPTH,
        "locate-pulse-a": !!pulse() && pulse()!.serial % 2 === 0, "locate-pulse-b": !!pulse() && pulse()!.serial % 2 !== 0, "locate-static": !!pulse() && motionReduced() }}
      role="treeitem" aria-label={sessionRowName(row())} aria-selected={row()?.type === "child"
        ? (row() as Extract<Row, { type: "child" }>).parent.key === selectedKey() && (row() as Extract<Row, { type: "child" }>).child.id === subagentOpen()
        : props.id === selectedKey() && !subagentOpen()} aria-level={cardLevel(row())}
      aria-expanded={row()?.type === "card" && (row() as Extract<Row, { type: "card" }>).team ? !(row() as Extract<Row, { type: "card" }>).team!.collapsed : undefined}
      aria-description={cardDescription(row())}>
      <Show when={row()?.type === "header" ? (row() as Extract<Row, { type: "header" }>) : undefined}>{(h) => <Header row={h()} list={props.list} />}</Show>
      <Show when={row()?.type === "child" ? (row() as Extract<Row, { type: "child" }>) : undefined}>
        {(c) => (
          <div class="rowhit" style={{ left: `${indentOf(c().depth)}px` }} onClick={() => { setSelectedKey(c().parent.key); setSubagentOpen(c().child.id); }}>
            <ChildCard parent={c().parent} child={c().child} first={c().first} last={c().last} selected={selectedKey() === c().parent.key && subagentOpen() === c().child.id} />
          </div>
        )}
      </Show>
      <Show when={row()?.type === "creation" ? (row() as Extract<Row, { type: "creation" }>) : undefined}>{(v) => <CreationCard card={v().creation} />}</Show>
      <Show when={row()?.type === "container" ? (row() as Extract<Row, { type: "container" }>) : undefined}>
        {(v) => (
          <>
          <Show when={(v().depth ?? 0) > 0}>
            <i class="team-tree compact" classList={{ last: !!v().lastChild }} aria-hidden="true" style={{ "--indent": `${indentOf(v().depth)}px` }} />
          </Show>
          {/* zerus-sa9qn.17: presentational. Opening its own listed row is the only selection; no drag, multi-selection or attention. */}
          <div class="rowhit" classList={{ nested: (v().depth ?? 0) > 0, "context-target": visibleMenu()?.sessionKey === props.id }}
            style={(v().depth ?? 0) > 0 ? { left: `${indentOf(v().depth) + 26}px` } : undefined}
            onClick={() => { const key = v().container.key; if (key && catalog.rows[key]) setSelectedKey(key); }}
            onContextMenu={(e) => { e.preventDefault(); e.stopPropagation(); setMenu({ x: e.clientX, y: e.clientY, items: containerMenu(v().container), sessionKey: props.id }); }}>
            <ContainerCard container={v().container} selected={!!v().container.key && selectedKey() === v().container.key}
              team={v().team} onToggleTeam={() => setTeamCollapsed(v().collapseKey, !v().team!.collapsed)} />
          </div>
          </>
        )}
      </Show>
      <Show when={row()?.type === "card" ? (row() as Extract<Row, { type: "card" }>) : undefined}>
        {(v) => (
          <>
          <Show when={!!v().parentKey}>
            <i class="team-tree" classList={{ last: !!v().lastChild, compact: !!v().compactRow }} aria-hidden="true" style={{ "--indent": `${indentOf(v().depth)}px` }} />
          </Show>
          <div onDragOver={(e) => taskDragOver(e, groupOf(v().session.key), v().session)} onDrop={(e) => taskDrop(e, groupOf(v().session.key), v().session)} class="rowhit" classList={{ "has-kids-open": v().expanded && !v().compactRow, stale: catalog.stale[v().session.computer] !== undefined, multi: !!multi[v().session.key], dragged: dragItem()?.id === v().session.key, "context-target": visibleMenu()?.sessionKey === v().session.key, nested: !!v().parentKey }}
            style={v().parentKey ? { left: `${indentOf(v().depth) + 26}px` } : undefined}
            draggable={POINTER_DRAG ? undefined : "true"} onDragStart={(e) => startDrag(e, { kind: "session", id: v().session.key })}
            onPointerDown={(e) => pointerOrganize(e, { kind: "session", id: v().session.key }, props.list)}
            onMouseDown={(e) => { if (e.shiftKey) e.preventDefault(); }} onClick={(e) => selectSession(v().session.key, e)}
            onContextMenu={(e) => sessionContextMenu(e, v().session)}
            onDblClick={(e) => { if (!e.ctrlKey && !e.metaKey && !e.shiftKey) setRowCompact(v().session.key, !compactRows[v().session.key]); }}>
            <Show when={!v().compactRow} fallback={<CompactCard session={v().session} selected={selectedKey() === v().session.key || !!multi[v().session.key]} onExpand={() => setRowCompact(v().session.key, false)}
              fromParent={v().fromParent} onOpenParent={(key) => { setSelectedKey(key); setRevealing(key); }} onOpenActivity={openActivity} onOpenAdvisor={openAdvisorSession}
              team={v().team} onToggleTeam={() => setTeamCollapsed(v().session.key, !v().team!.collapsed)} />}>
              <SessionCard onOpenAdvisor={openAdvisorSession} session={v().session} selected={(selectedKey() === v().session.key && !subagentOpen()) || !!multi[v().session.key]} expandable={v().expandable}
                expanded={v().teamSummary ? !teamsCollapsed(v().teamSummary!.id) : !!expandedChildren[v().session.key]}
                onToggleChildren={() => setExpandedChildren(v().session.key, !expandedChildren[v().session.key])}
                onCold={(action) => coldAction(v().session, action)} onChip={(kind) => openChip(v().session, kind)}
                team={v().team} onToggleTeam={() => setTeamCollapsed(v().session.key, !v().team!.collapsed)}
                teamSummary={v().teamSummary} teamMembersShown={v().teamMembersShown} onToggleMembers={() => v().teamSummary && setTeamsCollapsed(v().teamSummary!.id, !teamsCollapsed(v().teamSummary!.id))}
                member={v().teamFirst !== undefined} depth={v().depth} teamFirst={v().teamFirst} teamLast={v().teamLast}
                fromParent={v().fromParent} onOpenParent={(key) => { setSelectedKey(key); setRevealing(key); }} onOpenActivity={openActivity} />
            </Show>
          </div>
          </>
        )}
      </Show>
    </div>
  );
}

function NoMatches() {
  return (
    <div class="empty">
      <Icon name="funnel-x" size={28} />
      <h3>{tr("No matching sessions")}</h3>
      <p>{tr("The current filters hide every session. Filters change only this list, never the open conversation.")}</p>
      <button class="btn small" onClick={() => { setSearch(""); setStateFilter("all"); setMachineFilter([]); setProjectFilter([]); setAccountFilter([]); }}>{tr("Show all sessions")}</button>
    </div>
  );
}

/** Before the first rows: skeleton cards while a computer is still starting, then the empty states;
 * a passive service shows no skeletons, since nothing is loading until Resume; a refused state
 * folder shows the refusal, since nothing loads until it is fixed (task 176). */
function ListPlaceholder() {
  const computers = () => Object.values(catalog.computers);
  const localLoading = createMemo(() => desktopService.enabled()
    ? desktopService.ready("fleet") && desktopService.localCatalogDelayed()
    : catalog.computers[""]?.status === "probing");
  const waiting = () => localLoading() || !computers().length || computers().some((c) => c.status === "probing");
  const unfiltered = createMemo(() => stateFilter() === "all" && !search().trim()
    && !machineFilter().length && !projectFilter().length && !accountFilterSet().size && !folderFilter());
  const [preview, setPreview] = createSignal<string[]>([]);
  // Avoid starting a child on a warm load. The only possible consumer is
  // this placeholder, which is disposed even for the first remote row.
  createEffect(on(localLoading, (loading) => {
    setPreview([]);
    if (!loading) return;
    let active = true;
    const timer = setTimeout(() => {
      if (unfiltered()) void sessionListPreview().then((names) => {
        if (active) setPreview(names);
      });
    }, 250);
    onCleanup(() => { active = false; clearTimeout(timer); });
  }));
  const unsupported = () => computers().length > 0 && computers().every((c) => c.status === "unsupported");
  return (
    <Show when={!stateRefusal()} fallback={<StateRefusalDetail />}>
    <Show when={!(takeoverRefused() && !Object.keys(catalog.computers).length)} fallback={<TakeoverRefusalDetail />}>
    <Show when={!servicePausedEmpty()} fallback={
      <div class="empty sp-empty sp-paused">
        <Icon name="pause" size={30} />
        <p>{serviceRepairAvailable(desktopService.state()) ? tr("Background service unavailable") : tr("Sessions appear here after background work resumes.")}</p>
      </div>
    }>
    <Show when={!waiting()} fallback={
      <div aria-busy="true">
        <Show when={unfiltered() && preview().length}>
          <div class="sp-reveal-notice">{tr("Loading sessions… Preview of names on this computer")}</div>
        </Show>
        <For each={unfiltered() && preview().length ? preview() : ["", "", "", "", ""]}>
          {(name) => (
            <div class="skel-card">
              <Show when={name} fallback={<div class="skeleton" style={{ width: "55%", height: "14px" }} />}>
                <bdi class="ell sp-preview-name">{name}</bdi>
              </Show>
              <div class="skeleton" style={{ width: "80%", height: "10px" }} />
              <div class="skeleton" style={{ width: "70%", height: "11px" }} />
              <div class="skeleton" style={{ width: "35%", height: "9px" }} />
            </div>
          )}
        </For>
      </div>
    }>
      <div class="empty sp-empty">
        <Icon name="sparkles" size={30} />
        <Show when={unsupported()} fallback={<>
          <h3>{tr("No sessions yet")}</h3>
          <p>{tr("Start an agent in a project folder on this computer or on a connected machine.")}</p>
        </>}>
          <h3>{tr("No event stream")}</h3>
          <p>{tr("This computer's hgs has no event stream (Event stream ABI: watch-v1). Update hgs to see its sessions here.")}</p>
        </Show>
      </div>
    </Show>
    </Show>
    </Show>
    </Show>
  );
}

/**
 * Collapsed list (SessionPanelDock Collapsed): one toggle, a search button as
 * wide as a tile, the active and most urgent filters meeting in the middle,
 * then the same rows at their heights: bands, 84 px square tiles, child rows.
 */
function Strip(props: { onEnter: () => void; onToggle: () => void; onGitRows: (rows: string[]) => void }) {
  const list = useRows(true);
  createEffect(() => props.onGitRows(list.gitKeys()));
  onCleanup(() => props.onGitRows([]));
  // The active filter plus the first of attention, active, all that is not checked and has sessions.
  const shown = createMemo(() => {
    const urgent = (["attention", "active", "all"] as StateFilter[]).find((id) => id !== stateFilter() && (id === "all" || Number(FILTERS.find((f) => f.id === id)!.count()) > 0));
    return FILTERS.filter((f) => f.id === stateFilter() || f.id === urgent);
  });
  return (
    <div class="strip-col" onPointerEnter={props.onEnter}>
      <button class="icon-btn hd strip-toggle" data-tip={tr("Expand session list")} data-tip-pos="right" onClick={props.onToggle}><Icon name="expand-sessions" size={18} /></button>
      <button class="strip-search" data-tip={tr("Search sessions")} data-tip-pos="right" onClick={() => { setPeek(true); requestAnimationFrame(() => document.querySelector<HTMLInputElement>(".sp-panel.overlay .sp-search input")?.focus()); }}>
        <Icon name="search" size={16} />
      </button>
      <div class="strip-filters" classList={{ single: shown().length < 2 }}>
        <For each={shown()}>{(f) => (
          <button class="fchip" classList={{ on: stateFilter() === f.id, ...filterTone(f.id) }} aria-pressed={stateFilter() === f.id} data-tip={f.tipText?.() ?? `${tr(f.tip)} / ${f.count()}`} data-tip-pos="right" onClick={() => setStateFilter(f.id)}>
            <Icon name={f.icon} size={16} /><span class="tabular">{f.count()}</span>
          </button>
        )}</For>
      </div>
      <div class="strip-scroll" classList={{ "keep-scroll": stateFilter() !== "archived" }} ref={list.ref}
        onDragOver={(e) => organizeOver(e, list)} onDrop={(e) => organizeDrop(e)} onDragLeave={(e) => { if (!(e.currentTarget as Element).contains(e.relatedTarget as Node)) setDrop(undefined); }}>
        <div class="sp-rows" style={{ height: `${list.totalSize()}px`, position: "relative" }}>
          <For each={list.keys()}>{(id) => <StripRow id={id} list={list} />}</For>
          <DropIndicator />
        </div>
      </div>
      <div class="strip-count tabular">{shownSummary().shown + creationCount()}</div>
    </div>
  );
}

/** Both the strip tooltip and badge use this parent's current-state evidence. */
export const stripChildStatus = (row: Extract<Row, { type: "child" }>) =>
  childStatus(row.child, currentChildren(row.parent, !computerOffline(row.parent.computer)));

function StripRow(props: { id: string; list: RowSource }) {
  const row = () => props.list.byId(props.id);
  const top = () => props.list.startOf(props.id);
  return (
    <div class="vrow" data-key={props.id} style={{ transform: `translateY(${top()}px)`, height: `${props.list.heightOf(props.id)}px` }}>
      <Show when={row()?.type === "header" ? (row() as Extract<Row, { type: "header" }>) : undefined}>{(h) => <StripBand row={h()} list={props.list} />}</Show>
      <Show when={row()?.type === "child" ? (row() as Extract<Row, { type: "child" }>) : undefined}>
        {(c) => (
          <button class="strip-child" title={`${c().child.name}\n${stripChildStatus(c()).caption}`}
            onClick={() => { setSelectedKey(c().parent.key); setSubagentOpen(c().child.id); }}>
            <StatusBadge kind={stripChildStatus(c()).kind} caption="" iconOnly />
            <span class="ell">{c().child.name}</span>
          </button>
        )}
      </Show>
      <Show when={row()?.type === "card" ? (row() as Extract<Row, { type: "card" }>) : undefined}>{(v) => <StripTile row={v()} list={props.list} />}</Show>
      <Show when={row()?.type === "creation" ? (row() as Extract<Row, { type: "creation" }>) : undefined}>{(v) => <CreationTile card={v().creation} />}</Show>
    </div>
  );
}

/** Header band in the strip: one counter (attention > unread > working > total), name in the rest. */
function StripBand(props: { row: Extract<Row, { type: "header" }>; list: RowSource }) {
  const name = () => props.row.name;
  const counter = () => props.row.attention ? { text: `! ${props.row.attention}`, cls: "hot" } : props.row.unread ? { text: `● ${props.row.unread}`, cls: "hot" }
    : props.row.working ? { text: `● ${props.row.working}`, cls: "working" } : { text: String(props.row.total), cls: "total" };
  return (
    <button class="group-band strip-band entity" style={{ "--entity": projectColor(props.row) }} title={name()}
      draggable={POINTER_DRAG ? undefined : "true"} onDragStart={(e) => startDrag(e, { kind: "group", id: props.row.project })}
      onPointerDown={(e) => pointerOrganize(e, { kind: "group", id: props.row.project }, props.list)}
      onClick={() => setProjectCollapsed(props.row.project, !props.row.collapsed)}
      onContextMenu={(e) => openMenu(e, headerMenu(props.row.project))}>
      <span class="ell">{name()}</span>
      <span class={`gb-count ${counter().cls}`}>{counter().text}</span>
    </button>
  );
}

/** A square tile: status and provider marks, name on up to two lines, state; the frame carries the state colour. */
function StripTile(props: { row: Extract<Row, { type: "card" }>; list: RowSource }) {
  const s = () => props.row.session;
  const optionalCount = () => optionalQuestionCount(s(), computerFresh(s().computer));
  const kind = () => badgeKind(s());
  const frame = () => (emphasis(s()) === "draft" ? "draft" : kind() === "muted-attention" || kind() === "muted-unread" ? "muted" : kind() === "unread" ? "attention" : kind());
  // A tooltip: no live seconds, and it holds still under the pointer (zerus-5ryrx).
  const tip = steadyTitle(() => [`${s().name}: ${statusCaption(s(), false)}`, s().summary, `${folderOf(s())}${s().branch ? ` / ${s().branch}` : ""} on ${s().machine}`, s().git ? gitTooltip(s(), now() * 1000) : "", optionalCount() ? `${optionalCount()} optional question(s) waiting` : ""].filter(Boolean).join("\n"));
  return (
    <div class="strip-tile" classList={{ selected: selectedKey() === s().key, "context-target": visibleMenu()?.sessionKey === s().key, dragged: dragItem()?.id === s().key }} data-frame={frame()} title={tip.title()} onPointerEnter={tip.enter} onPointerLeave={tip.leave} onClick={() => selectSession(s().key)}
      draggable={POINTER_DRAG ? undefined : "true"} onDragStart={(e) => startDrag(e, { kind: "session", id: s().key })}
      onPointerDown={(e) => pointerOrganize(e, { kind: "session", id: s().key }, props.list)}
      onContextMenu={(e) => sessionContextMenu(e, s())}>
      <button type="button" class="strip-tile-open" aria-label={s().name} />
      <span class="st-block">
        <span class="st-top">
          <span class="st-status">
            <StatusBadge kind={kind()} caption="" iconOnly />
            <Show when={visibleUnreadReply(s(), computerConnected(s().computer)) && (s().status === "working" || s().status === "attention" || s().draft)}><i class="st-unread" classList={{ muted: !!s().muted }} /></Show>
          </span>
          <Show when={s().muted}><Icon name="mute" size={14} class="st-mute" /></Show>
          <FavoriteMark session={s()} />
          <AdvisorMark session={s()} onOpen={openAdvisorSession} />
          <span class="st-provider">
            <AgentBadge agent={s().agent} narrow />
            <Show when={optionalCount()}><i class="st-question" classList={{ muted: !!s().muted }}>?</i></Show>
          </span>
        </span>
        <span class="st-name">{sessionTitle(s())}</span>
        <span class="st-state" data-tone={kind()}>{stripCaption(s())}</span>
      </span>
    </div>
  );
}


