// WhiteWh fork: the selected project's panel in the detail area
// (docs/fork-project-panel.md): its folders, where its agents run and how each
// computer reaches the project, who may change that, and New session's
// defaults. Every change applies at once: hgs keeps the setup
// (`hgs project setup`), shared with agents and the CLI.
import { For, Show, Suspense, createEffect, createMemo, createResource, createSignal, lazy, onCleanup } from "solid-js";
import { createStore } from "solid-js/store";
import * as bridge from "../../bridge";
import type { FolderOut } from "../../types";
import { Icon } from "../lib/icons";
import { Dropdown, type DropdownOption } from "../lib/Dropdown";
import { TextInput } from "../lib/TextField";
import { changeProjectFolder, grouping, groups, setProjectToShow } from "../../store/organization";
import { FolderBrowserDialog } from "../components/FolderBrowser";
import { selectedStyle } from "./path-forms";
import { clean, same } from "./paths";
import { orderedRows } from "../../store/catalog";
import { machineCards } from "../../store/machines";
import { accountsPage, loadAccounts } from "../../store/accounts";
import { selectProject, setPage } from "../../store/ui";
import { agentRules, changeAgentRules, connectComputer, projectSetup, refreshProjectSetups, setPoolEntry, setProjectPermissions } from "../../store/projectAgents";
import { entryFor, type PoolMode } from "./project-agents";
import { poolCandidates, type PoolComputer } from "./project-pool";
import { newSessionForProject, newSessionInFolder } from "./newsession-view";
import { projectSessions } from "../screens/projects-ui";
import { projectColor } from "./organization-ui";
import { projectTools, projectToolsError, type PairingRequest, type ProjectToolsBinding } from "../screens/project-tools";
import { tr } from "../../i18n";

const ProjectToolsDialog = lazy(() => import("../screens/ProjectToolsDialog"));
const AGENTS = ["claude", "codex", "qwen", "kimi", "hermes", "cursor", "agy", "dsh", "opencode"];

interface Connecting { busy?: boolean; code?: string; error?: string }

