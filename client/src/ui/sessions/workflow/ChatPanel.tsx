// Session Workflow in the chat: a compact status panel above the composer
// (the run's step, counters, executor, last result and what it waits for),
// the review card when the run waits for the person, and Run with workflow
// beside Send. Opening the panel shows the step on the Session Workflow tab.
import { For, Show, createEffect, createMemo, createSignal, on, onCleanup } from "solid-js";
import { tr } from "../../../i18n";
import { Icon } from "../../lib/icons";
import { replaceText } from "../../lib/text-edit";
import { setDetailTab } from "../../../store/ui";
import { ended, type Definition } from "../../../store/sessionWorkflow";
import { openStep, refreshShow, runActive, startRun, workflowCall, workflowShow, type WorkflowSession } from "../../../store/workflowStatus";
import type { Session } from "../types";
import { itemText, waitText } from "./marks";
import { ReviewCard } from "./ReviewCard";
import "../../styles/workflow-chat.css";

const local = (s: Session | undefined): s is Session => !!s && s.computer === "" && s.state !== "archived";
const ref = (s: Session): WorkflowSession => ({ key: s.key, name: s.name, project: s.project });

/** Keeps the selected chat's workflow current: on selection, and often while its run moves. */
export function useWorkflowWatch(session: () => Session | undefined) {
  createEffect(on(() => session()?.key, () => { const s = session(); if (local(s)) void refreshShow(ref(s), 20_000); }));
  const timer = setInterval(() => {
    const s = session();
    if (local(s) && !document.hidden && runActive(workflowShow(s.key))) void refreshShow(ref(s), 5_000);
  }, 6_000);
  onCleanup(() => clearInterval(timer));
}

