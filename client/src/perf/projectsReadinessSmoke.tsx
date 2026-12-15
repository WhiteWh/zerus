// Real Projects screen and synthetic metadata; all mutation IPC is refused.
// With Vite running: python3 scripts/menu-smoke.py --accessibility
//   --url http://127.0.0.1:1420/scripts/projects-readiness-smoke.html
//   --title "Zerus Projects readiness regression (synthetic)"
import { render } from "solid-js/web";
import { catalogScrollClearance } from "./catalogScroll";
import { setProjectsPage } from "../store/projects";
import { emptyBatch, emptyProjects, type Project } from "../types";
import "../ui/styles/base.css";
import "../ui/styles/app.css";
import "../ui/styles/screens.css";

const failures: string[] = [], calls: string[] = [];
const allowed = new Set(["pending_read_marks", "attention_marks", "cancel_content_search", "settings_get", "new_session_context"]);
const check = (value: unknown, message: string) => { if (!value) failures.push(message); };
const frame = () => new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
const report = (value: unknown) => (window as unknown as { webkit: { messageHandlers: { result: { postMessage(text: string): void } } } }).webkit.messageHandlers.result.postMessage(JSON.stringify(value));
Object.assign(window, { __TAURI_INTERNALS__: { transformCallback: () => 1, invoke: async (command: string) => {
  if (command === "plugin:event|listen") return 1;
  calls.push(command);
  if (command === "pending_read_marks") return [];
  if (command === "attention_marks") return { marks: {}, replies: {} };
  if (command === "cancel_content_search") return null;
  if (command === "settings_get") return { values: {}, revision: 0 };
  if (command === "new_session_context") return { branch: "work-example", own_windows_session: null, build_style: "posix", remembered: { agent: "claude", accounts: {}, open_terminal: false }, swarm: "" };
  failures.push(`Unexpected synthetic IPC: ${command}`); throw Error(`Unexpected synthetic IPC: ${command}`);
} } });

