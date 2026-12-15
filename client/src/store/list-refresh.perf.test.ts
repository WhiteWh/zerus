import { batch, createMemo, createRoot } from "solid-js";
import { expect, it, vi } from "vitest";
import { emptyBatch, type Batch } from "../types";
import { filterCounts, groupMembers, membersByGroup, hasParents, listParts, listRows, pickerCounts, projectChoices, rowsAllOpen, shownSummary, summarize, type Row } from "../ui/sessions/model";
import { applyBatch, catalog, computerFresh, orderedRows } from "./catalog";
import { applyGrouping, defaultProject, groups } from "./organization";
import { projectListFixture } from "./projectListFixture";
import { counts, setAccountFilter, setCompactRows, setMachineFilter, setProjectFilter, setSelectedKey, setStateFilter } from "./ui";
import { accountBinding } from "../ui/sessions/scope-filters";
import { machineMeta } from "./testing";
import { setTeamCollapsed } from "./teamCollapse";
import { findTaskSession, projectSessions } from "./taskContext";

vi.hoisted(() => { vi.stubGlobal("location", new URL("http://localhost/")); });

// Opt in with ZERUS_LIST_ROWS=20000. Exercise the app's reactive model,
// including its subscribers, without DOM layout or transport.
const node = globalThis as unknown as {
  process: { env: Record<string, string | undefined>; stdout: { write(text: string): void } };
};
const size = Number(node.process.env.ZERUS_LIST_ROWS);
const projects = Number(node.process.env.ZERUS_LIST_PROJECTS ?? 100);
const updates = Number(node.process.env.ZERUS_LIST_UPDATES ?? 10);
const header = (id: string) => ({
  id, name: id, color: null, accessible: true, collapsed: false, is_default: id === "ungrouped", palette: 0,
});
function apply(part: Partial<Batch>) {
  const update = { ...emptyBatch(), ...part };
  batch(() => { applyBatch(update); applyGrouping(update); });
}

it.skipIf(!size)("measures one status change and one project filter in the session list", () => {
  expect(Number.isInteger(size) && size >= projects && size <= 100_000).toBe(true);
  const samples: Record<string, number[]> = {};
  function measure(label: string, change: () => void) {
    const start = performance.now();
    change();
    listRows();
    filterCounts();
    projectChoices();
    shownSummary();
    (samples[label] ??= []).push(performance.now() - start);
  }
  const { row, rows, initial: snapshot } = projectListFixture(size, projects);
  measure("initial", () => apply(snapshot));
  expect(shownSummary().shown).toBe(size);
  const initial = listRows();
  expect(updates).toBeLessThanOrEqual(size);
  for (let i = 0; i < updates; i++) {
    measure("unchanged", () => apply({ upserts: [row(i)] }));
    measure("working", () => apply({ upserts: [row(i, true)] }));
    expect(shownSummary().working).toBe(i + 1);
    expect(filterCounts().working).toBe(i + 1);
    expect(listRows() === initial).toBe(true);
    const first = listRows()[0];
    expect(first.type === "header" && first.working).toBe(Math.floor(i / projects) + 1);
  }
  for (let i = 0; i < Math.min(5, projects); i++) {
    measure("select", () => setSelectedKey(rows[i].computer + "\n" + rows[i].key));
    measure("taskLookup", () => {
      const target = findTaskSession()({ host: "", id: "run_id:run-" + i, name: "", known: true });
      expect(target?.key).toBe("\nrun:" + i);
    });
    measure("filter", () => setProjectFilter([`p${i}`]));
    expect(shownSummary().shown).toBe(Math.ceil((size - i) / projects));
    measure("clear", () => setProjectFilter([]));
    expect(shownSummary().shown).toBe(size);
  }
  for (let i = 0; i < 6; i++) {
    measure("compact", () => setCompactRows("\nrun:0", i % 2 === 0));
    const first = listRows().find(r => r.id === "\nrun:0");
    expect(first?.type === "card" && first.compactRow).toBe(i % 2 === 0);
    expect(shownSummary().shown).toBe(size);
  }
  node.process.stdout.write(JSON.stringify({ size, projects, updates, milliseconds: samples }) + "\n");
}, 180_000);

