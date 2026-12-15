import { Show } from "solid-js";
import { tr } from "../../i18n";
import { PROGRAM_LIST_CHANGED, unavailableServiceRemoval } from "./termination-offer";

/** No receipt or permission: manual review keeps its own native checks. */
export function CleanupOfferNotice(props: { error: string; review?: () => void }) {
  const unsupported = () => props.error === "termination_program_stop_unavailable";
  const changed = () => props.error === "The session state changed. Open its actions again.";
  const details = () => !unsupported() && !changed() && !unavailableServiceRemoval(props.error) && props.error !== PROGRAM_LIST_CHANGED;
  return <div role="status" class="cleanup-offer-notice">
    <p>{changed()
      ? tr("The session state changed. Open its actions again.")
      : unsupported()
      ? tr("Update Zerus before stopping programs in the working folder.")
      : props.error === PROGRAM_LIST_CHANGED
      ? tr("The program list changed or could not be checked. Review the working folder again.")
      : unavailableServiceRemoval(props.error)
      ? tr("Automatic folder removal after Terminate is unavailable for this agent in background mode. Review the folder manually.")
      : tr("Zerus couldn’t verify which programs to stop. Check again or keep the folder.")}</p>
    <Show when={!changed() && props.review}><button type="button" class="btn" onClick={props.review}>{tr("Review working folder…")}</button></Show>
    <Show when={details()}><details><summary>{tr("Details")}</summary><p class="dlg-error">{props.error}</p></details></Show>
  </div>;
}
