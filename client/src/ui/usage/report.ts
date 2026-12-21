// Display order is also the wire order. Reasoning is a subset of Output.
export const dimensions = ["account", "session", "project", "machine", "provider", "model"] as const;
export type Dimension = (typeof dimensions)[number];
export type Category = 0 | 1 | 2 | 3 | 4;
export const categories: Category[] = [0, 1, 2, 3, 4];
export type Count = number | null;
export type Fact = [number, string, string, string, string, Count, Count, Count, Count, Count, Count, Count?, string?];
export interface Status {
  epoch: string;
  daily: boolean;
  enabled: boolean;
  days: number;
  retention: number;
  mib: number;
  bytes: number;
  entries: number;
  now: number;
  first?: number;
  last?: number;
  since?: number;
  trimmed?: number;
  salt?: string;
}
export type Outcome = "ok" | "duplicate" | "unavailable" | "limit";
export interface Source {
  host: string;
  state: Outcome;
  enabled?: boolean;
  days?: number;
  trimmed?: number;
  entries?: number;
}
export interface Coverage extends Omit<Status, "daily" | "retention" | "mib" | "bytes"> {
  machine_id?: string | null;
  sources?: Source[];
  limits?: import("./forecast").LimitProfile[];
}
export interface Page extends Omit<Coverage, "limits"> {
  rows: Fact[];
  next?: unknown;
  evicted?: number;
}
export interface Label {
  // An index into the UI's transient account readings. No credentials or
  // account identities travel back with the worker's aggregation.
  slot?: number;
  profile?: string;
  auth?: "oauth_token" | "oauth" | "api_key" | "chatgpt";
  original?: string;
  id: string;
  name: string;
  agent?: string;
  machine?: string;
  project?: string;
  account?: string;
  mark?: string;
  color?: string;
}
export interface Names {
  session: Map<string, Label>;
  account: Map<string, Label>;
  project: Map<string, Label>;
  machine: string;
  machines?: Map<string, string>;
}
export type Group = Dimension | "component";
export type Filters = Partial<Record<Group, string[]>>;
export interface Query {
  time: number[];
  interval: import("./time").Interval;
  focus: number;
  group: Dimension;
  color: "component" | "session" | "account" | "machine";
  filters: Filters;
  page: number;
  search: string;
  sort: string;
  desc: boolean;
  facet: Group;
  find: string;
  selected: boolean;
  choices: string[];
  offset: number;
  unknown: string;
  unassigned: string;
  aliases?: Record<string, string>;
}
export interface Sum {
  total: number;
  parts: Count[];
  reason: Count;
  covered: number;
}
export interface Entry extends Sum {
  label: Label;
}
export interface Result {
  color: Query["color"];
  machineCount: number;
  limitSlots: number[];
  total: Sum;
  full: Sum;
  top?: Entry;
  unassigned: number;
  bins: Count[][];
  legend: { label: Label; value: Count }[];
  groups: Entry[];
  groupCount: number;
  choices: Label[];
  optionCount: number;
  other: boolean;
}
const zero = (): Sum => ({ total: 0, parts: [null, null, null, null, null], reason: null, covered: 0 });
function add(n: Count, v: number) {
  const total = (n ?? 0) + v;
  if (!Number.isSafeInteger(total) || v < 0) throw Error("Invalid token sum");
  return total;
}
function merge(dest: Sum, src: Sum) {
  dest.total = add(dest.total, src.total);
  src.parts.forEach((v, i) => {
    if (v != null) dest.parts[i] = add(dest.parts[i], v);
  });
  if (src.reason != null) dest.reason = add(dest.reason, src.reason);
  dest.covered = add(dest.covered, src.covered);
}
function tally(map: Map<string, Sum>, id: string, value: Sum) {
  let entry = map.get(id);
  if (!entry) map.set(id, (entry = zero()));
  merge(entry, value);
}
const key = (f: Fact, k: Dimension, names: Names) => {
  switch (k) {
    case "account":
      return f[3];
    case "session":
      return f[2];
    case "project":
      return names.session.get(f[2])?.project ?? "";
    case "model":
      return f[4];
    case "provider":
      return f[1];
    case "machine":
      return f[12] ?? names.machine;
  }
};
export const tableSize = 20,
  optionSize = 8;

