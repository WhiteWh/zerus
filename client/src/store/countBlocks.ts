import { createMemo, type Accessor } from "solid-js";

// The enclosing memo owns the blocks. A membership change disposes them,
// while a status change invalidates only the affected blocks and their sum.
// Share a single set of reactive dependencies per block, even for one very
// large project, without retaining anything for rows that left the catalog.
export function countBlocks<T, K extends string>(
  rows: readonly T[], count: (rows: readonly T[]) => Record<K, number>,
): Accessor<Record<K, number>> {
  const size = 64;
  if (rows.length <= size) return createMemo(() => count(rows));
  const parts: Accessor<Record<K, number>>[] = [];
  for (let start = 0; start < rows.length; start += size) {
    const block = rows.slice(start, start + size);
    parts.push(createMemo(() => count(block)));
  }
  return createMemo(() => {
    const total = { ...parts[0]() };
    for (let i = 1; i < parts.length; i++) {
      const part = parts[i]();
      for (const key in part) total[key] += part[key];
    }
    return total;
  });
}
