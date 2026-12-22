import { TextInput } from "../lib/TextField";
import { createEffect, createMemo, createSignal, For, onCleanup, Show } from "solid-js";
import { closeShortcutHelp, customizeShortcutHelp, shortcutHelpOrigin } from "../../store/goTo";
import { filterShortcutRows, shortcutHelpRows } from "./shortcutHelp";
import { Icon } from "../lib/icons";
import { terminalRule } from "../../store/shortcuts";
import { tr } from "../../i18n";

export function ShortcutHelpDialog() {
  let dialog: HTMLDialogElement | undefined;
  let filter: HTMLInputElement | undefined;
  const [needle, setNeedle] = createSignal("");
  const rows = createMemo(() => filterShortcutRows(shortcutHelpRows(), needle()));
  const groups = createMemo(() => [...new Set(rows().map((row) => row.group))]);
  createEffect(() => {
    if (!shortcutHelpOrigin() || !dialog || dialog.open) return;
    setNeedle("");
    const panel = dialog;
    panel.show();
    queueMicrotask(() => { if (panel.isConnected && panel.open) filter?.focus(); });
    // A non-modal dialog gets no native Escape handling. Focus can also
    // land on the dialog itself after clicking the list in WebKit.
    const escape = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || event.isComposing || event.keyCode === 229 || event.defaultPrevented) return;
      event.preventDefault();
      event.stopPropagation();
      closeShortcutHelp();
    };
    // Keep the new focus destination, including when switching windows.
    const blur = () => closeShortcutHelp(false);
    const outside = (event: Event) => { if (!event.composedPath().includes(panel)) blur(); };
    window.addEventListener("keydown", escape, true);
    window.addEventListener("blur", blur);
    document.addEventListener("focusin", outside, true);
    document.addEventListener("pointerdown", outside, true);
    onCleanup(() => {
      window.removeEventListener("keydown", escape, true);
      window.removeEventListener("blur", blur);
      document.removeEventListener("focusin", outside, true);
      document.removeEventListener("pointerdown", outside, true);
    });
  });
  return (
    <Show when={shortcutHelpOrigin()}>
      <dialog class="dlg shortcut-help" ref={dialog} data-shortcut-context="none" aria-labelledby="shortcut-help-title" onCancel={(event) => { event.preventDefault(); closeShortcutHelp(); }} onClose={() => closeShortcutHelp()}>
        <div class="dlg-head"><Icon name="keyboard" size={18} class="accent" /><h2 id="shortcut-help-title">{tr("Keyboard shortcuts")}</h2><span class="grow" /><button class="icon-btn" aria-label={tr("Close")} onClick={() => closeShortcutHelp()}><Icon name="x" size={16} /></button></div>
        <div class="dlg-body">
          <TextInput ref={filter} class="field shortcut-help-filter" placeholder={tr("Filter shortcuts")} value={needle()} onInput={(event) => setNeedle(event.currentTarget.value)} />
          <div class="shortcut-help-list">
            <For each={groups()}>{(group) => (
              <section class="sc-group">
                <div class="eyebrow">{group}</div>
                <For each={rows().filter((row) => row.group === group)}>{(row) => (
                  <div class="kv"><span>{row.title}</span><span class="kbd">{row.chord}</span></div>
                )}</For>
              </section>
            )}</For>
          </div>
          <p class="hint shortcut-help-terminal">{terminalRule()} {tr("Chords marked ✓ also work while Terminal has focus.")}</p>
        </div>
        <div class="dlg-foot"><span class="spacer" /><button class="btn" data-initial onClick={customizeShortcutHelp}>{tr("Customize…")}</button></div>
      </dialog>
    </Show>
  );
}
