import type { Profile } from "../../types";
import { tr } from "../../i18n";
import { providers, type Label } from "./report";

// Only display fields from this exact member cross the worker boundary.
// A grouped account or a current subscription can't identify an older key.
export function profileLabel(
  m: Pick<Profile, "id" | "label" | "provider" | "machine" | "usage">,
  mark: { emoji: string; glyph: string; color: string },
  custom: boolean,
): Label {
  const identity = m.usage.identity;
  const email = identity.email.trim();
  const profile = m.label.trim() || m.id;
  const method = identity.auth_method.toLowerCase().replace(/ /g, "_");
  return {
    id: m.id,
    name: email || profile,
    profile,
    agent: m.provider,
    machine: m.machine,
    auth: method === "apikey" || method === "api_key" ? "api_key"
      : method === "oauth_token" || method === "oauth" || method === "chatgpt" ? method : undefined,
    ...(email || custom ? { mark: mark.emoji || mark.glyph, color: mark.color } : {}),
  };
}

export function accountHint(l: Label) {
  const method = l.auth === "api_key" ? tr("API key") : l.auth === "oauth_token" ? tr("OAuth token")
    : l.auth === "oauth" ? "OAuth" : l.auth === "chatgpt" ? "ChatGPT" : undefined;
  const lines = [l.name, l.original, l.profile, l.agent && providers[l.agent], l.machine, method];
  return [...new Set(lines.filter(Boolean))].join("\n");
}

// Desktop display preferences only. Store user input and the report's
// machine-scoped pseudonym, never automatically persist a catalog label.
const storageKey = "zerus-token-profile-labels-v1";
const valid = /^(local|[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}):[0-9a-f]{64}$/;
export const maxName = 64;
const maxLabels = 256;
export function readAliases(): Record<string, string> {
  try {
    const raw = localStorage.getItem(storageKey);
    if (!raw || raw.length > 150000) return {};
    return Object.fromEntries(Object.entries(JSON.parse(raw)).filter(
      (entry): entry is [string, string] => valid.test(entry[0]) && typeof entry[1] === "string" &&
        !!entry[1].trim() && entry[1].length <= maxName,
    ).slice(-maxLabels));
  } catch {
    return {};
  }
}

export function saveAlias(id: string, value: string) {
  const name = value.trim();
  if (!valid.test(id) || name.length > maxName) return;
  const aliases = readAliases();
  delete aliases[id];
  if (name) aliases[id] = name;
  const next = Object.fromEntries(Object.entries(aliases).slice(-maxLabels));
  try {
    if (Object.keys(next).length) localStorage.setItem(storageKey, JSON.stringify(next));
    else localStorage.removeItem(storageKey);
    return next;
  } catch {
    return;
  }
}
