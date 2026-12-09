// @vitest-environment happy-dom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import type { Row } from "./model";
import type { Session } from "./types";

// A strip tile carries its session's state in its frame, as Qt's paintStripCard
// (SessionCardDelegate.h:611-613 at 7aeb1a0af), including Mark needs attention.

const fixture = vi.hoisted(() => ({ rows: () => [] as Row[], pointerDrag: false }));
vi.mock("../../bridge", async (original) => ({
  ...await original<object>(),
  advisorBinding: vi.fn(),
  gitRows: vi.fn().mockResolvedValue(undefined),
  moveToProject: vi.fn().mockResolvedValue({ outcome: "done", conflicts: 0 }),
}));
vi.mock("../lib/pointerDrag", async (original) => ({
  ...await original<object>(),
  get POINTER_DRAG() { return fixture.pointerDrag; },
}));
vi.mock("./model", async (original) => ({ ...await original<object>(), listRows: () => fixture.rows() }));
vi.mock("@tanstack/solid-virtual", () => ({
  createVirtualizer: (options: { count: number; getItemKey(n: number): string }) => ({
    measure() {}, _willUpdate() {}, scrollToIndex() {}, getTotalSize: () => options.count * 94,
    getVirtualItems: () => Array.from({ length: options.count }, (_, index) => ({ key: options.getItemKey(index), start: index * 94, index })),
  }),
}));
import { SessionList } from "./SessionList";
import { applyBatch, catalog } from "../../store/catalog";
import { emptyBatch } from "../../types";
import { menu, selectedKey, setMenu, setPage, setPeek, setSelectedKey, setStripMode } from "../../store/ui";
import { dragItem, setDragItem } from "./organize";
import { receive } from "../../store/session";
import { advisorBinding, moveToProject } from "../../bridge";

const KEY = "\nrun:tile";
let dispose: (() => void) | undefined;
let host!: HTMLElement;
const settle = async () => { for (let i = 0; i < 12; i++) await Promise.resolve(); };
const tile = (extra: Partial<Session>): Row => ({
  type: "card", id: KEY, session: { ...catalog.rows[KEY], ...extra } as Session, expandable: false, expanded: false, compactRow: false,
});
const frame = async (extra: Partial<Session>) => {
  fixture.rows = () => [tile(extra)];
  dispose = render(() => createComponent(SessionList, {}), host);
  await settle();
  return host.querySelector(".strip-tile")?.getAttribute("data-frame");
};

beforeEach(() => {
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  setPage("sessions"); setPeek(false); setStripMode(true);
  applyBatch({ ...emptyBatch(), replaces: [{ computer: "", rows: [{
    computer: "", key: "run:tile", row: { name: "codex/fixture/tile", agent: "codex", status: "ready", state: "running", cwd: "/fixture/tile", run_id: "tile" },
  }] }] });
  host = document.createElement("div"); document.body.append(host);
});
afterEach(() => {
  dispose?.(); dispose = undefined; document.body.replaceChildren();
  fixture.pointerDrag = false; vi.mocked(moveToProject).mockClear();
  vi.mocked(advisorBinding).mockReset();
  setSelectedKey(undefined);
  setStripMode(false); setPeek(false); setMenu(undefined); setDragItem(undefined); vi.unstubAllGlobals();
});

describe("collapsed session list tiles", () => {
  it("frames a session marked as needing attention in the attention colour", async () => {
    expect(await frame({ reviewLater: true, unreadReply: false })).toBe("attention");
  });

  it("frames a muted mark grey and an unmarked ready session neutral", async () => {
    expect(await frame({ reviewLater: true, muted: true, unreadReply: false })).toBe("muted");
    dispose?.(); host.replaceChildren();
    expect(await frame({ reviewLater: false, unreadReply: false })).toBe("neutral");
  });
});

it.each(["regular", "compact", "strip"] as const)("opens the exact Advisor from the %s row", async (layout) => {
  const requester = "requester-id";
  const advisor = "advisor-id";
  const bindingId = "advisor-binding";
  applyBatch({ ...emptyBatch(), replaces: [{ computer: "", rows: [
    { computer: "", key: "run:tile", row: { name: "codex/fixture/tile", agent: "codex", status: "ready",
      state: "running", session_id: requester, advisor_binding_id: bindingId, run_id: "tile" } },
    { computer: "", key: "run:advisor", row: { name: "codex/fixture/advisor", agent: "codex", status: "ready",
      state: "running", session_id: advisor, run_id: "advisor" } },
    { computer: "", key: "run:namesake", row: { name: "codex/fixture/advisor", agent: "codex", status: "ready",
      state: "running", session_id: "other-session", run_id: "namesake" } },
  ] }] });
  vi.mocked(advisorBinding).mockResolvedValue({ binding: {
    id: bindingId, machine: "fixture", at: 1, authorized_by: null,
    advisor: { name: "codex/fixture/advisor", session_id: advisor, agent: "codex", account: "",
      run: "advisor", conversation: "", reference: "" },
  } });
  setSelectedKey("\nrun:namesake");
  setStripMode(layout === "strip");
  fixture.rows = () => [{ ...tile({}), compactRow: layout === "compact" } as Row];
  dispose = render(() => createComponent(SessionList, {}), host);
  await settle();
  const badge = host.querySelector<HTMLButtonElement>("button.sc-advisor")!;
  expect(badge.parentElement?.closest("button")).toBeNull();
  expect(advisorBinding).not.toHaveBeenCalled();
  badge.click();
  await vi.waitFor(() => expect(selectedKey()).toBe("\nrun:advisor"));
  expect(advisorBinding).toHaveBeenCalledExactlyOnceWith("", requester);
});

