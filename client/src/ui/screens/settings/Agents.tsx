import { For, Show, createSignal, onCleanup, onMount } from "solid-js";
import { withoutCode } from "../../../store/sentences";
import { tr, trc, trNoop } from "../../../i18n";
import { agentPreviews } from "../../../store/agyPreview";
import type { AgentPreviewProvider } from "../../../bridge";
import { providerName } from "../../lib/usage";
import { catalog } from "../../../store/catalog";
import { Group, Row, SectionHead, Switch } from "./ui";
import { Icon, AgentGlyph } from "../../lib/icons";
import type { Status } from "../../sessions/types";

const INACTIVE_STATUSES = new Set<Status>(["ended", "paused", "offline"]);

function PreviewOffDialog(props: { onCancel: () => void; onConfirm: () => void }) {
  let dialog: HTMLDialogElement | undefined;
  const origin = document.activeElement instanceof HTMLElement ? document.activeElement : undefined;
  onMount(() => {
    dialog?.showModal();
    queueMicrotask(() => dialog?.querySelector<HTMLElement>("[data-cancel]")?.focus());
  });
  onCleanup(() => {
    if (dialog?.open) dialog.close();
    if (origin?.isConnected) origin.focus();
  });
  return (
    <dialog
      ref={dialog}
      class="dlg"
      aria-labelledby="agy-off-title"
      aria-describedby="agy-off-text"
      onCancel={(event) => {
        event.preventDefault();
        props.onCancel();
      }}
    >
      <div class="dlg-head">
        <Icon name="triangle-alert" size={18} class="warn" />
        <h2 id="agy-off-title">{tr("Turn Google Antigravity off?")}</h2>
      </div>
      <div class="dlg-body">
        <p id="agy-off-text">
          {tr("Live Antigravity sessions keep running, but new sessions and account controls are hidden until you turn the preview back on.")}
        </p>
      </div>
      <div class="dlg-foot">
        <span class="spacer" />
        <button type="button" class="btn solid-danger" onClick={props.onConfirm}>
          {tr("Turn off")}
        </button>
        <button type="button" class="btn primary" data-cancel autofocus onClick={props.onCancel}>
          {tr("Cancel")}
        </button>
      </div>
    </dialog>
  );
}

export function AgentsSection() {
  return (
    <>
      <SectionHead title={trNoop("Agents")} />
      <Group
        title={trc("agent release", "Preview")}
        hint={trNoop("Applies to this computer. Manage installations and sign-ins in Accounts.")}
      >
        <For each={["qwen", "agy", "hermes"] as const}>{(provider) => <AgentSwitch provider={provider} />}</For>
      </Group>
    </>
  );
}

function AgentSwitch(props: { provider: AgentPreviewProvider }) {
  const agent = agentPreviews[props.provider];
  const id = "set-" + props.provider + "-preview";
  const label = providerName(props.provider);
  const [busy, setBusy] = createSignal(true);
  onMount(() => void agent.recheck().finally(() => setBusy(false)));
  const [error, setError] = createSignal("");
  const [uncertain, setUncertain] = createSignal("");
  const [confirming, setConfirming] = createSignal(false);

  const state = () => agent.state();
  const hasLiveAgy = () =>
    Object.values(catalog.rows).some((row) => row.agent === "agy" && !INACTIVE_STATUSES.has(row.status));
  const disabled = () => !!uncertain() || busy() || state() === "unavailable" || state() === "unknown";

  const apply = async (on: boolean) => {
    setBusy(true);
    setError("");
    setUncertain("");
    try {
      const outcome = await agent.set(on);
      if (outcome.outcome === "failed") setError(outcome.detail);
      else if (outcome.outcome === "uncertain") setUncertain(outcome.detail);
    } finally {
      setBusy(false);
    }
  };

  const change = (on: boolean) => {
    if (on === (state() === "on") || disabled()) return;
    if (!on && props.provider === "agy" && hasLiveAgy()) {
      setConfirming(true);
      return;
    }
    void apply(on);
  };

  return (
    <>
      <Row
        label={
          <span class="agent-preview-label" style={{ "--agent": `var(--z-agent-${props.provider})` }}>
            <AgentGlyph agent={props.provider} size={18} />
            {label}
          </span>
        }
        for={id}
        disabled={disabled()}
      >
        <Switch id={id} checked={state() === "on"} disabled={disabled()} label={label} onChange={change} />
      </Row>
      <Show when={state() === "unavailable"}>
        <p class="set-group-hint" role="note" data-preview-unavailable>
          {agent.readError() || tr("hgs is unavailable on this computer, so the preview cannot be changed.")}
        </p>
        <button type="button" class="btn small" disabled={busy()} onClick={() => void agent.recheck()}>
          {tr("Read again")}
        </button>
      </Show>
      <Show when={!busy() && state() === "unknown"}>
        <p class="set-group-hint" role="status" data-preview-unknown>
          {tr("The preview state is unknown.")}{" "}
          <button type="button" class="btn small" disabled={busy()} onClick={() => void agent.recheck()}>
            {tr("Read again")}
          </button>
        </p>
      </Show>
      <Show when={error()}>
        <p class="set-group-hint" role="alert" data-preview-error>
          {withoutCode(error())}
        </p>
      </Show>
      <Show when={uncertain()}>
        <p class="set-group-hint" role="status" data-preview-uncertain>
          {tr("The change could not be confirmed. Nothing on screen changed.")}{" "}
          <button
            type="button"
            class="btn small"
            disabled={busy()}
            onClick={() => {
              void agent.recheck().finally(() => setUncertain(""));
            }}
          >
            {tr("Read the state again")}
          </button>
        </p>
      </Show>
      <Show when={confirming()}>
        <PreviewOffDialog
          onCancel={() => setConfirming(false)}
          onConfirm={() => {
            setConfirming(false);
            void apply(false);
          }}
        />
      </Show>
    </>
  );
}
