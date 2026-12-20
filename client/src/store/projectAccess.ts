// WhiteWh fork (docs/fork-project-panel.md): Project tools access for the
// sessions a project's agent pool starts. New session reports each admitted
// creation; once its exact run is listed, the project's rule grants it on
// this computer (the project folder's computer) without a review dialog.
// An unknown outcome is never repeated blindly: Retry reads the grants first.
import { createEffect, createRoot, createSignal } from "solid-js";
import { createStore } from "solid-js/store";
import * as bridge from "../bridge";
import type { LaunchPlan } from "../types";
import type { Session } from "../ui/sessions/types";
import { catalog, orderedRows } from "./catalog";
import { machineCards } from "./machines";
import { changeAgentRules, savedAgentRules } from "./projectAgents";
import { grantsAutomatically } from "../ui/sessions/project-agents";
import { projectTools, projectToolsError, type ProjectToolsBinding, type ProjectToolsView } from "../ui/screens/project-tools";
import { tr } from "../i18n";

export type AccessState = "waiting" | "granting" | "granted" | "failed";
export interface Access { state: AccessState; project: string; detail?: string }

interface Pending { project: string; host: string; tag: string; since: number }
/** A launch that is not listed with its run within this time is left alone. */
const WAIT_MS = 3 * 60 * 1000;

const [access, setAccess] = createStore<Record<string, Access>>({});
const [pending, setPending] = createSignal<Pending[]>([]);

/** The session's Project tools access from its project's rule, if the rule applies to it. */
export const projectAccess = (key: string): Access | undefined => access[key];

const tagOf = (session: Session) => session.name.split("/").slice(2).join("/");

/** New session admitted a creation: remember its computer, and wait for it when the rule grants it access. */
export function creationForProject(plan: LaunchPlan) {
  const project = plan.group;
  const rules = project ? savedAgentRules(project) : undefined;
  if (!rules) return;
  if (rules.last !== plan.host) void changeAgentRules(project, (r) => ({ ...r, last: plan.host }));
  if (grantsAutomatically(rules, plan.host)) setPending((list) => [...list, { project, host: plan.host, tag: plan.tag, since: Date.now() }]);
}

createRoot(() => createEffect(() => {
  const list = pending();
  if (!list.length) return;
  const rows = orderedRows();
  const now = Date.now();
  const left: Pending[] = [];
  for (const wait of list) {
    const row = rows.find((s) => s.computer === wait.host && s.runId && !s.archiveId && tagOf(s) === wait.tag);
    if (row) { setAccess(row.key, { state: "waiting", project: wait.project }); void grant(wait.project, row); }
    else if (now - wait.since < WAIT_MS) left.push(wait);
  }
  if (left.length !== list.length) setPending(left);
}));

async function bindingFor(project: string): Promise<ProjectToolsBinding> {
  const local = machineCards[""];
  const folder = (await bridge.projectFolders(project)).find((f) => f.id && f.machine_id && f.machine === local?.host);
  if (!folder) throw new Error(tr("This project has no folder on this computer."));
  return { project_id: project, folder_id: folder.id, machine_id: folder.machine_id };
}

async function grant(project: string, row: Session) {
  setAccess(row.key, { state: "granting", project });
  try {
    const binding = await bindingFor(project);
    const view = await projectTools.request<ProjectToolsView>(binding, { operation: "show" });
    // A grant that already holds this run (a retry after an unknown outcome) is not made twice.
    if (!view.grants.some((g) => g.run_id === row.runId && g.name === row.name)) {
      await projectTools.request(binding, {
        operation: "rule_grant", revision: view.revision,
        selection: { alias: row.computer, key: row.catalogKey, run: row.runId },
      });
    }
    setAccess(row.key, { state: "granted", project });
  } catch (error) {
    setAccess(row.key, { state: "failed", project, detail: projectToolsError(error).message });
  }
}

/** Retry: reads the grants first, then grants once. */
export function retryProjectAccess(key: string) {
  const current = access[key];
  const row = catalog.rows[key];
  if (current && row && current.state === "failed") void grant(current.project, row);
}
