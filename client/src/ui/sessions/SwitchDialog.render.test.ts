// @vitest-environment happy-dom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import type { ActionRow } from "./actions-ui";

const member = (id: string, provider: string, label: string, extra = {}) => ({ id, provider, label, state: "ready", is_default: false, ...extra });
const groups = (work = "ready") => [
  { provider: "claude", label: "Claude main", members: [member("native-claude", "claude", "Claude main", { is_default: true })] },
  { provider: "claude", label: "Claude work", members: [member("claude-work", "claude", "Claude work", { state: work })] },
  { provider: "kimi", label: "Kimi", members: [member("native-kimi", "kimi", "Kimi", { is_default: true })] },
  { provider: "codex", label: "Codex", members: [member("native-codex", "codex", "Codex", { state: "signed-out" })] },
];
const changed: ((computer: string) => void)[] = [];
vi.mock("../../bridge", () => ({
  launchAccounts: vi.fn(async () => ({ loaded: true, error: null, profiles: [], groups: groups() })),
  launchAccountRows: vi.fn(async () => ({ loaded: true, error: null, profiles: [], groups: groups() })),
  launchAccountsClose: vi.fn(async () => {}),
  onLaunchAccountsChanged: vi.fn((listener: (computer: string) => void) => { changed.push(listener); return () => {}; }),
}));
vi.mock("../../store/actions", () => ({ notify: vi.fn(), perform: vi.fn(async () => {}) }));
vi.mock("../../store/catalog", () => ({
  catalog: { rows: { "claude-row": { accountId: "native-claude" }, "kimi-row": { accountId: "native-kimi" } } },
  agentKind: (agent: string) => agent,
}));
vi.mock("./actions-ui", () => ({ tagProblem: () => "" }));
vi.mock("./SessionCard", () => ({
  AgentTile: (props: { agent: string }) => Object.assign(document.createElement("span"), { className: "agent-tile", title: props.agent }),
}));
vi.mock("../../i18n", () => ({ tr: (text: string, ...args: string[]) => args.reduce((out, arg, i) => out.replace(`%${i + 1}`, arg), text) }));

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
async function choices(id: string) {
  host.querySelector<HTMLButtonElement>(`#${id}`)!.click();
  await flush();
  return [...document.querySelectorAll<HTMLElement>('[role="option"]')];
}
async function choose(id: string, value: string) {
  (await choices(id)).find((o) => o.dataset.value === value)!.click();
  await flush();
}
const submit = () => host.querySelector<HTMLButtonElement>('button[type="submit"]')!;
const send = () => host.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));

describe("the Switch window", () => {
  it("shows each agent with its mark", async () => {
    await open();
    const agents = await choices("switch-agent");
    expect(agents.map((o) => o.dataset.value)).toEqual(["claude", "codex", "kimi"]);
    expect(agents.map((o) => o.querySelector(".agent-tile")?.getAttribute("title"))).toEqual(["claude", "codex", "kimi"]);
    expect(host.querySelector("#switch-agent .agent-tile")?.getAttribute("title")).toBe("claude");
  });

  it("reads the computer's launch accounts and stops following them when it closes", async () => {
    await open();
    expect(launchAccounts).toHaveBeenCalledWith("local", false, null);
    dispose!(); dispose = undefined;
    expect(launchAccountsClose).toHaveBeenCalledOnce();
  });

  it("lists the session's own account and cannot switch while it is chosen", async () => {
    await open();
    const accounts = await choices("switch-account");
    expect(accounts.map((o) => o.textContent)).toEqual(["Claude main", "Claude work"]);
    expect(host.querySelector("#switch-account")!.textContent).toBe("Claude work");
    expect(submit().disabled).toBe(false);
    accounts[0].click(); await flush();
    expect(host.textContent).toContain("This session already uses this account.");
    expect(submit().disabled).toBe(true);
    send();
    expect(perform).not.toHaveBeenCalled();
  });

  it("starts on the session's own account when its agent has no other", async () => {
    await open({ key: "kimi-row", name: "kimi/zerus/review", cmd: "kimi" });
    expect(host.querySelector("#switch-account")!.textContent).toBe("Kimi");
    expect(host.textContent).toContain("This session already uses this account.");
    expect(submit().disabled).toBe(true);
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
    expect(host.querySelector("#switch-account")!.textContent).toBe("Loading accounts…");
    expect(submit().disabled).toBe(true);
    answer({ loaded: true, error: null, profiles: [], groups: groups() }); await flush();
    expect(host.querySelector("#switch-account")!.textContent).toBe("Claude work");
  });

  it("follows the accounts' sign-in as their limits arrive", async () => {
    await open();
    vi.mocked(launchAccountRows).mockResolvedValueOnce({ loaded: true, error: null, profiles: [], groups: groups("signed-out") } as never);
    changed.forEach((listener) => listener("local")); await flush();
    const work = (await choices("switch-account")).find((o) => o.dataset.value === "claude-work")!;
    expect([work.textContent, work.getAttribute("aria-disabled")]).toEqual(["Claude work (signed out)", "true"]);
  });

  it("cannot switch to an agent whose accounts are all signed out", async () => {
    await open();
    await choose("switch-agent", "codex");
    expect(host.textContent).toContain("Codex has no signed-in account on this computer.");
    expect(submit().disabled).toBe(true);
  });

  it("says the conversation itself continues when only the account changes", async () => {
    await open();
    expect(host.textContent).toContain("This conversation continues in a new session with the other account, with all its history.");
    await choose("switch-agent", "kimi");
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
    await choose("switch-agent", "kimi");
    send();
    expect(perform).toHaveBeenCalledWith(expect.objectContaining({ name: "claude/zerus/review" }),
      { kind: "switch", agent: "kimi", account_id: "native-kimi", tag: "review", archive: true });
  });
});
