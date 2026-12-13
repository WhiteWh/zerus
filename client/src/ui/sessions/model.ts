import { countBlocks } from "../../store/countBlocks";
import { groupRows, type Row } from "./group-rows";
export { groupRows, withContainers, endedParent, type Row, type ListInput, type Container } from "./group-rows";
import { createMemo, createSignal } from "solid-js";
import { archive, archiveRows, fleetComputers } from "../../store/archive";
import { catalog, computerConnected, computerFresh, hasDraftKey, orderedRows } from "../../store/catalog";
import { machineCards } from "../../store/machines";
import { archiveMachineChoices, archiveProjectChoices } from "./archive-filters";
import { defaultProject, grouping, groups } from "../../store/organization";
import { teams } from "../../store/teams";
import { stateFilter, listedByFilter, type StateFilter, search,machineFilter, projectFilter, accountFilter, folderFilter, expandedChildren, compactRows, selected, selectedKey, subagentOpen, teamsCollapsed } from "../../store/ui";
import { teamCollapsed, teamExpanded } from "../../store/teamCollapse";
import { favorite } from "../../store/favorites";
import { compileScopes, scopeCounts } from "./scope-filters";
import { withCreations } from "../../store/creations";
import { countedAttention, isWorking } from "../../store/attention";
import { followedFor } from "../../store/actions";
import { flag } from "../../store/settings";
import { compactSessionRows, hideEmptyProjects } from "./session-prefs";
import { rosterFor } from "./subagents";
import { dependsOnParent } from "./parent-link";
import type { Session } from "./types";

export { rowHeight, ROW_HEIGHT, NORMAL_CARD_HEIGHT, COMPACT_CARD_HEIGHT, cardHeight } from "./list-layout";

export function sessionMatchesSearch(s: Session, q: string): boolean {
  if (!q) return true;
  const needle = q.toLowerCase();
  return s.name.toLowerCase().includes(needle) || s.title.toLowerCase().includes(needle) || s.summary.toLowerCase().includes(needle)
    || s.machine.toLowerCase().includes(needle) || (s.branch ?? "").toLowerCase().includes(needle);
}

/**
 * Each project's rows in list order: by rank, ties in arrival order (the
 * sort is stable); a row without an assignment is in `fallback`. It reads
 * only row ids and assignments, so a status upsert does not run it again.
 */
export function groupMembers(order: readonly string[], rows: Record<string, Session>,
                             assigned: Record<string, { group: string; rank: number } | undefined>, fallback: string): Map<string, Session[]> {
  const map = new Map<string, Session[]>();
  const rank = new Map<string, number>();
  for (const id of order) {
    const s = rows[id];
    if (!s) continue;
    const a = assigned[id];
    rank.set(id, a?.rank ?? Number.MAX_SAFE_INTEGER);
    const group = a?.group ?? fallback;
    const list = map.get(group);
    if (list) list.push(s);
    else map.set(group, [s]);
  }
  for (const list of map.values()) list.sort((x, y) => rank.get(x.key)! - rank.get(y.key)!);
  return map;
}

/** The window's online state of a row (Qt's `entry.online`). */
const online = (s: Session) => computerFresh(s.computer);
const projectOf = (s: Session) => (s as { group?: string }).group ?? groups[s.key]?.group ?? defaultProject();
const scopes = () => ({ machines: machineFilter(), projects: projectFilter(), accounts: accountFilter(), folder: folderFilter() });
const scoped = createMemo(() => compileScopes(scopes()));

/** The list's rows by project, from the row ids and the assignments only. */
export const membersByGroup = createMemo(() => groupMembers(catalog.order, catalog.rows, groups, defaultProject()));

/**
 * A live row of state tab `f` before the text search: the one rule the list and
 * every tab count share (zerus-sa9qn.18), so each tab lists exactly what its
 * count counts. The machine scope is part of `scoped`.
 */
export const inStateTab = (s: Session, f: StateFilter) => listedByFilter(s, f) && scoped()(s, projectOf(s));

