import { For, Show, createSignal, onCleanup, onMount, createMemo, lazy, Suspense } from "solid-js";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { inTauri } from "../../../bridge";
import { Icon } from "../../lib/icons";
import { Actions, Group, Lines, SectionHead, Select, Status, ToggleRow } from "./ui";
import { flag, setSetting } from "../../../store/settings";
import {createPhoneActions,targetOf,phoneKey,targetKey,type PhoneActions} from "./phone-actions";
import { createMobile, type MobileState, type View } from "./mobile-page";
import WorkspacePanel from "./WorkspacePanel";
import { tr, trNoop } from "../../../i18n";

// Settings > Mobile connection (WorkspaceSettings.h, PhonePairing.cpp,
// MobileDeliverySettings.h, SettingsPage.h:124-139) in the approved
// mockup's layout. Reads and notification timing stay in the existing hub;
// phone actions use one-use native plans and the workspace/relay shown here.
// Legacy configuration is loaded only while its Advanced disclosure is open.

const DELIVERY: { value: string; label: string }[] = [
  { value: "immediate", label: trNoop("Immediately, even if I'm at a computer") },
  { value: "away", label: trNoop("As soon as I'm away") },
  { value: "away_5", label: trNoop("After 5 minutes away") },
  { value: "away_10", label: trNoop("After 10 minutes away") },
  { value: "away_15", label: trNoop("After 15 minutes away") },
  { value: "away_30", label: trNoop("After 30 minutes away") },
];

/** QLocale's short date and time, or a dash when unknown. */
const when = (seconds: number | null) =>
  seconds ? new Date(seconds * 1000).toLocaleString(undefined, { dateStyle: "short", timeStyle: "short" }) : "—";

/** A workspace's heading: where its phones were read from. */
export const listTitle = (list: { host: string; workspace_name: string }) =>
  list.host ? `${list.workspace_name} (via ${list.host})` : `${list.workspace_name} (this computer)`;

const PhoneDialogs=lazy(()=>import("./PhoneDialogs"));
const LegacyRelay=lazy(()=>import("./LegacyRelay"));
export function PhonesPanel(props: { view?: View; refresh: () => void; actions:PhoneActions }) {
  const [selected,setSelected]=createSignal<string>();
  const phones=()=>props.view?.phones, reading=()=>!!props.view?.phones_busy, busy=()=>reading()||props.actions.busy();
  const entries=createMemo(()=>phones()?.lists.flatMap(list=>list.phones.map(phone=>({list,phone,key:phoneKey(targetOf(list),phone.id)})))??[]);
  const chosen=()=>entries().find(e=>e.key===selected());
  const revoke=(origin:HTMLElement)=>{const entry=chosen();if(entry)void props.actions.openRevoke(targetOf(entry.list),entry.phone.id,origin);};
  return <section data-setting="phones" class="set-group set-phones"><div class="set-group-head"><h3>{tr("Phones")}</h3></div><p class="set-group-hint">{tr("Phones paired with your computers. A phone can control every computer of its workspace; revoke one you no longer use.")}</p>
   <div class="set-table-wrap"><table class="set-table" aria-label={tr("Phones")}><thead><tr><th scope="col">{tr("Phone")}</th><th scope="col">{tr("Platform")}</th><th scope="col">{tr("Paired")}</th><th scope="col">{tr("Last active")}</th><th scope="col">{tr("Added from")}</th></tr></thead><tbody>
    <Show when={!reading()&&entries().length} fallback={<tr class="set-table-empty"><td colspan={5}>{reading()?"":tr("No phones")}</td></tr>}><For each={phones()?.lists??[]}>{list=><><tr class="set-table-group"><td colspan={5}>{listTitle(list)}</td></tr><For each={list.phones}>{phone=>{const key=phoneKey(targetOf(list),phone.id);return <tr classList={{on:selected()===key}} tabIndex={0} aria-selected={selected()===key} onClick={()=>setSelected(key)} onKeyDown={e=>{if(e.key==="Enter"||e.key===" "){e.preventDefault();setSelected(key);}if(e.key==="Delete"){setSelected(key);revoke(e.currentTarget);}}}><td><span class="row"><Icon name="smartphone" size={13} class="dim"/>{phone.name}</span></td><td>{phone.platform}</td><td class="tabular">{when(phone.paired_at)}</td><td class="tabular">{when(phone.last_seen_at)}</td><td title={list.encrypted?tr("Verified device membership. Private device names are not stored by the relay."):tr("Paired with an administrator invitation, or before Zerus recorded it")}>{phone.added_from??<span class="dim">—</span>}</td></tr>;}}</For></>}</For></Show>
   </tbody></table></div>
   <Actions><button class="btn" disabled={busy()||!phones()?.lists.length} onClick={e=>{const targets=phones()!.lists.map(targetOf);const selected=chosen();const at=selected?targets.findIndex(t=>targetKey(t)===targetKey(targetOf(selected.list))):0;props.actions.pair(targets,at,e.currentTarget);}}><Icon name="plus" size={14}/>{tr("Pair a phone…")}</button><button class="btn danger" disabled={busy()||!chosen()} onClick={e=>revoke(e.currentTarget)}>{tr("Revoke…")}</button><button class="btn" disabled={busy()||!props.view} onClick={props.refresh}><Icon name="refresh-cw" size={13}/>{tr("Refresh")}</button><Status kind={reading()?"busy":"muted"}>{reading()?tr("Checking phones…"):phones()?.lines.join("\n")}</Status></Actions>
   <Show when={props.actions.notice()}><Status>{props.actions.notice()}</Status></Show>
  </section>;
}

