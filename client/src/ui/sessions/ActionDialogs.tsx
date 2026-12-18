import { createTaskImpact, impactProject } from "./SessionTaskImpact";
import { previewRename } from "../../store/rename";
import { TextInput } from "../lib/TextField";
import { For, Match, Show, Switch, createEffect, createMemo, createSignal, lazy, onCleanup, onMount, untrack } from "solid-js";
import { Icon } from "../lib/icons";
import { catalog, computerOffline } from "../../store/catalog";
import { GONE, change, copyCommand, copyFolder, copyName, copySessionId, copyReference, end, forget, interrupting, notify, perform, stillListed, pendingNotifications, toggleMute, updating } from "../../store/actions";
import { bindBatchConfirm, endAfter, running } from "../../store/batch";
import { childOfferFor } from "../../store/endChildren";
import { bindResumeTerminalConfirm } from "../../store/sessionTerminal";
import { cancelRestoreFollow, forgetArchived, refreshArchiveWhenDone, restoreSession } from "../../store/restores";
import type { MenuEntry } from "../../store/ui";
import type { Details, Outcome } from "../../types";
import { isRetiredAgy, type Session } from "./types";
import { FRESH_CHANGED, STATE_CHANGED, archiveNameOccupied, canStartStopped, FRESH_TIP, copyState, shellLaunch, dialogReducer, freshCopy, freshEntry, freshStillValid, menuState, notificationsState, renameParts, renameProblem, forgetArchivedCopy, forgetCopy, forgetOpening, snapshotOf, terminateCopy, terminates, type ForgetScope, type ActionRow, type DialogEvent } from "./actions-ui";
import { archiveFolder, canKeepOnArchive, type BatchAnswer, type BatchConfirmation, type SelectionRow } from "./selection";
import { childChoiceText, childHintText, childKillText, childLineText, childStayText, childStoppedText, killedByTerminate, stoppedChild, type ChildAction, type ChildOffer } from "./end-children";
import { terminationCleanupOffer, terminationCleanupCancel } from "../../bridge";
import { targetOf } from "../../store/actions";
import { flag, setSetting } from "../../store/settings";
import { sessionForks } from "../../store/sessionForks";
import { FORK_CHECKING, FORK_HINT } from "./fork-ui";
import { switchAvailable } from "./switch-ui";
import { tr, trc } from "../../i18n";
import { readCleanupOffer, waitForCleanupOffer, type CleanupOfferState } from "./termination-offer";
import { FileSummary, OwnedFolderFiles } from "./RemovalFiles";
import { TerminationPrograms } from "./TerminationPrograms";
import { CleanupOfferNotice } from "./CleanupOfferNotice";
import { captureUntrackedShell, untrackedShell, UNVERIFIED_SHELL } from "../../store/untrackedShell";
import type { Action } from "../../types";

const ForkDialog = lazy(() => import("./ForkDialog"));
const SwitchDialog = lazy(() => import("./SwitchDialog"));

// The guarded session actions: the entries both menus share, the Rename,
// Terminate, Forget (saved or archived), Start fresh and selection dialogs.
// Their notices go to the window's notice bus (store/notices.ts). The
// Terminate and Move to archive confirmations of a parent with live child
// sessions also offer to end those, off by default (zerus-sa9qn.17); Move to
// archive also confirms the disposition of project tasks. An archived row's change entry is
// Restore session (store/restores.ts). While a selection batch runs
// (store/batch.ts, Qt's m_pending) every write entry here is off. A
// successful Rename or Move to archive reloads the archive pages (Qt's
// writeDone, SessionsWindow.cpp 1917).

const [open, dispatch] = createSignal<ReturnType<typeof dialogReducer>>(undefined, { equals: false });
const send = (event: DialogEvent) => dispatch(dialogReducer(open(), event));
const closeDialog = () => send({ type: "close" });

// Resume and open terminal asks once here; any way out but the confirm button is a Cancel.
bindResumeTerminalConfirm((row) => new Promise<boolean>((resolve) => {
  let answered = false;
  const answer = (confirmed: boolean) => { if (!answered) { answered = true; resolve(confirmed); } };
  send({ type: "open", kind: "resume_terminal", row, answer });
}));

// A selection's end actions share one confirmation. Closing always cancels.
bindBatchConfirm((copy) => new Promise<BatchAnswer>((resolve) => {
  let answered = false;
  const answer = (confirmed: BatchAnswer) => { if (!answered) { answered = true; resolve(confirmed); } };
  send({ type: "open", kind: "batch", copy, answer });
}));

type Item = Extract<MenuEntry, { label: string }> & { action: () => void };

/**
 * The action entries in menu order. `details` only for the selected session
 * (the header); `context` for a row's context menu. The entries act on a
 * snapshot of the row as it is now, which the store checks against the
 * listed row when they run.
 */
