import { createSignal, onCleanup } from "solid-js";
import { sessionsWidth, setSessionsWidth, commitSessionsWidth } from "../../store/ui";
import { tr } from "../../i18n";

/** All docked lists use the same local width preference. */
export function ResizeHandle(props: { catalog?: boolean }) {
  const [drag, setDrag] = createSignal<{ id: number; x: number; width: number; direction: number; maximum: number }>();
  const down = (e: PointerEvent) => {
    if (drag() || !e.isPrimary || e.button !== 0) return;
    const el = e.currentTarget as HTMLElement;
    el.setPointerCapture(e.pointerId);
    setDrag({
      id: e.pointerId, x: e.clientX,
      width: el.parentElement?.offsetWidth ?? sessionsWidth(),
      direction: !props.catalog && el.closest(".layout-right") ? -1 : 1,
      maximum: props.catalog ? (el.closest(".catalog-layout")?.clientWidth ?? innerWidth) - 320 : innerWidth - 56 - 520,
    });
  };
  const move = (e: PointerEvent) => {
    const start = drag();
    if (!start || e.pointerId !== start.id) return;
    const width = start.width + (e.clientX - start.x) * start.direction;
    setSessionsWidth(Math.round(Math.max(270, Math.min(2400, start.maximum, width))));
  };
  const finish = (event?: PointerEvent) => {
    const start = drag();
    if (!start || (event && event.pointerId !== start.id)) return;
    setDrag(undefined);
    commitSessionsWidth();
  };
  onCleanup(() => finish());
  return <div class="sp-resize" classList={{ dragging: !!drag() }} tabindex="-1" role="separator" aria-orientation="vertical"
    aria-label={props.catalog ? tr("Sidebar width") : tr("Session list width")}
    onPointerDown={down} onPointerMove={move} onPointerUp={finish} onPointerCancel={finish} onLostPointerCapture={finish}><i /></div>;
}
