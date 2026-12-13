import { createSignal } from "solid-js";
import { render } from "solid-js/web";
import { DraftImage } from "../ui/sessions/ImageFrame";
import { OutgoingMessage } from "../ui/sessions/Activity";
import type { ActivityItem } from "../ui/sessions/types";
import "../ui/styles/base.css";
import "../ui/styles/app.css";
import "../ui/styles/detail.css";

const path = `cache/${"a".repeat(64)}/pasted-image.png`;
const secondPath = `cache/${"b".repeat(64)}/second-image.png`;
const recordedPath = `cache/${"c".repeat(64)}/recorded-image.png`;
const replacementLocalPath = `cache/${"d".repeat(64)}/second-image.png`;
const changedDigestPath = `cache/${"e".repeat(64)}/pasted-image.png`;
const freshReceiptPath = `cache/${"e".repeat(64)}/recorded-image.png`;
let holdFetch = false;
let failFetch = false;
let failedReads = 0;
let racingReads = 0;
let replacementDigest: unknown;
let releaseFetch: (() => void) | undefined;
function takeHeldFetch() {
  const release = releaseFetch;
  releaseFetch = undefined;
  if (!release) throw new Error(`the receipt was not held at ${stage}`);
  return release;
}
const internals = {
  convertFileSrc(value: string, protocol: string) {
    return `${protocol}://localhost/${value.split("/").map(encodeURIComponent).join("/")}`;
  },
  invoke(command: string, args: Record<string, unknown>) {
    if (command === "attachment_fetch") {
      const request = (args.file as { request_id?: string }).request_id;
      let selected = request === "synthetic-image-request-b" ? secondPath : recordedPath;
      if (request === "synthetic-racing-receipt") {
        racingReads++;
        if (racingReads > 1) {
          replacementDigest = args.previewDigest;
          selected = freshReceiptPath;
        }
      }
      const answer = { path: selected, name: "pasted-image.png", mime: "image/png", bytes: 87, thumbnail: true, image_size: { width: 160, height: 100 } };
      if (typeof args.previewDigest === "string" && selected.split("/")[1] !== args.previewDigest) {
        return Promise.reject(new Error("synthetic receipt digest mismatch"));
      }
      if (failFetch) {
        failFetch = false;
        failedReads++;
        return Promise.reject(new Error("synthetic receipt read failed"));
      }
      if (!holdFetch) return Promise.resolve(answer);
      holdFetch = false;
      return new Promise<typeof answer>(resolve => { releaseFetch = () => resolve(answer); });
    }
    if (command === "attachment_pin" || command === "attachment_unpin") return Promise.resolve();
    return Promise.reject(new Error(`unexpected ${command}: ${JSON.stringify(args)}`));
  },
};
(window as unknown as { __TAURI_INTERNALS__: typeof internals }).__TAURI_INTERNALS__ = internals;

const file = { name: "pasted-image.png", caption: "[Image #1] pasted-image.png", mime: "image/png", meta: "1 KiB", request_id: "synthetic-image-request", index: 0, image: true, image_size: { width: 160, height: 100 } };
const localFile = { ...file, request_id: "", index: -1, own: true, preview_path: path };
const [item, setItem] = createSignal<ActivityItem>({ id: "local-synthetic-image", kind: "user", at: "", body: "Synthetic sent PNG", attachments: [localFile] });
const scope = { computer: "", name: "claude/synthetic/activity", conversation_id: "synthetic-conversation", archive_id: null };
const root = document.getElementById("root")!;
let stage = "send";
const sleep = (ms: number) => new Promise(resolve => setTimeout(resolve, ms));
const report = (value: unknown) => {
  (window as unknown as { webkit: { messageHandlers: { result: { postMessage(value: string): void } } } }).webkit.messageHandlers.result.postMessage(JSON.stringify(value));
};
async function decoded(expected = path) {
  const deadline = performance.now() + 10_000;
  while (performance.now() < deadline) {
    const image = [...root.querySelectorAll<HTMLImageElement>(".att-thumb img")].find(node => node.style.display !== "none");
    if (image?.complete && image.naturalWidth === 160 && image.naturalHeight === 100
      && image.getAttribute("src") === internals.convertFileSrc(expected, "zerus-file")) return;
    await sleep(30);
  }
  throw new Error(`PNG did not decode through the Activity row at ${stage}: ${root.querySelector(".att-card")?.outerHTML}`);
}