export function actionEntries(s: Session, details?: Details, options: { context?: boolean } = {}): { change: Item; stop: Item & { shown: boolean; interrupt: () => Promise<Outcome | undefined> }; rename: Item; fork: Item; archive?: Item; stopSaved?: Item; end: Item } {
  const row = snapshotOf(s);
  const archived = row.state === "archived";
  const m = menuState(row, !computerOffline(s.computer), updating(s.computer, s.name), details, {
    context: options.context, interrupting: interrupting(s.computer, s.name), batchRunning: running(),
    // Qt's archiveNameOccupied: one scan of the live rows, for an archived row only.
    occupied: archived && archiveNameOccupied(row, catalog.rows),
  });
  const hint = (enabled: boolean, reason?: string) => (enabled || !reason ? undefined : tr(reason));
  // The Stop's interrupt, whose outcome the composer reads (zerus-5wmh.13.4).
  const interrupt = () => m.stop.enabled && details
    ? perform(row, { kind: "interrupt", turn_started: details.turn_started }) : Promise.resolve(undefined);
  return {
    change: {
      label: tr(m.change.label), icon: archived || row.state !== "running" ? "play" : "pause",
      disabled: !m.change.enabled, hint: hint(m.change.enabled, m.change.reason),
      action: () => {
        if (!m.change.enabled) return;
        void (archived ? restoreSession(row) : change(row));
      },
    },
    stop: {
      label: tr("Stop"), icon: "circle-stop", shown: m.stop.visible, disabled: !m.stop.enabled, hint: hint(m.stop.enabled, m.stop.reason),
      interrupt, action: () => { void interrupt(); },
    },
    stopSaved: m.stopSaved.visible ? {
      label: tr("Stop session…"), icon: "circle-stop", danger: true, disabled: !m.stopSaved.enabled,
      hint: hint(m.stopSaved.enabled, m.stopSaved.reason),
      action: () => { if (m.stopSaved.enabled) send({ type: "open", kind: "stop_saved", row }); },
    } : undefined,
    rename: { label: tr("Rename…"), icon: "pencil", disabled: !m.rename, action: () => send({ type: "open", kind: "rename", row }) },
    fork: forkEntry(s, details),
    archive: m.archive.visible
      ? { label: trc("session action", "Archive"), icon: "archive", disabled: !m.archive.enabled, hint: hint(m.archive.enabled, m.archive.reason), action: () => {
        // A parent with live child sessions confirms first and may end them too.
        const children = childOfferFor(row, "archive");
        if (children.ending.length || children.staying.length || impactProject(row) || archiveFolder(row)) { send({ type: "open", kind: "archive", row }); return; }
        void perform(row, { kind: "archive" }).then(refreshArchiveWhenDone);
      } }
      : undefined,
    end: {
      label: tr(m.end.label), icon: m.end.icon, danger: true, disabled: !m.end.enabled, hint: hint(m.end.enabled, m.end.reason),
      action: () => {
        // Qt's click-time GONE pre-check first; a forget names the run and conversation in view.
        if (terminates(row, details)) { send({ type: "open", kind: "terminate", row }); return; }
        const live = stillListed(row);
        if (!live) return;
        // An archived row is keyed by its archive id; Qt's key also holds the name.
        if (archived && live.name !== row.name) { notify("info", tr(GONE), true); return; }
        const opening = forgetOpening(row, live, details);
        if (opening === "changed") { notify("error", tr(STATE_CHANGED), true); return; }
        send({ type: "open", kind: "forget", ...opening });
      },
    },
  };
}

/** Keep the same bottom target in the session list and the detail header. */
export function sessionEndEntries(act: ReturnType<typeof actionEntries>): MenuEntry[] {
  return [
    ...(act.stopSaved ? [act.stopSaved] : []),
    act.end,
    ...(act.archive ? [{ separator: true } as const, act.archive] : []),
  ];
}

/** Switch: a new session with another agent or account continues this session's work. */
export function switchEntry(s: Session): Item {
  const row = snapshotOf(s);
  const available = switchAvailable(row, !computerOffline(s.computer), updating(s.computer, s.name));
  return { label: tr("Switch agent or account…"), icon: "user-round-cog", disabled: !available,
    hint: tr("Continue this work in a new session with another agent or account"),
    action: () => { if (available) send({ type: "open", kind: "switch", row }); },
  };
}

/** Both menus share the inspected source and the one guarded Fork path. */
export function forkEntry(s: Session, details?: Details): Item {
  const row = snapshotOf(s);
  const available = !isRetiredAgy(s, details) && sessionForks.available(row, details);
  return { label: tr("Fork session…"), icon: "git-fork", disabled: !available,
    hint: details ? details.fork_reason || tr(FORK_HINT) : tr(FORK_CHECKING),
    action: () => { if (!isRetiredAgy(s, details) && details && sessionForks.available(row, details)) send({ type: "open", kind: "fork", row, details: { ...details } }); },
  };
}

/**
 * The copy entries (Qt's context menu, 5306-5307 and 5374-5376). `details`
 * only for the selected session, whose folder and run they prefer. They
 * show no hint when off, as Qt shows none.
 */
