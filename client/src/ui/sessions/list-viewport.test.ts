import { describe, expect, it, vi } from "vitest";
import { listLayout, sameLayout, ROW_HEIGHT } from "./list-layout";
import { anchoredTop, visibleKeys } from "./list-viewport";
import type { Row } from "./group-rows";
// These geometries use upstream's 94 px card: the fork's compact rows (WhiteWh).
vi.mock("./session-prefs", async (actual) => ({ ...(await actual<typeof import("./session-prefs")>()), compactSessionRows: () => true }));

const card = (id: string, compactRow = false): Row => ({
  type: "card", id, compactRow, session: { key: id } as never, expandable: false, expanded: false,
});
const group = (name: string, n: number) => Array.from({ length: n }, (_, i) => card(name + i));

describe("project geometry and the session viewport", () => {
  it("keeps the following row fixed as a terminal is selected, identified and linked", () => {
    const build = listLayout(false);
    const ordinary = build([[card("terminal"), card("next")]]);
    for (const program of ["unknown", "sh", "codex"]) {
      for (const fromParent of [undefined, { name: "codex/p/owner" }]) {
        const row = card("terminal");
        if (row.type !== "card") throw Error("expected a session card");
        row.session.discovered = { machine: "peer", id: "42:1:100", program };
        row.fromParent = fromParent;
        const loaded = build([[row, card("next")]]);
        expect(loaded.height(0)).toBe(ordinary.height(0));
        expect(loaded.start(1)).toBe(ordinary.start(1));
        expect(sameLayout(loaded, ordinary)).toBe(true);
        expect(build([[{ ...row, compactRow: true }]]).height(0)).toBe(ROW_HEIGHT.collapsedRow);
      }
    }
  });

  it("reuses just the unchanged projects across filters, reorders and a same-length edit", () => {
    const build = listLayout(false);
    const a = group("a", 240), b = group("b", 20), c = group("c", 2);
    const all = build([a, [], b, c]);
    const one = build([b]);
    expect(one.sections[0].block).toBe(all.sections[1].block);
    expect(one.get("a2")).toBeUndefined();
    expect(one.get("b2")).toBe(2);
    expect(one.start(2)).toBe(188);
    expect(all.get("b2")).toBe(242);
    expect(all.start(242)).toBe(242 * 94);
    const moved = build([c, b, a]);
    expect(moved.get("b2")).toBe(4);
    expect(moved.keyAt(22)).toBe("a0");
    expect(moved.start(22)).toBe(22 * 94);
    expect(moved.sections[2].block).toBe(all.sections[0].block);
    expect(sameLayout(all, moved)).toBe(false);
    expect(sameLayout(all, build([a, group("b", 20), c]))).toBe(true);
    const edited = build([a, [card("new"), ...b.slice(1)], c]);
    expect(sameLayout(all, edited)).toBe(false);
    expect(edited.get("b0")).toBeUndefined();
    expect(edited.keyAt(240)).toBe("new");
    expect(edited.sections[2].block).toBe(all.sections[2].block);
  });

  it("handles mixed heights, compact tiles and exact edges in both directions", () => {
    const rows = [card("0", true), card("1"), card("2", true), ...group("x", 19)];
    const build = listLayout(false);
    const panel = build([rows]), strip = listLayout(true)([rows]);
    expect(panel.start(3)).toBe(174);
    expect(strip.start(3)).toBe(282);
    expect(strip.height(0)).toBe(94);
    expect(panel.height(0)).toBe(40);
    expect(panel.start(panel.count)).toBe(panel.total);
    expect(sameLayout(panel, build([[card("0"), card("1", true), ...rows.slice(2)]]))).toBe(false);
    expect(visibleKeys(panel, 0, 40)).toEqual(rows.slice(0, 7).map(r => r.id));
    expect(visibleKeys(panel, 0, 41)).toHaveLength(8);
    expect(visibleKeys(panel, panel.start(9), 94)).toEqual(rows.slice(3, 16).map(r => r.id));
    expect(visibleKeys(panel, 1_000_000, 94)).toEqual(rows.slice(-7).map(r => r.id));
    expect(visibleKeys(panel, 50, 0)).toEqual([]);
    expect(visibleKeys(build([]), 10, 100)).toEqual([]);
  });

  it("keeps the first surviving visible row through large inserts, removals and height changes", () => {
    const build = listLayout(false);
    const rows = group("a", 600);
    const old = build([rows]);
    const top = 94 * 200 + 27;
    const prefix = group("b", 120);
    const next = build([prefix, [...rows.slice(0, 200), ...rows.slice(201)]]);
    const anchored = anchoredTop(old, next, top, 720)!;
    expect(anchored).toBe(top + 119 * 94);
    expect(visibleKeys(next, anchored, 720)).toContain("a201");
    expect(anchoredTop(next, old, anchored, 720)).toBe(top - 94);
    expect(anchoredTop(old, build([[card("a0", true), ...rows.slice(1)]]), top, 720)).toBe(top - 54);
    expect(anchoredTop(old, build([prefix]), top, 720)).toBeUndefined();
    expect(anchoredTop(old, build([rows.slice(0, 201)]), top, 720)).toBe(94 * 201 - 720);
  });

  it("holds the nearby sessions when an archived parent's child returns to its own rank", () => {
    const rows = group("a", 160);
    const build = listLayout(false);
    const old = build([rows]);
    const top = 45 * 94 + 19;
    // The parent disappears, its surviving child and compact former-parent
    // container land far below. The next ordinary row must not leave the screen.
    const regrouped = build([[...rows.slice(0, 45), ...rows.slice(47, 132), card("former", true), rows[46], ...rows.slice(132)]]);
    expect(anchoredTop(old, regrouped, top, 651)).toBe(top - 188);
    expect(anchoredTop(old, regrouped, top + 94, 651)).toBe(top + 94 - 188);
  });

  it("ignores a departing row that moves far before its removal in either direction", () => {
    for (const strip of [false, true]) {
      const rows = group("a", 160);
      rows[69] = card("a69", true);
      const build = listLayout(strip);
      const old = build([rows]);
      const others = [...rows.slice(0, 70), ...rows.slice(71)];
      const top = old.start(70) + 10;
      const after = build([others]);
      for (const moved of [build([[rows[70], ...others]]), build([[...others, rows[70]]])]) {
        const first = anchoredTop(old, moved, top, 550)!;
        expect(first).toBe(top + moved.start(moved.get("a71")!) - old.start(71));
        expect(anchoredTop(moved, after, first, 550)).toBe(top - 94);
      }
    }
  });

  it("prefers nearby rows even if an unrelated bulk update also changes the list size", () => {
    const build = listLayout(false);
    const rows = group("a", 160), old = build([rows]);
    const top = 70 * 94 + 19;
    const next = build([[rows[70], ...rows.slice(0, 70), ...rows.slice(71, 88)]]);
    expect(anchoredTop(old, next, top, 550)).toBe(top);
  });

  it("does not follow a whole relocated subtree when it is the only content left in view", () => {
    const build = listLayout(false);
    const rows = group("a", 120), old = build([rows]);
    const next = build([[...rows.slice(0, 30), ...rows.slice(42), ...rows.slice(31, 42)]]);
    const top = 30 * 94 + 35;
    expect(anchoredTop(old, next, top, 620)).toBe(top);
  });

  it("reads a bounded range even deep in a 100k catalog", () => {
    const parts = Array.from({ length: 500 }, (_, i) => group(i + "-", 200));
    const build = listLayout(false);
    const all = build(parts);
    const restored = build(parts);
    expect(restored.sections.every(({ block }, i) => block === all.sections[i].block)).toBe(true);
    let reads = 0;
    const keys = visibleKeys({ ...restored, start: i => { reads++; return restored.start(i); } }, 94 * 91_430, 700);
    expect(keys).toEqual(parts[457].slice(24, 44).map(r => r.id));
    expect(reads).toBeLessThan(32);
    let lookups = 0;
    const other = build([parts[0], ...parts.slice(458), ...parts.slice(1, 458)]);
    const target = anchoredTop(restored, { ...other, get: id => { lookups++; return other.get(id); } }, 94 * 91_430, 700);
    expect(target).toBe(94 * 91_430);
    expect(lookups).toBe(8);
  });
});
