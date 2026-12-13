import { composer } from "../../store/composer";
import { tr } from "../../i18n";
import { DraftAttachments } from "./DraftAttachments";

export function AttachmentsChip(props: { canPick: boolean }) {
  return <DraftAttachments items={composer.view()?.attachments ?? []} canPick={props.canPick}
    locked={composer.locked()} pickDisabled={!composer.view()?.attachments_available}
    label={tr("Attach files to message")}
    pickTitle={composer.view()?.attachments_available === false ? composer.view()!.attachments_reason
      : tr("Attach files, paste an image, or drop files onto this session")}
    pick={() => void composer.attachFiles()} openFile={index => void composer.openAttachment(index)}
    remove={index => void composer.remove(index)} removed={composer.view()?.removed} undo={() => void composer.undo()} />;
}
