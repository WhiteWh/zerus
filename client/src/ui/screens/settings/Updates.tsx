import { Show, createEffect, createMemo, createSignal, onMount } from "solid-js";
import { copyText } from "../../../bridge";
import { refreshUpdates, updateCommands, updates } from "../../../store/updates";
import { toast } from "../../../store/ui";
import type { UpdateChannel } from "../../../types";
import { Icon } from "../../lib/icons";
import { Actions, Group, Lines, Row, SectionHead, Select, Status, ToggleRow } from "./ui";
import { lastCheckedText } from "./updates-time";
import { tr, trNoop } from "../../../i18n";
import { trText } from "../../../text";
import { RepairServiceButton } from "../../components/DesktopServiceStatus";
import { desktopService, serviceStatus, serviceRepairAvailable } from "../../../store/desktopService";
import { maintenanceIntent } from "../../../store/maintenance";
import { installationState } from "./update-installation";
import { MaintenanceStatus } from "./MaintenanceStatus";
import { forkActions, forkInstalled } from "./forkUpdates";
import { forkUpdatesCheck, forkUpdatesConfirm } from "../../../bridge";

function failed(error: unknown) {
  toast("Updates", String(error), "error", true);
}

function LoginItemDialog() {
  const [open, setOpen] = createSignal(false);
  const [busy, setBusy] = createSignal(false);
  let dialog!: HTMLDialogElement;
  createEffect(() => {
    if (open()) {
      if (dialog && !dialog.open) dialog.showModal();
      queueMicrotask(() => dialog?.querySelector<HTMLElement>("[data-initial]")?.focus());
    } else if (dialog?.open) dialog.close();
  });
  const fix = (restart: boolean) => {
    setBusy(true);
    void updateCommands.fixLoginItem(restart).then((restartError) => {
      setOpen(false);
      if (restartError) {
        toast(tr("Login item"), tr("The Zerus login item is updated; it applies at your next login."));
        toast(tr("Fix the Zerus login item"), tr("Zerus could not restart:\n%1", restartError), "error", true);
      } else if (restart) {
        toast(tr("Restarting Zerus"), tr("The login item is updated. Drafts are saved; agents keep running."));
      } else {
        toast(tr("Login item"), tr("The Zerus login item is updated; it applies at your next login."));
      }
    }).catch((error) => {
      toast(tr("Fix the Zerus login item"), tr("The login item was not changed.\n\n%1", String(error)), "error", true);
    }).finally(() => setBusy(false));
  };
  return (
    <>
      <Show when={updates().login_item_deprioritized}>
        <div class="notice warn upd-login">
          <Icon name="triangle-alert" size={14} />
          <span class="grow">{tr("macOS starts Zerus at background priority, so it can stop responding while the computer is busy.")}</span>
          <button type="button" class="btn small" onClick={() => setOpen(true)}>{tr("Fix login item")}</button>
        </div>
      </Show>
      <dialog id="login-item-dialog" class="dlg" ref={dialog} style={{ width: "520px" }} role="alertdialog" aria-labelledby="login-item-title" aria-describedby="login-item-text"
        onCancel={(event) => { event.preventDefault(); setOpen(false); }} onClose={() => setOpen(false)}>
        <div class="dlg-head"><Icon name="triangle-alert" size={18} class="warn" /><h2 id="login-item-title">{tr("Fix the Zerus login item")}</h2></div>
        <div class="dlg-body confirm-body" id="login-item-text">
          <p><b>{tr("macOS runs Zerus at background priority.")}</b></p>
          <p class="muted">{tr("Zerus was started by its login item, which macOS runs at background priority, so Zerus can stop responding while other programs keep the computer busy. Updating the login item makes macOS start Zerus like other apps.")}</p>
          <p class="muted">{tr("Update Only applies this at your next login; Zerus keeps running.")}<br />{tr("Update and Restart applies it now: Zerus quits and opens again. Saved drafts, sessions and agents stay; a voice or video message that is still recording stops and is not kept.")}</p>
        </div>
        <div class="dlg-foot">
          <button type="button" class="btn" disabled={busy()} onClick={() => setOpen(false)}>{tr("Cancel")}</button>
          <span class="spacer" />
          <button type="button" class="btn" disabled={busy()} onClick={() => fix(true)}>{tr("Update and Restart")}</button>
          <button type="button" class="btn primary" data-initial autofocus disabled={busy()} onClick={() => fix(false)}>{tr("Update Only")}</button>
        </div>
      </dialog>
    </>
  );
}

