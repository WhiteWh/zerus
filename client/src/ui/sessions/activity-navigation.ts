import { sessionReference } from "../../bridge";
import { activityTarget } from "../../store/catalog";
import { openSession } from "../../store/desk";
import { listedSessionIgnoringCollapse } from "./model";
import { showInSessionList } from "./ShowInList";
import { parseActivityReference, type SessionMention } from "./activity-reference";

export async function visitActivitySession(computer: string, target: SessionMention, current: () => boolean): Promise<boolean> {
  const ref = target.reference ? parseActivityReference(target.reference) : target.queueIdentity?.();
  if (target.reference && !ref) return false;
  const lookup = () => activityTarget(computer, target.name, ref?.conversation || target.conversation, ref?.archive, !!ref);
  const row = lookup();
  if (!row || (target.sessionId && row.sessionId !== target.sessionId)
    || (ref?.sessionId && ref.sessionId !== row.sessionId)
    || (ref && !ref.conversation && ref.run !== row.runId)) return false;
  if (ref) {
    // A computer's local SSH alias need not be the host alias in the URI.
    // Ask the native client for the exact catalog row's current identity.
    const expected = { computer: row.computer, name: row.name, run_id: row.runId || "", conversation_id: row.conversationId || "" };
    const observed = parseActivityReference(await sessionReference(expected, row.archiveId ?? null));
    if (!current() || !observed || observed.machine !== ref.machine
      || (ref.conversation ? observed.conversation !== ref.conversation : observed.run !== ref.run)
      || (ref.sessionId && observed.sessionId !== ref.sessionId) || observed.archive !== ref.archive
      || lookup() !== row || (row.runId || "") !== expected.run_id || row.name !== expected.name
      || (row.conversationId || "") !== expected.conversation_id) return false;
  }
  openSession({ computer: row.computer, key: row.catalogKey, attention: true, preserveFilters: true },
    { keepFiltersIf: listedSessionIgnoringCollapse });
  showInSessionList();
  return true;
}