/** Task #318 (F12): the same Phones section on the Machines screen. */
export function MachinesPhones() {
  const [state, setState] = createSignal<MobileState>({});
  const page = createMobile({
    view: () => invoke<View>("mobile_view"),
    open: () => invoke<View>("mobile_open"),
    refreshWorkspace: () => invoke<View>("mobile_refresh_workspace"),
    refreshPhones: () => invoke<View>("mobile_refresh_phones"),
    setDelivery: (value) => invoke<View>("mobile_delivery_set", { value }),
  }, setState);
  const phoneActions = createPhoneActions({
    open: (kind, target, phone) => invoke("mobile_phone_open", { kind, target, phone: phone ?? null }),
    invite: (handle) => invoke("mobile_phone_invite", { handle }), revoke: (handle) => invoke("mobile_phone_revoke", { handle }),
    close: (handle) => invoke("mobile_phone_close", { handle }), changed: () => page.changed(),
  });
  onCleanup(() => phoneActions.close());
  onMount(() => {
    if (!inTauri()) return;
    let gone = false;
    let stop: (() => void) | undefined;
    listen("mobile-changed", () => page.changed())
      .then((off) => { if (gone) off(); else { stop = off; page.changed(); } }, () => {});
    page.open();
    const timer = setInterval(() => page.changed(), 5000);
    onCleanup(() => { gone = true; stop?.(); clearInterval(timer); });
  });
  return (
    <>
      <Show when={state().error}>{(text) => <Status kind="error">{text()}</Status>}</Show>
      <PhonesPanel view={state().view} refresh={() => page.refreshPhones()} actions={phoneActions}/>
      <Show when={phoneActions.prompt()}>{prompt => <Suspense><PhoneDialogs prompt={prompt()} actions={phoneActions}/></Suspense>}</Show>
    </>
  );
}

function DeliveryPanel(props: { view?: View; set: (value: string) => void }) {
  const value = () => props.view?.delivery ?? "";
  const busy = () => !!props.view?.delivery_busy;
  // Qt disables the choice while the shared setting could not be read.
  const usable = () => !busy() && !props.view?.delivery_failed && !!props.view?.delivery;
  // Made again when the value or its call changes, so a choice that was not
  // saved never stays shown.
  const shown = () => `${value()}|${usable()}`;
  return (
    <Group anchor="phone-notifications" title={trNoop("Phone notifications")}>
      <label class="set-label" for="mobile-delivery">{tr("When I'm not at a computer, send notifications to my phone")}</label>
      <Show when={shown()} keyed>
        <Select id="mobile-delivery" label={trNoop("When I'm not at a computer, send notifications to my phone")} value={value()}
          disabled={!usable()} onChange={props.set} options={DELIVERY} />
      </Show>
      <Show when={props.view?.delivery_status}>{(text) => <Status kind={busy() ? "busy" : "muted"}>{text()}</Status>}</Show>
      <Show when={props.view?.delivery_outdated}>{(text) => <Status kind="warn">{text()}</Status>}</Show>
      <Show when={props.view?.delivery_worker}>{(text) => <Status kind="warn">{text()}</Status>}</Show>
      <p class="set-group-hint">{tr("You count as away after two minutes without keyboard or mouse input on every computer running Zerus, or while their screens are locked. Your computers and the phone share this choice.")}</p>
    </Group>
  );
}

/** Task 102: the fork's Windows mobile services (client/src-tauri mobile.rs `LocalServices`). */
interface LocalServices { available: boolean; relay_bundled: boolean; relay: boolean; running: boolean; port: number; database: string; connector: boolean }

/**
 * Task 102 (Qt's WindowsMobileServices::optionsPanel): the bundled connector
 * started with Zerus, and a relay for this computer on 127.0.0.1 beside it.
 * Shown on Windows with the bundled connector only.
 */
