import { For, Show, createMemo, createSignal } from "solid-js";
import { tr } from "../../i18n";
import { TextInput } from "../lib/TextField";
import { InspectionDialog } from "./InspectionDialog";
import type { CleanupProgram } from "./termination-offer";

const label = (program: CleanupProgram) => tr("%1 (PID %2)", program.label, String(program.pid));

/** Only display data is searched. No PID, label or selection is sent back as consent. */
export function TerminationPrograms(props: { programs: readonly CleanupProgram[]; force?: boolean; blockers?: { count: number; sessions: string[] } }) {
  const [open, setOpen] = createSignal(false);
  const count = () => props.blockers?.count ?? props.programs.length;
  const sessions = () => props.blockers?.sessions ?? [];
  const [search, setSearch] = createSignal("");
  const matches = createMemo(() => {
    if (!open()) return [];
    const key = search().toLowerCase().trim();
    return [...props.programs.map(label), ...sessions()].filter(name => name.toLowerCase().includes(key));
  });
  const title = () => props.blockers ? tr("Programs and sessions using this folder") : tr("Programs using this folder");
  const close = () => { setOpen(false); setSearch(""); };
  return <Show when={count() || sessions().length}>
    <section aria-label={title()} class="termination-programs">
      <Show when={!props.force} fallback={<>
        <p class="hint">{tr("Force stop may discard unsaved work in these programs.")}</p>
        <ul class="force-programs"><For each={props.programs}>{program => <li dir="auto">{label(program)}</li>}</For></ul>
      </>}>
        <div class="removal-programs">
          <span class="warn">{props.blockers ? tr("Programs: %1, sessions: %2", String(count()), String(sessions().length))
            : count() === 1 ? tr("1 other program will be asked to stop if you remove this folder. Save its work first.")
            : tr("%1 other programs will be asked to stop if you remove this folder. Save their work first.", String(count()))}</span>
          <button type="button" class="btn small" onClick={e => { e.currentTarget.focus({ preventScroll: true }); setOpen(true); }}>{props.blockers ? tr("View usage…") : tr("View programs…")}</button>
        </div>
        <Show when={open()}>
          <InspectionDialog title={title()} close={close}>
            <div class="ri-tools">
              <TextInput class="field" placeholder={tr("Find by name or PID")} aria-label={tr("Find by name or PID")} value={search()} onInput={e => setSearch(e.currentTarget.value)} />
            </div>
            <Show when={count() > props.programs.length}><p class="ri-note warn">{tr("Showing %1 of %2 programs.", String(props.programs.length), String(count()))}</p></Show>
            <ul class="ri-scroll ri-programs"><For each={matches()} fallback={<li>{tr("No matches")}</li>}>{item => <li dir="auto">{item}</li>}</For></ul>
            <div class="dlg-foot"><span class="hint">{tr("Matches: %1", String(matches().length))}</span>
              <button type="button" class="btn primary" onClick={close}>{tr("Close")}</button>
            </div>
          </InspectionDialog>
        </Show>
      </Show>
    </section>
  </Show>;
}
