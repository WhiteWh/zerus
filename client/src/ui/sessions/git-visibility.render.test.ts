// @vitest-environment happy-dom
import { afterEach, describe, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import type { Row } from "./model";

const fixture = vi.hoisted(() => ({
  range: (): number => 0, setRange: (_n: number) => {},
  rows: () => [] as Row[],
  demand: vi.fn().mockResolvedValue(undefined),
  send: vi.fn().mockResolvedValue(undefined), hidden: false, visibilityChanged: () => {},
}));
vi.mock("../../bridge", async (original) => ({ ...await original<object>(), gitRows: fixture.send, catalogDemand: fixture.demand,
  windowVisibility: { hidden: () => fixture.hidden, onChange: (listener: () => void) => {
    fixture.visibilityChanged = listener; return () => { fixture.visibilityChanged = () => {}; };
  } },
}));
vi.mock("./model", async (original) => ({ ...await original<object>(), listRows: () => fixture.rows() }));
vi.mock("./list-viewport", async (original) => {
  const view = await original<typeof import("./list-viewport")>();
  const { createSignal } = await import("solid-js");
  const [range, setRange] = createSignal(0); fixture.range = range; fixture.setRange = setRange;
  return { ...view, listViewport: (layout: Parameters<typeof view.listViewport>[0]) => ({
    ...view.listViewport(layout),
    keys: () => Array.from({ length: Math.min(1, Math.max(0, layout().count - range())) }, (_, i) => layout().keyAt(range() + i)),
  }) };
});
import { SessionList } from "./SessionList";
import { applyBatch, catalog } from "../../store/catalog";
import { emptyBatch } from "../../types";
import { setPage, setSelectedKey, setStripMode, setSearch, setStateFilter, setProjectFilter } from "../../store/ui";

let dispose: (() => void) | undefined;
const settle = async () => { for (let i = 0; i < 12; i++) await Promise.resolve(); };
afterEach(async () => {
  dispose?.(); dispose = undefined; await settle();
  vi.useRealTimers();
  document.body.replaceChildren(); vi.restoreAllMocks(); vi.unstubAllGlobals();
});
describe("the maintained session list Git interests", () => {
  it("requests a ranked page before there are any rows and withdraws it when hidden", async () => {
    vi.useFakeTimers();
    vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
    vi.spyOn(document, "visibilityState", "get").mockReturnValue("visible");
    document.dispatchEvent(new Event("visibilitychange"));
    fixture.hidden = false;
    setPage("sessions"); setStripMode(false); setStateFilter("paused"); setProjectFilter(["p"]);
    const host = document.createElement("div"); document.body.append(host);
    dispose = render(() => createComponent(SessionList, {}), host);
    setSearch("one"); setSearch("  two  ");
    await vi.advanceTimersByTimeAsync(60);
    expect(fixture.demand).toHaveBeenLastCalledWith({
      limit: 48, projects: ["p"], machines: [], window: { query: "two", filter: "paused", accounts: [], folder: undefined },
    });
    fixture.hidden = true; fixture.visibilityChanged(); await settle();
    expect(fixture.demand).toHaveBeenLastCalledWith(null);
    fixture.hidden = false; setSearch(""); setStateFilter("all"); setProjectFilter([]);
  });
  it("prioritizes selection, follows the current viewport and drops it on hiding/navigation/disposal", async () => {
    vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
    vi.spyOn(document, "visibilityState", "get").mockReturnValue("visible");
    document.dispatchEvent(new Event("visibilitychange"));
    setPage("sessions"); setStripMode(false);
    applyBatch({ ...emptyBatch(), replaces: [{ computer: "", rows: [0, 1, 2].map((n) => ({
      computer: "", key: "run:fixture-" + n, row: {
        name: "codex/fixture/" + n, agent: "codex", status: "ready", state: "running", cwd: "/fixture/" + n, run_id: "fixture-" + n,
      },
    })) }] });
    fixture.rows = () => [0, 1, 2].map((n) => ({
      type: "card", id: "\nrun:fixture-" + n, session: catalog.rows["\nrun:fixture-" + n], expandable: false, expanded: false, compactRow: false,
    }));
    fixture.setRange(0); setSelectedKey("\nrun:fixture-2");
    const host = document.createElement("div"); document.body.append(host);
    dispose = render(() => createComponent(SessionList, {}), host);
    await settle();
    expect(fixture.send.mock.calls.at(-1)?.[0]).toEqual([
      { computer: "", key: "run:fixture-2" }, { computer: "", key: "run:fixture-0" },
    ]);
    expect(host.querySelector('[data-key="\nrun:fixture-0"]')).not.toBeNull();
    fixture.setRange(1); await settle();
    expect(fixture.send.mock.calls.at(-1)?.[0]).toEqual([
      { computer: "", key: "run:fixture-2" }, { computer: "", key: "run:fixture-1" },
    ]);
    fixture.hidden = true; fixture.visibilityChanged(); await settle();
    expect(fixture.send.mock.calls.at(-1)?.[0]).toEqual([]);
    fixture.hidden = false; fixture.visibilityChanged(); await settle();
    expect(fixture.send.mock.calls.at(-1)?.[0]).toHaveLength(2);
    setPage("machines"); await settle();
    expect(fixture.send.mock.calls.at(-1)?.[0]).toEqual([]);
    setPage("sessions"); await settle();
    expect(fixture.send.mock.calls.at(-1)?.[0]).toHaveLength(2);
    vi.spyOn(document, "visibilityState", "get").mockReturnValue("hidden");
    document.dispatchEvent(new Event("visibilitychange")); await settle();
    expect(fixture.send.mock.calls.at(-1)?.[0]).toEqual([]);
    dispose(); dispose = undefined; await settle();
    expect(fixture.send.mock.calls.at(-1)?.[0]).toEqual([]);
  });
});