it("keeps other layout blocks when one card changes height in a large project", () => {
  setProjectFilter([]);
  setSelectedKey(undefined);
  apply(projectListFixture(640, 1).initial);
  const before = listParts(listRows());
  expect(before.length).toBeGreaterThan(2);
  const target = "\nrun:350";
  setCompactRows(target, true);
  const after = listParts(listRows());
  const changed = after.filter((part, i) => part !== before[i]);
  expect(changed).toHaveLength(1);
  const card = changed[0].find(r => r.id === target);
  expect(card?.type === "card" && card.compactRow).toBe(true);
  expect(shownSummary().shown).toBe(640);
  setCompactRows(target, false);
  const expanded = listRows().find(r => r.id === target);
  expect(expanded?.type === "card" && expanded.compactRow).toBe(false);
});

it("keeps live header counts across block boundaries, project moves, disconnects and replacements", () => {
  setProjectFilter([]);
  setSelectedKey(undefined);
  const { row, rows } = projectListFixture(130, 2);
  const groups = rows.map(({ computer, key }, i) => ({
    computer, key, group: i < 129 ? "first" : "second", rank: (i + 1) * 1024,
  }));
  apply({
    replaces: [{ computer: "", rows }], computers: [{ computer: "", status: "live", attempt: 0 }], groups,
    grouping: {
      loaded: true, default_project: "first", ready: true, reason: null, busy: false,
      status: "", status_error: false, conflicts: 0, headers: [header("first"), header("second")],
    },
  });
  const original = listRows();
  const first = original[0];
  expect(first.type).toBe("header");
  apply({ upserts: [row(0, true), row(64, true), row(128, true)] });
  expect(listRows() === original).toBe(true);
  expect(first.type === "header" && first.working).toBe(3);
  expect(shownSummary()).toEqual({ shown: 130, attention: 0, working: 3 });
  setProjectFilter(["second"]);
  expect(filterCounts().working).toBe(0);
  setProjectFilter([]);
  expect(listRows() === original).toBe(true);
  setProjectFilter(["second"]);
  apply({ groups: [{ ...groups[64], group: "second" }] });
  expect(filterCounts().working).toBe(1);
  expect(shownSummary().shown).toBe(2);
  expect(projectChoices().map(p => p.count)).toEqual([128, 2]);
  setProjectFilter([]);
  expect(listRows() === original).toBe(false);
  expect(listRows().slice(-2).map(row => row.id)).toEqual(["\nrun:64", "\nrun:129"]);
  setProjectFilter(["second"]);
  apply({ computers: [{ computer: "", status: "reconnecting", attempt: 1 }] });
  expect(shownSummary().working).toBe(0);
  apply({ computers: [{ computer: "", status: "live", attempt: 0 }], replaces: [{ computer: "", rows: [row(129)] }] });
  expect(shownSummary()).toEqual({ shown: 1, attention: 0, working: 0 });
  expect(projectChoices().map(p => p.count)).toEqual([0, 1]);
  setProjectFilter([]);
});

it("keeps task targets and reactive rows through same-project selection and assignment replays", () => {
  apply({ replaces: [{ computer: "", rows: [] }] });
  const { initial, row } = projectListFixture(130, 2);
  apply(initial);
  setSelectedKey("\nrun:0");
  const targets = projectSessions(), order = orderedRows(), list = listRows();
  expect(targets.length).toBe(65);
  setSelectedKey("\nrun:64");
  apply({ groups: initial.groups, upserts: [row(64, true)] });
  expect(projectSessions() === targets).toBe(true);
  expect(orderedRows() === order).toBe(true);
  expect(listRows() === list).toBe(true);
  expect(targets[32].status).toBe("working");
  expect(counts().working).toBe(1);
  const next = row(64);
  apply({ upserts: [{ ...next, row: { ...next.row, needs_attention: true, needs_action: true } }] });
  expect(counts().working).toBe(0);
  expect(shownSummary().attention).toBe(1);
  apply({ upserts: [next] });
  expect(shownSummary().attention).toBe(0);
  setSelectedKey("\nrun:1");
  expect(projectSessions()[0].key).toBe("\nrun:1");
  apply({ groups: [{ ...initial.groups[64], group: "p1" }] });
  expect(projectSessions().length).toBe(66);
  apply({ removes: [{ computer: "", key: "run:64" }] });
  expect(orderedRows().length).toBe(129);
  expect(projectSessions().length).toBe(65);
  setSelectedKey(undefined);
  expect(projectSessions()).toEqual([]);
});

