import { grouping } from "../../store/organization";
import { listRows, membersByGroup } from "./model";
import type { Session } from "./types";

/** Start in sidebar order, then include sessions hidden by filters or collapsed projects. */
export function sessionPickerOrder(): Session[] {
  const rows = new Map<string, Session>();
  for (const row of listRows()) {
    if (row.type === "card" && row.session.state !== "archived") rows.set(row.session.key, row.session);
  }
  const members = membersByGroup();
  for (const header of grouping().headers) {
    for (const session of members.get(header.id) ?? []) rows.set(session.key, session);
  }
  for (const sessions of members.values()) {
    for (const session of sessions) rows.set(session.key, session);
  }
  return [...rows.values()];
}
