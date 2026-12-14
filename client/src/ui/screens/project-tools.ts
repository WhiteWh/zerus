import { invoke } from "@tauri-apps/api/core";
import { inTauri } from "../../bridge";
import { tr } from "../../i18n";

export interface ProjectToolsBinding { project_id: string; folder_id: string; machine_id: string }
export type Collection = "folder" | "mcp" | "job" | "application";
export interface Permissions { read: boolean; write: boolean; delete: boolean }
export interface Peer { alias: string; machine_id: string; paired?: boolean; legacy_pair?: boolean }
export interface WorktreeAccess { checkout: string; owned: boolean }
export interface WorktreeChoice { id: string; checkout: string; branch: string | null }
export interface Access { machine_id: string; name: string; run_id: string; worktree?: WorktreeAccess }
export type ActionTarget = { server: string; tool: string };
export interface Member {
  name: string;
  path?: string;
  permissions?: Permissions | null;
  root?: string;
  transport?: "stdio" | "http";
  command?: string | null;
  endpoint?: string | null;
  disabled?: boolean;
  shared_with_worktrees?: boolean;
  worktree_http?: { mode: "shared" | "checkout"; application?: string | null; configured_routes?: number } | null;
  private_options?: boolean;
  fixed_tool?: string;
  kind?: "batch" | "program" | "script" | "inline";
  script?: string | null;
  timeout_seconds?: number;
  parameters?: { name: string; type: string }[];
  artifacts?: string[];
  binding?: string | null;
  process_name?: string | null;
  mode?: "interactive" | "headless";
  startup_seconds?: number;
  actions?: Record<string, ActionTarget>;
}
export interface ToolProfile { folders: Member[]; mcp: Member[]; jobs: Member[]; applications: Member[] }
export interface ProjectToolsView {
  binding: ProjectToolsBinding;
  checkout: string;
  project_name: string;
  computer: string;
  revision: string | null;
  profile: ToolProfile | null;
  grants: Access[];
  peers: Peer[];
  unavailable?: Partial<Record<"roots" | "mcp" | "jobs" | "applications", string[]>> | null;
}
export interface Review { token: string; origin?: string; preview?: ProjectToolsView; view?: ProjectToolsView; session?: Access; worktree?: WorktreeAccess }
export interface PairingPrompt { attempt: string; verification_code: string; expires_at: number }
export interface PairingRequest { attempt: string; project: string; executor: string; checkout: string; expires_at: number; approved: boolean }

interface Diagnostic {
  operation: string;
  detail: { reason: string; field?: string; collection?: string; registration?: string; limit_bytes?: number };
}

const actions: Record<string, () => string> = {
  show: () => tr("Open project tools"), create: () => tr("Create profile"), edit_application: () => tr("Edit application"), set: () => tr("Save registration"),
  remove: () => tr("Remove registration"), pair: () => tr("Pair computer"), review_import: () => tr("Review profile import"),
  import: () => tr("Import profile"), review_grant: () => tr("Review session access"), grant: () => tr("Grant session access"),
  revoke: () => tr("Revoke session access"), cancel_pair: () => tr("Cancel pairing"), enrollment: () => tr("Verify project tool pairing"),
  worktrees: () => tr("Find worktrees"),
};

const fields: Record<string, () => string> = {
  name: () => tr("Name"), path: () => tr("Folder"), checkout: () => tr("Checkout"), project_id: () => tr("Project"),
  primary_root: () => tr("Primary root"), root: () => tr("Root"), args: () => tr("Arguments"), env: () => tr("Environment"),
  transport: () => tr("Transport"), binding: () => tr("Checkout binding"), executable: () => tr("Executable"),
  script: () => tr("Script"), python: () => tr("Python recipe"), artifacts: () => tr("Artifact paths"), parameters: () => tr("Typed parameters"),
  process_name: () => tr("Process image name"), probe: () => tr("Readiness probe"), mode: () => tr("Desktop mode"),
  startup_seconds: () => tr("Startup window"), timeout_seconds: () => tr("Timeout"), actions: () => tr("Application actions"),
  fixed_read: () => tr("Fixed read tool"), overrides: () => tr("Tool overrides"), peer: () => tr("Peer computer"), session: () => tr("Exact session run"),
  read: () => tr("Read permission"), write: () => tr("Write permission"), delete: () => tr("Delete permission"), registrations: () => tr("Registrations"),
  workspace: () => tr("Workspace settings"), shared_with_worktrees: () => tr("Share with worktrees"), worktree_http: () => tr("Worktree endpoint"),
};

const fieldCorrections: Record<string, () => string> = {
  name: () => tr("Use a logical name of up to 64 letters, numbers, underscores or hyphens."),
  args: () => tr("Enter one argument per line and keep each argument within 4096 UTF-8 bytes."),
  path: () => tr("Choose an existing absolute folder."),
  root: () => tr("Choose a root registered in this profile."),
  executable: () => tr("Enter an absolute executable path."),
  script: () => tr("Enter the script path relative to the registered root."),
  transport: () => tr("Choose a supported transport and check its executable or endpoint."),
  binding: () => tr("Enter a path relative to the registered root or use a single dot for the root itself."),
  process_name: () => tr("Enter the process image basename."),
  probe: () => tr("Enter the readiness probe executable and a timeout from 100 to 5000 milliseconds."),
  startup_seconds: () => tr("Enter a startup window from 1 to 1800 seconds."),
  actions: () => tr("Choose both the MCP server and the tool for each action."),
  registrations: () => tr("Keep at most 16 registrations in each collection."),
  shared_with_worktrees: () => tr("Choose a shared folder outside the project checkouts."),
  worktree_http: () => tr("Choose a shared service or a registered application with endpoint discovery."),
};

