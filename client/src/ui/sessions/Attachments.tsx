import { MAX_MESSAGE_ATTACHMENTS } from "../../attachmentLimits";
import { composer } from "../../store/composer";
import { tr } from "../../i18n";
import { DraftAttachments } from "./DraftAttachments";

export function AttachmentsChip(props: { canPick: boolean; mention?: (reference: string) => void }) {
  return <DraftAttachments maxFiles={MAX_MESSAGE_ATTACHMENTS} owner={composer.view()?.handle} items={composer.view()?.attachments ?? []} canPick={props.canPick}
    locked={composer.locked()} pickDisabled={!composer.view()?.attachments_available}
    label={tr("Attach files to message")}
    pickTitle={composer.view()?.attachments_available === false ? composer.view()!.attachments_reason
      : tr("Attach files, paste an image, or drop files onto this session")}
    pick={() => void composer.attachFiles()} openFile={index => void composer.openAttachment(index)} mention={props.mention}
    remove={index => void composer.remove(index)} removed={composer.view()?.removed} undo={() => void composer.undo()} />;
}
