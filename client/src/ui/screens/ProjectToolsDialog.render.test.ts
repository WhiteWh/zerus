// @vitest-environment happy-dom
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { createComponent, createEffect } from "solid-js";
import { render } from "solid-js/web";
import type { Session } from "../sessions/types";
import type { ProjectToolsView } from "./project-tools";

const invoke = vi.hoisted(() => vi.fn());
vi.mock("@tauri-apps/api/core", () => ({ invoke }));
vi.mock("../../bridge", () => ({ inTauri: () => true }));
vi.mock("../../i18n", () => ({ tr: (value: string, ...args: (string | number)[]) =>
  value.replace(/%(\d+)/gu, (_, index) => String(args[Number(index) - 1])) }));
vi.mock("../lib/icons", () => ({ Icon: () => null }));
vi.mock("../lib/Dropdown", () => ({
  Dropdown: (props: { value?: string; options: { value: string; label: string }[]; onChange(value: string): void }) => {
    const select = document.createElement("select");
    select.addEventListener("change", () => props.onChange(select.value));
    createEffect(() => {
      const option = (label: string, value: string) => {
        const item = document.createElement("option");
        item.textContent = label;
        item.value = value;
        return item;
      };
      select.replaceChildren(option("", ""), ...props.options.map((item) => option(item.label, item.value)));
      select.value = props.value ?? "";
    });
    return select;
  },
}));

import ProjectToolsDialog from "./ProjectToolsDialog";
import ProjectToolsPairingDialog from "./ProjectToolsPairingDialog";

let dispose: (() => void) | undefined;
const binding = { project_id: "fixture", folder_id: "folder", machine_id: "executor" };
const peer = { alias: "origin", machine_id: "peer" };
const run = { computer: "origin", catalogKey: "run:actual", key: "origin\nrun:actual", name: "qwen/example/session",
  title: "Example live session", runId: "actual", sessionId: "native-id" } as Session;
const row = { machine_id: "peer", name: run.name, run_id: "actual" };
const snapshot = (): ProjectToolsView => ({
  binding, checkout: "D:/example/checkout", project_name: "Example", computer: "Executor", revision: "r1", grants: [],
  peers: [{ ...peer, paired: false }], profile: { folders: [{ name: "primary", path: "D:/example/checkout", permissions: { read: true, write: false, delete: false } }],
    mcp: [{ name: "mcp_sample", root: "primary", transport: "stdio", command: "example.exe", private_options: true }], jobs: [], applications: [] },
});

async function idle() {
  for (let i = 0; i < 12; i++) await Promise.resolve();
}

function click(title: string) {
  const button = [...document.querySelectorAll("button")].find((entry) => entry.textContent?.trim() === title);
  expect(button, title).toBeDefined();
  expect(button?.disabled, title).toBe(false);
  button!.click();
}

function select(label: string, value: string) {
  const container = [...document.querySelectorAll("label")].find((entry) => entry.textContent?.startsWith(label));
  const input = container?.querySelector("select");
  expect(input, label).toBeDefined();
  input!.value = value;
  input!.dispatchEvent(new Event("change", { bubbles: true }));
}

function mount() {
  const host = document.createElement("div");
  const origin = document.createElement("button");
  document.body.append(origin, host);
  dispose = render(() => createComponent(ProjectToolsDialog, { binding, origin, sessions: () => [run], close: () => {} }), host);
}

beforeEach(() => {
  vi.spyOn(HTMLDialogElement.prototype, "showModal").mockImplementation(function (this: HTMLDialogElement) { this.open = true; });
  invoke.mockReset();
});
afterEach(() => { dispose?.(); document.body.replaceChildren(); vi.restoreAllMocks(); });

