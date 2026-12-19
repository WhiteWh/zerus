// @vitest-environment happy-dom
import { afterEach, describe, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import { openShortcutHelp, setShortcutHelpOrigin, shortcutHelpOrigin } from "../../store/goTo";
import { installShortcutRouter } from "../../store/shortcuts";
import { bindMenuBarrier } from "../../store/ui";
import { ShortcutHelpDialog } from "./ShortcutHelpDialog";

let dispose: (() => void) | undefined;
afterEach(() => {
  dispose?.();
  setShortcutHelpOrigin(null);
  bindMenuBarrier(undefined);
  document.body.replaceChildren();
});

const escape = (target: EventTarget, composing = false) => target.dispatchEvent(
  new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true, isComposing: composing }),
);

async function open() {
  const origin = document.createElement("textarea"), other = document.createElement("input"), host = document.createElement("div");
  document.body.append(origin, other, host);
  const barrier = vi.fn(() => undefined);
  bindMenuBarrier(barrier);
  const uninstall = installShortcutRouter();
  origin.focus();
  openShortcutHelp();
  const unmount = render(() => createComponent(ShortcutHelpDialog, {}), host);
  dispose = () => { unmount(); uninstall(); };
  await Promise.resolve();
  const panel = host.querySelector<HTMLDialogElement>("dialog[open]")!;
  const filter = panel.querySelector("input")!;
  expect(document.activeElement).toBe(filter);
  filter.value = "no matching shortcut";
  filter.dispatchEvent(new Event("input", { bubbles: true }));
  expect(panel.querySelector(".sc-group")).toBeNull();
  return { origin, other, panel, filter, barrier };
}

describe("Keyboard shortcuts dismissal", () => {
  it.each(["dialog", "input", ".dlg-head button", ".dlg-foot button"])("handles Escape on %s and restores the opener", async (selector) => {
    const { origin, panel, barrier } = await open();
    const target = selector === "dialog" ? panel : panel.querySelector<HTMLElement>(selector)!;
    target.focus();
    expect(panel.isConnected).toBe(true);
    expect(escape(target)).toBe(false);
    expect(panel.isConnected).toBe(false);
    expect(document.activeElement).toBe(origin);
    expect(escape(origin)).toBe(true);
    expect(barrier.mock.calls).toEqual([["shortcutHelp", true], ["shortcutHelp", false]]);
  });

  it("allows composition and interaction within the panel, then keeps the new focus outside", async () => {
    const { panel, filter, other } = await open();
    expect(escape(filter, true)).toBe(true);
    panel.querySelector(".hint")!.dispatchEvent(new PointerEvent("pointerdown", { bubbles: true }));
    panel.querySelector("button")!.focus();
    expect(panel.isConnected).toBe(true);
    other.focus();
    expect(shortcutHelpOrigin()).toBeNull();
    expect(document.activeElement).toBe(other);
  });

  it("dismisses on outside press even on a non-focusable surface without consuming the press", async () => {
    const { panel } = await open();
    expect(document.body.dispatchEvent(new PointerEvent("pointerdown", { bubbles: true, cancelable: true }))).toBe(true);
    expect(panel.isConnected).toBe(false);
  });

  it("dismisses on window blur without restoring focus or leaving listeners behind", async () => {
    const { origin, panel, barrier } = await open();
    window.dispatchEvent(new Event("blur"));
    expect(panel.isConnected).toBe(false);
    expect(document.activeElement).not.toBe(origin);
    window.dispatchEvent(new Event("blur"));
    expect(barrier).toHaveBeenCalledTimes(2);
  });
});
