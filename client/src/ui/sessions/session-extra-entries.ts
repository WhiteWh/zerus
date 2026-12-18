import type { Session } from "./types";
import { type MenuEntry, hasCompactRows, expandCompactRows, setSelectedKey, setSubagentOpen, setDetailTab } from "../../store/ui";
import { parentLinkEligible, setParentDialog } from "../../store/parentLinks";
import { runningCommandsEntry } from "../../store/processes";
import { computerFresh } from "../../store/catalog";
import { flag } from "../../store/settings";
import { tr } from "../../i18n";
import { parentKeyOf } from "./model";
import { catalog } from "../../store/catalog";
import { routingEntry } from "../../store/questionRouting";

/** The original confirmed parent-link actions, now in Session actions. */
export function parentEntries(s: Session): MenuEntry[] {
  if (s.state === "archived") return [];
  const linked = parentLinkEligible(s);
  const why = linked ? undefined : tr("Parent links require a supported agent session with a complete identity.");
  const entries: MenuEntry[] = [{ label: tr("Set parent…"), icon: "git-branch", disabled: !linked, hint: why, action: () => setParentDialog({ kind: "set", child: s }) }];
  const parentName = s.parent && (catalog.rows[parentKeyOf()(s) ?? ""]?.name || s.parent.name);
  if (s.parent) entries.push({ label: parentName ? tr("Detach from %1…", parentName.split("/").pop() || parentName) : tr("Detach"), icon: "git-branch", disabled: !linked, hint: why,
    action: () => setParentDialog({ kind: "detach", child: s }) });
  // The person's switch of the owner-approved question route (zerus-sa9qn.32).
  const routing = !s.discovered && routingEntry(s);
  if (routing) entries.push(routing);
  return entries;
}

export function expandedEntries(s: Session): MenuEntry[] {
  const commands = runningCommandsEntry(s, () => computerFresh(s.computer), () => flag("processes/enabled"), () => { setSelectedKey(s.key); setSubagentOpen(undefined); setDetailTab("processes"); });
  return [
    { label: tr("Expand all collapsed"), icon: "expand-row", disabled: !hasCompactRows(), action: expandCompactRows },
    ...(commands ? [commands] : []),
    ...parentEntries(s),
  ];
}
