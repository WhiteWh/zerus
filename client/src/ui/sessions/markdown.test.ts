import { describe, expect, it } from "vitest";
import { Lexer } from "marked";
import { MAX_DEPTH, MAX_SOURCE, decodeEntities, linkKind, loadMarkdown, markdownReady, markdownTree, parseMarkdown, plainBlocks, type Inline, type ListItem, type MarkdownBlock } from "./markdown";
import { SCREENSHOT_TABLE } from "../../perf/fixtures/markdownTables";

const parse = (text: string) => parseMarkdown(text, Lexer);
const t = (text: string): Inline => ({ kind: "text", text });
const p = (...inline: Inline[]): MarkdownBlock => ({ kind: "p", inline });
const item = (text: string, extra: Partial<Omit<ListItem, "blocks">> = {}) =>
  ({ task: false, checked: false, ...extra, blocks: [{ kind: "text", inline: [t(text)] }] });

describe("Activity Markdown blocks (CommonMark)", () => {
  it("lets a list interrupt the paragraph before it, as the owner's reply showed", () => {
    expect(parse("My proposal:\n- one\n- two")).toEqual([
      p(t("My proposal:")),
      { kind: "list", ordered: false, start: 1, items: [item("one"), item("two")] },
    ]);
  });

  it("parses ordered lists with their start, nested lists and task lists", () => {
    expect(parse("   3) third\n   7) seventh")).toEqual([
      { kind: "list", ordered: true, start: 3, items: [item("third", { number: 3 }), item("seventh", { number: 7 })] },
    ]);
    const [nested] = parse("- outer\n  - inner");
    if (nested.kind !== "list") throw Error("no list");
    expect(nested.items[0].blocks).toEqual([
      { kind: "text", inline: [t("outer")] },
      { kind: "list", ordered: false, start: 1, items: [item("inner")] },
    ]);
    expect(parse("- [x] done\n- [ ] open")).toEqual([
      { kind: "list", ordered: false, start: 1, items: [item("done", { task: true, checked: true }), item("open", { task: true })] },
    ]);
  });

  it("parses ATX and setext headings, quotes, rules and code blocks", () => {
    expect(parse("# One\n\nHeading\n---\n\n> quoted *text*\n\n***\n\n    indented\n\n```ts\nconst a = 1 < 2;\n```")).toEqual([
      { kind: "heading", level: 1, inline: [t("One")] },
      { kind: "heading", level: 2, inline: [t("Heading")] },
      { kind: "quote", blocks: [p(t("quoted "), { kind: "em", children: [t("text")] })] },
      { kind: "hr" },
      { kind: "code", text: "indented" },
      { kind: "code", text: "const a = 1 < 2;" },
    ]);
  });

  it("keeps fenced tables as code, including longer and unclosed fences", () => {
    expect(parse("Before\n\n````md\n" + SCREENSHOT_TABLE + "\n```\n````\nAfter")).toEqual([
      p(t("Before")), { kind: "code", text: SCREENSHOT_TABLE + "\n```" }, p(t("After")),
    ]);
    expect(parse("~~~md\n" + SCREENSHOT_TABLE)).toEqual([{ kind: "code", text: SCREENSHOT_TABLE }]);
  });
});