const search = (names: Names, l: Label, term: string) =>
  !term ||
  [l.name, l.original, l.profile, l.agent, l.machine, names.project.get(l.project ?? "")?.name]
    .join(" ")
    .toLowerCase()
    .includes(term.trim().toLowerCase());

export const providers: Record<string, string> = {
  codex: "Codex",
  claude: "Claude",
  agy: "Antigravity",
  kimi: "Kimi",
  dsh: "DeepSeek",
  qwen: "Qwen Code",
  hermes: "Hermes",
  opencode: "OpenCode",
};
export function accountName(label: Label, aliases?: Query["aliases"]): Label {
  const name = label.original ?? label.name;
  const alias = aliases?.[label.id];
  if (alias) return { ...label, original: name, name: alias };
  return label.original ? { ...label, original: undefined, name } : label;
}

function identity(names: Names, q: Query, k: Group, id: string, agent?: string): Label {
  if (k === "component") return { id, name: id };
  if (k === "provider") return { id, name: providers[id] || id, agent: id };
  if (k === "machine") return { id, name: names.machines?.get(id) || id };
  if (k === "account" && !id) return { id, name: q.unassigned };
  const known = k === "account" || k === "session" || k === "project" ? names[k].get(id) : undefined;
  if (k === "account") {
    const suffix = id.slice(id.lastIndexOf(":") + 1).slice(0, 7);
    const label = known ?? {
      id,
      name: ((agent && providers[agent]) || q.unknown) + " " + suffix,
      agent,
      machine: names.machines?.get(id.split(":")[0]),
    };
    return accountName(label, q.aliases);
  }
  const anonymous = k === "session";
  return (
    known ?? {
      id,
      name: !id ? q.unknown : anonymous ? q.unknown + " " + id.slice(id.lastIndexOf(":") + 1).slice(0, 7) : id,
      agent: id ? agent : undefined,
      machine: anonymous ? names.machines?.get(id.split(":")[0]) : undefined,
    }
  );
}

// One snapshot per worker. Only the current sorted table and one facet
// index survive. Picker edits, text searches and paging never retally facts.
export function snapshot(facts: Fact[], names: Names) {
  let groupKey = "",
    optionKey = "";
  let result: ReturnType<typeof aggregate>;
  let options: Label[] = [];
  return (q: Query): Result => {
    const scope = JSON.stringify([q.time, q.unknown, q.unassigned, q.aliases]);
    const current = JSON.stringify([scope, q.group, q.sort, q.desc, q.focus, q.filters, q.color]);
    if (groupKey !== current) {
      result = aggregate(facts, names, q);
      groupKey = current;
    }
    const facet = q.facet;
    if (optionKey !== scope + facet) {
      const ids = new Map<string, Label>();
      if (facet !== "component")
        for (const f of facts) {
          if (f[0] < q.time[0] || f[0] >= q.time[q.time.length - 1]) continue;
          const id = key(f, facet, names);
          if (!ids.has(id))
            ids.set(
              id,
              identity(
                names,
                q,
                facet,
                id,
                facet === "model" || facet === "session" || facet === "account" ? f[1] : undefined,
              ),
            );
        }
      options = [...ids.values()].sort((a, b) => a.name.localeCompare(b.name) || a.id.localeCompare(b.id));
      optionKey = scope + facet;
    }
    const picked = new Set(q.choices);
    const choices =
      q.selected || q.find
        ? options.filter((l) => (!q.selected || picked.has(l.id)) && search(names, l, q.find))
        : options;
    const rows = q.search ? result.groups.filter((g) => search(names, g.label, q.search)) : result.groups;
    return {
      ...result,
      groups: rows.slice(q.page, q.page + tableSize),
      groupCount: rows.length,
      choices: choices.slice(q.offset, q.offset + optionSize),
      optionCount: choices.length,
    };
  };
}

export function project(facts: Fact[], names: Names, q: Query) {
  return snapshot(facts, names)(q);
}

