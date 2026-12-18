// @vitest-environment happy-dom
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import { afterEach, expect, it, vi } from "vitest";
import { num, restoreSettings, setSetting } from "../../store/settings";
import { CenteredPage } from "./CenteredPage";

let dispose: (() => void) | undefined;
afterEach(() => {
  dispose?.();
  document.body.replaceChildren();
  restoreSettings();
});

function mount(page: "analytics" | "overview" | "teams") {
  const root = document.body.appendChild(document.createElement("div"));
  let scroller!: HTMLDivElement;
  dispose = render(() => createComponent(CenteredPage, { page, scroller: el => { scroller = el; }, children: "Report" }), root);
  const column = root.querySelector<HTMLElement>(".page-column")!;
  const edge = (right = false) => column.querySelector<HTMLElement>(right ? ".page-edge.right" : ".page-edge")!;
  return { column, scroller, edge, width: () => column.style.getPropertyValue("--page-width") };
}

it("resizes Analytics from either edge without changing Overview or remounting the report", async () => {
  await setSetting("client/overviewWidth", 840, { persist: false });
  const t = mount("analytics");
  expect(t.width()).toBe("1200px");
  expect(t.edge().getAttribute("aria-label")).toBe("Analytics width");
  const key = (right: boolean, key: string) => t.edge(right).dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, key }));
  key(false, "ArrowLeft");
  expect(t.width()).toBe("1240px");
  key(true, "ArrowRight");
  expect(t.width()).toBe("1280px");
  expect(num("client/overviewWidth")).toBe(840);
  await setSetting("client/analyticsFullWidth", true, { persist: false });
  expect(t.column.classList.contains("full")).toBe(true);
  expect(t.edge()).toBeNull();
  await setSetting("client/analyticsFullWidth", false, { persist: false });
  expect(t.width()).toBe("1280px");
  t.edge().dispatchEvent(new MouseEvent("dblclick", { bubbles: true }));
  expect(t.width()).toBe("1200px");
  expect(t.scroller.firstElementChild).toBe(t.column);
});

it("keeps the team list wider by default, with its own full width and reset", async () => {
  const t = mount("teams");
  expect(t.width()).toBe("1440px");
  expect(t.edge().getAttribute("aria-label")).toBe("Team list width");
  t.edge(true).dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowLeft", bubbles: true }));
  expect(t.width()).toBe("1400px");
  expect(num("client/analyticsWidth")).toBe(1200);
  expect(num("client/overviewWidth")).toBe(1200);
  await setSetting("client/teamsFullWidth", true, { persist: false });
  expect(t.column.classList.contains("full")).toBe(true);
  expect(t.edge()).toBeNull();
  await setSetting("client/teamsFullWidth", false, { persist: false });
  expect(t.width()).toBe("1400px");
  t.edge().dispatchEvent(new MouseEvent("dblclick", { bubbles: true }));
  expect(t.width()).toBe("1440px");
});

it.each(["analytics", "overview", "teams"] as const)("previews %s drags locally and saves only on release", async page => {
  const key = `client/${page}Width`;
  await setSetting(key, 1200, { persist: false });
  const t = mount(page);
  const edge = t.edge(true);
  Object.defineProperty(t.scroller, "clientWidth", { value: 1440 });
  Object.defineProperty(edge, "offsetWidth", { value: 12 });
  edge.setPointerCapture = vi.fn();
  vi.spyOn(t.column, "getBoundingClientRect").mockReturnValue(new DOMRect(0, 0, 1200, 800));
  const send = (type: string, clientX: number) => edge.dispatchEvent(new PointerEvent(type, { bubbles: true, isPrimary: true, clientX }));
  send("pointerdown", 600);
  send("pointermove", 800);
  expect(t.width()).toBe("1416px");
  expect(num(key)).toBe(1200);
  send("pointercancel", 800);
  expect(t.width()).toBe("1200px");
  send("pointerdown", 600);
  send("pointermove", 500);
  send("pointerup", 500);
  expect(num(key)).toBe(1000);
  edge.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, key: "Home" }));
  expect(num(key)).toBe(page === "teams" ? 1440 : 1200);
});