it.each([
  [false, "Pair computer"],
  [true, "Upgrade pairing"],
] as const)("reviews and revokes the exact run with legacy pairing %s", async (legacy, pairLabel) => {
  const view = snapshot();
  view.peers = [{ ...peer, paired: false, legacy_pair: legacy }];
  invoke.mockImplementation(async (command: string, args: Record<string, unknown>) => {
    if (command === "project_tools_confirm") {
      expect(args).toEqual({ token: "review-token" });
      view.grants = [row];
      return { ...view };
    }
    const action = args.action as Record<string, unknown>;
    expect(args.binding).toEqual(binding);
    if (action.operation === "pair") view.peers = [{ ...peer, paired: true }];
    if (action.operation === "review_grant") return { token: "review-token", view, origin: peer.alias, session: row };
    if (action.operation === "revoke") view.grants = [];
    return { ...view };
  });
  mount(); await idle();
  expect(document.body.textContent).toContain("D:/example/checkout");
  click("Session access"); select("Peer computer", peer.alias); click(pairLabel); await idle();
  expect(invoke.mock.calls.at(-1)).toEqual(["project_tools_request", {
    binding, action: { operation: "pair", revision: "r1", peer: { alias: peer.alias, machine_id: peer.machine_id } },
  }]);
  expect(document.body.textContent).toContain("Pairing verified on both computers.");
  select("Exact session run", run.key); click("Review access"); await idle();
  expect(document.body.textContent).toContain("mcp_sample (all published tools)");
  const exact = [...document.querySelectorAll("dt")].find((label) => label.textContent === "Exact run");
  expect(exact?.nextElementSibling?.textContent).toBe("actual");
  expect(invoke.mock.calls.at(-1)).toEqual(["project_tools_request", {
    binding, action: { operation: "review_grant", revision: "r1", selection: { alias: "origin", key: "run:actual", run: "actual" } },
  }]);
  expect(invoke.mock.calls.some(([command]) => command === "project_tools_confirm")).toBe(false);
  click("Grant access to this run"); await idle();
  click("Revoke access"); await idle();
  expect(invoke.mock.calls.at(-1)).toEqual(["project_tools_request", { binding, action: { operation: "revoke", revision: "r1", session: row } }]);
});

it("picks and reviews a native import before changing the profile and edits permissions in place", async () => {
  const view = snapshot();
  invoke.mockImplementation(async (command: string, args: Record<string, unknown>) => {
    if (command === "project_tools_review_import") return { token: "import-token", preview: view };
    if (command === "project_tools_confirm") return { ...view, revision: "r2" };
    return view;
  });
  mount(); await idle();
  click("Review profile import?"); await idle();
  expect(invoke.mock.calls.at(-1)).toEqual(["project_tools_review_import", { binding }]);
  expect(document.body.textContent).toContain("Review imported profile");
  click("Import reviewed profile"); await idle();
  expect(invoke.mock.calls.at(-1)).toEqual(["project_tools_confirm", { token: "import-token" }]);
  click("Edit");
  const write = [...document.querySelectorAll("label")].find((entry) => entry.textContent?.trim() === "Write")?.querySelector("input");
  expect(write).toBeDefined(); write!.click();
  click("Save registration"); await idle();
  expect(invoke.mock.calls.at(-1)).toEqual(["project_tools_request", { binding, action: {
    revision: "r2", operation: "set", collection: "folder", name: "primary", definition: { read: true, write: true, delete: false },
  } }]);
});