function geometry(pending: boolean) {
  const box = root.querySelector<HTMLElement>(".att-thumb")!;
  const bounds = box.getBoundingClientRect();
  if (bounds.width !== 96 || bounds.height !== 64 || !!box.querySelector('[role="status"]') !== pending
    || box.getAttribute("aria-busy") !== String(pending)) throw new Error(`Invalid image placeholder at ${stage}: ${box.outerHTML}`);
  const image = box.querySelector("img");
  if (image && !pending) {
    const frame = image.getBoundingClientRect();
    if (frame.width !== bounds.width || frame.height !== bounds.height || getComputedStyle(image).objectFit !== "scale-down")
      throw new Error(`Image left the fixed slot at ${stage}`);
  }
  return JSON.stringify([".act-body", ".att-card", ".att-thumb", ".att-caption"].map(selector => {
    const { x, y, width, height } = root.querySelector(selector)!.getBoundingClientRect();
    return [x, y, width, height];
  }));
}

async function checkDraft() {
  const dispose = render(() => <div class="att-pop"><div class="att-preview">
    <DraftImage url={internals.convertFileSrc(path, "zerus-file")} />
  </div></div>, root);
  const slot = root.querySelector<HTMLElement>(".att-preview .att-thumb")!;
  const before = slot.getBoundingClientRect();
  if (!slot.querySelector('[role="status"]') || before.height !== 240) throw new Error("Missing draft image placeholder");
  await decoded();
  const after = slot.getBoundingClientRect();
  if (slot.querySelector('[role="status"]') || before.height !== after.height || before.width !== after.width)
    throw new Error("Draft preview moved on decode");
  dispose();
}

