import { createSignal, onCleanup, onMount, type Accessor, type JSX } from "solid-js";
import { validColor } from "../../color";
import { tr } from "../../i18n";
import { toast } from "../../store/notices";
import { Icon } from "../lib/icons";
import { Dropdown } from "../lib/Dropdown";
import { ColorPicker } from "./ColorPicker";

export function LabelColorDialog(props: {
  id: "pc" | "cd";
  title: string;
  hint: string;
  initial: string;
  vivid: boolean;
  automatic?: string;
  origin?: HTMLElement;
  preview(color: Accessor<string>, vivid: Accessor<boolean>): JSX.Element;
  save(color: string, vivid: boolean): Promise<boolean>;
  close(): void;
}) {
  let dialog!: HTMLDialogElement;
  const origin = props.origin ?? document.activeElement;
  const [hex, setHex] = createSignal(props.initial);
  const [vivid, setVivid] = createSignal(props.vivid);
  const [busy, setBusy] = createSignal(false);
  const valid = () => validColor(hex()) || (props.automatic !== undefined && !hex());
  const apply = async () => {
    if (busy() || !valid()) return;
    setBusy(true);
    try {
      if (await props.save(hex().toLowerCase(), vivid())) props.close();
    } catch (error) {
      toast(props.title, String(error), "warn", true);
    } finally { setBusy(false); }
  };
  const cancel = () => { if (!busy()) props.close(); };
  onMount(() => {
    dialog.showModal();
    queueMicrotask(() => dialog.querySelector<HTMLInputElement>(".color-controls input")?.focus());
  });
  onCleanup(() => {
    dialog.close();
    queueMicrotask(() => { if (origin instanceof HTMLElement && origin.isConnected) origin.focus(); });
  });
  return <dialog class="dlg label-color-dialog" classList={{ "project-color": props.id === "pc" }} ref={dialog}
    aria-labelledby="label-color-title" onCancel={e => { e.preventDefault(); cancel(); }}
    onClick={event => {
      if (event.target !== dialog) return;
      const rect = dialog.getBoundingClientRect();
      if (event.clientX < rect.left || event.clientX > rect.right || event.clientY < rect.top || event.clientY > rect.bottom) cancel();
    }}>
    <div class="dlg-head">
      <Icon name="palette" size={18} class="accent" />
      <h2 class="ell" id="label-color-title">{props.title}</h2><span class="grow" />
      <button class="icon-btn" aria-label={tr("Close")} disabled={busy()} onClick={cancel}><Icon name="x" size={16} /></button>
    </div>
    <div class="dlg-body">
      <div class="color-preview">
        {props.preview(() => valid() ? hex() : props.initial, vivid)}
        <Dropdown id={props.id + "-style"} aria-label={tr("Style")} class="field" disabled={busy()}
          value={vivid() ? "bright" : "soft"} onChange={value => setVivid(value === "bright")}
          options={[{ value: "soft", label: tr("Soft fill") }, { value: "bright", label: tr("Bright fill") }]} />
      </div>
      <ColorPicker id={props.id + "-hex"} value={hex()} change={setHex} automatic={props.automatic} busy={busy()} />
      <p class="muted">{props.hint}</p>
    </div>
    <div class="dlg-foot">
      <span class="spacer" />
      <button class="btn" disabled={busy()} onClick={cancel}>{tr("Cancel")}</button>
      <button class="btn primary" disabled={busy() || !valid()} onClick={() => void apply()}>{tr("Apply")}</button>
    </div>
  </dialog>;
}