it("reviews the chosen worktree, grants the exact run and requires a new choice if it disappears", async () => {
  const view = snapshot();
  view.peers = [{ ...peer, paired: true }];
  const choice = { id: "a".repeat(64), checkout: "D:/example/worktree", branch: "fixture-branch" };
  const worktree = { checkout: choice.checkout, owned: true };
  let available = true;
  invoke.mockImplementation(async (command: string, args: Record<string, unknown>) => {
    if (command === "project_tools_confirm") {
      expect(args).toEqual({ token: "worktree-review" });
      view.grants = [{ ...row, worktree }];
      return { ...view };
    }
    const action = args.action as Record<string, unknown>;
    if (action.operation === "worktrees") return { worktrees: available ? [choice] : [] };
    if (action.operation === "review_grant") return { token: "worktree-review",
      view: { ...view, profile: { ...view.profile!, mcp: [] }, unavailable: { mcp: ["mcp_sample"] } },
      origin: peer.alias, session: row, worktree };
    if (action.operation === "revoke") view.grants = [];
    return { ...view };
  });
  mount(); await idle();
  click("Session access"); select("Peer computer", peer.alias); click("Find worktrees"); await idle();
  select("Checkout for this run", choice.id);
  select("Exact session run", run.key); click("Review access"); await idle();
  expect(invoke.mock.calls.at(-1)).toEqual(["project_tools_request", {
    binding, action: { operation: "review_grant", revision: "r1", worktree: choice.id,
      selection: { alias: "origin", key: "run:actual", run: "actual" } },
  }]);
  const review = document.querySelector('[aria-label="Review project tool access"]');
  expect(review?.textContent).toContain(worktree.checkout);
  expect(review?.textContent).toContain("Zerus-owned worktree");
  expect(review?.textContent).toContain("primary (Read)");
  expect(review?.textContent).toContain("Unavailable registrations");
  expect(review?.textContent).not.toContain("mcp_sample (all published tools)");
  click("Grant access to this run"); await idle();
  click("Revoke access"); await idle();
  expect(invoke.mock.calls.at(-1)).toEqual(["project_tools_request", {
    binding, action: { operation: "revoke", revision: "r1", session: row },
  }]);
  available = false;
  click("Refresh worktrees"); await idle();
  const reviewButton = [...document.querySelectorAll("button")].find((button) => button.textContent?.trim() === "Review access");
  expect(reviewButton?.disabled).toBe(true);
  select("Checkout for this run", "project");
  expect(reviewButton?.disabled).toBe(false);
});

it("edits an external shared folder and application endpoint routing from one profile", async () => {
  const view = snapshot();
  view.profile!.folders = [{ name: "shared", path: "D:/example/shared", permissions: { read: true, write: false, delete: false } }];
  view.profile!.mcp = [{ name: "local_api", root: "primary", transport: "http", endpoint: "http://127.0.0.1:8800" }];
  view.profile!.applications = [{ name: "editor", root: "primary" }];
  invoke.mockImplementation(async () => view);
  mount(); await idle();
  click("Edit");
  const sharing = [...document.querySelectorAll("label")].find((label) => label.textContent === "Share with worktrees")
    ?.querySelector<HTMLInputElement>("input");
  expect(sharing).toBeDefined();
  sharing!.click();
  click("Save registration"); await idle();
  expect(invoke.mock.calls.at(-1)).toEqual(["project_tools_request", { binding, action: {
    operation: "set", revision: "r1", collection: "folder", name: "shared",
    definition: { path: "D:/example/shared", read: true, write: false, delete: false, shared_with_worktrees: true },
  } }]);
  click("MCP servers"); click("Edit");
  select("Worktree endpoint", "checkout");
  select("Discover endpoint from application", "editor");
  click("Save registration"); await idle();
  expect(invoke.mock.calls.at(-1)).toEqual(["project_tools_request", { binding, action: {
    operation: "set", revision: "r1", collection: "mcp", name: "local_api",
    definition: { root: "primary", disabled: false, worktree_http: { mode: "checkout", application: "editor" } },
  } }]);
});

it("keeps an application draft open and identifies the rejected launch argument", async () => {
  const view = snapshot();
  view.profile!.applications = [{ name: "editor", root: "primary", binding: ".", mode: "headless", process_name: "editor.exe" }];
  invoke.mockImplementation(async (_command: string, args: Record<string, unknown>) => {
    const action = args.action as Record<string, unknown>;
    if (action.operation === "edit_application") return { args: ["D:/example/checkout"] };
    if (action.operation === "set") {
      throw { operation: "set", detail: {
        reason: "binding_argument_mismatch", collection: "applications", registration: "editor", field: "args",
      }, stderr: "synthetic-environment-secret" };
    }
    return view;
  });
  mount(); await idle();
  click("Applications"); click("Edit"); await idle();
  const args = launcherFields()[0];
  expect(args).toBeDefined();
  args!.value = "D:/example/wrong";
  args!.dispatchEvent(new Event("input", { bubbles: true }));
  click("Save registration"); await idle();
  expect(document.querySelector('[role="alert"]')?.textContent).toContain("Launcher arguments");
  expect(document.querySelector('[role="alert"]')?.textContent).toContain("editor");
  expect(document.body.textContent).not.toContain("synthetic-environment-secret");
  expect(args!.isConnected).toBe(true);
  expect(args!.value).toBe("D:/example/wrong");
  expect(args!.getAttribute("aria-invalid")).toBe("true");
});

