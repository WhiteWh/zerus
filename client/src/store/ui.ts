import { stableBlocks, countRow } from "./countBlocks";
import { batch, mapArray, createEffect, createMemo, createSignal, untrack } from "solid-js";
import { createStore } from "solid-js/store";
import { catalog, computerConnected, orderedRows, sectionDensity } from "./catalog";
import { documentVisibility } from "./visibility";
import { countedAttention, filterActive, filterAttention, isActive, isWorking, needsAttention } from "./attention";
import { settings, settingsReady, setSetting, num } from "./settings";
import { createRowDensity, ROW_DENSITY_KEY } from "./rowDensity";
import { collapseTeams } from "./collapsed-teams";
import type { Profile } from "../types";
import type { Session, Status } from "../ui/sessions/types";
import type { FolderScope } from "../ui/sessions/scope-filters";
import { trNoop } from "../i18n";
import { archiveReveal, forgetListReveal } from "./listReveal";
export { isActive, needsAttention };

// Interface state of the first screen: page, selection, filters, list layout,
// menus and toasts. Data lives in store/catalog.ts and store/activity.ts.

export type MenuEntry =
  /** `note` is a visible line under the item (why it is closed); `hint` only its hover title. */
  | { label: string; icon?: string; agent?: string; kbd?: string; danger?: boolean; disabled?: boolean; hint?: string; note?: string; checked?: boolean | "mixed"; action?: () => void }
  | { separator: true }
  | { heading: string };

export type Page = "dashboard" | "sessions" | "projects" | "machines" | "accounts" | "analytics" | "settings" | "waiting" | "newteam" | "catalog" | "designer" | "modelservers" | "brokers";
export type StateFilter = "all" | "attention" | "active" | "paused" | "archived";
/** The Zerus mark's motion; the owner chose the two-turn spin-up (2026-10-27). */
export type LogoMotion = "spin";

// A unit test in the node environment has no location: no query then.
const params = new URLSearchParams(typeof location === "undefined" ? "" : location.search);

const PAGES: Page[] = ["dashboard", "sessions", "projects", "machines", "accounts", "analytics", "settings", "waiting"];
// `?page=settings` opens a screen (headless screenshots), as in the mockup.
export const [page, setPage] = createSignal<Page>(PAGES.find((p) => p === params.get("page")) ?? "sessions");
// An Accounts shortcut applies to just this visit, even if a lazy import is
// still loading when the user leaves. Ordinary visits restore the standalone report.
export type UsageProfile = Pick<Profile, "id" | "provider" | "label" | "machine"> & { host?: string };
const [analyticsProfile, setAnalyticsProfile] = createSignal<UsageProfile>();
export { analyticsProfile };
export function showProfileUsage({ id, provider, label, machine, host }: UsageProfile) {
  batch(() => {
    setAnalyticsProfile({ id, provider, label, machine, host });
    setPage("analytics");
  });
}
createEffect(() => { if (page() !== "analytics") setAnalyticsProfile(undefined); });
const [selectedKey, setSelectedKeyRaw] = createSignal<string | undefined>();
export { selectedKey };
/** WhiteWh fork: the project whose panel the detail area shows while no session is selected. */
const [selectedProject, setSelectedProjectRaw] = createSignal<string | undefined>();
export { selectedProject };
/** Selects a project (its panel) in place of the selected session. */
export function selectProject(project: string | undefined) {
  batch(() => {
    if (project !== undefined) setSelectedKey(undefined);
    setSelectedProjectRaw(project);
  });
}
/** Task View belongs to an explicit task navigation, not the next session. */
export function setSelectedKey(value?: string | ((previous: string | undefined) => string | undefined)) {
  return batch(() => {
    const previous = untrack(selectedKey);
    const next = setSelectedKeyRaw((current) => typeof value === "function" ? value(current) : value);
    if (next !== undefined) setSelectedProjectRaw(undefined);
    if (next !== previous) forgetListReveal();
    if (next !== previous && untrack(detailTab) === "taskview") setDetailTab("activity");
    if (previous && next !== previous && untrack(detailTab) === "terminal" &&
        untrack(() => catalog.rows[previous]?.discovered && !(next && catalog.rows[next]?.discovered))) setDetailTab("activity");
    return next;
  });
}
export const [stateFilter, setStateFilterRaw] = createSignal<StateFilter>("all");
/** Qt clears an exact-folder scope when All sessions is chosen. */
export function setStateFilter(filter: StateFilter) { if (filter === "all") setFolderFilter(undefined); return setStateFilterRaw(filter); }
export const [machineFilter, setMachineFilter] = createSignal<string[]>([]);
export const [projectFilter, setProjectFilter] = createSignal<string[]>([]);
/** Machine-local binding keys, not display account ids. */
export const [accountFilter, setAccountFilter] = createSignal<string[]>([]);
export const accountFilterSet = createMemo(() => new Set(accountFilter()));
export const [folderFilter, setFolderFilter] = createSignal<FolderScope>();
export const [multi, setMulti] = createStore<Partial<Record<string, boolean>>>({});
export const [peek, setPeek] = createSignal(false);
export type DetailTab = "activity" | "terminal" | "native" | "processes" | "taskview" | "team" | "newteam" | "workflow";
export const [detailTab, setDetailTab] = createSignal<DetailTab>("activity");
const [latestRequests, setLatestRequests] = createSignal(0);
/**
 * Enter on a session row (Qt's jumpToLatestActivity): the Activity tab at its
 * latest message. The mounted Activity takes the request, or the next to mount
 * (ui/sessions/Activity.tsx), so the list never loads the transcript itself.
 */
