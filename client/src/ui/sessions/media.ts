import { tr } from "../../i18n";
import type { Inline, MarkdownBlock } from "./markdown";

// Pictures, animations and videos an agent names, previewed under its reply
// or tool group and opened in the media viewer. The native side resolves and reads them (src-tauri session_files/media.rs);
// this module only finds the references and words the tiles.

export type MediaKind = "none" | "image" | "animation" | "video";

/** A tile's size (320 x 180). */
export const MEDIA_TILE = { width: 320, height: 180 } as const;

/** The path a file reference names: no file: scheme, fragment or :line:column. */
export function referencePath(href: string): string {
  let path = href.trim().replace(/^file:\/\/(?:localhost)?/i, "");
  if (/^\/[a-z]:[\\/]/i.test(path)) path = path.slice(1);
  path = path.replace(/#.*$/, "").replace(/(?::\d+){1,2}$/, "");
  try { path = decodeURI(path); } catch { /* keep the raw path */ }
  return path;
}

/** A file's media kind, by its extension. */
export function mediaKind(href: string): MediaKind {
  const name = referencePath(href).split(/[\\/]/).pop() ?? "";
  const dot = name.lastIndexOf(".");
  if (dot <= 0) return "none";
  const suffix = name.slice(dot + 1).toLowerCase();
  if (["png", "jpg", "jpeg", "webp", "bmp"].includes(suffix)) return "image";
  if (suffix === "gif") return "animation";
  if (["mp4", "webm", "mov", "mkv", "m4v", "avi"].includes(suffix)) return "video";
  return "none";
}

/** The file's name, for the tile's strip and the viewer's title. */
export const mediaName = (href: string) => referencePath(href).split(/[\\/]/).pop() || href;

function walkInlines(parts: Inline[], out: string[]) {
  for (const part of parts) {
    if (out.length >= 12) return;
    if (part.kind === "file") { if (mediaKind(part.href) !== "none" && !out.includes(part.href)) out.push(part.href); }
    if ("children" in part) walkInlines(part.children, out);
  }
}

/** The first twelve distinct media links. All other links remain ordinary links. */
export function mediaReferences(tree: MarkdownBlock[], out: string[] = []): string[] {
  for (const block of tree) {
    if (out.length >= 12) break;
    switch (block.kind) {
      case "p": case "text": case "heading": walkInlines(block.inline, out); break;
      case "quote": mediaReferences(block.blocks, out); break;
      case "list": for (const item of block.items) mediaReferences(item.blocks, out); break;
      case "table": for (const row of [block.header, ...block.rows]) for (const cell of row) walkInlines(cell, out); break;
      default: break;
    }
  }
  return out;
}

const READ = /<path>([^<\r\n]+)<\/path>\s*<type>image<\/type>/g;
// An absolute path on its own: never the tail of a URL (`https://host/a.png`,
// `//host/a.png`) or of a relative link (`../_static/logo.png`), so the
// character before it is the start, a space, a quote or an opening bracket.
// A path with %, $ or braces is a template in code (`OUT+'/%s.png'`,
// `"$DIR/${name}.png"`), never a file a tool made.
const PATH = /(?<=^|[\s"'(<\[=])(?:[A-Za-z]:[\\/]|\/(?!\/))[^\s"'<>|*?()\]%${}]*\.(?:png|jpe?g|gif|webp)/gim;
// Do not treat paths from web fetches or search results as session files.
const WEB = /^(?:web[_-]?(?:fetch|search)|websearch|webfetch|fetch|web-search-.*)$/i;
// A path a shell or listing printed counts only on a line that says the
// command made or saved that picture, not in a plain listing.
const LISTERS = /^(?:bash|pwsh|powershell|shell|sh|cmd|grep|glob|ls|list|find|search|read|view)$/i;
const MADE = /\b(?:sav(?:e|ed|ing)|wr(?:ote|ite|itten)|creat(?:e|ed|ing)|export(?:ed)?|render(?:ed)?|captur(?:e|ed)|screenshot|generat(?:e|ed))\b/i;

/** One finished tool's result, with the tool's name when it is known. */
export type ToolResult = string | { tool?: string; detail: string };

/** The pictures a tool group worked with, from its finished
 * tools' results (a DeepSeek read, a written file, an absolute path to a
 * picture that a tool made). Never a video, never from a web tool; at most
 * four. These are guesses: a missing one is not shown (`MediaStrip` `quiet`). */
export function toolMedia(results: readonly ToolResult[]): string[] {
  const media: string[] = [];
  const add = (href: string) => {
    const value = href.trim();
    const kind = mediaKind(value);
    if (media.length < 4 && value && kind !== "none" && kind !== "video" && !media.includes(value)) media.push(value);
  };
  let remaining = 128 * 1024;
  for (const result of results) {
    if (media.length >= 4 || !remaining) break;
    const { tool = "", detail: output } = typeof result === "string" ? { detail: result } : result;
    if (WEB.test(tool)) continue;
    const detail = output.slice(0, remaining);
    remaining -= detail.length;
    for (const match of detail.matchAll(READ)) add(match[1]);
    const lister = LISTERS.test(tool);
    for (const line of detail.split(/\r?\n/)) {
      if (lister && !MADE.test(line)) continue;
      for (const match of line.matchAll(PATH)) add(match[0]);
    }
  }
  return media;
}

/** What the native side answered (session_files/media.rs MediaAnswer). */
export interface MediaAnswer {
  request: number;
  state: "ready" | "loading" | "click" | "error";
  code: string;
  detail: string;
  token: string;
  kind: MediaKind;
  size: number;
  name: string;
}

export function mediaFailure(kind?: MediaKind) {
  return kind === "video" ? tr("Video preview unavailable.") : tr("This picture cannot be shown.");
}

/** The note for a tile without a preview. */
export function mediaNote(answer: Pick<MediaAnswer, "state"> & Partial<Pick<MediaAnswer, "code" | "detail" | "kind">> | undefined, machine: string): string {
  if (!answer || answer.state === "loading") return tr("Loading…");
  if (answer.state === "click") return tr("From %1", machine);
  if (answer.state === "ready") return "";
  switch (answer.code) {
    case "unknown_folder": return tr("The session folder is unknown");
    case "missing": return tr("Not found on this computer");
    case "too_large": return tr("Too large for a preview");
    case "offline": return tr("%1 is offline", machine);
    case "invalid": return tr("The file reference is invalid.");
    case "not_media": return mediaFailure(answer.kind);
    default: return answer.detail || mediaFailure(answer.kind);
  }
}

/** A media time such as "1:05". */
export function mediaClock(milliseconds: number): string {
  const seconds = Math.max(0, Math.floor(milliseconds / 1000));
  return `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`;
}
