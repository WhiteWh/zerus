//! Public hgs CLI. tmux remains the terminal supervisor; durable agent identity belongs to state.
use crate::{
    config::{self, Config},
    platform::{self, TabGuard},
    state::{
        self,
        backend::{DryRun, LaunchSpec, PaneField, Target, TerminalBackend},
    },
};
use serde_json::{json, Value};
#[cfg(unix)]
use std::process::Command;
use std::{
    borrow::Cow,
    env, fmt, fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::{Output, Stdio},
    time::{Duration, Instant},
};

#[derive(Debug)]
pub struct Error {
    pub code: i32,
    pub message: String,
}
impl Error {
    pub fn new(code: i32, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.message.fmt(f)
    }
}
impl std::error::Error for Error {}
impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        Self::new(1, error.to_string())
    }
}
pub type Result<T> = std::result::Result<T, Error>;

pub(crate) const USAGE: &str = r#"usage: hgs [@host] <cmd> [project] [-c [ID]] [-n tag] [-d] [--rc] [--dry-run] [-- args...]
       hgs @host project-tool call --json  call a granted project tool
       hgs project-tool profile put|show|grant|revoke --json   manage local project capability profiles
       project-tool-v1
       project-tool-mcp-v1
       hgs external register|checkpoint|handoff|inbox|ack|list --json   cooperative external chats (external-workstream-v1)
       hgs path-ref describe|validate|map   explicit lexical identity (JSON stdin)
       hgs mobile-peers --json        guarded direct-peer discovery (mobile-peer ABI 1)
       Mobile peer catalog ABI: mobile-peer-catalog-v1
       hgs approval-log begin|finish|list|detail  local automatic-approval journal (JSON stdin)
       hgs approval-review on|off|status [--json]  check DeepSeek approval cards for danger; safe ones run without asking
       hgs desktop serve|status [--json]   per-user background desktop service
       hgs desktop revoke --json          revoke desktop writers before Qt rollback
       hgs desktop watch|request --json    private local desktop-v1 IPC
       hgs desktop feed --json             passive owner source data, no reader launch
       hgs desktop registration --json    preview this user's passive service definition
       hgs desktop store-check --json     read-only: whether a start gets past the desktop store and its rollback backup
       hgs desktop registration --json --background    preview Unix background definition
       hgs desktop registration mode-check --json   verify an interactive mode-switch caller
       hgs desktop revoke-hold --json --request-id UUID   retain original rollback exclusion until stdin EOF
       hgs desktop registration install|remove|status --json   Windows interactive-user logon task
       hgs desktop notification-registration install|status --json   Windows Toast registration
       hgs desktop notification-registration remove --json --request-id UUID   after exact settled revoke
       hgs desktop import-evidence --json private staged migration input on stdin
       hgs desktop import-status --json --import-id UUID  read one import manifest
       Desktop service ABI: desktop-v1
       Desktop approval audit ABI: desktop-approval-audit-v1
       Desktop frontend request ABI: desktop-ui-request-v1
       Desktop ownership ABI: desktop-ownership-v1
       Desktop state preparation: desktop-state-prepare-v1
       Desktop ownership observation ABI: desktop-ownership-observation-v1
       Notification controls ABI: desktop-notification-controls-v1
       Desktop creation clone ABI: desktop-creation-clone-v1
       Desktop creation worktree ABI: desktop-creation-worktree-v1
       Desktop creation worktree receipt control: future-fence-v1
       Desktop creation launch ABI: desktop-creation-launch-v1
       Desktop task message ABI: desktop-task-message-v1
       Desktop task message references: desktop-task-message-reference-v1
       Desktop task message input review: desktop-task-message-input-review-v1
       Desktop deferred send ABI: desktop-deferred-send-v1
       Desktop question route: route-questions-v1
       Desktop deferred answer ABI: desktop-deferred-answer-v1
       Desktop Teams Person ABI: desktop-team-person-v1
       Desktop Teams Person actions ABI: desktop-team-person-actions-v2
       Desktop Teams Person placement fields: desktop-team-person-placement-v1
       Desktop Teams Person new task route fields: desktop-team-person-new-task-route-v1
       Desktop Teams lead contact: desktop-team-lead-contact-v1
       Desktop deferred answer update phase: desktop-deferred-answer-update-phase-v1
       Desktop deferred compact to send ABI: desktop-deferred-compact-to-send-v1
       Desktop deferred session resume ABI: desktop-deferred-session-resume-v1
       Desktop deferred session resume Codex readiness: desktop-deferred-session-resume-codex-v1
       Desktop task start reconcile ABI: desktop-task-start-reconcile-v1
       Desktop pending read import ABI: desktop-pending-reads-v1
       Desktop activation ABI: desktop-activation-v1
       Desktop maintenance ABI: desktop-maintenance-v1
       Desktop cache maintenance ABI: desktop-cache-maintenance-v1
       Desktop termination outcome ABI: desktop-termination-outcome-v1
       Desktop startup ABI: desktop-startup-v1
       Desktop logon registration ABI: desktop-logon-task-v1
       Desktop registration refresh ABI: desktop-registration-refresh-v1
       Desktop registration mode ABI: desktop-registration-mode-v1
       Desktop registration mode review ABI: desktop-registration-mode-review-v1
       Desktop registration first mode choice ABI: desktop-registration-mode-first-choice-v1
       Desktop service mode choice scope ABI: desktop-service-mode-choice-scope-v1
       Desktop Toast registration ABI: desktop-notification-registration-v1
        Desktop revoke ABI: desktop-revoke-v1
        Desktop revoke hold ABI: desktop-revoke-hold-v1
        Desktop import ABI: desktop-import-v1
        Desktop source feed ABI: desktop-source-feed-v1
        Desktop owner ABI: desktop-delegation-v1
        Desktop catalog ABI: desktop-catalog-v1
        Desktop catalog changes ABI: desktop-catalog-changes-v1
        Desktop catalog relay ABI: desktop-catalog-relay-v1
       hgs mobile-peer --json         guarded direct-peer native request from JSON stdin
       mobile-peer-send-outcome-v2
       mobile-peer-session-id-v1
       hgs [@host] voice <session> --json  send and inspect persistent voice messages (JSON stdin; voice-video-v1)
       hgs [@host] speech --json      host speech providers and durable jobs (JSON stdin)
       hgs [@host] analytics --json   private bounded computer analytics (JSON stdin)
       hgs [@host] analytics --json --token-report   read-only token bins (token-report-v1)
       hgs analytics --json --token-usage   local token usage (JSON stdin; usage-defaults-v1)
       hgs [@host] mobile phones|invite|revoke-phone <id> [--workspace ID --server URL] --json   phones paired through this mobile connection
       Speech profile management v1
       hgs [@host] cursor <folder> --new [-n name] [-d] [--account native-cursor|native-grok] [-- --model ID]
       Cursor ACP v1: cursor-native-v1; native fallback: -- --zerus-terminal
       hgs [@host] a <session>        attach by full name (see hgs ls)
       hgs [@host] a <session> --existing [--run-id ID]   attach only to this live run
       hgs [@host] ls                 sessions here and on peers
       hgs ls --json --local          this box as JSON (for the tray; no ssh)
       hgs [@host] status [--json] [--local]   version, sessions and background services here and on peers
       hgs [@host] version            this hgs version (also --version)
       hgs [@host] hooks <session> [--context] --json   read scoped hook health (hooks-health-v1)
       hgs [@host] hooks --account ID [--repair] --json   inspect or explicitly repair handlers
       hgs [@host] inspect <session> [--archive <id>] [--after <cursor>|--summary]   activity or compact state as JSON
       hgs [@host] inspect <session> --read-observation   raw shared reads for a current journal-backed main session
       hgs [@host] inspect <session> --current-read   with the reply and attention a read mark may acknowledge now
       hgs [@host] reference <session> --json [--archive ID] [--agent ID]   copy a session reference
       hgs self [--json]              the calling agent's own session reference
       hgs [@host] guide [topic]      how agents message, wait for, launch and stop sessions and use tasks
       hgs delegate [--agent A] [--to SESSION] [--file PATH]... [--edit PATH]... -- TASK   another model does a task in this folder
       hgs review [--agent A] [--to SESSION] [--focus TEXT] PATH...   another model reviews these files
       hgs inspect 'zerus://session?...'   resolve and inspect a referenced conversation
       hgs [@host] watch --json   long-lived NDJSON event stream (stdin control)
       Event stream ABI: watch-v1
       hgs [@host] processes <session> [--archive <id>]   observed shell commands as JSON
       hgs [@host] processes <session> --output ID | --stop ID --run RUN --conversation ID [--generation ID]
       hgs [@host] send <session> --json   submit message/attachments from JSON stdin
       hgs [@host] send-cancel <session> --json   cancel a message hgs still holds ({"request_id"})
       hgs [@host] send <session> --delivery-outcome-v2 --json   opt in to an exact terminal not-offered outcome
       hgs send <codex session> --observe --json   read whether a send to this computer's Codex session would be taken now, changing nothing
       hgs [@host] recovery action --scoped-json exact waiting-job control
       hgs [@host] recovery team-override   a team's reset wait for one session (JSON stdin)
       hgs [@host] history <session> --json bounded exact public history
       hgs [@host] history-projection <session> --json retired and refreshed history rows
       hgs [@host] graph snapshot --json   bounded saved relationship metadata (partial coverage)
       hgs [@host] host-access status|support|bind --json   multi-person host access: caller, provider support, binding
       hgs [@host] host-access share publish|memory|list|read|continue --json   shared project history and memory (JSON stdin)
       hgs [@host] host-access compute --json   one mediated remote file or command call (JSON stdin)
       hgs host-access remote-compute claude-args --host H --root R --json   local agent with remote tools only
       hgs [@host] wait begin|begin-external|publish-external|ack|finish|cancel|list|check-provider --json   explicit waits (JSON stdin)
       hgs [@host] team OPERATION --json   agent teams: plan, run, report and decide tasks (JSON stdin or --json-file PATH)
       hgs team outbox take|ack --json   a lead computer's worker collects its remote members' kept reports
       hgs find NUMBER [--json]   a session by its ID or name here, on machines and on computers that reach this one (reverse-lane-v1)
       hgs [@host] rules get|set|migrate --json   owner-managed iron rules, iron-rules-v1 (JSON stdin)
       hgs run --json [--wait] | --list --json   a build Zerus tracks as this session's work (JSON stdin)
       hgs test config|map|affected|durations|coverage|tools …   the project's tests (.zerus/tests.toml; hgs guide tests)
       hgs test runner --json   a test runner's side (test-runner-v1): the queue's suite of an exact commit, isolated
       hgs [@host] terminal <session> --json scoped terminal screen/input; draft/submit_draft for the composer draft
       hgs [@host] AGENT DIRECTORY --new -n TAG -d --launch-id UUID
       hgs account claude-gateway status|set|confirm-route --json   local experimental OmniRoute profile
       hgs account claude-gateway launch DIRECTORY --profile-revision UUID --launch-id UUID
       claude-omniroute-profile-v1
       hgs [@host] session-action <session> --json scoped native lifecycle action
       hgs session-action-status <session> --json read an original exact lifecycle receipt
       hgs @host --expect-machine ID session-action-status <session> --json
       lifecycle-receipt-status-v1
       hgs [@host] <command> --session-id ID ...   select a live or saved session by its durable ID instead of its name
       session-id-selector-v1
       session-launch-identity-v1
       session-labels-v1
       hgs [@host] <command> 'zerus://session?...' ...   select the session a reference names, on every session command
       session-reference-selector-v1
       hgs [@host] compact-context <session> --json compact the idle agent context using its native command
       hgs [@host] clear-context <session> --json   clear the idle agent context using its native command
       hgs [@host] interrupt <session> --json   interrupt the current turn, keep the session
       hgs [@host] attachment <session> --request ID --index N --conversation ID   read a sent attachment
       hgs [@host] file-read <session> --json   read a document on the conversation computer
       hgs @host download --path REMOTE_PATH --output LOCAL_FILE   download a copy through configured SSH or explicit WSL
       hgs @host tunnel --port PORT   forward a free local port to the peer's 127.0.0.1:PORT while stdin stays open (JSON)
       hgs [@host] answer <session> --json   answer an exact pending question from JSON stdin
       hgs [@host] answer <session> --observe --json   read a pending question's consent identity, changing nothing
       hgs [@host] delivery receipt <original-session-name> --json   read exact original send evidence from JSON stdin
       hgs [@host] parent <session> --json   read, adopt (as the calling agent), set or clear its parent session from JSON stdin
       hgs [@host] read <session> --json   mark the current reply/attention read (JSON stdin)
       hgs [@host] subagent retire <session> --json   retire an exact stale child record (JSON stdin)
       Subagent retirement ABI: subagent-retire-v1
       hgs [@host] favorite <session> --json   shared star (session-favorite-v1)
       hgs [@host] notifications <session> --json   shared mute preference (session-notifications-v1)
       hgs [@host] keep-warm <session> --json   keep the prompt cache warm for 1-7 hours or always (session-keep-warm-v1)
       hgs [@host] question-routing <session> --json   send this child's questions to its parent, the person's switch (session-question-routing-v1)
       hgs [@host] fork <session> [-n name] [-d] [--archive ID]  branch into a new conversation
       hgs [@host] switch <session> --agent A [--account ID] [-n tag] [--keep]
                                 continue in a new session with another agent or account
       hgs [@host] effort <session> --json   change this agent's effort from JSON stdin
       hgs [@host] settings <session> --json model and effort for this session (JSON stdin)
       hgs [@host] switch-account <session> --account ID --request-id UUID   move a running session to another account of its agent
       hgs [@host] switch-account <session> --to ID --request-id UUID   an account of another agent moves the session there with a handoff (also: session switch-account)
       hgs [@host] switch-account <session> --account ID --preview   what that choice would do and why it is refused; changes nothing
       hgs [@host] recovery get | set | action   automatic recovery policy (JSON stdin for writes)
       hgs [@host] search --query <text> [--limit N]   search saved session contents
       hgs [@host] search --indexed --query <text> [--limit 1..100] [--cursor C]   content-search-query-v1
       hgs [@host] search --index-status | --index-step | --index-discover | --index-catchup   bounded index diagnostics (JSON stdin for step)
       hgs [@host] schedules {<session>|--session-id ID} [--json]   native DeepSeek Schedule tasks (JSON stdin changes)
       hgs machine ls | set <alias> --json <profile> | remove <alias> | reset <alias>
       hgs machine resolve <alias>          effective SSH settings (no connection)
       hgs swarm get | preview PEER | join PEER | sync | worker   shared project catalog
       hgs swarm assign-launch --json   assign an exact launch to its selected project
       hgs swarm session-project --json  read an exact session's logical project choices
       hgs swarm assign-session --json   move only the exact session's project grouping
       hgs presence set --json        desktop idle/lock time from JSON stdin (written by the tray)
       hgs subagents-confirm get|set --json   ask before an agent starts subagents on this computer (JSON stdin for set)
       hgs session-upload-block get|set --json   block DeepSeek's session-log upload on this computer (JSON stdin for set)
       hgs sandbox-folder grant DIRECTORY --json   give this user the folder rights the DeepSeek sandbox needs
       hgs swarm preference get --json   shared phone notification timing
       hgs swarm preference set mobile_delivery VALUE --json   immediate|away|away_5|away_10|away_15|away_30
       hgs machine check <alias> | ssh <alias> [--directory PATH] | setup <alias> [--source <checkout>]
       hgs model-server list [--json] | status SERVER [--json] | up SERVER MODEL [--detach] | down SERVER MODEL [--yes] | logs SERVER [MODEL] [--lines N] | save --json | test --json   model servers on this computer (local private configuration)
       hgs [@host] account ls | add ID --provider AGENT --label NAME | rm ID | restore ID | login ID
       hgs [@host] account rename ID --label NAME | inspect ID [--refresh]
       hgs [@host] account default [ID]   show or select the default account for new sessions
       hgs [@host] account model-settings ID   inspect this account's native model catalog and launch defaults
       hgs [@host] account model-defaults ID --model MODEL [--effort LEVEL] [--revision REV]   defaults for new sessions
       hgs [@host] account automatic-budget ID [--max-used PERCENT|--off]   quota reserve for background work
       hgs [@host] account permissions ID --mode bypass|provider|default [--revision REV]   default: bypass for Claude, Codex and Kimi
       hgs [@host] account compact-on-expiry ID --enabled true|false [--revision REV]   compact Kimi before an expired-cache send (default on)
       hgs [@host] account permission-scope ID --scope account|computer [--revision REV]   share the permission mode across the account's computers, or keep it per computer
       hgs [@host] account mark ID [--color #RRGGBB|none] [--emoji EMOJI|none] [--if-unset] [--revision REV]   the account's color and emoji on session cards everywhere
       hgs [@host] account set-key native-dsh --json   save API key from private JSON stdin
       hgs machine file-proof <alias> --json   verify a scoped WSL file before explicit local mapping (wsl-file-proof-v1)
       hgs [@host] account bind-existing native-opencode --json   preview and bind one native conversation (opencode-bind-existing-v1)
       hgs [@host] account usage-key set zai --json   save a usage key from private JSON stdin once Z.ai answers its plan
       hgs [@host] account usage-key set zai --key new|ID [--expect MARKER] --json   add or replace a plan key
       hgs [@host] account usage-key accounts zai --json   list eligible Claude profiles without their keys
       hgs [@host] account usage-key set zai --key new --from-account PROFILE [--label NAME]   copy a key locally
       hgs [@host] account usage-key rm zai [--key ID] [--expect MARKER] --revision REV   remove a saved usage key
       hgs [@host] account usage-key use zai --key ID [--expect MARKER] --revision REV   choose the limits shown for OpenCode
       hgs [@host] account inspect --session NAME --plan-key ID --refresh   show these limits on a matching OpenCode session
       hgs [@host] account inspect --usage-key zai --key ID [--refresh]   the exact key's plan limits
       hgs [@host] account start native-opencode   start the shared OpenCode service if none runs; inspection never starts it
       hgs [@host] account favorite native-opencode --model PROVIDER/MODEL --favorite on|off --request-id UUID   star an OpenCode model on that computer
       hgs [@host] account models native-opencode [--location DIR]   every OpenCode model of that computer and folder as JSON; never starts OpenCode
       hgs [@host] account install codex|claude|kimi|dsh|qwen|hermes|agy|opencode   install an agent in this terminal
       hgs [@host] account inspect --session SESSION [--refresh]
       hgs [@host] account inspect --usage-key zai [--refresh]   the plan's limits of the saved usage key
       hgs account copy ID --from MACHINE --to MACHINE --as NEW_ID [--label NAME]
       hgs [@host] claude-app ls | resume ID [-n NAME] [-d] [--force]   continue a Claude desktop app session (JSON list)
       hgs [@host] socraticode status|start|stop|connect PATH [--qdrant native|docker] | install | install-qdrant   a folder's SocratiCode index (JSON; extension, cargo feature socraticode)
       hgs [@host] worktrees --path PATH [--refresh] [--json]   existing checkouts as JSON
       hgs [@host] git-status --path PATH --json   read-only checkout/publication status
       hgs [@host] git-diff --path PATH --json     read-only diff against HEAD (256 KiB)
       hgs [@host] worktrees create --path REPO --branch NAME --destination PATH [--base HEAD] [--clone] [--sandbox] [--json]
       hgs [@host] worktrees create ... --request-id UUID --receipt --json   durable creation, no replay
       hgs [@host] worktrees status|cancel --request-id UUID --json   original creation receipt
       hgs worktrees recover-receipts --start-fresh --json   start a separate Mac receipt store for future requests
       hgs @host --expect-machine ID worktrees recover-receipts --start-fresh --json   recover on the verified Mac
       hgs [@host] worktrees issue-request --json   issue an ID in the separate receipt store
       Worktree creation ABI: worktree-requests-v1
       hgs [@host] worktrees review --path PATH [--worktree WORKTREE] [--json]   cleanup verdicts and fingerprints
       hgs [@host] worktrees programs --json   bounded read-only native program manifest (stdin)
       Worktree programs ABI: worktree-programs-v1
       hgs [@host] worktrees program-holder --json   bounded read-only native checkout custody (stdin)
       Worktree program custody ABI: worktree-program-custody-v1
       Worktree program presentation ABI: worktree-program-presentation-v1
       hgs worktrees program-stop --json   original native-confirmed program stop (private stdin)
       hgs worktrees program-stop-status --json   original result only, never replay (stdin)
       Worktree program stop ABI: worktree-program-stop-v1
       hgs worktrees program-cleanup --json   original live Remove continuation (private stdin)
       hgs worktrees program-cleanup-status --json   original removal result only (stdin)
       Worktree program cleanup ABI: worktree-program-cleanup-v1
       hgs [@host] worktrees policy get|set --json   worktree-maintenance-v1 (host-local cleanup rules)
       hgs [@host] worktrees sweep --json   one bounded automatic cleanup step
       hgs [@host] worktrees inspect --path WORKTREE --common-dir DIR [--file RELATIVE_PATH] [--json]   bounded read-only changes
       hgs [@host] worktrees inspect --path WORKTREE --common-dir DIR --local-data QUERY --json   page local changes and ignored files
       hgs worktrees inspect --path WORKTREE --common-dir DIR --blockers-only --recorded-machine ID --owner-id ID --json   current blockers without cleanup settlement
       hgs [@host] worktrees remove --path WORKTREE --common-dir DIR --fingerprint HASH [--ignored-fingerprint HASH] [--discard-fingerprint HASH] [--preserve-archive-restore] [--delete-branch] [--json]
       hgs [@host] worktrees keep-folder --path FOLDER --common-dir DIR --fingerprint HASH [--request-id ID] [--json]   forget a partial-removal record; the folder stays
       hgs [@host] worktrees delete-leftover --path FOLDER --common-dir DIR --fingerprint HASH --confirm-delete [--process-fingerprint HASH] [--request-id ID] [--json]   delete a reviewed leftover's files; the branch stays
       hgs [@host] worktrees leftovers [--json]   partial-removal leftovers whose repository is gone
       Worktree leftover ABI: worktree-leftovers-v1 (review "leftovers" after a partial removal, catalog "leftovers" count)
       Worktree leftover deletion ABI: worktree-leftover-delete-v1
       Worktree leftover keep ABI: worktree-leftover-keep-v1 (request-bound keep-folder outcome)
       Mobile worktree ABI: worktrees-v1 (catalog/create/verified project placement)
       hgs [@host] repository check|clone --url URL --parent PATH --name NAME --json
       hgs [@host] repository status --request-id UUID --json
       Repository acquisition ABI: repository-clone-v1
       Mobile repository acquisition ABI: repository-acquisition-v1
       Mobile Git status ABI: git-status-v1
       Mobile model servers ABI: model-servers-v1 (model-server overview --json)
       Mobile project assignment ABI: session-project-v1
       Mobile clear-context ABI: dismiss-prompt-v1
       session-favorite-v1
       session-notifications-v1
       session-keep-warm-v1
       delivery-receipt-v1
       desktop-claude-outbox-status-v1
       receipt-index-codex-queue-page-v1
       native-send-outcome-v2
       session-question-routing-v1
       session-question-routing-v2
       question-route-person-v1
       question-route-person-v2
       retired-provider-selector-v1
       agy-terminal-v1
       session-parent-v1
       session-parent-project-v1
       launch-parent-v1
       child-startup-trust-v1
       claimed-parent-v1
       hgs [@host] dirs [--hidden] [path]   directories as JSON (default: home)
       hgs [@host] dirs --create <path> [--request-id UUID]   create one folder (existing parent)
       hgs [@host] path-info --path <path>   whether a path exists, its kind and size (JSON schema 1); reads no content
       hgs [@host] kill <session> [--archive <id>]
       hgs [@host] rename <session> <new-full-name> [--archive <id>]
       hgs [@host] archives --json [--bounded]   date-filtered archive pages (JSON stdin); --bounded caps counts at 10,000 and each scan at 25,000 rows
       archive-bounded-pages-v1
       hgs acknowledge-input <session> --json   person-only keyless release (exact review on stdin)
       input-acknowledgment-v1
       hgs [@host] archive <session> [--with-children]   move a stopped conversation to Archive
       hgs [@host] terminate <session> [--expected-run-id ID] [--with-children]   stop and keep the conversation in Archive
       hgs [@host] pause <session>|--all       save and gracefully close idle agents
       hgs [@host] resume <session>|--all [-d] [--archive <id>]   restore exact conversations
       hgs [@host] resume <session> --fresh [-d] [--expected-run-id ID]   same settings, new conversation
       hgs notify [--bell] <session> [text]   event for the tray (no tray = no-op)
       hgs project ls [--json] | add <name> <dir> | set <name> <dir> | rm <name>
       hgs project config get|set|move|find --json   project memory (RustCodeLore), project-memory-v1 (JSON stdin)
       hgs project setup [PROJECT] [--json] | set --json | connect PROJECT COMPUTER [--workspace PATH]   where a project's agents run, AI access, pairing (project-setup-v1)
       hgs project route PROJECT COMPUTER on|off|tools|folder [--workspace PATH]   change where a project's agents run, at once
       hgs project workflow <op> --json   Session Workflow, session-workflow-v1 (JSON stdin): draft, run, designer and template operations; `hgs project workflow` lists them
       hgs task list|get|add|edit|move|stage|target|start|send|handoff|cancel|report|comment|settings …   project tasks (JSON; agents read one line)
       hgs task list --project P --stage S --limit N [--after|--before CURSOR] [--if-revision R]   one indexed page
       hgs task attachment REF --file N [--entry ID]   one task file's bytes, for metadata-only history pages
       hgs task exchange|digests --json                 the phone's task exchange (mobile)
       hgs task report-attempt REF --attempt UUID [--progress|--ready|--blocked] [--considered REV]   pinned execution report (report-attempt-v1)
       hgs task begin-attempt REF --attempt UUID [--json]   inactive task-scoped acknowledgement
       hgs task control plan|execute|status --json   inactive task controls (JSON stdin)
       hgs task mobile-send|mobile-cancel|mobile-done --json   the phone's task actions (mobile)
       Mobile task identity ABI: task-session-identity-v2
       Mobile task media ABI: task-media-upload-v1
       Mobile task edit ABI: task-admitted-edit-v1
       hgs [@host] team preview on|off|status | catalog | template | create | list | waiting | status | inbox | queue | cards | journal | current | admit | route | accept | return | reassign | hold | release | cancel | reply | ask | pause-member | resume-member | stop-member | archive-member   Agent Teams (preview; JSON on stdin)
       hgs preview agy on|off|status [--json]   per-computer Google Antigravity preview switch
       hgs preview qwen|hermes on|off|status [--json]   per-computer agent preview switches
       hgs clip                       PNG from this box's clipboard to stdout (rc 1: no image)
       hgs paste <session> <pane> [client]   the tmux C-v binding; not for hand use
  cmd      claude | codex | kimi | qwen | hermes | cursor (know --resume) | opencode (native API) | sh (login shell) | any command
  project  name from ~/.config/hgs/projects, a path, or omitted = current dir
  -c       resume the dir's last conversation (claude/kimi/qwen -c, codex resume --last)
  -c ID    resume this exact conversation UUID; --resume=ID is also accepted
  -n tag   separate session <cmd>/<project>/<tag>
  --account ID   use a named native agent profile for this session
  --permissions provider|bypass|native:<json>   this session's discovered native permission selection instead of the account's
  --local-model NAME   this session's model of a local Ollama account (claude)
  --model-server NAME   this session runs on a model server's API (needs --model MODEL; a new session)
  --model PROVIDER/MODEL   OpenCode or DeepSeek native model for a new session
  --effort VARIANT   OpenCode or DeepSeek effort; needs --model, one of that model's effort_options (omit for the model's default)
  --new    always create a separate session; generate a name unless -n is given
  -d       start detached (do not attach)      --fresh  explicitly replace a saved conversation
  --rc     claude --remote-control (phone)     --bare   ignore a project run_<cmd>.sh/.ps1 launcher
  --dry-run  print the tmux/ssh command
~/.config/hgs/config sets HGS_SELF (names that mean "this box") and HGS_PEERS
(the ssh aliases that hgs ls polls and @host hops to); environment variables win.
The terminal tab is renamed while attached (HGS_TAB=0 disables this); HGS_TAB_COLORS
sets per-box colours in Konsole. Configuration uses NAME=value assignments.
Ctrl+V in a session attached from a peer pulls the image from that box's clipboard.
--client <peer> identifies the attaching box; @host hops set it automatically.
Saved names resume their exact conversation; --fresh explicitly replaces the binding.
Launch options apply only when a session is CREATED; existing sessions attach as is.
Claude/Codex/Kimi install tracking hooks; Codex hooks need trust in /hooks.
pause refuses untracked/busy sessions. Saved sessions survive reboot; a opens them again.
Archive holds completed conversations; only explicit resume --archive restores them.
terminate stops a tracked session and preserves it in Archive; kill explicitly forgets it.
terminate/archive --with-children then end the session's live child sessions, each by its own rules.
pause/resume --all covers tracked terminal agents; OpenCode uses exact per-session controls.
resume --all excludes Archive. kill --archive forgets only that archived entry.
rename changes the session label while preserving its agent/project, process and conversation.
"#;

/// Fails where this computer runs no local sessions (a Windows computer whose local
/// sessions are not enabled). Forwarded `@host` commands never reach it.
fn local_sessions() -> Result<()> {
    if platform::local_sessions() {
        Ok(())
    } else {
        Err(Error::new(2, platform::LOCAL_SESSIONS_UNSUPPORTED))
    }
}

// Repository preparation owns only its checkout and receipt. Like the existing
// configuration/control commands, it does not require or enable a session host.
fn needs_local_sessions(command: &str) -> bool {
    !matches!(command, "ls" | "watch" | "machine" | "presence" | "swarm" | "project" | "account" | "speech" | "analytics" | "graph" | "wait" | "team" | "rules" | "mobile" | "hooks" | "repository" | "session-action-status" | "delivery" | "subagent" | "path-info")
}

/// Fails unless this process may run what the processes of a session run:
/// `--run`, the session's supervisor, and `__state`, which its tracking hooks
/// call. That is wherever local sessions run, and on Windows also inside a
/// session of an isolated test host (spec D2). A control console refuses both
/// with exit code 2, as in Phase 1.
fn session_process() -> Result<()> {
    state::session_operations().map_err(|error| Error::new(2, error))
}
#[cfg(unix)]
fn mobile_peers(config: &Config, args: &[String]) -> Result<i32> {
    crate::mobile_peers::dispatch(config, args)
}
#[cfg(not(unix))]
fn mobile_peers(config: &Config, args: &[String]) -> Result<i32> {
    #[cfg(windows)]
    if args.first().is_some_and(|op| matches!(op.as_str(), "__mobile-peer-identity" | "__mobile-peer-local")) {
        return crate::mobile_peers::dispatch(config, args);
    }
    let _ = (config, args);
    Err(Error::new(
        2,
        "One-hop mobile peer routing is unavailable on a Windows gateway; local Windows sessions are supported.",
    ))
}
/// The refusal of every `send ... --observe` but the supported one.
const OBSERVE_ONLY: &str =
    "hgs send --observe takes exactly `hgs send <codex session> --observe --json` on this computer";

/// The one disposition of the send's effect-free observation
/// (zerus-5wmh.66.4.10, .10.1). It runs first, before the helper
/// rendezvous, any machine guard, `@host` or `--client` forwarding, a dry
/// run, a session reference or `--session-id` selection, label repair,
/// provider routing and stdin. Only the desktop service's own call goes on,
/// straight to the observation: exactly `hgs send <session> --observe
/// --json`, naming a local Codex session by its plain name. Any other argv
/// with `send` and `--observe` before a `--` separator refuses with no
/// effect. `None`: not an observation.
fn observe_gate(args: &[String]) -> Option<Result<i32>> {
    let head = args.split(|arg| arg == "--").next().unwrap_or_default();
    if !(head.iter().any(|arg| arg == "--observe") && head.iter().any(|arg| arg == "send")) {
        return None;
    }
    Some(match args {
        [send, name, observe, json]
            if send == "send"
                && observe == "--observe"
                && json == "--json"
                && zerus_client_core::desktop::session_resume::observed(name)
                && !name.contains('@') =>
        {
            platform::prepare_environment();
            local_sessions().and_then(|()| state::observe_send(name).map_err(|e| Error::new(1, e)))
        }
        _ => Err(Error::new(2, OBSERVE_ONLY)),
    })
}
fn state_command(verb: &str, args: &[String]) -> Result<i32> {
    let mut command = vec![verb.to_owned()];
    command.extend_from_slice(args);
    state::dispatch(&command).map_err(|e| Error::new(1, e))
}

/// WhiteWh fork: settings hgs keeps for this computer (U19, U22). They live in
/// its state, where the hooks that follow them run, so they need no local
/// sessions; they are never an agent launch.
fn kept_setting(command: &str) -> bool {
    matches!(command, "subagents-confirm" | "session-upload-block")
}

/// What a `@host` that is a WSL profile of this computer runs: every command
/// in that distribution, except a download, which publishes on this Windows
/// client, and a `kept_setting`, which never leaves this computer. None for
/// any other host.
fn wsl_forward(config: &Config, target: &str, command: &str, args: &[String], dry: bool) -> Option<Result<i32>> {
    if target.is_empty() || config.is_self(target) {
        return None;
    }
    let profile = crate::wsl::profile(config, target)?;
    if kept_setting(command) {
        return Some(setting_command(false, command, args, dry));
    }
    // Download publishes on this Windows client. Its output path must
    // never be forwarded as a Linux receiver destination.
    if command == "download" {
        return Some(crate::download::dispatch(config, target, args, dry));
    }
    if command == "tunnel" {
        return Some(crate::tunnel::dispatch(config, target, args, dry));
    }
    Some(crate::wsl::run(profile, command, args, dry))
}

/// A `kept_setting` command. Only this computer's: its owner gate trusts a set
/// from a process outside every agent session, which an SSH hop or a WSL
/// distribution cannot prove.
fn setting_command(local: bool, command: &str, args: &[String], dry: bool) -> Result<i32> {
    if !local {
        return Err(Error::new(1, format!("hgs {command} changes the computer it runs on; run it on that computer")));
    }
    if dry {
        return Err(Error::new(1, format!("hgs {command} does not support --dry-run")));
    }
    state_command(command, args)
}
/// The owner's one-click fix for a DeepSeek session that cannot start: give
/// this user inheritable full control of one folder, the grant the sandbox
/// needs (U34). Only this user's own rights change, and only when the check
/// says the sandbox lacks them; the result is checked again before it is told.
fn sandbox_folder(args: &[String]) -> Result<i32> {
    if args.first().map(String::as_str) != Some("grant") {
        return Err(Error::new(1, "usage: hgs sandbox-folder grant DIRECTORY [--elevated] --json"));
    }
    let path = require(args, 1, "Missing folder")?;
    let folder = Path::new(path);
    if !folder.is_absolute() || !folder.is_dir() {
        return Err(Error::new(1, format!("{path} is not an existing absolute folder")));
    }
    #[cfg(windows)]
    {
        let fail = |error: std::io::Error| Error::new(1, format!("Could not change the rights of {path}: {error}"));
        if crate::platform::sandbox_folder_problem(folder).map_err(fail)?.is_none() {
            println!("{}", serde_json::json!({"status":"ok","path":path}));
            return Ok(0);
        }
        // T-o8dps1: --elevated asks Windows for an administrator's approval
        // first; the rights are checked again as this user either way.
        if has(args, "--elevated") {
            crate::platform::grant_full_control_elevated(folder).map_err(fail)?;
        } else {
            crate::platform::grant_full_control(folder).map_err(fail)?;
        }
        if let Some(problem) = crate::platform::sandbox_folder_problem(folder).map_err(fail)? {
            return Err(Error::new(1, format!("The grant did not take: {problem}")));
        }
        println!("{}", serde_json::json!({"status":"granted","path":path}));
        Ok(0)
    }
    #[cfg(not(windows))]
    {
        println!("{}", serde_json::json!({"status":"ok","path":path}));
        Ok(0)
    }
}
fn parent_peer_marker(args: &[String]) -> &'static str {
    if has(args, "--project") {
        "session-parent-project-v1"
    } else {
        "session-parent-v1"
    }
}

fn parent_peer_script(remote_args: &[String]) -> String {
    let marker = parent_peer_marker(remote_args);
    platform::remote_sh(&format!("if ~/.local/bin/hgs --help 2>/dev/null | grep -qEx '[[:space:]]*{marker}[[:space:]]*'; then exec ~/.local/bin/hgs {}; else echo 'hgs: update the selected computer to change parent sessions' >&2; exit 1; fi", platform::join(remote_args)))
}

#[cfg(all(test, unix))]
#[test]
fn parent_project_peer_requires_the_new_marker_before_delivering() {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    use std::process::Stdio;

    let home = tempfile::tempdir().unwrap();
    let bin = home.path().join(".local/bin");
    std::fs::create_dir_all(&bin).unwrap();
    let hgs = bin.join("hgs");
    std::fs::write(
        &hgs,
        "#!/bin/sh\nif [ \"$1\" = --help ]; then printf '%s\\n' session-parent-v1 \"$NEW_PARENT_MARKER\"; exit; fi\ncat",
    ).unwrap();
    std::fs::set_permissions(&hgs, std::fs::Permissions::from_mode(0o700)).unwrap();
    let run = |args: &[&str], advertised: &str| {
        let command = args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>();
        let mut child = std::process::Command::new("sh")
            .args(["-c", &parent_peer_script(&command)])
            .env("HOME", home.path())
            .env("NEW_PARENT_MARKER", advertised)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        if let Err(error) = child.stdin.take().unwrap().write_all(b"exact request") {
            assert_eq!(error.kind(), std::io::ErrorKind::BrokenPipe);
        }
        child.wait_with_output().unwrap()
    };
    let guarded = ["parent", "codex/example/child", "--json", "--project"];
    let refused = run(&guarded, "");
    assert!(!refused.status.success());
    assert!(refused.stdout.is_empty());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("update the selected computer"));
    let accepted = run(&guarded, "session-parent-project-v1");
    assert!(accepted.status.success());
    assert_eq!(accepted.stdout, b"exact request");
    let legacy = run(&guarded[..3], "");
    assert!(legacy.status.success());
    assert_eq!(legacy.stdout, b"exact request");
}

