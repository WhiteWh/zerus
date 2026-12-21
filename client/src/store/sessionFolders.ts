import type { Details, Target } from "../types";
import type { Session } from "../ui/sessions/types";
import type { ChildIdentity } from "../ui/sessions/actions-ui";
import { shellLaunch, snapshotOf } from "../ui/sessions/actions-ui";
import { absolute } from "../ui/sessions/path-forms";
import { platform } from "./shortcuts";
import type { MenuEntry } from "./ui";
import { computerOffline } from "./catalog";
import { stillListed } from "./actions";
import { toast } from "./notices";
import * as bridge from "../bridge";
import { tr } from "../i18n";

export interface FolderRequest {
  target: Target;
  archive_id: string | null;
  agent_id: string | null;
  directory: string;
  folder_launch?: { id: string; created: number };
}
export interface FolderStatus { folder: boolean; shell: boolean; folder_hint: string }

/** A child with no reported folder has no folder action; never borrow its parent's. */
export function folderRequest(s: Session, details?: Details, child?: ChildIdentity): FolderRequest {
  const launch = !child && shellLaunch(s);
  return {
    target: { computer: s.computer, name: s.name, run_id: details?.run_id || s.runId || "", conversation_id: details?.conversation_id || s.conversationId || "" },
    archive_id: s.archiveId || null,
    agent_id: child?.id ?? null,
    directory: child ? child.cwd ?? "" : details?.cwd ?? s.cwdPath ?? "",
    ...(launch && { folder_launch: { id: launch, created: s.created } }),
  };
}

/** Keep right-click free of filesystem reads. The native open checks the
 * session, its current directory and existence again before launching. */
export function rowFolderEntry(s: Session, details?: Details) {
  const request = folderRequest(s, details);
  const { target, directory } = request;
  const folder = !target.computer && target.run_id === (s.runId ?? "") && target.conversation_id === (s.conversationId ?? "")
    && absolute(directory, platform === "windows" ? "windows" : "posix") && !/\p{Cc}/u.test(directory);
  return folderEntries(s, request, { folder, shell: false }).folder;
}

/** The existing header buttons and menus share exactly the same click path. */
export function folderEntries(s: Session, request: FolderRequest, status?: Pick<FolderStatus, "folder" | "shell">): { folder: Extract<MenuEntry, { label: string }>; shell: Extract<MenuEntry, { label: string }> } {
  const shown = snapshotOf(s);
  const run = async (kind: "folder" | "shell") => {
    const live = stillListed(shown);
    if (!live || (request.folder_launch && shellLaunch(live) !== request.folder_launch.id)) return;
    try {
      const advisory = await bridge.sessionFolderOpen(request, kind);
      if (advisory) toast("Zerus: session opened, but not the way you asked", advisory, "warn");
    } catch (error) {
      toast(kind === "shell" ? tr("Could not open folder shell") : tr("Open folder"), String(error), "error", true);
    }
  };
  const identified = request.folder_launch
    ? shellLaunch(shown) === request.folder_launch.id && shown.created === request.folder_launch.created
      && !request.agent_id && !request.archive_id && !request.target.run_id && !request.target.conversation_id
    : !!request.target.run_id && !!request.target.conversation_id;
  const canOpen = identified && !!status?.folder;
  return {
    folder: { label: tr("Open folder"), icon: "folder-open", disabled: !canOpen,
      hint: canOpen ? tr("Open session folder in file manager\n%1", request.directory)
        : s.computer ? tr("Available only for sessions on this computer") : tr("Session folder is unavailable"), action: () => { if (canOpen) void run("folder"); } },
    shell: { label: tr("Open shell in session folder"), icon: "square-terminal", disabled: !identified || !status?.shell || computerOffline(s.computer),
      hint: tr("Open shell in session folder"), action: () => { void run("shell"); } },
  };
}