export function copyEntries(s: Session, details?: Details): { command: Item; id: Item; name: Item; reference: Item; folder: Item } {
  const row = snapshotOf(s);
  const c = copyState(row, !computerOffline(s.computer), details);
  const launch = shellLaunch(row);
  return {
    command: { label: tr(c.command.label), icon: "link", disabled: !c.command.enabled, action: () => { void copyCommand(row); } },
    id: { label: launch ? tr("Copy launch ID") : tr("Copy session ID"), icon: "copy", disabled: !row.conversationId && !launch,
      hint: row.conversationId || launch ? undefined : tr("This session has no recorded conversation ID."), action: () => { void copySessionId(row); } },
    name: { label: tr("Copy session name"), icon: "copy", action: () => { void copyName(row); } },
    reference: { label: tr("Copy session reference"), icon: "link", disabled: !c.reference, action: () => { void copyReference(row, details); } },
    folder: { label: tr("Copy folder path"), icon: "copy", disabled: !c.folder.enabled, action: () => { void copyFolder(row, details); } },
  };
}

/**
 * The Mute or Unmute entry of a row's context menu (Qt's contextToggleMute),
 * undefined for an archived row. Its hint is always shown: the reason it is
 * off, else what it does.
 */
export function muteEntry(s: Session): Item | undefined {
  const row = snapshotOf(s);
  const m = notificationsState(row, !computerOffline(s.computer), pendingNotifications(s.computer, s.conversationId));
  if (!m) return undefined;
  return { label: tr(m.label), icon: row.muted ? "bell" : "bell-off", disabled: !m.enabled, hint: tr(m.hint), action: () => { void toggleMute(row); } };
}

/**
 * The Start fresh entry of a paused or stopped row (Qt's contextStartFresh and
 * the header's m_freshAction), undefined for other rows. Clicking runs the
 * click-time recheck, then asks.
 */
export function freshActionEntry(s: Session, header = false): Item | undefined {
  const row = snapshotOf(s);
  const m = freshEntry(row, !computerOffline(s.computer), updating(s.computer, s.name), running());
  if (!m) return undefined;
  return {
    label: tr("Start fresh…"), icon: "clear", disabled: !m.enabled, hint: header ? tr(FRESH_TIP) : m.hint && tr(m.hint),
    action: () => {
      const live = stillListed(row);
      // Qt returns silently when the session can no longer start fresh.
      if (live && canStartStopped(live, !computerOffline(live.computer), updating(live.computer, live.name), running())) send({ type: "open", kind: "fresh", row: snapshotOf(live) });
    },
  };
}

/** The listed rows, for the rename dialog's check of names in use. */
function* listedRows(): Iterable<Session> {
  for (const id of catalog.order) {
    const row = catalog.rows[id];
    if (row) yield row;
  }
}

export async function renameSession(row: ActionRow, newName: string): Promise<Outcome> {
  const action = { kind: "rename", new_name: newName, archive_id: row.archiveId ?? null } as const;
  if (row.archiveId) {
    cancelRestoreFollow();
    return perform(row, action).then(refreshArchiveWhenDone);
  }
  const cancel = previewRename(row, newName);
  const out = await perform(row, action);
  if (out.outcome !== "done") cancel();
  return out;
}

/** Qt's rename dialog: the agent and project stay; only the tag after them is edited. */
function RenameDialog(props: { row: ActionRow; close: () => void }) {
  const { prefix, tag: oldTag } = renameParts(props.row.name);
  const [value, setValue] = createSignal(oldTag);
  // Checked as the text changes; the listed names are read then, not followed.
  const problem = createMemo(() => {
    const tag = value();
    return untrack(() => renameProblem(tag, props.row, listedRows()));
  });
  const submit = (e?: Event) => {
    e?.preventDefault();
    const tag = value();
    if (tag === oldTag || renameProblem(tag, props.row, listedRows())) return;
    props.close();
    void renameSession(props.row, prefix + tag);
  };
  return (
    <form onSubmit={submit}>
      <div class="dlg-head"><Icon name="pencil" size={18} class="accent" /><h2 id="action-dlg-title">{tr("Rename session")}</h2></div>
      <div class="dlg-body">
        <div class="dlg-detail dlg-context">{props.row.machine} / {prefix.slice(0, -1)}</div>
        <label class="dlg-label" for="rename-tag">{tr("Session name")}</label>
        <TextInput id="rename-tag" data-initial class="dlg-input" placeholder={tr("e.g. release planning")} value={value()} onInput={(e) => setValue(e.currentTarget.value)} />
        <div class="dlg-detail ell" title={prefix + value()}>{prefix + value()}</div>
        <Show when={problem()}><div class="dlg-error">{problem()}</div></Show>
      </div>
      <div class="dlg-foot">
        <span class="spacer" />
        <button type="button" class="btn" onClick={props.close}>{tr("Cancel")}</button>
        <button type="submit" class="btn primary" disabled={!!problem() || value() === oldTag}>{tr("Rename")}</button>
      </div>
    </form>
  );
}

