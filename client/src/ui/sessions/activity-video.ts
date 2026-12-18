import { sessionVideoControl, sessionVideoOpen } from "../../bridge";
import { MEDIA_TILE } from "./media";

// Keep in step with MEDIA_WHOLE in composer/files.rs. The native handler
// checks the actual file and MIME type again, even if the file changed.
const MAX_VIDEO_BYTES = 64 * 1024 * 1024;

export interface VideoSource { token: string; url: string; size: number }

/** Let the native writer follow playback. WebKitGTK's buffered ranges
 * can span the whole file even when only the seek target has arrived. */
function controlStream(video: HTMLVideoElement, id: string, signal: AbortSignal) {
  let previous = "", lastPosition = 0, lastDuration = 0;
  function update(force: boolean) {
    const duration = Number.isFinite(video.duration) ? video.duration : 0;
    const position = video.currentTime;
    const action = video.seeking || video.readyState < 2 ? "read"
      : video.paused ? "hold" : video.readyState < 3 || !duration ? "read" : "play";
    if (!force && action === previous && duration === lastDuration &&
        (action !== "play" || Math.abs(position - lastPosition) < 0.75)) return;
    previous = action;
    lastPosition = position;
    lastDuration = duration;
    void sessionVideoControl(id, action, duration, position).catch(() => {});
  }
  for (const event of ["loadedmetadata", "play", "playing", "pause", "canplay", "timeupdate", "seeking", "seeked", "waiting"]) {
    video.addEventListener(event, () => update(false), { signal });
  }
  // After a seek WebKitGTK can emit "playing" with HAVE_ENOUGH_DATA
  // while GStreamer remains paused on its first frame. Reassert play once
  // only if the clock stays stuck and the user still wants playback.
  let check: ReturnType<typeof setTimeout> | undefined;
  let checkSeek = false;
  video.addEventListener("seeking", () => { checkSeek = true; clearTimeout(check); }, { signal });
  video.addEventListener("pause", () => clearTimeout(check), { signal });
  video.addEventListener("playing", () => {
    if (!checkSeek) return;
    clearTimeout(check);
    const start = video.currentTime;
    check = setTimeout(() => {
      if (video.paused || video.ended || video.seeking || video.readyState < 3) return;
      checkSeek = false;
      if (video.currentTime - start >= 0.1) return;
      video.pause();
      void video.play().catch(() => {});
    }, 450);
  }, { signal });
  // Also keep an intentionally paused player alive. A lost webview leaves
  // no heartbeat and native expiry closes the file.
  const beat = setInterval(() => update(true), 10_000);
  signal.addEventListener("abort", () => { clearInterval(beat); clearTimeout(check); }, { once: true });
}

async function readVideo(url: string, signal: AbortSignal) {
  const response = await fetch(url, { signal, credentials: "omit", cache: "no-store" });
  if (response.status !== 200 || !response.headers.get("content-type")?.startsWith("video/")) {
    throw new Error("Video unavailable");
  }
  const blob = await response.blob();
  if (!blob.size || blob.size > MAX_VIDEO_BYTES) throw new Error("Invalid video size");
  return blob;
}

/** WebKitGTK cannot play zerus-file URLs. Acquire a separate revocable
 * HTTP source per decoder. Only a small video can fall back to a Blob. */
export function attachVideo(video: HTMLVideoElement, source: VideoSource, failed: () => void, poster = false) {
  const { url, token, size } = source;
  const controller = new AbortController();
  let objectUrl = "";
  const start = (src: string) => { video.src = poster ? src + "#t=0.1" : src; };
  // Autoplay forces preload=auto. WebKitGTK's 2 MiB GStreamer ring
  // buffer can then lose the MP4 header. Start after metadata instead.
  video.preload = "metadata";
  if (!poster) {
    video.addEventListener("loadedmetadata", () => {
      // If the webview requires a user gesture the Play button stays usable.
      void video.play().catch(() => {});
    }, { once: true, signal: controller.signal });
  }
  video.onerror = failed;
  const { signal } = controller;
  const linux = url.startsWith("zerus-file:") && /Linux/.test(navigator.userAgent);
  async function load() {
    if (linux) {
      const stream = await sessionVideoOpen(token);
      if (stream) {
        const { id, port } = stream;
        if (!/^[a-f0-9]{32}$/.test(id) || !Number.isInteger(port) || port < 1 || port > 65535) throw new Error("Invalid stream");
        const close = () => { void sessionVideoControl(id, "close", 0, 0).catch(() => {}); };
        if (signal.aborted) return close();
        signal.addEventListener("abort", close, { once: true });
        if (!poster) controlStream(video, id, signal);
        video.crossOrigin = "anonymous";
        start(`http://127.0.0.1:${port}/video/${id}`);
        return;
      }
      if (size > MAX_VIDEO_BYTES) throw new Error("Streaming unavailable");
    }
    if (signal.aborted) return;
    if (size > MAX_VIDEO_BYTES || !url.startsWith("zerus-file:")) return start(url);
    const blob = await readVideo(url, signal);
    if (signal.aborted) return;
    objectUrl = URL.createObjectURL(blob);
    start(objectUrl);
  }
  void load().catch(() => { if (!signal.aborted) failed(); });
  return () => {
    if (controller.signal.aborted) return;
    controller.abort();
    video.onerror = null;
    video.pause();
    video.removeAttribute("src");
    video.load();
    if (objectUrl) URL.revokeObjectURL(objectUrl);
  };
}

// Decode one visible tile at a time. Only its scaled frame lives on after
// capture. Opening the player never waits for the thumbnail queue.
const waiting = new Set<() => void>();
let decoding = false;
function nextFrame() {
  if (decoding) return;
  const next = waiting.values().next().value;
  if (!next) return;
  waiting.delete(next);
  decoding = true;
  next();
}

export function previewFrame(canvas: HTMLCanvasElement, source: VideoSource, failed: () => void) {
  let cancel: (() => void) | undefined;
  const start = () => {
    const video = document.createElement("video");
    video.muted = true;
    video.playsInline = true;
    // WebKitGTK fires loadeddata for detached or display:none videos but
    // draws transparent pixels. Keep a render box until the frame is copied.
    video.setAttribute("aria-hidden", "true");
    canvas.before(video);
    const finish = (error = false) => {
      if (!cancel) return;
      cancel = undefined;
      clearTimeout(timer);
      video.onloadeddata = null;
      detach();
      video.remove();
      decoding = false;
      if (error) failed();
      nextFrame();
    };
    cancel = () => finish();
    const timer = setTimeout(() => finish(true), 15_000);
    video.onloadeddata = () => {
      try {
        const { videoWidth: w, videoHeight: h } = video;
        const ctx = canvas.getContext("2d");
        if (!ctx || !w || !h) return finish(true);
        const scale = Math.min(1, MEDIA_TILE.width * 2 / w, MEDIA_TILE.height * 2 / h);
        canvas.width = Math.max(1, Math.round(w * scale));
        canvas.height = Math.max(1, Math.round(h * scale));
        ctx.drawImage(video, 0, 0, canvas.width, canvas.height);
      } catch {
        return finish(true);
      }
      finish();
    };
    const detach = attachVideo(video, source, () => finish(true), true);
  };
  waiting.add(start);
  nextFrame();
  return () => {
    waiting.delete(start);
    cancel?.();
  };
}
