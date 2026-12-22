// @vitest-environment happy-dom
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";

const opened = vi.hoisted(() => ({ external: [] as string[], file: vi.fn() }));
vi.mock("./sessionFiles", () => ({
  openExternal: (url: string) => { opened.external.push(url); },
  openSessionFile: opened.file,
}));
import * as bridge from "../../bridge";
import { menu, setMenu } from "../../store/ui";
import { ActivitySession, Body, HighlightQuery } from "./MarkdownBody";
import type { Session } from "./types";
import { loadMarkdown } from "./markdown";
import { DIFF, MESSAGE } from "./unfenced-diff.fixture";

// zerus-5wmh.13.8.2: the Activity's Markdown renderer, which thinking and
// subagent reports now use too, links inline code that is exactly one web
// address (MarkdownHtml.cpp:299-311,375-408).
let dispose: (() => void) | undefined;
beforeAll(async () => { await loadMarkdown(); });
afterEach(() => {
  document.getSelection()?.removeAllRanges();
  dispose?.(); dispose = undefined; document.body.replaceChildren(); opened.external.length = 0;
  opened.file.mockClear(); setMenu(undefined); vi.restoreAllMocks();
});

function mount(text: string) {
  const host = document.createElement("div");
  document.body.append(host);
  dispose = render(() => createComponent(Body, { text }), host);
  return host;
}

describe("the Activity Markdown body", () => {
  it("keeps the authored jump in an ordered list and the continuation under item 3", () => {
    const host = mount([
      "1. First", "2. Second", "3. Third", "   4-5-6-7-8-9 -- continuation",
      "10. Tenth", "11. Eleventh", "12. Twelfth", "13. Thirteenth",
    ].join("\n"));
    const items = [...host.querySelectorAll("ol > li")];
    expect(items.map((item) => item.getAttribute("value"))).toEqual(["1", "2", "3", "10", "11", "12", "13"]);
    expect(items[2].textContent).toBe("Third\n4-5-6-7-8-9 -- continuation");
  });

  it.each([1, 5])("keeps consecutive numbering starting at %i", (start) => {
    const numbers = [start, start + 1, start + 2];
    const host = mount(numbers.map((number) => `${number}. Item`).join("\n"));
    expect(host.querySelector("ol")?.getAttribute("start")).toBe(String(start));
    let next = start;
    const displayed = [...host.querySelectorAll("ol > li")].map((item) => {
      const marker = item.getAttribute("value");
      if (marker !== null) next = Number(marker);
      return next++;
    });
    expect(displayed).toEqual(numbers);
  });

  it("renders an address written as inline code as a link styled as code, opened outside", () => {
    const host = mount("See `https://example.com/docs` and **bold** text.");
    const link = host.querySelector("a")!;
    expect(link.getAttribute("href")).toBe("https://example.com/docs");
    expect(link.querySelector("code")?.textContent).toBe("https://example.com/docs");
    expect(host.querySelector("b")?.textContent).toBe("bold");
    link.click();
    expect(opened.external).toEqual(["https://example.com/docs"]);
  });

  it("keeps other inline code as code, and a code span inside a link as that one link", () => {
    const host = mount("Run `npm test`, then [`https://a.example`](https://b.example).");
    expect([...host.querySelectorAll("code")].map((c) => c.textContent)).toEqual(["npm test", "https://a.example"]);
    const links = host.querySelectorAll("a");
    expect(links).toHaveLength(1);
    expect(links[0].getAttribute("href")).toBe("https://b.example");
  });
});

