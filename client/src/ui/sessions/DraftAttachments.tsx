import { For, Show, createEffect, createMemo, createSignal, on, onCleanup, onMount } from "solid-js";
import { convertFileSrc } from "@tauri-apps/api/core";
import { Icon } from "../lib/icons";
import { DraftImage } from "./ImageFrame";
import { Portal } from "solid-js/web";
import type { JSX } from "solid-js";
import { inTauri } from "../../bridge";
import type { AttachmentView } from "../../types";
import { keptItem } from "./composer-ui";
import { tr } from "../../i18n";

// The composer's attachments (MessageComposer::rebuildAttachments, 1008-1044;
// removeAttachment, 1046-1065), after the mockup's AttachmentsChip: the chip
// opens a list; hovering a row, or reaching it with an arrow key, shows a
// larger preview beside the list; only the row's remove button (or Delete,
// Backspace) removes it, and focus stays in the list. Undo restores the last
// removal while Rust keeps it. A click, Enter or Space opens a row's file
// (MessageComposer.cpp:1104-1117), closing the list first.

const kib = (bytes: number) => tr("%1 KiB", Math.max(1, Math.ceil(bytes / 1024)));
/** The draft file's `zerus-file` URL (Task 3b); outside the app there is none. */
const src = (a: AttachmentView) => (a.path && inTauri() ? convertFileSrc(a.path, "zerus-file") : "");
const image = (a: AttachmentView) => a.mime.startsWith("image/");

