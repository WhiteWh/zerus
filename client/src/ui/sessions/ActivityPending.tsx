import { Match, Switch } from "solid-js";
import { setDetailTab } from "../../store/ui";
import { terminal } from "../../store/terminal";
import { shellSession, type ActivitySource } from "../../store/activitySource";
import { Icon } from "../lib/icons";
import type { Session } from "./types";
import { tr } from "../../i18n";

/** Terminal-only sessions never read a first page. Recorded sources still do. */
export function ActivityPending(props: { source: ActivitySource; session: Session | undefined }) {
  return (
    <Switch fallback={<div class="act-older hint">{tr("Reading activity…")}</div>}>
      <Match when={props.session && !props.source.readOnly && shellSession(props.session)}>
        <div class="empty">
          <Icon name="square-terminal" size={28} />
          <h3>{tr("Activity isn’t recorded")}</h3>
          <p>{tr("Use the terminal to view output and enter commands.")}</p>
          <button type="button" class="btn" onClick={() => { terminal.opened(); setDetailTab("terminal"); }}>{tr("Open Terminal")}</button>
        </div>
      </Match>
      <Match when={props.source.stalled?.()}>
        <div class="empty">
          <Icon name="circle-alert" size={28} />
          <h3>{tr("Activity did not load")}</h3>
          <p>{tr("The session's computer did not answer in time.")}</p>
          <button type="button" class="btn" onClick={() => props.source.retry?.()}>{tr("Retry")}</button>
        </div>
      </Match>
    </Switch>
  );
}
