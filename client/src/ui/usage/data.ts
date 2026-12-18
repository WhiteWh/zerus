import { report } from "./api";
import { untrack } from "solid-js";
import { catalog } from "../../store/catalog";
import { machineCards } from "../../store/machines";
import { groupOf, grouping } from "../../store/organization";
import { accountFiltersView } from "../../bridge";
import { accountsPage } from "../../store/accounts";
import { limitProfile, type LimitProfile } from "./forecast";
import { accountMark } from "../../store/accountMarks";
import { settings } from "../../store/settings";
import type { Label, Query, Result, Coverage, Source, Outcome } from "./report";
import UsageWorker from "./usage.worker?worker";

// A direct visit need not have mounted Accounts. Request only selected catalogs, without starting quota checks or subscribing to the Accounts screen.
async function scopedAccounts(hosts: string[], stopped: () => boolean) {
  const cached = accountsPage().accounts;
  const warm = hosts.every((h) => cached.some((a) => a.members.some((m) => m.host === h)));
  try {
    // Read the hub's current limits even if a previous screen left behind
    // an older snapshot. A warm catalog never triggers a provider inspect.
    let view = await accountFiltersView(!warm, hosts);
    for (let i = 0; i < 8 && view.catalog_loading; i++) {
      if (stopped() || hosts.every((h) => view.accounts.some((a) => a.members.some((m) => m.host === h)))) break;
      await new Promise((resolve) => setTimeout(resolve, 100));
      if (stopped()) break;
      view = await accountFiltersView(false, hosts);
    }
    return view.accounts;
  } catch {
    // Missing labels must not hide recorded totals.
    return cached;
  }
}

// No catalog subscriptions and no per-session IPC. Resolve only the IDs
// needed for a user-requested snapshot, yielding between bounded chunks.
export function loader(onResult: (r: Result, q: Query) => void, failed: () => void) {
  const worker = new UsageWorker();
  let stopped = false,
    seq = 0;
  // Coalesce bursts while an earlier aggregation is running.
  let running: Query | undefined, latest: Query | undefined;
  const query = (q: Query) => {
    if (stopped) return;
    if (running) {
      latest = q;
      return;
    }
    running = q;
    worker.postMessage({ query: q, seq: ++seq });
  };
  let ack: ((r: Message) => void) | undefined;
  interface Message {
    meta?: Coverage & { next?: unknown };
    state: Outcome;
    remaining: number;
    failed?: boolean;
    seq: number;
    result?: Result;
  }
  function stop() {
    stopped = true;
    worker.terminate();
    ack?.({ failed: true } as Message);
    ack = undefined;
  }
  worker.onerror = () => {
    stop();
    failed();
  };
  worker.onmessage = ({ data }: MessageEvent<Message>) => {
    if (data.failed) {
      stop();
      failed();
      return;
    }
    if (data.result) {
      const completed = running;
      running = undefined;
      if (latest) {
        const next = latest;
        latest = undefined;
        query(next);
      } else if (data.seq === seq && completed) onResult(data.result, completed);
      return;
    }
    const cb = ack;
    ack = undefined;
    cb?.(data);
  };
  function send(body: object) {
    if (stopped) throw Error();
    return new Promise<Message>((resolve, reject) => {
      ack = (r) => (r.failed ? reject(Error()) : resolve(r));
      worker.postMessage(body);
    });
  }
  async function load(time: number[], machine: string, hosts = [""]): Promise<Coverage> {
    let remaining = 0;
    const sources: Source[] = [];
    const good: Coverage[] = [];
    const included = new Set<string>();
    const deadline = performance.now() + 60000;
    for (const host of hosts) {
      const expected = machineCards[host]?.machine_id || undefined;
      const label = host || machineCards[host]?.host || machine;
      let cursor: unknown;
      // token-report-v1 accepts up to 32 intervals. Windows share only
      // their boundary. Stage all pages and windows as one machine.
      let start = 0;
      const source: Source = { host: label, state: "unavailable" };
      sources.push(source);
      try {
        for (let i = 0; i < 1024; i++) {
          if (stopped || performance.now() > deadline) throw Error();
          const bins = time.slice(start, start + 33);
          const from = bins[0], until = bins[bins.length - 1];
          const more = start + bins.length < time.length;
          const page = await report(host, { action: "read", from, until, bins, cursor }, () => stopped);
          const part = await send({ page, host, machine: label, expected, bins, more });
          if (!part.meta) {
            source.state = part.state;
            break;
          }
          cursor = part.meta.next;
          if (cursor) continue;
          if (more) {
            start += bins.length - 1;
            continue;
          }
          const { enabled, days, trimmed, entries } = part.meta;
          Object.assign(source, { state: "ok", enabled, days, trimmed, entries });
          remaining = part.remaining;
          good.push(part.meta);
          included.add(host);
          break;
        }
      } catch {
        if (stopped) throw Error();
      }
      if (source.state === "unavailable") await send({ discard: true });
    }
    const limits: LimitProfile[] = [];
    const meta: Coverage = {
      epoch: "",
      now: Date.now(),
      ...(good.length === 1 ? good[0] : {}),
      limits,
      sources,
      enabled: good.some((x) => x.enabled),
      days: Math.min(30, ...good.map((x) => x.days)),
      entries: good.reduce((n, x) => n + x.entries, 0),
      first: good
        .map((x) => x.first)
        .filter(Boolean)
        .sort((a, b) => a! - b!)[0],
      last: good
        .map((x) => x.last)
        .filter(Boolean)
        .sort((a, b) => b! - a!)[0],
      trimmed: Math.max(0, ...good.map((x) => x.trimmed || 0)),
      since: Math.max(0, ...good.map((x) => x.since || 0)),
    };
    if (!remaining) return meta;
    const accounts: (Label & { host: string })[] = [];
    for (const a of await scopedAccounts([...included], () => stopped))
      for (const m of a.members) {
        if (!included.has(m.host) || !m.id) continue;
        const mark = accountMark(a, settings, m.machine);
        accounts.push({
          slot: limits.length,
          host: m.host,
          id: m.id,
          name: m.label || m.id,
          agent: m.provider,
          machine: m.machine,
          mark: mark.emoji || mark.glyph,
          color: mark.color,
        });
        limits.push(limitProfile(a, m));
      }
    for (let i = 0; i < accounts.length; i += 256) await send({ accounts: accounts.slice(i, i + 256) });
    const seen = new Set<string>();
    const headers = new Map(grouping().headers.map((h) => [h.id, h.name]));
    const length = untrack(() => catalog.order.length);
    for (let start = 0; start < length && remaining > 0; start += 256) {
      if (stopped) throw Error();
      const sessions: (Label & { host: string })[] = [],
        projects: Label[] = [];
      for (let i = start; i < Math.min(start + 256, length); i++) {
        const s = catalog.rows[catalog.order[i]];
        if (!s || !included.has(s.computer) || !s.conversationId) continue;
        const project = groupOf(s.key);
        if (!seen.has(project)) {
          seen.add(project);
          const header = headers.get(project);
          if (header) projects.push({ id: project, name: header });
        }
        sessions.push({
          host: s.computer,
          id: s.conversationId,
          agent: s.cmd,
          name: s.title || s.name,
          project,
          machine: s.machine,
        });
      }
      ({ remaining } = await send({ sessions, projects }));
    }
    return meta;
  }
  return { load, stop, query };
}
