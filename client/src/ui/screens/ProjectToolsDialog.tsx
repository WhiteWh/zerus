import { For, Index, Match, Show, Switch, createMemo, createSignal, onCleanup, onMount } from "solid-js";
import { Icon } from "../lib/icons";
import { TextArea, TextInput } from "../lib/TextField";
import { Dropdown, type DropdownOption } from "../lib/Dropdown";
import { tr } from "../../i18n";
import type { Session } from "../sessions/types";
import { projectTools, projectToolsError, type Collection, type Member, type PairingPrompt, type Peer, type ProjectToolsBinding, type ProjectToolsView, type Review, type WorktreeAccess, type WorktreeChoice } from "./project-tools";
import "../styles/project-tools.css";

const sections = [
  { key: "folder", field: "folders", label: () => tr("Folders") },
  { key: "mcp", field: "mcp", label: () => tr("MCP servers") },
  { key: "job", field: "jobs", label: () => tr("Jobs") },
  { key: "application", field: "applications", label: () => tr("Applications") },
] as const;

const options = (pairs: readonly (readonly [string, string])[]): DropdownOption[] =>
  pairs.map(([value, label]) => ({ value, label }));

const lines = (value: string) => value.split(/\r?\n/u).filter((line) => line.length > 0);

interface Editor {
  collection: Collection;
  member?: Member;
  launcherArguments?: readonly string[];
  revision?: string;
}

