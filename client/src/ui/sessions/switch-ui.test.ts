import { describe, expect, it } from "vitest";
import type { Account } from "../../types";
import type { ActionRow } from "./actions-ui";
import { defaultTag, initialAccount, switchAccounts, switchAvailable, switchMoves, switchReport } from "./switch-ui";

const row = (fields: Partial<ActionRow>) => ({ cmd: "claude", tracked: true, state: "running", conversationId: "c1", ...fields }) as ActionRow;

describe("switch availability", () => {
  it("needs a tracked Claude, Codex or Kimi session with a conversation", () => {
    expect(switchAvailable(row({}), true, false)).toBe(true);
    expect(switchAvailable(row({ state: "paused" }), true, false)).toBe(true);
    expect(switchAvailable(row({ cmd: "dsh" }), true, false)).toBe(false);
    expect(switchAvailable(row({ conversationId: "" }), true, false)).toBe(false);
    expect(switchAvailable(row({ state: "archived" }), true, false)).toBe(false);
    expect(switchAvailable(row({ tracked: false }), true, false)).toBe(false);
    expect(switchAvailable(row({}), false, false)).toBe(false);
    expect(switchAvailable(row({}), true, true)).toBe(false);
  });
});

describe("switch accounts", () => {
  const member = (id: string, provider: string, label: string, extra = {}) => ({ id, provider, label, state: "ready", is_default: false, ...extra });
  const groups = [
    { provider: "kimi", label: "Kimi", members: [member("native-kimi", "kimi", "Kimi", { is_default: true })] },
    { provider: "claude", label: "Claude Routim", members: [member("claude-routim", "claude", "Claude Routim")] },
    // Two profiles Zerus groups as one login stay two launch choices.
    { provider: "claude", label: "Calude main", members: [member("native-claude", "claude", "Calude main", { is_default: true }), member("claude-copy", "claude", "Claude copy")] },
    { provider: "claude", label: "Claude old", members: [member("claude-old", "claude", "Claude old", { state: "signed-out" })] },
  ] as unknown as Account[];
  const ids = (list: { id: string }[]) => list.map((a) => a.id);

  it("lists every account of the agent, its default first, and marks the session's own", () => {
    expect(switchAccounts(groups, "claude", { agent: "claude", account: "native-claude" })).toMatchObject([
      { id: "native-claude", label: "Calude main", signedOut: false, isDefault: true, current: true },
      { id: "claude-copy", label: "Claude copy", signedOut: false, isDefault: false, current: false },
      { id: "claude-old", label: "Claude old", signedOut: true, isDefault: false, current: false },
      { id: "claude-routim", label: "Claude Routim", signedOut: false, isDefault: false, current: false },
    ]);
    // A session without a recorded account uses the agent's own login.
    expect(switchAccounts(groups, "claude", { agent: "claude", account: "" }).find((a) => a.current)?.id).toBe("native-claude");
    expect(switchAccounts(groups, "claude", { agent: "kimi", account: "native-kimi" }).some((a) => a.current)).toBe(false);
    expect(ids(switchAccounts(groups, "kimi", { agent: "claude", account: "native-claude" }))).toEqual(["native-kimi"]);
    expect(switchAccounts(groups, "codex", { agent: "claude", account: "native-claude" })).toEqual([]);
  });

  it("starts on another signed-in account, else the session's own", () => {
    expect(initialAccount(switchAccounts(groups, "claude", { agent: "claude", account: "native-claude" }))).toBe("claude-copy");
    expect(initialAccount(switchAccounts(groups, "claude", { agent: "kimi", account: "native-kimi" }))).toBe("native-claude");
    expect(initialAccount(switchAccounts(groups, "kimi", { agent: "kimi", account: "native-kimi" }))).toBe("native-kimi");
    expect(initialAccount(switchAccounts([groups[3]], "claude", { agent: "kimi", account: "native-kimi" }))).toBe("claude-old");
    expect(initialAccount([])).toBe("");
  });
});

describe("the new session's name", () => {
  it("keeps the tag, and names an untagged session as the CLI does", () => {
    expect(defaultTag("claude/zerus/review")).toBe("review");
    expect(defaultTag("claude/zerus")).toBe("session");
  });
});

describe("what a switch continues", () => {
  it("moves the conversation itself to another Claude or Codex account", () => {
    expect(switchMoves("claude", "claude")).toBe(true);
    expect(switchMoves("codex", "codex")).toBe(true);
    expect(switchMoves("kimi", "kimi")).toBe(false);
    expect(switchMoves("codex", "claude")).toBe(false);
  });

  it("reports what the CLI did, not what was asked", () => {
    const moved = { conversation: "moved" }, studied = { conversation: "studied" };
    expect(switchReport("claude/p/x", "claude", true, moved)).toBe("claude/p/x is archived. Its conversation continues with the other account.");
    expect(switchReport("claude/p/x", "claude", false, moved)).toBe("A new session continues the conversation of claude/p/x with the other account.");
    expect(switchReport("claude/p/x", "claude", true, studied)).toBe("claude/p/x is archived. Its work continues in a new Claude session.");
    expect(switchReport("claude/p/x", "kimi", false, null)).toBe("A new Kimi session continues the work of claude/p/x.");
  });
});
