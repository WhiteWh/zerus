import { describe, expect, it, vi } from "vitest";
import { toSession } from "../../store/catalog";
import { groupRows, parentIndex, rowHeight, ROW_HEIGHT, type ListInput, type Row } from "./model";
import { dependsOnParent } from "./parent-link";
import type { GroupingOut, ParentLinkOut, TeamSummary, ViewRow } from "../../types";
import type { Session } from "./types";

// The list model's module reads the page's query (store/ui.ts); the tests run without a page.
vi.hoisted(() => { vi.stubGlobal("location", new URL("http://localhost/")); });

const MACHINE = "11111111-1111-4111-8111-111111111111";
const id = (n: number) => `00000000-0000-4000-8000-${String(n).padStart(12, "0")}`;
const link = (n: number, extra: Partial<ParentLinkOut> = {}): ParentLinkOut =>
  ({ machine: MACHINE, session_id: id(n), name: `claude/p/s${n}`, conversation_id: `c${n}`, run_id: `r${n}`, state: "live", ...extra });
const session = (n: number, parent?: number, extra: Partial<ViewRow> = {}): Session =>
  toSession("", `run:${n}`, { name: `claude/p/s${n}`, machine: "workstation", status: "ready", session_id: id(n),
    conversation_id: `c${n}`, parent: parent === undefined ? undefined : link(parent), ...extra });
const header = (hid: string) => ({ id: hid, name: hid, color: null, accessible: true, collapsed: false, is_default: hid === "ungrouped", palette: 0 });
const grouping = (headers: ReturnType<typeof header>[]): GroupingOut => ({
  loaded: true, default_project: "ungrouped", headers, ready: true, reason: null, busy: false, status: "", status_error: false, conflicts: 0,
});
const rows = (list: Session[], extra: Partial<ListInput> = {}, all: Session[] = list) => groupRows({
  grouping: grouping([header("alpha")]), members: new Map([["alpha", list]]), visible: () => true, online: () => true, projects: [],
  expanded: () => false, compact: () => false, parentKey: parentIndex(all, () => MACHINE), ...extra,
});
const cards = (out: Row[]) => out.filter((r): r is Extract<Row, { type: "card" }> => r.type === "card");
const shape = (out: Row[]) => cards(out).map((r) => `${"  ".repeat(r.depth ?? 0)}${r.session.name.slice(-2)}`);

/** The list's nesting lookup with the task 467 rule, as `nestKeyOf` builds it. */
const nest = (all: Session[], teamOf?: (s: Session) => TeamSummary | undefined) => {
  const index = parentIndex(all, () => MACHINE);
  const byKey = new Map(all.map((s) => [s.key, s] as const));
  return (s: Session) => {
    const key = index(s);
    return key && dependsOnParent(s, byKey.get(key), teamOf) ? key : undefined;
  };
};
/** A team whose lead member is `lead`, optionally a sub-team of `parent`. */
const team = (id: string, lead: Session, parent = ""): TeamSummary => ({
  id, name: id, status: "running", project: "p", folder: "/p", plan_mode: "standard", lead: "lead",
  members: [{ id: "lead", role: "Lead", agent: "claude", state: "active", lead: true,
    session: { host: "", name: lead.name, run_id: lead.runId ?? "", conversation_id: lead.conversationId ?? "" } }],
  tasks: 1, accepted: 0, submitted: 0, in_review: 0, in_test: 0, attention: 0, open_proposals: 0,
  waiting_for_lead: false, pending_phase: null, updated: 0, revision: 1, parent,
  phase: 1, phase_done: 0, phase_total: 1, phases_done: 0, phases_total: 1,
});