it("keeps indexed task targets current through identity changes, archives and project switches", () => {
  apply({ replaces: [{ computer: "", rows: [] }] });
  const { initial, row } = projectListFixture(6, 2);
  apply(initial);
  setSelectedKey("\nrun:0");
  const target = { host: "", name: "", known: true, id: "run_id:run-2" };
  createRoot(dispose => {
    const lookup = vi.fn(() => findTaskSession()(target));
    const first = createMemo(lookup);
    expect(first()?.key).toBe("\nrun:2");
    apply({ upserts: [row(2, true)] });
    expect(first()?.status).toBe("working");
    expect(lookup).toHaveBeenCalledTimes(1);
    const renamed = row(2);
    renamed.row = { ...renamed.row, name: "claude/sample-project/new", launch_id: "new" };
    const byName = { ...target, name: renamed.row.name, id: "" };
    const byLaunch = { ...target, id: "launch_id:new" };
    const byId = createMemo(() => findTaskSession()(byLaunch));
    const named = createMemo(() => findTaskSession()(byName));
    apply({ upserts: [renamed] });
    expect(first()).toBeUndefined();
    expect(named()?.key).toBe("\nrun:2");
    expect(byId()?.key).toBe("\nrun:2");
    apply({ groups: [{ ...initial.groups[2], rank: 1 }] });
    expect(projectSessions().map(s => s.key)).toEqual(["\nrun:0", "\nrun:2", "\nrun:4"]);
    const duplicate = row(4);
    apply({ upserts: [{ ...duplicate, row: { ...duplicate.row, name: byName.name } }] });
    expect(named()).toBeUndefined();
    expect(byId()?.key).toBe("\nrun:2");
    apply({ upserts: [{ ...renamed, row: { ...renamed.row, state: "archived" } }] });
    expect(named()?.key).toBe("\nrun:4");
    expect(byId()).toBeUndefined();
    expect(projectSessions()).toHaveLength(2);
    apply({ upserts: [renamed] });
    expect(byId()?.key).toBe("\nrun:2");
    expect(projectSessions()).toHaveLength(3);
    setSelectedKey("\nrun:1");
    expect(byId()).toBeUndefined();
    apply({ groups: [{ ...initial.groups[2], group: "p1" }] });
    expect(byId()?.key).toBe("\nrun:2");
    apply({ removes: [{ computer: "", key: "run:2" }] });
    expect(byId()).toBeUndefined();
    setSelectedKey(undefined);
    dispose();
  });
});

it("resolves duplicates only within a computer and project and drops old replacement keys", () => {
  const { initial, row } = projectListFixture(4, 2);
  const local = row(0), remote = { ...local, computer: "peer" };
  const duplicate = { ...local, key: "run:1" };
  apply({ ...initial, upserts: [duplicate, remote],
    groups: [...initial.groups, { ...initial.groups[0], computer: "peer" }] });
  setSelectedKey("\nrun:0");
  const target = { host: "", id: "run_id:run-0", name: local.row.name, known: true };
  const find = () => findTaskSession()(target);
  expect(find()?.key).toBe("\nrun:0");
  expect(findTaskSession()({ ...target, host: "peer" })?.key).toBe("peer\nrun:0");
  expect(findTaskSession()({ ...target, host: null })).toBeUndefined();
  expect(findTaskSession()({ ...target, id: "", known: false })).toBeUndefined();
  expect(findTaskSession()({ ...target, id: "run_id:missing" })).toBeUndefined();
  apply({ groups: [{ ...initial.groups[1], group: "p0" }] });
  expect(find()).toBeUndefined();
  apply({ replaces: [{ computer: "", rows: [local] }, { computer: "peer", rows: [] }] });
  expect(find()?.key).toBe("\nrun:0");
  expect(findTaskSession()({ ...target, host: "peer" })).toBeUndefined();
  setSelectedKey(undefined);
  expect(find()).toBeUndefined();
});

