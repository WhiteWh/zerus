// @vitest-environment happy-dom
import { afterEach, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import { commitSessionsWidth, setSessionsWidth } from "../../store/ui";
import { CatalogSidebar } from "./CatalogSidebar";

vi.mock("../../i18n", () => ({ tr: (source: string) => source }));
vi.mock("../../store/ui", async () => {
  const { createSignal } = await import("solid-js");
  const [sessionsWidth, setSessionsWidth] = createSignal(335);
  return { sessionsWidth, setSessionsWidth, commitSessionsWidth: vi.fn() };
});

let dispose: () => void;
afterEach(() => {
  dispose();
  document.body.replaceChildren();
  setSessionsWidth(335);
  vi.clearAllMocks();
});

function mount(available: number, measured: number) {
  const root = document.createElement("div");
  root.className = "catalog-layout";
  Object.defineProperty(root, "clientWidth", { value: available });
  document.body.append(root);
  dispose = render(() => createComponent(CatalogSidebar, { children: null }), root);
  const pane = root.querySelector<HTMLElement>(".catalog-sidebar")!;
  Object.defineProperty(pane, "offsetWidth", { value: measured });
  const handle = root.querySelector<HTMLElement>(".sp-resize")!;
  handle.setPointerCapture = vi.fn();
  const pointer = (type: string, x: number, id = 1) => handle.dispatchEvent(new PointerEvent(type, {
    bubbles: true, isPrimary: true, button: 0, pointerId: id, clientX: x,
  }));
  return { pointer, width: () => pane.style.getPropertyValue("--pane-w") };
}

it("shares the resized width across pages and commits once when capture ends", () => {
  const { pointer, width } = mount(1200, 335);
  pointer("pointerdown", 335);
  pointer("pointermove", 405);
  pointer("pointermove", 800, 2);
  expect(width()).toBe("405px");
  pointer("lostpointercapture", 405);
  pointer("pointerup", 405);
  pointer("pointermove", 600);
  dispose();
  expect(commitSessionsWidth).toHaveBeenCalledTimes(1);
  expect(mount(1200, 405).width()).toBe("405px");
});

it("resizes from the visible divider and preserves space for the details", () => {
  const { pointer, width } = mount(620, 300);
  pointer("pointerdown", 300);
  pointer("pointermove", 290);
  expect(width()).toBe("290px");
  pointer("pointermove", 100);
  expect(width()).toBe("270px");
  pointer("pointermove", 700);
  expect(width()).toBe("300px");
  pointer("pointercancel", 700);
  expect(commitSessionsWidth).toHaveBeenCalledTimes(1);
});
