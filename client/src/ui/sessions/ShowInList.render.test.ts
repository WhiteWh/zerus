// @vitest-environment happy-dom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import type { Session } from "./types";
import type { ArchivePage, DesktopService, GroupingOut, ViewRow } from "../../types";

const fixture = vi.hoisted(() => ({
  preview: vi.fn(async () => ["codex/example/local"]),
  scroll: vi.fn(), index: (): number => 0, move: (_n: number) => {}, saved: undefined as Session | undefined,
  media: undefined as ((event: { matches: boolean }) => void) | undefined,
  inspect: vi.fn(async () => null), archive: vi.fn(async (): Promise<ArchivePage> => ({ rows: [], next_cursor: "", previous_cursor: null, total: 0, position: 0 })),
  collapse: (_id: string, _collapsed: boolean) => {},
}));
vi.hoisted(() => {
  vi.stubGlobal("matchMedia", (query: string) => ({ matches: false, media: query,
    // The fork's skin also listens (to the colour scheme): keep the reduced-motion listener.
    addEventListener: (_name: string, run: (event: { matches: boolean }) => void) => { if (query.includes("reduced-motion")) fixture.media = run; },
    removeEventListener() {},
  }));
});
vi.mock("../../bridge", async (original) => ({ ...await original<object>(),
  sessionListPreview: fixture.preview, inspectSession: fixture.inspect, archivePage: fixture.archive, gitRows: vi.fn(async () => undefined),
  windowVisibility: { hidden: () => false, onChange: () => () => {} },
  setProjectCollapsed: vi.fn(async (id: string, collapsed: boolean) => { fixture.collapse(id, collapsed); }),
}));
vi.mock("./SearchResults", () => ({ SearchResults: () => null }));
vi.mock("./list-viewport", async (original) => {
  const view = await original<typeof import("./list-viewport")>();
  const { createSignal } = await import("solid-js");
  const [index, setIndex] = createSignal(0); fixture.index = index; fixture.move = setIndex;
  return { ...view, listViewport: (layout: Parameters<typeof view.listViewport>[0]) => ({
    ...view.listViewport(layout),
    scrollToIndex: (n: number, alignment: unknown) => { fixture.scroll(n, alignment); setIndex(n); },
    keys: () => Array.from({ length: Math.min(6, Math.max(0, layout().count - index())) }, (_, i) => layout().keyAt(index() + i)),
  }) };
});

import { ShowInListButton } from "./ShowInList";
import { OverviewSessions } from "../screens/OverviewSessions";
import { MenuLayer } from "../components/Overlays";
import { ParentDialogs } from "./ParentDialogs";
import { parentEntries } from "./session-extra-entries";
import { setParentDialog } from "../../store/parentLinks";
import { installUiLanguage, uiLanguage } from "../../i18n";
import { SessionList } from "./SessionList";
import { filterCounts, listRows, setHiddenFormerParentKey, type Row } from "./model";
import { applyBatch, catalog, toSession } from "../../store/catalog";
import { desktopService } from "../../store/desktopService";
import { applyGrouping, grouping } from "../../store/organization";
import { applyMachines } from "../../store/machines";
import { teams } from "../../store/teams";
import { setTeamCollapsed, teamCollapsed } from "../../store/teamCollapse";
import { settingsReady, setSetting } from "../../store/settings";
import { emptyBatch } from "../../types";
import { forgetListReveal, listRevealPulse } from "../../store/listReveal";
import { bindSearchRow, counts, machineFilter, projectFilter, accountFilter, folderFilter, page, search, selected, selectedKey,
  setPage, setSelectedKey, setSearch, setStateFilter, setMachineFilter, setProjectFilter, setAccountFilter, setFolderFilter,
  setStripMode, stripMode, setPeek, setSubagentOpen, subagentOpen, stateFilter, setCompactRows, setMenu } from "../../store/ui";

const MACHINE = "00000000-0000-4000-8000-0000000000aa";
const uuid = (n: number) => `00000000-0000-4000-8000-${String(n).padStart(12, "0")}`;
const key = (n: number, computer = "") => `${computer}\nrun:locate-${n}`;
const row = (n: number, extra: Partial<ViewRow> = {}): ViewRow => ({ name: `codex/locate/session-${n}`, title: `Session ${n}`,
  agent: "codex", status: "ready", state: "running", run_id: `locate-${n}`, conversation_id: `conversation-${n}`, session_id: uuid(n),
  cwd: `/fixture/${n}`, ...extra });
