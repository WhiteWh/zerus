import { TaskSessionSelect, taskCandidate, taskSessionKey } from "./TaskSessionSelect";
import type { Session } from "../sessions/types";
import { TaskAttachments } from "./TaskAttachments";
import { TaskReviewChoice } from "./TaskReviewChoice";
import { TextInput, TextArea } from "../lib/TextField";
import { Show, createEffect, createMemo, createSignal, on, onCleanup, type JSX } from "solid-js";
import { createCard, newCard } from "../../store/taskForms";
import { selected } from "../../store/ui";
import { openTask } from "../../store/taskNavigation";
import { Icon } from "../lib/icons";
import { tr } from "../../i18n";
import { Dropdown } from "../lib/Dropdown";
import { flag, setSetting } from "../../store/settings";
import { notify } from "../../store/actions";

// WhiteWh fork: the form keeps upstream's description, stage, assignment,
// review and attachments; the fork's teams take their tasks through their own
// boards, so the form carries no team destination.

/** New task form; Escape retains its private per-project draft. */
export default function TaskCreate(props: { project?: string; sessions?: readonly Session[]; scope: string; backlog: boolean; accessible: boolean; children: JSX.Element }) {
  const [creating, setCreating] = createSignal(false);
  const [draftReview, setDraftReview] = createSignal<boolean>();
  const review = () => draftReview() ?? flag("tasks/reviewBeforeClosing");
  const [refusal, setRefusal] = createSignal("");
  let field!: HTMLInputElement;
  let description: HTMLTextAreaElement | undefined;
  // Only the assignment mode is a preference. A concrete session snapshot
  // belongs to this draft and is rechecked before it can become a target.
  const [picked, setPicked] = createSignal<Session | null>();
  const current = () => { const s = selected(); return taskCandidate(s) ? s : undefined; };
  const executor = () => picked() === undefined
    ? flag("tasks/assignToActivity") ? current() : undefined
    : picked() ?? undefined;
  const chooseExecutor = (session?: Session) => {
    setPicked(session ? { ...session } : null);
    setRefusal("");
    void setSetting("tasks/assignToActivity", !!session).then(saved => {
      if (!saved) notify("error", tr("Could not save the assignment preference for future tasks."));
    });
  };
  const [backlog, setBacklog] = createSignal(props.backlog);
  createEffect(on(() => [props.project, props.backlog] as const, () => setBacklog(props.backlog)));
  createEffect(on(() => [props.project, props.accessible] as const, ([project, accessible]) => { setCreating(false); newCard.follow(project && accessible ? { project, task: "", mode: "new_card" } : undefined); }));
  onCleanup(() => newCard.follow());
  const view = () => newCard.view()?.project === props.project ? newCard.view() : undefined;
  const hasDetails = () => !!view()?.description || !!view()?.files?.length || !!view()?.manual;
  // A refusal belongs to its project and its card.
  const binding = createMemo(() => JSON.stringify([props.project ?? "", props.accessible, view()?.handle ?? null, !!view()?.recovery]));
  createEffect(on(binding, () => setRefusal(""), { defer: true }));
  // A new view is published on every keystroke and autosave. Only opening
  // a form or loading a different draft may move focus to its title.
  const handle = createMemo(() => view()?.handle);
  createEffect(on(handle, () => {
    setPicked(undefined);
    const restored = view()?.text || hasDetails() || view()?.recovery;
    setDraftReview(restored ? !!view()?.manual : undefined);
    if (restored) setCreating(true);
  }));
  createEffect(on([creating, handle], ([shown, draft]) => {
    if (shown && draft != null) queueMicrotask(() => {
      if (creating() && handle() === draft && document.activeElement !== description) field?.focus();
    });
  }));
  const submit = async () => {
    const project = props.project; if (!project || newCard.locked() || !view()?.text.trim() && !view()?.recovery) return;
    setRefusal("");
    const target = view()?.recovery ? undefined : executor();
    if (target && picked()) {
      const row = current()?.key === target.key ? current() : props.sessions?.find(s => s.key === target.key);
      if (!taskCandidate(row) || taskSessionKey(row) !== taskSessionKey(target)) {
        setRefusal(tr("The selected session changed. Choose a session again or leave the task unassigned."));
        return;
      }
    }
    if (await createCard(project, backlog(), target)) {
      setCreating(false); setDraftReview(undefined); setPicked(undefined);
      const done = newCard.view();
      const id = done?.project === project ? done.created : undefined;
      if (id) openTask(project, id);
    }
  };
  const locked = () => newCard.locked() || !!view()?.read_only;
  const change = (description: string) => {
    const card = view();
    if (card && !locked()) newCard.edit(card.text, card.position, card.anchor, { description, manual: review() });
  };
  // An attachment can be the first edit. Apply the choice once there is
  // content, without turning a remembered preference into an empty draft.
  createEffect(() => {
    const card = view();
    if (!creating() || !card || locked() || card.recovery) return;
    if (!card.text && !hasDetails()) return;
    // A settings update from another window applies to the next task.
    if (draftReview() === undefined) setDraftReview(review());
    if (!!card.manual !== review()) change(card.description ?? "");
  });
  const paste = async (e: ClipboardEvent) => {
    if (locked()) return;
    const target = e.target instanceof HTMLTextAreaElement ? e.target : undefined;
    const draft = handle(), tail = target ? target.value.length - target.selectionEnd : 0;
    const attached = newCard.attach(e, target);
    if (!attached || !await attached || !target || handle() !== draft || !description?.isConnected
        || document.activeElement !== description) return;
    // Insertion replaces the selected text and preserves the UTF-16 suffix.
    // TextArea can replace its DOM node when WebKit refuses a native edit.
    const caret = description.value.length - tail;
    description.setSelectionRange(caret, caret);
  };
  const hide = () => { setCreating(false); void newCard.flush().catch(() => {}); };
  const closeOnly = () => !view() || view()?.blocked || view()?.read_only || view()?.recovery;
  const cancel = async () => {
    if (newCard.opening() || newCard.busy()) return;
    if (closeOnly()) { hide(); return; }
    const draft = handle();
    setRefusal("");
    if (!await newCard.discard() || handle() !== draft) return;
    setCreating(false);
    setDraftReview(undefined);
    setBacklog(props.backlog); setPicked(undefined);
  };
  return <><div class="tk-head">
    <span class="tk-scope ell" title={props.scope}>{props.scope}</span>
    <button class="btn small primary add" aria-label={tr("New task")} title={tr("New task")} disabled={!props.project || !props.accessible} aria-expanded={creating()}
      onClick={() => { if (creating()) field?.focus(); else setCreating(true); }}><Icon name="plus" size={14} />{tr("New task")}</button>{props.children}
  </div>
  <Show when={creating() && props.project}>
    <div class="tk-create" role="group" aria-label={tr("New task")} onKeyDown={e => {
      if (e.isComposing || e.defaultPrevented) return;
      if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); hide(); }
      if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) { e.preventDefault(); void submit(); }
    }} onPaste={paste}
      onDragOver={e => { if (e.dataTransfer?.types.includes("Files")) e.preventDefault(); }}
      onDrop={e => { if (!locked()) void newCard.attach(e); }}>
    <TextInput ref={field} class="field tk-newtitle" maxlength={512} placeholder={tr("Task title")} aria-label={tr("New task title")} data-shortcut-context="none" value={view()?.text ?? ""} disabled={!!view()?.blocked} readOnly={newCard.opening() || newCard.busy() || view()?.read_only}
      onInput={(e) => newCard.edit(e.currentTarget.value, e.currentTarget.selectionEnd ?? 0, e.currentTarget.selectionStart ?? 0, { manual: review() })} onBlur={() => void newCard.flush().catch(() => {})}
      onKeyDown={(e) => { if (e.isComposing) return; if (e.key === "Enter") { e.preventDefault(); void submit(); } }} />
    <TextArea ref={description} historyKey={handle()} class="field" rows={3} data-shortcut-context="none"
      aria-label={tr("Task description")} placeholder={tr("Describe the task…")} value={view()?.description ?? ""}
      readOnly={locked()} onInput={e => change(e.currentTarget.value)} />
    <Show when={!view()?.recovery}><div class="tk-choices">
      <Dropdown aria-label={tr("Task stage")} disabled={locked()} value={backlog() ? "backlog" : "todo"}
        options={[{ value: "todo", label: tr("To do") }, { value: "backlog", label: tr("Backlog") }]} onChange={v => setBacklog(v === "backlog")} />
      <TaskSessionSelect sessions={props.sessions ?? []} current={current()} value={executor()}
        disabled={locked()} onChange={chooseExecutor} />
    </div></Show>
    <TaskReviewChoice checked={review()} disabled={locked()} onChange={value => {
      setDraftReview(value);
      void setSetting("tasks/reviewBeforeClosing", value).then(saved => {
        if (!saved) notify("error", tr("Could not save the review preference for future tasks."));
      });
    }} />
    <div class="tk-create-actions">
      <TaskAttachments handle={handle()} files={view()?.files ?? []} locked={locked()}
        pick={() => void newCard.pick()} remove={index => void newCard.remove(index)} />
      <span class="grow" />
      <button class="btn small ghost" disabled={newCard.opening() || newCard.busy()} onClick={() => void cancel()}>
        {closeOnly() ? tr("Close") : tr("Cancel")}</button>
      <button class="btn small primary" disabled={newCard.locked() || !view()?.text.trim() && !view()?.recovery} onClick={() => void submit()}>
        {view()?.recovery ? tr("Recover task") : tr("Create task")}</button>
    </div>
    </div>
  </Show>
    <Show when={(refusal() || newCard.error()) && creating()}><div class="tk-create-error" role="alert">{refusal() || newCard.error()}</div></Show></>;
}
