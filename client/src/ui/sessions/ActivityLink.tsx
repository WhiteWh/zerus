import { type JSX } from "solid-js";
import { tr } from "../../i18n";
import { selected, toast } from "../../store/ui";
import { parseActivityReference, type SessionMention } from "./activity-reference";
import { linkMenu, selectedLinkText } from "./activity-menu";
import { SearchHighlight } from "./SearchHighlight";

let generation = 0;

/** Navigate on a person's click only. Journal and terminal text are never sent
 * to the system opener and never supply a command or a native action target. */
async function follow(mention: SessionMention) {
  const serial = ++generation;
  const source = selected();
  const sourceKey = source?.key, conversation = source?.conversationId;
  const current = () => generation === serial && selected()?.key === sourceKey && selected()?.conversationId === conversation;
  try {
    const { visitActivitySession } = await import("./activity-navigation");
    if (source && current() && await visitActivitySession(source.computer, mention, current)) return;
  } catch {
    // A disconnected computer can no longer confirm this reference.
  }
  if (current()) toast(tr("The session is no longer available."), mention.name, "warn");
}

export function ActivityLink(props: { target: SessionMention; children?: JSX.Element }) {
  return <button class="act-session-link" type="button" role="link" title={props.target.name}
    onClick={event => { event.stopPropagation(); if (!selectedLinkText(event)) void follow(props.target); }}
    onContextMenu={event => {
      const target = props.target;
      const source = selected();
      linkMenu(event, { kind: "session", address: target.reference, open: () => {
        if (selected()?.key === source?.key && selected()?.conversationId === source?.conversationId) void follow(target);
      } });
    }}>
    {props.children ?? props.target.name}
  </button>;
}

/** Match only names from this event's structured fields, including in
 * translated sentences. The remaining text is always rendered as text. */
export function MentionText(props: { text: string; links?: SessionMention[]; query?: string }) {
  const render = () => {
    const mark = (s: string) => props.query ? <SearchHighlight text={s} query={props.query} /> : s;
    let rest = props.text;
    const pending = props.links?.filter(m => typeof m.name === "string" && m.name && m.name.length <= 512) ?? [];
    const parts: JSX.Element[] = [];
    while (pending.length) {
      let next = -1, start = rest.length;
      for (let i = 0; i < pending.length; i++) {
        const pos = rest.indexOf(pending[i].name);
        if (pos >= 0 && (pos < start || (pos === start && pending[i].name.length > pending[next].name.length))) {
          next = i;
          start = pos;
        }
      }
      if (next === -1) break;
      const [link] = pending.splice(next, 1);
      parts.push(mark(rest.slice(0, start)), <ActivityLink target={link}>{mark(link.name)}</ActivityLink>);
      rest = rest.slice(start + link.name.length);
    }
    parts.push(mark(rest));
    return parts;
  };
  return <>{render()}</>;
}

/** A bare reference can be pasted into a message, including in inline code.
 * Only canonical references become links. Avoid nested links in Markdown. */
export function referenceText(text: string, render: (s: string) => JSX.Element): JSX.Element {
  if (!text.includes("zerus://session?")) return render(text);
  const parts: JSX.Element[] = [];
  let at = 0;
  for (const match of text.matchAll(/zerus:\/\/session\?[a-zA-Z0-9._~%=&-]+/g)) {
    const uri = match[0].replace(/[.]+$/, "");
    const parsed = parseActivityReference(uri);
    if (!parsed) continue;
    parts.push(render(text.slice(at, match.index)), <ActivityLink target={{ name: parsed.name, reference: uri }}>{render(uri)}</ActivityLink>);
    at = match.index! + uri.length;
    if (parts.length >= 64) break;
  }
  return parts.length ? [...parts, render(text.slice(at))] : render(text);
}
