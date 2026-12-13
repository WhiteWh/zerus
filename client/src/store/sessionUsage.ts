import { batch, createSignal } from "solid-js";
import * as bridge from "../bridge";
import { emptyUsage, type SessionUsageRef, type Usage } from "../types";

// The selected session's account snapshot. The screens worker owns bounded
// reads and the five-minute refresh; this store only follows its current view.
const [snapshot, setSnapshot] = createSignal<Usage>(emptyUsage());
let target: SessionUsageRef | null = null;
let provider = "";
// Only the footer may paint a previous meter while the selected run is
// loading. Recovery, warnings and account navigation use the new run alone.
type Meter = Pick<Usage, "windows" | "checked_at">;
const meters = new Map<string, Meter>();
const [preview, setPreview] = createSignal<Meter>();
let meterKey = "";
let profileId = "";
let sequence = 0;
let listening: (() => void) | undefined;

function rememberMeter(next: Usage) {
  if (!meterKey) return;
  if (next.status === "loading" && !next.refresh_error && !next.offline && !next.windows.length) return;
  setPreview(undefined);
  meters.delete(meterKey);
  if (next.provider !== provider || next.id !== profileId || next.status !== "ok"
      || next.refresh_error || next.offline || !next.windows.length || !next.checked_at) return;
  meters.set(meterKey, { windows: next.windows.slice(0, 2), checked_at: next.checked_at });
  if (meters.size > 32) meters.delete(meters.keys().next().value!);
}

async function pull(force: boolean): Promise<void> {
  const mine = target;
  const request = ++sequence;
  try {
    const next = await bridge.sessionUsage(mine, force);
    if (request === sequence && target === mine) {
      // A choice can take a read to settle. Keep its menu mounted and focused
      // while the new quota is loading, without retaining any old meters.
      batch(() => {
        rememberMeter(next);
        setSnapshot(previous => next.refreshing && !next.plan_keys && previous.plan_keys
          ? { ...next, plan_keys: previous.plan_keys } : next);
      });
    }
  } catch {
    if (request === sequence && target === mine) {
      meters.delete(meterKey);
      batch(() => {
        setPreview(undefined);
        setSnapshot((previous) => ({ ...previous, refreshing: false, refresh_error: true }));
      });
    }
  }
}

/** Follows a live session, or null while its strip is hidden. A new run gets no old data. */
export function followSessionUsage(next: SessionUsageRef | null, agent = "", profile?: { id: string; home: string }): void {
  // Codex and Kimi quota windows follow the recorded profile. A Claude
  // credential or OpenCode plan can change independently of that profile.
  const key = next && profile?.id && profile.home && !next.plan_key && (agent === "codex" || agent === "kimi")
    ? JSON.stringify([next.host, agent, profile.id, profile.home]) : "";
  // Renders of the same binding keep its snapshot and any open limit popover.
  const same = provider === agent && (target === next || (!!target && !!next
    && target.host === next.host && target.name === next.name && target.run_id === next.run_id));
  if (same && target?.plan_key === next?.plan_key && meterKey === key) return;
  target = next;
  provider = agent;
  meterKey = key;
  profileId = profile?.id ?? "";
  if (!next) meters.clear();
  batch(() => {
    setPreview(meters.get(key));
    setSnapshot(previous => same ? { ...emptyUsage(provider), plan_keys: previous.plan_keys } : emptyUsage(provider));
  });
  void pull(same);
}

/** Refresh usage shares a read already in flight; it never repeats one. */
export async function refreshSessionUsage(force = true): Promise<void> {
  await pull(force);
}

export const sessionUsage = (): Usage => snapshot();
/** Never extend the native five-minute freshness interval. */
export function footerUsage(now: number): Usage {
  const live = snapshot(), sample = preview();
  if (!sample?.checked_at || now - sample.checked_at >= 300 || live.status !== "loading"
      || live.windows.length || live.offline || live.refresh_error) return live;
  return { ...live, ...sample, seeded: true };
}

export const sessionUsageTarget = (): SessionUsageRef | null => target;

/** Subscribes only while the session usage strip is mounted, so tests and headless
 * stores do not need an event bridge. */
export function startSessionUsage(): void {
  if (listening) return;
  listening = bridge.onSessionUsage(() => {
    if (target) void pull(false);
  });
}

export function stopSessionUsage(): void {
  listening?.();
  listening = undefined;
}
