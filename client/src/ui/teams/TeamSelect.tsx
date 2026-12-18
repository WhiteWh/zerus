import { createMemo, createUniqueId, splitProps, type ComponentProps } from "solid-js";
import { tr } from "../../i18n";
import { Dropdown } from "../lib/Dropdown";
import "./team-select.css";

// WebKit forwards clicks inside a wrapping label to the trigger after the
// option closes. Keep the two siblings, including in dialogs and fieldsets.
export function TeamSelect(props: ComponentProps<typeof Dropdown> & { label: string; fieldClass?: string }) {
  const [field, dropdown] = splitProps(props, ["label", "fieldClass", "id"]);
  const uid = createUniqueId();
  const id = () => field.id ?? `team-choice-${uid}`;
  // Refreshes can remove a route or seat while the person reviews a draft.
  // Keep the actual pending ID visible without offering it as a new choice.
  const options = createMemo(() => {
    const current = String(props.value ?? "");
    const choices = props.options;
    if (!current || choices.some(o => String(o.value) === current)) return choices;
    return [...choices, { value: current, label: tr("%1 (unavailable)", current), disabled: true }];
  });
  return <div class={`team-select ${field.fieldClass ?? ""}`}>
    <label for={id()}>{field.label}</label>
    <Dropdown {...dropdown} options={options()} id={id()} aria-label={field.label} />
  </div>;
}
