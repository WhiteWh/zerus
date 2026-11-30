// Executors: which session on this computer performs each role. A role left
// on "this chat" goes to the workflow's own chat (single agent); binding roles
// to other sessions runs them there (multi-agent). The binding is saved with
// the draft and pinned with the revision on Apply.
import { For, Show, createMemo } from "solid-js";
import { tr } from "../../../i18n";
import { Icon } from "../../lib/icons";
import { catalog } from "../../../store/catalog";
import type { Definition } from "../../../store/sessionWorkflow";

export function Executors(props: {
  def: Definition; executors: Record<string, string>; pinned?: Record<string, string>; self: { key: string; name: string };
  readOnly: boolean; onChange(executors: Record<string, string>): void;
}) {
  /** Each role with the steps it performs, and whether it reviews. */
  const roles = createMemo(() => {
    const out = new Map<string, { steps: string[]; reviews: string[] }>();
    for (const n of props.def.nodes) {
      const name = n.label || n.id;
      if (n.kind.type === "agent" && n.kind.role) {
        const r = out.get(n.kind.role) ?? { steps: [], reviews: [] };
        r.steps.push(name);
        out.set(n.kind.role, r);
      }
      if (n.kind.type === "review" && n.kind.reviewer.type === "role") {
        const r = out.get(n.kind.reviewer.role) ?? { steps: [], reviews: [] };
        r.reviews.push(name);
        out.set(n.kind.reviewer.role, r);
      }
    }
    return [...out.entries()];
  });
  const sessions = createMemo(() => Object.values(catalog.rows)
    .filter((s) => s.computer === "" && s.key !== props.self.key && s.state !== "archived")
    .sort((a, b) => a.name.localeCompare(b.name)));
  const bound = (role: string) => props.executors[role] ?? "";
  const set = (role: string, name: string) => {
    const next = { ...props.executors };
    if (name) next[role] = name; else delete next[role];
    props.onChange(next);
  };
  const single = () => roles().every(([role]) => !bound(role));
  /** A reviewing role on the same session as a role it reviews is not independent. */
  const notIndependent = (role: string, info: { reviews: string[] }) => info.reviews.length > 0
    && roles().some(([other, o]) => other !== role && o.steps.length > 0 && bound(other) === bound(role));
  const changed = () => !!props.pinned && JSON.stringify(props.pinned) !== JSON.stringify(props.executors);

  return <>
    <section class="wfs"><header><span class="eyebrow">{tr("Mode")}</span><span class="line" /></header>
      <div class="wf-seg" style={{ "align-self": "flex-start" }}>
        <button class={single() ? "on" : ""} disabled={props.readOnly} onClick={() => props.onChange({})}>{tr("Single agent")}</button>
        <button class={single() ? "" : "on"} disabled>{tr("Multi-agent")}</button>
      </div>
      <div class="ex-mode"><p>{single()
        ? tr("This chat's agent performs every role: each step's message names its role, the request and the current item.")
        : tr("Roles bound to other sessions on this computer run there; each step goes to its role's session, and reports come back to this workflow.")}</p></div>
    </section>
    <section class="wfs"><header><span class="eyebrow">{tr("Roles")}</span><span class="line" /></header>
      <Show when={roles().length} fallback={<p class="hint">{tr("No agent step names a role yet.")}</p>}>
        <div class="ex-roles"><For each={roles()}>{([role, info]) => <div class="ex-role" classList={{ warn: notIndependent(role, info) }}>
          <header><b>{role}</b><span class="steps">{[...info.steps, ...info.reviews].join(", ")}</span></header>
          <select class="field" value={bound(role)} disabled={props.readOnly} onChange={(e) => set(role, e.currentTarget.value)}>
            <option value="">{tr("This chat: %1", props.self.name)}</option>
            <For each={sessions()}>{(s) => <option value={s.name} selected={s.name === bound(role)}>{s.title && s.title !== s.name ? `${s.title}  ${s.name}` : s.name}</option>}</For>
            <Show when={bound(role) && !sessions().some((s) => s.name === bound(role))}><option value={bound(role)}>{tr("%1 (not on this computer now)", bound(role))}</option></Show>
          </select>
          <Show when={notIndependent(role, info)}><div class="notice warn"><Icon name="triangle-alert" size={14} /><div>
            {tr("%1 reviews work done in the same session; that is not an independent review. Bind it to another session, or let the person review.", role)}</div></div></Show>
        </div>}</For>
          <div class="ex-role"><header><b>{tr("The person")}</b><span class="steps">{props.def.nodes.filter((n) => n.kind.type === "review" && n.kind.reviewer.type === "person").map((n) => n.label || n.id).join(", ")}</span></header>
            <div class="row"><Icon name="user-check" size={14} /><span>{tr("You, in this chat and in the inspector")}</span></div></div>
        </div>
      </Show>
      <Show when={changed()}><p class="hint">{tr("The attached revision keeps the bindings it was applied with; apply again to use these.")}</p></Show>
    </section>
    <section class="wfs"><header><span class="eyebrow">{tr("Commands")}</span><span class="line" /></header>
      <div class="row" style={{ "font-size": "var(--fs-xs)" }}><Icon name="square-terminal" size={14} /><span>{tr("Commands run in this chat's folder on this computer, 10 minutes at most each.")}</span></div>
    </section>
    <section class="wfs"><header><span class="eyebrow">{tr("Knowledge")}</span><span class="line" /></header>
      <p class="hint">{tr("The run journal is the CodeLore ledger of the project's store. Review verdicts become decisions and measured command results become readings there, so later runs and other sessions find them.")}</p>
    </section>
  </>;
}
