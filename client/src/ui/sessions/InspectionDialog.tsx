import { createUniqueId, onCleanup, onMount, type JSX } from "solid-js";
import { Portal } from "solid-js/web";
import { tr } from "../../i18n";
import { Icon } from "../lib/icons";

/** Read-only top layer. Escape and focus belong to this window only. */
export function InspectionDialog(props: { title: string; close(): void; children: JSX.Element }) {
  const title = createUniqueId();
  const origin = document.activeElement;
  let dialog!: HTMLDialogElement;
  onMount(() => {
    dialog.showModal();
    dialog.querySelector("input")?.focus({ preventScroll: true });
  });
  onCleanup(() => {
    dialog.close();
    if (origin instanceof HTMLElement && origin.isConnected) origin.focus({ preventScroll: true });
  });
  return <Portal>
    <dialog ref={dialog} class="dlg removal-inspector" aria-labelledby={title}
      onCancel={e => { e.preventDefault(); e.stopPropagation(); props.close(); }}>
      <div class="dlg-head">
        <h2 id={title}>{props.title}</h2><span class="grow" />
        <button type="button" class="icon-btn" aria-label={tr("Close")} onClick={props.close}><Icon name="x" size={16} /></button>
      </div>
      {props.children}
    </dialog>
  </Portal>;
}
