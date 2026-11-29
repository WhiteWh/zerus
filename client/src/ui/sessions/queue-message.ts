import type { ActivityEvent, ComposerView, LocalMessage, QueueView } from "../../types";
import type { AttachmentScope } from "../../store/activitySource";
import type { FollowTarget } from "../../store/activity";
import type { ActivityItem, Session } from "./types";
import { attachments, receiptFiles } from "./transcript";
import { draftKey } from "../../store/draftKeys";
import { tr } from "../../i18n";

/** Task #247: Qt's queuedMessageRemovable: an online OpenCode session with a queue id. */
export function queuedMessageRemovable(session: Pick<Session, "agent" | "status"> | undefined, queue: QueueView | null | undefined, offline = false): boolean {
  return !!session && session.agent === "opencode" && session.status !== "offline" && !offline && !!queue?.id;
}

interface Entry { text: string; exact: boolean }
const plainTerminal = (text: string) => text
  .replace(/\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)/g, "")
  .replace(/\x1b\[[0-?]*[ -/]*[@-~]/g, "")
  .replace(/\r\n/g, "\n").replace(/[\x00-\x08\x0b-\x1f\x7f]/g, "");
const canonical = (text: string) => text.replace(/\r\n/g, "\n").trim();

/** Remove terminal chrome only; do not join wrapped lines or guess lost text. */
export function queueEntries(text: string): Entry[] {
  const lines = plainTerminal(text).split("\n");
  const entries: Entry[] = [];
  let current: { lines: string[]; indent: number; exact: boolean } | undefined;
  let codex = false;
  let ambiguous = false;
  const finish = () => {
    if (!current) return;
    const text = current.lines.join("\n").trim();
    if (text) entries.push({ text, exact: current.exact && !/(?:…|\.{3})\s*$/.test(text) });
    current = undefined;
  };
  let last = lines.length - 1;
  while (last >= 0 && !lines[last].trim()) last--;
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i];
    if (/^\u2022 (?:Messages to be submitted (?:after next tool call|at end of turn)|Queued follow-up inputs)/.test(line)) {
      finish(); codex = true; continue;
    }
    if (codex && ((!current && line.trim() === "(press esc to interrupt and send immediately)")
      || (i === last && line.trim() === "shift+← edit last queued message"))) continue;
    const marker = /^( *)([❯↳›])( ?)(.*)$/.exec(line);
    if (marker && marker[1].length <= 2) {
      // An indented Claude/Kimi prompt can also be literal continuation text.
      // Keep a readable split, but do not adopt receipts from an ambiguous span.
      if (marker[1].length && marker[2] !== "↳") ambiguous = true;
      // Native trim removes indentation only from the first prompt. Later
      // Codex arrows keep two spaces; nested body arrows keep four or more.
      finish(); current = { lines: [marker[4]], indent: marker[1].length + 1 + marker[3].length, exact: true }; continue;
    }
    if (current) current.lines.push(line.startsWith(" ".repeat(current.indent)) ? line.slice(current.indent) : line);
    else if (!codex && line.trim()) current = { lines: [line], indent: 0, exact: false };
  }
  finish();
  return ambiguous ? entries.map(entry => ({ ...entry, exact: false })) : entries;
}

