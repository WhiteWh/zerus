import { describe, expect, it, vi } from "vitest";
import { batch, createComputed, createRoot } from "solid-js";
import { agentKind, createCatalog, firstComputerRows, rowId, statusOf, toSession } from "./catalog";
import { createRowDensity } from "./rowDensity";
import { createMarks, marks as appMarks } from "./marks";
import { emptyBatch, type Batch, type RowOut, type ViewRow } from "../types";
import { createTerminal, type TerminalPort } from "./terminal";

const view = (name: string, extra: Partial<ViewRow> = {}): ViewRow => ({
  name, title: name.split("/").pop(), agent: "claude", status: "ready", phase: "idle", attention: false, unread: false,
  machine: "workstation", project: "sample-project", folder: "/home/example/sample-project", branch: "main",
  model: "opus", effort: "high", summary: "", updated_at: 1_790_000_000, ...extra,
});
const row = (key: string, name: string, extra: Partial<ViewRow> = {}, computer = ""): RowOut => ({ computer, key, row: view(name, extra) });
const batchOf = (part: Partial<Batch>): Batch => ({ ...emptyBatch(), ...part });

it("keeps the first machine labels through appends, late hosts and coalesced replacements", () => {
  createRoot(dispose => {
    const { catalog, orderChange, applyBatch } = createCatalog();
    const first = firstComputerRows(catalog, orderChange);
    const labels: string[][] = [];
    createComputed(() => { labels.push(Array.from(first().values(), s => s.machine)); });
    const a = row("run:1", "claude/sample/one", { machine: "one" });
    const b = row("run:2", "claude/sample/two", { machine: "two" });
    const c = row("run:1", "claude/sample/peer", { machine: "other" }, "peer");
    const add = (...upserts: RowOut[]) => applyBatch(batchOf({ upserts }));
    add(a);
    const initial = first();
    add(b);
    expect(first()).toBe(initial);
    add(c);
    add(row(a.key, a.row.name, { machine: "renamed" }));
    applyBatch(batchOf({ removes: [a] }));
    batch(() => {
      applyBatch(batchOf({ replaces: [{ computer: "", rows: [] }] }));
      add(a);
    });
    expect(labels).toEqual([[], ["one"], ["one", "other"], ["renamed", "other"], ["two", "other"], ["other", "one"]]);
    expect(first().get("")).toBe(catalog.rows["\nrun:1"]);
    dispose();
  });
});

it("keeps sparse rows reactive when optional fields first appear and then disappear", () => {
  const { catalog, applyBatch } = createCatalog();
  const initial = row("run:1", "claude/sample/one");
  applyBatch(batchOf({ upserts: [initial] }));
  const live = catalog.rows["\nrun:1"];
  expect(Object.hasOwn(live, "launchId")).toBe(false);
  const seen: unknown[] = [];
  createRoot(dispose => {
    createComputed(() => { seen.push([live.launchId, live.backgroundJobs, live.gitWorktree]); });
    applyBatch(batchOf({ upserts: [row("run:1", initial.row.name, {
      launch_id: "new", background: 0, git_worktree: false,
    })] }));
    applyBatch(batchOf({ replaces: [{ computer: "", rows: [initial] }] }));
    expect(catalog.rows["\nrun:1"]).toBe(live);
    dispose();
  });
  expect(seen).toEqual([[undefined, undefined, undefined], ["new", 0, false], [undefined, undefined, undefined]]);
});

it("preserves real watch-row empty conversation DATA for Terminal while other consumers stay unchanged", async () => {
  for (const value of ["", "cid", undefined, null, 42]) {
    const s = toSession("", "sample", view("claude/sample/review", { run_id: "run", conversation_id: value } as Partial<ViewRow>));
    expect(s.conversationId).toBe(value === "cid" ? "cid" : undefined);
    expect(s.terminalConversationId).toBe(typeof value === "string" ? value : undefined);
    const images: unknown[] = [];
    const port: TerminalPort = {
      connect: async () => ({ generation: 1, status: "connected", reused: false }),
      disconnect: async () => null, retarget: async () => true, write: async () => {}, resize: async () => {}, ack() {}, shown() {},
      pasteImage: async (...args) => { images.push(args); },
    };
    const t = createTerminal(port, undefined, { hidden: () => false, onChange: () => () => {} });
    // This is SessionDetail's actual optional-data mapping, never ?? "".
    await t.setTarget({ computer: s.computer, name: s.name, run_id: s.runId ?? "", machine: s.machine,
      conversation_id: s.terminalConversationId ?? s.conversationId },
    { supported: true, available: true, reason: "", idle: "", connecting: "", disconnected: "" });
    const screen = { write: (_bytes: Uint8Array, done: () => void) => done(), reset() {}, size: () => ({ cols: 80, rows: 24 }) };
    t.show(screen); for (let i = 0; i < 10; i++) await Promise.resolve();
    const lease = t.captureImage(screen);
    expect(!!lease).toBe(typeof value === "string");
    await lease?.paste(new Uint8Array([1]));
    expect(images).toHaveLength(typeof value === "string" ? 1 : 0);
    if (images.length) expect((images[0] as unknown[])[2]).toMatchObject({ conversation_id: value });
  }
});

