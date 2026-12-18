// @vitest-environment happy-dom
import { afterEach, expect, it, vi } from "vitest";
import { createComponent, createSignal } from "solid-js";
import { render } from "solid-js/web";
import { ViewMemory } from "../view-memory";
import { translateWithCatalog } from "../../i18n";
import ru from "../../i18n.ru.json";
import { SettingsScreen } from "./Settings";
import { available, openSettings, resolveSection, section, setSection } from "./settings/sections";
import { settingsIndex } from "./settings/search";
import { keys, nativeText } from "../../store/shortcuts";
import { modelServers } from "../../store/modelServers";
import { teams } from "../../store/teams";

const reads = vi.hoisted(() => ({ mount: vi.fn(), refresh: vi.fn() }));
vi.mock("./settings/Worktrees", () => ({
  WorktreesSection: () => { reads.mount(); return document.createElement("input"); },
  refreshWorktrees: reads.refresh,
}));
let dispose: (() => void) | undefined;
afterEach(() => {
  dispose?.();
  vi.restoreAllMocks();
  document.body.replaceChildren();
  setSection("appearance");
  vi.clearAllMocks();
});
function mount() {
  const host = document.createElement("div");
  document.body.append(host);
  dispose = render(() => createComponent(SettingsScreen, {}), host);
}
const find = (selector: string) => document.querySelector<HTMLElement>(selector)!;
function type(field: HTMLElement, value: string) {
  field.focus();
  (field as HTMLInputElement).value = value;
  field.dispatchEvent(new Event("input", { bubbles: true }));
}
function key(el: HTMLElement, key: string) {
  el.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true }));
}

it("keeps unique routes in contiguous groups and resolves old links", () => {
  const sections = available();
  expect(sections.filter((s, i) => s.group !== sections[i - 1]?.group).map(s => s.group))
    .toEqual(["Interface", "Workspace", "Agents and models", "Automation", "System"]);
  expect(new Set(sections.map(s => s.id)).size).toBe(sections.length);
  for (const entry of sections) expect(resolveSection(entry.id)).toBe(entry.id);
  expect(resolveSection("analytics")).toBe("files");
  expect(resolveSection("antigravity")).toBe("agents");
  expect(resolveSection("invalid")).toBe("appearance");
});

it("ranks labels ahead of related terms, preserving distinct groups and English names in Russian", () => {
  const search = settingsIndex(available(), source => translateWithCatalog(ru, "ru", source));
  for (const [q, id, anchor] of [
    ["ТЕМНАЯ", "appearance", "theme"], ["микрофон", "voice", "microphone"],
    ["горячие клавиши", "keyboard"], ["AGY", "agents"], ["qwen", "agents"], ["Hermes", "agents"],
    ["budget token", "files", "token-usage"], ["хранение токен", "files", "token-usage"],
    ["Analytics", "files", "analytics"], ["Аналитика", "files", "analytics"],
    ["SessionS", "sessions"], ["SSH", "modelservers"], ["migration", "service", "migration"],
  ]) {
    const matches = search(q);
    expect(matches[0]?.section.id, q).toBe(id);
    expect(matches[0]?.anchor, q).toBe(anchor);
  }
  expect(search("width").filter(m => m.section.id === "appearance")).toHaveLength(1);
  // WhiteWh fork: the Windows integration topic names Windows notifications.
  const windows = /win32|windows/i.test(navigator.userAgent);
  expect(search("notifications").map(m => m.anchor)).toEqual(["questions", "phone-notifications", ...(windows ? ["windows-integration"] : [])]);
  expect(search("   ")).toEqual([]);
});

// WhiteWh fork: Agent Teams are always on, so the team list width is always offered.
it("shows the team list width in Appearance and search", () => {
  mount();
  const slider = () => document.querySelector<HTMLInputElement>('[aria-label="Default team list width"]');
  const search = find(".set-sidebar input");
  type(search, "Team list width");
  expect(slider()?.value).toBe("1440");
  expect(find(".set-result").textContent).toContain("Team list width");
});

