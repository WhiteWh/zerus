import { Show, onMount } from "solid-js";
import { invoke } from "@tauri-apps/api/core";
import { inTauri } from "../../../bridge";
import { desktopService } from "../../../store/desktopService";
import { bus } from "../../../store/notices";
import { flag, setSetting, text } from "../../../store/settings";
import { sessionUploadBlock, subagentsConfirm } from "../../../store/hgsSettings";
import { motionReduced } from "../../motion";
import { Group, Row, SectionHead, Select, ToggleRow } from "./ui";
import { tr, trNoop } from "../../../i18n";
import { createNotificationPreferences } from "./notification-preferences";
import { GLOBAL_HINT, GLOBAL_LABEL, globalBusy, globalRouting, setGlobalRouting } from "../../../store/questionRouting";

const toggle = (key: string) => (on: boolean) => void setSetting(key, on);

/** This computer runs Windows (the session host of SettingsPage.h:251-258 is Windows only). */
const onWindows = () => typeof navigator !== "undefined" && /Windows/.test(navigator.userAgent);

export function SessionsSection() {
  const notifications = createNotificationPreferences(desktopService.enabled, desktopService.state,
    () => flag("notifications/optionalQuestions"), enabled => setSetting("notifications/optionalQuestions", enabled),
    (command, args) => invoke(command, args), error => bus.notify("error", String(error), true));
  const notification = notifications.view;
  onMount(() => {
    if (inTauri() && desktopService.enabled()) void notifications.check();
    // The two hgs-owned values: the default shows until hgs answers.
    if (inTauri()) { void subagentsConfirm.load(); void sessionUploadBlock.load(); }
  });
  const systemOnly = () => motionReduced() && !flag("workspace/reduceMotion");
  return (
    <>
      <SectionHead title={trNoop("Sessions")} />
      <Group anchor="session-list" title={trNoop("Session list")}>
        <ToggleRow label={trNoop("Compact session rows")} checked={flag("workspace/compact")} onChange={toggle("workspace/compact")} />
        <ToggleRow label={trNoop("Expand the collapsed session list on hover")} checked={flag("workspace/expandSessionsOnHover")} onChange={toggle("workspace/expandSessionsOnHover")} />
        <ToggleRow label={trNoop("Hide projects without active sessions")} checked={flag("workspace/hideEmptyProjects")} onChange={toggle("workspace/hideEmptyProjects")} />
      </Group>
      <Group anchor="account-marks" title={trNoop("Account labels")}>
        <ToggleRow label={trNoop("Show account labels on session cards")} checked={flag("sessions/showAccountMarks")} onChange={toggle("sessions/showAccountMarks")}
          hint={trNoop("Choose which accounts to show in Color and mark on the Accounts screen.")} />
        <Row label={trNoop("Account marks")} for="set-account-marks" disabled={!flag("sessions/showAccountMarks")}
          hint={trNoop("Show initials in colored circles, or use standalone emoji for accounts that have one.")}>
          <Select id="set-account-marks" value={text("sessions/accountMarks")} disabled={!flag("sessions/showAccountMarks")} onChange={(value) => void setSetting("sessions/accountMarks", value)}
            options={[{ value: "letter", label: trNoop("First letter") }, { value: "emoji", label: trNoop("Emoji when set") }]} />
        </Row>
      </Group>
      <Group anchor="children" title={trNoop("Child sessions and subagents")}>
        <ToggleRow label={trNoop("Start new child sessions as compact rows")} checked={flag("sessions/compactNewChildren")} onChange={toggle("sessions/compactNewChildren")}
          hint={trNoop("A session that another session launches or adopts appears collapsed under its parent. Expanding a row keeps it expanded.")} />
        <ToggleRow label={trNoop("Show completed subagents")} checked={flag("workspace/showCompletedSubagents")} onChange={toggle("workspace/showCompletedSubagents")}
          hint={trNoop("Include agents whose latest turn has finished in the session list and its counts. Agents with unknown status remain visible. Plan & agents keeps working agents in view and folds the others behind their count.")} />
      </Group>
      <Group anchor="questions" title={trNoop("Questions and notifications")}>
        <Show when={globalRouting() !== undefined}>
          <ToggleRow label={GLOBAL_LABEL} checked={globalRouting() === true} onChange={(on) => void setGlobalRouting(on)}
            disabled={globalBusy()} hint={GLOBAL_HINT} />
        </Show>
        <ToggleRow label={trNoop("Notify about optional questions")} checked={notifications.checked()} onChange={(on)=>void notifications.change(on)}
          disabled={notifications.disabled()}
          hint={trNoop("Off by default. Shows a system notification once for each new optional question, which the agent keeps working without. It is withdrawn when the questions are answered or skipped, or the session is marked as read. Questions that need an answer always notify.")} />
        {/* U19/U22: hgs owns these two; the box shows what hgs confirmed (SettingsPage.h:242-250). */}
        <ToggleRow label={trNoop("Ask before an agent starts subagents")} checked={subagentsConfirm.value()}
          onChange={(on) => void subagentsConfirm.set(on)} disabled={subagentsConfirm.busy()}
          hint={subagentsConfirm.error() || trNoop("Zerus asks you before a session starts subagents, with how many, which type and model.")} />
        <ToggleRow label={trNoop("Block DeepSeek session-log upload")} checked={sessionUploadBlock.value()}
          onChange={(on) => void sessionUploadBlock.set(on)} disabled={sessionUploadBlock.busy()}
          hint={sessionUploadBlock.error() || trNoop("On by default. Zerus starts and resumes every DeepSeek session with the official session-log upload off, without editing your dsh configuration. Off restores dsh's own behaviour.")} />
        {/* G1: this computer's session host for other computers (SettingsPage.h:251-258). */}
        <Show when={onWindows()}>
          <ToggleRow label={trNoop("Keep the session host running for other computers")} checked={flag("machines/residentHost")}
            onChange={toggle("machines/residentHost")}
            hint={trNoop("Off by default. On: Zerus keeps this computer's session host running, so the Zerus desktop of another computer can start sessions here over SSH. A session host is never started from an SSH session.")} />
        </Show>
        <Show when={desktopService.enabled()}>
          <Show when={notification()?.pending} fallback={<Show when={!notification()?.available && !notification()?.code}><p class="set-group-hint">{tr("Notification settings are unavailable from the desktop service.")}</p></Show>}>
            <p class="set-group-hint">{tr("The previous notification setting is unconfirmed. Check its result before making another change.")}</p>
          </Show>
          <Show when={notification()?.code}><p class="set-group-hint">{tr(notification()!.code)}</p></Show>
          <button class="btn small" disabled={notifications.busy() || notification()?.running} onClick={()=>void notifications.check()}>{tr("Check result")}</button>
        </Show>
      </Group>
    </>
  );
}