it("resolves Activity links across renames and drops ambiguous, removed and replaced identities", () => {
  const { applyBatch, activityTarget } = createCatalog();
  const first = row("run:x", "a", { conversation_id: "c" });
  applyBatch(batchOf({ upserts: [first] }));
  expect(activityTarget("", "a")?.catalogKey).toBe("run:x");
  applyBatch(batchOf({ upserts: [row("run:x", "b", { conversation_id: "c" })] }));
  expect(activityTarget("", "a")).toBeUndefined();
  expect(activityTarget("", "a", "c")?.name).toBe("b");
  applyBatch(batchOf({ upserts: [row("run:y", "b", { conversation_id: "c" }, "peer")] }));
  expect(activityTarget("", "b", "c", "", true)).toBeUndefined();
  expect(activityTarget("", "b", "c")?.computer).toBe("");
  applyBatch(batchOf({ removes: [{ key: "run:x", computer: "", reason: "archived" }] }));
  expect(activityTarget("", "b", "c")).toBeUndefined();
  expect(activityTarget("", "a", "c", "", true)?.computer).toBe("peer");
  applyBatch(batchOf({ upserts: [row("run:y", "b", { conversation_id: "other" }, "peer")] }));
  expect(activityTarget("", "b", "c", "", true)).toBeUndefined();
});

