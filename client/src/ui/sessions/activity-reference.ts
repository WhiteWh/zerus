// The same encoded fields and identity bounds as the CLI's session reference.
export const referenceKeys = new Set(["machine", "host", "name", "conversation", "run", "archive", "agent", "session"]);
export const encodedValue = /^(?:[A-Za-z0-9_.~-]|%[0-9a-fA-F]{2})*$/;
const canonicalUuid = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;
const uuid = (value: string) => canonicalUuid.test(value) && /[1-9a-f]/.test(value);
const encoder = new TextEncoder();
export const identity = (value: string) => !/\p{Cc}/u.test(value) && encoder.encode(value).length <= 512;
export const hostName = (value: string) => /^[A-Za-z0-9_.][A-Za-z0-9_.-]{0,79}$/.test(value);

export function parseActivityReference(uri: string) {
  const prefix = "zerus://session?";
  if (typeof uri !== "string" || uri.length > 4096 || !uri.startsWith(prefix)) return undefined;
  const fields = new Map<string, string>();
  try {
    for (const pair of uri.slice(prefix.length).split("&")) {
      const separator = pair.indexOf("=");
      if (separator < 0) return undefined;
      const key = pair.slice(0, separator), value = pair.slice(separator + 1);
      if (!encodedValue.test(key) || !encodedValue.test(value)) return undefined;
      const decodedKey = decodeURIComponent(key);
      if (!referenceKeys.has(decodedKey) || fields.has(decodedKey)) return undefined;
      fields.set(decodedKey, decodeURIComponent(value));
    }
  } catch {
    return undefined;
  }
  const field = (key: string) => fields.get(key) ?? "";
  if (!field("name") || !hostName(field("host")) || !uuid(field("machine"))
    || !(field("conversation") || field("run"))
    || (field("session") && !uuid(field("session")))
    || !["name", "conversation", "run", "archive", "agent"].every((key) => identity(field(key)))) return undefined;
  return { name: field("name"), host: field("host"), machine: field("machine"), sessionId: field("session"),
    conversation: field("conversation"), run: field("run"), archive: field("archive") };
}

export interface SessionMention {
  name: string;
  sessionId?: string;
  conversation?: string;
  reference?: string;
  /** Terminal previews keep transport fields outside their serializable display model. */
  queueIdentity?: () => NonNullable<ReturnType<typeof parseActivityReference>>;
}
