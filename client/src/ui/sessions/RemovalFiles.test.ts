// @vitest-environment happy-dom
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import { FileSummary, OwnedFolderFiles } from "./RemovalFiles";
import { TerminationPrograms } from "./TerminationPrograms";

const api = vi.hoisted(() => ({ files: vi.fn(), summary: vi.fn() }));
vi.mock("../../bridge", () => ({ terminationFolderFiles: api.files, terminationFolderSummary: api.summary }));
vi.mock("../../i18n", () => ({ tr: (key: string, ...args: string[]) => key.replace(/%(\d+)/g, (_, i) => args[+i - 1]) }));
let dispose: () => void;
const flush = async () => { for (let i=0; i<10; i++) await Promise.resolve(); };
const find = (selector: string) => document.querySelector<HTMLElement>(selector)!;
const type = (value: string) => {
  const input = document.querySelector<HTMLInputElement>(".ri-tools input")!;
  input.value = value;
  input.dispatchEvent(new Event("input", { bubbles: true }));
};
const data = { changes: 4, untracked: 9, ignored_count: 1754, ignored_size: "3.10 GiB", incomplete: false, generated_only: false };
const page = (offset: number, path: string, folder = false) => ({
  total: 1754, offset, limit: 100, stamp: "snapshot",
  items: Array.from({length: 100}, (_, i) => ({path: i ? path + "-" + i : path, folder, kind: "ignored", files: 1, bytes: i})),
});
const target = {id: "opaque", path: "/srv/example/work"};
const mount = () => {
  dispose = render(() => createComponent(FileSummary, { ...target, data }), document.body);
  find(".removal-files button").click();
};
beforeEach(() => {
  vi.useFakeTimers();
  vi.spyOn(HTMLDialogElement.prototype,"showModal").mockImplementation(function(this: HTMLDialogElement) { this.open = true; });
  vi.spyOn(HTMLDialogElement.prototype,"close").mockImplementation(function(this: HTMLDialogElement) { this.open = false; });
});
afterEach(() => { dispose(); document.body.replaceChildren(); vi.restoreAllMocks(); vi.resetAllMocks(); vi.useRealTimers(); });

it("mounts only the requested page, walks folders and refuses a changed continuation", async () => {
  api.files.mockResolvedValueOnce(page(0, "cache", true)).mockResolvedValueOnce(page(0, "cache/a"))
    .mockResolvedValueOnce(page(100, "cache/b")).mockResolvedValueOnce({ changed: true }).mockResolvedValueOnce(page(0, "new"));
  mount(); await flush();
  expect(api.files).toHaveBeenCalledWith("opaque", { folder:"", search:"", sort:"name", flat:false, kind:"all", offset:0 });
  expect(document.querySelectorAll("tbody tr")).toHaveLength(100);
  find(".ri-folder").click(); await flush();
  expect(api.files.mock.lastCall![1]).toMatchObject({folder:"cache", offset:0});
  expect(find("tbody td").textContent).toBe("a");
  find('[aria-label="Next page"]').click(); await flush();
  expect(api.files.mock.lastCall![1]).toMatchObject({folder:"cache", offset:100, stamp:"snapshot"});
  expect(find("tbody td").textContent).toBe("b");
  expect(document.querySelectorAll("tbody tr")).toHaveLength(100);
  find('[aria-label="Previous page"]').click(); await flush();
  expect(find(".ri-empty").textContent).toContain("Files changed");
  expect(document.querySelector("tbody")).toBeNull();
  find('[aria-label="Worktree root"]').click(); await flush();
  expect(api.files.mock.lastCall![1]).toMatchObject({folder:"", offset:0, stamp:undefined});
  const event = new Event("cancel", {cancelable:true});
  find(".removal-inspector").dispatchEvent(event);
  expect(event.defaultPrevented).toBe(true);
  expect(document.querySelector(".removal-inspector")).toBeNull();
  expect(document.activeElement).toBe(find(".removal-files button"));
});

it("coalesces slow peer reads and ignores stale pages and late errors", async () => {
  let resolve!: (p: unknown) => void;
  api.files.mockReturnValueOnce(new Promise(done => { resolve = done; })).mockResolvedValueOnce(page(0, "correct"));
  mount(); await flush();
  type("a"); type("abc"); await vi.advanceTimersByTimeAsync(250);
  expect(api.files).toHaveBeenCalledTimes(1);
  resolve(page(0, "obsolete")); await flush();
  expect(api.files).toHaveBeenCalledTimes(2);
  expect(api.files.mock.lastCall![1].search).toBe("abc");
  expect(find("tbody td").textContent).toBe("correct");
  type("more"); find(".removal-inspector .primary").click();
  await vi.advanceTimersByTimeAsync(500);
  expect(api.files).toHaveBeenCalledTimes(2);
});

it("keeps a failed owned summary separate from the file read and never reports a clean folder", async () => {
  api.summary.mockRejectedValueOnce("unavailable");
  api.files.mockRejectedValueOnce("offline");
  dispose = render(() => createComponent(OwnedFolderFiles, target), document.body); await flush();
  expect(api.summary).toHaveBeenCalledExactlyOnceWith("opaque");
  expect(find(".removal-files").textContent).toContain("unavailable");
  find(".removal-files button").click(); await flush();
  expect(find(".ri-empty").textContent).toContain("Could not read");
  expect(api.files).toHaveBeenCalledTimes(1);
});

it("shows every frozen program, filters on PID and restores the original confirmation", async () => {
  const programs = Array.from({ length: 64 }, (_, i) => ({ pid: 1000+i, label: "editor-" + i }));
  dispose = render(() => createComponent(TerminationPrograms, { programs }), document.body);
  expect(document.querySelectorAll("li")).toHaveLength(0);
  find(".removal-programs button").click(); await flush();
  expect(document.querySelectorAll("li")).toHaveLength(64);
  type("1063");
  expect(document.querySelectorAll("li")).toHaveLength(1);
  expect(find("li").textContent).toBe("editor-63 (PID 1063)");
  find(".removal-inspector .primary").click(); await flush();
  expect(find(".removal-programs").textContent).toContain("64 other programs");
});