/** Whether the filters list an owner once its collapsed project is revealed. */
export function listedSessionIgnoringCollapse(id: string): boolean {
  if (stateFilter() === "archived") return false;
  const s = catalog.rows[id];
  return !!s && listedByFilter(s, stateFilter()) && sessionMatchesSearch(s, search().trim())
    && compileScopes(scopes())(s, groups[id]?.group ?? defaultProject());
}

/**
 * Each listed row by its computer's machine UUID and durable session ID, and
 * by conversation for a parent an older hgs listed without one (spec 1.4).
 * Rebuilt with the catalog in one pass; names never match.
 */
export function parentIndex(rows: Iterable<Session>, machineOf: (computer: string) => string | undefined) {
  const bySession = new Map<string, string>(), byConversation = new Map<string, Session>();
  for (const s of rows) {
    const machine = machineOf(s.computer);
    if (!machine) continue;
    if (s.sessionId) bySession.set(`${machine}\n${s.sessionId}`, s.key);
    if (s.conversationId) byConversation.set(`${machine}\n${s.conversationId}`, s);
  }
  return (s: Session): string | undefined => {
    const p = s.parent;
    if (!p) return undefined;
    const found = p.session_id ? bySession.get(`${p.machine}\n${p.session_id}`) : undefined;
    if (found) return found;
    const old = p.conversation_id ? byConversation.get(`${p.machine}\n${p.conversation_id}`) : undefined;
    // An identified link only falls back to a parent row that lists no session ID.
    return old && (!p.session_id || !old.sessionId) ? old.key : undefined;
  };
}
/** A listed row's parent key: set only when its parent row is listed too (a child session). */
export const parentKeyOf = createMemo(() => parentIndex(orderedRows(), (computer) => machineCards[computer]?.machine_id));

/**
 * Task 467: the parent a card really nests under. A link that only launched
 * the session (hgs's `source: launch`, a plain `hgs launch` included) is only
 * "started by": the card stays top level with the hint, unless it leads a
 * sub-team of the parent's team. `parentKeyOf` keeps the full lookup for the
 * hint and for cycles.
 */
export const nestKeyOf = createMemo(() => {
  const index = parentKeyOf();
  const rows = new Map(orderedRows().map((s) => [s.key, s] as const));
  return (s: Session): string | undefined => {
    const key = index(s);
    return key && dependsOnParent(s, rows.get(key), (row) => teams.teamOf(row)) ? key : undefined;
  };
});

export const [hiddenFormerParentKey, setHiddenFormerParentKey] = createSignal<string>();

// Selecting an ordinary card changes focus only. The structural list
// needs the selection when it can reveal a child or replace its roster.
const rosterSelection = createMemo(() => {
  const key = selectedKey();
  if (!key || !catalog.rows[key]) return undefined;
  return subagentOpen() || catalog.rows[key].subagents?.length || followedFor(key).value?.subagents
    ? key : undefined;
});

// WhiteWh fork: a team can place its members across projects. Only whether
// any listed session belongs to a team changes the list's structure.
const anyTeam = createMemo(() => orderedRows().some((s) => !!teams.teamOf(s)));