export function WorkflowChatPanel(props: { session: Session | undefined }) {
  const show = () => (local(props.session) ? workflowShow(props.session.key) : undefined);
  const run = () => show()?.run ?? null;
  const def = (): Definition | null => run()?.definition ?? show()?.attachment?.definition ?? null;
  const label = (id: string) => { const n = def()?.nodes.find((x) => x.id === id); return n ? n.label || n.id : id; };
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal("");
  const open = (node?: string) => {
    const s = props.session;
    if (!s) return;
    setDetailTab("workflow");
    if (node) openStep(s.key, node);
  };
  const reviewNode = () => {
    const r = run();
    if (r?.next.next !== "wait") return undefined;
    const n = def()?.nodes.find((x) => x.id === r.next.node);
    // The person's own reviews; a role's review goes to its executor.
    return n?.kind.type === "review" && n.kind.reviewer.type === "person" ? n : undefined;
  };
  const fields = createMemo(() => {
    const r = run();
    if (!r) return [];
    const out: { label: string; value: string; strong?: boolean; reason?: boolean }[] = [];
    if (ended(r.next)) {
      out.push({ label: tr("Run"), value: r.next.next === "finished" ? tr("Finished") : tr("Stopped"), strong: true });
      out.push({ label: tr("Request"), value: r.request });
      return out;
    }
    out.push({ label: tr("Step"), value: label(r.next.node), strong: true });
    for (const [id, n] of Object.entries(r.iterations ?? {})) {
      const node = def()?.nodes.find((x) => x.id === id);
      if (node?.kind.type === "loop") out.push({ label: tr("Iteration"), value: tr("%1 of %2", n, node.kind.max_iterations) });
    }
    for (const [, frame] of Object.entries(r.lists ?? {})) out.push({ label: tr("Item"), value: tr("%1 of %2: %3", frame.index ?? 0, frame.count ?? 0, itemText(frame.item)) });
    const node = def()?.nodes.find((x) => x.id === r.next.node);
    if (node?.kind.type === "agent") out.push({ label: tr("Executor"), value: tr("role %1", node.kind.role) });
    if (node?.kind.type === "command") out.push({ label: tr("Executor"), value: tr("command in the session folder") });
    const last = [...r.visits].reverse().find((v) => v.visit.outcome);
    if (last) out.push({ label: tr("Last result"), value: `${label(last.visit.node)} ${last.visit.outcome}` });
    const waiting = waitText(def(), r);
    if (waiting) out.push({ label: tr("Waiting for"), value: waiting.text, reason: true });
    return out;
  });
  const tone = () => {
    const r = run();
    if (!r || ended(r.next)) return "";
    if (r.next.next === "ask_person") return "hold";
    const waiting = waitText(def(), r);
    return waiting?.cls === "hold" ? "hold" : waiting?.cls === "wait" ? "wait" : "";
  };
  const decide = async (outcome: string, result: unknown) => {
    const s = props.session;
    const r = run();
    if (!s || !r || busy()) return;
    setBusy(true);
    setError("");
    try {
      await workflowCall(ref(s), "report", { run: r.id, node: r.next.node, outcome, result, heads: r.heads });
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      await refreshShow(ref(s), 0);
      setBusy(false);
    }
  };
  return (
    <Show when={show()?.attachment}>{(attachment) => <div class="cmp-col">
      <Show when={reviewNode() && run()}>
        <ReviewCard def={def()!} run={run()!} node={reviewNode()!} busy={busy()} inChat onDecide={(o, r) => void decide(o, r)} />
      </Show>
      <Show when={error()}><div class="notice danger wf-chat-review"><Icon name="triangle-alert" size={14} /><div>{error()}</div></div></Show>
      <Show when={run()} fallback={
        <button class="wfs-panel" onClick={() => open()} title={tr("Open Session Workflow")}>
          <span class="wfs-ico"><Icon name="workflow" size={15} /></span>
          <span class="wfs-fields">
            <span class="wfs-f"><small>{tr("Workflow")}</small><span><b>{tr("Revision %1", attachment().revision)}</b></span></span>
            <span class="wfs-f"><small>{tr("Execution")}</small><span>{attachment().enabled ? tr("On: Run with workflow starts a run") : tr("Off")}</span></span>
          </span>
          <span class="wfs-open">{tr("Open")}<Icon name="chevron-right" size={12} /></span>
        </button>}>
        {(r) => <button class={`wfs-panel ${tone()}`} onClick={() => open(r().next.node)} title={tr("Open this step in Session Workflow")}>
          <span class="wfs-ico"><Icon name="workflow" size={15} /></span>
          <span class="wfs-fields"><For each={fields()}>{(f) => <span class="wfs-f" classList={{ reason: !!f.reason }}><small>{f.label}</small>
            <span title={f.value}>{f.strong ? <b>{f.value}</b> : f.value}</span></span>}</For></span>
          <span class="wfs-open">{tr("Open step")}<Icon name="chevron-right" size={12} /></span>
        </button>}
      </Show>
    </div>}</Show>
  );
}

/** Run with workflow: the message in the composer starts a run as its request. */
export function RunWithWorkflow(props: { session: Session | undefined; text: string; editor: () => HTMLTextAreaElement | undefined }) {
  const show = () => (local(props.session) ? workflowShow(props.session.key) : undefined);
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal("");
  const blocked = () => {
    const s = show();
    if (!s?.attachment) return tr("Apply a workflow to this chat in Session Workflow");
    if (!s.attachment.enabled) return tr("Turn on the workflow in Session Workflow");
    if (runActive(s)) return tr("A run is already active in this chat");
    if (!props.text.trim()) return tr("Write the run's request first");
    return "";
  };
  const start = async () => {
    const s = props.session;
    if (!local(s) || blocked() || busy()) return;
    setBusy(true);
    setError("");
    try {
      await startRun(ref(s), props.text.trim());
      const editor = props.editor();
      if (editor) { editor.focus(); replaceText(editor, ""); }
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  };
  return (
    <Show when={show()?.attachment}>
      <button type="button" class="btn wf-run-btn" disabled={!!blocked() || busy()} title={error() || blocked() || tr("Start a run with this message as the request")}
        onClick={() => void start()}><Icon name="workflow" size={13} />{tr("Run with workflow")}</button>
    </Show>
  );
}
