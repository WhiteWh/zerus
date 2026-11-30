// The inspector: the selected step's fields and routes, and while a run
// stands at it, the run's state there first (review card, delivery, report).
import { For, Match, Show, Switch, createSignal, type JSX } from "solid-js";
import { tr } from "../../../i18n";
import { Icon } from "../../lib/icons";
import { TextArea, TextInput } from "../../lib/TextField";
import {
  isContainer, outcomesOf, produces, sentToAgent, splitList, target, updateNode, setEdge, within,
  type Condition, type Definition, type NodeKind, type Op, type Problem, type Rule, type WorkflowNode,
} from "../../../store/sessionWorkflow";
import type { RunView, Visit } from "../../../store/workflowStatus";
import { KIND } from "./kinds";
import { currentVisit, itemText } from "./marks";
import { ReviewCard } from "./ReviewCard";

export interface RunActions {
  busy: boolean;
  execute(): void;
  report(node: string, outcome: string, result: unknown): void;
  delivery(visit: number, attempt: string, arrived: boolean): void;
  resume(): void;
  stop(): void;
}

const OPS: Op[] = [">", ">=", "<", "<=", "==", "!="];
const OP_LABEL: Record<Op, string> = { ">": ">", ">=": "≥", "<": "<", "<=": "≤", "==": "=", "!=": "≠" };

function Section(props: { title: string; extra?: JSX.Element; children: JSX.Element }) {
  return <section class="wfs"><header><span class="eyebrow">{props.title}</span><span class="line" />{props.extra}</header>{props.children}</section>;
}

/** When a visit happened: its time if recorded, else its number. */
const visitLine = (v: Visit) => tr("Visit %1", v.visit.visit);

