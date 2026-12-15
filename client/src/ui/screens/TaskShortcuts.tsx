import { createSignal, onCleanup, Show } from "solid-js";
import { copyText } from "../../bridge";
import { tr } from "../../i18n";
import { notify } from "../../store/actions";
import { setDetailTab } from "../../store/ui";
import { Icon } from "../lib/icons";

/** Leave Task View in the current session, independent of the task's executor. */
export function BackToActivity() {
  return <button type="button" class="btn small tv-activity" title={tr("Back to the current session's Activity")}
    onClick={() => setDetailTab("activity")}>
    <Icon name="chevron-left" size={14} />{tr("Activity")}
  </button>;
}

/** The inspector is reused across tasks. Scope pending clipboard feedback to the displayed ID. */
export function TaskId(props: { id: string; card?: boolean }) {
  return <Show keyed when={props.id}>{id => {
    const [copied, setCopied] = createSignal(false);
    let active = true, pending = false, reset: ReturnType<typeof setTimeout> | undefined;
    onCleanup(() => { active = false; clearTimeout(reset); });
    const copy = async (event: MouseEvent) => {
      event.stopPropagation();
      if (pending) return;
      pending = true;
      clearTimeout(reset);
      setCopied(false);
      try {
        await copyText(id);
        if (!active) return;
        setCopied(true);
        reset = setTimeout(() => setCopied(false), 1600);
      } catch {
        if (active) notify("error", tr("The clipboard is unavailable"));
      } finally {
        pending = false;
      }
    };
    const label = () => copied() ? tr("Copied") : tr("Copy task ID %1", id);
    return <button type="button" class={`mono task-id ${props.card ? "tk-id" : "tv-id"}`}
      classList={{ copied: copied() }} aria-label={label()} title={label()}
      on:pointerdown={event => event.stopPropagation()}
      on:mousedown={event => { if (event.button === 0) event.preventDefault(); }}
      onClick={copy}>
      {id}<Icon name={copied() ? "check" : "copy"} size={props.card ? 11 : 13} />
    </button>;
  }}</Show>;
}
