import type { Account, AccountsView, GpuMetrics, MachineMeta } from "../../types";
import type { Connection } from "../../store/overview";
import { dayTime, severest, windowsAt, type Tone } from "../lib/usage";
import { tr } from "../../i18n";

// Pure texts and levels of the Overview cards (DashboardPage.cpp:29-138,
// 255-279, 341-360), with the owner's round 7-8 choices: percentages are the
// main figures and the sample time shows only when it is not current.

export type Level = "unknown" | "normal" | "warning" | "critical";

/** updateLoadBar (DashboardPage.cpp:60-71): unknown without a live stream or a sample. */
export function level(percent: number | undefined, fresh: boolean): Level {
  if (!fresh || percent === undefined || !Number.isFinite(percent) || percent < 0) return "unknown";
  return percent >= 90 ? "critical" : percent >= 70 ? "warning" : "normal";
}

export function loadTip(percent: number | undefined, fresh: boolean) {
  return percent === undefined ? tr("No sample available") : !fresh ? tr("Last known value; waiting for a fresh sample.") : tr("Orange from 70%; red from 90%.");
}

const GIB = 1024 ** 3;
const MIB = 1024 ** 2;
/** DashboardPage.cpp:29-34. */
export const bytes = (value: number) => (value >= GIB ? `${(value / GIB).toFixed(1)} GiB` : `${(value / MIB).toFixed(0)} MiB`);

export interface Figure { value: string; percent?: number; detail: string; tip: string }

export function gpuFigure(gpu: GpuMetrics): Figure {
  const percent = gpu.utilization_percent ?? undefined;
  return { value: percent === undefined ? "—" : `${Math.round(percent)}%`, percent, detail: gpu.name, tip: gpu.name };
}

export function vramFigure(gpu: GpuMetrics): Figure {
  const used = gpu.memory_used_bytes;
  const total = gpu.memory_total_bytes;
  if (used == null || total == null || total <= 0) {
    return { value: "—", detail: tr("Memory unavailable"), tip: gpu.name };
  }
  const percent = (100 * used) / total;
  return { value: `${Math.round(percent)}%`, percent, detail: tr("%1 of %2", bytes(used), bytes(total)), tip: gpu.name };
}

/** No metrics at all: an older hgs, or no card. */
const noMetrics = (meta?: MachineMeta) =>
  !meta || (meta.metrics.sampled_at === null && meta.metrics.cpu_state === null && meta.metrics.cpu_percent === null);

/**
 * Task 72 (F2): no metrics yet because the computer is still connecting (or
 * its machine data has not arrived): the card reads, it does not say an
 * update is needed or that memory is unavailable.
 */
export const metricsLoading = (meta: MachineMeta | undefined, c: Pick<Connection, "tile" | "fresh">) =>
  (c.tile === "connecting" || (!meta && c.fresh)) && noMetrics(meta);

export function cpuFigure(meta: MachineMeta | undefined, loading = false): Figure {
  const m = meta?.metrics;
  if (m && m.cpu_percent !== null) {
    return {
      value: `${Math.round(m.cpu_percent)}%`,
      percent: m.cpu_percent,
      detail: tr("%1 cores, load %2", m.cpu_count ?? 0, (m.load_1 ?? 0).toFixed(2)),
      tip: tr("Average CPU use over the last %1 seconds, across all logical cores.", (m.cpu_interval_seconds ?? 0).toFixed(1)),
    };
  }
  if (loading) return { value: "—", detail: tr("Reading metrics…"), tip: tr("Waiting for the computer's first sample.") };
  const detail = noMetrics(meta) ? tr("Update hgs for metrics") : m?.cpu_state === "unavailable" ? tr("CPU metrics unavailable") : tr("Waiting for second sample");
  return { value: "—", detail, tip: tr("CPU use needs two samples. Refresh again after a moment.") };
}