function MemberEditor(props: {
  selected: Editor; roots: DropdownOption[]; applications: DropdownOption[]; busy: boolean; invalidField?: string;
  close(): void; save(name: string, definition: Record<string, unknown>): void;
  reject(field: string): void;
}) {
  const initial = props.selected.member;
  const initialLauncherArguments = props.selected.launcherArguments ?? [];
  const [launcherArguments, setLauncherArguments] = createSignal([...initialLauncherArguments]);
  const [invalidParameters, setInvalidParameters] = createSignal(false);
  const [draft, setDraft] = createSignal({
    name: initial?.name ?? "", path: initial?.path ?? "", root: initial?.root ?? "primary",
    kind: String(initial?.transport ?? initial?.kind ?? (props.selected.collection === "mcp" ? "stdio" : (initial?.script ? "batch" : "program"))),
    program: initial?.script ?? "", url: "", args: "", timeout: String(initial?.timeout_seconds ?? 120),
    artifacts: initial?.artifacts?.join("\n") ?? "", parameters: "", mode: String(initial?.mode ?? "interactive"), binding: initial?.binding ?? "",
    image: initial?.process_name ?? "", startup: String(initial?.startup_seconds ?? 120), probe: "", probeArgs: "", probeTimeout: "2500",
    closeServer: initial?.actions?.close?.server ?? "", closeTool: initial?.actions?.close?.tool ?? "",
    restartServer: initial?.actions?.restart?.server ?? "", restartTool: initial?.actions?.restart?.tool ?? "",
    read: initial?.permissions?.read ?? false, write: initial?.permissions?.write ?? false,
    delete: initial?.permissions?.delete ?? false, disabled: initial?.disabled ?? false,
    shared: initial?.shared_with_worktrees ?? false,
    worktreeMode: initial?.worktree_http?.mode ?? "none",
    worktreeApp: initial?.worktree_http?.application ?? "",
  });
  type Draft = ReturnType<typeof draft>;
  const set = <K extends keyof Draft>(key: K, value: Draft[K]) => setDraft((old) => ({ ...old, [key]: value }));
  const launchFields: Partial<Record<keyof Draft, string>> = { image: "process_name", startup: "startup_seconds", timeout: "timeout_seconds" };
  const field = (key: keyof Draft, label: string, placeholder = "", disabled = false) => (
    <label>{label}<TextInput class="field" value={String(draft()[key])} placeholder={placeholder} maxLength={4096}
      aria-invalid={props.invalidField === (key === "program" ? (draft().kind === "batch" ? "script" : "executable") : launchFields[key] ?? key)}
      disabled={props.busy || disabled} onInput={(e) => set(key, e.currentTarget.value)} /></label>
  );
  const select = (key: "root" | "kind" | "mode" | "worktreeMode" | "worktreeApp", label: string, entries: DropdownOption[]) => (
    <label>{label}<Dropdown class="field" value={draft()[key]} options={entries} disabled={props.busy} onChange={(value) => set(key, value)} /></label>
  );
  const check = (key: "read" | "write" | "delete" | "disabled" | "shared", label: string) => (
    <label class="check"><input type="checkbox" checked={draft()[key]} disabled={props.busy} onChange={(e) => set(key, e.currentTarget.checked)} />{label}</label>
  );
  const argumentsField = (key: "args" | "probeArgs", label: string) => (
    <label>{label}<TextArea class="field mono" rows={2} maxLength={8192} value={draft()[key]} disabled={props.busy}
      aria-invalid={props.invalidField === (key === "args" ? "args" : "probe")}
      placeholder={tr("One public argument per line")} onInput={(e) => set(key, e.currentTarget.value)} /></label>
  );
  const submit = () => {
    const d = draft(), kind = props.selected.collection;
    const definition: Record<string, unknown> = {};
    if (kind === "folder") {
      if (d.name !== "primary") definition.path = d.path.trim();
      Object.assign(definition, { read: d.read, write: d.write, delete: d.delete });
      if (d.name !== "primary" && d.shared !== (initial?.shared_with_worktrees ?? false)) {
        definition.shared_with_worktrees = d.shared;
      }
    } else {
      definition.root = d.root;
      const program = d.program.trim();
      const args = lines(d.args);
      if (kind === "mcp") {
        definition.disabled = d.disabled;
        if (d.kind === "http" && d.url.trim()) definition.transport = { kind: "http", url: d.url.trim() };
        else if (d.kind === "stdio" && program) definition.transport = { kind: "stdio", command: program, ...(args.length ? { args } : {}) };
        else if (!initial || d.kind !== initial.transport) return props.reject(d.kind === "http" ? "transport" : "executable");
        if (d.kind === "http" && (d.worktreeMode !== (initial?.worktree_http?.mode ?? "none")
          || d.worktreeApp !== (initial?.worktree_http?.application ?? ""))) {
          if (d.worktreeMode === "checkout" && !d.worktreeApp && !initial?.worktree_http?.configured_routes) {
            return props.reject("worktree_http");
          }
          definition.worktree_http = d.worktreeMode === "none" ? null : d.worktreeMode === "shared"
            ? { mode: "shared" } : { mode: "checkout", application: d.worktreeApp || null };
        }
      } else if (kind === "job") {
        definition.timeout_seconds = Number(d.timeout);
        definition.artifacts = lines(d.artifacts);
        if (d.parameters.trim()) {
          try {
            const typed: unknown = JSON.parse(d.parameters);
            if (!Array.isArray(typed)) { setInvalidParameters(true); return; }
            definition.parameters = typed;
          } catch { setInvalidParameters(true); return; }
        }
        if (program) {
          if (d.kind === "batch") Object.assign(definition, { script: program, executable: null, python: null });
          else if (d.kind === "program") Object.assign(definition, { executable: program, script: null, python: null });
          else Object.assign(definition, { executable: null, script: null, python: d.kind === "inline"
            ? { mode: "inline", interpreter: program }
            : { mode: "script", interpreter: program, script: d.binding.trim() || initial?.script } });
        } else if (!initial || d.kind !== initial.kind) return props.reject(d.kind === "batch" ? "script" : "executable");
        if (args.length) definition.args = args;
      } else {
        Object.assign(definition, {
          mode: d.mode, binding: d.binding.trim() || null, process_name: d.image.trim() || null,
          startup_seconds: Number(d.startup),
        });
        if (program) Object.assign(definition, d.kind === "batch"
          ? { script: program, executable: null } : { executable: program, script: null });
        else if (!initial || d.kind !== (initial.script ? "batch" : "program")) return props.reject(d.kind === "batch" ? "script" : "executable");
        const launcherArgs = launcherArguments();
        if (d.kind === "program" && (!initial || launcherArgs.length !== initialLauncherArguments.length
          || launcherArgs.some((arg, index) => arg !== initialLauncherArguments[index]))) {
          definition.args = launcherArgs;
        }
        if (d.probe.trim()) definition.probe = { executable: d.probe.trim(), timeout_ms: Number(d.probeTimeout),
          ...(d.probeArgs ? { args: lines(d.probeArgs) } : {}) };
        const actions: Record<string, unknown> = {};
        for (const [name, server, tool] of [["close", d.closeServer, d.closeTool], ["restart", d.restartServer, d.restartTool]]) {
          if (server.trim() && tool.trim()) actions[name] = { server: server.trim(), tool: tool.trim() };
          else if (server.trim() || tool.trim()) return props.reject("actions");
        }
        definition.actions = actions;
      }
    }
    if (d.name.trim()) props.save(d.name.trim(), definition);
    else props.reject("name");
  };
  return <form class="project-tools-editor" onSubmit={(e) => { e.preventDefault(); submit(); }}>
    <div class="project-tools-fields">
      {field("name", tr("Name"), tr("Logical name"), !!initial)}
      <Switch>
        <Match when={props.selected.collection === "folder"}>
          {field("path", tr("Folder"), tr("Absolute folder path"), draft().name === "primary")}
          <div class="row">{check("read", tr("Read"))}{check("write", tr("Write"))}{check("delete", tr("Delete"))}</div>
          <Show when={draft().name !== "primary"}>{check("shared", tr("Share with worktrees"))}</Show>
        </Match>
        <Match when={props.selected.collection === "mcp"}>
          {select("root", tr("Root"), props.roots)}
          {select("kind", tr("Transport"), options([["stdio", tr("Stdio")], ["http", tr("Streamable HTTP")]]))}
          <Show when={draft().kind === "stdio"} fallback={<>
            {field("url", tr("Endpoint URL"), initial?.endpoint ?? tr("HTTPS or loopback HTTP endpoint"))}
            {select("worktreeMode", tr("Worktree endpoint"), options([["none", tr("No worktree route")],
              ["shared", tr("Shared service")], ["checkout", tr("Checkout route")]]))}
            <Show when={draft().worktreeMode === "checkout"}>
              {select("worktreeApp", tr("Discover endpoint from application"), [
                { value: "", label: tr("Configured routes only") }, ...props.applications,
              ])}
              <Show when={initial?.worktree_http?.configured_routes}>
                <span class="muted">{tr("%1 configured checkout routes", initial?.worktree_http?.configured_routes ?? 0)}</span>
              </Show>
            </Show>
          </>}>
            {field("program", tr("Executable"), initial?.command ?? tr("Absolute executable path"))}
            {argumentsField("args", tr("Arguments"))}
          </Show>
          {check("disabled", tr("Disabled"))}
        </Match>
        <Match when={props.selected.collection === "job"}>
          {select("root", tr("Root"), props.roots)}
          {select("kind", tr("Recipe"), options([["program", tr("Executable")], ["batch", tr("Batch script")], ["script", tr("Registered Python script")], ["inline", tr("Owner-enabled inline Python")]]))}
          {field("program", draft().kind === "batch" ? tr("Relative script") : draft().kind === "program" ? tr("Executable") : tr("Python interpreter"),
            initial ? tr("Leave blank to retain the registered program") : tr("Program or script path"))}
          <Show when={draft().kind === "script"}>{field("binding", tr("Relative Python script"), initial?.script ?? "")}</Show>
          {argumentsField("args", tr("Arguments"))}
          {field("timeout", tr("Timeout in seconds"))}
          <label>{tr("Typed parameters (JSON)")}<TextArea class="field mono" rows={2} maxLength={8192}
            value={draft().parameters} disabled={props.busy} aria-invalid={invalidParameters()}
            placeholder='[{"name":"run","kind":{"type":"string"}}]'
            onInput={(event) => { set("parameters", event.currentTarget.value); setInvalidParameters(false); }} /></label>
          <Show when={initial?.parameters?.length}><p class="muted">{tr("Registered parameters")} {initial!.parameters!.map((parameter) => parameter.name + " (" + parameter.type + ")").join(", ")}</p></Show>
          <Show when={invalidParameters()}><p role="alert" class="danger">{tr("Enter an array of typed parameters.")}</p></Show>
          <label>{tr("Artifact paths")}<TextArea class="field mono" rows={2} value={draft().artifacts} maxLength={8192}
            onInput={(event) => set("artifacts", event.currentTarget.value)} /></label>
        </Match>
        <Match when={props.selected.collection === "application"}>
          {select("root", tr("Root"), props.roots)}
          {select("mode", tr("Desktop mode"), options([["interactive", tr("Interactive desktop")], ["headless", tr("Headless")]]))}
          {select("kind", tr("Launcher"), options([["program", tr("Executable")], ["batch", tr("Batch script")]]))}
          {field("program", draft().kind === "batch" ? tr("Relative script") : tr("Executable"), initial ? tr("Leave blank to retain the launcher") : "")}
          <Show when={draft().kind === "program"}>
            <fieldset class="project-tools-launcher-arguments">
              <legend>{tr("Launcher arguments")}</legend>
              <Index each={launcherArguments()}>{(argument, index) =>
                <div class="row project-tools-argument">
                  <label>{tr("Argument %1", index + 1)}
                    <TextArea class="field mono" rows={1} maxLength={4096}
                      value={argument()} disabled={props.busy} aria-invalid={props.invalidField === "args"}
                      onInput={(event) => {
                        const value = event.currentTarget.value;
                        setLauncherArguments((previous) => previous.map((arg, at) => at === index ? value : arg));
                      }} />
                  </label>
                  <button type="button" class="btn small" aria-label={tr("Remove argument %1", index + 1)}
                    disabled={props.busy}
                    onClick={() => setLauncherArguments((previous) => previous.filter((_, at) => at !== index))}>
                    {tr("Remove")}
                  </button>
                </div>
              }</Index>
              <div class="row">
                <button type="button" class="btn small" disabled={props.busy || launcherArguments().length >= 24}
                  onClick={() => setLauncherArguments((previous) => [...previous, ""])}>{tr("Add argument")}</button>
                <Show when={launcherArguments().length > 0}>
                  <button type="button" class="btn small" disabled={props.busy}
                    onClick={() => setLauncherArguments([])}>{tr("Clear arguments")}</button>
                </Show>
              </div>
            </fieldset>
          </Show>
          {field("binding", tr("Checkout binding"))}
          {field("image", tr("Process image name"))}
          {field("startup", tr("Startup window in seconds"))}
          {field("probe", tr("Readiness probe executable"), initial ? tr("Leave blank to retain the probe") : "")}
          {argumentsField("probeArgs", tr("Probe arguments"))}
          {field("probeTimeout", tr("Probe timeout in milliseconds"))}
          {field("closeServer", tr("Close MCP server"))}{field("closeTool", tr("Close tool"))}
          {field("restartServer", tr("Restart MCP server"))}{field("restartTool", tr("Restart tool"))}
        </Match>
      </Switch>
    </div>
    <Show when={initial?.private_options}><p class="muted">{tr("Private launch options are stored on this computer. Use reviewed import to replace credentials.")}</p></Show>
    <div class="row"><span class="grow" /><button type="button" class="btn" onClick={props.close}>{tr("Cancel")}</button><button class="btn primary" type="submit" disabled={props.busy}>{tr("Save registration")}</button></div>
  </form>;
}

