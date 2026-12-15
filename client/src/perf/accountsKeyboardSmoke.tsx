// Real Accounts screen with synthetic profiles, no CLI or account writes.
// Start Vite, then: dbus-run-session -- python3 scripts/menu-smoke.py
//   --url http://127.0.0.1:1420/scripts/accounts-keyboard-smoke.html
//   --title "Zerus Accounts keyboard regression (synthetic)"
// Add --accessibility to verify WebKit's native list/item/button tree too.
import { render } from "solid-js/web";
import { catalogScrollClearance } from "./catalogScroll";
import { applySkin, skin } from "../skin/runtime";
import { setAccountMachine, setAccountsPage, setRequestedProfile } from "../store/accounts";
import { setSessionsWidth } from "../store/ui";
import { emptyAccounts, emptyUsage, type Account, type Profile } from "../types";
import "../ui/styles/base.css";
import "../ui/styles/app.css";
import "../ui/styles/screens.css";
import "../ui/styles/machines.css";

const failures: string[] = [], calls: string[] = [];
const startupCalls = new Set(["pending_read_marks", "attention_marks", "cancel_content_search", "composer_visibility"]);
const check = (value: unknown, message: string) => { if (!value) failures.push(message); };
const frame = () => new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
const report = (value: unknown) => (window as unknown as { webkit: { messageHandlers: { result: { postMessage(text: string): void } } } }).webkit.messageHandlers.result.postMessage(JSON.stringify(value));
Object.assign(window, { __TAURI_INTERNALS__: { transformCallback: () => 1, invoke: async (command: string) => {
  if (command === "plugin:event|listen") return 1;
  if (command === "creations_view") return [];
  if (command === "termination_cleanup_view") return { revision: 0, rows: [], busy: false };
  calls.push(command);
  if (command === "pending_read_marks") return [];
  if (command === "attention_marks") return { marks: {}, replies: {} };
  if (command === "cancel_content_search") return null;
  if (command === "composer_visibility") return null;
  throw Error(`Unexpected synthetic IPC: ${command}`);
} } });

function profile(index: number): Profile {
  const host = `workstation-${index < 2 ? 0 : index}`;
  return {
    key: `${host}\u001fclaude-${index}`, host, machine: host, id: `claude-${index}`, label: "Example", provider: "claude", native: false,
    installed: true, is_default: index === 0, home: "", auth_revision: "", online: index !== 2, state: index === 2 ? "offline" : "ready",
    detail: { source: `Synthetic profile ${index}` }, signed_in: true, permission: "auto", permission_label: { source: "Auto" },
    permission_hint: { source: "" }, model_supported: false, model_text: { source: "" }, usage: emptyUsage("claude"), opencode: null,
  };
}
const members = Array.from({ length: 6 }, (_, index) => profile(index));
const account: Account = { key: "example", label: "Example", provider: "claude", installed: true, machines: members.map((m) => m.machine), members, usage: emptyUsage("claude"), permission: { source: "Auto" }, identity_lines: [], identity_note: null };
const single: Account = { ...account, key: "single", label: "Single profile", members: [profile(7)] };