export function ProjectPanel(props: { project: string }) {
  const header = createMemo(() => grouping().headers.find((h) => h.id === props.project));
  const [folders, { refetch }] = createResource(() => ({ project: props.project, at: grouping() }),
    ({ project }) => bridge.projectFolders(project).catch(() => [] as FolderOut[]));
  const localHost = () => machineCards[""]?.host ?? "";
  const localWindows = () => (machineCards[""]?.platform ?? "").toLowerCase().startsWith("win");
  const target = (folder: FolderOut) => folder.machine === localHost() ? "" : folder.machine;
  const foldersOn = (computer: string) => (folders() ?? []).filter((f) => target(f) === computer);
  const rules = () => agentRules(props.project);
  const setup = () => projectSetup(props.project);
  const sessions = () => projectSessions(props.project, orderedRows(), groups);
  void refreshProjectSetups();

  // Project tools runs on this computer: the project's folder here is the one other computers reach.
  const binding = createMemo((): ProjectToolsBinding | undefined => {
    const folder = (folders() ?? []).find((f) => f.id && f.machine_id && f.machine === localHost());
    return folder && localWindows() ? { project_id: props.project, folder_id: folder.id, machine_id: folder.machine_id } : undefined;
  });
  const paired = (alias: string) => setup()?.paired.includes(alias) === true;
  const [toolsOrigin, setToolsOrigin] = createSignal<HTMLElement>();
  const [connecting, setConnecting] = createStore<Record<string, Connecting>>({});

  const toolsReason = (computer: PoolComputer): string => {
    if (computer.target === "") return tr("This computer works in its own folder.");
    if (!binding()) return tr("Project tools needs this project's folder on this Windows computer.");
    if (!computer.windows) return tr("Project tools works between Windows computers for now.");
    return "";
  };
  const modeOptions = (computer: PoolComputer): DropdownOption[] => [
    { value: "folder", label: tr("Its own project folder") },
    { value: "tools", label: tr("Project tools to %1", localHost() || tr("this computer")), disabled: !!toolsReason(computer) },
  ];

  if (!accountsPage().accounts.length) void loadAccounts();
  const accountOptions = createMemo((): DropdownOption[] => {
    const agent = rules().agent;
    const seen = new Map<string, string>();
    for (const account of accountsPage().accounts) for (const member of account.members) {
      if (agent && member.provider !== agent) continue;
      if (!seen.has(member.id)) seen.set(member.id, member.label || member.id);
    }
    return [{ value: "", label: tr("The dialog's choice") }, ...[...seen].map(([value, label]) => ({ value, label }))];
  });
  const agentOptions: DropdownOption[] = [{ value: "", label: tr("The dialog's choice") }, ...AGENTS.map((a) => ({ value: a, label: a }))];

  let modelInput!: HTMLInputElement;
  const saveModel = () => {
    const model = modelInput.value.trim().slice(0, 256);
    if (model !== rules().model) void changeAgentRules(props.project, (r) => ({ ...r, model }));
  };
  // A Project tools computer's working folder is also the project's folder there: a session
  // started in it joins the project as it starts, which Project tools needs (docs/fork-project-panel.md).
  const saveWorkspace = async (computer: PoolComputer, raw: string) => {
    const card = machineCards[computer.target];
    const style = selectedStyle(card?.platform, computer.target === "", "posix");
    const path = clean(raw.trim(), style).slice(0, 1024);
    if (path === entryFor(rules(), computer.target).workspace) return;
    await setPoolEntry(props.project, computer.target, { workspace: path });
    if (!path || !card?.host || foldersOn(computer.target).some((f) => same(clean(f.path, style), path, style))) return;
    await changeProjectFolder(props.project, { kind: "add", place: { computer: computer.target, host: card.host, machine_id: card.machine_id ?? null,
      label: computer.label, style }, path, name: "" });
    void refetch();
  };

  /** One step: the profile here, the computer in Project tools mode with its folder, and the pairing. */
  const connect = async (computer: PoolComputer) => {
    const workspace = entryFor(rules(), computer.target).workspace;
    if (!workspace || connecting[computer.target]?.busy) return;
    setConnecting(computer.target, { busy: true });
    try {
      const reply = await connectComputer(props.project, computer.target, workspace);
      setConnecting(computer.target, reply.paired ? {} : { code: reply.verification_code });
      void refetch();
    } catch (error) {
      setConnecting(computer.target, { error: typeof error === "string" ? error : error instanceof Error ? error.message : tr("The computer could not be connected.") });
    }
  };
  const changeMode = async (computer: PoolComputer, mode: PoolMode) => {
    await setPoolEntry(props.project, computer.target, { mode });
    if (mode === "tools" && !paired(computer.target) && entryFor(rules(), computer.target).workspace) void connect(computer);
  };
  const [browsing, setBrowsing] = createSignal<PoolComputer>();
  const anyTools = () => poolCandidates().some((c) => { const e = entryFor(rules(), c.target); return e.enabled && e.mode === "tools"; });

  // Pairing requests other computers sent for this project, answered right here.
  const [incoming, setIncoming] = createSignal<PairingRequest[]>([]);
  const [incomingCode, setIncomingCode] = createSignal("");
  const [incomingError, setIncomingError] = createSignal("");
  const readIncoming = async () => {
    if (!localWindows()) return;
    try {
      const reply = await projectTools.enrollment<{ requests: PairingRequest[] }>(props.project, { operation: "list" });
      setIncoming(reply.requests.filter((r) => !r.approved));
    } catch { setIncoming([]); }
  };
  createEffect(() => { void props.project; void readIncoming(); });
  const poll = setInterval(() => void readIncoming(), 5000);
  onCleanup(() => clearInterval(poll));
  const answer = async (request: PairingRequest, approve: boolean) => {
    setIncomingError("");
    try {
      await projectTools.enrollment(props.project, approve
        ? { operation: "approve", attempt: request.attempt, code: incomingCode().trim() }
        : { operation: "cancel", attempt: request.attempt });
      setIncomingCode("");
      await readIncoming();
    } catch (error) { setIncomingError(projectToolsError(error).message); }
  };

  const [permissionError, setPermissionError] = createSignal("");
  const permission = (change: { ai_access?: boolean; ssh_pairing?: boolean }) => {
    setPermissionError("");
    setProjectPermissions(props.project, change).catch((error) => setPermissionError(String(error)));
  };

  return (
    <div class="project-panel" style={{ "--entity": header() ? projectColor(header()!) : undefined }}>
      <div class="pp-head">
        <span class="pp-dot" aria-hidden="true" />
        <h1 class="ell">{header()?.name ?? props.project}</h1>
        <span class="pp-count">{tr("%1 sessions", sessions().length)}</span>
        <span class="grow" />
        <button class="btn small primary" onClick={() => void newSessionForProject(props.project)}><Icon name="plus" size={13} />{tr("New session…")}</button>
        <button class="btn small" onClick={() => { setProjectToShow(props.project); setPage("projects"); }}><Icon name="settings" size={13} />{tr("Project settings…")}</button>
        <button class="icon-btn" aria-label={tr("Close")} title={tr("Close")} onClick={() => selectProject(undefined)}><Icon name="x" size={16} /></button>
      </div>

      <Show when={incoming().length}>
        <section class="pp-section pp-incoming" aria-labelledby="pp-incoming">
          <h2 id="pp-incoming">{tr("Pairing request")}</h2>
          <For each={incoming()}>{(request) =>
            <div class="pp-incoming-row">
              <p class="pp-hint">{tr("The computer that holds %1 asks to let this computer's agents work on it through Project tools. Enter the code its project panel shows.", request.checkout)}</p>
              <span class="pp-browse">
                <TextInput class="field mono" autocomplete="off" maxLength={32} placeholder={tr("Code")} value={incomingCode()}
                  onInput={(e) => setIncomingCode(e.currentTarget.value)} />
                <button class="btn small primary" disabled={!/^[a-f0-9]{32}$/u.test(incomingCode().trim())} onClick={() => void answer(request, true)}>{tr("Pair")}</button>
                <button class="btn small" onClick={() => void answer(request, false)}>{tr("Decline")}</button>
              </span>
            </div>}
          </For>
          <Show when={incomingError()}><p role="alert" class="danger pp-hint">{incomingError()}</p></Show>
        </section>
      </Show>

      <section class="pp-section" aria-labelledby="pp-folders">
        <div class="pp-section-head">
          <h2 id="pp-folders">{tr("Folders")}</h2><span class="grow" />
          <button class="btn small ghost" onClick={() => void refetch()} title={tr("Refresh")} aria-label={tr("Refresh")}><Icon name="refresh-cw" size={13} /></button>
          <button class="btn small" onClick={() => { setProjectToShow(props.project); setPage("projects"); }}><Icon name="pencil" size={12} />{tr("Edit folders…")}</button>
        </div>
        <Show when={(folders() ?? []).length} fallback={<p class="pp-empty">{folders.loading ? tr("Loading…") : tr("This project has no folders yet.")}</p>}>
          <table class="pp-table"><tbody>
            <For each={folders()}>{(folder) =>
              <tr>
                <td class="pp-machine"><Icon name="monitor" size={13} />{folder.machine || tr("Unknown computer")}</td>
                <td class="pp-path mono ell" title={folder.path}>{folder.path}</td>
                <td class="pp-actions"><button class="btn small ghost" title={tr("New session in this folder")} aria-label={tr("New session in this folder")}
                  onClick={() => void newSessionInFolder(props.project, folder)}><Icon name="plus" size={13} /></button></td>
              </tr>}
            </For>
          </tbody></table>
        </Show>
      </section>

      <section class="pp-section" aria-labelledby="pp-pool">
        <div class="pp-section-head"><h2 id="pp-pool">{tr("Where agents run")}</h2></div>
        <p class="pp-hint">{tr("Turn computers on or off and choose how each one reaches the project. A change applies at once to the next session. A computer without the project's folder works on this computer's folder through Project tools: choose its working folder and Connect.")}</p>
        <div class="pp-pool">
          <For each={poolCandidates()}>{(computer) => {
            const entry = () => entryFor(rules(), computer.target);
            const own = () => foldersOn(computer.target);
            const tools = () => entry().mode === "tools";
            const state = () => connecting[computer.target] ?? {};
            let workspace!: HTMLInputElement;
            return <div class="pp-pool-row" classList={{ off: !entry().enabled }}>
              <button type="button" role="switch" class="switch" classList={{ on: entry().enabled }} aria-checked={entry().enabled}
                aria-label={tr("Run this project's agents on %1", computer.label)}
                onClick={() => void setPoolEntry(props.project, computer.target, { enabled: !entry().enabled })} />
              <div class="pp-pool-name">
                <span class="pp-online" classList={{ on: computer.online }} title={computer.online ? tr("Online") : tr("Offline")} />
                <b class="ell">{computer.label}</b>
                <span class="pp-sub ell">{own().length ? own().map((f) => f.path).join(", ") : tr("No project folder here")}</span>
              </div>
              <Dropdown class="field pp-mode" value={entry().mode} options={modeOptions(computer)} disabled={!entry().enabled || computer.target === ""}
                aria-label={tr("How %1 reaches the project", computer.label)} title={toolsReason(computer) || undefined}
                onChange={(mode) => void changeMode(computer, mode as PoolMode)} />
              <Show when={tools() && entry().enabled}>
                <div class="pp-tools">
                  <label>{tr("Agent's working folder on %1", computer.label)}
                    <span class="pp-browse">
                      <TextInput ref={workspace} class="field mono" value={entry().workspace} placeholder={computer.windows ? "C:\\Work\\agent" : "/home/me/agent"}
                        onBlur={() => void saveWorkspace(computer, workspace.value)} onKeyDown={(e) => { if (e.key === "Enter") void saveWorkspace(computer, workspace.value); }} />
                      <button type="button" class="btn small" disabled={!computer.online} onClick={() => setBrowsing(computer)}>{tr("Browse…")}</button>
                    </span></label>
                  <Show when={!paired(computer.target)} fallback={
                    <span class="pp-pair ok"><Icon name="check" size={12} />{tr("Connected")}</span>}>
                    <button type="button" class="btn small primary" disabled={state().busy || !entry().workspace || !computer.online}
                      title={!entry().workspace ? tr("Choose the agent's working folder first.") : undefined}
                      onClick={() => void connect(computer)}>
                      {state().busy ? tr("Connecting…") : state().code ? tr("Check") : tr("Connect")}</button>
                  </Show>
                  <Show when={!paired(computer.target) && state().code}>
                    <div class="pp-code" role="status">
                      <span>{tr("On %1, open this project in Zerus: its panel asks for this code. Enter it there, then select Check here.", computer.label)}</span>
                      <span class="pp-browse"><code class="mono">{state().code}</code>
                        <button type="button" class="btn small" onClick={() => void navigator.clipboard?.writeText(state().code ?? "")}>{tr("Copy")}</button></span>
                      <span class="pp-hint">{tr("To skip the code next time, allow pairing over SSH below.")}</span>
                    </div>
                  </Show>
                  <Show when={state().error}><p role="alert" class="danger pp-hint">{state().error}</p></Show>
                </div>
              </Show>
            </div>;
          }}</For>
        </div>
        <Show when={browsing()} keyed>{(computer) =>
          <FolderBrowserDialog computer={computer.target || computer.label} start={entryFor(rules(), computer.target).workspace}
            calls={{ list: (value, hidden) => bridge.listDirectories(computer.target, value, hidden), create: (value) => bridge.createDirectory(computer.target, value) }}
            onChoose={(path) => void saveWorkspace(computer, path)} onClose={() => setBrowsing(undefined)} />}
        </Show>
        <Show when={anyTools()}>
          <label class="pp-check"><input type="checkbox" checked={rules().autoGrant}
            onChange={(e) => { const on = e.currentTarget.checked; void changeAgentRules(props.project, (r) => ({ ...r, autoGrant: on })); }} />
            {tr("Give sessions on these computers Project tools access automatically")}</label>
        </Show>
      </section>

      <section class="pp-section" aria-labelledby="pp-access">
        <div class="pp-section-head">
          <h2 id="pp-access">{tr("Who may change this")}</h2><span class="grow" />
          <Show when={binding()}>
            <button class="btn small" onClick={(e) => setToolsOrigin(e.currentTarget)} title={tr("MCP servers, jobs, applications and session access of Project tools.")}>
              <Icon name="wrench" size={12} />{tr("Advanced Project tools…")}
            </button>
          </Show>
        </div>
        <label class="pp-check"><input type="checkbox" checked={setup()?.aiAccess ?? true}
          onChange={(e) => permission({ ai_access: e.currentTarget.checked })} />
          {tr("AI agents may read and change this project's setup (hgs project setup)")}</label>
        <label class="pp-check"><input type="checkbox" checked={setup()?.sshPairing ?? false}
          onChange={(e) => permission({ ssh_pairing: e.currentTarget.checked })} />
          {tr("Pair computers over the verified SSH connection, without a code")}</label>
        <p class="pp-hint">{tr("Only you turn these on. An agent may turn them off.")}</p>
        <Show when={permissionError()}><p role="alert" class="danger pp-hint">{permissionError()}</p></Show>
        <Show when={binding() && toolsOrigin()}>
          <Suspense><ProjectToolsDialog binding={binding()!} origin={toolsOrigin()!} sessions={sessions}
            close={() => { setToolsOrigin(undefined); void refreshProjectSetups(); }} /></Suspense>
        </Show>
      </section>

      <section class="pp-section" aria-labelledby="pp-defaults">
        <div class="pp-section-head"><h2 id="pp-defaults">{tr("New session defaults")}</h2></div>
        <div class="pp-grid">
          <label>{tr("Agent")}<Dropdown class="field" value={rules().agent} options={agentOptions}
            onChange={(agent) => void changeAgentRules(props.project, (r) => ({ ...r, agent, account: agent === r.agent ? r.account : "" }))} /></label>
          <label>{tr("Account")}<Dropdown class="field" value={rules().account} options={accountOptions()}
            onChange={(account) => void changeAgentRules(props.project, (r) => ({ ...r, account }))} /></label>
          <label>{tr("Model")}<TextInput ref={modelInput} class="field" value={rules().model} placeholder={tr("The account's default")}
            onBlur={saveModel} onKeyDown={(e) => { if (e.key === "Enter") saveModel(); }} /></label>
        </div>
      </section>
    </div>
  );
}