function LocalServicesPanel() {
  const [view, setView] = createSignal<LocalServices>();
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal("");
  onMount(() => {
    if (!inTauri()) return;
    invoke<LocalServices>("mobile_local_services").then(setView, () => {});
  });
  const relay = async (on: boolean) => {
    setBusy(true); setError("");
    try { setView(await invoke<LocalServices>("mobile_local_relay", { on })); }
    catch (reason) { setError(String(reason)); }
    finally { setBusy(false); }
  };
  return (
    <Show when={view()?.available ? view() : undefined}>{(v) => (
      <Group title={trNoop("Connector on this computer")}>
        <ToggleRow label={trNoop("Start the connector when Zerus starts")} checked={flag("mobile/runConnector")}
          onChange={(on) => void setSetting("mobile/runConnector", on)} />
        <Show when={v().relay_bundled}>
          <ToggleRow label={tr("Run a relay on this computer (127.0.0.1:%1)", v().port)} checked={v().relay} disabled={busy()}
            hint={tr("A phone reaches it only over HTTPS, for example with Tailscale: tailscale serve --bg --https=443 http://127.0.0.1:%1. Its database is %2.", v().port, v().database)}
            onChange={(on) => void relay(on)} />
        </Show>
        <Show when={error()}>{(text) => <Status kind="error">{text()}</Status>}</Show>
      </Group>
    )}</Show>
  );
}

export function MobileSection() {
  const [legacyOpen,setLegacyOpen]=createSignal(false);
  const [state, setState] = createSignal<MobileState>({});
  const page = createMobile({
    view: () => invoke<View>("mobile_view"),
    open: () => invoke<View>("mobile_open"),
    refreshWorkspace: () => invoke<View>("mobile_refresh_workspace"),
    refreshPhones: () => invoke<View>("mobile_refresh_phones"),
    setDelivery: (value) => invoke<View>("mobile_delivery_set", { value }),
  }, setState);
  const phoneActions=createPhoneActions({
    open:(kind,target,phone)=>invoke("mobile_phone_open",{kind,target,phone:phone??null}),
    invite:handle=>invoke("mobile_phone_invite",{handle}),revoke:handle=>invoke("mobile_phone_revoke",{handle}),close:handle=>invoke("mobile_phone_close",{handle}),changed:()=>page.changed(),
  });
  onCleanup(()=>phoneActions.close());
  onMount(() => {
    if (!inTauri()) return;
    let gone = false;
    let stop: (() => void) | undefined;
    // Read again once listening: an answer in between would otherwise wait.
    listen("mobile-changed", () => page.changed())
      .then((off) => { if (gone) off(); else { stop = off; page.changed(); } }, () => {});
    page.open();
    // The 5-second swarm read keeps the timing and its notices current.
    const timer = setInterval(() => page.changed(), 5000);
    onCleanup(() => { gone = true; stop?.(); clearInterval(timer); });
  });
  const view = () => state().view;
  return (
    <>
      {/* Task 72 (F5): Qt's page heading is the section's name (SettingsPage makePage);
          "Workspace" heads the workspace panel under it (WorkspaceSettings.h). */}
      <SectionHead title={trNoop("Mobile connection")} />
      <div class="set-group-head"><h3>{tr("Workspace")}</h3></div>
      <p class="set-group-hint">{tr("Connect your computers and phones to one workspace. Session content is encrypted between your devices; the relay keeps routing and delivery metadata.")}</p>
      <Show when={state().error}>{(text) => <Status kind="error">{text()}</Status>}</Show>
      <WorkspacePanel view={view()} refresh={(afterAction) => page.refreshWorkspace(afterAction)} />
      <button class="btn ghost set-disclosure" disabled={!!view()?.workspace?.encrypted} aria-expanded={legacyOpen()&&!view()?.workspace?.encrypted} title={view()?.workspace?.encrypted?tr("Unavailable while this computer uses an encrypted workspace"):undefined} onClick={()=>setLegacyOpen(!legacyOpen())}><Icon name={legacyOpen()&&!view()?.workspace?.encrypted?"chevron-down":"chevron-right"} size={14}/>{tr("Advanced: legacy connector configuration")}</button>
      <Show when={legacyOpen()&&!view()?.workspace?.encrypted}><Suspense><LegacyRelay/></Suspense></Show>
      <LocalServicesPanel />
      <PhonesPanel view={view()} refresh={() => page.refreshPhones()} actions={phoneActions}/>
      <Show when={phoneActions.prompt()}>{prompt=><Suspense><PhoneDialogs prompt={prompt()} actions={phoneActions}/></Suspense>}</Show>
      <DeliveryPanel view={view()} set={(value) => page.setDelivery(value)} />
    </>
  );
}
