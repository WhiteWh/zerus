// @vitest-environment happy-dom
import { afterEach, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import { AdvisorPicker } from "./AdvisorPicker";
import type { Session } from "./types";

const fixture = vi.hoisted(() => ({
  rows: {} as Record<string, Session>,
  visible: [] as Session[],
  members: new Map<string, Session[]>(),
}));
vi.mock("../../store/catalog", () => ({ catalog: { rows: fixture.rows } }));
vi.mock("../../store/organization", () => ({ grouping: () => ({ headers: [{ id: "project" }] }) }));
vi.mock("./model", () => ({
  listRows: () => fixture.visible.map((session) => ({ type: "card", session })),
  membersByGroup: () => fixture.members,
}));
vi.mock("../../i18n", () => ({ tr: (source: string) => source }));
vi.mock("../../bridge", () => ({ clearAdvisor: vi.fn(), selectAdvisor: vi.fn() }));

let dispose: (() => void) | undefined;
afterEach(() => {
  dispose?.();
  document.body.replaceChildren();
  vi.restoreAllMocks();
});

function open(catalog: string[], visible: string[], hidden: string[]) {
  for (const key of Object.keys(fixture.rows)) delete fixture.rows[key];
  for (const name of catalog) {
    fixture.rows[name] = {
      key: name, name: `codex/project/${name}`, title: name, sessionId: name, computer: "local", state: "running",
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
  }), host);
}

const options = () => [...document.querySelectorAll('[role="option"]')].map((row) => row.firstElementChild?.textContent);

it("follows the sidebar and keeps hidden sessions in their project order", () => {
  open(["hidden-b", "first", "hidden-a", "second"], ["second", "first"], ["hidden-a", "hidden-b", "first", "second"]);
  expect(options()).toEqual(["second", "first", "hidden-a", "hidden-b"]);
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
