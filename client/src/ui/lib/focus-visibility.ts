/** WebKit can match :focus-visible after showModal() or focus() even when a
 * click opened or dismissed the UI. Keep the actual focus and tab order intact.
 * Capture the input before a control handles it, including in a portal. */
export function installFocusVisibility(target: Window): () => void {
  const root = target.document.documentElement;
  const pointer = () => root.toggleAttribute("data-pointer-focus", true);
  const keyboard = (event: KeyboardEvent) => {
    if (event.isComposing || event.keyCode === 229
      || ["Shift", "Control", "Alt", "Meta", "AltGraph"].includes(event.key)) return;
    root.removeAttribute("data-pointer-focus");
  };
  target.addEventListener("pointerdown", pointer, true);
  target.addEventListener("keydown", keyboard, true);
  return () => {
    target.removeEventListener("pointerdown", pointer, true);
    target.removeEventListener("keydown", keyboard, true);
    root.removeAttribute("data-pointer-focus");
  };
}
