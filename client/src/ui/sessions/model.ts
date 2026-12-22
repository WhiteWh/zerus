import { terminalHidden, terminalVisibility } from "../../store/discovered";
import { countBlocks, countRow, stableBlocks } from "../../store/countBlocks";
import { appendFlatCards, addHeader, projectHeader, groupRows, type Row, type ListInput } from "./group-rows";
export { groupRows, withContainers, endedParent, type Row, type ListInput, type Container } from "./group-rows";
import { mapArray, createMemo, createSignal, untrack } from "solid-js";
import { archive, archiveRows, fleet } from "../../store/archive";
import { catalog, computerConnected, computerFresh, hasDraftKey, lookupParent, orderedRows } from "../../store/catalog";
import { machineCards } from "../../store/machines";
import { archiveMachineChoices, archiveProjectChoices } from "./archive-filters";
import { createMembershipReader, defaultProject, grouping, groups } from "../../store/organization";
import { teams } from "../../store/teams";
import { stateFilter, listedByFilter, orderedRowBlocks, type StateFilter, search,machineFilter, projectFilter, accountFilter, folderFilter, expandedChildren, compactRows, compactSection, selected, selectedKey, subagentOpen, teamsCollapsed } from "../../store/ui";
import { teamCollapsed, teamExpanded } from "../../store/teamCollapse";
import { favorite } from "../../store/favorites";
import { compileScopes, scopeCounts } from "./scope-filters";
import { launchPlacement, withCreations } from "../../store/creations";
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
                             assigned: Record<string, { group: string; rank: number } | undefined>, fallback: string,
                             reuse?: { previous: Map<string, Session[]>; affected: Set<string> }): Map<string, Session[]> {
  const map = new Map<string, Session[]>();
  const lastRank = new Map<string, number>();
  const unsorted = new Set<string>();
  const rank = (key: string) => assigned[key]?.rank ?? Number.MAX_SAFE_INTEGER;
  for (const id of order) {
    const a = assigned[id];
    const group = a?.group ?? fallback;
    // Preserve first-seen project order, including a move of the first
    // arrival. Unaffected groups need no proxy lookups or rank comparisons.
    if (reuse && !reuse.affected.has(group)) {
      if (!map.has(group) && reuse.previous.has(group)) map.set(group, reuse.previous.get(group)!);
      continue;
    }
    const s = rows[id];
    if (!s || terminalHidden(s)) continue;
    const value = a?.rank ?? Number.MAX_SAFE_INTEGER;
    if (value < (lastRank.get(group) ?? -Infinity)) unsorted.add(group);
    lastRank.set(group, value);
    const list = map.get(group);
    if (list) list.push(s);
    else map.set(group, [s]);
  }
  for (const group of unsorted) map.get(group)!.sort((x, y) => rank(x.key) - rank(y.key));
  return map;
}

/** The window's online state of a row (Qt's `entry.online`). */
const online = (s: Session) => computerFresh(s.computer);
function listedProject(key: string) {
  const target = launchPlacement();
  return target?.key === key ? target.group : groups[key]?.group;
}
const projectOf = (s: Session) => (s as { group?: string }).group ?? listedProject(s.key) ?? defaultProject();
const scopes = () => ({ machines: machineFilter(), projects: projectFilter(), accounts: accountFilter(), folder: folderFilter() });
const scoped = createMemo(() => compileScopes(scopes()));

