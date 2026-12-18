import { snapshot, type Names, type Query, type Label } from "./report";
import { reference } from "./reference";
import { Fleet } from "./fleet";
const fleet = new Fleet();
const names: Names = {
  session: new Map(),
  account: new Map(),
  project: new Map(),
  machine: "",
  machines: fleet.machines,
};
const pending = { session: new Set<string>(), account: new Set<string>() };
const routes = new Map<string, { salt: string; id: string }>();
const query = snapshot(fleet.facts, names);
type Candidate = Label & { host: string };
async function resolve(k: "session" | "account", labels: Candidate[]) {
  if (!pending[k].size) return;
  const domain = k === "session" ? "session" : "profile";
  await Promise.all(
    labels.map(async ({ host, ...l }) => {
      const route = routes.get(host);
      if (!route) return;
      const id = route.id + ":" + (await reference(route.salt, domain, l.agent || "", l.id));
      if (pending[k].delete(id)) names[k].set(id, { ...l, id });
    }),
  );
}
type Message = {
  page?: string;
  host: string;
  machine: string;
  expected?: string;
  bins: number[];
  more?: boolean;
  discard?: boolean;
  accounts?: Candidate[];
  sessions?: Candidate[];
  projects?: Label[];
  query?: Query;
  seq: number;
};
self.onmessage = async ({ data }: MessageEvent<Message>) => {
  try {
    if (data.page !== undefined) {
      const start = fleet.facts.length;
      const result = fleet.accept(data.page, data.bins, data.host, data.expected, data.more);
      const meta = result.meta;
      if (meta && !meta.next && !data.more && meta.machine_id) {
        fleet.machines.set(meta.machine_id, data.machine);
        routes.set(data.host, { id: meta.machine_id, salt: meta.salt ?? "" });
        for (let i = start; i < fleet.facts.length; i++) {
          const row = fleet.facts[i];
          pending.session.add(row[2]);
          if (row[3]) pending.account.add(row[3]);
        }
      }
      self.postMessage({ ...result, remaining: pending.session.size });
    } else if (data.query) {
      self.postMessage({ seq: data.seq, result: query(data.query) });
    } else {
      if (data.discard) fleet.discard();
      for (const p of data.projects ?? []) names.project.set(p.id, p);
      if (data.accounts) await resolve("account", data.accounts);
      if (data.sessions) await resolve("session", data.sessions);
      self.postMessage({ remaining: pending.session.size });
    }
  } catch {
    self.postMessage({ failed: true });
  }
};
