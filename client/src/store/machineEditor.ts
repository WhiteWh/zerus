import { batch, createComputed, createMemo, createRoot, createSignal, on, untrack, type Accessor } from "solid-js";
import { machineChange, machinePickKey, machineSsh } from "../bridge";
import { toast } from "./notices";
import type { Effective, MachineChangeRequest, MachineConnection, MachineReference, MachinesView, WslProfile } from "../types";
import { loadMachines, machinesPage } from "./machines";
import { fleetRefresh } from "../bridge";
import { tr } from "../i18n";

export const NEW_MACHINE = "@new";
export const LOCAL_MACHINE = "@local";
export interface MachineDraft extends Omit<MachineConnection, "port"> { alias: string; port: string; revision: string; dirty: boolean }
export type MachinePrompt = { kind: "discard"; next: string; refresh: boolean } | { kind: "remove" | "reset"; alias: string; revision: string };
export const BLANK_WSL: WslProfile = { distribution: "", user: "", hgs_path: "" };
const blank = (): MachineDraft => ({ alias: "", transport: "ssh", wsl: null, test_runner: "", hostname: "", user: "", port: "", identity_file: "", enabled: true, revision: "", dirty: false });
export interface MachineTools { pickKey: () => Promise<string | null>; ssh: (reference: MachineReference) => Promise<string | null> }
const aliasValid = (alias: string) => /^[A-Za-z0-9_.][A-Za-z0-9_.-]{0,79}$/.test(alias);

/** A selection still starts a fresh SSH read. While it runs, only reuse
 * display hints from the same saved connection, never as editable values. */
function connectionDetails(view: Accessor<MachinesView>, selected: Accessor<string>) {
  const saved = new Map<string, Effective>();
  let revision: string | undefined, local: string | undefined;
  return createMemo(() => {
    const snapshot = view(), alias = selected(), reply = snapshot.effective;
    if (!snapshot.loaded || !snapshot.connection_revision || snapshot.connection_revision !== revision || snapshot.local !== local) {
      saved.clear();
      revision = snapshot.connection_revision;
      local = snapshot.local;
    }
    // Bound the cache to the current native machine list (at most 64).
    const peers = new Set(snapshot.machines.map(row => row.alias));
    for (const key of saved.keys()) if (!peers.has(key)) saved.delete(key);
    if (!snapshot.loaded || !peers.has(alias)) return;
    if (reply && !reply.pending && reply.alias === alias) {
      if (reply.error) saved.delete(alias);
      else if (revision) saved.set(alias, reply);
      return reply;
    }
    return saved.get(alias);
  });
}