describe("applyBatch", () => {
  it("Task 235: marks a computer's cached rows stale until its live listing replaces them", () => {
    createRoot((dispose) => {
      const { catalog, applyBatch } = createCatalog();
      applyBatch(batchOf({ replaces: [{ computer: "", rows: [row("run:a", "codex/p/a"), row("run:old", "codex/p/old")] }], stale: { "": 1_790_000_000 } }));
      expect(catalog.stale[""]).toBe(1_790_000_000);
      expect(catalog.order).toHaveLength(2);
      applyBatch(batchOf({ replaces: [{ computer: "", rows: [row("run:a", "codex/p/a")] }], stale: { "": null } }));
      expect("" in catalog.stale).toBe(false);
      expect(catalog.order).toEqual([rowId("", "run:a")]);
      dispose();
    });
  });
  it("refreshes section density on key changes including in-place array reconciliation", () => {
    createRoot(dispose => {
      const { sectionDensity, applyBatch } = createCatalog();
      const hash = "a".repeat(64), other = "b".repeat(64);
      const density = createRowDensity({
        sectionDensity, keys: () => { throw new Error("per-row identity subscription"); },
        stored: () => [hash], ready: new Promise(() => {}), save: async () => true,
      });
      const update = (compact_keys?: [string, string], name = "a") =>
        applyBatch(batchOf({ upserts: [row("run:a", name, { compact_keys })] }));
      update();
      const seen: boolean[] = [];
      createComputed(() => { seen.push(density.section()("\nrun:a")); });
      update([hash, hash]);
      update([hash, hash], "renamed");
      update([other, other]);
      update([other, hash]);
      update();
      expect(seen).toEqual([false, true, false, true, false]);
      dispose();
    });
  });

  it("retains row identity and order while a service source reconnects", () => {
    createRoot((dispose) => {
      const { catalog, applyBatch } = createCatalog();
      applyBatch(batchOf({
        upserts: [row("run:a", "codex/p/a"), row("run:b", "codex/p/b")],
        computers: [{ computer: "", status: "live", attempt: 0 }],
      }));
      const a = catalog.rows[rowId("", "run:a")], b = catalog.rows[rowId("", "run:b")];
      const order = [...catalog.order];
      applyBatch(batchOf({ computers: [{ computer: "", status: "reconnecting", attempt: 1 }] }));
      expect(catalog.order).toEqual(order);
      expect(catalog.rows[rowId("", "run:a")]).toBe(a);
      expect(catalog.rows[rowId("", "run:b")]).toBe(b);
      expect(catalog.computers[""].status).toBe("reconnecting");
      dispose();
    });
  });
  it("keeps sh as Qt's Shell presentation rather than a Claude provider", () => {
    expect(agentKind("sh")).toBe("sh"); expect(agentKind("SH")).toBe("sh");
    const shell = toSession("", "run:shell", view("sh/example/probe", { agent: "sh", model: "", effort: null }));
    expect(shell.agent).toBe("sh"); expect(shell.cmd).toBe("sh"); expect(shell.model).toBe("");
    for (const provider of ["claude", "codex", "kimi", "cursor", "opencode", "deepseek"] as const) expect(agentKind(provider)).toBe(provider);
    expect(agentKind("dsh")).toBe("deepseek");
  });
  it("updates a linked worktree chip and clears it when later metadata is absent", () => {
    const c = createCatalog();
    c.applyBatch(batchOf({ upserts: [row("run:chip", "codex/sample/one", { worktree: "api-work" })] }));
    expect(c.catalog.rows["\nrun:chip"].worktree).toBe("api-work");
    c.applyBatch(batchOf({ upserts: [row("run:chip", "codex/sample/one")] }));
    expect(c.catalog.rows["\nrun:chip"].worktree).toBeUndefined();
  });
  it("keeps verified Rust density keys without reconstructing them from display fields", () => {
    const hashes: [string, string] = ["a".repeat(64), "b".repeat(64)];
    const s=toSession("peer-fixture","run:fixture",view("codex/sample/fixture",{compact_keys:hashes}));
    expect(s.compactKeys).toEqual(hashes);
    expect(toSession("peer-fixture","run:older",view("older")).compactKeys).toBeUndefined();
  });
  it("keeps the identity of unchanged rows and updates a changed row in place", () => {
    createRoot((dispose) => {
      const { catalog, applyBatch } = createCatalog();
      applyBatch(batchOf({ replaces: [{ computer: "", rows: [row("run:a", "claude/sample-project/a"), row("run:b", "claude/sample-project/b")] }] }));
      const a = catalog.rows[rowId("", "run:a")];
      const b = catalog.rows[rowId("", "run:b")];
      let aReads = 0;
      createComputed(() => { void catalog.rows[rowId("", "run:a")].summary; aReads++; });
      aReads = 0;

      applyBatch(batchOf({ upserts: [row("run:b", "claude/sample-project/b", { summary: "Bash: cargo test", status: "working", phase: "tool" })] }));

      expect(catalog.rows[rowId("", "run:a")]).toBe(a);
      expect(catalog.rows[rowId("", "run:b")]).toBe(b);
      expect(b.summary).toBe("Bash: cargo test");
      expect(b.status).toBe("working");
      expect(b.caption).toBe("Using a tool");
      expect(aReads).toBe(0);
      expect(catalog.order).toEqual([rowId("", "run:a"), rowId("", "run:b")]);
      dispose();
    });
  });

  it("replaces one computer's rows in one update without an empty list in between", () => {
    createRoot((dispose) => {
      const { catalog, applyBatch } = createCatalog();
      applyBatch(batchOf({
        replaces: [
          { computer: "", rows: [row("run:a", "claude/p/a"), row("run:b", "claude/p/b")] },
          { computer: "mac", rows: [row("run:m", "codex/p/m", {}, "mac")] },
        ],
      }));
      const kept = catalog.rows[rowId("", "run:b")];
      const mac = catalog.rows[rowId("mac", "run:m")];
      const seen: number[] = [];
      createComputed(() => seen.push(catalog.order.length));
      seen.length = 0;

      applyBatch(batchOf({ replaces: [{ computer: "", rows: [row("run:b", "claude/p/b"), row("run:c", "claude/p/c")] }] }));

      expect(seen).toEqual([3]);
      expect(Object.keys(catalog.rows).sort()).toEqual([rowId("", "run:b"), rowId("", "run:c"), rowId("mac", "run:m")].sort());
      expect(catalog.rows[rowId("", "run:a")]).toBeUndefined();
      expect(catalog.rows[rowId("", "run:b")]).toBe(kept);
      expect(catalog.rows[rowId("mac", "run:m")]).toBe(mac);
      expect(catalog.order).toEqual([rowId("", "run:b"), rowId("mac", "run:m"), rowId("", "run:c")]);
      dispose();
    });
  });

  it("removes rows and carries a replaced run's selection to the new run of the same name", () => {
    createRoot((dispose) => {
      const { catalog, applyBatch, onReplaced } = createCatalog();
      applyBatch(batchOf({ replaces: [{ computer: "", rows: [row("run:old", "claude/p/review"), row("run:x", "claude/p/x")] }] }));
      const moves: [string, string][] = [];
      onReplaced((from, to) => moves.push([from, to]));

      applyBatch(batchOf({ removes: [{ computer: "", key: "run:old", reason: "replaced" }, { computer: "", key: "run:x", reason: "archived" }] }));
      expect(catalog.order).toEqual([]);
      applyBatch(batchOf({ upserts: [row("run:new", "claude/p/review")] }));

      expect(moves).toEqual([[rowId("", "run:old"), rowId("", "run:new")]]);
      expect(catalog.order).toEqual([rowId("", "run:new")]);
      dispose();
    });
  });

  it("attaches only the marks it is given, never retargeting the app's", () => {
    const appAttach = vi.spyOn(appMarks, "attach");
    createCatalog();
    expect(appAttach).not.toHaveBeenCalled();
    const own = createMarks({ attentionMarks: async () => ({ marks: {}, replies: {} }), updateAttentionMarks: async () => {}, queueReadMarks: async () => [], pendingReadMarks: async () => [] }, { load: () => [], save: () => {} });
    const ownAttach = vi.spyOn(own, "attach");
    createCatalog(own);
    expect(ownAttach).toHaveBeenCalledTimes(1);
    appAttach.mockRestore();
  });

  it("carries a known conversation's resumed run through a coalesced full catalog", () => {
    const c = createCatalog(), moves: [string, string][] = [];
    c.applyBatch(batchOf({ upserts: [row("run:old", "claude/p/review", { run_id: "old", conversation_id: "conversation", state: "paused" })] }));
    c.onReplaced((from, to) => moves.push([from, to]));
    c.applyBatch(batchOf({ replaces: [{ computer: "", rows: [row("run:new", "claude/p/review", { run_id: "new", conversation_id: "conversation", state: "running" })] }] }));
    expect(moves).toEqual([["\nrun:old", "\nrun:new"]]);
  });

  it("hands selection to a successor published before the replaced removal in a later batch", () => {
    const c = createCatalog(), moves: [string, string][] = [];
    c.applyBatch(batchOf({ upserts: [row("run:old", "claude/p/review", { run_id: "old", conversation_id: "conversation", state: "paused" })] }));
    c.onReplaced((from, to) => moves.push([from, to]));
    c.applyBatch(batchOf({ upserts: [row("run:new", "claude/p/review", { run_id: "new", conversation_id: "conversation", state: "running" })] }));
    expect(moves).toEqual([]);
    c.applyBatch(batchOf({ removes: [{ computer: "", key: "run:old", reason: "replaced" }] }));
    expect(moves).toEqual([["\nrun:old", "\nrun:new"]]);
  });

  it.each([{ conversation_id: "different" }, { conversation_id: "" }, { state: "archived" }, { run_id: "" }])(
    "does not infer a resumed run from unknown or different identity: %j", (changed) => {
      const c = createCatalog(), moves: unknown[] = [];
      c.applyBatch(batchOf({ upserts: [row("run:old", "claude/p/review", { run_id: "old", conversation_id: "conversation", state: "paused" })] }));
      c.onReplaced((...move) => moves.push(move));
      c.applyBatch(batchOf({ replaces: [{ computer: "", rows: [row("run:new", "claude/p/review", { run_id: "new", conversation_id: "conversation", state: "running", ...changed })] }] }));
      expect(moves).toEqual([]);
    });

  it("refuses ambiguous full-catalog successors and preserves an explicit handoff delivered before a full catalog", () => {
    const c = createCatalog(), moves: [string, string][] = [];
    c.applyBatch(batchOf({ upserts: [row("run:old", "claude/p/review", { run_id: "old", conversation_id: "conversation", state: "paused" })] }));
    c.onReplaced((from, to) => moves.push([from, to]));
    const next = row("run:new", "claude/p/review", { run_id: "new", conversation_id: "conversation", state: "running" });
    c.applyBatch(batchOf({ replaces: [{ computer: "", rows: [next, row("run:other", "claude/p/review", { run_id: "other", conversation_id: "conversation", state: "running" })] }] }));
    expect(moves).toEqual([]);
    c.applyBatch(batchOf({ removes: [{ computer: "", key: "run:new", reason: "replaced" }] }));
    c.applyBatch(batchOf({ replaces: [{ computer: "", rows: [row("run:last", "claude/p/review", { run_id: "last", conversation_id: "different", state: "running" })] }] }));
    expect(moves).toContainEqual(["\nrun:new", "\nrun:last"]);
  });

  // The background service journal keeps only each key's final row, so its
  // deltas and reconnect baselines remove keys without a reason (zerus-uutz).
  const paused = () => row("run:old", "claude/p/review", { run_id: "old", conversation_id: "conversation", state: "paused" });
  const resumed = (extra: Partial<ViewRow> = {}) => row("run:new", "claude/p/review", { run_id: "new", conversation_id: "conversation", state: "running", ...extra });
  it.each([
    ["restored replaced reason after its successor, in one batch", [{ upserts: [resumed()], removes: [{ computer: "", key: "run:old", reason: "replaced" }] }]],
    ["no reason, successor first in one batch", [{ upserts: [resumed()], removes: [{ computer: "", key: "run:old", reason: null }] }]],
    ["no reason, removal first, successor in a later batch", [{ removes: [{ computer: "", key: "run:old", reason: null }] }, { upserts: [resumed()] }]],
    ["no reason, successor in an earlier batch, removal later", [{ upserts: [resumed()] }, { removes: [{ computer: "", key: "run:old" }] }]],
  ] as [string, Partial<Batch>[]][])("carries selection across a service resume: %s", (_, batches) => {
    const c = createCatalog(), moves: [string, string][] = [];
    c.applyBatch(batchOf({ upserts: [paused()] }));
    c.onReplaced((from, to) => moves.push([from, to]));
    for (const part of batches) c.applyBatch(batchOf(part));
    expect(moves).toEqual([["\nrun:old", "\nrun:new"]]);
    expect(c.catalog.order).toEqual(["\nrun:new"]);
  });

  it.each([
    ["a different conversation", { conversation_id: "different" }],
    ["an unknown conversation", { conversation_id: "" }],
    ["an archived row", { state: "archived" }],
    ["an unknown run", { run_id: "" }],
    ["the same run", { run_id: "old" }],
  ] as [string, Partial<ViewRow>][])("does not infer a reasonless successor from %s in either order", (_, changed) => {
    for (const order of [0, 1]) {
      const c = createCatalog(), moves: unknown[] = [];
      c.applyBatch(batchOf({ upserts: [paused()] }));
      c.onReplaced((...move) => moves.push(move));
      const removal = batchOf({ removes: [{ computer: "", key: "run:old", reason: null }] }), successor = batchOf({ upserts: [resumed(changed)] });
      for (const part of order ? [removal, successor] : [successor, removal]) c.applyBatch(part);
      expect(moves).toEqual([]);
    }
  });

  it("keeps explicit removal reasons, ambiguous successors and expired removals from a reasonless handoff", () => {
    for (const reason of ["ended", "archived", "forgotten"]) {
      const c = createCatalog(), moves: unknown[] = [];
      c.applyBatch(batchOf({ upserts: [paused()] }));
      c.onReplaced((...move) => moves.push(move));
      c.applyBatch(batchOf({ removes: [{ computer: "", key: "run:old", reason }] }));
      c.applyBatch(batchOf({ upserts: [resumed()] }));
      expect(moves).toEqual([]);
    }
    const ambiguous = createCatalog(), moves: unknown[] = [];
    ambiguous.applyBatch(batchOf({ upserts: [paused()] }));
    ambiguous.onReplaced((...move) => moves.push(move));
    ambiguous.applyBatch(batchOf({ upserts: [resumed(), row("run:other", "claude/p/review", { run_id: "other", conversation_id: "conversation", state: "running" })] }));
    ambiguous.applyBatch(batchOf({ removes: [{ computer: "", key: "run:old", reason: null }] }));
    expect(moves).toEqual([]);
    vi.useFakeTimers();
    try {
      const late = createCatalog();
      late.applyBatch(batchOf({ upserts: [paused()] }));
      late.onReplaced((...move) => moves.push(move));
      late.applyBatch(batchOf({ removes: [{ computer: "", key: "run:old", reason: null }] }));
      vi.advanceTimersByTime(10_001);
      late.applyBatch(batchOf({ upserts: [resumed()] }));
      expect(moves).toEqual([]);
    } finally { vi.useRealTimers(); }
  });

  it("records computer status", () => {
    createRoot((dispose) => {
      const { catalog, applyBatch } = createCatalog();
      applyBatch(batchOf({ computers: [{ computer: "mac", status: "reconnecting", attempt: 2 }] }));
      expect(catalog.computers.mac).toEqual({ id: "mac", status: "reconnecting", attempt: 2 });
      dispose();
    });
  });
});