function launcherFields() {
  return [...document.querySelectorAll<HTMLTextAreaElement>(".project-tools-launcher-arguments textarea")];
}

function enter(input: HTMLTextAreaElement | HTMLInputElement, value: string) {
  input.value = value;
  input.dispatchEvent(new Event("input", { bubbles: true }));
}

it("opens the imported application's complete argv and saves deliberate list edits only", async () => {
  const view = snapshot();
  view.profile!.applications = [{ name: "launcher", root: "primary", mode: "headless", private_options: true }];
  let args = [String.raw`D:\Program Files\Fixture Tools\launcher.py`, "--repeat", "--repeat", "",
    "  spaced value  ", "first\r\nsecond", "synthetic-launcher-secret"];
  let version = 1;
  invoke.mockImplementation(async (command: string, request: Record<string, unknown>) => {
    if (command === "project_tools_review_import") return { token: "import-token", preview: view };
    if (command === "project_tools_confirm") return { ...view, revision: `r${++version}` };
    const action = request.action as Record<string, unknown>;
    if (action.operation === "edit_application") {
      expect(action).toEqual({ operation: "edit_application", name: "launcher", revision: `r${version}` });
      return { args: [...args] };
    }
    if (action.operation === "set") {
      const definition = action.definition as Record<string, unknown>;
      if (Array.isArray(definition.args)) args = [...definition.args];
      return { ...view, revision: `r${++version}` };
    }
    return view;
  });
  mount(); await idle();
  click("Review profile import?"); await idle();
  expect(launcherFields()).toHaveLength(0);
  expect(document.body.textContent).not.toContain("synthetic-launcher-secret");
  click("Import reviewed profile"); await idle();
  click("Applications");
  expect(launcherFields()).toHaveLength(0);
  expect(document.body.textContent).not.toContain("synthetic-launcher-secret");

  const visible = (saved: string[]) => saved.map((arg) => arg.replace(/\r\n/gu, "\n"));
  const values = () => visible(launcherFields().map((input) => input.value));
  const reopen = async () => { click("Edit"); await idle(); };
  await reopen();
  expect(values()).toEqual(visible(args));
  const replacement = String.raw`D:\Other Tools\launcher.py`;
  enter(launcherFields()[0], replacement);
  document.querySelector<HTMLButtonElement>('button[aria-label="Remove argument 3"]')!.click();
  click("Add argument");
  enter(launcherFields().at(-1)!, "--new");
  const expected = [replacement, "--repeat", "", "  spaced value  ", "first\r\nsecond", "synthetic-launcher-secret", "--new"];
  click("Save registration"); await idle();
  expect(args).toEqual(expected);
  expect(launcherFields()).toHaveLength(0);

  await reopen();
  expect(values()).toEqual(visible(expected));
  enter(launcherFields()[0], "discard this draft");
  click("Cancel"); await idle();
  expect(launcherFields()).toHaveLength(0);
  await reopen();
  expect(values()).toEqual(visible(expected));
  const startup = [...document.querySelectorAll("label")].find((label) => label.textContent?.startsWith("Startup window"))?.querySelector("input");
  expect(startup).toBeDefined();
  enter(startup!, "145");
  click("Save registration"); await idle();
  const saved = invoke.mock.calls.at(-1)?.[1]?.action?.definition;
  expect(saved.startup_seconds).toBe(145);
  expect(saved).not.toHaveProperty("args");
  await reopen();
  expect(values()).toEqual(visible(expected));
  click("Clear arguments");
  click("Save registration"); await idle();
  expect(invoke.mock.calls.at(-1)?.[1]?.action?.definition?.args).toEqual([]);
  await reopen();
  expect(values()).toEqual([]);
});

