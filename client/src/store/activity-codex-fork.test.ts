// @vitest-environment happy-dom
import { execFileSync } from "node:child_process";
import { createHash, randomUUID } from "node:crypto";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { expect, it } from "vitest";
import { createActivity } from "./activity";
import { readsOlder } from "../ui/sessions/Activity";
import { createTranscriptProjection } from "../ui/sessions/transcript";

const hgs = process.env.HGS_TEST_BIN;

it.skipIf(!hgs).each([240, 620])("pages %i native parent replies in desktop Activity without holes", async (count) => {
  const root = mkdtempSync(join(tmpdir(), "zerus-desktop-fork-"));
  const state = join(root, "state"), home = join(root, "codex"), sessions = join(home, "sessions");
  const socket = join(root, "tmux");
  for (const dir of [state, sessions, socket]) mkdirSync(dir, { recursive: true, mode: 0o700 });
  const env = Object.fromEntries(Object.entries(process.env).filter(([key]) =>
    !key.startsWith("HGS_") && !["TMUX", "TMUX_TMPDIR", "TMUX_PANE"].includes(key)));
  Object.assign(env, { HOME: root, USERPROFILE: root, HGS_STATE_DIR: state,
    HGS_CONFIG_DIR: join(root, "config"), HGS_SELF: "desktop-fork-test", HGS_PEERS: "", TMUX_TMPDIR: socket });
  const parent = randomUUID(), conversationId = randomUUID(), runId = randomUUID();
  const name = "codex/desktop-fork/child", key = `run:${runId}`;
  const reply = (index: number) => ({ type: "event_msg", timestamp: 1_700_000_000 + index,
    payload: { type: "agent_message", id: `native-${index}`, message: `Parent reply ${index}` } });
  const log = (id: string, rows: unknown[], base?: {thread_id: string; end_byte_offset: number; end_ordinal_exclusive: number}) =>
    [{ type: "session_meta", payload: base ? { id, history_mode: "paginated", history_base: base } : { id } }, ...rows]
      .map(row => JSON.stringify(row) + "\n").join("");
  const source = log(parent, Array.from({ length: count }, (_, index) => reply(index)));
  const child = join(sessions, `rollout-${conversationId}.jsonl`);
  const run = (args: string[], input?: unknown) => JSON.parse(execFileSync(hgs!, args, {
    env, input: input === undefined ? undefined : JSON.stringify(input), encoding: "utf8", timeout: 10_000, maxBuffer: 2 << 20,
  }));
  const boundaries: { before?: string; after?: string }[] = [];
  const store = createActivity({
    follow: async () => {}, unfollow: async () => {},
    inheritedHistory: async (target, before, after) => {
      boundaries.push({ before, after });
      return run(["history", target.name, "--json"], { request_id: randomUUID(),
        expected_run_id: target.runId, expected_conversation_id: target.conversationId,
        limit: 100, inherited_only: true, before, after });
    },
  });
  try {
    writeFileSync(join(sessions, `rollout-${parent}.jsonl`), source + JSON.stringify(reply(count)) + "\n", { mode: 0o600 });
    const base = { thread_id: parent, end_byte_offset: Buffer.byteLength(source), end_ordinal_exclusive: count + 1 };
    writeFileSync(child, log(conversationId, [], base), { mode: 0o600 });
    writeFileSync(join(state, createHash("sha256").update(name).digest("hex") + ".json"),
      JSON.stringify({ version: 1, name, agent: "codex", run_id: runId, conversation_id: conversationId,
        transcript: child, agent_home: home, state: "stopped", fork_parent_id: parent, created: 1_700_000_000 + count }), { mode: 0o600 });
    store.follow({ id: key, key, name, runId, conversationId, computer: "" });
    const inspection = run(["inspect", name, "--skip-processes"]);
    expect(inspection.events).toEqual([]);
    store.applyActivity([{ computer: "", key, kind: "state", payload: { value: inspection, rev: 1 } }]);
    const projection = createTranscriptProjection();
    const replies = () => projection.build(store.events(), store.transcriptSummary())
      .flatMap(item => item.kind === "agent" && "body" in item && item.body?.startsWith("Parent reply ")
        ? [Number(item.body.slice("Parent reply ".length))] : []);
    const expectRange = (first: number, end: number) => {
      expect(replies()).toEqual(Array.from({ length: end - first }, (_, index) => first + index));
    };
    expectRange(count - 100, count);
    expect(readsOlder(store)).toBe(true);
    if (count > 512) {
      // The first bounded indexing pass cannot yet serve a stable page.
      await store.loadOlder();
      expectRange(count - 100, count);
      expect(readsOlder(store)).toBe(true);
    }
    await store.loadOlder();
    expectRange(count - 200, count);

    // New own replies advance the actual inspection's 100-row window.
    // The overlap already visited by Older must remain available.
    const own = [0, 1, 2].map(index => {
      const event = reply(count + index + 1);
      return { ...event, payload: { ...event.payload, message: `Child reply ${index}` } };
    });
    writeFileSync(child, log(conversationId, own, base), { mode: 0o600 });
    const advanced = run(["inspect", name, "--skip-processes"]);
    expect(advanced.provider_messages[0].detail).toBe(`Parent reply ${count - 97}`);
    store.applyActivity([{ computer: "", key, kind: "state", payload: { value: advanced, rev: 2 } }]);
    expectRange(count - 200, count);
    for (let first = count - 300; readsOlder(store); first -= 100) {
      expect(first).toBeGreaterThan(-100);
      await store.loadOlder();
      const start = Math.max(0, first);
      expectRange(start, Math.min(start + 400, count));
    }
    expect(readsOlder(store)).toBe(false);
    expect(boundaries[0]?.before).toBeUndefined();
    const older = boundaries.flatMap(page => page.before ? [page.before] : []);
    expect(older).toHaveLength(Math.ceil(count / 100) - 1);
    expect(new Set(older).size).toBe(older.length);
    expect(store.hasNewerNative()).toBe(count > 400);
    if (count > 400) {
      await store.loadNewerNative();
      expectRange(100, 500);
      expect(boundaries.at(-1)?.after).toEqual(expect.any(String));
      expect(readsOlder(store)).toBe(true);
      await store.loadNewerNative();
      expectRange(200, 600);
      await store.loadNewerNative();
      expectRange(220, 620);
      expect(store.hasNewerNative()).toBe(false);
      await store.loadOlder();
      expectRange(120, 520);
      expect(store.hasNewerNative()).toBe(true);
      store.showLatestNative();
      expectRange(523, 620);
    }
  } finally {
    store.follow(undefined);
    rmSync(root, { recursive: true });
  }
}, 25_000);