/** The list's rows by project, from the row ids and the assignments only. */
const readMembership = createMembershipReader();
let lastVisibility = 0;
export const membersByGroup = createMemo<Map<string, Session[]>>(previous => {
  const membership = readMembership();
  const { order, fallback, assigned } = membership;
  const reset = terminalVisibility() !== lastVisibility;
  lastVisibility = terminalVisibility();
  const from = reset ? 0 : membership.from, affected = reset ? undefined : membership.affected;
  return untrack(() => {
    const page = groupMembers(from ? order.slice(from) : order, catalog.rows, assigned, fallback,
      affected ? { previous, affected } : undefined);
    if (!from) {
      // Moves, removals and coalesced pages still use the canonical sort.
      // Keep computations for every project with the same ordered proxies.
      for (const [id, rows] of page) {
        const old = previous.get(id);
        if (old !== rows && old?.length === rows.length && rows.every((row, i) => row === old[i])) page.set(id, old);
      }
      return page;
    }
    const result = new Map(previous);
    const rank = (s: Session) => assigned[s.key]?.rank ?? Number.MAX_SAFE_INTEGER;
    for (const [id, added] of page) {
      const old = previous.get(id);
      if (!old) result.set(id, added);
      else {
        const joined = old.concat(added);
        if (rank(old[old.length - 1]) > rank(added[0])) joined.sort((a, b) => rank(a) - rank(b));
        result.set(id, joined);
      }
    }
    return result;
  });
}, new Map());

// Keep the live row in the placeholder's slot for the first reveal. Only
// the two displayed projects change. Native assignments, incremental rank
// tracking and actions on project members still use the real membership.
const listedMembers = createMemo(() => {
  const members = membersByGroup();
  const target = launchPlacement();
  if (!target) return members;
  const fallback = defaultProject();
  const source = members.get(fallback);
  const session = catalog.rows[target.key];
  if (!source || !session || !source.includes(session)) return members;
  const result = new Map(members);
  if (source.length === 1) result.delete(fallback);
  else result.set(fallback, source.filter(row => row !== session));
  result.set(target.group, [...(members.get(target.group) ?? []), session]);
  return result;
});

// Key Solid's owned computations by stable project membership. mapArray
// disposes subscriptions as soon as a project disappears or changes.
type ProjectBlock = { id: string; rows: Session[] };
type ProjectRows = { rows: Session[]; blocks: ProjectBlock[] };
const projectRows = createMemo<Map<string, ProjectRows>>(previous => {
  const next = new Map<string, ProjectRows>();
  for (const [id, rows] of listedMembers()) {
    const old = previous.get(id);
    if (old?.rows === rows) next.set(id, old);
    else {
      const slices = stableBlocks(rows, old?.blocks.map(b => b.rows) ?? [], 16, 256);
      const blocks = slices.map((part, i) => old?.blocks[i]?.rows === part ? old.blocks[i] : { id, rows: part });
      next.set(id, { rows, blocks });
    }
  }
  return next;
}, new Map());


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
    && compileScopes(scopes())(s, listedProject(id) ?? defaultProject());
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
const otherScopes = createMemo(() => ({
  machines: machineFilter(), projects: [], accounts: accountFilter(), folder: folderFilter(),
}));
const matchesOtherScopes = createMemo(() => compileScopes(otherScopes()));

// Header and footer include different attention signals. Tabs also have
// their own machine/account/folder scope. Read the row once, retaining
// the three rules and the distinction between connected and fresh.
function measureSessions(rows: readonly Session[]) {
  const header = { attention: 0, unread: 0, working: 0 };
  const inScope = matchesOtherScopes();
  let parents = 0, rosters = 0, shownAttention = 0;
  let all = 0, active = 0, attention = 0, working = 0, paused = 0;
  for (const row of rows) {
    const s = countRow(row), up = online(s);
    addHeader(header, s, up, computerConnected(s.computer));
    if (s.parent) parents++;
    // countRow tracks top-level changes. Also track the array length
    // when reconcile updates an existing roster in place.
    if (s.subagents && row.subagents?.length) rosters++;
    if (countedAttention(s, up)) shownAttention++;
    if (!inScope(s, "")) continue;
    all++;
    if (listedByFilter(s, "active")) active++;
    if (listedByFilter(s, "attention")) attention++;
    if (isWorking(s, up)) working++;
    if (listedByFilter(s, "paused")) paused++;
  }
  return { parents, rosters, shownAttention, shown: rows.length, unread: header.unread,
    headerAttention: header.attention, headerWorking: header.working, all, active, attention, working, paused };
}

