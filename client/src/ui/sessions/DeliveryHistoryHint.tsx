import { Show } from "solid-js";
import { tr } from "../../i18n";
import type { ComposerView } from "../../types";

export function hasDeliveryHistoryHint(view: ComposerView | undefined, text: string) {
  return !!(view?.uncertain && view.history_text_match && text === view.text);
}

export function DeliveryHistoryHint(props: { view: ComposerView | undefined; text: string; shown: boolean }) {
  return <Show when={props.shown && hasDeliveryHistoryHint(props.view, props.text)}>
    <p role="status">{tr("This text may already have been delivered")}</p>
  </Show>;
}
