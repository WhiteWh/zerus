// @vitest-environment happy-dom
import { afterEach, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import { applyBatch } from "../../store/catalog";
import { applyMachines } from "../../store/machines";
import { menu, setCompactRows, setMenu, setSelectedKey, setStripMode, setSubagentOpen } from "../../store/ui";
import { emptyBatch, type ViewRow } from "../../types";
import { SessionList } from "./SessionList";

vi.mock("@tanstack/solid-virtual", () => ({
  createVirtualizer: (options: { count: number; getItemKey(index: number): string; estimateSize(index: number): number }) => ({
    measure() {}, _willUpdate() {}, scrollToIndex() {},
    getTotalSize: () => Array.from({ length: options.count }, (_, i) => options.estimateSize(i)).reduce((a, b) => a + b, 0),
    getVirtualItems: () => {
      let start = 0;
      return Array.from({ length: options.count }, (_, index) => {
        const item = { key: options.getItemKey(index), start, index };
        start += options.estimateSize(index);
        return item;
      });
    },
  }),
}));

const machine = "11111111-1111-4111-8111-111111111111";
const name = (depth: number) => `claude/example/parent-${depth}`;
const run = (depth: number) => `parent-${depth}`;
const key = (depth: number) => `\nrun:${run(depth)}`;
const session = (depth: number) => `00000000-0000-4000-8000-${String(depth).padStart(12, "0")}`;
let dispose: (() => void) | undefined;

afterEach(() => {
  dispose?.();
  document.body.replaceChildren();
  setMenu(undefined);
  setSubagentOpen(undefined);
  setSelectedKey(undefined);
  vi.unstubAllGlobals();
});

it("indents native subagents under their own parent, up to the tree's visual cap", () => {
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  setStripMode(false);
  applyMachines({ ...emptyBatch(), machines: [{ computer: "", machine: { machine_id: machine } as never }] });
  applyBatch({ ...emptyBatch(), computers: [{ computer: "", status: "live", attempt: 0 }], replaces: [{
    computer: "",
    rows: Array.from({ length: 5 }, (_, depth) => {
      const row: ViewRow = {
        name: name(depth), agent: "claude", state: "running", status: "ready",
        session_id: session(depth), run_id: run(depth), conversation_id: run(depth),
        subagents: {
          first: { state: "working", label: "general-purpose" },
          last: { state: "working", label: "general-purpose" },
        },
        parent: depth > 0 ? {
          machine, name: name(depth - 1), session_id: session(depth - 1),
          run_id: run(depth - 1), conversation_id: run(depth - 1), state: "live",
        } : undefined,
      };
      return { computer: "", key: key(depth).slice(1), row };
    }),
  }] });
  setCompactRows(key(1), true);
  setCompactRows(key(4), true);
  const host = document.createElement("div");
  document.body.append(host);
  dispose = render(() => createComponent(SessionList, {}), host);
  const item = (id: string) => host.querySelector<HTMLElement>(`.vrow[data-key="${CSS.escape(id)}"]`);

  // Check the reported depth first, then root, compact, and capped parents.
  for (const [depth, parentLeft, childOffset] of [
    [2, "52px", "52px"], [0, "0px", "0px"], [1, "26px", "26px"],
    [3, "78px", "52px"], [4, "78px", "52px"],
  ] as const) {
    const parent = item(key(depth))!;
    const first = item(`${key(depth)}/first`)!;
    const last = item(`${key(depth)}/last`)!;
    const toggle = () => parent.querySelector<HTMLButtonElement>(".sc-team, .cc-team")!;

    expect(parent.querySelector<HTMLElement>(".rowhit")!.style.left || "0px").toBe(parentLeft);
    expect(first.querySelector<HTMLElement>(".rowhit")!.style.left || "0px", `subagent of depth ${depth}`).toBe(childOffset);
    expect(last.querySelector<HTMLElement>(".rowhit")!.style.left || "0px").toBe(childOffset);
    expect(first.querySelector('.child-row.first > .tree[aria-hidden="true"]')).not.toBeNull();
    expect(last.querySelector('.child-row.last > .tree[aria-hidden="true"]')).not.toBeNull();
    expect(parent.classList.contains("has-kids-open")).toBe(true);
    expect(parent.style.getPropertyValue("--child-branch-indent")).toBe(childOffset);
    expect(parent.classList.contains("child-branch-at-cap"), `parent connection at depth ${depth}`).toBe(depth >= 3);
    if (depth >= 3) expect(parent.querySelector(".team-tree.last")).not.toBeNull();

    expect(parent.getAttribute("aria-expanded")).toBe("true");
    toggle().click();
    expect(parent.getAttribute("aria-expanded")).toBe("false");
    expect(parent.classList.contains("has-kids-open")).toBe(false);
    expect(parent.classList.contains("child-branch-at-cap")).toBe(false);
    expect(item(first.dataset.key!)).toBeNull();
    expect(item(last.dataset.key!)).toBeNull();
    toggle().click();
    expect(parent.getAttribute("aria-expanded")).toBe("true");
    expect(item(first.dataset.key!)).not.toBeNull();
    expect(item(last.dataset.key!)).not.toBeNull();
  }

  expect([...host.querySelectorAll('.vrow[data-type="child"]')].map((row) => row.getAttribute("aria-level")))
    .toEqual(["2", "2", "3", "3", "4", "4", "5", "5", "6", "6"]);
  const child = item(`${key(2)}/last`)!;
  child.querySelector<HTMLElement>(".scard.child")!.click();
  expect(child.getAttribute("aria-selected")).toBe("true");
  const parent = item(key(2))!;
  expect(parent.getAttribute("aria-selected")).toBe("false");
  child.querySelector(".scard.child")!.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true }));
  expect(menu()?.items[0]).toMatchObject({ label: "New session…" });
  setMenu(undefined);
  parent.querySelector(".rowhit")!.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true }));
  expect(menu()?.sessionKey).toBe(key(2));
  expect(child.getAttribute("aria-selected")).toBe("true");
});
