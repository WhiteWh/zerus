import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { createServer, type ViteDevServer } from "vite";
import solid from "vite-plugin-solid";
import type { Session, Subagent } from "./types";
import { QT_ICONS } from "../lib/qt-icons";
import russian from "../../i18n.ru.json";

// Render the actual JSX in Node without adding a DOM dependency. Only the
// stateful application stores and translation loading are isolated; the card,
// status/chip selectors and icons are production modules.
const entry = "\0session-card-render";
const stores = "\0session-card-stores";
const translations = "\0session-card-i18n";
const marks = "\0session-card-marks";
let server: ViteDevServer | undefined;
let render: (compact: boolean, session: Session, online?: boolean, team?: { total: number; working: number; collapsed: boolean; needsYou?: number; asking?: number; errors?: number }, language?: "en" | "ru",
  options?: { fromParent?: { name: string }; showMarks?: boolean }) => string;
let renderChild: (parent: Session, child: Subagent) => string;

beforeAll(async () => {
  const { fileURLToPath } = await import(/* @vite-ignore */ ["node", "url"].join(":")) as { fileURLToPath(url: URL): string };
  server = await createServer({
    configFile: false, root: fileURLToPath(new URL("../../../", import.meta.url)),
    server: { middlewareMode: true, watch: null }, logLevel: "silent",
    plugins: [{
      name: "session-card-render-stores", enforce: "pre",
      resolveId(id, importer) {
        if ([entry, stores, translations, marks].includes(id)) return id;
        if (importer?.endsWith("/SessionCard.tsx")) {
          if (["../../store/catalog", "../../store/ui", "../../store/settings"].includes(id)) return stores;
          if (id === "../../i18n") return translations;
          if (id === "../../store/accountMarks") return marks;
        }
      },
      load(id) {
        if (id === stores) return `export const state = {online: true};
          export const computerConnected = () => state.online, computerFresh = () => state.online, computerOffline = () => !state.online;
          export const now = () => 0, settings = {};`;
        if (id === marks) return `export const marksShown = (settings) => settings["sessions/showAccountMarks"] !== false;
          export const sessionMark = (s) => s.accountId === "claude-a1"
          ? {key: "work", label: "Work", letter: "W", emoji: "", glyph: "W", isEmoji: false, color: "#2b97ff", ink: "#10151b", provider: "claude", machine: "arch"}
          : undefined;`;
        if (id === translations) return `export const locale = {language: "en"};
          const russian = ${JSON.stringify(russian)};
          export const trNoop = s => s;
          export const trc = (ctx, s) => locale.language === "ru" ? russian[ctx + "\\u0004" + s] ?? s : s;
          export const tr = (s, ...args) => (locale.language === "ru" ? russian[s] ?? s : s).replace(/%(\\d+)/g, (_, n) => String(args[n - 1]));`;
        if (id === entry) return `import {createComponent} from 'solid-js';
          import {renderToString} from 'solid-js/web';
          import {SessionCard, CompactCard, ChildCard} from '/src/ui/sessions/SessionCard.tsx';
          import {state, settings} from '${stores}';
          import {locale} from '${translations}';
          export const render = (compact, session, online = true, team = undefined, language = 'en', options = {}) => {
            state.online = online;
            settings["sessions/showAccountMarks"] = options.showMarks;
            locale.language = language;
            try {
              return renderToString(() => createComponent(compact ? CompactCard : SessionCard,
                {session, selected: false, expandable: false, expanded: false, onToggleChildren() {}, onExpand() {}, onCompact() {}, onOpenActivity() {}, team, fromParent: options.fromParent}));
            } finally { locale.language = 'en'; }
          };
          export const renderChild = (parent, child) => renderToString(() => createComponent(ChildCard,
            {parent, child, first: true, last: true, selected: false}));`;
      },
    }, solid({ ssr: true })],
  });
  ({ render, renderChild } = await server.ssrLoadModule(entry) as { render: typeof render; renderChild: typeof renderChild });
});

afterAll(async () => { await server?.close(); });

