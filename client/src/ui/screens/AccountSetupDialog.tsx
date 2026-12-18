import { Dropdown } from "../lib/Dropdown";
import { TextInput } from "../lib/TextField";
import { For, Show, createSignal, onMount, onCleanup } from "solid-js";
import { Icon, AgentGlyph } from "../lib/icons";
import { agentKind } from "../../store/catalog";
import { providerName } from "../lib/usage";
import type { SetupPrompt } from "../../store/accountSetup";
import type { AccountSetupValues } from "../../bridge";
import { tr, trc } from "../../i18n";

/** Approved SettingsDialogs AddAccountDialog / ApiKeyDialog; Qt saved profiles. */
export default function AccountSetupDialog(props: {
  prompt: SetupPrompt;
  busy: boolean;
  close(handle: string): void;
  confirm(values: AccountSetupValues, handle: string): void;
}) {
  const view = props.prompt;
  // Editing a key is pinned to its original computer, even if it is gone.
  const first =
    view.kind === "key"
      ? view.host
      : ((
          view.hosts.find((h) => h.key === view.preferredHost) ??
          view.hosts.find((h) => h.key === "" && h.online) ??
          view.hosts.find((h) => h.online) ??
          view.hosts[0]
        )?.key ?? "");
  const [host, setHost] = createSignal(first),
    [provider, setProvider] = createSignal(view.provider),
    [saved, setSaved] = createSignal(""),
    [name, setName] = createSignal(""),
    [api, setApi] = createSignal(view.kind === "key"),
    [key, setKey] = createSignal("");
  const machine = () => view.hosts.find((h) => h.key === host());
  const info = (p = provider()) => machine()?.agent_setup?.[p];
  const preview = (p: string) => ["qwen", "agy", "hermes"].includes(p);
  const nativeOnly = (p = provider()) => ["opencode", "agy", "hermes", "cursor"].includes(p);
  const listed = (p = provider()) => machine()?.listed.includes("native-" + p) || (p === "cursor" && machine()?.listed.includes("native-grok"));
  // An old Antigravity ACP profile cannot prove terminal support.
  const providers = () => machine()?.providers.filter((p) => p !== "agy" || !!info(p)) ?? [];
  const savedFor = (p = provider()) => machine()?.saved.filter((s) => s.provider === p) ?? [];
  const [lastSaved, setLastSaved] = createSignal("");
  const reuse = () => !!saved();
  const canAgent = (p: string) =>
    providers().includes(p) && (!nativeOnly(p) || !!info(p) || savedFor(p).length > 0 || !!listed(p));
  const missing = () => info()?.installed === false;
  const enable = () => !missing() && info()?.enabled === false;
  const setup = () => missing() || enable();
  const offerChoice = () => !setup() && savedFor().length > 0 && !nativeOnly();
  const needName = () => !setup() && !nativeOnly() && !reuse() && canAgent(provider());
  const chooseSaved = (id: string) => {
    setSaved(id);
    if (id) setLastSaved(id);
  };
  const chooseAgent = (p: string) => {
    setProvider(p);
    setLastSaved("");
    chooseSaved(savedFor(p)[0]?.id ?? "");
  };
  const chooseHost = (h: string) => {
    setHost(h);
    chooseAgent(canAgent(provider()) ? provider() : (providers().find(canAgent) ?? ""));
  };
  if (view.kind === "add") chooseHost(host());
  const tabAgent = () => providers().find((p) => p === provider() && canAgent(p)) ?? providers().find(canAgent);
  const stepAgent = (event: KeyboardEvent & { currentTarget: HTMLDivElement }) => {
    if (event.altKey || event.ctrlKey || event.metaKey) return;
    const rows = [...event.currentTarget.querySelectorAll<HTMLButtonElement>(".acct-agent:not(:disabled)")];
    const at = rows.findIndex((row) => row === event.target);
    if (at < 0) return;
    const columns = rows.length > 1 && rows[0].offsetTop === rows[1].offsetTop ? 2 : 1;
    const next = ({
      ArrowDown: at + columns, ArrowUp: at - columns,
      ArrowRight: at + 1, ArrowLeft: at - 1, Home: 0, End: rows.length - 1,
    } as Record<string, number>)[event.key];
    if (!Number.isInteger(next)) return;
    event.preventDefault();
    const row = rows[Math.max(0, Math.min(rows.length - 1, next))];
    // Moving against an edge must not reset an already chosen saved profile.
    if (row.getAttribute("aria-selected") !== "true") row.click();
    row.focus();
  };
  const hostName = () => machine()?.machine ?? "";
  const legacyInstall = () => !info() && provider() === "dsh" && !reuse() && !machine()?.deepseek_installed;
  const detail = (p: string) => {
    if (info(p)?.installed === false || (!info(p) && p === "dsh" && !machine()?.deepseek_installed))
      return tr("Not installed");
    if (info(p)?.enabled === false) return tr("Off");
    if (nativeOnly(p))
      return savedFor(p).length ? tr("Saved account") : listed(p) ? tr("Native configuration") : tr("Not installed");
    if (p === "dsh") return tr("API key");
    return savedFor(p).length ? tr("Saved or new profile") : tr("New profile");
  };
  const hint = () => {
    const agent = providerName(provider());
    if (!machine()?.online) return tr("%1 is offline.", hostName());
    if (!canAgent(provider())) return tr("No agents available on %1.", hostName());
    if (missing()) return info()?.installable
      ? tr("Finish installation on %1, then refresh Accounts.", hostName())
      : tr("Install %1 manually on %2.", agent, hostName());
    if (enable()) return host() === ""
      ? tr("Enable %1 on this computer.", agent)
      : tr("Enable %1 in Settings → Agents on %2.", agent, hostName());
    if (nativeOnly()) return tr("%1 uses its native configuration on %2.", agent, hostName());
    if (reuse()) return tr("Use the saved sign-in on %1. The account will be available for new sessions again.", hostName());
    if (legacyInstall()) return tr("Install DeepSeek on %1, then refresh Accounts to set its API key.", hostName());
    if (provider() === "dsh") return tr("Configure a DeepSeek API key on the selected machine.");
    return tr("Create a separate account profile on the selected machine, then sign in.");
  };
  const can = () => {
    if (!machine()?.online) return false;
    if (api()) return !!key().trim();
    if (!canAgent(provider())) return false;
    if (missing()) return !!info()?.installable;
    if (enable()) return host() === "" && preview(provider());
    return reuse() || (nativeOnly() ? !!listed() : !!name().trim());
  };
  let dialog!: HTMLDialogElement;
  let keyInput: HTMLInputElement | undefined;
  onMount(() => {
    dialog.showModal();
    queueMicrotask(() => {
      dialog.querySelector<HTMLElement>(api() ? "#ak-key" : "#aa-host")?.focus();
      const selected = dialog.querySelector<HTMLElement>(".acct-agent.on");
      if (selected && selected.parentElement!.scrollHeight > selected.parentElement!.clientHeight)
        selected.scrollIntoView({block:"nearest"});
    });
  });
  onCleanup(() => {
    setKey("");
    dialog.close();
    if (view.origin.isConnected) view.origin.focus();
  });
  const submit = (event: Event) => {
    event.preventDefault();
    if (!can() || props.busy) return;
    if (!api() && setup()) {
      props.confirm(
        { host: host(), provider: provider(), action: missing() ? "install" : "enable_preview" },
        view.handle,
      );
      return;
    }
    if (!api() && !reuse() && provider() === "dsh" && machine()?.deepseek_installed) {
      setApi(true);
      queueMicrotask(() => keyInput?.focus());
      return;
    }
    props.confirm(
      {
        host: host(),
        provider: provider(),
        saved: saved(),
        label: view.kind === "key" ? view.label : needName() ? name().trim() : "",
        api_key: key().trim(),
      },
      view.handle,
    );
    setKey("");
  };
  const back = () => {
    setKey("");
    setApi(false);
    queueMicrotask(() => dialog.querySelector<HTMLInputElement>("#aa-name")?.focus());
  };
  const titleId = () => (api() ? "accounts-api-key-title" : "accounts-add-title");
  const primary = () => {
    if (api()) return props.busy ? tr("Saving on %1…", hostName()) : tr("Save on %1", hostName());
    if (missing()) return tr("Install %1…", providerName(provider()));
    if (enable()) return tr("Enable preview");
    if (reuse()) return tr("Add account");
    if (nativeOnly()) return tr("View account");
    if (legacyInstall()) return tr("Install DeepSeek");
    return provider() === "dsh" ? tr("Enter API key…") : tr("Create and sign in");
  };
  return (
    <dialog
      ref={dialog}
      class="dlg acct-setup"
      classList={{ key: api() }}
      aria-labelledby={titleId()}
      onCancel={(e) => {
        e.preventDefault();
        if (!props.busy) props.close(view.handle);
      }}
      onClose={() => props.close(view.handle)}
    >
      <form onSubmit={submit}>
        <div class="dlg-head">
          <Icon name={api() ? "key-round" : "user-round-cog"} size={18} class="accent" />
          <h2 id={titleId()}>{api() ? tr("DeepSeek API key on %1", hostName()) : tr("Add agent account")}</h2>
          <span class="grow" />
          <button
            type="button"
            class="icon-btn"
            aria-label={tr("Close")}
            disabled={props.busy}
            onClick={() => props.close(view.handle)}
          >
            <Icon name="x" size={16} />
          </button>
        </div>
        <div class="dlg-body">
          <fieldset class="acct-setup-fields" disabled={props.busy}>
            <Show
              when={api()}
              fallback={
                <>
                  <div class="form-row">
                    <label for="aa-host">{tr("Machine")}</label>
                    <Dropdown
                      id="aa-host"
                      class="field"
                      value={host()}
                      onChange={(value) => {
                        if (value !== host()) chooseHost(value);
                      }}
                      options={view.hosts.map((h) => ({
                        value: h.key,
                        label: h.online ? h.label : tr("%1 (offline)", h.label),
                      }))}
                    />
                  </div>
                  <div class="form-row acct-agents-row">
                    <label>{tr("Agent")}</label>
                    <div class="acct-agents" role="listbox" aria-label={tr("Agent")} onKeyDown={stepAgent}>
                      <For each={providers()}>
                        {(p) => (
                          <button
                            type="button"
                            role="option"
                            class="acct-agent"
                            classList={{ on: provider() === p }}
                            aria-selected={provider() === p}
                            tabIndex={p === tabAgent() ? 0 : -1}
                            disabled={!canAgent(p)}
                            title={
                              p === "opencode"
                                ? listed(p)
                                  ? tr("Configure providers, models and permissions with OpenCode on %1. Zerus uses that native configuration.", hostName())
                                  : tr("Install OpenCode on %1, then refresh Accounts.", hostName())
                                : undefined
                            }
                            style={{ "--agent": "var(--z-agent-" + agentKind(p) + ")" }}
                            onClick={() => {
                              if (provider() !== p) chooseAgent(p);
                            }}
                          >
                            <AgentGlyph agent={agentKind(p)} size={18} />
                            <span class="col grow">
                              <b>{providerName(p)}</b>
                              <span class="acct-agent-detail muted">
                                <Show when={preview(p)}>
                                  <span class="agent-preview-tag">{trc("agent release", "Preview")}</span>
                                </Show>
                                {detail(p)}
                              </span>
                            </span>
                            <Show when={provider() === p}>
                              <Icon name="check" size={16} />
                            </Show>
                          </button>
                        )}
                      </For>
                    </div>
                  </div>
                  <div class="acct-profile-fields" classList={{"has-choice":offerChoice()}}>
                    <Show when={offerChoice()}>
                      <div class="form-row">
                        <label>{tr("Account")}</label>
                        <div class="acct-choice" role="group" aria-label={tr("Account")}>
                          <button type="button" aria-pressed={reuse()} onClick={() => chooseSaved(lastSaved())}>
                            {tr("Use saved")}
                          </button>
                          <button type="button" aria-pressed={!reuse()} onClick={() => setSaved("")}>
                            {tr("New account")}
                          </button>
                        </div>
                      </div>
                    </Show>
                    <div class="form-row" hidden={setup() || !reuse()}>
                      <label for="aa-saved">{tr("Saved account")}</label>
                      <Dropdown
                        id="aa-saved"
                        class="field"
                        value={saved()}
                        disabled={savedFor().length < 2}
                        onChange={chooseSaved}
                        options={savedFor().map((s) => ({ value: s.id, label: s.label }))}
                      />
                    </div>
                    <div class="form-row" hidden={!needName()}>
                      <label for="aa-name">{tr("Account name")}</label>
                      <TextInput
                        id="aa-name"
                        class="field"
                        maxLength={160}
                        placeholder={tr("Work, Personal, Team…")}
                        disabled={!needName()}
                        value={name()}
                        onInput={(e) => setName(e.currentTarget.value)}
                      />
                    </div>
                    <p class="acct-setup-note" classList={{ muted: !!machine()?.online, "only-note": setup() || (nativeOnly() && !reuse()) }} role="status">
                      {hint()}
                    </p>
                  </div>
                </>
              }
            >
              <p class="acct-setup-note">
                <b>{view.kind === "key" ? view.label : name().trim()}</b>
                <br />
                {tr("DeepSeek on %1 will use this key.", hostName())}
              </p>
              <div class="form-row">
                <label for="ak-key">{tr("API key")}</label>
                <TextInput
                  ref={keyInput}
                  disabled={props.busy}
                  id="ak-key"
                  class="field"
                  type="password"
                  maxLength={4096}
                  autocomplete="off"
                  value={key()}
                  onInput={(e) => setKey(e.currentTarget.value)}
                />
              </div>
            </Show>
          </fieldset>
        </div>
        <div class="dlg-foot">
          <Show when={api() && view.kind === "add"}>
            <button type="button" class="btn ghost" disabled={props.busy} onClick={back}>
              {tr("Back")}
            </button>
          </Show>
          <span class="spacer" />
          <button type="button" class="btn" disabled={props.busy} onClick={() => props.close(view.handle)}>
            {tr("Cancel")}
          </button>
          <button
            type="submit"
            class="btn primary"
            classList={{ "acct-add-btn": !api() }}
            disabled={!can() || props.busy}
          >
            {primary()}
          </button>
        </div>
      </form>
    </dialog>
  );
}
