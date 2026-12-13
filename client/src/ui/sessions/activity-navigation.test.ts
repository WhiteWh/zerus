import { beforeEach, expect, it, vi } from "vitest";
import { visitActivitySession } from "./activity-navigation";

const { lookup, verify, open, reveal } = vi.hoisted(() => ({
  lookup: vi.fn(), verify: vi.fn(), open: vi.fn(), reveal: vi.fn(),
}));
vi.mock("../../store/catalog", () => ({ activityTarget: lookup }));
vi.mock("../../store/desk", () => ({ openSession: open }));
vi.mock("../../bridge", () => ({ sessionReference: verify }));
vi.mock("./model", () => ({ listedSessionIgnoringCollapse: () => true }));
vi.mock("./ShowInList", () => ({ showInSessionList: reveal }));

const reference = "zerus://session?host=remote&machine=11111111-2222-4333-8444-555555555555&name=before&conversation=c&run=previous";
const target = { name: "before", reference };
const row = { computer: "alias", name: "after", conversationId: "c", runId: "now", catalogKey: "run:now" };
const visit = () => visitActivitySession("", target, () => true);

beforeEach(() => {
  vi.resetAllMocks();
  lookup.mockReturnValue(row);
  verify.mockResolvedValue(reference.replace("before", "after").replace("previous", "now").replace("remote", "alias"));
});

it("opens a renamed conversation via its current verified catalog key", async () => {
  expect(await visit()).toBe(true);
  expect(verify).toHaveBeenCalledWith({ computer: "alias", name: "after", run_id: "now", conversation_id: "c" }, null);
  expect(open).toHaveBeenCalledWith(expect.objectContaining({ computer: "alias", key: "run:now" }), expect.anything());
  expect(reveal).toHaveBeenCalledOnce();
});

it("rejects malformed, ambiguous, stale and wrong-computer references without a name fallback", async () => {
  expect(await visitActivitySession("", { ...target, reference: reference + "&name=x" }, () => true)).toBe(false);
  expect(lookup).not.toHaveBeenCalled();
  lookup.mockReturnValueOnce(undefined);
  expect(await visit()).toBe(false);
  verify.mockResolvedValueOnce(reference.replace("11111111", "22222222"));
  expect(await visit()).toBe(false);
  verify.mockResolvedValueOnce(reference.replace("conversation=c", "conversation=other"));
  expect(await visit()).toBe(false);
  expect(await visitActivitySession("", target, () => false)).toBe(false);
  lookup.mockReturnValueOnce(row).mockReturnValueOnce({ ...row, runId: "later" });
  expect(await visit()).toBe(false);
  expect(open).not.toHaveBeenCalled();
  expect(reveal).not.toHaveBeenCalled();
});