const header = (id: string, collapsed: boolean) => ({ id, name: id, color: null, accessible: true, collapsed, is_default: id === "alpha", palette: 0 });
function put(input: ViewRow[], computer = "", groups = input.map(() => "alpha"), collapsed = false) {
  applyMachines({ ...emptyBatch(), machines: [{ computer, machine: { machine_id: MACHINE } as never }] });
  applyBatch({ ...emptyBatch(), computers: input.length ? [{ computer, status: "live", attempt: 0 }] : [],
    replaces: [{ computer, rows: input.map((v) => ({ computer, key: `run:${v.run_id}`, row: v })) }] });
  const grouping: GroupingOut = { loaded: true, default_project: "alpha", ready: true, reason: null, busy: false, status: "", status_error: false, conflicts: 0,
    headers: [header("alpha", collapsed), header("beta", collapsed)] };
  applyGrouping({ ...emptyBatch(), grouping, groups: input.map((v, i) => ({ computer, key: `run:${v.run_id}`, group: groups[i], rank: i })) });
}
let host: HTMLElement, dispose: (() => void) | undefined;
const flush = async () => { for (let n = 0; n < 30; n++) await Promise.resolve(); };
function mount() {
  host = document.createElement("div"); document.body.append(host);
  dispose = render(() => [createComponent(ShowInListButton, {}), createComponent(SessionList, {}), createComponent(ParentDialogs, {}), createComponent(MenuLayer, {})], host);
}
const locate = async () => { host.querySelector<HTMLButtonElement>('[aria-label="Show in session list"]')!.click(); await flush(); };
const shownRow = (id: string) => [...host.querySelectorAll<HTMLElement>(".vrow")].find((el) => el.dataset.key === id);

beforeEach(async () => {
  await settingsReady;
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  vi.stubGlobal("requestAnimationFrame", (run: FrameRequestCallback) => { queueMicrotask(() => run(performance.now())); return 1; });
  vi.stubGlobal("cancelAnimationFrame", () => {});
  fixture.media?.({ matches: false }); fixture.move(0); fixture.saved = undefined;
  fixture.collapse = (id, collapsed) => applyGrouping({ ...emptyBatch(), grouping: { ...grouping(), headers: grouping().headers.map((h) => h.id === id ? { ...h, collapsed } : h) } });
  forgetListReveal(); setSelectedKey(undefined); setPage("sessions"); setSearch(""); setStateFilter("all");
  setMachineFilter([]); setProjectFilter([]); setAccountFilter([]); setFolderFilter(undefined); setSubagentOpen(undefined); setStripMode(false); setPeek(false);
  bindSearchRow((id) => fixture.saved?.key === id ? fixture.saved : undefined);
  teams.apply([{ computer: "", key: "list", kind: "list", payload: { teams: [], truncated: false, next: null } }]);
  applyBatch({ ...emptyBatch(), computers: ["", "peer"].map((computer) => ({ computer, status: "ended", attempt: 0 })),
    replaces: [{ computer: "", rows: [] }, { computer: "peer", rows: [] }] });
  vi.clearAllMocks();
});
afterEach(() => {
  dispose?.(); dispose = undefined; forgetListReveal(); setSelectedKey(undefined); fixture.saved = undefined;
  setMenu(undefined); setHiddenFormerParentKey(undefined);
  document.body.replaceChildren(); vi.useRealTimers(); vi.unstubAllGlobals();
});