export function StopSavedDialog(props: { row: ActionRow; close: () => void }) {
  const impact = createTaskImpact(props.row);
  const submit = () => {
    if (impact.blocked()) return;
    const settle = impact.capture();
    props.close();
    void perform(props.row, { kind: "stop_saved" }).then(settle);
  };
  return (
    <>
      <div class="dlg-head"><Icon name="circle-stop" size={18} class="accent" /><h2 id="action-dlg-title">{tr("Stop session?")}</h2></div>
      <div class="dlg-body">
        <div class="confirm-body" id="action-dlg-body">{tr("Stop %1? Any running turn ends. You can resume the conversation from Saved.", props.row.name)}</div>
        <div class="dlg-detail">{tr("Computer: %1", props.row.machine)}</div>
        <impact.Panel />
      </div>
      <div class="dlg-foot">
        <span class="spacer" />
        <button type="button" class="btn solid-danger" onClick={submit} disabled={impact.blocked()}>{tr("Stop session")}</button>
        <button type="button" class="btn primary" data-initial autofocus onClick={props.close}>{tr("Cancel")}</button>
      </div>
    </>
  );
}

const REMOVE_AFTER_STOP = "workspace/removeWorktreeAfterTermination";

export function TerminateDialog(props: { row: ActionRow; close: () => void }) {
  const impact = createTaskImpact(props.row);
  const copy = terminateCopy(props.row);
  const shell = untrackedShell(props.row);
  const [terminal, setTerminal] = createSignal<Extract<Action, { kind: "terminate_shell" }>>();
  const [terminalError, setTerminalError] = createSignal("");
  const target = !shell && copy.action === "terminate" && props.row.gitWorktree !== false && props.row.conversationId
    ? targetOf(props.row, "terminate") : undefined;
  const [review, setReview] = createSignal<CleanupOfferState>();
  const offer = () => review()?.offer?.id ?? undefined;
  const manual = () => review()?.offer?.manual;
  const root = () => review()?.offer?.root || props.row.gitRoot;
  const programs = () => review()?.offer?.programs ?? [];
  const preferred = !!target && untrack(() => flag(REMOVE_AFTER_STOP));
  const [remove, setRemove] = createSignal(preferred);
  const [expired, setExpired] = createSignal(false);
  const waiting = () => remove() && (expired() || !offer() && !manual());
  const mode = () => !remove() ? "archive" : waiting() ? "waiting" : manual() ? "review" : "remove";
  // The live child sessions as the dialog opened; a verified shell has none.
  const children = shell ? { ending: [], staying: [] } : untrack(() => childOfferFor(props.row, "terminate"));
  const [alsoChildren, setAlsoChildren] = createSignal(false);
  let closed = false, consumed = false, submitting = false;
  let cleanupRead: Promise<string | undefined> | undefined;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let deadline = Infinity;
  const expire = () => {
    if (!closed && !submitting && performance.now() >= deadline) setExpired(true);
  };
  const check = () => {
    if (!target || closed || submitting) return;
    const previous = offer();
    clearTimeout(timer);
    deadline = Infinity;
    setReview(undefined);
    setExpired(false);
    cleanupRead = (async () => {
      if (previous) {
        try { await terminationCleanupCancel(previous); }
        catch (error) {
          if (!closed) setReview({ error: String(error) });
          return String(error);
        }
      }
      if (closed) return;
      const start = performance.now();
      return readCleanupOffer(target, { offer: terminationCleanupOffer, cancel: terminationCleanupCancel }, () => !closed, state => {
        if (state.offer?.id && state.offer.remaining_millis !== undefined) {
          // Leave time for Undo. The native owner is the final expiry check.
          deadline = start + state.offer.remaining_millis - 5000;
          expire();
          timer = setTimeout(expire, Math.max(0, Math.ceil(deadline - performance.now())));
        }
        setReview(state);
      });
    })();
  };
  onMount(() => {
    if (shell) {
      void captureUntrackedShell(props.row).then((action) => { if (!closed) setTerminal(action); })
        .catch(() => { if (!closed) setTerminalError(UNVERIFIED_SHELL); });
      return;
    }
    if (!target?.conversation_id) return;
    window.addEventListener("focus", expire);
    document.addEventListener("visibilitychange", expire);
    check();
  });
  onCleanup(() => {
    closed = true;
    clearTimeout(timer);
    window.removeEventListener("focus", expire);
    document.removeEventListener("visibilitychange", expire);
    const id = offer();
    if (id && !consumed) void terminationCleanupCancel(id).catch(() => {});
  });
  const submit = async () => {
    expire();
    if (closed || submitting || impact.blocked() || waiting() || shell && !terminal()) return;
    submitting = true;
    const chosen = alsoChildren() ? children.ending : [];
    const id = remove() ? offer() : undefined;
    const released = !id ? offer() : undefined;
    consumed = !!id || !!released;
    const folder = !target || id ? undefined : remove() && manual()
      ? { choice: "review" as const, root: root()! }
      : { choice: "keep" as const };
    const settle = impact.capture();
    props.close();
    // An unpublished review already owns the native write lane. Its late
    // offer must finish cancellation before the ordinary End can reserve it.
    if (!id && cleanupRead) {
      const refusal = await waitForCleanupOffer(cleanupRead);
      if (refusal) { notify("error", refusal, true); void endAfter("terminate", props.row, undefined, chosen); return; }
    }
    if (released) {
      try { await terminationCleanupCancel(released); }
      catch (error) { notify("error", String(error), true); void endAfter("terminate", props.row, undefined, chosen); return; }
    }
    // The children only after this session's own outcome, never with its folder choice.
    void end(props.row, terminal() ?? copy.action, id ?? folder).then((out) => {
      // A manual review alone never opts a later session into removal.
      if (preferred && folder?.choice === "keep" && out.outcome === "done") {
        void setSetting(REMOVE_AFTER_STOP, false);
      }
      void settle(out);
      return endAfter("terminate", props.row, out, chosen);
    });
  };
  const reviewFolder = () => {
    // Opening the existing review neither terminates nor removes anything.
    const { computer } = props.row;
    const path = root();
    if (!path) return;
    props.close();
    void import("../../store/worktreeCleanup").then(({ openWorktreeReview }) => openWorktreeReview(computer, path, path))
      .catch((error) => notify("error", String(error), true));
  };
  const removeLabel = tr("Stop and remove folder");
  const reviewLabel = tr("Stop and review removal…");
  return (
    <>
      <div class="dlg-head">
        <span class="terminate-icon"><Icon name="circle-stop" size={19} /></span>
        <h2 id="action-dlg-title">{copy.title}</h2>
        <span class="terminate-machine" title={copy.detail}>
          <Icon name="monitor" size={14} />
          <span id="action-dlg-machine" class="sr-only">{copy.detail}</span>
          <bdi class="ell" aria-hidden="true">{props.row.machine}</bdi>
        </span>
      </div>
      <div class="dlg-body">
        <div id="action-dlg-body">
          <div class="terminate-name" dir="auto">{props.row.name}</div>
          <p>{shell ? tr("The terminal will close without archiving. The working folder will be kept. Detached jobs may continue running.") : copy.text}</p>
        </div>
        <Show when={shell}>
          <div role="status" class="terminate-shell">
            <Show when={!terminal() && !terminalError()}>{tr("Checking terminal…")}</Show>
            <Show when={terminalError()}><p class="dlg-error">{tr(terminalError())}</p></Show>
          </div>
        </Show>
        <Show when={target}>
          <section class="terminate-folder" aria-label={tr("Working folder")}>
            <div class="terminate-path"><Icon name="folder" size={15} /><bdi>{root() || tr("Working folder")}</bdi></div>
            <div class="terminate-choices" role="radiogroup" aria-label={tr("Working folder")} aria-describedby="terminate-folder-status">
              <label>
                <input type="radio" name="folder" value="keep" checked={!remove()} onChange={() => setRemove(false)} />
                {tr("Keep working folder")}
              </label>
              <label>
                <input type="radio" name="folder" value="remove" checked={remove()} onChange={() => setRemove(true)} />
                {tr("Remove working folder")}
              </label>
            </div>
            <div id="terminate-folder-status" aria-live="polite">
              <Show when={!remove()}><p>{tr("Automatic cleanup will skip this folder.")}</p></Show>
              <Switch fallback={<p>{tr("Folder removal is unavailable for this session.")}</p>}>
                <Match when={!review()}>
                  <p class="terminate-pending" role="status"><Icon name="loader-circle" class="su-spin" size={15} />{tr("Checking working folder…")}</p>
                </Match>
                <Match when={expired()}>
                  <p>{tr("This program list expired. Check again before removing the folder.")}</p>
                </Match>
                <Match when={review()?.error}>
                  {error => <CleanupOfferNotice error={error()} review={root() ? reviewFolder : undefined} />}
                </Match>
                <Match when={manual()}>{preview => <>
                  <p>{tr("Zerus couldn’t verify who created this worktree. After stopping, review the files and confirm removal separately.")}</p>
                  <FileSummary data={preview()} id={preview().inspection} path={root()!} />
                </>}</Match>
                <Match when={offer()}>
                  <TerminationPrograms programs={programs()} />
                  <Show when={review()?.offer?.root}>
                    <OwnedFolderFiles id={offer()!} path={root()!} />
                  </Show>
                  <Show when={remove()}><p>{tr("Zerus checks for local changes and keeps your branch.")}</p></Show>
                </Match>
              </Switch>
              <Show when={review() && (!offer() && !manual() || expired())}>
                <button class="btn" type="button" onClick={check}>{tr("Check again")}</button>
              </Show>
            </div>
          </section>
        </Show>
        <ChildSessions action="terminate" offer={children} checked={alsoChildren()} onChange={setAlsoChildren} />
        <impact.Panel />
      </div>
      <div class="dlg-foot">
        <span class="spacer" />
        {/* Enabling removal after discovery requires a fresh press. */}
        <Show keyed when={mode()}>{action =>
          <button type="button" class="btn solid-danger" onClick={submit} disabled={action === "waiting" || impact.blocked() || shell && !terminal()}
            data-alternate={target ? (action === "archive" ? removeLabel : copy.confirm) : undefined}
            data-review={target ? (action === "review" ? removeLabel : reviewLabel) : undefined}>
            <span>{action === "archive" ? copy.confirm : action === "review" ? reviewLabel : removeLabel}</span>
          </button>
        }</Show>
        <button type="button" class="btn primary" data-initial autofocus onClick={props.close}>{tr("Cancel")}</button>
      </div>
    </>
  );
}