const row = (extra: Partial<Session> = {}): Session => ({
  key: "host\nrun:fixture", catalogKey: "run:fixture", computer: "host", name: "codex/project/reviewer",
  title: "reviewer", machine: "host", rawMachine: "host", project: "project", agent: "codex", model: "",
  cwd: "/fixture/project", status: "ready", caption: "Ready", summary: "", state: "running",
  processState: "alive", activity: "idle", tracked: true, resumable: true, cmd: "codex", unread: false, draft: false,
  sharedRead: false, cwdPath: "/fixture/project", cwdCanonical: "/fixture/project", gitRoot: "",
  terminalSupported: false, terminalReported: false, terminalAttachSupported: false, terminalAttachReported: false,
  bulkLifecycle: true, created: 0, fingerprint: "", needsAction: false, ackStatus: "ready", ackCaption: "Ready",
  baseChildAttention: false, baseNotificationError: false, baseStatus: "ready", baseCaption: "Ready",
  baseUnread: false, baseSummary: "", baseMuted: false, sharedNotifications: false,
  ...extra,
});
const chip = (html: string) => html.match(/<span\b[^>]*\bclass="qchip[^"]*"[^>]*>[\s\S]*?<\/span>/)?.[0];
const text = (html: string) => html.replace(/<[^>]*>/g, "");

describe("compact checkout status", () => {
  const git = { state: "synced", changed: 0, ahead: 0, behind: 0, root: "/fixture/project" } as const;
  it("omits Git for plain folders, archived conversations and ended sessions", () => {
    for (const extra of [{ gitMetadataState: "not_repo" }, { state: "archived" }, { status: "ended" }] as const) {
      expect(render(true, row({ git, ...extra }))).not.toContain('class="cc-git"');
    }
    expect(render(true, row())).not.toContain('class="cc-git"');
  });
  it("distinguishes a missing or incomplete observation from a clean checkout", () => {
    for (const sample of [undefined, { ...git, detached: true }, { ...git, unborn: true }, { ...git, countsKnown: false }]) {
      const html = render(true, row({ gitRoot: git.root, git: sample }), true, undefined, "ru");
      expect(html).toContain(QT_ICONS["git-unknown"].body);
      expect(html).toContain(sample ? russian["Remote publication has not been verified recently."] : russian["Git status is unavailable or out of date."]);
    }
  });
});

