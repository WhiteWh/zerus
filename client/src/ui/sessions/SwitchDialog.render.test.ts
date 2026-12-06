// @vitest-environment happy-dom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import type { ActionRow } from "./actions-ui";
import { emptyUsage } from "../../types";

const TEST_NOW = 1_000_020;
const usage = (used: number, email: string, remaining: number) => ({
  ...emptyUsage("claude"),
  identity: { ...emptyUsage().identity, email },
  windows: [{ id: "weekly", label: "weekly", used, minutes: 10080, resets_at: TEST_NOW + remaining * 60 }],
});

const member = (id: string, provider: string, label: string, extra = {}) => ({ id, provider, label, state: "ready", is_default: false, ...extra });
const groups = (work = "ready", kimi = "ready") => [
  { provider: "claude", label: "Claude main", members: [member("native-claude", "claude", "Claude main", { is_default: true, usage: usage(100, "", 3 * 1440 + 360) })] },
  { provider: "claude", label: "Claude work", members: [member("claude-work", "claude", "Claude work", { state: work, usage: usage(83, "work@example.invalid", 1000) })] },
  { provider: "kimi", label: "Kimi", members: [member("native-kimi", "kimi", "Kimi", { is_default: true, state: kimi })] },
  { provider: "codex", label: "Codex", members: [member("native-codex", "codex", "Codex", { state: "signed-out" })] },
  { provider: "dsh", label: "DeepSeek", members: [member("native-dsh", "dsh", "DeepSeek")] },
];
const changed: ((computer: string) => void)[] = [];
const stop = vi.fn();
vi.mock("../../bridge", () => ({
  launchAccounts: vi.fn(async () => ({ loaded: true, error: null, profiles: [], groups: groups() })),
  launchAccountRows: vi.fn(async () => ({ loaded: true, error: null, profiles: [], groups: groups() })),
  launchAccountsClose: vi.fn(async () => {}),
  onLaunchAccountsChanged: vi.fn((listener: (computer: string) => void) => { changed.push(listener); return stop; }),
}));
vi.mock("../../store/actions", () => ({ notify: vi.fn(), perform: vi.fn(async () => {}) }));
vi.mock("../../store/ui", () => ({ now: () => TEST_NOW }));
vi.mock("../../store/catalog", () => ({
  catalog: { rows: { "claude-row": { accountId: "native-claude" }, "kimi-row": { accountId: "native-kimi" } } },
  agentKind: (agent: string) => agent,
}));
vi.mock("./actions-ui", () => ({ tagProblem: () => "" }));
vi.mock("../../i18n", () => ({
  trNoop: (text: string) => text,
  tr: (text: string, ...args: (string | number)[]) => args.reduce<string>((out, arg, i) => out.replace(`%${i + 1}`, String(arg)), text),
}));

import SwitchDialog from "./SwitchDialog";
import { perform } from "../../store/actions";
import { launchAccountRows, launchAccounts, launchAccountsClose } from "../../bridge";

let host: HTMLDivElement, dispose: (() => void) | undefined;
const flush = async () => { for (let i = 0; i < 8; i++) await Promise.resolve(); };
beforeEach(() => { host = document.createElement("div"); document.body.append(host); changed.length = 0; });
afterEach(() => { dispose?.(); dispose = undefined; document.body.replaceChildren(); vi.clearAllMocks(); });

async function open(row: Partial<ActionRow> = {}) {
  const full = { key: "claude-row", computer: "local", name: "claude/zerus/review", cmd: "claude", ...row } as ActionRow;
  dispose = render(() => createComponent(SwitchDialog, { row: full, close: () => {} }), host);
  await flush();
}
const list = () => host.querySelector<HTMLElement>('[role="listbox"][aria-label="Account and agent"]')!;
const options = () => [...list().querySelectorAll<HTMLElement>('[role="option"]')];
const selected = () => list().querySelector<HTMLElement>('[aria-selected="true"]');
const name = (row: HTMLElement) => row.querySelector("b")?.textContent;
function option(label: string) {
  return options().find((row) => name(row) === label)!;
}
async function choose(label: string) {
  option(label).click();
  await flush();
}
const submit = () => host.querySelector<HTMLButtonElement>('button[type="submit"]')!;
const send = () => host.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));

