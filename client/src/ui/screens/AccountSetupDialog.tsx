import { Dropdown } from "../lib/Dropdown";
import { TextInput } from "../lib/TextField";
import {For,Show,createSignal,onMount,onCleanup} from "solid-js";
import {Icon,AgentGlyph} from "../lib/icons";
import {agentKind} from "../../store/catalog";
import {providerName} from "../lib/usage";
import type {SetupPrompt} from "../../store/accountSetup";
import type {AccountSetupValues} from "../../bridge";
import { tr } from "../../i18n";

/** Approved SettingsDialogs AddAccountDialog / ApiKeyDialog; Qt saved profiles. */
export default function AccountSetupDialog(props:{prompt:SetupPrompt;busy:boolean;close(handle:string):void;confirm(values:AccountSetupValues,handle:string):void}) {
 const view=props.prompt;
 // Editing a key is pinned to its original computer, even if it is gone.
 const first = view.kind === "key" ? view.host : (
   view.hosts.find(h => h.key === view.preferredHost) ?? view.hosts.find(h => h.key === "" && h.online)
   ?? view.hosts.find(h => h.online) ?? view.hosts[0]
 )?.key ?? "";
 const [host,setHost]=createSignal(first),[provider,setProvider]=createSignal(view.provider),[saved,setSaved]=createSignal(""),[name,setName]=createSignal(""),[api,setApi]=createSignal(view.kind==="key"),[key,setKey]=createSignal("");
 const machine=()=>view.hosts.find(h=>h.key===host());
 const providers=()=>machine()?.providers.filter(p=>p!=="agy")??[];
 const savedFor=(p=provider())=>machine()?.saved.filter(s=>s.provider===p)??[];
 const [lastSaved,setLastSaved]=createSignal("");
 const reuse=()=>!!saved(),ocListed=()=>machine()?.listed.includes("native-opencode");
 const canAgent=(p:string)=>providers().includes(p)&&(p!=="opencode"||savedFor(p).length>0);
 const chooseSaved=(id:string)=>{setSaved(id);if(id)setLastSaved(id);};
 const chooseAgent=(p:string)=>{
   setProvider(p);
   setLastSaved("");
   chooseSaved(savedFor(p)[0]?.id??"");
 };
 const chooseHost=(h:string)=>{
   setHost(h);
   chooseAgent(canAgent(provider())?provider():providers().find(canAgent)??"");
 };
 if(view.kind==="add")chooseHost(host());
 const tabAgent=()=>providers().find(p=>p===provider()&&canAgent(p))??providers().find(canAgent);
 const stepAgent=(event:KeyboardEvent&{currentTarget:HTMLDivElement})=>{
  if(event.altKey||event.ctrlKey||event.metaKey)return;
  const rows=[...event.currentTarget.querySelectorAll<HTMLButtonElement>(".acct-agent:not(:disabled)")];
  const at=rows.findIndex(row=>row===event.target);
  if(at<0)return;
  const next=event.key==="ArrowDown"||event.key==="ArrowRight"?at+1:event.key==="ArrowUp"||event.key==="ArrowLeft"?at-1:event.key==="Home"?0:event.key==="End"?rows.length-1:undefined;
  if(next===undefined)return;
  event.preventDefault();
  const row=rows[Math.max(0,Math.min(rows.length-1,next))];
  // Moving against an edge must not reset an already chosen saved profile.
  if(row.getAttribute("aria-selected")!=="true")row.click();
  row.focus();
 };
 const detail=(p:string)=>p==="opencode"?(savedFor(p).length?tr("Add the native configuration again"):ocListed()?tr("Native configuration, already added"):tr("Not installed on %1", machine()?.machine ?? "")):p==="dsh"?(savedFor(p).length?tr("Saved API key or a new one"):tr("DeepSeek API key")):savedFor(p).length?tr("Saved account or a new profile"):tr("New profile with its own sign-in");
 const installing = () => provider() === "dsh" && !reuse() && !machine()?.deepseek_installed;
 const hostName = () => machine()?.machine ?? "";
 const hint = () => !machine()?.online ? tr("%1 is offline.", hostName())
   : !canAgent(provider()) ? tr("No agents available on %1.", hostName())
   : reuse() && provider() === "opencode" ? tr("Use OpenCode's native configuration on %1 for new sessions again.", hostName())
   : reuse() ? tr("Use the saved sign-in on %1. The account will be available for new sessions again.", hostName())
   : installing() ? tr("Install DeepSeek on %1, then refresh Accounts to set its API key.", hostName())
   : provider() === "dsh" ? tr("Configure a DeepSeek API key on the selected machine.")
   : tr("Create a separate account profile on the selected machine, then sign in.");
 const can = () => !!machine()?.online && (api() ? !!key().trim() : canAgent(provider()) && (reuse() || !!name().trim()));
 let dialog!: HTMLDialogElement;
 let keyInput: HTMLInputElement | undefined;
 onMount(() => {
   dialog.showModal();
   queueMicrotask(() => dialog.querySelector<HTMLElement>(api() ? "#ak-key" : "#aa-host")?.focus());
 });
 onCleanup(() => { setKey(""); dialog.close(); if (view.origin.isConnected) view.origin.focus(); });
 const submit = (event: Event) => {
   event.preventDefault();
   if (!can() || props.busy) return;
   if (!api() && !reuse() && provider() === "dsh" && machine()?.deepseek_installed) {
     setApi(true);
     queueMicrotask(() => keyInput?.focus());
     return;
   }
   props.confirm({ host: host(), provider: provider(), saved: saved(), label: view.kind === "key" ? view.label : name().trim(), api_key: key().trim() }, view.handle);
   setKey("");
 };
 const back = () => {
   setKey("");
   setApi(false);
   queueMicrotask(() => dialog.querySelector<HTMLInputElement>("#aa-name")?.focus());
 };
 const titleId = () => api() ? "accounts-api-key-title" : "accounts-add-title";
 const primary = () => api() ? (props.busy ? tr("Saving on %1…", hostName()) : tr("Save on %1", hostName()))
   : reuse() ? tr("Add account") : installing() ? tr("Install DeepSeek") : provider() === "dsh" ? tr("Enter API key…") : tr("Create and sign in");
 return <dialog ref={dialog} class="dlg acct-setup" classList={{ key: api() }} aria-labelledby={titleId()}
    onCancel={e => { e.preventDefault(); if (!props.busy) props.close(view.handle); }} onClose={() => props.close(view.handle)}>
  <form onSubmit={submit}>
   <div class="dlg-head">
    <Icon name={api() ? "key-round" : "user-round-cog"} size={18} class="accent" />
    <h2 id={titleId()}>{api() ? tr("DeepSeek API key on %1", hostName()) : tr("Add agent account")}</h2>
    <span class="grow" />
    <button type="button" class="icon-btn" aria-label={tr("Close")} disabled={props.busy} onClick={() => props.close(view.handle)}><Icon name="x" size={16} /></button>
   </div>
   <div class="dlg-body">
    <Show when={api()} fallback={<>
     <div class="form-row">
      <label for="aa-host">{tr("Machine")}</label>
      <Dropdown id="aa-host" class="field" value={host()} onChange={value => { if (value !== host()) chooseHost(value); }}
        options={view.hosts.map(h => ({ value: h.key, label: h.online ? h.label : tr("%1 (offline)", h.label) }))} />
     </div>
     <div class="form-row acct-agents-row">
      <label>{tr("Agent")}</label>
      <div class="acct-agents" role="listbox" aria-label={tr("Agent")} onKeyDown={stepAgent}>
       <For each={providers()}>{p =>
        <button type="button" role="option" class="acct-agent" classList={{on:provider()===p}} aria-selected={provider()===p}
          tabIndex={p===tabAgent()?0:-1} disabled={!canAgent(p)}
          title={p==="opencode" ? (ocListed() ? tr("Configure providers, models and permissions with OpenCode on %1. Zerus uses that native configuration.", hostName()) : tr("Install OpenCode on %1, then refresh Accounts.", hostName())) : undefined}
          style={{"--agent":"var(--z-agent-"+agentKind(p)+")"}} onClick={() => { if (provider() !== p) chooseAgent(p); }}>
         <AgentGlyph agent={agentKind(p)} size={18} />
         <span class="col grow"><b>{providerName(p)}</b><span class="muted">{detail(p)}</span></span>
         <Show when={provider()===p}><Icon name="check" size={16} /></Show>
        </button>}
       </For>
      </div>
     </div>
     <Show when={savedFor().length && provider() !== "opencode"}>
      <div class="form-row">
       <label>{tr("Account")}</label>
       <div class="acct-choice" role="group" aria-label={tr("Account")}>
        <button type="button" aria-pressed={reuse()} onClick={() => chooseSaved(lastSaved())}>{tr("Use saved")}</button>
        <button type="button" aria-pressed={!reuse()} onClick={() => setSaved("")}>{tr("New account")}</button>
       </div>
      </div>
     </Show>
     <div class="form-row" hidden={!reuse()}>
      <label for="aa-saved">{tr("Saved account")}</label>
      <Dropdown id="aa-saved" class="field" value={saved()} disabled={savedFor().length < 2}
        onChange={chooseSaved} options={savedFor().map(s => ({value:s.id, label:s.label}))} />
     </div>
     <div class="form-row" hidden={reuse() || !canAgent(provider())}>
      <label for="aa-name">{tr("Account name")}</label>
      <TextInput id="aa-name" class="field" maxLength={160} placeholder={tr("Work, Personal, Team…")} disabled={reuse()} value={name()} onInput={e=>setName(e.currentTarget.value)} />
     </div>
     <p class="acct-setup-note" classList={{muted: !!machine()?.online}} role="status">{hint()}</p>
    </>}>
     <p class="acct-setup-note"><b>{view.kind==="key" ? view.label : name().trim()}</b><br/>{tr("DeepSeek on %1 will use this key.", hostName())}</p>
     <div class="form-row">
      <label for="ak-key">{tr("API key")}</label>
      <TextInput ref={keyInput} disabled={props.busy} id="ak-key" class="field" type="password" maxLength={4096} autocomplete="off" value={key()} onInput={e=>setKey(e.currentTarget.value)} />
     </div>
    </Show>
   </div>
   <div class="dlg-foot">
    <Show when={api() && view.kind === "add"}><button type="button" class="btn ghost" disabled={props.busy} onClick={back}>{tr("Back")}</button></Show>
    <span class="spacer" />
    <button type="button" class="btn" disabled={props.busy} onClick={() => props.close(view.handle)}>{tr("Cancel")}</button>
    <button type="submit" class="btn primary" classList={{"acct-add-btn":!api()}} disabled={!can()||props.busy}>{primary()}</button>
   </div>
  </form>
 </dialog>;
}