describe("the compact row's tooltip (Qt SessionCardDelegate.h:125-138, SessionList.cpp:189-196)", () => {
  const attribute = (html: string, cls: string, name: string) =>
    html.match(new RegExp(`<[^>]*class="${cls}[^"]*"[^>]*>`))?.[0].match(new RegExp(`\\b${name}="([^"]*)"`))?.[1]?.replace(/&#10;|&#x0?a;/gi, "\n");
  it("names the title, the session, its status and the provider the row draws as an icon", () => {
    const html = render(true, row({ caption: "Working" }));
    expect(attribute(html, "sc-title", "title")).toBe("reviewer\ncodex/project/reviewer\nWorking\nCodex");
    expect(attribute(html, "cc-expand", "title")).toBe("Expand session row\nreviewer\ncodex/project/reviewer\nWorking\nCodex");
    expect(attribute(html, "cc-expand", "aria-description")).toBe("reviewer\ncodex/project/reviewer\nWorking\nCodex");
  });
  it("marks unavailable terminal fields only on expanded cards without guessing a provider", () => {
    const s = row({ title: "build", name: "build", cmd: "tmux", agent: "unknown", caption: "tmux", status: "ready",
      summary: "Status unavailable", cwd: "", branch: undefined, discovered: { id: "22:3:100", program: "unknown", machine: "host" } });
    for (const compact of [false, true]) {
      const html = render(compact, s);
      expect(html).toContain("tmux");
      expect(html).not.toMatch(/Status unavailable|Not tracked|Claude/);
      expect(html.includes("sc-missing-status")).toBe(!compact);
      expect(html.includes('aria-label="Model not reported"')).toBe(!compact);
      expect(html.includes('aria-label="Account not reported"')).toBe(!compact);
    }
    const ru = render(false, s, true, undefined, "ru");
    expect(text(ru)).toContain("—");
    expect(ru).toContain(russian["Model not reported"]);
    expect(ru).toContain(russian["Account not reported"]);
    const linked = render(false, s, true, undefined, "en", { fromParent: { name: "builder" }, showMarks: false });
    expect(text(linked)).toContain("from builder");
    expect(linked).not.toMatch(/sc-missing-status|Account not reported/);
    expect(linked).toContain("Model not reported");
    const known = render(false, { ...s, model: "example-model", accountId: "claude-a1" });
    expect(text(known)).toContain("example-model");
    expect(text(known)).toContain("Work");
    expect(known).not.toContain("not reported");
    expect(render(false, row())).not.toContain("sc-missing");
  });
  it("gives a name once when the title is the name", () => {
    const html = render(true, row({ title: "codex/project/reviewer", caption: "Ready" }));
    expect(attribute(html, "sc-title", "title")).toBe("codex/project/reviewer\nReady\nCodex");
  });
  it("shows an unavailable process honestly in full and compact rows in English and Russian", () => {
    const session = row({ processState: "unverified", status: "error", caption: "Session availability unverified" });
    const translated = russian["Session availability unverified"];
    expect(translated).not.toBe(session.caption);
    for (const compact of [false, true]) {
      const html = render(compact, session);
      expect(html).toContain("Session availability unverified");
      expect(html).not.toContain("Agent exited");
      expect(html).not.toContain("Ready");
      const localized = render(compact, session, true, undefined, "ru");
      expect(text(localized)).toContain(translated);
      expect(localized).not.toContain(session.caption);
      if (compact) expect(attribute(localized, "sc-title", "title")).toContain(translated);
    }
  });
});

describe("full and compact session question presentation", () => {
  it("shows a pending optional Codex question in compact as well as full view without making Ready blocking", () => {
    for (const compact of [false, true]) {
      const html = render(compact, row({ optionalQuestions: 1 }));
      const question = chip(html);
      expect(question, compact ? "compact question chip" : "full question chip").toBeDefined();
      expect(text(question!)).toBe("1");
      expect(question).toContain("1 optional question waiting");
      expect(question).toContain("The agent can continue without an answer.");
      expect(question).toContain("<svg");
      expect(html).toContain("sbadge k-neutral");
      expect(html).toContain("Ready");
      expect(html).not.toContain("Needs input");
    }
  });

  it("puts the distinction first in short status labels and keeps the longer tooltip", () => {
    for (const compact of [false, true]) {
      const question = row({ status: "attention", caption: "Needs input", phase: "input", attention: "question" });
      const approval = row({ status: "attention", caption: "Needs approval", phase: "approval", attention: "approval" });
      expect(render(compact, approval)).toContain('title="Needs approval"');
      expect(text(render(compact, approval))).toContain("Approval");
      expect(text(render(compact, question, true, undefined, "ru"))).toContain("Нужен ввод");
      expect(text(render(compact, approval, true, undefined, "ru"))).toContain("Разрешение");
    }
  });

  it("keeps a blocking question at Needs input with an attention badge in both views", () => {
    for (const compact of [false, true]) {
      const html = render(compact, row({ status: "attention", caption: "Needs input", phase: "input", attention: "question" }));
      expect(html).toContain("sbadge k-attention");
      expect(html).toContain("Needs input");
      expect(chip(html)).toBeUndefined();
    }
  });

  it.each([
    ["offline", {}, false], ["saved", { state: "paused" }, true], ["stopped", { state: "stopped" }, true],
    ["archived", { state: "archived" }, true], ["exited", { processState: "exited" }, true],
    ["unknown count", { optionalQuestions: undefined }, true], ["answered", { optionalQuestions: 0 }, true],
  ] as const)("hides stale or absent optional questions: %s", (_name, extra, online) => {
    for (const compact of [false, true]) expect(chip(render(compact, row({ optionalQuestions: 3, ...extra }), online))).toBeUndefined();
  });

  it("preserves muted styling and the bounded count in both views", () => {
    for (const compact of [false, true]) {
      const question = chip(render(compact, row({ optionalQuestions: 1000, muted: true })))!;
      expect(question).toBeDefined();
      expect(text(question)).toBe("99+");
      expect(question).toContain("qchip muted");
      expect(question).toContain("1000 optional questions waiting");
    }
  });
});

describe("supervised and muted children (owner 2026-11-08)", () => {
  const parent = { machine: "11111111-1111-4111-8111-111111111111", session_id: "22222222-2222-4222-8222-222222222222",
    name: "codex/project/lead", conversation_id: "c", run_id: "r", state: "live" };
  // The order of the arrow, the name and the crossed bell in the first line.
  const order = (html: string) => [...html.matchAll(/class="(sc-supervised|sc-title ell|sc-mute|sbadge)[" ]/g)].map((m) => m[1].split(" ")[0]);
  it("shows the supervised arrow whether muted or not, and the bell right after the name", () => {
    for (const compact of [false, true]) {
      // The status pill follows them (review note, 2026-11-08).
      expect(order(render(compact, row({ parent, muted: true })))).toEqual(["sc-supervised", "sc-title", "sc-mute", "sbadge"]);
      expect(order(render(compact, row({ parent })))).toEqual(["sc-supervised", "sc-title", "sbadge"]);
      expect(order(render(compact, row({ muted: true })))).toEqual(["sc-title", "sc-mute", "sbadge"]);
      // A parent that is not live supervises nothing.
      expect(order(render(compact, row({ parent: { ...parent, state: "missing" }, muted: true })))).toEqual(["sc-title", "sc-mute", "sbadge"]);
    }
  });
});