fn has(args: &[String], arg: &str) -> bool {
    args.iter().any(|a| a == arg)
}
fn require<'a>(args: &'a [String], index: usize, message: &str) -> Result<&'a str> {
    args.get(index)
        .filter(|s| !s.is_empty())
        .map(String::as_str)
        .ok_or_else(|| Error::new(1, message))
}
fn sanitize(name: &str) -> String {
    name.replace([':', '.'], "_")
}
/// The project part of the name a launch gives a session started in
/// `directory` (a path), or under the configured project `alias`.
pub(crate) fn launch_project(directory: &str, alias: Option<&str>) -> String {
    let project = alias.map(str::to_owned).unwrap_or_else(|| folder_name(directory));
    if project == "/" { "root".into() } else { sanitize(&project) }
}
/// A Windows folder's name after either separator (spec D15).
#[cfg(windows)]
fn basename(path: &str) -> String {
    let trimmed = path.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return "/".into();
    }
    trimmed.rsplit(['/', '\\']).next().unwrap_or(path).into()
}
#[cfg(unix)]
fn basename(path: &str) -> String {
    if path.trim_end_matches('/').is_empty() {
        return "/".into();
    }
    path.trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or(path)
        .into()
}
/// The name a session takes from `directory`: on Windows in the letter case of
/// the folder on disk, so `cd C:\work\myproj` names it after `MyProj` (spec D15).
#[cfg(windows)]
fn folder_name(directory: &str) -> String {
    let canonical = platform::canonical(directory)
        .ok()
        .map(|path| basename(&path.to_string_lossy()));
    on_disk_name(basename(directory), canonical)
}
#[cfg(unix)]
fn folder_name(directory: &str) -> String {
    basename(directory)
}
/// The `canonical` folder name when it is the `logical` one in another letter
/// case; a junction, link or short name with another name keeps its own.
/// Plain Rust, so its tests run on every platform.
#[cfg_attr(unix, allow(dead_code))]
fn on_disk_name(logical: String, canonical: Option<String>) -> String {
    let fold = |name: &str| {
        name.chars()
            .flat_map(char::to_lowercase)
            .collect::<String>()
    };
    match canonical {
        Some(canonical) if fold(&canonical) == fold(&logical) => canonical,
        _ => logical,
    }
}
fn session_exists(name: &str) -> bool {
    terminal().session_exists(name)
}
/// This computer's session terminal (tmux on Unix).
fn terminal() -> &'static dyn TerminalBackend {
    state::backend::current()
}
fn binding_exists(config: &Config, name: &str) -> Result<bool> {
    if !config.state.is_dir() {
        return Ok(false);
    }
    Ok(state_command("exists", &[name.into()])? == 0)
}
/// On Windows only the stable CLI, whichever hgs.exe runs now: records, hooks
/// and recipes never name a portable folder that an update replaces (spec D8).
#[cfg(windows)]
pub(crate) fn executable_path() -> Result<PathBuf> {
    platform::stable_executable().map_err(|error| Error::new(1, error))
}
#[cfg(unix)]
pub(crate) fn executable_path() -> Result<PathBuf> {
    if let Some(path) = env::var_os("HGS_EXECUTABLE").filter(|s| !s.is_empty()) {
        let path = PathBuf::from(path);
        if path.is_absolute() && platform::executable(&path) {
            return Ok(path);
        }
    }
    // Preserve the invoked stable install path, including a symlink, in durable recipes.
    let invoked = env::args().next().unwrap_or_else(|| "hgs".into());
    let path = PathBuf::from(&invoked);
    if path.is_absolute() {
        return Ok(path);
    }
    if invoked.contains('/') {
        return Ok(env::current_dir()?.join(path));
    }
    if let Some(path) = env::split_paths(&env::var_os("PATH").unwrap_or_default())
        .map(|directory| directory.join(&invoked))
        .find(|path| platform::executable(path))
    {
        return Ok(if path.is_absolute() {
            path
        } else {
            env::current_dir()?.join(path)
        });
    }
    Ok(env::current_exe()?)
}
/// The detached form that a launch refused inside a session pane names: a new
/// session started beside that one, as `fork -d` and `resume -d` start theirs.
const DETACHED_LAUNCH: &str = "--new -d";
/// Refuse to attach this terminal inside a session pane: `hgs a`, and a launch
/// without `-d`. A detached launch, `fork -d` and `resume -d` start their
/// sessions from inside one; `retry` names that detached form, if any.
fn nested_guard(dry: bool, retry: Option<&str>) -> Result<()> {
    if !dry && terminal().inside() {
        let name = terminal().enclosing_session();
        return Err(Error::new(
            2,
            nested_refusal(cfg!(unix), Some(&name), retry),
        ));
    }
    Ok(())
}
/// Why a command refuses to run inside a session pane (`$TMUX` on Unix,
/// `HGS_HOST_PANE` in the Windows session host, spec D8): the enclosing
/// `session` when it is looked up ("" when unknown) and the detached command to
/// `retry` with. Only tmux is named, so Windows sessions are not.
fn nested_refusal(tmux: bool, session: Option<&str>, retry: Option<&str>) -> String {
    let inside = match (tmux, session) {
        (true, Some(name)) => format!("tmux session {name}"),
        (true, None) => "tmux".to_owned(),
        (false, Some(name)) if !name.is_empty() => format!("session {name}"),
        (false, _) => "a session".to_owned(),
    };
    match retry {
        Some(command) => format!("already inside {inside}; use {command} or open a new tab"),
        None => format!("already inside {inside}; open a new tab"),
    }
}

#[cfg(test)]
pub(crate) fn usage() -> &'static str {
    USAGE
}
/// Commands that only Unix dispatches: `notify` for the tray, and `clip` and
/// `paste`, which tmux's C-v binding runs.
const UNIX_ONLY_COMMANDS: [&str; 3] = ["notify", "clip", "paste"];
/// Lines for Unix commands/input bindings or the POSIX creation ABIs.
fn unix_only_usage(line: &str) -> bool {
    if line.contains("worktrees program-holder ") || line.contains("worktrees program-stop") || line.contains("worktrees program-cleanup") {
        return true;
    }
    if [
        zerus_client_core::desktop::team_person::HELP_MARKER,
        zerus_client_core::desktop::team_person_actions::HELP_MARKER,
        zerus_client_core::desktop::team_person_actions::PLACEMENT_MARKER,
        zerus_client_core::desktop::team_person_actions::NEW_TASK_ROUTE_MARKER,
        zerus_client_core::desktop::team_person_actions::LEAD_CONTACT_MARKER,
        zerus_client_core::desktop::task_start_reconcile::HELP_MARKER,
        zerus_client_core::worktree_programs::custody::HELP_MARKER,
        zerus_client_core::worktree_programs::presentation::HELP_MARKER,
        zerus_client_core::worktree_programs::stop::HELP_MARKER,
        zerus_client_core::worktree_programs::cleanup::HELP_MARKER,
    ]
    .contains(&line.trim())
    {
        return true;
    }
    let mut words = line.split_whitespace();
    match words.next() {
        Some("hgs") => words
            .next()
            .is_some_and(|word| UNIX_ONLY_COMMANDS.contains(&word)),
        Some("Ctrl+V") => true,
        _ => false,
    }
}
/// Refuses a command of `UNIX_ONLY_COMMANDS` where Unix does not dispatch it
/// (`unix` false: Windows), so that it fails there instead of starting a
/// program of that name.
fn unix_only(command: &str, unix: bool) -> Result<()> {
    if unix || !UNIX_ONLY_COMMANDS.contains(&command) {
        return Ok(());
    }
    Err(Error::new(2, format!("{command} is not supported on Windows")))
}
/// The usage text, `USAGE` byte for byte where tmux hosts the sessions. Windows
/// has no tmux C-v binding, which pulls a peer's image through `hgs paste` and
/// `hgs clip`, no `hgs notify`, and its dry runs print the session host's
/// requests, so its text tells of none of them and does not name tmux.
/// What this computer's `hgs --help` prints, including its native executors.
fn help_text() -> Cow<'static, str> {
    let usage = advertised(usage_text(cfg!(unix)), std::env::consts::OS);
    let usage = if cfg!(any(target_os = "linux", target_os = "macos")) {
        Cow::Owned(format!(
            "{usage}\n{}\n{}\n",
            state::LISTING_METADATA_MARKER,
            crate::mobile_peers::READY_MARKER,
        ))
    } else {
        usage
    };
    let usage = if cfg!(any(target_os = "linux", target_os = "macos")) {
        Cow::Owned(format!("{usage}\n       hgs [@host] terminate <session> --keep-saved [--expected-run-id ID]\n       {STOP_SAVED}\n"))
    } else {
        usage
    };
    match crate::tasks::controls::help_marker() {
        Some(marker) => format!("{usage}\n{marker}\n").into(),
        None => usage,
    }
}
fn advertised(usage: Cow<'static, str>, platform: &str) -> Cow<'static, str> {
    if matches!(platform, "linux" | "macos") {
        return usage;
    }
    let local_actions = [
        zerus_client_core::desktop::creation_clone::HELP_MARKER,
        zerus_client_core::desktop::creation_launch::HELP_MARKER,
        zerus_client_core::desktop::task_message::HELP_MARKER,
        zerus_client_core::desktop::task_message::REFERENCE_HELP_MARKER,
        zerus_client_core::desktop::task_message::review::HELP_MARKER,
        zerus_client_core::desktop::creation_worktree::HELP_MARKER,
        zerus_client_core::desktop::creation_worktree::CONTROL_HELP_MARKER,
        zerus_client_core::desktop::deferred_send::HELP_MARKER,
        zerus_client_core::desktop::question_route::HELP_MARKER,
        zerus_client_core::desktop::deferred_answer::HELP_MARKER,
        zerus_client_core::desktop::deferred_answer::UPDATE_PHASE_MARKER,
        zerus_client_core::desktop::compact_to_send::HELP_MARKER,
        zerus_client_core::desktop::session_resume::HELP_MARKER,
        zerus_client_core::desktop::session_resume::OBSERVE_MARKER,
    ];
    usage
        .lines()
        .filter(|line| {
            let marker = line.trim();
            (platform == "windows" || !local_actions.contains(&marker))
                && marker != "desktop-claude-outbox-status-v1"
        })
        .map(|line| format!("{line}\n"))
        .collect::<String>()
        .into()
}

fn usage_text(tmux: bool) -> Cow<'static, str> {
    if tmux {
        return USAGE.into();
    }
    USAGE
        .lines()
        .filter(|line| !unix_only_usage(line))
        .map(|line| line.replace("the tmux/ssh command", "the session-host/ssh command") + "\n")
        .collect::<String>()
        .into()
}

#[cfg(any(windows, test))]
mod swarm_restart;

pub(crate) const VERIFIED_SEND_USAGE: &str =
    "use local Linux or macOS hgs send-verified <codex session> [--observe] --json as a direct command";

/// The executable's distinct local route. This is not Person authority.
/// The direct route excludes tracked and hosted callers. Internal and forwarded
/// dispatch cannot mint this token.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) struct VerifiedCodexInput(());

#[cfg(not(windows))]
pub(crate) fn dispatch_process(args: Vec<String>) -> Result<i32> {
    #[cfg(target_os = "linux")]
    if args == ["desktop", "verified-send", "--json"] {
        platform::prepare_environment();
        local_sessions()?;
        return crate::desktop::verified_send::dispatch(false).map_err(|err| Error::new(1, err.to_string()));
    }
    #[cfg(target_os = "linux")]
    if args == ["desktop", "verified-fresh-send", "--json"] {
        platform::prepare_environment();
        local_sessions()?;
        return crate::desktop::verified_send::dispatch(true).map_err(|err| Error::new(1, err.to_string()));
    }
    #[cfg(target_os = "macos")]
    if args == [zerus_client_core::run::rendezvous::ARG, "desktop", "verified-fresh-send", "--json"] {
        zerus_client_core::run::rendezvous::dispatch_args(args)
            .map_err(|_| Error::new(2, "original helper rendezvous refused"))?;
        platform::prepare_environment();
        local_sessions()?;
        return crate::desktop::verified_send::dispatch(true).map_err(|err| Error::new(1, err.to_string()));
    }
    if args.first().is_some_and(|arg| arg == "send-verified") {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            let (name, observe) = match args.as_slice() {
                [_, name, json] if json == "--json" => (name, false),
                [_, name, observe, json] if observe == "--observe" && json == "--json" => (name, true),
                _ => return Err(Error::new(2, VERIFIED_SEND_USAGE)),
            };
            if !name.starts_with("codex/")
                || name.contains('@')
                || !zerus_client_core::desktop::creation_launch::session_name(name)
            {
                return Err(Error::new(2, VERIFIED_SEND_USAGE));
            }
            platform::prepare_environment();
            local_sessions()?;
            if state::session_graph::hosted_agent_call()
                || state::dsh::host_check() != state::dsh::HostCheck::Outside
            {
                return Err(Error::new(
                    1,
                    "Verified input is unavailable from a hosted agent or when host ancestry is unverified; use the ordinary send route",
                ));
            }
            if state::session_graph::has_proven_send_origin()
                .map_err(|e| Error::new(1, e))?
            {
                return Err(Error::new(
                    1,
                    "Verified input is unavailable from a tracked agent; use the ordinary send route",
                ));
            }
            return state::send_verified(&VerifiedCodexInput(()), name, observe)
                .map_err(|e| Error::new(1, e));
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        return Err(Error::new(2, VERIFIED_SEND_USAGE));
    }
    dispatch(args)
}

pub fn dispatch(args: Vec<String>) -> Result<i32> {
    dispatch_at(args, Instant::now())
}

/// The start of the one stderr line `hgs` writes for a refused command.
pub(crate) const ERROR_PREFIX: &str = "hgs: ";
/// The line `hgs` writes on stderr, in one piece and last, when a command is
/// refused (main.rs); nothing about the refusal goes to stdout. A reader of a
/// child's refusal parses this line (zerus-63rru.57).
pub(crate) fn error_line(message: &str) -> String {
    format!("{ERROR_PREFIX}{message}\n")
}

pub(crate) fn dispatch_at(args: Vec<String>, entered: Instant) -> Result<i32> {
    if args.first().is_some_and(|arg| arg == "send-verified") {
        return Err(Error::new(2, VERIFIED_SEND_USAGE));
    }
    if let Some(result) = observe_gate(&args) {
        return result;
    }
    // Keep an original helper alive until its parent has observed live code.
    // Only a bounded pipe prefix is consumed; ordinary dispatch/auth is intact.
    #[cfg(unix)]
    let args = zerus_client_core::run::rendezvous::dispatch_args(args)
        .map_err(|_| Error::new(2, "original helper rendezvous refused"))?;
    #[cfg(any(windows, test))]
    if let Some(request) = swarm_restart::select(&args) {
        return swarm_restart::dispatch(request, entered);
    }
    #[cfg(not(any(windows, test)))]
    let _ = entered;
    let json = args.iter().any(|arg| arg == "--json");
    #[cfg(windows)]
    if std::env::var_os("SSH_CONNECTION").is_some_and(|value| !value.is_empty()) {
        crate::platform::own_new_files()
            .map_err(|e| Error::new(1, format!("Cannot set the Windows SSH file owner: {e}")))?;
    }
    let result = dispatch_normal(args);
    // A read that refused because several sessions share the label it named,
    // with nothing in the request selecting one (zerus-ucck P3c), exits 5 with
    // the ambiguity report, as resolution does.
    match (result, state::session_id::refused()) {
        (Err(_), Some((text, value))) => {
            if json {
                println!("{value}");
            }
            Err(Error::new(state::session_id::AMBIGUOUS, text))
        }
        (result, _) => result,
    }
}

fn dispatch_normal(mut args: Vec<String>) -> Result<i32> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if args.first().is_some_and(|s| s == "__state") && args.get(1).is_some_and(|s| s == "child-launch-proof-v1") {
        if args.len() == 4 && state::child_trust::proof::redeem(&Config::load()?.state, &args[2], &args[3]).is_some() {
            println!("verified");
            return Ok(0);
        }
        return Ok(1);
    }
    // This self-image owner inherits the original caller's already-selected
    // executable search/locale context. Repeating prepare_environment would
    // prepend PATH again before its exact context check. The shared state
    // entry still rejects extra argv and validates inherited objects/frame
    // before Root; no ordinary command or Windows control lane changes.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if args.first().map(String::as_str)==Some("__state")
        && args.get(1).map(String::as_str)==Some("native-picker-custodian-v1") {
        return state::dispatch(&args[1..]).map_err(|e| Error::new(1, e));
    }
    // Task 352: `hgs [@host] session switch-account` is `hgs switch-account`.
    let at = usize::from(args.first().is_some_and(|arg| arg.starts_with('@')));
    if args.get(at).is_some_and(|arg| arg == "session") && args.get(at + 1).is_some_and(|arg| arg == "switch-account") {
        args.remove(at);
    }
    if args.first().is_some_and(|s| s == "swarm") && args.get(1).is_some_and(|s| s == crate::wsl::RECEIVER) {
        crate::wsl::validate_request(&args[2..])?;
        if !cfg!(target_os = "linux") { return Err(Error::new(2,"The wsl-local receiver requires a Linux hgs build")); }
        env::set_var(crate::wsl::POLICY, "existing-only");
        args.drain(..2);
    }
    // A connector read uses the long-lived closed namespace so a downgraded
    // executable refuses it instead of falling through to a session launch.
    // This one read needs neither a native session host nor a writer.
    if args.first().map(String::as_str) == Some("__state")
        && args.get(1).map(String::as_str) == Some("delivery")
    {
        if args.get(2).is_some_and(|operation| operation == "claude-outbox-status") {
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            return state::scoped_claude_outbox_status(&args[3..]).map_err(|e| Error::new(1, e));
            #[cfg(not(any(target_os = "linux", target_os = "macos")))]
            return Err(Error::new(1, "Claude outbox status is supported only on Linux and macOS"));
        }
        return state::dispatch(&args[1..]).map_err(|e| Error::new(1, e));
    }
    if crate::desktop::launchd_command(&args) {
        args.pop();
        return dispatch(args).map_err(|mut error| {
            if error.code == crate::desktop::STARTUP_REFUSED {
                error.code = 0;
                error.message = format!("{}; automatic restart paused", error.message);
            }
            error
        });
    }
    // Private: the screen model behind the differential tmux capture test.
    if args.first().is_some_and(|a| a == "__screen-capture") {
        return crate::screen::cli(&args[1..]).map_err(|e| Error::new(2, e));
    }
    // A Windows `--run` supervisor belongs to its session's job (spec D9).
    #[cfg(windows)]
    if args.first().is_some_and(|a| a == "--run") {
        platform::prepare_supervisor();
    } else {
        platform::prepare_environment();
    }
    #[cfg(unix)]
    platform::prepare_environment();
    // Existing hooks call this private stable ABI, including hooks installed before migration.
    if args.first().is_some_and(|a| a == "__state") {
        session_process()?;
        let namespace = match args.get(1).map(String::as_str) {
            Some("send") => check_send_caller(true)?,
            Some("send-now") => check_send_caller(false)?,
            _ => None,
        };
        if let Some(namespace) = namespace {
            return state::namespace_send(&args[2..], namespace).map_err(|e| Error::new(1, e));
        }
        return state::dispatch(&args[1..]).map_err(|e| Error::new(1, e));
    }
    crate::desktop::launch_configuration(&args)?;
    let config = Config::load().map_err(|mut error| {
        if crate::desktop::registered_command(&args) {
            error.code = crate::desktop::STARTUP_REFUSED;
        }
        error
    })?;
    #[cfg(windows)]
    if args.first().is_some_and(|arg| arg == "repair-codex-binding") {
        return state::codex_binding_repair::command(&args[1..]).map_err(|e| Error::new(1, e));
    }
    // WhiteWh fork: both ends of the lasting channel to a Windows peer.
    if args.first().is_some_and(|a| a == "__peer") {
        return crate::peer_channel::command(&config, &args[1..]);
    }
    // WhiteWh fork: a paired computer's worker waits here for this
    // computer's requests to it (src/reverse_lane.rs).
    if args.first().is_some_and(|a| a == "__reverse-lane") {
        return crate::reverse_lane::command(&config, &args[1..]);
    }
    // WhiteWh fork: the DeepSeek bridge journals its danger check's answers.
    if args.first().is_some_and(|arg| arg == "__dsh-review") {
        return state::dsh::approval_review::journal().map_err(|error| Error::new(1, error));
    }
    // WhiteWh fork: a sandboxed DeepSeek call's reads go through its host's
    // bridge, which runs them here as `__dsh-read` outside the sandbox.
    #[cfg(windows)]
    let mut args = if args.first().is_some_and(|arg| arg == "__dsh-read") {
        state::dsh::windows_proof::relayed_args().map_err(|error| Error::new(1, error))?
    } else {
        args
    };
    #[cfg(windows)]
    if let Some(answer) = state::dsh::windows_proof::sandbox_read(&args) {
        return answer.map_err(|error| Error::new(1, error));
    }
    // Task #28 (2): a sandboxed member's host reads go to its team worker.
    if let Some(answer) = state::sandbox_read(&args) {
        return answer.map_err(|error| Error::new(1, error));
    }
    // An encrypted gateway binds every local native call to the physical
    // machine it advertised. This check also works on Windows, without a
    // shell, stdin rewriting or a second native process.
    let mut guarded = false;
    let mut _guard_scope: Option<crate::state::GuardedScope> = None;
    if args.first().is_some_and(|a| a == "--expect-machine") {
        guarded = true;
        _guard_scope = Some(crate::state::GuardedScope::enter());
        let expected = args.get(1).ok_or_else(|| Error::new(2, "Missing expected machine identity"))?;
        if uuid::Uuid::parse_str(expected).ok().is_none_or(|id| id.to_string() != *expected) {
            return Err(Error::new(1,"Mobile target identity changed; refresh computers"));
        }
        let guarded_at = if args.get(2).is_some_and(|a| a=="--client") {4} else {2};
        let actual = if args.get(guarded_at).is_some_and(|a| a=="session-action-status"||a=="delivery") {
            state::lifecycle_receipt_machine(&config).map_err(|_| Error::new(1,"Native machine identity is unavailable"))?
        } else {
            crate::swarm::local_node_id(&config).map_err(|_| Error::new(1,"Native machine identity is unavailable"))?
        };
        if actual != *expected {
            // A forwarded session reference names the machine it expects; the
            // SSH alias that carried it reached another one (zerus-ucck P1c).
            let hop = args.get(guarded_at).is_some_and(|command| {
                is_reference_call(command, args.get(guarded_at + 1..).unwrap_or_default())
            });
            return Err(Error::new(1, if hop {
                "Session reference belongs to another computer; the selected SSH alias does not match"
            } else {
                "Mobile target identity changed; refresh computers"
            }));
        }
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if args[2..] == ["ls", "--json", "--local", "--no-archives", "--mobile-snapshot"] {
            let query = state::ListingQuery { mobile: true, ..Default::default() };
            let mut listing = local_json_archives_with(&config, false, Some(&query))?;
            listing["guarded_snapshot_v1"] = json!(actual);
            println!("{listing}");
            return Ok(0);
        }
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if args.get(guarded_at).is_some_and(|a|a=="effort"||a=="settings")
            || (args.get(guarded_at).is_some_and(|a|a=="__state")&&args.get(guarded_at+1).is_some_and(|a|a=="effort"||a=="settings")) {
            state::remember_picker_caller_machine(&config,expected);
        }
        args.drain(..2);
        let command_at=if args.first().is_some_and(|a|a=="--client") {
            if args.get(1).is_none_or(|client|client.is_empty()) { return Err(Error::new(2,"--client needs a peer name")); }
            2
        }else{0};
        if args.get(command_at).is_none_or(|a| a.starts_with('@')
            || (a.starts_with('-') && !(args.len()==command_at+1 && matches!(a.as_str(),"--help"|"-h"|"--version")))) {
            return Err(Error::new(2,"A guarded mobile call requires a local command"));
        }
        if args.get(command_at).is_some_and(|a| a == "__state") {
            session_process()?;
            return state::dispatch_scoped(&args[command_at + 1..], command_at == 0)
                .map_err(|e| Error::new(1, e));
        }
    }
    // The existing swarm namespace fails closed on unknown operations in older
    // installations, so transport helpers cannot fall through to agent launch.
    if args.first().is_some_and(|a| a == "swarm")
        && args.get(1).is_some_and(|a| {
            matches!(a.as_str(), "mobile-peers" | "mobile-peer" | "__mobile-peer-local" | "__mobile-peer-identity" | "__mobile-peer-transport")
        })
    {
        return mobile_peers(&config, &args[1..]);
    }
    if args.first().is_some_and(|a| {
        matches!(a.as_str(), "mobile-peers" | "mobile-peer" | "__mobile-peer-local" | "__mobile-peer-identity" | "__mobile-peer-transport")
    }) {
        return mobile_peers(&config, &args);
    }
    if args.first().is_some_and(|a| a == "--run") {
        // A control console (local sessions off) still refuses it as in Phase 1;
        // an isolated test host's sessions may run it (spec D2).
        #[cfg(windows)]
        session_process()?;
        let start = Instant::now();
        let result = run(&args[1..]);
        // A launch the desktop waits for learns how its session ended.
        state::launches::finished(
            start.elapsed(),
            result
                .as_ref()
                .copied()
                .map_err(|error| (error.code, error.message.as_str())),
        );
        return result;
    }
    let mut target = String::new();
    let mut dry = false;
    let mut client = None;
    let mut index = 0;
    while let Some(arg) = args.get(index) {
        if let Some(host) = arg.strip_prefix('@') {
            target = host.into();
            index += 1;
        } else if arg == "--dry-run" {
            dry = true;
            index += 1;
        } else if arg == "--client" {
            client = Some(require(&args, index + 1, "--client needs a peer name")?.to_owned());
            index += 2;
        } else {
            break;
        }
    }
    let Some(command) = args.get(index) else {
        eprint!("{}", help_text());
        return Ok(1);
    };
    let args = &args[index + 1..];
    let forwarding = !target.is_empty() && !config.is_self(&target);
    let explicit_client = client.is_some();
    let client = client.unwrap_or_else(|| "local".to_owned());
    if retired_agy_route(command, args, forwarding) {
        return Err(Error::new(1, state::retired_agy::RETIRED));
    }
    // The per-child question route switch (zerus-sa9qn.32): refuse a change
    // from an agent's own process tree here, before any `@host` forwarding,
    // because the peer's hgs cannot see this caller (zerus-sa9qn.47). This is
    // a guard against accidental agent use, not a security boundary: the
    // person-only control is the global switch (zerus-sa9qn.49). The routed
    // command is found in every form a peer runs it: `--expect-machine ID
    // [--client C] [__state] COMMAND` and `[__state] COMMAND`
    // (zerus-sa9qn.51).
    let (first, then) = if command == "--expect-machine" {
        let at = if args.get(1).is_some_and(|a| a == "--client") {
            3
        } else {
            1
        };
        (args.get(at), args.get(at + 1))
    } else {
        (Some(command), args.first())
    };
    let routed = if first.is_some_and(|a| a == "__state") {
        then
    } else {
        first
    }
    .map(String::as_str);
    // Do not let a prefix normalize this verb into a new public invocation
    // on this computer or on a peer.
    if routed == Some("send-verified") {
        return Err(Error::new(2, VERIFIED_SEND_USAGE));
    }
    // The same agent refusal as a local change, before forwarding
    // (zerus-ppd26.1, zerus-ppd26.15).
    if routed == Some("question-routing") {
        if let Some(refused) = crate::state::question_routing::agent_refusal() {
            println!("{refused}");
            return Ok(1);
        }
    }
    // A send under a recorded DeepSeek host that is actually found is the
    // host's own hosted call only when the host bridge's call marker and its
    // own complete session token pair are there. A marked call without that
    // proof (for example an older host's inherited markers), partial markers,
    // or no markers would reach a live target without a sender. Refuse it
    // here, before any reference hop or `@host` forwarding (zerus-ppd26.22).
    // Incomplete native ancestry also refuses before the destination is routed.
    let namespace_send = if matches!(routed, Some("send" | "send-now"))
        || first.is_some_and(|value| value == "delivery") && then.is_some_and(|value| value == "outbox-offer")
    {
        check_send_caller(!forwarding && !explicit_client && command == "send")?
    } else {
        None
    };
    if command == "project-tool" {
        crate::host_access::gate::admit(&crate::host_access::runtime::current(), command, args, &state::state_root())?;
        return crate::project_tool::dispatch(config, &target, args, dry);
    }
    if let Some(result) = wsl_forward(&config, &target, command, args, dry) {
        return result;
    }
    // zerus-un7n phase 5: on a multi-person host every route that acts on this
    // computer proves its caller and state owner before it reads or changes
    // sessions, accounts, logs or usage; a legacy host admits everything.
    if target.is_empty() || config.is_self(&target) {
        crate::host_access::gate::admit(&crate::host_access::runtime::current(), command, args, &state::state_root())?;
    }
    // zerus-ucck P1c: a session reference selects the session it names on every
    // session command, through the same checks as `--session-id`. `inspect`
    // keeps its own read-only reference path below.
    let referenced;
    let args = if is_reference_call(command, args) {
        if session_id_flag(command, args)?.is_some() {
            return Err(Error::new(2, "Select a session by its reference or by --session-id, not both"));
        }
        let reference = crate::session_reference::Reference::parse(&args[0])?;
        if !reference.agent.is_empty() {
            return Err(Error::new(1, "A child agent's reference is read-only; use hgs inspect"));
        }
        let local_id = crate::swarm::local_node_id(&config).map_err(|e| Error::new(1, e.to_string()))?;
        if reference.machine != local_id {
            if namespace_send.is_some() {
                return Err(Error::new(1, state::dsh::NAMESPACE_REFUSAL));
            }
            // A guarded call, including the one hop below, acts only on the
            // machine it verified; it never forwards a reference again.
            if guarded {
                return Err(Error::new(1, "Session reference belongs to another computer; a guarded call acts only on this computer"));
            }
            if matches!(command.as_str(), "native-ui" | "__dsh-ui-url") {
                return Err(Error::new(1, "Open another computer's native UI by name or --session-id"));
            }
            // Exactly one verified hop: the peer runs the command as a call
            // guarded by the reference's machine, so a peer that is not that
            // machine refuses, and the machine that is never forwards it.
            let found;
            let host = if !target.is_empty() && !config.is_self(&target) {
                &target
            } else if config.peers.contains(&reference.host) && !config.is_self(&reference.host) {
                &reference.host
            } else if let Some(alias) = crate::swarm::peer_for_machine(&config, &reference.machine, REFERENCE_PEER_BUDGET) {
                found = alias;
                &found
            } else if let Some(name) = crate::reverse_lane::peer_for_machine(&reference.machine) {
                // WhiteWh fork: a computer that reaches this one, over its waiting call.
                found = name;
                &found
            } else {
                return Err(Error::new(1, REFERENCE_PEER_MISSING));
            };
            return remote_via(&config, host, command, args, dry, Some(&reference.machine));
        }
        if !target.is_empty() && !config.is_self(&target) {
            return Err(Error::new(1, "A local session reference cannot route to another computer"));
        }
        local_sessions()?;
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if command=="effort"||command=="settings" {state::remember_picker_caller_machine(&config,&reference.machine);}
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let effort_name=if command=="effort"||command=="settings" {
            Some(state::resolve_effort_reference(&reference).map_err(|e|Error::new(1,e))?)
        } else {None};
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        let effort_name:Option<String>=None;
        let name=if let Some(name)=effort_name {name} else {
            let name = state::resolve_reference(&reference).map_err(|e| Error::new(1, e))?;
            state::session_id::select_reference(&name, &reference.session, &reference.conversation, &reference.run);
            name
        };
        let mut rest = vec![name];
        rest.extend_from_slice(&args[1..]);
        if !reference.archive.is_empty() {
            if !ARCHIVE_COMMANDS.contains(&command.as_str()) {
                return Err(Error::new(1, format!("The reference names an archived conversation; hgs {command} needs a saved session")));
            }
            if has(&rest, "--archive") {
                return Err(Error::new(2, "The reference already names its archive"));
            }
            rest.extend(["--archive".to_owned(), reference.archive.clone()]);
        }
        referenced = rest;
        &referenced[..]
    } else {
        args
    };
    // zerus-ucck P1: `--session-id ID` selects the session the command names
    // first. A peer receives it unchanged, only after advertising it.
    let selected;
    let args = if session_id_flag(command, args)?.is_some()
        && (target.is_empty() || config.is_self(&target))
    {
        local_sessions()?;
        selected = match select_session(command, args) {
            // WhiteWh fork: a read of a session this computer does not have
            // looks for its ID among the configured computers' sessions.
            Err(error) if command == "inspect" && target.is_empty() && !guarded
                && error.message.starts_with("No live or saved session has ID") =>
            {
                let (_, id) = session_id_flag(command, args)?.expect("checked above");
                return match peer_with_session(&config, &id) {
                    Some(peer) => remote(&config, &peer, command, args, false),
                    None => Err(Error::new(1, format!("{}, here or on the configured computers (hgs ls)", error.message))),
                };
            }
            other => other?,
        };
        &selected[..]
    } else {
        args
    };
    if retired_agy_route(command, args, forwarding) {
        return Err(Error::new(1, state::retired_agy::RETIRED));
    }
    // zerus-ucck P3a: a label named without a selection is resolved among
    // its candidates here, on the computer that holds the sessions.
    // Commands exempt from local sessions (hooks, session-action-status)
    // find their own session through `ids/`, and an archive ID already
    // selects exactly (#1437 review).
    if state::session_id::selected().is_none()
        && resolves_label_first(
            command,
            args,
            target.is_empty() || config.is_self(&target),
            platform::local_sessions(),
        )
    {
        resolve_label(command, args)?;
    }
    match command.as_str() {
        "--expect-machine" => {
            if dry { return Err(Error::new(2,"Guarded calls do not support --dry-run")); }
            if !target.is_empty()&&!config.is_self(&target) { return remote(&config,&target,command,args,false); }
            let expected=require(args,0,"Missing expected machine identity")?;
            let mut local=vec!["--expect-machine".to_owned(),expected.to_owned()];
            if client!="local" { local.extend(["--client".into(),client]); }
            local.extend_from_slice(&args[1..]);return dispatch(local);
        }
        "-h" | "--help" | "help" => {
            // Capability probes for a selected computer must inspect that
            // computer's installed CLI, including retained older versions.
            if !target.is_empty() && !config.is_self(&target) {
                return remote(&config, &target, "--help", args, dry);
            }
            print!("{}", help_text());
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            println!("       hgs send-verified <codex session> [--observe] --json   use an exact local launch proof");
            #[cfg(target_os = "linux")]
            println!("{}", zerus_client_core::desktop::verified_send::HELP_MARKER);
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            println!("{}", zerus_client_core::desktop::verified_send::FRESH_HELP_MARKER);
            println!("Encrypted workspace ABI: guarded-local-v1");
            println!("WSL local receiver ABI: wsl-local-v1 (OpenCode existing-only)");
            #[cfg(target_os = "linux")]
            println!("WSL file snapshot ABI: wsl-file-snapshot-v1");
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            println!("Mobile listing ABI: guarded-snapshot-v1");
            println!("Desktop creation ABI: guarded-create-v1");
            println!("Account transfer ABI: revision-copy-v1");
            println!("{}", crate::host_access::gate::MARKER);
            #[cfg(windows)]
            print!("{}\nMobile gateway ABI: windows-local-v1\nMobile Windows reads ABI: local-files-v1\n", crate::host::admin::HELP);
            #[cfg(windows)]
            println!("Mobile Windows folders ABI: drive-folders-v1\nMobile Windows speech ABI: local-speech-v1");
            return Ok(0);
        }
        "path-ref" => {
            if !target.is_empty() && !config.is_self(&target) {
                return Err(Error::new(2, "path-ref is local-only; specify the environment in JSON"));
            }
            if dry { return Err(Error::new(2, "path-ref does not support --dry-run")); }
            return crate::path_ref::run(args).map(|()| 0).map_err(|e| Error::new(2, format!("{e:#}")));
        }
        "--version" | "version" => return crate::status::version(&config, &target, args),
        // Read-only on every machine; never routed as an agent launch.
        "status" => return crate::status::run(&config, &target, args, dry),
        // U60: model servers are configured on this computer, privately.
        "model-server" => {
            if !target.is_empty() && !config.is_self(&target) {
                return Err(Error::new(2, "model-server is configured on this computer; omit @host"));
            }
            if dry {
                return Err(Error::new(2, "model-server does not support --dry-run"));
            }
            return state::model_servers::dispatch(&config, args);
        }
        // Text compiled into this hgs; a peer answers with its own.
        // WhiteWh fork: a build or long test Zerus tracks as this session's work.
        "run" => {
            if !target.is_empty() && !config.is_self(&target) {
                return Err(Error::new(1, "hgs run tracks the calling session's build; run it on that session's computer"));
            }
            if dry {
                return Err(Error::new(1, "hgs run does not support --dry-run"));
            }
            return state_command("build", args);
        }
        // U62: the project's tests, from .zerus/tests.toml and its map.
        "test" => {
            if !target.is_empty() && !config.is_self(&target) {
                // #732: a test runner is reached through hgs's own SSH; every
                // other test command reads the project in this folder.
                if args.first().is_some_and(|action| action == "runner") && !dry {
                    return remote(&config, &target, command, args, dry);
                }
                return Err(Error::new(2, "hgs test reads the project in this folder; omit @host"));
            }
            if dry {
                return Err(Error::new(2, "hgs test does not support --dry-run"));
            }
            return crate::test_discipline::dispatch(args);
        }
        "guide" => {
            if !target.is_empty() && !config.is_self(&target) {
                return remote(&config, &target, command, args, dry);
            }
            return crate::agent_guide::dispatch(args);
        }
        "self" => {
            if !target.is_empty() && !config.is_self(&target) {
                return Err(Error::new(1, "hgs self names the session that runs it; omit @host"));
            }
            if dry {
                return Err(Error::new(1, "hgs self does not support --dry-run"));
            }
            local_sessions()?;
            return crate::session_reference::current(&config, args);
        }
        setting if kept_setting(setting) => {
            return setting_command(target.is_empty() || config.is_self(&target), setting, args, dry);
        }
        "sandbox-folder" => {
            if !(target.is_empty() || config.is_self(&target)) {
                return Err(Error::new(1, "hgs sandbox-folder changes a folder's rights on the computer it runs on; run it there"));
            }
            if dry {
                return Err(Error::new(1, "hgs sandbox-folder does not support --dry-run"));
            }
            return sandbox_folder(args);
        }
        // WhiteWh fork: a session by its number on any paired computer.
        "find" => {
            if !target.is_empty() && !config.is_self(&target) {
                return Err(Error::new(1, "hgs find searches this computer and every computer paired with it; omit @host"));
            }
            if dry {
                return Err(Error::new(1, "hgs find does not support --dry-run"));
            }
            return crate::reverse_lane::find(&config, args);
        }
        crate::reverse_lane::FIND => {
            if !target.is_empty() && !config.is_self(&target) {
                return remote(&config, &target, command, args, dry);
            }
            let number = match args {
                [number, json] if json == "--json" && crate::reverse_lane::valid_number(number) => number,
                _ => return Err(Error::new(2, "usage: hgs __find-session NUMBER --json")),
            };
            println!("{}", crate::reverse_lane::find_local(&config, number)?);
            return Ok(0);
        }
        "delegate" | "review" => {
            if !target.is_empty() && !config.is_self(&target) {
                return Err(Error::new(1, format!("hgs {command} runs in the session that asks for it; omit @host")));
            }
            if dry {
                return Err(Error::new(1, format!("hgs {command} does not support --dry-run")));
            }
            local_sessions()?;
            return crate::delegate::dispatch(command, args);
        }
        _ => {}
    }
    if args.first().is_some_and(|value| value.starts_with("zerus://")) {
        let local_only = has(&args[1..], "--local");
        let summary = has(&args[1..], "--summary");
        if command != "inspect" || args.len() != 1 + usize::from(local_only) + usize::from(summary) || dry {
            return Err(Error::new(1, "Use hgs inspect '<session reference>' for read-only session references"));
        }
        let reference = crate::session_reference::Reference::parse(&args[0])?;
        let local_id = crate::swarm::local_node_id(&config).map_err(|e| Error::new(1,e.to_string()))?;
        // Like every other session command, a guarded inspect reads only the
        // computer it verified (#1376 review).
        if guarded && local_id != reference.machine {
            return Err(Error::new(1, "Session reference belongs to another computer; a guarded call acts only on this computer"));
        }
        if local_only && local_id != reference.machine {
            return Err(Error::new(1,"Session reference belongs to another computer; the selected SSH alias does not match"));
        }
        if target.is_empty() && local_id != reference.machine {
            if config.peers.contains(&reference.host) && !config.is_self(&reference.host) {
                return remote(&config, &reference.host, command, args, false);
            }
            // WhiteWh fork: the computer's own name need not be its alias here.
            if let Some(alias) = crate::swarm::peer_for_machine(&config, &reference.machine, REFERENCE_PEER_BUDGET) {
                return remote(&config, &alias, command, args, false);
            }
            // WhiteWh fork: a computer that reaches this one answers over its waiting call.
            if let Some(name) = crate::reverse_lane::peer_for_machine(&reference.machine) {
                return remote_via(&config, &name, command, args, false, Some(&reference.machine));
            }
            return Err(Error::new(1, REFERENCE_PEER_MISSING));
        }
        if !target.is_empty() && !config.is_self(&target) {
            if local_only { return Err(Error::new(1,"A local session reference cannot route to another computer")); }
            return remote(&config,&target,command,args,false);
        }
        local_sessions()?;
        let record = crate::session_reference::inspect(&config,&reference)?;
        println!("{}", if summary { state::inspect_summary::project(&record) } else { record });
        return Ok(0);
    }
    if command == "native-ui" {
        // A local selector was resolved above. A peer resolves its own through
        // a gated `__dsh-ui-url`; a name alone never stands in for the ID.
        let mut rest = args.to_vec();
        let selector = match session_id_flag(command, args)? {
            Some((at, id)) => {
                rest.drain(at..at + 2);
                if !args[..at].iter().any(|arg| !arg.starts_with('-')) {
                    rest.insert(0, String::new());
                }
                Some(id)
            }
            None => None,
        };
        let name = match selector {
            Some(_) => rest[0].as_str(),
            None => require(&rest, 0, "usage: hgs native-ui <session> [--json]")?,
        };
        if rest.get(1).is_some_and(|v| v == "--json") && !dry {
            println!(
                "{}",
                serde_json::json!({"url":crate::native_ui::address(&config,&target,name,selector.as_deref())?})
            );
            return Ok(0);
        }
        return crate::native_ui::open(&config, &target, name, selector.as_deref(), dry);
    }
    if command == "account"
        && args.first().is_some_and(|v| v == "login")
        && args.get(1).is_some_and(|v| v == "native-dsh")
    {
        return crate::native_ui::open(&config, &target, "@account", None, dry);
    }
    if command == "a" && args.first().is_some_and(|v| v.starts_with("dsh/")) {
        // A DeepSeek attach is its native UI: a remote selector takes the same
        // gated `__dsh-ui-url` as native-ui (a local one was resolved above).
        let selector = session_id_flag(command, args)?.map(|(_, id)| id);
        return crate::native_ui::open(&config, &target, &args[0], selector.as_deref(), dry);
    }
    if command == "download" {
        return crate::download::dispatch(&config, &target, args, dry);
    }
    if command == "tunnel" {
        return crate::tunnel::dispatch(&config, &target, args, dry);
    }
    // WhiteWh fork: this computer's danger check of DeepSeek approval cards.
    if command == "approval-review" {
        if !(target.is_empty() || config.is_self(&target)) || dry {
            return Err(Error::new(1, "hgs approval-review sets this computer's check; run it there, without --dry-run"));
        }
        return state::dsh::approval_review::command(args).map_err(|error| Error::new(1, error));
    }
    if command == "approval-log" {
        return crate::approval_log::dispatch(&config, &target, args, dry);
    }
    if command == "desktop" {
        return crate::desktop::dispatch(&config, &target, args, dry);
    }
    if command == "acknowledge-input" {
        return crate::desktop::input_acknowledgment::dispatch(&config, &target, args, dry);
    }
    // Windows only, before local sessions are enabled, and never forwarded: it
    // enables them on this computer (spec D2). On Unix the word stays a program.
    #[cfg(windows)]
    if command == "session-host" {
        if !target.is_empty() && !config.is_self(&target) {
            return Err(Error::new(
                2,
                "hgs session-host manages the computer it runs on; run it on that computer",
            ));
        }
        return crate::host::admin::dispatch(&config, args, dry);
    }
    if let Some(namespace) = namespace_send {
        if dry {
            return Err(Error::new(1, "message input does not support --dry-run"));
        }
        return state::namespace_send(args, namespace).map_err(|e| Error::new(1, e));
    }
    if command == "send" && args.len() == 2 && args[1] == "--json" && !dry {
        if let Some(origin) = state::session_graph::send_origin() {
            return state::session_graph::forward_send(&target, target.is_empty() || config.is_self(&target), args, origin);
        }
    }
    if command == "account" && args.first().is_some_and(|op| op == "claude-gateway") {
        let args = &args[1..];
        if guarded || client != "local" || (!target.is_empty() && !config.is_self(&target)) {
            return Err(Error::new(
                1,
                "Open Settings on this computer to manage its OmniRoute profile",
            ));
        }
        if dry || agent_caller() {
            return Err(Error::new(
                1,
                "An interactive owner must choose the local OmniRoute profile",
            ));
        }
        if let [op, directory, revision_flag, revision, launch_flag, launch_id] = args {
            if op == "launch"
                && revision_flag == "--profile-revision"
                && launch_flag == "--launch-id"
            {
                if !Path::new(directory).is_absolute() || !Path::new(directory).is_dir() {
                    return Err(Error::new(
                        1,
                        "Choose an existing local folder for the test session",
                    ));
                }
                local_sessions()?;
                let id = uuid::Uuid::parse_str(launch_id)
                    .ok()
                    .filter(|id| !id.is_nil())
                    .ok_or_else(|| Error::new(1, "Choose a fresh OmniRoute launch UUID"))?;
                let recipe = crate::claude_gateway::recipe(&config, revision)?;
                // A repeated ID in this folder targets the same new-only slot.
                let arguments = [
                    directory.clone(),
                    "--new".into(),
                    "-d".into(),
                    "-n".into(),
                    format!("omniroute-{}", id.simple()),
                    "--launch-id".into(),
                    id.to_string(),
                ];
                return launch(&config, "claude", &arguments, &client, false, Some(recipe));
            }
        }
        return crate::claude_gateway::status_or_save(&config, args);
    }
    if !target.is_empty() && !config.is_self(&target) {
        return remote(&config, &target, command, args, dry);
    }
    if command == "host-access" {
        return crate::host_access::command::dispatch(args, dry);
    }
    if command == "external" { return crate::external_workstreams::dispatch(&config,args,dry); }
    if args.first().is_some_and(|name| crate::external_workstreams::reserved(name))
        && matches!(command.as_str(), "inspect" | "send" | "history" | "a" | "kill" | "rename" | "archive" | "terminate" | "pause" | "resume" | "fork" | "processes" | "send-now" | "session-action" | "terminal" | "interrupt" | "clear-context" | "compact-context" | "answer" | "effort" | "settings" | "read" | "notifications" | "attachment" | "file-read") {
        return crate::external_workstreams::session_command(&config,command,args,dry);
    }
    // Commands that only read or change this machine's configuration, or reach
    // remote machines, also run on a build without local sessions.
    if needs_local_sessions(command) {
        local_sessions()?;
    }
    // Only Unix has arms for these below; elsewhere they would reach the launch arm.
    unix_only(command, cfg!(unix))?;
    match command.as_str() {
        "hooks" => state::hook_health::dispatch(&config, args, dry),
        "analytics" => crate::analytics::dispatch(&config, args, dry),
        "path-info" => crate::path_info::command(args, dry),
        "speech" => crate::speech::dispatch(&config, args, dry),
        "mobile" => crate::phones::dispatch(&config, args, dry),
        "__dsh-ui-url" => {
            let url = state::dsh::native_ui_url(require(args, 0, "Choose a native session")?)
                .map_err(|e| Error::new(1, e))?;
            println!("{}", json!({"url":url}));
            Ok(0)
        }
        "subagent" => {
            if args.len() != 3 || !["retire", "settle"].contains(&args[0].as_str()) || args[2] != "--json" || dry {
                return Err(Error::new(1,"usage: hgs subagent retire|settle NAME --json (JSON stdin)"));
            }
            use std::io::Read;
            let mut bytes = Vec::new();
            std::io::stdin().lock().take(8193).read_to_end(&mut bytes)?;
            let result = if args[0] == "settle" { state::subagent_lifecycle::settle(&args[1],&bytes) } else { state::subagent_lifecycle::retire(&args[1],&bytes) }.map_err(|e|Error::new(1,e))?;
            println!("{result}"); Ok(0)
        }
        "ls" => list(&config, args, dry),
        "listing-index" => {
            if dry {
                println!("hgs listing-index (display metadata only)");
                return Ok(0);
            }
            let value = state::listing_index(args).map_err(|e| Error::new(1, e))?;
            println!("{value}");
            Ok(0)
        }
        "watch" => crate::watch::run(&config, args, dry),
        "archives" => {
            let mobile = cfg!(windows) && args.last().map(String::as_str)==Some("--windows-mobile");
            let args = if mobile { &args[..args.len()-1] } else { args };
            let bounded = !mobile && args == ["--json","--bounded"];
            if (args != ["--json"] && args != ["lookup","--json"] && !bounded) || dry { return Err(Error::new(1,"usage: hgs archives [lookup] --json [--bounded] (JSON query on stdin)")); }
            let query = state::archive_catalog::read_query().map_err(|e| Error::new(1,e))?;
            let result = if args.first().map(String::as_str) == Some("lookup") {
                if mobile { state::archive_catalog::lookup_scoped(&query,true) } else { state::archive_catalog::lookup(&query) }
            } else if mobile { state::archive_catalog::page_scoped(&query,true) }
            else { state::archive_catalog::page_with(&query,bounded) }.map_err(|e| Error::new(1,e))?;
            println!("{result}"); Ok(0)
        },
        "reference" => {
            if dry { return Err(Error::new(1,"Session references do not support --dry-run")); }
            crate::session_reference::create(&config,args)
        }
        "a" => attach_command(&config, args, &client, dry),
        "kill" => kill(&config, args, dry),
        "rename" => rename(&config, args, dry),
        "archive" | "terminate" => {
            let mut args = args.to_vec();
            if dry {
                args.push("--dry-run".into());
            }
            state_command(command, &args)
        }
        "delivery" if args.first().is_some_and(|arg| arg == "outbox-offer") => {
            if dry {
                return Err(Error::new(1, "Native outbox offers do not support --dry-run"));
            }
            // This closed public route also exists on older helpers, where
            // the unknown operation refuses before ordinary Send or a launch.
            let options = match args {
                [_, name, queue, format] => (name, &[][..], queue, format),
                [_, name, selector, _, queue, format] if selector == "--session-id" =>
                    (name, &args[2..4], queue, format),
                _ => return Err(Error::new(1, "Choose the exact guarded native outbox target")),
            };
            let (name, selector, queue, format) = options;
            if format != "--json"
                || !matches!(queue.as_str(), "--opencode-queue" | "--deepseek-queue")
                || name.starts_with('-') || name.starts_with('@') || name.starts_with("zerus://")
            {
                return Err(Error::new(1, "Choose the exact guarded native outbox target"));
            }
            let mut send = vec!["send".to_owned(), name.clone()];
            send.extend_from_slice(selector);
            send.extend(["--when-idle".into(), queue.clone(), "--json".into()]);
            // Keep the ordinary native writer, caller guard and session-ID selector.
            dispatch_normal(send)
        }
        "inspect" | "processes" | "worktrees" | "git-status" | "git-diff" | "repository" | "dirs" | "send" | "send-now" | "send-cancel" | "session-action" | "session-action-status" | "terminal" | "history" | "history-projection" | "interrupt" | "clear-context" | "compact-context" | "answer" | "effort" | "settings" | "search" | "read" | "favorite" | "notifications" | "keep-warm" | "question-routing"
        | "attachment" | "file-read" | "recovery" | "voice" | "schedules" | "graph" | "wait" | "team" | "rules" | "switch-account" | "parent" | "delivery" => {
            if command == "rules" && dry { return Err(Error::new(1,"Rules operations do not support --dry-run")); }
            if command == "delivery" && dry { return Err(Error::new(1,"Delivery receipt reads do not support --dry-run")); }
            if command == "session-action-status" && dry { return Err(Error::new(1,"Lifecycle receipt reads do not support --dry-run")); }
            if command == "repository" && dry { return Err(Error::new(1,"Repository operations do not support --dry-run")); }
            if command == "wait" && dry { return Err(Error::new(1,"Wait operations do not support --dry-run")); }
            if command == "team" && dry { return Err(Error::new(1,"Team operations do not support --dry-run")); }
            if command == "switch-account" && dry { return Err(Error::new(1,"Changing a session's account does not support --dry-run")); }
            if command == "graph" && dry { return Err(Error::new(1,"Graph reads do not support --dry-run")); }
            if command == "dirs" && has(args, "--create") && dry {
                return Err(Error::new(1, "folder creation does not support --dry-run"));
            }
            if command == "worktrees" && args.first().is_some_and(|s| matches!(s.as_str(), "create" | "cancel" | "remove" | "sweep" | "recover-receipts" | "issue-request") || s == "policy" && args.get(1).is_some_and(|s|s=="set")) && dry {
                return Err(Error::new(1, "worktree creation, removal and policy changes do not support --dry-run"));
            }
            if (matches!(command.as_str(), "processes" | "send" | "send-now" | "send-cancel" | "session-action" | "terminal" | "interrupt" | "clear-context" | "compact-context" | "answer" | "effort" | "settings" | "recovery" | "read" | "favorite" | "notifications" | "keep-warm" | "question-routing" | "voice" | "schedules" | "parent") || (command=="attachment" && has(args,"--stage"))) && dry {
                return Err(Error::new(1, "message input does not support --dry-run"));
            }
            state_command(command, args)
        }
        "pause" | "resume" => pause_resume(&config, command, args, &client, dry),
        "fork" => fork_session(&config, args, &client, dry),
        "switch" => {
            env::set_var("HGS_CLIENT", &client);
            let mut args = args.to_vec();
            if dry {
                args.push("--dry-run".into());
            }
            state_command("switch", &args)
        }
        #[cfg(unix)]
        "notify" => notify(&config, args, dry),
        #[cfg(unix)]
        "clip" => platform::clip(),
        #[cfg(unix)]
        "paste" => platform::paste(
            &config,
            require(
                args,
                0,
                "usage: hgs paste <session> <pane> [client]  (the tmux C-v binding)",
            )?,
            require(
                args,
                1,
                "usage: hgs paste <session> <pane> [client]  (the tmux C-v binding)",
            )?,
            args.get(2).map(String::as_str).unwrap_or(""),
        ),
        "machine" => crate::machines::dispatch(&config, args, dry),
        "presence" => crate::presence::dispatch(&config, args, dry),
        "swarm" => crate::swarm::dispatch(&config, args, dry),
        "account" => crate::accounts::dispatch(&config, args, dry),
        // WhiteWh fork: a folder's SocratiCode index, an optional extension.
        "socraticode" => crate::extensions::socraticode(&config, args, dry),
        // WhiteWh fork: continue a Claude desktop app session in Zerus.
        "claude-app" => match crate::claude_app::dispatch(args)? {
            crate::claude_app::Outcome::Done(code) => Ok(code),
            crate::claude_app::Outcome::Launch(argv) => launch(&config, "claude", &argv, &client, dry, None),
        },
        "project" => project(&config, args, dry),
        "task" => crate::tasks::dispatch(&config, args, dry),
        // WhiteWh fork: `hgs team` is the fork's own teams (state::teams, the
        // arm above); upstream's Agent Teams CLI (crate::teams) is not wired.
        "preview" if (guarded || explicit_client) && crate::agy_preview::mutation(args) => {
            Err(local_preview_writer())
        }
        "preview" => crate::agy_preview::dispatch(&config, args, dry),
        _ => launch(&config, command, args, &client, dry, None),
    }
}