describe("sessionRowId", () => {
  it("indexes each durable identity once, first arrival winning, by computer", () => {
    createRoot((dispose) => {
      const { applyBatch, sessionRowId } = createCatalog();
      applyBatch(batchOf({
        upserts: [
          row("run:a", "codex/p/a", { session_id: "sid-a", conversation_id: "conv-a" }),
          row("run:b", "codex/p/b", { session_id: "sid-b", conversation_id: "conv-b" }),
          // The same identity on a peer computer is a separate entry.
          row("run:peer", "codex/p/peer", { session_id: "sid-a", conversation_id: "conv-a" }, "peer"),
          // A row without a durable session ID is not indexed.
          row("run:c", "codex/p/c", { conversation_id: "conv-c" }),
          // A duplicate identity on this computer: the first arrival wins.
          row("run:a2", "codex/p/a-renamed", { session_id: "sid-a", conversation_id: "conv-a" }),
        ],
        computers: [
          { computer: "", status: "live", attempt: 0 },
          { computer: "peer", status: "live", attempt: 0 },
        ],
      }));
      const index = sessionRowId();
      expect(index.get("\nsid-a\nconv-a")).toBe(rowId("", "run:a"));
      expect(index.get("\nsid-b\nconv-b")).toBe(rowId("", "run:b"));
      expect(index.get("peer\nsid-a\nconv-a")).toBe(rowId("peer", "run:peer"));
      // Only the three distinct durable identities are indexed: the
      // session-ID-less row is skipped and the duplicate does not replace the
      // first arrival.
      expect(index.size).toBe(3);
      expect([...index.values()]).not.toContain(rowId("", "run:c"));
      expect([...index.values()]).not.toContain(rowId("", "run:a2"));
      dispose();
    });
  });
  it("re-indexes when the catalog changes", () => {
    createRoot((dispose) => {
      const { applyBatch, sessionRowId } = createCatalog();
      applyBatch(batchOf({
        upserts: [row("run:a", "codex/p/a", { session_id: "sid-a", conversation_id: "conv-a" })],
        computers: [{ computer: "", status: "live", attempt: 0 }],
      }));
      const first = sessionRowId();
      expect(first.get("\nsid-a\nconv-a")).toBe(rowId("", "run:a"));
      expect(first.size).toBe(1);
      // A later batch that adds a row is indexed by the next read; the earlier
      // snapshot is unchanged.
      applyBatch(batchOf({
        upserts: [row("run:b", "codex/p/b", { session_id: "sid-b", conversation_id: "conv-b" })],
      }));
      expect(sessionRowId().get("\nsid-b\nconv-b")).toBe(rowId("", "run:b"));
      expect(sessionRowId().size).toBe(2);
      expect(first.size).toBe(1);
      dispose();
    });
  });
  it("does not rebuild the index for an unrelated revision", () => {
    createRoot((dispose) => {
      const { applyBatch, sessionRowId, revision } = createCatalog();
      applyBatch(batchOf({
        upserts: [row("run:a", "codex/p/a", { session_id: "sid-a", conversation_id: "conv-a" })],
        computers: [{ computer: "", status: "live", attempt: 0 }],
      }));
      const first = sessionRowId();
      const rev = revision();
      // A computer status change bumps the catalog's revision like any batch,
      // but touches no indexed row's identity.
      applyBatch(batchOf({ computers: [{ computer: "", status: "reconnecting", attempt: 1 }] }));
      expect(revision()).toBe(rev + 1);
      // The index is the same snapshot: an unrelated revision never rebuilds it.
      expect(sessionRowId()).toBe(first);
      // An identity change does rebuild it — into a new snapshot that keeps
      // the indexed row's place, while the earlier snapshot stays stable.
      applyBatch(batchOf({
        upserts: [row("run:b", "codex/p/b", { session_id: "sid-b", conversation_id: "conv-b" })],
      }));
      const second = sessionRowId();
      expect(second).not.toBe(first);
      expect(second.size).toBe(2);
      expect(second.get("\nsid-a\nconv-a")).toBe(rowId("", "run:a"));
      expect(first.size).toBe(1);
      dispose();
    });
  });
  it("moves a row that takes a new durable identity", () => {
    createRoot((dispose) => {
      const { applyBatch, sessionRowId } = createCatalog();
      applyBatch(batchOf({
        upserts: [
          row("run:a", "codex/p/a", { session_id: "sid-a", conversation_id: "conv-a" }),
          row("run:a2", "codex/p/a2", { session_id: "sid-a", conversation_id: "conv-a" }),
        ],
      }));
      expect(sessionRowId().get("\nsid-a\nconv-a")).toBe(rowId("", "run:a"));
      // The same row reports a different durable identity: the old key loses
      // it and its next arrival stays, the new one takes the row.
      applyBatch(batchOf({
        upserts: [row("run:a", "codex/p/a", { session_id: "sid-b", conversation_id: "conv-b" })],
      }));
      const moved = sessionRowId();
      expect(moved.get("\nsid-a\nconv-a")).toBe(rowId("", "run:a2"));
      expect(moved.get("\nsid-b\nconv-b")).toBe(rowId("", "run:a"));
      dispose();
    });
  });
  it("promotes the next arrival when the indexed first one is removed", () => {
    createRoot((dispose) => {
      const { applyBatch, sessionRowId } = createCatalog();
      applyBatch(batchOf({
        upserts: [
          row("run:a", "codex/p/a", { session_id: "sid-a", conversation_id: "conv-a" }),
          row("run:a2", "codex/p/a2", { session_id: "sid-a", conversation_id: "conv-a" }),
        ],
      }));
      expect(sessionRowId().get("\nsid-a\nconv-a")).toBe(rowId("", "run:a"));
      // The first arrival is removed: the next arrival of the identity wins,
      // exactly as an ordered scan's first match would.
      applyBatch(batchOf({ removes: [{ computer: "", key: "run:a", reason: null }] }));
      expect(sessionRowId().get("\nsid-a\nconv-a")).toBe(rowId("", "run:a2"));
      dispose();
    });
  });
  it("keeps the catalog's arrival order when a row takes a held identity", () => {
    createRoot((dispose) => {
      const { applyBatch, sessionRowId } = createCatalog();
      applyBatch(batchOf({
        upserts: [
          row("run:x", "codex/p/x", { session_id: "sid-x", conversation_id: "conv-x" }),
          row("run:y", "codex/p/y", { session_id: "sid-k", conversation_id: "conv-k" }),
        ],
      }));
      expect(sessionRowId().get("\nsid-k\nconv-k")).toBe(rowId("", "run:y"));
      // The earlier-arrived row takes the held identity: the catalog's
      // arrival order — not the identity's own arrival — decides the first
      // match, as an ordered scan's first match did.
      applyBatch(batchOf({
        upserts: [row("run:x", "codex/p/x", { session_id: "sid-k", conversation_id: "conv-k" })],
      }));
      const index = sessionRowId();
      expect(index.get("\nsid-k\nconv-k")).toBe(rowId("", "run:x"));
      expect(index.get("\nsid-x\nconv-x")).toBeUndefined();
      dispose();
    });
  });
});