describe("child sessions in the list", () => {
  it("nests children under their parent in rank order, several levels deep", () => {
    const out = rows([session(1), session(2, 1), session(3), session(4, 2), session(5, 1)]);
    expect(shape(out)).toEqual(["s1", "  s2", "    s4", "  s5", "s3"]);
    const lead = cards(out)[0];
    expect(lead.team).toEqual({ total: 3, working: 0, asking: 0, needsYou: 0, errors: 0, collapsed: false });
    expect(cards(out)[1]).toMatchObject({ parentKey: lead.session.key, lastChild: false });
    expect(cards(out)[3]).toMatchObject({ parentKey: lead.session.key, lastChild: true });
  });

  it("counts subagents and child sessions in one counter, and one toggle hides both (zerus-sa9qn.16)", () => {
    const subagents = [{ id: "a", name: "general-purpose", state: "working" as const, summary: "Reading", inactive: false },
      { id: "b", name: "Explore", state: "ready" as const, summary: "", inactive: false }];
    const lead = { ...session(1), subagents };
    const list = [lead, session(2, 1, { status: "working" })];
    const open = rows(list, {}, list);
    expect(cards(open)[0]).toMatchObject({ expandable: false, expanded: true, team: { total: 3, working: 2, collapsed: false } });
    expect(open.filter((r) => r.type === "child").map((r) => r.type === "child" && r.child.id)).toEqual(["a", "b"]);
    // The old subagent toggle no longer decides: only the parent's one toggle.
    const shut = rows(list, { expanded: () => true, teamCollapsed: (k) => k === "\nrun:1" }, list);
    expect(shut.map((r) => r.type)).toEqual(["card"]);
    expect(cards(shut)[0].team).toMatchObject({ total: 3, working: 2, collapsed: true });
    // A parent with only subagents gets the same counter and toggle.
    const alone = rows([lead]);
    expect(cards(alone)[0].team).toEqual({ total: 2, working: 1, asking: 0, needsYou: 0, errors: 0, collapsed: false });
    expect(rowHeight(alone.find((r) => r.type === "child")!)).toBe(ROW_HEIGHT.collapsedRow);
  });

  it("counts working descendants and collapses a parent's children without promoting them", () => {
    const out = rows([session(1), session(2, 1, { status: "working" }), session(3, 2)], { teamCollapsed: (k) => k === "\nrun:1" });
    expect(shape(out)).toEqual(["s1"]);
    expect(cards(out)[0].team).toEqual({ total: 2, working: 1, asking: 0, needsYou: 0, errors: 0, collapsed: true });
  });

  it("tells a parent which children wait for its answer and which need the person (zerus-sa9qn.3)", () => {
    const out = rows([session(1), session(2, 1, { status: "attention", quiet: true }), session(3, 1, { status: "attention" }),
      session(4, 2, { status: "attention", quiet: true }), session(5, 1, { status: "working" })]);
    expect(cards(out)[0].team).toEqual({ total: 4, working: 1, asking: 2, needsYou: 1, errors: 0, collapsed: false });
  });

  it("rolls a stopped parent's unread reply, error and request into child attention, not person-only requests (zerus-sa9qn.58)", () => {
    const out = rows([
      session(1, undefined, { state: "stopped", status: "ended" }),
      session(2, 1, { status: "ready", unread: true, needs_attention: true }),
      session(3, 1, { status: "error", needs_attention: true, needs_action: true }),
      session(4, 1, { status: "attention", attention: "approval" }),
    ]);
    // The rollup keeps child attention (the unread reply, the actionable error
    // and the pending approval) plus the error apart from it, never collapsing
    // them into an Asking-only person count.
    expect(cards(out)[0].team).toMatchObject({ asking: 0, needsYou: 3, errors: 1 });
  });

  it("counts children's errors and gives a compact parent a second line (owner 2026-11-07)", () => {
    const out = rows([session(1), session(2, 1, { status: "error" }), session(3, 1)], { compact: () => true });
    const [parent, child] = cards(out);
    expect(parent.team).toMatchObject({ total: 2, errors: 1 });
    expect(rowHeight(parent)).toBe(ROW_HEIGHT.collapsedTeam);
    expect(rowHeight(child)).toBe(ROW_HEIGHT.collapsedRow);
    expect(rowHeight(parent, true)).toBe(ROW_HEIGHT.card);
  });

  it("keeps a child at top level, naming its parent, when the parent is elsewhere or not listed", () => {
    const parent = session(1), child = session(2, 1), orphan = session(3, 9);
    const out = rows([child, orphan], {}, [parent, child, orphan]);
    expect(shape(out)).toEqual(["s2", "s3"]);
    expect(cards(out)[0].fromParent).toEqual({ name: "claude/p/s1", key: parent.key });
    expect(cards(out)[1].fromParent).toEqual({ name: "claude/p/s9", key: undefined });
  });

  it("keeps a session another one merely launched at top level, naming who started it (task 467)", () => {
    const parent = session(1), child = session(2, undefined, { parent: link(1, { source: "launch" }) });
    const out = rows([parent, child], { nestKey: nest([parent, child]) }, [parent, child]);
    expect(shape(out)).toEqual(["s1", "s2"]);
    expect(cards(out)[1].fromParent).toEqual({ name: "claude/p/s1", key: parent.key });
    expect(cards(out)[1].parentKey).toBeUndefined();
  });

  it("nests a launch that starts the lead of a sub-team of the parent's team (task 467)", () => {
    const parent = session(1), child = session(2, undefined, { parent: link(1, { source: "launch" }) });
    const all = [parent, child];
    const parentTeam = team("t1", parent), subTeam = team("t2", child, "t1");
    const teamOf = (s: Session) => (s.key === parent.key ? parentTeam : s.key === child.key ? subTeam : undefined);
    expect(shape(rows(all, { nestKey: nest(all, teamOf) }, all))).toEqual(["s1", "  s2"]);
  });

  it("nests a link a parent adopted or a person set, and one older than its source (task 467)", () => {
    for (const source of ["adopt", "manual"]) {
      const list = [session(1), session(2, undefined, { parent: link(1, { source }) })];
      expect(shape(rows(list, { nestKey: nest(list) }, list))).toEqual(["s1", "  s2"]);
    }
    const older = [session(1), session(2, 1)];
    expect(shape(rows(older, { nestKey: nest(older) }, older))).toEqual(["s1", "  s2"]);
  });

  it("never hides a session in a parent loop", () => {
    const out = rows([session(1, 2), session(2, 1), session(3, 3)]);
    expect(shape(out).map((s) => s.trim()).sort()).toEqual(["s1", "s2", "s3"]);
    expect(shape(out)[0]).toBe("s1");
  });

  it("handles a 20,000-session chain in one pass, nesting at most eight levels (zerus-x94c7)", () => {
    const chain = Array.from({ length: 20000 }, (_, i) => session(i + 1, i ? i : undefined));
    const started = performance.now();
    const out = cards(rows(chain));
    expect(performance.now() - started).toBeLessThan(3000);
    expect(out).toHaveLength(20000);
    expect(Math.max(...out.map((r) => r.depth ?? 0))).toBe(8);
    expect(out[0].team?.total).toBe(8);
    // The ninth level starts at top level again, naming its parent.
    expect(out[9]).toMatchObject({ depth: 0, fromParent: { name: "claude/p/s9" } });
  });

  it("handles a 40,000-child star in one pass (zerus-x94c7)", () => {
    const star = Array.from({ length: 40000 }, (_, i) => session(i + 1, i ? 1 : undefined));
    const started = performance.now();
    const out = cards(rows(star));
    expect(performance.now() - started).toBeLessThan(3000);
    expect(out).toHaveLength(40000);
    expect(out[0].team?.total).toBe(39999);
  });

  it("matches a parent by machine and session ID, never by name", () => {
    const parent = session(1), other = toSession("peer", "run:1", { name: "claude/p/s1", session_id: id(7) });
    const find = parentIndex([parent, other], (computer) => (computer === "" ? MACHINE : "99999999-9999-4999-8999-999999999999"));
    expect(find(session(2, 1))).toBe(parent.key);
    expect(find(session(2, 7))).toBeUndefined();
    expect(find(session(2, undefined, { parent: link(1, { machine: "99999999-9999-4999-8999-999999999999" }) }))).toBeUndefined();
  });

  it("falls back to the conversation only for a parent listed without a session ID", () => {
    const old = session(1, undefined, { session_id: undefined });
    const find = parentIndex([old], () => MACHINE);
    expect(find(session(2, undefined, { parent: link(1, { session_id: "" }) }))).toBe(old.key);
    expect(find(session(2, 1))).toBe(old.key);
    const identified = session(1);
    expect(parentIndex([identified], () => MACHINE)(session(2, undefined, { parent: link(5, { conversation_id: "c1" }) }))).toBeUndefined();
  });
});