function Scope(props: { view: ProjectToolsView; worktree?: WorktreeAccess }) {
  return <dl class="project-tools-scope">
    <dt>{tr("Project")}</dt><dd>{props.view.project_name}</dd>
    <dt>{tr("Computer")}</dt><dd>{props.view.computer}</dd>
    <dt>{tr("Checkout")}</dt><dd class="mono">{props.worktree?.checkout ?? props.view.checkout}</dd>
    <Show when={props.worktree?.owned}><dt>{tr("Ownership")}</dt><dd>{tr("Zerus-owned worktree")}</dd></Show>
    <For each={sections}>{(section) => <><dt>{section.label()}</dt><dd>
      {(props.view.profile?.[section.field] ?? []).map((entry) => section.key === "folder"
        ? entry.name + " (" + [entry.permissions?.read && tr("Read"), entry.permissions?.write && tr("Write"), entry.permissions?.delete && tr("Delete")].filter(Boolean).join(", ") + ")"
        : entry.name + (entry.disabled ? " (" + tr("Disabled") + ")" : section.key === "mcp"
          ? " (" + (entry.fixed_tool ?? tr("all published tools")) + ")" : "")).join(", ") || tr("None")}
    </dd></>}</For>
    <Show when={props.view.unavailable}>{(unavailable) => <>
      <dt>{tr("Unavailable registrations")}</dt><dd>{Object.values(unavailable()).flat().join(", ")}</dd>
    </>}</Show>
  </dl>;
}

