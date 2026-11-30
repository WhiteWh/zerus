// Executors: how each role is performed. A role runs in this chat by prompt,
// in this chat with its context cleared before each of its steps (one step
// at a time, for local models), in another session named here, or in a
// session Zerus starts for it with the agent, account, model and effort
// chosen here. A persona says who the role is; it goes before each of its
// step messages. The bindings are saved with the draft and pinned with the
// revision on Apply. RoleSetup is the one role's editor, also shown in the
// inspector of a step the role performs.
import { For, Show, createEffect, createMemo, createSignal } from "solid-js";
import { tr, trNoop } from "../../../i18n";
import { Icon } from "../../lib/icons";
import { TextArea, TextInput } from "../../lib/TextField";
import { catalog } from "../../../store/catalog";
import { accountsPage, loadAccounts } from "../../../store/accounts";
import { accountChoices } from "../../../store/newTeamSources";
import { teamRoleModels } from "../../../bridge";
import { createModelCatalogs } from "../../teams/catalogControls";
import { SWAP_AGENTS, firstModel, swapOptions } from "../../teams/swapMember";
import {
  executorOf, performer, rolesOf, type Definition, type ExecutorMode, type Executors as Bindings, type RoleExecutor,
} from "../../../store/sessionWorkflow";

const MODES: { mode: ExecutorMode; label: string }[] = [
  { mode: "chat", label: trNoop("This chat") },
  { mode: "chat-clean", label: trNoop("This chat, clean") },
  { mode: "session", label: trNoop("A session") },
  { mode: "new", label: trNoop("New session") },
];

export interface RoleSetupProps {
  role: string;
  executor: RoleExecutor;
  /** The session Zerus started for the role, if any. */
  started?: string;
  self: { key: string; name: string };
  readOnly: boolean;
  onChange(executor: RoleExecutor): void;
}

let lists = 0;

/** One role's way of being performed and its persona. */
export function RoleSetup(props: RoleSetupProps) {
  const e = () => props.executor;
  const set = (patch: Partial<RoleExecutor>) => props.onChange({ ...e(), ...patch });
  const sessions = createMemo(() => Object.values(catalog.rows)
    .filter((s) => s.computer === "" && s.key !== props.self.key && s.state !== "archived")
    .sort((a, b) => a.name.localeCompare(b.name)));
  const choose = (mode: ExecutorMode) => {
    if (mode === e().mode) return;
    const persona = e().persona ? { persona: e().persona } : {};
    if (mode === "new") {
      const agent = e().agent || "claude";
      props.onChange({ mode, agent, account: e().account ?? "", model: e().model ?? firstModel(agent), effort: e().effort ?? "", ...persona });
    } else if (mode === "session") props.onChange({ mode, session: e().session || (sessions()[0]?.name ?? ""), ...persona });
    else props.onChange({ mode, ...persona });
  };

  // The new session's agent, account, model and effort, as a team member's.
  const [tick, setTick] = createSignal(0);
  const catalogs = createModelCatalogs((computer, agent, account) => teamRoleModels(computer, agent, account), () => setTick((n) => n + 1));
  const agent = () => e().agent || "claude";
  const options = () => (tick(), swapOptions(agent(), e().model ?? "", e().account ?? "", catalogs.get({ computer: "", agent: agent(), account: e().account ?? "" }),
    accountChoices(accountsPage(), ""), e().effort ?? ""));
  createEffect(() => { if (e().mode === "new") catalogs.request({ computer: "", agent: agent(), account: e().account ?? "" }); });
  createEffect(() => { if (e().mode === "new") void loadAccounts(); });
  const listId = `wf-models-${++lists}`;

  return <div class="wf-role">
    <div class="wf-seg wf-role-modes" role="radiogroup" aria-label={tr("How %1 is performed", props.role)}>
      <For each={MODES}>{(m) => <button role="radio" aria-checked={e().mode === m.mode} class={e().mode === m.mode ? "on" : ""} disabled={props.readOnly}
        onClick={() => choose(m.mode)}>{tr(m.label)}</button>}</For>
    </div>
    <Show when={e().mode === "chat"}><p class="hint">{tr("This chat's agent performs the step by prompt, in the context it already has.")}</p></Show>
    <Show when={e().mode === "chat-clean"}><div class="notice warn"><Icon name="triangle-alert" size={14} />
      <div>{tr("This chat's context is cleared before each step of %1, your conversation with the agent included; the step brings the request and the results so far. Steps run one at a time, which suits a local model.", props.role)}</div></div></Show>
    <Show when={e().mode === "session"}>
      <div class="wf-fields">
        <label>{tr("Session")}</label>
        <select class="field" disabled={props.readOnly} onChange={(ev) => set({ session: ev.currentTarget.value })}>
          <Show when={!e().session}><option value="" selected>{tr("Choose a session")}</option></Show>
          <For each={sessions()}>{(s) => <option value={s.name} selected={s.name === e().session}>{s.title && s.title !== s.name ? `${s.title}  ${s.name}` : s.name}</option>}</For>
          <Show when={e().session && !sessions().some((s) => s.name === e().session)}>
            <option value={e().session} selected>{tr("%1 (not on this computer now)", e().session ?? "")}</option></Show>
        </select>
      </div>
      <p class="hint">{tr("The step goes to that session as a message; it must be running when the step runs.")}</p>
    </Show>
    <Show when={e().mode === "new"}>
      <div class="wf-fields">
        <label>{tr("Agent")}</label>
        <select class="field" disabled={props.readOnly}
          onChange={(ev) => { const value = ev.currentTarget.value; props.onChange({ ...e(), agent: value, account: "", model: firstModel(value), effort: "" }); }}>
          <For each={SWAP_AGENTS}>{(a) => <option value={a} selected={a === agent()}>{a}</option>}</For>
        </select>
        <label>{tr("Account")}</label>
        <select class="field" disabled={props.readOnly} onChange={(ev) => set({ account: ev.currentTarget.value, model: "", effort: "" })}>
          <option value="" selected={!e().account}>{tr("Default account")}</option>
          <For each={options().accounts}>{(found) => <option value={found.id} selected={found.id === e().account}>
            {found.signedIn ? found.label || found.id : tr("%1 (signed out)", found.label || found.id)}</option>}</For>
        </select>
        <label>{tr("Model")}</label>
        <TextInput class="field mono" list={listId} placeholder={tr("default model")} value={e().model ?? ""} disabled={props.readOnly}
          onChange={(ev) => set({ model: ev.currentTarget.value.trim() })} />
        <datalist id={listId}><For each={options().models}>{(option) => <option value={option.id}>{option.label}</option>}</For></datalist>
        <label>{tr("Effort")}</label>
        <select class="field" disabled={props.readOnly} onChange={(ev) => set({ effort: ev.currentTarget.value })}>
          <For each={options().efforts}>{(value) => <option value={value} selected={value === (e().effort ?? "")}>{value || tr("its effort")}</option>}</For>
        </select>
      </div>
      <Show when={props.started} fallback={<p class="hint">{tr("Zerus starts this session in the chat's folder the first time a step of %1 runs, and keeps it for the next ones.", props.role)}</p>}>
        <p class="hint">{tr("Started for %1: %2. Changing the agent, account, model or effort starts a new one.", props.role, props.started ?? "")}</p>
      </Show>
    </Show>
    <div class="wf-fields">
      <label class="top">{tr("Persona")}</label>
      <TextArea class="field" rows={3} value={e().persona ?? ""} disabled={props.readOnly} placeholder={tr("Who %1 is and how it works: what it checks, what it never does.", props.role)}
        onChange={(ev) => { const persona = ev.currentTarget.value.trim(); const { persona: _old, ...rest } = e(); props.onChange(persona ? { ...rest, persona } : rest); }} />
    </div>
  </div>;
}