/**
 * WhiteWh fork, task #63: the fork's own channel, as Qt's Settings > About
 * offers it. Replacing an unnumbered build asks first (Cancel focused).
 */
function ForkUpdates() {
  const [asking, setAsking] = createSignal(false);
  let dialog!: HTMLDialogElement;
  createEffect(() => {
    if (asking()) {
      if (dialog && !dialog.open) dialog.showModal();
      queueMicrotask(() => dialog?.querySelector<HTMLElement>("[data-initial]")?.focus());
    } else if (dialog?.open) dialog.close();
  });
  const fork = () => updates().fork;
  const actions = () => forkActions(fork());
  return (
    <Show when={fork()}>{(view) => (
      <Group title={tr("Fork updates from %1", view().repository)}>
        <div class="updates-card" data-fork-ready={actions().restart > 0 ? "1" : "0"}>
          <Row label={trNoop("Installed")}>
            <span class="selectable">{forkInstalled(view()).build > 0
              ? tr("Fork build %1", forkInstalled(view()).build)
              : tr("No fork build number (commit %1)", forkInstalled(view()).commit || tr("unknown"))}</span>
          </Row>
          <p class="set-group-hint selectable">{trText(view().status)}</p>
          <Show when={!view().supported}>
            <p class="set-group-hint">{tr("This installation is not a portable fork installation; it does not update itself.")}</p>
          </Show>
          <Actions>
            <Show when={view().supported}>
              <button type="button" class="btn" disabled={!actions().check} onClick={() => { void forkUpdatesCheck().catch(failed); }}>
                {tr("Check for updates from %1", view().repository)}</button>
            </Show>
            <Show when={actions().replace > 0}>
              <button type="button" class="btn" onClick={() => setAsking(true)}>{tr("Replace this build with fork build %1…", actions().replace)}</button>
            </Show>
            <Show when={actions().restart > 0}>
              <button type="button" class="btn primary" onClick={() => { void updateCommands.restart().catch(failed); }}>
                {tr("Restart to install fork build %1", actions().restart)}</button>
            </Show>
          </Actions>
        </div>
        <dialog class="dlg" ref={dialog} style={{ width: "520px" }} role="alertdialog" aria-labelledby="fork-replace-title"
          onCancel={(event) => { event.preventDefault(); setAsking(false); }} onClose={() => setAsking(false)}>
          <div class="dlg-head"><Icon name="triangle-alert" size={18} class="warn" /><h2 id="fork-replace-title">{tr("Replace this build?")}</h2></div>
          <div class="dlg-body confirm-body">
            <p>{tr("This build has no fork build number, so fork build %1 is not known to be newer. It downloads now and replaces this build when you restart Zerus; this build stays as the rollback copy.", actions().replace)}</p>
          </div>
          <div class="dlg-foot">
            <span class="spacer" />
            <button type="button" class="btn primary" data-initial autofocus onClick={() => setAsking(false)}>{tr("Cancel")}</button>
            <button type="button" class="btn" onClick={() => { setAsking(false); void forkUpdatesConfirm().catch(failed); }}>{tr("Replace")}</button>
          </div>
        </dialog>
      </Group>
    )}</Show>
  );
}

