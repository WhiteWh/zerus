// @vitest-environment happy-dom
// zerus-63rru.198, from the #2558 review: an archived team whose lead's row is
// not loaded had no route to its team; the list only said "The team's lead
// session is not on the session list." The page opens it by its ID, read-only,
// and the parts that need the lead say why. The list row and the team view are
// the Rust product writer's (team_page_screen.rs: the person's own Stop and
// Archive through the product operations, then the list and status reads).
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { Show, createComponent } from "solid-js";
import { render } from "solid-js/web";
import fixture from "./fixtures/team-page-archived.json";
import type { TeamList, TeamView } from "../../store/teams";
import type { TeamsOut } from "../../types";

const data = fixture as unknown as { list: TeamList; team: TeamView };
const f = vi.hoisted(() => ({ actions: [] as unknown[], follows: [] as { team?: string | null }[] }));
vi.mock("../../bridge", async (original) => ({ ...(await original<object>()), inTauri: () => true }));
vi.mock("@tauri-apps/api/core", () => ({ invoke: async (command: string, args?: Record<string, unknown>) => {
  if (command === "teams_follow") f.follows.push(args as { team?: string | null });
  if (command === "team_action") { f.actions.push(args!.call); return { outcome: "done", request_id: (args!.call as { request_id: string }).request_id, receipt: {} }; }
  return undefined;
}, isTauri: () => false }));
vi.mock("../../store/machines", async (original) => ({ ...(await original<object>()), machineCards: { "": { machine_id: "00000000-0000-4000-8000-0000000000aa" } } }));
// The lead's row is not loaded: no session row at all.
vi.mock("../../store/catalog", async (original) => ({ ...(await original<object>()), orderedRows: () => [] }));

const archived = data.list.teams[0];
const load = <T,>(path: string) => import(/* @vite-ignore */ path) as Promise<T>;
let teams: typeof import("../../store/teams").teams;
let ui: typeof import("../../store/ui");
const disposers: (() => void)[] = [];
const entry = (key: string, kind: string, payload: unknown): TeamsOut => ({ computer: "", key, kind, payload });
const flush = async () => { for (let i = 0; i < 10; i++) await Promise.resolve(); };
const button = (host: HTMLElement, text: string) => [...host.querySelectorAll<HTMLButtonElement>("button")].find((b) => b.textContent?.trim() === text);
function host() { const element = document.createElement("div"); document.body.append(element); return element; }
async function list() {
  const { TeamsListPage } = await load<typeof import("../teams/TeamRowMenu")>("../teams/TeamRowMenu");
  const element = host(); disposers.push(render(() => createComponent(TeamsListPage, {}), element)); await flush();
  // Wave 3a (#2558) lists archived teams under Show archived.
  element.querySelector<HTMLButtonElement>("[data-teams-archived]")?.click(); await flush();
  return element;
}
beforeEach(async () => {
  vi.resetModules(); f.actions = []; f.follows = [];
  ({ teams } = await import("../../store/teams")); ui = await import("../../store/ui");
  ui.setPage("teams"); ui.setSelectedKey(undefined); ui.setMenu(undefined);
  teams.apply([entry("list", "list", data.list)]);
});
afterEach(() => { while (disposers.length) disposers.pop()!(); document.body.replaceChildren(); });

it("the product's archived team, with its lead bound but not loaded, opens its page from the list", async () => {
  expect([archived.status, !!archived.lead_session, data.team.bar.status]).toEqual(["archived", true, "archived"]);
  const element = await list();
  element.querySelector<HTMLButtonElement>("[data-team-row]")!.click(); await flush();
  expect(ui.page()).toBe("team");
  expect(element.textContent).not.toContain("The team's lead session is not on the session list.");
  const navigation = await load<typeof import("../teams/team-navigation")>("../teams/team-navigation");
  expect(navigation.teamPage()?.team).toBe(archived.id);
});

it("its row menu opens the page and says why the lead's session and Settings are not offered", async () => {
  const element = await list();
  element.querySelector<HTMLButtonElement>(`[data-team-menu="${archived.id}"]`)!.click();
  const items = (ui.menu()?.items ?? []).filter((item): item is Extract<typeof item, { label: string }> => "label" in item);
  expect(items.map((item) => item.label)).toEqual(["Open", "Open lead session", "Settings…", "Delete permanently…"]);
  expect(items[1]).toMatchObject({ disabled: true, note: "The team's lead session is not on the session list." });
  expect(items[2]).toMatchObject({ disabled: true });
  items[0].action!(); expect(ui.page()).toBe("team");
});