describe("the Switch window", () => {
  it("shows one list of supported accounts with agent glyphs, identity and usage", async () => {
    await open();
    expect(host.querySelectorAll('[role="listbox"]')).toHaveLength(1);
    expect(options().map(name)).toEqual(["Claude main", "work@example.invalid", "Codex", "Kimi"]);
    const glyphs = options().map((row) => row.querySelector(".ns-acc-logo svg")!.innerHTML);
    expect(glyphs[0]).toBe(glyphs[1]);
    expect(new Set(glyphs).size).toBe(3);
    expect(option("Claude main").querySelector(".um-text")?.textContent).toBe("7d 100% (3d 6h)");
    expect(option("work@example.invalid").querySelector(".um-text")?.textContent).toBe("7d 83%");
    expect(option("Kimi").querySelector(".ns-usage")?.textContent).toBe("limits n/a");
    expect(option("Codex").querySelector(".ns-acc-mark")?.textContent).toBe("Signed out");
  });

  it("keeps separate profiles of the same login distinguishable", async () => {
    const [main, work, ...other] = groups();
    vi.mocked(launchAccounts).mockResolvedValueOnce({
      loaded: true, error: null, profiles: [],
      groups: [{ ...main, members: [...main.members, ...work.members] }, ...other],
    } as never);
    await open();
    expect(options().map(name)).toEqual(["Claude main", "Claude work", "Codex", "Kimi"]);
    expect(option("Claude work").querySelector(".um-text")?.textContent).toBe("7d 83%");
    expect(selected()).toBe(option("Claude work"));
    send();
    expect(perform).toHaveBeenCalledWith(expect.anything(), expect.objectContaining({ agent: "claude", account_id: "claude-work" }));
  });

  it("reads the computer's launch accounts and stops following them when it closes", async () => {
    await open();
    expect(launchAccounts).toHaveBeenCalledWith("local", false, null);
    dispose!(); dispose = undefined;
    expect(stop).toHaveBeenCalledOnce();
    expect(launchAccountsClose).toHaveBeenCalledOnce();
  });

  it("lists the session's own account and cannot switch while it is chosen", async () => {
    await open();
    expect(selected()).toBe(option("work@example.invalid"));
    expect(option("Claude main").querySelector(".ns-acc-mark")?.textContent).toBe("Current account");
    expect(submit().disabled).toBe(false);
    await choose("Claude main");
    expect(host.textContent).toContain("This session already uses this account.");
    expect(submit().disabled).toBe(true);
    send();
    expect(perform).not.toHaveBeenCalled();
  });

  it("starts on the session's own account when its agent has no other", async () => {
    await open({ key: "kimi-row", name: "kimi/zerus/review", cmd: "kimi" });
    expect(selected()).toBe(option("Kimi"));
    expect(host.textContent).toContain("This session already uses this account.");
    expect(submit().disabled).toBe(true);
  });

  it("shows both states and skips the signed-out current account", async () => {
    vi.mocked(launchAccounts).mockResolvedValueOnce({
      loaded: true, error: null, profiles: [], groups: groups("ready", "signed-out"),
    } as never);
    await open({ key: "kimi-row", name: "kimi/zerus/review", cmd: "kimi" });
    const current = option("Kimi");
    const marks = current.querySelector(".ns-acc-mark");
    expect(marks?.textContent).toContain("Current account");
    expect(marks?.textContent).toContain("Signed out");
    expect(current.getAttribute("aria-label")).toContain("Current account");
    expect(current.getAttribute("aria-label")).toContain("Signed out");
    expect(current.getAttribute("aria-disabled")).toBe("true");

    expect(selected()).toBe(current);
    expect(submit().disabled).toBe(true);
    list().dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    send();
    expect(perform).not.toHaveBeenCalled();

    list().dispatchEvent(new KeyboardEvent("keydown", { key: "End", bubbles: true }));
    await flush();
    expect(selected()).toBe(option("work@example.invalid"));
    await choose("Kimi");
    expect(selected()).toBe(option("work@example.invalid"));
  });

  it("keeps an unavailable account catalog blocked until an explicit retry succeeds", async () => {
    vi.mocked(launchAccounts).mockRejectedValueOnce(new Error("synthetic catalog unavailable"));
    await open();
    expect(host.textContent).toContain("synthetic catalog unavailable");
    expect(submit().disabled).toBe(true);
    send();
    expect(perform).not.toHaveBeenCalled();
    host.querySelectorAll<HTMLButtonElement>("button").forEach((button) => { if (button.textContent === "Retry") button.click(); });
    await flush();
    expect(launchAccounts).toHaveBeenCalledTimes(2);
    expect(host.textContent).not.toContain("synthetic catalog unavailable");
    expect(submit().disabled).toBe(false);
    send();
    expect(perform).toHaveBeenCalledOnce();
  });

  it("blocks a failed account refresh instead of keeping stale choices writable", async () => {
    await open();
    vi.mocked(launchAccountRows).mockRejectedValueOnce(new Error("synthetic refresh unavailable"));
    changed.forEach((listener) => listener("local")); await flush();
    expect(host.textContent).toContain("synthetic refresh unavailable");
    expect(submit().disabled).toBe(true);
    send();
    expect(perform).not.toHaveBeenCalled();
  });

  it("does not let an older refresh success clear a newer failure", async () => {
    await open();
    let older!: (answer: unknown) => void;
    let newer!: (failure: unknown) => void;
    vi.mocked(launchAccountRows)
      .mockImplementationOnce(() => new Promise((resolve) => { older = resolve; }) as never)
      .mockImplementationOnce(() => new Promise((_, reject) => { newer = reject; }) as never);
    changed.forEach((listener) => listener("local"));
    changed.forEach((listener) => listener("local"));
    newer(new Error("newest catalog failure")); await flush();
    expect(submit().disabled).toBe(true);
    older({ loaded: true, error: null, profiles: [], groups: groups() }); await flush();
    expect(host.textContent).toContain("newest catalog failure");
    expect(submit().disabled).toBe(true);
    send();
    expect(perform).not.toHaveBeenCalled();
  });

  it("keeps an empty discovery rejection blocked with an explicit message", async () => {
    vi.mocked(launchAccounts).mockRejectedValueOnce("");
    await open();
    expect(host.textContent).toContain("Accounts are unavailable.");
    expect(submit().disabled).toBe(true);
    send();
    expect(perform).not.toHaveBeenCalled();
  });

  it("offers retry for an incomplete discovery answer that already reports an error", async () => {
    vi.mocked(launchAccounts).mockResolvedValueOnce({ loaded: false, error: "synthetic incomplete discovery", profiles: [], groups: [] } as never);
    await open();
    expect(host.textContent).toContain("synthetic incomplete discovery");
    expect([...host.querySelectorAll("button")].some((button) => button.textContent === "Retry")).toBe(true);
    expect(submit().disabled).toBe(true);
    send();
    expect(perform).not.toHaveBeenCalled();
  });

  it("waits for the accounts before it can switch", async () => {
    let answer!: (value: unknown) => void;
    vi.mocked(launchAccounts).mockImplementationOnce(() => new Promise((resolve) => { answer = resolve; }) as never);
    await open();
    expect(host.querySelector('[role="status"]')?.textContent).toBe("Loading accounts…");
    expect(list().getAttribute("aria-disabled")).toBe("true");
    expect(submit().disabled).toBe(true);
    answer({ loaded: true, error: null, profiles: [], groups: groups() }); await flush();
    expect(selected()).toBe(option("work@example.invalid"));
  });

  it("follows the accounts' sign-in as their limits arrive", async () => {
    await open();
    vi.mocked(launchAccountRows).mockResolvedValueOnce({ loaded: true, error: null, profiles: [], groups: groups("signed-out") } as never);
    changed.forEach((listener) => listener("local")); await flush();
    const work = option("work@example.invalid");
    expect(work.querySelector(".ns-acc-mark")?.textContent).toBe("Signed out");
    expect(work.getAttribute("aria-disabled")).toBe("true");
    expect(selected()).toBe(option("Claude main"));
    expect(submit().disabled).toBe(true);
  });

  it("skips a signed-out row by pointer and keyboard", async () => {
    await open();
    await choose("Codex");
    expect(selected()).toBe(option("work@example.invalid"));
    list().dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true }));
    await flush();
    expect(selected()).toBe(option("Kimi"));
    expect(perform).not.toHaveBeenCalled();
  });

  it("refuses the initial choice when the source agent only has signed-out choices", async () => {
    vi.mocked(launchAccounts).mockResolvedValueOnce({
      loaded: true, error: null, profiles: [],
      groups: groups("ready", "signed-out").map((group) => group.provider === "kimi"
        ? { ...group, members: [member("kimi-old", "kimi", "Kimi old", { state: "signed-out" })] } : group),
    } as never);
    await open({ key: "kimi-row", name: "kimi/zerus/review", cmd: "kimi" });
    expect(host.textContent).toContain("Kimi has no signed-in account on this computer.");
    expect(submit().disabled).toBe(true);
    send();
    expect(perform).not.toHaveBeenCalled();
  });

  it("says the conversation itself continues when only the account changes", async () => {
    await open();
    expect(host.textContent).toContain("This conversation continues in a new session with the other account, with all its history.");
    await choose("Kimi");
    expect(host.textContent).toContain("Its agent first studies what this session's agent did.");
  });

  it("names the archive choice for the original session and keeps it on", async () => {
    await open();
    const box = host.querySelector<HTMLInputElement>('input[type="checkbox"]')!;
    expect(box.closest("label")?.textContent?.trim()).toBe("Archive original session");
    expect(box.checked).toBe(true);
  });

  it("switches to another agent's chosen account", async () => {
    await open();
    await choose("Kimi");
    host.querySelector<HTMLInputElement>("#switch-tag")!.value = "new-tag";
    host.querySelector("#switch-tag")!.dispatchEvent(new Event("input", { bubbles: true }));
    host.querySelector<HTMLInputElement>('input[type="checkbox"]')!.click();
    send();
    expect(perform).toHaveBeenCalledWith(expect.objectContaining({ name: "claude/zerus/review" }),
      { kind: "switch", agent: "kimi", account_id: "native-kimi", tag: "new-tag", archive: false });
  });
});
