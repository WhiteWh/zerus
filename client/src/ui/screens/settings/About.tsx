import { createSignal, onMount } from "solid-js";
import { invoke } from "@tauri-apps/api/core";
import { inTauri } from "../../../bridge";
import { Icon } from "../../lib/icons";
import { Actions, Group, Row, SectionHead } from "./ui";
import { installedAppName } from "./about-version";
import { appBuildInfo, refreshAppBuildInfo } from "../../../store/buildInfo";
import { tr, trNoop } from "../../../i18n";

// Settings > About (tray/src/SettingsPage.h:146-155): the installed Zerus
// as UpdateController::installedVersion names it, the hgs CLI, checked
// whenever the section opens, and the repository.

const zerus = () => installedAppName(appBuildInfo());
// WhiteWh fork: a fork build opens the fork's repository (settings.rs).
const repository = () => ((appBuildInfo()?.forkBuild ?? 0) > 0 ? "WhiteWh/zerus" : "ufna/zerus");
const [cli, setCli] = createSignal<string | null | undefined>(null);
// HgsClient::requestVersion: one `hgs --version` at a time.
let checking = false;

/** Qt's refreshCliVersion: "checking" until `hgs --version` answers. */
export function refreshAbout() {
  if (!inTauri()) return;
  void refreshAppBuildInfo();
  if (checking) return;
  setCli(undefined);
  checking = true;
  invoke<string | null>("hgs_version")
    .then((version) => setCli(version))
    .catch(() => setCli(null))
    .finally(() => { checking = false; });
}

export function AboutSection() {
  onMount(refreshAbout);
  return (
    <>
      <SectionHead title={trNoop("About")} />
      <Group>
        <Row label={trNoop("Version")}><span class="tabular">{zerus()}</span></Row>
        <Row label={trNoop("Command line")}><span class="tabular">hgs CLI {cli() === undefined ? tr("Checking…") : cli() || tr("Version unavailable")}</span></Row>
      </Group>
      <Actions>
        <button type="button" class="btn" onClick={() => void import("./sections").then(m => m.openSettings("service"))}>
          <Icon name="power" size={16} />{tr("Background service")}
        </button>
        <button type="button" class="btn" title={`https://github.com/${repository()}`} aria-label={tr("Open Zerus repository on GitHub")}
          onClick={() => { if (inTauri()) void invoke("open_repository").catch(() => {}); }}>
          <Icon name="github" size={16} />{repository()}
        </button>
      </Actions>
    </>
  );
}
