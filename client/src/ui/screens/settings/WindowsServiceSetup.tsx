import { For, Show, createSignal, onMount } from "solid-js";
import { invoke } from "@tauri-apps/api/core";
import { inTauri, updatesRestart } from "../../../bridge";
import { tr, trNoop } from "../../../i18n";
import { platform } from "../../../store/shortcuts";
import { Actions, Group, Row, Status } from "./ui";

type Registration = {
  configuration: string;
  task: boolean;
  notifications: boolean;
  running: boolean;
  selected: boolean;
  connected_source: boolean;
};
type Recovery = { schema: 1; configuration: string; folders: string[]; review: string };
type Setup = Registration | Recovery;
type Action = "install" | "connect" | "forget" | "repair";

/** A read never submits an action. Each write requires a fresh native dialog. */
export function WindowsServiceSetup() {
  const [view, setView] = createSignal<Setup | null>();
  const [failed, setFailed] = createSignal(false);
  const [busy, setBusy] = createSignal(false);
  const check = async (action?: Action) => {
    const display = view();
    if (busy() || (action && !display)) return;
    setBusy(true);
    setFailed(false);
    try {
      setView(action
        ? await invoke<Setup>("windows_service_setup", { action, display })
        : await invoke<Setup | null>("windows_service_setup_status"));
    } catch {
      setView(undefined);
      setFailed(true);
    } finally { setBusy(false); }
  };
  const restart = async () => {
    if (busy()) return;
    setBusy(true);
    try { await updatesRestart(); }
    catch { setBusy(false); setFailed(true); setView(undefined); }
  };
  onMount(() => { if (platform === "windows" && inTauri()) void check(); });
  const registration = () => {
    const current = view();
    return current && "task" in current ? current : undefined;
  };
  const recovery = () => {
    const current = view();
    return current && "folders" in current ? current : undefined;
  };
  const missing = () => !registration()?.task || !registration()?.notifications;
  return <Show when={view() || busy() || failed()}>
    <Group title={trNoop("Windows integration")} anchor="windows-integration">
      <Show when={recovery()}>{review => <>
        <Status kind="warn">{tr("Windows assigned these Zerus folders to Administrators. They need to belong to your Windows account.")}</Status>
        <For each={review().folders}>{path => <p class="set-group-hint" style={{ "overflow-wrap": "anywhere" }}>{path}</p>}</For>
        <Actions>
          <button type="button" class="btn primary" disabled={busy()} onClick={() => void check("repair")}>{tr("Repair folder ownership…")}</button>
        </Actions>
      </>}</Show>
      <Show when={registration()}>{state => <>
        <Row label={trNoop("Service at sign-in")}>
          <Status kind={state().task ? "ok" : "warn"}>{state().task ? tr("Registered") : tr("Not registered")}</Status>
        </Row>
        <Row label={trNoop("Windows notifications")}>
          <Status kind={state().notifications ? "ok" : "warn"}>{state().notifications ? tr("Registered") : tr("Not registered")}</Status>
        </Row>
        <Show when={missing()} fallback={<>
          <Show when={!state().running}>
            <p class="set-group-hint">{tr("The service starts the next time you sign in to Windows. Save your work before signing out.")}</p>
          </Show>
          <p class="set-group-hint">{state().selected
            ? tr("Zerus will connect to this service on startup. Launch options can override this choice.")
            : tr("To use the service without a launch script, choose Connect at startup. This does not start Zerus at sign-in.")}</p>
        </>}>
          <p class="set-group-hint">{tr("Set up the missing components for this Windows account. Background work requires separate permission.")}</p>
        </Show>
        <Actions>
          <Show when={missing()} fallback={<>
            <Show when={state().selected} fallback={
              <button type="button" class="btn" disabled={busy()} onClick={() => void check("connect")}>{tr("Connect at startup…")}</button>
            }>
              <Show when={state().running && !state().connected_source}>
                <button type="button" class="btn primary" disabled={busy()} onClick={() => void restart()}>{tr("Restart Zerus")}</button>
              </Show>
              <button type="button" class="btn" disabled={busy()} onClick={() => void check("forget")}>{tr("Restore default startup…")}</button>
            </Show>
          </>}>
            <button type="button" class="btn primary" disabled={busy()} onClick={() => void check("install")}>{tr("Set up background service…")}</button>
          </Show>
        </Actions>
      </>}</Show>
      <Show when={failed()}>
        <Status kind="warn">{tr("Could not verify Windows setup. Check the current registration before trying again.")}</Status>
      </Show>
      <Actions>
        <button type="button" class="btn" disabled={busy()} onClick={() => void check()}>{tr("Check registration")}</button>
        <Show when={busy()}><Status kind="busy">{tr("Checking Windows setup…")}</Status></Show>
      </Actions>
    </Group>
  </Show>;
}