/** Whether a reviewing role is performed in the same context as a role
 * whose work it judges, so its review is not independent. */
export function notIndependent(def: Definition, executors: Bindings, role: string): boolean {
  const all = rolesOf(def);
  const mine = all.find(([name]) => name === role)?.[1];
  if (!mine?.reviews.length) return false;
  const me = performer(executorOf(executors, role), role);
  return all.some(([other, o]) => other !== role && o.steps.length > 0 && performer(executorOf(executors, other), other) === me);
}

/** The bindings with `role` set to `executor`; the default leaves no entry. */
export function withRole(executors: Bindings, role: string, executor: RoleExecutor): Bindings {
  const next = { ...executors };
  if (executor.mode === "chat" && !executor.persona) delete next[role]; else next[role] = executor;
  return next;
}

export function Executors(props: {
  def: Definition; executors: Bindings; pinned?: Bindings; started?: Record<string, string>; self: { key: string; name: string };
  readOnly: boolean; onChange(executors: Bindings): void;
}) {
  const roles = createMemo(() => rolesOf(props.def));
  const changed = () => !!props.pinned && JSON.stringify(props.pinned) !== JSON.stringify(props.executors);
  const people = () => props.def.nodes.filter((n) => n.kind.type === "review" && n.kind.reviewer.type === "person").map((n) => n.label || n.id);

  return <>
    <section class="wfs"><header><span class="eyebrow">{tr("Roles")}</span><span class="line" /></header>
      <p class="hint">{tr("Each role runs in this chat by prompt, in this chat with a clean context, in another session, or in a session Zerus starts for it.")}</p>
      <Show when={roles().length} fallback={<p class="hint">{tr("No agent step names a role yet.")}</p>}>
        <div class="ex-roles"><For each={roles()}>{([role, info]) => <div class="ex-role" classList={{ warn: notIndependent(props.def, props.executors, role) }}>
          <header><b>{role}</b><span class="steps">{[...info.steps, ...info.reviews].join(", ")}</span></header>
          <RoleSetup role={role} executor={executorOf(props.executors, role)} started={props.started?.[role]} self={props.self} readOnly={props.readOnly}
            onChange={(executor) => props.onChange(withRole(props.executors, role, executor))} />
          <Show when={notIndependent(props.def, props.executors, role)}><div class="notice warn"><Icon name="triangle-alert" size={14} /><div>
            {tr("%1 reviews work done in the same context; that is not an independent review. Give it a clean context or its own session, or let the person review.", role)}</div></div></Show>
        </div>}</For></div>
      </Show>
      <Show when={people().length}>
        <div class="ex-role"><header><b>{tr("The person")}</b><span class="steps">{people().join(", ")}</span></header>
          <div class="row"><Icon name="user-check" size={14} /><span>{tr("You, in this chat and in the inspector")}</span></div></div>
      </Show>
      <Show when={changed()}><p class="hint">{tr("The attached revision keeps the bindings it was applied with; apply again to use these.")}</p></Show>
    </section>
    <section class="wfs"><header><span class="eyebrow">{tr("Commands")}</span><span class="line" /></header>
      <div class="row" style={{ "font-size": "var(--fs-xs)" }}><Icon name="square-terminal" size={14} /><span>{tr("Commands run in this chat's folder on this computer, 10 minutes at most each.")}</span></div>
    </section>
    <section class="wfs"><header><span class="eyebrow">{tr("Knowledge")}</span><span class="line" /></header>
      <p class="hint">{tr("The run journal is the CodeLore ledger of the project's store. Review verdicts become decisions and measured command results become readings there, so later runs and other sessions find them.")}</p>
    </section>
  </>;
}
