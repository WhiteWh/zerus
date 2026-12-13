import { Show, createRenderEffect, createSignal, on } from "solid-js";
import { toHex, toHSV, validColor, type HSV } from "../../color";
import { tr } from "../../i18n";
import { TextInput } from "../lib/TextField";
import { LabelPalette } from "./LabelPalette";
import "../styles/color-picker.css";

export function paletteHex(slot: number) {
  const color = getComputedStyle(document.documentElement).getPropertyValue("--z-entity-palette-" + slot).trim();
  return validColor(color) ? color : "#2b97ff";
}

const unit = (value: number) => Math.min(1, Math.max(0, value));

/** One staged RGB value. An empty value selects the caller's automatic color when available. */
export function ColorPicker(props: {
  id: string;
  value: string;
  automatic?: string;
  change(hex: string): void;
  busy: boolean;
}) {
  const [hsv, setHsv] = createSignal<HSV>({ h: 0, s: 0, v: 1 });
  const isAuto = () => props.automatic !== undefined && !props.value;
  const valid = () => isAuto() || validColor(props.value);
  const color = () => isAuto() ? props.automatic! : props.value;

  // Synchronize pasted colors and resets. A drag keeps its full precision,
  // even when a black or gray sample cannot encode the current hue.
  createRenderEffect(on(color, next => {
    if (validColor(next) && toHex(hsv()) !== next.toLowerCase()) setHsv(toHSV(next, hsv().h));
  }));
  function adjust(patch: Partial<HSV>) {
    if (props.busy) return;
    const next = { ...hsv(), ...patch };
    setHsv(next);
    props.change(toHex(next));
  }

  let drag: number | undefined;
  type PadEvent = PointerEvent & { currentTarget: HTMLDivElement };
  function sample(event: PadEvent) {
    if (event.pointerId !== drag || props.busy) return;
    const rect = event.currentTarget.getBoundingClientRect();
    if (!rect.width || !rect.height) return;
    adjust({ s: unit((event.clientX - rect.left) / rect.width), v: unit(1 - (event.clientY - rect.top) / rect.height) });
  }
  function start(event: PadEvent) {
    if (!event.isPrimary || event.button !== 0 || props.busy) return;
    event.preventDefault();
    event.currentTarget.focus({ preventScroll: true });
    event.currentTarget.setPointerCapture(event.pointerId);
    drag = event.pointerId;
    sample(event);
  }
  const stop = (event: PointerEvent) => { if (drag === event.pointerId) drag = undefined; };
  function step(event: KeyboardEvent) {
    if (props.busy || event.altKey || event.ctrlKey || event.metaKey) return;
    const n = event.shiftKey ? 0.1 : 0.01;
    switch (event.key) {
      case "ArrowUp": adjust({ v: unit(hsv().v + n) }); break;
      case "ArrowDown": adjust({ v: unit(hsv().v - n) }); break;
      case "ArrowLeft": adjust({ s: unit(hsv().s - n) }); break;
      case "ArrowRight": adjust({ s: unit(hsv().s + n) }); break;
      case "Home": adjust({ s: 0 }); break;
      case "End": adjust({ s: 1 }); break;
      default: return;
    }
    event.preventDefault();
  }
  const saturation = () => Math.round(100 * hsv().s);
  const brightness = () => Math.round(100 * hsv().v);

  return <div class="color-picker" role="group" aria-label={tr("Color picker")}>
    <div class="color-plane" role="slider" aria-label={tr("Saturation and brightness")}
      title={tr("Left and right adjust saturation. Up and down adjust brightness.")}
      aria-valuenow={saturation()} aria-valuemin={0} aria-valuemax={100}
      aria-valuetext={tr("Saturation %1%, brightness %2%", saturation(), brightness())}
      tabindex={props.busy ? -1 : 0} aria-disabled={props.busy}
      style={{ "--picker-hue": hsv().h }}
      onPointerDown={start} onPointerMove={sample} onPointerUp={stop} onPointerCancel={stop}
      onLostPointerCapture={stop} onKeyDown={step}>
      <span class="color-cursor" style={{ left: hsv().s * 100 + "%", top: (1 - hsv().v) * 100 + "%", background: toHex(hsv()) }} />
    </div>
    <input class="color-hue" type="range" min={0} max={360} step={1} value={Math.round(hsv().h)}
      style={{ "--picker-hue": hsv().h }} aria-label={tr("Hue")} disabled={props.busy}
      onInput={e => adjust({ h: e.currentTarget.valueAsNumber })} />
    <LabelPalette value={props.value} busy={props.busy} change={props.change} />
    <div class="color-controls">
      <span class="color-sample" style={{ background: toHex(hsv()) }} />
      <label for={props.id}>{tr("Hex")}</label>
      <TextInput id={props.id} class="field mono" maxLength={7} autocomplete="off" spellcheck={false}
        value={props.value} placeholder={isAuto() ? props.automatic : "#RRGGBB"} disabled={props.busy}
        aria-invalid={!valid()} aria-describedby={valid() ? undefined : props.id + "-error"}
        onInput={e => {
          const value = e.currentTarget.value;
          props.change(/^[\da-f]{6}$/iu.test(value) ? "#" + value : value);
        }} />
      <span class="grow" />
      <Show when={props.automatic !== undefined}>
        <button type="button" class="btn small" disabled={props.busy} aria-pressed={isAuto()}
          onClick={() => props.change("")}>{tr("Automatic")}</button>
      </Show>
    </div>
    <Show when={!valid()}><p id={props.id + "-error"} role="alert" class="danger">{tr("Enter a color in #RRGGBB format.")}</p></Show>
  </div>;
}
