// @vitest-environment happy-dom
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import type { Row } from "./model";
const fixture = vi.hoisted(() => ({ rows: () => [] as Row[] }));
vi.mock("../../bridge", async (original) => ({ ...await original<object>(), gitRows: vi.fn(async () => undefined) }));
vi.mock("./model", async (original) => ({ ...await original<object>(), listRows: () => fixture.rows() }));
vi.mock("@tanstack/solid-virtual", () => ({
  createVirtualizer: (options: { count: number; getItemKey(n: number): string }) => ({
    measure() {}, _willUpdate() {}, scrollToIndex() {}, getTotalSize: () => options.count * 94,
    getVirtualItems: () => Array.from({ length: options.count }, (_, index) => ({ key: options.getItemKey(index), start: index * 94, index })),
  }),
}));
import { SessionList } from "./SessionList";
import { applyBatch, catalog } from "../../store/catalog";
import { emptyBatch, type MachineMeta } from "../../types";
import { setMachineFilter, setPage, setPeek, setSearch, setStateFilter, setStripMode, selectedKey, setSelectedKey } from "../../store/ui";

const KEY = "\nrun:healthy";
const FILE = "a".repeat(64) + ".json";
let host: HTMLElement, dispose: (() => void) | undefined;
const settle = async () => { for (let i = 0; i < 15; i++) await Promise.resolve(); };
function publish(status = "live", issues: MachineMeta["session_issues"] = [{ file: FILE, code: "invalid_json" }]) {
  applyBatch({ ...emptyBatch(), computers: [{ computer: "", status, attempt: 0 }],
    machines: [{ computer: "", machine: { host: "fixture", session_issues: issues } as MachineMeta }],
    replaces: [{ computer: "", rows: [{ computer: "", key: "run:healthy", row: {
      name: "codex/example/healthy", agent: "codex", status: "ready", state: "running", run_id: "healthy", cwd: "/fixture/healthy",
    } }] }] });
}
beforeEach(() => {
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  setPage("sessions"); setPeek(false); setStripMode(false); setStateFilter("all"); setMachineFilter([]); setSearch(""); setSelectedKey(undefined);
  publish();
  fixture.rows = () => [{ type: "card", id: KEY, session: catalog.rows[KEY], expandable: false, expanded: false, compactRow: false }];
  host = document.createElement("div"); document.body.append(host);
});
afterEach(() => { dispose?.(); dispose = undefined; document.body.replaceChildren(); vi.unstubAllGlobals(); });

it("keeps the healthy session alongside a named damaged file without making the issue an action target", async () => {
  dispose = render(() => createComponent(SessionList, {}), host); await settle();
  expect(host.querySelector(`[data-key="${KEY}"]`)).toBeTruthy();
  const diagnostic = host.querySelector('[aria-label="Damaged session data"]')!;
  expect(diagnostic.textContent).toContain(FILE);
  expect(diagnostic.textContent).toContain("Other sessions remain available.");
  expect(diagnostic.querySelectorAll("button,a,[data-key]").length).toBe(0);
  diagnostic.dispatchEvent(new MouseEvent("click", { bubbles: true }));
  expect(selectedKey()).toBeUndefined();
  expect(catalog.order).toEqual([KEY]);
});

it("drops stale, unrelated-machine and resolved diagnostics", async () => {
  dispose = render(() => createComponent(SessionList, {}), host); await settle();
  expect(host.querySelector(".sp-listing-issues")).toBeTruthy();
  setMachineFilter(["another machine"]); await settle(); expect(host.querySelector(".sp-listing-issues")).toBeNull();
  setMachineFilter([]); publish("reconnecting"); await settle(); expect(host.querySelector(".sp-listing-issues")).toBeNull();
  publish("live", []); await settle(); expect(host.querySelector(".sp-listing-issues")).toBeNull();
  publish(); await settle(); expect(host.querySelector(".sp-listing-issues")).toBeTruthy();
  applyBatch({ ...emptyBatch(), machines: [{ computer: "", machine: { host: "fixture" } as MachineMeta }] });
  await settle(); expect(host.querySelector(".sp-listing-issues")).toBeNull();
});
