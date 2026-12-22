/** Fixed-height project lists keep three spare rows on either side and
 * the active option, even when the pointer scrolls it out of view. */
export function projectWindow(count: number, offset: number, page: number, active: number) {
  const start = Math.max(0, Math.min(offset, count - page) - 3);
  const end = Math.min(count, start + page + 6);
  const indices = Array.from({ length: end - start }, (_, i) => start + i);
  if (active >= 0 && active < start) indices.unshift(active);
  if (active >= end && active < count) indices.push(active);
  return indices;
}