/** The most child sessions a confirmation names one by one; the rest are counted. */
const CHILDREN_SHOWN = 50;

/**
 * A parent's live child sessions in its Terminate or Archive confirmation
 * (zerus-sa9qn.17): the opt-in, off by default, with the children the action
 * would end, and the children it cannot end now, which stay as they are. The
 * copy says that the count covers every level, that Terminate kills a child
 * without an HGS archive (the batch asks nothing more), and that a stopped or
 * paused child stays here while `hgs terminate --with-children` archives it.
 */
function ChildSessions(props: { action: ChildAction; offer: ChildOffer; checked: boolean; onChange: (checked: boolean) => void }) {
  const names = (rows: readonly SelectionRow[], line: (s: SelectionRow) => string = (s) => s.name) => (
    <ul class="dlg-children" style={{ "max-height": "140px", overflow: "auto", margin: "4px 0 6px", "padding-left": "24px", "list-style": "none", color: "var(--z-color-dim)", "font-size": "var(--fs-sm)" }}>
      <For each={rows.slice(0, CHILDREN_SHOWN)}>{(s) => <li dir="auto" class="ell" title={line(s)}>{line(s)}</li>}</For>
      <Show when={rows.length > CHILDREN_SHOWN}><li>{tr("+%1 more", rows.length - CHILDREN_SHOWN)}</li></Show>
    </ul>
  );
  const killed = props.action === "terminate" ? props.offer.ending.filter(killedByTerminate).length : 0;
  const stopped = props.action === "terminate" && props.offer.staying.some(stoppedChild);
  return (
    <Show when={props.offer.ending.length + props.offer.staying.length > 0}>
      <section class="dlg-child-sessions" aria-label={tr("Child sessions")}>
        <Show when={props.offer.ending.length > 0}>
          <label class="check" style={{ "margin-top": "10px" }}><input type="checkbox" checked={props.checked} onChange={(e) => props.onChange(e.currentTarget.checked)} /> {childChoiceText(props.action, props.offer.ending.length)}</label>
          {names(props.offer.ending, (s) => childLineText(props.action, s))}
          <p class="hint">{childHintText(props.action)}</p>
          <Show when={killed > 0}><p class="hint dlg-child-killed">{childKillText(killed)}</p></Show>
        </Show>
        <Show when={props.offer.staying.length > 0}>
          <p class="hint" style={{ "margin-top": "8px" }}>{childStayText(props.action, props.offer.staying.length)}</p>
          {names(props.offer.staying)}
          <Show when={stopped}><p class="hint dlg-child-stopped">{childStoppedText()}</p></Show>
        </Show>
      </section>
    </Show>
  );
}