export function showLatestActivity() { setDetailTab("activity"); setLatestRequests((n) => n + 1); }
export { latestRequests };
let latestTaken = 0;
/** Activity's side, read in an effect: true once per request (several pending ones jump once). */
export function takeLatestRequest(): boolean {
  const n = latestRequests();
  if (n <= latestTaken) return false;
  latestTaken = n;
  return true;
}
export const [subagentOpen, setSubagentOpen] = createSignal<string | undefined>();
export const [search, setSearch] = createSignal(params.get("q") ?? "");
export const [expandedChildren, setExpandedChildren] = createStore<Record<string, boolean>>({});

/** Qt's workspace/collapsedTeams: a lead's members stay folded after a restart and on the other UI. */
const COLLAPSED_TEAMS_KEY = "workspace/collapsedTeams";
export const collapsedTeams = createMemo(() => {
  const stored = settings[COLLAPSED_TEAMS_KEY];
  return new Set(Array.isArray(stored) ? stored.filter((id): id is string => typeof id === "string") : []);
});
export const teamsCollapsed = (id: string) => collapsedTeams().has(id);
export function setTeamCollapsed(id: string, collapsed: boolean) {
  void setSetting(COLLAPSED_TEAMS_KEY, collapseTeams([...collapsedTeams()], id, collapsed));
}
const rowDensity = createRowDensity({
  sectionDensity,
  stored: () => settings[ROW_DENSITY_KEY], ready: settingsReady,
  save: (keys) => setSetting(ROW_DENSITY_KEY, keys),
  keys: (key) => (catalog.rows[key] ?? archivedRow(key))?.compactKeys,
});
export const compactRows = new Proxy<Record<string, boolean>>({}, {
  get: (_target, key) => typeof key === "string" ? rowDensity.get(key) : undefined,
});
export const setCompactRows = rowDensity.set;
export const compactSection = rowDensity.section;
export const expandCompactRows = rowDensity.expandAll;
export const hasCompactRows = rowDensity.any;
// Strip geometry (SessionCardDelegate.h SessionStrip): tile side 84, strip 98.
export const STRIP_WIDTH = 98;
export const [stripMode, setStripMode] = createSignal(params.get("strip") === "1");
/** Task 243: the title bar's sessions toggle asks the list (which owns the slide) to collapse or show again. */
const [sessionsToggleTick, setSessionsToggleTick] = createSignal(0);
export { sessionsToggleTick };
export const toggleSessionsList = () => setSessionsToggleTick((tick) => tick + 1);
/** Task 243: the skin draws one title bar (`chrome: unified`); App says so, the sessions list hides completely then. */
export const [unifiedChrome, setUnifiedChrome] = createSignal(false);
// sessionKey is a transient highlight, independent of conversation selection.
export type ProjectOptions = { length: number; at: (index: number) => MenuEntry };
type Menu = {
  x: number; y: number; items: MenuEntry[]; sessionKey?: string; projects?: ProjectOptions;
  /** A text menu owns the selection it was opened for, including keyboard Copy. */
  copySelection?: () => void;
};
// Keep the logical snapshot synchronous for guarded asynchronous menu reads.
// Only its painted layer waits for the native child to acknowledge hiding.
export const [menu, rememberMenu] = createSignal<Menu | undefined>();
export const [visibleMenu, publishMenu] = createSignal<Menu | undefined>();
let menuBarrier: ((scope: string, opening: boolean) => Promise<void> | undefined) | undefined;
let menuRevision = 0;
let menuPreparationTimer: ReturnType<typeof setTimeout> | undefined;
export const MENU_PREPARATION_MS = 180;
/** A native child must acknowledge hiding before an app menu can cover it. */
export function bindMenuBarrier(barrier: typeof menuBarrier) { menuBarrier = barrier; }
export const nativeOverlayBarrier = (scope: string, opening: boolean) => menuBarrier?.(scope, opening);
/** Open after preparation or its budget, retaining the native hide barrier.
 * The returned updater accepts partial replies only for this exact opening. */