// A growing tail belongs to its own project. Keep the project's owner
// and completed blocks, even when every project gains a row on one tick.
function projectView(id: string) {
  const inputs = createMemo(() => projectRows().get(id)?.blocks ?? []);
  const blocks = createMemo(mapArray(inputs, ({ rows }) => ({
    totals: countBlocks(rows, measureSessions), choices: choiceBlocks(id, rows),
  })));
  const totals = createMemo(() => {
    const parts = blocks();
    if (parts.length === 1) return parts[0].totals();
    const total = measureSessions([]);
    const fields = Object.keys(total) as (keyof typeof total)[];
    for (const part of parts) {
      const values = part.totals();
      for (const key of fields) total[key] += values[key];
    }
    return total;
  });
  const choices = createMemo(() => blocks().flatMap(block => block.choices));
  return { id, inputs, choices, totals, parents: createMemo(() => totals().parents > 0),
    flat: createMemo(() => !totals().parents && !totals().rosters) };
}
const projectIds = createMemo(() => Array.from(projectRows().keys()), undefined, {
  equals: (a, b) => a.length === b.length && a.every((id, i) => id === b[i]),
});
const perProject = createMemo(mapArray(projectIds, projectView));
const relations = createMemo(() => new Map(perProject().map(view => [view.id, view])));
export const hasParents = createMemo(() => perProject().some(group => group.parents()));
/** A listed row's parent key: set only when its parent row is listed too (a child session). */
export const parentKeyOf = createMemo(() => lookupParent(hasParents(), computer => machineCards[computer]?.machine_id));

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
  const row = key && catalog.rows[key];
  if (!row) return undefined;
  // An empty inspection map is common. Keep it out of the structural
  // list unless it can override a nonempty catalog roster.
  return subagentOpen() || row.subagents?.length || rosterFor(row, followedFor(key).value).length
    ? key : undefined;
});

// WhiteWh fork: a team can place its members across projects. Only whether
// any listed session belongs to a team changes the list's structure.
const anyTeam = createMemo(() => orderedRows().some((s) => !!teams.teamOf(s)));

// A draft, a pending send and a running turn can all describe the same
// visible card. Keep structural layout subscribed to membership alone.
// Card contents and counters still read the live session proxies.
function visibleBlock(rows: Session[], visible: (s: Session) => boolean) {
  return createMemo(() => rows.filter(visible), undefined, {
    equals: (a, b) => a.length === b.length && a.every((row, i) => row === b[i]),
  });
}

// A shared list or a parent tree must keep hidden members for grouping.
// Resolve its visibility in bounded blocks before traversing the tree.
function blockVisibility(blocks: () => Session[][], visible: (s: Session) => boolean) {
  const parts = createMemo(mapArray(blocks, rows => visibleBlock(rows, visible)));
  const shown = createMemo(() => new Set(parts().flatMap(part => part())));
  return (s: Session) => shown().has(s);
}

/** The live list's inputs: the filters, grouping and row state the list reads. */
function listScope(byProject = false) {
  const f = stateFilter();
  const rosterKey = rosterSelection();
  const q = search().trim();
  const hosts = machineFilter();
  // Team placement can depend on the project selection. Ordinary groups
  // are independent and can be filtered after their cards have been built.
  // WhiteWh fork: an empty project shows its header only through the whole
  // list, so "Hide projects without active sessions" off keeps that path.
  const independent = byProject && !anyTeam() && grouping().loaded && grouping().headers.length > 1 && hideEmptyProjects();
  const projects = independent ? [] : projectFilter();
  const matches = compileScopes({ machines: hosts, projects, accounts: accountFilter(), folder: folderFilter() });
  const matchesRow = (s: Session) => listedByFilter(s, f) && matches(s, projects.length ? projectOf(s) : "") && sessionMatchesSearch(s, q);
  const visible = byProject && !independent && f === "active" ? blockVisibility(orderedRowBlocks, matchesRow) : matchesRow;
  return {
    independent, grouping: grouping(), members: independent ? new Map<string, Session[]>() : membersByGroup(), visible, online, projects,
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
    parentKey: independent ? undefined : parentKeyOf(), nestKey: independent ? undefined : nestKeyOf(), projectOf: (key: string) => groups[key]?.group, teamCollapsed, teamExpanded, favorite,
    containers: true, hiddenFormerParentKey: hiddenFormerParentKey(), machineOf: (s: Session) => machineCards[s.computer]?.machine_id,
  };
}