export function Inspector(props: {
  def: Definition; selected: string; problems: Problem[]; readOnly: boolean;
  run: RunView | null; runDef: Definition | null; enabled: boolean; actions: RunActions;
  onEdit(def: Definition): void; onRemove(id: string): void; onSelect(id: string): void;
  /** How a role is performed, edited here as in Executors. */
  roleSetup?: (role: string) => JSX.Element;
}) {
  const node = () => props.def.nodes.find((n) => n.id === props.selected);
  const [confirmRemove, setConfirmRemove] = createSignal("");
  const edit = (change: (n: WorkflowNode) => WorkflowNode) => props.onEdit(updateNode(props.def, props.selected, change));
  const setKind = (change: (kind: NodeKind) => NodeKind) => edit((n) => ({ ...n, kind: change(n.kind) }));
  const containers = () => props.def.nodes.filter((n) => isContainer(n.kind) && !within(props.def, n.id, props.selected));
  const producers = () => props.def.nodes.filter((n) => produces(n.kind) && n.id !== props.selected);
  const roles = () => [...new Set(props.def.nodes.flatMap((n) => n.kind.type === "agent" ? [n.kind.role] : n.kind.type === "review" && n.kind.reviewer.type === "role" ? [n.kind.reviewer.role] : []))].filter(Boolean);
  const routes = () => props.def.edges.filter((e) => e.from === props.selected || e.to === props.selected).length;
  const problemsHere = () => props.problems.filter((p) => p.node === props.selected);
  const atStep = () => {
    const next = props.run?.next;
    return !!next && (next.next === "wait" || next.next === "ask_person") && next.node === props.selected;
  };

  const outcomesEditor = (n: WorkflowNode) => {
    const [adding, setAdding] = createSignal("");
    const list = () => (n.kind as { outcomes?: string[] }).outcomes ?? [];
    const set = (outcomes: string[]) => setKind((k) => ({ ...k, outcomes }) as NodeKind);
    return <div class="wf-oc-list">
      <For each={list()}>{(o) => <span class="wf-oc">{o}<Show when={!props.readOnly && list().length > 1}>
        <button title={tr("Remove outcome %1", o)} onClick={() => set(list().filter((x) => x !== o))}><Icon name="x" size={10} /></button></Show></span>}</For>
      <Show when={!props.readOnly}>
        <TextInput class="field wf-oc-add" placeholder={tr("+ Outcome")} value={adding()} onInput={(e) => setAdding(e.currentTarget.value)}
          onKeyDown={(e) => { if (e.key === "Enter") { e.preventDefault(); const more = splitList(adding()); if (more.length) { set([...new Set([...list(), ...more])]); setAdding(""); } } }} />
      </Show>
    </div>;
  };

  const rulesEditor = (k: Extract<NodeKind, { type: "decision" }>) => {
    const setRules = (rules: Rule[]) => setKind((x) => ({ ...x, rules }) as NodeKind);
    const setRule = (i: number, rule: Rule) => setRules(k.rules.map((r, j) => j === i ? rule : r));
    const setCond = (i: number, c: number, cond: Condition) => setRule(i, { ...k.rules[i], when: k.rules[i].when.map((x, j) => j === c ? cond : x) });
    const blank = (): Condition => ({ input: producers()[0]?.id ?? "", field: "", op: ">", value: 0 });
    return <>
      <div class="wf-rules"><For each={k.rules}>{(rule, i) => <div class="wf-rule">
        <For each={rule.when}>{(cond, c) => <div class="wf-rule-c">
          <Show when={c() > 0}><span class="and">{tr("AND")}</span></Show>
          <select class="field" value={cond.input} disabled={props.readOnly} title={tr("Step whose result is read")} onChange={(e) => setCond(i(), c(), { ...cond, input: e.currentTarget.value })}>
            <For each={producers()}>{(p) => <option value={p.id} selected={p.id === cond.input}>{p.label || p.id}</option>}</For>
            <Show when={!producers().some((p) => p.id === cond.input)}><option value={cond.input}>{cond.input || tr("Choose a step")}</option></Show>
          </select>
          <TextInput class="field mono" value={cond.field} placeholder={tr("field")} disabled={props.readOnly} onChange={(e) => setCond(i(), c(), { ...cond, field: e.currentTarget.value.trim() })} />
          <select class="field" value={cond.op} disabled={props.readOnly} onChange={(e) => setCond(i(), c(), { ...cond, op: e.currentTarget.value as Op })}>
            <For each={OPS}>{(op) => <option value={op} selected={op === cond.op}>{OP_LABEL[op]}</option>}</For>
          </select>
          <TextInput class="field mono" type="number" step="any" value={String(cond.value)} disabled={props.readOnly} onChange={(e) => setCond(i(), c(), { ...cond, value: Number(e.currentTarget.value) || 0 })} />
          <button class="icon-btn small" title={tr("Remove the condition")} disabled={props.readOnly} onClick={() => setRule(i(), { ...rule, when: rule.when.filter((_, j) => j !== c()) })}><Icon name="x" size={11} /></button>
        </div>}</For>
        <div class="wf-rule-o">{tr("then")}
          <TextInput class="field mono" value={rule.outcome} disabled={props.readOnly} onChange={(e) => setRule(i(), { ...rule, outcome: e.currentTarget.value.trim() })} />
          <span class="grow" />
          <button class="icon-btn small" title={tr("Add a condition")} disabled={props.readOnly} onClick={() => setRule(i(), { ...rule, when: [...rule.when, blank()] })}><Icon name="plus" size={12} /></button>
          <button class="icon-btn small" title={tr("Remove the rule")} disabled={props.readOnly} onClick={() => setRules(k.rules.filter((_, j) => j !== i()))}><Icon name="trash" size={12} /></button>
        </div>
      </div>}</For></div>
      <Show when={!props.readOnly}><button class="btn small" onClick={() => setRules([...k.rules, { when: [blank()], outcome: `outcome-${k.rules.length + 1}` }])}><Icon name="plus" size={11} />{tr("Add a rule")}</button></Show>
      <div class="wf-fields"><label>{tr("Otherwise")}</label>
        <TextInput class="field mono" value={k.otherwise} disabled={props.readOnly} onChange={(e) => setKind((x) => ({ ...x, otherwise: e.currentTarget.value.trim() }) as NodeKind)} /></div>
      <p class="hint">{tr("The first rule whose conditions all hold gives the outcome. A missing or non-numeric field never holds. Inside a list, read its current item as field item.name of the list.")}</p>
    </>;
  };

  const kindFields = (n: WorkflowNode): JSX.Element => {
    const k = n.kind;
    return <Switch>
      <Match when={k.type === "start"}><Section title={tr("Start")}><p class="hint">{tr("Receives the run request and records who asked, in which session and on which computer.")}</p></Section></Match>
      <Match when={k.type === "finish"}><Section title={tr("Finish")}><p class="hint">{tr("Ends the run with its result and the evidence of its steps. Accepting a project task stays a separate decision.")}</p></Section></Match>
      <Match when={k.type === "agent" && k}>{(a) => <><Section title={tr("Agent")}>
        <div class="wf-fields">
          <label>{tr("Role")}</label>
          <TextInput class="field" list="wf-roles" value={a().role} disabled={props.readOnly} onChange={(e) => setKind((x) => ({ ...x, role: e.currentTarget.value.trim() }) as NodeKind)} />
          <label class="top">{tr("Instructions")}</label>
          <TextArea class="field" rows={4} value={a().instructions ?? ""} disabled={props.readOnly} onChange={(e) => setKind((x) => ({ ...x, instructions: e.currentTarget.value }) as NodeKind)} />
          <label>{tr("Outcomes")}</label>{outcomesEditor(n)}
        </div>
        <datalist id="wf-roles"><For each={roles()}>{(r) => <option value={r} />}</For></datalist>
        <p class="hint">{tr("The step goes to the role's executor as one message; the agent reports one outcome with its result as JSON.")}</p>
      </Section>
      <Show when={props.roleSetup && a().role}><Section title={tr("Performed by")}>{props.roleSetup!(a().role)}</Section></Show>
      </>}</Match>
      <Match when={k.type === "command" && k}>{(c) => <Section title={tr("Command")}>
        <div class="wf-fields">
          <label>{tr("Command")}</label>
          <TextInput class="field mono" value={c().command} disabled={props.readOnly} onChange={(e) => setKind((x) => ({ ...x, command: e.currentTarget.value }) as NodeKind)} />
          <label>{tr("Folder")}</label><span class="ro">{tr("the session folder")}</span>
          <label>{tr("Time limit")}</label><span class="ro">{tr("10 minutes")}</span>
          <label>{tr("Result")}</label><span class="ro">{tr("last JSON line of the output")}</span>
          <label>{tr("Outcomes")}</label>{outcomesEditor(n)}
        </div>
        <p class="hint">{tr("Exit 0 gives the first outcome; any other exit or the time limit gives the last.")}</p>
      </Section>}</Match>
      <Match when={k.type === "decision" && k}>{(d) => <Section title={tr("Rules")}>{rulesEditor(d())}</Section>}</Match>
      <Match when={k.type === "review" && k}>{(r) => <><Section title={tr("Review")}>
        <div class="wf-fields">
          <label>{tr("Reviewer")}</label>
          <select class="field" value={r().reviewer.type} disabled={props.readOnly}
            onChange={(e) => setKind((x) => ({ ...x, reviewer: e.currentTarget.value === "person" ? { type: "person" } : { type: "role", role: roles()[0] ?? "reviewer" } }) as NodeKind)}>
            <option value="person">{tr("The person")}</option><option value="role">{tr("A role")}</option>
          </select>
          <Show when={r().reviewer.type === "role" && r().reviewer}>{(rv) => <>
            <label>{tr("Role")}</label>
            <TextInput class="field" list="wf-roles" value={(rv() as { role: string }).role} disabled={props.readOnly}
              onChange={(e) => setKind((x) => ({ ...x, reviewer: { type: "role", role: e.currentTarget.value.trim() } }) as NodeKind)} />
          </>}</Show>
          <label>{tr("Outcomes")}</label>{outcomesEditor(n)}
        </div>
        <datalist id="wf-roles"><For each={roles()}>{(role) => <option value={role} />}</For></datalist>
        <p class="hint">{tr("The verdict is bound to the reviewed attempt and recorded in CodeLore as a decision. Every outcome after the first needs a reason.")}</p>
      </Section>
      <Show when={props.roleSetup && r().reviewer.type === "role" && (r().reviewer as { role: string }).role}>{(role) =>
        <Section title={tr("Performed by")}>{props.roleSetup!(role())}</Section>}</Show>
      </>}</Match>
      <Match when={k.type === "loop" && k}>{(l) => <Section title={tr("Loop")}>
        <div class="wf-fields">
          <label>{tr("At most")}</label>
          <TextInput class="field" type="number" min="1" max="1000" value={String(l().max_iterations)} disabled={props.readOnly}
            onChange={(e) => setKind((x) => ({ ...x, max_iterations: Math.max(1, Math.min(1000, Number(e.currentTarget.value) || 1)) }) as NodeKind)} />
          <label>{tr("When exhausted")}</label>
          <select class="field" value={l().on_exhausted ?? "ask_person"} disabled={props.readOnly} onChange={(e) => setKind((x) => ({ ...x, on_exhausted: e.currentTarget.value as "exit" | "ask_person" }) as NodeKind)}>
            <option value="ask_person">{tr("Ask the person")}</option><option value="exit">{tr("Leave the loop")}</option>
          </select>
          <label>{tr("Body starts at")}</label><span class="ro">{bodyStart(props.def, n)}</span>
        </div>
        <p class="hint">{tr("A connection from the body back to the loop starts its next iteration. A nested loop gets a fresh counter in every iteration of its parent.")}</p>
      </Section>}</Match>
      <Match when={k.type === "for_each" && k}>{(f) => <Section title={tr("For each")}>
        <div class="wf-fields">
          <label>{tr("List from")}</label>
          <select class="field" value={f().input} disabled={props.readOnly} onChange={(e) => setKind((x) => ({ ...x, input: e.currentTarget.value }) as NodeKind)}>
            <option value="">{tr("Choose a step")}</option>
            <For each={producers().filter((p) => !within(props.def, p.id, n.id))}>{(p) => <option value={p.id} selected={p.id === f().input}>{p.label || p.id}</option>}</For>
          </select>
          <label>{tr("Field")}</label>
          <TextInput class="field mono" value={f().field} disabled={props.readOnly} onChange={(e) => setKind((x) => ({ ...x, field: e.currentTarget.value.trim() }) as NodeKind)} />
          <label>{tr("At most")}</label>
          <TextInput class="field" type="number" min="1" max="1000" value={String(f().max_items)} disabled={props.readOnly}
            onChange={(e) => setKind((x) => ({ ...x, max_items: Math.max(1, Math.min(1000, Number(e.currentTarget.value) || 1)) }) as NodeKind)} />
          <label>{tr("Body starts at")}</label><span class="ro">{bodyStart(props.def, n)}</span>
        </div>
        <p class="hint">{tr("The list is the array at that field of the step's latest result, taken when the run enters. Steps inside read the current item as item; a connection back to the list moves to the next item. A longer list than the limit asks the person.")}</p>
      </Section>}</Match>
    </Switch>;
  };

  const routesSection = (n: WorkflowNode) => <Show when={outcomesOf(n.kind).length}>
    <Section title={tr("Outcomes and routes")}>
      <For each={outcomesOf(n.kind)}>{(o) => {
        const to = () => target(props.def, n.id, o);
        return <div class="wf-route">
          <span class="wf-oc" classList={{ open: !to() }}>{o === "enter" ? tr("Body starts at") : tr("On %1", o)}</span>
          <select class="field" value={to()} disabled={props.readOnly} onChange={(e) => props.onEdit(setEdge(props.def, n.id, o, e.currentTarget.value))}>
            <option value="">{tr("Not routed")}</option>
            <For each={props.def.nodes.filter((x) => x.kind.type !== "start" && (o !== "enter" || x.parent === n.id))}>{(x) => <option value={x.id} selected={x.id === to()}>{x.label || x.id}</option>}</For>
          </select>
        </div>;
      }}</For>
    </Section>
  </Show>;

  const runSection = (n: WorkflowNode) => {
    const visits = () => (props.run?.visits ?? []).filter((v) => v.visit.node === n.id);
    const current = () => atStep() ? currentVisit(props.run) : undefined;
    return <Show when={props.run}>{(run) => <Section title={tr("In this run")}>
      <Show when={atStep()}>
        <Switch>
          <Match when={run().next.next === "ask_person" && run().next}>{(next) =>
            <div class="notice danger"><Icon name="circle-alert" size={14} /><div><b>{(next() as { reason: string }).reason}</b>
              <div class="run-actions" style={{ "margin-top": "6px" }}>
                <button class="btn small primary" disabled={props.actions.busy} onClick={props.actions.resume}>{n.kind.type === "for_each" ? tr("Walk the first items") : tr("Run another round")}</button>
                <button class="btn small danger" disabled={props.actions.busy} onClick={props.actions.stop}>{tr("Stop the run")}</button>
              </div></div></div>}</Match>
          <Match when={n.kind.type === "review" && sentToAgent(n.kind)}>
            {stepState(n, current(), props.enabled, props.actions)}
            <details class="wf-report"><summary class="hint">{tr("Give the verdict yourself")}</summary>
              <ReviewCard def={props.runDef ?? props.def} run={run()} node={n} busy={props.actions.busy} onDecide={(outcome, result) => props.actions.report(n.id, outcome, result)} />
            </details>
          </Match>
          <Match when={n.kind.type === "review"}>
            <ReviewCard def={props.runDef ?? props.def} run={run()} node={n} busy={props.actions.busy} onDecide={(outcome, result) => props.actions.report(n.id, outcome, result)} />
          </Match>
          <Match when={true}>{stepState(n, current(), props.enabled, props.actions)}</Match>
        </Switch>
      </Show>
      <Show when={visits().length} fallback={<p class="hint">{tr("Not visited in this run yet.")}</p>}>
        <div class="wf-hist"><For each={[...visits()].reverse()}>{(v) => <div class="wf-hv">
          <span class="when">{visitLine(v)}</span>
          <span class="what"><span>{v.visit.attempt ? tr("Attempt %1", v.visit.attempt.slice(0, 8)) : tr("No attempt yet")}</span>
            <Show when={v.visit.delivery}><span class="muted">{v.visit.delivery}</span></Show>
            <Show when={v.visit.result && Object.keys(v.visit.result as object).length}><span class="muted mono">{JSON.stringify(v.visit.result).slice(0, 300)}</span></Show>
            <Show when={v.visit.record}><span class="muted">{tr("CodeLore record %1", v.visit.record!)}</span></Show></span>
          <span class={`wf-oc ${v.visit.outcome ? "ok" : "run"}`}>{v.visit.outcome ?? tr("open")}</span>
        </div>}</For></div>
      </Show>
    </Section>}</Show>;
  };

  return (
    <Show when={node()} fallback={<div class="empty" style={{ "padding-top": "60px" }}><Icon name="box-select" size={26} /><h3>{tr("Select a step to edit it.")}</h3>
      <p>{tr("Click a step on the canvas or a row in the list. Shift-click or Shift-drag selects several for the designer.")}</p></div>}>{(n) => <>
      <div class={`wf-insp-title k-${n().kind.type}`}><span class="kico"><Icon name={KIND[n().kind.type].icon} size={15} /></span>
        <div class="col"><h3>{n().label || n().id}</h3><span class="muted">{tr(KIND[n().kind.type].label)}</span></div></div>
      <Show when={problemsHere().length}><div class="notice danger"><Icon name="triangle-alert" size={14} /><div><For each={problemsHere()}>{(p) => <div>{p.message}</div>}</For></div></div></Show>
      <Show when={atStep()}>{runSection(n())}</Show>
      <div class="wf-fields">
        <label>{tr("Label")}</label>
        <TextInput class="field" value={n().label} disabled={props.readOnly} onChange={(e) => edit((x) => ({ ...x, label: e.currentTarget.value }))} />
        <label>{tr("ID")}</label><span class="ro mono">{n().id}<Icon name="lock" size={11} /></span>
        <Show when={n().kind.type !== "start" && n().kind.type !== "finish"}>
          <label>{tr("Inside")}</label>
          <select class="field" value={n().parent ?? ""} disabled={props.readOnly} onChange={(e) => edit((x) => {
            const { parent: _old, ...rest } = x;
            return e.currentTarget.value ? { ...rest, parent: e.currentTarget.value } : rest;
          })}>
            <option value="">{tr("None")}</option>
            <For each={containers()}>{(c) => <option value={c.id} selected={c.id === n().parent}>{c.label || c.id}</option>}</For>
          </select>
        </Show>
      </div>
      {kindFields(n())}
      {routesSection(n())}
      <Show when={!atStep()}>{runSection(n())}</Show>
      <Show when={!props.readOnly && n().kind.type !== "start"}>
        <div class="row">
          <button class="btn small danger" onClick={() => {
            if (routes() && confirmRemove() !== n().id) { setConfirmRemove(n().id); return; }
            setConfirmRemove("");
            props.onRemove(n().id);
          }}><Icon name="trash" size={12} />{confirmRemove() === n().id ? tr("Remove with %1 routes", routes()) : tr("Remove step")}</button>
          <span class="hint">{routes() ? tr("Asks first: routes lead to or from it.") : tr("Undo brings it back.")}</span>
        </div>
      </Show>
    </>}</Show>
  );
}

