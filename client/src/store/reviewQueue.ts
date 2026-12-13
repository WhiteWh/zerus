import { createSignal } from "solid-js";
import { readTaskPage, type TaskScope } from "../bridge";
import { decodeTaskRows, object, TASK_PAGE, text, type Task } from "../ui/screens/tasks-ui";
import { readQuickCounts, type QuickCounts, type QuickQueue } from "../ui/screens/quick-review";

export const REVIEW_LANES = ["person", "technical", "triage", "team"] as const;
export type ReviewLane = typeof REVIEW_LANES[number];
type Target = { project: string; scope?: TaskScope; query: string; lane: ReviewLane | "all"; quick?: QuickQueue };
type ReviewPage = {
  counts?: Record<ReviewLane, number>;
  damaged: number;
  next: string;
  previous: string;
  position: number;
  total: number;
  revision: string;
  rows: Task[];
};

/** One running bounded read. A newer scope or Watch publication supersedes it. */
export function createReviewQueue() {
  const [page, setPage] = createSignal<ReviewPage>();
  const [loading, setLoading] = createSignal(false);
  const [failed, setFailed] = createSignal(false);
  const [counts, setCounts] = createSignal<QuickCounts>();
  const [legacy, setLegacy] = createSignal<ReviewPage["counts"]>();
  let target: Target | undefined, generation = 0, running = false, pending = false, scopeKey = "";

  const read = async (cursor?: { after?: string; before?: string; revision: string }) => {
    if (!target || running) return;
    const request = target, mine = generation;
    running = true;
    pending = false;
    setLoading(true);
    try {
      const reply = object(await (request.quick
        ? readTaskPage(request.project, "review", TASK_PAGE, cursor?.after || null, request.scope, request.query, undefined, cursor?.before, request.quick)
        : readTaskPage(request.project, "review", request.lane === "all" ? 1 : TASK_PAGE,
          cursor?.after || null, request.scope, request.query, request.lane, cursor?.before)));
      if (mine !== generation) return;
      const oldCounts = object(reply.review_counts);
      const quickCounts = readQuickCounts(reply.quick_review_counts);
      const meta = object(reply.page), revision = text(reply.revision);
      const position = meta.position, total = meta.total;
      const damaged = reply.damaged_total;
      const legacyCounts = REVIEW_LANES.every((lane) => typeof oldCounts[lane] === "number"
        && Number.isSafeInteger(oldCounts[lane]) && (oldCounts[lane] as number) >= 0)
        ? oldCounts as ReviewPage["counts"] : undefined;
      if ((request.quick ? reply.quick_review_lane !== request.quick || !quickCounts
            : reply.review_lane !== request.lane || !legacyCounts)
        || !revision || !Array.isArray(reply.tasks)
        || typeof position !== "number" || typeof total !== "number"
        || typeof damaged !== "number" || !Number.isSafeInteger(damaged) || damaged < 0) {
        throw new Error();
      }
      if (cursor && cursor.revision !== revision) {
        setPage(undefined);
        pending = true;
        return;
      }
      const rows = decodeTaskRows(reply.tasks, "review");
      setPage({
        counts: legacyCounts, damaged, rows, revision, position, total,
        next: text(meta.next), previous: text(meta.previous),
      });
      if (legacyCounts) setLegacy(legacyCounts);
      if (quickCounts || request.lane === "all" && !request.quick) setCounts(quickCounts);
      setFailed(false);
    } catch {
      if (mine === generation) { if (!cursor) setPage(undefined); setFailed(true); }
    } finally {
      running = false;
      if (pending) void read();
      else setLoading(false);
    }
  };

  return {
    page, loading, failed, counts, legacy,
    show(next?: Target) {
      const key = next ? JSON.stringify([next.project, next.scope, next.query]) : "";
      if (key !== scopeKey) {
        scopeKey = key;
        setCounts(undefined);
        setLegacy(undefined);
      }
      // Watch publications can refresh the same page many times. Keep the last
      // rows mounted while refreshing, but never show another filter's results.
      if (!next || JSON.stringify(target) !== JSON.stringify(next)) setPage(undefined);
      target = next;
      generation++;
      setFailed(false);
      pending = !!next;
      if (pending) void read();
    },
    step(direction: "next" | "previous") {
      const current = page(), cursor = current?.[direction];
      if (current && cursor) void read({
        revision: current.revision,
        ...(direction === "next" ? { after: cursor } : { before: cursor }),
      });
    },
  };
}