it("discards a late launcher argument response after leaving the selected editor", async () => {
  const view = snapshot();
  view.profile!.applications = [{ name: "launcher", root: "primary", mode: "headless" }];
  let finishEdit!: (edit: { args: string[] }) => void;
  invoke.mockImplementation(async (_command: string, request: Record<string, unknown>) => {
    const action = request.action as Record<string, unknown>;
    if (action.operation === "edit_application") {
      return new Promise((resolve) => { finishEdit = resolve; });
    }
    return view;
  });
  mount(); await idle();
  click("Applications"); click("Edit");
  click("Folders"); click("Applications");
  finishEdit({ args: ["synthetic-abandoned-argument"] }); await idle();
  expect(launcherFields()).toHaveLength(0);
  click("Edit");
  finishEdit({ args: ["fresh-argument"] }); await idle();
  expect(launcherFields()[0]?.value).toBe("fresh-argument");
});

const pairingAttempt = "fixture-pairing-attempt";
const verificationCode = "267f521faba43b89ec39f6690cb212ae";

it("shows a first-time code and keeps the exact-run grant behind the completed pair", async () => {
  const view = snapshot();
  let checks = 0;
  invoke.mockImplementation(async (command: string, args: Record<string, unknown>) => {
    expect(command).toBe("project_tools_request");
    const action = args.action as Record<string, unknown>;
    if (action.operation !== "pair") return view;
    checks += 1;
    if (checks === 1) return { ...view, pending_pairing: {
      attempt: pairingAttempt, verification_code: verificationCode, expires_at: 2000000000,
    } };
    return { ...view, peers: [{ ...peer, paired: true }] };
  });
  mount(); await idle();
  click("Session access"); select("Peer computer", peer.alias); click("Pair computer"); await idle();
  expect(document.body.textContent).toContain(verificationCode);
  expect(document.body.textContent).not.toContain("Review access");
  click("Check pairing"); await idle();
  expect(document.body.textContent).not.toContain(verificationCode);
  expect(document.body.textContent).toContain("Pairing verified on both computers.");
  expect(document.body.textContent).toContain("Review access");
  expect(invoke.mock.calls).toHaveLength(3);
});

it("shows the recipient's exact scope and sends the code only with native owner confirmation", async () => {
  let approved = false;
  invoke.mockImplementation(async (command: string, args: Record<string, unknown>) => {
    expect(command).toBe("project_tools_enrollment");
    expect(args.project).toBe(binding.project_id);
    const action = args.action as Record<string, unknown>;
    if (action.operation === "approve") {
      expect(action).toEqual({ operation: "approve", attempt: pairingAttempt, code: verificationCode });
      approved = true;
      return { status: "approved" };
    }
    expect(action).toEqual({ operation: "list" });
    return { requests: [{
      attempt: pairingAttempt, project: "Example", executor: "executor-id",
      checkout: "D:/example/checkout", expires_at: 2000000000, approved,
    }] };
  });
  const host = document.createElement("div");
  const origin = document.createElement("button");
  document.body.append(origin, host);
  dispose = render(() => createComponent(ProjectToolsPairingDialog, {
    project: binding.project_id, origin, close: () => {},
  }), host);
  await idle(); click("Review pairing");
  expect(document.body.textContent).toContain("Example");
  expect(document.body.textContent).toContain("executor-id");
  expect(document.body.textContent).toContain("D:/example/checkout");
  const code = document.querySelector<HTMLInputElement>("input[type=password]");
  expect(code).toBeDefined();
  const allow = [...document.querySelectorAll("button")].find((button) => button.textContent?.trim() === "Approve pairing");
  expect(allow?.disabled).toBe(true);
  code!.value = verificationCode;
  code!.dispatchEvent(new Event("input", { bubbles: true }));
  click("Approve pairing"); await idle();
  expect(document.body.textContent).toContain("Approved. Select Check pairing on the project computer.");
  expect(document.querySelector("input[type=password]")).toBeNull();
  expect(invoke.mock.calls).toHaveLength(3);
});