/// A session's root process: `--run N RESUME... BASE...`. Tracked agents run
/// under `state`'s supervisor; anything else first tries the N resume words,
/// then runs the base command in place of this process on Unix and as its
/// child on Windows, which has no exec (spec D8).
fn run(args: &[String]) -> Result<i32> {
    let count = state::launch_identity::resume_count(
        require(args, 0, "--run needs a resume-argument count")?
    ).map_err(|error| Error::new(1,error))?;
    let n = count.value;
    if n >= args.len() - 1 {
        return Err(Error::new(
            1,
            "--run needs a base command after the resume arguments",
        ));
    }
    if env::var("HGS_SESSION").is_ok_and(|s| !s.is_empty())
        && env::var("HGS_TRACKING").as_deref() != Ok("0")
    {
        // The existing lifecycle receives its unchanged numeric grammar.
        // Required identities were verified before any bootstrap/native work.
        if count.required {
            let mut plain = args.to_vec();
            plain[0] = n.to_string();
            if let Some(layout) = count.creation {
                return state::run_creation(&plain, layout).map_err(|error| Error::new(1, error));
            }
            return state_command("run", &plain);
        }
        return state_command("run", args);
    }
    let resume = &args[1..n + 1];
    let base = &args[n + 1..];
    // The agent gets Ctrl+C; a stop request or a closing console waits for it.
    // The session host pauses the agent and reads its console through the
    // supervisor channel (spec D10, D11).
    #[cfg(windows)]
    let _stops = platform::ShutdownGuard::install()?;
    #[cfg(windows)]
    crate::host::supervisor::open();
    // U60 (#658 N3): an untracked launch takes the model server's secret
    // environment from the private file the launch left and removes it.
    crate::state::model_servers::apply_session_secrets()?;
    if n != 0 {
        let start = Instant::now();
        let rc = run_resume(resume)?;
        let seconds: u64 = env::var("HGS_FALLBACK_SECS")
            .unwrap_or_else(|_| "5".into())
            .parse()
            .map_err(|_| Error::new(1, "HGS_FALLBACK_SECS must be a nonnegative integer"))?;
        if resume_stands(
            rc,
            start.elapsed().as_secs(),
            seconds,
            platform::shutdown_signal() != 0,
        ) {
            return Ok(rc);
        }
        eprintln!(
            "hgs: nothing to resume (exit {rc} after {}s) — starting fresh",
            start.elapsed().as_secs()
        );
    }
    run_base(base)
}

/// Whether a resume attempt that exited with `rc` after `elapsed` seconds is
/// final, rather than "nothing to resume" (a quick ordinary failure, after
/// which the base command starts fresh): it succeeded, ran for at least
/// `limit` seconds, crashed or was signalled (128 and above; Windows reads
/// crash statuses as signals, `platform::ntstatus_exit`), or a stop request
/// reached the supervisor (`stopped`, Windows only: there a paused agent may
/// exit with any code).
fn resume_stands(rc: i32, elapsed: u64, limit: u64, stopped: bool) -> bool {
    rc == 0 || elapsed >= limit || rc >= 128 || stopped
}

#[cfg(unix)]
fn run_resume(argv: &[String]) -> Result<i32> {
    platform::wait_interactive(Command::new(&argv[0]).args(&argv[1..]))
}

#[cfg(unix)]
fn run_base(base: &[String]) -> Result<i32> {
    // The untracked runner has no durable process state and can replace itself directly.
    use std::os::unix::process::CommandExt;
    let error = Command::new(&base[0]).args(&base[1..]).exec();
    Err(Error::new(
        if error.kind() == std::io::ErrorKind::NotFound {
            127
        } else {
            126
        },
        format!("{}: {error}", base[0]),
    ))
}

#[cfg(windows)]
fn run_resume(argv: &[String]) -> Result<i32> {
    run_child(argv)
}

#[cfg(windows)]
fn run_base(base: &[String]) -> Result<i32> {
    run_child(base)
}

/// Run `argv` on this console as the pane's program, which shares this
/// process group, and wait for it; its exit code, a crash read as 128 plus a
/// signal (`platform::code`).
#[cfg(windows)]
fn run_child(argv: &[String]) -> Result<i32> {
    let mut child = platform::agent_command(argv)
        .and_then(|mut command| command.spawn())
        .map_err(|error| {
            Error::new(
                if error.kind() == std::io::ErrorKind::NotFound {
                    127
                } else {
                    126
                },
                format!("{}: {error}", argv[0]),
            )
        })?;
    platform::forward_shutdown(&child);
    let status = child.wait()?;
    platform::shutdown_child_exited();
    Ok(platform::code(status))
}

fn peer_session(command: &str, args: &[String]) -> String {
    if command == "fork" {
        if let Some(source) = args.first() {
            let parts: Vec<_> = source.splitn(3, '/').collect();
            if parts.len() >= 2 {
                let tag = args
                    .windows(2)
                    .find(|pair| pair[0] == "-n")
                    .map(|pair| pair[1].clone())
                    .unwrap_or_else(|| {
                        format!("{}-fork", parts.get(2).copied().unwrap_or("session"))
                    });
                return format!("{}/{}/{tag}", parts[0], parts[1]);
            }
        }
    }
    if matches!(command, "a" | "resume") {
        return args.first().cloned().unwrap_or_default();
    }
    let mut project = String::new();
    let mut tag = String::new();
    let mut i = 0;
    while let Some(arg) = args.get(i) {
        match arg.as_str() {
            "--" => break,
            "-n" => {
                tag = args.get(i + 1).cloned().unwrap_or_default();
                i += 1;
            }
            "--launch-id" | "--permissions" | "--local-model" | "--parent-link" | "--parent" => i += 1,
            option if option.starts_with('-') => {}
            name if project.is_empty() => project = name.into(),
            _ => {}
        }
        i += 1;
    }
    if matches!(project.as_str(), "." | "..") {
        project.clear();
    } else if project.contains('/') || project.starts_with('~') {
        project = basename(&project);
    }
    format!(
        "{}{}{}",
        basename(command),
        if project.is_empty() {
            String::new()
        } else {
            format!("/{}", sanitize(&project))
        },
        if tag.is_empty() {
            String::new()
        } else {
            format!("/{tag}")
        }
    )
}
fn peer_json_archives(config: &Config, peer: &str, archives: bool) -> Value {
    let mut listing = read_peer_json_archives(config, peer, archives);
    // The queried host can report a different hostname from our configured
    // transport alias. The caller owns the alias, not the remote reply.
    if let Some(fields) = listing.as_object_mut() {
        fields.insert("peer_alias".into(), json!(peer));
    }
    listing
}

fn read_peer_json_archives(config: &Config, peer: &str, archives: bool) -> Value {
    if let Some(profile) = crate::wsl::profile(config, peer) { return crate::wsl::listing(profile, peer, archives); }
    // WhiteWh fork: a Windows peer answers through its lasting channel.
    if crate::windows_peer::is_windows(config, peer) {
        let mut args: Vec<String> = ["ls", "--local", "--json"].map(String::from).into();
        if !archives {
            args.push("--no-archives".into());
        }
        if let Some(Ok(answer)) = crate::peer_channel::request(config, peer, &args, None) {
            if answer.code == 0 {
                if let Ok(value @ Value::Object(_)) = serde_json::from_slice::<Value>(&answer.stdout) {
                    return value;
                }
            }
        }
    }
    peer_json_value(peer, peer_listing_output(config, peer, peer_json_words(archives), None))
}

/// WhiteWh fork: the one configured peer whose listing has a session with
/// this ID; None when no peer or several answer with it.
fn peer_with_session(config: &Config, id: &str) -> Option<String> {
    let (_, peers) = fleet_list(config, peer_json_words(true), || Ok(())).ok()?;
    let mut found = config.peers.iter().zip(peers).filter_map(|(peer, listing)| match listing {
        PeerListing::Finished(output) => {
            let value = peer_json_value(peer, output);
            value["sessions"].as_array()?.iter().any(|row| row["session_id"] == id).then(|| peer.clone())
        }
        PeerListing::TimedOut(_) => None,
    });
    let first = found.next()?;
    found.next().is_none().then_some(first)
}

fn peer_json_words(archives: bool) -> &'static [&'static str] {
    if archives {
        &["ls", "--local", "--json"]
    } else {
        &["ls", "--local", "--json", "--no-archives"]
    }
}