it("follows default changes for unassigned targets without moving explicitly assigned rows", () => {
  apply({ replaces: [{ computer: "", rows: [] }] });
  const { initial } = projectListFixture(4, 2);
  apply({ ...initial, groups: initial.groups.slice(0, 2), grouping: { ...initial.grouping, default_project: "p0" } });
  setSelectedKey("\nrun:0");
  const ref = { host: "", id: "run_id:run-2", name: "", known: true };
  expect(findTaskSession()(ref)?.key).toBe("\nrun:2");
  expect(projectSessions()).toHaveLength(3);
  apply({ grouping: { ...initial.grouping, default_project: "p1" } });
  expect(projectSessions()).toHaveLength(1);
  expect(findTaskSession()(ref)).toBeUndefined();
  setSelectedKey("\nrun:1");
  expect(projectSessions()).toHaveLength(3);
  expect(findTaskSession()(ref)?.key).toBe("\nrun:2");
  setSelectedKey(undefined);
});

it("tracks the first and last parent link and roster in a previously flat project", () => {
  const { initial, row } = projectListFixture(130, 2);
  const first = row(0), last = row(128);
  const lead = { ...first, row: { ...first.row, session_id: "lead" } };
  const parent = { machine: "box", name: lead.row.name, session_id: "lead", run_id: "run-0",
    conversation_id: "conv-0", state: "running" };
  apply({ ...initial, machines: [{ computer: "", machine: machineMeta("host", {}, { machine_id: "box" }) }],
    upserts: [lead] });
  const card = (key: string) => listRows().find(r => r.type === "card" && r.id === key);
  expect(hasParents()).toBe(false);
  expect(card("\nrun:128")).not.toHaveProperty("parentKey");
  apply({ upserts: [{ ...last, row: { ...last.row, parent } }] });
  expect(hasParents()).toBe(true);
  expect(card("\nrun:128")).toMatchObject({ parentKey: "\nrun:0", depth: 1 });
  apply({ upserts: [last] });
  expect(hasParents()).toBe(false);
  expect(card("\nrun:128")).not.toHaveProperty("parentKey");
  const sibling = card("\nrun:1");
  const roster = { subagents: { helper: { state: "working" } } };
  apply({ upserts: [{ ...last, row: { ...last.row, ...roster } }] });
  expect(card("\nrun:1")).toBe(sibling);
  expect(listRows().some(r => r.type === "child" && r.child.id === "helper")).toBe(true);
  apply({ upserts: [{ ...last, row: { ...last.row, subagents: { helper: { state: "input" } } } }] });
  expect(listRows().find(r => r.type === "child")).toMatchObject({ child: { state: "attention" } });
  apply({ upserts: [last] });
  expect(listRows().some(r => r.type === "child")).toBe(false);
  expect(card("\nrun:1")).toBe(sibling);
});

