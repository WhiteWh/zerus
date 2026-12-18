import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { attachVideo, previewFrame } from "./activity-video";
import { sessionVideoControl, sessionVideoOpen } from "../../bridge";

vi.mock("../../bridge", () => ({
  sessionVideoOpen: vi.fn(),
  sessionVideoControl: vi.fn(async () => {}),
}));
const token = "1".repeat(32);
const granted = { token, url: "zerus-file://localhost/media%2F" + token, size: 3 };
const large = { ...granted, size: 2 ** 32 + 1 };
const lease = { port: 45678, id: "2".repeat(32) };
const sample = () => new Response(new Uint8Array([1, 2, 3]), { headers: { "content-type": "video/mp4" } });
const get = vi.fn(async () => sample());
const create = vi.fn((_: Blob) => "blob:clip");
const revoke = vi.fn();
const frame = () => Object.assign(new EventTarget(), {
  src: "", videoWidth: 1600, videoHeight: 900, setAttribute: vi.fn(),
  play: vi.fn(async () => {}), pause: vi.fn(), load: vi.fn(), removeAttribute: vi.fn(), remove: vi.fn(),
}) as unknown as HTMLVideoElement;
const tick = () => new Promise(resolve => setTimeout(resolve, 0));

beforeEach(() => {
  vi.clearAllMocks();
  vi.stubGlobal("navigator", { userAgent: "Macintosh" });
  vi.stubGlobal("fetch", get);
  vi.stubGlobal("URL", { createObjectURL: create, revokeObjectURL: revoke });
});
afterEach(() => vi.unstubAllGlobals());

