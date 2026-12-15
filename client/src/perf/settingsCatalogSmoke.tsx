// The real Settings catalog in replay mode. No native bridge, settings writes or account data.
import { render } from "solid-js/web";
import { applySkin, skin } from "../skin/runtime";
import { installUiLanguage, uiLanguage } from "../i18n";
import { setSetting, settingsReady } from "../store/settings";
import { setSessionsWidth } from "../store/ui";
import { SettingsScreen } from "../ui/screens/Settings";
import { available, openSettings, section } from "../ui/screens/settings/sections";
import "../ui/styles/base.css";
import "../ui/styles/app.css";
import "../ui/styles/sessions.css";
import "../ui/styles/detail.css";
import "../ui/styles/client.css";
import "../ui/styles/goto.css";
import "../ui/styles/screens.css";
import "../ui/styles/machines.css";
import "../ui/styles/motion.css";
import "../ui/styles/settings.css";

const params = new URLSearchParams(location.search);
const frame = () => new Promise<void>(resolve => requestAnimationFrame(() => resolve()));
const find = (selector: string) => document.querySelector<HTMLElement>(selector)!;
const report = (result: unknown) =>
  (window as unknown as { webkit?: { messageHandlers: { result: { postMessage(text: string): void } } } })
    .webkit?.messageHandlers.result.postMessage(JSON.stringify(result));

async function run() {
  const failures: string[] = [];
  const check = (ok: boolean, what: string) => { if (!ok) failures.push(what); };
  await settingsReady;
  if (params.has("ru")) {
    await setSetting("workspace/language", "ru", { persist: false });
    installUiLanguage();
    const until = performance.now() + 3000;
    while (uiLanguage() !== "ru" && performance.now() < until) await frame();
    check(uiLanguage() === "ru", "Russian catalog unavailable");
  }
  applySkin(skin());
  const root = find("#root");
  setSessionsWidth(270);
  render(() => <SettingsScreen />, root);
  await document.fonts.ready;
  await frame();
  const search = () => find(".set-sidebar input[type=search]") as HTMLInputElement;
  const type = (value: string) => {
    search().focus();
    search().value = value;
    search().dispatchEvent(new Event("input", { bubbles: true }));
  };
  if (params.has("preview")) {
    if (params.has("q")) type(params.get("q")!);
    return;
  }
  const key = (el: Element, key: string) => el.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true }));
  const panel = find("#set-content");
  const nav = find(".set-nav");
  const tab = (id: string) => find("#set-nav-" + id);
  tab("appearance").focus();
  key(tab("appearance"), "End");
  check(document.activeElement === tab("about") && section() === "appearance", "Navigation activated a page");
  const form = panel.firstElementChild!.firstElementChild;
  type("zz-no-match");
  check(!!find(".catalog-empty") && form?.isConnected === true, "Filtering unmounted the page");
  key(search(), "Escape");
  type(params.has("ru") ? "микрофон" : "microphone");
  key(search(), "ArrowDown");
  check(document.activeElement === find(".set-result") && section() === "appearance", "ArrowDown opened the result");
  type(params.has("ru") ? "анимация" : "reduce motion");
  key(search(), "Enter");
  await frame();
  const found = find('[data-setting="motion"]');
  check(found?.hasAttribute("data-found") && found.getBoundingClientRect().top < panel.getBoundingClientRect().bottom
    && document.activeElement === tab("appearance"), "Search did not reveal Motion");
  type("Qwen");
  openSettings("about");
  await frame();
  check(!search().value && tab("about")?.getAttribute("aria-selected") === "true", "Direct navigation kept stale search");
  tab("keyboard").click();
  const commands = find(".kb-tools input") as HTMLInputElement;
  commands.focus();
  commands.value = "Open Settings";
  commands.dispatchEvent(new Event("input", { bubbles: true }));
  key(commands, "Enter");
  check(document.activeElement === find(".kb-row") && document.querySelectorAll(".kb-row").length === 1,
    "Command search did not focus the matching row");
  for (const width of [1000, 860, 680, 620, 480, 360]) {
    root.style.width = width + "px";
    await frame();
    for (const entry of available()) {
      tab(entry.id).click();
      await frame();
      const bounds = tab(entry.id).getBoundingClientRect(), viewport = nav.getBoundingClientRect();
      check(bounds.top >= viewport.top - 1 && bounds.bottom <= viewport.bottom + 1, entry.id + " selected tab outside nav at " + width);
      check(panel.querySelector(".set-head h2, .ms-settings > .row h2")?.textContent === tab(entry.id).querySelector("span")?.textContent,
        entry.id + " heading");
      const edge = panel.getBoundingClientRect().right;
      const outside = [...panel.querySelectorAll<HTMLElement>("button, input, .set-row-control, .ms-form")]
        .filter(el => {
          if (el.closest(".set-table-wrap, dialog")) return false;
          if (el.getBoundingClientRect().right > edge + 1) return true;
          if (!el.matches(".set-actions > .btn")) return false;
          return el.getBoundingClientRect().right > el.parentElement!.getBoundingClientRect().right + 1
            || el.scrollWidth > el.clientWidth + 1 || el.scrollHeight > el.clientHeight + 1;
        });
      check(panel.scrollWidth <= panel.clientWidth + 1 && nav.scrollWidth <= nav.clientWidth + 1 && !outside.length,
        entry.id + " overflow at " + width + " " + outside.slice(0, 3).map(el => el.className + el.textContent?.slice(0, 16)).join(", "));
      for (const t of entry.topics) if (t.anchor) check(!!panel.querySelector('[data-setting="' + t.anchor + '"]'), entry.id + " missing " + t.anchor);
    }
  }
  report({ failures, language: uiLanguage(), sections: available().length });
}
void run().catch(error => report({ failures: [String(error)] }));
