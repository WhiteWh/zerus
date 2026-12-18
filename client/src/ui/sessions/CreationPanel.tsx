import { For, Show, createEffect, createMemo, createSignal } from "solid-js";
import { tr } from "../../i18n";
import { BUTTON, PROGRESS, WORKTREE_STORE_COMMAND, WORKTREE_STORE_EXPLANATION, WORKTREE_STORE_FAILED, WORKTREE_STORE_PEER_MAC,
  WORKTREE_STORE_PEER_REVIEW, WORKTREE_STORE_READY, activeCreation, computerOf, createDetailsView, elapsed, fixFolderRights, panelButtons, panelStatus,
  rowDetail, sandboxFolderOf, stageCaption, worktreeStoreRefusalId } from "./creations-ui";
import { cardVersion, creationDetailsText, editChoices, hideCreation, recoverCreation, returnToFilters, runCreationAction, selectedCard } from "../../store/creations";
import { machineCards } from "../../store/machines";
import { now, toast } from "../../store/ui";
import { copyText, sandboxFolderGrant } from "../../bridge";
import { teamConfirm } from "../../store/teamConfirm";
import { agentKind } from "../../store/catalog";
import { AgentGlyph, AGENT_LABEL, Icon } from "../lib/icons";
import type { CreationCard } from "../../types";
import "../styles/creations.css";

function stageClock(at: number) {
  const d = new Date(at * 1000);
  return at > 0 && Number.isFinite(d.getTime()) ? d.toTimeString().slice(0, 8) : "";
}

function creationTone(card: CreationCard) {
  if (activeCreation(card)) return "active";
  if (card.state === "failed" || card.state === "storage_error") return "error";
  if (card.state === "unknown" || card.state === "recover") return "review";
  if (card.state === "store_ready" || card.state === "bound") return "ready";
  return "quiet";
}

function Progress(props: { card: CreationCard }) {
  const c = () => props.card;
  const agent = () => agentKind(c().cmd);
  const target = () => c().destination || c().target;
  const tone = () => creationTone(c());
  const message = () => c().error && !c().worktree_store_ready && rowDetail(c());
  const slow = () => activeCreation(c()) && now() - (c().updated || c().created) >= 30;
  return <>
    <header class="cr-head">
      <span class="cr-glyph"><AgentGlyph agent={agent()} size={24} /></span>
      <div class="cr-identity">
        <h1 class="cr-title">{c().tag}</h1>
        <div class="cr-meta">
          <span>{AGENT_LABEL[agent()]}</span>
          <Show when={c().project}>{project => <span><Icon name="layers" size={13} />{project()}</span>}</Show>
          <span><Icon name="monitor" size={13} />{computerOf(c())}</span>
        </div>
      </div>
      <span class="cr-timer tabular" role="timer" aria-label={panelStatus(c(), now())}><Icon name="clock" size={14} />{elapsed(c(), now())}</span>
    </header>
    <Show when={target() || c().branch}>
      <div class="cr-location">
        <Show when={target()}>{path => <div><Icon name="folder" /><code>{path()}</code></div>}</Show>
        <Show when={c().branch}>{branch => <div><Icon name="git-branch" /><code>{branch()}</code></div>}</Show>
      </div>
    </Show>
    <div class="cr-progress" data-tone={tone()}>
      <ol class="cr-steps" aria-label={tr(PROGRESS)}>
        <For each={c().previous_steps}>{step =>
          <li><span class="cr-node" /><span>{stageCaption(step.caption).replace(/…$/, "")}</span>
            <time class="tabular">{stageClock(step.at)}</time></li>
        }</For>
        <li class="cr-current" aria-current="step">
          <span class="cr-node">
            <Show when={tone() !== "active"} fallback={<span class="cr-spin" />}>
              <Icon name={tone() === "ready" ? "check" : tone() === "quiet" ? "pause" : "circle-alert"} size={16} />
            </Show>
          </span>
          <span role="status">{stageCaption(c().caption)}</span>
          <time class="tabular">{stageClock(c().updated || c().created)}</time>
        </li>
      </ol>
      <Show when={message()}>{reason => <p class="cr-note" role="status">{reason()}</p>}</Show>
      <Show when={slow()}><p class="cr-note">{tr("This is taking longer than usual. The last confirmed stage is shown above.")}</p></Show>
    </div>
  </>;
}