describe("Activity video", () => {
  it("plays the granted bytes with their native MIME type and releases the URL on close", async () => {
    const video = frame(), fail = vi.fn();
    const stop = attachVideo(video, granted, fail);
    expect(video.src).toBe("");
    await tick();
    expect(get).toHaveBeenCalledWith(granted.url, expect.objectContaining({ credentials: "omit", cache: "no-store" }));
    expect(create.mock.calls[0][0]).toMatchObject({ type: "video/mp4", size: 3 });
    expect(video.src).toBe("blob:clip");
    expect(video.preload).toBe("metadata");
    expect(video.play).not.toHaveBeenCalled();
    video.dispatchEvent(new Event("loadedmetadata"));
    expect(video.play).toHaveBeenCalledOnce();
    stop();
    stop();
    expect(video.pause).toHaveBeenCalledOnce();
    expect(video.removeAttribute).toHaveBeenCalledWith("src");
    expect(revoke).toHaveBeenCalledExactlyOnceWith("blob:clip");
    expect(fail).not.toHaveBeenCalled();
  });

  it("discards late reads after the viewer is closed", async () => {
    const fail = vi.fn();
    const stop = attachVideo(frame(), granted, fail);
    stop();
    await tick();
    expect(create).not.toHaveBeenCalled();
    expect(fail).not.toHaveBeenCalled();
  });

  it("refuses partial, empty and non-video replies", async () => {
    const fail = vi.fn();
    for (const response of [
      new Response("part", { status: 206, headers: { "content-type": "video/mp4" } }),
      new Response(null, { headers: { "content-type": "video/mp4" } }),
      new Response("wrong", { headers: { "content-type": "text/plain" } }),
    ]) {
      get.mockResolvedValueOnce(response);
      const stop = attachVideo(frame(), granted, fail);
      await tick();
      stop();
    }
    expect(fail).toHaveBeenCalledTimes(3);
    expect(create).not.toHaveBeenCalled();
  });

  it("keeps direct native range playback for WebView2 and large Mac videos", () => {
    const http = "http://zerus-file.localhost/media%2F" + token;
    for (const source of [large, { ...granted, url: http }]) {
      const video = frame();
      const stop = attachVideo(video, source, vi.fn());
      expect(video.src).toBe(source.url);
      stop();
    }
    expect(get).not.toHaveBeenCalled();
    expect(sessionVideoOpen).not.toHaveBeenCalled();
  });

  it("sends coalesced progress even if WebKit claims the whole video is buffered", async () => {
    vi.stubGlobal("navigator", { userAgent: "Linux" });
    vi.mocked(sessionVideoOpen).mockResolvedValueOnce(lease);
    const video = Object.assign(frame(), {
      duration: 120, currentTime: 0, paused: false, readyState: 4, seeking: false,
      buffered: { length: 1, start: () => 0, end: () => 120 },
    });
    const stop = attachVideo(video, large, vi.fn());
    await tick();
    expect(sessionVideoOpen).toHaveBeenCalledWith(token);
    expect(video.src).toBe("http://127.0.0.1:45678/video/" + lease.id);
    expect(video.crossOrigin).toBe("anonymous");
    video.dispatchEvent(new Event("playing"));
    video.currentTime = 0.25;
    video.dispatchEvent(new Event("timeupdate"));
    video.currentTime = 5;
    video.dispatchEvent(new Event("timeupdate"));
    video.paused = true;
    video.dispatchEvent(new Event("pause"));
    video.seeking = true;
    video.dispatchEvent(new Event("seeking"));
    stop();
    stop();
    video.dispatchEvent(new Event("playing"));
    expect(vi.mocked(sessionVideoControl).mock.calls).toEqual([
      [lease.id, "play", 120, 0], [lease.id, "play", 120, 5],
      [lease.id, "hold", 120, 5], [lease.id, "read", 120, 5], [lease.id, "close", 0, 0],
    ]);
    expect(get).not.toHaveBeenCalled();
    expect(create).not.toHaveBeenCalled();
  });

  it("revokes a delayed grant for a tile that has scrolled away", async () => {
    vi.stubGlobal("navigator", { userAgent: "Linux" });
    vi.mocked(sessionVideoOpen).mockResolvedValueOnce(lease);
    const video = frame();
    attachVideo(video, large, vi.fn(), true)();
    await tick();
    expect(video.src).toBe("");
    expect(sessionVideoControl).toHaveBeenCalledExactlyOnceWith(lease.id, "close", 0, 0);
  });

  it("recovers a stuck post-seek clock once and respects pause, progress and disposal", async () => {
    vi.stubGlobal("navigator", { userAgent: "Linux" });
    vi.mocked(sessionVideoOpen).mockResolvedValueOnce(lease);
    const video = Object.assign(frame(), { duration: 120, currentTime: 0, readyState: 4, paused: false });
    const stop = attachVideo(video, large, vi.fn());
    await tick();
    vi.useFakeTimers();
    const seek = () => {
      video.dispatchEvent(new Event("seeking"));
      video.dispatchEvent(new Event("playing"));
    };
    try {
      seek();
      video.currentTime = 0.4;
      vi.advanceTimersByTime(600);
      seek();
      video.dispatchEvent(new Event("pause"));
      vi.advanceTimersByTime(600);
      expect(video.play).not.toHaveBeenCalled();
      seek();
      vi.advanceTimersByTime(600);
      expect(video.play).toHaveBeenCalledOnce();
      video.dispatchEvent(new Event("playing"));
      vi.advanceTimersByTime(600);
      expect(video.play).toHaveBeenCalledOnce();
      seek();
      stop();
      vi.advanceTimersByTime(600);
      expect(video.play).toHaveBeenCalledOnce();
    } finally {
      stop();
      vi.useRealTimers();
    }
  });

  it("falls back only within the Blob budget when the Linux port is unavailable", async () => {
    vi.stubGlobal("navigator", { userAgent: "Linux" });
    vi.mocked(sessionVideoOpen).mockResolvedValueOnce(null).mockResolvedValueOnce(null);
    const failed = vi.fn(), video = frame();
    const stop = attachVideo(video, large, failed);
    await tick();
    stop();
    expect(failed).toHaveBeenCalledOnce();
    expect(get).not.toHaveBeenCalled();
    const small = attachVideo(video, granted, failed);
    await tick();
    expect(video.src).toBe("blob:clip");
    small();
  });

  it("mounts one decoder, skips scrolled tiles and retains only a scaled frame", async () => {
    const video = frame(), fail = vi.fn(), drawImage = vi.fn();
    const canvas = { before: vi.fn(), getContext: () => ({ drawImage }) } as unknown as HTMLCanvasElement;
    vi.stubGlobal("document", { createElement: () => video });
    const first = previewFrame(canvas, granted, fail);
    const skipped = previewFrame(canvas, granted, fail);
    const last = previewFrame(canvas, granted, fail);
    skipped();
    expect(canvas.before).toHaveBeenCalledExactlyOnceWith(video);
    await tick();
    expect(video.src).toBe("blob:clip#t=0.1");
    video.dispatchEvent(new Event("loadedmetadata"));
    expect(video.play).not.toHaveBeenCalled();
    video.onloadeddata!(new Event("loadeddata"));
    expect(drawImage).toHaveBeenCalledWith(video, 0, 0, 640, 360);
    expect(video.remove).toHaveBeenCalledOnce();
    expect(revoke).toHaveBeenCalledExactlyOnceWith("blob:clip");
    expect(get).toHaveBeenCalledTimes(2);
    last();
    first();
    await tick();
    expect(video.remove).toHaveBeenCalledTimes(2);
    expect(create).toHaveBeenCalledOnce();
    expect(fail).not.toHaveBeenCalled();
  });
});