function aggregate(facts: Fact[], names: Names, q: Query) {
  const limitSlots = new Set<number>();
  const full = zero(),
    total = zero(),
    bins: Sum[] = q.time.slice(1).map(zero);
  const selected = new Set(q.filters.component ?? []);
  const scope = dimensions.flatMap((k) => (q.filters[k]?.length ? [{ k, ids: new Set(q.filters[k]) }] : []));
  const matches = new Map<string, Sum>(),
    sessions = new Map<string, Sum>(),
    series = new Map<string, Sum>();
  const machines = new Set<string>();
  const seriesBins = bins.map(() => new Map<string, Sum>());
  const models = new Map<string, string>();
  const label = (k: Group, id: string): Label => identity(names, q, k, id, models.get(id));
  let unassigned = 0,
    other = false;
  for (const f of facts) {
    if (f[0] < q.time[0] || f[0] >= q.time[q.time.length - 1]) continue;
    if (f[4]) models.set(f[4], f[1]);
    models.set(f[2], f[1]);
    if (f[3]) models.set(f[3], f[1]);
    if (f[10] != null) other = true;
    if (scope.some(({ k, ids }) => !ids.has(key(f, k, names)))) continue;
    let lo = 0,
      hi = bins.length;
    while (lo + 1 < hi) {
      const mid = (lo + hi) >> 1;
      if (f[0] < q.time[mid]) hi = mid;
      else lo = mid;
    }
    const include = q.focus < 0 || lo === q.focus;
    const sum = zero();
    for (const i of categories) {
      const n = f[i === 4 ? 10 : i + 5] as Count;
      if (n == null) continue;
      if (include) {
        full.parts[i] = add(full.parts[i], n);
        full.total = add(full.total, n);
      }
      if (selected.size && !selected.has(String(i))) continue;
      sum.total = add(sum.total, n);
      sum.parts[i] = n;
    }
    if (include && f[9] != null) {
      full.reason = add(full.reason, f[9]);
      full.covered = add(full.covered, f[11] ?? f[6] ?? 0);
      if (sum.parts[1] != null) {
        sum.reason = f[9];
        sum.covered = f[11] ?? f[6] ?? 0;
      }
    }
    if (!sum.parts.some((n) => n != null)) continue;
    const slot = names.account.get(f[3])?.slot;
    if (slot !== undefined) limitSlots.add(slot);
    merge(bins[lo], sum);
    // Focus narrows the totals and legend, but the chart still shows the entire range.
    if (sum.total > 0) machines.add(key(f, "machine", names));
    if (q.color !== "component" && (q.color !== "machine" || sum.total > 0)) {
      const id = key(f, q.color, names);
      tally(series, id, sum);
      tally(seriesBins[lo], id, sum);
    }
    if (!include) continue;
    if (!f[3]) unassigned = add(unassigned, sum.total);
    merge(total, sum);
    tally(sessions, f[2], sum);
    tally(matches, key(f, q.group, names), sum);
  }
  const bySize = (a: [string, Sum], b: [string, Sum]) => b[1].total - a[1].total || a[0].localeCompare(b[0]);
  let top: [string, Sum] | undefined;
  for (const entry of sessions) if (!top || bySize(entry, top) < 0) top = entry;
  const colors = q.color === "machine" && machines.size < 2 ? "component" : q.color;
  const keys = [...series]
    .sort(bySize)
    .slice(0, 4)
    .map(([k]) => k);
  const data = seriesBins.map((m, i) => {
    if (colors === "component") return bins[i].parts;
    const values: Count[] = keys.map((k) => m.get(k)?.total ?? null);
    if (series.size > 4) values.push(bins[i].total - values.reduce<number>((s, n) => s + (n ?? 0), 0));
    return values;
  });
  const legend =
    colors === "component"
      ? full.parts.map((value, i) => ({ label: label("component", String(i)), value }))
      : [...keys, ...(series.size > 4 ? ["others"] : [])].map((k, i) => ({
          label: label(colors, k),
          value: data.reduce<Count>(
            (s, b, j) => ((q.focus >= 0 && q.focus !== j) || b[i] == null ? s : add(s, b[i]!)),
            null,
          ),
        }));
  const get = (g: Entry) => (q.sort === "total" ? g.total : (g.parts[Number(q.sort)] ?? -1));
  const rows = [...matches]
    .map(([id, v]) => ({ label: label(q.group, id), ...v }))
    .sort(
      (a, b) =>
        (q.desc ? -1 : 1) * (q.sort === "name" ? a.label.name.localeCompare(b.label.name) : get(a) - get(b)) ||
        a.label.id.localeCompare(b.label.id),
    );
  return {
    color: colors,
    machineCount: machines.size,
    limitSlots: [...limitSlots],
    total,
    full,
    top: top ? { label: label("session", top[0]), ...top[1] } : undefined,
    unassigned,
    other,
    bins: data,
    legend,
    groups: rows,
  };
}
