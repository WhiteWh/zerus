// @vitest-environment happy-dom
import { afterEach, describe, expect, it } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import { createCatalog } from "./catalog";
import { createGitProjection, gitHint, GIT_ROWS } from "./git";
import { emptyBatch, isEmptyBatch, type Batch, type GitOut, type RowOut } from "../types";
import { normalize } from "../bridge";
import { CompactCard, SessionCard, gitMarks, gitTooltip } from "../ui/sessions/SessionCard";
import { QT_ICONS } from "../ui/lib/qt-icons";
import { now, setNow } from "./ui";

const row = (key: string, computer = "", path = "/fixture/project"): RowOut => ({ computer, key,
  row: { name: "codex/fixture/" + key, agent: "codex", status: "ready", state: "running", folder: "project",
    branch: "topic", cwd: path, git_root: path, git_metadata_state: "ok", run_id: key } });
const update = (computer = "", key = "/fixture/project", value: Record<string, unknown> = {}): GitOut => ({
  computer, key, kind: "state", payload: { rev: 1, value: { state: "ok", root: key, branch: "topic", upstream: "published/integration",
    changed_files: 4, conflicts: 1, ahead: 2, behind: 3, remote_state: "verified", remote_age_seconds: 2, ...value } },
});
const batch = (partial: Partial<Batch>): Batch => ({ ...emptyBatch(), ...partial });
let dispose: (() => void) | undefined;
afterEach(() => { dispose?.(); dispose = undefined; document.body.replaceChildren(); });

