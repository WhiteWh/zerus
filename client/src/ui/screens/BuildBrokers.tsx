import { Match, Switch, createSignal, onMount } from "solid-js";
import { tr } from "../../i18n";
import { Icon } from "../lib/icons";
import * as bridge from "../../bridge";
import "../styles/build-brokers.css";

// Build brokers: the brokers' own page (hgs-executor broker-web), which this
// computer runs on its loopback with its broker key while Zerus runs. It shows
// every broker added there: their builds, binaries, cooked content, jobs,
// tests and devices, and fetches outputs as diffs against local files.
export function BuildBrokersScreen() {
  const [address, setAddress] = createSignal("");
  const [error, setError] = createSignal("");
  const load = () => {
    setError("");
    setAddress("");
    bridge.brokersPage().then(setAddress, (reason: unknown) => setError(reason instanceof Error ? reason.message : String(reason)));
  };
  onMount(load);
  return <div class="bb-screen">
    <Switch>
      <Match when={error()}>
        <div class="bb-note">
          <Icon name="circle-alert" size={18} />
          <div><b>{tr("The build brokers page did not open")}</b><p class="selectable">{error()}</p>
            <button type="button" class="btn" onClick={load}>{tr("Try again")}</button></div>
        </div>
      </Match>
      <Match when={!address()}><div class="bb-note muted">{tr("Opening the build brokers page")}</div></Match>
      <Match when={address()}>
        <iframe class="bb-frame" src={address()} title={tr("Build brokers")} referrerpolicy="no-referrer" allow="clipboard-write" />
      </Match>
    </Switch>
  </div>;
}