export default function ProjectToolsDialog(props: {
  binding: ProjectToolsBinding; sessions: () => readonly Session[]; origin: HTMLElement; close(): void;
}) {
  const [view, setView] = createSignal<ProjectToolsView>();
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<ReturnType<typeof projectToolsError>>();
  const [tab, setTab] = createSignal<Collection | "access">("folder");
  const [editor, setEditor] = createSignal<Editor>();
  const [approval, setApproval] = createSignal<Review>();
  const [peerAlias, setPeerAlias] = createSignal("");
  const [pairing, setPairing] = createSignal<PairingPrompt>();
  const [query, setQuery] = createSignal("");
  const [selected, setSelected] = createSignal("");
  const [worktree, setWorktree] = createSignal("project");
  const [worktrees, setWorktrees] = createSignal<WorktreeChoice[]>();
  const [status, setStatus] = createSignal("");
  let dialog!: HTMLDialogElement;
  let disposed = false;
  let editGeneration = 0;

  const work = async <T,>(call: () => Promise<T>, done: (result: T) => void) => {
    if (busy()) return;
    setBusy(true); setError(undefined); setStatus("");
    try { const result = await call(); if (!disposed) done(result); }
    catch (failure) { if (!disposed) setError(projectToolsError(failure)); }
    finally { if (!disposed) setBusy(false); }
  };
  const read = () => void work(() => projectTools.request(props.binding, { operation: "show" }), setView);
  const write = (action: Record<string, unknown>, message?: string) => void work(
    () => projectTools.request(props.binding, { revision: view()?.revision, ...action }),
    (result) => { setView(result); setEditor(undefined); if (message) setStatus(message); },
  );
  const closeEditor = () => { editGeneration++; setEditor(undefined); setError(undefined); };
  const selectTab = (next: Collection | "access") => { closeEditor(); setTab(next); };
  const edit = (collection: Collection, member: Member) => {
    const generation = ++editGeneration;
    if (collection !== "application") {
      setError(undefined);
      setEditor({ collection, member });
      return;
    }
    const revision = view()?.revision;
    if (!revision) {
      setError(projectToolsError({ operation: "edit_application", detail: { reason: "file_conflict" } }));
      return;
    }
    void work(() => projectTools.editApplication(props.binding, revision, member.name), ({ args }) => {
      if (generation === editGeneration && tab() === collection && view()?.revision === revision) {
        setEditor({ collection, member, launcherArguments: args, revision });
      }
    });
  };
  const pair = (target: Peer) => void work(
    () => projectTools.request<ProjectToolsView & { pending_pairing?: PairingPrompt }>(props.binding, {
      operation: "pair", revision: view()?.revision, peer: { alias: target.alias, machine_id: target.machine_id },
    }),
    ({ pending_pairing, ...result }) => {
      setView(result); setPairing(pending_pairing);
      if (!pending_pairing) setStatus(tr("Pairing verified on both computers."));
    },
  );
  const cancelPair = (target: Peer) => void work(
    () => projectTools.request(props.binding, {
      operation: "cancel_pair", revision: view()?.revision, attempt: pairing()?.attempt,
      peer: { alias: target.alias, machine_id: target.machine_id },
    }),
    (result) => { setView(result); setPairing(undefined); setStatus(tr("Pairing cancelled.")); },
  );
  const closeReview = () => { const review = approval(); if (review) void projectTools.cancel(review.token); setApproval(undefined); };
  const close = () => { if (!busy()) { closeReview(); props.close(); } };
  onMount(() => { dialog.showModal(); read(); });
  onCleanup(() => { disposed = true; closeReview(); dialog.close(); queueMicrotask(() => props.origin.isConnected && props.origin.focus()); });
  const section = () => sections.find((item) => item.key === tab());
  const members = () => { const key = section()?.field; return (key && view()?.profile?.[key]) || []; };
  const rootOptions = () => options((view()?.profile?.folders ?? []).map((root) => [root.name, root.name]));
  const peer = () => view()?.peers.find((value) => value.alias === peerAlias());
  const candidates = createMemo(() => props.sessions().filter((session) => session.computer === peer()?.alias
    && session.runId && session.sessionId && !session.archiveId
    && (session.name + "\n" + session.title).toLowerCase().includes(query().trim().toLowerCase())).slice(0, 100));
  const run = () => candidates().find((session) => session.key === selected());
  const findWorktrees = () => void work(
    () => projectTools.request<{ worktrees: WorktreeChoice[] }>(props.binding, { operation: "worktrees", revision: view()?.revision }),
    (result) => {
      setWorktrees(result.worktrees);
      if (worktree() !== "project" && !result.worktrees.some((choice) => choice.id === worktree())) setWorktree("");
    },
  );
  const grant = () => {
    const session = run();
    if (!session || !worktree()) return;
    void work(() => projectTools.request<Review>(props.binding, {
      operation: "review_grant", revision: view()?.revision,
      selection: { alias: session.computer, key: session.catalogKey, run: session.runId },
      ...(worktree() !== "project" ? { worktree: worktree() } : {}),
    }), setApproval);
  };

  return <dialog ref={dialog} class="dlg su-dlg project-tools" aria-labelledby="project-tools-title"
    onCancel={(event) => { event.preventDefault(); close(); }}>
    <div class="dlg-head"><Icon name="wrench" size={18} class="accent" /><h2 id="project-tools-title">{tr("Project tools")}</h2><span class="grow" /><button class="icon-btn" aria-label={tr("Close")} disabled={busy()} onClick={close}><Icon name="x" size={16} /></button></div>
    <div class="dlg-body project-tools-body">
      <Show when={error()}>{(failure) => <p role="alert" class="danger">{failure().message}</p>}</Show>
      <Show when={status()}><p role="status">{status()}</p></Show>
      <Show when={approval()} keyed>{(review) => <section aria-label={tr("Review project tool access")}>
        <h3>{review.session ? tr("Review session access") : tr("Review imported profile")}</h3>
        <Scope view={(review.view ?? review.preview)!} worktree={review.worktree} />
        <Show when={review.session}>{(session) => <dl class="project-tools-scope">
          <dt>{tr("Peer computer")}</dt><dd>{review.origin}</dd>
          <dt>{tr("Session")}</dt><dd>{session().name}</dd><dt>{tr("Exact run")}</dt><dd class="mono">{session().run_id}</dd>
        </dl>}</Show>
        <div class="row"><button class="btn" disabled={busy()} onClick={closeReview}>{tr("Cancel")}</button>
          <button class="btn primary" disabled={busy()} onClick={() => {
            setApproval(undefined);
            void work(() => projectTools.confirm(review.token), (result) => { setView(result); setStatus(review.session ? tr("Session access granted.") : tr("Profile imported.")); });
          }}>{review.session ? tr("Grant access to this run") : tr("Import reviewed profile")}</button></div>
      </section>}</Show>
      <Show when={!approval()}>
        <Show when={view()} fallback={<Show when={busy()}><p role="status">{tr("Checking the selected checkout?")}</p></Show>}>{(current) => <>
          <h3>{current().project_name}</h3>
          <dl class="project-tools-scope"><dt>{tr("Computer")}</dt><dd>{current().computer}</dd>
            <dt>{tr("Checkout")}</dt><dd class="mono">{current().checkout}</dd></dl>
          <Show when={current().profile} fallback={<p>{tr("This checkout has no project tool profile.")}</p>}>
            <nav class="row project-tools-tabs" aria-label={tr("Project tool capabilities")}>
              <For each={sections}>{(item) => <button class="btn small" aria-pressed={tab() === item.key} onClick={() => selectTab(item.key)}>{item.label()}</button>}</For>
              <button class="btn small" aria-pressed={tab() === "access"} onClick={() => selectTab("access")}>{tr("Session access")}</button>
            </nav>
            <Show when={section()} keyed>{(active) => <section aria-label={active.label()}>
              <Show when={editor()} keyed fallback={<>
                <ul class="project-tools-list"><For each={members()}>{(member) => <li>
                  <div class="grow"><strong>{member.name}</strong><span class="muted">{member.path ?? member.endpoint ?? member.command ?? member.script ?? member.binding ?? member.root}</span></div>
                  <Show when={member.permissions}>{(perms) => <span>{[perms().read && tr("Read"), perms().write && tr("Write"), perms().delete && tr("Delete")].filter(Boolean).join(", ")}</span>}</Show>
                  <Show when={member.disabled}><span class="muted">{tr("Disabled")}</span></Show>
                  <button class="btn small" disabled={busy()} onClick={() => edit(active.key, member)}>{tr("Edit")}</button>
                  <button class="btn small" disabled={busy()} onClick={() => write({ operation: "remove", collection: active.key, name: member.name })}>{tr("Revoke")}</button>
                </li>}</For></ul>
                <button class="btn" disabled={busy()} onClick={() => setEditor({ collection: active.key })}>{tr("Add registration")}</button>
              </>}>{(selectedEditor) => <MemberEditor selected={selectedEditor} roots={rootOptions()} busy={busy()} invalidField={error()?.field}
                applications={options((current().profile?.applications ?? []).map((app) => [app.name, app.name]))}
                close={closeEditor}
                reject={(field) => setError(projectToolsError({ operation: "set", detail: { reason: "invalid_request", field } }))}
                save={(name, definition) => write({ operation: "set", collection: selectedEditor.collection, name, definition,
                  ...(selectedEditor.revision ? { revision: selectedEditor.revision } : {}),
                })} />}</Show>
            </section>}</Show>
            <Show when={tab() === "access"}>
              <div class="project-tools-fields">
                <label>{tr("Peer computer")}<Dropdown class="field" value={peerAlias()} disabled={busy()}
                  options={options(current().peers.map((candidate) => [candidate.alias, candidate.alias]))}
                  onChange={(id) => { setPeerAlias(id); setPairing(undefined); setSelected(""); }} /></label>
                <Show when={peer()}>{(target) => <div class="row">
                  <span>{target().paired ? tr("Pairing saved") : pairing() ? tr("Verification pending") : target().legacy_pair ? tr("Fixed tool pairing") : tr("Unpaired")}</span>
                  <button class="btn" disabled={busy()} onClick={() => pair(target())}>{target().paired ? tr("Verify pairing") : pairing() ? tr("Check pairing") : target().legacy_pair ? tr("Upgrade pairing") : tr("Pair computer")}</button>
                  <Show when={!target().paired && (pairing() || error()?.message)}>
                    <button class="btn small" disabled={busy()} onClick={() => cancelPair(target())}>{tr("Cancel pairing")}</button>
                  </Show>
                </div>}</Show>
                <Show when={pairing()}>{(pending) => <section aria-label={tr("Pairing verification code")}>
                  <p>{tr("On the receiving computer, open this project’s Incoming Project tools pairings and enter this code. Then select Check pairing here.")}</p>
                  <p><code class="mono">{pending().verification_code}</code></p>
                  <p class="muted">{tr("Expires at %1", new Date(pending().expires_at * 1000).toLocaleTimeString())}</p>
                </section>}</Show>
                <Show when={peer()?.paired}>
                  <label>{tr("Find a session")}<TextInput class="field" type="search" value={query()} onInput={(event) => { setQuery(event.currentTarget.value); setSelected(""); }} /></label>
                  <label>{tr("Exact session run")}<Dropdown class="field" value={selected()} options={options(candidates().map((s) => [s.key, s.name + " ? " + s.runId]))} onChange={setSelected} /></label>
                  <Show when={worktrees()}>{(available) => <label>{tr("Checkout for this run")}
                    <Dropdown class="field" disabled={busy()} value={worktree()} onChange={setWorktree}
                      options={options([["project", tr("Project checkout")], ...available().map((choice) =>
                        [choice.id, choice.branch ? choice.checkout + " (" + choice.branch + ")" : choice.checkout] as const)])} />
                  </label>}</Show>
                  <div class="row">
                    <button class="btn" disabled={busy()} onClick={findWorktrees}>{worktrees() ? tr("Refresh worktrees") : tr("Find worktrees")}</button>
                    <button class="btn" disabled={!run() || !worktree() || busy()} onClick={grant}>{tr("Review access")}</button>
                  </div>
                </Show>
              </div>
              <ul class="project-tools-list"><For each={current().grants}>{(session) => <li><div class="grow">
                <strong>{session.name}</strong><span class="mono">{session.run_id}</span>
                <Show when={session.worktree}>{(scope) => <span class="mono">{scope().checkout}</span>}</Show></div>
                <button class="btn small" disabled={busy()} onClick={() => write({ operation: "revoke", session: {
                  machine_id: session.machine_id, name: session.name, run_id: session.run_id,
                } }, tr("Session access revoked."))}>{tr("Revoke access")}</button>
              </li>}</For></ul>
            </Show>
          </Show>
        </>}</Show>
      </Show>
    </div>
    <div class="dlg-foot"><Show when={!approval()}><button class="btn" disabled={busy()} onClick={read}>{tr("Refresh")}</button>
      <button class="btn" disabled={busy() || !view()} onClick={() => void work(() => projectTools.importProfile(props.binding), (review) => {
        if (review) { closeEditor(); setApproval(review); }
      })}>{tr("Review profile import?")}</button>
      <Show when={view() && !view()?.profile}><button class="btn primary" disabled={busy()} onClick={() => write({ operation: "create" })}>{tr("Create profile")}</button></Show>
    </Show><span class="grow" /><button class="btn" disabled={busy()} onClick={close}>{tr("Close")}</button></div>
  </dialog>;
}