function ArchiveFolders(props: { keep: boolean; change: (keep: boolean) => void }) {
  return (
    <fieldset class="archive-folders">
      <legend>{tr("Working folders")}</legend>
      <label>
        <input type="radio" name="archive-folders" value="cleanup" checked={!props.keep} onChange={() => props.change(false)} />
        <span><strong>{tr("Clean up working folders")}</strong>
          <small>{tr("Remove clean, unused worktrees created by Zerus where automatic cleanup is enabled. Folders with local files or changes stay for review.")}</small>
        </span>
      </label>
      <label>
        <input type="radio" name="archive-folders" value="keep" checked={props.keep} onChange={() => props.change(true)} />
        <span><strong>{tr("Keep working folders")}</strong>
          <small>{tr("Exclude these worktrees from automatic cleanup now and in future checks.")}</small>
        </span>
      </label>
    </fieldset>
  );
}

const archiveLabel = (keep: boolean) => keep ? tr("Archive and keep folders") : tr("Archive and clean up");

/**
 * Move to archive of a parent with live child sessions (zerus-sa9qn.17): the
 * archive runs as from the menu, then, only when chosen, each listed child
 * through its own Move to archive.
 */
export function ArchiveDialog(props: { row: ActionRow; close: () => void }) {
  const impact = createTaskImpact(props.row);
  const children = untrack(() => childOfferFor(props.row, "archive"));
  const [alsoChildren, setAlsoChildren] = createSignal(false);
  const [keep, setKeep] = createSignal(false);
  const folders = () => archiveFolder(props.row) || (alsoChildren() && children.ending.some(archiveFolder));
  const submit = () => {
    const chosen = alsoChildren() ? children.ending : [];
    if (impact.blocked()) return;
    const protect = folders() && keep();
    const settle = impact.capture();
    props.close();
    const archive = protect && canKeepOnArchive(props.row)
      ? perform(props.row, { kind: "archive" }, { folder: { choice: "keep" } })
      : perform(props.row, { kind: "archive" });
    void archive.then(refreshArchiveWhenDone).then((out) => {
      void settle(out);
      return protect ? endAfter("archive", props.row, out, chosen, true) : endAfter("archive", props.row, out, chosen);
    });
  };
  return (
    <>
      <div class="dlg-head"><Icon name="archive" size={18} class="accent" /><h2 id="action-dlg-title">{tr("Move to archive?")}</h2></div>
      <div class="dlg-body">
        <div class="confirm-body" id="action-dlg-body">{tr("Move %1 to Archive?", props.row.name)}</div>
        <div class="dlg-detail">{tr("Computer: %1", props.row.machine)}</div>
        <ChildSessions action="archive" offer={children} checked={alsoChildren()} onChange={setAlsoChildren} />
        <Show when={folders()}>
          <Show when={archiveFolder(props.row)}><bdi class="archive-folder-path">{props.row.gitRoot || props.row.cwdPath}</bdi></Show>
          <ArchiveFolders keep={keep()} change={setKeep} />
        </Show>
        <impact.Panel />
      </div>
      <div class="dlg-foot">
        <span class="spacer" />
        <button type="button" class="btn" classList={{ primary: folders() }} onClick={submit} disabled={impact.blocked()}>
          {folders() ? archiveLabel(keep()) : alsoChildren() ? tr("Archive %n sessions", 1 + children.ending.length) : tr("Move to archive")}
        </button>
        <button type="button" class="btn" classList={{ primary: !folders() }} data-initial autofocus onClick={props.close}>{tr("Cancel")}</button>
      </div>
    </>
  );
}