function installationProblem() {
  switch (updates().disk_problem) {
    case "app": return tr("The app executable is missing or unusable. Keep Zerus open while you restore the app.");
    case "cli": return tr("The bundled CLI is missing or unusable. Restore the app package before restarting the service.");
    case "metadata": return tr("Zerus cannot verify the installed version. Restore the complete app package before restarting.");
    default: return tr("The app or its CLI is missing or incomplete. Let installation finish or reinstall the same package before quitting.");
  }
}

function InstallationStatus() {
  const service = () => desktopService.enabled() ? desktopService.state() : undefined;
  const state = createMemo(() => installationState(updates(), service()));
  const backend = createMemo(() => serviceStatus(service()));
  const showService = () => void import("./sections").then(({ openSettings }) => openSettings("service"));
  return <>
    <Show when={updates().disk_release != null}>
      <Row label={trNoop("App on disk")}><span>{updates().disk_release || tr("Incomplete installation")}</span></Row>
    </Show>
    <Show when={state().incomplete}>
      <Status kind="warn">{installationProblem()}</Status>
      <Show when={state().recovery}>{command => <>
        <Status kind="warn">{tr("If Homebrew stopped during the update, run this in Terminal to restore the previous cask. Wait for any installation in progress to finish first.")}</Status>
        <Lines class="mono updates-command" text={command()} />
        <Actions>
          <button type="button" class="btn small" onClick={() => void copyText(command()).catch(failed)}>
            {tr("Copy recovery command")}
          </button>
        </Actions>
      </>}</Show>
      <Actions>
        <button type="button" class="btn small" onClick={() => void refreshUpdates()}>
          {tr("Check installation again")}
        </button>
      </Actions>
    </Show>
    <Show when={state().restart}>
      <Actions>
        <button type="button" class="btn primary" onClick={() => void updateCommands.restart().catch(failed)}>
          {tr("Restart to finish update")}
        </button>
      </Actions>
    </Show>
    <Show when={state().cli}>{cli => <>
      <Row label={trNoop("Service CLI")}>
        <span>{cli().version}{cli().source && " (" + cli().source.slice(0, 7) + ")"}</span>
      </Row>
      <Show when={cli().disk === "current"}>
        <Row label={trNoop("CLI on disk")}><span>{tr("Matches the running service")}</span></Row>
      </Show>
      <Show when={cli().disk === "unavailable" && !state().incomplete}>
        <Status kind="warn">{tr("The service cannot find its installed CLI. Restore the CLI with the original installer.")}</Status>
      </Show>
    </>}</Show>
    <Show when={!state().incomplete && state().changing && service()?.executable_upgrade?.state !== "manual_refresh_required"}>
      <Status kind="busy">{tr("CLI replaced. Waiting for the service to finish its work and reconnect.")}</Status>
    </Show>
    <Show when={state().mismatch}>
      <Status kind="warn">{tr("The app and the service CLI are from different builds. Finish updating both from the same package or source revision.")}</Status>
    </Show>
    <Show when={state().incomplete || state().mismatch || state().cli?.disk === "unavailable"}>
      <Actions>
        <button type="button" class="btn small" onClick={() => void updateCommands.open("instructions").catch(failed)}>
          {tr("Installation instructions")}
        </button>
      </Actions>
    </Show>
    <Show when={backend()}>{status =>
      <Row label={trNoop("Background service")}>
        <span title={status().details}>{status().healthy ? tr("Connected") : status().label}</span>
        <Show when={!state().incomplete && serviceRepairAvailable(service())}><RepairServiceButton /></Show>
        <Show when={!status().healthy || state().changing || state().mismatch}>
          <button type="button" class="btn small" onClick={showService}>{tr("Service settings")}</button>
        </Show>
      </Row>}
    </Show>
  </>;
}

