import { composer } from "../store/composer";
import type { ComposerView } from "../types";

const sleep = (ms: number) => new Promise(resolve => setTimeout(resolve, ms));
const file = { name: "test.png", reference: "[Image #1]", mime: "image/png", bytes: 42, path: "/example/test.png", excerpt: null };
const find = (selector: string) => document.querySelector<HTMLElement>(selector)!;
const editor = () => document.querySelector<HTMLTextAreaElement>(".cmp-editor")!;

/** Model the native attach and text handback batches, including new copies of unchanged queue rows. */
export function draftPort(view: ComposerView) {
  let epoch = view.text_epoch;
  return async (name: string) => {
    if (name === "composer_paste_image") composer.apply({ ...structuredClone(view), attaching: true });
    else if (name !== "composer_remove" && name !== "composer_undo_remove") return;
    await sleep(45);
    const remove = name === "composer_remove", text = remove ? "" : file.reference;
    composer.apply({ ...structuredClone(view), text_epoch: ++epoch, rev: epoch, text, position: text.length, anchor: text.length,
      attachments: remove ? [] : [file], removed: remove ? file.name : null, can_send: !remove });
  };
}

export async function checkAttachments(projections: () => number) {
  const failures: string[] = [], cases = [], landings = [];
  const scroll = find(".act-scroll");
  const png = await new Promise<Blob>(resolve => document.createElement("canvas").toBlob(blob => resolve(blob!)));
  for (const where of ["near", "end", "middle"]) {
    // At 80 px from Latest even a default-height textarea can clamp the
    // scroll position during a swap. Also exercise a much taller field.
    if (where === "end") {
      for (let i = 0; i < 10; i++) find(".cmp-resize").dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowUp", bubbles: true }));
      await sleep(300);
      if (editor().offsetHeight < 300) throw Error("Did not reach the tall editor case");
    }
    scroll.dispatchEvent(new WheelEvent("wheel", { deltaY: where === "end" ? 500 : -500, bubbles: true }));
    const bottom = scroll.scrollHeight - scroll.clientHeight;
    scroll.scrollTo({ top: where === "near" ? bottom - 80 : where === "end" ? bottom : bottom / 2, behavior: "instant" });
    await sleep(650);
    const card = [...scroll.querySelectorAll<HTMLElement>(".act-msg")].find(el =>
      el.getBoundingClientRect().top > scroll.getBoundingClientRect().top + 5)!;
    card.style.background = "#ff00ff";
    await sleep(180);
    const start = scroll.scrollTop, top = card.getBoundingClientRect().top, before = projections();
    let shift = 0, hidden = false, frame = 0;
    const sample = () => {
      shift = Math.max(shift, Math.abs(card.getBoundingClientRect().top - top), Math.abs(scroll.scrollTop - start));
      hidden ||= !card.isConnected || getComputedStyle(card).visibility !== "visible" || Number(getComputedStyle(card).opacity) < .99;
    };
    const watch = () => { sample(); frame = requestAnimationFrame(watch); };
    // A clamp can be corrected by the end pin before the next animation frame.
    scroll.addEventListener("scroll", sample);
    watch();
    editor().focus();
    const data = new DataTransfer();
    data.items.add(new File([png], file.name, { type: file.mime }));
    const paste = new Event("paste", { bubbles: true, cancelable: true });
    Object.defineProperty(paste, "clipboardData", { value: data });
    landings.push(Date.now());
    editor().dispatchEvent(paste);
    await sleep(200);
    if (!paste.defaultPrevented || editor().value !== file.reference || document.activeElement !== editor()
      || editor().selectionStart !== file.reference.length) throw Error("Image paste lost the draft, caret or focus");
    find(".cmp-attachments").click();
    await sleep(70);
    find(".att-row").dispatchEvent(new MouseEvent("mouseenter"));
    await sleep(100);
    if (!find(".att-preview")) throw Error("No preview");
    find(".att-mention").click();
    await sleep(70);
    if (find(".att-pop") || editor().value !== file.reference + " " + file.reference + " "
      || composer.text() !== editor().value || document.activeElement !== editor()
      || editor().selectionStart !== editor().value.length || composer.view()?.attachments.length !== 1)
      throw Error("Mention lost the reference, caret, focus or attachment");
    document.execCommand("undo");
    await sleep(70);
    if (editor().value !== file.reference || composer.text() !== file.reference) throw Error("Mention was not one undo step");
    find(".cmp-attachments").click();
    await sleep(70);
    find(".att-remove").click();
    await sleep(140);
    if (editor().value || document.activeElement !== find(".att-undo")) throw Error("Remove lost Undo or left the reference");
    find(".att-undo").click();
    await sleep(140);
    if (editor().value !== file.reference) throw Error("Undo failed");
    find(".att-remove").click();
    await sleep(140);
    find(".cmp-attachments").click();
    await sleep(300);
    cancelAnimationFrame(frame);
    scroll.removeEventListener("scroll", sample);
    cases.push({ where, height: editor().offsetHeight, shift, hidden, projections: projections() - before });
    if (shift > 1 || hidden || projections() !== before) failures.push(`Activity changed during draft edits at ${where}`);
    card.style.background = "";
  }
  return { failures, cases, landings };
}
