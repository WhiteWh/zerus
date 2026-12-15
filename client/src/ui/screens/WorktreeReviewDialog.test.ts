// @vitest-environment happy-dom
import { expect, it, vi } from "vitest";
import { render } from "solid-js/web";
import { createComponent } from "solid-js";
import WorktreeReviewDialog from "./WorktreeReviewDialog";

const native = vi.hoisted(() => ({ prepare: vi.fn(), confirm: vi.fn(), single: true }));
vi.mock("../../store/worktreeCleanup", () => ({
  worktreeReviewDialog: () => ({ focus: native.single ? "/repo/gone" : "" }),
  worktreeReview: () => ({ focus: native.single ? "/repo/gone" : "", machine: "fixture", rows: [
    { id: 1, path: "/repo/gone", state: "Check running programs", selectable: true, checked: false },
    ...native.single ? [] : [{ id: 2, path: "/repo/other", state: "Ready", selectable: true, checked: false }],
  ] }),
  worktreeReviewLoading: () => false, worktreeReviewIssuing: () => false, worktreeReviewError: () => "",
  checkWorktreesAgain: vi.fn(), closeWorktreeReview: vi.fn(), cancelWorktreeConfirmation: vi.fn(),
  prepareWorktreeRemoval: native.prepare, confirmWorktreeRemoval: native.confirm,
}));

it.each([true, false])("asks separately about hidden programs before cleanup (one record only: %s)", async (single) => {
  const host = document.createElement("div");
  document.body.append(host);
  native.single = single;
  native.confirm.mockClear();
  native.prepare.mockResolvedValue({
    id: "plan", paths: single ? ["/repo/gone"] : ["/repo/gone", "/repo/other"],
    branches: [], ignored: [], missing: true, machine: "fixture",
    process_warning: "Hidden paths", consent: "Check first", button: "Remove 2 worktrees",
  });
  const dispose = render(() => createComponent(WorktreeReviewDialog, {}), host);
  try {
    const row = host.querySelector<HTMLInputElement>(".wc-table input")!;
    const select = host.querySelector<HTMLButtonElement>(".dlg-foot .danger")!;
    expect(row.disabled).toBe(false);
    expect(row.checked).toBe(false);
    expect(select.disabled).toBe(true);
    row.click();
    if (!single) host.querySelectorAll<HTMLInputElement>(".wc-table input")[1].click();
    select.click();
    expect(native.prepare).toHaveBeenLastCalledWith(single ? [1] : [1, 2], false);
    await vi.waitFor(() => expect(host.querySelector("#worktree-confirm-title")).toBeTruthy());
    const dialog = host.querySelector("#worktree-confirm-title")!.closest("dialog")!;
    expect(dialog.textContent).toContain("only Git's record is removed");
    expect(dialog.textContent).toContain("All branches are kept");
    const button = dialog.querySelector<HTMLButtonElement>(".solid-danger")!;
    expect(button.textContent).toBe(single ? "Forget Git record" : "Remove 2 worktrees");
    expect(button.disabled).toBe(true);
    expect(native.confirm).not.toHaveBeenCalled();
    dialog.querySelector<HTMLInputElement>("input")!.click();
    expect(button.disabled).toBe(false);
    button.click();
    expect(native.confirm).toHaveBeenCalledExactlyOnceWith("plan", true);
  } finally {
    dispose();
    host.remove();
  }
});
