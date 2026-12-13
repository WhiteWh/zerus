import { createSignal, Show, type JSX } from "solid-js";
import { Icon } from "../lib/icons";
import { tr } from "../../i18n";

/** Keep one box from first paint through fetch, decode, retry and failure. */
export function ImageFrame(props: { loading: boolean; ready: boolean; children?: JSX.Element }) {
  const busy = () => !props.ready && props.loading;
  return <span class="att-thumb att-image" aria-busy={busy()}>
    {props.children}
    <Show when={!props.ready}>
      <Show when={busy()} fallback={<Icon name="image" size={16} />}>
        <span class="busy-arc" role="status" aria-label={tr("Loading…")} />
      </Show>
    </Show>
  </span>;
}

export function DraftImage(props: { url: string }) {
  return <Show when={props.url} keyed fallback={<ImageFrame ready={false} loading={false} />}>{(url) => {
    const [state, setState] = createSignal<"loading" | "ready" | "failed">("loading");
    return <ImageFrame ready={state() === "ready"} loading={state() === "loading"}>
      <img src={url} alt="" hidden={state() !== "ready"}
        onLoad={() => setState("ready")} onError={() => setState("failed")} />
    </ImageFrame>;
  }}</Show>;
}
