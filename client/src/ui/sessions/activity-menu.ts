import { copyVerbatim } from "../../bridge";
import { tr } from "../../i18n";
import { setMenu, toast, type MenuEntry } from "../../store/ui";
import { activitySelectionText, selectActivityAll } from "./activity-virtual";

export function copyText(text: string, what = "") {
  void copyVerbatim(text).then(() => toast(tr("Copied"), what), () => toast(tr("Not copied"), tr("The clipboard is unavailable"), "error"));
}

function selectionIn(node: HTMLElement) {
  const selection = document.getSelection();
  return selection && !selection.isCollapsed && selection.rangeCount && selection.getRangeAt(0).intersectsNode(node)
    ? selection : undefined;
}

/** A drag which ends on the same link can still produce a click. Keyboard
 * activation has no click count and must continue to work with a selection. */
export function selectedLinkText(event: MouseEvent & { currentTarget: HTMLElement }) {
  return event.detail > 0 && !!selectionIn(event.currentTarget);
}

function selectedText(node: HTMLElement) {
  const scroller = node.closest<HTMLDivElement>(".act-scroll");
  const selection = selectionIn(scroller ?? node);
  if (!selection) return "";
  return scroller ? activitySelectionText(scroller) : selection.toString();
}

/** Avoid a native selection change before the contextmenu event arrives. */
export function holdContextSelection(event: MouseEvent & { currentTarget: HTMLElement }) {
  const controlClick = event.button === 0 && event.ctrlKey && document.documentElement.dataset.platform === "macos";
  if (event.button !== 2 && !controlClick) return;
  if ((event.target as Element).closest("input,textarea,select,[contenteditable=true]")) return;
  if (selectionIn(event.currentTarget)) event.preventDefault();
}

const selectionAction = (text: string) => text ? () => copyText(text, tr("The selected text is on the clipboard")) : undefined;
const commandKey = (key: string) => (document.documentElement.dataset.platform === "macos" ? "⌘" : "Ctrl+") + key;

export function textMenu(event: MouseEvent & { currentTarget: HTMLDivElement }, preferences: MenuEntry[]) {
  event.preventDefault();
  const scroller = event.currentTarget;
  const copySelection = selectionAction(selectedText(scroller));
  setMenu({
    x: event.clientX, y: event.clientY, copySelection, items: [
      { label: tr("Copy"), icon: "copy", kbd: commandKey("C"), disabled: !copySelection, action: copySelection },
      { label: tr("Select All"), kbd: commandKey("A"), action: () => selectActivityAll(scroller) },
      { separator: true },
      ...preferences,
    ],
  });
}

type Link = {
  kind: "external" | "file" | "session";
  address?: string;
  open?: () => void;
};

/** Snapshot both the authored destination and the rendered label before
 * focusing the menu. A DOM href would resolve relative paths in the webview. */
export function linkMenu(event: MouseEvent & { currentTarget: HTMLElement }, link: Link) {
  event.preventDefault();
  event.stopPropagation();
  const node = event.currentTarget;
  const label = node.textContent ?? "";
  const items: MenuEntry[] = [];
  const text = selectedText(node);
  const copySelection = selectionAction(text);
  if (link.open) {
    items.push({
      label: link.kind === "external" ? tr("Open in browser") : link.kind === "file" ? tr("Open file reference") : tr("Open session"),
      icon: link.kind === "external" ? "external-link" : link.kind === "file" ? "file-text" : "arrow-right",
      hint: link.address, action: link.open,
    });
  }
  const address = link.address;
  if (address && address !== text) {
    items.push({ label: link.kind === "session" ? tr("Copy session reference") : tr("Copy link address"),
      icon: "link", hint: address, action: () => copyText(address) });
  }
  if (label && label !== address && label !== text) {
    items.push({ label: link.kind === "session" && !address ? tr("Copy session name") : tr("Copy link text"),
      icon: "copy", action: () => copyText(label) });
  }
  if (copySelection) {
    if (items.length) items.unshift({ separator: true });
    items.unshift({ label: tr("Copy selection"), icon: "copy", kbd: commandKey("C"), action: copySelection });
  }
  if (!items.length) return;
  const box = event.clientX || event.clientY ? undefined : node.getBoundingClientRect();
  setMenu({ x: box?.left ?? event.clientX, y: box?.bottom ?? event.clientY, items, copySelection });
}