/** The live list's inputs: the filters, grouping and row state the list reads. */
function listScope(byProject = false) {
  const f = stateFilter();
  const rosterKey = rosterSelection();
  const q = search().trim();
  const hosts = machineFilter();
  // Team placement can depend on the project selection. Ordinary groups
  // are independent and can be filtered after their cards have been built.
  const independent = byProject && !anyTeam() && grouping().loaded && grouping().headers.length > 1;
  const projects = independent ? [] : projectFilter();
  const matches = compileScopes({ machines: hosts, projects, accounts: accountFilter(), folder: folderFilter() });
  const visible = (s: Session) => listedByFilter(s, f) && matches(s, projectOf(s)) && sessionMatchesSearch(s, q);
  return {
    independent, grouping: grouping(), members: membersByGroup(), visible, online, projects,
    connected: (s: Session) => computerConnected(s.computer),
    expanded: (k: string) => !!expandedChildren[k], compact: (k: string) => !!compactRows[k], filter: f, hosts, query: q,
    accounts: accountFilter(), folder: folderFilter(),
    // Qt hides empty projects always while filtering, and otherwise per the
    // owner's "Hide projects without active sessions" (SessionsWindowRows.cpp:559).
    // Independent projects take the project filter after their rows are built.
    filtering: f !== "all" || hosts.length > 0 || q !== "" || projects.length > 0
      || accountFilter().length > 0 || folderFilter() !== undefined,
    hideEmpty: hideEmptyProjects(),
    includeCompleted: flag("workspace/showCompletedSubagents"),
    selected: rosterKey ? { key: rosterKey, subagent: subagentOpen(), conversation: selected()?.conversationId } : undefined,
    roster: (s: Session) => s.key === rosterKey ? rosterFor(s, followedFor(s.key).value) : s.subagents ?? [],
    childDraft: (s: Session, child: { id: string }) => hasDraftKey(`${s.computer}\n${s.name}\n${s.conversationId ?? ""}\n${child.id}`),
    teamOf: (s: Session) => teams.teamOf(s),
    teamFolded: (id: string) => teamsCollapsed(id),
    parentKey: parentKeyOf(), nestKey: nestKeyOf(), projectOf: (key: string) => groups[key]?.group, teamCollapsed, teamExpanded, favorite,
    containers: true, hiddenFormerParentKey: hiddenFormerParentKey(), machineOf: (s: Session) => machineCards[s.computer]?.machine_id,
  };
}

// Own one computation per project so changing selection can reuse the
// ordered cards, including their parent chains and child rows.
const sections = createMemo(() => {
  if (stateFilter() === "archived") return undefined;
  const scope = listScope(true);
  const input = { ...scope, headerCounts: countBlocks };
  if (!scope.independent) return { scope, single: createMemo(() => groupRows(input)) };
  const groups = scope.grouping.headers.map(header => {
    const rows = createMemo(() => groupRows({ ...input, grouping: { ...scope.grouping, headers: [header] }, forceHeader: true }));
    const summary = createMemo(() => countBlocks(rows(), part => summarize(part, online)));
    return { id: header.id, rows, summary };
  });
  // A filter switch leaves the projects intact. Reuse one complete ordering
  // until a section changes, even if the change arrives while filtered.
  const all = createMemo(() => combinedRows(groups.map(group => group.rows())));
  return { scope, groups, all };
});

function combinedRows(parts: Row[][]) {
  let joined: Row[] | undefined;
  return { parts, rows() {
    if (!joined) {
      joined = [];
      for (const part of parts) for (const row of part) joined.push(row);
    }
    return joined;
  } };
}

const visibleList = createMemo(() => {
  const model = sections();
  if (!model) return { rows: archiveRows() };
  if (model.single) return { rows: withCreations(model.single(), model.scope) };
  const projects = projectFilter();
  const wanted = new Set(projects);
  const groups = wanted.size ? model.groups.filter(group => wanted.has(group.id)) : model.groups;
  const combined = wanted.size ? combinedRows(groups.map(group => group.rows())) : model.all();
  const out = combined.rows();
  const rows = withCreations(out, { ...model.scope, projects });
  // An adopted creation can temporarily add a card outside the filters.
  return rows === out ? { rows, groups, parts: combined.parts } : { rows };
});
export const listRows = createMemo(() => visibleList().rows);

/** Preserve project boundaries for layout. Archives, team placement and
 * temporary creation rows can have their own order, so use their exact list. */
export function listParts(rows: Row[]): Row[][] {
  const view = visibleList();
  return view.rows === rows && view.parts ? view.parts : [rows];
}

/**
 * The live list's rows with every project and parent team open: the logical
 * order that attention navigation searches, including the sessions a
 * collapsed project or team hides, each child still under its parent
 * (window-commands.ts). Computed on demand, never kept.
 */
export function rowsAllOpen(): Row[] {
  if (stateFilter() === "archived") return [];
  const scope = listScope();
  const grouping = { ...scope.grouping, headers: scope.grouping.headers.map((header) => ({ ...header, collapsed: false })) };
  return groupRows({ ...scope, grouping, teamCollapsed: () => false, teamFolded: () => false });
}