export function setMenu(value: Menu | undefined, ready?: Promise<MenuEntry[]>) {
  clearTimeout(menuPreparationTimer);
  menuPreparationTimer = undefined;
  const revision = ++menuRevision;
  rememberMenu(value);
  const wait = nativeOverlayBarrier("menu", !!value);
  if (!value) { publishMenu(undefined); return; }
  let current = value, shown = false;
  // Late reads belong to this opening, even after the preparation budget.
  const update = (items: MenuEntry[]) => {
    if (revision !== menuRevision) return;
    current = { ...current, items };
    rememberMenu(current);
    if (shown) publishMenu(current);
  };
  const show = () => {
    if (revision !== menuRevision) return;
    shown = true;
    publishMenu(current);
  };
  if (!wait && !ready) { show(); return update; }
  // Bound only data preparation. Native-child hiding still requires its
  // actual acknowledgement before any menu can be painted over the child.
  if (ready) publishMenu(undefined);
  const preparation = ready && new Promise<void>((resolve) => {
    const timer = setTimeout(resolve, MENU_PREPARATION_MS);
    menuPreparationTimer = timer;
    void ready.then(update).catch(() => {}).finally(() => {
      clearTimeout(timer);
      if (menuPreparationTimer === timer) menuPreparationTimer = undefined;
      resolve();
    });
  });
  void Promise.all([wait, preparation]).then(show).catch(() => {});
  return update;
}
export const [contentScale, setContentScale] = createSignal(1);
/** A row the session list scrolls to once it lists it (Qt's `revealRow`); a new selection drops it. */
export const [revealing, setRevealing] = createSignal<string | undefined>();
export const revealRow = (id: string) => setRevealing(id);
export const logoMotion = (): LogoMotion => "spin";

/**
 * Seconds since the Unix epoch, ticking once a second: only Working clocks read
 * it. The clock stops while the window is hidden or minimised, as Qt stops its
 * elapsed timer in hideEvent, and catches up when the window shows again.
 */
export const [now, setNow] = createSignal(Date.now() / 1000);
let clock: ReturnType<typeof setInterval> | undefined;
const tick = () => setNow(Date.now() / 1000);
const syncClock = () => {
  if (documentVisibility.hidden()) { clearInterval(clock); clock = undefined; }
  else if (clock === undefined) { tick(); clock = setInterval(tick, 1000); }
};
syncClock();
documentVisibility.onChange(syncClock);

// Qt's docked splitter and Next's former localStorage choice now share Settings.
const [dragSessionsWidth, setDragSessionsWidth] = createSignal<number>();
export const sessionsWidth = () => dragSessionsWidth() ?? num("workspace/sessionsWidth");
export const setSessionsWidth = setDragSessionsWidth;
export function commitSessionsWidth() {
  const width = dragSessionsWidth();
  setDragSessionsWidth(undefined);
  if (width !== undefined) void setSetting("workspace/sessionsWidth", width);
}