async function checkToolbar() {
  const cached = { ...emptyAccounts(), snapshot: true, accounts: [account, single], loaded_machines: 2, hosts: [
    { computer: "workstation-0", name: "This workstation", label: "This workstation", online: true },
    { computer: "workstation-2", name: "Remote", label: "Remote development machine with a long name", online: true },
  ] };
  const toolbar = document.querySelector<HTMLElement>(".acct-toolbar")!;
  const scroller = document.querySelector<HTMLElement>(".acct-scroll")!;
  const add = toolbar.querySelector<HTMLButtonElement>(".acct-header-add")!;
  const offline = { ...cached, hosts: cached.hosts.map((host) => ({ ...host, online: false })),
    notices: Array.from({ length: 5 }, (_, i) => `Connection ${i}: ${"long-unbroken-diagnostic".repeat(16)}`) };

  for (const width of [470, 270]) {
    setSessionsWidth(width);
    setAccountsPage(cached); await frame();
    const listTop = scroller.getBoundingClientRect().top;
    const filters = [...toolbar.querySelectorAll<HTMLElement>(".acct-filters > .dropdown-trigger")];
    const bounds = toolbar.getBoundingClientRect();
    check(filters.length === 3 && filters.every((filter) => {
      const rect = filter.getBoundingClientRect();
      return rect.width > 0 && rect.left >= bounds.left - 1 && rect.right <= bounds.right + 1
        && Math.abs(rect.top - filters[0].getBoundingClientRect().top) < 1;
    }), `${width}: machine, agent and sort fit on one row (${filters.map((filter) => {
      const { left, right, top } = filter.getBoundingClientRect(); return `${left}/${right}/${top}`;
    }).join(", ")}; toolbar ${bounds.left}/${bounds.right})`);
    check((getComputedStyle(add.querySelector("span")!).display === "none") === (width === 270), `${width}: Add adapts to pane width`);

    setAccountsPage({ ...cached, busy: true, pending: 4 }); await frame();
    check(toolbar.textContent?.includes("Updating…"), `${width}: refresh has one status`);
    check(scroller.getBoundingClientRect().top === listTop, `${width}: refresh does not shift the list`);

    setAccountsPage(offline); await frame();
    check(add.disabled && document.querySelectorAll(".acct-row").length === 2, `${width}: offline retains cached rows and disables Add`);
    const details = toolbar.querySelector<HTMLDetailsElement>(".acct-connection")!;
    const summary = details.querySelector("summary")!;
    const body = details.querySelector<HTMLElement>(".acct-connection-body")!;
    check(summary.textContent === "Offline" && getComputedStyle(body).display === "none", `${width}: offline diagnostics start collapsed`);
    check(scroller.getBoundingClientRect().top === listTop, `${width}: offline does not shift the list`);
    summary.focus(); summary.click(); await frame();
    check(details.open && body.scrollWidth <= body.clientWidth + 1, `${width}: long diagnostics wrap inside their disclosure`);
    check(scroller.getBoundingClientRect().top === listTop, `${width}: opening the disclosure does not shift the list`);
    summary.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true })); await frame();
    check(!details.open && document.activeElement === summary, `${width}: Escape closes the disclosure with focus on its trigger`);

    setAccountsPage({ ...offline, accounts: [], snapshot: false, notices: [] }); await frame();
    check(document.querySelector(".acct-main h3")?.textContent === "All machines are offline" && !document.querySelector(".acct-loading"), `${width}: no connection has an actionable empty state`);
    check(scroller.getBoundingClientRect().top === listTop, `${width}: no connection preserves toolbar geometry`);
  }

  const providers = ["codex", "dsh", "kimi", "opencode"];
  setAccountsPage({ ...cached, accounts: [...cached.accounts, ...providers.map((provider) => ({
    ...single, key: provider, label: provider, provider,
    members: [{ ...single.members[0], key: `${provider}-profile`, provider }], usage: emptyUsage(provider),
  }))] });
  const agent = toolbar.querySelector<HTMLButtonElement>(".acct-provider-filter")!;
  agent.click(); await frame();
  const menu = document.getElementById(agent.getAttribute("aria-controls")!)!;
  const options = [...menu.querySelectorAll<HTMLElement>('[role="option"]')];
  check(options.map((option) => option.getAttribute("aria-label")).join(", ") === "All agents, Claude, Codex, DeepSeek, Kimi, OpenCode", "provider options keep readable names");
  check(options.every((option) => option.querySelector(".acct-filter-icon svg[aria-hidden='true']")), "provider options have decorative glyphs alongside their names");
  const keyboard = () => document.activeElement ?? agent;
  keyboard().dispatchEvent(new KeyboardEvent("keydown", { key: "k", bubbles: true, cancelable: true }));
  keyboard().dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true })); await frame();
  check(agent.value === "kimi" && agent.textContent === "Kimi", "decorated provider choices support type-ahead and keyboard selection");
  toolbar.querySelector<HTMLButtonElement>('[aria-label="Clear filters"]')!.click();
  setAccountMachine("*"); setSessionsWidth(undefined);
}

