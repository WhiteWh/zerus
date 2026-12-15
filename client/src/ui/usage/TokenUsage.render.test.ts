// @vitest-environment happy-dom
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import { expect, it, vi } from "vitest";
import { project, type Query, type Result } from "./report";
import { analyticsProfile, page, setPage, showProfileUsage } from "../../store/ui";
import TokenUsage from "./TokenUsage";

vi.mock("./data", () => ({
  loader: (callback: (result: Result, q: Query) => void) => ({
    load: async () => ({ enabled: true, salt: "test", days: 14, now: Date.now(), trimmed: 0 }),
    query: (q: Query) =>
      callback(
        project(
          [[q.time[0], "codex", "s", "a", "gpt-6.3-astra", 100, 200, 800, null, 20, null]],
          { session: new Map(), project: new Map(), account: new Map(), machine: "Example" },
          q,
        ),
        q,
      ),
    stop: () => {},
  }),
}));
it("keeps the opener or active tab focused, shows counts, and stages only explicit filter picks", async () => {
  const root = document.createElement("div");
  document.body.append(root);
  const stop = render(() => createComponent(TokenUsage, {}), root);
  const button = (selector: string) => document.querySelector<HTMLButtonElement>(selector)!;
  const click = (selector: string) => {
    const el = button(selector);
    el.focus();
    el.click();
    return el;
  };
  const escape = () => window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
  try {
    const card = root.querySelector(".tu-initial");
    expect(card?.getAttribute("aria-busy")).toBe("true");
    expect(root.textContent).not.toContain("Loading…");
    await vi.waitFor(() => expect(root.querySelectorAll(".tu-bar").length).toBe(24));
    expect(root.querySelector(".tu-box")).toBe(card);
    expect(card?.classList.contains("tu-initial")).toBe(false);
    expect(root.querySelector("h2")?.textContent).toBe("Analytics");
    expect(root.querySelector(".tu-back")).toBeNull();
    click(".tu-period [aria-pressed=true]");
    expect(root.querySelector(".tu-back")).toBeNull();
    expect(button(".tu-accounts").textContent).toBe("All accounts");
    const date = click(".tu-date");
    expect(document.querySelector('input[type="date"]')).toBeTruthy();
    expect(document.activeElement).toBe(date);
    escape();
    expect(document.activeElement).toBe(date);
    const trigger = click(".tu-accounts");
    expect(document.activeElement).toBe(trigger);
    const models = click(".tu-picker nav button:nth-child(6)");
    await vi.waitFor(() => expect(document.querySelector(".tu-choices")?.textContent).toContain("gpt-6.3-astra"));
    expect(document.activeElement).toBe(models);
    expect(document.querySelector(".tu-options .tu-count")?.textContent).toBe("0");
    click(".tu-choices input");
    expect(document.querySelector(".tu-options .tu-count")?.textContent).toBe("1");
    expect(root.querySelector(".tu-strip")?.textContent).toBe("");
    click(".tu-picker .primary");
    expect(root.querySelector(".tu-strip")?.textContent).toContain("gpt-6.3-astra");
    expect(document.activeElement).toBe(trigger);
  } finally {
    stop();
    root.remove();
  }
});
it("keeps computer and daily range popovers off the search field", async () => {
  const root = document.createElement("div");
  document.body.append(root);
  const stop = render(() => createComponent(TokenUsage, {}), root);
  const click = (selector: string) => {
    const el = root.querySelector<HTMLButtonElement>(selector)!;
    el.focus();
    el.click();
    return el;
  };
  try {
    const button = click(".tu-scope");
    expect(document.querySelectorAll(".tu-sources button")).toHaveLength(2);
    expect(document.activeElement).toBe(button);
    document.querySelectorAll<HTMLButtonElement>(".tu-sources button")[1].click();
    expect(button.textContent).toContain("All configured computers");
    click(".tu-nav .tu-segment button:nth-child(2)");
    expect(root.querySelector(".tu-heading")?.textContent).toContain("Daily agent work");
    const date = click(".tu-date");
    expect(document.querySelector("#daily-analytics-from")).toBeTruthy();
    expect(document.activeElement).toBe(date);
    window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
    click(".tu-nav .tu-segment button:nth-child(3)");
    expect(root.querySelector(".tu-heading")?.textContent).toContain("Reliability");
    click(".tu-nav .tu-segment button:nth-child(4)");
    expect(root.querySelector(".tu-heading")?.textContent).toContain("Voice");
  } finally {
    stop();
    root.remove();
  }
});
it("applies a profile for one visit and returns to Accounts", async () => {
  setPage("accounts");
  showProfileUsage({ id: "p", provider: "codex", label: "Example", machine: "local" });
  expect(page()).toBe("analytics");
  const root = document.createElement("div");
  document.body.append(root);
  const stop = render(() => createComponent(TokenUsage, { profile: analyticsProfile() }), root);
  try {
    await vi.waitFor(() => expect(root.querySelector(".tu-strip")?.textContent).toContain("Example"));
    const back = () => root.querySelector<HTMLButtonElement>(".tu-back")!;
    expect(back().textContent).toBe("Back to Accounts");
    root.querySelector<HTMLButtonElement>(".tu-period .tu-segment button:nth-child(2)")!.click();
    expect(back().textContent).toBe("Previous view");
    expect(back().title).toContain("filters");
    back().click();
    expect(page()).toBe("analytics");
    expect(root.querySelector(".tu-period [aria-pressed=true]")?.textContent).toBe("24 hours");
    expect(back().textContent).toBe("Back to Accounts");
    back().click();
    expect(page()).toBe("accounts");
    setPage("analytics");
    expect(analyticsProfile()).toBeUndefined();
  } finally {
    stop();
    root.remove();
    setPage("sessions");
  }
});
