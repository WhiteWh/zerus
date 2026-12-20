// WhiteWh fork: a project's agent rules in this desktop's settings
// (projects/agents/<id>); the rules themselves are ui/sessions/project-agents.ts.
import { settings, setSetting } from "./settings";
import { parseRules, rulesText, withEntry, type AgentRules, type PoolEntry } from "../ui/sessions/project-agents";

export const agentRulesKey = (project: string) => `projects/agents/${project}`;

/** Whether the project has saved rules (reactive). */
export const hasAgentRules = (project: string) => typeof settings[agentRulesKey(project)] === "string" && settings[agentRulesKey(project)] !== "";

/** The project's rules (reactive); the defaults when none are saved. */
export function agentRules(project: string): AgentRules {
  const stored = settings[agentRulesKey(project)];
  return parseRules(typeof stored === "string" ? stored : "");
}

/** The saved rules, or undefined when the project has none (New session offers every computer then). */
export const savedAgentRules = (project: string): AgentRules | undefined => hasAgentRules(project) ? agentRules(project) : undefined;

export function saveAgentRules(project: string, rules: AgentRules): Promise<boolean> {
  const text = rulesText(rules);
  return setSetting(agentRulesKey(project), text || null);
}

export const changeAgentRules = (project: string, change: (rules: AgentRules) => AgentRules) =>
  saveAgentRules(project, change(agentRules(project)));

export const setPoolEntry = (project: string, computer: string, patch: Partial<PoolEntry>) =>
  changeAgentRules(project, (rules) => withEntry(rules, computer, patch));
