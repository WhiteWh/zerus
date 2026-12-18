import { createSignal } from "solid-js";
import { createStore, produce } from "solid-js/store";
import { convertFileSrc } from "@tauri-apps/api/core";
import { inTauri, onSessionMedia, sessionMedia, sessionMediaExternal } from "../bridge";
import { mediaKind, mediaName, mediaNote, type MediaAnswer, type MediaKind } from "../ui/sessions/media";
import { tr } from "../i18n";

// The media an agent names and the media viewer. Each tile asks the native side once per session and reference;
// the answer grants a token the `zerus-file` scheme serves. Bounded: the oldest
// tiles' states go first, as a long session names many files.

/** Where a reference resolves: the session's computer, its folder (or the open subagent's) and its machine's name. */
export interface MediaScope { sessionKey: string; catalogKey?: string; previewMiB?: number; computer: string; cwd: string; machine: string }

export interface MediaTileState extends Partial<MediaAnswer> { state: MediaAnswer["state"] }

/** The viewer's file, titled "<name> — Zerus". */
export interface MediaViewerFile { url: string; token: string; kind: MediaKind; size: number; name: string; remote: boolean; machine: string }

const LIMIT = 128;
const MAX_AUTOMATIC = 4;
const waiting = new Map<string, { scope: MediaScope; href: string; viewers: number }>();
const [tiles, setTiles] = createStore<Record<string, MediaTileState>>({});
const order: string[] = [];
const pending = new Map<number, { key: string; open: boolean; scope: MediaScope; timeout: ReturnType<typeof setTimeout> }>();
let next = 1;
const [viewer, setViewer] = createSignal<MediaViewerFile>();
export { viewer as mediaViewer };
export const closeMediaViewer = () => setViewer(undefined);

/** What tells the owner a media file could not be opened; the Activity wires its toast. */
let notice: (text: string) => void = () => {};
export function onMediaNotice(show: (text: string) => void) { notice = show; }

const keyOf = (scope: MediaScope, href: string) => `${scope.sessionKey}\n${scope.previewMiB ?? ""}\n${scope.cwd}\n${href}`;
/** The URL the webview reads a granted file from. */
export const mediaUrl = (token: string) => inTauri() ? convertFileSrc(`media/${token}`, "zerus-file") : "";

export const mediaTile = (scope: MediaScope, href: string): MediaTileState | undefined => tiles[keyOf(scope, href)];

function remember(key: string, state: MediaTileState) {
  if (!(key in tiles)) {
    order.push(key);
    if (order.length > LIMIT) { const old = order.shift()!; setTiles(produce((all) => { delete all[old]; })); }
  }
  setTiles(produce((all) => { all[key] = state; }));
}

function apply(answer: MediaAnswer) {
  const asked = pending.get(answer.request);
  if (!asked || answer.state === "loading") return;
  clearTimeout(asked.timeout);
  pending.delete(answer.request);
  remember(asked.key, answer);
  if (asked.open) show(answer, asked.scope);
  drain();
}

function show(answer: MediaAnswer, scope: MediaScope) {
  if (answer.state === "ready" && answer.token) {
    setViewer({ url: mediaUrl(answer.token), token: answer.token, kind: answer.kind, size: answer.size, name: answer.name || "", remote: !!scope.computer, machine: scope.machine });
  } else if (answer.state === "error") notice(mediaNote(answer, scope.machine));
}

let listening: ReturnType<typeof onSessionMedia> | undefined;
function listen() {
  return listening ??= onSessionMedia(apply).catch((error) => { listening = undefined; throw error; });
}

async function ask(scope: MediaScope, href: string, open: boolean) {
  const request = next++;
  const key = keyOf(scope, href);
  const timeout = setTimeout(() => {
    pending.delete(request);
    remember(key, { state: scope.computer ? "click" : "error", kind: mediaKind(href) });
    drain();
  }, 145_000);
  pending.set(request, { key, open, scope, timeout });
  if (open && scope.computer) notice(tr("Loading %1 from %2…", mediaName(href), scope.machine));
  try {
    await listen();
    const keyOnMachine = scope.catalogKey ?? scope.sessionKey.slice(scope.computer.length + 1);
    const answer = await sessionMedia(request, scope.computer, href, keyOnMachine, open);
    // The event may have answered first; a late "loading" never hides its answer.
    if (answer.state === "loading") { if (pending.has(request)) remember(key, { ...answer }); return; }
    apply(answer);
  } catch (error) {
    if (!pending.delete(request)) return;
    clearTimeout(timeout);
    remember(key, { state: "error", code: "failed", detail: String(error), kind: mediaKind(href) });
    if (open) notice(String(error));
    drain();
  }
}

// Keep only visible tiles in the queue. A scroll past hundreds of references
// must not turn into hundreds of transfers long after the rows leave the screen.
function drain() {
  while (waiting.size && pending.size < MAX_AUTOMATIC) {
    const [key, { scope, href }] = waiting.entries().next().value!;
    waiting.delete(key);
    void ask(scope, href, false);
  }
}

export function previewMedia(scope: MediaScope, href: string) {
  const key = keyOf(scope, href);
  const queued = waiting.get(key);
  if (queued) queued.viewers++;
  else {
    if (tiles[key] || waiting.size >= LIMIT) return;
    remember(key, { state: "loading", kind: mediaKind(href) });
    waiting.set(key, { scope, href, viewers: 1 });
    drain();
  }
  return () => {
    const current = waiting.get(key);
    if (!current || --current.viewers) return;
    waiting.delete(key);
    const at = order.indexOf(key);
    if (at >= 0) order.splice(at, 1);
    setTiles(produce((all) => { delete all[key]; }));
  };
}

export function openMedia(scope: MediaScope, href: string) {
  const known = tiles[keyOf(scope, href)];
  if (known?.state === "ready" && known.token && known.kind) {
    show(known as MediaAnswer, scope);
    return;
  }
  if (known?.state === "loading") return;
  remember(keyOf(scope, href), { state: "loading", kind: mediaKind(href) });
  void ask(scope, href, true);
}

/** "Open in default app", for the viewer's file. */
export function openMediaExternally(file: MediaViewerFile) {
  void sessionMediaExternal(file.token).catch((error) => notice(String(error)));
}
