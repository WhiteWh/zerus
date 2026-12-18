import { installTextEditingKeys } from "./ui/lib/text-edit";
import { installFocusVisibility } from "./ui/lib/focus-visibility";
import { installNativeMenuGuard } from "./ui/lib/native-menu";
import { render } from "solid-js/web";
import { createSignal } from "solid-js";
import "./ui/styles/base.css";
import "./ui/styles/app.css";
import "./ui/styles/sessions.css";
import "./ui/styles/detail.css";
import "./ui/styles/client.css";
import "./ui/styles/goto.css";
import "./ui/styles/screens.css";
import "./ui/styles/machines.css";
import "./ui/styles/motion.css";
import "./ui/styles/settings.css";
import "./ui/styles/teams.css";
import "./skin/runtime";
import { App } from "./App";
import { inTauri, startBridge, type BridgeMode } from "./bridge";
import { invoke } from "@tauri-apps/api/core";
import { receive } from "./store/session";
import { restoreViewport } from "./store/restoreViewport";
import { startDesk } from "./store/desk";
import { startDrops } from "./store/drops";
import { startMarkMigration } from "./store/accountMarkMigration";
import { startUpdates } from "./store/updates";
import { composer } from "./store/composer";
import { exitFlush } from "./store/exitFlush";
import { startMotion } from "./ui/motion";
import { platform } from "./store/shortcuts";
import { loadMarkdown } from "./ui/sessions/markdown";
import { startWindowTheme } from "./skin/window";
import { systemLocale, systemLanguage } from "./bridge";
import { setSystemLocale } from "./ui/sessions/usage-number";
import { setTeamHelpSystemLanguage } from "./store/teamHelp";

const [mode, setMode] = createSignal<BridgeMode | "starting">("starting");
// Task #323: the owner's regional format decides how usage numbers group.
const [osLocale, osLanguage] = await Promise.all([
  systemLocale().catch(() => ""),
  systemLanguage().catch(() => ""),
]);
setSystemLocale(osLocale);
setTeamHelpSystemLanguage(osLanguage);

// The motion and platform attributes are on the root before the first frame.
document.documentElement.dataset.platform = platform;
exitFlush.register(composer.flushForExit);
void exitFlush.start().catch((error) => console.warn("Zerus Next: exit flush listener did not start", error));
startMotion();
installFocusVisibility(window);
installTextEditingKeys(window, platform === "macos");
installNativeMenuGuard(window);
// The Markdown parser is its own chunk; Activity waits for it before placing rows.
void loadMarkdown();
const viewport = inTauri() ? restoreViewport() : [];
render(() => <App mode={mode} />, document.getElementById("root")!);
// The menu bar and notifications open sessions and show notices in this window.
startDesk().catch((error) => console.warn("Zerus Next: the menu bar wiring did not start", error));
startUpdates().catch((error) => console.warn("Zerus Next: the updates wiring did not start", error));

void startBridge(receive, viewport).then(setMode, (error) => console.error("Zerus Next: the data source did not start", error));
// Files dropped on the session's panel go to its composer or its Terminal.
startDrops();
if (inTauri()) startMarkMigration();

// Load the bounded device-local skin library once; no directory poller.
const skinLibrary = import("./skin/user").then(m => m.loadUserSkins());
void startWindowTheme(skinLibrary).catch(error => console.error("Zerus Next: initial window theme failed", error));

// The second frame after load reached the page: a DMA-BUF start worked, so its crash marker goes.
if (inTauri()) {
  const frame = () => requestAnimationFrame(() => requestAnimationFrame(() => { invoke("renderer_frame").catch(() => {}); }));
  if (document.readyState === "complete") frame();
  else window.addEventListener("load", frame, { once: true });
}