/** Shared presentation only. Each editor owns its own files and mutation guards. */
export function DraftAttachments(props: {
  owner?: number;
  items: readonly AttachmentView[];
  maxFiles: number;
  canPick: boolean;
  locked: boolean;
  pickDisabled?: boolean;
  label: string;
  pickTitle: string;
  pick: () => void;
  openFile: (index: number) => void;
  mention?: (reference: string) => void;
  remove: (index: number) => void;
  removed?: string | null;
  undo?: () => void;
  portal?: boolean;
}) {
  const Layer = props.portal ? Portal : (p: { children: JSX.Element }) => p.children;
  const items = () => props.items;
  /** The rows' keys: a view's attachments are new objects every time, their references are not. */
  const references = createMemo(() => items().map((a) => a.reference), undefined, { equals: (a, b) => a.length === b.length && a.every((r, i) => r === b[i]) });
  const [open, setOpen] = createSignal(false);
  const hasFiles = () => items().length > 0 || open();
  const pickDisabled = () => props.locked || !!props.pickDisabled;
  const [preview, setPreview] = createSignal<number>();
  // The task form can be near the top of a scrollable inspector. Use the
  // roomier side there and keep the preview outside the scrolling rows.
  const [pos, setPos] = createSignal({ left: 8, below: false, offset: 8, height: 360, side: "right" });
  let chip!: HTMLButtonElement;
  let list: HTMLDivElement | undefined;
  // Focus alone never opens a preview: the pointer rests on a row, or an arrow key moved to it.
  let arrowed = false;
  /** The row to focus once Rust's view shows a removal. */
  let refocus: number | undefined;
  const place = () => {
    const r = chip.getBoundingClientRect();
    const left = Math.max(8, Math.min(r.left, innerWidth - 368));
    const below = r.top < 380 && innerHeight - r.bottom > r.top;
    const offset = Math.max(8, (below ? r.bottom : innerHeight - r.top) + 6);
    setPos({ left, below, offset, height: Math.max(80, innerHeight - offset - 8),
      side: innerWidth - (left + 360) >= 344 ? "right" : left >= 344 ? "left" : "above" });
  };
  createEffect(() => {
    if (!open()) return;
    addEventListener("resize", place);
    const scroll = (e: Event) => { if (!(e.target instanceof Node && list?.contains(e.target))) place(); };
    addEventListener("scroll", scroll, true);
    onCleanup(() => { removeEventListener("resize", place); removeEventListener("scroll", scroll, true); });
  });
  const close = (returnFocus = false) => { setOpen(false); setPreview(undefined); refocus = undefined; if (returnFocus) chip.focus({ preventScroll: true }); };
  // Another draft can reuse the very same reference for a different file.
  createEffect(on(createMemo(() => props.owner), () => close(), { defer: true }));
  const pick = () => {
    if (!props.canPick || pickDisabled()) return;
    close(true);
    props.pick();
  };
  const rows = () => [...(list?.querySelectorAll<HTMLElement>(".att-row") ?? [])];
  /** Qt closes the popover, then opens the file (MessageComposer::openAttachment). */
  const openFile = (index: number) => { close(); props.openFile(index); };
  const mention = (reference: string) => {
    if (!open() || props.locked || !props.canPick || !props.mention || !references().includes(reference)) return;
    close();
    props.mention(reference);
  };
  const remove = (index: number) => {
    if (props.locked) return;
    setPreview(undefined);
    refocus = index;
    props.remove(index);
  };
  // Stay in the list: the row that took this place, else the one before it, else Undo.
  createEffect(on(references, () => {
    if (refocus === undefined || !open() || (!items().length && !props.removed)) return;
    const index = refocus;
    refocus = undefined;
    queueMicrotask(() => { if (!open()) return; const r = rows(); (r[Math.min(index, r.length - 1)] ?? list?.querySelector<HTMLElement>(".att-undo"))?.focus(); });
  }, { defer: true }));
  // Without an Undo row, close the panel after the last removal.
  createEffect(() => {
    if (open() && !items().length && !props.removed) {
      const restore = refocus !== undefined || list?.contains(document.activeElement);
      close();
      if (restore) queueMicrotask(() => { if (chip.isConnected && document.activeElement === document.body) chip.focus({ preventScroll: true }); });
    }
  });
  const onKey = (e: KeyboardEvent) => {
    if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); close(true); return; }
    const r = rows(), i = r.findIndex(row => row.contains(document.activeElement));
    if ((e.key === "ArrowDown" || e.key === "ArrowUp") && r.length) {
      e.preventDefault();
      arrowed = true;
      r[(i + (e.key === "ArrowDown" ? 1 : -1) + r.length) % r.length]?.focus();
    }
  };
  const outside = (e: PointerEvent) => { if (open() && !list?.contains(e.target as Node) && !chip.contains(e.target as Node)) close(); };
  onMount(() => addEventListener("pointerdown", outside, true));
  onCleanup(() => removeEventListener("pointerdown", outside, true));
  const current = () => { const i = preview(); return i === undefined ? undefined : items()[i]; };
  return (
    <span class="att-anchor">
      <button ref={chip} type="button" class="tchip cmp-attachments" classList={{ on: open(), accent: items().length > 0 }}
        hidden={!props.canPick && !hasFiles()} disabled={!hasFiles() && pickDisabled()} aria-haspopup={hasFiles() ? "dialog" : undefined} aria-expanded={hasFiles() ? open() : undefined}
        aria-label={hasFiles() ? tr("%1 attached", items().length) : props.label}
        title={hasFiles() ? items().map((a) => `${a.reference} ${a.name}`).join("\n") : props.pickTitle}
        onClick={(e) => {
          if (!hasFiles()) { pick(); return; }
          setPreview(undefined);
          arrowed = false;
          place();
          setOpen(!open());
          if (open()) queueMicrotask(() => (e.detail === 0 ? rows()[0] ?? list : list)?.focus({ preventScroll: true }));
        }}>
        <Icon name="paperclip" size={14} /><Show when={items().length}>{count => <span class="tabular">{count()}</span>}</Show>
      </button>
      <Show when={open()}><Layer>
        <div class={`att-pop att-drafts pv-${pos().side}`} classList={{ "att-below": pos().below }} ref={list} tabindex="-1" role="dialog" aria-label={tr("Attachments")} data-shortcut-context="none" onKeyDown={onKey}
          style={{ left: `${pos().left}px`, "max-height": `${pos().height}px`,
            top: pos().below ? `${pos().offset}px` : undefined, bottom: pos().below ? undefined : `${pos().offset}px` }}>
          <div class="att-head"><b>{tr("Attachments")}</b><span class="dim">{tr("%1 of %2, up to 10 MiB each", items().length, props.maxFiles)}</span>
            <Show when={props.canPick}><button type="button" class="btn small ghost" disabled={pickDisabled()} onClick={pick}>{tr("Attach files")}</button></Show>
          </div>
          {/* Rows are keyed by their reference, so a new view (a minute tick) keeps them and their focus. */}
          <div class="att-rows"><For each={references()}>{(reference, i) => {
            const a = keptItem(items, reference);
            return (
              <div class="att-row" tabindex="0" aria-label={a().name} title={tr("Open %1", a().name)}
                onMouseEnter={() => setPreview(i())} onMouseLeave={() => setPreview(undefined)} onFocus={() => { if (arrowed) setPreview(i()); }}
                onClick={(e) => { if (e.button === 0) openFile(i()); }}
                onKeyDown={(e) => {
                  if (e.target !== e.currentTarget) return;
                  if (e.key === "@" && props.mention) { e.preventDefault(); mention(reference); }
                  if (e.key === "Delete" || e.key === "Backspace") { e.preventDefault(); remove(i()); }
                  if (e.key === "Enter" || e.key === " ") { e.preventDefault(); openFile(i()); }
                }}>
                <Show when={image(a())} fallback={<span class="att-thumb file"><Icon name="file-text" size={16} /></span>}>
                  <DraftImage url={src(a())} />
                </Show>
                <span class="att-text"><span class="ell"><span class="att-ref">{reference}</span> {a().name}</span><span class="dim tabular">{kib(a().bytes)}</span></span>
                <Show when={props.canPick && props.mention && reference}>
                  <button type="button" class="icon-btn small att-mention" disabled={props.locked}
                    aria-label={tr("Mention %1 in message", reference)} title={tr("Mention %1 in message", reference)}
                    onClick={(e) => { e.stopPropagation(); mention(reference); }}>@</button>
                </Show>
                <button type="button" class="icon-btn small att-remove" aria-label={tr("Remove attachment %1", a().name)} title={tr("Remove")} disabled={props.locked}
                  onClick={(e) => { e.stopPropagation(); remove(i()); }}><Icon name="x" size={13} /></button>
              </div>
            );
          }}</For></div>
          <Show when={props.removed}>{(name) => (
            <div class="att-removed"><span class="ell">{tr("Removed %1", name())}</span><span class="grow" />
              <button type="button" class="btn small ghost att-undo" disabled={props.locked} onClick={() => { refocus = 0; props.undo?.(); }}>{tr("Undo")}</button></div>
          )}</Show>
          <Show when={!items().length && !props.removed}><div class="dim att-empty">{tr("No attachments.")}</div></Show>
          <Show when={current()}>{(a) => (
            <div class="att-preview" aria-hidden="true">
              <Show when={image(a())} fallback={<pre class="mono">{a().excerpt ?? ""}</pre>}><DraftImage url={src(a())} /></Show>
              <div class="att-preview-cap"><span class="ell">{a().name}</span><span class="dim tabular">{kib(a().bytes)}</span></div>
            </div>
          )}</Show>
        </div>
      </Layer></Show>
    </span>
  );
}
