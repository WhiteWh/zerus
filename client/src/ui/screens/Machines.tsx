import { rememberList, viewSlot, type ListPosition } from "../view-memory";
import { CatalogHeader, CatalogSidebar } from "../components/CatalogSidebar";
import { CatalogSearch } from "../components/CatalogSearch";
import { TextInput } from "../lib/TextField";
import { Index, Show, Suspense, createEffect, createMemo, createSignal, lazy, on, onCleanup, splitProps, type JSX } from "solid-js";
import { Icon } from "../lib/icons";
import { OS_NAME } from "../lib/os-icons";
import { MachineTile, type MachineState } from "../components/MachineTile";
import { MachineLabel } from "../components/MachineLabel";
import { Actions, Lines, Spinner, Status } from "../components/Status";
const MachineColorDialog = lazy(() => import("./MachineColorDialog"));
const MachineSetupDialog = lazy(() => import("./MachineSetupDialog"));
const MachineConnectionDialog = lazy(() => import("./MachineConnectionDialog"));
import { machineEditor as editor, NEW_MACHINE } from "../../store/machineEditor";
import { tr, trNoop } from "../../i18n";
import type { MachineMeta, MachineRow } from "../../types";
import { catalog } from "../../store/catalog";
import { machineCards, machinesPage, requestedMachine, resolveMachine, setRequestedMachine, testConnection, hostTest, testHost } from "../../store/machines";
import { MachinesPhones } from "./settings/Mobile";
import { targetAccountMachine } from "../../store/accounts";
import { connectionOf, osOf } from "../../store/overview";
import { settingsLoaded } from "../../store/settings";
import { setMachineFilter, setPage } from "../../store/ui";
import { machineSetupEditor as setup } from "../../store/machineSetup";
import { LOCAL, hostTestLine, localState, machineKey, peerState, placeholders, summary, testEnabled, type LocalState, type PeerState } from "./machines-ui";
import { ReconnectSchedule, ReconnectStatus } from "./MachineReconnect";

// Machines (MachinesPage.cpp), ported from design/webui/src/screens/Machines.tsx:
// this computer and the saved peers of `hgs machine ls`, each with its stream
// state, and an editor with the Zerus overrides and the effective SSH
// connection. Connection writes and terminal launches keep the CLI revision
// guard; setup and local enablement require their own explicit confirmation.

const selected = editor.selected;
const busy = () => editor.busy() || setup.busy();
const editingLocked = () => editor.editingLocked() || setup.busy();
const setSelected: typeof editor.choose = (...args) => { if (!setup.busy()) editor.choose(...args); };

/** Keep native commands locked during a list refresh without flashing
 * every enabled button or brightening controls that were already disabled. */
function ConnectionButton(props: JSX.ButtonHTMLAttributes<HTMLButtonElement>) {
  const [state, button] = splitProps(props, ["disabled"]);
  return <button {...button} disabled={state.disabled || busy()}
    data-refresh-lock={!state.disabled && busy() && !editingLocked() ? "" : undefined} />;
}

function MetaLine(props: { meta: MachineMeta }) {
  return (
    <span class="mach-meta tabular parts">
      <Show when={osOf(props.meta.platform)}>{(os) => <span>{OS_NAME[os()]}</span>}</Show>
      <Show when={props.meta.hgs_version}><span>hgs {props.meta.hgs_version}</span></Show>
    </span>
  );
}

function MachineCard(props: { selection: string; alias: string; line: string; tile: MachineState; meta: MachineMeta | undefined; showMeta: boolean; offline: boolean }) {
  const on = () => selected() === props.selection;
  return (
    <button class="mach-card" data-view-key={props.selection} classList={{ on: on(), offline: props.offline }} aria-current={on()} disabled={editingLocked()} onClick={() => setSelected(props.selection)}>
      <MachineTile os={osOf(props.meta?.platform)} state={props.tile} />
      <span class="mach-col">
        <span class="row"><MachineLabel alias={props.alias} /></span>
        <span class="mach-state">{props.line}</span>
        <Show when={props.showMeta && props.meta}>{(m) => <MetaLine meta={m()} />}</Show>
      </span>
    </button>
  );
}

