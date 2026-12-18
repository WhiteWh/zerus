import { MAX_TASK_ATTACHMENTS } from "../../attachmentLimits";
import { createMemo, Show } from "solid-js";
import { openTaskAttachment } from "../../bridge";
import { tr } from "../../i18n";
import { notify } from "../../store/actions";
import type { TaskEditorView } from "../../store/taskEditor";
import { DraftAttachments } from "../sessions/DraftAttachments";

/** Remount the open panel only when the native editor changes ownership. */
export function TaskAttachments(props: {
  handle?: number;
  files: TaskEditorView["files"];
  locked: boolean;
  pick: () => void;
  remove: (index: number) => void;
}) {
  const items = createMemo(() => props.files.map(file => ({
    ...file, path: file.thumbnail ? file.path : "", excerpt: null,
  })));
  const open = (index: number) => {
    const file = props.files[index];
    if (!file?.path) return;
    void openTaskAttachment(file.path).then(message => {
      if (message) notify("info", message);
    }).catch(error => notify("error", String(error)));
  };
  return <Show keyed when={props.handle}>{(_handle) =>
    <DraftAttachments maxFiles={MAX_TASK_ATTACHMENTS} portal items={items()} canPick locked={props.locked}
      label={tr("Attach files")} pickTitle={tr("Attach files (up to 8 files, 10 MiB each, 20 MiB per task)")}
      pick={props.pick} openFile={open} remove={props.remove} />
  }</Show>;
}
