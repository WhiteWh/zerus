import { providers, type Fact, type Page, type Outcome } from "./report";
const hash = /^[a-f0-9]{64}$/;
const uuid = /^[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}$/;
const valid = (v: unknown) => Number.isSafeInteger(v) && Number(v) >= 0;
const cap = 131072;

// A failed continuation never leaks a prefix into the total. Only a
// complete route can claim its machine ID, so another alias may recover it.
export class Fleet {
  facts: Fact[] = [];
  machines = new Map<string, string>();
  private stage: Fact[] = [];
  private first?: Omit<Page, "rows">;

  discard() {
    this.first = undefined;
    this.stage = [];
  }

  accept(
    raw: string,
    bins: number[],
    host: string,
    expected?: string,
    more = false,
  ): {
    state: Outcome;
    meta?: Omit<Page, "rows">;
    remaining?: number;
  } {
    try {
      const { rows, ...page }: Page = JSON.parse(raw);
      const id = page.machine_id ?? (host ? "" : "local");
      if ((id !== "local" || host) && (typeof id !== "string" || !uuid.test(id) || /^0[-0]*$/.test(id))) throw Error();
      if (expected && id !== expected) throw Error();
      if (this.machines.has(id)) {
        this.discard();
        return { state: "duplicate" };
      }
      if (
        !Array.isArray(rows) ||
        rows.length > 1024 ||
        !uuid.test(page.epoch) ||
        !valid(page.days) ||
        page.days < 1 ||
        page.days > 30 ||
        !valid(page.now) ||
        !valid(page.entries) ||
        typeof page.enabled !== "boolean" ||
        (page.entries && !uuid.test(page.salt ?? "")) ||
        [page.trimmed, page.first, page.last, page.since, page.evicted].some((n) => n != null && !valid(n))
      )
        throw Error();
      if (
        this.first &&
        (id !== this.first.machine_id || page.epoch !== this.first.epoch ||
          page.salt !== this.first.salt || page.evicted !== this.first.evicted)
      )
        throw Error();
      if (this.facts.length + this.stage.length + rows.length > cap) {
        this.discard();
        return { state: "limit" };
      }
      for (const f of rows) {
        if (
          !Array.isArray(f) ||
          f.length !== 12 ||
          !bins.includes(f[0]) ||
          f[0] === bins[bins.length - 1] ||
          typeof f[1] !== "string" ||
          !Object.hasOwn(providers, f[1]) ||
          typeof f[2] !== "string" ||
          !hash.test(f[2]) ||
          typeof f[3] !== "string" ||
          (f[3] && !hash.test(f[3])) ||
          typeof f[4] !== "string" ||
          !/^[a-zA-Z0-9_.:-]{0,96}$/.test(f[4]) ||
          f.slice(5).some((n) => n !== null && !valid(n)) ||
          (f[9] ?? 0) > (f[11] ?? 0) ||
          (f[11] ?? 0) > (f[6] ?? 0)
        )
          throw Error();
        f[2] = id + ":" + f[2];
        if (f[3]) f[3] = id + ":" + f[3];
        f[12] = id;
        this.stage.push(f);
      }
      this.first ??= { ...page, machine_id: id };
      const meta = { ...this.first, next: page.next };
      if (!page.next && !more) {
        this.machines.set(id, host);
        for (const f of this.stage) this.facts.push(f);
        this.discard();
      }
      return { state: "ok", meta, remaining: this.facts.length };
    } catch {
      this.discard();
      return { state: "unavailable" };
    }
  }
}
