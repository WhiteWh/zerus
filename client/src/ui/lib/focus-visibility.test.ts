// @vitest-environment happy-dom
import { afterEach, beforeEach, expect, it } from "vitest";
import { installFocusVisibility } from "./focus-visibility";

let remove: () => void;
let opener: HTMLButtonElement, cancel: HTMLButtonElement;
const pointerFocus = () => document.documentElement.hasAttribute("data-pointer-focus");
const press = (key: string, init: KeyboardEventInit = {}) =>
  opener.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, ...init }));
const down = (pointerType = "mouse") =>
  opener.dispatchEvent(new PointerEvent("pointerdown", { pointerType, bubbles: true }));

beforeEach(() => {
  opener = document.createElement("button");
  cancel = document.createElement("button");
  document.body.append(opener, cancel);
  remove = installFocusVisibility(window);
});
afterEach(() => {
  remove();
  document.body.replaceChildren();
});

it.each(["mouse", "pen", "touch"])("tracks %s before focus moves, through a deferred restore", async type => {
  expect(pointerFocus()).toBe(false);
  opener.addEventListener("pointerdown", event => {
    event.stopPropagation();
    cancel.focus();
    expect(pointerFocus()).toBe(true);
  });
  down(type);
  expect(document.activeElement).toBe(cancel);
  await Promise.resolve();
  opener.focus();
  expect(document.activeElement).toBe(opener);
  expect(pointerFocus()).toBe(true);
});

it.each(["Tab", "ArrowDown", "Enter", " ", "Escape", "k"])("restores keyboard styling before handling %s", key => {
  down();
  opener.addEventListener("keydown", event => {
    event.stopPropagation();
    event.preventDefault();
    expect(pointerFocus()).toBe(false);
  });
  press(key, { shiftKey: key === "Tab", metaKey: key === "k" });
  opener.click();
  opener.dispatchEvent(new PointerEvent("pointermove", { bubbles: true }));
  expect(pointerFocus()).toBe(false);
});

it("keeps the active control and ignores bare modifiers and composition", () => {
  opener.focus();
  down();
  for (const key of ["Shift", "Control", "Alt", "Meta", "AltGraph"]) press(key);
  press("Enter", { isComposing: true });
  expect(pointerFocus()).toBe(true);
  expect(document.activeElement).toBe(opener);
  press("Tab");
  expect(pointerFocus()).toBe(false);
  down();
  expect(pointerFocus()).toBe(true);
});

it("restores browser defaults on disposal", () => {
  down();
  remove();
  down();
  expect(pointerFocus()).toBe(false);
});
