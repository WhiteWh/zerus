// Local display preferences. Never store an API key, account name or label.
export const PLAN_KEYS = "sessions/openCodePlanKeys";
const LIMIT = 512;
const keyId = /^(?:legacy|[0-9a-f]{12})$/;

export function planScope(computer: string, conversation?: string, run?: string): string {
  const identity = conversation || run;
  if (!identity || identity.length > 128 || computer.length > 128) return "";
  return JSON.stringify([computer, conversation ? "conversation" : "run", identity]);
}

export function planChoices(raw: string): Map<string, string> {
  const choices = new Map<string, string>();
  if (!raw || raw.length > 256 * 1024) return choices;
  try {
    const rows: unknown = JSON.parse(raw);
    if (Array.isArray(rows)) for (const pair of rows.slice(-LIMIT)) {
      if (Array.isArray(pair) && pair.length === 2 && typeof pair[0] === "string" && pair[0].length <= 320
          && typeof pair[1] === "string" && keyId.test(pair[1])) choices.set(pair[0], pair[1]);
    }
  } catch { /* Invalid preferences have no effect on a usage read. */ }
  return choices;
}

export function withPlanChoice(raw: string, scope: string, id: string): string {
  if (!scope || (id && !keyId.test(id))) return raw;
  const choices = planChoices(raw);
  choices.delete(scope);
  if (id) choices.set(scope, id);
  return JSON.stringify([...choices].slice(-LIMIT));
}