describe("Codex visualization references in Activity", () => {
  const marker = (data: unknown) => "\ue200visualize\ue202" + JSON.stringify(data) + "\ue201";
  const file = (href: string, label: string): Inline => ({ kind: "file", href, children: [t(label)] });

  it("uses the HTML filename for wide and regular references among paragraphs", () => {
    const path = "/work/example/.local/design-20260101/example-duet.html";
    const ref = marker({ path, mode: "wide" });
    expect(parse("Before\n\n" + ref + "\n\nAfter")).toEqual([p(t("Before")), p(file(path, "example-duet.html")), p(t("After"))]);
    expect(parse("See " + marker({ path }) + " and " + ref + ".")).toEqual([p(
      t("See "), file(path, "example-duet.html"), t(" and "), file(path, "example-duet.html"), t("."),
    )]);
  });

  it("preserves JSON paths and literal titles independently of Markdown", () => {
    const path = "C:\\work\\files & notes\\[draft]_v2_.html";
    const title = "Пример **A** &amp; B";
    expect(parse(marker({ mode: "wide", title, path }))).toEqual([p(file(path, title))]);
    expect(parse(marker({ path: "C:\\work\\я.html" }))).toEqual([p(file("C:\\work\\%D1%8F.html", "я.html"))]);
    expect(parse(marker({ path: "/tmp/50%?#.html" }))).toEqual([p(file("/tmp/50%25%3F%23.html", "50%?#.html"))]);
    expect(parse(marker({ path: "/tmp/схема 1.html" }))).toEqual([p(file("/tmp/схема 1.html", "схема 1.html"))]);
  });

  it("leaves code, containing links and incomplete output alone", () => {
    const ref = marker({ path: "/tmp/demo.html" });
    expect(parse("`" + ref + "`")).toEqual([p({ kind: "code", text: ref })]);
    expect(parse("```text\n" + ref + "\n```")).toEqual([{ kind: "code", text: ref }]);
    expect(parse("[" + ref + "](https://example.com)")).toEqual([p({ kind: "external", href: "https://example.com", children: [t(ref)] })]);
    const partial = ref.slice(0, -1);
    expect(parse(partial)).toEqual([p(t(partial))]);
    expect(parse(partial + "\n" + ref)).toEqual([p(t(partial + "\n"), file("/tmp/demo.html", "demo.html"))]);
  });

  it("keeps malformed, oversized and non-file targets literal, including URLs inside JSON", () => {
    for (const raw of ["\ue200visualize\ue202{bad json}\ue201", marker(null), marker({ path: 42 }),
      marker({ path: "/tmp/demo.html", mode: "bad" }), marker({ path: "/tmp/demo.html", title: {} }),
      marker({ path: "/tmp/demo.html", title: "bad\nlabel" }),
      ...["/tmp/test.png", "local.html", "file:///tmp/test.html", "https://example.com/demo.html", "x://demo.html", "javascript:test.html",
        "//server/share/test.html", "\\\\server\\share\\test.html", "/tmp/bad\nline.html", "/" + "я".repeat(4096) + ".html"].map(path => marker({ path })),
    ]) expect(parse(raw)).toEqual([p(t(raw))]);
  });
});

describe("Activity Markdown inlines", () => {
  it("parses emphasis, strong, strikethrough, code spans, escapes and hard breaks", () => {
    expect(parse("*em* **bold** ~~gone~~ `a < b & c` \\*not em\\* line  \nnext")).toEqual([p(
      { kind: "em", children: [t("em")] }, t(" "), { kind: "bold", children: [t("bold")] }, t(" "),
      { kind: "del", children: [t("gone")] }, t(" "), { kind: "code", text: "a < b & c" }, t(" *not em* line"),
      { kind: "br" }, t("next"),
    )]);
  });

  it("keeps raw HTML literal and decodes entity references", () => {
    expect(parse("x <b>bold</b> &amp; &#169; &#x1F600; &bogus;")).toEqual([p(t("x <b>bold</b> & \u00a9 \u{1F600} &bogus;"))]);
    expect(parse("<div>\nraw\n</div>")).toEqual([p(t("<div>\nraw\n</div>"))]);
    expect(decodeEntities("&#0; &#xD800;")).toBe("\ufffd \ufffd");
  });

  it("links HTTP URLs outside and paths as file references, keeping other schemes as text", () => {
    expect(parse("Use [archive](/tmp/a.tar), https://example.com/doc. and www.example.com/docs")).toEqual([p(
      t("Use "), { kind: "file", href: "/tmp/a.tar", children: [t("archive")] }, t(", "),
      { kind: "external", href: "https://example.com/doc", children: [t("https://example.com/doc")] }, t(". and "),
      { kind: "external", href: "http://www.example.com/docs", children: [t("www.example.com/docs")] },
    )]);
    expect(parse("[custom](mailto:person@example.com) [bad](javascript:alert(1))")).toEqual([
      p(t("[custom](mailto:person@example.com) [bad](javascript:alert(1))")),
    ]);
    for (const href of ["docs/a.md:12", "file:///tmp/b.md", "C:/work/c.cpp:4", "C:\\work\\c.cpp:4"]) expect(linkKind(href)).toBe("file");
    expect(linkKind("ssh://host")).toBeUndefined();
  });

  it("links inline code that is exactly one bare web address, styled as code (MarkdownHtml.cpp:299-311)", () => {
    const code = (text: string): Inline => ({ kind: "code", text });
    const web = (href: string, text: string): Inline => ({ kind: "external", href, children: [code(text)] });
    expect(parse("Open `https://example.com/docs?a=1` or `www.example.com`.")).toEqual([p(
      t("Open "), web("https://example.com/docs?a=1", "https://example.com/docs?a=1"), t(" or "),
      web("http://www.example.com", "www.example.com"), t("."),
    )]);
    // Only a whole address: anything around it, or another kind of text, stays code.
    for (const text of ["https://example.com.", "see https://example.com", "https://exa mple.com", "www.", "npm test",
      "file:///tmp/a", "/tmp/a.txt", "[a](https://example.com)", "<https://example.com>", "mailto:person@example.com"]) {
      expect(parse(`\`${text}\``)).toEqual([p(code(text))]);
    }
    // Inside a link it stays that link's text.
    expect(parse("[`https://a.example`](https://b.example)")).toEqual([p(
      { kind: "external", href: "https://b.example", children: [code("https://a.example")] },
    )]);
  });

  it("never loads an image: it becomes a link to its target", () => {
    expect(parse("![chart](https://example.com/c.png) ![](/tmp/local.png)")).toEqual([p(
      { kind: "external", href: "https://example.com/c.png", children: [t("chart")] }, t(" "),
      { kind: "file", href: "/tmp/local.png", children: [t("/tmp/local.png")] },
    )]);
  });
});

