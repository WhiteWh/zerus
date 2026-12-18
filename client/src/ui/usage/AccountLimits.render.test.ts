// @vitest-environment happy-dom
import { createComponent, createSignal } from "solid-js";
import { render } from "solid-js/web";
import { expect, it, vi } from "vitest";
import { AccountLimits } from "./Outlook";
import { limitOutlook, type LimitProfile } from "./forecast";

const now = Date.parse("2026-12-16T12:00:00Z") / 1000;

function accounts(count: number) {
  const profiles: LimitProfile[] = Array.from({ length: count }, (_, i) => ({
    group: "group" + i,
    key: "account" + i,
    label: "Studio " + String(i).padStart(2, "0"),
    agent: i === 2 ? "claude" : "codex",
    revision: "v1",
    checked: now,
    available: true,
    windows: [
      { label: "", id: "week", minutes: 10080, used: i === 1 ? 60 : 25, resets_at: now + 4 * 86400 },
      { label: "", id: "short", minutes: 300, used: i === 2 ? 100 : 10, resets_at: now + 7200 },
    ],
  }));
  return limitOutlook(
    profiles,
    profiles.map((_, i) => i),
    now,
  );
}

function mount(size: number) {
  const [rows, setRows] = createSignal(accounts(size));
  const refresh = vi.fn();
  const root = document.createElement("div");
  document.body.append(root);
  const stop = render(
    () =>
      createComponent(AccountLimits, {
        get accounts() {
          return rows();
        },
        count: size,
        utc: true,
        now,
        refresh,
        refreshing: false,
        failed: false,
      }),
    root,
  );
  const first = (s: string) => root.querySelector<HTMLButtonElement>(s)!;
  const groups = () => root.querySelectorAll(".tu-limit-group");
  const search = (value: string) => {
    const input = root.querySelector<HTMLInputElement>("input")!;
    input.value = value;
    input.dispatchEvent(new Event("input", { bubbles: true }));
  };
  return {
    root,
    first,
    groups,
    search,
    refresh,
    setRows,
    dispose() {
      stop();
      root.remove();
    },
  };
}

it("surfaces the most urgent accounts without paging and keeps secondary windows with their owner", () => {
  const { root, first, groups, search, refresh, setRows, dispose } = mount(40);
  try {
    expect(groups()).toHaveLength(40);
    expect(root.querySelector(".tu-pager")).toBeNull();
    expect(groups()[0].textContent).toContain("Studio 02");
    expect(groups()[0].textContent).toContain("Limit reached");
    expect(groups()[1].textContent).toContain("Studio 01");
    const toggle = first(".tu-limit-who button");
    toggle.focus();
    toggle.click();
    expect(first(".tu-extra-limit").textContent).toContain("7d");
    setRows(accounts(40));
    expect(document.activeElement).toBe(toggle);
    expect(toggle.getAttribute("aria-expanded")).toBe("true");
    first(".tu-risk-filter").click();
    expect(groups()).toHaveLength(2);
    expect(root.querySelector(".tu-extra-limit")).toBeNull();
    search("claude");
    expect(groups()).toHaveLength(1);
    search("studio 39");
    expect(root.textContent).toContain("No matches");
    first(".tu-risk-filter").click();
    expect(groups()[0].textContent).toContain("Studio 39");
    search("");
    setRows(accounts(39));
    expect(first('[role="status"]').textContent).toContain("No recent limits");
    expect(first('[role="status"] .tu-count').textContent).toBe("1");
    expect(refresh).not.toHaveBeenCalled();
  } finally {
    dispose();
  }
});

it("bounds large lists, searches the entire set and clamps an expired page", () => {
  const { first, groups, search, setRows, dispose } = mount(85);
  try {
    expect(groups()).toHaveLength(40);
    first('.tu-pager [aria-label="Next"]').click();
    first('.tu-pager [aria-label="Next"]').click();
    expect(groups()).toHaveLength(5);
    setRows(accounts(41));
    expect(groups()).toHaveLength(1);
    search("Studio 01");
    expect(groups()[0].textContent).toContain("Studio 01");
    search("");
    expect(groups()).toHaveLength(40);
  } finally {
    dispose();
  }
});
