// @vitest-environment happy-dom
import { afterEach, expect, it, vi } from "vitest";
import { render } from "solid-js/web";
import { createComponent } from "solid-js";
import type { AccountSetupHost } from "../../bridge";
import AccountSetupDialog from "./AccountSetupDialog";

const fixture = vi.hoisted(() => ({ language: "en" as "en" | "ru" }));
vi.mock("../../i18n", async (original) => {
  const i18n = await original<typeof import("../../i18n")>();
  const ru = (await import("../../i18n.ru.json")).default;
  return { ...i18n, tr: (source: string, ...args: (string | number)[]) =>
    i18n.translateWithCatalog(ru, fixture.language, source, ...args) };
});

afterEach(() => { document.body.replaceChildren(); });

it.each(["en", "ru"] as const)("omits retired Antigravity setup and keeps Codex available in %s", async language => {
  fixture.language = language;
  const machine = (key: string, label: string): AccountSetupHost => ({
    key, machine: label, label, online: true, providers: ["agy", "codex"], listed: ["native-agy"],
    saved: [], deepseek_installed: false,
  });
  const origin = document.body.appendChild(document.createElement("button"));
  const host = document.body.appendChild(document.createElement("div"));
  const confirm = vi.fn();
  const dispose = render(() => createComponent(AccountSetupDialog, {
    prompt: { handle: "test-plan", kind: "add", host: "", provider: "agy", label: "", origin, preferredHost: "",
      hosts: [machine("", "Linux fixture"), machine("mac-fixture", "Mac fixture")] },
    busy: false, close: vi.fn(), confirm,
  }), host);
  const choose = (name: string) => {
    host.querySelector<HTMLElement>("#aa-host")!.click();
    [...document.querySelectorAll<HTMLElement>('[role="option"]')].find(option => option.textContent?.includes(name))!.click();
  };
  try {
    const agents = [...host.querySelectorAll<HTMLButtonElement>(".acct-agent")];
    expect(agents).toHaveLength(1);
    expect(agents[0].textContent).toContain("Codex");
    expect(agents[0].textContent).not.toContain("Antigravity");
    expect(agents[0].getAttribute("aria-selected")).toBe("true");
    const name = host.querySelector<HTMLInputElement>("#aa-name")!;
    name.value = "Work";
    name.dispatchEvent(new Event("input", { bubbles: true }));
    choose("Mac fixture");
    host.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    // WhiteWh fork: the request also carries the (empty) Ollama fields.
    expect(confirm).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ host: "mac-fixture", provider: "codex", saved: "", label: "Work", api_key: "" }), "test-plan");
  } finally {
    dispose();
  }
});

it("separates saved profiles from new ones, preserves the name and clears a key on Back", async () => {
  fixture.language = "en";
  const machine: AccountSetupHost = { key: "desktop", machine: "Desk", label: "Desk", online: true,
    providers: ["codex", "dsh"], saved: [{ id: "codex-first", label: "Personal", provider: "codex", installed: true }],
    listed: [], deepseek_installed: true };
  const host = document.body.appendChild(document.createElement("div"));
  const confirm = vi.fn();
  const dispose = render(() => createComponent(AccountSetupDialog, {
    prompt: { handle: "plan", kind: "add", host: "", provider: "codex", label: "", origin: host, preferredHost: "*",
      hosts: [{...machine, key: "", online: false}, machine] },
    busy: false, close: vi.fn(), confirm,
  }), host);
  const input = (id: string, value: string) => {
    const field = host.querySelector<HTMLInputElement>(id)!;
    field.value = value;
    field.dispatchEvent(new Event("input", { bubbles: true }));
  };
  const click = (id: string) => host.querySelector<HTMLButtonElement>(id)!.click();
  const submit = () => host.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
  try {
    expect(host.querySelector("#aa-name")!.closest("[hidden]")).toBeTruthy();
    click(".acct-choice button:last-child");
    expect(host.querySelector("#aa-saved")!.closest("[hidden]")).toBeTruthy();
    expect(host.querySelector<HTMLButtonElement>("button.primary")!.disabled).toBe(true);
    input("#aa-name", "Work");
    click(".acct-choice button:first-child");
    expect(host.querySelector<HTMLButtonElement>("#aa-saved")!.value).toBe("codex-first");
    click(".acct-agent:last-child");
    submit();
    await Promise.resolve();
    expect(document.activeElement?.id).toBe("ak-key");
    input("#ak-key", "discard");
    click(".dlg-foot .ghost");
    expect(host.querySelector<HTMLInputElement>("#aa-name")!.value).toBe("Work");
    submit();
    expect(host.querySelector<HTMLInputElement>("#ak-key")!.value).toBe("");
    expect(confirm).not.toHaveBeenCalled();
    input("#ak-key", "fixture");
    submit();
    expect(confirm).toHaveBeenCalledExactlyOnceWith({ host: "desktop", provider: "dsh", saved: "", label: "Work", api_key: "fixture" }, "plan");
    expect(host.querySelector<HTMLInputElement>("#ak-key")!.value).toBe("");
  } finally { dispose(); }
});

