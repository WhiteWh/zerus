// @vitest-environment happy-dom
import { afterEach, describe, expect, it, vi } from "vitest";
import { createComponent, createSignal } from "solid-js";
import { render } from "solid-js/web";
import { chooseDropdown } from "../../perf/dropdown";
import { usageKeyApply, usageKeyOpen, usageKeyClose } from "../../bridge";
import * as accounts from "../../store/accounts";
import { accountSetup } from "../../store/accountSetup";
import { accountUsageKeys } from "../../store/accountUsageKeys";
import { NOW, projected, usageOf } from "../../store/testing";
import { emptyAccounts, emptyUsage, type Account, type AccountsView, type Profile, type Subscription, type Usage } from "../../types";
import { AccountsScreen } from "./Accounts";

vi.mock("../../bridge", async (original) => ({
  ...await original<typeof import("../../bridge")>(),
  usageKeyOpen: vi.fn(),
  usageKeyApply: vi.fn(),
  usageKeyClose: vi.fn(async () => {}),
}));

vi.mock("../../store/latest", async (original) => ({
  ...await original<object>(), useNow: () => () => NOW,
}));

const locale = vi.hoisted(() => ({ language: "en" as "en" | "ru" }));
vi.mock("../../i18n", async original => {
  const i18n = await original<typeof import("../../i18n")>();
  const ru = (await import("../../i18n.ru.json")).default;
  return { ...i18n, uiLanguage: () => locale.language, tr: (source: string, ...args: (string | number)[]) =>
    locale.language === "ru" ? i18n.translateWithCatalog(ru, "ru", source, ...args) : i18n.tr(source, ...args) };
});
let dispose: (() => void) | undefined;
afterEach(() => { dispose?.(); dispose = undefined; document.body.replaceChildren(); vi.restoreAllMocks(); locale.language = "en";
  vi.mocked(usageKeyClose).mockClear(); vi.mocked(usageKeyOpen).mockReset(); vi.mocked(usageKeyApply).mockReset();
  accounts.setAccountMachine("*"); accounts.setRequestedProfile(undefined); });

const PLAN = "Z.ai GLM Coding Plan", TIER = "GLM Coding Plan Max";
const identity = (plan: string) => ({ email: "", name: "", plan, organization: "", account_id: "", auth_method: "" });

/** One computer's Z.ai Coding Plan row as the core reports it, without a key; `host` names its computer. */
function subscription(host: string, extra: Partial<Subscription> = {}): Subscription {
  return {
    key: `${host}\u001fzai`, host, machine: "arch", online: true, id: "zai", name: PLAN, label: "",
    key_saved: false, state: "no-key",
    detail: { source: "No key is saved on %1.", args: [{ kind: "verbatim", value: "arch" }] },
    usage: emptyUsage("zai"), ...extra,
  };
}
/** A saved key's plan limits as Z.ai answered them: one window and the plan's tier. */
const planUsage = (extra: Partial<Usage> = {}): Usage => usageOf({ provider: "zai", status: "ok", windows: [projected()], identity: identity(TIER), ...extra });
/** The same row with a saved key whose plan limits answered. */
const saved = (host: string, extra: Partial<Subscription> = {}): Subscription => subscription(host, {
  label: "Work", key_saved: true, state: "ready", detail: null, usage: planUsage(), ...extra,
});
/** A saved key of a computer that is offline, as the core answers it: the limits it had, the offline flag and its own sentence. */
const offline = (host: string): Subscription => saved(host, { online: false, state: "offline", usage: planUsage({ offline: true }),
  detail: { source: "%1 is offline.", args: [{ kind: "verbatim", value: "arch" }] } });

const member = {
  key: "local\u001fnative-dsh", host: "local", machine: "arch", id: "native-dsh", label: "DeepSeek API", provider: "dsh",
  native: true, installed: true, is_default: true, home: "/home/example/.dsh", auth_revision: "", online: true,
  state: "apikey", detail: { source: "API key configured on %1.", args: ["arch"] }, signed_in: false,
  permission: "bypass", permission_label: { source: "Bypass" }, permission_hint: { source: "" }, model_supported: false, model_text: { source: "" },
  usage: usageOf({ provider: "dsh", status: "configured" }), opencode: null,
} as unknown as Profile;
const account: Account = { key: "dsh-key", label: "DeepSeek API", provider: "dsh", installed: true, machines: ["arch"], members: [member],
  usage: member.usage, permission: { source: "Bypass" }, identity_lines: [], identity_note: null };