/**
 * Forget saved session or Forget archived session (Qt terminateSession): the
 * confirm button acts only on the instance the dialog named.
 */
function ForgetDialog(props: { row: ActionRow; bound: ForgetScope; close: () => void }) {
  const archived = props.row.state === "archived";
  const copy = archived ? forgetArchivedCopy(props.row) : forgetCopy(props.row, props.bound.binding);
  return (
    <>
      <div class="dlg-head"><Icon name="triangle-alert" size={18} class="accent" /><h2 id="action-dlg-title">{copy.title}</h2></div>
      <div class="dlg-body">
        <div class="confirm-body" id="action-dlg-body">{copy.text}</div>
        <div class="dlg-detail">{copy.detail}</div>
      </div>
      <div class="dlg-foot">
        <span class="spacer" />
        <button type="button" class="btn solid-danger" onClick={() => { props.close(); void (archived ? forgetArchived(props.row) : forget(props.row, props.bound)); }}>{copy.confirm}</button>
        <button type="button" class="btn primary" data-initial autofocus onClick={props.close}>{tr("Cancel")}</button>
      </div>
    </>
  );
}

/** Resume and open terminal's one question (Qt's confirmLocalStart before `hgs a`, SessionsWindow.cpp:5469-5472). */
function ResumeTerminalDialog(props: { row: ActionRow; answer: (confirmed: boolean) => void; close: () => void }) {
  onCleanup(() => props.answer(false));
  const confirm = () => { props.answer(true); props.close(); };
  return (
    <>
      <div class="dlg-head"><Icon name="square-terminal" size={18} class="accent" /><h2 id="action-dlg-title">{tr("Resume and open terminal?")}</h2></div>
      <div class="dlg-body"><div class="confirm-body" id="action-dlg-body" style={{ "white-space": "pre-line" }}>
        {tr("Resume %1 on %2, then open its terminal.\n\nThe agent continues its saved conversation. The terminal opens once this same session reports running.", props.row.name, props.row.machine)}
      </div></div>
      <div class="dlg-foot">
        <span class="spacer" />
        <button type="button" class="btn" onClick={confirm}>{tr("Resume and open terminal")}</button>
        <button type="button" class="btn primary" data-initial autofocus onClick={props.close}>{tr("Cancel")}</button>
      </div>
    </>
  );
}

