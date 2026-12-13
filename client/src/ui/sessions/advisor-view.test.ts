import { candidateScan } from "./session-candidates";
import { describe, expect, it, vi } from "vitest";
import type { AdvisorBinding, AdvisorWaitEvidence } from "../../bridge";
import { toSession } from "../../store/catalog";
import {
  advisorFieldOf,
  advisorOverdue,
  advisorStateLabel,
  type AdvisorLiveView,
} from "./advisor-view";
import type { Session } from "./types";

// The catalog import reads the page's location like the list model does.
vi.hoisted(() => { vi.stubGlobal("location", new URL("http://localhost/")); });

function binding(): AdvisorBinding {
  return {
    id: "11111111-2222-3333-4444-555555555555",
    machine: "node-here",
    at: 1700000000,
    authorized_by: { kind: "person" },
    advisor: {
      name: "codex/zerus-work-a5495212/advisor-review",
      session_id: "3f2a9c1d-0b4e-4d6a-9c1d-2e3f4a5b6c7d",
      agent: "codex",
      account: "advisor@example.invalid",
      run: "run-1",
      conversation: "conv-1",
      reference: "zerus://session?name=codex%2Fzerus-work-a5495212%2Fadvisor-review",
    },
  };
}

function live(
  identity: Partial<AdvisorLiveView["identity"]> = {},
  processState = "running",
  activity = "idle",
  waits: AdvisorWaitEvidence[] = [],
  run = "run-1",
): AdvisorLiveView {
  return {
    identity: {
      name: "codex/zerus-work-a5495212/advisor-review",
      agent: "codex",
      account: "advisor@example.invalid",
      ...identity,
    },
    processState,
    activity,
    run,
    waits,
  };
}

function wait(over: Partial<AdvisorWaitEvidence> = {}): AdvisorWaitEvidence {
  return {
    wait_id: "wa1",
    state: "awaiting_result",
    acknowledged: true,
    label: "advisor T-1 9d724474-4cf6-4be3-a00a-ae4b6feb064e before-report-attempt",
    task_ref: "T-1",
    attempt: "9d724474-4cf6-4be3-a00a-ae4b6feb064e",
    current_attempt: "9d724474-4cf6-4be3-a00a-ae4b6feb064e",
    binds_current_attempt: true,
    created: 1700000000,
    overdue: false,
    advisor_wait: true,
    producer_match: true,
    producer_run: "run-1",
    ...over,
  };
}

