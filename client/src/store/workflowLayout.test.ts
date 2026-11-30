import { describe, expect, it } from "vitest";
import { measurementLoop, type Definition } from "./sessionWorkflow";
import { autoLayout, boxes, framesAround, hit, moveBy, resized, route, FRAME_MIN_H, FRAME_MIN_W, HEAD, PAD, type Layout } from "./workflowLayout";
import { applyItems, defaultChoice, diffProposal } from "./workflowDiff";

const inside = (outer: { x: number; y: number; w: number; h: number }, inner: { x: number; y: number; w: number; h: number }) =>
  inner.x >= outer.x && inner.y >= outer.y && inner.x + inner.w <= outer.x + outer.w && inner.y + inner.h <= outer.y + outer.h;

describe("workflow canvas layout", () => {
  it("places every step left to right and frames a loop's body", () => {
    const def = measurementLoop();
    const all = boxes(def, {});
    for (const node of def.nodes) expect(all[node.id], node.id).toBeDefined();
    // A frame wider than a step starts a band of its own, below the request.
    expect(all["measure-loop"].y).toBeGreaterThan(all.start.y + all.start.h);
    for (const id of ["measure", "hotspot", "fix"]) expect(inside(all["measure-loop"], all[id]), id).toBe(true);
    // The frame keeps its header band above the body.
    expect(all.measure.y - all["measure-loop"].y).toBeGreaterThanOrEqual(HEAD);
    expect(all.measure.x - all["measure-loop"].x).toBeGreaterThanOrEqual(PAD);
    expect(all.finish.x).toBeGreaterThan(all.review.x);
  });

  it("keeps saved positions and moves a frame with its body", () => {
    const def = measurementLoop();
    const saved: Layout = { ...autoLayout(def), fix: { x: 900, y: 500 } };
    const all = boxes(def, saved);
    expect(all.fix).toMatchObject({ x: 900, y: 500 });
    expect(inside(all["measure-loop"], all.fix)).toBe(true);
    const moved = moveBy(def, all, saved, "measure-loop", 10, 20);
    expect(moved.fix).toEqual({ x: 910, y: 520 });
    expect(moved.measure).toEqual({ x: all.measure.x + 10, y: all.measure.y + 20 });
    expect(moved.start).toEqual(saved.start);
  });

  it("keeps a frame's given size, grows it for its body and lets a carried step out", () => {
    const def = measurementLoop();
    const fitted = boxes(def, autoLayout(def))["measure-loop"];
    const given = { x: fitted.x - 30, y: fitted.y - 10, w: fitted.w + 200, h: fitted.h + 100 };
    const saved: Layout = { ...autoLayout(def), "measure-loop": given };
    expect(boxes(def, saved)["measure-loop"]).toEqual(given);
    // A step past the given size still stretches the frame.
    const far = { ...saved, fix: { x: given.x + given.w + 50, y: given.y + 40 } };
    expect(boxes(def, far)["measure-loop"].w).toBeGreaterThan(given.w);
    // While carried, it does not.
    expect(boxes(def, far, new Set(["fix"]))["measure-loop"]).toEqual(given);
    // Moving the frame carries its size along.
    const moved = moveBy(def, boxes(def, saved), saved, "measure-loop", 15, 25);
    expect(moved["measure-loop"]).toEqual({ x: given.x + 15, y: given.y + 25, w: given.w, h: given.h });
    expect(framesAround(def, "fix")).toEqual(["measure-loop"]);
  });

  it("sizes a frame from any edge, never below the smallest frame", () => {
    const start = { x: 100, y: 100, w: 400, h: 200 };
    expect(resized(start, "se", 50, 30)).toEqual({ x: 100, y: 100, w: 450, h: 230 });
    expect(resized(start, "nw", 20, 10)).toEqual({ x: 120, y: 110, w: 380, h: 190 });
    expect(resized(start, "w", 1000, 0)).toEqual({ x: 500 - FRAME_MIN_W, y: 100, w: FRAME_MIN_W, h: 200 });
    expect(resized(start, "n", 0, 1000).h).toBe(FRAME_MIN_H);
  });

  it("routes a return to the loop as a back edge and hits the innermost step", () => {
    const def = measurementLoop();
    const all = boxes(def, {});
    const back = route(def, all, { from: "fix", outcome: "done", to: "measure-loop" });
    expect(back?.back).toBe(true);
    const forward = route(def, all, { from: "measure", outcome: "ok", to: "hotspot" });
    expect(forward?.back).toBe(false);
    const enter = route(def, all, { from: "measure-loop", outcome: "enter", to: "measure" });
    expect(enter?.enter).toBe(true);
    const fix = all.fix;
    expect(hit(def, all, { x: fix.x + 5, y: fix.y + 5 })).toBe("fix");
    expect(hit(def, all, { x: all["measure-loop"].x + 3, y: all["measure-loop"].y + 3 })).toBe("measure-loop");
    expect(hit(def, all, { x: -500, y: -500 })).toBeUndefined();
  });
});

describe("designer proposal diff", () => {
  const base = measurementLoop();
  const proposal: Definition = {
    ...base,
    nodes: [...base.nodes.map((n) => (n.id === "fix" ? { ...n, label: "Try one fix" } : n)),
      { id: "audit", label: "Audit", kind: { type: "review", reviewer: { type: "person" }, outcomes: ["ok"] } }],
    edges: [...base.edges.filter((e) => !(e.from === "fix" && e.outcome === "blocked")), { from: "fix", outcome: "blocked", to: "audit" }, { from: "audit", outcome: "ok", to: "finish" }],
  };

  it("lists what a proposal adds, changes and removes", () => {
    const items = diffProposal(base, proposal);
    const keys = items.map((i) => `${i.change} ${i.key}`).sort();
    expect(keys).toEqual(["add edge:audit|ok", "add node:audit", "chg edge:fix|blocked", "chg node:fix"]);
    const all = applyItems(base, proposal, items, defaultChoice(items));
    expect(JSON.stringify(all.nodes.find((n) => n.id === "fix"))).toBe(JSON.stringify(proposal.nodes.find((n) => n.id === "fix")));
    expect(all.edges.find((e) => e.from === "fix" && e.outcome === "blocked")?.to).toBe("audit");
    // Taking part of it: the new step without its routes.
    const part = applyItems(base, proposal, items, new Set(["node:audit"]));
    expect(part.nodes.some((n) => n.id === "audit")).toBe(true);
    expect(part.edges.find((e) => e.from === "fix" && e.outcome === "blocked")?.to).toBe("review");
  });

  it("marks what the person changed meanwhile as a conflict and keeps their own additions", () => {
    const mine: Definition = {
      ...base,
      nodes: [...base.nodes.map((n) => (n.id === "fix" ? { ...n, label: "My label" } : n)), { id: "note", label: "Mine", kind: { type: "finish" } }],
    };
    const items = diffProposal(mine, proposal, base);
    const fix = items.find((i) => i.key === "node:fix")!;
    expect(fix.conflict).toBe(true);
    expect(defaultChoice(items).has("node:fix")).toBe(false);
    // A step the person added after the base is not the proposal's to remove.
    expect(items.some((i) => i.key === "node:note")).toBe(false);
    expect(items.find((i) => i.key === "node:audit")?.conflict).toBe(false);
  });
});