describe("cold local list", () => {
  const local = (status: string) => applyBatch({ ...emptyBatch(), computers: [{ computer: "", status, attempt: 0 }] });
  it("shows loading labels outside the catalog and removes them on a filtered or complete view", async () => {
    local("probing");
    mount();
    await vi.advanceTimersByTimeAsync(249);
    expect(fixture.preview).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(1);
    expect(host.querySelector(".sp-preview-name")?.textContent).toBe("codex/example/local");
    expect(host.querySelector(".rowhit")).toBeNull();
    expect(catalog.order).toHaveLength(0);
    expect(selectedKey()).toBeUndefined();
    setProjectFilter(["alpha"]);
    expect(host.querySelector(".sp-preview-name")).toBeNull();
    setProjectFilter([]);
    expect(host.querySelector(".sp-preview-name")).toBeTruthy();
    local("live");
    expect(host.querySelector(".sp-preview-name")).toBeNull();
    expect(host.textContent).toContain("No sessions yet");
  });
  it("skips a warm start and discards late results after a real row", async () => {
    local("probing");
    mount();
    local("live");
    await vi.advanceTimersByTimeAsync(500);
    expect(fixture.preview).not.toHaveBeenCalled();
    let finish!: (names: string[]) => void;
    fixture.preview.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
    local("probing");
    await vi.advanceTimersByTimeAsync(250);
    put([row(29)]);
    finish(["codex/example/late"]);
    await flush();
    expect(host.textContent).not.toContain("codex/example/late");
    expect(catalog.order).toHaveLength(1);
  });
  it("uses the service catalog delay independently of its live transport and skips passive sources", async () => {
    const service = (delayed: boolean, ready: boolean) => desktopService.apply({
      connected: true, epoch: "fixture", generation: 1, background: { fleet: { ready, code: ready ? "" : "not_started" } },
      local_catalog_delayed: delayed, attention_counts: null, automatic_approvals: null, details_available: true, code: "",
    });
    local("live");
    service(true, false);
    mount();
    await vi.advanceTimersByTimeAsync(500);
    expect(fixture.preview).not.toHaveBeenCalled();
    service(true, true);
    await vi.advanceTimersByTimeAsync(250);
    expect(host.querySelector(".sp-preview-name")).toBeTruthy();
    service(false, true);
    expect(host.querySelector(".sp-preview-name")).toBeNull();
  });
});

describe("former-parent containers in Sessions", () => {
  const parent = { machine: MACHINE, name: "codex/old/former", session_id: uuid(30), run_id: "old-run", conversation_id: "old-conversation", state: "missing" as const };
  const boxes = () => [...host.querySelectorAll<HTMLElement>('.vrow[data-type="container"]')];
  const openMenu = async (target: HTMLElement) => {
    target.querySelector(".rowhit")!.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true }));
    await flush();
  };
  const choose = (label: string) => {
    const item = [...host.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')].find((button) => button.textContent?.trim() === label);
    expect(item).toBeDefined();
    item!.click();
  };

  it("hides one missing parent across its projects, promotes both children and restores the prior collapse", async () => {
    const otherParent = { ...parent, session_id: uuid(31), conversation_id: "another-conversation" };
    put([row(1, { parent }), row(2, { parent }), row(3, { parent: otherParent })], "", ["alpha", "beta", "beta"]);
    mount(); await flush();
    // Two copies of the same former parent are distinct virtual rows, and each
    // DOM data-key is exactly its row id (no project double-encoding).
    const [alpha, beta] = boxes();
    const containerIds = listRows().filter((entry) => entry.type === "container").map((entry) => entry.id);
    expect(alpha.dataset.key).toBe(containerIds[0]);
    expect(beta.dataset.key).toBe(containerIds[1]);
    expect(alpha.dataset.key).not.toBe(beta.dataset.key);
    const former = listRows().find((entry) => entry.type === "container" && entry.project === "alpha");
    expect(former).toBeDefined();
    const teamKey = (former as Extract<Row, { type: "container" }>).collapseKey;
    setTeamCollapsed(teamKey, true);
    await flush();
    await openMenu(boxes()[0]); choose("Hide parent container"); await flush();
    expect(listRows().map((entry) => [entry.type, entry.id])).toEqual([
      ["header", "h:alpha"], ["card", key(1)], ["header", "h:beta"], ["card", key(2)],
      ["container", expect.any(String)], ["card", key(3)],
    ]);
    for (const n of [1, 2]) {
      expect(listRows().find((entry) => entry.id === key(n))).toMatchObject({ fromParent: { name: parent.name } });
      expect(catalog.rows[key(n)]?.parent).toEqual(parent);
    }
    [...host.querySelectorAll<HTMLButtonElement>("button")].find((button) => button.textContent === "Show hidden parent container")!.click();
    expect(listRows().filter((entry) => entry.type === "container" && entry.collapseKey === teamKey).map((entry) => entry.type === "container" && entry.team?.collapsed)).toEqual([true, true]);
    setTeamCollapsed(teamKey, false);
  });

  it("uses the bounded Archive name search from the Ended menu and leaves a same-name result unselected", async () => {
    put([row(1, { parent })]);
    setSelectedKey(key(1)); setProjectFilter(["alpha"]);
    fixture.archive.mockResolvedValueOnce({ rows: [{
      ...row(31), name: parent.name, group: "beta", rank: 0, state: "archived",
      archive_id: uuid(32), archived_at: 100,
    }], next_cursor: "another-page", previous_cursor: null, total: 1, position: 0 });
    mount(); await flush();
    expect(boxes()[0].textContent).toContain("Ended");
    expect(fixture.archive).not.toHaveBeenCalled();
    await openMenu(boxes()[0]); choose("Search Archive for parent"); await flush();
    expect([stateFilter(), search(), projectFilter()]).toEqual(["archived", parent.name, []]);
    vi.advanceTimersByTime(300); await flush();
    expect(fixture.archive).toHaveBeenCalledExactlyOnceWith("", 0, 253402300800, "", parent.name, expect.any(Number));
    expect(listRows().find((entry) => entry.type === "card")).toMatchObject({ session: { archiveId: uuid(32), sessionId: uuid(31) } });
    expect(selectedKey()).toBe(key(1));
    expect(fixture.inspect).not.toHaveBeenCalled();
  });

  it("keeps the existing Open action for a listed ended parent", async () => {
    put([row(30, { name: parent.name, state: "stopped", status: "ended" }),
      row(1, { parent: { ...parent, state: "saved" }, status: "working" })]);
    setStateFilter("active");
    mount(); await flush();
    await openMenu(boxes()[0]);
    expect(host.querySelector('[role="menu"]')?.textContent).not.toContain("Hide parent container");
    expect(host.querySelector('[role="menu"]')?.textContent).not.toContain("Search Archive for parent");
    choose("Open");
    expect(selectedKey()).toBe(key(30));
    expect(fixture.archive).not.toHaveBeenCalled();
  });
});

