// @vitest-environment happy-dom
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import { describe, expect, it, vi } from "vitest";
import { ArchivedTaskReport } from "./TeamReports";

const { load, read, download } = vi.hoisted(() => ({
  load: vi.fn(), read: vi.fn(), download: vi.fn(),
}));
vi.mock("../../bridge", () => ({
  teamTaskRead: load, teamResultRead: read, teamResultDownload: download,
}));
vi.mock("../../i18n", () => ({
  tr: (text: string, ...args: unknown[]) => text.replace(/%(\d+)/g, (_, n) => String(args[Number(n) - 1])),
  trNoop: (text: string) => text,
}));
vi.mock("../lib/icons", () => ({ Icon: () => null }));
vi.mock("./ProposalCards", async () => {
  const { createSignal } = await import("solid-js");
  return {
    windowPort: {},
    useModel: <T>(make: (changed: () => void) => T) => {
      const [tick, setTick] = createSignal(0);
      return { model: make(() => setTick(n => n + 1)), tick };
    },
  };
});

describe("Team report review evidence", () => {
  it("opens the selected attempt's diff and reports a stale prior artifact", async () => {
    const old = { attempt: "previous-attempt", number: 1, id: "previous-result", revision: "1".repeat(40),
      branch: "fixture/review", base: "0".repeat(40), job: "previous-job", root: "output", artifacts: ["review.bin"] };
    const current = { ...old, attempt: "current-attempt", number: 2, id: "current-result", revision: "2".repeat(40) };
    load.mockResolvedValue({ task: { title: "Review", archived: false }, report: "Current report", results: [current, old] });
    read.mockResolvedValue("+first reviewed revision");
    download.mockRejectedValue(new Error("The original artifact is unavailable"));
    const host = document.createElement("div");
    document.body.append(host);
    const dispose = render(() => createComponent(ArchivedTaskReport,
      { computer: "project", team: "team", task: 7, onClose: () => {} }), host);
    try {
      await vi.waitFor(() => expect(host.querySelectorAll("details")).toHaveLength(2));
      const previous = host.querySelectorAll("details")[1];
      const button = (name: string) => [...previous.querySelectorAll("button")].find(node => node.textContent?.trim() === name)!;
      button("Open diff").click();
      await vi.waitFor(() => expect(previous.textContent).toContain("+first reviewed revision"));
      expect(read).toHaveBeenCalledWith("project", "team", 7, old.attempt, old.id, "diff");
      button("Download review.bin").click();
      await vi.waitFor(() => expect(previous.querySelector("[role=alert]")?.textContent).toBe("The original artifact is unavailable"));
      expect(download).toHaveBeenCalledWith("project", "team", 7, old.attempt, old.id, "review.bin");
    } finally {
      dispose();
      host.remove();
    }
  });
});
