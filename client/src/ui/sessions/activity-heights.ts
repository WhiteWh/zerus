import { defaultRangeExtractor, type Range } from "@tanstack/solid-virtual";

export const ACTIVITY_OVERSCAN = 8;
export const ACTIVITY_ESTIMATED_ROW_HEIGHT = 96;
// Keep the row straddling the top edge while width-dependent estimates settle.
// Selection and playing media remain retained by activityRange.
export const ACTIVITY_RESIZE_OVERSCAN = 1;

/** Exclude retained media/selection/premeasure rows from width invalidation. */
export function activityMeasureWindow(range: Pick<Range, "startIndex" | "endIndex"> | null, count: number, overscan = ACTIVITY_OVERSCAN): number[] {
  return range ? defaultRangeExtractor({ ...range, count, overscan }) : [];
}

/** Opening a transcript needs the final viewport, including an optional saved row. */
export function activityOpeningWindow(count: number, viewportHeight: number, anchorIndex: number): number[] {
  if (!count) return [];
  const rows = Math.max(1, Math.ceil(viewportHeight / ACTIVITY_ESTIMATED_ROW_HEIGHT));
  const startIndex = anchorIndex >= 0 ? anchorIndex : Math.max(0, count - rows);
  return activityMeasureWindow({ startIndex, endIndex: Math.min(count - 1, startIndex + rows - 1) }, count);
}

/** Height estimates only: mounted rows still get their exact DOM measurement.
 * Six width buckets, bounded by the currently loaded transcript's keys. Never
 * retain DOM nodes, Markdown bodies or a second copy of transcript content. */
export class ActivityHeights {
  private widths = new Map<number, Map<string, number>>();
  private pending?: Map<string, { width: number; height: number }>;
  private bucket(width: number) { return Math.round(width / 32); }
  get(key: string, width: number): number | undefined { return this.widths.get(this.bucket(width))?.get(key); }
  /** TanStack can rebuild estimates between entries of one ResizeObserver batch.
   * Publishing a measured height before resizeItem compares it to its estimate
   * loses that row's scroll correction. Publish only after the whole batch. */
  observe(key: string, width: number, height: number) {
    if (!this.pending) {
      const batch = this.pending = new Map<string, { width: number; height: number }>();
      queueMicrotask(() => {
        this.pending = undefined;
        for (const [id, size] of batch) this.set(id, size.width, size.height);
      });
    }
    this.pending.set(key, { width, height });
  }
  set(key: string, width: number, height: number) {
    if (!(width > 0 && height > 0 && Number.isFinite(width) && Number.isFinite(height))) return;
    this.pending?.delete(key);
    const bucket = this.bucket(width), values = this.widths.get(bucket) ?? new Map<string, number>();
    this.widths.delete(bucket); this.widths.set(bucket, values);
    values.set(key, height);
    if (this.widths.size > 6) this.widths.delete(this.widths.keys().next().value!);
  }
  invalidate(key: string) {
    this.pending?.delete(key);
    for (const values of this.widths.values()) values.delete(key);
  }
  retain(keys: ReadonlySet<string>) {
    if (this.pending) for (const key of this.pending.keys()) if (!keys.has(key)) this.pending.delete(key);
    for (const values of this.widths.values()) for (const key of values.keys()) if (!keys.has(key)) values.delete(key);
  }
  clear() { this.pending?.clear(); this.widths.clear(); }
}

/** Per transcript update, changed rows keep their last measurement as an
 * estimate until their scheduled DOM remeasurement. Only loaded rows keep any,
 * so the cache stays bounded by the current transcript (older pages, a trimmed
 * tail or a new target drop the rest). */
export function syncActivityHeights(heights: ActivityHeights, _previous: ReadonlyMap<string, string>, next: ReadonlyMap<string, string>) {
  heights.retain(new Set(next.keys()));
}

/** How long column and viewport widths must stay unchanged before scrolling gets its overscan back. */
export const ACTIVITY_RESIZE_SETTLE_MS = 250;
export const activityOverscan = (resizing: boolean) => resizing ? ACTIVITY_RESIZE_OVERSCAN : ACTIVITY_OVERSCAN;

/** A viewport or column width change uses the small resize overscan; ACTIVITY_OVERSCAN returns
 * ACTIVITY_RESIZE_SETTLE_MS after the last one, then `settled` runs once. */
export function createActivityResize(setResizing: (resizing: boolean) => void, settled: () => void,
  timers: { set(run: () => void, ms: number): unknown; clear(id: unknown): void } = {
    set: (run, ms) => setTimeout(run, ms), clear: (id) => clearTimeout(id as ReturnType<typeof setTimeout>) }) {
  let timer: unknown;
  return {
    resized() {
      setResizing(true);
      if (timer !== undefined) timers.clear(timer);
      timer = timers.set(() => { timer = undefined; setResizing(false); settled(); }, ACTIVITY_RESIZE_SETTLE_MS);
    },
    dispose() { if (timer !== undefined) timers.clear(timer); timer = undefined; },
  };
}