describe("Show in session list", () => {
  it.each(["preview", "View all"])("centers and highlights a session opened from the Overview %s after the list mounts", async (source) => {
    const rows = Array.from({ length: 12 }, (_, i) => row(70 + i, { status: "working" }));
    put(rows, "peer", undefined, true);
    const target = key(81, "peer");
    setPage("dashboard"); setStripMode(true); setProjectFilter(["beta"]);
    setSelectedKey(source === "preview" ? key(70, "peer") : target);
    if (source === "View all") setSubagentOpen("previous-child");
    const overview = document.createElement("div"); document.body.append(overview);
    const working = rows.map((_, i) => catalog.rows[key(70 + i, "peer")]).reverse();
    dispose = render(() => createComponent(OverviewSessions, {
      groups: [[], working, []], now: 0, scroller: () => overview, expanded: true, extra: 0, scope() {},
    }), overview);
    if (source === "View all") overview.querySelector<HTMLButtonElement>(".ov-more")!.click();
    const list = source === "preview" ? ".ov-live" : ".ov-all-sessions";
    overview.querySelector<HTMLButtonElement>(`${list} .ov-cell`)!.click();
    expect(page()).toBe("sessions");
    expect(selectedKey()).toBe(target);
    dispose(); dispose = undefined; overview.remove();
    mount(); await flush();
    expect(fixture.scroll).toHaveBeenCalledExactlyOnceWith(12, { align: "center" });
    expect(subagentOpen()).toBeUndefined();
    expect(stripMode()).toBe(false);
    expect(shownRow(target)?.getAttribute("aria-selected")).toBe("true");
    expect(shownRow(target)?.className).toMatch(/locate-pulse/);
    expect(fixture.inspect).not.toHaveBeenCalled();
  });

  it("clears hiding search/status/scopes with a visible hint, opens the panel and preserves selection", async () => {
    put([row(1)], "", undefined, true); setSelectedKey(key(1)); setStateFilter("attention"); setSearch("not this session");
    setMachineFilter(["elsewhere"]); setProjectFilter(["beta"]); setAccountFilter(["another account"]);
    setFolderFilter({ computer: "", path: "/elsewhere", style: "posix", checkout: false }); setStripMode(true);
    mount(); await locate();
    expect([search(), stateFilter(), machineFilter(), projectFilter(), accountFilter(), folderFilter()]).toEqual(["", "all", [], [], [], undefined]);
    expect(stripMode()).toBe(false); expect(host.querySelector<HTMLElement>(".sp-panel")?.hidden).toBe(false);
    expect(selectedKey()).toBe(key(1)); expect(shownRow(key(1))?.getAttribute("aria-selected")).toBe("true");
    expect(host.querySelector('[role="status"]')?.textContent).toBe("Filters adjusted to show this session.");
    expect(fixture.scroll).toHaveBeenLastCalledWith(listRows().findIndex((r) => r.id === key(1)), { align: "center" });
    expect(fixture.inspect).not.toHaveBeenCalled(); expect(fixture.archive).not.toHaveBeenCalled();
  });

  it("keeps filters that already contain the selected session", async () => {
    put([row(2, { status: "working", activity: "busy", phase: "working" })]); setSelectedKey(key(2)); setStateFilter("active"); setProjectFilter(["alpha"]);
    mount(); await locate();
    expect(stateFilter()).toBe("active"); expect(projectFilter()).toEqual(["alpha"]);
    expect(host.querySelector(".sp-reveal-notice")).toBeNull(); expect(shownRow(key(2))).toBeTruthy();
  });

  it("waits for the existing project-layout batch before scrolling, and retires the filter hint", async () => {
    put([row(11)], "", undefined, true); setSelectedKey(key(11)); setSearch("hiding query");
    const expand = fixture.collapse; fixture.collapse = () => {};
    mount(); await locate();
    expect(fixture.scroll).not.toHaveBeenCalled();
    expect(host.querySelector('[role="status"]')).toBeTruthy();
    expand("alpha", false); await flush();
    expect(fixture.scroll).toHaveBeenCalledExactlyOnceWith(1, { align: "center" });
    vi.advanceTimersByTime(4999); expect(host.querySelector('[role="status"]')).toBeTruthy();
    vi.advanceTimersByTime(1); expect(host.querySelector(".sp-reveal-notice")).toBeNull();
  });

  it("drops a pending reveal when the person selects another conversation", async () => {
    put([row(12), row(13)], "", undefined, true); setSelectedKey(key(12));
    const expand = fixture.collapse; fixture.collapse = () => {};
    mount(); await locate(); setSelectedKey(key(13)); expand("alpha", false); await flush();
    expect(fixture.scroll).not.toHaveBeenCalled(); expect(listRevealPulse()).toBeUndefined();
    expect(selectedKey()).toBe(key(13));
  });

  it("expands the complete collapsed parent chain, including a collapsed project", async () => {
    const parent = row(3), child = row(4, { parent: { machine: MACHINE, session_id: uuid(3), name: parent.name, conversation_id: parent.conversation_id!, run_id: parent.run_id!, state: "running" } });
    const grandchild = row(5, { parent: { machine: MACHINE, session_id: uuid(4), name: child.name, conversation_id: child.conversation_id!, run_id: child.run_id!, state: "running" } });
    put([parent, child, grandchild], "", undefined, true); setTeamCollapsed(key(3), true); setTeamCollapsed(key(4), true); setSelectedKey(key(5));
    mount(); await locate();
    expect(teamCollapsed(key(3))).toBe(false); expect(teamCollapsed(key(4))).toBe(false);
    expect(shownRow(key(5))?.getAttribute("aria-selected")).toBe("true");
    expect(listRows().find((r) => r.id === key(5))).toMatchObject({ depth: 2 });
  });

  it("locates a selected native child without switching to its parent conversation", async () => {
    put([row(6, { subagents: { kid: { state: "working", label: "Child", inactive: false } } })], "", undefined, true);
    setTeamCollapsed(key(6), true); setSelectedKey(key(6)); setSubagentOpen("kid");
    mount(); await locate();
    expect(subagentOpen()).toBe("kid"); expect(selectedKey()).toBe(key(6));
    expect(shownRow(`${key(6)}/kid`)?.getAttribute("aria-selected")).toBe("true");
    expect(listRevealPulse()?.row).toBe(`${key(6)}/kid`);
  });

  it("locates remote sessions using their exact computer/key without an inspection", async () => {
    put([row(7)], "peer", undefined, true); setSelectedKey(key(7, "peer")); mount(); await locate();
    expect(shownRow(key(7, "peer"))).toBeTruthy(); expect(selectedKey()).toBe(key(7, "peer")); expect(fixture.inspect).not.toHaveBeenCalled();
  });

  it("shows a known archived selection outside the loaded page without reading history or losing it", async () => {
    put([], "", [], true);
    const saved = toSession("peer", "archive:old", row(8, { state: "archived", archive_id: uuid(80) }));
    fixture.saved = { ...saved, group: "alpha", archivedAt: 1 } as Session;
    setSelectedKey(saved.key); mount(); await locate();
    expect(stateFilter()).toBe("archived"); expect(selected()?.archiveId).toBe(uuid(80));
    expect(shownRow(saved.key)?.getAttribute("aria-selected")).toBe("true");
    expect(host.querySelector('[role="status"]')?.textContent).toContain("outside the current archive page");
    expect(fixture.archive).not.toHaveBeenCalled(); expect(fixture.inspect).not.toHaveBeenCalled();
    setSelectedKey(undefined); await flush();
    expect(listRows().filter((r) => r.type === "card")).toHaveLength(0);
  });

  it("restarts two pulses on another click, then restores the selected style", async () => {
    put([row(9)]); setSelectedKey(key(9)); mount(); await locate();
    const first = listRevealPulse()!.serial, initial = shownRow(key(9))!;
    expect(initial.classList.contains(first % 2 ? "locate-pulse-b" : "locate-pulse-a")).toBe(true);
    vi.advanceTimersByTime(1000); await locate();
    expect(listRevealPulse()!.serial).toBeGreaterThan(first);
    vi.advanceTimersByTime(1499); expect(listRevealPulse()).toBeTruthy();
    vi.advanceTimersByTime(1); expect(listRevealPulse()).toBeUndefined();
    expect(initial.className).not.toMatch(/locate-pulse/); expect(initial.getAttribute("aria-selected")).toBe("true");
  });

  it("uses a static attention highlight when the system requests reduced motion", async () => {
    put([row(10)]); setSelectedKey(key(10)); fixture.media?.({ matches: true }); mount(); await locate();
    expect(shownRow(key(10))?.classList.contains("locate-static")).toBe(true);
    vi.advanceTimersByTime(1500); expect(shownRow(key(10))?.classList.contains("locate-static")).toBe(false);
  });

  it("centers a distant row in a 20,000-session list while mounting only the virtual window", async () => {
    const input = Array.from({ length: 20_000 }, (_, n) => row(100 + n));
    put(input); setSelectedKey(key(20_099)); mount(); await locate();
    expect(fixture.scroll).toHaveBeenLastCalledWith(20_000, { align: "center" });
    expect(host.querySelectorAll(".vrow").length).toBeLessThanOrEqual(6);
    expect(shownRow(key(20_099))).toBeTruthy(); expect(fixture.inspect).not.toHaveBeenCalled();
  }, 20_000);
});


