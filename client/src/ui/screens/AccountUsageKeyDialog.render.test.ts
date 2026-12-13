// @vitest-environment happy-dom
import { afterEach, expect, it, vi } from "vitest";
import { render } from "solid-js/web";
import { createComponent } from "solid-js";
import type { UsageAccount, UsageKeyAction } from "../../bridge";
import AccountUsageKeyDialog from "./AccountUsageKeyDialog";

const fixture = vi.hoisted(() => ({ language: "en" as "en" | "ru" }));
vi.mock("../../i18n", async (original) => {
  const i18n = await original<typeof import("../../i18n")>();
  const ru = (await import("../../i18n.ru.json")).default;
  return { ...i18n, tr: (source: string, ...args: (string | number)[]) =>
    i18n.translateWithCatalog(ru, fixture.language, source, ...args) };
});

afterEach(() => { document.body.replaceChildren(); fixture.language = "en"; });

/** The dialog's prose in the test's language: [English, Russian]. */
const BODY = [
  "Zerus saves the key on the selected computer to check limits. Agents never receive it.",
  "Zerus хранит ключ на выбранном компьютере для проверки лимитов и не передаёт его агентам.",
];
const CONSEQUENCES = [
  "Sessions using this saved key will stop showing plan limits. Other tools keep their own keys.",
  "В сессиях, которые используют этот ключ, перестанут отображаться лимиты. Ключи в других приложениях останутся без изменений.",
];

/** Mounts the dialog the Accounts screen mounts for a prompt of the arch computer. */
function open(action: UsageKeyAction, label = "", busy = false, applied = () => false, accounts?: UsageAccount[]) {
  const origin = document.body.appendChild(document.createElement("button"));
  const host = document.body.appendChild(document.createElement("div"));
  const close = vi.fn(), confirm = vi.fn();
  const dispose = render(() => createComponent(AccountUsageKeyDialog, {
    prompt: { accounts, handle: "key-1", action, id: "zai", name: "Z.ai GLM Coding Plan", label, machine: "arch", subscription: "arch\u001fzai", origin },
    busy, applied, close, confirm,
  }), host);
  return { host, origin, close, confirm, dispose };
}
const type = (input: HTMLInputElement, value: string) => { input.value = value; input.dispatchEvent(new Event("input", { bubbles: true })); };
const submit = (host: HTMLElement) => host.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
/** Lets the queued first focus land. */
const settled = () => Promise.resolve();

it.each(["en", "ru"] as const)("the key form names the plan and the computer, and submits the name and the key with its handle in %s", async language => {
  fixture.language = language;
  const text = (en: string, ru: string) => language === "ru" ? ru : en;
  const d = open("add");
  try {
    await settled();
    expect(d.host.querySelector("h2")?.textContent).toBe(text("Add subscription key", "Добавить ключ подписки"));
    expect(d.host.querySelector(".acct-key-plan")?.textContent).toBe(text("Z.ai GLM Coding Plan on arch", "Z.ai GLM Coding Plan на arch"));
    expect(d.host.querySelector("#ak-plan")).toBeNull();
    expect(d.host.querySelector(".dlg-body")?.textContent).toContain(BODY[language === "ru" ? 1 : 0]);
    const name = d.host.querySelector<HTMLInputElement>("#ak-name")!;
    const key = d.host.querySelector<HTMLInputElement>("#ak-key")!;
    expect(d.host.querySelector('label[for="ak-name"]')?.textContent).toBe(text("Name (optional)", "Имя (необязательно)"));
    expect(d.host.querySelector('label[for="ak-key"]')?.textContent).toBe(text("API key", "API-ключ"));
    expect(key.type).toBe("password");
    // The key is the one value the form needs, so it takes the first focus.
    expect(document.activeElement).toBe(key);
    const save = d.host.querySelector<HTMLButtonElement>(".dlg-foot .primary")!;
    expect(save.textContent).toBe(text("Save on arch", "Сохранить на arch"));
    expect(save.disabled).toBe(true);
    type(name, "Work");
    submit(d.host);
    expect(d.confirm).not.toHaveBeenCalled();
    type(key, "fixture-secret");
    expect(save.disabled).toBe(false);
    submit(d.host);
    expect(d.confirm).toHaveBeenCalledExactlyOnceWith({ label: "Work", api_key: "fixture-secret" }, "key-1");
    // The typed key leaves the form with the submission, the field it was typed into included.
    expect(key.value).toBe("");
  } finally { d.dispose(); }
});