describe("toSession", () => {
  it("carries the background count independently of the presentation status", () => {
    expect(toSession("", "run:a", view("a", { status: "paused", background: 3, activity: "idle", phase: "idle" })).backgroundJobs).toBe(3);
    expect(toSession("", "run:a", view("a")).backgroundJobs).toBeUndefined();
  });
  it("takes bulk lifecycle from the row, else from the agent", () => {
    expect(toSession("", "k", view("a", { agent: "claude" })).bulkLifecycle).toBe(true);
    expect(toSession("", "k", view("a", { agent: "opencode" })).bulkLifecycle).toBe(false);
    expect(toSession("", "k", view("a", { agent: "opencode", bulk_lifecycle_supported: true })).bulkLifecycle).toBe(true);
    expect(toSession("", "k", view("a", { agent: "claude", bulk_lifecycle_supported: false })).bulkLifecycle).toBe(false);
  });
  it("reads the canonical folder only when the core sends one (view.rs skips an empty one)", () => {
    const sent = toSession("", "k", view("a", { cwd_canonical: "/srv/example/project", git_root: "/srv/example/project" }));
    expect([sent.cwdCanonical, sent.gitRoot]).toEqual(["/srv/example/project", "/srv/example/project"]);
    const absent = toSession("", "k", view("a", { git_root: "" }));
    expect([absent.cwdCanonical, absent.gitRoot]).toEqual(["", ""]);
  });
  it("derives the presentation status from status kinds and raw phases", () => {
    expect(statusOf(view("a", { status: "working" }))).toBe("working");
    expect(statusOf(view("a", { status: "", phase: "approval" }))).toBe("attention");
    expect(statusOf(view("a", { status: "busy", phase: "" }))).toBe("working");
    expect(statusOf(view("a", { status: "", phase: "tool" }))).toBe("working");
    expect(statusOf(view("a", { attention: true }))).toBe("attention");
    expect(toSession("", "run:a", view("a", { unread: true })).caption).toBe("New reply");
    expect(toSession("", "run:a", view("a", { status: "Retry in 5 s", phase: "" })).caption).toBe("Retry in 5 s");
    expect(toSession("", "run:a", view("claude/p/a", { title: "" })).title).toBe("claude/p/a");
    // The core's own fields: its caption, the attention reason and the run identity for follow.
    const asking = toSession("", "run:a", view("a", { status: "attention", attention: "question", caption: "Needs input", run_id: "a", conversation_id: "c", turn_started: 5 }));
    expect([asking.status, asking.attention, asking.caption, asking.runId, asking.conversationId, asking.turnStarted]).toEqual(["attention", "question", "Needs input", "a", "c", 5]);
  });

  it("copies what the actions read as flat values, never the core's row", () => {
    const s = toSession("", "run:a", view("dsh/sample-project/a", {
      agent: "deepseek", state: "paused", tracked: true, resumable: true, activity: "idle", process_state: "exited", archive_id: null,
      reply_id: "r1", attention_signature: "s1", shared_read: true, allowed_actions: ["resume", "rename"],
      action_reasons: { archive: "No archive", terminate: "Use Pause", forget: "No forget", pause: "Not live" },
    }));
    expect(s).toMatchObject({
      agent: "deepseek", cmd: "deepseek", state: "paused", tracked: true, resumable: true, activity: "idle", processState: "exited",
      archiveId: undefined, replyId: "r1", attentionSignature: "s1", sharedRead: true, allowed: "resume rename",
      archiveReason: "No archive", terminateReason: "Use Pause", forgetReason: "No forget",
    });
    expect(Object.entries(s).filter(([key]) => key !== "subagents").some(([, v]) => typeof v === "object" && v !== null)).toBe(false);
    expect(s.subagents).toBeUndefined();
    expect(toSession("", "run:a", view("a", { allowed_actions: null })).allowed).toBeUndefined();
    expect(toSession("", "run:a", view("a", { allowed_actions: [] })).allowed).toBe("");
    expect(toSession("", "run:a", view("x/a", { agent: "sh" }))).toMatchObject({ agent: "sh", cmd: "sh" });
  });
});