describe("subagent rows (owner 2026-11-08)", () => {
  const child: Subagent = { id: "a", name: "general-purpose", state: "working", summary: "Reading the plan" };
  const parts = (html: string) => [...html.matchAll(/class="(cc-tile|cc-mark|sc-title ell|sbadge|cc-expand cc-slot)[" ]/g)].map((m) => m[1]);
  it("shows the parent's account mark, and keeps the expand button's slot empty", () => {
    const html = renderChild(row({ accountId: "claude-a1" }), child);
    expect(parts(html)).toEqual(["cc-tile", "cc-mark", "sc-title ell", "sbadge", "cc-expand cc-slot"]);
    expect(html).toContain("acct-mark");
    // The slot is no control: hidden from assistive technology, not a button.
    expect(html).toMatch(/<span class="cc-expand cc-slot" aria-hidden="true">/);
    expect(html).not.toContain("<button");
    // A parent without a mark gives its subagents none.
    expect(parts(renderChild(row(), child))).toEqual(["cc-tile", "sc-title ell", "sbadge", "cc-expand cc-slot"]);
  });
});

describe("account marks", () => {
  it("marks the recorded account with its letter in both views and its label on full cards", () => {
    const compact = render(true, row({ accountId: "claude-a1" }));
    expect(compact, compact).toContain("acct-mark");
    expect(compact).toContain('aria-label="Account: Work"');
    expect(text(compact)).toContain("W");
    const full = render(false, row({ accountId: "claude-a1" }));
    expect(full).toContain('class="acct-chip"');
    expect(full).toContain("--mark:#2b97ff");
    expect(text(full)).toContain("Work");
  });

  it("shows no mark for a session without a resolved account", () => {
    for (const compact of [false, true]) expect(render(compact, row())).not.toContain("acct-mark");
  });
});