fn peer_listing_output(
    config: &Config,
    peer: &str,
    words: &[&str],
    deadline: Option<Instant>,
) -> Result<Output> {
    // WhiteWh fork: a WSL peer is reached through wsl.exe, not SSH.
    if let Some(profile) = crate::wsl::profile(config, peer) {
        let args: Vec<String> = words.iter().map(|word| (*word).to_owned()).collect();
        return crate::wsl::capture(profile, &args, 16 * 1024 * 1024, 10);
    }
    let remote = match deadline {
        Some(deadline) => crate::remote_shell::listing_within(config, peer, words, deadline)?,
        None => crate::remote_shell::hgs(config, peer, words)?,
    };
    let mut command = crate::ssh_bytes::command(&remote)?;
    if deadline.is_some() {
        command.args(crate::remote_shell::FLEET_SSH_OPTIONS);
    }
    command
        .args(crate::machines::ssh_options(config, peer))
        .args([
            "-o",
            "BatchMode=yes",
            "-o",
            &crate::windows_peer::connect_timeout(config, peer, 3),
            peer,
            &remote,
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::piped());
    match deadline {
        Some(deadline) => crate::remote_shell::listing_output(&mut command, deadline),
        None => Ok(platform::ssh_output(&mut command)?),
    }
}

fn peer_json_value(peer: &str, output: Result<Output>) -> Value {
    let (error, detail) = match output {
        Err(error) if error.code == crate::remote_shell::FLEET_CLEANUP_UNVERIFIED => {
            ("cleanup_unverified", error.message)
        }
        Ok(out) if out.status.success() && !out.stdout.is_empty() => {
            match serde_json::from_slice::<Value>(&out.stdout) {
                Ok(value) if value.is_object() => return value,
                _ => (
                    "bad_response",
                    "Invalid response from hgs on the remote machine".to_string(),
                ),
            }
        }
        Ok(out) => {
            let detail: String = String::from_utf8_lossy(&out.stderr)
                .chars()
                .filter(|c| !c.is_control() || *c == '\n' || *c == '\t')
                .take(2048)
                .collect();
            (
                "offline",
                if detail.trim().is_empty() {
                    format!("SSH command failed ({})", out.status)
                } else {
                    detail.trim().to_owned()
                },
            )
        }
        Err(err) => ("offline", format!("Could not start SSH: {err}")),
    };
    peer_listing_error(peer, error, &detail)
}

fn peer_listing_error(peer: &str, error: &str, detail: &str) -> Value {
    // Preserve the legacy object key order used by simple shell consumers.
    let mut value = serde_json::Map::new();
    value.insert("host".into(), json!(peer));
    value.insert("ok".into(), json!(false));
    value.insert("error".into(), json!(error));
    value.insert("error_detail".into(), json!(detail));
    value.insert("projects".into(), json!({}));
    value.insert("sessions".into(), json!([]));
    Value::Object(value)
}
#[cfg(test)]
thread_local! {
    static REMOTE_DRY_PLAN: std::cell::RefCell<Option<(Vec<String>, String)>> = const { std::cell::RefCell::new(None) };
}

/// The help line a peer lists once it resolves `--session-id` (zerus-ucck P1).
pub(crate) const SELECTOR: &str = "session-id-selector-v1";
// A peer with this marker refuses a retired session after resolving its ID.
const RETIRED_PROVIDER_SELECTOR: &str = "retired-provider-selector-v1";
const STOP_SAVED: &str = "stop-saved-v1";

/// A help marker a peer lists: a whole line, or text within a line.
#[derive(Debug)]
pub(crate) enum Marker {
    Line(&'static str),
    Text(&'static str),
}

/// Every marker a peer must list for the exact command, including one wrapped
/// by `--expect-machine`. Selectors and Stop into Saved require negotiation.
fn selector_markers(command: &str, args: &[String]) -> Result<Option<Vec<Marker>>> {
    let (inner, rest, mut markers) = if command == "--expect-machine" {
        let offset = if args.get(1).is_some_and(|arg| arg == "--client") { 3 } else { 1 };
        let inner = args.get(offset).map(String::as_str).unwrap_or_default();
        let mut markers = vec![Marker::Text("guarded-create-v1")];
        if inner == "session-action-status" {
            markers.push(Marker::Line("lifecycle-receipt-status-v1"));
        }
        (inner, args.get(offset + 1..).unwrap_or_default(), markers)
    } else {
        (command, args, Vec::new())
    };
    let selector = session_id_flag(inner, rest)?;
    let reference = is_reference_call(inner, rest);
    let keep_saved = inner == "terminate" && rest.iter().any(|arg| arg == "--keep-saved");
    if needs_agy_terminal(command, args) {
        markers.push(Marker::Line("agy-terminal-v1"));
    } else if selector.is_none() && !reference && !keep_saved {
        return Ok(None);
    }
    if keep_saved {
        markers.push(Marker::Line(STOP_SAVED));
    }
    match inner {
        "favorite" => markers.push(Marker::Line("session-favorite-v1")),
        "notifications" => markers.push(Marker::Line("session-notifications-v1")),
        "keep-warm" => markers.push(Marker::Line("session-keep-warm-v1")),
        "question-routing" => markers.push(Marker::Line("session-question-routing-v1")),
        "hooks" => markers.push(Marker::Text("hooks-health-v1")),
        _ => {}
    }
    if let Some((at, _)) = selector {
        markers.push(Marker::Line(SELECTOR));
        let has_name = rest[..at].iter().any(|word| !word.starts_with('-'));
        if !has_name && (retired_agy_session_command(inner) || inner == "session-action") {
            markers.push(Marker::Line(RETIRED_PROVIDER_SELECTOR));
        }
    }
    if reference {
        markers.push(Marker::Line(REFERENCE_SELECTOR));
    }
    Ok(Some(markers))
}

/// The POSIX script for a bounded archive page on a peer (zerus-080n8): an
/// older CLI rejects `--bounded`, so one that does not list the marker gets
/// the exact call, which it always served. `guarded` (an `--expect-machine`
/// call) first needs `guarded-create-v1`, as every guarded call does.
pub(crate) fn bounded_archive_script(args: &[String], guarded: bool) -> String {
    let exact: Vec<String> = args.iter().filter(|arg| *arg != "--bounded").cloned().collect();
    let page = format!(
        "if ~/.local/bin/hgs --help 2>/dev/null | grep -qEx '[[:space:]]*{}[[:space:]]*'; then exec ~/.local/bin/hgs {}; else exec ~/.local/bin/hgs {}; fi",
        state::archive_catalog::BOUNDED_MARKER, platform::join(args), platform::join(&exact)
    );
    platform::remote_sh(&if guarded {
        format!("if ~/.local/bin/hgs --help 2>/dev/null | grep -qF 'guarded-create-v1'; then {page}; else echo 'hgs: update the selected computer to continue verified creation' >&2; exit 1; fi")
    } else {
        page
    })
}

/// A POSIX script that runs `hgs ARGS` on the peer only when the installed
/// CLI's help lists every marker; otherwise it asks for an update.
pub(crate) fn gated(markers: &[Marker], args: &[String]) -> String {
    gated_with_message(markers, args, "update the selected computer to select sessions by ID")
}

fn gated_with_message(markers: &[Marker], args: &[String], message: &str) -> String {
    let probes: Vec<String> = markers
        .iter()
        .map(|marker| match marker {
            Marker::Line(line) => format!(
                "~/.local/bin/hgs --help 2>/dev/null | grep -qEx '[[:space:]]*{line}[[:space:]]*'"
            ),
            Marker::Text(text) => format!("~/.local/bin/hgs --help 2>/dev/null | grep -qF '{text}'"),
        })
        .collect();
    platform::remote_sh(&format!(
        "if {}; then exec ~/.local/bin/hgs {}; else echo 'hgs: {message}' >&2; exit 1; fi",
        probes.join(" && "),
        platform::join(args)
    ))
}

/// Commands whose first argument is a session, which `--session-id` may
/// select instead (zerus-ucck P1).
/// Session commands that also take an archived conversation (`--archive ID`),
/// which an archived session reference selects (zerus-ucck P1c).
const ARCHIVE_COMMANDS: &[&str] = &["processes", "reference", "fork", "kill", "rename", "resume"];

/// The help line a peer lists once it resolves session references on every
/// session command (zerus-ucck P1c).
pub(crate) const REFERENCE_SELECTOR: &str = "session-reference-selector-v1";
/// WhiteWh fork: how long a reference's computer is looked for among the
/// configured peers when its host name is not an alias here.
const REFERENCE_PEER_BUDGET: Duration = Duration::from_secs(12);
const REFERENCE_PEER_MISSING: &str = "The referenced computer is not among the computers configured here (hgs machine ls) and has not reached this one lately; add it, or choose its configured @host";

/// A session command, other than `inspect`, whose session is a reference.
fn is_reference_call(command: &str, args: &[String]) -> bool {
    command != "inspect"
        && SESSION_COMMANDS.contains(&command)
        && args.first().is_some_and(|value| value.starts_with("zerus://"))
}

/// `notify` and `paste` are the tray's and tmux's own entry points, and
/// `subagent retire` names its session second; they keep names only.
const SESSION_COMMANDS: &[&str] = &[
    "inspect", "reference", "processes", "send", "send-now", "send-cancel", "switch-account", "history", "history-projection",
    "terminal", "session-action", "session-action-status", "compact-context", "clear-context",
    "interrupt", "attachment", "file-read", "answer", "read", "favorite", "notifications", "keep-warm", "question-routing", "fork", "effort",
    "settings", "schedules", "voice", "hooks", "a", "kill", "rename", "archive", "terminate",
    "pause", "resume", "native-ui", "__dsh-ui-url", "parent", "switch",
];

// These effectful routes must also refuse on a newer client talking to an
// older peer. Inspection and references remain available for saved history.
pub(crate) fn retired_agy_session_command(command: &str) -> bool {
    matches!(command, "a" | "answer" | "archive" | "clear-context" | "compact-context"
        | "effort" | "forget" | "fork" | "interrupt" | "kill" | "native-ui" | "pause"
        | "rename" | "resume" | "send" | "send-now" | "settings" | "terminal" | "terminate")
}

fn retired_agy_program(command: &str) -> bool {
    let leaf = command.rsplit(['/', '\\']).next().unwrap_or(command);
    leaf.eq_ignore_ascii_case("agy") || leaf.eq_ignore_ascii_case("agy.exe")
}

fn retired_agy_route(command: &str, args: &[String], _forwarding: bool) -> bool {
    routed_words(command, args).is_some_and(|(verb, _)| verb == "agy-worker")
}

// A pre-retirement peer could interpret these commands as writes to its old
// ACP backend. Only peers advertising the terminal implementation may act.
fn needs_agy_terminal(command: &str, args: &[String]) -> bool {
    use state::retired_agy::{named, ACCOUNT};
    let Some((command, args)) = routed_words(command, args) else { return false; };
    if retired_agy_program(command) || (command == "preview" && args.first().is_some_and(|arg| arg == "agy")) {
        return true;
    }
    if command == "account" {
        return args.get(1).is_some_and(|id| id == ACCOUNT)
            || args.windows(2).any(|pair| pair == ["--provider", "agy"]);
    }
    if LAUNCH_COMMANDS.contains(&command)
        && args.split(|arg| arg == "--").next().unwrap_or_default()
            .windows(2).any(|pair| pair == ["--account", ACCOUNT])
    {
        return true;
    }
    let target = if command == "delivery" && args.first().is_some_and(|op| op == "outbox-offer") {
        args.get(1)
    } else if retired_agy_session_command(command) || command == "session-action" {
        args.first()
    } else {
        None
    };
    target.is_some_and(|name| named(name) || name.starts_with("zerus://")
        && crate::session_reference::Reference::parse(name).is_ok_and(|reference| named(&reference.name)))
}

/// The position and value of `--session-id` for a session command, refused
/// when repeated, empty or not a session ID. Other commands keep their own
/// meaning (`hgs task --session-id`, an agent's own flag after `--`).
fn session_id_flag(command: &str, args: &[String]) -> Result<Option<(usize, String)>> {
    if !SESSION_COMMANDS.contains(&command) {
        return Ok(None);
    }
    let options = args.iter().position(|arg| arg == "--").unwrap_or(args.len());
    let mut flags = args[..options].iter().enumerate().filter(|(_, arg)| *arg == "--session-id");
    let Some((at, _)) = flags.next() else {
        return Ok(None);
    };
    if flags.next().is_some() {
        return Err(Error::new(2, "--session-id may be given once"));
    }
    let id = args.get(at + 1).map(String::as_str).unwrap_or("");
    if !state::session_id::canonical(id) {
        return Err(Error::new(2, "--session-id needs a session ID (a lowercase UUID from hgs ls --json)"));
    }
    Ok(Some((at, id.to_owned())))
}

/// Whether dispatch resolves the label a session command names before the
/// command runs (zerus-ucck P3a). Only on the computer that holds the
/// sessions, with its local sessions enabled, and only for a plain label:
/// never a reference (`zerus://`), which routes or resolves itself, nor a
/// command that finds its own session or names an archive. Otherwise the
/// command's own refusal or routing answers first, as before label
/// resolution existed: a Windows computer without local sessions still
/// refuses the native DeepSeek UI and routes a peer's reference
/// (zerus-t2hd0).
fn resolves_label_first(command: &str, args: &[String], here: bool, local: bool) -> bool {
    SESSION_COMMANDS.contains(&command)
        && needs_local_sessions(command)
        && here
        && local
        && !has(args, "--archive")
        && args
            .first()
            .is_some_and(|first| !first.starts_with('-') && !first.starts_with("zerus://"))
}

/// zerus-ucck P3c: how each session command carries the identities it
/// expects, which select among the sessions that share the label it names.
/// Its guard arrives with its request on standard input, and its own check
/// selects (`state::expect`); until then every read of the label refuses.
const REQUEST_GUARDED: &[&str] = &[
    "send", "send-now", "history", "history-projection", "terminal", "session-action",
    "compact-context", "clear-context", "interrupt", "attachment", "file-read", "answer", "read",
    "favorite", "notifications", "keep-warm", "question-routing", "effort", "settings", "schedules", "voice", "parent",
];
/// Its guard is on its command line (`--expected-run-id`, `--run`, `--run-id`,
/// `--expected-conversation-id`, `--conversation`).
#[cfg_attr(not(test), allow(dead_code))]
const FLAG_GUARDED: &[&str] = &["fork", "terminate", "resume", "processes", "reference", "a", "switch"];
/// It carries none: a label several sessions share is refused (exit 5).
#[cfg_attr(not(test), allow(dead_code))]
const UNGUARDED: &[&str] = &["inspect", "kill", "rename", "archive", "pause", "native-ui", "__dsh-ui-url", "send-cancel", "switch-account"];
/// It finds its own session and is not resolved here: `hooks` through `ids/`
/// and its request's identities, `session-action-status` through its receipts.
#[cfg_attr(not(test), allow(dead_code))]
const SELF_RESOLVED: &[&str] = &["hooks", "session-action-status"];

/// The guard of `command` invoked with `args`: identities on its command line
/// select now; a command whose request carries them waits for it.
fn label_guard(command: &str, args: &[String]) -> state::LabelGuard {
    let value = |flags: &[&str]| {
        args.windows(2)
            .find(|pair| flags.contains(&pair[0].as_str()))
            .map(|pair| pair[1].clone())
            .unwrap_or_default()
    };
    let run = value(&["--expected-run-id", "--run", "--run-id"]);
    let conversation = value(&["--expected-conversation-id", "--conversation"]);
    if !run.is_empty() || !conversation.is_empty() {
        state::LabelGuard::Given { run, conversation }
    } else if REQUEST_GUARDED.contains(&command) {
        state::LabelGuard::Request
    } else {
        state::LabelGuard::None
    }
}

/// The label a session command names first, resolved (`state::resolve_label`):
/// the ambiguity report goes to standard output under `--json`, and its text is
/// the error, with exit status 5.
fn resolve_label(command: &str, args: &[String]) -> Result<()> {
    // Only the first argument names the session: a later word may be an
    // option's value, never a label.
    let Some(name) = args.first().filter(|arg| !arg.starts_with('-')) else {
        return Ok(());
    };
    local_sessions()?;
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if command=="effort"||command=="settings" {
        return state::resolve_effort_label(name,label_guard(command,args)).map_err(|refusal| {
            if let Some(value)=refusal.value.filter(|_|args.iter().any(|arg|arg=="--json")) {println!("{value}");}
            Error::new(refusal.code,refusal.text)
        });
    }
    state::resolve_command_label(command, name, label_guard(command, args)).map_err(|refusal| {
        if let Some(value) = refusal.value.filter(|_| args.iter().any(|arg| arg == "--json")) {
            println!("{value}");
        }
        Error::new(refusal.code, refusal.text)
    })
}

/// The arguments with `--session-id ID` replaced by the selected session's
/// current name. Schedules and parent-link commands follow the durable ID
/// across Rename. Other commands require the current name before the selector.
fn select_session(command: &str, args: &[String]) -> Result<Vec<String>> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if command=="effort"||command=="settings" {return select_picker_session(command,args);}
    let Some((at, id)) = session_id_flag(command, args)? else {
        return Ok(args.to_vec());
    };
    let names = state::session_id::names_of(&id).map_err(|e| Error::new(1, e))?;
    let name = match names.as_slice() {
        [] => return Err(Error::new(1, format!("No live or saved session has ID {id}"))),
        [name] => name.clone(),
        _ => {
            return Err(Error::new(
                state::session_id::AMBIGUOUS,
                format!("Several sessions carry ID {id}: {}", names.join(", ")),
            ))
        }
    };
    // Resolution names the session; the command's own reads under its lock
    // must still find this ID on the record they act on.
    state::session_id::select(&name, &id);
    let mut rest = args.to_vec();
    rest.drain(at..at + 2);
    match args[..at].iter().position(|arg| !arg.starts_with('-')) {
        Some(index) if matches!(command, "schedules" | "parent") => {
            rest[index] = name;
            Ok(rest)
        }
        Some(index) if args[index] != name => Err(Error::new(
            1,
            format!("Session ID {id} is {name}, not {}", args[index]),
        )),
        Some(_) => Ok(rest),
        None => {
            rest.insert(0, name);
            Ok(rest)
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn select_picker_session(command: &str, args: &[String]) -> Result<Vec<String>> {
    let Some((at, id)) = session_id_flag(command, args)? else {
        return Ok(args.to_vec());
    };
    let name =
        state::resolve_effort_id(&id).map_err(|refusal| Error::new(refusal.code, refusal.text))?;
    let mut rest = args.to_vec();
    rest.drain(at..at + 2);
    match args[..at].iter().find(|arg| !arg.starts_with('-')) {
        Some(given) if *given != name => Err(Error::new(
            1,
            format!("Session ID {id} is {name}, not {given}"),
        )),
        Some(_) => Ok(rest),
        None => {
            rest.insert(0, name);
            Ok(rest)
        }
    }
}

/// The terminal of the session `--session-id` selected under `session`, bound
/// before the first effect: its record, read under the state lock, still
/// carries the ID, and the name's immutable session ID runs that record's run.
/// None without a selection; an error when the name now runs anything else
/// (#1355 review). The caller acts on the immutable ID, never the name.
fn bound_terminal(session: &str) -> Result<Option<(String, String)>> {
    let Some(run) = state::session_id::selected_run(session).map_err(|e| Error::new(1, e))? else {
        return Ok(None);
    };
    let changed = || {
        let message = state::session_id::selected().map(|selection| selection.changed());
        Error::new(1, message.unwrap_or_else(|| format!("{session} changed; refresh and retry")))
    };
    let own = state::terminal_of(session).map_err(|e| Error::new(1, e))?;
    let info = terminal()
        .probe(Target::Name(&own), &[PaneField::SessionId, PaneField::RunMarker])
        .ok_or_else(changed)?;
    let fields = info.fields();
    if fields.len() != 2
        || !fields[0]
            .strip_prefix('$')
            .is_some_and(|id| !id.is_empty() && id.chars().all(|ch| ch.is_ascii_digit()))
    {
        return Err(changed());
    }
    if run.is_empty() || fields[1] != run {
        return Err(changed());
    }
    Ok(Some((fields[0].to_owned(), run)))
}

/// Commands that start a session, one list for the hosted forwarding refusal,
/// the claimed-parent gate (`fork` takes no `--parent`) and the forwarded
/// parent link; with `--parent` a launch names its parent.
const LAUNCH_COMMANDS: &[&str] = &["claude", "codex", "kimi", "qwen", "hermes", "cursor", "agy", "dsh", "opencode", "fork"];

/// Why forwarding `command` to another computer is refused for a resident
/// DeepSeek host's tool call (`HGS_AGENT=dsh`) without its hosted proof, or
/// `None` (zerus-ppd26 Part B). Such a call is never the person, and the peer
/// cannot see who calls: on every route it sends nothing and launches nothing
/// without an explicit `--parent`, and on a route that names a machine (a
/// session reference, forwarded as its verified hop or as `inspect`'s
/// argument, or `--expect-machine`) it runs no command at all. A launch with
/// `--parent` names its parent and goes on.
fn hosted_forwarding_refusal(
    command: &str,
    args: &[String],
    machine: Option<&str>,
) -> Option<String> {
    let (verb, rest, named) = if command == "--expect-machine" {
        (
            args.get(1).map(String::as_str).unwrap_or_default(),
            args.get(2..).unwrap_or_default(),
            true,
        )
    } else {
        let referenced = args
            .iter()
            .take_while(|arg| arg.as_str() != "--")
            .any(|arg| arg.starts_with("zerus://"));
        (command, args, machine.is_some() || referenced)
    };
    let launch = LAUNCH_COMMANDS.contains(&verb);
    let parent = launch && names_parent(rest);
    let send = matches!(verb, "send" | "send-now")
        || verb == "delivery" && rest.first().is_some_and(|arg| arg == "outbox-offer");
    if !(send || launch && !parent || named && !parent) {
        return None;
    }
    let reason = state::session_graph::hosted_proof_refusal()?;
    Some(if send {
        hosted_send_refusal(&reason)
    } else if launch {
        state::parent_link::hosted_launch_refusal(&reason)
    } else {
        format!("This DeepSeek tool call (HGS_AGENT=dsh) cannot prove its session, so it does not act on another computer: {reason}")
    })
}

/// The launch and fork options that take a value, which the parent scan
/// skips. A behavioural test runs the launch and fork parsers for every
/// option literal, so value consumption is independent of source-arm shape
/// (zerus-ppd26.13, .14, .20).
const LAUNCH_VALUE_OPTIONS: &[&str] = &[
    "-n",
    "--model",
    "--model-server",
    "--effort",
    "--account",
    "--parent-link",
    "--launch-id",
    "--archive",
    "--expected-run-id",
    "--expected-conversation-id",
    "--session-id",
];

/// Whether a launch's own options name its parent: `--parent` followed by a
/// claim with its session, run and conversation IDs (zerus-ppd26.10). The
/// scan follows the launch and fork option grammars, so the value of another
/// option (`-n --parent`), a conversation ID after `-c`, or an agent flag
/// after `--` never counts as a parent.
fn names_parent(args: &[String]) -> bool {
    let mut i = 0;
    while let Some(arg) = args.get(i) {
        match arg.as_str() {
            "--" => return false,
            "--parent" => {
                return args.get(i + 1).is_some_and(|claim| {
                    serde_json::from_str::<serde_json::Value>(claim).is_ok_and(|claim| {
                        ["session_id", "run_id", "conversation_id"]
                            .iter()
                            .all(|key| claim[key].as_str().is_some_and(|id| !id.is_empty()))
                    })
                })
            }
            option if LAUNCH_VALUE_OPTIONS.contains(&option) => i += 1,
            "-c" | "--resume" | "--continue"
                if args
                    .get(i + 1)
                    .is_some_and(|value| conversation_id(value).is_some()) =>
            {
                i += 1
            }
            _ => {}
        }
        i += 1;
    }
    false
}

/// Public and private native send entries use the same caller admission.
/// A proven hosted source may retain its call context in an already-attributed
/// child; the private state entry skips attribution, never this proof.
fn check_send_caller(local_send: bool) -> Result<Option<state::dsh::PidNamespace>> {
    let proven_hosted = crate::state::session_graph::hosted_agent_call()
        && ["HGS_SESSION", "HGS_RUN_ID"]
            .iter()
            .all(|name| env::var(name).is_ok_and(|value| !value.is_empty()));
    let check = crate::state::dsh::host_check();
    if let (true, state::dsh::HostCheck::NamespaceBoundary(namespace)) =
        (local_send && !state::dsh::claims_deepseek(), &check)
    {
        return Ok(Some(*namespace));
    }
    if let Some(reason) = check.ancestry_refusal() {
        return Err(Error::new(1, reason));
    }
    if check == crate::state::dsh::HostCheck::Under
        && state::session_graph::send_origin().is_none()
        && !proven_hosted
    {
        return Err(Error::new(1, check.sentence().unwrap_or_default()));
    }
    if let Some(reason) = state::session_graph::hosted_proof_refusal() {
        return Err(Error::new(1, hosted_send_refusal(&reason)));
    }
    Ok(None)
}

/// The refusal of a send by a DeepSeek tool call without its hosted proof.
fn hosted_send_refusal(reason: &str) -> String {
    format!("This DeepSeek tool call (HGS_AGENT=dsh) cannot prove its session, so its message is not sent: {reason}")
}

fn remote(
    config: &Config,
    target: &str,
    command: &str,
    args: &[String],
    global_dry: bool,
) -> Result<i32> {
    if let Some(profile) = crate::wsl::profile(config, target) { return crate::wsl::run(profile, command, args, global_dry); }
    let result = remote_via(config, target, command, args, global_dry, None);
    // WhiteWh fork: a member's report or question that could not reach the
    // lead's computer waits here; the lead's worker collects it (outbox.rs).
    let input = MEMBER_INPUT.with(|kept| kept.borrow_mut().take());
    match (&result, input) {
        (Err(error), Some(input)) if error.code == 3 && matches!(args[0].as_str(), "report" | "ask") => {
            let value: Value = serde_json::from_slice(&input).map_err(|e| Error::new(1, e.to_string()))?;
            let receipt = crate::state::teams::member_outbox::queue(target, &args[0], &value).map_err(|e| Error::new(1, format!("{}; {e:#}", error.message)))?;
            println!("{receipt}");
            Ok(0)
        }
        (Err(error), _) if error.code == 3 && member_team_call(command, args) && args[0] == "current" => Err(Error::new(
            3,
            format!("{}; your task and attempt are in your hand-out message", error.message),
        )),
        _ => result,
    }
}

thread_local! {
    /// WhiteWh fork: an agent's member call input, kept for its outbox.
    static MEMBER_INPUT: std::cell::RefCell<Option<Vec<u8>>> = const { std::cell::RefCell::new(None) };
}

/// Commands whose handler takes a caller without session markers for the
/// person (zerus-ppd26.9): `task` (the actor of every task change), `team`
/// (its person-only operations) and `question-routing` (the person's switch,
/// zerus-sa9qn.47). Another computer's hgs, reached over SSH, sees no marker
/// of the agent that calls it, so an agent's call stops on this computer. A
/// newer peer may run a command this hgs lacks, so its name is listed too.
/// Commands that act the same for an agent and the person (answer,
/// interrupt, terminal input, `wait` with its ticket), or that refuse an
/// unknown caller there (`parent`, `wait begin`), still forward.
pub(crate) const PERSON_ONLY_FORWARDED: &[&str] = &["task", "team", "preview", "question-routing"];

/// The command a forwarded call runs: past `--expect-machine ID [--client
/// C]` and the private `__state` entry.
fn routed_words<'a>(command: &'a str, args: &'a [String]) -> Option<(&'a str, &'a [String])> {
    let (command, args) = if command == "--expect-machine" {
        let at = if args.get(1).is_some_and(|arg| arg == "--client") {
            3
        } else {
            1
        };
        let (inner, rest) = args.get(at..)?.split_first()?;
        (inner.as_str(), rest)
    } else {
        (command, args)
    };
    if command == "__state" {
        let (inner, rest) = args.split_first()?;
        Some((inner.as_str(), rest))
    } else {
        Some((command, args))
    }
}

fn routed_command<'a>(command: &'a str, args: &'a [String]) -> Option<&'a str> {
    routed_words(command, args).map(|(command, _)| command)
}

#[cfg(test)]
thread_local! {
    /// A unit test's caller, so a route check is tested without changing this
    /// process's environment, which other tests share (zerus-ppd26.12).
    static TEST_AGENT: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Whether an agent runs this hgs (zerus-ppd26.9): it claims a session's
/// markers, proven or not (`hgs task` refuses an unproven claim here too), it
/// is a resident DeepSeek host's tool call (`HGS_AGENT=dsh`), or a live
/// session proves it as its caller, a Claude background job included. Like
/// every marker this guards against accidental agent use, not against an
/// agent that clears its own environment.
pub(crate) fn agent_caller() -> bool {
    #[cfg(test)]
    if let Some(agent) = TEST_AGENT.with(std::cell::Cell::get) {
        return agent;
    }
    let set = |name: &str| env::var_os(name).is_some_and(|value| !value.is_empty());
    (set("HGS_SESSION") && set("HGS_RUN_ID"))
        || env::var_os("HGS_AGENT").is_some_and(|agent| agent == "dsh")
        || state::session_graph::caller_record().is_some()
}

fn local_team_writer() -> Error {
    Error::new(
        1,
        "Run this Teams command locally on the computer that owns the team.",
    )
}

fn local_preview_writer() -> Error {
    Error::new(
        1,
        "Run this preview command locally on the computer you want to change.",
    )
}

/// The refusal of a person-only command an agent would run on another
/// computer, before anything is forwarded (zerus-ppd26.9).
fn person_only_forwarding(command: &str, args: &[String]) -> Result<()> {
    if command == "worktrees" && args.first().is_some_and(|action| action == "recover-receipts") {
        return Err(Error::new(1, "Use hgs @host --expect-machine ID worktrees recover-receipts --start-fresh --json to select the original Mac"));
    }
    let Some(verb) =
        routed_command(command, args).filter(|verb| PERSON_ONLY_FORWARDED.contains(verb))
    else {
        return Ok(());
    };
    if let Some(reason) = state::dsh::host_check().ancestry_refusal() {
        return Err(Error::new(1, reason));
    }
    // WhiteWh fork: a team member on another computer reports, asks and reads
    // its attempt on the lead's computer, which authorizes these by the
    // attempt id alone (never as the person); its input is checked below.
    if member_team_call(command, args) {
        return Ok(());
    }
    if !agent_caller() {
        // A peer loses readable local ancestry as well as session markers.
        // Apply the same refusal as a local person action before any SSH,
        // including when a marked ancestor's child clears its own markers.
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        crate::tasks::person::check()?;
        return Ok(());
    }
    Err(Error::new(
        1,
        format!(
            "hgs {verb} on another computer would act as the person there, which cannot see which agent calls it. \
             An agent runs hgs {verb} on its own computer; a person's shell outside the agent's process tree \
             can unset inherited HGS_SESSION and HGS_RUN_ID"
        ),
    ))
}

/// Inspect only an agent's forwarded answer, before any SSH or capability
/// probe. Other answer bytes pass on unchanged; people keep their original
/// stdin. A private file retains bounded JSON for Windows' SSH relay too.
/// WhiteWh fork: `hgs @LEAD team report|ask|current --json`, the three calls
/// a member's hand-out names for a team whose lead runs on another computer.
fn member_team_call(command: &str, args: &[String]) -> bool {
    command == "team"
        && matches!(args, [op, json] if json == "--json" && matches!(op.as_str(), "report" | "ask" | "current"))
}

/// WhiteWh fork: an agent's member call carries its attempt id and never
/// speaks for the person (`"by"`), so the lead's computer authorizes it by
/// that attempt only.
fn member_team_input(bytes: &[u8]) -> std::result::Result<(), &'static str> {
    let value: Value = serde_json::from_slice(bytes).map_err(|_| "a team member's call reads one JSON object on stdin")?;
    let object = value.as_object().ok_or("a team member's call reads one JSON object on stdin")?;
    if object.contains_key("by") {
        return Err("a team member's call on another computer never speaks for the person (\"by\")");
    }
    if !object.get("attempt").and_then(Value::as_str).is_some_and(|attempt| !attempt.trim().is_empty()) {
        return Err("a team member's call on another computer names its attempt (\"attempt\" from the hand-out)");
    }
    Ok(())
}

fn forwarded_answer_input(command: &str, args: &[String]) -> Result<Option<fs::File>> {
    use std::io::{Read, Seek, Write};
    if member_team_call(command, args) && agent_caller() {
        let mut bytes = Vec::new();
        std::io::stdin().lock().take(256 * 1024 + 1).read_to_end(&mut bytes)?;
        if bytes.len() > 256 * 1024 {
            return Err(Error::new(1, "a team member's call exceeds 256 KiB"));
        }
        member_team_input(&bytes).map_err(|reason| Error::new(1, reason))?;
        MEMBER_INPUT.with(|kept| *kept.borrow_mut() = Some(bytes.clone()));
        let mut input = tempfile::tempfile()?;
        input.write_all(&bytes)?;
        input.rewind()?;
        return Ok(Some(input));
    }
    if routed_command(command, args) != Some("answer") || !agent_caller() {
        return Ok(None);
    }
    // Match the native answer contract's 128 KiB bound.
    let mut bytes = Vec::new();
    std::io::stdin()
        .lock()
        .take(128 * 1024 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > 128 * 1024 {
        return Err(Error::new(1, "answer payload exceeds128 KiB"));
    }
    if let Some(reason) = serde_json::from_slice::<Value>(crate::state::without_bom(&bytes))
        .ok()
        .and_then(|answer| {
            let id = answer["question_id"].as_str()?;
            if id.starts_with("codex-sandbox:") {
                Some("Codex's sandbox setup needs the person's answer in Zerus or Terminal; an agent cannot forward this answer")
            } else if id.starts_with("kimi-cache:") {
                // Launch-parent proof is local to the exact child; it cannot
                // authorize even Compact and continue through a remote hop.
                Some("Kimi's context choice cannot be forwarded by an agent. A verified launch parent may choose Compact and continue only for that exact child locally; ask the person in Zerus or Terminal for a remote answer.")
            } else {
                None
            }
        })
    {
        return Err(Error::new(1, reason));
    }
    let mut input = tempfile::tempfile()?;
    input.write_all(&bytes)?;
    input.rewind()?;
    Ok(Some(input))
}

/// The port Codex's browser sign-in waits on, on the signing computer.
const CALLBACK_PORT: u16 = 1455;
/// SSH options for a remote sign-in: this computer's loopback port 1455
/// forwarded to the peer's, on a connection of its own (never a shared
/// master, which would keep the port after sign-in), continuing when the
/// local port is busy.
const CALLBACK_FORWARD: [&str; 6] = ["-o", "ExitOnForwardFailure=no", "-o", "ControlPath=none", "-L", "1455:localhost:1455"];

fn account_uses_terminal(args: &[String]) -> bool {
    // With no operation, account lists the catalog.
    matches!(args.first().map(String::as_str), Some("login" | "install"))
}

/// The account selected for a peer login, with or without a machine guard.
fn account_sign_in<'a>(command: &str, args: &'a [String]) -> Option<&'a str> {
    let rest = if command == "--expect-machine" {
        if args.get(1).map(String::as_str) != Some("account") {
            return None;
        }
        args.get(2..).unwrap_or_default()
    } else if command == "account" {
        args
    } else {
        return None;
    };
    rest.first().filter(|operation| *operation == "login")?;
    Some(rest.get(1).map(String::as_str).unwrap_or_default())
}

/// The SSH line a peer command's dry run prints, for a person to read or
/// paste: the alias is one word that reads back exactly (zerus-sa9qn.39). An
/// alias may hold `;`, `$(…)`, backticks and quotes, and `platform::quote`
/// leaves a leading `~` or `=` bare, which shells expand (tilde, zsh equals),
/// so such an alias is quoted too. The remote command is already quoted.
fn dry_run_line(flags: &[String], alias: &str, remote: &str) -> String {
    let mut word = platform::quote(alias);
    if word == alias && alias.starts_with(['~', '=']) {
        word = format!("'{alias}'");
    }
    format!("ssh {} {word} {remote}", platform::join(flags))
}

/// `remote`, optionally as the one verified hop of a session reference: the
/// peer runs the command guarded by `--expect-machine MACHINE`, with the same
/// SSH options the command has without it (zerus-ucck P1c).
fn remote_via(
    config: &Config,
    target: &str,
    command: &str,
    args: &[String],
    global_dry: bool,
    machine: Option<&str>,
) -> Result<i32> {
    if retired_agy_route(command, args, true) {
        return Err(Error::new(1, state::retired_agy::RETIRED));
    }
    // Every route to another computer passes here, before any ssh is built.
    if routed_words(command, args)
        .is_some_and(|(verb, words)| verb == "team" && crate::teams::mutation(words))
    {
        return Err(local_team_writer());
    }
    if routed_words(command, args)
        .is_some_and(|(verb, words)| verb == "preview" && crate::agy_preview::mutation(words))
    {
        return Err(local_preview_writer());
    }
    person_only_forwarding(command, args)?;
    let login = account_sign_in(command, args);
    let answer_input = forwarded_answer_input(command, args)?;
    if target.starts_with('-') || target.chars().any(char::is_whitespace) {
        return Err(Error::new(1, "invalid SSH host alias"));
    }
    // Every route to another computer passes here, by @host or by a session
    // reference's verified hop: the one place a DeepSeek tool call without its
    // hosted proof is refused before anything is forwarded (zerus-ppd26).
    if let Some(refusal) = hosted_forwarding_refusal(command, args, machine) {
        return Err(Error::new(1, refusal));
    }
    let mut args = args.to_vec();
    if command == "inspect" && args.first().is_some_and(|arg| arg.starts_with("zerus://session?"))
        && !has(&args, "--local")
    {
        args.push("--local".into());
    }
    if global_dry {
        args.push("--dry-run".into());
    }
    let mut flags: Vec<String>;
    let mut link = None;
    let mut tab = None;
    let mut ssh = platform::ssh();
    let remote_args: Vec<String> = match command {
        "ls" => {
            flags = vec![
                "-o".into(),
                "BatchMode=yes".into(),
                "-o".into(),
                crate::windows_peer::connect_timeout(config, target, 3),
            ];
            let mut all = vec!["ls".into(), "--local".into()];
            all.extend(args.clone());
            all
        }
        "account" if !account_uses_terminal(&args) => {
            flags = vec![
                "-o".into(),
                "BatchMode=yes".into(),
                "-o".into(),
                "ConnectTimeout=5".into(),
            ];
            let mut all = vec![command.into()];
            all.extend(args.clone());
            all
        }
        // One long-lived stream: keepalives detect a dropped link, and EOF on
        // the local stdin reaches the peer's watcher, which then exits.
        "watch" => {
            flags = vec![
                "-o".into(),
                "BatchMode=yes".into(),
                "-o".into(),
                "ConnectTimeout=5".into(),
                "-o".into(),
                "ServerAliveInterval=10".into(),
                "-o".into(),
                "ServerAliveCountMax=3".into(),
            ];
            let mut all = vec![command.into()];
            all.extend(args.clone());
            all
        }
        // Phone management reaches the relay through the gateway peer.
        "mobile" => {
            flags = vec![
                "-o".into(),
                "BatchMode=yes".into(),
                "-o".into(),
                "ConnectTimeout=5".into(),
            ];
            let mut all = vec![command.into()];
            all.extend(args.clone());
            all
        }
        "--expect-machine" => {
            let expected=require(&args,0,"Missing expected machine identity")?;
            let actual=require(&args,1,"Missing guarded command")?;
            let terminal=!has(&args,"-d")&&(actual!="account"||account_uses_terminal(&args[2..]))&&!matches!(actual,"dirs"|"path-info"|"worktrees"|"repository"|"session-action-status"|"delivery"|"--help"|"dsh"|"opencode"|"listing-index")
                && !(actual == "ls" && has(&args, "--paged"));
            flags=vec!["-o".into(),"BatchMode=yes".into(),"-o".into(),crate::windows_peer::connect_timeout(config, target, 3)];
            if terminal { flags.insert(0,"-t".into()); }
            let mut all=vec!["--expect-machine".into(),expected.into(),"--client".into(),config.host().into()];
            all.extend_from_slice(&args[1..]);all
        }
        "session-action-status" if machine.is_none() => return Err(Error::new(2,"A remote lifecycle receipt read requires --expect-machine ID before session-action-status")),
        "archives" | "session-action-status" | "kill" | "terminate" | "pause" | "inspect" | "reference" | "processes" | "worktrees" | "git-status" | "git-diff" | "repository" | "dirs" | "listing-index" | "project" | "archive" | "rename"
        | "send" | "send-now" | "send-cancel" | "session-action" | "terminal" | "history" | "history-projection" | "interrupt" | "clear-context" | "compact-context" | "answer" | "effort" | "settings" | "search" | "schedules" | "graph" | "wait" | "team" | "rules" | "guide" | "dsh" | "opencode" | "attachment" | "file-read" | "recovery" | "swarm" | "read" | "favorite" | "notifications" | "keep-warm" | "question-routing" | "speech" | "analytics" | "voice" | "hooks" | "parent" | "delivery" | "path-info" | "test" | "--help" | "__reverse-lane" | crate::reverse_lane::FIND => {
            flags = vec![
                "-o".into(),
                "BatchMode=yes".into(),
                "-o".into(),
                crate::windows_peer::connect_timeout(config, target, 3),
            ];
            let mut all = vec![command.into()];
            all.extend(args.clone());
            all
        }
        _ => {
            if has(&args, "-d") || (command == "resume" && has(&args, "--all")) {
                flags = vec!["-o".into(), "BatchMode=yes".into()];
            } else {
                let directory = platform::link_marker_dir()?;
                let marker = directory.path().join("up");
                flags = vec![
                    "-t".into(),
                    "-o".into(),
                    "PermitLocalCommand=yes".into(),
                    "-o".into(),
                    format!(
                        "LocalCommand={}",
                        platform::create_file_command(&mut ssh, &marker)
                    ),
                ];
                link = Some(directory);
                tab = Some(format!("{target}:{}", peer_session(command, &args)));
            }
            let mut all = vec!["--client".into(), config.host().into(), command.into()];
            all.extend(args.clone());
            all
        }
    };
    if login.is_some() {
        // Codex finishes a browser sign-in on the signing computer's
        // localhost:1455, which a browser on this computer cannot reach.
        // Forward this computer's port there, as OpenAI documents for
        // headless sign-in (T-tknwyr). A busy local port only warns, and
        // a connection of its own releases the forward when sign-in ends.
        flags.extend(CALLBACK_FORWARD.map(String::from));
        if !global_dry && !has(&args, "--dry-run") {
            eprintln!("hgs: Signing in on {target}. Open the sign-in link in a browser on this computer; this computer's localhost:{CALLBACK_PORT} is forwarded to {target} so the browser can finish.");
        }
    }
    flags.extend(crate::machines::ssh_options(config, target));
    let mut remote_args: Vec<String> = match machine {
        Some(machine) => ["--expect-machine".to_owned(), machine.to_owned()].into_iter().chain(remote_args).collect(),
        None => remote_args,
    };
    // WhiteWh fork: a computer this one cannot open SSH to, but which waits
    // on this computer's reverse lane, takes the command from there.
    if let Some(peer) = crate::reverse_lane::lane_for(config, target, machine) {
        if global_dry || has(&args, "--dry-run") {
            return Err(Error::new(2, format!("{target} is reached over its own waiting call, which runs no dry run")));
        }
        let reads_stdin = routed_words(command, &args)
            .and_then(|(verb, words)| crate::peer_channel::routed(verb, words))
            .unwrap_or(false);
        return crate::reverse_lane::forward(&peer, command, &args, remote_args, reads_stdin);
    }
    let wrapped_path_info = command == "--expect-machine" && args.get(1).is_some_and(|actual| actual == "path-info");
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let mut _startup_proof = None;
    let remote = if let Some(markers) = selector_markers(command, &args)? {
        // An older peer must refuse before it sees a new selector or stop flag.
        if markers.iter().any(|marker| matches!(marker, Marker::Line(STOP_SAVED))) {
            gated_with_message(&markers, &remote_args, "update the selected computer to stop a session into Saved")
        } else {
            gated(&markers, &remote_args)
        }
    } else if command == "path-info" || wrapped_path_info {
        // An older peer would read an unknown command as an agent launch, so
        // the actual command's marker gates it, wrapped by --expect-machine
        // too (zerus-3skhm). A path's ~ reaches the peer's hgs as written:
        // hgs expands ~/ itself and refuses ~user, which the peer's shell
        // would expand (zerus-ie12o).
        let words = remote_args
            .iter()
            .map(|word| {
                if word.starts_with('~') {
                    format!("'{}'", word.replace('\'', "'\\''"))
                } else {
                    platform::join(&[word])
                }
            })
            .collect::<Vec<_>>()
            .join(" ");
        let guarded = if wrapped_path_info || machine.is_some() {
            "~/.local/bin/hgs --help 2>/dev/null | grep -qF 'guarded-create-v1' && "
        } else {
            ""
        };
        platform::remote_sh(&format!(
            "if {guarded}~/.local/bin/hgs --help 2>/dev/null | grep -qF 'hgs [@host] path-info --path'; then exec ~/.local/bin/hgs {words}; else echo 'hgs: update the selected computer to check file paths' >&2; exit 1; fi"
        ))
    } else if command == "--expect-machine"
        && args
            .get(1)
            .is_some_and(|verb| verb == "listing-index" || verb == "ls" && has(&args, "--paged"))
    {
        platform::remote_sh(&format!(
            "if ~/.local/bin/hgs --help 2>/dev/null | grep -qF 'guarded-create-v1' && ~/.local/bin/hgs --help 2>/dev/null | grep -qEx '[[:space:]]*{}[[:space:]]*'; then exec ~/.local/bin/hgs {}; else echo 'hgs: update the selected computer for indexed session listing' >&2; exit 1; fi",
            state::LISTING_METADATA_MARKER,
            platform::join(&remote_args)
        ))
    } else if command == "--expect-machine"
        && args
            .get(1)
            .is_some_and(|actual| actual == "session-action-status")
    {
        // Probe the same executable, without reading the JSON stream. An old
        // peer must never interpret this reader's name as a program to launch.
        platform::remote_sh(&format!("if ~/.local/bin/hgs --help 2>/dev/null | grep -qF 'guarded-create-v1' && ~/.local/bin/hgs --help 2>/dev/null | grep -qEx '[[:space:]]*lifecycle-receipt-status-v1[[:space:]]*'; then exec ~/.local/bin/hgs {}; else echo 'hgs: update the selected computer to read lifecycle receipts' >&2; exit 1; fi",platform::join(&remote_args)))
    } else if command == "--expect-machine" && args.get(1).is_some_and(|inner| inner == "archives") && has(&args, "--bounded") {
        // zerus-wzzr9: a machine-guarded archive page falls back the same way.
        bounded_archive_script(&remote_args, true)
    } else if command == "--expect-machine" {
        platform::remote_sh(&format!("if ~/.local/bin/hgs --help 2>/dev/null | grep -qF 'guarded-create-v1'; then exec ~/.local/bin/hgs {}; else echo 'hgs: update the selected computer to continue verified creation' >&2; exit 1; fi",platform::join(&remote_args)))
    } else if command == "subagent" {
        platform::remote_sh(&format!("if ~/.local/bin/hgs --help 2>/dev/null | grep -qF 'Subagent retirement ABI: subagent-retire-v1'; then exec ~/.local/bin/hgs {}; else echo 'hgs: update the selected computer to retire stale subagent records' >&2; exit 1; fi",platform::join(&remote_args)))
    } else if command == "repository" {
        platform::remote_sh(&format!(
            "if ~/.local/bin/hgs --help 2>/dev/null | grep -qF 'repository-clone-v1'; then exec ~/.local/bin/hgs {}; else echo 'hgs: update the selected computer to clone repositories' >&2; exit 1; fi",
            platform::join(&remote_args)
        ))
    } else if command == "listing-index" || command == "ls" && has(&args, "--paged") {
        platform::remote_sh(&format!(
            "if ~/.local/bin/hgs --help 2>/dev/null | grep -qEx '[[:space:]]*{}[[:space:]]*'; then exec ~/.local/bin/hgs {}; else echo 'hgs: update the selected computer for indexed session listing' >&2; exit 1; fi",
            state::LISTING_METADATA_MARKER,
            platform::join(&remote_args)
        ))
    } else if command == "__reverse-lane" || command == crate::reverse_lane::FIND {
        // WhiteWh fork: an older peer would read the name as an agent launch.
        platform::remote_sh(&format!("if ~/.local/bin/hgs --help 2>/dev/null | grep -qF '{}'; then exec ~/.local/bin/hgs {}; else echo 'hgs: update the selected computer to use the reverse lane' >&2; exit 1; fi", crate::reverse_lane::MARKER, platform::join(&remote_args)))
    } else if command == "wait" {
        // Old peers otherwise interpret an unknown command as an agent launch.
        // Probe the same installed executable without consuming JSON stdin.
        // These probes are POSIX scripts; a fish login shell runs them under sh.
        platform::remote_sh(&format!("if ~/.local/bin/hgs --help 2>/dev/null | grep -qF 'hgs [@host] wait'; then exec ~/.local/bin/hgs {}; else echo 'hgs: update the selected computer to track waits' >&2; exit 1; fi",platform::join(&remote_args)))
    } else if command == "rules" {
        platform::remote_sh(&format!("if ~/.local/bin/hgs --help 2>/dev/null | grep -qF 'iron-rules-v1'; then exec ~/.local/bin/hgs {}; else echo 'hgs: update the selected computer to use iron rules' >&2; exit 1; fi", platform::join(&remote_args)))
    } else if command == "team" {
        // WhiteWh fork: the same probe as wait, for peers without agent teams.
        platform::remote_sh(&format!("if ~/.local/bin/hgs --help 2>/dev/null | grep -qF 'hgs [@host] team OPERATION'; then exec ~/.local/bin/hgs {}; else echo 'hgs: update the selected computer to use agent teams' >&2; exit 1; fi",platform::join(&remote_args)))
    } else if command == "delivery" {
        platform::remote_sh(&format!("if ~/.local/bin/hgs --help 2>/dev/null | grep -qEx '[[:space:]]*delivery-receipt-v1[[:space:]]*'; then exec ~/.local/bin/hgs {}; else echo 'hgs: update the selected computer to read original send receipts' >&2; exit 1; fi",platform::join(&remote_args)))
    } else if command == "parent" {
        // An older peer would read an unknown command as an agent launch.
        parent_peer_script(&remote_args)
    } else if command == "favorite" {
        platform::remote_sh(&format!("if ~/.local/bin/hgs --help 2>/dev/null | grep -qEx '[[:space:]]*session-favorite-v1[[:space:]]*'; then exec ~/.local/bin/hgs {}; else echo 'hgs: update the selected computer to change favorites' >&2; exit 1; fi",platform::join(&remote_args)))
    } else if command == "notifications" {
        platform::remote_sh(&format!("if ~/.local/bin/hgs --help 2>/dev/null | grep -qEx '[[:space:]]*session-notifications-v1[[:space:]]*'; then exec ~/.local/bin/hgs {}; else echo 'hgs: update the selected computer to change notification preferences' >&2; exit 1; fi",platform::join(&remote_args)))
    } else if command == "archives" && has(&args, "--bounded") {
        bounded_archive_script(&remote_args, false)
    } else if command == "question-routing" {
        platform::remote_sh(&format!("if ~/.local/bin/hgs --help 2>/dev/null | grep -qEx '[[:space:]]*session-question-routing-v1[[:space:]]*'; then exec ~/.local/bin/hgs {}; else echo 'hgs: update the selected computer to change where child questions go' >&2; exit 1; fi",platform::join(&remote_args)))
    } else if command == "keep-warm" {
        platform::remote_sh(&format!("if ~/.local/bin/hgs --help 2>/dev/null | grep -qEx '[[:space:]]*session-keep-warm-v1[[:space:]]*'; then exec ~/.local/bin/hgs {}; else echo 'hgs: update the selected computer to keep the prompt cache warm' >&2; exit 1; fi",platform::join(&remote_args)))
    } else if command == "hooks" {
        platform::remote_sh(&format!("if ~/.local/bin/hgs --help 2>/dev/null | grep -qF 'hooks-health-v1'; then exec ~/.local/bin/hgs {}; else echo 'hgs: update the selected computer to inspect hook health' >&2; exit 1; fi",platform::join(&remote_args)))
    } else if command == "analytics" && args.iter().any(|arg| arg == "--token-report") {
        platform::remote_sh(&format!("if ~/.local/bin/hgs --help 2>/dev/null | grep -qF 'token-report-v1'; then exec ~/.local/bin/hgs {} --read-only; else echo 'hgs: update the selected computer to read token reports' >&2; exit 1; fi",platform::join(&remote_args)))
    } else if command == "analytics" {
        platform::remote_sh(&format!("if ~/.local/bin/hgs --help 2>/dev/null | grep -qF 'hgs [@host] analytics --json'; then exec ~/.local/bin/hgs {} --read-only; else echo 'hgs: update the selected computer to read analytics' >&2; exit 1; fi",platform::join(&remote_args)))
    } else if command == "watch" {
        // An older peer would read an unknown command as an agent launch.
        platform::remote_sh(&format!("if ~/.local/bin/hgs --help 2>/dev/null | grep -qF '{}'; then exec ~/.local/bin/hgs {}; else echo 'hgs: update the selected computer to stream events (watch-v1)' >&2; exit 1; fi",zerus_watch_protocol::HELP_MARKER,platform::join(&remote_args)))
    } else if command == "test" {
        // #732: a test runner without this hgs would read it as an agent launch.
        platform::remote_sh(&format!("if ~/.local/bin/hgs --help 2>/dev/null | grep -qF 'test-runner-v1'; then exec ~/.local/bin/hgs {}; else echo 'hgs: update the selected computer to run tests (test-runner-v1)' >&2; exit 1; fi",platform::join(&remote_args)))
    } else if command == "guide" {
        platform::remote_sh(&format!("if ~/.local/bin/hgs --help 2>/dev/null | grep -qF 'hgs [@host] guide'; then exec ~/.local/bin/hgs {}; else echo 'hgs: the selected computer has no agent guide; check hgs @host -h' >&2; exit 1; fi",platform::join(&remote_args)))
    } else if LAUNCH_COMMANDS.contains(&command)
        && command != "fork"
        && args
            .iter()
            .take_while(|s| s.as_str() != "--")
            .any(|s| s == "--parent")
    {
        platform::remote_sh(&format!("if ~/.local/bin/hgs --help 2>/dev/null | grep -qEx '[[:space:]]*claimed-parent-v1[[:space:]]*'; then exec ~/.local/bin/hgs {}; else echo 'hgs: update the selected computer to claim a launch parent' >&2; exit 1; fi", platform::join(&remote_args)))
    } else if let Some(link) = (LAUNCH_COMMANDS.contains(&command) && machine.is_none())
        .then(state::parent_link::forwarded_argument)
        .flatten()
    {
        // A legacy peer must never receive the one-use identifier in a
        // parent link it may save verbatim. Check both markers in one read.
        let at = remote_args.iter().position(|arg| arg == "--").unwrap_or(remote_args.len());
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let upgrade = {
            let mut proof = link.clone();
            if !global_dry {
                _startup_proof = state::child_trust::proof::issue(config, target, command, &args, &mut proof);
            }
            if _startup_proof.is_some() {
                format!(r#"if printf '%s\n' "$caps" | grep -qEx '[[:space:]]*child-startup-trust-v1[[:space:]]*'; then set -- --parent-link {proof}; fi;"#)
            } else { String::new() }
        };
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        let upgrade = "";
        platform::remote_sh(&format!(
            r#"caps=$(~/.local/bin/hgs --help 2>/dev/null); set --; if printf '%s\n' "$caps" | grep -qEx '[[:space:]]*launch-parent-v1[[:space:]]*'; then set -- --parent-link {link}; {upgrade} fi; exec ~/.local/bin/hgs {} "$@" {}"#,
            platform::join(&remote_args[..at]),
            platform::join(&remote_args[at..])
        ))
    } else {
        format!("~/.local/bin/hgs {}", platform::remote_join(&remote_args))
    };
    if !global_dry
        && !has(&args, "--dry-run")
        && command == "ls"
        && has(&args, "--json")
        && !has(&args, "--paged")
    {
        println!(
            "{}",
            peer_json_archives(config, target, !has(&args, "--no-archives"))
        );
        return Ok(0);
    }
    // WhiteWh fork: the stdin a Windows peer's channel was offered and did not take.
    let mut channel_input: Option<Option<Vec<u8>>> = None;
    let remote = if global_dry || has(&args, "--dry-run") { remote } else {
        let mut markers: Vec<(&str, bool)> = match command {
            "--expect-machine" if args.get(1).is_some_and(|v| v == "session-action-status") => vec![("guarded-create-v1", false), ("lifecycle-receipt-status-v1", true)],
            "--expect-machine" if args.get(1).is_some_and(|v| v == "delivery") => vec![("guarded-create-v1", false), ("delivery-receipt-v1", true)],
            "--expect-machine" if wrapped_path_info => vec![("guarded-create-v1", false), ("hgs [@host] path-info --path", false)],
            "--expect-machine" => vec![("guarded-create-v1", false)],
            "subagent" => vec![("Subagent retirement ABI: subagent-retire-v1", false)],
            "repository" => vec![("repository-clone-v1", false)],
            "delivery" => vec![("delivery-receipt-v1", true)],
            "wait" => vec![("hgs [@host] wait", false)],
            "__reverse-lane" | crate::reverse_lane::FIND => vec![(crate::reverse_lane::MARKER, false)],
            "rules" => vec![("iron-rules-v1", false)],
            "team" => vec![("hgs [@host] team OPERATION", false)],
            "favorite" => vec![("session-favorite-v1", true)],
            "notifications" => vec![("session-notifications-v1", true)],
            "keep-warm" => vec![("session-keep-warm-v1", true)],
            "question-routing" => vec![("session-question-routing-v1", true)],
            "parent" => vec![(parent_peer_marker(&args), true)],
            "hooks" => vec![("hooks-health-v1", false)],
            "analytics" if args.iter().any(|arg| arg == "--token-report") => vec![("token-report-v1", false)],
            "analytics" => vec![("hgs [@host] analytics --json", false)],
            "path-info" => vec![("hgs [@host] path-info --path", false)],
            "watch" => vec![(zerus_watch_protocol::HELP_MARKER, false)],
            "guide" => vec![("hgs [@host] guide", false)],
            "claude" | "codex" | "kimi" | "qwen" | "hermes" | "cursor" | "agy" | "dsh" | "opencode" if args.iter().take_while(|s| s.as_str() != "--").any(|s| s == "--parent") => vec![("claimed-parent-v1", true)],
            _ => vec![],
        };
        if let Some(selected) = selector_markers(command, &args)? {
            markers = selected.iter().map(|marker| match marker {
                Marker::Line(value) => (*value, true), Marker::Text(value) => (*value, false),
            }).collect();
        }
        if command == "listing-index"
            || command == "ls" && has(&args, "--paged")
            || command == "--expect-machine"
                && args.get(1).is_some_and(|verb| {
                    verb == "listing-index" || verb == "ls" && has(&args, "--paged")
                })
        {
            markers.push((state::LISTING_METADATA_MARKER, true));
        }
        if machine.is_some() { markers.push(("guarded-create-v1", false)); }
        let mut words = remote_args.clone();
        // Ask a known Windows peer through its broker before a shell probe.
        // Only a verified missing marker removes --bounded; lost answers
        // fail preparation rather than silently changing the requested read.
        let archives = command == "archives" || (command == "--expect-machine" && args.get(1).is_some_and(|inner| inner == "archives"));
        if archives && has(&args, "--bounded") {
            let markers = [(state::archive_catalog::BOUNDED_MARKER, true)];
            let channel = if crate::windows_peer::is_windows(config, target) {
                crate::peer_channel::supports(config, target, &markers, true)
            } else { None };
            let supported = match channel {
                Some(Ok(supported)) => Some(supported),
                Some(Err(error)) => return Err(Error::new(3, not_forwarded(target, &error))),
                None if crate::remote_shell::windows(config, target).unwrap_or(false) => {
                    Some(crate::remote_shell::supports(config, target, &markers)
                        .map_err(|error| Error::new(3, not_forwarded(target, &error.message)))?)
                }
                None => None,
            };
            if supported == Some(false) {
                words.retain(|arg| arg != "--bounded");
                remote_args.retain(|arg| arg != "--bounded");
            }
        }
        if command == "analytics" { words.push("--read-only".into()); }
        const MISSING: &str = "Update the selected computer before using this command; the required capability is missing";
        // WhiteWh fork: a Windows peer's lasting channel answers what the
        // command needs of the peer, and takes a listed command itself, before
        // any ssh connection of this command's own. Shell discovery and the
        // help probe each cost one such connection, seconds to a busy Windows
        // computer, and share six seconds: together they ended a Send to a busy
        // peer before anything was sent.
        let mut verified = false;
        if crate::windows_peer::is_windows(config, target) {
            let listed = crate::peer_channel::routed(command, &args);
            let watch_stream = command == "watch" && has(&args, "--json");
            match crate::peer_channel::supports(config, target, &markers, listed.is_some() || watch_stream) {
                Some(Ok(true)) => verified = true,
                Some(Ok(false)) => return Err(Error::new(1, MISSING)),
                // No broker, or its answer was lost: this command's own ssh asks.
                Some(Err(_)) | None => {}
            }
            if verified && watch_stream {
                match crate::peer_channel::watch(config, target, &remote_args) {
                    Some(Ok(code)) => return Ok(code),
                    Some(Err(error)) => return Err(Error::new(3, error)),
                    // Neither endpoint took the stream. Keep the byte-client
                    // SSH path for an existing protocol 1 broker or peer.
                    None => {}
                }
            }
            if let (true, Some(reads_stdin)) = (verified, listed) {
                let input = channel_stdin(reads_stdin)?;
                match crate::peer_channel::request(config, target, &channel_args(command, &remote_args), input.clone()) {
                    Some(Ok(answer)) => return channel_answer(answer),
                    Some(Err(error)) => return Err(Error::new(3, error)),
                    // No broker took it: its own ssh below, with the stdin already read.
                    None => channel_input = Some(input),
                }
            }
        }
        // WhiteWh fork: a detached agent launch whose words cmd.exe cannot
        // carry (a team member's multi-line startup text) goes through the
        // lasting channel, which hands the peer's hgs its argv unchanged.
        if crate::windows_peer::is_windows(config, target)
            && channel_launch(command, &args)
            && remote_args.iter().any(|word| crate::windows_peer::quote(word).is_err())
        {
            return match crate::peer_channel::request(config, target, &channel_args(command, &remote_args), None) {
                Some(Ok(answer)) => channel_answer(answer),
                Some(Err(error)) => Err(Error::new(3, error)),
                None => Err(Error::new(3, not_forwarded(
                    target,
                    "this launch's text holds a line break, % or \" that only the lasting channel carries, and the channel did not start",
                ))),
            };
        }
        // Planning only asks; a failure here ends the command before its
        // operation reaches the peer, and says so for a caller that must
        // tell "not sent" from "maybe sent" (the desktop's Send and answers).
        crate::remote_shell::adapt(config, target, &words, &remote, if verified { &[] } else { &markers }, MISSING)
            .map_err(|e| if e.code == 3 { Error::new(3, not_forwarded(target, &e.message)) } else { e })?
    };
    if global_dry || has(&args, "--dry-run") {
        if let Some(title) = tab {
            if config.tab {
                println!("tab {title} color={}", platform::tab_color(config, target));
            }
        }
        #[cfg(test)]
        REMOTE_DRY_PLAN.with(|plan| *plan.borrow_mut() = Some((flags.clone(), remote.clone())));
        println!("{}", dry_run_line(&flags, target, &remote));
        return Ok(0);
    }
    if command == "ls" && has(&args, "--json") && !has(&args, "--paged") {
        println!(
            "{}",
            peer_json_archives(config, target, !has(&args, "--no-archives"))
        );
        return Ok(0);
    }
    if command == "ls" && !has(&args, "--json") {
        println!("{target}:");
    }
    let _tab = tab
        .as_ref()
        .map(|title| TabGuard::begin(config, title, &platform::tab_color(config, target)));
    if remote.starts_with(crate::ssh_bytes::PREFIX) {
        let mut framed = crate::ssh_bytes::command(&remote)?;
        for (key, value) in ssh.get_envs() {
            match value { Some(value) => { framed.env(key, value); }, None => { framed.env_remove(key); } }
        }
        ssh = framed;
    }
    // WhiteWh fork: a Windows peer answers listed commands through its lasting
    // channel (src/peer_channel.rs); `ls --json` does so in peer_json_archives.
    if crate::windows_peer::is_windows(config, target) {
        if let Some(reads_stdin) = crate::peer_channel::routed(command, &args) {
            // The channel was asked above when it answered the capability
            // question; otherwise it is asked now, after this command's own probes.
            let (input, answered) = match channel_input.take() {
                Some(input) => (input, None),
                None => {
                    let input = channel_stdin(reads_stdin)?;
                    let answered = crate::peer_channel::request(config, target, &channel_args(command, &remote_args), input.clone());
                    (input, answered)
                }
            };
            match answered {
                Some(Ok(answer)) => return channel_answer(answer),
                Some(Err(error)) => return Err(Error::new(3, error)),
                // No broker took it: the command's own ssh, with the stdin already read.
                None => {
                    if let Some(input) = input {
                        return run_with_input(&mut ssh, flags, target, remote, input);
                    }
                }
            }
        }
    }
    flags.push(target.into());
    flags.push(remote);
    ssh.args(flags);
    let rc = match answer_input {
        Some(input) => platform::wait_interactive_with_input(&mut ssh, input)?,
        None => platform::wait_interactive(&mut ssh)?,
    };
    if rc == 255 {
        if link
            .as_ref()
            .is_some_and(|dir| dir.path().join("up").exists())
        {
            platform::restore_terminal();
            return Err(Error::new(
                3,
                format!("link to {target} dropped; the session is still there, rerun to reattach"),
            ));
        }
        return Err(Error::new(3, format!("{target} unreachable")));
    }
    Ok(rc)
}

/// The end of the message of a peer command that failed while it was
/// prepared: nothing of its operation reached the peer. The desktop reads it
/// (`client/core/src/actions.rs`, `NOT_FORWARDED`) to tell a Send or an answer
/// that was not sent from one that may have been, so the text is a contract.
pub(crate) const NOT_FORWARDED: &str = "no remote operation was sent";

/// `message` of a failed preparation for `target`, ending in [`NOT_FORWARDED`].
fn not_forwarded(target: &str, message: &str) -> String {
    let message = message.trim_end().trim_end_matches('.');
    if message.ends_with(NOT_FORWARDED) {
        format!("{target} unreachable: {message}")
    } else {
        format!("{target} unreachable: {message}; {NOT_FORWARDED}")
    }
}

/// WhiteWh fork: an agent launch that never attaches a terminal here: a
/// terminal agent's with `-d`, DeepSeek's and OpenCode's always.
fn channel_launch(command: &str, args: &[String]) -> bool {
    let own: Vec<&String> = args.iter().take_while(|arg| arg.as_str() != "--").collect();
    match command {
        "dsh" | "opencode" => true,
        "claude" | "codex" | "kimi" | "qwen" | "hermes" => own.iter().any(|arg| arg.as_str() == "-d"),
        _ => false,
    }
}

/// WhiteWh fork: the argv a Windows peer's channel runs for `command`.
fn channel_args(command: &str, remote_args: &[String]) -> Vec<String> {
    let mut args = remote_args.to_vec();
    if command == "analytics" {
        args.push("--read-only".into());
    }
    args
}

/// WhiteWh fork: this command's stdin, read whole for the channel when the
/// command reads it there.
fn channel_stdin(reads_stdin: bool) -> Result<Option<Vec<u8>>> {
    if !reads_stdin {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    io::stdin().read_to_end(&mut bytes)?;
    Ok(Some(bytes))
}

/// WhiteWh fork: the peer's answer as this command's own output and exit code.
fn channel_answer(answer: crate::peer_channel::Answer) -> Result<i32> {
    io::stdout().write_all(&answer.stdout)?;
    io::stdout().flush()?;
    io::stderr().write_all(&answer.stderr)?;
    Ok(answer.code)
}

/// WhiteWh fork: a Windows peer's command whose stdin was read for the channel,
/// run over its own ssh with that input when no broker took it.
fn run_with_input(ssh: &mut std::process::Command, mut flags: Vec<String>, target: &str, remote: String, input: Vec<u8>) -> Result<i32> {
    flags.push(target.into());
    flags.push(remote);
    let mut child = platform::spawn_ssh(ssh.args(flags), true, true, true)?;
    let mut stdin = child.stdin.take();
    let writer = std::thread::spawn(move || {
        if let Some(stdin) = stdin.as_mut() {
            let _ = stdin.write_all(&input);
        }
    });
    let (mut out, mut err) = (child.stdout.take(), child.stderr.take());
    let errors = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(err) = err.as_mut() {
            let _ = err.read_to_end(&mut bytes);
        }
        bytes
    });
    let mut output = Vec::new();
    if let Some(out) = out.as_mut() {
        out.read_to_end(&mut output)?;
    }
    let status = child.child.wait()?;
    let _ = writer.join();
    let errors = errors.join().unwrap_or_default();
    io::stdout().write_all(&output)?;
    io::stderr().write_all(&errors)?;
    let rc = platform::code(status);
    if rc == 255 {
        return Err(Error::new(3, format!("{target} unreachable")));
    }
    Ok(rc)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(crate) fn local_json(config: &Config) -> Result<Value> { local_json_archives(config, true) }
/// #569: the private stores refused now (path, reason, fix), read from the
/// small current set only; absent when none is refused.
fn private_stores(raw: &mut Value) {
    let stores = crate::private_stores::refused();
    if !stores.is_empty() {
        raw["private_stores"] = json!(stores);
    }
}
/// `ls --json --local --no-archives`, which `hgs watch` streams.
pub(crate) fn local_listing(config: &Config) -> anyhow::Result<Value> {
    read_local_json_archives(config, false, None)
}
/// Task #18 of team c536f0e5 (P2.6b): one peer's object of `ls --json
/// --no-archives`, listed as `ls` lists it; the team worker's fallback for a
/// peer whose catalog stream does not follow it.
#[cfg_attr(test, allow(dead_code))]
pub(crate) fn worker_peer_listing(config: &Config, peer: &str) -> Value {
    peer_json_archives(config, peer, false)
}
/// Task #7 of team c536f0e5 (P1.6): what `ls --json --no-archives` prints,
/// read without a process: this computer first, then each peer when `peers`
/// (without them, `--local`'s object in the same list). The team worker
/// reads it every tick.
pub(crate) fn worker_listing(config: &Config, peers: bool) -> Result<Value> {
    let local = if cfg!(target_os = "linux") {
        let query = state::ListingQuery { paged: false, cursor: None, page_size: 64, ..state::ListingQuery::default() };
        local_json_archives_with(config, false, Some(&query))?
    } else {
        local_json_archives(config, false)?
    };
    let mut fleet = vec![local];
    if peers {
        fleet.extend(config.peers.iter().map(|peer| peer_json_archives(config, peer, false)));
    }
    Ok(json!(fleet))
}
/// Only the status reducer's counts, through the same fresh listing observation.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn local_status_counts(_config: &Config) -> Result<Value> {
    if !platform::local_sessions() {
        return Ok(crate::status::Counts::default().render());
    }
    let query = state::ListingQuery { counts: true, ..state::ListingQuery::default() };
    let replies = state::ListingReplies::default();
    state::retry_ordinary_listing(Some(&query), |until| {
        let listing = terminal().listing().map_err(|error| anyhow::anyhow!(error))?;
        let raw = json!({"sessions":state::listed_rows(&listing)});
        state::merge_ordinary_listing(
            raw,
            &state::listed_ids(&listing),
            true,
            &query,
            until,
            &replies,
        )
        .map(|value| value["sessions"].clone())
    })
    .map_err(|error| Error::new(1, state::listing_public_error(&error)))
}

// This rank rides only the internal page rows. The complete catalog strips it.
pub(crate) const WATCH_TERMINAL_RANK: &str = "_watch_terminal_rank";

pub(crate) struct IndexedListing {
    pub listing: Value,
    pub cut: state::WatchCut,
    pub changes: Vec<(String, Value)>,
    pub saved_checks: state::SavedChecks,
}

pub(crate) fn local_indexed_listing(
    config: &Config,
    initial: bool,
    startup: &crate::watch::Startup,
    prefix: &mut crate::watch::Prefix,
) -> anyhow::Result<IndexedListing> {
    const MAX_PAGES: usize = 4096;
    let root = state::watch_source::state_root();
    // The first page cannot open until the worker has published a cut.
    // Request it once on this listing thread, before the admission wait.
    state::repair_listing_watch(&root);
    let walk = state::WatchWalk::start(&root, initial).inspect_err(|error| {
        if initial && state::listing_publication_pending(error) {
            startup.publish(startup.sample(&root), |body| prefix.preview(body));
        }
    })?;
    let launches = state::launches::Evidence::read();
    let terminal_listing = terminal().listing().map_err(|error| Error::new(1, error))?;
    let mut cursor = None;
    let mut result: Option<Value> = None;
    let mut sessions = Vec::new();
    let mut issues = Vec::new();
    let mut issues_truncated = false;
    let profile = std::env::var_os("ZERUS_WATCH_PROFILE").is_some();
    let profile_started = Instant::now();
    #[cfg(target_os = "linux")]
    let mut last_probe = profile_started;
    for _ in 0..MAX_PAGES {
        let page_started = Instant::now();
        #[cfg(target_os = "linux")]
        if !initial && page_started.duration_since(last_probe) >= Duration::from_millis(100) {
            if walk.retired(&root) {
                return Err(state::WatchCut::retry_listing());
            }
            last_probe = page_started;
        }
        let query = state::ListingQuery {
            paged: true,
            cursor: cursor.clone(),
            page_size: 512,
            counts: false,
            mobile: false,
            watch: Some(&walk),
        };
        let replies = state::ListingReplies::default();
        let mut page = state::retry_ordinary_listing(Some(&query), |until| {
            local_json_archives_attempt(config, false, Some(&query), until, &replies, Some(&terminal_listing))
        })?;
        let next = page["listing_page"]["next_cursor"].as_str().map(str::to_owned);
        if page["listing_page"]["coverage"] != "ready"
            || page["listing_page"]["complete"] != next.is_none()
        {
            anyhow::bail!("Session listing returned an incomplete replacement");
        }
        let mut rows = page["sessions"]
            .as_array_mut()
            .map(std::mem::take)
            .ok_or_else(|| anyhow::anyhow!("Invalid indexed session listing"))?;
        let page_rows = rows.len();
        let page_meta = page.as_object_mut().unwrap();
        issues_truncated |= page_meta.remove("session_issues_truncated") == Some(Value::Bool(true));
        if let Some(Value::Array(page_issues)) = page_meta.remove("session_issues") {
            let remaining = state::DISPLAY_ISSUE_LIMIT - issues.len();
            issues_truncated |= page_issues.len() > remaining;
            issues.extend(page_issues.into_iter().take(remaining));
        }
        // The walk already charged the full rows. Keep only the fields needed
        // for catalog assembly in memory while fetching subsequent pages.
        let wires = walk.take_wires();
        anyhow::ensure!(wires.len() == rows.len(), "Mismatched indexed page bodies");
        let saved = |row: &Value| {
            row.get(state::WATCH_SAVED_SOURCE).is_some()
                && row.get(WATCH_TERMINAL_RANK).is_none()
                && row.get(state::watch_source::UNCLAIMED_TERMINAL).is_none()
        };
        if initial && next.is_some() && prefix.check(startup, cursor.is_none(), &walk, &root) {
            if cursor.is_none() && startup.pending() {
                let sample = rows
                    .iter()
                    .zip(&wires)
                    .filter(|(row, _)| saved(row))
                    .filter_map(|(_, wire)| serde_json::from_str(wire.as_ref()?.get()).ok())
                    .take(zerus_watch_protocol::PREVIEW_ROWS)
                    .collect::<Vec<_>>();
                startup.publish(sample, |body| prefix.preview(body));
            }
            prefix.page(&rows, &wires, terminal_listing.sessions.len());
        }
        for (row, wire) in rows.iter_mut().zip(wires) {
            if saved(row) {
                prefix.save(row, wire.ok_or_else(|| anyhow::anyhow!("Missing indexed row body"))?)?;
            }
        }
        sessions.extend(rows);
        if initial && next.is_some() {
            prefix.advance(startup, &walk, &root, &sessions);
        }
        if result.is_none() {
            result = Some(page);
        }
        if profile {
            eprintln!(
                "watch-page rows={} page_ms={} total_ms={} next={}",
                page_rows,
                page_started.elapsed().as_millis(),
                profile_started.elapsed().as_millis(),
                next.is_some()
            );
        }
        match next {
            Some(next) => {
                #[cfg(test)]
                state::pause_watch_paging("continuation", None)?;
                cursor = Some(next);
            }
            None => {
                let mut result = result.expect("one indexed page is always present");
                result.as_object_mut().unwrap().remove("listing_page");
                let unclaimed = state::watch_source::UNCLAIMED_TERMINAL;
                let claimed: std::collections::BTreeSet<_> = sessions
                    .iter()
                    .filter(|row| row[unclaimed] != true)
                    .filter_map(|row| row[WATCH_TERMINAL_RANK].as_u64())
                    .collect();
                sessions.retain(|row| {
                    row[unclaimed] != true
                        || row[WATCH_TERMINAL_RANK].as_u64().is_none_or(|rank| !claimed.contains(&rank))
                });
                // Canonical watch visits the terminal roster, saved local
                // bindings, DeepSeek and OpenCode in that order. Page order
                // within each group stays stable.
                sessions.sort_by_key(|row| {
                    if let Some(rank) = row[WATCH_TERMINAL_RANK].as_u64() {
                        return (0, rank);
                    }
                    match row["backend"].as_str() {
                        Some("dsh") => (2, 0),
                        Some("opencode") => (3, 0),
                        _ => (1, 0),
                    }
                });
                for row in sessions.iter_mut().filter_map(Value::as_object_mut) {
                    row.remove(WATCH_TERMINAL_RANK);
                    row.remove(unclaimed);
                }
                if sessions.iter().any(|row| row["parent"].is_object()) {
                    state::parent_link::decorate(&mut sessions);
                }
                let saved_checks = walk.saved_checks.take();
                let (cut, changes) = walk.finish(&root)?;
                let ended = launches.ended(&sessions);
                if !ended.is_empty() {
                    result["ended_launches"] = json!(ended);
                }
                result["sessions"] = Value::Array(sessions);
                if !issues.is_empty() {
                    result["session_issues"] = Value::Array(issues);
                }
                if issues_truncated {
                    result["session_issues_truncated"] = Value::Bool(true);
                }
                return Ok(IndexedListing {
                    listing: result,
                    cut,
                    saved_checks,
                    changes: changes.into_iter().map(|r| (r.source, r.row)).collect(),
                });
            }
        }
    }
    anyhow::bail!("Indexed watch listing exceeds its 4096-page bound")
}

fn local_json_archives(config: &Config, archives: bool) -> Result<Value> {
    local_json_archives_with(config, archives, None)
}
fn local_json_archives_with(
    config: &Config,
    archives: bool,
    ordinary: Option<&state::ListingQuery<'_>>,
) -> Result<Value> {
    read_local_json_archives(config, archives, ordinary).map_err(|error| {
        match error.downcast::<Error>() {
            Ok(error) => error,
            Err(error) if ordinary.is_some() => Error::new(1, state::listing_public_error(&error)),
            Err(error) => Error::new(1, error.to_string()),
        }
    })
}

fn read_local_json_archives(
    config: &Config,
    archives: bool,
    ordinary: Option<&state::ListingQuery<'_>>,
) -> anyhow::Result<Value> {
    let replies = state::ListingReplies::default();
    state::retry_ordinary_listing(ordinary, |until| {
        local_json_archives_attempt(config, archives, ordinary, until, &replies, None)
    })
}
fn local_json_archives_attempt(
    config: &Config,
    archives: bool,
    ordinary: Option<&state::ListingQuery<'_>>,
    until: Instant,
    replies: &state::ListingReplies,
    watch_terminal: Option<&state::backend::Listing>,
) -> anyhow::Result<Value> {
    if !platform::local_sessions() {
        // A control console: no tmux, session state or local projects. Absent
        // `local_sessions` means true, so Unix listings stay as they were.
        let mut raw = json!({"host":config.host(),"ok":true,"hgs_version":env!("CARGO_PKG_VERSION"),"projects":{},"sessions":[],"peers":config.peers,"metrics":crate::metrics::snapshot(&config.state),"local_sessions":false});
        if let Some(presence) = crate::presence::listing(&config.state, crate::presence::now()) {
            raw["desktop_presence"] = presence;
        }
        raw["preferences"] = crate::swarm::preferences(config);
        private_stores(&mut raw);
        #[cfg(windows)]
        {
            raw["local_host"] = crate::host::admin::local_host(&config.state);
        }
        crate::external_workstreams::append_listing(config,&mut raw)?;
        return Ok(raw);
    }
    // Task 193: where a listing's time goes; over SLOW_MS it is one slow-calls
    // line (`hgs inspect` already has the same phases).
    let mut phases = crate::state::slow_calls::Phases::start();
    // Before the terminal lists: a launch's session that this listing does not
    // show existed before it began and has ended.
    // The mobile connector never consumes ended launches.
    let launches = (watch_terminal.is_none() && !ordinary.is_some_and(|q| q.mobile))
        .then(state::launches::Evidence::read);
    phases.mark("launches");
    // A listing that fails is an error: no sessions would show live ones as stopped.
    let local_terminal;
    let listing = if let Some(watch_terminal) = watch_terminal {
        watch_terminal
    } else {
        local_terminal = terminal().listing().map_err(|error| Error::new(1, error))?;
        &local_terminal
    };
    phases.mark("terminal");
    let mut sessions = state::listed_rows(listing);
    if watch_terminal.is_some() {
        for (rank, row) in sessions.iter_mut().enumerate() {
            row[WATCH_TERMINAL_RANK] = json!(rank);
        }
    }
    // Only the first internal Watch page supplies metadata. Every later
    // page still resolves terminal claims and verifies its own rows, but
    // rebuilding the project map, metrics and archive revision for each
    // continuation would multiply that work by the number of pages.
    if let Some(query) = ordinary.filter(|q| q.watch.is_some() && q.cursor.is_some()) {
        let ids = state::listed_ids(listing);
        let mut raw = json!({});
        raw["sessions"] = Value::Array(sessions);
        return state::merge_ordinary_listing(raw, &ids, archives, query, until, replies);
    }
    let mut projects = serde_json::Map::new();
    for project in config.projects()? {
        projects.insert(project.name, json!(project.dir));
    }
    phases.mark("projects");
    let mut raw = json!({"host":config.host(),"ok":true,"hgs_version":env!("CARGO_PKG_VERSION"),"projects":projects,"sessions":sessions,"peers":config.peers,"metrics":crate::metrics::snapshot(&config.state)});
    phases.mark("raw");
    // Phone alerts wait while the owner is active here; see src/presence.rs.
    if let Some(presence) = crate::presence::listing(&config.state, crate::presence::now()) {
        raw["desktop_presence"] = presence;
    }
    phases.mark("presence");
    raw["preferences"] = crate::swarm::preferences(config);
    private_stores(&mut raw);
    phases.mark("preferences");
    // Windows: the session host as found, never started (spec D2). Unix
    // listings stay as they were.
    #[cfg(windows)]
    {
        raw["local_host"] = crate::host::admin::local_host(&config.state);
    }
    phases.mark("local_host");
    // A session renamed before merge_listing reads the panes keeps its ID.
    let ids = state::listed_ids(listing);
    let mut merged = match ordinary {
        Some(query) => state::merge_ordinary_listing(raw, &ids, archives, query, until, replies),
        None => state::merge_canonical_listing(
            raw, &ids, archives, until, replies,
        ),
    }?;
    phases.mark("merge");
    merged["archive_paging"] = json!(true);
    merged["archive_revision"] = json!(state::archive_catalog::revision().map_err(|e|Error::new(1,e))?);
    if let Some(launches) = launches {
        let ended = launches.ended(merged["sessions"].as_array().map_or(&[], Vec::as_slice));
        if !ended.is_empty() {
            merged["ended_launches"] = json!(ended);
        }
    }
    phases.mark("ended");
    crate::external_workstreams::append_listing(config,&mut merged)?;
    phases.mark("external");
    phases.finish("ls", config.host());
    Ok(merged)
}
fn local_list(config: &Config) -> Result<()> {
    if !platform::local_sessions() {
        println!("  (control console: sessions run on remote machines)");
        return Ok(());
    }
    if cfg!(any(target_os = "linux", target_os = "macos")) {
        let value = local_json_archives_with(config, false, Some(&state::ListingQuery::default()))?;
        let native = terminal()
            .attached_counts()
            .map_err(|error| Error::new(1, error))?;
        let mut live = std::collections::BTreeSet::new();
        if let Some(native) = native {
            for (name, count) in native {
                println!("  {name:<40} {count} client(s)");
                live.insert(name);
            }
        } else {
            println!("  (no sessions)");
        }
        for row in value["sessions"]
            .as_array()
            .ok_or_else(|| Error::new(1, "Invalid session listing"))?
        {
            if !live.contains(state::display_name(row)) && row["state"] != "archived" {
                println!(
                    "  {:40} {} (hgs resume)",
                    state::display_name(row),
                    row["state"].as_str().unwrap_or("stopped")
                );
            }
        }
        return Ok(());
    }
    match terminal().attached_counts().map_err(|e| Error::new(1, e))? {
        Some(rows) => {
            for (name, count) in rows {
                println!("  {name:<40} {count} client(s)");
            }
        }
        None => println!("  (no sessions)"),
    }
    if config.state.is_dir() {
        state_command("list", &[])?;
    }
    Ok(())
}

const FLEET_PEER_BUDGET: Duration = Duration::from_millis(1800);

enum PeerListing {
    Finished(Result<Output>),
    TimedOut(u128),
}

fn fleet_list<T>(
    config: &Config,
    words: &[&str],
    local: impl FnOnce() -> Result<T>,
) -> Result<(T, Vec<PeerListing>)> {
    std::thread::scope(|scope| {
        let started = Instant::now();
        let deadline = started + FLEET_PEER_BUDGET;
        let workers: Vec<_> = config
            .peers
            .iter()
            .map(|peer| {
                std::thread::Builder::new().spawn_scoped(scope, move || {
                    let output = peer_listing_output(config, peer, words, Some(deadline));
                    let elapsed = started.elapsed();
                    if elapsed >= FLEET_PEER_BUDGET
                        && !matches!(&output, Err(error) if error.code == crate::remote_shell::FLEET_CLEANUP_UNVERIFIED)
                    {
                        PeerListing::TimedOut(elapsed.as_millis())
                    } else {
                        PeerListing::Finished(output)
                    }
                })
            })
            .collect();
        let local = local();
        let peers = workers
            .into_iter()
            .map(|worker| match worker {
                Ok(worker) => worker.join().unwrap_or_else(|_| {
                    PeerListing::Finished(Err(Error::new(1, "Peer listing worker failed")))
                }),
                Err(error) => PeerListing::Finished(Err(error.into())),
            })
            .collect();
        Ok((local?, peers))
    })
}

fn list(config: &Config, args: &[String], global_dry: bool) -> Result<i32> {
    if has(args, "--mobile-snapshot") {
        return Err(Error::new(2, "Mobile snapshots require a guarded local listing"));
    }
    let dry = global_dry || has(args, "--dry-run");
    if dry && !platform::local_sessions() {
        return Ok(0); // this machine's listing runs no command
    }
    if has(args, "--json") {
        if dry {
            println!("{}", terminal().describe(&DryRun::ListJson));
            return Ok(0);
        }
        let archives = !has(args, "--no-archives");
        let paged = has(args, "--paged");
        let cursor = args
            .iter()
            .position(|arg| arg == "--cursor")
            .map(|n| require(args, n + 1, "--cursor needs a token").map(str::to_owned))
            .transpose()?;
        let page_size = args
            .iter()
            .position(|arg| arg == "--page-size")
            .map(|n| {
                require(args, n + 1, "--page-size needs 1..128").and_then(|value| {
                    value
                        .parse::<usize>()
                        .map_err(|_| Error::new(1, "Invalid --page-size"))
                })
            })
            .transpose()?
            .unwrap_or(64);
        if !(1..=128).contains(&page_size)
            || (cursor.is_some() && !paged)
            || (paged && !has(args, "--local"))
        {
            return Err(Error::new(
                1,
                "Paged ls requires --json --local, --page-size 1..128 and an optional --cursor",
            ));
        }
        let query = state::ListingQuery {
            paged,
            cursor,
            page_size,
            counts: false,
            mobile: false,
            watch: None,
        };
        let local = || {
            if cfg!(any(target_os = "linux", target_os = "macos")) {
                local_json_archives_with(config, archives, Some(&query))
            } else if paged {
                Err(Error::new(
                    1,
                    "Indexed session listing is not qualified on this platform",
                ))
            } else {
                local_json_archives(config, archives)
            }
        };
        if has(args, "--local") {
            println!("{}", local()?);
        } else {
            let (local, peers) = fleet_list(config, peer_json_words(archives), local)?;
            let mut fleet = vec![local];
            fleet.extend(config.peers.iter().zip(peers).map(|(peer, result)| {
                match result {
                    PeerListing::Finished(output) => peer_json_value(peer, output),
                    PeerListing::TimedOut(elapsed) => {
                        let mut row = peer_listing_error(
                            peer,
                            "timed_out",
                            &format!("SSH listing timed out after {elapsed} ms"),
                        );
                        row["elapsed_ms"] = json!(elapsed);
                        row
                    }
                }
            }));
            println!("{}", json!(fleet));
        }
        return Ok(0);
    }
    if dry {
        println!("{}", terminal().describe(&DryRun::List));
        return Ok(0);
    }
    if args.first().is_some_and(|a| a == "--local") {
        local_list(config)?;
        return Ok(0);
    }
    println!("{}:", config.host());
    let ((), peers) = fleet_list(config, &["ls", "--local"], || local_list(config))?;
    for (peer, result) in config.peers.iter().zip(peers) {
        println!("{peer}:");
        match result {
            PeerListing::Finished(Ok(out)) if out.status.success() => {
                println!("{}", String::from_utf8_lossy(&out.stdout).trim_end_matches('\n'));
            }
            PeerListing::TimedOut(elapsed) => println!("  timed out ({elapsed} ms)"),
            PeerListing::Finished(Err(error))
                if error.code == crate::remote_shell::FLEET_CLEANUP_UNVERIFIED =>
            {
                println!("  {}", error.message);
            }
            PeerListing::Finished(_) => println!("  offline"),
        }
    }
    Ok(0)
}

fn attach_command(config: &Config, args: &[String], client: &str, mut dry: bool) -> Result<i32> {
    const HELP: &str = "usage: hgs a <session> [--existing [--run-id ID]]";
    let session = require(args, 0, HELP)?;
    if state::dsh::exists(session) {
        return crate::native_ui::open(config, "", session, None, dry || has(args, "--dry-run"));
    }
    let mut existing = false;
    let mut run_id = None;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--existing" => existing = true,
            "--dry-run" => dry = true,
            "--run-id" if run_id.is_none() => {
                run_id = Some(require(args, i + 1, "--run-id needs an identity")?);
                i += 1;
            }
            _ => return Err(Error::new(1, HELP)),
        }
        i += 1;
    }
    if run_id.is_some() && !existing {
        return Err(Error::new(1, "--run-id requires --existing"));
    }
    // OpenCode has no terminal record: its adapter checks its own binding,
    // which carries the selected ID, and any supplied run.
    if state::opencode::exists(session) {
        return state::opencode::attach(session, run_id, dry).map_err(|error| Error::new(1, error));
    }
    if !existing {
        return attach(config, session, client, dry);
    }
    if dry {
        println!(
            "{}",
            terminal().describe(&DryRun::AttachExisting {
                session: &state::terminal_of(session).map_err(|e| Error::new(1, e))?,
                run_id,
            })
        );
        return Ok(0);
    }
    nested_guard(false, None)?;
    // A selected session binds to its verified run before any client or attach
    // effect, and a supplied --run-id must be that same run (#1355 review).
    if let Some((id, run)) = bound_terminal(session)? {
        if run_id.is_some_and(|expected| expected != run) {
            return Err(Error::new(1, crate::state::backend::RUN_CHANGED));
        }
        return attach_target(config, session, client, Target::Session(&id), Some(&run));
    }
    // Resolve exact name to an immutable tmux session ID before checking the run.
    // If it disappears later, attach fails instead of creating or selecting a new one.
    const ENDED: &str = "session is no longer running; resume it explicitly";
    // The session's own terminal (P3b), never another under its label.
    let own = state::terminal_of(session).map_err(|e| Error::new(1, e))?;
    let target = terminal()
        .probe(
            Target::Name(&own),
            &[PaneField::SessionId, PaneField::RunMarker],
        )
        .ok_or_else(|| Error::new(1, ENDED))?;
    let fields = target.fields();
    // A running tmux server expands an unknown target to empty fields instead of failing.
    if fields.first().is_some_and(|id| id.is_empty()) {
        return Err(Error::new(1, ENDED));
    }
    if fields.len() != 2
        || !fields[0]
            .strip_prefix('$')
            .is_some_and(|id| !id.is_empty() && id.chars().all(|ch| ch.is_ascii_digit()))
    {
        return Err(Error::new(1, state::backend::INVALID_SESSION_ID.text()));
    }
    if run_id.is_some_and(|expected| fields[1] != expected) {
        return Err(Error::new(1, crate::state::backend::RUN_CHANGED));
    }
    attach_target(config, session, client, Target::Session(fields[0]), run_id)
}

fn attach(config: &Config, session: &str, client: &str, dry: bool) -> Result<i32> {
    if dry {
        println!(
            "{}",
            terminal().describe(&DryRun::Attach {
                session: &state::terminal_of(session).map_err(|e| Error::new(1, e))?,
                client,
            })
        );
        return Ok(0);
    }
    nested_guard(false, None)?;
    terminal().attachable()?;
    // The session's own terminal (P3b); a resume may name a new one, so it
    // is read again after it.
    let own = |session: &str| state::terminal_of(session).map_err(|e| Error::new(1, e));
    if !session_exists(&own(session)?) && config.state.is_dir() {
        env::set_var("HGS_CLIENT", client);
        let rc = state_command("resume", &[session.into()])?;
        if rc != 0 {
            return Ok(rc);
        }
    }
    match bound_terminal(session)? {
        Some((id, run)) => attach_target(config, session, client, Target::Session(&id), Some(&run)),
        None => attach_target(config, session, client, Target::Name(&own(session)?), None),
    }
}

fn attach_target(
    config: &Config,
    session: &str,
    client: &str,
    target: Target,
    run_id: Option<&str>,
) -> Result<i32> {
    terminal().set_client(target, client);
    let _tab = TabGuard::begin(config, session, &platform::tab_color(config, "local"));
    let exit = terminal().attach(target, run_id)?;
    report_startup_failure(session);
    Ok(exit.code)
}

fn report_startup_failure(session: &str) -> bool {
    if let Ok(Some(message)) = state::startup_failure(session) {
        eprintln!("hgs: {message}");
        true
    } else {
        false
    }
}

fn attach_requested(
    config: &Config,
    session: &str,
    client: &str,
    agent: &str,
    id: &str,
) -> Result<i32> {
    // Capture the tmux identity before rechecking the conversation. If the name
    // is reused afterwards, attach must fail instead of selecting its new owner.
    let own = state::terminal_of(session).map_err(|e| Error::new(1, e))?;
    let target = terminal()
        .probe(Target::Name(&own), &[PaneField::SessionId])
        .filter(|info| {
            info.value().strip_prefix('$').is_some_and(|value| {
                !value.is_empty() && value.chars().all(|ch| ch.is_ascii_digit())
            })
        })
        .ok_or_else(|| {
            Error::new(
                1,
                "requested session ended before attach; repeat the command",
            )
        })?;
    state::check_requested_session(session, agent, id).map_err(|error| Error::new(1, error))?;
    attach_target(
        config,
        session,
        client,
        Target::Session(target.value()),
        None,
    )
}
fn kill(config: &Config, args: &[String], mut dry: bool) -> Result<i32> {
    let session = require(args, 0, "usage: hgs kill <session> [--archive <id>]")?;
    let mut archive = None;
    let mut index = 1;
    while index < args.len() {
        match args[index].as_str() {
            "--dry-run" => dry = true,
            "--archive" if archive.is_none() => {
                archive = Some(require(args, index + 1, "--archive needs an archive ID")?);
                index += 1;
            }
            option => return Err(Error::new(1, format!("unknown kill option: {option}"))),
        }
        index += 1;
    }
    // Resolve archive-only operations before touching tmux. The same name can
    // belong to a live session and several independent archived conversations.
    if let Some(id) = archive {
        let mut args = vec![session.into(), "--archive".into(), id.into()];
        if dry {
            args.push("--dry-run".into());
        }
        return state_command("forget", &args);
    }
    if dry {
        let own = state::terminal_of(session).map_err(|e| Error::new(1, e))?;
        println!("{}", terminal().describe(&DryRun::Kill { session: &own }));
        return Ok(0);
    }
    // The session's own terminal (P3b), never another under its label.
    let own = state::terminal_of(session).map_err(|e| Error::new(1, e))?;
    if session_exists(&own) {
        let rc = match bound_terminal(session)? {
            Some((id, _)) => {
                terminal()
                    .kill_session(Target::Session(&id))
                    .map_err(|error| Error::new(1, error))?;
                0
            }
            None => terminal().kill(&own)?,
        };
        if rc != 0 {
            return Ok(rc);
        }
    } else if !binding_exists(config, session)? {
        return Err(Error::new(1, format!("no such session: {session}")));
    }
    if config.state.is_dir() {
        state_command("forget", &[session.into()])
    } else {
        Ok(0)
    }
}

fn rename(config: &Config, args: &[String], mut dry: bool) -> Result<i32> {
    const USAGE: &str = "usage: hgs rename <session> <new-full-name> [--archive ID] [--dry-run]";
    let old = require(args, 0, USAGE)?;
    let new = require(args, 1, USAGE)?;
    let mut archive = None;
    let mut index = 2;
    while index < args.len() {
        match args[index].as_str() {
            "--dry-run" => dry = true,
            "--archive" if archive.is_none() => {
                archive = Some(require(args, index + 1, "--archive needs an archive ID")?);
                index += 1;
            }
            option => return Err(Error::new(1, format!("unknown rename option: {option}"))),
        }
        index += 1;
    }
    let mut state_args = vec![old.to_owned(), new.to_owned()];
    if let Some(id) = archive {
        state_args.extend(["--archive".into(), id.into()]);
    }
    if dry {
        state_args.push("--dry-run".into());
    }
    let result = state_command("rename", &state_args)?;
    if result == 0 && !dry && archive.is_none() && config.tab {
        let rename_title = if state::session_id::selected()
            .is_some_and(|selection| selection.name == new && selection.id_layout)
        {
            state::terminal_of(new)
                .map_err(|error| Error::new(1, error))
                .and_then(|target| terminal().refresh_titles(&target))
        } else {
            terminal().refresh_titles(new)
        };
        if let Err(error) = rename_title {
            eprintln!("hgs: session renamed; could not update a terminal title: {error}");
        }
    }
    Ok(result)
}
struct ForkOptions<'a> {
    name: &'a str,
    tag: Option<&'a str>,
    archive: Option<&'a str>,
    expected_run: Option<&'a str>,
    expected_conversation: Option<&'a str>,
    dry: bool,
    detached: bool,
}
impl<'a> ForkOptions<'a> {
    fn parse(args: &'a [String], mut dry: bool) -> Result<Self> {
        let name = require(
            args,
            0,
            "usage: hgs fork <session> [-n name] [-d] [--archive ID]",
        )?;
        let (mut tag, mut archive, mut expected_run, mut expected_conversation) =
            (None, None, None, None);
        let mut detached = false;
        let mut index = 1;
        while index < args.len() {
            match args[index].as_str() {
                "--dry-run" => dry = true,
                "-d" => detached = true,
                "--parent-link" => {
                    let link = require(args, index + 1, "--parent-link needs a link")?;
                    state::parent_link::accept_forwarded(link).map_err(|e| Error::new(1, e))?;
                    index += 1;
                }
                "-n" | "--archive" | "--expected-run-id" | "--expected-conversation-id" => {
                    let value = require(args, index + 1, "missing fork option value")?;
                    let slot = match args[index].as_str() {
                        "-n" => &mut tag,
                        "--archive" => &mut archive,
                        "--expected-run-id" => &mut expected_run,
                        _ => &mut expected_conversation,
                    };
                    if slot.is_some() {
                        return Err(Error::new(1, "duplicate fork option"));
                    }
                    *slot = Some(value);
                    index += 1;
                }
                option => return Err(Error::new(1, format!("unknown fork option: {option}"))),
            }
            index += 1;
        }
        Ok(Self { name, tag, archive, expected_run, expected_conversation, dry, detached })
    }
}

