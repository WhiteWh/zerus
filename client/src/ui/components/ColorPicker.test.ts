// @vitest-environment happy-dom
import { afterEach, expect, it, vi } from "vitest";
import { createComponent, createSignal } from "solid-js";
import { render } from "solid-js/web";
import { toHex, toHSV } from "../../color";
import { ColorPicker } from "./ColorPicker";

vi.mock("../../i18n", () => ({ tr: (source: string) => source }));
let dispose: (() => void) | undefined;
afterEach(() => { dispose?.(); document.body.replaceChildren(); });

function mount(initial: string, automatic?: string) {
  const [hex, setHex] = createSignal(initial);
  const [busy, setBusy] = createSignal(false);
  dispose = render(() => createComponent(ColorPicker, {
    id: "hex", automatic, get value() { return hex(); }, get busy() { return busy(); }, change: setHex,
  }), document.body);
  const plane = document.querySelector<HTMLElement>(".color-plane")!;
  const hue = document.querySelector<HTMLInputElement>(".color-hue")!;
  const key = (key: string) => plane.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true }));
  return { hex, setHex, plane, hue, setBusy, key };
}

it("round-trips RGB and preserves the hue for neutral samples", () => {
  for (const value of ["#ffffff", "#000000", "#bcbcbc", "#123456", "#ff00ff", "#ffcf33", "#2b97ff"]) {
    expect(toHex(toHSV(value))).toBe(value);
  }
  expect(toHSV("#333333", 278).h).toBe(278);
  expect(toHex({ h: 360, s: 1, v: 1 })).toBe("#ff0000");
});

it("keeps the handle and hue while dragging to black and back", () => {
  const { hex, plane, hue, key, setBusy } = mount("#ff0000");
  plane.setPointerCapture = vi.fn();
  plane.getBoundingClientRect = () => new DOMRect(10, 20, 200, 100);
  const move = (type: string, x: number, y: number) => plane.dispatchEvent(new PointerEvent(type, {
    bubbles: true, clientX: x, clientY: y, pointerId: 7, isPrimary: true, button: 0,
  }));
  move("pointerdown", 10, 20);
  expect(hex()).toBe("#ffffff");
  move("pointermove", 250, 140);
  expect(hex()).toBe("#000000");
  move("pointerup", 250, 140);
  move("pointermove", 80, 20);
  expect(hex()).toBe("#000000");
  hue.value = "180";
  hue.dispatchEvent(new Event("input", { bubbles: true }));
  key("ArrowUp");
  expect(hex()).toBe("#000303");
  key("ArrowLeft");
  expect(plane.getAttribute("aria-valuenow")).toBe("99");
  setBusy(true);
  key("ArrowUp");
  expect(hex()).toBe("#000303");
});

it("distinguishes automatic from an explicit color and validates typed values", () => {
  const { hex, setHex } = mount("", "#6677ff");
  const auto = document.querySelector<HTMLButtonElement>(".color-controls button")!;
  expect(auto.getAttribute("aria-pressed")).toBe("true");
  const swatches = document.querySelectorAll<HTMLButtonElement>(".cd-swatch");
  expect(swatches).toHaveLength(24);
  swatches[5].click();
  expect(hex()).toBe("#6677ff");
  expect(auto.getAttribute("aria-pressed")).toBe("false");
  setHex("#bad");
  expect(document.querySelector("[role=alert]")).toBeTruthy();
  auto.click();
  expect(hex()).toBe("");
  expect(document.querySelector("[role=alert]")).toBeNull();
});