/** One page draft, one explicit write. Reads never replace unsaved fields. */
export function createMachineEditor(view: Accessor<MachinesView>, write: (request: MachineChangeRequest) => Promise<void>, reload: (force?: boolean) => Promise<unknown>, changed: () => Promise<unknown>, tools?: MachineTools) {
  const [selected, setSelected] = createSignal(new URLSearchParams(location.search).get("machine") ?? LOCAL_MACHINE);
  const effective = connectionDetails(view, selected);
  const [draft, setDraft] = createSignal<MachineDraft>(blank());
  const [writing, setWriting] = createSignal(false);
  const [tool, setTool] = createSignal<"key" | "ssh">();
  const [notice, setNotice] = createSignal<{ text: string; error: boolean }>();
  const [prompt, setPrompt] = createSignal<MachinePrompt>();
  const busy = () => writing() || !!tool() || view().busy;
  // Reading another snapshot never owns the current form. Native actions
  // still use busy() and the revision on which the form was based.
  const editingLocked = () => writing() || !!tool() || (view().busy && !(view().loaded && view().refreshing));
  const refresh = () => { if (!busy() && !prompt()) void reload(true); };
  const isNew = () => selected() === NEW_MACHINE;
  const duplicate = () => isNew() && (draft().alias.trim() === view().local || view().machines.some((m) => m.alias === draft().alias.trim()));
  const wslValid = () => {
    const wsl = draft().wsl;
    return draft().transport !== "wsl-local" || (!!wsl && /^[A-Za-z0-9_.-]{1,128}$/.test(wsl.distribution) && /^[A-Za-z0-9_.-]{1,128}$/.test(wsl.user)
      && wsl.hgs_path.startsWith("/") && !wsl.hgs_path.startsWith("//") && !wsl.hgs_path.split("/").includes("..")
      && !draft().hostname && !draft().user && !draft().port && !draft().identity_file);
  };
  const validAlias = () => aliasValid(draft().alias.trim());
  const validPort = () => /^\d{0,5}$/.test(draft().port) && Number(draft().port) <= 65535;
  const valid = () => validAlias() && validPort() && wslValid();
  const seed = (key: string) => {
    const row = view().machines.find((m) => m.alias === key);
    setDraft({ ...blank(), alias: key === NEW_MACHINE ? "" : key === LOCAL_MACHINE ? view().local : key,
      transport: row?.transport ?? "ssh", wsl: row?.wsl ?? null, test_runner: row?.test_runner ?? "",
      hostname: row?.hostname ?? "", user: row?.user ?? "", port: row?.port ? String(row.port) : "", identity_file: row?.identity_file ?? "", enabled: row?.enabled ?? true, revision: view().connection_revision ?? "" });
  };
  const apply = (next: string) => batch(() => { setSelected(next); seed(next); setNotice(undefined); });
  const edit = <K extends keyof MachineDraft>(key: K, value: MachineDraft[K]) => {
    if (editingLocked() || selected() === LOCAL_MACHINE) return;
    setDraft((old) => ({ ...old, [key]: value, dirty: true }));
  };
  /** The connection type switches which fields the form shows (MachinesPage.cpp:229-238, 454-459). */
  const setTransport = (transport: "ssh" | "wsl-local") => {
    if (busy() || selected() === LOCAL_MACHINE) return;
    setDraft((old) => ({ ...old, transport, wsl: transport === "wsl-local" ? (old.wsl ?? { ...BLANK_WSL }) : null, dirty: true }));
  };
  /** One explicit WSL field; the profile is created on the first edit. */
  const editWsl = (key: keyof WslProfile, value: string) => {
    if (busy() || selected() === LOCAL_MACHINE) return;
    setDraft((old) => ({ ...old, wsl: { ...(old.wsl ?? BLANK_WSL), [key]: value }, dirty: true }));
  };
  const choose = (next: string, refresh = false) => {
    if ((refresh ? busy() : editingLocked()) || prompt() || (next === selected() && !refresh)) return;
    if (draft().dirty) { setPrompt({ kind: "discard", next, refresh }); return; }
    apply(next);
    if (refresh) void reload(true);
  };
  const cancel = (expected?: MachinePrompt) => { if (!expected || prompt() === expected) setPrompt(undefined); };
  const mutation = async (request: MachineChangeRequest) => {
    if (busy() || selected() === LOCAL_MACHINE) return false;
    setWriting(true); setNotice(undefined);
    try {
      await write(request);
      await reload();
      apply(request.change.kind === "remove" ? LOCAL_MACHINE : request.alias);
      setNotice({ error: false, text: request.change.kind === "remove"
        ? tr("%1 was removed from this Zerus. Its agents keep running and its files stay unchanged.", request.alias)
        : request.change.kind === "reset" ? tr("SSH overrides of %1 were reset to the shared configuration.", request.alias) : tr("Connection saved for %1.", request.alias) });
      // Reconnect the existing supervisor so its local peer catalog picks up
      // the saved configuration; never restart agents or create a reader.
      void changed().catch(() => {});
      return true;
    } catch (error) { setNotice({ error: true, text: String(error) }); return false; }
    finally { setWriting(false); }
  };
  const save = () => {
    if (!valid() || duplicate() || !view().loaded || !draft().revision || !(draft().dirty || isNew())) return Promise.resolve(false);
    const d = untrack(draft);
    const wsl = d.transport === "wsl-local";
    return mutation({ alias: d.alias.trim(), revision: d.revision, change: { kind: "set", create: isNew(), connection: {
      transport: d.transport, wsl: wsl ? d.wsl : null, test_runner: d.test_runner,
      hostname: wsl ? "" : d.hostname.trim(), user: wsl ? "" : d.user.trim(), port: wsl ? null : Number(d.port) || null,
      identity_file: wsl ? "" : d.identity_file.trim(), enabled: d.enabled,
    } } });
  };
  const canReset = () => view().machines.some(m => m.alias === selected() && m.inherited && m.source === "local");
  const review = (kind: "reset" | "remove") => {
    if (busy() || prompt() || isNew() || draft().dirty || !draft().revision || selected() === LOCAL_MACHINE) return;
    if (kind === "reset" && !canReset()) return;
    setPrompt({ kind, alias: selected(), revision: draft().revision });
  };
  const reset = () => review("reset");
  const remove = () => review("remove");
  const confirm = () => {
    const p = prompt(); if (!p || busy()) return;
    setPrompt(undefined);
    if (p.kind === "discard") { apply(p.next); if (p.refresh) void reload(true); return; }
    if (selected() !== p.alias || view().connection_revision !== p.revision || draft().dirty || (p.kind === "reset" && !canReset())) {
      setNotice({ text: p.kind === "reset" ? tr("The connection changed. Review it before resetting.") : tr("The connection changed. Review it before removing."), error: true }); return;
    }
    void mutation({ alias: p.alias, revision: p.revision, change: { kind: p.kind } });
  };
  const pickKey = async () => {
    if (!tools || busy() || selected() === LOCAL_MACHINE) return false;
    const original = untrack(draft), selection = selected();
    setTool("key");
    try {
      const path = await tools.pickKey();
      if (path === null) return false;
      if (selected() !== selection || draft() !== original || view().connection_revision !== original.revision) {
        setNotice({ text: tr("Machine settings changed elsewhere. Reload the page before saving."), error: true });return false;
      }
      setDraft({ ...original, identity_file: path, dirty: true });return true;
    } catch (error) { setNotice({ text: String(error), error: true });return false; }
    finally { setTool(undefined); }
  };
  const openSsh = async () => {
    if (!tools || busy() || draft().dirty || isNew() || selected() === LOCAL_MACHINE || !draft().revision) return false;
    const reference = { alias: selected(), revision: draft().revision };
    setTool("ssh");setNotice(undefined);
    try { await tools.ssh(reference);return true; }
    catch (error) { setNotice({ text: String(error), error: true });return false; }
    finally { setTool(undefined); }
  };
  const connectionVersion = createMemo(() => `${view().loaded}\n${view().connection_revision ?? ""}`);
  createComputed(on(connectionVersion, () => {
    if (!view().loaded || writing() || tool() || draft().dirty || prompt()) return;
    if (selected() !== LOCAL_MACHINE && !isNew() && !view().machines.some((m) => m.alias === selected())) apply(LOCAL_MACHINE);
    else seed(selected());
  }));
  return { selected, draft, effective, notice, prompt, busy, editingLocked, refresh, isNew, valid, validAlias, validPort, canReset, duplicate, edit, setTransport, editWsl, choose, save, reset, remove, confirm, cancel, pickKey, openSsh, clearNotice: () => setNotice(undefined) };
}

export const machineEditor = createRoot(() => createMachineEditor(machinesPage, machineChange, loadMachines, fleetRefresh, {
  pickKey: machinePickKey,
  ssh: async (reference) => {
    const advisory = await machineSsh(reference);
    toast("SSH terminal", advisory ?? tr("Opened a terminal: ssh %1", reference.alias), advisory ? "warn" : "info");
    return advisory;
  },
}));