fn fork_session(config: &Config, args: &[String], client: &str, dry: bool) -> Result<i32> {
    let ForkOptions { name, tag, archive, expected_run, expected_conversation, dry, detached } =
        ForkOptions::parse(args, dry)?;
    if !detached && !dry && terminal().inside() {
        return Err(Error::new(
            2,
            nested_refusal(cfg!(unix), None, Some("fork -d")),
        ));
    }
    env::set_var("HGS_CLIENT", client);
    let target = state::fork_session(name, tag, archive, expected_run, expected_conversation, dry)
        .map_err(|error| Error::new(1, error))?;
    if detached || dry {
        Ok(0)
    } else if state::dsh::exists(&target) {
        crate::native_ui::open(config, "", &target, None, false)
    } else {
        attach(config, &target, client, false)
    }
}

fn pause_resume(
    config: &Config,
    command: &str,
    args: &[String],
    client: &str,
    mut dry: bool,
) -> Result<i32> {
    let session = require(
        args,
        0,
        &format!("usage: hgs {command} <session>|--all [-d] [--archive <id> | --fresh]"),
    )?;
    let mut detached = session == "--all";
    if session.starts_with('-') && session != "--all" {
        return Err(Error::new(
            1,
            format!("unknown {command} option: {session}"),
        ));
    }
    let mut archive = None;
    let mut fresh = false;
    let mut expected_run = None;
    let mut index = 1;
    while index < args.len() {
        match args[index].as_str() {
            "--dry-run" => dry = true,
            "-d" if command == "resume" => detached = true,
            "-d" => return Err(Error::new(1, "-d is only valid with resume")),
            "--archive" if command == "resume" && session != "--all" && archive.is_none() => {
                archive = Some(require(args, index + 1, "--archive needs an archive ID")?);
                index += 1;
            }
            "--fresh" if command == "resume" && session != "--all" => fresh = true,
            "--expected-run-id" if command == "resume" && expected_run.is_none() => {
                expected_run = Some(require(args, index + 1, "--expected-run-id needs a run ID")?);
                index += 1;
            }
            option => return Err(Error::new(1, format!("unknown {command} option: {option}"))),
        }
        index += 1;
    }
    if fresh && archive.is_some() {
        return Err(Error::new(1, "--fresh cannot restore an archive"));
    }
    if expected_run.is_some() && !fresh {
        return Err(Error::new(1, "--expected-run-id is only valid with --fresh"));
    }
    if command == "resume" && !detached && !dry && terminal().inside() {
        return Err(Error::new(
            2,
            nested_refusal(cfg!(unix), None, Some("resume -d")),
        ));
    }
    let mut state_args = vec![session.into()];
    if let Some(id) = archive {
        state_args.extend(["--archive".into(), id.into()]);
    }
    if let Some(run) = expected_run {
        state_args.extend(["--expected-run-id".into(), run.into()]);
    }
    if dry {
        state_args.push("--dry-run".into());
    }
    env::set_var("HGS_CLIENT", client);
    let rc = state_command(if fresh { "fresh" } else { command }, &state_args)?;
    if rc != 0 || dry || command != "resume" || detached || state::dsh::exists(session) || state::opencode::exists(session) {
        return Ok(rc);
    }
    attach(config, session, client, false)
}

