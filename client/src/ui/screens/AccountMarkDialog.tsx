import { ColorPicker, paletteHex } from "../components/ColorPicker";
import { Show, createMemo, createSignal, onCleanup, onMount } from "solid-js";
import { Icon } from "../lib/icons";
import { accountMark, accountAppearance, marksShown, saveAccountAppearance, validColor, validEmoji, MARK_STYLE, MARK_NOT_SAVED, labelSlot } from "../../store/accountMarks";
import { accountEditApply, accountEditOpen } from "../../bridge";
import { settings, setSetting } from "../../store/settings";
import { AccountGlyph } from "../sessions/SessionCard";
import type { Account } from "../../types";
import { tr } from "../../i18n";
import AccountEmojiPicker, { rememberEmoji } from "./AccountEmojiPicker";

export default function AccountMarkDialog(props: { account: Account; origin?: HTMLElement; close: () => void }) {
  let dialog!: HTMLDialogElement;
  const origin = props.origin ?? document.activeElement;
  const initial = accountAppearance(settings, props.account.members);
  const [hex, setHex] = createSignal(initial.color);
  const [emoji, setEmoji] = createSignal(initial.emoji);
  const [emojiMode, setEmojiMode] = createSignal(!!initial.emoji);
  const [hidden, setHidden] = createSignal(initial.hidden);
  const [enableEmoji, setEnableEmoji] = createSignal(false);
  const [error, setError] = createSignal("");
  const [busy, setBusy] = createSignal(false);
  const colorValid = () => hex() === "" || validColor(hex());
  // Keep the draft of each option while the dialog is open. An emoji never
  // applies a hidden color edit to desktops that still show initials.
  const activeEmoji = () => emojiMode() ? emoji() : "";
  const activeColor = () => emojiMode() ? initial.color : hex();
  const canApply = () => emojiMode() ? validEmoji(emoji()) : colorValid();
  const offerEmoji = () => !!activeEmoji() && !hidden() && marksShown(settings) && settings[MARK_STYLE] !== "emoji";
  const preview = createMemo(() => {
    const member = props.account.members[0];
    const members = member ? [{ ...member, marks_supported: true, mark_color: validColor(activeColor()) ? activeColor() : "", mark_emoji: activeEmoji() }] : [];
    return accountMark({ ...props.account, members }, { [MARK_STYLE]: "emoji" });
  });
  const reset = () => { setEmojiMode(false); setHex(""); setEmoji(""); setHidden(false); setEnableEmoji(false); setError(""); };
  const automatic = paletteHex(labelSlot(preview().label));
  const apply = async () => {
    if (busy() || !canApply()) return;
    setBusy(true);
    setError("");
    try {
      const account = props.account;
      const errors = await saveAccountAppearance(account, activeColor().toLowerCase() || null, activeEmoji() || null, hidden(), {
        open: accountEditOpen, apply: accountEditApply,
      });
      if (!errors.length && offerEmoji() && enableEmoji() && !await setSetting(MARK_STYLE, "emoji")) {
        errors.push(MARK_NOT_SAVED);
      }
      if (errors.length) setError(errors.map(text => text === MARK_NOT_SAVED ? tr("The account appearance could not be saved. Try again.") : text).join("\n"));
      else { rememberEmoji(activeEmoji()); props.close(); }
    } catch (reason) { setError(String(reason)); }
    finally { setBusy(false); }
  };
  onMount(() => { dialog.showModal(); queueMicrotask(() => dialog.querySelector<HTMLInputElement>(emojiMode() ? "#am-emoji" : ".am-modes input:checked")?.focus()); });
  onCleanup(() => { dialog.close(); queueMicrotask(() => { if (origin instanceof HTMLElement && origin.isConnected) origin.focus(); }); });
  return <dialog class="dlg am-dialog" ref={dialog} aria-labelledby="account-mark-title" onCancel={e => { e.preventDefault(); if (!busy()) props.close(); }}>
    <div class="dlg-head">
      <Icon name="palette" size={18} class="accent" /><h2 id="account-mark-title">{tr("Color and mark")}</h2><span class="grow" />
      <button class="icon-btn" aria-label={tr("Close")} disabled={busy()} onClick={props.close}><Icon name="x" size={16} /></button>
    </div>
    <div class="dlg-body">
      <div class="am-preview">
        <Show when={emojiMode() && !emoji()} fallback={<AccountGlyph mark={preview()} size={40} />}>
          <span class="am-placeholder muted"><Icon name="sparkles" size={24} /></span>
        </Show>
        <span class="col grow">
          <span class="am-label ell" title={preview().label}>{preview().label}</span>
          <span class="muted am-description">{emojiMode()
            ? emoji() ? tr("Emoji without a background") : tr("Choose an emoji below")
            : tr("Initial in a colored circle")}</span>
        </span>
      </div>
      <div class="am-modes" role="radiogroup" aria-label={tr("Account mark")}>
        <label><input type="radio" name="mark-style" value="circle" checked={!emojiMode()} disabled={busy()} onChange={() => setEmojiMode(false)} />
          <span>{tr("Colored circle")}</span></label>
        <label><input type="radio" name="mark-style" value="emoji" checked={emojiMode()} disabled={busy()} onChange={() => setEmojiMode(true)} />
          <span>{tr("Emoji")}</span></label>
      </div>
      <Show when={emojiMode()} fallback={<div class="am-palette">
        <ColorPicker id="am-hex" value={hex()} busy={busy()} automatic={automatic} change={setHex} />
      </div>}>
        <AccountEmojiPicker value={emoji()} busy={busy()} pick={setEmoji} />
      </Show>
      <label class="check am-hide">
        <input type="checkbox" checked={!hidden()} disabled={busy()} onChange={e => setHidden(!e.currentTarget.checked)} />
        <span>{tr("Show this account on session cards")}</span>
      </label>
      <Show when={marksShown(settings) && settings[MARK_STYLE] !== "emoji"}>
        <label class="check am-style" classList={{ "am-inactive": !emojiMode() }}><input type="checkbox" checked={offerEmoji() && enableEmoji()} disabled={busy() || !offerEmoji()} onChange={e => setEnableEmoji(e.currentTarget.checked)} />
          <span>{tr("Use emoji on session cards for all accounts on this desktop")}</span>
        </label>
      </Show>
      <Show when={!marksShown(settings)}><p class="muted">{tr("Account marks are off in Settings > Sessions.")}</p></Show>
      <Show when={error()}><p class="am-error danger" role="alert">{error()}</p></Show>
    </div>
    <div class="dlg-foot">
      <button class="btn ghost" disabled={busy()} onClick={reset}>{tr("Reset to default")}</button><span class="spacer" />
      <button class="btn" disabled={busy()} onClick={props.close}>{tr("Cancel")}</button>
      <button class="btn primary" disabled={busy() || !canApply()} onClick={() => void apply()}>{busy() ? tr("Saving…") : tr("Apply")}</button>
    </div>
  </dialog>;
}
