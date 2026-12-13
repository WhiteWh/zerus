import { For } from "solid-js";
import { tr } from "../../i18n";
import { Icon } from "../lib/icons";
import { inkFor } from "../../color";

const SWATCHES = [
  "#ffcf33", "#ff9234", "#f85c63", "#e45dbf", "#a96bf5", "#6677ff",
  "#2b97ff", "#23c5dd", "#00aa7f", "#41c86b", "#a6cc38", "#8796aa",
  "#ffe598", "#ffbb82", "#fba2a3", "#f598d6", "#d0affc", "#abb0ff",
  "#92caff", "#80e3f2", "#84e5c4", "#95e6a1", "#d0ed86", "#ced5df",
];

/** The palette has one Tab stop even when the current color is custom or automatic. */
export function LabelPalette(props: { value: string; busy: boolean; change(color: string): void }) {
  const tabColor = () => SWATCHES.find((color) => color === props.value.toLowerCase()) ?? SWATCHES[0];
  const stepSwatch = (event: KeyboardEvent & { currentTarget: HTMLDivElement }) => {
    if (props.busy || event.altKey || event.ctrlKey || event.metaKey) return;
    const rows = [...event.currentTarget.querySelectorAll<HTMLButtonElement>("[role=radio]:not(:disabled)")];
    const at = rows.findIndex((row) => row === event.target);
    if (at < 0) return;
    const next = event.key === "ArrowDown" || event.key === "ArrowUp" ? (at + 12) % rows.length
      : event.key === "ArrowRight" ? (at + 1) % rows.length
      : event.key === "ArrowLeft" ? (at + rows.length - 1) % rows.length
      : event.key === "Home" ? 0 : event.key === "End" ? rows.length - 1 : undefined;
    if (next === undefined) return;
    event.preventDefault(); rows[next].click(); rows[next].focus();
  };
  return <div class="cd-swatches" role="radiogroup" aria-label={tr("Preset colors")} onKeyDown={stepSwatch}>
    <For each={SWATCHES}>{color => {
      const checked = () => props.value.toLowerCase() === color;
      return <button class="cd-swatch" role="radio" aria-checked={checked()}
        tabIndex={!props.busy && color === tabColor() ? 0 : -1} aria-label={color} title={color}
        style={{ background: color, color: inkFor(color) }} disabled={props.busy} onClick={() => props.change(color)}>
        {checked() && <Icon name="check" size={14} stroke={2.6} />}
      </button>;
    }}</For>
  </div>;
}