it.each(["Cancel", "Escape", "the Close button"] as const)("a typed key is wiped with the dialog when it is closed by %s", how => {
  const d = open("add");
  try {
    const key = d.host.querySelector<HTMLInputElement>("#ak-key")!;
    type(key, "fixture-secret");
    expect(key.value).toBe("fixture-secret");
    if (how === "Cancel") d.host.querySelector<HTMLButtonElement>(".dlg-foot .btn:not(.primary)")!.click();
    else if (how === "Escape") d.host.querySelector("dialog")!.dispatchEvent(new Event("cancel", { bubbles: true, cancelable: true }));
    else d.host.querySelector<HTMLButtonElement>(".dlg-head .icon-btn")!.click();
    expect(d.close).toHaveBeenCalledExactlyOnceWith("key-1");
    expect(d.confirm).not.toHaveBeenCalled();
    // The store drops its prompt on close, which unmounts the dialog.
    d.dispose();
    expect(key.isConnected).toBe(false);
    expect(key.value).toBe("");
  } finally { d.dispose(); }
});

it.each(["en","ru"] as const)("import wipes pasted bytes and submits only the selected account and label in %s", language => {
  fixture.language = language;
  const d = open("add", "", false, () => false, [
    { id: "existing", label: "Work", saved: true }, { id: "study", label: "Study", saved: false },
  ]);
  try {
    const source = d.host.querySelector<HTMLButtonElement>("#ak-source.dropdown-trigger")!;
    const key = d.host.querySelector<HTMLInputElement>("#ak-key")!;
    type(key, "fixture-secret");
    source.click();
    expect(d.host.querySelector(".menu-label")?.textContent).toBe(language === "ru" ? "Из аккаунта" : "From an account");
    const saved = d.host.querySelector<HTMLButtonElement>('[role="option"][data-value="existing"]')!;
    expect(saved.getAttribute("aria-disabled")).toBe("true");
    saved.click();
    expect(key.value).toBe("fixture-secret");
    const press = (key: string) => source.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true }));
    press("ArrowDown");
    press("Escape");
    expect(key.value).toBe("fixture-secret");
    expect(d.close).not.toHaveBeenCalled();
    press("Enter");
    press("ArrowDown");
    press("Enter");
    expect(document.activeElement).toBe(source);
    expect(d.confirm).not.toHaveBeenCalled();
    expect(key.value).toBe("");
    expect(d.host.querySelector("#ak-key")).toBeNull();
    const name = d.host.querySelector<HTMLInputElement>("#ak-name")!;
    expect(name.value).toBe("Study");
    type(name, "Research");
    submit(d.host);
    expect(d.confirm).toHaveBeenCalledExactlyOnceWith({ account: "study", label: "Research" }, "key-1");
  } finally { d.dispose(); }
});

it("replace starts from the saved name and never shows the saved key", async () => {
  const d = open("replace", "Work");
  try {
    await settled();
    expect(d.host.querySelector<HTMLInputElement>("#ak-name")?.value).toBe("Work");
    expect(d.host.querySelector<HTMLInputElement>("#ak-key")?.value).toBe("");
  } finally { d.dispose(); }
});