function Field(props: { label: string; id: string; children: JSX.Element }) {
  return (
    <div class="form-row mach-form-row">
      <label for={props.id}>{tr(props.label)}</label>
      <div class="col" style={{ gap: "4px" }}>{props.children}</div>
    </div>
  );
}

function Editor(props: { local: LocalState; peers: { row: MachineRow; state: PeerState }[] }) {
  const view = machinesPage;
  const isLocal = () => selected() === LOCAL;
  const wsl = () => editor.draft().transport === "wsl-local";
  const peer = () => props.peers.find((p) => p.row.alias === selected());
  const row = () => peer()?.row;
  const name = () => (isLocal() ? props.local.name : editor.isNew() ? tr("New machine") : selected());
  const draft = editor.draft;
  const effective = editor.effective;
  const resolving = () => view().effective?.alias !== selected() || !!view().effective?.pending;
  const check = () => (view().check?.alias === selected() ? view().check : null);
  const setupResult = () => setup.result()?.target === selected() ? setup.result() : undefined;
  const setupCheck = () => setupResult()?.followup ? check() : null;
  const runCheck = () => {
    if (!testEnabled(selected(), view())) return;
    editor.clearNotice();
    setup.clearResult(selected());
    void testConnection(selected());
  };
  // On first visit, don't paint generic examples for a frame before the
  // inherited values arrive. Drafts still use the ordinary editing hints.
  const hint = createMemo(() => !draft().dirty && row() && !effective()
    ? undefined : placeholders(draft().dirty ? null : effective(), selected()));
  const [colorEditor, setColorEditor] = createSignal<{ alias: string; origin: HTMLElement }>();
  // Translate only the fixed connection hints emitted by views/machines.rs.
  const sourceHint = () => {
    const source = row()?.origin;
    if (!source) return tr("Enter an SSH alias or a name for this machine. Blank fields use your SSH configuration.");
    return source
      .replace("This alias comes from HGS configuration. ", tr("This alias comes from HGS configuration. "))
      .replace("SSH supplies inherited values from your OpenSSH configuration and defaults. Fields below are Zerus overrides; blank fields keep the inherited value.", tr("Blank fields use your SSH configuration. Changes here apply only to Zerus."))
      .replace(" HGS_PEERS in the environment overrides the list of monitored machines.", tr(" HGS_PEERS in the environment overrides the list of monitored machines."));
  };
  const aliasError = () => {
    if (!draft().alias) return;
    if (editor.duplicate()) return tr("This machine name is already in use.");
    if (!editor.validAlias()) return tr("Use letters A–Z, digits, dots, underscores or hyphens. The first character cannot be a hyphen.");
  };
  return (
    <div class="catalog-content mach-editor">
      <Suspense><Show when={setup.prompt()} keyed>{prompt => <MachineSetupDialog prompt={prompt} />}</Show></Suspense>
      <Suspense><Show when={editor.prompt()} keyed>{prompt => <MachineConnectionDialog prompt={prompt} close={editor.cancel} confirm={editor.confirm} />}</Show></Suspense>
      <Suspense><Show when={colorEditor()} keyed>{color => <MachineColorDialog alias={color.alias} origin={color.origin} close={() => setColorEditor(undefined)} />}</Show></Suspense>
      <div class="catalog-title mach-title">
        <h2><Show when={!editor.isNew()} fallback={name()}><MachineLabel alias={name()} /></Show></h2>
        <Show when={!editor.isNew()}>
          <div class="catalog-actions">
            <button class="btn" disabled={!settingsLoaded() || !name()} onClick={event => setColorEditor({ alias: name(), origin: event.currentTarget })}>
              <Icon name="palette" size={14} />{tr("Label color…")}
            </button>
            <Show when={row()}>
              <ConnectionButton class="btn catalog-remove" disabled={draft().dirty || !draft().revision} onClick={editor.remove}>
                <Icon name="trash" size={14} />{tr("Remove from Zerus")}
              </ConnectionButton>
            </Show>
          </div>
        </Show>
      </div>
      <Show when={!editor.isNew()}>
        <section class="catalog-box mach-section">
          <Show when={isLocal() || row()?.enabled} fallback={<strong>{tr("Disabled")}</strong>}>
            <ReconnectStatus computer={isLocal() ? "" : selected()} />
          </Show>
          <Show when={isLocal()}>
            <p class="muted mach-origin">{props.local.origin}</p>
            <Show when={props.local.sessionHost}><p class="mach-host">{props.local.sessionHost}</p></Show>
          </Show>
          <Actions>
            <Show when={!(isLocal() && props.local.console)}>
              <button class="btn" disabled={editingLocked()} onClick={() => { setMachineFilter([name()]); setPage("sessions"); }}>
                <Icon name="rows-3" size={13} />{tr("View sessions")}
              </button>
              <button class="btn" disabled={editingLocked()} onClick={() => { targetAccountMachine(isLocal() ? "" : selected()); setPage("accounts"); }}>
                <Icon name="user-round-cog" size={13} />{tr("Agent accounts…")}
              </button>
            </Show>
            <Show when={isLocal() && props.local.testHost}>
              <button class="btn" disabled={!!hostTest()?.busy} title={tr("Ask the session host on this computer whether it answers")} onClick={() => void testHost()}>{tr("Test session host")}</button>
            </Show>
            <Show when={isLocal() && props.local.canEnable}>
              <ConnectionButton class="btn primary" disabled={!setup.canEnable()} title={tr("Run agents on this computer too. Zerus stages the HGS CLI and a session host in your user profile.")} onClick={() => setup.open("enable")}>{tr("Enable local sessions")}</ConnectionButton>
            </Show>
            <Show when={!isLocal()}>
              <ConnectionButton class="btn" disabled={draft().dirty || !row() || !view().loaded} onClick={runCheck}><Icon name="plug" size={13} />{tr("Test connection")}</ConnectionButton>
              <ConnectionButton class="btn" disabled={draft().dirty || !draft().revision} onClick={() => void editor.openSsh()}><Icon name="square-terminal" size={13} />{wsl() ? tr("Open WSL terminal") : tr("Open SSH terminal")}</ConnectionButton>
              <ConnectionButton class="btn" disabled={draft().dirty || !draft().revision} onClick={() => setup.open("install")}><Icon name="download" size={13} />{tr("Install / update HGS…")}</ConnectionButton>
            </Show>
          </Actions>
          <Show when={hostTest()}>{(t) => (
            <Status kind={t().busy ? "busy" : t().error || t().test?.host.state !== "running" ? "error" : "muted"}>
              <Lines text={t().busy ? tr("Testing the session host…") : t().error ? tr("The session host did not answer: %1", t().error!) : hostTestLine(t().test!)} />
            </Status>
          )}</Show>
          <Show when={!editor.notice() && setupResult()}>{(r) => <Status kind={(setupCheck()?.error ?? r().error) ? "error" : setup.busy() || setupCheck()?.pending ? "busy" : "muted"}><Lines text={setupCheck()?.text ?? r().text} /></Status>}</Show>
          <Show when={!editor.notice() && !setupResult() && check()}>{(c) => <Status kind={c().pending ? "busy" : c().error ? "error" : "muted"}><Lines text={c().text} /></Status>}</Show>
          <Show when={setupResult()?.output}><pre class="mach-log" aria-label={tr("Setup output")}>{setupResult()!.output}</pre></Show>
        </section>
      </Show>
      <Show when={!isLocal()}>
        <section class="catalog-box mach-section">
          <h3>{tr("SSH connection")}</h3>
          <p class="muted mach-origin">{sourceHint()}</p>
          <Show when={editor.isNew()}>
            <Field label={trNoop("Name / SSH alias")} id="mach-alias">
              <TextInput historyKey={selected()} id="mach-alias" class="field" value={draft().alias} placeholder={tr("e.g. studio-mac")} maxLength={80} disabled={editingLocked()} aria-invalid={!!aliasError()} aria-describedby={aliasError() ? "mach-alias-error" : undefined} onInput={(e) => editor.edit("alias", e.currentTarget.value)} />
              <Show when={editor.duplicate()}><span class="danger hint">{tr("This name already exists. Select the machine in the list to edit it.")}</span></Show>
              <Show when={aliasError()}>{error => <span class="danger hint" id="mach-alias-error">{error()}</span>}</Show>
            </Field>
          </Show>
          <Field label={trNoop("Connection type")} id="mach-transport">
            <select id="mach-transport" class="field" value={draft().transport} disabled={editingLocked()}
              onChange={(e) => editor.setTransport(e.currentTarget.value === "wsl-local" ? "wsl-local" : "ssh")}>
              <option value="ssh">{tr("SSH")}</option>
              <option value="wsl-local">{tr("Local WSL (Windows)")}</option>
            </select>
          </Field>
          <Show when={wsl()}>
            <Field label={trNoop("WSL distribution")} id="mach-wsl-distribution">
              <TextInput historyKey={selected()} id="mach-wsl-distribution" class="field" value={draft().wsl?.distribution ?? ""} disabled={editingLocked()} onInput={(e) => editor.editWsl("distribution", e.currentTarget.value)} />
            </Field>
            <Field label={trNoop("WSL user")} id="mach-wsl-user">
              <TextInput historyKey={selected()} id="mach-wsl-user" class="field" value={draft().wsl?.user ?? ""} disabled={editingLocked()} onInput={(e) => editor.editWsl("user", e.currentTarget.value)} />
            </Field>
            <Field label={trNoop("Linux HGS executable")} id="mach-wsl-hgs">
              <TextInput historyKey={selected()} id="mach-wsl-hgs" class="field mono" placeholder={tr("Absolute Linux path to this fork's hgs")} value={draft().wsl?.hgs_path ?? ""} disabled={editingLocked()} onInput={(e) => editor.editWsl("hgs_path", e.currentTarget.value)} />
            </Field>
          </Show>
          <Show when={!wsl()}>
            <Field label={trNoop("Hostname / IP")} id="mach-host">
              <TextInput historyKey={selected()} id="mach-host" class="field" placeholder={hint()?.hostname} value={draft().hostname} disabled={editingLocked()} onInput={(e) => editor.edit("hostname", e.currentTarget.value)} />
            </Field>
            <Field label={trNoop("SSH user")} id="mach-user">
              <TextInput historyKey={selected()} id="mach-user" class="field" placeholder={hint()?.user} value={draft().user} disabled={editingLocked()} onInput={(e) => editor.edit("user", e.currentTarget.value)} />
            </Field>
            <Field label={trNoop("Port")} id="mach-port">
              <TextInput historyKey={selected()} id="mach-port" class="field tabular mach-port" placeholder={hint()?.port} inputmode="numeric" aria-invalid={!editor.validPort()} aria-describedby={!editor.validPort() ? "mach-port-error" : undefined} value={draft().port} disabled={editingLocked()} onInput={(e) => editor.edit("port", e.currentTarget.value)} />
              <Show when={!editor.validPort()}><span class="danger hint" id="mach-port-error">{tr("Enter a port from 1 to 65535, or leave it blank for SSH defaults.")}</span></Show>
            </Field>
            <Field label={trNoop("Private key path")} id="mach-key">
              <div class="row">
                <TextInput historyKey={selected()} id="mach-key" class="field mono grow" placeholder={hint()?.key} value={draft().identity_file} disabled={editingLocked()} onInput={(e) => editor.edit("identity_file", e.currentTarget.value)} />
                <ConnectionButton class="btn" title={tr("Choose SSH private key")} onClick={() => void editor.pickKey()}>{tr("Browse…")}</ConnectionButton>
              </div>
            </Field>
          </Show>
          <Field label={trNoop("Test runner")} id="mach-test-runner">
            <select id="mach-test-runner" class="field" value={draft().test_runner} disabled={editingLocked()}
              title={tr("Test suites of this platform run on this Machine over SSH, each on the exact commit, isolated")}
              onChange={(e) => editor.edit("test_runner", e.currentTarget.value)}>
              <option value="">{tr("Not a test runner")}</option>
              <option value="linux">{tr("Linux")}</option>
              <option value="macos">{tr("macOS")}</option>
              <option value="windows">{tr("Windows")}</option>
              <option value="android">{tr("Android")}</option>
            </select>
          </Field>
          <div class="form-row mach-form-row">
            <span />
            <label class="check">
              <input type="checkbox" checked={draft().enabled} disabled={editingLocked()} onChange={(e) => editor.edit("enabled", e.currentTarget.checked)} />{tr("Show sessions and include in background polling")}
            </label>
          </div>
          <Show when={draft().dirty && !editor.isNew()}>
            <span class="muted catalog-action-text">{tr("Save or discard changes to test this connection or open a terminal.")}</span>
          </Show>
          <Actions>
            <ConnectionButton class="btn primary" disabled={!view().loaded || !draft().revision || !editor.valid() || editor.duplicate() || !(draft().dirty || editor.isNew())} onClick={() => void editor.save()}>{tr("Save connection")}</ConnectionButton>
            <Show when={editor.isNew() || draft().dirty}>
              <ConnectionButton class="btn" onClick={() => editor.isNew() ? editor.choose(LOCAL) : editor.choose(selected(), true)}>
                {editor.isNew() ? tr("Discard draft") : tr("Discard changes")}
              </ConnectionButton>
            </Show>
            <Show when={editor.canReset()}>
              <ConnectionButton class="btn ghost" disabled={draft().dirty || !draft().revision} title={tr("Restore the SSH settings of a machine from the shared configuration.")} onClick={editor.reset}>{tr("Reset SSH overrides")}</ConnectionButton>
            </Show>
          </Actions>
          <Show when={row()}>
            <Show when={!effective()?.error} fallback={<Status kind="error"><Lines text={effective()?.text ?? ""} /></Status>}>
              <details class="mach-effective" aria-busy={resolving()}>
                <summary>{tr("Saved connection details")}<Spinner size={12} /></summary>
                <Lines text={effective()?.text ?? tr("Loading…")} />
              </details>
            </Show>
          </Show>
        </section>
      </Show>
      <Show when={editor.notice()}>{(n) => <Status kind={n().error ? "error" : "muted"}><Lines text={n().text} /></Status>}</Show>
      <Show when={!editor.isNew()}>
        <details class="mach-schedule">
          <summary>{tr("Reconnect schedule for all machines")}</summary>
          <ReconnectSchedule view={view()} />
        </details>
      </Show>
    </div>
  );
}

