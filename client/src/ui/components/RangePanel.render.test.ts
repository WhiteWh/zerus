// @vitest-environment happy-dom
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { DailyRange } from "../screens/settings/DailyRange";

let dispose: () => void;
const apply = vi.fn();
const el = (selector: string) => document.querySelector<HTMLButtonElement>(selector)!;
const input = (key: string) => document.querySelector<HTMLInputElement>("#daily-analytics-" + key)!;
const day = (date: string) => el('[data-day="' + date + '"]');
const press = async (key: string, shiftKey = false) => {
  document.activeElement!.dispatchEvent(new KeyboardEvent("keydown", { key, shiftKey, bubbles: true, cancelable: true }));
  await Promise.resolve();
};

beforeEach(() => {
  apply.mockReset();
  const root = document.createElement("div");
  document.body.append(root);
  dispose = render(() => createComponent(DailyRange, { from: "2024-02-01", through: "2024-02-29", apply }), root);
  el(".tu-date").click();
});
afterEach(() => {
  dispose();
  document.body.replaceChildren();
});

it("keeps both dates visible and stages a pair of clicks without selecting text or applying", async () => {
  expect(document.activeElement).toBe(el(".tu-date"));
  expect(el(".range-fields .active")).toBeNull();
  expect(el('input[type="date"]')).toBeNull();
  day("2024-02-10").click();
  await Promise.resolve();
  expect(document.activeElement).toBe(day("2024-02-10"));
  expect(input("from").value).toBe("2024-02-10");
  expect(el(".range-fields .active input")).toBe(input("until"));
  day("2024-02-12").click();
  await Promise.resolve();
  expect(input("until").value).toBe("2024-02-12");
  expect(day("2024-02-11").classList.contains("inside")).toBe(true);
  expect(el(".range-fields .active")).toBeNull();
  expect(apply).not.toHaveBeenCalled();
  el(".archive-pop-actions .primary").click();
  expect(apply).toHaveBeenCalledWith("2024-02-10", "2024-02-12");
  expect(document.activeElement).toBe(el(".tu-date"));
});

it("keeps one calendar tab stop and moves across months and leap days without editing until activation", async () => {
  await press("Tab", true);
  expect(document.activeElement).toBe(el(".archive-pop-actions button:last-child"));
  await press("Tab");
  expect(document.activeElement).toBe(input("from"));
  await press("Tab");
  expect(document.activeElement).toBe(input("until"));
  await press("ArrowDown");
  expect(document.activeElement).toBe(day("2024-02-29"));
  await press("PageUp", true);
  expect(document.activeElement).toBe(day("2023-02-28"));
  await press("PageDown", true);
  await press("ArrowRight");
  await press("ArrowRight");
  expect(document.activeElement).toBe(day("2024-03-01"));
  expect(input("until").value).toBe("2024-02-29");
  day("2024-03-01").click();
  await Promise.resolve();
  expect(input("until").value).toBe("2024-03-01");
  await press("Tab");
  expect(document.activeElement).toBe(el(".archive-preset"));
  await press("Escape");
  expect(document.activeElement).toBe(el(".tu-date"));
  expect(el(".range-panel")).toBeNull();
  expect(apply).not.toHaveBeenCalled();
});

it("rejects impossible dates and keeps the month cursor bounded after a manual edit or a preset", async () => {
  const write = (value: string) => {
    input("from").value = value;
    input("from").dispatchEvent(new Event("input", { bubbles: true }));
  };
  write("2024-02-30");
  expect(input("from").getAttribute("aria-invalid")).toBe("true");
  expect(el(".archive-pop-actions .primary").disabled).toBe(true);
  write("1970-01-02");
  expect(el(".range-month button:first-child").disabled).toBe(true);
  expect(day("1970-01-01").disabled).toBe(true);
  day("1970-01-02").focus();
  await press("ArrowLeft");
  expect(document.activeElement).toBe(day("1970-01-02"));
  el(".archive-preset").click();
  expect(day(input("from").value).tabIndex).toBe(0);
  expect(el(".archive-pop-actions .primary").disabled).toBe(false);
  el(".tu-date").click();
  expect(el(".range-panel")).toBeNull();
  expect(apply).not.toHaveBeenCalled();
});