function FreshDialog(props: { row: ActionRow; close: () => void }) {
  const copy = freshCopy(props.row);
  const confirm = () => {
    props.close();
    const live = catalog.rows[props.row.key];
    if (!live || !freshStillValid(snapshotOf(live), props.row, !computerOffline(live.computer), updating(live.computer, live.name), running())) {
      notify("error", tr(FRESH_CHANGED), true);
      return;
    }
    notify("info", tr("Starting %1 with a new conversation…", props.row.name));
    void perform(snapshotOf(live), { kind: "start_fresh" });
  };
  return (
    <>
      <div class="dlg-head"><Icon name="triangle-alert" size={18} class="accent" /><h2 id="action-dlg-title">{copy.title}</h2></div>
      <div class="dlg-body"><div class="confirm-body" id="action-dlg-body" style={{ "white-space": "pre-line" }}>{copy.text}</div></div>
      <div class="dlg-foot">
        <span class="spacer" />
        <button type="button" class="btn solid-danger" onClick={confirm}>{copy.confirm}</button>
        <button type="button" class="btn primary" data-initial autofocus onClick={props.close}>{tr("Cancel")}</button>
      </div>
    </>
  );
}

/**
 * A selection's end action (Qt's confirmSelectionAction): the text,
 * the targets behind a disclosure as Qt's detailed text, Cancel focused and
 * the default. Closing it any other way (Escape, another dialog) answers no.
 */
function BatchDialog(props: { copy: BatchConfirmation; answer: (confirmed: BatchAnswer) => void; close: () => void }) {
  const [keep, setKeep] = createSignal(false);
  const archive = props.copy.archive;
  onCleanup(() => props.answer(false));
  return (
    <>
      <div class="dlg-head"><Icon name={archive ? "archive" : "triangle-alert"} size={18} class="accent" /><h2 id="action-dlg-title">{props.copy.title}</h2></div>
      <div class="dlg-body">
        <div class="confirm-body" id="action-dlg-body" style={{ "white-space": "pre-line" }}>{props.copy.text}</div>
        <details class="dlg-detail">
          <summary>{tr("Show details")}</summary>
          <div style={{ "white-space": "pre-line", "max-height": "160px", overflow: "auto" }}>{props.copy.details.join("\n")}</div>
        </details>
        <Show when={archive?.folders}><ArchiveFolders keep={keep()} change={setKeep} /></Show>
      </div>
      <div class="dlg-foot">
        <span class="spacer" />
        <button type="button" class="btn" classList={{ "solid-danger": !archive, primary: !!archive }}
          onClick={() => { props.answer(archive?.folders && keep() ? "keep" : true); props.close(); }}>
          {archive?.folders ? archiveLabel(keep()) : props.copy.confirm}
        </button>
        <button type="button" class="btn" classList={{ primary: !archive }} data-initial autofocus onClick={props.close}>{tr("Cancel")}</button>
      </div>
    </>
  );
}

/**
 * One modal host for the dialogs. In one code path it opens the modal,
 * then focuses the dialog's initial control (the tag field with its text
 * selected, or Cancel). Escape closes through the dialog's own cancel.
 */
export function ActionDialogs() {
  let el: HTMLDialogElement | undefined;
  createEffect(() => {
    const state = open();
    if (!el) return;
    if (!state) { if (el.open) el.close(); return; }
    if (!el.open) el.showModal();
    queueMicrotask(() => {
      const initial = el?.querySelector<HTMLElement>("[data-initial]");
      initial?.focus();
      if ((state.kind === "rename" || state.kind === "fork") && initial instanceof HTMLInputElement) initial.select();
    });
  });
  const terminate = () => open()?.kind === "terminate";
  const wide = () => open()?.kind === "fork" || open()?.kind === "switch";
  const isAlert = () => !!open() && open()?.kind !== "rename" && !wide();
  return (
    <dialog class="dlg" classList={{ "terminate-dialog": terminate() }} ref={el}
      role={isAlert() ? "alertdialog" : "dialog"} aria-labelledby="action-dlg-title"
      aria-describedby={terminate() ? "action-dlg-machine action-dlg-body" : isAlert() ? "action-dlg-body" : undefined}
      style={{ width: terminate() ? undefined : wide() ? "480px" : "460px" }}
      onClose={e => { if (!e.currentTarget.open) closeDialog(); }}>
      <Show when={open()} keyed>
        {(p) => (p.kind === "fork" ? <ForkDialog row={p.row} details={p.details} close={closeDialog} />
          : p.kind === "switch" ? <SwitchDialog row={p.row} close={closeDialog} /> : p.kind === "rename" ? <RenameDialog row={p.row} close={closeDialog} />
          : p.kind === "fresh" ? <FreshDialog row={p.row} close={closeDialog} /> : p.kind === "forget" ? <ForgetDialog row={p.row} bound={p.bound} close={closeDialog} />
          : p.kind === "batch" ? <BatchDialog copy={p.copy} answer={p.answer} close={closeDialog} /> : p.kind === "terminate" ? <TerminateDialog row={p.row} close={closeDialog} />
          : p.kind === "stop_saved" ? <StopSavedDialog row={p.row} close={closeDialog} />
          : p.kind === "archive" ? <ArchiveDialog row={p.row} close={closeDialog} />
          : p.kind === "resume_terminal" ? <ResumeTerminalDialog row={p.row} answer={p.answer} close={closeDialog} /> : null)}
      </Show>
    </dialog>
  );
}