#[cfg(unix)]
fn notify(config: &Config, args: &[String], dry: bool) -> Result<i32> {
    use std::{
        io::Write,
        time::{SystemTime, UNIX_EPOCH},
    };
    let bell = args.first().is_some_and(|s| s == "--bell");
    let args = if bell { &args[1..] } else { args };
    let session = require(args, 0, "usage: hgs notify [--bell] <session> [text...]")?;
    let mut text = args[1..].join(" ");
    if text.is_empty() {
        text = if bell {
            "rang the bell"
        } else {
            "waiting for you"
        }
        .into();
    }
    let path = env::var("HGS_EVENTS")
        .ok()
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            if platform::is_macos() {
                PathBuf::from(format!(
                    "{}/Library/Application Support/hgs/events",
                    config.home
                ))
            } else {
                PathBuf::from(
                    env::var("XDG_RUNTIME_DIR")
                        .unwrap_or_else(|_| format!("/tmp/hgs-{}", unsafe { libc::getuid() })),
                )
                .join("hgs/events")
            }
        });
    if dry {
        println!("notify {} {session}", path.display());
        return Ok(0);
    }
    // Never create or spool events when the tray is absent.
    if !path.is_file() {
        return Ok(0);
    }
    let mut file = match fs::OpenOptions::new().append(true).open(&path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e.into()),
    };
    let line = format!(
        "{}\n",
        json!({"session":session,"host":config.host(),"text":text,"bell":bell,"ts":SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()})
    );
    // O_APPEND plus a single write preserves records across simultaneous short notifications.
    file.write_all(line.as_bytes())?;
    Ok(0)
}
fn project(config: &Config, args: &[String], dry: bool) -> Result<i32> {
    let subcommand = args.first().map(String::as_str).unwrap_or("ls");
    let args = if args.is_empty() { args } else { &args[1..] };
    match subcommand {
        // Task 126: project memory, by the project's stable identity.
        "config" => return crate::state::project_memory::dispatch(args).map_err(|e| Error::new(1, e)),
        // WhiteWh fork (docs/fork-project-panel.md): a project's setup and routing.
        "setup" => return crate::project_tool::setup::command(config, false, args),
        "route" => return crate::project_tool::setup::command(config, true, args),
        // Session Workflow (docs/superpowers/plans/2026-11-28-session-workflow.md).
        "workflow" => return crate::state::workflow::dispatch(args).map_err(|e| Error::new(1, e)),
        "ls" => {
            let projects = config.projects()?;
            if has(args, "--json") {
                println!("{}", json!(projects.iter().map(|p| json!({"name":p.name,"dir":p.dir,"src":p.src,"exists":Path::new(&p.dir).is_dir()})).collect::<Vec<_>>()));
            } else {
                for p in projects {
                    println!(
                        "{} {:<24} {:<8} {}",
                        if Path::new(&p.dir).is_dir() { " " } else { "!" },
                        p.name,
                        p.src,
                        p.dir
                    );
                }
            }
        }
        "add" | "set" => {
            let usage = format!("usage: hgs project {subcommand} <name> <dir>");
            let name = require(args, 0, &usage)?;
            let directory = require(args, 1, &usage)?;
            config::check_name(name)?;
            let expanded = config.expand_home(directory);
            config::check_directory(&expanded)?;
            let path = absolute_directory(&expanded)
                .map_err(|_| Error::new(1, format!("no such directory: {directory}")))?;
            let directory = path.to_string_lossy();
            config::check_directory(&directory)?;
            if subcommand == "add" {
                if let Some(p) = config.projects()?.into_iter().find(|p| p.name == name) {
                    return Err(Error::new(1, format!("project '{name}' already exists ({}); use 'hgs project set' to override it", p.src)));
                }
            }
            if dry {
                println!(
                    "project {subcommand} {name}={directory} -> {}/projects.local",
                    config.dir.display()
                );
            } else {
                config.write_project(name, Some(&directory), subcommand == "add")?;
            }
        }
        "rm" => {
            let name = require(args, 0, "usage: hgs project rm <name>")?;
            match config
                .projects()?
                .into_iter()
                .find(|p| p.name == name)
                .map(|p| p.src)
            {
                Some(source) if source == "local" => {}
                Some(_) => return Err(Error::new(1, format!("unknown project '{name}'"))),
                None => return Err(Error::new(1, format!("unknown project '{name}'"))),
            }
            if dry {
                println!(
                    "project rm {name} <- {}/projects.local",
                    config.dir.display()
                );
            } else {
                config.write_project(name, None, false)?;
            }
        }
        _ => {
            return Err(Error::new(
                1,
                "usage: hgs project ls [--json] | add <name> <dir> | set <name> <dir> | rm <name> | config get|set|move --json",
            ))
        }
    }
    Ok(0)
}
fn logical_cwd() -> std::io::Result<PathBuf> {
    let actual = env::current_dir()?;
    Ok(env::var("PWD")
        .ok()
        .filter(|p| {
            Path::new(p).is_absolute() && platform::canonical(p).ok().as_ref() == Some(&actual)
        })
        .map(PathBuf::from)
        .unwrap_or(actual))
}
fn absolute_directory(path: &str) -> std::io::Result<PathBuf> {
    // Match `cd -L; pwd`: a project symlink's visible name remains the session name.
    // Canonicalizing here would rename ~/projects/site to its target's basename.
    let path = Path::new(path);
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        logical_cwd()?.join(path)
    };
    let mut directory = PathBuf::new();
    for component in absolute.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                directory.pop();
            }
            component => directory.push(component.as_os_str()),
        }
    }
    if !directory.is_dir() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotADirectory,
            "not a directory",
        ));
    }
    Ok(directory)
}