it("the page shows the archived team read-only, and Lead chat says why the lead is not reachable here", async () => {
  const navigation = await load<typeof import("../teams/team-navigation")>("../teams/team-navigation");
  const { TeamPage } = await load<typeof import("../teams/TeamPage")>("../teams/TeamPage");
  navigation.openTeamPage(archived.id);
  const element = host();
  disposers.push(render(() => createComponent(Show, { keyed: true, get when() { return ui.page() === "team"; }, get children() { return createComponent(TeamPage, {}); } }), element));
  await flush();
  expect(f.follows.at(-1)?.team).toBe(archived.id);
  teams.apply([entry(`team:${archived.id}`, "team", data.team)]); await flush();
  expect(element.querySelector("[data-team-tab]")).not.toBeNull();
  expect(element.querySelector("[data-team-page-archived]")?.textContent).toBe("This team is archived. It is shown read-only.");
  expect(element.querySelector<HTMLButtonElement>("[data-team-add-task]")!.disabled).toBe(true);
  const contact = element.querySelector<HTMLButtonElement>("[data-team-contact]")!;
  expect(contact.disabled).toBe(true);
  contact.click();
  expect(element.querySelector("textarea")).toBeNull();
  const memberActions = [...element.querySelectorAll<HTMLButtonElement>('button[aria-label="Member actions"]')];
  expect(memberActions.length).toBe(data.team.members.length);
  expect(memberActions.every((action) => action.disabled)).toBe(true);
  const rename = button(element, "Rename team");
  if (rename) { expect(rename.disabled).toBe(true); rename.click(); await flush(); }
  expect(f.actions).toEqual([]);
  button(element, "Lead chat")!.click();
  await vi.waitFor(() => expect(element.querySelector(".team-lead-chat")).not.toBeNull(), { timeout: 10_000 }); // the lazy drawer loads the Composer
  const chat = element.querySelector<HTMLElement>(".team-lead-chat")!;
  expect(chat.textContent).toContain("Lead chat lives in the lead's session. Open it to talk to the lead.");
  expect(chat.textContent).toContain("The team's lead session is not on the session list.");
  expect(button(chat, "Open lead session")).toBeUndefined();
});

it("previews the archived roster and keeps a changed selection from reaching native consent", async () => {
  const element = await list();
  element.querySelector<HTMLButtonElement>("[data-team-menu]")!.click();
  const remove = ui.menu()!.items.find(item => "label" in item && item.label === "Delete permanently…")!;
  if ("action" in remove) remove.action!();
  await flush();
  const submit = button(element, "Delete permanently")!;
  expect(submit.disabled).toBe(true);
  teams.apply([entry(`team:${archived.id}`, "team", { ...data.team, queue_pending: true })]);
  await flush();
  expect(submit.disabled).toBe(true);
  teams.apply([entry(`team:${archived.id}`, "team", data.team)]);
  await flush();
  expect(submit.disabled).toBe(false);
  expect(element.querySelector(".cleanup-session")).toBeNull();
  element.querySelector<HTMLButtonElement>(".archive-inspect")!.click();
  expect(button(element, "Delete permanently")).toBeUndefined();
  expect(element.textContent).toContain(archived.lead_session!.session_id);
  expect(element.textContent).toContain("/workspace/example-team-lead");
  expect(button(element, "Review worktree…")).toBeDefined();
  expect(element.textContent).toContain("View tasks (0)");
  button(element, "Back")!.click();
  teams.apply([entry("list", "list", { ...data.list, teams: [{ ...archived, revision: archived.revision + 1 }] })]);
  expect(button(element, "Delete permanently")!.disabled).toBe(true);
  button(element, "Delete permanently")!.click();
  button(element, "Cancel")!.click();
  expect(element.querySelector("dialog")).toBeNull();
  expect(f.actions).toEqual([]);
});

it("reviews a bounded page in order and submits one pinned batch, excluding other rows", async () => {
  const other = { ...archived, id: "00000000-0000-4000-8000-00000000f002" };
  const running = { ...archived, id: "00000000-0000-4000-8000-00000000f003", status: "running" };
  teams.apply([entry("list", "list", { ...data.list, teams: [archived, other, running] })]);
  const element = await list();
  element.querySelector<HTMLButtonElement>("[data-clean-archives]")!.click();
  expect(element.querySelectorAll(".cleanup-team")).toHaveLength(2);
  button(element, "Select all")!.click();
  await flush();
  for (const row of [archived, other]) {
    expect(f.follows.at(-1)?.team).toBe(row.id);
    teams.apply([entry(`team:${row.id}`, "team", { ...data.team, bar: { ...data.team.bar, id: row.id } })]);
    await flush();
  }
  expect(f.actions).toEqual([]);
  button(element, "Delete permanently")!.click();
  await flush();
  expect(f.actions).toHaveLength(1);
  expect(f.actions[0]).toMatchObject({ team: archived.id, expected_revision: archived.revision, action: { kind: "delete_archived",
    targets: [archived, other].map(({ id, name, revision }) => ({ id, name, revision })) } });
});

