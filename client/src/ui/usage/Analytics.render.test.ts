// @vitest-environment happy-dom
import { createComponent, createSignal } from "solid-js";
import { render } from "solid-js/web";
import { afterEach, expect, it, vi } from "vitest";
import { AnalyticsSection } from "../screens/settings/Analytics";
import {
  COUNTERS,
  SPEECH_COUNTERS,
  type Report,
  type Row,
  type VoiceReport,
} from "../screens/settings/analytics-text";

type Query = { from: string; through: string; selection: string };
const sample = { count: 2, sum: 125, counts: [] };
const row: Row = {
  date: "2026-01-03",
  route: "",
  provider: "codex",
  producer: "main",
  current: true,
  counters: { turn_completed: 3, output_tokens: 1200, delivery_failed: 0 },
  histograms: { work_ms: sample, input_wait_ms: { counts: [], count: 0, sum: 0 } },
};
function report(query: Query): Report {
  return {
    ...query,
    routes: 1,
    present: 1,
    work: sample,
    buckets: 1,
    totals: row.counters,
    peer_limit: false,
    missing: [],
    voice: [],
    computers: [
      {
        route: query.selection,
        current: true,
        generated_at: 1767312000,
        revision: 7,
        start: null,
        end: null,
        partial: true,
        collecting: false,
        gaps: ["collection_disabled"],
        unsupported: ["tokens"],
        error: "",
        waits: { observed: 2, complete: false },
        providers: [
          { provider: "claude", partial: null, unsupported: null },
          { provider: "codex", partial: true, unsupported: ["tokens"] },
        ],
      },
    ],
  };
}

let dispose: () => void;
afterEach(() => {
  dispose();
  vi.unstubAllGlobals();
  document.body.replaceChildren();
});

function mount(initial: "activity" | "voice" = "activity") {
  let query: Query;
  let changed: (event: { payload: { refresh: boolean } }) => void;
  let busy = true;
  let result: Report;
  const refreshes: string[] = [];
  const page = vi.fn(async (_offset: number) => ({
    rows: [{ ...row, route: query.selection }],
    offset: 0,
    total: 1,
  }));
  vi.stubGlobal("__TAURI_EVENT_PLUGIN_INTERNALS__", { unregisterListener: () => {} });
  vi.stubGlobal("__TAURI_INTERNALS__", {
    transformCallback: (callback: typeof changed) => {
      changed = callback;
      return 1;
    },
    invoke: async (name: string, args: Query & { offset: number }) => {
      if (name === "plugin:event|listen") return 1;
      if (name === "analytics_rows") return page(args.offset);
      if (name === "analytics_refresh") {
        query = args;
        refreshes.push(query.selection);
        busy = true;
      }
      return { ...query, busy, report: busy ? { ...report(query), totals: {} } : result };
    },
  });
  const [tab, setTab] = createSignal<"activity" | "reliability" | "voice">(initial);
  const [selection, select] = createSignal("");
  const root = document.createElement("div");
  document.body.append(root);
  dispose = render(
    () =>
      createComponent(AnalyticsSection, {
        get tab() {
          return tab();
        },
        get selection() {
          return selection();
        },
      }),
    root,
  );
  const notify = () => changed({ payload: { refresh: false } });
  const finish = (patch: Partial<Report> = {}) => {
    busy = false;
    result = { ...report(query), ...patch };
    notify();
  };
  return { root, setTab, select, finish, notify, page, refreshes };
}

it("keeps the same widgets through busy drawings, refresh and tab changes", async () => {
  const { root, finish, page, setTab, refreshes, notify } = mount();
  const kpi = root.querySelector(".tu-metric b")!;
  const table = root.querySelector("table")!;
  expect(kpi.querySelector(".an-skeleton")).toBeTruthy();
  await vi.waitFor(() => expect(refreshes).toEqual([""]));
  expect(root.textContent).not.toContain("Reading");
  expect(page).not.toHaveBeenCalled();
  finish();
  await vi.waitFor(() => expect(root.querySelector("tbody tr[tabindex]")).toBeTruthy());
  expect(root.querySelector(".tu-metric b")).toBe(kpi);
  expect(root.querySelector("table")).toBe(table);
  expect(kpi.textContent).toBe("3");
  root.querySelector<HTMLElement>("tbody tr")!.click();
  const detail = root.querySelector(".an-day")!;
  expect(detail.textContent).toContain("1,200");
  expect(detail.textContent).toContain("62.5 ms");
  expect(detail.textContent).toContain("2 samples");
  expect(detail.textContent).not.toContain("0 samples");
  expect(detail.textContent).not.toContain("Unavailable");
  root.querySelector<HTMLButtonElement>('[aria-label="Refresh"]')!.click();
  notify();
  await vi.waitFor(() => expect(refreshes).toHaveLength(2));
  expect(kpi.textContent).toBe("3");
  expect(root.querySelector(".an-skeleton")).toBeNull();
  expect(page).toHaveBeenCalledTimes(1);
  finish({ totals: { turn_completed: 7 } });
  await vi.waitFor(() => expect(kpi.textContent).toBe("7"));
  expect(root.querySelector(".an-day")).toBe(detail);
  setTab("reliability");
  expect(root.querySelector("table")?.getAttribute("aria-label")).toBe("Reliability");
  expect(root.querySelector(".an-day.reliability")).toBe(detail);
  expect(table.textContent).toContain("0");
  expect(refreshes).toHaveLength(2);
});

