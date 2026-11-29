import { describe, expect, it } from "vitest";
import { addNode, emptyDefinition, measurementLoop, ordered, outcomesOf, removeNode, setEdge, splitList, target, updateNode } from "./sessionWorkflow";

describe("session workflow draft", () => {
  it("names each outcome a node routes", () => {
    const def = measurementLoop();
    const node = (id: string) => def.nodes.find((n) => n.id === id)!.kind;
    expect(outcomesOf(node("start"))).toEqual(["next"]);
    expect(outcomesOf(node("measure-loop"))).toEqual(["enter", "exit"]);
    expect(outcomesOf(node("hotspot"))).toEqual(["found", "clear"]);
    expect(outcomesOf(node("finish"))).toEqual([]);
  });

  it("adds, routes and removes a node with its edges", () => {
    let [def, id] = addNode(emptyDefinition(), "command");
    expect(id).toBe("command");
    def = setEdge(setEdge(def, "start", "next", id), id, "ok", "finish");
    expect(target(def, "start", "next")).toBe("command");
    [def] = addNode(def, "command");
    expect(def.nodes.map((n) => n.id)).toContain("command-2");
    def = removeNode(def, "command");
    expect(def.edges.some((e) => e.from === "command" || e.to === "command")).toBe(false);
    expect(removeNode(def, "start")).toBe(def);
  });

  it("drops the edge of an outcome a node no longer offers", () => {
    const def = updateNode(measurementLoop(), "fix", (node) => ({ ...node, kind: { type: "agent", role: "optimizer", outcomes: splitList("done, ,done") } }));
    expect(target(def, "fix", "done")).toBe("measure-loop");
    expect(target(def, "fix", "blocked")).toBe("");
  });

  it("lists a loop's body right after the loop", () => {
    expect(ordered(measurementLoop()).map((n) => n.id)).toEqual(["start", "measure-loop", "measure", "hotspot", "fix", "review", "finish"]);
  });
});