#[derive(Default)]
struct LaunchOptions {
    account: Option<String>,
    permissions: Option<String>,
    local_model: Option<String>,
    model_server: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    launch_id: Option<String>,
    team_project: Option<(String, uuid::Uuid, uuid::Uuid)>,
    project: String,
    tag: String,
    fresh: bool,
    new_only: bool,
    require_creation: bool,
    resume: bool,
    resume_id: Option<String>,
    remote_control: bool,
    dry: bool,
    detached: bool,
    bare: bool,
    extra: Vec<String>,
}
fn conversation_id(value: &str) -> Option<String> {
    let (prefix, value) = match value.strip_prefix("session_") {
        Some(value) => ("session_", value),
        None => ("", value),
    };
    uuid::Uuid::parse_str(value)
        .ok()
        .map(|id| format!("{prefix}{id}"))
}
impl LaunchOptions {
    fn parse(args: &[String], dry: bool) -> Result<Self> {
        let mut options = Self {
            dry,
            ..Self::default()
        };
        let mut i = 0;
        while let Some(arg) = args.get(i) {
            match arg.as_str() {
                "-n" => {
                    options.tag = require(args, i + 1, "-n needs a tag")?.into();
                    i += 1;
                }
                "--model" => { options.model=Some(require(args,i+1,"--model needs provider/model")?.into()); i+=1; }
                "--model-server" => { options.model_server=Some(require(args,i+1,"--model-server needs a server name")?.into()); i+=1; }
                "--effort" => { options.effort=Some(require(args,i+1,"--effort needs a model variant")?.into()); i+=1; }
                "--account" => {
                    options.account =
                        Some(require(args, i + 1, "--account needs a profile ID")?.into());
                    i += 1;
                }
                "--permissions" => {
                    options.permissions =
                        Some(require(args, i + 1, "--permissions needs provider, bypass or native:<json>")?.into());
                    i += 1;
                }
                "--local-model" => {
                    options.local_model =
                        Some(require(args, i + 1, "--local-model needs a model name")?.into());
                    i += 1;
                }
                "--parent-link" => {
                    let link = require(args, i + 1, "--parent-link needs a link")?;
                    state::parent_link::accept_forwarded(link).map_err(|e| Error::new(1, e))?;
                    i += 1;
                }
                "--parent" => {
                    state::parent_link::accept_claimed(require(args, i + 1, "--parent needs a JSON identity")?).map_err(|e| Error::new(1, e))?;
                    i += 1;
                }
                "--launch-id" => {
                    let id =
                        uuid::Uuid::parse_str(require(args, i + 1, "--launch-id needs a UUID")?)
                            .map_err(|_| Error::new(1, "--launch-id needs a UUID"))?;
                    if id.is_nil() || options.launch_id.replace(id.to_string()).is_some() {
                        return Err(Error::new(1, "provide one non-empty launch UUID"));
                    }
                    i += 1;
                }
                "--team-project-tools" => {
                    let value = require(args, i + 1, "--team-project-tools needs a project and executor")?;
                    let (project, executor, agent): (String, uuid::Uuid, uuid::Uuid) = serde_json::from_str(value)
                        .map_err(|_| Error::new(1, "Invalid Team Project Tools binding"))?;
                    if executor.is_nil() || agent.is_nil() || !crate::project_tool::valid_project_id(&project)
                        || options.team_project.replace((project, executor, agent)).is_some()
                    {
                        return Err(Error::new(1, "Invalid Team Project Tools binding"));
                    }
                    i += 1;
                }
                "-d" => options.detached = true,
                "-c" | "--resume" | "--continue" => {
                    options.resume = true;
                    if let Some(id) = args.get(i + 1).and_then(|value| conversation_id(value)) {
                        if options.resume_id.replace(id).is_some() {
                            return Err(Error::new(1, "only one conversation ID can be requested"));
                        }
                        i += 1;
                    }
                }
                option if option.starts_with("--resume=") || option.starts_with("--continue=") => {
                    let value = option.split_once('=').unwrap().1;
                    let id = conversation_id(value)
                        .ok_or_else(|| Error::new(1, "--resume=ID needs a conversation UUID"))?;
                    if options.resume_id.replace(id).is_some() {
                        return Err(Error::new(1, "only one conversation ID can be requested"));
                    }
                    options.resume = true;
                }
                "--fresh" => options.fresh = true,
                "--new" => options.new_only = true,
                "--require-session-creation-v1" => options.require_creation = true,
                "--bare" => options.bare = true,
                "--rc" => options.remote_control = true,
                "--dry-run" => options.dry = true,
                "--" => {
                    options.extra = args[i + 1..].to_vec();
                    break;
                }
                option if option.starts_with('-') => {
                    return Err(Error::new(
                        1,
                        format!("unknown option {option} (agent flags go after --)"),
                    ))
                }
                name if options.project.is_empty() => options.project = name.into(),
                name => {
                    return Err(Error::new(
                        1,
                        format!("unexpected argument {name} (agent flags go after --)"),
                    ))
                }
            }
            i += 1;
        }
        // Inside a session pane only a detached launch runs: it starts its
        // session beside that one, as `fork -d` and `resume -d` do, and never
        // attaches or switches this terminal.
        if !options.detached {
            nested_guard(options.dry, Some(DETACHED_LAUNCH))?;
        }
        if options.launch_id.is_some() && !options.new_only {
            return Err(Error::new(1, "--launch-id requires --new"));
        }
        if options.team_project.is_some() && (options.launch_id.is_none() || !options.detached
            || !options.new_only || options.resume || options.bare)
        {
            return Err(Error::new(1, "Team Project Tools requires a new detached Team launch"));
        }
        if options.resume_id.is_some() && options.fresh {
            return Err(Error::new(
                1,
                "an exact conversation ID cannot be combined with --fresh",
            ));
        }
        if options.new_only {
            // WhiteWh fork: a new session may continue one exact conversation.
            if (options.resume && options.resume_id.is_none()) || options.fresh {
                return Err(Error::new(
                    1,
                    "--new cannot be combined with --resume or --fresh",
                ));
            }
            if options.tag.is_empty() {
                options.tag = format!("work-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
            }
            // Same tags as rename and fork; the GUI validates with SessionTag::problem.
            if options.tag.trim() != options.tag
                || options.tag.contains(['/', ':', '.'])
                || options.tag.chars().any(char::is_control)
            {
                return Err(Error::new(
                    1,
                    "new session name cannot contain '/', ':', '.', control characters or surrounding whitespace",
                ));
            }
            if let Some(problem) = zerus_client_core::actions::tag_problem(&options.tag) {
                return Err(Error::new(1, problem));
            }
        }
        Ok(options)
    }
}
/// Whether Claude has saved a conversation for `directory`. Claude names its
/// history folder after its own working directory as the system reports it
/// (process.cwd(): symlinks resolved, so /var/... is /private/var/... on
/// macOS), not after the configured path, so a project configured through a
/// symlink is looked up under its physical path as well (zerus-ngeih).
fn claude_history_exists(history_root: &Path, directory: &str) -> bool {
    let has = |directory: &str| {
        fs::read_dir(history_root.join(claude_history_folder(directory)))
            .ok()
            .is_some_and(|entries| {
                entries
                    .filter_map(|e| e.ok())
                    .any(|entry| entry.path().extension().is_some_and(|ext| ext == "jsonl"))
            })
    };
    has(directory)
        || fs::canonicalize(directory)
            .ok()
            .map(|path| path.to_string_lossy().into_owned())
            .is_some_and(|physical| physical != directory && has(&physical))
}

/// Claude Code 2.1.322's VL/Pe/sre rule: escape UTF-16 units, and above 200
/// units append the base-36 absolute signed wrapping hash of the original path.
pub(crate) fn claude_history_folder(directory: &str) -> String {
    let mut escaped = String::with_capacity(208);
    let mut length = 0;
    let mut hash = 0_i32;
    for unit in directory.encode_utf16() {
        if length < 200 {
            escaped.push(char::from_u32(u32::from(unit)).filter(char::is_ascii_alphanumeric).unwrap_or('-'));
        }
        length += 1;
        hash = hash.wrapping_mul(31).wrapping_add(i32::from(unit));
    }
    if length > 200 {
        let mut value = hash.unsigned_abs();
        let mut digits = [b'0'; 7];
        let mut at = digits.len();
        loop {
            at -= 1;
            digits[at] = b"0123456789abcdefghijklmnopqrstuvwxyz"[(value % 36) as usize];
            value /= 36;
            if value == 0 { break; }
        }
        escaped.push('-');
        escaped.extend(digits[at..].iter().copied().map(char::from));
    }
    escaped
}

fn resolve_project(
    config: &Config,
    command: &str,
    options: &LaunchOptions,
) -> Result<(String, String)> {
    let project = &options.project;
    if project.is_empty() {
        let directory = logical_cwd()?.to_string_lossy().into_owned();
        return Ok((directory.clone(), folder_name(&directory)));
    }
    // A Windows folder may also be `C:\work`, `work\site` or `C:work`.
    let windows_path = cfg!(windows) && (project.contains('\\') || project.get(1..2) == Some(":"));
    if project.contains('/')
        || project.starts_with('~')
        || matches!(project.as_str(), "." | "..")
        || windows_path
    {
        let directory = absolute_directory(&config.expand_home(project))
            .map_err(|_| Error::new(1, format!("no such directory: {project}")))?
            .to_string_lossy()
            .into_owned();
        return Ok((directory.clone(), folder_name(&directory)));
    }
    let projects = config.projects()?;
    if let Some(found) = projects.iter().find(|p| p.name == *project) {
        let directory = config.expand_home(&found.dir);
        if !Path::new(&directory).is_dir() {
            return Err(Error::new(
                1,
                format!("project '{project}' points to missing dir {directory}"),
            ));
        }
        return Ok((directory, project.clone()));
    }
    let session = format!(
        "{}/{}{}",
        basename(command),
        sanitize(project),
        if options.tag.is_empty() {
            String::new()
        } else {
            format!("/{}", options.tag)
        }
    );
    if session_exists(&session) {
        return Ok((String::new(), project.clone()));
    }
    Err(Error::new(
        1,
        format!(
            "unknown project '{project}' and no session {}/{}; known: {}",
            basename(command),
            sanitize(project),
            projects
                .iter()
                .map(|p| p.name.as_str())
                .collect::<Vec<_>>()
                .join(" ")
        ),
    ))
}
fn record_native_launch(launch: Option<&str>, name: &str) {
    let Some(id) = launch else { return };
    let _ = match state::session_id_of(name) {
        Some(session) => state::launches::started_with_session(id, name, &session),
        None => state::launches::started(id, name),
    };
}
fn launch(
    config: &Config,
    command: &str,
    args: &[String],
    client: &str,
    global_dry: bool,
    gateway_recipe: Option<Vec<String>>,
) -> Result<i32> {
    let switch_project = crate::swarm::SwitchProject::take_env();
    let experimental = gateway_recipe.is_some();
    let mut options = LaunchOptions::parse(args, global_dry)?;
    if retired_agy_program(command) && !crate::agy_preview::enabled(&config.state) {
        return Err(Error::new(
            1,
            format!(
                "{}: {}",
                crate::agy_preview::INACTIVE_CODE,
                crate::agy_preview::INACTIVE_MESSAGE
            ),
        ));
    }
    let (directory, project) = resolve_project(config, command, &options)?;
    let command_name = basename(command);
    let provider_enabled = crate::accounts::enabled(&command_name, &config.state);
    if !provider_enabled && (options.new_only || options.fresh || options.account.is_some())
    {
        return Err(Error::new(1, "Enable this provider's preview on the owning computer first."));
    }
    if options.require_creation
        && (!options.new_only || !matches!(command_name.as_str(), "claude" | "codex" | "kimi" | "qwen" | "hermes" | "cursor" | "agy"))
    {
        return Err(Error::new(1, state::launch_identity::WRITER_CLOSED));
    }
    if let Some((logical_project, executor, agent_machine)) = &options.team_project {
        if !cfg!(windows) || !crate::project_tool::supports_native(&command_name)
            || env::var("HGS_TRACKING").as_deref() == Ok("0")
        {
            return Err(Error::new(2, "This agent cannot start with Team Project Tools"));
        }
        crate::project_tool::check_team_receiver(config, *agent_machine)?;
        crate::project_tool::check_team_peer(config, logical_project, *executor)?;
        let folder = platform::canonical(&directory)?;
        if folder.ancestors().any(|ancestor| {
            ancestor.join(".git").symlink_metadata().is_ok()
        }) {
            return Err(Error::new(2, "Choose an agent launch folder outside a Git checkout"));
        }
    }
    // This launch's own mode becomes the agent's native flag, which the
    // account default then leaves alone.
    if let Some(mode) = options.permissions.as_deref() {
        // Syntax and static shortcuts only. Fresh native options are checked
        // once when the launch actually builds its flags.
        crate::accounts::validate_permission_mode(&command_name, mode)?;
        if crate::accounts::explicit_permissions(&command_name, &options.extra) {
            return Err(Error::new(1, "choose --permissions or the agent's own permission flags, not both"));
        }
    }
    if state::parent_link::claimed_launch() && !matches!(command_name.as_str(), "claude" | "codex" | "kimi" | "qwen" | "hermes" | "cursor" | "agy" | "dsh" | "opencode") {
        return Err(Error::new(1, "--parent is available for Claude, Codex, Kimi, Qwen Code, Hermes, Antigravity, DeepSeek and OpenCode launches"));
    }
    if command_name=="opencode" {
        if options.account.as_deref().is_some_and(|id|id!="native-opencode") {return Err(Error::new(1,"Choose native-opencode; separate OpenCode profiles are not supported"));}
        if options.resume || !options.extra.is_empty() || options.fresh || options.remote_control {return Err(Error::new(1,"Use saved HGS session names to resume OpenCode; select a model with --model provider/model"));}
        if options.effort.is_some() && options.model.is_none() {return Err(Error::new(1,"--effort needs --model"));}
        // Owner, 2026-12-04: OpenCode takes the model servers as providers of
        // the service Zerus starts (U60 #658 N1 refused it while that needed a
        // global provider entry); --model-server names the server's model.
        let server_model = match options.model_server.as_deref() {
            Some(server) => {
                let model = options.model.as_deref().ok_or_else(|| Error::new(1, "--model-server needs --model MODEL"))?;
                Some(crate::state::model_servers::opencode_model(config, server, model)?)
            }
            None => None,
        };
        let model = server_model.as_deref().or(options.model.as_deref());
        // A model server's model that is not running starts first.
        if !options.dry {
            if let Some(note) = model.and_then(|model| crate::state::model_servers::opencode_up(config, model)) {
                eprintln!("hgs: {note}");
            }
        }
        let project=if project=="/" {"root".into()}else{sanitize(&project)};
        let tag=if options.tag.is_empty(){"main"}else{&options.tag};let name=format!("opencode/{project}/{tag}");
        state::opencode::launch(&name,&directory,options.launch_id.as_deref(),model,options.effort.as_deref(),options.dry,options.new_only).map_err(|e|Error::new(1,e))?;
        if !options.dry { record_native_launch(options.launch_id.as_deref(), &name); }
        if !options.dry {println!("OpenCode session ready: {name}\nOpen this session in Zerus.");}return Ok(0);
    }
    if options.model_server.is_some() {
        if options.model.is_none() { return Err(Error::new(1, "--model-server needs --model MODEL")); }
        if options.local_model.is_some() { return Err(Error::new(1, "Choose --model-server or --local-model, not both")); }
        if options.resume || options.resume_id.is_some() || options.fresh {
            return Err(Error::new(1, "--model-server starts a new session; resume keeps the conversation's original provider"));
        }
    } else if command_name != "dsh" && (options.model.is_some() || options.effort.is_some()) {return Err(Error::new(1,"--model and --effort are OpenCode launch options; other agent flags go after --"));}
    if command_name == "dsh" {
        if options
            .account
            .as_deref()
            .is_some_and(|id| id != "native-dsh")
        {
            return Err(Error::new(
                1,
                "Choose the native DeepSeek account; manage its login in the native UI",
            ));
        }
        if options.resume_id.is_some() || !options.extra.is_empty() || options.fresh {
            return Err(Error::new(
                1,
                "Use HGS session names to resume DeepSeek; native CLI flags belong in dsh itself",
            ));
        }
        let project = if project == "/" {
            "root".into()
        } else {
            sanitize(&project)
        };
        if options.effort.is_some() && options.model.is_none() {
            return Err(Error::new(1, "--effort needs --model"));
        }
        let name = format!(
            "dsh/{project}{}",
            if options.tag.is_empty() {
                String::new()
            } else {
                format!("/{}", options.tag)
            }
        );
        state::dsh::launch_with_model(
            &name,
            &directory,
            options.launch_id.as_deref(),
            options.model.as_deref().unwrap_or(""),
            options.effort.as_deref().unwrap_or(""),
            options.permissions.as_deref(),
            options.dry,
            options.new_only,
        )
        .map_err(|e| Error::new(1, e))?;
        if !options.dry { record_native_launch(options.launch_id.as_deref(), &name); }
        if !options.dry {
            println!("DeepSeek session ready: {name}\nOpen this session in Zerus.");
        }
        return Ok(0);
    }
    // From inside a session only a detached launch or a dry run gets here
    // (`nested_guard`). The new session takes an identity of its own: tmux
    // starts its pane from the server's environment and the Windows host drops
    // the caller's session variables (`host::SESSION_CONTEXT`), and its account
    // comes from this launch, never from the caller's profile.
    if terminal().inside() {
        crate::accounts::forget_session_profile(config);
    }
    let explicit_account = options.account.is_some();
    // Exact conversation lookup is scoped to the chosen account's native home.
    if !explicit_account && options.resume_id.is_some() {
        options.account = crate::accounts::default_account(config, &command_name)?;
    }
    let mut account_environment = if let Some(id) = &options.account {
        crate::accounts::select(config, id, &command_name)?
    } else {
        Vec::new()
    };
    let requested_session = if let Some(id) = &options.resume_id {
        if !matches!(command_name.as_str(), "claude" | "codex" | "kimi" | "qwen" | "hermes" | "cursor" | "agy") {
            return Err(Error::new(
                1,
                "resuming a conversation ID requires claude, codex, kimi, qwen, hermes, cursor or agy",
            ));
        }
        if options.tag.is_empty() {
            let found = state::find_requested_session(&command_name, id)
                .map_err(|error| Error::new(1, error))?;
            options.tag = format!("resume-{id}");
            found
        } else {
            None
        }
    } else {
        None
    };
    let project = if project == "/" {
        "root".into()
    } else {
        sanitize(&project)
    };
    let session = requested_session.unwrap_or_else(|| {
        format!(
            "{command_name}/{project}{}",
            if options.tag.is_empty() {
                String::new()
            } else {
                format!("/{}", options.tag)
            }
        )
    });
    let tracked = matches!(command_name.as_str(), "claude" | "codex" | "kimi" | "qwen" | "hermes" | "cursor" | "agy")
        && env::var("HGS_TRACKING").as_deref() != Ok("0");
    let terminal_exists = session_exists(&session);
    let creation = if options.new_only
        && tracked
        && !experimental
        && options.resume_id.is_none()
        && state::launch_identity::writer_enabled(config)
    {
        Some(
            state::launch_identity::Layout::for_creation(&session, terminal_exists)
                .map_err(|error| Error::new(1, error))?,
        )
    } else {
        None
    };
    if options.require_creation && creation.is_none() {
        return Err(Error::new(1, state::launch_identity::WRITER_CLOSED));
    }
    let existing = creation.is_none() && terminal_exists;
    if creation.is_none()
        && !options.tag.is_empty()
        && !existing
        && !binding_exists(config, &session)?
    {
        if let Some(problem) = zerus_client_core::actions::tag_problem(&options.tag) {
            return Err(Error::new(1, problem));
        }
    }
    if creation.is_none()
        && state::parent_link::claimed_launch()
        && (existing || binding_exists(config, &session)?)
    {
        return Err(Error::new(1, "--parent applies only to new sessions; use hgs parent adopt for an existing session"));
    }
    if creation.is_none()
        && explicit_account
        && (existing || (!options.fresh && binding_exists(config, &session)?))
    {
        return Err(Error::new(1, "This session already has an account. Open it from Sessions, or choose a new session name."));
    }
    let mut requested_saved = false;
    if let Some(id) = &options.resume_id {
        if existing || binding_exists(config, &session)? {
            requested_saved = state::check_requested_session(&session, &command_name, id)
                .map_err(|error| Error::new(1, error))?;
        }
    }
    // WhiteWh fork: one tracked session per conversation.
    if let Some(id) = options.resume_id.as_ref().filter(|_| options.new_only) {
        if let Some(tracked) = state::find_requested_session(&command_name, id).map_err(|error| Error::new(1, error))? {
            return Err(Error::new(1, format!("conversation {id} is already open as {tracked}; open it from Sessions")));
        }
    }
    if creation.is_none() && options.new_only && (existing || binding_exists(config, &session)?) {
        return Err(Error::new(
            1,
            format!(
                "session '{session}' already exists; choose another name or open it from Sessions"
            ),
        ));
    }
    // Only attach and exact saved restore remain available with a preview
    // disabled. A raw native ID must not create another session this way.
    if !provider_enabled && !existing && !requested_saved
        && (options.resume_id.is_some() || !binding_exists(config, &session)?)
    {
        return Err(Error::new(1, "Enable this provider's preview on the owning computer first."));
    }
    // Attaching/restoring a named session keeps its saved account binding.
    if !experimental
        && options.model_server.is_none()
        && !explicit_account
        && options.resume_id.is_none()
        && !existing
        && (creation.is_some() || options.fresh || !binding_exists(config, &session)?)
    {
        options.account = crate::accounts::default_account(config, &command_name)?;
        if let Some(id) = &options.account {
            account_environment = crate::accounts::select(config, id, &command_name)?;
        }
    }
    // WhiteWh fork: this session's model of a local model account, then its
    // endpoint, which starts with the session.
    if let Some(model) = options.local_model.as_deref() {
        let id = options.account.as_deref().ok_or_else(|| Error::new(1, "--local-model needs --account"))?;
        account_environment.extend(crate::accounts::local_model_session(config, id, &command_name, model)?);
    }
    // Owner spec 2026-11-14: Claude's Auto mode asks its safety classifier the
    // same local model, which times out ("auto mode cannot determine the safety
    // of Bash"). A local-model session (a model server, or an account whose own
    // settings point at a gateway) whose default would be Auto starts in
    // acceptEdits instead; an explicit choice is left alone.
    if command_name == "claude" && options.permissions.is_none() && !crate::accounts::explicit_permissions(&command_name, &options.extra) {
        let home = account_environment
            .iter()
            .find_map(|line| line.strip_prefix("CLAUDE_CONFIG_DIR="))
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(&config.home).join(".claude"));
        let local = options.model_server.is_some() || crate::state::model_servers::account_gateway(&home).is_some();
        let account = options.account.as_deref().unwrap_or("");
        if local && crate::accounts::permission_mode(config, account, "claude").ok().as_deref() == Some("auto") {
            eprintln!("hgs: this local-model session starts in acceptEdits, not Auto: Auto's safety classifier asks the same model and times out. Choose --permissions bypass to skip approvals.");
            options.permissions = Some(r#"native:{"permission_mode":"acceptEdits"}"#.to_owned());
        }
    }
    // U60: this session runs on a model server's API; the settings are this
    // launch's environment only, so the global agent configuration is untouched.
    // The key is not part of that environment: it goes to a private file that
    // `hgs --run` reads and removes, so no command line, tmux start command or
    // dry-run carries it (#658 N3).
    let mut model_server_args: Vec<String> = Vec::new();
    let mut model_server_secrets: Vec<String> = Vec::new();
    let mut model_server_name = String::new();
    if let Some(server) = options.model_server.as_deref() {
        let model = options.model.as_deref().ok_or_else(|| Error::new(1, "--model-server needs --model MODEL"))?;
        let settings = crate::state::model_servers::session_settings(config, server, &command_name, model)?;
        account_environment.extend(settings.env);
        model_server_args = settings.args;
        model_server_secrets = settings.secrets;
        model_server_name = server.to_owned();
    }
    if !options.dry {
        if let Some(id) = &options.account {
            crate::accounts::prepare_local_model(config, id, &command_name)?;
        }
    }
    #[cfg(unix)]
    let shell = env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
    let (mut base, mut resume): (Vec<String>, Vec<String>) = match command_name.as_str() {
        "claude" | "kimi" | "qwen" | "agy" => (
            vec![command_name.clone()],
            vec![command_name.clone(), "-c".into()],
        ),
        // WhiteWh fork: Hermes's `-c` continues its newest session anywhere,
        // not this folder's; a resume names the exact session instead.
        "hermes" => (vec!["hermes".into()], Vec::new()),
        "cursor" => {
            let id = options.account.as_deref().unwrap_or(crate::cursor::CURSOR);
            if options.extra.iter().take_while(|a| *a != "--").any(|a| a == "--api-key" || a.starts_with("--api-key=")) {
                return Err(Error::new(1, "Use the CLI's native login. API keys cannot be stored in a session recipe."));
            }
            let program = crate::cursor::executable(id)
                .or_else(|| (existing || options.dry).then(|| crate::cursor::program(id).into()))
                .ok_or_else(|| Error::new(1, format!("Install {} or select another account.", crate::cursor::label(id))))?;
            (vec![program.to_string_lossy().into_owned()], Vec::new())
        }
        "codex" => (
            vec!["codex".into()],
            vec!["codex".into(), "resume".into(), "--last".into()],
        ),
        #[cfg(unix)]
        "sh" => (vec![shell.clone(), "-l".into()], Vec::new()),
        // PowerShell, untracked like the Unix login shell (spec D8).
        #[cfg(windows)]
        "sh" => (
            platform::powershell().map_err(|e| Error::new(1, e))?,
            Vec::new(),
        ),
        _ => (vec![command.into()], Vec::new()),
    };
    // U60: the server's model is this launch's flag (Claude takes its model from
    // the environment, which the settings above already set).
    if command_name == "codex" {
        base.extend(model_server_args.iter().cloned());
    }
    // The owner, 2026-11-02: Claude's args (the /model picker's --settings file)
    // reached no command line, so its picker offered one model. They apply to a
    // start and to a resume alike. A Claude account whose own settings point at
    // a gateway (GB10) gets the gateway's models the same way.
    if command_name == "claude" {
        if options.model_server.is_none() {
            let home = account_environment
                .iter()
                .find_map(|line| line.strip_prefix("CLAUDE_CONFIG_DIR="))
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from(&config.home).join(".claude"));
            if let Some(server) = crate::state::model_servers::account_gateway(&home) {
                let model = options.model.clone().unwrap_or_default();
                if let Some(path) = crate::state::model_servers::picker_settings(config, &server, &model) {
                    model_server_args.extend(["--settings".to_owned(), path.to_string_lossy().into_owned()]);
                }
            }
        }
        base.extend(model_server_args.iter().cloned());
        if !resume.is_empty() {
            resume.extend(model_server_args.iter().cloned());
        }
    }
    let program = if command_name == "sh" && cfg!(windows) { base.len() } else { 1 };
    if let Some(recipe) = gateway_recipe {
        base = recipe;
    } else {
        crate::project_launcher::apply(
            &directory,
            &command_name,
            options.bare,
            program,
            &mut base,
            &mut resume,
        )
        .map_err(|error| Error::new(1, error))?;
    }
    if let Some(id) = &options.resume_id {
        base.extend([
            match command_name.as_str() {
                "codex" => "resume",
                "claude" | "agy" | "qwen" | "hermes" | "cursor" => "--resume",
                "kimi" => "--session",
                "qwen" | "hermes" => "--resume",
                _ => unreachable!(),
            }
            .into(),
            if command_name == "hermes" {
                state::hermes_native_id(id).ok_or_else(|| {
                    Error::new(1, format!("hgs knows no Hermes session for conversation {id}"))
                })?
            } else {
                id.clone()
            },
        ]);
    }
    let mut auto = options.resume && !options.fresh && options.resume_id.is_none();
    if auto && resume.is_empty() {
        eprintln!("hgs: -c: no resume mode known for {command_name}; starting it as is");
        auto = false;
    }
    if command_name == "claude" && auto {
        let history_root = env::var("HGS_CLAUDE_PROJECTS").unwrap_or_else(|_| {
            let home = env::var("CLAUDE_CONFIG_DIR")
                .ok()
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| format!("{}/.claude", config.home));
            Path::new(&home)
                .join("projects")
                .to_string_lossy()
                .into_owned()
        });
        auto = claude_history_exists(Path::new(&history_root), &directory);
    }
    if !options.extra.is_empty() {
        match command_name.as_str() {
            "codex" => auto = false,
            "claude" | "qwen"
                if options
                    .extra
                    .iter()
                    .any(|arg| matches!(arg.as_str(), "-c" | "--continue" | "-r" | "--resume")) =>
            {
                auto = false
            }
            "kimi"
                if options.extra.iter().any(|arg| {
                    matches!(arg.as_str(), "-c" | "--continue" | "-S" | "--session")
                }) =>
            {
                auto = false
            }
            "agy"
                if options.extra.iter().any(|arg| {
                    matches!(
                        arg.as_str(),
                        "-c" | "--continue" | "-r" | "--resume" | "--conversation"
                    )
                }) =>
            {
                auto = false
            }
            _ => {}
        }
        base.extend(options.extra.clone());
        if !resume.is_empty() {
            resume.extend(options.extra.clone());
        }
    }
    let tracked_permissions = matches!(command_name.as_str(), "claude" | "codex" | "kimi" | "qwen")
        && env::var("HGS_TRACKING").as_deref() != Ok("0");
    if let Some(mode) = options.permissions.as_deref() {
        // A tracked agent receives the symbolic choice through
        // HGS_PERMISSION_MODE; the lifecycle applies and revalidates it on every
        // resume. Untracked and dry-run launches still need concrete argv.
        if !tracked_permissions || options.dry {
            let values = crate::accounts::permission_args(&command_name, mode)?;
            crate::accounts::apply_permission_values(&command_name, &values, &mut base);
            if !resume.is_empty() {
                crate::accounts::apply_permission_values(&command_name, &values, &mut resume);
            }
        }
    }
    // Capture the account defaults in the new conversation's launch recipe.
    // Saved resumes/forks and explicit native choices retain their own settings.
    if !experimental
        && options.model_server.is_none()
        && !existing
        && !auto
        && options.resume_id.is_none()
        && (creation.is_some() || options.fresh || !binding_exists(config, &session)?)
        && ["codex", "claude", "kimi", "qwen", "agy", "cursor"].contains(&command_name.as_str()) {
        crate::accounts::apply_model_defaults(config, options.account.as_deref().unwrap_or(""), &command_name, &mut base)?;
    }
    if options.remote_control {
        if command_name == "claude" {
            base.extend(["--remote-control".into(), session.clone()]);
            resume.extend(["--remote-control".into(), session.clone()]);
        } else {
            eprintln!("hgs: --rc is claude-only; ignored for {command_name}");
        }
    }
    let executable = executable_path()?.to_string_lossy().into_owned();
    let hint_environment = crate::config::agent_hint_environment(&command_name);
    if experimental || options.model_server.is_some() {
        let config_directory = std::path::absolute(&config.dir)?;
        let config_directory = config_directory
            .to_str()
            .ok_or_else(|| Error::new(1, "The local configuration path must be UTF-8"))?;
        account_environment.push(format!("HGS_CONFIG_DIR={config_directory}"));
    }
    #[cfg(unix)]
    let supervisor_environment = account_environment
        .iter().chain(&hint_environment).cloned().collect::<Vec<_>>();
    if existing {
        if options.dry {
            if !options.detached && config.tab {
                println!(
                    "tab {session} color={}",
                    platform::tab_color(config, "local")
                );
            }
            return attach(config, &session, client, true);
        }
        if let Some(id) = &options.resume_id {
            eprintln!("hgs: conversation {id} is running as {session}");
        } else if options.fresh
            || options.resume
            || options.remote_control
            || options.permissions.is_some()
            || !options.extra.is_empty()
        {
            eprintln!("hgs: session {session} exists, attaching; launch options ignored");
        }
        if options.detached {
            println!("hgs: session {session} already running");
            return Ok(0);
        }
        if let Some(id) = &options.resume_id {
            return attach_requested(config, &session, client, &command_name, id);
        }
        return attach(config, &session, client, false);
    }
    let mut environment = vec![format!("HGS_CLIENT={client}")];
    if let Some(id) = &options.launch_id {
        // Set only on the session actually created by this command. A name
        // collision must never claim another session for the GUI's group.
        environment.push(format!("HGS_LAUNCH_ID={id}"));
    }
    environment.extend(account_environment);
    // The record names the server; the key reaches the agent only through the
    // private file `hgs --run` reads and removes.
    if !model_server_name.is_empty() {
        environment.push(format!("HGS_MODEL_SERVER={model_server_name}"));
        environment.push(format!("HGS_MODEL_SERVER_MODEL={}", options.model.as_deref().unwrap_or_default()));
    }
    environment.extend(hint_environment);
    environment.extend(platform::gui_env());
    if creation.is_none()
        && !options.fresh
        && (requested_saved || (options.resume_id.is_none() && binding_exists(config, &session)?))
    {
        if !options.detached && !options.dry {
            terminal().attachable()?;
        }
        env::set_var("HGS_CLIENT", client);
        if let Some(id) = &options.resume_id {
            env::set_var("HGS_REQUESTED_ID", id);
        } else {
            env::remove_var("HGS_REQUESTED_ID");
        }
        let mut state_args = vec![session.clone()];
        if options.dry {
            state_args.push("--dry-run".into());
        }
        if let Some(mode) = options.permissions.as_deref() {
            env::set_var("HGS_PERMISSION_MODE", mode);
        }
        let rc = state_command("resume", &state_args)?;
        if options.permissions.is_some() {
            env::remove_var("HGS_PERMISSION_MODE");
        }
        return if rc == 0 && !options.detached && !options.dry {
            attach(config, &session, client, false)
        } else {
            Ok(rc)
        };
    }
    // The saved binding may have disappeared while preparing the launch.
    if !provider_enabled {
        return Err(Error::new(1, "Enable this provider's preview on the owning computer first."));
    }
    if experimental && !tracked {
        return Err(Error::new(
            1,
            "An OmniRoute test session requires local session tracking",
        ));
    }
    if let Some((project, executor, _)) = &options.team_project {
        environment.push(format!("HGS_TEAM_PROJECT_TOOLS={}", serde_json::json!([project, executor])));
    } else {
        environment.push("HGS_TEAM_PROJECT_TOOLS=".into());
    }
    let allocation = tracked.then(state::launch_identity::Allocation::fresh);
    if creation.is_some() && !options.dry {
        state::launch_identity::helper::require_creation(&executable)
            .map_err(|error| Error::new(1, error))?;
    }
    let helper = if creation.is_none() && tracked && !options.dry {
        Some(state::launch_identity::helper::Observed::probe(&executable))
    } else {
        None
    };
    let mut launch_terminal = session.clone();
    let count = if let Some(layout) = creation {
        let allocation = allocation.as_ref().expect("tracked creation allocation");
        launch_terminal = layout
            .terminal(&session, allocation)
            .map_err(|error| Error::new(1, error))?;
        layout.count(allocation)
    } else {
        match (&helper, &allocation) {
            (Some(helper), Some(allocation)) => helper
                .count(
                    allocation.session(),
                    allocation.run(),
                    if auto { resume.len() } else { 0 },
                )
                .map_err(|error| Error::new(1, error))?,
            _ => {
                if auto {
                    resume.len().to_string()
                } else {
                    "0".into()
                }
            }
        }
    };
    // The Unix login shell is the pane's root process. On Windows PowerShell
    // runs under `--run` as well: the host starts every root process as a new
    // process group, which ignores Ctrl+C together with everything it starts,
    // and only the supervisor turns Ctrl+C back on for its child (spec D11).
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let child_candidate = options.new_only && !experimental && !auto && options.model_server.is_none()
        && matches!(command, "codex" | "claude" | "kimi")
        && options.extra.len() <= 1 && options.extra.iter().all(|arg| !arg.starts_with('-'));
    let command = if command_name == "sh" && cfg!(unix) {
        base
    } else {
        #[cfg(unix)]
        let mut words = {
            let (program, flags) = crate::accounts::supervisor_shell(&shell);
            vec![
                program.into(),
                flags.into(),
                crate::accounts::supervisor_script(program, &supervisor_environment),
                executable.clone(),
            ]
        };
        // The supervisor starts directly, with the session's variables, which
        // carry the account (spec D8).
        #[cfg(windows)]
        let mut words = vec![executable.clone(), "--run".to_owned()];
        words.push(count);
        if auto {
            words.extend(resume);
        }
        words.extend(base);
        words
    };
    let mut spec = LaunchSpec {
        name: launch_terminal.clone(),
        cwd: directory,
        env: environment,
        command,
        detached: options.detached,
    };
    if options.dry {
        if !options.detached && config.tab {
            println!(
                "tab {session} color={}",
                platform::tab_color(config, "local")
            );
        }
        println!("{}", terminal().describe(&DryRun::Launch(&spec)));
        return Ok(0);
    }
    // U60 (#709 L1): the key file is written only here, right before the
    // backend launch, and removed if that launch fails; `hgs --run` removes it
    // on success. The resume branch above returned before this point, and a
    // dry-run returned before it too, so neither leaves a file.
    let mut secret_path: Option<std::path::PathBuf> = None;
    if !model_server_secrets.is_empty() {
        let path = crate::state::model_servers::write_secret_file(&config.state, &model_server_secrets)?;
        spec.env.push(format!("HGS_MODEL_SERVER_ENV={}", path.display()));
        secret_path = Some(path);
    }
    let parent = if tracked {
        state::parent_link::launcher_value().map_err(|e| Error::new(1, e))?
    } else { String::new() };
    // A shell has no conversation record. Preserve a proven local launcher
    // for display only, independently of native parent or routing authority.
    #[cfg(unix)]
    if !tracked && command_name == "sh" && options.launch_id.is_none() {
        if let Some(caller) = state::session_graph::caller_record() {
            let uuid = |key: &str| caller[key].as_str().filter(|s| zerus_client_core::creation::canonical_uuid(s));
            if let (Some(id), Some(run)) = (uuid("session_id"), uuid("run_id")) {
                spec.env.push(format!("HGS_DISPLAY_PARENT={id}:{run}"));
            }
        }
    }
    if tracked {
        if let Some(mode) = options.permissions.as_deref() {
            spec.env.push(format!("HGS_PERMISSION_MODE={mode}"));
        }
        spec.env.extend([
            format!("HGS_SESSION={session}"),
            format!("HGS_TERMINAL_NAME={launch_terminal}"),
            format!("HGS_AGENT={command_name}"),
            format!(
                "HGS_ACCOUNT_ID={}",
                options.account.as_deref().unwrap_or("")
            ),
            format!("HGS_STATE_DIR={}", config.state.display()),
            format!("HGS_EXECUTABLE={executable}"),
            // An explicit live parent claim, otherwise the process-proven
            // launcher; empty without either (zerus-sa9qn.2, zerus-cgl5w).
            format!("{}={parent}", state::parent_link::ENV),
            "HGS_RESUME_SESSION_ID=".into(),
            "HGS_EXPECTED_ID=".into(),
            "HGS_ARCHIVE_ID=".into(),
            "HGS_FRESH_REPLACES=".into(),
            format!("HGS_FRESH={}", if options.fresh { "1" } else { "0" }),
            format!(
                "HGS_REQUESTED_ID={}",
                options.resume_id.as_deref().unwrap_or("")
            ),
            "HGS_TRACKING=1".into(),
        ]);
        if crate::accounts::preview(&command_name) {
            spec.env.push(format!("HGS_PROVIDER_PREVIEW={command_name}"));
        }
        let allocation = allocation.as_ref().expect("tracked launch allocation");
        if options.new_only {
            if let Some(project) = switch_project {
                spec.env.push(format!("{}={project}", crate::swarm::SWITCH_PROJECT_ENV));
            }
        }
        let handoff = helper.as_ref().map_or_else(
            || allocation.environment(),
            |helper| helper.environment(allocation),
        );
        spec.env.extend(handoff.into_iter().map(|(key, value)| format!("{key}={value}")));
        for key in ["CLAUDE_CONFIG_DIR", "CODEX_HOME", "KIMI_CODE_HOME", "QWEN_HOME", "HERMES_HOME"] {
            spec.env
                .push(format!("{key}={}", env::var(key).unwrap_or_default()));
        }
    }
    if options.detached {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let startup = allocation.as_ref().filter(|_| child_candidate && !parent.is_empty()).and_then(|allocation| {
            state::child_trust::Launch {
                config, agent: &command_name, account: options.account.as_deref().unwrap_or(""),
                name: &session, folder: &spec.cwd, allocation,
                id_layout: creation == Some(state::launch_identity::Layout::Id),
            }.prepare(&parent, args)
        });
        let rc = match terminal().launch(&spec) {
            Ok(exit) => exit.code,
            Err(error) => {
                if let Some(path) = &secret_path {
                    let _ = std::fs::remove_file(path);
                }
                return Err(error);
            }
        };
        if rc == 0 {
            if let Some(id) = &options.launch_id {
                // A session that ends before a listing shows it still ends
                // its launch's placeholder (`state::launches`).
                let evidence=match &allocation {
                    Some(allocation)=>state::launches::started_with_session(id,&session,allocation.session()),
                    None=>state::launches::started(id,&session),
                };
                if let Err(error) = evidence {
                    eprintln!("hgs: cannot record launch {id}: {error}");
                }
            }
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            if let Some(startup) = startup { startup.started(); }
            println!("hgs: started {session}");
        }
        return Ok(rc);
    }
    let _tab = TabGuard::begin(config, &session, &platform::tab_color(config, "local"));
    let start = Instant::now();
    let exit = match terminal().launch(&spec) {
        Ok(exit) => exit,
        Err(error) => {
            if let Some(path) = &secret_path {
                let _ = std::fs::remove_file(path);
            }
            return Err(error);
        }
    };
    let rc = exit.code;
    if creation == Some(state::launch_identity::Layout::Id) {
        state::session_id::select(
            &session,
            allocation.as_ref().expect("tracked creation").session(),
        );
    }
    if !report_startup_failure(&session)
        && !exit.server_died
        && !session_exists(&launch_terminal)
        && start.elapsed().as_secs() < 3
    {
        eprintln!("hgs: session {session} ended immediately — command not found on this box? try --dry-run");
    }
    Ok(rc)
}

#[cfg(all(test, unix))]
#[path = "cli/parent_scan_tests.rs"]
mod parent_scan_tests;

#[cfg(test)]
mod tests {
    #[test]
    fn retired_antigravity_opaque_peer_writes_need_a_peer_with_retirement() {
        use super::{selector_markers, Marker, RETIRED_PROVIDER_SELECTOR};
        let id = "c1d76d6d-7846-44e2-ac8b-afaac26cf0bd";
        for (command, words, gated) in [
            ("send", vec!["--session-id", id, "--json"], true),
            ("send", vec!["kimi/example/saved", "--session-id", id, "--json"], false),
            ("inspect", vec!["--session-id", id], false),
            ("--expect-machine", vec!["machine", "--client", "peer", "session-action",
                "--session-id", id, "--json"], true),
        ] {
            let args: Vec<String> = words.into_iter().map(str::to_owned).collect();
            let markers = selector_markers(command, &args).unwrap().unwrap();
            assert_eq!(markers.iter().any(|m| matches!(m, Marker::Line(RETIRED_PROVIDER_SELECTOR))),
                gated, "{command} {args:?}");
        }
    }

    #[test]
    fn explicit_antigravity_writes_require_a_terminal_peer() {
        for words in [
            &["agy", "/example"][..],
            &["account", "inspect", "native-agy"],
            &["send", "agy/project/tag", "--json"],
            &["--expect-machine", "host", "--client", "desktop", "resume", "agy/project/tag"],
            &["--expect-machine", "host", "resume", "agy/project/tag"],
            &["preview", "agy", "status"],
        ] {
            let args = words[1..].iter().map(|s| s.to_string()).collect::<Vec<_>>();
            let markers = super::selector_markers(words[0], &args).unwrap()
                .unwrap_or_else(|| panic!("missing negotiation for {words:?}"));
            assert!(markers.iter().any(|m| matches!(m, super::Marker::Line("agy-terminal-v1"))));
        }
        assert!(!super::needs_agy_terminal("inspect", &["agy/project/tag".into()]));
    }

    #[test]
    fn retired_antigravity_worker_route_refuses_before_forwarding() {
        for words in [
            &["__state", "agy-worker", "agy/project/tag"][..],
            &["--expect-machine", "machine", "__state", "agy-worker", "agy/project/tag"],
        ] {
            let args: Vec<String> = words[1..].iter().map(ToString::to_string).collect();
            assert!(super::retired_agy_route(words[0], &args, true), "{words:?}");
        }
        for words in [
            &["agy", "/srv/example"][..],
            &["account", "ls", "--provider", "agy"],
            &["codex", "/srv/example", "--", "--account", "native-agy"],
            &["opencode", "/srv/example", "--model", "google/gemini"],
            &["account", "ls"],
            &["inspect", "agy/project/tag", "--archive", "id"],
            &["reference", "agy/project/tag"],
        ] {
            let args: Vec<String> = words[1..].iter().map(ToString::to_string).collect();
            assert!(!super::retired_agy_route(words[0], &args, true), "{words:?}");
        }
    }

    #[test]
    fn verified_codex_input_cannot_enter_via_programmatic_dispatch() {
        for args in [
            vec!["send-verified", "codex/project", "--json"],
            vec!["send-verified", "codex/project", "--observe", "--json"],
        ] {
            let error = super::dispatch(args.into_iter().map(str::to_owned).collect())
                .expect_err("programmatic dispatch cannot select the direct public command");
            assert_eq!(error.code, 2);
            assert_eq!(error.message, super::VERIFIED_SEND_USAGE);
        }
    }

    #[test]
    fn new_session_tags_reject_shell_syntax() {
        for tag in ["bad$tag", "bad;tag", "bad\u{200b}tag"] {
            let args = ["project", "--new", "-n", tag, "-d"].map(str::to_owned);
            assert!(LaunchOptions::parse(&args, true).is_err(), "{tag:?}");
            let old = ["project", "-n", tag, "-d"].map(str::to_owned);
            assert!(LaunchOptions::parse(&old, true).is_ok(), "old names are selectors");
        }
    }
    /// zerus-sa9qn.39: a pasted peer dry-run line reads the alias back as one
    /// word and runs nothing, in sh (run) and fish (`fish_words`, modelled).
    #[cfg(unix)]
    #[test]
    fn a_peer_dry_run_prints_the_alias_as_one_inert_word() {
        let flags = ["-o", "BatchMode=yes"].map(String::from);
        let remote = "~/.local/bin/hgs ls --local --dry-run";
        assert_eq!(super::dry_run_line(&flags, "nowhere", remote), format!("ssh -o BatchMode=yes nowhere {remote}"));
        assert_eq!(super::dry_run_line(&flags, "~root", remote), format!("ssh -o BatchMode=yes '~root' {remote}"));
        assert_eq!(super::dry_run_line(&flags, "=ls", remote), format!("ssh -o BatchMode=yes '=ls' {remote}"));
        for alias in [
            "nowhere",
            "x;>pwned",
            "$(>pwned)",
            "`>pwned`",
            "it's",
            "a\"b;>pwned",
            "x\\';>pwned;#",
            "x'$(>pwned)'`>pwned`\"",
            "~root",
            "~",
            "=ls",
        ] {
            let line = super::dry_run_line(&flags, alias, remote);
            let head = line.strip_suffix(&format!(" {remote}")).unwrap();
            assert_eq!(
                crate::platform::fish_words(head),
                Ok(["ssh", "-o", "BatchMode=yes", alias].map(String::from).to_vec()),
                "{line}"
            );
            let folder = tempfile::tempdir().unwrap();
            let out = std::process::Command::new("/bin/sh")
                .arg("-c")
                .arg(format!("ssh() {{ printf '%s\\0' \"$@\"; }}\n{line}"))
                .current_dir(folder.path())
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("HOME", folder.path())
                .output()
                .unwrap();
            assert!(!folder.path().join("pwned").exists(), "{line} ran a payload");
            let words: Vec<String> = String::from_utf8(out.stdout)
                .unwrap()
                .split_terminator('\0')
                .map(str::to_owned)
                .collect();
            assert_eq!(words.get(2).map(String::as_str), Some(alias), "{line}: {words:?}");
            assert_eq!(words.len(), 7, "{line}: {words:?}");
        }
    }

    #[test]
    fn claude_history_uses_the_released_folder_cap_and_hash() {
        // Golden folder names from VL/Pe/sre in Claude Code 2.1.322. Each
        // case gets a separate history root so a cap-only implementation
        // cannot accidentally find the 200-character boundary case's file.
        let prefix = format!("-fixture-{}", "a".repeat(191));
        let cases = [
            (format!("/fixture/{}", "a".repeat(191)), prefix.clone()),
            (format!("/fixture/{}", "a".repeat(192)), format!("{prefix}-ble0s5")),
            (format!("/fixture/{}", "a".repeat(240)), format!("{prefix}-vis0vp")),
            (format!("/fixture/{}b", "a".repeat(240)), format!("{prefix}-h9g0ab")),
            (format!("/fixture/{}c", "a".repeat(240)), format!("{prefix}-h9g0aa")),
            (format!("/fixture/{}", "😀".repeat(100)), format!("-fixture-{}-ix5129", "-".repeat(191))),
        ];
        for (directory, folder) in cases {
            let history = tempfile::tempdir().unwrap();
            assert!(!super::claude_history_exists(history.path(), &directory));
            let path = history.path().join(folder);
            std::fs::create_dir_all(&path).unwrap();
            std::fs::write(path.join("conversation.jsonl"), "{}\n").unwrap();
            assert!(super::claude_history_exists(history.path(), &directory), "history not found for {directory}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn claude_history_is_found_under_the_physical_path_of_a_symlinked_project() {
        // zerus-ngeih: Claude names its folder after its physical cwd.
        let root = tempfile::tempdir().unwrap();
        let physical = root.path().join("real project");
        std::fs::create_dir(&physical).unwrap();
        let linked = root.path().join("linked");
        std::os::unix::fs::symlink(&physical, &linked).unwrap();
        let physical = std::fs::canonicalize(&physical).unwrap().to_string_lossy().into_owned();
        let linked = linked.to_string_lossy().into_owned();
        let history = root.path().join("projects");
        let escape = |path: &str| path.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect::<String>();
        assert!(!super::claude_history_exists(&history, &linked));
        let folder = history.join(escape(&physical));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("notes.txt"), "").unwrap();
        assert!(!super::claude_history_exists(&history, &linked), "only a saved conversation counts");
        std::fs::write(folder.join("old.jsonl"), "{}\n").unwrap();
        assert!(super::claude_history_exists(&history, &linked));
        assert!(super::claude_history_exists(&history, &physical));
        // History recorded under the configured path itself still counts.
        let other = tempfile::tempdir().unwrap();
        let raw = other.path().to_string_lossy().into_owned();
        let folder = history.join(escape(&raw));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("old.jsonl"), "{}\n").unwrap();
        assert!(super::claude_history_exists(&history, &raw));
        assert!(!super::claude_history_exists(&history, &root.path().join("missing").to_string_lossy()));
    }
    #[cfg(unix)]
    #[test]
    fn a_bounded_archive_page_falls_back_on_a_peer_without_the_marker() {
        // zerus-080n8, zerus-wzzr9: plain and machine-guarded calls alike.
        let machine = "11111111-1111-4111-8111-111111111111";
        let root = tempfile::tempdir().unwrap();
        for guarded in [false, true] {
            let mut args: Vec<String> = if guarded { vec!["--expect-machine".into(), machine.into()] } else { Vec::new() };
            args.extend(["archives", "--json", "--bounded"].map(String::from));
            let script = bounded_archive_script(&args, guarded);
            for marker in [true, false] {
                let home = root.path().join(format!("{guarded}-{marker}"));
                let bin = home.join(".local/bin");
                std::fs::create_dir_all(&bin).unwrap();
                let help = if marker { "echo '       archive-bounded-pages-v1';" } else { "" };
                std::fs::write(bin.join("hgs"), format!("#!/bin/sh\nif [ \"$1\" = --help ]; then echo usage; echo '       guarded-create-v1'; {help} exit 0; fi\nprintf '%s\\n' \"$@\" > \"$HOME/called\"\n")).unwrap();
                std::fs::set_permissions(bin.join("hgs"), std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
                let ran = std::process::Command::new("sh").arg("-c").arg(&script).env_clear().env("HOME", &home).env("PATH", "/usr/bin:/bin").output().unwrap();
                assert!(ran.status.success(), "{guarded} {marker}: {}", String::from_utf8_lossy(&ran.stderr));
                let called = std::fs::read_to_string(home.join("called")).unwrap();
                let expected: Vec<&str> = args.iter().map(String::as_str).filter(|arg| marker || *arg != "--bounded").collect();
                assert_eq!(called.split_whitespace().collect::<Vec<_>>(), expected, "{guarded} {marker}");
            }
        }
    }

    /// zerus-t2hd0: with local sessions off, as on a Windows computer without
    /// its session host, dispatch never resolves a label first, so each
    /// command answers for itself: `native-ui dsh/p` and `a dsh/p` with the
    /// native DeepSeek UI's refusal, `inspect` of a peer's reference by
    /// routing to it, and the other session commands with their own
    /// local-sessions refusal. A reference is never resolved as a label.
    #[test]
    fn label_resolution_never_answers_before_a_commands_own_refusal_or_routing() {
        let args = |list: &[&str]| list.iter().map(|arg| arg.to_string()).collect::<Vec<_>>();
        let uri = "zerus://session?machine=11111111-2222-4333-8444-555555555555&host=peer&name=claude%2Fp&conversation=c1";
        for (command, rest) in [
            ("native-ui", args(&["dsh/p"])),
            ("a", args(&["dsh/p"])),
            ("inspect", args(&[uri])),
            ("inspect", args(&["claude/p"])),
            ("send", args(&["claude/p", "--json"])),
        ] {
            assert!(!super::resolves_label_first(command, &rest, true, false), "{command} {rest:?}");
        }
        // With local sessions on, a plain label resolves; a reference never.
        assert!(super::resolves_label_first("native-ui", &args(&["dsh/p"]), true, true));
        assert!(super::resolves_label_first("inspect", &args(&["claude/p"]), true, true));
        assert!(!super::resolves_label_first("inspect", &args(&[uri]), true, true));
        assert!(!super::resolves_label_first("inspect", &args(&[uri, "--local"]), true, true));
        // Another computer resolves its own labels.
        assert!(!super::resolves_label_first("inspect", &args(&["claude/p"]), false, true));
    }

    /// zerus-ucck P3c: every session command declares how it carries the
    /// identities that select among sessions sharing a label, exactly once;
    /// a new one fails here until it is classified.
    #[test]
    fn every_session_command_declares_its_guard() {
        for command in super::SESSION_COMMANDS {
            let lists = [super::REQUEST_GUARDED, super::FLAG_GUARDED, super::UNGUARDED, super::SELF_RESOLVED];
            let count = lists.iter().filter(|list| list.contains(command)).count();
            assert_eq!(count, 1, "{command} is classified {count} times");
        }
        for list in [super::REQUEST_GUARDED, super::FLAG_GUARDED, super::UNGUARDED, super::SELF_RESOLVED] {
            for command in list {
                assert!(super::SESSION_COMMANDS.contains(command), "{command} is not a session command");
            }
        }
    }

    /// zerus-ucck P3c: only a command classified as carrying its identities in
    /// its request defers a shared label; any other, a new unclassified reader
    /// included, refuses it at dispatch unless its command line carries them.
    #[test]
    fn an_unclassified_reader_refuses_a_shared_label() {
        use crate::state::LabelGuard;
        let args = |list: &[&str]| list.iter().map(|arg| arg.to_string()).collect::<Vec<_>>();
        assert!(matches!(super::label_guard("new-reader", &args(&["claude/p"])), LabelGuard::None));
        assert!(matches!(
            super::label_guard("new-reader", &args(&["claude/p", "--json"])),
            LabelGuard::None
        ));
        for command in super::REQUEST_GUARDED {
            assert!(matches!(super::label_guard(command, &args(&["claude/p"])), LabelGuard::Request), "{command}");
        }
        for command in super::FLAG_GUARDED.iter().chain(super::UNGUARDED).chain(super::SELF_RESOLVED) {
            assert!(matches!(super::label_guard(command, &args(&["claude/p"])), LabelGuard::None), "{command}");
        }
        assert!(matches!(
            super::label_guard("terminate", &args(&["claude/p", "--expected-run-id", "run-twin"])),
            LabelGuard::Given { ref run, ref conversation } if run == "run-twin" && conversation.is_empty()
        ));
    }

    use super::*;

    /// #1355 review: every command whose usage takes a session first accepts
    /// `--session-id`; internal entry points and the local person-only
    /// acknowledgement keep their own exact session-name contracts.
    #[test]
    fn every_command_that_takes_a_session_first_accepts_a_session_id() {
        let pattern = regex::Regex::new(
            r"hgs (?:\[@host\] |@host )?(?:--expect-machine ID )?([a-z_-]+) <session>",
        )
        .unwrap();
        let mut usage: Vec<&str> = pattern
            .captures_iter(USAGE)
            .map(|c| c.get(1).unwrap().as_str())
            .collect();
        usage.sort_unstable();
        usage.dedup();
        assert!(usage.len() >= 25, "{usage:?}");
        let internal = ["notify", "paste", "acknowledge-input"];
        for command in usage.iter().filter(|command| !internal.contains(command)) {
            assert!(SESSION_COMMANDS.contains(command), "{command}");
        }
        // Forms the usage writes without `<session>` first.
        for command in [
            "kill",
            "rename",
            "archive",
            "terminate",
            "pause",
            "resume",
            "send-now",
            "native-ui",
            "__dsh-ui-url",
        ] {
            assert!(SESSION_COMMANDS.contains(&command), "{command}");
        }
        for command in internal.iter().chain(&["task", "subagent", "ls", "search"]) {
            assert!(!SESSION_COMMANDS.contains(command), "{command}");
        }
    }

    /// #1355 review: a peer receives `--session-id` only after listing the
    /// selector and what the command, or the command a guarded call wraps,
    /// needs already.
    #[test]
    fn a_selector_needs_every_marker_its_call_needs() {
        let id = "3f2a9c1d-0b4e-4d6a-9c1d-2e3f4a5b6c7d";
        let args = |words: &[&str]| words.iter().map(|word| word.to_string()).collect::<Vec<_>>();
        let names = |markers: Vec<Marker>| -> Vec<&'static str> {
            markers.into_iter().map(|marker| match marker { Marker::Line(m) | Marker::Text(m) => m }).collect()
        };
        assert!(selector_markers("inspect", &args(&["codex/p/a"])).unwrap().is_none());
        assert_eq!(names(selector_markers("inspect", &args(&["--session-id", id])).unwrap().unwrap()), [SELECTOR]);
        assert_eq!(names(selector_markers("hooks", &args(&["--session-id", id, "--json"])).unwrap().unwrap()),
            ["hooks-health-v1", SELECTOR]);
        assert_eq!(names(selector_markers("notifications", &args(&["--session-id", id, "--json"])).unwrap().unwrap()),
            ["session-notifications-v1", SELECTOR]);
        let machine = "11111111-1111-4111-8111-111111111111";
        assert_eq!(names(selector_markers("--expect-machine", &args(&[machine, "inspect", "--session-id", id])).unwrap().unwrap()),
            ["guarded-create-v1", SELECTOR]);
        assert_eq!(names(selector_markers("--expect-machine", &args(&[machine, "session-action-status", "--session-id", id, "--json"])).unwrap().unwrap()),
            ["guarded-create-v1", "lifecycle-receipt-status-v1", SELECTOR]);
        assert!(selector_markers("--expect-machine", &args(&[machine, "inspect", "codex/p/a"])).unwrap().is_none());
        assert_eq!(selector_markers("--expect-machine", &args(&[machine, "inspect", "--session-id", "NOT"])).unwrap_err().code, 2);
        // zerus-ucck P1c: a reference needs the reference selector; inspect
        // keeps its existing read-only reference path.
        let reference = "zerus://session?machine=11111111-1111-4111-8111-111111111111&host=peer&name=codex%2Fp%2Fa&conversation=c";
        assert_eq!(names(selector_markers("send", &args(&[reference, "--json"])).unwrap().unwrap()), [REFERENCE_SELECTOR]);
        assert_eq!(names(selector_markers("hooks", &args(&[reference, "--json"])).unwrap().unwrap()),
            ["hooks-health-v1", REFERENCE_SELECTOR]);
        assert_eq!(names(selector_markers("--expect-machine", &args(&[machine, "send", reference, "--json"])).unwrap().unwrap()),
            ["guarded-create-v1", REFERENCE_SELECTOR]);
        assert!(selector_markers("inspect", &args(&[reference])).unwrap().is_none());
        assert!(selector_markers("terminate", &args(&["codex/p/a"])).unwrap().is_none());
        assert_eq!(names(selector_markers("terminate", &args(&["codex/p/a", "--keep-saved"])).unwrap().unwrap()),
            [STOP_SAVED]);
        assert_eq!(names(selector_markers("--expect-machine", &args(&[machine, "terminate", "codex/p/a", "--keep-saved"])).unwrap().unwrap()),
            ["guarded-create-v1", STOP_SAVED]);
        // Everything the CLI forwards to a peer with a selector carries it.
        for command in SESSION_COMMANDS {
            assert!(selector_markers(command, &args(&["--session-id", id])).unwrap().is_some(), "{command}");
        }
    }

