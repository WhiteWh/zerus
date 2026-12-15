import type { FolderPreview } from "../ui/sessions/termination-offer";
import { createSignal } from "solid-js";
import * as bridge from "../bridge";
import { toast } from "./notices";
import type { Target } from "../types";
import { tr } from "../i18n";
export interface Consents { local_files: boolean; discard_changes: boolean; unchecked_processes: boolean; merged_branches: false }
export interface RestoreSource { target: Target; machine: string; archive_id: string; status: "kept" | "unconfirmed"; overflow: boolean }
export interface RetainedCapture { id: string | null; restore: RestoreSource | null; notice: string }
export type ProgramRetirement = "expired" | "source_unavailable" | "holder_unavailable" | "offer_unavailable" | "stop_unconfirmed" | "cleanup_settled" | "cleanup_unconfirmed";
export type ProgramStopResult = "request_unavailable" | "receipt_missing" | "status_unavailable" | "unconfirmed" | "complete" | "incomplete" | "refused";
export interface CleanupRow { id: string; local_files?: { changed: number; untracked: number; ignored: number }; folder_key?: string; can_dismiss?: boolean; can_remove_anyway?: boolean; sessions?: string[]; processes?: { pid: number; label: string }[]; label: string; path: string; machine: string; computer: string; branch: string; size: string; status: "removed" | "kept" | "review" | "unknown" | "ready" | "checking" | "removing" | "stopping"; reason: string; details: string; can_check: boolean; can_force?: boolean; force_revision?: number | null; program_retirement?: ProgramRetirement | null; program_stop_check?: { can_check: boolean; has_request: boolean; releasing?: boolean; can_review?: boolean }; ready: boolean; busy?: boolean; activity?: string | null; source?: Target | null; notice?: string | null; restore?: RestoreSource | null }
export interface CleanupView { revision: number; rows: CleanupRow[]; busy: boolean; cleaning?: boolean; can_clear?: boolean; removed: number; kept: number; unknown: number; required: Consents; text: string; title: string }
export interface Inspection {
  path: string; common_dir: string; files?: { path: string; status: string }[]; files_partial?: boolean;
  inspection_failed?: boolean; program_stop_result?: ProgramStopResult | null;
  changes?: { text?: string; error?: string }; comparison?: { text?: string; error?: string }; commits?: { text?: string; error?: string };
  review?: { sessions?: string[]; processes?: {pid: number; command?: string; label?: string}[]; reasons?: {code: string; message: string}[]; process_count?: number; unreadable_processes?: unknown[]; unreadable_count?: number; untracked?: number; changes?: number }; file?: { path: string; entries?: { path: string; directory: boolean; symlink: boolean }[]; next_offset?: number; binary?: boolean; text?: string; truncated?: boolean };
}
export const emptyConsents = (): Consents => ({ local_files: false, discard_changes: false, unchecked_processes: false, merged_branches: false });
export const emptyCleanup = (): CleanupView => ({ revision: 0, rows: [], busy: false, removed: 0, kept: 0, unknown: 0, required: emptyConsents(), text: "", title: "" });
const [cleanup, setCleanup] = createSignal(emptyCleanup());
const [cleanupDialog, setCleanupDialog] = createSignal<{ origin?: HTMLElement; selected?: string; manual?: string; decision?: { row: CleanupRow; revision: number } }>();
export { cleanup, cleanupDialog };
let noticeModule: Promise<typeof import("./cleanupNotices")> | undefined;
export function applyCleanup(view: CleanupView) { if (view.revision >= cleanup().revision) {
  setCleanup(view);
  if (noticeModule || view.rows.some((r) => r.notice || r.busy && r.source)) void (noticeModule ??= import("./cleanupNotices")).then((m) => m.syncCleanupNotices());
} }
let reading: Promise<void> | undefined;
let again = false;
export function refreshCleanup(): Promise<void> {
  if (reading) { again = true; return reading; }
  reading = (async () => {
    try { do { again = false; applyCleanup(await bridge.terminationCleanupView()); } while (again); }
    catch (error) { toast(tr("Working folders"), String(error), "warn", true); }
    finally { reading = undefined; }
  })();
  return reading;
}
if (bridge.inTauri()) {
  void bridge.onTerminationCleanupChanged(() => { void refreshCleanup(); }).then(() => refreshCleanup());
  void bridge.onTerminationFolderRemoved((label) => toast(tr("Folder removed"), label));
}
export function openCleanup(selected?: string, decide = false) {
  const view = cleanup();
  const row = decide && view.rows.find((row) => row.id === selected);
  const decision = row && row.local_files ? { row, revision: view.revision } : undefined;
  setCleanupDialog({ selected, decision, origin: document.activeElement instanceof HTMLElement ? document.activeElement : undefined });
}
/** The toast opens a new native review for this row. It carries no consent. */
export function openFolderRemoval(id: string) {
  const row = cleanup().rows.find(row => row.id === id);
  if (!row || row.busy || !(row.status === "kept" && row.program_stop_check?.can_review
    || row.status === "review" && row.can_remove_anyway)) return;
  setCleanupDialog({ selected: id, manual: id, origin: document.activeElement instanceof HTMLElement ? document.activeElement : undefined });
}
export const closeCleanup = () => setCleanupDialog(undefined);
// Share only a pending read for the same retained row and revision. A later
// Check again always gets fresh evidence. Results never authorize removal.
const stopInspections = new Map<string, Promise<Inspection>>();
export function inspectStop(id: string) {
  const key = JSON.stringify([id, cleanup().revision]);
  const pending = stopInspections.get(key);
  if (pending) return pending;
  const read = bridge.terminationCleanupInspect(id, "", 0, true).finally(() => stopInspections.delete(key));
  stopInspections.set(key, read);
  return read;
}
async function update(call: Promise<CleanupView>) { try { applyCleanup(await call); } catch (error) { toast(tr("Working folders"), String(error), "warn", true); } }
export const checkCleanup = (id: string) => update(bridge.terminationCleanupCheck(id));
export const removeCleanup = (consents: Consents) => update(bridge.terminationCleanupRemove(cleanup().revision, consents));
/** Clears only natively settled results; closing the review never calls this. */
export async function clearCleanupResults() { try { applyCleanup(await bridge.terminationCleanupKeep(cleanup().revision)); (await import("./cleanupNotices")).syncCleanupNotices(); } catch (error) { toast(tr("Working folders"), String(error), "warn", true); } }

