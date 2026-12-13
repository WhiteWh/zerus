// @vitest-environment happy-dom
import { afterEach, expect, it, vi } from "vitest";
import { createComponent, createSignal } from "solid-js";
import { render } from "solid-js/web";
import { accountEditApply, accountEditOpen } from "../../bridge";
import * as accounts from "../../store/accounts";
import { accountManagement } from "../../store/accountManagement";
import * as notices from "../../store/notices";
import { emptyAccounts, emptyUsage, type Account, type Profile } from "../../types";
import { AccountsScreen } from "./Accounts";

vi.mock("../../bridge", async original => ({
  ...await original<object>(), accountEditOpen: vi.fn(), accountEditApply: vi.fn(), accountEditClose: vi.fn(async () => {}),
}));
let dispose: () => void;
afterEach(() => {
  dispose();
  accountManagement.close();
  accountManagement.clearNotice();
  document.body.replaceChildren();
  vi.restoreAllMocks();
  vi.clearAllMocks();
});
function profile(id: string, host: string, primary = false): Profile {
  return {
    key: host + "\u001f" + id, host, machine: host, id, label: "Work", provider: "codex", native: false,
    installed: true, is_default: primary, home: "", auth_revision: "", online: true, state: "ready",
    detail: { source: "Ready" }, signed_in: true, permission: "auto", permission_label: { source: "Auto" },
    permission_hint: { source: "" }, model_supported: false, model_text: { source: "" }, usage: emptyUsage("codex"), opencode: null,
  };
}
const a = profile("codex-primary", "Desk", true), b = profile("codex-second", "Desk");
function makeAccount(members: Profile[]): Account {
  return { key: "work", label: "Work", provider: "codex", installed: true, machines: ["Desk"], members,
    usage: emptyUsage("codex"), permission: {source:"Auto"}, identity_lines: [], identity_note: null };
}
function mount() {
  const [view, update] = createSignal({ ...emptyAccounts(), snapshot: true, accounts: [makeAccount([a, b])] });
  vi.spyOn(accounts, "accountsPage").mockImplementation(view);
  dispose = render(() => createComponent(AccountsScreen, {}), document.body.appendChild(document.createElement("div")));
  return (list: Account[]) => update({ ...view(), accounts: list });
}

it("binds removal to the clicked profile, requires confirmation, then keeps success out of account details", async () => {
  const toast = vi.spyOn(notices, "toast").mockReturnValue(1);
  vi.mocked(accountEditOpen).mockResolvedValue({ handle: "remove-second", kind: "remove", machine: "Desk", label: "Work", provider: "codex" });
  vi.mocked(accountEditApply).mockResolvedValue({ notices: [{source:"Removed fixture"}], errors: [] });
  const update = mount();
  const buttons = document.querySelectorAll<HTMLButtonElement>(".acct-remove");
  expect(buttons).toHaveLength(2);
  expect(buttons[1].getAttribute("aria-label")).toContain("Desk second");
  buttons[1].click();
  await vi.waitFor(() => expect(document.querySelector(".acct-confirm-name")?.textContent).toContain("Desk second"));
  expect(accountEditOpen).toHaveBeenCalledExactlyOnceWith("work", b.key, "remove");
  expect(accountEditApply).not.toHaveBeenCalled();
  expect(document.activeElement?.textContent).toBe("Cancel");
  document.querySelector<HTMLButtonElement>(".solid-danger")!.click();
  update([makeAccount([a])]);
  await vi.waitFor(() => expect(toast).toHaveBeenCalledWith("Agent accounts", "Removed fixture"));
  expect(accountEditApply).toHaveBeenCalledOnce();
  expect(document.querySelector(".acct-detail")?.textContent).not.toContain("Removed fixture");
  expect(document.querySelectorAll(".acct-remove")).toHaveLength(1);
  expect(accountManagement.notice()).toBe("");
});

it("has one default action per eligible profile and no detached removal button", () => {
  const update = mount();
  const eligible = document.querySelectorAll<HTMLButtonElement>(".acct-mrow-default button");
  expect(eligible).toHaveLength(1);
  expect([...document.querySelectorAll(".acct-detail button")].filter(button => button.textContent === "Make default")).toEqual([eligible[0]]);
  expect([...document.querySelectorAll(".acct-remove")].every(button => !!button.closest(".acct-mrow"))).toBe(true);
  update([makeAccount([a, {...b, online:false, state:"offline"}])]);
  expect(eligible[0].isConnected).toBe(true);
  expect(eligible[0].disabled).toBe(true);
  expect(document.querySelectorAll<HTMLButtonElement>(".acct-remove")[1].disabled).toBe(true);
  update([]);
  expect(document.querySelector(".acct-empty .primary")?.textContent).toContain("Add account");
});