it.each(["en", "ru"] as const)("the remove variant asks for confirmation, focuses Cancel and leaves the decision to Remove key in %s", async language => {
  fixture.language = language;
  const text = (en: string, ru: string) => language === "ru" ? ru : en;
  const d = open("remove", "Work");
  try {
    await settled();
    expect(d.host.querySelector("h2")?.textContent).toBe(text("Remove subscription key", "Удалить ключ подписки"));
    expect(d.host.querySelector(".acct-key-plan")?.textContent).toBe("Z.ai GLM Coding Plan (Work)");
    const body = d.host.querySelector(".dlg-body")?.textContent ?? "";
    expect(body).toContain(text("Remove the saved key from arch?", "Удалить сохранённый ключ на arch?"));
    expect(body).toContain(CONSEQUENCES[language === "ru" ? 1 : 0]);
    // Remove has no form to fill.
    expect(d.host.querySelector("input")).toBeNull();
    const cancel = d.host.querySelector<HTMLButtonElement>(".dlg-foot .primary")!;
    const remove = d.host.querySelector<HTMLButtonElement>(".dlg-foot .solid-danger")!;
    expect(cancel.textContent).toBe(text("Cancel", "Отмена"));
    expect(remove.textContent).toBe(text("Remove key", "Удалить ключ"));
    expect(document.activeElement).toBe(cancel);
    // A form submit, Escape, Cancel and Close each close the dialog; none of them removes the key.
    submit(d.host);
    d.host.querySelector("dialog")!.dispatchEvent(new Event("cancel", { bubbles: true, cancelable: true }));
    cancel.click();
    d.host.querySelector<HTMLButtonElement>(".dlg-head .icon-btn")!.click();
    expect(d.confirm).not.toHaveBeenCalled();
    expect(d.close.mock.calls).toEqual([["key-1"], ["key-1"], ["key-1"], ["key-1"]]);
    remove.click();
    expect(d.confirm).toHaveBeenCalledExactlyOnceWith({}, "key-1");
  } finally { d.dispose(); }
});

function pickedSubscription() {
  const row = document.body.appendChild(document.createElement("button"));
  row.className = "acct-sub-row";
  row.setAttribute("aria-current", "true");
  return row;
}

function addKey() {
  const button = document.body.appendChild(document.createElement("button"));
  button.setAttribute("data-usage-key-add", "");
  return button;
}

it("while busy the remove variant disables both its buttons and removes nothing", async () => {
  const d = open("remove", "", true);
  try {
    await settled();
    const remove = d.host.querySelector<HTMLButtonElement>(".dlg-foot .solid-danger")!;
    const cancel = d.host.querySelector<HTMLButtonElement>(".dlg-foot .primary")!;
    expect(remove.disabled, "Remove key is disabled").toBe(true);
    expect(cancel.disabled, "Cancel is disabled").toBe(true);
    remove.click();
    cancel.click();
    expect(d.confirm).not.toHaveBeenCalled();
    expect(d.close).not.toHaveBeenCalled();
  } finally { d.dispose(); }
});

it("returns the focus to the button the dialog opened from", async () => {
  pickedSubscription();
  const d = open("remove");
  await settled();
  d.host.querySelector<HTMLButtonElement>(".dlg-foot .primary")!.click();
  d.dispose();
  expect(document.activeElement).toBe(d.origin);
});

it("after an applied add the focus goes to the subscription's row in the list", async () => {
  const row = pickedSubscription();
  const d = open("add", "", false, () => true);
  await settled();
  d.dispose();
  expect(document.activeElement).toBe(row);
});

it("after an applied remove the focus goes to the add key button", async () => {
  const add = addKey();
  const d = open("remove", "", false, () => true);
  await settled();
  d.dispose();
  expect(document.activeElement).toBe(add);
});

it.each([true, false])("a replace returns the focus to its button (applied: %s)", async applied => {
  pickedSubscription();
  const d = open("replace", "", false, () => applied);
  await settled();
  d.dispose();
  expect(document.activeElement).toBe(d.origin);
});

it("a replace whose origin is gone returns the focus to the selected row", async () => {
  const row = pickedSubscription();
  addKey();
  const d = open("replace");
  await settled();
  d.origin.remove();
  d.dispose();
  expect(document.activeElement).toBe(row);
});

it("an add that was not applied returns the focus to its origin", async () => {
  pickedSubscription();
  const d = open("add");
  await settled();
  d.dispose();
  expect(document.activeElement).toBe(d.origin);
});
