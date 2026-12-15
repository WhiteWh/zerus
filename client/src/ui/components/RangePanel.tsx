import { For, Show, createSignal, onMount, onCleanup, type JSX } from "solid-js";
import { Portal } from "solid-js/web";
import { panelPlace, tabTarget } from "../sessions/archive-dates";
import { tr } from "../../i18n";

/** Shared popup shell for archive and usage. Opening by pointer leaves text
 * inputs alone. Keyboard users Tab from the trigger into the panel. */
export function AnchoredPanel(props: {
  anchor: HTMLButtonElement;
  title: string;
  close: () => void;
  children: JSX.Element;
  class?: string;
  /** A native modal needs its popup in the same top layer. */
  mount?: HTMLElement;
}) {
  let panel!: HTMLDivElement;
  const [place, setPlace] = createSignal(
    panelPlace(props.anchor.getBoundingClientRect(), 0, { width: innerWidth, height: innerHeight }),
  );
  onMount(() => {
    const position = () =>
      setPlace(
        panelPlace(props.anchor.getBoundingClientRect(), panel.offsetHeight, {
          width: innerWidth,
          height: innerHeight,
        }),
      );
    const outside = (e: PointerEvent) => {
      if (panel.contains(e.target as Node) || props.anchor.contains(e.target as Node)) return;
      e.preventDefault();
      props.close();
    };
    const keys = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        props.close();
        return;
      }
      if (e.key !== "Tab") return;
      const controls = [...panel.querySelectorAll<HTMLElement>("input:enabled, button:enabled, select:enabled")];
      const next = tabTarget(controls.length, controls.indexOf(document.activeElement as HTMLElement), e.shiftKey);
      e.preventDefault();
      if (next !== undefined) controls[next].focus();
    };
    position();
    const observer = new ResizeObserver(position);
    observer.observe(panel);
    addEventListener("resize", position);
    addEventListener("scroll", position, true);
    addEventListener("pointerdown", outside, true);
    addEventListener("keydown", keys, true);
    onCleanup(() => {
      observer.disconnect();
      removeEventListener("resize", position);
      removeEventListener("scroll", position, true);
      removeEventListener("pointerdown", outside, true);
      removeEventListener("keydown", keys, true);
    });
  });
  return (
    <Portal mount={props.mount}>
      <div
        ref={panel}
        class={`archive-pop ${props.class ?? ""}`}
        role="dialog"
        aria-label={props.title}
        data-shortcut-context="none"
        style={{ left: `${place().left}px`, top: `${place().top}px`, width: `${place().width}px` }}
        onPointerDown={(e) => e.stopPropagation()}
      >
        {props.children}
      </div>
    </Portal>
  );
}

export function RangePanel(props: {
  anchor: HTMLButtonElement;
  title: string;
  id: string;
  min: string;
  max: string;
  from: string;
  until: string;
  fromLabel: string;
  untilLabel: string;
  edit: (field: "from" | "until", value: string) => void;
  presets: readonly string[];
  active: number;
  stage: (i: number) => void;
  valid: boolean;
  hint?: string;
  invalid?: boolean;
  apply: () => void;
  close: () => void;
  children?: JSX.Element;
}) {
  return (
    <AnchoredPanel anchor={props.anchor} title={props.title} close={props.close}>
      <div class="archive-pop-title">{props.title}</div>
      <div class="archive-pop-body">
        <div class="archive-pop-custom">
          <label class="archive-pop-label" for={props.id + "-from"}>
            {tr("From")}
          </label>
          <input
            id={props.id + "-from"}
            class="field"
            type="date"
            min={props.min}
            max={props.max}
            aria-label={props.fromLabel}
            value={props.from}
            onInput={(e) => props.edit("from", e.currentTarget.value)}
          />
          <label class="archive-pop-label" for={props.id + "-until"}>
            {tr("Through")}
          </label>
          <input
            id={props.id + "-until"}
            class="field"
            type="date"
            min={props.min}
            max={props.max}
            aria-label={props.untilLabel}
            value={props.until}
            onInput={(e) => props.edit("until", e.currentTarget.value)}
          />
          {props.children}
          <Show when={props.hint}>
            <div class="hint archive-pop-hint" classList={{ invalid: props.invalid }}>
              {props.hint}
            </div>
          </Show>
          <div class="archive-pop-actions">
            <button type="button" class="btn primary" disabled={!props.valid} onClick={props.apply}>
              {tr("Apply range")}
            </button>
            <button type="button" class="btn" onClick={props.close}>
              {tr("Cancel")}
            </button>
          </div>
        </div>
        <div class="archive-pop-quick">
          <div class="archive-pop-label">{tr("Quick ranges")}</div>
          <For each={props.presets}>
            {(caption, i) => (
              <button
                type="button"
                class="archive-preset"
                aria-pressed={props.active === i()}
                onClick={() => props.stage(i())}
              >
                {caption}
              </button>
            )}
          </For>
        </div>
      </div>
    </AnchoredPanel>
  );
}
