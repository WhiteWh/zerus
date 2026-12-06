// Switch (`hgs switch`): which sessions can switch and the account choices of
// its window. Pure; no store reads.
import type { Account, Usage } from "../../types";
import type { ActionRow } from "./actions-ui";
import { tr } from "../../i18n";

export const SWITCH_AGENTS = ["claude", "codex", "kimi"] as const;

const LABELS: Record<string, string> = { claude: "Claude", codex: "Codex", kimi: "Kimi" };
export const agentLabel = (agent: string | undefined): string => LABELS[agent ?? ""] ?? agent ?? "";

/** A tracked Claude, Codex or Kimi session with a conversation, on a reachable computer. */
export function switchAvailable(row: Pick<ActionRow, "cmd" | "tracked" | "state" | "conversationId">, online: boolean, busy: boolean): boolean {
  return online && !busy && row.tracked !== false && row.state !== "archived" && !!row.conversationId
    && (SWITCH_AGENTS as readonly string[]).includes(row.cmd ?? "");
}

export interface SwitchAccount {
  id: string;
  label: string;
  signedOut: boolean;
  isDefault: boolean;
  current: boolean;
  usage?: Usage;
  useLabel?: boolean;
}

/** Every account of `agent` among one computer's launch accounts (New
 * session's groups), each profile its own choice, its default first. The
 * account the session already uses is marked current. Only an account Zerus
 * read as signed out is marked signed out; one still being read is not. */
export function switchAccounts(groups: readonly Account[], agent: string, current: { agent: string; account: string }): SwitchAccount[] {
  const own = current.account || `native-${current.agent}`;
  const found = new Map<string, SwitchAccount>();
  for (const group of groups) for (const member of group.members) {
    if (member.provider !== agent || found.has(member.id)) continue;
    found.set(member.id, { id: member.id, label: member.label || group.label || member.id, signedOut: member.state === "signed-out",
      isDefault: member.is_default, current: agent === current.agent && member.id === own,
      usage: member.usage ?? group.usage,
      // Profiles for one login still switch to different local accounts.
      useLabel: group.members.length > 1 });
  }
  return [...found.values()].sort((a, b) => Number(b.isDefault) - Number(a.isDefault) || a.label.localeCompare(b.label));
}

/** The account the window starts on: another signed-in account, else the
 * session's own, else the first listed; "" when none is listed. */
export function initialAccount(list: readonly SwitchAccount[]): string {
  return (list.find((a) => !a.current && !a.signedOut) ?? list.find((a) => !a.signedOut) ?? list[0])?.id ?? "";
}

/** The new session's default tag: the current one, or `session` for an
 * untagged name, as `hgs switch` chooses. */
export function defaultTag(name: string): string {
  return name.split("/").slice(2).join("/") || "session";
}

/** Another account of the same Claude or Codex session continues the very
 * conversation (`hgs switch` copies it into that account's profile). */
export const switchMoves = (agent: string, currentAgent: string): boolean =>
  agent === currentAgent && (agent === "claude" || agent === "codex");

/** The report of a finished switch, from its receipt: the CLI may still have
 * started a studying agent when the conversation could not move. */
export function switchReport(name: string, agent: string, archive: boolean, receipt: unknown): string {
  const moved = (receipt as { conversation?: string } | null)?.conversation === "moved";
  if (moved) return archive ? tr("%1 is archived. Its conversation continues with the other account.", name)
    : tr("A new session continues the conversation of %1 with the other account.", name);
  return archive ? tr("%1 is archived. Its work continues in a new %2 session.", name, agentLabel(agent))
    : tr("A new %1 session continues the work of %2.", agentLabel(agent), name);
}