function label(labels: Record<string, () => string>, key: string | undefined): string | undefined {
  return key && Object.hasOwn(labels, key) ? labels[key]() : undefined;
}

export function projectToolsError(error: unknown): { message: string; field?: string } {
  const refused = error as Partial<Diagnostic> | null;
  if (!refused || typeof refused !== "object" || !refused.detail || typeof refused.operation !== "string") {
    return { message: typeof error === "string" ? error : tr("Project tools could not confirm the request.") };
  }
  const { reason, field, collection, registration, limit_bytes: limit } = refused.detail;
  let correction: string;
  switch (reason) {
    case "catalog_busy":
      correction = tr("The shared project catalog is busy. Try again shortly.");
      break;
    case "worktree_unverified":
      correction = tr("Refresh worktrees and review an existing checkout from this repository.");
      break;
    case "checkout_mismatch":
    case "wrong_project":
      correction = field === "primary_root"
        ? tr("Choose the selected checkout or one of its folders as the primary root.")
        : tr("Select the project checkout this profile belongs to, then try again.");
      break;
    case "socraticode_root":
      correction = tr("Set the primary root to the selected checkout itself and select Primary for the SocratiCode server.");
      break;
    case "legacy_pair_root_conflict":
      correction = tr("Open Session access from the checkout used by the existing fixed pairing.");
      break;
    case "pairing_expired":
      correction = tr("Start another pairing attempt on the project computer.");
      break;
    case "pairing_verification":
      correction = tr("Check the verification code displayed on the project computer.");
      break;
    case "pairing_already_committed":
      correction = tr("The receiving computer saved the pairing. Select Check pairing on the project computer.");
      break;
    case "pairing_desktop_required":
      correction = tr("Unlock the receiving or project desktop and open Zerus there to continue pairing.");
      break;
    case "pairing_scope_changed":
      correction = tr("Refresh Projects on both computers before starting a new pairing attempt.");
      break;
    case "binding_argument_missing":
    case "binding_argument_mismatch":
      correction = tr("Enter the absolute path for Checkout binding as a separate Launcher argument.");
      break;
    case "request_too_large":
      correction = field === "saved_profile"
        ? tr("Remove unused registrations or shorten their options before saving.")
        : tr("Choose a smaller profile or shorten the registration options.");
      if (typeof limit === "number") correction += " " + tr("Maximum UTF-8 bytes") + " " + limit + ".";
      break;
    case "file_conflict": correction = tr("Refresh the profile and review the change again."); break;
    case "file_unavailable": correction = field === "profile_file"
      ? tr("Select a readable JSON profile file.")
      : tr("Choose an existing file inside the registered root."); break;
    case "stale_session": correction = tr("Refresh Session access and select the current run."); break;
    case "tool_not_granted": correction = tr("Verify the pairing in Session access before reviewing a run."); break;
    case "peer_mismatch": correction = tr("Select the verified peer for this project in Session access."); break;
    case "unsupported_peer": correction = tr("Use a peer with a compatible Zerus build."); break;
    case "outcome_unknown": correction = tr("Refresh Project tools and review the saved state before retrying."); break;
    case "local_unavailable": correction = tr("Open Project tools on the project computer and refresh the profile."); break;
    default:
      correction = field === "profile_file"
        ? tr("Select a valid JSON project profile.")
        : label(fieldCorrections, field) ?? (refused.operation === "review_import" || refused.operation === "import"
          ? tr("Correct the indicated field in the profile file and review the import again.")
          : tr("Check the indicated field and try again."));
  }
  const subject = label(actions, refused.operation) ?? tr("Project tools");
  const name = typeof registration === "string" && /^[A-Za-z0-9_-]{1,64}$/u.test(registration)
    ? " “" + registration + "”" : "";
  const fieldLabel = field === "args" && collection === "applications" ? tr("Launcher arguments") : label(fields, field);
  return { message: subject + name + ". " + (fieldLabel ? fieldLabel + ". " : "") + correction, field };
}

function native<T>(command: string, args: Record<string, unknown>): Promise<T> {
  return inTauri() ? invoke<T>(command, args) : Promise.reject("Project tools require the live desktop backend.");
}

export const projectTools = {
  request: <T = ProjectToolsView>(binding: ProjectToolsBinding, action: Record<string, unknown>) =>
    native<T>("project_tools_request", { binding, action }),
  editApplication: (binding: ProjectToolsBinding, revision: string, name: string) =>
    native<{ args: string[] }>("project_tools_request", {
      binding, action: { operation: "edit_application", revision, name },
    }),
  enrollment: <T>(project: string, action: Record<string, unknown>) =>
    native<T>("project_tools_enrollment", { project, action }),
  importProfile: (binding: ProjectToolsBinding) => native<Review | null>("project_tools_review_import", { binding }),
  confirm: (token: string) => native<ProjectToolsView>("project_tools_confirm", { token }),
  cancel: (token: string) => native<void>("project_tools_cancel", { token }),
};