export function memoryFigure(meta: MachineMeta | undefined, loading = false): Figure {
  const m = meta?.metrics;
  const total = m?.memory_total_bytes ?? 0;
  const used = m?.memory_used_bytes;
  const tip = meta?.platform === "macos"
    ? tr("App, wired and compressed memory. Reclaimable file cache is excluded.")
    : tr("Total memory minus available memory, including reclaimable cache.");
  if (total <= 0 || used == null || used > total || used < 0) return { value: "—", detail: loading ? tr("Reading metrics…") : tr("Memory unavailable"), tip };
  const percent = (100 * used) / total;
  return { value: `${Math.round(percent)}%`, percent, detail: tr("%1 of %2", bytes(used), bytes(total)), tip };
}

export function machineFigures(meta?: MachineMeta): Array<Figure & { label: string }> {
  const m = meta?.metrics;
  const gpu = m?.gpu_percent;
  const total = m?.vram_total_bytes, used = m?.vram_used_bytes;
  const vram = !m?.gpu_shared_memory && total && total > 0 && used != null && used >= 0 && used <= total ? 100 * used / total : undefined;
  const percent = gpu != null && gpu >= 0 && gpu <= 100 ? gpu : undefined;
  const text = (value?: number) => value === undefined ? "—" : Math.round(value) + "%";
  return [
    { label: "CPU", ...cpuFigure(meta) },
    { label: tr("RAM"), ...memoryFigure(meta) },
    { label: "GPU", value: text(percent), percent, detail: "", tip: percent === undefined ? tr("No sample available") : tr("GPU utilization") },
    { label: "VRAM", value: m?.gpu_shared_memory ? tr("Shared") : text(vram), percent: vram,
      detail: vram === undefined ? "" : tr("%1 of %2", bytes(used!), bytes(total!)),
      tip: m?.gpu_shared_memory ? tr("This GPU shares system memory. See RAM.") : vram === undefined ? tr("No sample available") : tr("Video memory") },
  ];
}

export function sampleTime(meta?: MachineMeta) {
  const at = meta?.metrics.sampled_at;
  return at && at > 0 ? tr("Last sample %1", dayTime(at, true)) : tr("No sample yet");
}

/** Allow five missed fast samples. Older hosts retain their 60 s grace period. */
export function sampleNote(meta: MachineMeta | undefined, c: Connection, now: number): string {
  const at = meta?.metrics.sampled_at ?? null;
  if (metricsLoading(meta, c)) return "";
  const expiry = meta?.metrics.dashboard_interval_ms === 2000 ? 10 : 60;
  if (c.fresh && at !== null && at > 0 && now - at < expiry) return "";
  return sampleTime(meta);
}

export const sampleTip = (c: Connection) =>
  c.fresh ? tr("Last known value; waiting for a fresh sample.") : tr("Last known values. This machine is unavailable or has not replied recently.");

export const sessionsLabel = (sessions: number, attention: number) =>
  `${sessions === 1 ? tr("1 session") : tr("%1 sessions", sessions)}${attention ? tr(", %1 need attention", attention) : ""}`;

/** The card's identity line (DashboardPage.cpp:263-265). */
export function accountIdentity(a: Account): string {
  const identity = a.usage.identity;
  let text = identity.email || identity.name;
  if (identity.plan) text += `${text ? " / " : ""}${identity.plan}`;
  return text || (a.installed ? "" : tr("Agent not installed"));
}

/** The stripe: the pace tone of the current windows (AccountUsage::severest), grey without one. */
export function accountTone(a: Account, now: number, windows = windowsAt(a.usage.windows, now)): Tone | "none" {
  return severest(windows) ?? "none";
}

/** The Accounts section's text when it shows no card (DashboardPage.cpp:314, 360). */
export function accountsNote(view: AccountsView): string | undefined {
  if (!view.snapshot && !view.accounts.length) return tr("Loading accounts…");
  if (view.overview.length) return undefined;
  return view.loading ? tr("Loading account details…") : tr("Open Manage accounts to view or set up accounts.");
}
