/** Measure the space available to an overlay scrollbar. clientWidth excludes
 * the native gutter on systems with classic scrollbars. */
export function catalogScrollClearance(list: HTMLElement, row: HTMLElement) {
  const edge = list.getBoundingClientRect().left + list.clientLeft + list.clientWidth;
  return Math.round(edge - row.getBoundingClientRect().right);
}