// Keep native diagnostics selectable and preserve their scroll through refreshes.
// Actions always use the selected operation, including during recovery.
export function CreationPanel() {
  let scroll: HTMLDivElement | undefined;
  let log: HTMLDetailsElement | undefined;
  let text: HTMLTextAreaElement | undefined;
  let details: { element: HTMLTextAreaElement; view: ReturnType<typeof createDetailsView> } | undefined;
  const card = selectedCard;
  const id = createMemo(() => card()?.id);
  const [fixing, setFixing] = createSignal<"idle" | "fixing" | "elevated" | "fixed">("idle");

  // Task #247: Qt's Fix folder rights (SessionsWindow.cpp:2007-2035): grant
  // the Windows user full control of the folder a DeepSeek sandbox error
  // names; a folder another account owns asks Windows for an administrator
  // (the second call's --elevated), and either way the session starts again.
  const grant = async (shown: CreationCard, elevated: boolean): Promise<void> => {
    const folder = sandboxFolderOf(shown.error);
    if (!folder) return;
    const confirmed = elevated
      ? await teamConfirm.ask({
          name: "creationGrantAdmin", title: tr("Grant as administrator"),
          text: tr("Another account owns\n%1\nso your user cannot change its rights.\n\nWindows will ask an administrator to approve adding full control for your user to this folder. Nothing else changes and no ownership is taken.", folder),
          action: tr("Yes"),
        })
      : await teamConfirm.ask({
          name: "creationFixAccess", title: tr("Fix folder rights"),
          text: tr("Give your Windows user full control of\n%1\n\nThe DeepSeek sandbox needs it to start a session there. Only your own access to this folder changes.", folder),
          action: tr("Yes"),
        });
    if (!confirmed) return;
    setFixing(elevated ? "elevated" : "fixing");
    try {
      const result = await sandboxFolderGrant(folder, elevated);
      if (!result.ok) {
        const error = result.error || tr("unknown error");
        if (!elevated && (error.includes("os error 5") || error.includes("another account owns it"))) {
          setFixing("idle");
          await grant(shown, true);
          return;
        }
        setFixing("idle");
        toast(tr("The folder rights were not changed: %1", error), "", "error", true);
        return;
      }
      setFixing("fixed");
      toast(tr("Folder rights fixed; starting the session again."), "");
      await runCreationAction(shown.id, shown.can_resume ? "resume" : "check");
    } catch (error) {
      setFixing("idle");
      toast(tr("The folder rights were not changed: %1", String(error)), "", "error", true);
    }
  };
  const copyCommand = () => void copyText(WORKTREE_STORE_COMMAND).then(
    () => toast(tr("Copied"), tr("The command is on the clipboard")),
    () => toast(tr("Not copied"), tr("The clipboard is unavailable"), "error"),
  );

  createEffect(() => {
    id();
    if (scroll) scroll.scrollTop = 0;
    if (log) log.open = false;
  });

  createEffect(() => {
    if (!text) return;
    if (details?.element !== text) details = { element: text, view: createDetailsView(text) };
    const current = id();
    if (current !== undefined) {
      cardVersion(current);
      now();
    }
    const answer = details.view.read(current);
    if (current === undefined) return;
    creationDetailsText(current).then(answer, () => {});
  });

  return (
    <section class="detail cr-detail"><div class="cr-scroll" ref={scroll}>
      <Show when={card()}>{(c) => {
        const buttons = () => panelButtons(c());
        const peerRefusal = () => c().host && worktreeStoreRefusalId(c());
        const canRecover = () => c().worktree_recovery && (!c().host ||
          (peerRefusal() && machineCards[c().host]?.platform === "macos"));
        return (
          <div class="cr-sheet">
            <Progress card={c()} />
            <Show when={peerRefusal() && !canRecover() && !c().worktree_store_ready}>
              <div class="cr-recovery" role="note"><p>{tr(WORKTREE_STORE_PEER_REVIEW, c().host)}</p></div>
            </Show>
            <Show when={canRecover() || c().worktree_store_ready}>
              <div class="cr-recovery">
                <Show when={!c().worktree_store_ready} fallback={<p class="cr-recovery-ready">{tr(WORKTREE_STORE_READY)}</p>}>
                  <Show when={!c().host} fallback={<p>{tr(WORKTREE_STORE_PEER_MAC, c().host)}</p>}>
                    <p>{tr(WORKTREE_STORE_EXPLANATION)}</p>
                    <div class="cr-command"><code>{WORKTREE_STORE_COMMAND}</code><button class="btn small" onClick={copyCommand}>{tr(BUTTON.copy)}</button></div>
                  </Show>
                  <Show when={c().worktree_recovery_error}>{(error) => <p class="cr-recovery-error" role="alert">{tr(WORKTREE_STORE_FAILED, error())}</p>}</Show>
                  <button class="btn primary" onClick={() => void recoverCreation(c().id)}>{tr(BUTTON.recover)}</button>
                </Show>
              </div>
            </Show>
            <details class="cr-log" ref={log}>
              <summary><Icon name="chevron-right" size={14} />{tr("Full log")}</summary>
              <textarea class="field cr-text" readonly aria-label={tr(PROGRESS)} ref={text} />
            </details>
            <div class="cr-actions">
              <Show when={buttons().resume}><button class="btn primary" onClick={() => void runCreationAction(c().id, "resume")}>{tr(BUTTON.resume)}</button></Show>
              <Show when={buttons().check}><button class="btn" classList={{ primary: !buttons().resume }} onClick={() => void runCreationAction(c().id, "check")}>{tr(BUTTON.check)}</button></Show>
              <Show when={buttons().stop}>
                <button class="btn danger" disabled={!buttons().stopEnabled} onClick={() => void runCreationAction(c().id, "stop")}>{tr(buttons().stopText)}</button>
              </Show>
              <Show when={buttons().edit}><button class="btn" classList={{ primary: !buttons().resume && !buttons().check }} onClick={() => void editChoices(c().id)}>{tr(c().worktree_fenced || c().worktree_store_ready ? BUTTON.recreate : BUTTON.edit)}</button></Show>
              <Show when={fixFolderRights(c())}>
                <button class="btn" data-action="creation-fix-folder-rights" disabled={fixing() !== "idle" && fixing() !== "fixed"}
                  title={tr("Give your Windows user full control of this folder, which the DeepSeek sandbox needs")}
                  onClick={() => void grant(c(), false)}>
                  {fixing() === "fixing" ? tr(BUTTON.fixing) : fixing() === "elevated" ? tr(BUTTON.elevated) : fixing() === "fixed" ? tr(BUTTON.fixed) : tr(BUTTON.fix)}
                </button>
              </Show>
              <span class="grow" />
              <button class="btn" onClick={() => void hideCreation(c().id)}>{tr(BUTTON.hide)}</button>
              <button class="btn cr-back" onClick={returnToFilters}>{tr(BUTTON.back)}</button>
            </div>
          </div>
        );
      }}</Show>
    </div></section>
  );
}