describe("setDraftKeys", () => {
  it("does not read unrelated sessions or catalog order to apply a draft delta", () => {
    createRoot(dispose => {
      const { applyBatch, setDraftKeys } = createCatalog();
      applyBatch(batchOf({ upserts: [row("a", "claude/p/a"), row("b", "claude/p/b")] }));
      let reads = 0;
      createComputed(() => {
        reads++;
        setDraftKeys(["\nclaude/p/a"]);
      });
      const initial = reads;
      applyBatch(batchOf({ upserts: [row("b", "claude/p/renamed"), row("c", "claude/p/new")] }));
      expect(reads).toBe(initial);
      dispose();
    });
  });

  it("finds every run on the right computer without changing exact conversation bindings", () => {
    createRoot(dispose => {
      const { catalog, applyBatch, setDraftKeys, sessionRowId } = createCatalog();
      const id = "3f2a9c1d-6b7e-4c2a-9d1f-0a1b2c3d4e5f";
      const run = (key: string, conversation: string, machine = "mac") =>
        row(key, "claude/p/" + key, { session_id: id, conversation_id: conversation }, machine);
      applyBatch(batchOf({ upserts: [run("a", "one"), run("b", "two"), run("c", "one", "lab")] }));
      const marked = () => catalog.order.filter(key => catalog.rows[key].draft);
      const bindings = sessionRowId();
      setDraftKeys([`mac\nid:${id}\none\nchild`]);
      expect(marked()).toEqual(["mac\na", "mac\nb"]);
      expect(sessionRowId()).toBe(bindings);
      expect(bindings.get(`mac\n${id}\ntwo`)).toBe("mac\nb");
      applyBatch(batchOf({ upserts: [run("a", "two")] }));
      expect(sessionRowId().get(`mac\n${id}\ntwo`)).toBe("mac\na");
      setDraftKeys(["mac\nclaude/p/b"]);
      expect(marked()).toEqual(["mac\nb"]);
      applyBatch(batchOf({ removes: [{ computer: "mac", key: "a" }] }));
      expect(sessionRowId().get(`mac\n${id}\ntwo`)).toBe("mac\nb");
      setDraftKeys([`lab\nid:${id}`]);
      expect(marked()).toEqual(["lab\nc"]);
      dispose();
    });
  });

  it("marks the rows with a nonempty draft, also rows that arrive later or change", () => {
    createRoot((dispose) => {
      const { catalog, applyBatch, setDraftKeys } = createCatalog();
      applyBatch(batchOf({ replaces: [{ computer: "mac", rows: [row("run:a", "claude/p/a", {}, "mac"), row("run:b", "claude/p/b", {}, "mac")] }] }));
      // Draft keys are `computer + "\n" + name`; an archived draft's key also names its archive.
      setDraftKeys(["mac\nclaude/p/a", "mac\nclaude/p/c", "mac\nclaude/p/b\narchive-1"]);
      expect(catalog.rows[rowId("mac", "run:a")].draft).toBe(true);
      expect(catalog.rows[rowId("mac", "run:b")].draft).toBe(false);
      // An update keeps the mark; a row listed later takes it.
      applyBatch(batchOf({ upserts: [row("run:a", "claude/p/a", { summary: "Bash: cargo test" }, "mac"), row("run:c", "claude/p/c", {}, "mac")] }));
      expect(catalog.rows[rowId("mac", "run:a")].draft).toBe(true);
      expect(catalog.rows[rowId("mac", "run:c")].draft).toBe(true);
      setDraftKeys([]);
      expect(catalog.rows[rowId("mac", "run:a")].draft).toBe(false);
      expect(catalog.rows[rowId("mac", "run:c")].draft).toBe(false);
      dispose();
    });
  });

  // zerus-ucck P2c-2: a row with a durable ID is marked by its ID key, and by a
  // draft still under its name key until its composer moves it.
  it("marks a row with a session ID by either of its keys", () => {
    createRoot((dispose) => {
      const id = "3f2a9c1d-6b7e-4c2a-9d1f-0a1b2c3d4e5f";
      const { catalog, applyBatch, setDraftKeys } = createCatalog();
      applyBatch(batchOf({ replaces: [{ computer: "mac", rows: [row("run:a", "claude/p/a", { session_id: id }, "mac"), row("run:b", "claude/p/b", {}, "mac")] }] }));
      expect(catalog.rows[rowId("mac", "run:a")].sessionId).toBe(id);
      expect(catalog.rows[rowId("mac", "run:b")].sessionId).toBeUndefined();
      setDraftKeys([`mac\nid:${id}`]);
      expect(catalog.rows[rowId("mac", "run:a")].draft).toBe(true);
      setDraftKeys(["mac\nclaude/p/a"]);
      expect(catalog.rows[rowId("mac", "run:a")].draft).toBe(true);
      setDraftKeys([`mac\nid:${id}\nconv-1\nagent-2`]);
      expect(catalog.rows[rowId("mac", "run:a")].draft, "a child's draft").toBe(true);
      setDraftKeys([`mac\nid:${id.replace("3f", "4f")}`]);
      expect(catalog.rows[rowId("mac", "run:a")].draft, "another session's ID").toBe(false);
      dispose();
    });
  });
});

