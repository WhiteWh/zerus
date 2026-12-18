import { Show, createSignal, onCleanup, type JSX } from "solid-js";
import { tr, trNoop } from "../../i18n";
import { DEFAULTS, flag, num, setSetting } from "../../store/settings";

export const pageWidths = {
  overview: { width: "client/overviewWidth", full: "client/overviewFullWidth", label: trNoop("Overview width") },
  analytics: { width: "client/analyticsWidth", full: "client/analyticsFullWidth", label: trNoop("Analytics width") },
  teams: { width: "client/teamsWidth", full: "client/teamsFullWidth", label: trNoop("Team list width") },
} as const;
export const columnSize = { min: 720, max: 2400 } as const;
export const defaultPageWidth = (page: keyof typeof pageWidths) => Number(DEFAULTS[pageWidths[page].width]);
const clamp = (width: number) => Math.round(Math.max(columnSize.min, Math.min(columnSize.max, width)));

// The scroller spans the pane. Only its centered column changes width, so
// opening a narrow layout never moves the scrollbar or changes the saved width.
export function CenteredPage(props: {
  page: keyof typeof pageWidths;
  scroller?: (element: HTMLDivElement) => void;
  children: JSX.Element;
}) {
  const keys = pageWidths[props.page];
  const [preview, setPreview] = createSignal<number>();
  const width = () => preview() ?? clamp(num(keys.width));
  const full = () => flag(keys.full);
  const store = (value: number) => {
    const next = clamp(value);
    if (next !== clamp(num(keys.width))) void setSetting(keys.width, next);
    setPreview(undefined);
  };
  let scroller!: HTMLDivElement;
  let column!: HTMLDivElement;

  function Edge(p: { right?: boolean }) {
    const [dragging, setDragging] = createSignal(false);
    let origin = 0, start = 0, widest = 0;
    const cancel = () => {
      if (!dragging()) return;
      setDragging(false);
      setPreview(undefined);
    };
    onCleanup(cancel);
    return (
      <div class="col-edge page-edge" classList={{ right: p.right, dragging: dragging() }}
        role="separator" aria-orientation="vertical" tabindex="0" aria-label={tr(keys.label)}
        aria-valuemin={columnSize.min} aria-valuemax={columnSize.max} aria-valuenow={width()}
        onPointerDown={(e) => {
          if (e.button !== 0 || !e.isPrimary) return;
          e.preventDefault();
          e.currentTarget.setPointerCapture(e.pointerId);
          origin = e.clientX;
          start = column.getBoundingClientRect().width;
          widest = scroller.clientWidth - 2 * e.currentTarget.offsetWidth;
          setDragging(true);
        }}
        onPointerMove={(e) => {
          if (!dragging() || !e.isPrimary) return;
          const distance = (e.clientX - origin) * (p.right ? 1 : -1);
          setPreview(clamp(Math.min(widest, start + 2 * distance)));
        }}
        onPointerUp={(e) => {
          if (!dragging() || !e.isPrimary) return;
          setDragging(false);
          const moved = preview();
          if (moved !== undefined) store(moved);
        }}
        onPointerCancel={cancel}
        onLostPointerCapture={cancel}
        onDblClick={() => store(defaultPageWidth(props.page))}
        onKeyDown={(e) => {
          if (e.key === "ArrowLeft" || e.key === "ArrowRight") {
            e.preventDefault();
            store(width() + ((e.key === "ArrowRight") === !!p.right ? 40 : -40));
          } else if (e.key === "Home") {
            e.preventDefault();
            store(defaultPageWidth(props.page));
          }
        }} />
    );
  }

  return (
    <div class="su-page centered-page" classList={{ "ov-page": props.page === "overview", "tu-page": props.page === "analytics" }}
      ref={(el) => { scroller = el; props.scroller?.(el); }}>
      <div ref={column} class="page-column" classList={{ full: full(), "ov-content": props.page === "overview" }}
        style={{ "--page-width": `${width()}px` }}>
        <Show when={!full()}><Edge /><Edge right /></Show>
        {props.children}
      </div>
    </div>
  );
}
