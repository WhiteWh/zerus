// Native cleanup phases, retained outcomes and their review dialog.
import { createSignal } from "solid-js";
import * as bridge from "../bridge";
import type { Outcome } from "../types";
import type { ActionRow } from "../ui/sessions/actions-ui";
import { bus, sessionNoticeKey, type NoticeAction } from "./notices";
import { cleanup, cleanupDialog, checkCleanup, closeCleanup, inspectStop, openCleanup, openFolderRemoval, refreshCleanup, type CleanupRow, type RestoreSource } from "./terminationCleanup";
import { tr } from "../i18n";

interface Warning {
  key: string;
  text: string;
  id?: string;
  remove?: boolean;
  restore?: RestoreSource | null;
  review(): void | Promise<void>;
}
const seen = new Map<string, string>();
const owned = new Map<string, string>();
const progress = new Map<string, number>();
// Only visible notices need callback captures. The native store owns the rows.
const warnings = new Map<string, Warning>();
const [restoring, setRestoring] = createSignal(new Set<string>());
const keyOf = (source: RestoreSource) => sessionNoticeKey(source.target.computer, source.target.name);
export const cleanupRestoring = (source: RestoreSource) => restoring().has(keyOf(source));
export const anyCleanupRestore = () => restoring().size > 0;
const errorText = (error: unknown) => typeof error === "string" ? error : error instanceof Error ? error.message : String(error);

function publish(warning: Warning) {
  const disabled = () => restoring().has(warning.key) || !!warning.id && !cleanup().rows.some((r) => r.id === warning.id && !r.busy && (!warning.remove || r.program_stop_check?.can_review));
  const actions: NoticeAction[] = [{ label: warning.remove ? tr("Remove folder…") : tr("Review…"), style: warning.remove ? "primary" : "ghost", disabled, run: async () => {
    try { await warning.review(); }
    catch (error) { bus.notify("error", errorText(error), true); publish(warning); }
  } }];
  if (warning.restore) actions.push({ label: tr("Restore session"), style: warning.remove ? "ghost" : "primary", icon: "play", disabled, run: () => restoreCleanup(warning.restore!) });
  bus.notify("warn", warning.text, false, warning.key, tr("Session archived"), { actions });
  warnings.set(warning.key, warning);
  const showing = new Set(bus.notices().map((n) => n.key));
  for (const key of warnings.keys()) if (!showing.has(key)) warnings.delete(key);
}

// A released stop has no live consent. Check its recorded outcome and current
// occupants once, even with the review closed. The button requests a separate
// single-folder review and the user still confirms the fresh native offer.
async function afterRelease(row: CleanupRow, warning: Warning, signature: string) {
  const result = await inspectStop(row.id).catch(() => undefined);
  if (seen.get(row.id) !== signature || owned.get(warning.key) !== row.id) return;
  const current = cleanup().rows.find(r => r.id === row.id);
  if (!current?.program_stop_check?.can_review || current.busy || current.path !== row.path) return;
  const review = result?.path === row.path && !result.inspection_failed ? result.review : undefined;
  if (review?.sessions?.length) warning.text = tr("Other Zerus sessions use this folder");
  else if (review?.process_count || review?.processes?.length) warning.text = tr("Running programs use this folder");
  else if (result?.path === row.path && result.program_stop_result === "complete") {
    warning.text = tr("The original program stop completed. The folder was kept.");
  }
  publish(warning);
}

export function syncCleanupNotices() {
  const rows = cleanup().rows;
  const ids = new Set(rows.map((r) => r.id));
  const active = new Set(rows.filter((r) => (r.busy || r.program_stop_check?.releasing) && r.source).map((r) => r.id));
  for (const [id, notice] of progress) if (!active.has(id)) { bus.dismiss(notice); progress.delete(id); seen.delete(id); }
  for (const [key, id] of owned) if (!ids.has(id)) {
    bus.clearNotice(key); owned.delete(key); warnings.delete(key);
  }
  for (const id of seen.keys()) if (!ids.has(id)) seen.delete(id);
  for (const row of rows) {
    if (!row.source) continue;
    const key = sessionNoticeKey(row.source.computer, row.source.name);
    if (cleanupDialog()?.decision?.row.id === row.id) continue;
    if (row.busy || row.program_stop_check?.releasing) {
      const phase = row.activity ?? row.status;
      const signature = `progress:${phase}`;
      if (seen.get(row.id) === signature) continue;
      seen.set(row.id, signature); owned.set(key, row.id);
      progress.set(row.id, bus.notify("info", row.label, true, key,
        phase === "removing" ? tr("Removing working folder…") : tr("Checking working folder…"),
        { busy: true, dismissible: false }));
      continue;
    }
    if (!row.notice) { seen.delete(row.id); continue; }
    const remove = row.status === "kept" && row.program_stop_check?.can_review === true;
    const signature = `${remove}\n${row.notice}\n${row.restore?.archive_id ?? ""}`;
    if (seen.get(row.id) === signature) continue;
    seen.set(row.id, signature);
    owned.set(key, row.id);
    const warning = { key, id: row.id, remove, restore: row.restore,
      text: remove ? tr("Working folder kept. Review it before removal.") : row.notice,
      review: () => remove ? openFolderRemoval(row.id) : openCleanup(row.id) };
    if (remove) void afterRelease(row, warning, signature);
    else publish(warning);
  }
}