it("shows task titles, blocks pending cleanup and opens the separate checkout review without deleting", async () => {
  const checkout = await import("../../store/worktreeCleanup");
  const open = vi.spyOn(checkout, "openWorktreeReview").mockResolvedValue(undefined);
  const element = await list();
  button(element, "Clean up archive…")!.click();
  button(element, "Select all")!.click();
  await flush();
  teams.apply([entry(`team:${archived.id}`, "team", { ...data.team, bar: { ...data.team.bar, archive_cleanup_pending: true },
    groups: [{ state: "accepted", cards: [{ node: 17, title: "Keep my result", task: { project: "example-project", uuid: "task" } }] }] })]);
  await flush();
  expect(element.textContent).not.toContain("Keep my result");
  expect(element.textContent).toContain("Pending work");
  expect(button(element, "Delete permanently")!.disabled).toBe(true);
  element.querySelector<HTMLButtonElement>(".archive-inspect")!.click();
  expect(element.textContent).toContain("Keep my result");
  expect(element.textContent).toContain("pending work or decisions");
  expect(button(element, "Delete permanently")).toBeUndefined();
  button(element, "Review worktree…")!.click();
  expect(open).toHaveBeenCalledWith("", "/workspace/example-team-lead", "/workspace/example-team-lead");
  expect(f.actions).toEqual([]);
  open.mockRestore();
});

it("filters dozens of archives, keeps the batch bounded and never deletes a hidden selection", async () => {
  const rows = Array.from({ length: 42 }, (_, index) => ({ ...archived,
    id: archived.id.slice(0, -3) + String(index).padStart(3, "0"), name: `Team ${index}` }));
  teams.apply([entry("list", "list", { ...data.list, teams: rows })]);
  const element = await list();
  button(element, "Clean up archive…")!.click();
  const inputs = () => element.querySelectorAll<HTMLInputElement>(".cleanup-choice input");
  const search = () => element.querySelector<HTMLInputElement>("dialog input[type=search]")!;
  const filter = (value: string) => {
    search().value = value;
    search().dispatchEvent(new Event("input", { bubbles: true }));
  };
  expect(inputs().length).toBe(42);
  expect(f.follows.some(call => call.team)).toBe(false);
  button(element, "Select first 10")!.click();
  await flush();
  expect(inputs().length).toBe(10);
  button(element, "Selected 10 of 42")!.click();
  expect([...inputs()].filter(input => input.checked)).toHaveLength(10);
  expect(inputs()[10].disabled).toBe(true);
  for (const row of rows.slice(0, 10)) {
    expect(f.follows.at(-1)?.team).toBe(row.id);
    teams.apply([entry(`team:${row.id}`, "team", { ...data.team, bar: { ...data.team.bar, id: row.id, name: row.name } })]);
    await flush();
  }
  expect(element.querySelector(".cleanup-session")).toBeNull();
  const remove = button(element, "Delete permanently")!;
  expect(remove.disabled).toBe(false);
  filter("Team 38");
  expect(inputs().length).toBe(1);
  expect(button(element, "Delete permanently")).toBeUndefined();
  remove.click();
  expect(f.actions).toEqual([]);
  button(element, "Show selected")!.click();
  expect(inputs().length).toBe(10);
  expect(search().value).toBe("");
  button(element, "Clear selection")!.click();
  expect(inputs().length).toBe(42);
  filter(rows[26].id);
  expect(inputs().length).toBe(1);
  button(element, "Select matches")!.click();
  await flush();
  expect(f.follows.at(-1)?.team).toBe(rows[26].id);
  button(element, "Cancel")!.click();
  expect(f.actions).toEqual([]);
});

it("inspects one unselected archive, then returns to the same row without changing the selection", async () => {
  const element = await list();
  button(element, "Clean up archive…")!.click();
  const inspect = element.querySelector<HTMLButtonElement>(".archive-inspect")!;
  inspect.click();
  await flush();
  expect(f.follows.at(-1)?.team).toBe(archived.id);
  teams.apply([entry(`team:${archived.id}`, "team", data.team)]);
  await flush();
  expect(element.querySelectorAll(".cleanup-session")).toHaveLength(1);
  element.querySelector("dialog")!.dispatchEvent(new Event("cancel", { cancelable: true }));
  expect(document.activeElement).toBe(inspect);
  expect(element.querySelector<HTMLInputElement>(".cleanup-choice input")!.checked).toBe(false);
  expect(button(element, "Delete permanently")!.disabled).toBe(true);
  expect(f.actions).toEqual([]);
});
