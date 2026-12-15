import { For, Show, createSignal, onMount, type Component } from "solid-js";
import { invoke } from "@tauri-apps/api/core";
import { tr } from "../../i18n";
import { inTauri } from "../../bridge";
import { machineName } from "./AnalyticsCards";
import type { UsageProfile } from "../../store/ui";
import { CenteredPage } from "../components/CenteredPage";
import { MachineLabel } from "../components/MachineLabel";
import { AnchoredPanel } from "../components/RangePanel";
import { AnalyticsSection } from "../screens/settings/Analytics";
import { Icon } from "../lib/icons";

export interface TokenProps {
  profile?: UsageProfile;
  page: () => HTMLElement;
  hosts: string[];
}
export function AnalyticsScreen(props: { profile?: UsageProfile; tokens: Component<TokenProps> }) {
  const tabs = ["tokens", "activity", "reliability", "voice"] as const;
  const [tab, setTab] = createSignal<(typeof tabs)[number]>("tokens");
  const [scope, setScope] = createSignal(props.profile?.host || "");
  const [profile, setProfile] = createSignal(props.profile);
  const [sources, setSources] = createSignal<{ peers: string[]; peer_limit: boolean }>({
    peers: [],
    peer_limit: false,
  });
  const [anchor, setAnchor] = createSignal<HTMLButtonElement>();
  let page!: HTMLElement;
  const choices = () => ["", "*", ...sources().peers];
  const label = (s: string) =>
    s === "*" ? (
      sources().peer_limit ? (
        tr("First 32 configured computers")
      ) : (
        tr("All configured computers")
      )
    ) : (
      <MachineLabel alias={machineName(s)} />
    );
  const close = () => setAnchor(undefined);
  const sync = () => {
    if (inTauri()) void invoke<{ peers: string[]; peer_limit: boolean }>("analytics_view").then(setSources, () => {});
  };
  onMount(sync);
  return (
    <CenteredPage
      page="analytics"
      scroller={(el) => {
        page = el;
      }}
    >
      <div class="tu-line tu-nav">
        <h2>{tr("Analytics")}</h2>
        <div class="tu-segment">
          <For each={tabs}>
            {(t, i) => (
              <button aria-pressed={tab() === t} onClick={() => setTab(t)}>
                {[tr("Tokens"), tr("Activity"), tr("Reliability"), tr("Voice")][i()]}
              </button>
            )}
          </For>
        </div>
        <button
          class="btn tu-scope"
          aria-haspopup="dialog"
          aria-expanded={!!anchor()}
          aria-label={tr("Selected computers")}
          onClick={(e) => {
            sync();
            setAnchor(e.currentTarget);
          }}
        >
          {label(scope())}
          <Icon name="chevron-down" size={13} />
        </button>
      </div>
      <Show when={anchor()}>
        {(a) => (
          <AnchoredPanel anchor={a()} title={tr("Selected computers")} close={close}>
            <div class="tu-sources">
              <For each={choices()}>
                {(s) => (
                  <button
                    class="btn"
                    aria-pressed={scope() === s}
                    onClick={() => {
                      if (s !== scope()) {
                        setProfile(undefined);
                        setScope(s);
                      }
                      close();
                    }}
                  >
                    {label(s)}
                    <Show when={scope() === s}>
                      <Icon name="check" size={14} />
                    </Show>
                  </button>
                )}
              </For>
            </div>
          </AnchoredPanel>
        )}
      </Show>
      <Show when={tab() === "tokens"} fallback={<AnalyticsSection tab={tab()} selection={scope()} />}>
        <Show keyed when={scope() || "@local"}>
          {(_scope) => (
            <props.tokens
              profile={profile()}
              hosts={scope() === "*" ? ["", ...sources().peers] : [scope()]}
              page={() => page}
            />
          )}
        </Show>
      </Show>
    </CenteredPage>
  );
}
