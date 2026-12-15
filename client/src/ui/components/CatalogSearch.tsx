import { Show } from "solid-js";
import { Icon } from "../lib/icons";
import { TextInput } from "../lib/TextField";
import { tr } from "../../i18n";

/** Filter a catalog without automatically opening a result. */
export function CatalogSearch(props: { label: string; value: string; disabled?: boolean; onChange(value: string): void; openFirst(): void; focusFirst?(): void }) {
  let field!: HTMLInputElement;
  const clear = () => { props.onChange(""); queueMicrotask(() => field.focus()); };
  return <div class="catalog-search">
    <Icon name="search" size={16} />
    <TextInput class="field" ref={field} type="search" aria-label={props.label} placeholder={props.label}
      value={props.value} disabled={props.disabled} onInput={e => props.onChange(e.currentTarget.value)}
      onKeyDown={e => {
        if (e.isComposing || e.ctrlKey || e.metaKey || e.altKey) return;
        if (e.key === "Escape" && props.value) { e.preventDefault(); e.stopPropagation(); clear(); }
        if (e.key === "Enter" || e.key === "ArrowDown") {
          e.preventDefault();
          if (e.key === "ArrowDown" && props.focusFirst) props.focusFirst();
          else props.openFirst();
        }
      }} />
    <Show when={props.value}><button type="button" class="icon-btn small" disabled={props.disabled} aria-label={tr("Clear search")}
      title={tr("Clear search")} onClick={clear}><Icon name="x" size={14} /></button></Show>
  </div>;
}