describe("parent child-session counters", () => {
  const badge = (html: string, kind: "team-asking" | "team-needs") =>
    new RegExp(`<span\\b[^>]*class="team-badge ${kind}"[^>]*>[\\s\\S]*?<span aria-hidden="true">[^<]*<\\/span>`).exec(html)?.[0] ?? "";

  it("adds a second line with the child sessions summary only to a compact parent", () => {
    const team = { total: 8, working: 3, collapsed: true, needsYou: 1, asking: 0, errors: 2 };
    const html = render(true, row(), true, team);
    expect(html).toContain("cc-team");
    expect(text(html)).toContain("3 of 8 working");
    expect(text(html)).not.toContain("Child attention:");
    expect(text(html)).toContain("Errors: 2");
    expect(text(html)).not.toContain("Asking");
    expect(html).toContain('aria-expanded="false"');
    expect(render(true, row())).not.toContain("cc-team");
  });

  it("uses question and attention icons with one visible count in both views", () => {
    for (const compact of [false, true]) {
      const html = render(compact, row(), true, { total: 8, working: 3, collapsed: false, needsYou: 1, asking: 2, errors: 2 });
      const asking = badge(html, "team-asking"), needs = badge(html, "team-needs");
      expect(asking).toContain('role="img"');
      expect(asking).toContain('aria-label="Asking: 2"');
      expect(asking).toContain('title="Child sessions waiting for their parent\'s answer"');
      expect(asking).toContain('<circle cx="12" cy="12" r="9"');
      expect(asking).toContain("M10 10C10 7 15 7 15 10");
      expect(text(asking)).toBe("2");
      expect(needs).toContain('role="img"');
      expect(needs).toContain('aria-label="Child attention: 1"');
      expect(needs).toContain('title="Child sessions needing your attention"');
      expect(needs).toContain("M6 10C6 3 18 3 18 10");
      expect(text(needs)).toBe("1");
      expect(text(html)).not.toContain("Asking:");
      expect(text(html)).not.toContain("Child attention:");
      if (compact) expect(text(html)).toContain("Errors: 2");
    }
  });

  it("names a stopped parent's attention bell without calling it person-only (zerus-sa9qn.58)", () => {
    const html = render(true, row({ state: "stopped", status: "ended" }), true, { total: 4, working: 0, collapsed: true, needsYou: 3, asking: 0, errors: 1 });
    const needs = badge(html, "team-needs");
    expect(needs).toContain('aria-label="Child attention: 3"');
    expect(needs).toContain('title="Child sessions needing your attention"');
    expect(text(needs)).toBe("3");
    expect(text(html)).not.toContain("Needs you:");
    expect(text(html)).not.toContain("request only you can answer");
  });

  it("keeps the toggle and every count in words when the counters shorten (zerus-sa9qn.11)", () => {
    const html = render(true, row(), true, { total: 8, working: 3, collapsed: false, needsYou: 1, asking: 2, errors: 2 });
    const label = /class="cc-team[^"]*"[^>]*aria-label="([^"]*)"/.exec(html)?.[1] ?? /aria-label="([^"]*)"[^>]*class="cc-team/.exec(html)?.[1];
    expect(label).toBeDefined();
    for (const words of ["Hide subagents and child sessions", "3 of 8 working", "Child attention: 1", "Asking: 2", "Errors: 2"]) expect(label).toContain(words);
    expect(html).toContain('class="short" aria-hidden="true"');
    expect(html).toContain('class="cc-team-body"');
    expect(html.indexOf('class="chev"')).toBeGreaterThan(html.lastIndexOf('class="cc-team-body"'));
  });
});

it.each(["en", "ru"] as const)("names activity and the request separately and labels both row-density controls in %s", (language) => {
  const status = language === "en" ? "Session running" : "Сессия запущена";
  const refusal = language === "en" ? "Request blocked by provider" : "Запрос заблокирован провайдером";
  for (const compact of [false, true]) {
    const session = row({ status: "error", caption: "Request blocked by provider", summary: "private provider detail",
      phase: "error", activity: "attention", processState: "running", providerRefusal: "current" } as Partial<Session>);
    const html = render(compact, session, true, undefined, language);
    expect(text(html)).toContain(status);
    expect(html).toContain(refusal);
    expect(html).not.toContain("private provider detail");
    const button = html.match(/<button[^>]*class="cc-expand"[^>]*>([\s\S]*?)<\/button>/)?.[1];
    expect(button).toContain(QT_ICONS[compact ? "expand-row" : "compact-row"].body);
    expect(text(button!)).toBe("");
    expect(html).toContain(compact ? 'aria-expanded="false"' : 'aria-expanded="true"');
    expect(html).toContain(language === "en"
      ? compact ? 'aria-label="Expand session row"' : 'aria-label="Collapse session row"'
      : compact ? 'aria-label="Развернуть строку сессии"' : 'aria-label="Свернуть строку сессии"');
  }
});

it("shows current unavailability and later work independently from a refused request", () => {
  for (const compact of [false, true]) {
    const unavailable = render(compact, row({ providerRefusal: "current", status: "error",
      phase: "error", caption: "Session availability unverified", processState: "unverified" }));
    expect(text(unavailable)).toContain("Session availability unverified");
    expect(text(unavailable)).toContain("Request blocked by provider");
    expect(text(unavailable)).not.toContain("Session running");
    const working = render(compact, row({ providerRefusal: "earlier", status: "working", caption: "Working",
      phase: "working", activity: "busy", processState: "running" }));
    expect(text(working)).toContain("Working");
    expect(text(working)).toContain("Earlier request refused");
    expect(working).not.toContain('sc-refusal current');
    const ready = render(compact, row());
    expect(text(ready)).toContain("Ready");
    expect(ready).not.toContain("sc-refusal");
  }
});