it("names the identified supervisor in a compact child in another project", async () => {
  const parent = row(1, { name: "codex/locate/renamed-supervisor", title: "Actual supervisor" });
  const child = row(2, { parent: { name: "codex/locate/earlier-name", machine: MACHINE,
    session_id: parent.session_id!, run_id: parent.run_id!, conversation_id: parent.conversation_id!, state: "live" } });
  put([child, parent], "", ["beta", "alpha"]);
  setCompactRows(key(2), true);
  try {
    mount(); await flush();
    const badge = shownRow(key(2))?.querySelector<HTMLButtonElement>(".scard.compact .sc-from");
    expect(badge?.textContent).toBe("Actual supervisor");
    expect(badge?.getAttribute("aria-label")).toBe("Supervised by Actual supervisor");
    badge!.click(); await flush();
    expect(selectedKey()).toBe(key(1));
  } finally { setCompactRows(key(2), false); }
});


it("uses the reviewed Russian labels for supervision and the two project choices", async () => {
  await setSetting("workspace/language", "ru", { persist: false });
  installUiLanguage();
  await vi.dynamicImportSettled(); await flush();
  expect(uiLanguage()).toBe("ru");
  const parent = row(1, { title: "Куратор" });
  const child = row(2, { parent: { name: parent.name, machine: MACHINE,
    session_id: parent.session_id!, run_id: parent.run_id!, conversation_id: parent.conversation_id!, state: "live" } });
  put([child, parent], "", ["beta", "alpha"]);
  setCompactRows(key(2), true);
  try {
    mount(); await flush();
    const badge = shownRow(key(2))?.querySelector(".scard.compact .sc-from");
    expect(badge?.textContent).toBe("Куратор");
    expect(badge?.getAttribute("aria-label")).toBe("Под присмотром Куратор");
    const entry = parentEntries(catalog.rows[key(2)])[0];
    if (entry && "action" in entry) entry.action?.();
    const dialog = host.querySelector<HTMLDialogElement>('dialog[aria-labelledby="parent-dlg-title"]')!;
    [...dialog.querySelectorAll<HTMLButtonElement>('[role="option"]')]
      .find((button) => button.textContent!.includes(parent.title!))!.click();
    expect(dialog.textContent).toContain("Оставить в текущем проекте (beta)");
    expect(dialog.textContent).toContain("Переместить в проект родительского сеанса (alpha)");
    [...dialog.querySelectorAll<HTMLButtonElement>("button")].find((button) => button.textContent === "Отмена")!.click();
    expect(dialog.open).toBe(false);
  } finally {
    setParentDialog(undefined);
    setCompactRows(key(2), false);
    await setSetting("workspace/language", "en", { persist: false });
  }
});