describe("visible Git watch projection", () => {
  it("keeps two compact slots through edit, commit, push and expiry, with exact details only on hover", () => {
    const c = createCatalog(), id = "\nrun:a", stopped = row("run:a");
    Object.assign(stopped.row, { state: "stopped", status: "paused", caption: "Stopped" });
    c.applyBatch(batch({ upserts: [stopped], computers: [{ computer: "", status: "live", attempt: 0 }] }));
    c.gitInterests([id]);
    const host = document.createElement("div"); document.body.append(host);
    dispose = render(() => createComponent(CompactCard, {
      get session() { return c.catalog.rows[id]; }, selected: false, onExpand() {},
    }), host);
    const slots = host.querySelector<HTMLElement>(".cc-git")!;
    const icons = (...names: string[]) => {
      expect(host.querySelector(".cc-git")).toBe(slots);
      expect(slots.nextElementSibling?.classList.contains("sbadge")).toBe(true);
      expect(slots.textContent).toBe("");
      expect([...slots.querySelectorAll("svg")].map(svg => svg.innerHTML)).toEqual(
        names.map(name => QT_ICONS["git-" + name].body.replaceAll("/>", "></path>")));
    };
    const observe = (changed: number, ahead: number, extra: Record<string, unknown> = {}) =>
      c.applyBatch(batch({ git: [update("", undefined, { changed_files: changed, conflicts: 0, ahead, behind: 0, ...extra })] }));
    const tick = now();
    try {
      icons("unknown");
      observe(125, 0);
      icons("diff");
      expect(slots.title).toContain("125 changed or new files");
      expect(slots.getAttribute("aria-label")).toBe(slots.title);
      const file = slots.querySelector("svg");
      slots.dispatchEvent(new Event("pointerenter"));
      observe(2, 3, { behind: 5 });
      icons("diff", "push");
      expect(slots.querySelector("svg")).toBe(file);
      expect(slots.title).toContain("125 changed or new files");
      slots.dispatchEvent(new Event("pointerleave"));
      expect(slots.title).toContain("3 outgoing commits");
      expect(slots.title).toContain("5 incoming commits");
      const push = slots.querySelector(".remote");
      observe(1, 3, { conflicts: 1 });
      icons("conflict", "push");
      expect(slots.querySelector(".conflict")).not.toBeNull();
      observe(0, 4);
      icons("push");
      expect(slots.querySelector(".remote")).toBe(push);
      observe(0, 0);
      icons();
      observe(0, 0, { behind: 5 });
      icons();
      expect(slots.title).toContain("5 incoming commits");
      observe(2, 1, { upstream: "" });
      icons("diff", "unknown");
      observe(2, 1, { remote_age_seconds: 55 });
      icons("diff", "push");
      setNow(c.catalog.rows[id].git!.receivedAt! / 1000 + 6);
      icons("diff", "unknown");
      expect(slots.querySelector(".remote.unverified")).not.toBeNull();
      expect(slots.title).toContain("Remote publication has not been verified recently.");
      c.applyBatch(batch({ computers: [{ computer: "", status: "reconnecting", attempt: 1 }] }));
      icons("unknown");
    } finally { setNow(tick); }
  });

  it("keeps a subfolder count while the subscription moves to the verified root", () => {
    const id = "\nrun:a", folder = "/fixture/project/src";
    const pending = row("run:a", "", folder);
    Object.assign(pending.row, { git_root: "", branch: "", git_metadata_state: "unavailable" });
    for (const branch of ["topic", "other"]) {
      const c = createCatalog();
      c.applyBatch(batch({ upserts: [pending], computers: [{ computer: "", status: "live", attempt: 0 }] }));
      c.gitInterests([id]);
      c.applyBatch(batch({ git: [update("", folder, { root: "/fixture/project" })] }));
      expect(c.catalog.rows[id].git?.changed).toBe(4);
      const ready = row("run:a");
      Object.assign(ready.row, { cwd: folder, branch });
      c.applyBatch(batch({ upserts: [ready] }));
      if (branch === "topic") {
        expect(c.catalog.rows[id].git).toMatchObject({ changed: 4, localFresh: false, remoteVerified: false });
        c.applyBatch(batch({ git: [update("", undefined, { changed_files: 2 })] }));
        expect(c.catalog.rows[id].git).toMatchObject({ changed: 2, localFresh: true });
      } else {
        expect(c.catalog.rows[id].git).toBeUndefined();
      }
    }
  });

  it("waits for the checkout before testing a startup hint", () => {
    const id = "\nrun:a", seed = createCatalog();
    const start = batch({ upserts: [row("run:a")], computers: [{ computer: "", status: "live", attempt: 0 }] });
    seed.applyBatch(start);
    seed.gitInterests([id]);
    seed.applyBatch(batch({ git: [update()] }));
    const c = createCatalog(), pending = row("run:a");
    Object.assign(pending.row, { git_root: "", branch: "", git_metadata_state: "unavailable" });
    c.restoreGit([gitHint(seed.catalog.rows[id])!]);
    c.applyBatch({ ...start, upserts: [pending] });
    c.gitInterests([id]);
    expect(c.catalog.rows[id].git).toBeUndefined();
    c.applyBatch(batch({ upserts: [row("run:a")] }));
    expect(c.catalog.rows[id].git).toMatchObject({ changed: 4, localFresh: false, remoteVerified: false });
  });

  it("only restores matching, recent counts and never certifies cached publication", () => {
    const seed = createCatalog(), id = "\nrun:a";
    const start = batch({ upserts: [row("run:a")], computers: [{ computer: "", status: "live", attempt: 0 }] });
    seed.applyBatch(start);
    seed.gitInterests([id]);
    seed.applyBatch(batch({ git: [update()] }));
    const hint = gitHint(seed.catalog.rows[id])!;
    expect(hint.changed).toBe(4);
    for (const change of [{ run: "other" }, { root: "/other" }, { branch: "other" }, { at: Date.now() - 900_001 }]) {
      const stale = createCatalog();
      stale.restoreGit([{ ...hint, ...change }]);
      stale.applyBatch(start);
      stale.gitInterests([id]);
      expect(stale.catalog.rows[id].git).toBeUndefined();
    }
    const fresh = createCatalog();
    fresh.restoreGit([hint]);
    fresh.applyBatch(start);
    fresh.gitInterests([id]);
    expect(fresh.catalog.rows[id].git).toMatchObject({ state: "unknown", localFresh: false, remoteVerified: false, changed: 4 });
    expect(gitHint(fresh.catalog.rows[id])).toBeUndefined();
    fresh.applyBatch(batch({ git: [update("", undefined, { changed_files: 0, ahead: 0, behind: 0 })] }));
    expect(fresh.catalog.rows[id].git).toMatchObject({ changed: 0, state: "synced", localFresh: true });
    expect(gitHint(fresh.catalog.rows[id])).toBeUndefined();
  });
  // WhiteWh fork: the fork's own Git marks and refresh path replace this projection.
  it.skip("does not flash unknown between a new observation and the next UI tick", () => {
    const c = createCatalog(), id = "\nrun:a";
    c.applyBatch(batch({ upserts: [row("run:a")], computers: [{ computer: "", status: "live", attempt: 0 }] }));
    c.gitInterests([id]);
    const host = document.createElement("div"); document.body.append(host);
    dispose = render(() => createComponent(SessionCard, {
      get session() { return c.catalog.rows[id]; }, selected: false, expandable: false, expanded: false, onToggleChildren() {},
    }), host);
    const tick = now();
    try {
      setNow((Date.now() - 800) / 1000);
      c.applyBatch(batch({ git: [update()] }));
      const diff = host.querySelector(".gmark.counted"), arrow = host.querySelector(".gmark.t-incoming");
      expect.soft(diff?.classList.contains("t-conflict")).toBe(true);
      expect.soft(arrow?.textContent).toBe("3");
      expect.soft(host.querySelector(".gmarks")?.getAttribute("title")).not.toContain("out of date");
      setNow(Date.now() / 1000);
      c.applyBatch(batch({ git: [update("", undefined, { changed_files: 7 })] }));
      expect.soft(host.querySelector(".gmark.counted")).toBe(diff);
      expect.soft(diff?.textContent).toBe("7");
      expect.soft(host.querySelector(".gmark.t-incoming")).toBe(arrow);
      const clean = update("", undefined, { changed_files: 0, conflicts: 0, ahead: 0, behind: 0 });
      setNow((Date.now() - 550) / 1000);
      c.applyBatch(batch({ git: [clean] }));
      const cloud = host.querySelector(".gmark.t-synced");
      expect.soft(cloud).not.toBeNull();
      setNow(Date.now() / 1000);
      c.applyBatch(batch({ git: [clean] }));
      expect.soft(host.querySelector(".gmark.t-synced")).toBe(cloud);
      setNow(Date.now() / 1000 + 60);
      expect(host.querySelector(".gmark.t-synced")).toBeNull();
    } finally { setNow(tick); }
  });

  it("only patches the watched rows of the changed checkout, once per batch", () => {
    const c = createCatalog();
    const rows = Array.from({ length: 60 }, (_, i) => row("run:" + i, "", "/fixture/" + Math.floor(i / 2)));
    c.applyBatch(batch({ upserts: rows }));
    let reads = 0;
    const patched: string[] = [];
    const git = createGitProjection({
      row: id => { reads++; return c.catalog.rows[id]; },
      online: () => true,
      patch: id => { patched.push(id); },
    });
    const ids = rows.map(r => "\n" + r.key);
    git.interests(ids);
    patched.length = reads = 0;
    git.apply([], false, [c.catalog.rows[ids[55]]]);
    expect(reads).toBe(0);
    git.apply([update("", "/fixture/2"), update("", "/fixture/2"), update("", "/fixture/29")], false, []);
    expect(reads).toBe(2);
    expect(patched).toEqual(ids.slice(4, 6));
    expect(git.retained()).toBe(1);
    git.apply([{ computer: "", key: "", kind: "unavailable", payload: { code: "git_batch_overflow" } }], false, []);
    expect(git.retained()).toBe(0);
    expect(patched.slice(2)).toEqual(ids.slice(0, GIT_ROWS));
  });

  it("retains a known count during an interrupted sample, then accepts a real zero or a new checkout", () => {
    const c = createCatalog(), id = "\nrun:a";
    c.applyBatch(batch({ upserts: [row("run:a")], computers: [{ computer: "", status: "live", attempt: 0 }] }));
    c.gitInterests([id]);
    c.applyBatch(batch({ git: [update()] }));
    const before = c.catalog.rows[id].git!.receivedAt;
    c.applyBatch(batch({ git: [update("", undefined, { state: "changed_during_check", changed_files: 0 })] }));
    expect(c.catalog.rows[id].git).toMatchObject({ changed: 4, localFresh: false, remoteVerified: false, receivedAt: before });
    c.applyBatch(batch({ git: [update("", undefined, { changed_files: 0 })] }));
    expect(c.catalog.rows[id].git).toMatchObject({ changed: 0, localFresh: true });
    c.applyBatch(batch({ upserts: [row("run:a", "", "/next")], git: [update("", "/next", { changed_files: 12 })] }));
    expect(c.catalog.rows[id].git?.changed).toBe(12);
    c.applyBatch(batch({ git: [update("", "/next", { state: "changed_during_check", branch: "other", changed_files: 0 })] }));
    expect(c.catalog.rows[id].git).toMatchObject({ changed: 0, localFresh: false, remoteVerified: false });
  });

  it.runIf(import.meta.env.VITE_BENCH_GIT === "1")("measures single checkout updates on a mounted viewport", () => {
    for (const size of [100, 10_000]) {
      const c = createCatalog(), path = (i: number) => "/fixture/" + i;
      const rows = Array.from({ length: size }, (_, i) => row("run:" + i, "", path(i)));
      const ids = rows.slice(0, 48).map(r => "\n" + r.key);
      const start = performance.now();
      c.applyBatch(batch({ upserts: rows, computers: [{ computer: "", status: "live", attempt: 0 }] }));
      const load = performance.now() - start;
      c.gitInterests(ids);
      const host = document.createElement("div"); document.body.append(host);
      const unmount = render(() => ids.map(id => createComponent(SessionCard, {
        get session() { return c.catalog.rows[id]; }, selected: false, expandable: false, expanded: false, onToggleChildren() {},
      })), host);
      c.applyBatch(batch({ git: ids.map((_, i) => update("", path(i))) }));
      setNow(Date.now() / 1000);
      const revision = c.revision(), samples: number[] = [];
      const arrows = [...host.querySelectorAll(".gmark.t-incoming")];
      expect(arrows).toHaveLength(48);
      for (let i = 0; i < 1100; i++) {
        const change = batch({ git: [update("", path(i % 48), { changed_files: 1 + Math.floor(i / 48) % 70 })] });
        const t = performance.now();
        c.applyBatch(change);
        if (i >= 100) samples.push(performance.now() - t);
      }
      samples.sort((a, b) => a - b);
      expect(c.revision()).toBe(revision);
      expect(host.querySelectorAll(".gmark.counted")).toHaveLength(48 * 3);
      console.log("git-viewport", { size, load, p50: samples[499], p95: samples[949], p99: samples[989],
        max: samples.at(-1), retainedArrows: arrows.filter(node => node.isConnected).length });
      unmount(); host.remove();
    }
  }, 30_000);

  it("keeps the last verified count during a missing checkout observation and applies the next real count", () => {
    const c = createCatalog();
    const tracked = row("run:a");
    const id = "\nrun:a";
    c.applyBatch(batch({ upserts: [tracked], computers: [{ computer: "", status: "live", attempt: 0 }] }));
    c.gitInterests([id]);
    const host = document.createElement("div"); document.body.append(host);
    dispose = render(() => createComponent(SessionCard, {
      get session() { return c.catalog.rows[id]; }, selected: true, expandable: false, expanded: false, onToggleChildren() {},
    }), host);
    for (const [rev, git, expected] of [
      [1, update(), "4"],
      [2, { computer: "", key: "/fixture/project", kind: "state", payload: { rev: 2, value: { state: "timeout" } } }, "4"],
      [3, { computer: "", key: "/fixture/project", kind: "unavailable", payload: { code: "git_catalog_pending" } }, "4"],
      [4, undefined, "4"],
      [5, update("", undefined, { changed_files: 2 }), "2"],
      [6, { computer: "", key: "/fixture/project", kind: "unavailable", payload: { code: "git_interest_retired" } }, null],
    ] as const) {
      c.applyBatch(batch({ upserts: [{ ...tracked, row: { ...tracked.row, summary: `Catalog write ${rev}` } }],
        git: git ? [git] : [] }));
      setNow(Date.now() / 1000);
      const count = host.querySelector(".gmark.counted")?.textContent ?? null;
      expect.soft(count).toBe(expected);
      if (rev >= 2 && rev <= 4) {
        expect.soft(c.catalog.rows[id].git?.localFresh).toBe(false);
        expect.soft(c.catalog.rows[id].git?.remoteVerified).toBe(false);
      }
    }
  });

  it("renders changed files and commits on the real card and keeps them through catalog updates", () => {
    const c = createCatalog();
    c.applyBatch(batch({ upserts: [row("run:a")], computers: [{ computer: "", status: "live", attempt: 0 }] }));
    expect(c.gitInterests(["\nrun:a"])).toEqual([{ computer: "", key: "run:a" }]);
    const host = document.createElement("div"); document.body.append(host);
    dispose = render(() => createComponent(SessionCard, {
      get session() { return c.catalog.rows["\nrun:a"]; }, selected: false, expandable: false, expanded: false, onToggleChildren() {},
    }), host);
    expect(host.querySelector(".gmarks")).toBeNull();
    c.applyBatch(batch({ git: [update()] })); setNow(Date.now() / 1000);
    expect(host.querySelector(".gmarks"), "the maintained catalog must apply the native Git batch").not.toBeNull();
    const card = host.querySelector(".scard"), marks = host.querySelector(".gmarks")!;
    expect(marks.querySelector(".t-conflict")?.textContent).toBe("4");
    expect([...marks.querySelectorAll(".gmark.counted")].map((m) => m.textContent)).toEqual(["4", "2", "3"]);
    expect(marks.getAttribute("title")).toContain("published/integration");
    expect(marks.getAttribute("title")).not.toContain("origin/topic");
    const glyph = marks.querySelector(".gmark");
    setNow(Date.now() / 1000 + 1);
    expect(marks.querySelector(".gmark")).toBe(glyph);
    c.applyBatch(batch({ upserts: [{ ...row("run:a"), row: { ...row("run:a").row, summary: "metadata changed" } }] }));
    expect(host.querySelector(".scard")).toBe(card);
    expect(host.querySelector(".gmarks")?.textContent).toContain("4");
    c.applyBatch(batch({ git: [{ computer: "", key: "/fixture/project", kind: "unavailable", payload: { code: "git_status_failed" } }] }));
    expect(host.querySelector(".gmarks")).toBeNull();
  });

  it("separates computers, retires offscreen rows and refuses stale checkout/branch facts", () => {
    const c = createCatalog();
    c.applyBatch(batch({ upserts: [row("run:a"), row("run:b", "peer")],
      computers: ["", "peer"].map((computer) => ({ computer, status: "live", attempt: 0 })) }));
    c.gitInterests(["\nrun:a", "peer\nrun:b"]);
    c.applyBatch(batch({ git: [update(), update("peer", undefined, { changed_files: 9 })] }));
    expect(c.catalog.rows["\nrun:a"].git?.changed).toBe(4);
    expect(c.catalog.rows["peer\nrun:b"].git?.changed).toBe(9);
    c.gitInterests(["peer\nrun:b"]);
    expect(c.catalog.rows["\nrun:a"].git).toBeUndefined();
    c.applyBatch(batch({ git: [update()] }));
    expect(c.catalog.rows["\nrun:a"].git).toBeUndefined();
    c.applyBatch(batch({ upserts: [row("run:b", "peer", "/fixture/replacement")] }));
    expect(c.catalog.rows["peer\nrun:b"].git).toBeUndefined();
    c.applyBatch(batch({ git: [update("peer")] }));
    expect(c.catalog.rows["peer\nrun:b"].git).toBeUndefined();
    c.applyBatch(batch({ git: [update("peer", "/fixture/replacement", { branch: "different" })] }));
    expect(c.catalog.rows["peer\nrun:b"].git?.localFresh).toBe(false);
    expect(gitMarks(c.catalog.rows["peer\nrun:b"].git!).some((m) => m.icon === "git-synced")).toBe(false);
    c.applyBatch(batch({ computers: [{ computer: "peer", status: "reconnecting", attempt: 1 }] }));
    expect(c.catalog.rows["peer\nrun:b"].git).toBeUndefined();
  });

  it("retains at most the selected/visible budget, including after many scrolls", () => {
    const c = createCatalog();
    c.applyBatch(batch({ upserts: Array.from({ length: 100 }, (_, n) => row("run:" + n, "", "/fixture/" + n)),
      computers: [{ computer: "", status: "live", attempt: 0 }] }));
    const ids = Array.from({ length: 100 }, (_, n) => "\nrun:" + n);
    expect(c.gitInterests(ids)).toHaveLength(48);
    c.applyBatch(batch({ git: Array.from({ length: 48 }, (_, n) => update("", "/fixture/" + n)) }));
    c.gitInterests(ids.slice(50));
    expect(ids.slice(0, 48).every((id) => !c.catalog.rows[id].git)).toBe(true);
    c.applyBatch(batch({ git: [update("", "/fixture/0"), update("", "/fixture/50")] }));
    expect(c.catalog.rows[ids[0]].git).toBeUndefined();
    expect(c.catalog.rows[ids[50]].git?.changed).toBe(4);
    c.gitInterests([]);
    expect(ids.every((id) => !c.catalog.rows[id].git)).toBe(true);
  });

  it("keeps unchanged watched facts and expires remote evidence independently and never invents an upstream or clean count", () => {
    const c = createCatalog();
    c.applyBatch(batch({ upserts: [row("run:a")], computers: [{ computer: "", status: "live", attempt: 0 }] }));
    c.gitInterests(["\nrun:a"]);
    c.applyBatch(batch({ git: [update("", undefined, { remote_age_seconds: 59, changed_files: 0, ahead: 0, behind: 0 })] }));
    const s = c.catalog.rows["\nrun:a"], at = s.git!.receivedAt!;
    expect(gitMarks(s.git!, at).map((m) => m.icon)).toEqual(["git-synced"]);
    expect(gitMarks(s.git!, at + 1001).map((m) => m.icon)).toEqual(["git-unknown"]);
    expect(gitMarks({ ...s.git!, remoteAge: 0 }, at + 30_000).map((m) => m.icon)).toEqual(["git-synced"]);
    expect(gitMarks({ ...s.git!, streamed: false, remoteAge: 0 }, at + 30_000).map((m) => m.icon)).toEqual(["git-unknown"]);
    c.applyBatch(batch({ git: [update("", undefined, { changed_files: 0, ahead: null, behind: null, upstream: "", remote_state: "no_upstream" })] }));
    expect(gitMarks(s.git!).map((m) => m.icon)).toEqual(["git-unknown"]);
    expect(gitTooltip(s)).not.toContain("origin/topic");
    expect(gitTooltip(s)).not.toContain("0 outgoing commits");
  });

  it("keeps a Git-only batch in the maintained bridge pump", () => {
    const b = normalize({ git: [update()] });
    expect(isEmptyBatch(b)).toBe(false);
    expect(b.git).toEqual([update()]);
  });

  it.each([
    ["empty", ""], ["missing", undefined], ["blank", " \t"],
    ["null", null], ["number", 42], ["object", { name: "published/integration" }],
  ])("keeps a reported verified remote unknown when its upstream is %s", (_label, upstream) => {
    const c = createCatalog();
    c.applyBatch(batch({ upserts: [row("run:a")], computers: [{ computer: "", status: "live", attempt: 0 }] }));
    c.gitInterests(["\nrun:a"]);
    const host = document.createElement("div"); document.body.append(host);
    dispose = render(() => createComponent(SessionCard, {
      get session() { return c.catalog.rows["\nrun:a"]; }, selected: false, expandable: false, expanded: false, onToggleChildren() {},
    }), host);
    const clean = { changed_files: 0, conflicts: 0, ahead: 0, behind: 0, remote_state: "verified", remote_age_seconds: 0 };
    c.applyBatch(batch({ git: [update("", undefined, { ...clean, upstream })] }));
    // Advance the card clock with each newly observed batch.
    setNow((c.catalog.rows["\nrun:a"].git!.receivedAt! + 1) / 1000);
    expect(host.querySelector(".gmark.t-synced"), "no verified clean mark without a reported upstream").toBeNull();
    expect(host.querySelector(".gmarks .gmark.t-muted")).not.toBeNull();
    expect(host.querySelector(".gmarks")?.getAttribute("title")).toContain("Remote publication has not been verified recently.");
    expect(c.catalog.rows["\nrun:a"].git?.remoteVerified).toBe(false);

    c.applyBatch(batch({ git: [update("", undefined, { ...clean, upstream, changed_files: 2 })] }));
    setNow((c.catalog.rows["\nrun:a"].git!.receivedAt! + 1) / 1000);
    expect(host.querySelector(".gmark.t-attention")?.textContent).toBe("2");
    expect(host.querySelector(".gmark.t-synced")).toBeNull();

    c.applyBatch(batch({ git: [update("", undefined, { ...clean, upstream: "published/integration" })] }));
    setNow((c.catalog.rows["\nrun:a"].git!.receivedAt! + 1) / 1000);
    expect(host.querySelector(".gmark.t-synced")).not.toBeNull();
    expect(c.catalog.rows["\nrun:a"].git?.remoteVerified).toBe(true);
  });
});
