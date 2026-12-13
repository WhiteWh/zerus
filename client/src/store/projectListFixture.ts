import { rowOut } from "./testing";

// Shared by the reactive model test and the mounted WebKitGTK benchmark.
export function projectListFixture(size: number, projects: number) {
  const header = (id: string) => ({
    id, name: id, color: null, accessible: true, collapsed: false, is_default: id === "ungrouped", palette: 0,
  });
  const row = (i: number, working = false) => rowOut("", i, {
    state: "running", project: `p${i % projects}`, run_id: `run-${i}`, conversation_id: `conv-${i}`,
    status: working ? "working" : "ready", phase: working ? "tool" : "idle", activity: working ? "busy" : "idle",
  });
  const rows = Array.from({ length: size }, (_, i) => row(i));
  const groups = rows.map(({ computer, key }, i) => ({
    computer, key, group: `p${i % projects}`, rank: (Math.floor(i / projects) + 1) * 1024,
  }));
  const initial = {
    replaces: [{ computer: "", rows }], computers: [{ computer: "", status: "live", attempt: 0 }], groups,
    grouping: {
      loaded: true, default_project: "ungrouped", ready: true, reason: null, busy: false,
      status: "", status_error: false, conflicts: 0,
      headers: [...Array.from({ length: projects }, (_, p) => header(`p${p}`)), header("ungrouped")],
    },
  };
  return { initial, row, rows };
}
