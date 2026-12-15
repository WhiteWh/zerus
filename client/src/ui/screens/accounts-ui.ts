import type { Account, AccountsView, MemberState, Profile, ProjectedWindow } from "../../types";
import { current, dayTime, forecast, fromProjected, pace, period, thresholdTone, providerName, type Tone } from "../lib/usage";
import { tr, uiLanguage } from "../../i18n";

// Pure texts and selection rules of the Accounts screen (AccountsPage.cpp).

/** The status line's tone (the mockup's statusText tones). */
export const tone = (s: MemberState): "ok" | "busy" | "muted" | "warn" =>
  s === "ready" || s === "apikey" ? "ok" : s === "checking" ? "busy" : s === "offline" ? "muted" : "warn";

/** A member's state as the "+N more" list shows it; none for a ready member. */
export function memberStateText(s: MemberState): string {
  switch (s) {
    case "ready": return "";
    case "offline": return tr("Offline");
    case "not-installed": return tr("Not installed");
    case "apikey": return tr("API key");
    case "signed-out": return tr("Sign-in needed");
    case "keychain": return tr("Keychain locked");
    case "desktop": return tr("Desktop sign-in unavailable");
    case "unavailable": return tr("Sign-in unusable");
    case "expired": return tr("Sign-in expired");
    case "checking": return tr("Checking…");
    default: return tr("Unknown");
  }
}

/** The sign-in button (AccountsPage.cpp:639-641); none for OpenCode or an agent that is not installed. */
export function loginLabel(p: Profile): string | undefined {
  if (p.provider === "opencode" || !p.installed) return undefined;
  if (p.provider === "hermes") return tr("Set up Hermes on %1…", p.machine);
  if (p.provider === "dsh") return p.usage.status === "configured" ? tr("Change API key on %1…", p.machine) : tr("Set API key on %1…", p.machine);
  return p.signed_in ? tr("Sign in again on %1…", p.machine) : tr("Sign in on %1…", p.machine);
}

/** The member the detail shows (AccountsPage::selected): the chosen profile, else the filtered machine's, else the first. */
export function memberOf(a: Account, key: string | undefined, machine: string): Profile | undefined {
  return a.members.find((m) => m.key === key) ?? a.members.find((m) => m.host === machine) ?? a.members[0];
}

/** Keep reported identity fields visible independently of the editable account label. */
export function identityFields(a: Account) {
  const identity = a.usage.identity;
  return {
    name: identity.name.trim(),
    email: identity.email.trim(),
    organization: identity.organization.trim(),
    plan: identity.plan,
    signIn: identity.auth_method === "none" ? ""
      : identity.auth_method === "oauth_token" ? tr("OAuth token")
      : ["api_key", "apikey"].includes(identity.auth_method) ? tr("API key")
      : identity.auth_method,
  };
}

/** At most `max` machine chips, keeping the selected one (spec round 6); the rest show as "+N more". */
export function visibleMembers(a: Account, selectedKey: string | undefined, max = 4): Profile[] {
  const all = a.members;
  if (all.length <= max) return all;
  const first = all.slice(0, max);
  const chosen = all.find((m) => m.key === selectedKey);
  return chosen && !first.includes(chosen) ? [...first.slice(0, max - 1), chosen] : first;
}

/** A member's state beside its machine in the Machines card; a ready member reads "Ready". */
export const memberStateLabel = (s: MemberState): string => memberStateText(s) || tr("Ready");

/**
 * Short tags that tell apart profiles of one account on the same machine:
 * "native", or the profile id after its provider prefix, cut to the shortest
 * length from 6 characters that no sibling shares. Machines with one profile get none.
 */
export function profileTags(a: Account): Map<string, string> {
  const tags = new Map<string, string>();
  const byHost = new Map<string, Profile[]>();
  for (const m of a.members) byHost.set(m.host, [...(byHost.get(m.host) ?? []), m]);
  for (const siblings of byHost.values()) {
    if (siblings.length < 2) continue;
    const ids = siblings.map((m) => (m.native ? "native" : m.id.startsWith(`${m.provider}-`) ? m.id.slice(m.provider.length + 1) : m.id));
    const longest = Math.max(...ids.map((id) => id.length));
    let n = Math.min(6, longest);
    while (n < longest && new Set(ids.map((id) => id.slice(0, n))).size < ids.length) n++;
    siblings.forEach((m, i) => tags.set(m.key, m.native ? "native" : ids[i].slice(0, n)));
  }
  return tags;
}

/** All / Signed in / Signed out, counted on the machine filter (AccountsPage.cpp:276-290). */
export type SignFilter = "all" | "in" | "out";

/**
 * A profile's sign-in on its machine (AccountsPage.cpp:166-174): "expired",
 * "out" (signed out) or "in" (signed in, configured, or still being checked).
 */