it("tracks account and state changes across count blocks without publishing identical totals", () => {
  const { initial, row } = projectListFixture(260, 2);
  apply(initial);
  const choices = pickerCounts();
  apply({ upserts: [row(128, true)] });
  expect(pickerCounts()).toBe(choices);
  expect(choices.project.get("p0")).toBe(130);
  const bound = (i: number) => {
    const next = row(i);
    return { ...next, row: { ...next.row, account_id: "other", status: "paused" } };
  };
  apply({ upserts: [bound(0), bound(128), bound(258), bound(259)] });
  const binding = accountBinding("", "claude", "other");
  expect(pickerCounts().account.get(binding)).toBe(4);
  setProjectFilter(["p0"]);
  expect(pickerCounts().account.get(binding)).toBe(3);
  setAccountFilter([binding]);
  expect(shownSummary().shown).toBe(3);
  expect([...pickerCounts().project.values()]).toEqual([3, 1]);
  setStateFilter("paused");
  apply({ upserts: [row(128)] });
  expect(shownSummary().shown).toBe(2);
  expect(pickerCounts().machine.get("")).toBe(2);
  setStateFilter("all");
  setAccountFilter([]);
  setProjectFilter([]);
});

it("reuses unfiltered totals and keeps membership unique as pages arrive", () => {
  const { initial, row } = projectListFixture(6, 2);
  apply({ ...initial, replaces: [{ computer: "", rows: initial.replaces[0].rows.slice(0, 2) }] });
  const tabs = filterCounts(), choices = pickerCounts();
  setProjectFilter(["p0"]);
  expect(filterCounts().all).toBe(1);
  expect(pickerCounts().project).toBe(choices.project);
  setProjectFilter([]);
  expect(filterCounts()).toBe(tabs);
  expect(pickerCounts()).toBe(choices);
  setProjectFilter(["p1"]);
  apply({ upserts: [row(2), row(2), row(3)] });
  expect(filterCounts().all).toBe(2);
  expect(orderedRows().map(r => r.key)).toEqual([0, 1, 2, 3].map(i => "\nrun:" + i));
  apply({ removes: [{ computer: "", key: "run:2" }, { computer: "", key: "run:3" }],
    upserts: [row(3), row(4), row(5), row(4)], groups: initial.groups.slice(3) });
  expect(filterCounts().all).toBe(3);
  setProjectFilter([]);
  expect(orderedRows().map(r => r.key)).toEqual([0, 1, 3, 4, 5].map(i => "\nrun:" + i));
  expect(filterCounts().all).toBe(5);
  expect(pickerCounts().machine.get("")).toBe(5);
});

it("extends only affected projects and keeps stable ranks and task order across coalesced pages", () => {
  setProjectFilter([]);
  setSelectedKey(undefined);
  const { initial, row, rows } = projectListFixture(210, 3);
  const check = () => {
    const expected = groupMembers(catalog.order, catalog.rows, groups, defaultProject());
    const keys = (map: Map<string, { key: string }[]>) => Array.from(map, ([id, members]) => [id, members.map(r => r.key)]);
    expect(keys(membersByGroup())).toEqual(keys(expected));
    expect(orderedRows().map(r => r.key)).toEqual([...catalog.order]);
    expect(filterCounts().all).toBe(catalog.order.length);
    expect(shownSummary().shown).toBe(catalog.order.length);
    expect(listRows().filter(r => r.type === "card").map(r => r.id))
      .toEqual(initial.grouping.headers.flatMap(h => expected.get(h.id)?.map(s => s.key) ?? []));
  };
  apply({ ...initial, replaces: [{ computer: "", rows: rows.slice(0, 192) }], groups: initial.groups.slice(0, 192) });
  setSelectedKey("\nrun:0");
  const original = listRows(), oldTargets = projectSessions();
  const other = membersByGroup().get("p1");
  const card = (i: number) => listRows().find(r => r.id === "\nrun:" + i);
  const first = card(0), sibling = card(1);
  apply({ upserts: [row(192)], groups: [initial.groups[192]] });
  check();
  expect(card(0)).toBe(first);
  expect(card(1)).toBe(sibling);
  expect(membersByGroup().get("p1") === other).toBe(true);
  expect(original.length).toBe(195);
  expect(oldTargets.length).toBe(64);
  expect(projectSessions().length).toBe(65);
  apply({ upserts: [row(195), row(198)], groups: [195, 198].map(i => ({ ...initial.groups[i], rank: 1024 })) });
  check();
  expect(membersByGroup().get("p0")!.slice(0, 3).map(s => s.key)).toEqual(["\nrun:0", "\nrun:195", "\nrun:198"]);
  expect(projectSessions().at(-3)?.key).toBe("\nrun:192");
  apply({ upserts: [row(201)], groups: [initial.groups[201], { ...initial.groups[3], group: "p2" }] });
  check();
  expect(card(1)).toBe(sibling);
  batch(() => {
    apply({ upserts: [row(204)], groups: [initial.groups[204]] });
    apply({ upserts: [row(207)], groups: [initial.groups[207]] });
  });
  check();
  apply({ removes: [{ computer: "", key: "run:0" }], upserts: [row(208)], groups: [initial.groups[208]] });
  check();
  setSelectedKey(undefined);
});