const useMachinesView = viewSlot(() => ({ query: "", list: {} as ListPosition }));

export function MachinesScreen() {
  const view = machinesPage;
  // Rows per computer from the row ids alone (computer + "\n" + key): one pass per batch.
  const sessions = createMemo(() => {
    const per: Record<string, number> = {};
    for (const id of catalog.order) {
      const computer = id.slice(0, id.indexOf("\n"));
      per[computer] = (per[computer] ?? 0) + 1;
    }
    return per;
  });
  const local = () => localState(machineCards[""], view().local, sessions()[""] ?? 0);
  const peers = createMemo(() => view().machines.map((row) => ({ row, state: peerState(row, catalog.computers[row.alias], sessions()[row.alias] ?? 0) })));
  const saved = useMachinesView();
  const returning = requestedMachine() === undefined;
  const [query, setQuery] = createSignal(returning ? saved.query : "");
  onCleanup(() => { saved.query = query(); });
  const matches = (value: string) => value.toLocaleLowerCase().includes(query().trim().toLocaleLowerCase());
  const filtered = createMemo(() => peers().filter(({ row }) => [row.alias, row.hostname, row.user].some(value => value && matches(value))));
  let list!: HTMLDivElement, detail!: HTMLElement;
  const openCard = (card?: HTMLButtonElement) => {
    if (!card || editingLocked()) return;
    card.click();
    if (!editor.prompt() && !card.classList.contains("draft")) card.focus();
  };
  const listKeys = (event: KeyboardEvent) => {
    if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;
    const cards = [...list.querySelectorAll<HTMLButtonElement>(".mach-card")];
    const index = cards.indexOf(event.target as HTMLButtonElement);
    if (index < 0) return;
    const next = event.key === "ArrowUp" ? index - 1 : event.key === "ArrowDown" ? index + 1
      : event.key === "Home" ? 0 : event.key === "End" ? cards.length - 1 : undefined;
    if (next === undefined) return;
    event.preventDefault();
    openCard(cards[next]);
  };
  createEffect(on(selected, key => {
    detail.scrollTop = 0;
    queueMicrotask(() => {
      if (!detail.isConnected || key !== selected()) return;
      list.querySelector(".mach-card.on")?.scrollIntoView({ block: "nearest" });
      if (key === NEW_MACHINE) detail.querySelector<HTMLInputElement>("#mach-alias")?.focus();
    });
  }));
  rememberList(saved.list, () => list, returning, () => view().loaded);
  // Another screen asked for a machine (Overview's Machine settings).
  createEffect(() => {
    const alias = requestedMachine();
    if (alias === undefined) return;
    setQuery("");
    setSelected(machineKey(alias));
    setRequestedMachine(undefined);
  });
  // Selection or a newly saved list revision refreshes inherited SSH values.
  // The primitive key stays stable while resolve replies update the view.
  const connectionSelection = createMemo(() => `${selected()}\n${view().local}\n${view().connection_revision ?? ""}\n${view().loaded}`);
  createEffect(on(connectionSelection, () => {
    const key = selected();
    if (view().loaded && key !== LOCAL && key !== NEW_MACHINE) void resolveMachine(key);
  }));
  return (
    <div class="catalog-layout mach-page">
      <CatalogSidebar class="catalog-list-pane">
        <CatalogHeader class="mach-head" title={tr("Machines")}>
          <span class="grow" />
          <button class="icon-btn" title={tr("Refresh machines")} aria-label={tr("Refresh machines")} aria-busy={view().refreshing} disabled={busy()} onClick={editor.refresh}>
            <Icon name="refresh-cw" size={16} class={view().refreshing ? "su-spin" : undefined} />
          </button>
          <button class="btn primary catalog-add" aria-label={tr("Add machine")} title={tr("Add machine")} disabled={editingLocked() || editor.isNew()} onClick={() => { setQuery(""); setSelected(NEW_MACHINE); }}>
            <Icon name="plus" size={16} /><span>{tr("Add machine")}</span>
          </button>
        </CatalogHeader>
        <CatalogSearch label={tr("Search machines")} value={query()} onChange={setQuery}
          openFirst={() => openCard(list.querySelector<HTMLButtonElement>(".mach-card") ?? undefined)} />
        <Show when={view().error}>{(error) => <Status kind="error"><Lines text={error()} /></Status>}</Show>
        <div class="mach-list" ref={list} onKeyDown={listKeys} role="list" aria-label={tr("Machines")}>
          <Show when={matches(local().name)}><div role="listitem"><MachineCard selection={LOCAL} alias={local().name} line={local().line} tile={connectionOf(catalog.computers[""]?.status).tile} meta={machineCards[""]} showMeta={!local().console} offline={false} /></div></Show>
          <Index each={filtered()}>{(p) => <div role="listitem"><MachineCard selection={p().row.alias} alias={p().row.alias} line={p().state.line} tile={p().state.tile} meta={machineCards[p().row.alias]} showMeta offline={!p().state.live} /></div>}</Index>
          <Show when={editor.isNew()}>
            <div role="listitem">
              <button class="mach-card draft on" aria-current title={tr("This connection is a draft. Save it to add the machine to Zerus.")}
                onClick={() => detail.querySelector<HTMLInputElement>("#mach-alias")?.focus()}>
                <span class="mach-col">
                  <span class="row"><span class="entity mach-label" style={{ "--entity": "var(--z-entity-palette-7)" }}>{tr("New machine")}</span></span>
                  <span class="mach-state">{tr("Unsaved connection")}</span>
                </span>
              </button>
            </div>
          </Show>
        </div>
        <Show when={!matches(local().name) && !filtered().length && !editor.isNew()}>
          <p class="catalog-empty" role="status">{tr("No matching machines")}</p>
        </Show>
        <footer class="mach-summary tabular">{summary({ console: local().console, live: ["live", "polled"].includes(catalog.computers[""]?.status ?? "") }, peers().map((p) => p.state))}</footer>
      </CatalogSidebar>
      <main class="catalog-detail" ref={detail}>
        <section class="mach-phones"><MachinesPhones /></section>
        <Editor local={local()} peers={peers()} />
      </main>
    </div>
  );
}
