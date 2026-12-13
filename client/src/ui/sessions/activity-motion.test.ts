// @vitest-environment happy-dom
import { afterEach, expect, it, vi } from "vitest";
import { activityMotion } from "./activity-motion";
import { activityReadingRows } from "./activity-anchor";

function fixture() {
  vi.useFakeTimers();
  const root = document.createElement("section");
  root.innerHTML = '<div class="act-col"><div class="act-virtual-flow"></div></div>';
  document.body.append(root);
  const flow = root.querySelector(".act-virtual-flow")!;
  Object.defineProperty(root, "clientHeight", { value: 400 });
  root.getBoundingClientRect = () => new DOMRect(0, 0, 600, 400);
  const moves = vi.spyOn(Element.prototype, "animate").mockImplementation(() => ({ cancel: vi.fn() }) as unknown as Animation);
  const add = (top: number, height = 90) => {
    const row = document.createElement("div"), card = document.createElement("article");
    row.className = "act-virtual-row";
    card.id = `item-${flow.children.length}`;
    row.append(card); flow.append(row);
    const set = (y: number, residual = 0) => {
      row.getBoundingClientRect = () => new DOMRect(0, y, 600, height);
      card.getBoundingClientRect = () => new DOMRect(0, y + residual, 600, height);
    };
    set(top);
    return { card, set };
  };
  const motion = activityMotion();
  return { add, root, moves, motion, settle: () => motion.settle(root) };
}

afterEach(() => {
  vi.restoreAllMocks(); vi.useRealTimers(); document.body.replaceChildren();
});

it("retargets a burst from the painted positions while the reading anchor sees final layout", () => {
  const { add, root, moves, settle, motion } = fixture();
  const first = add(300);
  settle();
  expect(moves).not.toHaveBeenCalled();
  first.set(200);
  const second = add(300);
  settle();
  expect(moves.mock.calls).toHaveLength(2);
  for (const [frames] of moves.mock.calls) expect((frames as Keyframe[])[0].translate).toBe("0 100px");
  const original = moves.mock.results[0].value;
  first.set(200, 36); second.set(300, 36);
  settle();
  expect(moves.mock.calls).toHaveLength(2);
  expect(activityReadingRows(root).offset(first.card.id)).toBe(200);
  second.card.style.opacity = ".82";
  first.set(100, 36); second.set(200, 36); add(300);
  settle();
  expect(original.cancel).toHaveBeenCalledOnce();
  expect(moves.mock.calls).toHaveLength(5);
  expect((moves.mock.calls[3][0] as Keyframe[])[0].opacity).toBe(.82);
  for (const [frames] of moves.mock.calls.slice(2)) expect((frames as Keyframe[])[0].translate).toBe("0 136px");
  motion.suspend();
  expect(moves.mock.results[4].value.cancel).not.toHaveBeenCalled();
  vi.advanceTimersByTime(250);
  expect(moves.mock.results[4].value.cancel).toHaveBeenCalledOnce();
  first.set(40); settle();
  expect(moves.mock.calls).toHaveLength(5);
});

it("reveals a middle insertion as space opens and cancels all motion on reset", () => {
  const { add, moves, settle, motion } = fixture();
  const a = add(100), b = add(200);
  settle();
  const middle = add(100);
  b.card.parentElement!.before(middle.card.parentElement!);
  a.set(0);
  settle();
  expect(moves.mock.instances).toEqual([a.card, middle.card]);
  expect((moves.mock.calls[1][0] as Keyframe[])[0].clipPath).toBe("inset(0 0 90px)");
  motion.reset();
  for (const { value } of moves.mock.results) expect(value.cancel).toHaveBeenCalledOnce();
  expect(vi.getTimerCount()).toBe(0);
});

it("keeps a viewport-sized new reply visible and ignores distant retained rows", () => {
  const { add, moves, settle, motion } = fixture();
  const retained = add(-1200), last = add(300);
  settle();
  retained.set(-2000); last.set(-500); add(-400, 790);
  settle();
  expect(moves).toHaveBeenCalledOnce();
  const first = (moves.mock.calls[0][0] as Keyframe[])[0];
  expect(first.translate).toBe("0 0px");
  expect(first.opacity).toBeGreaterThan(0);
  expect(first.clipPath).toBeUndefined();
  motion.reset();
});