async function checkLoadingScroll() {
  const list = document.querySelector<HTMLElement>(".acct-scroll")!;
  const rows = () => [...list.querySelectorAll<HTMLButtonElement>(".acct-row")];
  const offset = (row: HTMLElement) => row.getBoundingClientRect().top - list.getBoundingClientRect().top;
  const find = (label: string) => rows().find(row => row.querySelector("b")?.textContent === label)!;
  const accounts = Array.from({ length: 32 }, (_, i) => ({
    ...single, key: `row-${i}`, label: `Profile ${i}`, members: [profile(20 + i)],
  }));
  const initial = { ...emptyAccounts(), accounts, snapshot: true, busy: true, pending: 5, subscriptions: [{
    key: "plan", label: "Plan", name: "Plan", host: "remote", machine: "Remote", online: true,
    id: "plan", state: "ready" as const, key_saved: true, detail: null, usage: emptyUsage("zai"),
  }] };
  const metered = { ...accounts[0], usage: { ...accounts[0].usage, windows: [
    { id: "five-hour", label: "5h", used: 20, minutes: 300, resets_at: null },
  ] } };
  for (const width of [270, 410]) {
    setSessionsWidth(width);
    setAccountsPage(initial); await frame();
    rows()[0].click(); await frame();
    check(catalogScrollClearance(list, rows()[0]) >= 12, `${width}: scrollbar clears the selected account`);
    const reading = find("Profile 12");
    list.scrollTop += offset(reading) + 13;
    const top = list.scrollTop;
    setAccountsPage({ ...initial, pending: 4 }); await frame();
    check(top > 0 && list.scrollTop === top, `${width}: progress must not reveal the selected account (${top} -> ${list.scrollTop})`);

    list.scrollTop = top;
    reading.focus({ preventScroll: true });
    const y = offset(reading);
    const steady = (why: string) => check(Math.abs(offset(find("Profile 12")) - y) < 1, `${width}: ${why} moved the reading row`);
    const updated = [account, metered, ...accounts.slice(1)];
    setAccountsPage({ ...initial, accounts: updated }); await frame();
    steady("earlier machine and new usage meter");
    check(document.activeElement === reading && find("Profile 12") === reading, `${width}: focus follows the same account`);
    const identified = updated.map(a => ({ ...a, key: "resolved-" + a.key }));
    setAccountsPage({ ...initial, accounts: identified }); await frame();
    steady("resolving profile identities");

    // The browser may have accepted a wheel step before dispatching its scroll event.
    list.scrollTop += 170;
    const latest = list.scrollTop;
    setAccountsPage({ ...initial, accounts: identified, busy: false, pending: 0 }); await frame();
    check(list.scrollTop === latest, `${width}: completion keeps the newest scroll position`);
    list.scrollTop = list.scrollHeight;
    const plan = find("Plan"), planTop = offset(plan);
    check(catalogScrollClearance(list, plan) >= 12, `${width}: scrollbar clears subscriptions`);
    setAccountsPage({ ...initial, accounts: [single, ...identified] }); await frame();
    check(Math.abs(offset(plan) - planTop) < 1, `${width}: subscriptions stay in place as accounts arrive (${planTop} -> ${offset(plan)})`);
    setRequestedProfile(accounts[1].members[0].key); await frame();
    const target = find("Profile 1");
    check(target.classList.contains("on") && offset(target) >= -1 && offset(target) < list.clientHeight,
      `${width}: explicit profile navigation still reveals its row (${target.className}, offset ${offset(target)}, top ${list.scrollTop})`);
    target.focus();
    target.dispatchEvent(new KeyboardEvent("keydown", { key: "End", bubbles: true, cancelable: true })); await frame();
    check(document.activeElement === plan && plan.classList.contains("on") && offset(plan) < list.clientHeight,
      `${width}: End reaches the subscription`);
    list.scrollTop = 0;
    setAccountsPage(initial); await frame();
    check(list.scrollTop === 0, `${width}: the top remains at the top`);
  }
  setSessionsWidth(undefined);
}

