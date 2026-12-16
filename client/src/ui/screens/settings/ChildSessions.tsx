import { invoke } from "@tauri-apps/api/core";
import { createSignal, For, onMount, Show } from "solid-js";
import { inTauri } from "../../../bridge";
import { tr, trNoop } from "../../../i18n";
import { bus } from "../../../store/notices";
import { platform } from "../../../store/shortcuts";
import { Group, Row, Select, Status } from "./ui";

type Policy = { revision: string; mode: "manual" | "folders" | "startup"; folders: { path: string }[] };
const modes = [
  { value: "manual", label: trNoop("Manual") },
  { value: "folders", label: trNoop("Trusted folders") },
  { value: "startup", label: trNoop("Trusted startup") },
];

export function ChildSessions() {
  const [policy, setPolicy] = createSignal<Policy>();
  const [busy, setBusy] = createSignal(false);
  const [failed, setFailed] = createSignal(false);
  const hint = () => {
    const current = policy();
    if (current?.mode === "manual") return trNoop("You confirm folder and hook trust at startup.");
    if (!current?.folders.length) return trNoop("Add a working folder to enable automatic confirmation.");
    if (current.mode === "folders") return trNoop("Only the selected folders are trusted. You review all hooks.");
    return trNoop("Trusted startup also covers the installed Zerus hooks for Codex. Project hooks stay manual.");
  };
  const read = async () => {
    try {
      const current = await invoke<Policy | null>("child_startup_view");
      if (current && Array.isArray(current.folders)) { setPolicy(current); setFailed(false); }
    } catch { setFailed(true); }
  };
  onMount(() => { if (inTauri() && platform !== "windows") void read(); });
  const change = async (action: string, remove?: string) => {
    const current = policy();
    if (!current || busy()) return;
    setBusy(true);
    try {
      setPolicy(await invoke<Policy>("child_startup_change", { revision: current.revision, action, remove }));
    } catch (error) {
      bus.notify("error", String(error), true);
      await read();
    } finally { setBusy(false); }
  };

  return <Show when={platform !== "windows" && inTauri()}>
    <Group anchor="child-sessions" title={trNoop("Child sessions")}
      aside={<button type="button" class="btn small" disabled={busy() || failed() || (policy()?.folders.length ?? 64) >= 64}
        onClick={() => void change("add")}>{tr("Add folder…")}</button>}
      hint={trNoop("For new Codex, Claude Code and Kimi sessions started by an agent on this computer or a verified peer. Tool approvals are separate.")}>
      <Show when={!failed()} fallback={<Status kind="error">{tr("Could not read child session settings.")}</Status>}>
        <Row label={trNoop("Startup trust")} for="child-startup" hint={hint()}>
          <Select id="child-startup" label={trNoop("Startup trust")} value={policy()?.mode ?? "startup"}
            options={modes} onChange={(mode) => void change(mode)} disabled={busy() || !policy()} />
        </Row>
        <For each={policy()?.folders}>{({ path }) =>
          <Row label={<span class="mono" style={{ "overflow-wrap": "anywhere" }}>{path}</span>}>
            <button type="button" class="btn small" disabled={busy()} aria-label={tr("Remove %1", path)}
              onClick={() => void change("remove", path)}>{tr("Remove")}</button>
          </Row>}
        </For>
      </Show>
    </Group>
  </Show>;
}
