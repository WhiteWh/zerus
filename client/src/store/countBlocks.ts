import { $TRACK, createMemo, type Accessor } from "solid-js";
import { unwrap } from "solid-js/store";
import type { Session } from "../ui/sessions/types";

// Counters read only top-level scalar fields. One subscription to a row
// covers all of those fields. A write refreshes its bounded block, even
// when reconcile adds or deletes a previously missing field. Presentation
// copies and fixtures are already plain objects.
export function countRow(row: Session): Session {
  return Reflect.get(row, $TRACK) === row ? unwrap(row) : row;
}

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

// Keep completed blocks across pages. Reuse requires the exact same
// proxies in the same order, including for removals and rank changes.
export function stableBlocks<T>(rows: readonly T[], previous: T[][], minimum = 64, maximum = 64): T[][] {
  const blocks: T[][] = [];
  // A large snapshot uses full blocks. When each project gains only a
  // few rows per page, seal its partial tail once it reaches minimum.
  for (let start = 0; start < rows.length;) {
    const old = previous[blocks.length];
    const keep = old && (old.length >= minimum || old.length === rows.length - start)
      && old.every((row, i) => row === rows[start + i]);
    const block = keep ? old : rows.slice(start, start + maximum);
    blocks.push(block);
    start += block.length;
  }
  return blocks;
}