async function run() {
  applySkin(skin());
  const initialView = { ...emptyAccounts(), snapshot: true, accounts: [account, single] };
  setAccountsPage(initialView);
  const { AccountsScreen } = await import("../ui/screens/Accounts");
  const dispose = render(() => <AccountsScreen />, document.getElementById("root")!);
  try {
    await frame();
    const group = () => document.querySelector<HTMLElement>(".acct-mrows")!;
    const radios = () => [...group().querySelectorAll<HTMLButtonElement>('[role="radio"]')];
    const state = (at: number, profile: number, focused = true) => {
      const rows = radios();
      check(rows.filter((r) => r.getAttribute("aria-checked") === "true").length === 1 && rows[at]?.getAttribute("aria-checked") === "true", `profile ${profile}: selection`);
      check(rows.filter((r) => r.tabIndex === 0).length === 1 && rows[at]?.tabIndex === 0, `profile ${profile}: exactly one selected Tab entry`);
      if (focused) check(document.activeElement === rows[at], `profile ${profile}: focus follows selection`);
      check(document.querySelector(".acct-status")?.textContent?.includes(`Synthetic profile ${profile}`), `profile ${profile}: exact detail target`);
    };
    const key = (key: string, expected: number, profile = expected) => {
      const event = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true });
      document.activeElement!.dispatchEvent(event);
      check(event.defaultPrevented, `${key}: browser scroll prevented`);
      state(expected, profile);
    };
    check(radios().length === 4, "only the bounded profile window is shown");
    state(0, 0, false); radios()[0].focus();
    key("ArrowRight", 1); // Same machine, different profile key.
    key("ArrowDown", 2); // Offline data remains selectable for inspection.
    key("ArrowLeft", 1); key("ArrowUp", 0);
    key("ArrowUp", 3); key("ArrowDown", 0);
    key("End", 3); key("Home", 0);
    for (const modifier of ["altKey", "ctrlKey", "metaKey"]) {
      const event = new KeyboardEvent("keydown", { key: "ArrowDown", [modifier]: true, bubbles: true, cancelable: true });
      radios()[0].dispatchEvent(event); check(!event.defaultPrevented, `${modifier}: shortcut preserved`); state(0, 0);
    }
    const defaultButton = group().querySelector<HTMLButtonElement>(".acct-mrow-default button")!;
    check(defaultButton.tabIndex === 0, "separate default action remains tabbable");
    defaultButton.focus();
    const event = new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true, cancelable: true });
    defaultButton.dispatchEvent(event); check(!event.defaultPrevented, "default action does not navigate profiles");
    check(document.activeElement === defaultButton, "default action keeps focus"); state(0, 0, false);
    radios()[2].focus(); radios()[2].click(); state(2, 2);

    setRequestedProfile(members[5].key); await frame();
    check(radios().length === 4, "hidden selection keeps the window bounded");
    state(3, 5, false); radios()[3].focus(); key("ArrowLeft", 2);
    check(radios()[3].textContent?.includes("workstation-3"), "leaving hidden selection restores the visible window");
    const more = document.querySelector<HTMLButtonElement>(".acct-more-anchor > button")!;
    const search = () => document.querySelector<HTMLInputElement>(".acct-more input")!;
    const openMore = async () => {
      more.focus(); more.click(); await frame();
      check(more.getAttribute("aria-expanded") === "true" && !!search(), "more trigger exposes its open state");
      check(document.activeElement === search(), "opening more focuses its search");
      check(search().value === "", "reopening more resets the search");
    };
    const closedMore = (why: string) => {
      check(!search() && more.getAttribute("aria-expanded") === "false", `${why}: more closed`);
      check(document.activeElement === more, `${why}: focus returns to more trigger`);
    };
    await openMore();
    search().value = "no match"; search().dispatchEvent(new InputEvent("input", { bubbles: true }));
    check(!document.querySelector(".acct-more-row"), "search can show no results");
    const escape = new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true });
    search().dispatchEvent(escape); await frame();
    check(escape.defaultPrevented, "Escape is consumed by the open popover"); closedMore("Escape");
    await openMore();
    const hidden = document.querySelectorAll<HTMLButtonElement>(".acct-more-row")[4];
    hidden.focus(); hidden.click(); await frame(); state(3, 4, false); closedMore("profile choice");
    await openMore(); more.click(); await frame(); closedMore("trigger toggle");
    radios()[3].focus(); key("ArrowRight", 0);

    const accountRows = document.querySelectorAll<HTMLButtonElement>(".acct-row");
    // Dispose a just-opened popup before its queued focus callback can run.
    more.click(); accountRows[1].focus(); accountRows[1].click(); await frame(); state(0, 7, false);
    check(document.activeElement === accountRows[1] && !search(), "obsolete popup never takes focus after an account switch");
    radios()[0].focus(); key("ArrowDown", 0, 7); key("End", 0, 7);
    accountRows[0].click(); await frame(); state(0, 0, false);

    const detail = document.querySelector(".acct-detail");
    const refreshMore = document.querySelector<HTMLButtonElement>(".acct-more-anchor > button")!;
    refreshMore.focus(); refreshMore.click(); await frame();
    const refreshedSearch = () => document.querySelector<HTMLInputElement>(".acct-more input");
    const searchBefore = refreshedSearch()!;
    searchBefore.value = "workstation-4"; searchBefore.dispatchEvent(new InputEvent("input", { bubbles: true }));
    const stamp = (hours: number, minutes: number) => new Date(2026, 0, 2, hours, minutes).getTime() / 1000;
    const seeded: Account["usage"] = { ...emptyUsage("claude"), seeded: true, checked_at: stamp(13, 45), windows: [
      { id: "five-hour", label: "5h", used: 20, minutes: 300, resets_at: null },
    ] };
    const snapshot = (usage: Account["usage"], truncated: number) => setAccountsPage({ ...initialView, truncated, accounts: [{ ...account, usage }, single] });
    const usage = () => document.querySelector<HTMLElement>(".acct-usage")!;
    const usageStamp = () => usage().querySelector(".row > .dim")?.textContent;
    const sameDetail = () => {
      check(document.querySelector(".acct-detail") === detail && refreshedSearch() === searchBefore, "same-key snapshot preserves the Detail and search nodes");
      check(refreshedSearch()?.value === "workstation-4" && document.activeElement === searchBefore, "same-key snapshot preserves the query and focus");
      state(0, 0, false);
    };
    snapshot(seeded, 17); await frame(); sameDetail();
    check(document.querySelector(".acct-scroll .acct-none")?.textContent === "17 more accounts are not shown.", "truncated snapshot shows its explicit remainder");
    check(document.querySelectorAll(".acct-row").length === 2, "truncated count creates no extra account cards");
    check(usageStamp() === "Checked 13:45", "seeded snapshot shows Checked 13:45");
    check((usage().textContent?.match(/Checked 13:45/gu) ?? []).length === 2, "seeded timestamp appears in the heading and window");

    snapshot({ ...seeded, seeded: false, checked_at: stamp(14, 5) }, 0); await frame(); sameDetail();
    check(!document.querySelector(".acct-scroll .acct-none"), "complete snapshot clears the truncated remainder");
    check(usageStamp() === "Updated 14:05" && !usage().textContent?.includes("Checked "), "fresh snapshot replaces seeded text with the updated local time");
    snapshot({ ...seeded, checked_at: null }, 0); await frame(); sameDetail();
    check(!usageStamp() && !/\b(?:Checked|Updated) /u.test(usage().textContent ?? ""), "unknown timestamp renders no guessed time");
    setAccountsPage(initialView); await frame(); sameDetail();
    refreshedSearch()?.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
    await frame(); check(document.activeElement === refreshMore && !refreshedSearch(), "refreshed Detail keeps its popover focus return");
    await checkToolbar();
    await checkLoadingScroll();
    setAccountsPage(initialView); await frame();
    check(calls.every((command) => startupCalls.has(command)), `profile navigation submitted IPC: ${calls.filter((command) => !startupCalls.has(command)).join(", ")}`);
  } catch (error) { dispose(); throw error; }
  // Keep the screen mounted until the harness finishes its native accessibility
  // read and closes the fixture window (which owns this render's lifetime).
  const card_geometry = [...document.querySelectorAll<HTMLElement>(".acct-row")].map((row) => {
    const { x, y, width, height } = row.getBoundingClientRect(); return { x, y, width, height };
  });
  report({
    failures, card_geometry,
    // The accessible name begins with the account mark's alternative text.
    accessibility_lists: [{ name: "Agent accounts", buttons: ["Account: Example", "Account: Single profile"] }],
    cases: ["roving Tab entry", "arrows wrap and Home/End", "exact profile and offline selection", "separate default action",
      "hidden profile and account reset", "popover search and focus return", "truncated count", "seeded/fresh/unknown timestamps",
      "same-key snapshot preserves Detail", "toolbar at 270 and 470 px", "busy and offline keep list geometry",
      "provider glyphs and type-ahead", "scroll and focus during progressive loading at 270 and 410 px", "no management IPC"],
  });
}
void run().catch((error) => report({ failures: [String(error)] }));
