import { batch, createEffect, createRoot, on, onCleanup, untrack } from "solid-js";
import { catalog, computerFresh, restoreGit } from "./catalog";
import { gitHint } from "./git";
import { hintOf, identity, idOf, matchesIdentity, priorities, readViewport, saveViewport, type Snapshot } from "./catalogStart";
import { accountFilter, folderFilter, machineFilter, page, projectFilter, search, selectedKey, setAccountFilter, setFolderFilter,
  setMachineFilter, setProjectFilter, setSelectedKey, setStateFilter, stateFilter } from "./ui";
import { recentSessionIds } from "../ui/sessions/goTo";

let saving = false;
let anchor: Snapshot["anchor"];
let pending: Snapshot["selected"];
const scope = () => ({ state: stateFilter(), machines: machineFilter(), projects: projectFilter(), accounts: accountFilter(), folder: folderFilter() });

/** Boot once, before mounting the first list. A link or any user navigation
 * takes precedence even while several computers are still reconnecting. */
export function restoreViewport() {
  if (location.search || location.hash) return [];
  saving = true;
  const previous = readViewport();
  if (!previous) return [];
  restoreGit(previous.git ?? []);
  batch(() => {
    setStateFilter(previous.state);
    setMachineFilter(previous.machines);
    setProjectFilter(previous.projects);
    setAccountFilter(previous.accounts);
    setFolderFilter(previous.folder);
  });
  anchor = previous.anchor;
  const target = previous.selected;
  pending = target;
  if (anchor || target) createRoot(dispose => {
    const cancel = () => { pending = undefined; anchor = undefined; dispose(); };
    const events = ["pointerdown", "wheel", "keydown", "touchstart"] as const;
    for (const event of events) window.addEventListener(event, cancel, { capture: true, passive: true });
    const timer = setTimeout(cancel, 30_000);
    onCleanup(() => {
      clearTimeout(timer);
      for (const event of events) window.removeEventListener(event, cancel, true);
    });
    createEffect(() => {
      if (page() !== "sessions" || search() || (selectedKey() && (!target || selectedKey() !== idOf(target)))) return cancel();
      if (!pending) return;
      const row = catalog.rows[idOf(pending)];
      if (!row || !computerFresh(row.computer)) return;
      const expected = pending;
      pending = undefined;
      if (!selectedKey() && matchesIdentity(expected, row)) setSelectedKey(row.key);
    });
  });
  return previous.viewport.map(({ computer, key }) => ({ computer, key }));
}

/** Save at most one screen, after a quiet interval, without a reactive walk
 * through every row. Do not persist archive dates or free-text queries. */
export function rememberViewport(
  visible: () => readonly string[], top: () => number, start: (id: string) => number,
  height: (id: string) => number, restore: (id: string, offset: number) => boolean,
) {
  if (!saving) return;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const save = () => untrack(() => {
    if (page() !== "sessions" || search() || stateFilter() === "archived") return;
    // A close while reconnecting must not replace the saved destination
    // with an unrelated first page from a faster computer.
    if (pending || anchor) return;
    const ids = visible();
    const id = selectedKey();
    const selected = id && catalog.rows[id];
    if (!ids.length && !selected && !catalog.order.length) return;
    const y = top();
    const first = y > 0 && ids.find(key => start(key) + height(key) > y && catalog.rows[key]);
    const row = first && catalog.rows[first];
    saveViewport({
      ...scope(), selected: selected ? identity(selected) : undefined,
      anchor: row ? { ...hintOf(row), offset: y - start(row.key) } : undefined,
      git: ids.slice(0, 48).flatMap(key => catalog.rows[key] ? gitHint(catalog.rows[key]) ?? [] : []),
      viewport: priorities.keys(id, ids, recentSessionIds(), key => catalog.rows[key]),
    });
  });
  createEffect(() => {
    visible();
    if (anchor && restore(idOf(anchor), anchor.offset)) anchor = undefined;
  });
  const git = () => visible().slice(0, 48).map(key => catalog.rows[key]?.git);
  createEffect(on([visible, selectedKey, scope, top, git], () => {
    clearTimeout(timer);
    timer = setTimeout(save, 350);
  }));
  window.addEventListener("pagehide", save);
  onCleanup(() => { clearTimeout(timer); window.removeEventListener("pagehide", save); });
}