function show(subscriptions: Subscription[], listed?: Account) {
  const page = { ...emptyAccounts(), snapshot: true, accounts: listed ? [listed] : [], subscriptions };
  return showPage(() => page);
}
function showPage(page: () => AccountsView) {
  vi.spyOn(accounts, "accountsPage").mockImplementation(page);
  const host = document.createElement("div"); document.body.append(host);
  dispose = render(() => createComponent(AccountsScreen, {}), host);
  return host;
}
const row = (host: HTMLElement) => host.querySelector<HTMLButtonElement>(".acct-sub-row")!;
/** The row's first line. */
const title = (row: HTMLElement) => row.querySelector(".acct-l1")?.textContent;
/** The line under a row's first line. */
const under = (row: HTMLElement) => row.querySelector(".acct-l1 + *")?.textContent;
/** The texts of the buttons of the picked subscription's actions, the shared actions row with the key actions in it. */
const actions = (host: HTMLElement) => [...host.querySelectorAll<HTMLButtonElement>(".set-actions.acct-sub-actions button")].map((button) => button.textContent);
const main = (host: HTMLElement) => host.querySelector(".acct-main")?.textContent ?? "";
/** Whether a list row is the picked one. */
const picked = (element: Element | null) => element?.getAttribute("aria-current") === "true";
/** The list a row belongs to, by its name. */
const listName = (element: Element | null) => element?.closest('[role="list"]')?.getAttribute("aria-label");
/** The detail the main pane shows: an account's, or the picked subscription's. */
const detail = (host: HTMLElement) => host.querySelector<HTMLElement>(".acct-main .acct-detail");
/** The picked subscription's detail, which an account's lacks: the row of the key actions tells the two apart. */
const subscriptionDetail = (host: HTMLElement) => (detail(host)?.querySelector(".acct-sub-actions") ? detail(host) : null);
/** The shown account's detail, which has no key actions; null while a subscription is picked. */
const accountDetail = (host: HTMLElement) => (detail(host)?.querySelector(".acct-sub-actions") ? null : detail(host));
/** The store's `open` without its admission, which needs the desktop hub; a render test reads only the calls. */
const stubOpen = () => vi.spyOn(accountUsageKeys, "open").mockResolvedValue(undefined);
const type = (input: HTMLInputElement, value: string) => { input.value = value; input.dispatchEvent(new Event("input", { bubbles: true })); };
const submit = (host: HTMLElement) => host.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
const addKey = (host: HTMLElement) => host.querySelector<HTMLButtonElement>("header.acct-head button[data-usage-key-add]");
const savedNotice = (machine: string) => ({ source: "Subscription key saved on %1.", args: [{ kind: "verbatim" as const, value: machine }] });
const removedNotice = "Subscription key removed from %1.";
const paneNotice = (host: HTMLElement) => host.querySelector(".acct-toolbar + .set-status.k-ok");

async function applyAdd(updateBeforeReply: boolean) {
  const plan = subscription("focus-add");
  const initial = { ...emptyAccounts(), snapshot: true, subscriptions: [plan] };
  const [page, publish] = createSignal(initial);
  const publishSaved = () => publish({ ...initial, subscriptions: [saved(plan.host)] });
  vi.mocked(usageKeyOpen).mockResolvedValueOnce({
    handle: "focus-add", action: "add", id: "zai", name: PLAN, label: "", machine: "arch",
  });
  vi.mocked(usageKeyApply).mockImplementationOnce(async () => {
    if (updateBeforeReply) publishSaved();
    return { notices: [savedNotice("arch")] };
  });
  const host = showPage(page);
  addKey(host)!.click();
  await vi.waitFor(() => expect(host.querySelector("#ak-key")).not.toBeNull());
  type(host.querySelector<HTMLInputElement>("#ak-key")!, "fixture-secret");
  submit(host);
  await vi.waitFor(() => expect(host.querySelector("dialog.dlg")).toBeNull());
  return { host, publishSaved };
}

