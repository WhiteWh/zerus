import { createSignal } from "solid-js";
import type { ImageSize } from "../../types";

export function imageSize(value: unknown): ImageSize | undefined {
  if (!value || typeof value !== "object") return;
  const { width, height } = value as ImageSize;
  if (Number.isSafeInteger(width) && Number.isSafeInteger(height) && width > 0 && height > 0 && width * height <= 64_000_000) return { width, height };
}

/** Each source has one mounted image. A recorded source becomes visible only
 * after that image loads; a failure keeps or restores the other working copy. */
export function createImageHandoff() {
  const [url, select] = createSignal<string>();
  const [visible, setVisible] = createSignal<string>();
  const [localSource, setLocalSource] = createSignal<string>();
  const [remoteSource, setRemoteSource] = createSignal<{ url: string; revision: number }>();
  let remoteRevision = 0;
  const failed = new Set<string>();
  const loadedSources = new Set<string>();
  function setUrl(source: string | undefined) {
    select(source);
    setVisible(source && loadedSources.has(source) ? source : undefined);
  }
  return {
    url,
    visible,
    localSource,
    remoteSource,
    local(value: string | undefined) {
      if (!value) return;
      const previous = localSource(), wasFailed = failed.has(value);
      failed.delete(value);
      setLocalSource(value);
      if (!url() || previous !== value || wasFailed) setUrl(value);
    },
    remote(value: string | undefined) {
      if (!value || (value === localSource() && !failed.has(value))) return;
      failed.delete(value);
      setRemoteSource({ url: value, revision: ++remoteRevision });
    },
    loaded(value: string, current: () => boolean): boolean {
      if (!current() || failed.has(value)) return false;
      const local = localSource() === value, remote = remoteSource()?.url === value;
      if (!local && !remote) return false;
      loadedSources.add(value);
      const workingLocal = localSource() && !failed.has(localSource()!);
      if (!url() || url() === value || (remote && !workingLocal)) setUrl(value);
      return true;
    },
    broken(value: string, current: () => boolean): boolean {
      if (!current() || (localSource() !== value && remoteSource()?.url !== value)) return false;
      failed.add(value);
      loadedSources.delete(value);
      if (url() === value) {
        const localValue = localSource(), remoteValue = remoteSource()?.url;
        const fallback = [localValue, remoteValue].find(source =>
          source && source !== value && !failed.has(source)
          && (source === localValue || loadedSources.has(source)));
        setUrl(fallback);
      }
      return true;
    },
    reset() {
      failed.clear();
      loadedSources.clear();
      setLocalSource(undefined);
      setRemoteSource(undefined);
      setUrl(undefined);
    },
  };
}
