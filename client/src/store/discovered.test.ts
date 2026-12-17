import { describe, expect, it, vi } from "vitest";
vi.hoisted(() => { vi.stubGlobal("location", new URL("http://localhost/")); });
import { createCatalog, rowId, toSession } from "./catalog";
import { saveTerminal, terminalHidden, terminalParent } from "./discovered";
import { emptyBatch, type ViewRow } from "../types";
import { liveDescendants } from "../ui/sessions/end-children";
import { nestable } from "./parentLinks";
import { groupMembers } from "../ui/sessions/model";

const id = "843112d5-2d12-4592-9d4c-88bda4e57df1";
const parent = toSession("peer", "run:r", { name: "codex/p/owner", session_id: id, run_id: "r", conversation_id: "c", agent: "codex" });
const view = (program = "unknown", number = 1): ViewRow => ({
  name: "claude", agent: "claude", machine: "host", caption: "Not tracked", summary: "Status unavailable",
  created: 100, discovered_terminal: { id: `100:${number}:100`, program },
});

describe("discovered terminals", () => {
  it("uses only observed program information and keeps one catalog row", () => {
    const { catalog, applyBatch, setTerminalParent } = createCatalog();
    const update = (row: ViewRow) => applyBatch({ ...emptyBatch(), upserts: [{ computer: "peer", key: "name:claude", row }] });
    update(view());
    const key = rowId("peer", "name:claude");
    const s = catalog.rows[key];
    expect(s).toMatchObject({ title: "claude", caption: "tmux", cmd: "tmux", agent: "unknown", summary: "", bulkLifecycle: false, quiet: false });
    expect(nestable(s, parent)).toBe(true);
    expect(nestable(parent, s)).toBe(false);
    expect(setTerminalParent(s, parent)).toBe(true);
    update(view("codex"));
    expect(catalog.rows[key]).toBe(s);
    expect(catalog.order).toEqual([key]);
    expect(s.agent).toBe("codex");
    expect(s.cmd).toBe("tmux");
    expect(s.parent?.session_id).toBe(id);
    expect(liveDescendants(parent, [s], () => parent.key)).toEqual([]);
    expect(setTerminalParent(s, null)).toBe(true);
    expect(s.parent).toBeUndefined();
    update(view("sh"));
    expect(s.agent).toBe("sh");
    expect(s.parent).toBeUndefined();
  });

  it("scopes hiding and parent overrides to the exact machine and terminal", () => {
    const s = toSession("peer", "key", view("sh", 10));
    const d = s.discovered!;
    const child = { ...d, launcher: id };
    expect(terminalParent(child, d.machine)?.session_id).toBe(id);
    saveTerminal(s, { hidden: true, parent: null });
    expect(terminalParent(child, d.machine)).toBeUndefined();
    expect(terminalHidden(s)).toBe(true);
    expect(groupMembers([s.key], { [s.key]: s }, {}, "Inbox").size).toBe(0);
    expect(terminalHidden(toSession("peer", "key", view("sh", 11)))).toBe(false);
    expect(terminalHidden(toSession("elsewhere", "key", view("sh", 10)))).toBe(false);
    saveTerminal(s, { hidden: false });
    expect(terminalHidden(s)).toBe(false);
  });

  it("ignores stale observations on a managed agent, saved row or replacement", () => {
    for (const fields of [{ tracked: true }, { session_id: id }, { run_id: "run" }, { created: 101 }, { state: "paused" }]) {
      expect(toSession("peer", "session", { ...view(), ...fields }).discovered).toBeUndefined();
    }
  });
});