/** Presentation only: every member retains its original opaque action handle. */
export interface CleanupFolder { key: string; rows: CleanupRow[]; primary: CleanupRow; status: CleanupRow["status"]; sources: Target[] }
const statusOrder: CleanupRow["status"][] = ["removed", "ready", "kept", "review", "checking", "removing", "stopping", "unknown"];
export function groupCleanupRows(rows: CleanupRow[]): CleanupFolder[] {
  const folders = new Map<string, CleanupRow[]>();
  for (const row of rows) {
    const key = row.folder_key || (row.path ? JSON.stringify([row.computer, row.path]) : row.id);
    const members = folders.get(key) ?? []; members.push(row); folders.set(key, members);
  }
  const priority = (r: CleanupRow) => r.busy ? 100 : r.can_force ? 90 : r.can_dismiss === false ? 80 : r.status === "unknown" ? 70 : r.ready ? 60 : 0;
  return [...folders].map(([key, members]) => ({ key, rows: members,
    primary: members.reduce((best, r) => priority(r) > priority(best) ? r : best),
    status: members.reduce((status, r) => statusOrder.indexOf(r.status) > statusOrder.indexOf(status) ? r.status : status, members[0].status),
    sources: members.flatMap((r) => r.source ? [r.source] : []).filter((source, i, all) => all.findIndex((s) => s.computer === source.computer && s.name === source.name && s.run_id === source.run_id) === i),
  }));
}
export const dismissCleanup = (id: string) => update(bridge.terminationCleanupDismiss(id, cleanup().revision));

export interface ManualCleanupView extends FolderPreview { confirmation: string; launch_owned: boolean; path: string; computer: string; branch: string; size: string; process_count: number; required: Consents; ready: boolean; reason: string; sessions: string[]; processes: {pid: number; label: string}[] }