describe("message link menus", () => {
  function commands(node: Element) {
    const event = new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 43, clientY: 72 });
    node.dispatchEvent(event);
    expect(event.defaultPrevented).toBe(true);
    expect(menu()).toMatchObject({ x: 43, y: 72 });
    return menu()!.items.filter(item => "label" in item);
  }

  it("uses the whole formatted label and the original address, including query and fragment", () => {
    const copy = vi.spyOn(bridge, "copyVerbatim").mockResolvedValue();
    const url = "https://example.com/demo?a=1&b=2#level";
    const host = mount(`[Play **level 9**](${url})`);
    const items = commands(host.querySelector("a b")!);
    expect(items.map(i => i.label)).toEqual(["Open in browser", "Copy link address", "Copy link text"]);
    expect(opened.external).toEqual([]);
    expect(copy).not.toHaveBeenCalled();
    items[1].action!(); items[2].action!();
    expect(copy.mock.calls).toEqual([[url], ["Play level 9"]]);
    items[0].action!();
    expect(opened.external).toEqual([url]);
  });

  it("allows a drag inside an address without opening it and keeps explicit activation available", async () => {
    const url = "https://example.com/demo";
    const link = mount(url).querySelector("a")!;
    const node = link.firstChild!;
    link.dispatchEvent(new MouseEvent("mousedown", { button: 0, bubbles: true }));
    expect(link.hasAttribute("href")).toBe(false);
    await new Promise(resolve => setTimeout(resolve, 0));
    expect(link.getAttribute("href")).toBe(url);
    link.dispatchEvent(new MouseEvent("mousedown", { button: 0, bubbles: true }));
    link.dispatchEvent(new MouseEvent("mouseup", { button: 0, bubbles: true }));
    expect(link.getAttribute("href")).toBe(url);
    document.getSelection()!.setBaseAndExtent(node, 8, node, 15);
    link.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true, detail: 1 }));
    expect(opened.external).toEqual([]);
    expect(document.getSelection()?.toString()).toBe("example");
    link.click();
    expect(opened.external).toEqual([url]);
    document.getSelection()?.removeAllRanges();
    link.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true, detail: 1 }));
    expect(opened.external).toEqual([url, url]);
  });

  it("avoids a second copy command for a bare URL and leaves rejected schemes inert", () => {
    const host = mount("`https://example.com/docs` [bad](javascript:alert) [unsafe](data:text/html,test)");
    expect(host.querySelectorAll("a")).toHaveLength(1);
    expect(commands(host.querySelector("a code")!).map(i => i.label)).toEqual(["Open in browser", "Copy link address"]);
  });

  it("offers a visualization as a file on the original peer without embedding or opening it on render", () => {
    const session = { computer: "peer", catalogKey: "run:1" } as Session;
    const path = "/srv/example/preview.html", title = "<img src=x> [preview]";
    const text = "\ue200visualize\ue202" + JSON.stringify({ path, mode: "wide", title }) + "\ue201";
    dispose = render(() => createComponent(ActivitySession.Provider, {
      value: () => session, get children() { return createComponent(Body, { text }); },
    }), document.body);
    const link = document.querySelector("a")!;
    expect(link.textContent).toBe(title);
    expect(link.getAttribute("href")).toBe(path);
    expect(document.querySelector("img, iframe, script")).toBeNull();
    expect(opened.file).not.toHaveBeenCalled();
    link.click();
    expect(opened.file).toHaveBeenCalledExactlyOnceWith(session, path);
    expect(opened.external).toEqual([]);
    expect(commands(link).map(i => i.label)).toEqual(["Open file reference", "Copy link address", "Copy link text"]);
  });

  it("retains a relative path and its original session when opening the file reference", () => {
    const copy = vi.spyOn(bridge, "copyVerbatim").mockResolvedValue();
    const first = { computer: "peer", catalogKey: "run:1" } as Session;
    let current = first;
    const path = "../assets/demo.mp4";
    dispose = render(() => createComponent(ActivitySession.Provider, {
      value: () => current, get children() { return createComponent(Body, { text: `[Video](${path})` }); },
    }), document.body);
    const items = commands(document.querySelector("a")!);
    current = { computer: "", catalogKey: "run:2" } as Session;
    items[1].action!();
    expect(copy).toHaveBeenCalledWith(path);
    expect(opened.file).not.toHaveBeenCalled();
    expect(items[0].label).toBe("Open file reference");
    items[0].action!();
    expect(opened.file).toHaveBeenCalledWith(first, path);
    expect(opened.external).toEqual([]);
  });

  it("copies a session URI verbatim and never offers to open it in a browser", () => {
    const copy = vi.spyOn(bridge, "copyVerbatim").mockResolvedValue();
    const uri = "zerus://session?host=remote&machine=11111111-2222-4333-8444-555555555555&name=before&conversation=c";
    const host = mount(`[Session](${uri})`);
    const items = commands(host.querySelector(".act-session-link")!);
    expect(items.map(i => i.label)).toEqual(["Open session", "Copy session reference", "Copy link text"]);
    items[1].action!();
    expect(copy).toHaveBeenCalledWith(uri);
    expect(opened.external).toEqual([]);
  });
});

describe("a search hit's Markdown (zerus-5wmh.13.17.5)", () => {
  it("highlights the query inside formatting, inline code, code blocks and links, and nowhere without a query", () => {
    const text = "Find the **Needle** in `needle()` and [a needle link](https://example.com).\n\n```\nneedle block\n```";
    const host = document.createElement("div");
    document.body.append(host);
    dispose = render(() => createComponent(HighlightQuery.Provider, { value: () => "needle", get children() { return createComponent(Body, { text }); } }), host);
    expect([...host.querySelectorAll("mark")].map((m) => m.textContent)).toEqual(["Needle", "needle", "needle", "needle"]);
    expect(host.querySelector("b mark")?.textContent).toBe("Needle");
    expect(host.querySelector("code mark")?.textContent).toBe("needle");
    expect(host.querySelector("a mark")?.textContent).toBe("needle");
    expect(host.querySelector("pre mark")?.textContent).toBe("needle");
    dispose(); dispose = undefined; host.replaceChildren();
    dispose = render(() => createComponent(Body, { text }), host);
    expect(host.querySelectorAll("mark")).toHaveLength(0);
  });
});

describe("a message with an unfenced unified diff (zerus-jj9jp)", () => {
  it("shows the diff as one code block, its + and - lines never as bullets", () => {
    const host = mount(MESSAGE);
    const code = host.querySelectorAll("pre.act-code");
    expect(code).toHaveLength(1);
    expect(code[0].textContent).toBe(DIFF);
    expect(host.querySelector("p")?.textContent).toBe("Runtime diff:");
    // Only the prose after the diff is a list.
    expect([...host.querySelectorAll("li")].map((li) => li.textContent)).toEqual(["it keeps old totals", "adds one counter"]);
    expect([...host.querySelectorAll("p")].map((p) => p.textContent)).toEqual(["Runtime diff:", "Please review the weighting."]);
  });
});