async function run() {
  await checkDraft();
  const dispose = render(() => <OutgoingMessage item={item()} scope={scope} />, root);
  await decoded();
  const sentCard = root.querySelector(".att-card")!;
  const sentImage = root.querySelector(".att-thumb img")!;
  stage = "unbound to bound receipt";
  const failing = new URLSearchParams(location.search).has("receipt-failure");
  if (failing) failFetch = true; else holdFetch = true;
  setItem({ ...item(), attachments: [{ ...localFile, request_id: file.request_id, index: 0 }] });
  const fetchDeadline = performance.now() + 2000;
  while (!releaseFetch && !failedReads && performance.now() < fetchDeadline) await sleep(10);
  if (failing) {
    if (failedReads !== 1) throw new Error("the receipt read did not fail exactly once");
    await decoded();
    if (root.querySelector(".att-card") !== sentCard || root.querySelector(".att-thumb img") !== sentImage) throw new Error("a failed receipt read replaced the working local image");
    report({ failures: [], sent_image: true, failing_receipt: true });
    return;
  }
  if (!releaseFetch) throw new Error("the bound attachment was not fetched");
  if (root.querySelector(".att-card") !== sentCard || root.querySelector(".att-thumb img") !== sentImage) throw new Error("binding the receipt replaced the working local image");
  takeHeldFetch()();
  await decoded();
  stage = "native echo";
  setItem({ ...item(), attachments: [file] });
  await decoded();
  if (root.querySelector(".att-card") !== sentCard || root.querySelector(".att-thumb img") !== sentImage) throw new Error("native echo replaced the working attachment DOM");
  dispose();
  root.replaceChildren();
  stage = "reopen without image dimensions";
  setItem({ ...item(), attachments: [{ ...file, image_size: undefined }] });
  holdFetch = true;
  const disposeReopened = render(() => <OutgoingMessage item={item()} scope={scope} />, root);
  const placeholder = geometry(true);
  takeHeldFetch()();
  await decoded(recordedPath);
  if (geometry(false) !== placeholder) throw new Error("Activity geometry changed on preview decode");
  stage = "failed thumbnail";
  failFetch = true;
  setItem({ ...item(), attachments: [{ ...file, request_id: "missing" }] });
  await sleep(30);
  if (geometry(false) !== placeholder || !root.querySelector(".att-thumb svg")) throw new Error("Failed preview changed the slot");
  stage = "same-mount replacement";
  const reusedCard = root.querySelector(".att-card")!;
  setItem({ ...item(), attachments: [{ ...file, name: "second-image.png", caption: "[Image #1] second-image.png", request_id: "synthetic-image-request-b" }] });
  await decoded(secondPath);
  if (root.querySelector(".att-card") !== reusedCard) throw new Error("the in-place attachment change replaced its card node");
  setItem({ ...item(), attachments: [{ ...file, name: "second-image.png", caption: "[Image #1] second-image.png", request_id: "synthetic-image-request-b", own: true, preview_path: replacementLocalPath }] });
  await decoded(replacementLocalPath);
  if (root.querySelector(".att-card") !== reusedCard) throw new Error("a new local digest replaced the card node");

  disposeReopened();
  stage = "receipt held for original local digest";
  const racingFile = { ...file, request_id: "synthetic-racing-receipt", own: true, preview_path: path };
  holdFetch = true;
  setItem({ ...item(), attachments: [racingFile] });
  render(() => <OutgoingMessage item={item()} scope={scope} />, root);
  await decoded();
  const releaseStale = takeHeldFetch();
  // A second Activity view can keep the original shared receipt read alive.
  const sharedHost = document.createElement("div");
  document.body.append(sharedHost);
  const sharedItem = { ...item(), attachments: [{ ...file, request_id: racingFile.request_id }] };
  const disposeShared = render(() => <OutgoingMessage item={sharedItem} scope={scope} />, sharedHost);

  stage = "receipt pending across local digest change";
  holdFetch = true;
  setItem({ ...item(), attachments: [{ ...racingFile, preview_path: changedDigestPath }] });
  await decoded(changedDigestPath);
  releaseStale();
  await sleep(30);
  const images = [...root.querySelectorAll<HTMLImageElement>(".att-thumb img")];
  const replacement = images.find(node => node.getAttribute("src") === internals.convertFileSrc(changedDigestPath, "zerus-file"));
  if (!replacement) throw new Error("the replacement image disappeared");
  replacement.dispatchEvent(new Event("error"));
  const staleUrl = internals.convertFileSrc(recordedPath, "zerus-file");
  if (images.some(node => node.getAttribute("src") === staleUrl)) throw new Error("the old receipt crossed into the new digest generation");
  if (racingReads !== 2) throw new Error("the new generation did not admit its own receipt read");
  if (replacementDigest !== "e".repeat(64)) throw new Error("the new read omitted the replacement digest at the native boundary");
  takeHeldFetch()();
  await decoded(freshReceiptPath);
  disposeShared();
  sharedHost.remove();

  const racingCard = root.querySelector(".att-card");
  stage = "same-receipt echo after a digest change";
  setItem({ ...item(), attachments: [{ ...file, request_id: racingFile.request_id }] });
  await decoded(freshReceiptPath);
  if (racingReads !== 2) throw new Error("the same receipt echo restarted the native read");
  stage = "a different recorded-only receipt on the same card";
  setItem({ ...item(), attachments: [{ ...file, request_id: "synthetic-image-request-b" }] });
  await decoded(secondPath);
  if (root.querySelector(".att-card") !== racingCard) throw new Error("the recorded-only receipt replaced the card node");
  report({ failures: [], sent_image: true, held_receipt: true, native_echo: true, reopened: true, same_mount_replacement: true, local_digest_replacement: true, stale_receipt_dropped: true, digest_scoped_to_receipt: true });
}
void run().catch(error => report({ failures: [String(error)] }));