it("counts hidden blocks of a filtered project and preserves collapse on append", () => {
  const { initial, row } = projectListFixture(130, 2);
  apply({ ...initial, upserts: [row(0, true), row(128, true)] });
  setStateFilter("active");
  setProjectFilter(["p0"]);
  expect(listRows()[0]).toMatchObject({ type: "header", total: 2, working: 2 });
  const collapsed = { ...initial.grouping, headers: initial.grouping.headers.map(h => ({ ...h, collapsed: true })) };
  apply({ grouping: collapsed });
  apply({ upserts: [row(130, true)], groups: [{ computer: "", key: "run:130", group: "p0", rank: 100000 }] });
  expect(listRows()).toHaveLength(1);
  expect(listRows()[0]).toMatchObject({ type: "header", total: 3, working: 3, collapsed: true });
  expect(shownSummary().shown).toBe(0);
  setStateFilter("all");
  setProjectFilter([]);
  apply({ grouping: initial.grouping });
  expect(shownSummary().shown).toBe(131);
});

it("retains unrelated task and card lists when moving a project's first arrival", () => {
  apply({ replaces: [{ computer: "", rows: [] }] });
  const { initial } = projectListFixture(12, 3);
  apply(initial);
  setSelectedKey("\nrun:2");
  const targets = projectSessions(), members = membersByGroup().get("p2");
  apply({ groups: [{ ...initial.groups[0], group: "p1" }] });
  expect([...membersByGroup().keys()]).toEqual(["p1", "p2", "p0"]);
  expect(membersByGroup().get("p2") === members).toBe(true);
  expect(projectSessions() === targets).toBe(true);
  setSelectedKey("\nrun:0");
  expect(projectSessions().map(row => row.key)).toEqual([0, 1, 4, 7, 10].map(i => "\nrun:" + i));
  apply({ groups: [{ ...initial.groups[1], rank: 0 }] });
  expect(membersByGroup().get("p1")?.[0].key).toBe("\nrun:1");
  expect(projectSessions()[0].key).toBe("\nrun:0");
  batch(() => {
    apply({ groups: [{ ...initial.groups[0], group: "p2" }] });
    apply({ groups: [initial.groups[1]] });
  });
  expect([...membersByGroup().keys()]).toEqual(["p2", "p1", "p0"]);
  expect(projectSessions().map(row => row.key)).toEqual([0, 2, 5, 8, 11].map(i => "\nrun:" + i));
  setSelectedKey(undefined);
});

it("uses the previously observed default for an unassigned row moved in a batch", () => {
  const { initial } = projectListFixture(6, 3);
  apply({ replaces: [{ computer: "", rows: [] }] });
  const grouping = { ...initial.grouping, default_project: "p0" };
  apply({ ...initial, grouping, groups: initial.groups.slice(1) });
  expect(membersByGroup().get("p0")).toHaveLength(2);
  batch(() => {
    apply({ grouping: { ...grouping, default_project: "p2" }, groups: [{ ...initial.groups[0], group: "p1" }] });
    apply({ grouping });
  });
  expect(membersByGroup().get("p0")).toHaveLength(1);
  expect(membersByGroup().get("p1")).toHaveLength(3);
  expect(shownSummary().shown).toBe(6);
});

