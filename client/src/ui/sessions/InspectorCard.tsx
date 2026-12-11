import { Show, type JSX } from "solid-js";
import { inspectorClosed, toggleInspectorCard } from "../../store/inspector";
import { Icon } from "../lib/icons";
import { cardKey, cardOpen } from "./inspector-data";

export function InspectorCard(props: {
  id: string;
  title: JSX.Element;
  aside?: JSX.Element;
  class?: string;
  classList?: Record<string, boolean>;
  onContextMenu?: JSX.EventHandler<HTMLElement, MouseEvent>;
  /** WhiteWh fork: a card closed until the person opens it. */
  folded?: boolean;
  children: JSX.Element;
}) {
  const open = () => cardOpen(props.id, !props.folded, inspectorClosed());
  const bodyId = () => `icard-${props.id}`;
  return (
    <section class={`icard ${props.class ?? ""}`} classList={{ closed: !open(), ...props.classList }} onContextMenu={props.onContextMenu} data-section={props.id}>
      <header class="icard-head">
        <button class="icard-toggle" aria-expanded={open()} aria-controls={bodyId()} onClick={() => toggleInspectorCard(cardKey(props.id, !props.folded))}>
          <span class="icard-title">{props.title}</span>
          <Icon name="chevron-down" size={12} class="icard-chev" />
        </button>
        <Show when={props.aside}><span class="icard-aside">{props.aside}</span></Show>
      </header>
      <Show when={open()}><div class="icard-body" id={bodyId()}>{props.children}</div></Show>
    </section>
  );
}