function setupHost(key = ""): AccountSetupHost {
  const providers = ["codex", "claude", "kimi", "dsh", "opencode", "qwen", "agy", "hermes"];
  return {
    key, label: key || "Desk", machine: key || "Desk", online: true, providers,
    listed: ["native-opencode", "native-agy"], saved: [], deepseek_installed: true,
    agent_setup: Object.fromEntries(providers.map(p => [p, {
      installed: p !== "hermes", installable: true, enabled: !["qwen", "hermes"].includes(p),
    }])),
  };
}

function showSetup(machine: AccountSetupHost, provider: string) {
  const host = document.body.appendChild(document.createElement("div"));
  const confirm = vi.fn();
  const dispose = render(() => createComponent(AccountSetupDialog, {
    prompt: { handle: "plan", kind: "add", host: "", provider, label: "", origin: host,
      preferredHost: machine.key, hosts: [machine] },
    busy: false, close: vi.fn(), confirm,
  }), host);
  const primary = host.querySelector<HTMLButtonElement>(".dlg-foot .primary")!;
  const agents = [...host.querySelectorAll<HTMLButtonElement>(".acct-agent")];
  const submit = () => host.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
  return { host, confirm, dispose, primary, agents, submit };
}

it.each(["en", "ru"] as const)("shows every provider and keeps installation, preview and opening a native account separate in %s", language => {
  fixture.language = language;
  const { host, confirm, dispose, primary, agents, submit } = showSetup(setupHost(), "qwen");
  try {
    expect(agents).toHaveLength(8);
    expect(host.querySelectorAll(".agent-preview-tag")).toHaveLength(3);
    expect(agents[5].textContent).toContain("Qwen Code");
    expect(host.querySelector("#aa-name")!.closest("[hidden]")).toBeTruthy();
    expect(primary.disabled).toBe(false);
    expect(confirm).not.toHaveBeenCalled();
    submit();
    expect(confirm).toHaveBeenLastCalledWith({ host:"", provider:"qwen", action:"enable_preview" }, "plan");
    agents[7].click();
    expect(primary.textContent).toContain("Hermes Agent");
    submit();
    expect(confirm).toHaveBeenLastCalledWith({ host:"", provider:"hermes", action:"install" }, "plan");
    agents[6].click();
    expect(host.querySelector("#aa-name")!.closest("[hidden]")).toBeTruthy();
    submit();
    expect(confirm).toHaveBeenLastCalledWith({ host:"", provider:"agy", label:"", saved:"", api_key:"" }, "plan");
    expect(confirm).toHaveBeenCalledTimes(3);
  } finally { dispose(); }
});

it("does not enable a remote preview and restores an unlisted native profile without creating another one", () => {
  fixture.language = "en";
  const machine = setupHost("studio");
  machine.agent_setup!.hermes = { installed: true, installable: true, enabled: true };
  machine.saved.push({ id:"native-hermes", provider:"hermes", label:"Hermes", installed:true });
  const { host, confirm, dispose, primary, agents, submit } = showSetup(machine, "qwen");
  try {
    expect(primary.disabled).toBe(true);
    expect(host.querySelector(".acct-setup-note")!.textContent).toContain("Settings → Agents on studio");
    submit();
    expect(confirm).not.toHaveBeenCalled();
    agents[7].click();
    expect(host.querySelector(".acct-choice")).toBeNull();
    submit();
    expect(confirm).toHaveBeenCalledExactlyOnceWith({ host:"studio", provider:"hermes", saved:"native-hermes", label:"", api_key:"" }, "plan");
  } finally { dispose(); }
});
