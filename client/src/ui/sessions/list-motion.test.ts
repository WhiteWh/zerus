// @vitest-environment happy-dom
import { afterEach, expect, it, vi } from "vitest";
import { creationRowId } from "./creations-ui";
import { listLayout, ROW_HEIGHT } from "./list-layout";
import { listMotion } from "./list-motion";
import type { Row } from "./group-rows";

const height = ROW_HEIGHT.card;
const layout = (...ids: string[]) => listLayout(false)([ids.map(id => ({ type: "card", id } as Row))]);

function fixture() {
  vi.useFakeTimers();
  const root = document.createElement("section");
  const rows = document.createElement("div");
  rows.className = "sp-rows";
  root.append(rows);
  document.body.append(root);
  Object.defineProperty(root, "clientHeight", { value: 320 });
  root.getBoundingClientRect = () => new DOMRect(0, 0, 400, 320);
  const starts = new Map<Element, Keyframe>();
  const cancel = vi.fn();
  vi.spyOn(Element.prototype, "animate").mockImplementation(function (this: Element, frames) {
    starts.set(this, (frames as Keyframe[])[0]);
    return { cancel } as unknown as Animation;
  });
  const row = (key: string, top: number) => {
    const node = document.createElement("div");
    node.className = "vrow";
    node.dataset.key = key;
    node.style.opacity = "1";
    node.getBoundingClientRect = () => new DOMRect(0, top, 400, height);
    rows.append(node);
    return node;
  };
  return { motion: listMotion(), root, rows, row, starts, cancel };
}

afterEach(() => {
  vi.restoreAllMocks();
  vi.useRealTimers();
  document.body.replaceChildren();
});

it("continues an unfinished launch in the same slot and leaves it alone on offscreen appends", () => {
  const { motion, root, row, starts, cancel } = fixture();
  const launch = creationRowId("example");
  const pending = row(launch, 0);
  pending.style.opacity = ".25";
  pending.style.clipPath = "inset(0 0 75% 0)";
  const next = row("next", 23);
  const live = layout("live", "next", "c", "d");
  const play = motion.prepare(root, layout(launch, "next", "c", "d"), live);
  pending.dataset.key = "live";
  pending.style.opacity = "1";
  pending.style.clipPath = "none";
  next.getBoundingClientRect = () => new DOMRect(0, height, 400, height);
  play?.();
  expect(starts.get(pending)).toMatchObject({ opacity: .25, clipPath: "inset(0 0 75% 0)" });
  expect(starts.get(next)?.translate).toBe(`0 ${23 - height}px`);
  expect(root.querySelector(".sp-exiting-row")).toBeNull();
  motion.prepare(root, live, layout("live", "next", "c", "d", "e"))?.();
  expect(cancel).not.toHaveBeenCalled();
  motion.cancel();
  expect(cancel).toHaveBeenCalledTimes(2);
});

it("closes two adjacent archive slots together without cloning the surviving row", () => {
  const { motion, root, rows, row, starts } = fixture();
  row("a", 0);
  row("b", height);
  const remaining = row("c", 2 * height);
  const play = motion.prepare(root, layout("a", "b", "c"), layout("c"));
  remaining.getBoundingClientRect = () => new DOMRect(0, 0, 400, height);
  rows.replaceChildren(remaining);
  play?.();
  expect(starts.get(remaining)?.translate).toBe(`0 ${2 * height}px`);
  expect(root.querySelectorAll(".sp-exiting-row")).toHaveLength(2);
  expect(root.querySelectorAll("[data-key]")).toHaveLength(1);
  vi.advanceTimersByTime(300);
  expect(root.querySelector(".sp-exit-layer")).toBeNull();
});
