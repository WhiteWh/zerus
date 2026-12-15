import type { Account } from "../../types";
import { current, providerName, windowsAt } from "../lib/usage";

import { accountIdentity, accountTone } from "./overview-ui";

export const sortKeys = ["risk", "name", "provider", "short", "week"] as const;
export type Sort = { key: typeof sortKeys[number]; desc: boolean };
export const facets = ["account", "provider", "machine", "status"] as const;
export type Facet = typeof facets[number];
export type Selection = Record<Facet, string[]>;
export const emptySelection = (): Selection => ({ account: [], provider: [], machine: [], status: [] });
export const countSelected = (selection: Selection) => facets.reduce((n, k) => n + selection[k].length, 0);

export function limitRow(account: Account, now: number) {
  const members = [...new Map(account.members.map(m => [m.host, m])).values()];
  const available = account.installed && !account.usage.offline && (!members.length || members.some(m => m.online));
  const windows = windowsAt(account.usage.windows, now);
  const live = available ? windows.filter(current) : [];
  const tone = available ? accountTone(account, now, windows) : "none";
  const risk = live.some(w => w.used >= 100) ? 4 : ({ critical: 3, warning: 2, normal: 1, none: 0 })[tone];
  const status: "risk" | "none" | "normal" = risk > 1 ? "risk" : risk ? "normal" : "none";
  const provider = providerName(account.provider);
  const search = [account.label, provider, accountIdentity(account), ...members.map(m => m.machine)].join(" ").toLowerCase();
  // A named model quota can share a duration with the main one. Always
  // rank and draw the same primary window, regardless of provider order.
  const short = windows.find(w => w.minutes === 300);
  const week = windows.find(w => w.minutes === 10080);
  // Give the five-minute poll a minute to drain its two-slot queue.
  const u = account.usage;
  const stale = u.refresh_error || u.offline || u.status === "rate_limited"
    || (u.checked_at != null && now - u.checked_at >= 360)
    || [short, week].some(w => w && !current(w));
  const used = (w: typeof short) => w && available && current(w) ? w.used : undefined;
  return { account, members, short, week, windows, available, tone, status, stale, search, provider,
    sort: { name: account.label, provider, risk: risk || undefined, short: used(short), week: used(week) } };
}
export type LimitRow = ReturnType<typeof limitRow>;

export function orderedLimits(rows: LimitRow[], sort: Sort) {
  const names = new Intl.Collator(undefined, { numeric: true, sensitivity: "base" });
  return [...rows].sort((a, b) => {
    const x = a.sort[sort.key], y = b.sort[sort.key];
    // Unknowns stay last in both directions. Equal ranks never shuffle.
    if ((x === undefined) !== (y === undefined)) return x === undefined ? 1 : -1;
    const cmp = typeof x === "string" && typeof y === "string" ? names.compare(x, y) : Number(x ?? 0) - Number(y ?? 0);
    return (sort.desc ? -cmp : cmp) || names.compare(a.account.label, b.account.label) || a.account.key.localeCompare(b.account.key);
  });
}

export function filterLimits(rows: LimitRow[], filters: Selection, query: string) {
  const term = query.toLowerCase().trim();
  const matches = (k: Facet, id: string) => !filters[k].length || filters[k].includes(id);
  return rows.filter(r => r.search.includes(term) && matches("account", r.account.key) && matches("provider", r.account.provider)
    && matches("status", r.status) && (!filters.machine.length || r.members.some(m => matches("machine", m.host))));
}
