import { describe, expect, it } from "vitest";
import {
  EMPTY_RULES, entryFor, grantsAutomatically, launchComputer, parseRules, poolAllows, poolComputers, rulesText, toolsWorkspace, withEntry,
} from "./project-agents";

const rules = (text: object) => parseRules(JSON.stringify(text));

describe("project agent rules", () => {
  it("reads nothing malformed and offers every computer without rules", () => {
    for (const text of ["", "not json", "[]", "null", "42"]) expect(parseRules(text)).toEqual({ ...EMPTY_RULES, pool: {} });
    const none = parseRules("");
    expect(entryFor(none, "peer")).toEqual({ enabled: true, mode: "folder", workspace: "", explicit: false });
    expect(poolComputers(undefined, [{ target: "" }, { target: "peer" }])).toHaveLength(2);
  });

  it("keeps this computer in folder mode and drops unsafe computer keys", () => {
    const read = rules({ pool: { "": { enabled: true, mode: "tools" }, "a/b": { enabled: true }, peer: { enabled: false, mode: "tools", workspace: "C:\\Work" } } });
    expect(read.pool[""].mode).toBe("folder");
    expect(read.pool["a/b"]).toBeUndefined();
    expect(read.pool.peer).toEqual({ enabled: false, mode: "tools", workspace: "C:\\Work" });
    expect(withEntry(read, "", { mode: "tools" }).pool[""].mode).toBe("folder");
  });

  it("restricts New session to the pool, but never to nothing", () => {
    const pool = rules({ pool: { "": { enabled: false }, peer: { enabled: true } } });
    const rows = [{ target: "" }, { target: "peer" }, { target: "other" }];
    expect(poolComputers(pool, rows).map((r) => r.target)).toEqual(["peer", "other"]);
    const empty = rules({ pool: { "": { enabled: false }, peer: { enabled: false }, other: { enabled: false } } });
    expect(poolComputers(empty, rows)).toEqual(rows);
    expect(poolAllows(pool, "")).toBe(false);
  });

  it("starts on the last computer while it is online and in the pool", () => {
    const computers = [{ target: "", online: true }, { target: "peer", online: true }, { target: "far", online: false }];
    expect(launchComputer(rules({ last: "peer" }), computers)).toBe("peer");
    expect(launchComputer(rules({ last: "far" }), computers)).toBe("");
    expect(launchComputer(rules({ last: "peer", pool: { peer: { enabled: false } } }), computers)).toBe("");
    expect(launchComputer(rules({ pool: { "": { enabled: false }, peer: { enabled: false } } }), computers)).toBe("far");
  });

  it("grants automatically only an enabled Project tools computer with automatic access on", () => {
    const pool = rules({ autoGrant: true, pool: { peer: { enabled: true, mode: "tools", workspace: "/w" }, own: { enabled: true, mode: "folder" } } });
    expect(grantsAutomatically(pool, "peer")).toBe(true);
    expect(grantsAutomatically(pool, "own")).toBe(false);
    expect(grantsAutomatically(pool, "unknown")).toBe(false);
    expect(grantsAutomatically({ ...pool, autoGrant: false }, "peer")).toBe(false);
    expect(grantsAutomatically(withEntry(pool, "peer", { enabled: false }), "peer")).toBe(false);
    expect(toolsWorkspace(pool, "peer")).toBe("/w");
    expect(toolsWorkspace(pool, "own")).toBe("");
  });

  it("stores nothing for default rules and round-trips the rest", () => {
    expect(rulesText({ ...EMPTY_RULES, pool: {} })).toBe("");
    const changed = withEntry({ ...EMPTY_RULES, pool: {}, agent: "claude", model: "local-model" }, "peer", { mode: "tools", workspace: "/w" });
    expect(parseRules(rulesText(changed))).toEqual(changed);
  });
});