export function signState(p: Profile): "in" | "out" | "expired" {
  if (p.state === "expired" || p.usage.status === "expired") return "expired";
  if (p.state === "signed-out" || p.usage.status === "signed_out" || p.usage.auth_status === "signed_out") return "out";
  return "in";
}

/** An account's sign-in over the machines the filter shows: expired, out (any shown machine signed out), else in (AccountsPage.cpp:679-689). */
export function accountSignState(a: Account, machine: string): "in" | "out" | "expired" {
  let state: "in" | "out" | "expired" = "in";
  for (const m of a.members) {
    if (machine !== "*" && m.host !== machine) continue;
    const one = signState(m);
    if (one === "expired") state = one;
    else if (one === "out" && state === "in") state = one;
  }
  return state;
}

/** The "Signed in N" and "Signed out N" counts of the machine-filtered accounts (AccountsPage.cpp:689, 717). */
export function signedCounts(view: AccountsView, machine: string): { in: number; out: number } {
  let signedIn = 0, signedOut = 0;
  for (const a of visibleAccounts(view, machine)) {
    if (accountSignState(a, machine) === "in") signedIn++;
    else signedOut++;
  }
  return { in: signedIn, out: signedOut };
}

export type AccountSort = "agent" | "name";
export interface AccountListOptions { query?: string; provider?: string; sort?: AccountSort; sign?: SignFilter }

/** Filter the current catalog without changing it; group by agent, then name by default. */
export function visibleAccounts(view: AccountsView, machine: string, options: AccountListOptions = {}): Account[] {
  const language = uiLanguage(), compare = new Intl.Collator(language, { numeric: true, sensitivity: "base" }).compare;
  const query = (options.query ?? "").trim().toLocaleLowerCase(language);
  return view.accounts.filter((a) => {
    if (machine !== "*" && !a.members.some((m) => m.host === machine)) return false;
    if (options.provider && options.provider !== "*" && a.provider !== options.provider) return false;
    // The sign-in filter counts on the machine filter (AccountsPage.cpp:672-690).
    if (options.sign === "in" && accountSignState(a, machine) !== "in") return false;
    if (options.sign === "out" && accountSignState(a, machine) === "in") return false;
    return !query || [a.label, providerName(a.provider), a.usage.identity.name, a.usage.identity.email,
      a.usage.identity.organization, ...a.members.map((m) => m.machine)]
      .some((value) => value.toLocaleLowerCase(language).includes(query));
  }).sort((a, b) => (options.sort === "name" ? 0 : compare(providerName(a.provider), providerName(b.provider)))
    || compare(a.label, b.label) || (a.key < b.key ? -1 : a.key > b.key ? 1 : 0));
}

/** The "No accounts match" line with Clear filters (AccountsPage.cpp:719-720, 310-318). */
export const noAccountsMatch = (view: AccountsView): boolean => view.accounts.length > 0;

/** updateRefreshState (AccountsPage.cpp:440-447) once the first snapshot is in and hosts exist; `visible` counts the listed accounts. */
export function summaryLine(view: AccountsView, visible: number): string {
  const accounts = visible === 1 ? tr("1 account") : tr("%1 accounts", visible);
  const machines = view.loaded_machines === 1 ? tr("1 machine loaded") : tr("%1 machines loaded", view.loaded_machines);
  return `${accounts}, ${machines}${view.pending ? tr(" (Updating… %1 remaining)", view.pending) : ""}`;
}

export interface PanelWindow {
  period: string;
  usedText: string;
  /** The bar's share, 0 once the window ended. */
  used: number;
  /** Qt's threshold colour (AccountUsage::color). */
  tone: Tone;
  /** The elapsed share in percent, when the length and reset are known. */
  elapsed?: number;
  resets?: string;
  forecast: string;
}

/** One window of the usage panel (AccountUsage::Panel::setData, AccountUsage.h:368-384, plus the forecast). */
export function panelWindow(p: ProjectedWindow, now: number): PanelWindow {
  const w = fromProjected(p, now);
  const fresh = current(w);
  const known = pace(w);
  return {
    period: period(w),
    usedText: fresh ? tr("%1% used", Math.round(w.used)) : tr("Window ended; refresh for current usage"),
    used: fresh ? Math.max(0, Math.min(100, w.used)) : 0,
    tone: thresholdTone(w.used),
    elapsed: known.known ? known.elapsed * 100 : undefined,
    resets: p.resets_at !== null ? tr("Resets %1", dayTime(p.resets_at)) : undefined,
    forecast: forecast(w),
  };
}

/** AccountUsage::credits and the panel's credits line. */
export function creditsText(credits: { balance: string; unlimited: boolean } | null): string | undefined {
  if (!credits) return undefined;
  if (credits.unlimited) return tr("Credits: unlimited");
  const n = Number(credits.balance);
  const text = credits.balance.trim() !== "" && Number.isFinite(n)
    ? n.toLocaleString(undefined, { minimumFractionDigits: 2, maximumFractionDigits: 2 })
    : "—";
  return tr("Credits available: %1", text);
}
