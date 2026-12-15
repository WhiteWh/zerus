// @vitest-environment happy-dom
import { afterEach, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import * as bridge from "../../bridge";
import { menu, setMenu } from "../../store/ui";
import { MenuLayer } from "../components/Overlays";
import { holdContextSelection, linkMenu, textMenu } from "./activity-menu";
import { activityTexts, selectActivityAll } from "./activity-virtual";

let dispose: () => void;
afterEach(() => {
  setMenu(undefined);
  dispose();
  document.getSelection()!.removeAllRanges();
  document.body.replaceChildren();
  vi.restoreAllMocks();
});

function setup() {
  const copy = vi.spyOn(bridge, "copyVerbatim").mockResolvedValue();
  const scroller = document.createElement("div");
  scroller.className = "act-scroll";
  scroller.innerHTML = '<div class="act-col"><p>One message</p><p><a>Play <b>level nine</b></a></p></div>';
  const popup = document.createElement("div");
  document.body.append(scroller, popup);
  const selection = document.getSelection()!;
  // WebKit can synchronously clear a range when a menu button takes focus.
  popup.addEventListener("focusin", () => selection.removeAllRanges());
  dispose = render(() => createComponent(MenuLayer, {}), popup);
  const open = vi.fn();
  scroller.onmousedown = e => holdContextSelection(e as MouseEvent & { currentTarget: HTMLDivElement });
  scroller.oncontextmenu = e => textMenu(e as PointerEvent & { currentTarget: HTMLDivElement }, []);
  scroller.querySelector("a")!.oncontextmenu = e => linkMenu(e as PointerEvent & { currentTarget: HTMLAnchorElement },
    { kind: "external", address: "https://example.com/demo", open });
  const press = (node: Element, button = 2) => node.dispatchEvent(new MouseEvent("mousedown", { button, bubbles: true, cancelable: true }));
  const rightClick = (node: Element) => {
    expect(press(node)).toBe(false);
    node.dispatchEvent(new MouseEvent("contextmenu", { button: 2, bubbles: true, cancelable: true }));
    return popup.querySelector<HTMLButtonElement>(".menu-item")!;
  };
  return { copy, open, selection, scroller, press, rightClick };
}

it("keeps a backward selection inside a link through menu focus and clicking Copy selection", () => {
  const { copy, open, selection, scroller, rightClick, press } = setup();
  const bold = scroller.querySelector("b")!;
  const text = bold.firstChild!;
  selection.setBaseAndExtent(text, 8, text, 2);
  const item = rightClick(bold);
  expect(item.textContent).toContain("Copy selection");
  expect(document.activeElement).toBe(item);
  expect(selection.anchorOffset).toBe(8);
  expect(selection.focusOffset).toBe(2);
  expect(press(item, 0)).toBe(false);
  item.click();
  expect(copy.mock.calls).toEqual([["vel ni"]]);
  expect(selection.toString()).toBe("vel ni");
  expect(open).not.toHaveBeenCalled();
});

it("keeps a range across messages through arrow navigation and keyboard copy", () => {
  const { copy, selection, scroller, rightClick } = setup();
  const first = scroller.querySelector("p")!;
  selection.setBaseAndExtent(first.firstChild!, 4, scroller.querySelector("b")!.firstChild!, 5);
  const selected = selection.toString();
  const item = rightClick(first);
  expect(item.textContent).toContain("Copy");
  item.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true }));
  expect(document.activeElement?.textContent).toContain("Select All");
  expect(selection.toString()).toBe(selected);
  document.activeElement!.dispatchEvent(new KeyboardEvent("keydown", { key: "c", ctrlKey: true, bubbles: true }));
  expect(menu()).toBeUndefined();
  expect(copy.mock.calls).toEqual([[selected]]);
  expect(selection.toString()).toBe(selected);
});

it("keeps Select All bound to the full transcript and leaves ordinary mouse presses alone", () => {
  const { copy, scroller, press, rightClick } = setup();
  expect(press(scroller)).toBe(true);
  activityTexts.set(scroller, () => "Offscreen and visible messages");
  selectActivityAll(scroller);
  expect(press(scroller, 0)).toBe(true);
  rightClick(scroller).click();
  expect(copy.mock.calls).toEqual([["Offscreen and visible messages"]]);
});