export function UpdatesSection() {
  const [details, setDetails] = createSignal(false);
  const comparison = () => {
    const text = updates().comparison;
    return text ? trText(text) : "";
  };
  onMount(() => { void refreshUpdates(); });
  const open = (target: "release" | "download" | "instructions") => {
    void updateCommands.open(target).catch(failed);
  };
  const changing = () => desktopService.enabled() && (maintenanceIntent.busy() || maintenanceIntent.blocked());
  const change = (save: () => Promise<void>) => desktopService.enabled() ? maintenanceIntent.submit(undefined, save) : save();
  return (
    <>
      <SectionHead title={trNoop("Updates")} />
      <Group title={trText(updates().heading)}>
        <div class="updates-card" data-available={updates().available ? "1" : "0"}>
          <Row label={trNoop("Running app")}><span>{trText(updates().installed)}</span></Row>
          <InstallationStatus />
          <Row label={trNoop("Latest release")}><span>{trText(updates().latest)}</span></Row>
          <Show when={!updates().restart_required}>
            <p class="set-group-hint updates-comparison" role="status">{comparison()}</p>
          </Show>
          <p class="set-group-hint">{tr("Last successful check: %1", lastCheckedText(updates().last_checked))}</p>
          <Show when={updates().cached}><p class="set-group-hint">{tr("Showing the last verified catalog.")}</p></Show>
          <Show when={updates().error}>{(error) => <Status kind="error">{trText(error())}</Status>}</Show>
          <Actions>
            <button type="button" class="btn" disabled={!updates().release_enabled} onClick={() => open("release")}>{trText(updates().release_label)}</button>
            <Show when={updates().download_label}>
              {(label) => <button type="button" class="btn" onClick={() => open("download")}>{trText(label())}</button>}
            </Show>
          </Actions>
        </div>
      </Group>

      <LoginItemDialog />

      <ForkUpdates />

      <Group anchor="update-checks" title={trNoop("Update checks")}>
        <ToggleRow label={trNoop("Check for updates automatically")} checked={updates().automatic}
          disabled={changing()}
          hint={trNoop("Available updates appear in the tray and workspace, with a system notification.")}
          onChange={(on) => { void change(() => updateCommands.setAutomatic(on)).catch(failed); }} />
        <Row label={trNoop("Release channel")} for="updates-channel">
          <Select id="updates-channel" label={trNoop("Release channel")} value={updates().channel}
            disabled={changing()}
            options={[{ value: "stable", label: trNoop("Stable") }, { value: "nightly", label: trNoop("Nightly") }, { value: "dev", label: trNoop("Dev") }]}
            onChange={(channel) => { void change(() => updateCommands.setChannel(channel as UpdateChannel)).catch(failed); }} />
          <button type="button" class="btn" disabled={updates().busy} onClick={() => { void updateCommands.check().catch(failed); }}>{tr("Check now")}</button>
        </Row>
        <Show when={desktopService.enabled()}><MaintenanceStatus apply /></Show>
      </Group>

      <Group>
        <Actions>
          <button type="button" class="btn" aria-expanded={details()} aria-controls="updates-installation-details"
            onClick={() => setDetails(!details())}>{details() ? tr("Hide installation details") : tr("Show installation details")}</button>
        </Actions>
        <Show when={details()}>
          <div id="updates-installation-details" class="updates-details">
            <Lines text={trText(updates().details.ownership)} />
            <Show when={updates().details.command}>{(command) => <>
              <Lines class="mono updates-command" text={trText(command())} />
              <Actions>
                <button type="button" class="btn" aria-label={updates().details.copy_name ? trText(updates().details.copy_name!) : undefined}
                  onClick={() => { void updateCommands.copyCommand().catch(failed); }}>{tr("Copy command")}</button>
              </Actions>
            </>}</Show>
            <Show when={updates().details.instructions}>{(instructions) =>
              <Lines text={trText(instructions())} />}
            </Show>
            <Actions>
              <button type="button" class="btn" onClick={() => open("instructions")}>{tr("Installation instructions")}</button>
            </Actions>
          </div>
        </Show>
      </Group>
    </>
  );
}
