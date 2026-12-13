import { describe, expect, it } from "vitest";

const fs = (await import(/* @vite-ignore */ ["node", "fs"].join(":"))) as {
  readFileSync(path: URL, encoding: "utf8"): string;
};
const css = fs.readFileSync(new URL("./detail.css", import.meta.url), "utf8").replace(/\/\*[\s\S]*?\*\//g, "");
const rules = [...css.matchAll(/([^{}]+)\{([^{}]*)\}/g)].map((m) => ({
  selectors: m[1].split(",").map((s) => s.trim()),
  body: Object.fromEntries(m[2].split(";").filter((s) => s.includes(":")).map((s) => {
    const at = s.indexOf(":");
    return [s.slice(0, at).trim(), s.slice(at + 1).trim()];
  })),
}));
const value = (selector: string, property: string) =>
  rules.filter((r) => r.selectors.includes(selector) && property in r.body).map((r) => r.body[property]).at(-1);

// WhiteWh fork: the column paints left bars as a background stripe
// (`--act-stripe-color`). A reply is plain text with no bar (task 208), so its
// stripe must be off, or the text sits on top of it at its 2 px inset.
describe("Activity left bars", () => {
  it("the column paints bars from the stripe colour", () => {
    expect(css).toMatch(/\.act-col :is\(\.act-msg, \.act-notice\) \{[^}]*var\(--act-stripe-color\) 3px/);
  });
  it("a reply has no stripe and keeps its plain-text inset", () => {
    expect(value(".act-col .act-msg.k-agent", "background-image")).toBe("none");
    expect(value(".act-msg.k-agent", "padding-left")).toBe("2px");
  });
  it("a system notice's bar takes its sender colour in both appearances", () => {
    expect(value(".act-msg.k-system", "--act-stripe-color")).toBe("var(--bar-dark, var(--z-color-border))");
    expect(value(':root[data-appearance="light"] .act-msg.k-system', "--act-stripe-color"))
      .toBe("var(--bar-light, var(--z-color-border))");
  });
});