describe("restart schedules of this app's own supervisors", () => {
  it("anchor once per wait, survive status updates and leave with an ended computer", () => {
    createRoot((dispose) => {
      const clock = vi.spyOn(performance, "now").mockReturnValue(1000);
      const { catalog, applyBatch } = createCatalog(createMarks());
      const wait = (serial: number, remaining: number) => ({ computer: "studio", phase: "waiting", serial, attempt: 1, delay_ms: 2000, remaining_ms: remaining });
      applyBatch(batchOf({ computers: [{ computer: "studio", status: "reconnecting", attempt: 1 }], retries: [wait(1, 2000)] }));
      expect(catalog.computers.studio.retry).toMatchObject({ phase: "waiting", serial: 1, dueAt: 3000 });
      // An unrelated status update and a replayed report of the same wait keep it.
      clock.mockReturnValue(1500);
      applyBatch(batchOf({ computers: [{ computer: "studio", status: "reconnecting", attempt: 1 }] }));
      applyBatch(batchOf({ retries: [wait(1, 2000)] }));
      expect(catalog.computers.studio.retry?.dueAt).toBe(3000);
      applyBatch(batchOf({ retries: [{ computer: "studio", phase: "attempting", serial: 1, attempt: 1 }] }));
      expect(catalog.computers.studio.retry?.phase).toBe("attempting");
      applyBatch(batchOf({ computers: [{ computer: "studio", status: "ended", attempt: 0 }] }));
      expect(catalog.computers.studio.retry).toBeUndefined();
      // A schedule for a computer the catalog does not know adds nothing.
      applyBatch(batchOf({ retries: [{ ...wait(2, 1000), computer: "other" }] }));
      expect(catalog.computers.other).toBeUndefined();
      clock.mockRestore();
      dispose();
    });
  });
});