function bodyStart(def: Definition, n: WorkflowNode): string {
  const first = target(def, n.id, "enter");
  const node = def.nodes.find((x) => x.id === first);
  return node ? node.label || node.id : tr("Not routed");
}

/** The run at an agent or command step: what was sent, and what can be done now. */
function stepState(n: WorkflowNode, visit: Visit | undefined, enabled: boolean, actions: RunActions): JSX.Element {
  const delivery = visit?.visit.delivery ?? "";
  const attempt = visit?.visit.attempt ?? "";
  const [outcome, setOutcome] = createSignal(outcomesOf(n.kind)[0] ?? "");
  const [result, setResult] = createSignal("{}");
  const unknown = delivery.startsWith("uncertain") || delivery === "reserved" && n.kind.type === "agent";
  const canSend = enabled && (!delivery || delivery.startsWith("refused"));
  return <div class="col" style={{ gap: "8px" }}>
    <Show when={unknown}>
      <div class="notice danger"><Icon name="circle-alert" size={14} /><div><b>{tr("Visit %1, attempt %2: delivery unknown.", visit?.visit.visit ?? 0, attempt.slice(0, 8))}</b>{" "}
        {tr("Zerus never sends an unknown delivery again by itself. Look at the agent's conversation, then say what you saw.")}
        <div class="run-actions" style={{ "margin-top": "6px" }}>
          <button class="btn small" disabled={actions.busy} onClick={() => actions.delivery(visit!.visit.visit, attempt, true)}>{tr("It arrived: wait for the report")}</button>
          <button class="btn small" disabled={actions.busy} onClick={() => actions.delivery(visit!.visit.visit, attempt, false)}>{tr("It did not arrive")}</button>
        </div></div></div>
    </Show>
    <Show when={!unknown}>
      <div class="notice"><Icon name={n.kind.type === "command" ? "square-terminal" : "bot"} size={14} /><div>
        {n.kind.type === "command"
          ? (canSend ? tr("The command is ready to run in the session folder.") : delivery === "reserved" ? tr("The command is running in the session folder.") : tr("The command ran; its outcome moved the run."))
          : !delivery ? tr("The step is ready to send to its executor.")
          : delivery.startsWith("refused") ? tr("Not sent: %1", delivery.replace(/^refused:\s*/, ""))
          : tr("Sent as attempt %1; the agent reports the outcome.", attempt.slice(0, 8))}
        <Show when={canSend}><div class="run-actions" style={{ "margin-top": "6px" }}>
          <button class="btn small primary" disabled={actions.busy} onClick={actions.execute}>
            <Icon name={n.kind.type === "command" ? "play" : "send"} size={12} />{n.kind.type === "command" ? tr("Run the command") : tr("Send to the agent")}</button>
        </div></Show>
        <Show when={!enabled}><div class="hint">{tr("Execution is off; turn it on to run this step.")}</div></Show>
      </div></div>
    </Show>
    <Show when={n.kind.type === "agent"}>
      <details class="wf-report"><summary class="hint">{tr("Report the outcome yourself")}</summary>
        <div class="wf-fields">
          <label>{tr("Outcome")}</label>
          <select class="field" value={outcome()} onChange={(e) => setOutcome(e.currentTarget.value)}><For each={outcomesOf(n.kind)}>{(o) => <option value={o} selected={o === outcome()}>{o}</option>}</For></select>
          <label class="top">{tr("Result")}</label>
          <TextArea class="field mono" value={result()} onInput={(e) => setResult(e.currentTarget.value)} />
        </div>
        <div class="row"><span class="grow" /><button class="btn small" disabled={actions.busy} onClick={() => {
          let parsed: unknown;
          try { parsed = JSON.parse(result() || "{}"); } catch { parsed = { value: result() }; }
          actions.report(n.id, outcome(), parsed);
        }}>{tr("Report")}</button></div>
      </details>
    </Show>
  </div>;
}

export { itemText };