describe("Activity GFM tables", () => {
  it("keeps the reported Russian table's six rows, bold cell and long last column", () => {
    const blocks = parse("Before.\n\n" + SCREENSHOT_TABLE + "\n\nAfter.");
    expect(blocks[0]).toEqual(p(t("Before.")));
    const table = blocks[1];
    if (table.kind !== "table") throw Error("The reply did not contain a table");
    expect(table.header).toEqual([[t("Пункт постановки")], [t("Фактическое состояние")]]);
    expect(table.rows).toHaveLength(6);
    expect(table.rows[0][1][0]).toEqual({ kind: "bold", children: [t("Работает в dev")] });
    expect(JSON.stringify(table.rows[5][1])).toContain("Произвольное добавление узла с полной проверкой ещё не принято");
    expect(blocks[2]).toEqual(p(t("After.")));
  });

  it("supports alignment and optional outer pipes, padding or discarding body cells", () => {
    expect(parse("Left | Middle | Right\n:--- | :-: | ---:\none | two\nthree | four | five | ignored")).toEqual([{
      kind: "table", header: [[t("Left")], [t("Middle")], [t("Right")]], align: ["left", "center", "right"],
      rows: [[[t("one")], [t("two")], []], [[t("three")], [t("four")], [t("five")]]],
    }]);
  });

  it("unescapes cell pipes, including inside code and bold", () => {
    const [table] = parse(["| f\\|oo | Value |", "| --- | --- |", "| b `\\|` az | **\\|** |"].join("\n"));
    if (table.kind !== "table") throw Error("Missing escaped-pipe table");
    expect(table.header[0]).toEqual([t("f|oo")]);
    expect(table.rows[0][0]).toEqual([t("b "), { kind: "code", text: "|" }, t(" az")]);
    expect(table.rows[0][1]).toEqual([{ kind: "bold", children: [t("|")] }]);
  });

  it("rejects mismatched delimiters and ordinary pipe prose, and admits header-only tables", () => {
    expect(parse("| one | two |\n| --- |\n| body |")).toEqual([p(t("| one | two |\n| --- |\n| body |"))]);
    expect(parse("A | B\nwords | more")).toEqual([p(t("A | B\nwords | more"))]);
    expect(parse("| A |\n| --- |\n\n- list")[0]).toEqual({ kind: "table", header: [[t("A")]], align: ["left"], rows: [] });
  });

  it("keeps oversized ragged tables literal instead of amplifying empty cells", () => {
    const header = Array(64).fill("column").join(" | "), delimiter = Array(64).fill("---").join(" | ");
    const text = [header, delimiter, ...Array(70).fill("one cell")].join("\n");
    expect(parse(text)).toEqual([p(t(text))]);
    const wide = [Array(65).fill("c").join(" | "), Array(65).fill("-").join(" | ")].join("\n");
    expect(parse(wide)).toEqual([p(t(wide))]);
  });
});

describe("Activity Markdown bounds and loading", () => {
  it("shows nesting beyond the depth limit as its source", () => {
    const deep = ">".repeat(MAX_DEPTH + 4) + " deep";
    let block = parse(deep)[0];
    let depth = 0;
    while (block.kind === "quote") { block = block.blocks[0]; depth++; }
    expect(depth).toBe(MAX_DEPTH);
    expect(block).toEqual(p(t(">".repeat(4) + " deep")));
  });

  it("keeps oversized sources as plain paragraphs without parsing", () => {
    const huge = "**x** ".repeat(Math.ceil(MAX_SOURCE / 6) + 10);
    expect(parse(huge)).toEqual(plainBlocks(huge));
    expect(plainBlocks("a\n\n\nb\r\n")).toEqual([p(t("a")), p(t("b\n"))]);
  });

  it("renders plain text until the lazily loaded parser is ready, then CommonMark", async () => {
    if (!markdownReady()) expect(markdownTree("- one")).toEqual([p(t("- one"))]);
    await loadMarkdown();
    expect(markdownReady()).toBe(true);
    expect(markdownTree("- one")).toEqual([{ kind: "list", ordered: false, start: 1, items: [item("one")] }]);
    expect(markdownTree("- one")).toBe(markdownTree("- one"));
  });
});