// WhiteWh fork: the fork keeps its own Model servers section form (msf-*), so
// focus moves into its name field; upstream's draft form is not adopted.
it.skip("keeps a model server draft and search focus when the list arrives late", async () => {
  let finish!: () => void;
  const pending = new Promise<void>(resolve => { finish = resolve; });
  vi.spyOn(modelServers, "refreshList").mockReturnValueOnce(pending);
  setSection("modelservers");
  mount();
  type(find("#msf-name"), "draft");
  const search = find(".set-sidebar input");
  type(search, "SSH");
  finish();
  await pending;
  await Promise.resolve();
  expect(document.activeElement).toBe(search);
  expect((find("#msf-name") as HTMLInputElement).value).toBe("draft");
});

it("keeps navigation and filtering passive and reads a new section once", async () => {
  setSection("keyboard");
  mount();
  const tab = find("#set-nav-sessions");
  tab.focus();
  key(tab, "ArrowDown");
  expect(document.activeElement).toBe(find("#set-nav-worktrees"));
  const search = () => find(".set-sidebar input");
  type(search(), "worktree");
  key(search(), "ArrowDown");
  expect(document.activeElement).toBe(find(".set-result"));
  expect(section()).toBe("keyboard");
  expect(reads.mount).not.toHaveBeenCalled();
  find(".set-result").click();
  await Promise.resolve();
  expect(reads.mount).toHaveBeenCalledTimes(1);
  const form = find("#set-content input") as HTMLInputElement;
  form.value = "draft";
  type(search(), "automatic worktree cleanup");
  key(search(), "Enter");
  await Promise.resolve();
  expect(document.activeElement).toBe(find("#set-nav-worktrees"));
  expect(find("#set-content input")).toBe(form);
  expect(form.value).toBe("draft");
  expect(reads.refresh).not.toHaveBeenCalled();
  type(search(), "Qwen");
  openSettings("worktrees");
  expect(reads.refresh).toHaveBeenCalledTimes(1);
  expect((search() as HTMLInputElement).value).toBe("");
});

it("filters commands by name or actual chord, and never resets an invisible row", () => {
  setSection("keyboard");
  mount();
  const field = find(".kb-tools input");
  type(field, "OPEN SETTINGS");
  key(field, "Enter");
  expect(document.activeElement?.textContent).toContain("Open Settings");
  const reset = find(".kb-tools > button") as HTMLButtonElement;
  expect(reset.disabled).toBe(false);
  type(field, "no_such_command");
  expect(find(".kb-row")).toBeNull();
  expect(reset.disabled).toBe(true);
  type(field, nativeText(keys("go.overview")[0]));
  expect(find(".kb-row[tabindex='0']").textContent).toContain("Go to Overview");
  key(field, "Escape");
  expect(document.querySelectorAll(".kb-row").length).toBeGreaterThan(10);
});

it("restores a window search, opens a direct destination and can go back to results", async () => {
  const memory = new Map<symbol, unknown>();
  const open = () => {
    dispose = render(() => createComponent(ViewMemory.Provider, {
      value: memory, get children() { return createComponent(SettingsScreen, {}); },
    }), document.body.appendChild(document.createElement("div")));
  };
  open();
  type(find(".set-sidebar input"), "worktree");
  dispose!();
  open();
  expect((find(".set-sidebar input") as HTMLInputElement).value).toBe("worktree");
  expect(find(".set-result")).toBeTruthy();
  dispose!();
  openSettings("keyboard");
  open();
  expect((find(".set-sidebar input") as HTMLInputElement).value).toBe("");
  expect(find("#set-nav-keyboard").getAttribute("aria-selected")).toBe("true");
  find(".catalog-header button").click();
  await Promise.resolve();
  expect((find(".set-sidebar input") as HTMLInputElement).value).toBe("worktree");
  key(find(".set-sidebar input"), "Escape");
  expect(find(".set-result")).toBeNull();
});