/** Toasts go to the window's one notice bus (store/notices.ts). */
export { toast } from "./notices";

let archivedRow: (key: string) => Session | undefined = () => undefined;
let searchRow: (key: string) => Session | undefined = () => undefined;
/** The search keeps at most its one selected archived row, independently of archive pages. */
export function bindSearchRow(lookup: (key: string) => Session | undefined) { searchRow = lookup; }
/** Hands the selection the loaded archived rows (store/archive.ts), which this module cannot import: archive.ts reads the filters here. */
export function bindArchivedRows(lookup: (key: string) => Session | undefined) { archivedRow = lookup; }

export const selected = createMemo<Session | undefined>(() => {
  const key = selectedKey();
  return key ? catalog.rows[key] ?? archivedRow(key) ?? searchRow(key)
    ?? (archiveReveal()?.session.key === key ? archiveReveal()!.session : undefined) : undefined;
});

/**
 * A state filter's membership (zerus-sa9qn.18). A quiet supervised child's unread
 * reply, retry or limit waits for its parent, so Needs attention and Active
 * neither count nor list it, while its Review later mark, or a child's request
 * only the person can answer, is both (filterAttention). The list and the tab
 * counts read it through listedByFilter.
 */
export function matchesFilter(s: Session, f: StateFilter): boolean {
  switch (f) {
    case "all": return true;
    // Keep last-known membership during a connected refresh. Action
    // eligibility still reads catalog freshness where the action runs.
    case "attention": return filterAttention(s, computerConnected(s.computer));
    case "active": return filterActive(s, computerConnected(s.computer));
    case "paused": return s.status === "paused";
    case "archived": return s.state === "archived";
  }
}

/**
 * The selected row whose reply was just read (Qt's m_readSelectionKey): it
 * stays listed under Needs attention and Active until another row is selected,
 * so reading it never replaces the open conversation. session.ts clears it on
 * every selection change.
 */
export const [readSelectionKey, setReadSelectionKey] = createSignal<string | undefined>();

// A submitted draft can leave the hub before the session's first working
// status arrives. This is list membership only, never work or attention.
export const [activeSend, setActiveSend] = createSignal<{ row: Session; run?: string; conversation?: string; session?: string }>();

/** The state filter with the open row kept after its read (SessionsWindowRows.cpp:272-275). */
export function listedByFilter(s: Session, f: StateFilter): boolean {
  if (matchesFilter(s, f)) return true;
  // The draft change wakes its own block. Only that block needs to subscribe
  // to release, otherwise every send invalidates the entire catalog.
  const sent = f === "active" && untrack(activeSend);
  if (sent && sent.row.key === s.key && activeSend() === sent) return true;
  return (f === "attention" || f === "active") && s.state !== "archived" && s.key === readSelectionKey() && s.key === selectedKey();
}

export const orderedRowBlocks = createMemo<Session[][]>(old => stableBlocks(orderedRows(), old), []);
const countParts = createMemo(mapArray(orderedRowBlocks, rows => createMemo(() => {
  let all = 0, active = 0, attention = 0, working = 0, paused = 0;
  for (const row of rows) {
    const s = countRow(row);
    all++;
    const connected = computerConnected(s.computer);
    const workingNow = isWorking(s, connected);
    if (isActive(s, connected)) active++;
    if (countedAttention(s, connected)) attention++;
    if (workingNow) working++;
    if (s.status === "paused") paused++;
  }
  return { all, active, attention, working, paused };
})));
export const counts = createMemo(() => {
  const total = { all: 0, active: 0, attention: 0, working: 0, paused: 0 };
  for (const part of countParts()) {
    const values = part();
    total.all += values.all;
    total.active += values.active;
    total.attention += values.attention;
    total.working += values.working;
    total.paused += values.paused;
  }
  return total;
});

export const STATUS_LABEL: Record<Status, string> = {
  attention: trNoop("Needs attention"),
  working: "Working",
  background: "Background",
  scheduled: "Scheduled",
  ready: "Ready",
  error: "Error",
  offline: "Offline",
  paused: "Paused",
  waiting: trNoop("Waiting for result"),
  starting: "Starting",
  ended: "Archived",
};