async function run() {
  const organization = await import("../store/organization");
  const projects: Project[] = ["Example", "Other"].map((name, index) => ({ id: name.toLowerCase(), name, color: null, accessible: true, is_default: index === 1, palette: index, folders: [] }));
  const change = (ready: boolean, reason: string | null) => {
    const batch = emptyBatch();
    batch.grouping = { ...organization.emptyGrouping(), loaded: true, default_project: "other", headers: projects.map((p) => ({ ...p, collapsed: false })), ready, reason };
    organization.applyGrouping(batch);
  };
  setProjectsPage({ ...emptyProjects(), loaded: true, projects, status: "2 synthetic projects" });
  change(false, "Synthetic project sync is reconnecting.");
  const { ProjectsScreen } = await import("../ui/screens/Projects");
  const dispose = render(() => <ProjectsScreen />, document.getElementById("root")!);
  try {
    await frame();
    const list = document.querySelector<HTMLElement>(".proj-list")!;
    check(catalogScrollClearance(list, list.querySelector<HTMLElement>(".proj-item")!) >= 12, "scrollbar clears project cards");
    const button = (text: string) => [...document.querySelectorAll<HTMLButtonElement>(".projects button")].find((row) => row.textContent?.trim() === text)!;
    const name = () => document.querySelector<HTMLInputElement>("#proj-name")!;
    const defaultProject = () => document.querySelector<HTMLInputElement>(".proj-default input")!;
    const targets = () => [name(), defaultProject(), ...["New project…", "Delete project…", "Worktrees…", "Clone repository…", "Add folder…", "Edit folder…", "Unlink folder…"].map(button)];
    const status = () => document.getElementById("project-edit-readiness");
    const blocked = (reason: string) => {
      check(status()?.textContent === reason && status()?.getAttribute("role") === "status", "readiness reason is in the live status line");
      check(document.querySelector(".proj-swarm > span")?.textContent === "2 synthetic projects", "readiness reason preserves the original project status");
      check(targets().every((target) => target.getAttribute("aria-describedby") === "project-edit-readiness"), "readiness controls describe the current reason");
      check(name().readOnly && defaultProject().disabled && button("New project…").disabled && button("Delete project…").disabled, "original edit guards remain blocked");
      button("New project…").click(); button("Delete project…").click(); defaultProject().click();
      check(!document.querySelector("dialog"), "blocked activation opens no writer dialog");
    };
    blocked("Synthetic project sync is reconnecting.");
    change(false, null); await frame(); blocked("Project sync is starting.");
    change(true, "Stale readiness reason must be ignored."); await frame();
    check(!status() && document.querySelector(".proj-swarm > span")?.textContent === "2 synthetic projects", "ready status keeps the original project summary without a stale reason");
    check(targets().every((target) => !target.hasAttribute("aria-describedby")), "ready controls retain no stale readiness description");
    check(!name().readOnly && !defaultProject().disabled && !button("New project…").disabled && !button("Delete project…").disabled, "ready controls preserve their normal enablement");
    button("New project…").click();
    const previous = document.querySelector<HTMLDialogElement>("dialog[open]")!;
    button("Cancel").click();
    button("Delete project…").click();
    // A native close event may still be queued after the old dialog unmounts.
    previous.dispatchEvent(new Event("close"));
    await frame();
    check(!!document.querySelector("dialog[open] #delete-project-target") && document.activeElement?.textContent === "Cancel",
      "a late close from New project cannot dismiss a new delete review");
    document.querySelector<HTMLButtonElement>("dialog[open] [data-initial]")?.click();
    const filter = (value: string) => {
      const field = document.querySelector<HTMLInputElement>(".catalog-search input")!;
      field.focus(); field.value = value; field.dispatchEvent(new InputEvent("input", { bubbles: true }));
      return field;
    };
    const key = (node: Element, key: string) => node.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true }));
    const search = filter("oth");
    check(name().value === "Example" && document.querySelectorAll(".proj-item").length === 1, "search keeps selection until explicit activation");
    key(search, "Enter"); await frame();
    check(name().value === "Other" && document.activeElement?.classList.contains("proj-item"), "Enter opens matching project");
    filter("");
    document.querySelector<HTMLButtonElement>(".proj-item")!.click();
    const folders = ["Zulu", "Alpha"].map(name => ({ name, id: name, key: name, path: "/srv/" + name, machine: "peer", computer: "peer" }));
    setProjectsPage({ ...emptyProjects(), loaded: true, projects: [{ ...projects[0], folders }, projects[1]], status: "2 synthetic projects" });
    await frame();
    const rows = [...document.querySelectorAll<HTMLTableRowElement>(".proj-table tbody tr")];
    check(rows[0]?.tabIndex === 0 && rows[0].textContent?.includes("Alpha"), "sorted first folder is selected");
    rows[0].focus(); key(rows[0], "ArrowDown");
    check(rows[1].getAttribute("aria-selected") === "true" && document.activeElement === rows[1], "arrow selects the focused folder");
    button("Unlink folder…").click(); await frame();
    const dialog = document.querySelector<HTMLDialogElement>("dialog[open]");
    check(dialog?.textContent?.includes("/srv/Zulu") && dialog.textContent.includes("Example") && document.activeElement?.textContent === "Cancel", "removal reviews the selected folder and defaults to Cancel");
    button("Cancel").click(); await frame();
    check(!document.querySelector("dialog") && rows[1].isConnected, "Cancel keeps the folder");
    key(filter("/srv/alpha"), "Enter"); await frame();
    check(rows[0].getAttribute("aria-selected") === "true", "path search selects the matching folder");
    filter("");
    setProjectsPage({ ...emptyProjects(), loaded: true, projects, status: "2 synthetic projects" });
    const reason = "Synthetic project catalog is waiting for a verified source.";
    change(false, reason); await frame(); blocked(reason);
    // Remove every hover title so AT-SPI must use the programmatic association.
    document.querySelectorAll(".projects [title]").forEach((element) => element.removeAttribute("title"));
    check(calls.every((command) => allowed.has(command)), "status transitions submit no metadata mutation");
    report({ failures, accessibility_descriptions: ["New project…", "Delete project…", "Default for sessions started outside Zerus"].map((name) => ({ name, description: reason })), cases: ["late close isolation", "live readiness reason", "fallback and updated reasons", "ready clears descriptions", "unchanged guarded actions", "native descriptions without titles"] });
  } catch (error) { dispose(); throw error; }
}
void run().catch((error) => report({ failures: [String(error)] }));
