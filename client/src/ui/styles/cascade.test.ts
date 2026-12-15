import { expect, it } from "vitest";
import html from "../../../index.html?raw";

const fs = (await import(/* @vite-ignore */ ["node", "fs"].join(":"))) as {
  readFileSync(path: URL, encoding: "utf8"): string;
};

it("orders cascade layers before shared component CSS can load ahead of base.css", () => {
  // Vite can emit SessionPicker.css before the entry stylesheet. The first
  // layer declaration wins, even when later sheets declare the full order.
  const first = html.match(/<style\b|<link\b[^>]*\bstylesheet\b[^>]*>|<script\b/i);
  expect(first?.[0]).toContain('href="/layers.css"');
  const order = (file: string) => fs.readFileSync(new URL(file, import.meta.url), "utf8")
    .match(/@layer\s+([^;{]+);/)?.[1].split(",").map(s => s.trim());
  const base = order("./base.css");
  expect(base).toBeDefined();
  expect(order("../../../public/layers.css")).toEqual(base);
});
