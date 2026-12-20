// WhiteWh fork: the computers a project's agent pool chooses from, and the
// pool's quick switches in the project header's menu (docs/fork-project-panel.md).
import { machineCards } from "../../store/machines";
import type { MenuEntry } from "../../store/ui";
import { agentRules, setPoolEntry } from "../../store/projectAgents";
import { entryFor } from "./project-agents";
import { onlineOf } from "./newsession-view";
import { tr } from "../../i18n";

export interface PoolComputer {
  /** "" is this computer, otherwise the alias. */
  target: string;
  label: string;
  online: boolean;
  windows: boolean;
}

/** This computer first, then the connected computers by name. */
export function poolCandidates(): PoolComputer[] {
  return Object.keys(machineCards)
    .filter((target) => target !== "" || machineCards[""]?.local_sessions !== false)
    .sort((a, b) => (a === "" ? -1 : b === "" ? 1 : a.localeCompare(b)))
    .map((target) => {
      const card = machineCards[target];
      const label = target === "" ? card?.host || tr("This computer") : target;
      return { target, label, online: onlineOf(target), windows: (card?.platform ?? "").toLowerCase().startsWith("win") };
    });
}

/** The header menu's "Agent pool" switches: one click turns a computer on or off. */
export function poolMenuEntries(project: string): MenuEntry[] {
  const rules = agentRules(project);
  const computers = poolCandidates();
  if (!computers.length) return [];
  return [
    { separator: true },
    { heading: tr("Agent pool") },
    ...computers.map((computer): MenuEntry => {
      const entry = entryFor(rules, computer.target);
      return {
        label: computer.label + (entry.mode === "tools" ? " " + tr("(Project tools)") : ""),
        icon: "monitor", checked: entry.enabled,
        hint: computer.online ? undefined : tr("Offline"),
        action: () => { void setPoolEntry(project, computer.target, { enabled: !entry.enabled }); },
      };
    }),
  ];
}