/** The list footer's counts of the cards shown (SessionsWindowRows.cpp:468-474). */
export function summarize(rows: readonly Row[], up: (s: Session) => boolean) {
  let shown = 0, working = 0, attention = 0;
  for (const r of rows) {
    if (r.type !== "card") continue;
    shown++;
    const s = r.session;
    if (isWorking(s, up(s))) working++;
    if (countedAttention(s, up(s))) attention++;
  }
  return { shown, working, attention };
}

const summaryParts = createMemo(() => {
  const { rows, groups } = visibleList();
  if (!groups) return countBlocks(rows, part => summarize(part, online));
  return createMemo(() => {
    const total = { shown: 0, working: 0, attention: 0 };
    for (const group of groups) {
      const part = group.summary()();
      total.shown += part.shown;
      total.working += part.working;
      total.attention += part.attention;
    }
    return total;
  });
});
export const shownSummary = createMemo(() => summaryParts()());

// A project filter selects existing totals. Its own picker still counts every
// project, while the two other pickers follow the project selection.
const otherScopes = createMemo(() => ({
  machines: machineFilter(), projects: [], accounts: accountFilter(), folder: folderFilter(),
}));
const matchesOtherScopes = createMemo(() => compileScopes(otherScopes()));
function tabCounts(rows: readonly Session[]) {
  let all = 0, active = 0, attention = 0, working = 0, paused = 0;
  const inScope = matchesOtherScopes();
  for (const s of rows) {
    if (!inScope(s, "")) continue;
    all++;
    if (listedByFilter(s, "active")) active++;
    if (listedByFilter(s, "attention")) attention++;
    if (isWorking(s, online(s))) working++;
    if (listedByFilter(s, "paused")) paused++;
  }
  return { all, active, attention, working, paused };
}

const perProject = createMemo(() => Array.from(membersByGroup(), ([id, rows]) => ({
  id,
  tabs: countBlocks(rows, tabCounts),
  choices: createMemo(() => scopeCounts(rows, () => id, otherScopes(), s => listedByFilter(s, stateFilter()))),
})));
const selectedProjects = createMemo(() => new Set(projectFilter()));

export const filterCounts = createMemo(() => {
  const wanted = selectedProjects();
  const total = { all: 0, active: 0, attention: 0, working: 0, paused: 0 };
  for (const group of perProject()) {
    if (wanted.size && !wanted.has(group.id)) continue;
    const part = group.tabs();
    total.all += part.all;
    total.active += part.active;
    total.attention += part.attention;
    total.working += part.working;
    total.paused += part.paused;
  }
  return total;
});

export const pickerCounts = createMemo(() => {
  if (stateFilter() === "archived") {
    return scopeCounts(archive.rows(), projectOf, scopes(), s => archive.includes((s as { archivedAt?: number }).archivedAt ?? 0));
  }
  const wanted = selectedProjects();
  const machine = new Map<string, number>(), project = new Map<string, number>(), account = new Map<string, number>();
  for (const group of perProject()) {
    const part = group.choices();
    const count = part.project.get(group.id);
    if (count) project.set(group.id, count);
    if (wanted.size && !wanted.has(group.id)) continue;
    for (const [key, value] of part.machine) machine.set(key, (machine.get(key) ?? 0) + value);
    for (const [key, value] of part.account) account.set(key, (account.get(key) ?? 0) + value);
  }
  return { machine, project, account };
});

/** Machines with their session counts, in first-seen order (the machine filter's choices). */
export const machineChoices = createMemo(() => {
  return archiveMachineChoices(fleetComputers(catalog.computers, orderedRows(), machineCards), pickerCounts().machine);
});

/** Projects with members and their member counts, in the organization's order (the project filter's choices, by id). */
export const projectChoices = createMemo(() => {
  const g = grouping();
  return archiveProjectChoices(g, pickerCounts().project, projectFilter());
});