// Compact height is independent of membership, tree order and counters.
// Keep its measured blocks small even for a single very large project.
function listSection(build: () => Row[]) {
  const rows = createMemo(build);
  const blocks = createMemo(() => {
    const all = rows(), parts = [];
    for (let start = 0; start < all.length; start += 256) {
      const part = all.length <= 256 ? all : all.slice(start, start + 256);
      parts.push(createMemo(() => {
        const compact = compactSection();
        let changed: Row[] | undefined;
        for (let i = 0; i < part.length; i++) {
          const row = part[i];
          if (row.type === "card" && compact(row.id)) {
            changed ??= part.slice();
            changed[i] = { ...row, compactRow: true };
          }
        }
        return changed ?? part;
      }));
    }
    return parts;
  });
  const summary = createMemo(() => countBlocks(rows(), part => summarize(part, online)));
  return { parts: () => blocks().map(part => part()), summary };
}

type ProjectInput = ListInput & ReturnType<typeof listScope>;
function showAll(input: ProjectInput) {
  return input.filter === "all" && !input.query && !input.hosts.length && !input.accounts.length
    && !input.folder && !input.grouping.headers[0].collapsed;
}

// Flat projects have no cross-block parent or team placement. Apply the
// normal visibility, collapse and favorite rules to each stable block.
// Combine the per-block headers into the one project header. Even a block
// with no visible cards still contributes to its counters.
function flatSection(view: ReturnType<typeof projectView>, input: ProjectInput,
                     tree?: { length: number; parts: () => Row[][] }) {
  const { inputs: blocks, totals } = view;
  const header = input.grouping.headers[0];
  const counts = () => {
    const c = totals();
    return { attention: c.headerAttention, unread: c.unread, working: c.headerWorking };
  };
  if (showAll(input)) {
    // All members are shown. The same totals cover the footer and
    // header. A height preference only changes this block's layout.
    const tail = tree ? () => blocks().slice(tree.length) : blocks;
    const cards = createMemo(mapArray(tail, ({ rows }) => createMemo(() => {
      const out: Row[] = [];
      appendFlatCards(out, rows, { compact: compactSection() }, false);
      return out;
    })));
    const heading = createMemo(() => [projectHeader(header, blocks().reduce((n, b) => n + b.rows.length, 0), counts)]);
    const summary = createMemo(() => {
      const c = totals();
      return { shown: c.shown, attention: c.shownAttention, working: c.headerWorking };
    });
    return { parts: () => [heading(), ...(tree?.parts() ?? []), ...cards().map(part => part())], summary: () => summary };
  }
  const parts = createMemo(mapArray(blocks, ({ rows }) => {
    const listed = visibleBlock(rows, input.visible);
    const section = listSection(() => {
      const out: Row[] = [];
      appendFlatCards(out, listed(), input, header.collapsed);
      return out;
    });
    return { listed, section };
  }));
  const heading = createMemo(() => {
    const total = parts().reduce((n, part) => n + part.listed().length, 0);
    return total ? [projectHeader(header, total, counts)] : [];
  });
  const summary = createMemo(() => {
    const total = { shown: 0, working: 0, attention: 0 };
    for (const part of parts()) {
      const c = part.section.summary()();
      total.shown += c.shown;
      total.working += c.working;
      total.attention += c.attention;
    }
    return total;
  });
  return { parts: () => [heading(), ...parts().flatMap(part => part.section.parts())], summary: () => summary };
}

