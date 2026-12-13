import { createSignal, createUniqueId, onCleanup, onMount, Show } from "solid-js";
import { Portal } from "solid-js/web";
import { tr } from "../../i18n";
import { Icon } from "../lib/icons";

/** The policy is the same in New task and Task View. Each owns its write. */
export function TaskReviewChoice(props: { checked: boolean; disabled: boolean; onChange: (review: boolean) => void }) {
  const [shown, show] = createSignal(false);
  const id = createUniqueId();
  let info!: HTMLButtonElement;
  const hint = () => tr("On completion, the task moves to In review until you approve it. With this off, a successful report closes it automatically.");
  const Tooltip = () => {
    let panel!: HTMLDivElement;
    onMount(() => {
      const place = () => {
        const box = info.getBoundingClientRect();
        const left = box.left + (box.width - panel.offsetWidth) / 2;
        panel.style.left = `${Math.max(8, Math.min(left, innerWidth - panel.offsetWidth - 8))}px`;
        const above = box.top - panel.offsetHeight - 6;
        panel.style.top = `${above >= 8 ? above : Math.max(8, Math.min(box.bottom + 6, innerHeight - panel.offsetHeight - 8))}px`;
      };
      place();
      const hide = () => show(false);
      window.addEventListener("resize", place);
      window.addEventListener("scroll", hide, true);
      onCleanup(() => {
        window.removeEventListener("resize", place);
        window.removeEventListener("scroll", hide, true);
      });
    });
    return <div ref={panel} id={id} role="tooltip" class="tk-review-hint">{hint()}</div>;
  };
  return <div class="tk-manual">
    <label><input type="checkbox" checked={props.checked} disabled={props.disabled}
      onChange={event => {
        const checked = event.currentTarget.checked;
        event.currentTarget.checked = props.checked;
        props.onChange(checked);
      }} />
      {tr("Review before closing")}</label>
    <button ref={info} type="button" class="icon-btn tk-review-info" aria-label={tr("How task review works")}
      aria-describedby={shown() ? id : undefined} onMouseEnter={() => show(true)} onMouseLeave={() => show(false)}
      onFocus={() => show(true)} onBlur={() => show(false)} onClick={() => show(true)}
      onKeyDown={event => {
        if (event.key === "Escape" && shown()) { event.preventDefault(); event.stopPropagation(); show(false); }
      }}><Icon name="info" size={14} /></button>
    <Show when={shown()}><Portal><Tooltip /></Portal></Show>
  </div>;
}