describe("Subscriptions on Accounts", () => {
  it.each(["en", "ru"] as const)("a computer without a key adds no row and no caption in %s", language => {
    locale.language = language;
    const label = language === "ru" ? "Добавить ключ" : "Add key";
    const host = show([subscription(`a-${language}`)]);
    expect.soft(host.querySelectorAll(".acct-sub-row")).toHaveLength(0);
    expect.soft(host.querySelector(".acct-sub-head")).toBeNull();
    expect.soft(host.querySelectorAll("header.acct-head [data-usage-key-add]")).toHaveLength(1);
    expect.soft(addKey(host)?.textContent).toBe("");
    expect.soft(addKey(host)?.getAttribute("aria-label")).toBe(label);
    expect.soft(addKey(host)?.title).toBe(label);
    expect.soft(addKey(host)?.previousElementSibling?.classList.contains("acct-header-add")).toBe(true);
  });

  it("only saved keys are listed", () => {
    const host = show([saved("arch"), subscription("mac", { machine: "mac" })]);
    const rows = [...host.querySelectorAll<HTMLElement>(".acct-sub-row")];
    expect(rows.map(title)).toEqual(["Work"]);
    expect(host.querySelector(".acct-sub-head")?.textContent).toBe("Subscriptions");
  });

  it("a keyless subscription cannot be picked", () => {
    const plan = saved("selection");
    const initial = { ...emptyAccounts(), snapshot: true, accounts: [account], subscriptions: [plan] };
    const [page, publish] = createSignal(initial);
    const host = showPage(page);
    row(host).click();
    expect(picked(row(host))).toBe(true);
    publish({ ...initial, subscriptions: [subscription(plan.host)] });
    expect.soft(subscriptionDetail(host)).toBeNull();
    expect.soft(accountDetail(host)?.querySelector("h2")?.textContent).toBe("DeepSeek API");
    publish(initial);
    expect(picked(row(host))).toBe(false);
  });

  it("titles a saved key with the person's name, puts the plan tier on the row's next line, and details it with Replace, Remove and a Plan usage panel", () => {
    const host = show([saved("b")]);
    expect(title(row(host))).toBe("Work");
    expect(under(row(host))).toBe(TIER);
    expect(row(host).textContent).not.toContain(PLAN);
    expect(row(host).textContent).not.toContain("No key");
    const meter = row(host).querySelector(".acct-row-usage .usage-meters");
    expect(meter).not.toBeNull();
    expect(meter?.textContent).toContain("34%");
    row(host).click();
    expect(host.querySelector(".acct-main h2")?.textContent).toBe("Work");
    expect(actions(host)).toEqual(["Replace…", "Remove…"]);
    expect(main(host)).toContain(`Plan: ${TIER}`);
    expect(main(host)).not.toContain("No key");
    const panel = host.querySelector(".acct-usage")!;
    expect(panel.querySelector("h3")?.textContent).toBe("Plan usage");
    expect(panel.textContent).toContain("One quota is shared by every tool and computer that uses this plan.");
    expect(panel.textContent).not.toContain("Shared by sessions using this account.");
  });

  it("titles a saved key without a name with the plan's name, the tier on the next line all the same", () => {
    const host = show([saved("c", { label: "" })]);
    expect(title(row(host))).toBe(PLAN);
    expect(under(row(host))).toBe(TIER);
  });

  it("titles a saved key whose plan tier is not known with the person's name alone, and still names the plan in the details", () => {
    const host = show([saved("n", { usage: planUsage({ identity: identity("") }) })]);
    expect(title(row(host))).toBe("Work");
    expect(host.querySelector(".acct-sub-tier")).toBeNull();
    // The line under the title is the machine's.
    expect(under(row(host))).toBe("arch");
    row(host).click();
    expect(main(host)).toContain(`Plan: ${PLAN}`);
  });

  it("keeps the subscriptions in a list of their own, named after their caption, under the accounts' list", () => {
    const host = show([saved("p")], account);
    expect(listName(host.querySelector(".acct-row:not(.acct-sub-row)"))).toBe("Agent accounts");
    expect(listName(row(host))).toBe("Subscriptions");
    expect(host.querySelector(".acct-sub-head")?.closest('[role="list"]')).toBeNull();
  });

  it("keyboard navigation steps from an account to the saved subscription", () => {
    const host = show([subscription("keyboard-keyless"), saved("keyboard-saved")], account);
    const agent = host.querySelector<HTMLButtonElement>(".acct-row:not(.acct-sub-row)")!;
    agent.focus();
    agent.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true, cancelable: true }));
    const focused = document.activeElement;
    expect(focused instanceof HTMLElement && picked(focused) && title(focused)).toBe("Work");
  });

  it("follows the machine filter, and hides while the search box has text", () => {
    const host = show([saved("d"), subscription("mac", { machine: "mac" })]);
    accounts.setAccountMachine("d");
    expect(host.querySelectorAll(".acct-sub-row")).toHaveLength(1);
    accounts.setAccountMachine("elsewhere");
    expect(host.querySelector(".acct-sub-row")).toBeNull();
    expect(host.querySelector(".acct-sub-head")).toBeNull();
    accounts.setAccountMachine("*");
    const search = host.querySelector<HTMLInputElement>(".acct-toolbar .catalog-search input")!;
    search.value = "work";
    search.dispatchEvent(new Event("input", { bubbles: true }));
    expect(host.querySelector(".acct-sub-row")).toBeNull();
    expect(host.querySelector(".acct-sub-head")).toBeNull();
    search.value = "";
    search.dispatchEvent(new Event("input", { bubbles: true }));
    expect(host.querySelector(".acct-sub-row")).not.toBeNull();
  });

  it("shows the picked subscription in place of the account detail until an account is picked", () => {
    const host = show([saved("e")], account);
    const accountRow = host.querySelector<HTMLButtonElement>(".acct-row:not(.acct-sub-row)")!;
    expect(accountDetail(host)?.querySelector("h2")?.textContent).toBe("DeepSeek API");
    row(host).click();
    expect(accountDetail(host)).toBeNull();
    expect(subscriptionDetail(host)?.querySelector("h2")?.textContent).toBe("Work");
    expect(picked(accountRow)).toBe(false);
    accountRow.click();
    expect(subscriptionDetail(host)).toBeNull();
    expect(accountDetail(host)?.querySelector("h2")?.textContent).toBe("DeepSeek API");
    expect(picked(row(host))).toBe(false);
  });

  it("an account asked for from the Overview replaces the picked subscription", () => {
    const host = show([saved("j")], account);
    row(host).click();
    expect(subscriptionDetail(host)).not.toBeNull();
    accounts.setRequestedProfile(member.key);
    expect(subscriptionDetail(host)).toBeNull();
    expect(picked(row(host))).toBe(false);
    expect(main(host)).toContain("DeepSeek API");
  });

  it("keeps focused rows through loading and reveals a selection only on navigation", async () => {
    const plan = saved("reading");
    const initial = { ...emptyAccounts(), snapshot: true, accounts: [account], subscriptions: [plan] };
    const [page, publish] = createSignal(initial);
    vi.spyOn(accounts, "accountsPage").mockImplementation(page);
    const host = document.createElement("div"); document.body.append(host);
    dispose = render(() => createComponent(AccountsScreen, {}), host);
    const card = host.querySelector<HTMLButtonElement>(".acct-row")!;
    const original = row(host);
    card.click();
    original.focus();
    await Promise.resolve();
    const scroll = vi.spyOn(HTMLElement.prototype, "scrollIntoView");
    publish({ ...initial, busy: true, pending: 2 });
    const otherMember = { ...member, key: "remote-profile" };
    const other = { ...account, key: "another", label: "Another", members: [otherMember] };
    const resolved = { ...account, key: "known", label: "Resolved", members: [{ ...member, key: "new" }, member] };
    publish({ ...initial, accounts: [other, resolved], subscriptions: [saved("earlier"), plan] });
    await Promise.resolve();
    expect(scroll).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(original);
    expect(host.querySelectorAll(".acct-sub-row")[1]).toBe(original);
    expect(host.querySelector(".acct-row.on")).toBe(card);
    expect(card.querySelector("b")?.textContent).toBe("Resolved");
    accounts.setRequestedProfile(otherMember.key);
    await Promise.resolve();
    expect(scroll.mock.instances.at(-1)).toBe(host.querySelector(".acct-row.on"));
    expect(main(host)).toContain("Another");
  });

  it("opens the key dialog of the picked computer for Replace and Remove", () => {
    const open = stubOpen();
    const host = show([saved("f")]);
    row(host).click();
    const [replace, remove] = host.querySelectorAll<HTMLButtonElement>(".acct-sub-actions button");
    replace!.click();
    remove!.click();
    expect(open.mock.calls).toEqual([["f\u001fzai", "replace", replace], ["f\u001fzai", "remove", remove]]);
  });

  it.each([false, true])("add key opens the dialog for a machine without one (second keyless machine: %s)", async multiple => {
    const missing = subscription("mac", { machine: "mac" });
    const plans = [saved("arch"), missing, ...(multiple ? [subscription("other")] : [])];
    vi.mocked(usageKeyOpen).mockResolvedValueOnce({
      handle: "add-mac", action: "add", id: "zai", name: PLAN, label: "", machine: "mac",
    });
    const host = show(plans);
    const add = addKey(host);
    add?.click();
    await vi.dynamicImportSettled();
    expect.soft(vi.mocked(usageKeyOpen).mock.lastCall).toEqual([missing.key, "add"]);
    expect(host.querySelector("dialog.dlg h2")?.textContent).toBe("Add subscription key");
    expect(host.querySelector("dialog.dlg .dlg-body")?.textContent).toContain(PLAN + " on mac");
  });

  it("no add button while every machine has a key", () => {
    const initial = { ...emptyAccounts(), snapshot: true, subscriptions: [saved("arch"), subscription("mac")] };
    const [page, publish] = createSignal(initial);
    const host = showPage(page);
    expect.soft(addKey(host)).not.toBeNull();
    publish({ ...initial, subscriptions: [saved("arch"), saved("mac")] });
    expect(addKey(host)).toBeNull();
  });

  it("add key is disabled while its machine is offline", () => {
    const open = stubOpen();
    const host = show([subscription("mac", { machine: "mac", online: false })]);
    const add = addKey(host);
    expect.soft(add?.disabled).toBe(true);
    expect.soft(add?.title).toBe("mac is offline.");
    add?.click();
    expect(open).not.toHaveBeenCalled();
  });

  it("add key prefers a machine that is online", async () => {
    const mac = subscription("mac", { machine: "mac", online: false });
    const arch = subscription("arch");
    vi.mocked(usageKeyOpen).mockResolvedValueOnce({
      handle: "add-arch", action: "add", id: "zai", name: PLAN, label: "", machine: arch.machine,
    });
    const host = show([mac, arch]);
    const add = addKey(host);
    expect.soft(add?.disabled).toBe(false);
    add?.click();
    await vi.dynamicImportSettled();
    expect.soft(usageKeyOpen).toHaveBeenCalledExactlyOnceWith(arch.key, "add");
    expect(host.querySelector("dialog.dlg h2")?.textContent).toBe("Add subscription key");
    expect(host.querySelector("dialog.dlg .dlg-body")?.textContent).toContain(PLAN + " on arch");
  });

  it("add key stays disabled while every machine without a key is offline", () => {
    const mac = subscription("mac", { machine: "mac", online: false });
    const arch = subscription("arch", { online: false });
    const host = show([mac, arch, saved("online")]);
    expect.soft(addKey(host)?.disabled).toBe(true);
    expect(addKey(host)?.title).toBe("mac is offline.");
  });

  it.each(["account", "usage key"])("the header disables Add key during a busy %s edit", edit => {
    vi.spyOn(edit === "account" ? accountSetup : accountUsageKeys, "busy").mockReturnValue(true);
    const host = show([subscription("busy-edit")]);
    expect(addKey(host)?.disabled).toBe(true);
  });

  it("the header's Add key closes account setup and clears management notices", () => {
    const close = vi.spyOn(accountSetup, "close");
    const clear = vi.spyOn(accountSetup, "clearNotice");
    const open = stubOpen();
    const plan = subscription("close-setup");
    const host = show([plan]);
    const add = addKey(host);
    add?.click();
    expect.soft(close).toHaveBeenCalledOnce();
    expect.soft(clear).toHaveBeenCalledOnce();
    expect(open).toHaveBeenCalledExactlyOnceWith(plan.key, "add", add);
  });

  it("says that an offline computer is offline beside its key actions, and keeps them disabled", () => {
    const open = stubOpen();
    const host = show([offline("h")]);
    row(host).click();
    expect(main(host)).toContain("arch is offline.");
    const buttons = [...host.querySelectorAll<HTMLButtonElement>(".acct-sub-actions button")];
    expect(buttons.map((button) => button.textContent)).toEqual(["Replace…", "Remove…"]);
    expect(buttons.every((button) => button.disabled)).toBe(true);
    buttons.forEach((button) => button.click());
    expect(open).not.toHaveBeenCalled();
  });

  it("shows the plan's panel busy line, and no other, while a subscription's limits are read again", () => {
    const host = show([saved("o", { usage: planUsage({ refreshing: true }) })]);
    row(host).click();
    const lines = [...host.querySelectorAll(".acct-main .set-status")];
    expect(lines).toHaveLength(1);
    expect(lines[0].classList.contains("k-busy")).toBe(true);
    expect(lines[0].textContent).toBe("Updating… Previous values remain visible.");
  });

  it("the header's Add account closes the usage-key dialog and clears its notice", () => {
    const close = vi.spyOn(accountUsageKeys, "close");
    const clear = vi.spyOn(accountUsageKeys, "clearNotice");
    const setup = vi.spyOn(accountSetup, "open").mockResolvedValue(undefined);
    const host = show([subscription("m")]);
    const add = host.querySelector<HTMLButtonElement>(".acct-header-add")!;
    add.click();
    expect(close).toHaveBeenCalled();
    expect(clear).toHaveBeenCalled();
    expect(setup).toHaveBeenCalledExactlyOnceWith("add", add, "", "", "*");
  });

  it("shows the store's success notice once, below the toolbar", () => {
    vi.spyOn(accountUsageKeys, "notice").mockReturnValue(savedNotice("arch"));
    const host = show([saved("k")]);
    row(host).click();
    expect.soft(paneNotice(host)?.textContent).toBe("Subscription key saved on arch.");
    expect.soft(main(host)).not.toContain("Subscription key saved on arch.");
    expect(host.textContent?.match(/Subscription key saved on arch\./g)).toHaveLength(1);
  });

  it("mounts the key dialog for the store's prompt, whose confirmation reaches the store with the handle", async () => {
    const confirm = vi.spyOn(accountUsageKeys, "confirm").mockResolvedValue(undefined);
    vi.spyOn(accountUsageKeys, "prompt").mockReturnValue({ handle: "key-1", action: "add", id: "zai", name: PLAN, label: "", machine: "arch", subscription: "i\u001fzai",
      origin: document.createElement("button") });
    const host = show([saved("i")]);
    await vi.dynamicImportSettled();
    expect(host.querySelector("dialog.dlg h2")?.textContent).toBe("Add subscription key");
    expect(host.querySelector("dialog.dlg .dlg-body")?.textContent).toContain(PLAN + " on arch");
    type(host.querySelector<HTMLInputElement>("#ak-name")!, "Work");
    type(host.querySelector<HTMLInputElement>("#ak-key")!, "fixture-secret");
    submit(host);
    expect(confirm).toHaveBeenCalledExactlyOnceWith({ label: "Work", api_key: "fixture-secret" }, "key-1");
  });

  const first = saved("arch", { key: "arch\u001fzai\u001flegacy", key_id: "legacy", key_count: 2, opencode: true });
  const second = saved("arch", { key: "arch\u001fzai\u001f123456789abc", key_id: "123456789abc", key_count: 2,
    label: "", key_hint: "1234", opencode: false });

  it("switches plan and computer in place, wiping the old key and admitting only the new account list", async () => {
    const other = subscription("mac", { key: "mac\u001fexample", machine: "mac", name: "Example Pro", id: "example" });
    vi.mocked(usageKeyOpen).mockResolvedValueOnce({
      handle: "initial", action: "add", id: "zai", name: PLAN, label: "", machine: "arch",
      accounts: [{ id: "work", label: "Work", saved: false }],
    }).mockResolvedValueOnce({
      handle: "next", action: "add", id: "example", name: "Example Pro", label: "", machine: "mac",
      accounts: [{ id: "study", label: "Study", saved: false }],
    });
    vi.mocked(usageKeyApply).mockResolvedValueOnce({ notices: [] });
    const host = show([first, second, { ...offline("offline"), key_count: 2 }, other, saved("full", {key_count: 16})]);
    addKey(host)!.click();
    await vi.waitFor(() => expect(host.querySelector("#ak-plan")).not.toBeNull());
    const dialog = host.querySelector("dialog.dlg")!;
    const password = host.querySelector<HTMLInputElement>("#ak-key")!;
    type(password, "fixture-secret");
    type(host.querySelector<HTMLInputElement>("#ak-name")!, "Local");
    const plans = host.querySelector<HTMLButtonElement>("#ak-plan")!;
    plans.click();
    expect([...dialog.querySelectorAll('[role="option"]')].map(o => o.textContent)).toEqual([PLAN + " on arch", "Example Pro on mac"]);
    chooseDropdown(plans, other.key);
    expect(password.value).toBe("");
    expect(plans.disabled).toBe(true);
    submit(host);
    expect(usageKeyApply).not.toHaveBeenCalled();
    await vi.waitFor(() => expect(plans.disabled).toBe(false));
    expect(host.querySelector("dialog.dlg")).toBe(dialog);
    expect(document.activeElement).toBe(plans);
    expect(plans.textContent).toBe("Example Pro on mac");
    expect(host.querySelector<HTMLInputElement>("#ak-name")!.value).toBe("");
    expect(usageKeyClose).toHaveBeenCalledWith("initial");
    expect(usageKeyOpen).toHaveBeenLastCalledWith(other.key, "add");
    const source = host.querySelector<HTMLButtonElement>("#ak-source")!;
    source.click();
    expect(dialog.querySelector('[data-value="work"]')).toBeNull();
    chooseDropdown(source, "study");
    submit(host);
    expect(usageKeyApply).toHaveBeenCalledExactlyOnceWith("next", { account: "study", label: "Study" });
    await vi.waitFor(() => expect(host.querySelector("dialog.dlg")).toBeNull());
  });

  it("uses the chosen row for OpenCode once without a dialog", async () => {
    vi.mocked(usageKeyOpen).mockResolvedValueOnce({
      handle: "choose", action: "use", id: "zai", name: PLAN, label: "", machine: "arch",
    });
    vi.mocked(usageKeyApply).mockResolvedValueOnce({ notices: [] });
    const host = show([first, second]);
    const rows = [...host.querySelectorAll<HTMLButtonElement>(".acct-sub-row")];
    expect(rows.map(title)).toEqual(["Work", PLAN + " (1234)"]);
    rows[0]!.click();
    expect(main(host)).toContain("OpenCode sessions show these limits by default. Choose a different key in the session footer.");
    rows[1]!.click();
    const use = [...subscriptionDetail(host)!.querySelectorAll("button")].find(b => b.textContent === "Set as default for OpenCode limits")!;
    use.focus();
    use.click();
    expect(document.activeElement === rows[1]).toBe(true);
    use.click();
    await vi.waitFor(() => expect(usageKeyApply).toHaveBeenCalledExactlyOnceWith("choose", {}));
    expect(usageKeyOpen).toHaveBeenCalledExactlyOnceWith(second.key, "use");
    expect(host.querySelector("dialog")).toBeNull();
    expect(addKey(host)).not.toBeNull();
  });

  it("hides Add key at the storage limit", () => {
    expect(addKey(show([{ ...first, key_count: 16 }]))).toBeNull();
  });

  it.each(["before", "after"] as const)("imports a second key and focuses the new row (view updates %s the reply)", async when => {
    const initial = { ...emptyAccounts(), snapshot: true, subscriptions: [{ ...first, key_count: 1 }] };
    const [page, publish] = createSignal<AccountsView>(initial);
    const publishSaved = () => publish({ ...initial, subscriptions: [first, second] });
    vi.mocked(usageKeyOpen).mockResolvedValueOnce({
      handle: "import", action: "add", id: "zai", name: PLAN, label: "", machine: "arch",
      accounts: [{ id: "study", label: "Research", saved: false }],
    });
    vi.mocked(usageKeyApply).mockImplementationOnce(async () => {
      if (when === "before") publishSaved();
      return { notices: [savedNotice("arch")], subscription: second.key };
    });
    const host = showPage(page);
    row(host).click();
    addKey(host)!.click();
    await vi.waitFor(() => expect(host.querySelector("#ak-source")).not.toBeNull());
    expect(usageKeyOpen).toHaveBeenCalledExactlyOnceWith("arch\u001fzai\u001fnew", "add");
    const source = host.querySelector<HTMLButtonElement>("#ak-source")!;
    expect(document.activeElement).toBe(source);
    chooseDropdown(source, "study");
    type(host.querySelector<HTMLInputElement>("#ak-name")!, "");
    submit(host);
    await vi.waitFor(() => expect(host.querySelector("dialog.dlg")).toBeNull());
    expect(usageKeyApply).toHaveBeenCalledExactlyOnceWith("import", { account: "study", label: "" });
    if (when === "after") publishSaved();
    await Promise.resolve();
    const added = host.querySelectorAll(".acct-sub-row")[1]!;
    expect(picked(added)).toBe(true);
    expect(document.activeElement === added).toBe(true);
  });

  it.each(["before", "after"] as const)("after a key is added its row is listed and selected (view updates %s the reply)", async when => {
    const { host, publishSaved } = await applyAdd(when === "before");
    if (when === "after") publishSaved();
    await Promise.resolve();
    expect.soft(usageKeyApply).toHaveBeenCalledWith("focus-add", { label: "", api_key: "fixture-secret" });
    expect.soft([...host.querySelectorAll<HTMLElement>(".acct-sub-row")].map(title)).toEqual(["Work"]);
    expect.soft(picked(row(host))).toBe(true);
    expect.soft(subscriptionDetail(host)?.querySelector("h2")?.textContent).toBe("Work");
    expect.soft(paneNotice(host)?.textContent).toBe("Subscription key saved on arch.");
    expect(document.activeElement).toBe(row(host));
  });

  it.each(["before", "after"] as const)("after a key is removed its row leaves the list (view updates %s the reply)", async when => {
    const plan = saved("focus-remove");
    const initial = { ...emptyAccounts(), snapshot: true, subscriptions: [plan] };
    const [page, publish] = createSignal(initial);
    const publishRemoved = () => publish({ ...initial, subscriptions: [subscription(plan.host)] });
    vi.mocked(usageKeyOpen).mockResolvedValueOnce({
      handle: "focus-remove", action: "remove", id: plan.id, name: PLAN, label: plan.label, machine: plan.machine,
    });
    vi.mocked(usageKeyApply).mockImplementationOnce(async () => {
      if (when === "before") publishRemoved();
      return { notices: [{ source: removedNotice, args: [{ kind: "verbatim", value: plan.machine }] }] };
    });
    const host = showPage(page);
    row(host).click();
    host.querySelector<HTMLButtonElement>(".acct-sub-actions button.danger")!.click();
    await vi.dynamicImportSettled();
    host.querySelector<HTMLButtonElement>("dialog .solid-danger")!.click();
    await vi.waitFor(() => expect(host.querySelector("dialog.dlg")).toBeNull());
    if (when === "after") publishRemoved();
    await Promise.resolve();
    expect.soft(host.querySelector(".acct-sub-row")).toBeNull();
    expect.soft(subscriptionDetail(host)).toBeNull();
    expect.soft(paneNotice(host)?.textContent).toBe("Subscription key removed from arch.");
    expect.soft(addKey(host)).not.toBeNull();
    expect(document.activeElement).toBe(addKey(host));
  });

  it("a focus the person moved is kept when the view arrives late", async () => {
    const { host, publishSaved } = await applyAdd(false);
    const search = host.querySelector<HTMLInputElement>(".acct-toolbar .catalog-search input")!;
    search.focus();
    publishSaved();
    await Promise.resolve();
    expect(document.activeElement).toBe(search);
  });
});
