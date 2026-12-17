import { SessionPicker } from "./SessionPicker";
import { sessionPickerOrder } from "./session-picker-order";
import { parentKeyOf } from "./model";
import { Show, createEffect, createMemo, createSignal } from "solid-js";
import { Icon } from "../lib/icons";
import { chooseParent, detachParent, parentCandidates, parentChangeBusy, parentDialog, parentProjects, setParentDialog, type ParentProjectChoice } from "../../store/parentLinks";
import type { Session } from "./types";
import { catalog, computerFresh } from "../../store/catalog";
import { grouping } from "../../store/organization";
import { tr } from "../../i18n";

// Detach, Set parent… and the drag-to-nest confirmation (zerus-sa9qn.9). Every
// change of a session's parent link is confirmed here; the host checks it.

const close = () => setParentDialog(undefined);
const short = (name: string) => name.split("/").pop() || name;

function DetachDialog(props: { child: Session }) {
  const parent = () => catalog.rows[parentKeyOf()(props.child) ?? ""]?.name || props.child.parent?.name || tr("Parent session");
  const run = async () => { if (await detachParent(props.child)) close(); };
  return (
    <>
      <div class="dlg-head"><Icon name="git-branch" size={18} class="accent" /><h2 id="parent-dlg-title">{tr("Detach from %1?", short(parent()))}</h2></div>
      <div class="dlg-body" id="parent-dlg-body">
        <Show when={props.child.discovered} fallback={<>
        <p>{tr("%1 stops being a child of %2. Its requests draw your attention again, and it moves to the top level of its project.", props.child.title, parent())}</p>
        <p class="dim">{tr("Nothing else changes. The parent session can adopt it again.")}</p>
        </>}>
          <p>{tr("The terminal will return to the top level of its project on this device. It will keep running.")}</p>
        </Show>
      </div>
      <div class="dlg-foot"><span class="spacer" />
        <button type="button" class="btn" data-initial disabled={parentChangeBusy()} onClick={close}>{tr("Cancel")}</button>
        <button type="button" class="btn primary" disabled={parentChangeBusy()} onClick={() => void run()}>{tr("Detach")}</button>
      </div>
    </>
  );
}

function SetDialog(props: { child: Session; parent?: Session }) {
  const [chosen, setChosen] = createSignal<Session | undefined>(props.parent);
  const [placement, setPlacement] = createSignal<ParentProjectChoice>();
  const projects = createMemo(() => {
    const parent = chosen();
    return parent && parentProjects(props.child, parent);
  }, undefined, { equals: (a, b) => a === b || (!!a && !!b && a.machine === b.machine
    && a.fallback === b.fallback && a.from.id === b.from.id && a.to.id === b.to.id
    && a.from.name === b.from.name && a.to.name === b.to.name) });
  const crossProject = () => {
    const pair = projects();
    return pair && pair.from.id !== pair.to.id ? pair : undefined;
  };
  const choice = () => placement()?.projects === projects() ? placement() : undefined;
  const projectReady = () => !!projects() && grouping().ready && !grouping().busy && computerFresh(props.child.computer);
  const projectsChanged = () => !!placement() && !choice();
  const canSubmit = () => !parentChangeBusy() && !!chosen() && projectReady() && !projectsChanged()
    && (!crossProject() || !!choice());
  const current = () => catalog.rows[parentKeyOf()(props.child) ?? ""]?.name || props.child.parent?.name;
  const run = async () => {
    const parent = chosen(), pair = projects();
    if (parent && pair && canSubmit()
      && await chooseParent(props.child, parent, choice() ?? { projects: pair, choice: "keep" })) close();
  };
  return (
    <form onSubmit={(e) => { e.preventDefault(); void run(); }}>
      <div class="dlg-head"><Icon name="git-branch" size={18} class="accent" /><h2 id="parent-dlg-title">
        {props.parent ? tr("Make %1 a child of %2?", short(props.child.title), short(props.parent.title)) : tr("Parent session for %1", short(props.child.title))}
      </h2></div>
      <div class="dlg-body col" id="parent-dlg-body" style={{ gap: "6px" }}>
        <Show when={!props.parent}>
          <SessionPicker sessions={parentCandidates(props.child, sessionPickerOrder())}
            marker={row => row.key === parentKeyOf()(props.child) ? tr("Current") : undefined}
            label={tr("Sessions")} placeholder={tr("Search sessions on this computer")}
            empty={tr("No other session on this computer can be its parent.")} disabled={parentChangeBusy()}
            onSelection={row => { setChosen(row); setPlacement(undefined); }} />
        </Show>
        <Show when={crossProject()}>{(pair) => (
          <fieldset class="parent-project-choices" disabled={!projectReady() || parentChangeBusy()}>
            <legend>{tr("Project for this session")}</legend>
            <label><input type="radio" name="parent-project" checked={choice()?.choice === "keep"}
              onChange={() => setPlacement({ choice: "keep", projects: pair() })} /> {tr("Keep current project (%1)", pair().from.name)}</label>
            <label><input type="radio" name="parent-project" checked={choice()?.choice === "move"}
              onChange={() => setPlacement({ choice: "move", projects: pair() })} /> {tr("Move to parent’s project (%1)", pair().to.name)}</label>
          </fieldset>
        )}</Show>
        <Show when={chosen() && !projectReady()}><p class="dim">{tr("Wait for this computer and project sync to be ready.")}</p></Show>
        <Show when={projectsChanged() && !crossProject()}><p class="warn-text">{tr("The sessions or projects changed. Open Set parent again.")}</p></Show>
        <p>{props.child.discovered ? tr("This link only groups the terminal on this device. Ending the parent will leave the terminal running.") : tr("Its replies, questions and errors go quietly to the parent while the parent runs. Approvals and sign-in still draw your attention.")}</p>
        <Show when={current()}>{(old) => <p class="warn-text">{tr("It is now a child of %1; this replaces that parent.", old())}</p>}</Show>
      </div>
      <div class="dlg-foot">
        <Show when={!props.parent && props.child.parent}>
          <button type="button" class="btn" disabled={parentChangeBusy()}
            onClick={() => setParentDialog({ kind: "detach", child: props.child })}>{tr("Detach")}</button>
        </Show>
        <span class="spacer" />
        <button type="button" class="btn" data-initial={props.parent ? true : undefined} disabled={parentChangeBusy()} onClick={close}>{tr("Cancel")}</button>
        <button type="submit" class="btn primary" disabled={!canSubmit()}>{props.parent ? tr("Make child") : tr("Set parent")}</button>
      </div>
    </form>
  );
}

export function ParentDialogs() {
  let el: HTMLDialogElement | undefined;
  createEffect(() => {
    const state = parentDialog();
    if (!el) return;
    if (!state) { if (el.open) el.close(); return; }
    if (!el.open) el.showModal();
    queueMicrotask(() => el?.querySelector<HTMLElement>("[data-initial]")?.focus());
  });
  const picking = () => {
    const d = parentDialog();
    return d?.kind === "set" && !d.parent;
  };
  return (
    <dialog class="dlg parent-dialog" classList={{ "session-picker-dialog": picking() }}
      ref={el} role="alertdialog" aria-labelledby="parent-dlg-title" aria-describedby="parent-dlg-body" onCancel={(e) => { if (parentChangeBusy()) e.preventDefault(); }} onClose={close}>
      <Show when={parentDialog()} keyed>
        {(d) => d.kind === "detach" ? <DetachDialog child={d.child} /> : <SetDialog child={d.child} parent={d.parent} />}
      </Show>
    </dialog>
  );
}
