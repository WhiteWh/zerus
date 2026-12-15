import { onCleanup, onMount, type JSX } from "solid-js";
import { tr } from "../../i18n";
import { Icon } from "../lib/icons";

export function OverviewDialog(p: { title: string; icon?: JSX.Element; close(): void; wide?: boolean; children: JSX.Element }) {
  const origin = document.activeElement;
  let dialog!: HTMLDialogElement;
  onMount(() => {
    dialog.showModal();
    dialog.querySelector<HTMLElement>("input[type=search], .dlg-head button")?.focus();
  });
  onCleanup(() => {
    dialog.close();
    if (origin instanceof HTMLElement && origin.isConnected) origin.focus({ preventScroll: true });
  });
  return <dialog ref={dialog} class="dlg ov-dialog" classList={{ "ov-wide": p.wide }}
    aria-label={p.title} onCancel={e => { e.preventDefault(); p.close(); }}
    onClick={e => {
      if (e.target !== dialog) return;
      const r = dialog.getBoundingClientRect();
      if (e.clientX < r.left || e.clientX > r.right || e.clientY < r.top || e.clientY > r.bottom) p.close();
    }}>
    <div class="dlg-head">{p.icon}<h2 class="ell">{p.title}</h2><span class="grow" />
      <button class="icon-btn" aria-label={tr("Close")} onClick={p.close}><Icon name="x" size={16} /></button>
    </div>
    {p.children}
  </dialog>;
}