it("matches a full card summary across pages, scope changes and project removal", () => {
  const { initial, row, rows } = projectListFixture(540, 2);
  apply({ replaces: [{ computer: "", rows: [] }] });
  const check = () => expect(shownSummary()).toEqual(summarize(listRows(), s => computerFresh(s.computer)));
  apply({ ...initial, replaces: [{ computer: "", rows: rows.slice(0, 512) }] });
  apply({ upserts: rows.slice(512), groups: initial.groups.slice(512) });
  const before = listRows(), asking = row(518);
  apply({ upserts: [row(0, true), row(536, true), row(537, true),
    { ...asking, row: { ...asking.row, needs_attention: true, needs_action: true } }] });
  expect(listRows()).toBe(before);
  expect(shownSummary()).toEqual({ shown: 540, working: 3, attention: 1 });
  expect(listRows()[0]).toMatchObject({ type: "header", total: 270, working: 2 });
  setProjectFilter(["p0"]);
  expect(filterCounts().working).toBe(2);
  for (const filter of ["active", "attention", "all"] as const) {
    setStateFilter(filter);
    check();
  }
  setMachineFilter(["other"]);
  expect(filterCounts().all).toBe(0);
  check();
  setMachineFilter([]);
  apply({ computers: [{ computer: "", status: "reconnecting", attempt: 1 }] });
  check();
  apply({ computers: initial.computers });
  check();
  setProjectFilter([]);
  apply({ removes: rows.filter((_, i) => i % 2 === 0).map(({ computer, key }) => ({ computer, key })) });
  expect(shownSummary().shown).toBe(270);
  check();
  apply({ upserts: [row(0, true)], groups: [initial.groups[0]] });
  expect(shownSummary()).toEqual({ shown: 271, working: 2, attention: 0 });
  check();
});

it("recounts the last project across removal and reinsertion beyond a full group block", () => {
  const { initial, row } = projectListFixture(130, 130);
  apply({ replaces: [{ computer: "", rows: [] }] });
  apply(initial);
  const check = (shown: number, working: number) => {
    expect(shownSummary()).toEqual({ shown, working, attention: 0 });
    expect(filterCounts()).toMatchObject({ all: shown, working });
  };
  apply({ upserts: [row(0, true), row(64, true), row(129, true)] });
  check(130, 3);
  setProjectFilter(["p129"]);
  check(1, 1);
  apply({ removes: [{ computer: "", key: "run:64" }] });
  check(1, 1);
  setProjectFilter([]);
  check(129, 2);
  apply({ upserts: [row(64, true), row(129)], groups: [initial.groups[64]] });
  check(130, 2);
  apply({ upserts: [row(64)] });
  check(130, 1);
});

it("retains a linked project across other pages but rechecks late and replaced parents", () => {
  const { initial, row } = projectListFixture(6, 2);
  const lead = row(0), last = row(4);
  const parent = { machine: "box", name: lead.row.name, session_id: "lead", run_id: "run-0",
    conversation_id: "conv-0", state: "running" };
  const child = { ...last, row: { ...last.row, parent } };
  const identified = { ...lead, row: { ...lead.row, session_id: "lead" } };
  const machine = (id: string) => [{ computer: "", machine: machineMeta("host", {}, { machine_id: id }) }];
  const card = () => listRows().find(r => r.type === "card" && r.id === "\nrun:4");
  apply({ replaces: [{ computer: "", rows: [] }] });
  apply({ ...initial, machines: machine("box"), upserts: [child, identified] });
  const first = card();
  expect(first).toMatchObject({ parentKey: "\nrun:0", depth: 1 });
  apply({ upserts: [row(7)], groups: [{ computer: "", key: "run:7", group: "p1", rank: 4096 }] });
  expect(card()).toBe(first);
  // A later matching identity on the same machine wins even in another project.
  const other = row(9);
  apply({ upserts: [{ ...other, row: { ...other.row, session_id: "lead" } }],
    groups: [{ computer: "", key: "run:9", group: "p1", rank: 5120 }] });
  expect(card()).toMatchObject({ fromParent: { key: "\nrun:9" } });
  apply({ removes: [{ computer: "", key: "run:9" }] });
  expect(card()).toMatchObject({ parentKey: "\nrun:0", depth: 1 });
  apply({ machines: machine("another") });
  expect(card()).toMatchObject({ fromParent: { key: undefined } });
  apply({ machines: machine("box") });
  expect(card()).toMatchObject({ parentKey: "\nrun:0" });
  apply({ upserts: [{ ...child, row: { ...child.row, parent: { ...parent, session_id: "future" } } }] });
  expect(card()).toMatchObject({ fromParent: { key: undefined } });
  apply({ upserts: [{ ...identified, row: { ...identified.row, session_id: "future" } }] });
  expect(card()).toMatchObject({ parentKey: "\nrun:0" });
});