    /// A peer command that fails while it is prepared ends its message with
    /// the contract text the desktop reads: nothing reached the peer.
    #[test]
    fn a_failed_preparation_says_nothing_was_sent() {
        assert_eq!(
            not_forwarded("studio", "Remote SSH request timed out"),
            "studio unreachable: Remote SSH request timed out; no remote operation was sent"
        );
        // A message that already ends with it is not doubled.
        assert_eq!(
            not_forwarded("studio", "Could not identify the command shell on studio; no remote operation was sent"),
            "studio unreachable: Could not identify the command shell on studio; no remote operation was sent"
        );
        assert_eq!(
            not_forwarded("studio", "ssh: connect to host studio port 22: Connection timed out.\r\n"),
            "studio unreachable: ssh: connect to host studio port 22: Connection timed out; no remote operation was sent"
        );
        assert!(not_forwarded("studio", "x").ends_with(NOT_FORWARDED));
    }

    /// WhiteWh fork: the channel runs the peer's argv as the ssh path would.
    #[test]
    fn the_channel_runs_the_forwarded_arguments() {
        let args = |list: &[&str]| list.iter().map(|arg| arg.to_string()).collect::<Vec<_>>();
        let words = args(&["send", "claude/p", "--session-id", "id", "--json"]);
        assert_eq!(channel_args("send", &words), words);
        assert_eq!(
            channel_args("analytics", &args(&["analytics", "--json"])),
            args(&["analytics", "--json", "--read-only"])
        );
    }

    #[test]
    fn remote_rules_are_forwarded_without_a_terminal_or_launch_client() {
        let dir = tempfile::tempdir().unwrap();
        let config = Config { home:String::new(),dir:dir.path().into(),state:dir.path().join("state"),selves:vec!["self".into()],
            peers:vec!["peer".into()],base_peers:vec![],peers_from_environment:false,machines:Default::default(),tab:false,tab_colors:String::new() };
        for windows in [false,true] {
            crate::windows_peer::record(&config,"peer",windows).unwrap();
            for op in ["get","set","migrate"] {
                assert_eq!(remote(&config,"peer","rules",&[op.into(),"--json".into()],true).unwrap(),0);
                let (flags,line) = REMOTE_DRY_PLAN.with(|plan| plan.borrow_mut().take().unwrap());
                assert!(flags.iter().any(|flag|flag=="BatchMode=yes"));
                assert!(!flags.iter().any(|flag|flag=="-t"));
                assert!(line.contains("iron-rules-v1") && line.contains("rules") && line.contains(op),"{line}");
                assert!(!line.contains("--client") && !line.contains("__state"),"{line}");
                assert_eq!(crate::peer_channel::routed("rules", &[op.into(),"--json".into()]),Some(true));
            }
        }
    }

    #[test]
    fn repository_preparation_does_not_admit_session_commands_on_control_consoles() {
        for command in ["ls", "machine", "presence", "swarm", "project", "account",
            "speech", "analytics", "graph", "wait", "team", "mobile", "hooks", "repository", "session-action-status", "subagent"] {
            assert!(!needs_local_sessions(command), "{command}");
        }
        for command in ["a", "kill", "send", "send-now", "send-cancel", "inspect", "history",
            "history-projection", "processes", "terminal", "session-action", "interrupt",
            "clear-context", "compact-context", "answer", "effort", "settings", "recovery",
            "read", "notifications", "voice", "schedules", "attachment", "file-read",
            "claude", "codex", "kimi", "qwen", "hermes", "cursor", "sh", "resume", "pause", "fork", "reference",
            "archive", "terminate", "dirs", "worktrees", "git-status", "__state", "__host",
            "repository-git-worker", "Repository", "repository-extra", ""] {
            assert!(needs_local_sessions(command), "{command}");
        }
    }

    /// Settings > Sessions runs `hgs subagents-confirm` and `hgs
    /// session-upload-block`: settings this computer keeps, read from its hgs
    /// state like `hgs __state`, never an agent launch, and never sent to a peer.
    #[test]
    fn kept_settings_reach_hgs_state_instead_of_a_launch() {
        let dir = tempfile::tempdir().unwrap();
        state::with_test_state_root(dir.path(), || {
            let get = ["get", "--json"].map(String::from);
            for command in ["subagents-confirm", "session-upload-block"] {
                assert!(kept_setting(command), "{command}");
                assert!(usage_text(cfg!(unix)).contains(&format!("\n       hgs {command} get|set --json   ")), "{command}");
                assert_eq!(setting_command(true, command, &get, false).unwrap(), 0, "{command}");
                // A malformed request gets the setting's own usage, not the
                // launch's "unknown option --json".
                let error = setting_command(true, command, &get[..1], false).unwrap_err();
                assert_eq!(error.message, format!("usage: hgs {command} get|set --json"));
                let error = setting_command(false, command, &get, false).unwrap_err();
                assert_eq!(error.message, format!("hgs {command} changes the computer it runs on; run it on that computer"));
                let error = setting_command(true, command, &get, true).unwrap_err();
                assert_eq!(error.message, format!("hgs {command} does not support --dry-run"));
            }
        });
        for command in ["claude", "sh", "subagents", "session-upload", "__state"] {
            assert!(!kept_setting(command), "{command}");
        }
    }

    /// A WSL profile of this computer gets every other command, but not the
    /// settings this computer keeps: they are refused before the forward.
    #[test]
    fn kept_settings_never_go_to_a_wsl_profile() {
        let mut config = Config {
            home: String::new(),
            dir: PathBuf::new(),
            state: PathBuf::new(),
            selves: vec!["this-box".into()],
            peers: Vec::new(),
            base_peers: Vec::new(),
            peers_from_environment: false,
            machines: Default::default(),
            tab: false,
            tab_colors: String::new(),
        };
        config.machines.insert("ubuntu".into(), crate::machines::Connection {
            transport: crate::wsl::Transport::WslLocal,
            wsl: Some(crate::wsl::WslConnection { distribution: "Ubuntu".into(), user: "dev".into(), hgs_path: String::new() }),
            ..Default::default()
        });
        config.machines.insert("peer".into(), crate::machines::Connection::default());
        let get = ["get", "--json"].map(String::from);
        for command in ["subagents-confirm", "session-upload-block"] {
            let refused = wsl_forward(&config, "ubuntu", command, &get, false).unwrap().unwrap_err();
            assert_eq!(refused.message, format!("hgs {command} changes the computer it runs on; run it on that computer"));
            // Neither a configured SSH peer nor this computer is a WSL profile.
            for host in ["", "this-box", "peer"] {
                assert!(wsl_forward(&config, host, command, &get, false).is_none(), "{host}");
            }
        }
    }

    #[test]
    fn shared_notifications_advertises_its_exact_standalone_marker_on_every_platform() {
        for tmux in [false, true] {
            let help = usage_text(tmux);
            assert_eq!(
                help.lines()
                    .filter(|line| line.trim() == "session-notifications-v1")
                    .count(),
                1
            );
            assert!(help.contains("notifications <session> --json"));
        }
    }

    #[test]
    fn session_names_take_the_on_disk_case_of_the_same_folder_only() {
        let name = |logical: &str, canonical: Option<&str>| {
            on_disk_name(logical.into(), canonical.map(str::to_owned))
        };
        // `cd C:\work\myproj` names the session after the folder on disk.
        assert_eq!(name("myproj", Some("MyProj")), "MyProj");
        assert_eq!(name("SITE", Some("site")), "site");
        assert_eq!(name("ölaf", Some("Ölaf")), "Ölaf");
        assert_eq!(name("MyProj", Some("MyProj")), "MyProj");
        // A junction, link or short name with another name keeps its own.
        assert_eq!(name("site", Some("example-site")), "site");
        assert_eq!(name("PROGRA~1", Some("Program Files")), "PROGRA~1");
        assert_eq!(name("myproj", Some("myproj2")), "myproj");
        assert_eq!(name("myproj2", Some("MyProj")), "myproj2");
        // Only letter case may differ, never the letters themselves.
        assert_eq!(name("STRASSE", Some("straße")), "STRASSE");
        // A folder that cannot be resolved keeps the name it was given.
        assert_eq!(name("myproj", None), "myproj");
        // Unix names stay exactly as given, even for a link to another case.
        #[cfg(unix)]
        {
            let root = tempfile::tempdir().unwrap();
            std::fs::create_dir(root.path().join("Site")).unwrap();
            let link = root.path().join("site");
            // A case-insensitive file system (macOS) already finds `Site` as `site`.
            if !link.exists() {
                std::os::unix::fs::symlink("Site", &link).unwrap();
            }
            assert_eq!(folder_name(&link.to_string_lossy()), "site");
        }
    }

    #[test]
    fn inside_a_session_only_tmux_is_named_and_only_a_detached_launch_starts() {
        // Unix keeps tmux's wording byte for byte.
        assert_eq!(
            nested_refusal(true, Some("sh/MyProj/work-1"), None),
            "already inside tmux session sh/MyProj/work-1; open a new tab"
        );
        assert_eq!(
            nested_refusal(true, Some(""), None),
            "already inside tmux session ; open a new tab"
        );
        assert_eq!(
            nested_refusal(true, None, Some("fork -d")),
            "already inside tmux; use fork -d or open a new tab"
        );
        assert_eq!(
            nested_refusal(true, None, Some("resume -d")),
            "already inside tmux; use resume -d or open a new tab"
        );
        assert_eq!(
            nested_refusal(true, Some("sh/MyProj/work-1"), Some(DETACHED_LAUNCH)),
            "already inside tmux session sh/MyProj/work-1; use --new -d or open a new tab"
        );
        // A Windows host session is named as the host resolves it, without tmux.
        assert_eq!(
            nested_refusal(false, Some("sh/MyProj/work-1"), None),
            "already inside session sh/MyProj/work-1; open a new tab"
        );
        assert_eq!(
            nested_refusal(false, Some(""), None),
            "already inside a session; open a new tab"
        );
        assert_eq!(
            nested_refusal(false, None, Some("fork -d")),
            "already inside a session; use fork -d or open a new tab"
        );
        assert_eq!(
            nested_refusal(false, None, Some("resume -d")),
            "already inside a session; use resume -d or open a new tab"
        );
        assert_eq!(
            nested_refusal(false, Some("sh/MyProj/work-1"), Some(DETACHED_LAUNCH)),
            "already inside session sh/MyProj/work-1; use --new -d or open a new tab"
        );

        // On either platform a launch inside a session starts only detached,
        // as `fork -d` and `resume -d` do: one that would attach this terminal
        // is refused and names the detached form; a dry run is not refused.
        struct Inside;
        impl TerminalBackend for Inside {
            fn inside(&self) -> bool {
                true
            }
            fn enclosing_session(&self) -> String {
                "sh/MyProj/work-1".into()
            }
        }
        struct Outside;
        impl TerminalBackend for Outside {}
        let launch = |words: &[&str], dry| {
            let args = words.iter().map(|word| word.to_string()).collect::<Vec<_>>();
            LaunchOptions::parse(&args, dry)
        };
        // What `hgs guide launch` tells agents to run, and shorter forms.
        let id = "0b6f4c9e-3c1d-4b8f-9a35-6f2e2d6f6a10";
        let guide = ["/abs/MyProj", "--new", "-n", "x", "-d", "--launch-id", id];
        let guide = [&guide[..], &["--", "prompt"]].concat();
        let detached: [&[&str]; 3] = [
            &guide,
            &["MyProj", "--new", "-n", "x", "-d"],
            &["MyProj", "-n", "x", "-d"],
        ];
        let without_d = guide.iter().copied().filter(|word| *word != "-d");
        let without_d = without_d.collect::<Vec<_>>();
        let attached: [&[&str]; 3] = [
            &without_d,
            &["MyProj", "--new", "-n", "x"],
            &["MyProj", "-n", "x"],
        ];
        state::backend::with_fake(&Inside, || {
            for words in detached {
                assert!(launch(words, false).unwrap().detached, "{words:?}");
            }
            let options = launch(detached[0], false).unwrap();
            assert!(options.new_only);
            assert_eq!(options.launch_id.as_deref(), Some(id));
            assert_eq!(options.extra, ["prompt"]);
            for words in attached {
                let error = launch(words, false).err().unwrap();
                assert_eq!(error.code, 2, "{words:?}");
                assert_eq!(
                    error.message,
                    nested_refusal(cfg!(unix), Some("sh/MyProj/work-1"), Some(DETACHED_LAUNCH))
                );
                assert!(launch(words, true).is_ok(), "{words:?}");
            }
            // The other launch rules still apply to a detached launch there.
            for words in [
                &["MyProj", "-n", "x", "-d", "--launch-id", id][..],
                &["MyProj", "--new", "-n", "x/y", "-d"],
                &["MyProj", "--new", "-c", "-d"],
            ] {
                assert_eq!(launch(words, false).err().unwrap().code, 1, "{words:?}");
            }
            // Attaching names no detached form.
            let error = nested_guard(false, None).err().unwrap();
            assert_eq!(error.code, 2);
            assert_eq!(
                error.message,
                nested_refusal(cfg!(unix), Some("sh/MyProj/work-1"), None)
            );
            assert!(nested_guard(true, None).is_ok());
        });
        state::backend::with_fake(&Outside, || {
            for words in detached.into_iter().chain(attached) {
                assert!(launch(words, false).is_ok(), "{words:?}");
            }
            assert!(nested_guard(false, None).is_ok());
        });
    }

    #[test]
    fn crashes_and_stops_of_a_resume_are_final_and_quick_failures_start_fresh() {
        // A quick ordinary failure means nothing to resume.
        assert!(!resume_stands(1, 0, 5, false));
        assert!(!resume_stands(127, 4, 5, false));
        // Success, a run long enough to have resumed, a signal or crash.
        assert!(resume_stands(0, 0, 5, false));
        assert!(resume_stands(1, 5, 5, false));
        assert!(resume_stands(130, 0, 5, false));
        // Windows: Ctrl+Break or a closed console (STATUS_CONTROL_C_EXIT), an
        // access violation, a missing DLL (spec D9) all read as signals.
        for status in [0xC000_013A_u32, 0xC000_0005, 0xC000_0135] {
            let rc = platform::ntstatus_exit(status).exit_code();
            assert!(rc >= 128, "{status:#x}");
            assert!(resume_stands(rc, 0, 5, false), "{status:#x}");
        }
        // exit(-1) stays an ordinary failure.
        let rc = platform::ntstatus_exit(u32::MAX).exit_code();
        assert_eq!(rc, -1);
        assert!(!resume_stands(rc, 0, 5, false));
        // A paused agent that exits with an ordinary failure was still stopped.
        assert!(resume_stands(1, 0, 5, true));
    }

    /// zerus-3u5yu (3): the service says it resolves a window Route's kept
    /// fields, so an older one can be told apart before a plan is staged.
    #[test]
    fn usage_advertises_the_team_placement_marker() {
        let marker = zerus_client_core::desktop::team_person_actions::PLACEMENT_MARKER;
        assert!(USAGE.lines().any(|line| line.trim() == marker));
    }

    /// zerus-63rru.199 (B4): the service says it reads a new task's role and
    /// pipeline, so the window can tell an older one apart before staging.
    #[test]
    fn usage_advertises_the_new_task_route_marker() {
        let marker = zerus_client_core::desktop::team_person_actions::NEW_TASK_ROUTE_MARKER;
        assert!(USAGE.lines().any(|line| line.trim() == marker));
        assert!(!usage_text(false).lines().any(|line| line.trim() == marker));
    }

    #[test]
    fn usage_names_tmux_only_where_it_hosts_the_sessions() {
        // Unix keeps tmux's text byte for byte, capability markers included.
        assert_eq!(usage_text(true), USAGE);
        let clone_marker = zerus_client_core::desktop::creation_clone::HELP_MARKER;
        assert!(USAGE.lines().any(|line| line.trim() == clone_marker));
        let worktree_marker = zerus_client_core::desktop::creation_worktree::HELP_MARKER;
        assert!(USAGE.lines().any(|line| line.trim() == worktree_marker));
        let launch_marker = zerus_client_core::desktop::creation_launch::HELP_MARKER;
        assert!(USAGE.lines().any(|line| line.trim() == launch_marker));
        let message_marker = zerus_client_core::desktop::task_message::HELP_MARKER;
        assert!(USAGE.lines().any(|line| line.trim() == message_marker));
        let task_marker = zerus_client_core::desktop::task_start_reconcile::HELP_MARKER;
        assert!(USAGE.lines().any(|line| line.trim() == task_marker));
        let send_marker = zerus_client_core::desktop::deferred_send::HELP_MARKER;
        assert!(USAGE.lines().any(|line| line.trim() == send_marker));
        let route_marker = zerus_client_core::desktop::question_route::HELP_MARKER;
        assert!(USAGE.lines().any(|line| line.trim() == route_marker));
        let answer_marker = zerus_client_core::desktop::deferred_answer::HELP_MARKER;
        assert!(USAGE.lines().any(|line| line.trim() == answer_marker));
        let teams_person = zerus_client_core::desktop::team_person::HELP_MARKER;
        assert!(USAGE.lines().any(|line| line.trim() == teams_person));
        let teams_person_actions = zerus_client_core::desktop::team_person_actions::HELP_MARKER;
        assert!(USAGE.lines().any(|line| line.trim() == teams_person_actions));
        let phase_marker = zerus_client_core::desktop::deferred_answer::UPDATE_PHASE_MARKER;
        assert!(USAGE.lines().any(|line| line.trim() == phase_marker));
        let compact_marker = zerus_client_core::desktop::compact_to_send::HELP_MARKER;
        assert!(USAGE.lines().any(|line| line.trim() == compact_marker));
        let resume_marker = zerus_client_core::desktop::session_resume::HELP_MARKER;
        assert!(USAGE.lines().any(|line| line.trim() == resume_marker));
        let observe_marker = zerus_client_core::desktop::session_resume::OBSERVE_MARKER;
        assert!(USAGE.lines().any(|line| line.trim() == observe_marker));
        // Windows has no `hgs paste`, `hgs clip` or `hgs notify`, no Ctrl+V
        // that pulls a peer's image.
        // Its dry runs print the host's requests; every other line stays as is.
        let neutral = usage_text(false);
        assert!(!neutral.contains("tmux"), "{neutral}");
        assert!(!neutral.contains("Ctrl+V"), "{neutral}");
        assert!(!neutral.contains("worktrees program-"), "{neutral}");
        for marker in [zerus_client_core::worktree_programs::custody::HELP_MARKER, zerus_client_core::worktree_programs::presentation::HELP_MARKER, zerus_client_core::worktree_programs::stop::HELP_MARKER, zerus_client_core::worktree_programs::cleanup::HELP_MARKER] {
            assert!(USAGE.lines().any(|line| line.trim() == marker));
            assert!(!neutral.lines().any(|line| line.trim() == marker));
        }
        assert!(neutral.lines().any(|line| line.trim() == clone_marker));
        assert!(neutral.lines().any(|line| line.trim() == worktree_marker));
        assert!(!neutral.lines().any(|line| line.trim() == task_marker));
        assert!(neutral.lines().any(|line| line.trim() == send_marker));
        assert!(neutral.lines().any(|line| line.trim() == answer_marker));
        assert!(!neutral.lines().any(|line| line.trim() == teams_person));
        assert!(!neutral.lines().any(|line| line.trim() == teams_person_actions));
        assert!(neutral.lines().any(|line| line.trim() == phase_marker));
        assert!(neutral.lines().any(|line| line.trim() == compact_marker));
        assert_eq!(
            neutral,
            USAGE
                .replace(
                    "       hgs paste <session> <pane> [client]   the tmux C-v binding; not for hand use\n",
                    ""
                )
                .replace(
                    "       hgs clip                       PNG from this box's clipboard to stdout (rc 1: no image)\n",
                    ""
                )
                .replace(
                    "       hgs notify [--bell] <session> [text]   event for the tray (no tray = no-op)\n",
                    ""
                )
                .replace(
                    "       Desktop Teams Person ABI: desktop-team-person-v1\n",
                    ""
                )
                .replace(
                    "       Desktop Teams Person actions ABI: desktop-team-person-actions-v2\n",
                    ""
                )
                .replace(
                    "       Desktop Teams Person placement fields: desktop-team-person-placement-v1\n",
                    ""
                )
                .replace(
                    "       Desktop Teams Person new task route fields: desktop-team-person-new-task-route-v1\n",
                    ""
                )
                .replace(
                    "       Desktop Teams lead contact: desktop-team-lead-contact-v1\n",
                    ""
                )
                .replace(
                    "       Desktop task start reconcile ABI: desktop-task-start-reconcile-v1\n",
                    ""
                )
                .replace("       hgs [@host] worktrees program-holder --json   bounded read-only native checkout custody (stdin)\n", "")
                .replace("       Worktree program custody ABI: worktree-program-custody-v1\n", "")
                .replace("       Worktree program presentation ABI: worktree-program-presentation-v1\n", "")
                .replace("       hgs worktrees program-stop --json   original native-confirmed program stop (private stdin)\n", "")
                .replace("       hgs worktrees program-stop-status --json   original result only, never replay (stdin)\n", "")
                .replace("       Worktree program stop ABI: worktree-program-stop-v1\n", "")
                .replace("       hgs worktrees program-cleanup --json   original live Remove continuation (private stdin)\n", "")
                .replace("       hgs worktrees program-cleanup-status --json   original removal result only (stdin)\n", "")
                .replace("       Worktree program cleanup ABI: worktree-program-cleanup-v1\n", "")
                .replace(
                    "  --dry-run  print the tmux/ssh command\n",
                    "  --dry-run  print the session-host/ssh command\n"
                )
                .replace(
                    "Ctrl+V in a session attached from a peer pulls the image from that box's clipboard.\n",
                    ""
                )
        );
    }

    #[test]
    fn new_exact_resume_preserves_the_whitewh_contract() {
        let id = "11111111-2222-4333-8444-555555555555";
        for flag in ["-c", "--resume", "--continue"] {
            let args = ["--new", flag, id, "-n", "exact-new"].map(String::from);
            let parsed = LaunchOptions::parse(&args, true).unwrap();
            assert!(parsed.new_only && parsed.resume);
            assert_eq!(parsed.resume_id.as_deref(), Some(id));
            assert_eq!(parsed.tag, "exact-new");
        }
        let args = vec![format!("--resume={id}"), "--new".into()];
        assert_eq!(LaunchOptions::parse(&args, true).unwrap().resume_id.as_deref(), Some(id));
    }

    #[test]
    fn new_session_refuses_ambiguous_resume_and_fresh() {
        for args in [["--new", "-c"], ["--new", "--resume"], ["--new", "--fresh"]] {
            assert!(LaunchOptions::parse(&args.map(String::from), true).is_err());
        }
        let args = ["--new", "-c", "11111111-2222-4333-8444-555555555555", "--fresh"].map(String::from);
        assert!(LaunchOptions::parse(&args, true).is_err());
    }

    #[test]
    fn desktop_help_matches_each_platform_executor() {
        let marker = zerus_client_core::desktop::creation_worktree::HELP_MARKER;
        let message = zerus_client_core::desktop::task_message::HELP_MARKER;
        let references = zerus_client_core::desktop::task_message::REFERENCE_HELP_MARKER;
        let review = zerus_client_core::desktop::task_message::review::HELP_MARKER;
        let send = zerus_client_core::desktop::deferred_send::HELP_MARKER;
        let route = zerus_client_core::desktop::question_route::HELP_MARKER;
        let answer = zerus_client_core::desktop::deferred_answer::HELP_MARKER;
        let phase = zerus_client_core::desktop::deferred_answer::UPDATE_PHASE_MARKER;
        let compact = zerus_client_core::desktop::compact_to_send::HELP_MARKER;
        let resume = zerus_client_core::desktop::session_resume::HELP_MARKER;
        let observe = zerus_client_core::desktop::session_resume::OBSERVE_MARKER;
        let clone = zerus_client_core::desktop::creation_clone::HELP_MARKER;
        let check_delivery = "desktop-claude-outbox-status-v1";
        let linux = advertised(usage_text(true), "linux");
        assert_eq!(linux, USAGE);
        assert!(linux.lines().any(|line| line.trim() == check_delivery));
        let mac = advertised(usage_text(true), "macos");
        let windows = advertised(usage_text(false), "windows");
        assert!(mac.lines().any(|line| line.trim() == check_delivery));
        assert!(!windows.lines().any(|line| line.trim() == check_delivery));
        for usage in [&mac, &windows] {
            assert!(usage.lines().any(|line| line.trim() == "delivery-receipt-v1"));
        }
        assert!(mac.lines().any(|line| line.trim() == marker));
        for original in [marker, send, route, answer, phase, compact, resume, observe] {
            for usage in [&mac, &windows] {
                assert!(usage.lines().any(|line| line.trim() == original), "{original}");
            }
        }
        for original in [message, references, review, clone, zerus_client_core::desktop::creation_launch::HELP_MARKER] {
            assert!(mac.lines().any(|line| line.trim() == original));
            assert!(windows.lines().any(|line| line.trim() == original));
        }
        assert_eq!(mac, USAGE);
        assert!(help_text().lines().any(|line| line.trim() == marker));
        assert_eq!(
            help_text().lines().any(|line| line.trim() == check_delivery),
            cfg!(any(target_os = "linux", target_os = "macos"))
        );
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    #[test]
    fn closed_claude_outbox_status_refuses_before_reading_on_unsupported_hosts() {
        for args in [
            vec!["__state", "delivery", "claude-outbox-status"],
            vec!["__state", "delivery", "claude-outbox-status", "claude/example/original", "--json"],
        ] {
            let error = dispatch_normal(args.into_iter().map(str::to_owned).collect()).unwrap_err();
            assert_eq!(error.code, 1);
            assert_eq!(error.message, "Claude outbox status is supported only on Linux and macOS");
        }
    }

    #[test]
    fn usage_lists_opencode_effort_and_the_explicit_service_start() {
        let usage = usage_text(true);
        // `--effort` is an OpenCode launch option that hgs refuses without
        // `--model` or with an empty value; omitting it keeps the model's default.
        assert!(usage.contains(
            "\n  --effort VARIANT   OpenCode or DeepSeek effort; needs --model, one of that model's effort_options (omit for the model's default)\n"
        ), "{usage}");
        // The only explicit start of the shared service; inspection never starts it.
        assert!(usage.contains(
            "\n       hgs [@host] account start native-opencode   start the shared OpenCode service if none runs; inspection never starts it\n"
        ), "{usage}");
        // Clients look for these commands before offering stars and All models.
        assert!(usage.contains(
            "\n       hgs [@host] account favorite native-opencode --model PROVIDER/MODEL --favorite on|off --request-id UUID   star an OpenCode model on that computer\n"
        ), "{usage}");
        assert!(usage.contains(
            "\n       hgs [@host] account models native-opencode [--location DIR]   every OpenCode model of that computer and folder as JSON; never starts OpenCode\n"
        ), "{usage}");
    }

    #[test]
    fn usage_lists_the_usage_key_inspection() {
        let usage = usage_text(true);
        // The inspection of the saved key's limits sits beside the session inspection.
        assert!(usage.contains(
            "\n       hgs [@host] account inspect --usage-key zai [--refresh]   the plan's limits of the saved usage key\n"
        ), "{usage}");
    }

    #[test]
    fn unix_only_commands_are_refused_elsewhere_instead_of_launched() {
        for command in ["notify", "clip", "paste"] {
            // Unix dispatches them as before.
            assert!(unix_only(command, true).is_ok(), "{command}");
            // Windows refuses each with exit code 2 before the launch arm.
            let error = unix_only(command, false).unwrap_err();
            assert_eq!(error.code, 2);
            assert_eq!(
                error.message,
                format!("{command} is not supported on Windows")
            );
        }
        // Any other word stays a command or a program to launch.
        for command in ["claude", "sh", "ls", "clipboard", "pastes", "notify-send"] {
            assert!(unix_only(command, false).is_ok(), "{command}");
            assert!(unix_only(command, true).is_ok(), "{command}");
        }
    }

    #[test]
    fn an_existing_attach_names_tmux_only_where_it_hosts_the_sessions() {
        // A session ID in another form than `$N` is refused before attaching.
        use state::backend::PaneInfo;
        struct Answers;
        impl TerminalBackend for Answers {
            fn probe(&self, _target: Target, _fields: &[PaneField]) -> Option<PaneInfo> {
                Some(PaneInfo::new("@1\trun-1\n".into()))
            }
        }
        let config = Config {
            home: String::new(),
            dir: PathBuf::new(),
            state: PathBuf::new(),
            selves: Vec::new(),
            peers: Vec::new(),
            base_peers: Vec::new(),
            peers_from_environment: false,
            machines: Default::default(),
            tab: false,
            tab_colors: String::new(),
        };
        let args = ["claude/MyProj/work-1", "--existing"].map(String::from);
        let error =
            state::backend::with_fake(&Answers, || attach_command(&config, &args, "local", false))
                .unwrap_err();
        assert_eq!(error.code, 1);
        assert_eq!(error.message, state::backend::INVALID_SESSION_ID.text());
    }

    /// A session reference's verified hop is a route to another computer
    /// too: a person-only command is refused there for an agent before any
    /// ssh, and the person's goes on (zerus-ppd26.12). The person's path is
    /// also subject to the real-ancestry refusal person_only_forwarding
    /// applies (zerus-m7b08): below a marked agent it refuses even a cleared
    /// caller marker, so the test branches on the real ancestry instead of
    /// assuming a clean process tree and stays deterministic in any
    /// environment.
    #[test]
    fn a_reference_hop_checks_person_only_commands_before_ssh() {
        let config = Config {
            home: String::new(),
            dir: PathBuf::new(),
            state: PathBuf::new(),
            selves: vec!["local".into()],
            peers: vec!["peer".into()],
            base_peers: Vec::new(),
            peers_from_environment: false,
            machines: Default::default(),
            tab: false,
            tab_colors: String::new(),
        };
        let machine = Some("55555555-5555-4555-8555-555555555555");
        let args = ["zerus://session".to_owned(), "--json".to_owned()];
        // The person's path carries the real-ancestry refusal
        // (zerus-m7b08) where person_only_forwarding applies it: below a
        // marked agent it refuses even a cleared caller marker, before any
        // ssh. Branch on the actual refusal once, so the test is
        // deterministic in a clean tree and in an agent's process tree.
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let below_agent = crate::tasks::person::check().is_err();
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        let below_agent = false;
        for command in PERSON_ONLY_FORWARDED {
            TEST_AGENT.with(|agent| agent.set(Some(true)));
            let refused = remote_via(&config, "peer", command, &args, true, machine).unwrap_err();
            assert_eq!(refused.code, 1, "{command}");
            assert!(
                refused.message.contains("would act as the person"),
                "{command}: {}",
                refused.message
            );
            TEST_AGENT.with(|agent| agent.set(Some(false)));
            let forwarded = remote_via(&config, "peer", command, &args, true, machine);
            if below_agent {
                assert_eq!(forwarded.unwrap_err().code, 1, "{command}");
            } else {
                assert_eq!(forwarded.unwrap(), 0, "{command}");
            }
        }
        TEST_AGENT.with(|agent| agent.set(None));
    }

    /// WhiteWh fork: a team member on another computer still reports, asks and
    /// reads its attempt on the lead's computer; every other team operation of
    /// an agent stays refused there.
    #[test]
    fn a_member_on_another_computer_reports_asks_and_reads_its_attempt() {
        let args = |words: &[&str]| words.iter().map(|word| word.to_string()).collect::<Vec<_>>();
        TEST_AGENT.with(|agent| agent.set(Some(true)));
        for op in ["report", "ask", "current"] {
            assert!(person_only_forwarding("team", &args(&[op, "--json"])).is_ok(), "{op}");
        }
        for words in [&["accept", "--json"][..], &["report"], &["status", "--json"], &["report", "--json", "extra"]] {
            let refused = person_only_forwarding("team", &args(words)).unwrap_err();
            assert!(refused.message.contains("would act as the person"), "{words:?}");
        }
        TEST_AGENT.with(|agent| agent.set(None));
        assert!(member_team_input(br#"{"attempt":"a1","text":"done"}"#).is_ok());
        assert!(member_team_input(br#"{"attempt":"a1","by":"human"}"#).is_err(), "never as the person");
        assert!(member_team_input(br#"{"text":"done"}"#).is_err(), "an attempt is named");
        assert!(member_team_input(br#"{"attempt":"  "}"#).is_err());
        assert!(member_team_input(b"[1]").is_err());
    }

    /// WhiteWh fork: only a launch that never attaches a terminal here may go
    /// through a Windows peer's channel.
    #[test]
    fn only_a_detached_launch_uses_the_channel() {
        let args = |words: &[&str]| words.iter().map(|word| word.to_string()).collect::<Vec<_>>();
        assert!(channel_launch("claude", &args(&["/w", "--new", "-d", "--", "Ready.\nrules"])));
        assert!(!channel_launch("claude", &args(&["/w", "--new", "--", "-d"])), "an agent's -d is not hgs's");
        assert!(channel_launch("dsh", &args(&["/w", "--new"])));
        assert!(!channel_launch("send", &args(&["s", "-d"])));
    }
}