it("drops a late page and queues only the most recent scope", async () => {
  const { root, finish, select, page, refreshes } = mount();
  await vi.waitFor(() => expect(refreshes).toHaveLength(1));
  let release!: () => void;
  page.mockImplementationOnce(
    () =>
      new Promise((resolve) => {
        release = () => resolve({ rows: [row], offset: 0, total: 1 });
      }),
  );
  finish();
  await vi.waitFor(() => expect(page).toHaveBeenCalledOnce());
  select("first");
  await vi.waitFor(() => expect(refreshes).toHaveLength(2));
  select("second");
  select("third");
  release();
  finish({ totals: { turn_completed: 999 } });
  await vi.waitFor(() => expect(refreshes).toEqual(["", "first", "third"]));
  expect(root.querySelector(".tu-metric b")?.textContent).toBe("");
  expect(root.querySelector("tbody [tabindex]")).toBeNull();
  finish({ totals: { turn_completed: 0 } });
  await vi.waitFor(() => expect(root.querySelector("tbody .mach-label")?.textContent).toBe("third"));
  expect(root.querySelector(".tu-metric b")?.textContent).toBe("0");
});

it("keeps the active page through refresh and honors a clamped offset", async () => {
  const { root, finish, page, refreshes } = mount();
  await vi.waitFor(() => expect(refreshes).toHaveLength(1));
  page.mockResolvedValueOnce({ rows: [row], offset: 0, total: 51 });
  page.mockResolvedValueOnce({ rows: [row], offset: 50, total: 51 });
  finish();
  const next = () => root.querySelector<HTMLButtonElement>('[aria-label="Next"]')!;
  await vi.waitFor(() => expect(next().disabled).toBe(false));
  next().click();
  await vi.waitFor(() => expect(root.querySelector(".tu-pager")?.textContent).toContain("51–51 / 51"));
  root.querySelector<HTMLButtonElement>('[aria-label="Refresh"]')!.click();
  finish();
  await vi.waitFor(() => expect(root.querySelector(".tu-pager")?.textContent).toContain("1–1 / 1"));
  expect(page.mock.calls).toEqual([[0], [50], [50]]);
});

it("groups all reported counters and distinguishes gaps, samples and provider coverage", async () => {
  const { root, finish, page, refreshes } = mount();
  await vi.waitFor(() => expect(refreshes).toHaveLength(1));
  page.mockResolvedValueOnce({
    rows: [{ ...row, counters: Object.fromEntries(COUNTERS.map((k) => [k, 0])) }],
    offset: 0,
    total: 1,
  });
  finish();
  await vi.waitFor(() => expect(root.querySelector("tbody tr[tabindex]")).toBeTruthy());
  root.querySelector<HTMLElement>("tbody tr")!.click();
  expect(root.querySelectorAll(".an-day dd")).toHaveLength(COUNTERS.length + 1);
  const disclosure = root.querySelector<HTMLDetailsElement>(".an-read")!;
  disclosure.open = true;
  disclosure.dispatchEvent(new Event("toggle"));
  const coverage = disclosure.textContent;
  for (const text of [
    "62.5 ms",
    "Weighted mean",
    "Incomplete observation",
    "Collection off",
    "2026-01-02 00:00:00 UTC",
    "Partial data",
    "Unknown",
    "Missing support for Tokens",
  ])
    expect(coverage).toContain(text);
  expect(coverage).not.toContain("collection_disabled");
});

it("renders each speech source once, without fabricated zeros, raw fields or JSON", async () => {
  const { root, finish, refreshes } = mount("voice");
  await vi.waitFor(() => expect(refreshes).toHaveLength(1));
  const read: NonNullable<VoiceReport["read"]> = {
    identified: true,
    current: true,
    enabled: true,
    totals: { counters: {}, error_codes: {} },
  };
  finish({
    voice: [
      { route: "", error: "", read },
      {
        route: "peer",
        error: "Stale report",
        read: {
          ...read,
          current: false,
          identified: false,
          enabled: false,
          totals: {
            counters: Object.fromEntries(SPEECH_COUNTERS.map((k) => [k, 0])),
            error_codes: { http_timeout: 4 },
          },
        },
      },
      { route: "missing", read: null, error: "Offline" },
    ],
  });
  const cards = () => root.querySelectorAll(".an-report > .an-machines article");
  await vi.waitFor(() => expect(cards()).toHaveLength(3));
  const [empty, stale, missing] = cards();
  expect(empty.textContent).toContain("No voice data reported");
  expect(empty.querySelector("dd")).toBeNull();
  expect(stale.querySelectorAll("dd")).toHaveLength(SPEECH_COUNTERS.length + 1);
  for (const text of [
    "Last known (excluded)",
    "Stale report",
    "Request timed out",
    "Collection off",
    "Excluded from totals",
  ])
    expect(stale.textContent).toContain(text);
  expect(missing.textContent).toContain("Offline");
  expect(root.querySelector("table")).toBeNull();
  expect(root.textContent).not.toMatch(/http_timeout|Typed errors|[{}]|audio_ms/);
});
