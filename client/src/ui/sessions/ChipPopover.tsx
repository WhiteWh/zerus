import { createEffect, createSignal, onCleanup, onMount, Show, type JSX } from "solid-js";

/** The fixed popover above a composer chip (ChipPopover). */
export function ChipPopover(props: {
  open: boolean;
  anchor: HTMLElement;
  label: string;
  width?: number;
  class?: string;
  keyboard?: boolean;
  fitComposer?: boolean;
  onClose: (returnFocus: boolean) => void;
  children: JSX.Element;
}) {
  const [pos, setPos] = createSignal({ left: 8, bottom: 8, width: 360, height: 0 });
  let pop: HTMLDivElement | undefined;
  const close = (returnFocus: boolean) => props.onClose(returnFocus);
  const outside = (event: PointerEvent) => {
    if (props.open && !pop?.contains(event.target as Node) && !props.anchor.contains(event.target as Node)) close(false);
  };
  onMount(() => addEventListener("pointerdown", outside, true));
  onCleanup(() => removeEventListener("pointerdown", outside, true));
  createEffect(() => {
    if (!props.open) return;
    const place = () => {
      const rect = props.anchor.getBoundingClientRect();
      const pane = props.fitComposer ? props.anchor.closest(".session-composer") : null;
      const bounds = pane?.getBoundingClientRect();
      const width = Math.min(props.width ?? 360, bounds?.width || innerWidth, innerWidth - 16);
      const left = bounds ? Math.min(rect.left, bounds.right - width)
        : rect.left + rect.width / 2 >= innerWidth / 2 ? rect.right - width : rect.left;
      const bottom = Math.max(8, innerHeight - rect.top + 6);
      setPos({ left: Math.max(8, Math.min(left, innerWidth - width - 8)), bottom, width, height: innerHeight - bottom - 8 });
    };
    place();
    if (props.fitComposer) {
      const observer = new ResizeObserver(place);
      observer.observe(props.anchor.closest(".session-composer") ?? props.anchor);
      addEventListener("resize", place);
      onCleanup(() => { observer.disconnect(); removeEventListener("resize", place); });
    }
    if (props.keyboard) queueMicrotask(() => (pop?.querySelector<HTMLElement>("button:not(:disabled)") ?? pop)?.focus({ preventScroll: true }));
  });
  return (
    <Show when={props.open}>
      <div ref={pop} class={`att-pop ${props.class ?? ""}`} role="dialog" aria-label={props.label} tabindex="-1" data-shortcut-context="none"
        style={{ left: `${pos().left}px`, bottom: `${pos().bottom}px`, width: `${pos().width}px`,
          "max-height": props.fitComposer ? `min(60vh, ${Math.max(96, pos().height)}px)` : undefined }}
        onKeyDown={(event) => { if (event.key === "Escape") { event.preventDefault(); event.stopPropagation(); close(true); } }}>
        {props.children}
      </div>
    </Show>
  );
}