/** Uses the same exact archive writer as the Archive view; never retries removal. */
export async function restoreCleanup(source: RestoreSource): Promise<void> {
  const key = keyOf(source);
  if (restoring().has(key)) return;
  const warning = warnings.get(key);
  setRestoring((old) => new Set(old).add(key));
  try {
    const outcome = await bridge.terminationCleanupRestore(source);
    if (outcome.outcome !== "done") throw new Error(outcome.detail);
    owned.delete(key); warnings.delete(key);
    bus.notify("info", "", false, key, tr("Session restored"));
    await refreshCleanup();
    if (!cleanup().rows.length) closeCleanup();
  } catch (error) {
    bus.notify("error", errorText(error), true);
    // The refusal must not evict its recovery notice at the notice cap.
    if (warning) publish(warning);
  } finally {
    setRestoring((old) => { const next = new Set(old); next.delete(key); return next; });
  }
}

/** Called once for the original action outcome, including rows beyond the cap. */
export async function reportCleanup(outcome: Extract<Outcome, { outcome: "done" }>, row: Pick<ActionRow, "computer" | "name" | "runId" | "conversationId">, prompt = true, reviewRoot?: string) {
  const report = outcome.cleanup;
  if (!report || !["kept", "unconfirmed"].includes(report.status)) return;
  await refreshCleanup();
  syncCleanupNotices();
  const captured = outcome.cleanup_capture;
  const exact = captured?.id ? cleanup().rows.find((r) => r.id === captured.id) : undefined;
  if (exact) {
    // A native "review" row requires a matching, unowned archive receipt.
    // Present only that row and never carry consent across the stop.
    if (reviewRoot && prompt && report.status === "kept" && exact.status === "review"
        && exact.can_remove_anyway && !exact.busy && !cleanup().busy
        && exact.path === reviewRoot && report.path === reviewRoot && exact.source?.computer === row.computer
        && exact.source.name === row.name && exact.source.run_id === row.runId && exact.source.conversation_id === row.conversationId
        && !cleanup().rows.some(r => r.status === "unknown" && r.folder_key === exact.folder_key)
        && !cleanupDialog() && !document.querySelector?.("dialog[open]")) {
      const key = sessionNoticeKey(row.computer, row.name);
      bus.clearNotice(key);
      warnings.delete(key);
      openFolderRemoval(exact.id);
      return;
    }
    // Ask once for the just-archived folder. Restored notices, a batch
    // review and unknown results never trigger a new operation on display.
    if (!reviewRoot && prompt && report.status === "kept" && exact.status === "kept" && exact.local_files
        && exact.can_check && !exact.busy && !exact.can_force && !exact.program_stop_check
        && exact.path === report.path && exact.source?.computer === row.computer && exact.source.name === row.name
        && !cleanup().busy && !cleanup().rows.some((r) => r.ready || r.status === "unknown" && r.folder_key === exact.folder_key)
        && !cleanupDialog() && !document.querySelector?.("dialog[open]")) {
      const key = sessionNoticeKey(row.computer, row.name);
      bus.clearNotice(key);
      warnings.delete(key);
      openCleanup(exact.id, true);
      const revision = cleanup().revision;
      await checkCleanup(exact.id);
      if (cleanupDialog()?.decision?.row.id === exact.id && cleanup().revision === revision) openCleanup(exact.id);
    }
    return;
  }
  const key = sessionNoticeKey(row.computer, row.name);
  publish({ key, text: captured?.notice ?? tr("Working folder kept for review."), restore: captured?.restore,
    review: async () => {
      const { openWorktreeReview } = await import("./worktreeCleanup");
      await openWorktreeReview(row.computer, report.common_dir, report.path, document.activeElement instanceof HTMLElement ? document.activeElement : undefined);
    },
  });
}

/** A review-row Restore shares the notice's writer and busy state. */
export function restoreCleanupRow(row: CleanupRow) { return row.restore ? restoreCleanup(row.restore) : Promise.resolve(); }

export function clearCleanupNotices() {
  for (const notice of progress.values()) bus.dismiss(notice);
  progress.clear();
  for (const key of warnings.keys()) bus.clearNotice(key);
  warnings.clear(); owned.clear(); seen.clear();
}