it("keeps a completed tree across pages and falls back when a link crosses the boundary", () => {
  const { initial, row, rows } = projectListFixture(96, 2);
  const key = (i: number) => "\nrun:" + i;
  const named = (i: number) => {
    const item = row(i);
    return { ...item, row: { ...item.row, session_id: "s" + i } };
  };
  const child = (i: number, parent: number) => {
    const item = named(i);
    return { ...item, row: { ...item.row, parent: { machine: "box", name: row(parent).row.name,
      session_id: "s" + parent, run_id: "run-" + parent, conversation_id: "conv-" + parent, state: "running" } } };
  };
  const card = (i: number) => listRows().find(r => r.type === "card" && r.id === key(i));
  const shape = (rs: Row[]) => rs.map(r => r.type === "header" ? [r.id, r.total, r.working, r.attention, r.unread]
    : r.type === "card" ? [r.id, r.depth ?? 0, r.parentKey, r.lastChild, r.team, r.compactRow, r.fromParent] : r.id);
  const check = () => {
    expect(shape(listRows())).toEqual(shape(rowsAllOpen()));
    expect(shownSummary()).toEqual(summarize(listRows(), s => computerFresh(s.computer)));
  };
  apply({ replaces: [{ computer: "", rows: [] }] });
  apply({ ...initial, machines: [{ computer: "", machine: machineMeta("host", {}, { machine_id: "box" }) }],
    replaces: [{ computer: "", rows: rows.slice(0, 32) }], upserts: [named(0), child(4, 0)] });
  check();
  apply({ upserts: rows.slice(32, 64), groups: initial.groups.slice(32, 64) });
  const first = card(0);
  expect(first).toMatchObject({ team: { total: 1 } });
  check();
  apply({ upserts: rows.slice(64), groups: initial.groups.slice(64) });
  expect(card(0)).toBe(first);
  check();
  setCompactRows(key(4), true);
  setCompactRows(key(70), true);
  apply({ upserts: [row(70, true)] });
  check();
  setTeamCollapsed(key(0), true);
  expect(card(4)).toBeUndefined();
  expect(shownSummary().shown).toBe(95);
  setTeamCollapsed(key(0), false);
  check();
  apply({ upserts: [child(4, 70), named(70)] });
  expect(card(4)).toMatchObject({ parentKey: key(70) });
  check();
  apply({ upserts: [child(70, 0)] });
  expect(card(4)).toMatchObject({ depth: 2 });
  check();
  apply({ upserts: [child(4, 0), named(70)] });
  apply({ groups: [{ ...initial.groups[0], group: "p1" }] });
  check();
  apply({ groups: [initial.groups[0]] });
  apply({ upserts: [child(74, 0)] });
  expect(card(0)).toMatchObject({ team: { total: 2 } });
  check();
  apply({ upserts: [row(74)] });
  setStateFilter("active");
  check();
  setStateFilter("all");
  setCompactRows(key(4), false);
  setCompactRows(key(70), false);
  check();
  apply({ replaces: [{ computer: "", rows: [] }] });
  expect(shownSummary().shown).toBe(0);
});