// Only separate a trailing run of ordinary cards when we can prove that
// every edge lies in the preceding blocks. Missing or external parents,
// collapsed teams and deeper trees retain the full placement algorithm
// (including its depth limit, cycle ordering and synthetic containers).
function treePrefix(blocks: ProjectBlock[], targets: Map<string, string>, children: number) {
  if (blocks.length < 2 || !children || children !== targets.size) return;
  const pending = new Set(targets.keys());
  for (const key of targets.values()) {
    if (targets.has(key) || teamCollapsed(key)) return;
    pending.add(key);
  }
  // Row keys are immutable for this membership. Reuse depends on the
  // ordered blocks and the resolved links, never on a card's status.
  return untrack(() => {
    for (let i = 0; i < blocks.length - 1; i++) {
      for (const row of blocks[i].rows) pending.delete(row.key);
      if (!pending.size) return blocks.slice(0, i + 1);
    }
  });
}

function linkedSection(view: ReturnType<typeof projectView>, project: ProjectInput) {
  const { id, inputs } = view;
  const members = createMemo(() => listedMembers().get(id));
  // A new page anywhere can change a parent's identity. Only look up
  // linked children and keep the tree if their targets still agree.
  const linkBlocks = createMemo(mapArray(inputs, block => createMemo(() => block.rows.filter(row => row.parent))));
  const linked = createMemo(() => linkBlocks().flatMap(links => links()));
  const targets = createMemo(() => {
    const keys = new Map<string, string>();
    for (const row of linked()) {
      const key = parentKeyOf()(row);
      if (key) keys.set(row.key, key);
    }
    return keys;
  }, undefined, { equals: sameEntries });
  const visible = project.filter === "active" ? blockVisibility(() => inputs().map(block => block.rows), project.visible) : project.visible;
  const build = (rows: Session[], forceHeader: boolean) => groupRows({ ...project, forceHeader, visible,
    members: new Map([[id, rows]]), parentKey: row => targets().get(row.key) });
  const eligible = createMemo(() => !project.selected && showAll(project) && !view.totals().rosters);
  const prefix = createMemo<ProjectBlock[] | undefined>(previous => {
    if (!eligible()) return;
    const head = treePrefix(inputs(), targets(), linked().length);
    return head && previous && head.length === previous.length && head.every((block, i) => previous[i] === block)
      ? previous : head;
  });
  const layout = createMemo(() => {
    const head = prefix();
    if (!head) return listSection(() => {
      const rows = members();
      return rows ? build(rows, true) : [];
    });
    const rows = head.flatMap(block => block.rows);
    const tree = listSection(() => build(rows, false));
    return flatSection(view, project, { length: head.length, parts: tree.parts });
  });
  return { parts: () => layout().parts(), summary: () => layout().summary() };
}

// Own one computation per project so changing selection can reuse the
// ordered cards, including their parent chains and child rows.
const sections = createMemo(() => {
  if (stateFilter() === "archived") return undefined;
  const scope = listScope(true);
  const input = { ...scope, headerCounts: countBlocks, compact: () => false };
  const plain = !scope.selected && !anyTeam();
  if (!scope.independent) return { scope, single: listSection(() => {
    const flat = plain && perProject().every(group => group.flat());
    return groupRows({ ...input, flat });
  }) };
  const groups = scope.grouping.headers.map(header => {
    const current = createMemo(() => relations().get(header.id));
    const project = { ...input, grouping: { ...scope.grouping, headers: [header] }, forceHeader: true };
    const section = createMemo(() => {
      const view = current();
      if (!view) return listSection(() => []);
      return plain && view.flat() ? flatSection(view, project) : linkedSection(view, project);
    });
    return { id: header.id, parts: () => section().parts(), summary: () => section().summary() };
  });
  // A filter switch leaves the projects intact. Reuse one complete ordering
  // until a section changes, even if the change arrives while filtered.
  const all = createMemo(() => combinedRows(groups.flatMap(group => group.parts())));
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
  if (model.single) {
    const combined = combinedRows(model.single.parts());
    const out = combined.rows();
    const rows = withCreations(out, model.scope);
    return rows === out ? { rows, groups: [model.single], parts: combined.parts } : { rows };
  }
  const projects = projectFilter();
  const wanted = new Set(projects);
  const groups = wanted.size ? model.groups.filter(group => wanted.has(group.id)) : model.groups;
  const combined = wanted.size ? combinedRows(groups.flatMap(group => group.parts())) : model.all();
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
    const s = countRow(r.session);
    if (isWorking(s, up(s))) working++;
    if (countedAttention(s, up(s))) attention++;
  }
  return { shown, working, attention };
}