const header = (project: string): Row => ({
  type: "header", id: `h:${project}`, project, name: project, color: null, palette: 0, collapsed: false, total: 1, attention: 0, unread: 0, working: 0,
});
const open = async (rows = [header("alpha"), tile({})]) => {
  fixture.rows = () => rows;
  dispose = render(() => createComponent(SessionList, {}), host);
  await settle();
};
const drag = (type: string, target: Element) => {
  const event = new DragEvent(type, { bubbles: true, cancelable: true, clientX: 4, clientY: 100 });
  // happy-dom keeps no dataTransfer from the event's init.
  Object.defineProperty(event, "dataTransfer", { value: { setData() {}, getData: () => "", effectAllowed: "", dropEffect: "" } });
  target.dispatchEvent(event);
  return event;
};
const openMove = async () => {
  receive({ ...emptyBatch(), grouping: {
    loaded: true, default_project: "alpha", ready: true, reason: "", busy: false,
    status: "", status_error: false, conflicts: 0,
    headers: ["alpha", "beta"].map((id) => ({
      id, name: id, color: null, accessible: true, collapsed: false, is_default: id === "alpha", palette: 0,
    })),
  } });
  await open([header("alpha"), tile({}), header("beta")]);
  return {
    tile: host.querySelector(".strip-tile")!,
    destination: host.querySelector('[data-key="h:beta"] .strip-band')!,
  };
};

describe("organising in the collapsed session list", () => {
  it("opens the project's own menu, with New session, on a right click", async () => {
    receive({ ...emptyBatch(), grouping: { loaded: true, default_project: "alpha", headers: [{ id: "alpha", name: "alpha", color: null, accessible: true, collapsed: false, is_default: true, palette: 0 }],
      ready: false, reason: "", busy: false, status: "", status_error: false, conflicts: 0 } });
    await open();
    host.querySelector(".strip-band")!.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true }));
    const labels = (menu()?.items ?? []).map((item) => ("label" in item ? item.label : ""));
    expect(labels).toContain("New session…");
  });

  it("drags sessions and projects with a drop marker in the strip", async () => {
    await open();
    const tileButton = host.querySelector(".strip-tile")!, band = host.querySelector(".strip-band")!;
    expect([tileButton.getAttribute("draggable"), band.getAttribute("draggable")]).toEqual(["true", "true"]);
    drag("dragstart", tileButton);
    expect(dragItem()).toEqual({ kind: "session", id: KEY });
    expect(drag("dragover", tileButton).defaultPrevented).toBe(true);
    await settle();
    expect(host.querySelector(".strip-scroll .drop-line, .strip-scroll .drop-box")).not.toBeNull();
    setDragItem(undefined);
    drag("dragstart", band);
    expect(dragItem()).toEqual({ kind: "group", id: "alpha" });
  });

  it("moves the dragged session to another project on drop", async () => {
    const { tile, destination } = await openMove();
    drag("dragstart", tile);
    drag("dragover", destination);
    expect(moveToProject).not.toHaveBeenCalled();
    expect(drag("drop", destination).defaultPrevented).toBe(true);
    expect(moveToProject).toHaveBeenCalledExactlyOnceWith(["\ncodex/fixture/tile"], "beta", null);
    expect(dragItem()).toBeUndefined();
  });

  it("moves the session on pointer release when native drag events are unavailable", async () => {
    fixture.pointerDrag = true;
    const { tile, destination } = await openMove();
    const scroll = host.querySelector(".strip-scroll")!;
    vi.spyOn(scroll, "getBoundingClientRect").mockReturnValue(new DOMRect(0, 0, 100, 400));
    const hit = vi.spyOn(document, "elementFromPoint").mockReturnValue(destination);
    const pointer = (type: string, clientY: number, buttons: number) => new PointerEvent(type, {
      bubbles: true, cancelable: true, pointerId: 1, isPrimary: true, clientX: 20, clientY, buttons,
    });
    try {
      expect(tile.hasAttribute("draggable")).toBe(false);
      tile.dispatchEvent(pointer("pointerdown", 80, 1));
      window.dispatchEvent(pointer("pointermove", 200, 1));
      expect(dragItem()).toEqual({ kind: "session", id: KEY });
      expect(moveToProject).not.toHaveBeenCalled();
      window.dispatchEvent(pointer("pointerup", 200, 0));
      expect(moveToProject).toHaveBeenCalledExactlyOnceWith(["\ncodex/fixture/tile"], "beta", null);
      expect(dragItem()).toBeUndefined();
    } finally {
      window.dispatchEvent(pointer("pointercancel", 200, 0));
      hit.mockRestore();
    }
  });

  it("drags in the list that opens over the strip", async () => {
    setPeek(true);
    await open();
    drag("dragstart", host.querySelector(".sp-panel.overlay .rowhit")!);
    expect(dragItem()).toEqual({ kind: "session", id: KEY });
  });
});
