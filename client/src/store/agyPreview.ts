import { createRoot, createSignal } from "solid-js";
import { agyPreviewSet, agyPreviewStatus, inTauri, type AgentPreviewProvider } from "../bridge";
import { loadAccounts } from "./accounts";

export type PreviewOutcome =
  | { outcome: "done" }
  | { outcome: "failed"; detail: string }
  | { outcome: "uncertain"; detail: string };

export type AgyPreviewState = "on" | "off" | "unavailable" | "unknown";

export interface AgyPreviewTransport {
  status(): Promise<{ ok?: boolean; preview?: string }>;
  set(on: boolean): Promise<{ ok?: boolean; preview?: string }>;
  refreshAccounts(): Promise<void>;
}

const errorText = (error: unknown) =>
  typeof error === "string" ? error : error instanceof Error ? error.message : String(error);

function tauriAgyPreview(provider: AgentPreviewProvider = "agy"): AgyPreviewTransport {
  return {
    async status() {
      if (!inTauri()) return { ok: true, preview: "off" };
      return agyPreviewStatus(provider);
    },
    async set(on: boolean) {
      if (!inTauri()) throw new Error("Agent preview needs the desktop app.");
      return agyPreviewSet(on, provider);
    },
    async refreshAccounts() {
      if (inTauri()) await loadAccounts(true);
    },
  };
}

export function createAgyPreview(transport: AgyPreviewTransport = tauriAgyPreview()) {
  return createRoot(() => {
    const [state, setState] = createSignal<AgyPreviewState>("unknown");
    const [readError, setReadError] = createSignal("");

    async function probe(): Promise<AgyPreviewState> {
      try {
        const reply = await transport.status();
        if (reply?.ok === true && (reply.preview === "on" || reply.preview === "off")) {
          setState(reply.preview);
          setReadError("");
          return reply.preview;
        }
        setState("unknown");
        setReadError("");
        return "unknown";
      } catch (error) {
        setState("unavailable");
        setReadError(errorText(error));
        return "unavailable";
      }
    }

    async function set(on: boolean): Promise<PreviewOutcome> {
      const wanted: AgyPreviewState = on ? "on" : "off";
      try {
        const reply = await transport.set(on);
        if (reply?.ok === true && reply.preview === wanted) {
          setState(wanted);
          setReadError("");
          void transport.refreshAccounts().catch(() => {});
          return { outcome: "done" };
        }
        return {
          outcome: "uncertain",
          detail: "The preview answer did not confirm the requested state.",
        };
      } catch (error) {
        const detail = errorText(error);
        if (detail.includes("not_allowed:") || detail.includes("invalid_usage:") || detail.includes("invalid_state:")) {
          return { outcome: "failed", detail };
        }
        return { outcome: "uncertain", detail };
      }
    }

    return {
      state,
      readError,
      probe,
      recheck: probe,
      set,
    };
  });
}

export const agyPreview = createAgyPreview();
export const agentPreviews = {
  qwen: createAgyPreview(tauriAgyPreview("qwen")),
  agy: agyPreview,
  hermes: createAgyPreview(tauriAgyPreview("hermes")),
};