/** An unknown host path is display text only, never an attachment reference. */
export function sanitizedQueueText(text: string): string {
  return text
    .replace(/(\[(?:Image|File) #[1-9][0-9]{0,8}\]) ?\((?:Inspect the attached image at|Read the attached file at) (?:"(?:[^"\\]|\\.)*"|[^)\n]*) ?\)?/g, "$1")
    .replace(/(\[(?:Image|File) #[1-9][0-9]{0,8}\]) (?:Inspect the attached image at|Read the attached file at) (?:"(?:[^"\\]|\\.)*"|[^\n]*)/g, "$1")
    .replace(/(Inspect the attached image at|Read the attached file at) (?:"(?:[^"\\]|\\.)*"|[^\n]*)/g,
      (_whole, instruction: string) => instruction.startsWith("Inspect") ? "[Image]" : "[File]");
}

// The same encoded fields and identity bounds as the CLI's session reference.
const referenceKeys = new Set(["machine", "host", "name", "conversation", "run", "archive", "agent", "session"]);
const encodedValue = /^(?:[A-Za-z0-9_.~-]|%[0-9a-fA-F]{2})*$/;
const canonicalUuid = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;
const uuid = (value: string) => canonicalUuid.test(value) && /[1-9a-f]/.test(value);
const encoder = new TextEncoder();
const identity = (value: string) => !/\p{Cc}/u.test(value) && encoder.encode(value).length <= 512;
const hostName = (value: string) => /^[A-Za-z0-9_.][A-Za-z0-9_.-]{0,79}$/.test(value);

function referenceAgrees(uri: string, name: string, host: string): boolean {
  const prefix = "zerus://session?";
  if (!uri.startsWith(prefix)) return false;
  const fields = new Map<string, string>();
  try {
    for (const pair of uri.slice(prefix.length).split("&")) {
      const separator = pair.indexOf("=");
      if (separator < 0) return false;
      const key = pair.slice(0, separator), value = pair.slice(separator + 1);
      if (!encodedValue.test(key) || !encodedValue.test(value)) return false;
      const decodedKey = decodeURIComponent(key);
      if (!referenceKeys.has(decodedKey) || fields.has(decodedKey)) return false;
      fields.set(decodedKey, decodeURIComponent(value));
    }
  } catch {
    return false;
  }
  const field = (key: string) => fields.get(key) ?? "";
  return field("name") === name && field("host") === host && uuid(field("machine"))
    && !!(field("conversation") || field("run"))
    && (!field("session") || uuid(field("session")))
    && ["name", "conversation", "run", "archive", "agent"].every((key) => identity(field(key)));
}

const entities: Record<string, string> = { amp: "&", lt: "<", gt: ">", quot: '"' };
const decodeEntities = (text: string) => text.replace(/&(amp|lt|gt|quot);/g, (_, key: string) => entities[key]);
// Join screen wraps only within metadata. The message body keeps its lines.
const unwrapAttribute = (value: string) => value.replace(/\n[ \t]*/g, "");
const xmlAttribute = /^(?:[^&"<>]|&(?:amp|lt|gt|quot);)*$/u;

// A clipped attribute is a prefix of the next canonical field, or an open
// quoted value. Any closing tag or unexpected field is a structural error.
function clippedAttribute(tail: string, field: string): string | undefined {
  const open = `${field}="`;
  if (open.startsWith(tail)) return "";
  if (tail.startsWith(open) && !tail.includes('"', open.length)) return tail.slice(open.length);
  return undefined;
}

function clippedReference(value: string): boolean {
  const prefix = "zerus://session?";
  if (prefix.startsWith(value)) return true;
  if (!value.startsWith(prefix)) return false;
  const query = value.slice(prefix.length);
  const completeQuery = query.replace(/&(?:a|am|amp)?$/, "");
  const fields = completeQuery.split("&amp;");
  const seen = new Set<string>();
  return fields.every((field, index) => {
    const open = index === fields.length - 1 && completeQuery === query;
    const separator = field.indexOf("=");
    if (separator < 0) return open && [...referenceKeys].some((key) => !seen.has(key) && key.startsWith(field));
    const key = field.slice(0, separator);
    if (!referenceKeys.has(key) || seen.has(key)) return false;
    seen.add(key);
    const value = field.slice(separator + 1);
    return encodedValue.test(value) || (open && encodedValue.test(value.replace(/%[0-9a-fA-F]?$/, "")));
  });
}

// A clipped terminal can show a declared sender without a complete reference.
// A complete opening must follow the producer's grammar and agree with both
// labels. These previews never authorize actions or expose reference links.
function envelopePreview(text: string): Pick<ActivityItem, "body" | "sender"> | undefined {
  if (!text.startsWith('<zerus-message from="')) return undefined;
  const header = text.slice(0, 4096);
  const from = /^<zerus-message from="([^"]*)"(?:\s+host="([^"]*)")?/.exec(header);
  const unavailable = () => tr("Message preview unavailable in Terminal");
  if (!from) return { body: unavailable() };
  const fromAttribute = unwrapAttribute(from[1]);
  const name = xmlAttribute.test(fromAttribute) ? decodeEntities(fromAttribute) : "";
  const host = from[2] === undefined ? undefined : unwrapAttribute(from[2]);
  const rest = header.slice(from[0].length);
  const opening = /^(?:[^"<>]|"[^"]*")*>/.exec(rest);
  const clippedTail = !opening && text.length <= header.length
    ? unwrapAttribute(rest.trimStart()).replace(/(?:…|\.{3})$/, "")
    : undefined;
  const reference = opening ? /^\s+reference="([^"]*)">/.exec(rest)
    : clippedTail === undefined ? null : /^reference="([^"]*)"$/.exec(clippedTail);
  const validName = identity(name) && name.includes("/") && !/\p{Cf}/u.test(name);
  let sender: string | undefined;
  if (validName && host !== undefined && hostName(host) && reference) {
    const attribute = unwrapAttribute(reference[1]);
    if (xmlAttribute.test(attribute) && referenceAgrees(decodeEntities(attribute), name, host)) {
      sender = tr("%1 on %2", name, host);
    }
  } else if (validName && clippedTail !== undefined) {
    if (host === undefined) {
      const clipped = clippedAttribute(clippedTail, "host");
      if (clipped === "" || (clipped !== undefined && hostName(clipped))) sender = name;
    } else if (hostName(host)) {
      const clipped = clippedAttribute(clippedTail, "reference");
      if (clipped !== undefined && clippedReference(clipped)) sender = tr("%1 on %2", name, host);
    }
  }
  const body = opening
    ? text.slice(from[0].length + opening[0].length).replace(/\s*<\/zerus-message>\s*$/, "").trim()
    : "";
  return { sender, body: body ? sanitizedQueueText(decodeEntities(body)) : unavailable() };
}

interface Receipt { id: string; submitted: string; body: string; files: ActivityItem["attachments"]; metadata: string }
function receipt(id: unknown, submitted: unknown, body: unknown, files: unknown): Receipt | undefined {
  if (typeof id !== "string" || !id || typeof submitted !== "string" || !canonical(submitted)
    || typeof body !== "string" || !receiptFiles(id, files)) return;
  const metadata = JSON.stringify(files.map(f => ({ request_id: f.request_id, index: f.index,
    name: f.name, mime: f.mime, bytes: f.bytes, reference: f.reference })));
  return { id, submitted: canonical(submitted), body, files: attachments({ attachments: files }), metadata };
}

/** Full, unique receipt equality only; the native queue's push-prefix test is NOT a display match. */
export function queuedMessages(queue: QueueView, local: readonly LocalMessage[], summary?: Record<string, unknown>): ActivityItem[] {
  const entries = queueEntries(queue.text);
  const receipts = new Map<string, Receipt[]>();
  const add = (value: Receipt | undefined) => {
    if (!value) return;
    const same = receipts.get(value.submitted) ?? [];
    // The same receipt can briefly exist in both the local and host projection.
    if (!same.some((old) => old.id === value.id && old.submitted === value.submitted
      && canonical(old.body) === canonical(value.body) && old.metadata === value.metadata)) same.push(value);
    receipts.set(value.submitted, same);
  };
  if (queue.run_id && queue.conversation_id) {
    for (const row of local.slice(-50)) {
      if (row.status === "sent" && !row.uncertain && row.id === row.message_id
        && row.run_id === queue.run_id && row.conversation_id === queue.conversation_id && !row.source) {
        add(receipt(row.message_id, row.submitted_text, row.text, row.attachments));
      }
    }
    if (summary?.run_id === queue.run_id && summary.conversation_id === queue.conversation_id && Array.isArray(summary.attachment_messages)) {
      for (const event of (summary.attachment_messages as ActivityEvent[]).slice(-100)) {
        if (event?.source === "hgs_delivery" && !event.agent_id && event.claude_outbox !== true && event.dsh_outbox !== true) {
          add(receipt(event.message_id, event.submitted_text, event.detail, event.attachments));
        }
      }
    }
  }
  const occurrences = new Map<string, number>();
  for (const entry of entries) occurrences.set(entry.text, (occurrences.get(entry.text) ?? 0) + 1);
  return entries.map((entry, index) => {
    const candidates = receipts.get(entry.text) ?? [];
    const exact = entry.exact && occurrences.get(entry.text) === 1 && candidates.length === 1 ? candidates[0] : undefined;
    const preview = exact ? { body: exact.body } : envelopePreview(entry.text) ?? { body: sanitizedQueueText(entry.text) };
    return { id: `queue-${index}`, kind: "user", at: "", ...preview, attachments: exact?.files };
  });
}

/** Local and host receipt sources must still belong to this queue's exact
 * selected main conversation. A late composer or follow cannot supply files. */
export function queuePresentation(queue: QueueView, session: Session | undefined,
  view: Pick<ComposerView, "key" | "subagent" | "local"> | undefined, target: FollowTarget | undefined,
  summary: Record<string, unknown> | undefined, child: boolean) {
  const current = session && !child && !session.archiveId && !view?.subagent
    && view?.key === draftKey({ computer: session.computer, key: session.catalogKey, name: session.name, archive_id: null, session_id: session.sessionId ?? null })
    && !!queue.run_id && !!queue.conversation_id
    && session.runId === queue.run_id && session.conversationId === queue.conversation_id;
  const host = current && target?.id === session.key && target.computer === session.computer
    && target.key === session.catalogKey ? summary : undefined;
  const scope: AttachmentScope | undefined = current ? { computer: session.computer, name: session.name,
    conversation_id: queue.conversation_id!, archive_id: null } : undefined;
  return { items: queuedMessages(queue, current ? view.local : [], host), scope };
}
