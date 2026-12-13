// @vitest-environment happy-dom
import { afterEach, expect, it, vi } from "vitest";
import { render } from "solid-js/web";
import { createComponent } from "solid-js";
import { emptyUsage, type Account, type Profile } from "../../types";
import { MARK_STYLE } from "../../store/accountMarks";
import AccountMarkDialog from "./AccountMarkDialog";

const api = vi.hoisted(() => ({ save: vi.fn(), setting: vi.fn(), language: "en" }));
vi.mock("../../store/accountMarks", async original => ({ ...await original<object>(), saveAccountAppearance: api.save }));
vi.mock("../../store/settings", async original => ({ ...await original<object>(), setSetting: api.setting, settings: {} }));
vi.mock("../../i18n", async original => ({ ...await original<object>(), uiLanguage: () => api.language }));
let dispose: () => void;
afterEach(() => { dispose(); document.body.replaceChildren(); vi.resetAllMocks(); });
const field = (selector: string) => document.querySelector<HTMLInputElement>(selector)!;
function input(selector: string, text: string) {
  const box = field(selector);
  box.value = text;
  box.dispatchEvent(new Event("input", { bubbles: true }));
}
const mode = (value: string) => field('.am-modes input[value="' + value + '"]').click();
function mount(savedEmoji = "") {
  const close = vi.fn();
  api.save.mockResolvedValue([]);
  api.setting.mockResolvedValue(true);
  const account: Account = { key: "test", provider: "codex", label: "Work", usage: emptyUsage("codex"),
    members: [{ host: "local", id: "work", marks_supported: true, mark_color: "#ff9234", mark_emoji: savedEmoji } as Profile],
    installed: true, machines: ["local"], permission: {source:"Auto"}, identity_lines: [], identity_note: null };
  dispose = render(() => createComponent(AccountMarkDialog, { account, close }), document.body.appendChild(document.createElement("div")));
  return { close, account };
}

it.each([["en", "rocket"], ["ru", "ракета"]])("searches the bundled %s catalog and previews choices without changing desktop preferences", async (language, query) => {
  api.language = language;
  const { close, account } = mount();
  expect(field(".am-picker")).toBeNull();
  field(".cd-swatch").click();
  mode("emoji");
  expect(field(".primary").disabled).toBe(true);
  expect(field(".cd-swatch")).toBeNull();
  input("#am-emoji", query);
  await vi.waitFor(() => expect(field(".am-option")?.textContent).toBe("🚀"), {timeout: 3000});
  field("#am-emoji").dispatchEvent(new KeyboardEvent("keydown", {key:"Enter", bubbles:true}));
  expect(field(".am-preview .acct-mark").textContent).toBe("🚀");
  field(".am-category:last-child").click();
  expect(field("#am-emoji").value).toBe("");
  const first = field(".am-option");
  first.focus();
  first.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowRight", bubbles: true }));
  expect(document.activeElement).toBe(first.nextElementSibling);
  expect(api.save).not.toHaveBeenCalled();
  expect(field(".am-preview .acct-mark").classList.contains("emoji")).toBe(true);
  field(".dlg-foot .primary").click();
  await vi.waitFor(() => expect(close).toHaveBeenCalledOnce());
  expect(api.save).toHaveBeenCalledExactlyOnceWith(account, "#ff9234", "🚀", false, expect.anything());
  expect(api.setting).not.toHaveBeenCalled();
});
it("stages reset, validates custom colors and only enables emoji for all cards after a successful save", async () => {
  const { close } = mount("🦊");
  field(".dlg-foot .ghost").click();
  expect(field(".am-preview .acct-mark").textContent).toBe("W");
  expect(field("#am-hex").value).toBe("");
  expect(api.save).not.toHaveBeenCalled();
  input("#am-hex", "#123");
  expect(field(".primary").disabled).toBe(true);
  mode("emoji");
  input("#am-emoji", "🧑🏽‍💻");
  field(".am-option").click();
  field(".am-style input").click();
  api.save.mockResolvedValueOnce(["Offline"]);
  field(".primary").click();
  await vi.waitFor(() => expect(field(".am-error")?.textContent).toBe("Offline"));
  expect(close).not.toHaveBeenCalled();
  expect(api.setting).not.toHaveBeenCalled();
  field(".primary").click();
  await vi.waitFor(() => expect(close).toHaveBeenCalledOnce());
  expect(api.setting).toHaveBeenCalledExactlyOnceWith(MARK_STYLE, "emoji");
});

it("opens a saved emoji without a palette and applies a circle only after an explicit choice", async () => {
  const { close, account } = mount("🦊");
  expect(field(".am-preview .emoji").textContent).toBe("🦊");
  expect(field(".am-palette")).toBeNull();
  mode("circle");
  expect(field(".am-picker")).toBeNull();
  expect(field(".am-preview .acct-mark").textContent).toBe("W");
  field(".cd-swatch").click();
  mode("emoji");
  expect(field(".am-preview .emoji").textContent).toBe("🦊");
  mode("circle");
  expect(field("#am-hex").value).toBe("#ffcf33");
  expect(api.save).not.toHaveBeenCalled();
  field(".primary").click();
  await vi.waitFor(() => expect(close).toHaveBeenCalledOnce());
  expect(api.save).toHaveBeenCalledExactlyOnceWith(account, "#ffcf33", null, false, expect.anything());
  expect(api.setting).not.toHaveBeenCalled();
});
