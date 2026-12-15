import { For, Show, createContext, createMemo, useContext, type JSX } from "solid-js";
import { ActivityLink, referenceText } from "./ActivityLink";
import { linkMenu, selectedLinkText } from "./activity-menu";
import { parseActivityReference } from "./activity-reference";
import { Dynamic } from "solid-js/web";
import { tr } from "../../i18n";
import { markdownReady, markdownTree, type Inline, type MarkdownBlock } from "./markdown";
import { openExternal, openSessionFile } from "./sessionFiles";
import type { Session } from "./types";
import { HighlightQuery, SearchHighlight } from "./SearchHighlight";

// Inline Markdown stays text except its links: HTTP(S) uses the system
// opener (a peer session's loopback link through a tunnel to that peer), and
// local/file references open the session's File reference dialog.

export const ActivitySession = createContext<() => Session | undefined>();
export { HighlightQuery };
const marked = (text: string, query: string): JSX.Element => (query ? <SearchHighlight text={text} query={query} /> : text);

function inlines(parts: Inline[], session?: () => Session | undefined, query = "", nested = false): JSX.Element[] {
  const text = (value: string) => nested ? marked(value, query) : referenceText(value, s => marked(s, query));
  return parts.map((part): JSX.Element => {
    switch (part.kind) {
      case "text": return text(part.text);
      case "code": return <code>{text(part.text)}</code>;
      case "br": return <br />;
      case "bold": return <b>{inlines(part.children, session, query, nested)}</b>;
      case "em": return <em>{inlines(part.children, session, query, nested)}</em>;
      case "del": return <del>{inlines(part.children, session, query, nested)}</del>;
      default: {
        const link = part;
        if (link.kind === "session") {
          const ref = parseActivityReference(link.href);
          return ref && !nested
            ? <ActivityLink target={{ name: ref.name, reference: link.href }}>{inlines(link.children, session, query, true)}</ActivityLink>
            : marked(link.href, query);
        }
        const opener = () => {
          if (link.kind === "external") return () => openExternal(link.href, session?.()?.computer ?? "");
          const current = session?.();
          return current ? () => openSessionFile(current, link.href) : undefined;
        };
        return <a href={link.href} title={link.href} draggable={false}
          onAuxClick={event => event.preventDefault()} onDragStart={event => event.preventDefault()}
          onMouseDown={event => {
            if (event.button !== 0 || event.ctrlKey) return;
            // WebKit won't start text selection inside a live anchor, even
            // with draggable=false. Only the default mousedown needs plain text.
            const anchor = event.currentTarget;
            anchor.removeAttribute("href");
            // Also restore if the pointer leaves the link before release.
            setTimeout(() => { if (!anchor.hasAttribute("href")) anchor.setAttribute("href", link.href); }, 0);
          }}
          onMouseUp={event => { if (!event.currentTarget.hasAttribute("href")) event.currentTarget.setAttribute("href", link.href); }}
          onClick={event => { event.preventDefault(); if (!selectedLinkText(event)) opener()?.(); }}
          onContextMenu={event => linkMenu(event, { kind: link.kind, address: link.href, open: opener() })}>
          {inlines(link.children, session, query, true)}
        </a>;
      }
    }
  });
}

const HEADINGS = ["h1", "h2", "h3", "h4", "h5", "h6"] as const;

function blocks(list: MarkdownBlock[], session?: () => Session | undefined, query = ""): JSX.Element[] {
  return list.map((b): JSX.Element => {
    switch (b.kind) {
      case "code": return <pre class="act-code mono">{marked(b.text, query)}</pre>;
      case "text": return <>{inlines(b.inline, session, query)}</>;
      case "heading": return <Dynamic component={HEADINGS[b.level - 1]} class="md-heading">{inlines(b.inline, session, query)}</Dynamic>;
      case "hr": return <hr class="md-rule" />;
      case "quote": return <blockquote class="md-quote">{blocks(b.blocks, session, query)}</blockquote>;
      case "list": {
        const items = b.items.map((item) => (
          <li value={item.number} classList={{ "md-task": item.task }}>
            <Show when={item.task}><input type="checkbox" class="md-check" checked={item.checked} disabled aria-label={item.checked ? tr("Done") : tr("Not done")} /></Show>
            {blocks(item.blocks, session, query)}
          </li>
        ));
        return b.ordered ? <ol class="md-list" start={b.start}>{items}</ol> : <ul class="md-list">{items}</ul>;
      }
      case "table": return (
        <div class="act-table-wrap" role="region" aria-label={tr("Message table")} tabindex="0">
          <table class="act-table" style={{ "--table-columns": b.header.length }}>
            <thead><tr>{b.header.map((cell, column) => <th scope="col" style={{ "text-align": b.align[column] }}>{inlines(cell, session, query)}</th>)}</tr></thead>
            <Show when={b.rows.length}><tbody>{b.rows.map((row) => <tr>{row.map((cell, column) => <td style={{ "text-align": b.align[column] }}>{inlines(cell, session, query)}</td>)}</tr>)}</tbody></Show>
          </table>
        </div>
      );
      default: return <p>{inlines(b.inline, session, query)}</p>;
    }
  });
}

export function Body(props: { text: string }) {
  const session = useContext(ActivitySession);
  const query = useContext(HighlightQuery);
  // Rerenders once when the lazily loaded parser arrives; Activity places its
  // rows only after that, so placed rows keep their height.
  const tree = createMemo(() => { markdownReady(); return markdownTree(props.text); });
  return <>{blocks(tree(), session, query())}</>;
}