describe("local catalog delay in the mounted Sessions list", () => {
  function heartbeat(revision: number, delayed = false, connected = true) {
    const attention_counts = {
      revision: String(revision), epoch: "fixture", scope: "shared_host_state" as const, display_only: true as const,
      authority: false as const, local_marks_included: false as const,
      aggregate: { complete: true, total: 1, attention: 0, known_total: 1, known_attention: 0 }, computers: [],
    };
    desktopService.apply({
      connected, epoch: "fixture", generation: 1, background: {}, local_catalog_delayed: delayed,
      attention_counts, automatic_approvals: null, details_available: true, code: "",
    } satisfies DesktopService);
  }
  afterEach(() => heartbeat(0, false, false));

  it("uses the connection for card and project unread badges during local catalog delay", async () => {
    const pending = row(43, { status: "background", background: 1, activity: "idle", reply_id: "reply-43",
      shared_read: true, unread_candidate: false, needs_attention: false });
    const update = (row: ViewRow) => applyBatch({ ...emptyBatch(), upserts: [{ computer: "", key: "run:locate-43", row }] });
    const expectReply = (visible: boolean) => {
      expect(catalog.rows[key(43)]).toMatchObject({
        runId: "locate-43", conversationId: "conversation-43", replyId: "reply-43", unreadReply: true,
      });
      const card = shownRow(key(43))?.querySelector(".scard");
      expect(card).toBeTruthy();
      expect.soft(card?.getAttribute("data-emphasis") === "unread").toBe(visible);
      expect.soft(listRows().find((item) => item.type === "header" && item.project === "alpha")).toMatchObject({ unread: visible ? 1 : 0 });
      expect.soft(!!host.querySelector(".group-band .gb-count.hot")).toBe(visible);
    };
    put([pending]);
    heartbeat(1);
    mount(); await flush();
    expectReply(false);

    heartbeat(1, true);
    await flush();
    expectReply(false);

    update({ ...pending, status: "ready", background: 0, unread_candidate: true });
    await flush();
    expectReply(true);

    update(pending);
    heartbeat(1, false, false);
    applyBatch({ ...emptyBatch(), computers: [{ computer: "", status: "reconnecting", attempt: 0 }] });
    await flush();
    expectReply(true);
  });

  it.each([false, true])("keeps the mounted projection on a count-only heartbeat (delayed: %s)", async (delayed) => {
    put([row(41, { status: "working", activity: "busy" })]);
    heartbeat(1, delayed);
    mount(); await flush();
    const rows = listRows(), counts = filterCounts(), node = shownRow(key(41));
    expect(node).toBeDefined();

    heartbeat(2, delayed);
    await flush();
    expect(listRows()).toBe(rows);
    expect(filterCounts()).toBe(counts);
    expect(shownRow(key(41))).toBe(node);
  });

  it("keeps the global attention count with its mounted row through a local refresh", async () => {
    const active = row(61, { status: "working", activity: "busy" });
    const waiting = row(62, { status: "attention", phase: "input", needs_attention: true, needs_action: true });
    const update = (row: ViewRow) => applyBatch({ ...emptyBatch(), upserts: [
      { computer: "", key: `run:${row.run_id}`, row },
    ] });
    const expectAttention = (total: number, phase: string) => {
      expect(filterCounts().attention, `${phase} tab count`).toBe(total);
      expect.soft(counts().attention, `${phase} global count`).toBe(total);
    };

    put([active, waiting]);
    heartbeat(1);
    setStateFilter("attention");
    mount(); await flush();
    const node = shownRow(key(62));
    expect(node).toBeDefined();
    expectAttention(1, "initial");

    heartbeat(2, true);
    update({ ...active, summary: "Unrelated catalog write" });
    await flush();
    expect(shownRow(key(62))).toBe(node);
    expectAttention(1, "delayed");

    heartbeat(3);
    await flush();
    expect(shownRow(key(62))).toBe(node);
    expectAttention(1, "recovered");

    heartbeat(4, true);
    update({ ...waiting, status: "ready", phase: "idle", needs_action: false, needs_attention: false });
    expectAttention(0, "resolved during delay");
    await flush();
    expect(shownRow(key(62))).toBeUndefined();
    update(waiting);
    expectAttention(1, "new request during delay");
    await flush();
    expect(shownRow(key(62))).toBeDefined();

    heartbeat(5, false, false);
    applyBatch({ ...emptyBatch(), computers: [{ computer: "", status: "reconnecting", attempt: 1 }] });
    expectAttention(0, "disconnected");
    await flush();
    expect(shownRow(key(62))).toBeUndefined();
  });

  it("keeps the same keyed Active rows, selection and scroll during a refused refresh", async () => {
    const active = row(61, { status: "working", activity: "busy" });
    const waiting = row(62, { status: "attention", phase: "input", needs_attention: true, needs_action: true });
    put([active, waiting, row(63, { status: "scheduled" })]);
    heartbeat(1);
    setStateFilter("active");
    setSelectedKey(key(62));
    mount(); await flush();
    fixture.move(1); await flush();
    const scroller = host.querySelector<HTMLElement>(".sp-scroll")!;
    scroller.scrollTop = 73;
    const node = shownRow(key(62));
    expect(node?.getAttribute("aria-selected")).toBe("true");
    const order = listRows().map((entry) => entry.id);
    for (const [revision, delayed] of [[2, true], [3, false], [4, true], [5, false]] as const) {
      heartbeat(revision, delayed);
      applyBatch({ ...emptyBatch(), upserts: [{ computer: "", key: "run:locate-61",
        row: { ...active, summary: `Catalog write ${revision}` } }] });
      await flush();
      expect.soft(listRows().map((entry) => entry.id)).toEqual(order);
      expect.soft(shownRow(key(62))).toBe(node);
      expect.soft(selectedKey()).toBe(key(62));
      expect.soft(host.querySelector(".sp-scroll")).toBe(scroller);
      expect.soft(scroller.scrollTop).toBe(73);
    }
    expect(fixture.scroll).not.toHaveBeenCalled();

    heartbeat(6, true);
    applyBatch({ ...emptyBatch(), upserts: [{ computer: "", key: "run:locate-62",
      row: { ...waiting, status: "ready", phase: "idle", needs_action: false, needs_attention: false } }] });
    await flush();
    expect(listRows().some((entry) => entry.id === key(62))).toBe(false);
    expect(selectedKey()).toBe(key(62));
  });

  it.each(["working", "background"])("keeps a %s row in Active during a list delay and drops it on disconnect", async (status) => {
    put([row(42, { status, activity: status === "working" ? "busy" : "idle" })]);
    heartbeat(1);
    setStateFilter("active");
    mount(); await flush();
    expect(shownRow(key(42))).toBeDefined();

    heartbeat(2, true);
    await flush();
    expect(shownRow(key(42))).toBeDefined();
    expect(filterCounts().active).toBe(1);

    heartbeat(3);
    await flush();
    expect(shownRow(key(42))).toBeDefined();

    heartbeat(4, false, false);
    applyBatch({ ...emptyBatch(), computers: [{ computer: "", status: "reconnecting", attempt: 0 }] });
    await flush();
    expect(shownRow(key(42))).toBeUndefined();
    expect(filterCounts().active).toBe(0);
  });
});