describe("advisorFieldOf", () => {
  it("shows a confirmed composer consultation until its own deadline", () => {
    const created = 1700000000;
    const turn = wait({ label: "advisor session-turn", binds_current_attempt: false,
      binds_current_turn: true, created, deadline: created + 120 });
    const advisor = live({}, "running", "busy", [turn]);
    expect(advisorFieldOf(binding(), advisor, created + 119).state).toBe("consulting");
    expect(advisorFieldOf(binding(), advisor, created + 121).state).toBe("assigned");
  });

  it("shows the explicit none for an unset binding", () => {
    expect(advisorFieldOf(null)).toEqual({ state: "none" });
    expect(advisorFieldOf(undefined)).toEqual({ state: "none" });
  });

  it("shows unresolved for a binding without a live view", () => {
    const field = advisorFieldOf(binding(), null);
    expect(field.state).toBe("unresolved");
    expect(field.identity?.name).toBe("codex/zerus-work-a5495212/advisor-review");
    expect(field.identity?.agent).toBe("codex");
    expect(field.identity?.account).toBe("advisor@example.invalid");
    expect(field.reference).toContain("zerus://session?");
  });

  it("never conflates none with unresolved", () => {
    expect(advisorFieldOf(null).state).not.toBe(advisorFieldOf(binding(), null).state);
  });

  it("shows busy while the resolved advisor works and assigned while idle", () => {
    expect(advisorFieldOf(binding(), live({}, "running", "busy")).state).toBe("busy");
    expect(advisorFieldOf(binding(), live()).state).toBe("assigned");
    expect(advisorFieldOf(binding(), live({}, "running", "")).state).toBe("assigned");
  });

  it("shows unavailable once the resolved advisor has ended or gone offline", () => {
    expect(advisorFieldOf(binding(), live({}, "exited", "idle")).state).toBe("unavailable");
    expect(advisorFieldOf(binding(), live({}, "unknown", "busy")).state).toBe("unavailable");
  });

  it("shows consulting for an acknowledged open wait bound to the current binding", () => {
    const field = advisorFieldOf(binding(), live({}, "running", "busy", [wait()]));
    expect(field.state).toBe("consulting");
    expect(field.openWait?.wait_id).toBe("wa1");
  });

  it("never shows consulting from a generic acknowledgement, a busy flag or a stale wait", () => {
    // An unacknowledged open wait is not yet consulting evidence.
    expect(
      advisorFieldOf(binding(), live({}, "running", "busy", [wait({ acknowledged: false, state: "awaiting_ack" })])).state,
    ).toBe("busy");
    // A wait of a previous run is no longer evidence: the run change
    // re-verifies the bound run and routes it to unavailable.
    const stale = advisorFieldOf(binding(), live({}, "running", "idle", [wait({ producer_match: false })]));
    expect(stale.state).toBe("unavailable");
    expect(stale.openWait?.wait_id).toBe("wa1");
    // An overdue wait applies the manual continuation path, never stays stuck.
    const overdue = advisorFieldOf(binding(), live({}, "running", "idle", [wait({ overdue: true })]));
    expect(overdue.state).toBe("assigned");
    expect(overdue.openWait?.overdue).toBe(true);
    // A wait of another producer is not this advisor's: it never changes
    // the field.
    const unrelated = advisorFieldOf(binding(), live({}, "running", "busy", [wait({ advisor_wait: false, producer_match: false })]));
    expect(unrelated.state).toBe("busy");
    expect(unrelated.openWait).toBeUndefined();
  });

  it("shows assigned with the wait unknown when the reservation no longer binds the current attempt", () => {
    // The task has a new attempt: the reservation of the previous one is no
    // longer evidence of this attempt's consultation. The state returns to
    // assigned; the wait stays visible as the explicit unknown.
    const field = advisorFieldOf(
      binding(),
      live({}, "running", "busy", [wait({ binds_current_attempt: false })]),
    );
    expect(field.state).toBe("assigned");
    expect(field.openWait?.wait_id).toBe("wa1");
    expect(field.openWait?.binds_current_attempt).toBe(false);
  });

  it("prefers the current attempt's wait over a superseded attempt's wait", () => {
    // The journal holds both waits; only the one binding the task's exact
    // current attempt is consulting evidence.
    const superseded = wait({ wait_id: "wa-old", binds_current_attempt: false });
    const current = wait({ wait_id: "wa-new", binds_current_attempt: true });
    const field = advisorFieldOf(binding(), live({}, "running", "busy", [superseded, current]));
    expect(field.state).toBe("consulting");
    expect(field.openWait?.wait_id).toBe("wa-new");
  });

  it("shows the live identity after a rename, never only the saved one", () => {
    const field = advisorFieldOf(
      binding(),
      live({ name: "codex/zerus-work-a5495212/renamed-advisor" }),
    );
    expect(field.identity?.name).toBe("codex/zerus-work-a5495212/renamed-advisor");
  });

  it("retires a wait when the live advisor changed runs, following the unavailable path", () => {
    // The wait is the bound advisor's at its bound run, but the live advisor
    // now runs at a different run: the wait is no longer consulting evidence.
    const field = advisorFieldOf(
      binding(),
      live({}, "running", "idle", [wait()], "run-2"),
    );
    expect(field.state).toBe("unavailable");
    expect(field.openWait?.wait_id).toBe("wa1");
    expect(advisorFieldOf(binding(), live({}, "running", "idle", [wait()], "")).state)
      .toBe("unavailable");
  });

  it("retires a wait when the live advisor has ended, never leaves it consulting", () => {
    const field = advisorFieldOf(
      binding(),
      live({}, "exited", "idle", [wait()]),
    );
    expect(field.state).toBe("unavailable");
    expect(field.openWait?.wait_id).toBe("wa1");
  });

  it("computes the deadline crossing from the wait's own creation time", () => {
    const created = 1700000000;
    const waitEvidence = wait({ created, overdue: false });
    // Within the 30-minute pilot deadline: not overdue.
    expect(advisorOverdue(waitEvidence, created + 30 * 60 - 1)).toBe(false);
    // Past it: overdue, even though the journal read still said otherwise.
    expect(advisorOverdue(waitEvidence, created + 30 * 60 + 1)).toBe(true);
    // A field reading past the deadline routes to the manual continuation
    // path without a new journal read.
    const field = advisorFieldOf(binding(), live({}, "running", "idle", [waitEvidence]), created + 30 * 60 + 1);
    expect(field.state).toBe("assigned");
    expect(field.openWait?.wait_id).toBe("wa1");
  });

  it("distinguishes a failed wait read from an empty journal", () => {
    // A failed read never claims the absence of a wait: the field carries the
    // failure so the interface shows it instead of an empty journal.
    const failed = advisorFieldOf(binding(), { ...live({}, "running", "idle", []), waitsFailed: true });
    expect(failed.waitsFailed).toBe(true);
    expect(failed.state).toBe("assigned");
    // A successful empty read does not.
    expect(advisorFieldOf(binding(), live({}, "running", "idle", [])).waitsFailed).toBeUndefined();
  });

  it("carries the catalog row key so the interface opens the reference", () => {
    const keyed = { ...live({}, "running", "idle", []), key: "node-here\nname:codex/zerus-work-a5495212/advisor-review" };
    const field = advisorFieldOf(binding(), keyed);
    expect(field.key).toBe("node-here\nname:codex/zerus-work-a5495212/advisor-review");
  });

  it("labels every state and keeps none distinct from unresolved", () => {
    expect(advisorStateLabel("none")).toBe("none");
    expect(advisorStateLabel("unresolved")).toBe("unresolved");
    expect(advisorStateLabel("assigned")).toBe("assigned");
    expect(advisorStateLabel("consulting")).toBe("consulting");
    expect(advisorStateLabel("busy")).toBe("busy");
    expect(advisorStateLabel("unavailable")).toBe("unavailable");
  });
});

