import { trNoop, tr } from "../../../i18n";

export interface Histogram { counts: number[]; count: number; sum: number }
export interface Waits { observed: number; complete: boolean }
export interface ProviderLine { provider: string; partial: boolean | null; unsupported: string[] | null }
export interface ComputerReport {
  route: string; current: boolean; generated_at: number; revision: number; start: number | null; end: number | null;
  partial: boolean; gaps: string[]; unsupported: string[]; collecting: boolean; error: string; waits: Waits | null;
  providers: ProviderLine[];
}
export interface SpeechTotals { counters: Record<string, number>; error_codes: Record<string, number> }
export interface VoiceReport {
  route: string; error: string;
  read: { current: boolean; enabled: boolean; totals: SpeechTotals; identified: boolean } | null;
}
export interface Report {
  from: string; through: string; routes: number; present: number; totals: Record<string, number>;
  work: Histogram | null; peer_limit: boolean; missing: { route: string; error: string }[];
  computers: ComputerReport[]; voice: VoiceReport[]; buckets: number;
}
export interface Row {
  date: string; route: string; provider: string; producer: string; current: boolean;
  counters: Record<string, number>; histograms: Record<string, Histogram>;
}

export const PROVIDERS = ["codex", "claude", "kimi", "dsh", "opencode", "other"];
export const COUNTERS = [
  "turn_started", "turn_completed", "turn_interrupted", "work_ms", "approval_wait_ms", "input_wait_ms",
  "approval_requested", "approval_resolved", "input_requested", "input_resolved", "delivery_submitted",
  "delivery_failed", "delivery_uncertain", "recovery_attempt", "recovery_succeeded", "recovery_exhausted",
  "failure_authentication", "failure_rate_limit", "failure_quota", "failure_policy", "failure_network",
  "failure_service", "failure_unknown", "input_tokens", "output_tokens", "cache_tokens", "reasoning_tokens",
];
export const SPEECH_COUNTERS = ["submitted", "completed", "failed", "cancelled", "uncertain", "audio_ms", "queue_ms", "processing_ms"];
export const THIS_COMPUTER = trNoop("This computer");

/** QLocale().toString(n, 'f', decimals), or of a whole number. */
export function localNumber(n: number, decimals = 0, locale?: string): string {
  return new Intl.NumberFormat(locale, { minimumFractionDigits: decimals, maximumFractionDigits: decimals }).format(n);
}

export function displayRoute(route: string): string {
  return route === "" ? tr(THIS_COMPUTER) : route;
}

/** Keep short queue and processing times distinct from a measured zero. */
export function measure(values: Record<string, number>, key: string, locale?: string): string {
  if (!(key in values)) return tr("Unavailable");
  const n = values[key];
  if (key.endsWith("_ms")) {
    if (n < 1000) return tr("%1 ms", localNumber(n, 0, locale));
    if (n < 60_000) return tr("%1 s", localNumber(n / 1000, 2, locale));
    return tr("%1 min", localNumber(n / 60000, 2, locale));
  }
  return localNumber(Math.trunc(n), 0, locale);
}

const pad = (n: number, width = 2) => String(n).padStart(width, "0");

/** Seconds since the epoch as `yyyy-MM-dd HH:mm:ss UTC`. */
export function timeText(seconds: number | null): string {
  if (seconds === null) return tr("Unknown");
  const t = new Date(Math.trunc(seconds * 1000));
  return `${pad(t.getUTCFullYear(), 4)}-${pad(t.getUTCMonth() + 1)}-${pad(t.getUTCDate())} ${pad(t.getUTCHours())}:${pad(t.getUTCMinutes())}:${pad(t.getUTCSeconds())} UTC`;
}

/** The default range: the last 30 UTC days through today. */
export function defaultRange(nowMs: number): { from: string; through: string } {
  const day = (ms: number) => new Date(ms).toISOString().slice(0, 10);
  return { from: day(nowMs - 29 * 86_400_000), through: day(nowMs) };
}