// A single status change should not revisit every project's counters.
// The same group array can also outlive many pages of newly loaded rows.
const summaryGroups = createMemo(() => visibleList().groups);
const summaryParts = createMemo(() => {
  const groups = summaryGroups();
  if (!groups) return countBlocks(visibleList().rows, part => summarize(part, online));
  return countBlocks(groups, page => {
    const total = { shown: 0, working: 0, attention: 0 };
    for (const group of page) {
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
function sameEntries<T>(a: Map<string, T>, b: Map<string, T>) {
  if (a.size !== b.size) return false;
  for (const [key, count] of a) if (b.get(key) !== count) return false;
  return true;
}

// Reuse the row subscriptions held by the other counts instead of
// observing each account field of every session. Bound recomputation in
// a single large project as well as many small ones.
function choiceBlocks(id: string, rows: readonly Session[]) {
  const parts = [];
  for (let start = 0; start < rows.length; start += 64) {
    const part = rows.slice(start, start + 64);
    parts.push(createMemo(() => {
      const filter = stateFilter();
      return scopeCounts(part.map(countRow), () => id, otherScopes(), s => listedByFilter(s, filter));
    }, undefined, {
      // A heartbeat rarely changes a choice. Leave the other blocks and
      // the chooser totals alone when this block still counts the same.
      equals: (a, b) => sameEntries(a.machine, b.machine) && sameEntries(a.project, b.project) && sameEntries(a.account, b.account),
    }));
  }
  return parts;
}

const selectedProjects = createMemo(() => new Set(projectFilter()));

function sumTabs(groups: readonly ReturnType<typeof projectView>[], wanted?: Set<string>) {
  const total = { all: 0, active: 0, attention: 0, working: 0, paused: 0 };
  for (const group of groups) {
    if (wanted && !wanted.has(group.id)) continue;
    const part = group.totals();
    total.all += part.all;
    total.active += part.active;
    total.attention += part.attention;
    total.working += part.working;
    total.paused += part.paused;
  }
  return total;
}

const allTabs = createMemo(() => countBlocks(perProject(), sumTabs));
export const filterCounts = createMemo(() => selectedProjects().size ? sumTabs(perProject(), selectedProjects()) : allTabs()());

// Keep the all-project totals across filter toggles. Selected counts visit
// only the requested projects' blocks, preserving first-seen machine order.
function sumChoices(wanted?: Set<string>) {
  const machine = new Map<string, number>(), project = new Map<string, number>(), account = new Map<string, number>();
  for (const group of perProject()) {
    if (wanted && !wanted.has(group.id)) continue;
    for (const choices of group.choices()) {
      const part = choices();
      const count = part.project.get(group.id);
      if (count) project.set(group.id, (project.get(group.id) ?? 0) + count);
      for (const [key, value] of part.machine) machine.set(key, (machine.get(key) ?? 0) + value);
      for (const [key, value] of part.account) account.set(key, (account.get(key) ?? 0) + value);
    }
  }
  return { machine, project, account };
}
const allChoices = createMemo(() => sumChoices());
export const pickerCounts = createMemo(() => {
  if (stateFilter() === "archived") {
    return scopeCounts(archive.rows(), projectOf, scopes(), s => archive.includes((s as { archivedAt?: number }).archivedAt ?? 0));
  }
  const wanted = selectedProjects();
  if (!wanted.size) return allChoices();
  const { machine, account } = sumChoices(wanted);
  return { machine, account, project: allChoices().project };
});

/** Machines with their session counts, in first-seen order (the machine filter's choices). */
export const machineChoices = createMemo(() => archiveMachineChoices(fleet(), pickerCounts().machine));

/** Projects with members and their member counts, in the organization's order (the project filter's choices, by id). */
export const projectChoices = createMemo(() => {
  const g = grouping();
  return archiveProjectChoices(g, pickerCounts().project, projectFilter());
});


