import { For, createSignal, onMount, onCleanup, type JSX } from "solid-js";
import { Portal } from "solid-js/web";
import { RangeCalendar } from "./RangeCalendar";
import { TextInput } from "../lib/TextField";
import { dayInRange, localDay, panelPlace, tabTarget } from "../sessions/archive-dates";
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
      const controls = [...panel.querySelectorAll<HTMLElement>("input, button, select")]
        .filter((el) => !el.hasAttribute("disabled") && el.tabIndex >= 0);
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
  const available = (day: string) => dayInRange(day) && day >= props.min && day <= props.max;
  const initialDay = () => [props.from, props.until, localDay(new Date())].find(available) ?? props.max;
  const [cursor, setCursor] = createSignal(initialDay());
  const [field, setField] = createSignal<"from" | "until">();
  const invalidDate = () => [props.from, props.until].some((day) => day && !available(day));
  // WebKit does not always focus a button when clicked. Start on the
  // opener so an earlier text editor cannot keep receiving keystrokes.
  onMount(() => props.anchor.focus({ preventScroll: true }));
  function activate(key: "from" | "until", day: string) {
    setField(key);
    if (available(day)) setCursor(day);
  }
  return (
    <AnchoredPanel anchor={props.anchor} title={props.title} close={props.close} class="range-panel">
      <div class="archive-pop-title">{props.title}</div>
      <div class="archive-pop-body">
        <div class="archive-pop-custom">
          <div class="range-fields">
            <For each={["from", "until"] as const}>
              {(key) => (
                <label class="archive-pop-label" classList={{ active: field() === key }} for={props.id + "-" + key}>
                  {key === "from" ? tr("From") : tr("Through")}
                  <TextInput
                    id={props.id + "-" + key}
                    class="field"
                    type="text"
                    autocomplete="off"
                    spellcheck={false}
                    placeholder={tr("YYYY-MM-DD")}
                    aria-label={key === "from" ? props.fromLabel : props.untilLabel}
                    aria-invalid={!!props[key] && !available(props[key])}
                    value={props[key]}
                    onFocus={() => activate(key, props[key])}
                    onKeyDown={(e) => {
                      if (e.key !== "ArrowDown" || e.isComposing) return;
                      e.preventDefault();
                      e.currentTarget.closest(".range-panel")?.querySelector<HTMLButtonElement>('.range-days [tabindex="0"]')?.focus();
                    }}
                    onInput={(e) => {
                      const value = e.currentTarget.value;
                      activate(key, value);
                      props.edit(key, value);
                    }}
                  />
                </label>
              )}
            </For>
          </div>
          <RangeCalendar
            cursor={available(cursor()) ? cursor() : initialDay()}
            min={props.min} max={props.max}
            from={available(props.from) ? props.from : ""}
            until={available(props.until) ? props.until : ""}
            label={field() === "until" ? props.untilLabel : props.fromLabel}
            move={setCursor}
            pick={(day) => {
              const key = field() ?? "from";
              props.edit(key, day);
              setField(key === "from" ? "until" : undefined);
            }}
          />
        </div>
        <div class="archive-pop-quick">
          <div class="archive-pop-label">{tr("Quick ranges")}</div>
          <For each={props.presets}>
            {(caption, i) => (
              <button
                type="button"
                class="archive-preset"
                aria-pressed={props.active === i()}
                onClick={(e) => {
                  e.currentTarget.focus({ preventScroll: true });
                  props.stage(i());
                  setField(undefined);
                  setCursor(initialDay());
                }}
              >
                {caption}
              </button>
            )}
          </For>
          {props.children}
        </div>
      </div>
      <div class="archive-pop-actions">
        <div class="hint archive-pop-hint" classList={{ invalid: props.invalid || invalidDate() }} role="status">
          {invalidDate() ? tr("Enter a valid date (YYYY-MM-DD).")
            : props.until && props.from > props.until ? tr("End date must be on or after the start date.")
            : props.hint}
        </div>
        <button type="button" class="btn primary" disabled={!props.valid || invalidDate()} onClick={props.apply}>
          {tr("Apply range")}
        </button>
        <button type="button" class="btn" onClick={props.close}>
          {tr("Cancel")}
        </button>
      </div>
    </AnchoredPanel>
  );
}
