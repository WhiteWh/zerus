import { batch, createSignal, onCleanup, onMount, Show } from "solid-js";
import { claudeGateway, inTauri, pickLocalFolder, type ClaudeGatewayView } from "../../../bridge";
import { tr, trNoop } from "../../../i18n";
import { TextInput } from "../../lib/TextField";
import { Actions, Group, Row, SectionHead, ToggleRow } from "./ui";

const MODEL = /^codex\/[a-zA-Z0-9][a-zA-Z0-9._-]{0,95}$/;

function gatewayError(reason: unknown): string {
  const source = String(reason);
  switch (source) {
    case "Choose an existing local folder for the test session.":
      return tr("Choose an existing local folder for the test session.");
    case "OmniRoute settings could not read the local hgs.":
      return tr("OmniRoute settings could not read the local hgs.");
    case "Refresh the OmniRoute settings to verify their current state.":
      return tr("Refresh the OmniRoute settings to verify their current state.");
    case "Update the local hgs to use OmniRoute settings.":
      return tr("Update the local hgs to use OmniRoute settings.");
    case "Launch was not confirmed. Check Sessions before trying again.":
      return tr("Launch was not confirmed. Check Sessions before trying again.");
    default:
      return source;
  }
}

export function ClaudeGatewaySection() {
  const [view, setView] = createSignal<ClaudeGatewayView>();
  const [enabled, setEnabled] = createSignal(false);
  const [port, setPort] = createSignal("");
  const [model, setModel] = createSignal("");
  const [busy, setBusy] = createSignal(false);
  const [message, setMessage] = createSignal("");
  let active = true;
  onCleanup(() => { active = false; });

  const selection = () => ({ enabled: enabled(), port: Number(port()), model: model() });
  const valid = () => /^\d{1,5}$/.test(port()) && Number(port()) > 0 && Number(port()) <= 65535 && MODEL.test(model());
  const dirty = () => {
    const original = view()?.profile?.selection;
    return original ? original.enabled !== enabled() || original.port !== Number(port()) || original.model !== model()
      : enabled() || !!model() || port() !== String(view()?.default_port);
  };
  const canLaunch = () => view()?.status === "ready" && !!view()?.profile?.selection.enabled && !dirty() && !busy();
  const canConfirm = () => !!view()?.confirmation_reference && !dirty() && !busy();

  const show = (next: ClaudeGatewayView) => batch(() => {
    const saved = next.profile?.selection;
    setView(next);
    setEnabled(saved?.enabled ?? false);
    setPort(String(saved?.port ?? next.default_port));
    setModel(saved?.model ?? "");
  });
  const perform = async (operation: () => Promise<void>) => {
    if (busy()) return;
    setBusy(true);
    setMessage("");
    try { await operation(); }
    catch (reason) {
      if (active) {
        setView(undefined);
        setMessage(gatewayError(reason));
      }
    } finally {
      if (active) setBusy(false);
    }
  };
  const refresh = () => void perform(async () => {
    setView(undefined);
    const next = await claudeGateway({ op: "status" });
    if (active) show(next);
  });
  const save = () => void perform(async () => {
    if (!view() || !dirty() || !valid()) return;
    const expected_revision = view()?.profile?.revision ?? null;
    const next = await claudeGateway({ op: "set", expected_revision, selection: selection() });
    if (active) show(next);
  });
  const confirmRoute = (confirm: boolean) => void perform(async () => {
    if (dirty()) return;
    const expected_revision = view()?.profile?.revision;
    const credential_reference = view()?.confirmation_reference;
    if (!expected_revision || (confirm ? !credential_reference : !view()?.profile?.owner_confirmation)) return;
    const next = await claudeGateway({ op: "confirm_route", expected_revision,
      decision: confirm && credential_reference ? { action: "confirm", credential_reference } : { action: "revoke" },
    });
    if (active) show(next);
  });
  const launch = () => {
    const revision = view()?.profile?.revision;
    if (!revision || !canLaunch()) return;
    void perform(async () => {
      const directory = await pickLocalFolder("");
      if (!active || !directory || view()?.profile?.revision !== revision) return;
      const launch_id = crypto.randomUUID();
      const reply = await claudeGateway({ op: "launch", revision, directory, launch_id });
      if (reply.launch_id !== launch_id) throw "Launch was not confirmed. Check Sessions before trying again.";
      if (active) setMessage(tr("Test session requested. Check Sessions for its startup status."));
    });
  };
  onMount(() => { if (inTauri()) refresh(); });

  const state = () => {
    switch (view()?.status) {
      case "not_detected": return tr("Not detected");
      case "unconfigured": return tr("Unconfigured");
      case "ready": return view()?.reason === "owner_confirmed" ? tr("Ready (owner-confirmed)") : tr("Ready");
      default: return busy() ? tr("Checking…") : "";
    }
  };
  const hint = () => {
    switch (view()?.reason) {
      case "no_listener": return tr("No OmniRoute listener responded on the saved loopback port.");
      case "missing_profile": return tr("Choose an exact model and save the profile.");
      case "disabled": return tr("This computer’s OmniRoute profile is off.");
      case "messages_unavailable": return tr("OmniRoute’s Messages endpoint could not be verified.");
      case "route_unverified": return tr("The gateway did not prove the exact model route and that fallback is disabled.");
      case "credential_unavailable": return tr("The private OmniRoute credential is unavailable on this computer.");
      case "claude_unavailable": return tr("The approved Claude Code installation for OmniRoute is unavailable.");
      default: return "";
    }
  };

  return <>
    <SectionHead title={trNoop("Claude Code backend")} intro={tr("Use a separately installed OmniRoute on this computer for a disposable Claude Code session.")} />
    <Group>
      <p role="status" aria-live="polite">{state()} <Show when={hint()}><span class="set-hint">{hint()}</span></Show></p>
      <ToggleRow label={trNoop("Enable OmniRoute test sessions")} checked={enabled()} onChange={setEnabled} disabled={busy() || !view()} />
      <Row label={trNoop("Loopback port")} for="omniroute-port" disabled={busy() || !view()}>
        <TextInput id="omniroute-port" class="field mono" inputmode="numeric" maxLength={5}
          value={port()} disabled={busy() || !view()} onInput={(e) => setPort(e.currentTarget.value)} />
      </Row>
      <Row label={trNoop("Exact Codex model ID")} for="omniroute-model" disabled={busy() || !view()}>
        <TextInput id="omniroute-model" class="field mono" placeholder="codex/<model>" maxLength={102}
          spellcheck={false} value={model()} disabled={busy() || !view()} onInput={(e) => setModel(e.currentTarget.value)} />
      </Row>
      <Show when={view()?.confirmation_reference}>
        <p class="set-hint">{tr("Confirm only if this gateway routes the exact saved model through OpenAI Responses with fallback disabled.")}</p>
      </Show>
      <Actions>
        <button type="button" class="btn" disabled={busy() || !inTauri()} onClick={refresh}>{tr("Refresh")}</button>
        <button type="button" class="btn" disabled={busy() || !view() || !valid() || !dirty()} onClick={save}>{tr("Save")}</button>
        <Show when={view()?.confirmation_reference}>
          <button type="button" class="btn" disabled={!canConfirm()} onClick={() => confirmRoute(true)}>{tr("Confirm route")}</button>
        </Show>
        <Show when={view()?.profile?.owner_confirmation}>
          <button type="button" class="btn" disabled={busy() || dirty()} onClick={() => confirmRoute(false)}>{tr("Revoke confirmation")}</button>
        </Show>
        <button type="button" class="btn primary" disabled={!canLaunch()} onClick={launch}>{tr("Start test session")}</button>
      </Actions>
      <Show when={message()}><p role="status" class="set-hint">{message()}</p></Show>
    </Group>
  </>;
}
