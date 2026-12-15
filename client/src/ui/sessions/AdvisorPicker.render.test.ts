// @vitest-environment happy-dom
import { afterEach, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import { AdvisorPicker } from "./AdvisorPicker";
import { replaceAdvisor, selectAdvisor } from "../../bridge";
import type { Session } from "./types";

const fixture = vi.hoisted(() => ({
  rows: {} as Record<string, Session>,
  visible: [] as Session[],
  members: new Map<string, Session[]>(),
}));
vi.mock("../../store/catalog", async (original) => ({ ...await original<object>(),
  catalog: { rows: fixture.rows }, computerConnected: () => true, computerOffline: () => false,
}));
vi.mock("../../store/organization", async (original) => ({ ...await original<object>(), grouping: () => ({ headers: [{ id: "project" }] }) }));
vi.mock("./model", () => ({
  listRows: () => fixture.visible.map((session) => ({ type: "card", session })),
  membersByGroup: () => fixture.members,
}));

vi.mock("../../bridge", async (original) => ({ ...await original<object>(),
  clearAdvisor: vi.fn(), selectAdvisor: vi.fn(), replaceAdvisor: vi.fn(),
}));

let dispose: (() => void) | undefined;
afterEach(() => {
  dispose?.();
  document.body.replaceChildren();
  vi.restoreAllMocks();
  vi.clearAllMocks();
});

function open(catalog: string[], visible: string[], hidden: string[], replace = false) {
  for (const key of Object.keys(fixture.rows)) delete fixture.rows[key];
  for (const name of catalog) {
    fixture.rows[name] = {
      key: name, name: `codex/project/${name}`, title: name, sessionId: name, computer: "local", state: "running",
      agent: "codex", status: "ready", caption: "Ready",
    } as Session;
  }
  fixture.visible = visible.map((key) => fixture.rows[key]);
  fixture.members = new Map([["project", hidden.map((key) => fixture.rows[key])]]);
  vi.spyOn(HTMLDialogElement.prototype, "showModal").mockImplementation(function (this: HTMLDialogElement) {
    this.open = true;
  });
  const host = document.createElement("div");
  document.body.append(host);
  dispose = render(() => createComponent(AdvisorPicker, {
    computer: "local", requester: "requester", assigned: false, onClose() {}, onChanged() {},
    replacement: replace ? { name: "codex/project/old", count: 3, revision: "observed" } : undefined,
  }), host);
}

const options = () => [...document.querySelectorAll('[role="option"]')].map((row) => row.querySelector(".session-picker-label > :first-child")?.textContent);

it("follows the sidebar and keeps hidden sessions in their project order", () => {
  open(["hidden-b", "first", "hidden-a", "second"], ["second", "first"], ["hidden-a", "hidden-b", "first", "second"]);
  expect(options()).toEqual(["second", "first", "hidden-a", "hidden-b"]);
});

it("keeps direct ID entry for single assignments when a filtered catalog has no match", async () => {
  open([], [], []);
  const search = document.querySelector<HTMLInputElement>('input[type="search"]')!;
  const id = "ABCD1234-1234-1234-1234-123456789ABC";
  search.value = id;
  search.dispatchEvent(new Event("input", { bubbles: true }));
  const submit = document.querySelector<HTMLButtonElement>('[type="submit"]')!;
  await vi.waitFor(() => expect(submit.disabled).toBe(false));
  submit.click();
  expect(selectAdvisor).toHaveBeenCalledExactlyOnceWith("local", "requester", id.toLowerCase());
});

it("lists an exact match ahead of an earlier page of partial matches", () => {
  const partial = Array.from({ length: 270 }, (_, index) => `review-${index}`);
  open([...partial, "review"], partial, ["review"]);
  const search = document.querySelector<HTMLInputElement>('input[type="search"]')!;
  search.value = "review";
  search.dispatchEvent(new Event("input", { bubbles: true }));
  return vi.waitFor(() => {
    expect(options().slice(0, 3)).toEqual(["review", "review-0", "review-1"]);
  });
});

it("clears the previous selection when narrowing a multi-page search", () => {
  const keys = Array.from({ length: 68 }, (_, i) => "worker-" + i);
  open(keys, keys, []);
  const search = document.querySelector<HTMLInputElement>(".session-picker input")!;
  const type = (value: string) => {
    search.value = value;
    search.dispatchEvent(new Event("input", { bubbles: true }));
  };
  type("worker");
  expect(options()).toHaveLength(32);
  type("worker-62");
  expect(options()).toEqual(["worker-62"]);
  expect(document.querySelector('[aria-selected="true"]')?.textContent).toContain("worker-62");
  type("worker");
  expect(document.querySelector('[aria-selected="true"]')).toBeNull();
  expect(document.querySelector<HTMLButtonElement>('[type="submit"]')?.disabled).toBe(true);
});

it("reviews a replacement before changing the exact observed group", async () => {
  open(["one", "requester"], ["one", "requester"], [], true);
  expect(options()).toEqual(["one"]);
  const row = document.querySelector<HTMLElement>('[role="option"]')!;
  expect(row.querySelector(".agent-tile")).toBeTruthy();
  expect(row.querySelector(".sbadge")?.textContent).toBe("Ready");
  row.click();
  const submit = () => document.querySelector<HTMLButtonElement>('[type="submit"]')!.click();
  submit();
  expect(replaceAdvisor).not.toHaveBeenCalled();
  expect(document.querySelector(".advisor-picker-review")?.textContent).toContain("codex/project/one");
  expect(document.querySelector(".advisor-picker-summary")?.textContent).toContain("3");
  vi.mocked(replaceAdvisor).mockRejectedValueOnce("Assignments changed");
  submit();
  await vi.waitFor(() => expect(document.querySelector('[role="alert"]')?.textContent).toContain("Assignments changed"));
  submit();
  expect(replaceAdvisor).toHaveBeenCalledExactlyOnceWith("local", "requester", "one", "observed");
  expect(selectAdvisor).not.toHaveBeenCalled();
});

it("pages in bounded groups and assigns a keyboard selection", () => {
  const keys = Array.from({ length: 68 }, (_, i) => "session-" + i);
  open(keys, keys, []);
  expect(options()).toHaveLength(32);
  document.querySelector<HTMLButtonElement>(".session-picker-paging button:last-child")!.click();
  expect(options()).toEqual(keys.slice(32, 64));
  const search = document.querySelector<HTMLInputElement>('[role="combobox"]')!;
  for (let i = 0; i < 2; i++) search.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true }));
  expect(document.getElementById(search.getAttribute("aria-activedescendant")!)?.getAttribute("aria-selected")).toBe("true");
  document.querySelector<HTMLButtonElement>('[type="submit"]')!.click();
  expect(selectAdvisor).toHaveBeenCalledExactlyOnceWith("local", "requester", "session-33");
});
