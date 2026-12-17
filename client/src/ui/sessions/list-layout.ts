import type { Row } from "./group-rows";

// Shared fixed heights keep the list, strip and drop targets aligned
// without measuring individual cards in the DOM.
export const ROW_HEIGHT = { header: 40, card: 94, child: 40, collapsedRow: 40, collapsedTeam: 62 } as const;

/** In the strip every row keeps its height except compact rows, which show as tiles. */
export function rowHeight(row: Row, strip = false): number {
  if (row.type === "header") return ROW_HEIGHT.header;
  if (row.type === "child") return ROW_HEIGHT.child;
  if (row.type === "creation") return ROW_HEIGHT.card;
  // An ended parent's container is a dimmed compact row with its children's line (zerus-sa9qn.17).
  if (row.type === "container") return row.team ? ROW_HEIGHT.collapsedTeam : ROW_HEIGHT.collapsedRow;
  // A compact parent takes a second line with its child sessions' summary.
  const extra = row.agentTeamSummary && !strip ? 28 : 0;
  if (row.compactRow && !strip) return (row.team ? ROW_HEIGHT.collapsedTeam : ROW_HEIGHT.collapsedRow) + extra;
  if (row.session.discovered && !strip && !row.team && !row.fromParent) return 62 + extra;
  return ROW_HEIGHT.card + extra;
}

// A group produces a new array when a key, order or presentation changes.
// Counters and status fields may change in place without moving a row.
function measure(rows: readonly Row[], strip: boolean) {
  const index = new Map<string, number>();
  const ids: string[] = [];
  const offsets = [0];
  for (let i = 0; i < rows.length; i++) {
    ids.push(rows[i].id);
    index.set(rows[i].id, i);
    offsets.push(offsets[i] + rowHeight(rows[i], strip));
  }
  return { ids, index, offsets, total: offsets[rows.length] };
}

type Block = ReturnType<typeof measure>;
interface Section { block: Block; first: number; top: number }

/** Reuse the current projects' measurements in any filter combination. A
 * replaced group and its index can be collected together. No filter history. */
export function listLayout(strip: boolean) {
  const blocks = new WeakMap<readonly Row[], Block>();
  return (parts: readonly (readonly Row[])[]) => {
    const sections: Section[] = [];
    let count = 0, total = 0;
    for (const rows of parts) {
      if (!rows.length) continue;
      let block = blocks.get(rows);
      if (!block) {
        block = measure(rows, strip);
        blocks.set(rows, block);
      }
      sections.push({ block, first: count, top: total });
      count += rows.length;
      total += block.total;
    }

    // The viewport usually reads several adjacent rows from the same project.
    let recent = sections[0];
    function section(i: number) {
      if (i >= recent.first && i < recent.first + recent.block.ids.length) return recent;
      let low = 0, high = sections.length;
      while (low + 1 < high) {
        const mid = (low + high) >>> 1;
        if (sections[mid].first <= i) low = mid;
        else high = mid;
      }
      return recent = sections[low];
    }
    const keyAt = (i: number) => {
      const { first, block } = section(i);
      return block.ids[i - first];
    };
    const start = (i: number) => {
      if (i === count) return total;
      const { first, block, top } = section(i);
      return top + block.offsets[i - first];
    };
    const height = (i: number) => {
      const { first, block } = section(i);
      const n = i - first;
      return block.offsets[n + 1] - block.offsets[n];
    };
    function get(id: string) {
      const local = recent?.block.index.get(id);
      if (local !== undefined) return recent.first + local;
      for (const part of sections) {
        const i = part.block.index.get(id);
        if (i !== undefined) {
          recent = part;
          return part.first + i;
        }
      }
    }
    return { sections, count, total, keyAt, start, height, get, has: (id: string) => get(id) !== undefined };
  };
}

export type ListLayout = ReturnType<ReturnType<typeof listLayout>>;

/** Content may have changed without invalidating the virtualizer's geometry. */
export function sameLayout(a: ListLayout, b: ListLayout): boolean {
  if (a.count !== b.count || a.total !== b.total || a.sections.length !== b.sections.length) return false;
  return a.sections.every(({ block }, i) => {
    const other = b.sections[i].block;
    return block === other || (block.ids.length === other.ids.length && block.total === other.total &&
      block.ids.every((id, j) => id === other.ids[j] && block.offsets[j] === other.offsets[j]));
  });
}