describe("candidateScan", () => {
  const row = (computer: string, name: string): Session =>
    toSession(computer, `run:${name}`, { name, session_id: `session:${name}` }) as Session;
  const catalogOf = (entries: [string, string][]): { order: string[]; rows: Record<string, Session> } => {
    const order: string[] = [];
    const rows: Record<string, Session> = {};
    entries.forEach(([computer, name], index) => {
      const id = `${computer}\nrun:${index}`;
      order.push(id);
      rows[id] = row(computer, name);
    });
    return { order, rows };
  };

  it("finds the copied session ID and omits the requesting session", () => {
    const { order, rows } = catalogOf([["", "codex/task"], ["", "opencode/review"]]);
    rows[order[0]].sessionId = "durable-requester";
    rows[order[1]].sessionId = "durable-advisor";
    rows[order[1]].conversationId = "ses_Example";
    expect(candidateScan(order, rows, "", "ses_example", 50, undefined, "durable-requester").rows)
      .toEqual([rows[order[1]]]);
    expect(candidateScan(order, rows, "", "", 50, undefined, "durable-requester").rows)
      .toEqual([rows[order[1]]]);
  });

  it("omits archived sessions and resumes with the next candidate when a page fills", () => {
    const { order, rows } = catalogOf([["", "codex/archive"], ["", "codex/one"], ["", "claude/two"]]);
    rows[order[0]].state = "archived";
    const first = candidateScan(order, rows, "", "", 10, undefined, undefined, 1);
    expect(first.rows).toEqual([rows[order[1]]]);
    expect(candidateScan(order, rows, "", "", 10, first.cursor, undefined, 1).rows)
      .toEqual([rows[order[2]]]);
  });

  it("collects a computer's rows in arrival order, honouring the search", () => {
    const { order, rows } = catalogOf([
      ["peer", "codex/one/alpha"],
      ["", "claude/two/beta"],
      ["peer", "codex/three/gamma"],
      ["peer", "other/four/delta"],
    ]);
    expect(candidateScan(order, rows, "peer", "", 50).rows.map((s) => s.name))
      .toEqual(["codex/one/alpha", "codex/three/gamma", "other/four/delta"]);
    expect(candidateScan(order, rows, "peer", "gamma", 50).rows.map((s) => s.name))
      .toEqual(["codex/three/gamma"]);
    // The search is case-insensitive on the caller's lowercased needle.
    expect(candidateScan(order, rows, "peer", "delta", 50).rows.map((s) => s.name))
      .toEqual(["other/four/delta"]);
    // The whole catalog fits one page: the scan reports its end, with no
    // cursor left to advance.
    const whole = candidateScan(order, rows, "peer", "", 50);
    expect(whole.done).toBe(true);
    expect(whole.cursor).toBeUndefined();
  });

  it("bounds the rows read per page, never the matches collected", () => {
    // A sparse catalog: many entries, only a few on the searched computer.
    // Each page must stop at the read bound instead of visiting every entry.
    const entries: [string, string][] = [];
    for (let index = 0; index < 5_000; index += 1) {
      entries.push([index % 50 === 0 ? "peer" : "other", `agent/project/${index}`]);
    }
    const { order, rows } = catalogOf(entries);
    // The bound is 100: with entries mostly on `other`, a `peer` search reads
    // at most the bound's rows per page and collects the sparse matches within them.
    const found = candidateScan(order, rows, "peer", "", 100);
    expect(found.rows.length).toBeLessThanOrEqual(2);
    expect(found.done).toBe(false);
    // The bound caps the reads: a no-match computer returns nothing without
    // visiting the whole catalog.
    expect(candidateScan(order, rows, "absent", "", 100).rows).toEqual([]);
    // A larger bound reaches further into the same catalog in one page.
    const wide = candidateScan(order, rows, "peer", "", 5_000);
    expect(wide.rows.length).toBe(100);
    expect(wide.done).toBe(true);
  });

  it("reaches a match beyond the first page by advancing the cursor", () => {
    // A catalog deeper than one page whose only match sits past the first
    // page's read bound: only an advancing cursor reaches it.
    const entries: [string, string][] = [];
    for (let index = 0; index < 1_000; index += 1) entries.push(["peer", `agent/project/${index}`]);
    entries.push(["peer", "agent/project/the-match"]);
    const { order, rows } = catalogOf(entries);
    // The first page reads its bound of global rows and stops before the match.
    const first = candidateScan(order, rows, "peer", "the-match", 600);
    expect(first.rows).toEqual([]);
    expect(first.done).toBe(false);
    expect(first.cursor).toEqual({ key: order[599], index: 599 });
    // Advancing from the cursor reaches the match anywhere in the catalog,
    // and the scan then reports its end.
    const second = candidateScan(order, rows, "peer", "the-match", 600, first.cursor);
    expect(second.rows.map((s) => s.name)).toEqual(["agent/project/the-match"]);
    expect(second.done).toBe(true);
    expect(second.cursor).toBeUndefined();
  });

  it("pages cumulatively without repeating or dropping a row", () => {
    // Walking the whole catalog page by page collects every scoped match
    // exactly once, in arrival order.
    const entries: [string, string][] = [];
    for (let index = 0; index < 250; index += 1) entries.push([index % 2 === 0 ? "peer" : "other", `agent/project/${index}`]);
    const { order, rows } = catalogOf(entries);
    const collected: Session[] = [];
    let cursor: ReturnType<typeof candidateScan>["cursor"];
    let done = false;
    let pages = 0;
    while (!done) {
      const page = candidateScan(order, rows, "peer", "", 60, cursor);
      collected.push(...page.rows);
      cursor = page.cursor;
      done = page.done;
      pages += 1;
    }
    expect(pages).toBe(5);
    expect(collected.map((s) => s.name))
      .toEqual(entries.filter(([computer]) => computer === "peer").map(([, name]) => name));
    expect(new Set(collected.map((s) => s.key)).size).toBe(collected.length);
  });

  it("restarts safely from a cursor row the catalog no longer holds", () => {
    const entries: [string, string][] = [];
    for (let index = 0; index < 5_000; index += 1) {
      entries.push([index % 50 === 0 ? "peer" : "other", `agent/project/${index}`]);
    }
    const { order, rows } = catalogOf(entries);
    // A removed cursor row cannot be located: the scan restarts from the
    // beginning, and the bound still caps that page's reads — it visits the
    // same bounded first page, never the whole catalog.
    const restarted = candidateScan(order, rows, "peer", "", 100, { key: "peer\nrun:removed", index: 99 });
    expect(restarted.rows).toEqual(candidateScan(order, rows, "peer", "", 100).rows);
    expect(restarted.done).toBe(false);
  });
});
