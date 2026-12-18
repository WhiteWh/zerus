//! Compact view rows projected from `hgs ls --json --local` session rows.
//!
//! The presentation follows the Qt client (`tray/src/SessionPresentation.h`,
//! `SessionsWindowRows.cpp`) for everything that does not depend on the clock:
//! a countdown, an elapsed time or a scheduled run's time of day are left to the
//! view, which gets the timestamps it needs. Unknown fields are ignored and
//! missing ones default, so a newer or older `hgs` never fails a row.
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

/// The longest `summary`, in characters; longer text ends with an ellipsis.
pub const SUMMARY_CHARS: usize = 240;

/// One session card.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ViewRow {
    /// Native service catalog provenance, retained only inside the frontend's
    /// existing mirror. Renderer JSON and cached rows cannot supply it.
    #[serde(skip)]
    pub catalog_source: Option<(String, u64, u64)>,
    /// The session's full name, its identity in `hgs` commands.
    pub name: String,
    /// The card title: the tag, else the name after its project, else the project.
    pub title: String,
    /// Qt's full project / tag title (`SessionPresentation.h:196-203`),
    /// projected before the original tag and project fields are lost.
    #[serde(default)]
    pub display_title: String,
    /// `claude`, `codex`, `kimi`, `deepseek`, `opencode`, `agy`, `sh` or what `hgs` reports.
    pub agent: String,
    /// Native backend identifier (`"agy"` for legacy retired ACP records; empty for PTY sessions).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub backend: String,
    /// Recorded account binding from the listing, never the host's current default.
    pub account_provider: String,
    pub account_id: String,
    pub account_home: String,
    pub account_binding_reported: bool,
    /// The presentation status: `attention`, `error`, `working`, `background`,
    /// `waiting`, `scheduled`, `ready`, `paused`, `starting` or `ended`. A computer
    /// that is not live shows its rows as offline; the view applies that.
    pub status: String,
    /// The status caption the Qt client shows, without clock-dependent parts.
    pub caption: String,
    /// The raw phase (`idle`, `working`, `tool`, `approval`, `input`, `error`,
    /// `interrupted`, `compacting`, `starting`, ...), None when unknown.
    pub phase: Option<String>,
    /// A provider refusal belongs to a request, independently of process health.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_refusal: Option<String>,
    /// Time of this exact refusal. A later failure remains current.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_refusal_at: Option<f64>,
    /// Why the session needs attention: `approval` or `question`; None when it
    /// does not, or for other reasons (an error that needs action, a subagent).
    pub attention: Option<String>,
    /// A reply the person has not read (shared read marks of this computer).
    pub unread: bool,
    /// The preferences are valid and mute this conversation.
    pub muted: bool,
    /// The row's `notification_preferences` pass the Qt validation
    /// (`SessionNotifications::valid`).
    pub shared_notifications: bool,
    /// The revision of valid preferences.
    pub notification_revision: Option<i64>,
    /// Qt's `notificationPreferencesError`: a listing named the confirmed
    /// revision with other preferences (`FleetState.cpp:112-117`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notification_error: Option<String>,
    /// Task 315: muted only by the desktop's team default (Qt's `teamMuted`,
    /// `team_mutes`): a member other than the lead of a listed team that is
    /// not archived, whose session made no choice of its own.
    #[serde(skip_serializing_if = "is_false")]
    pub team_muted: bool,
    /// `created`, truncated to whole seconds.
    pub created: i64,
    /// Qt-compatible exact/fallback row-density hashes, filled only with the
    /// configured host identity. Unknown raw command identity leaves them absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compact_keys: Option<[String; 2]>,
    /// The compact JSON the attention marks compare (`attentionFingerprint`).
    pub attention_fingerprint: String,
    /// The session needs the person's action (approval, input, error, recovery).
    pub needs_action: bool,
    /// `SessionInfo::needsAttention` (`tray/src/HgsClient.h:107-108`) from
    /// this listing's facts alone, before this device's marks: a request not
    /// acknowledged by the host, or a finished unread reply. Children do not
    /// count (Qt's tray and machine cards); `store/marks.ts` and the menu
    /// bar's overlay apply the marks on top ([`attention_needed`]).
    pub needs_attention: bool,
    /// A subagent asks while the session runs (`SessionPresentation::needsAttention`,
    /// `SessionPresentation.h:283-291`), before an acknowledgement: what
    /// Qt's window adds to `needs_attention` for its lists and counts.
    pub child_attention: bool,
    /// `status` and `caption` with the attention acknowledged.
    pub acknowledged_status: String,
    pub acknowledged_caption: String,
    /// A finished reply of a live conversation; the marks decide whether it is unread.
    pub unread_candidate: bool,
    /// The computer as the client names it: the peer's alias, or this
    /// computer's host name. Filled by the catalog state.
    pub machine: String,
    pub project: String,
    /// The folder people know the checkout by (a linked worktree names its
    /// main checkout).
    pub folder: String,
    /// The branch, `detached HEAD`, or None outside Git.
    pub branch: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    /// The current action (line 3 of the card), empty when the status says it all.
    pub summary: String,
    /// The last hook event, seconds since the Unix epoch.
    pub updated_at: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub advisor_binding_id: Option<String>,
    /// Display join for the saved Advisor. Actions still read the binding.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub advisor_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub advisor_conversation: Option<String>,
    /// The host's Keep cache warm state (`keep_warm` of the listing), as reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep_warm: Option<Value>,
    /// The host's per-child switch of the owner-approved question route
    /// (`question_routing` of the listing, zerus-sa9qn.32): exactly
    /// `send_to_parent` and its `revision`; None when the host does not say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question_routing: Option<Value>,
    /// When an archived row was archived (epoch seconds).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<f64>,
    /// When the current turn, compaction or background job started, for the
    /// Working clock.
    pub turn_started: Option<f64>,
    /// The creation that launched this session (HgsClient.cpp:184).
    pub launch_id: Option<String>,
    /// Display metadata for a live terminal. Never a run or permission identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discovered_terminal: Option<crate::untracked_shell::Observation>,
    pub run_id: Option<String>,
    pub conversation_id: Option<String>,
    /// The durable session ID the listing reports, when canonical
    /// (zerus-ucck P1). Explicit desktop actions on this row's run select the
    /// session by it as well (`session_selector`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub favorite: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub favorite_revision: Option<i64>,
    /// The session that launched or adopted this one (zerus-sa9qn.2), when the
    /// listing reports a well-formed link. Presentation and attention routing
    /// only; it never authorizes an action.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<ParentLink>,
    /// A supervised child (zerus-sa9qn.3): its computer lists its parent as
    /// running there, and it holds no request only the person can answer
    /// (`human_request`: an approval, folder or hook trust, signing in). Its
    /// replies, questions, errors and exits are the parent's to handle, so
    /// they draw no attention, as for a muted session; its state is unchanged.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub quiet: bool,
    /// The raw `state` (`running`, `paused`, `stopped`, `archived`, ...);
    /// `running` when the row lists none (a live session).
    pub state: String,
    /// Task 175: the shared session state (working, build, user, deps, cooling,
    /// cold, stopped). Left out of the wire when hgs sent none, so the shared
    /// row fixtures stay as they are.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub session_state: String,
    /// Task 195: what the host says about that state (`state_reason`), the
    /// build the session waits for (`build`), its idle clock (`last_active`,
    /// `reply_at`) and the prompt cache's lifetime (`cache_ttl`): the facts the
    /// card turns into its badge and third line (`SessionStates::facts`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state_reason: Option<StateReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<BuildFact>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_active: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_at: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_ttl: Option<CacheTtl>,
    /// `process_work.services`: what the session runs apart from its jobs
    /// (never Background work), and `process_work.command` of its jobs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub services: Vec<ServiceFact>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub background_command: String,
    /// Task 175: the team that owns this session, and whether it is its lead.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub team_id: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub team_lead: bool,
    /// Task 244: hgs's `reply_team_notice`: only the team's pastes opened the
    /// reply's turn (a lead whose notices are not Full does not mark it unread).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reply_team_notice: bool,
    /// A child/forked session is never a row of its own.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub subagent: bool,
    pub tracked: bool,
    pub resumable: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub startup_retry_available: bool,
    pub activity: String,
    pub process_state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub native_readiness: Option<crate::desktop::verified_send::Readiness>,
    /// `process_work.count`, -1 when unknown.
    pub background: i64,
    /// Listed optional-question count for the card, None while unknown. Catalog
    /// state keeps the last known count of the same session and conversation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub optional_question_count: Option<i64>,
    pub archive_id: Option<String>,
    /// Native children in the listing, capped and keyed by their exact agent ID.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub subagents: BTreeMap<String, Value>,
    /// Whether grouped child counts are complete (`SessionRows::inactiveChild`).
    #[serde(skip_serializing_if = "is_false")]
    pub subagent_counts_complete: bool,
    /// The latest reply and the attention it raised, for marking them read.
    pub reply_id: Option<String>,
    pub attention_signature: Option<String>,
    /// The row has the key `attention_signature`: its computer shares read marks.
    pub shared_read: bool,
    /// The read mark of this conversation, None when it belongs to another one.
    pub read_reply_id: Option<String>,
    pub read_attention_signature: Option<String>,
    /// Device-local retained queue overlays, supplied only at the IPC boundary.
    /// These never assert that the host has applied a shared read mark.
    #[serde(skip_deserializing, skip_serializing_if = "is_false")]
    pub local_read_reply: bool,
    #[serde(skip_deserializing, skip_serializing_if = "is_false")]
    pub local_read_attention: bool,
    /// The operations the computer reports as allowed, None when it reports none.
    pub allowed_actions: Option<Vec<String>>,
    pub action_reasons: BTreeMap<String, String>,
    /// This archive can check the original native restore of its exact conversation.
    #[serde(skip_serializing_if = "is_false")]
    pub restore_pending: bool,
    /// The raw working directory (`folder` is the name people know it by).
    pub cwd: String,
    /// The canonical working directory (`cwd_canonical`), empty when the row
    /// has none, and then not sent. New session's prefill opens on it.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub cwd_canonical: String,
    /// The checkout's root (`git_root`), empty outside Git. The worktree
    /// picker counts sessions by it.
    pub git_root: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub git_metadata_state: String,
    #[serde(skip_serializing_if = "is_false")]
    pub git_detached: bool,
    /// Linked checkout name from the existing Git worktree metadata. Main
    /// checkouts and rows without verified metadata leave the chip absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worktree: Option<String>,
    /// False excludes folder removal only after an available native Git read;
    /// unavailable or unreported metadata still needs inspection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_worktree: Option<bool>,
    /// The row's `terminal_supported`, else true unless the agent is
    /// `dsh` or `opencode` (`HgsClient.cpp:217`).
    pub terminal_supported: bool,
    /// The row has a boolean `terminal_supported`.
    pub terminal_reported: bool,
    pub terminal_attach_supported: bool,
    /// The row has a boolean `terminal_attach_supported`.
    pub terminal_attach_reported: bool,
    /// The row's `bulk_lifecycle_supported`, else true unless the agent is
    /// `opencode` (`HgsClient.cpp:218`).
    #[serde(default)]
    pub bulk_lifecycle_supported: bool,
    /// What the menu bar and notifications read; never sent to the frontend.
    #[serde(skip)]
    pub notify: NotifyFacts,
}

/// `state_reason`: the kind and the text the state card shows as its reason.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StateReason {
    pub kind: String,
    pub text: String,
}

/// `build`: the `hgs run` or `hgs team run` build the session waits for.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BuildFact {
    pub label: String,
    pub command: String,
    pub since: f64,
}

/// `cache_ttl`: the prompt cache's lifetime in seconds and whether it is kept warm.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CacheTtl {
    pub seconds: f64,
    pub kept_warm: bool,
}

/// One entry of `process_work.services`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ServiceFact {
    pub name: String,
    pub command: String,
    pub since: f64,
}

/// What the menu bar and attention notifications read beyond the card,
/// with Qt's field rules (`tray/src/HgsClient.cpp:155-260`). It is never
/// serialized: the frontend does not receive it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NotifyFacts {
    /// `attached > 0`: a terminal client is attached (`TrayMenu.cpp:30` shows "● ").
    pub attached: bool,
    /// First listed terminal client's TTY, retained only while attached.
    /// Native menus capture this value; peer TTYs never select a local tab.
    pub client_tty: String,
    /// `SessionInfo::needsAction` (`tray/src/HgsClient.h:109-116`).
    pub needs_action: bool,
    /// The host's read mark names the current attention signature. The
    /// menu bar's marks overlay replaces it with this device's answer
    /// (`attentionAcknowledged`, `FleetState::updateUnread`).
    pub acknowledged: bool,
    /// The raw `cmd` (`dsh` stays `dsh`): conversation keys use it.
    pub cmd: String,
    pub created: i64,
    pub attention_id: String,
    /// `attention_started`, 0 when absent.
    pub attention_started: f64,
    /// `recovery.reason`.
    pub recovery_reason: String,
    pub activity_detail: String,
    /// The unread reply before a reply in progress hides it (`unreadReply`).
    /// The marks overlay replaces it with this device's answer.
    pub unread_reply: bool,
    /// This device's Review later mark (`reviewLater`); only the marks
    /// overlay sets it.
    pub review_later: bool,
    pub reply_scheduled: bool,
    /// Task 244: hgs's `reply_team_notice`: only Zerus's team pastes opened
    /// the reply's turn; a lead whose notices are not Full never notifies it.
    pub reply_team_notice: bool,
    /// `schedules.recurring`, -1 when unknown.
    pub recurring_schedules: i64,
    /// `process_work.count`, -1 when unknown.
    pub background: i64,
    pub subagents_active: i64,
    /// A valid coordination wait of this run and conversation.
    pub coordination_wait: bool,
    pub conversation_state: String,
    pub subagent_source: String,
    /// Children in `approval`, `input` or `attention`, by ID.
    pub children: Vec<ChildFacts>,
    /// Host-confirmed notification preferences, when valid (`SessionNotifications::valid`).
    pub preferences: Option<Preferences>,
    /// The row has `optional_questions`.
    pub optional_reported: bool,
    /// Its whole non-negative count, -1 when unknown.
    pub optional_count: i64,
    pub optional_ids: Vec<String>,
}

/// A child that asks (`SessionNotifications::childPhase`, `childRequest`, `childStarted`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ChildFacts {
    pub id: String,
    pub label: String,
    pub phase: String,
    pub request: String,
    pub started: Option<f64>,
}

/// A child's parent session as the child's computer lists it (`parent` in
/// `hgs ls --json`): the parent's machine and durable session ID, hints to
/// match an older parent record and to name it, and its state in that same
/// listing (`live`, `saved`, `archived` or `missing`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ParentLink {
    pub machine: String,
    pub session_id: String,
    pub name: String,
    pub conversation_id: String,
    pub run_id: String,
    /// How the link arose: `launch`, `adopt` or `manual` (`forwarded` for
    /// another computer's claim). A launch alone means only "started by", not
    /// a dependence, and the list does not nest it (task 467); a record
    /// without one keeps the old nesting.
    pub source: String,
    pub state: String,
    /// When the link was recorded (launch or adoption), Unix seconds; 0 unknown.
    pub at: i64,
}

impl ParentLink {
    fn from_row(row: &Value) -> Option<Self> {
        let link = row.get("parent")?.as_object()?;
        let field = |key: &str| {
            link.get(key)
                .and_then(Value::as_str)
                .filter(|s| s.len() <= 512 && !s.chars().any(char::is_control))
                .unwrap_or("")
                .to_owned()
        };
        let parent = Self {
            machine: field("machine"),
            session_id: field("session_id"),
            name: field("name"),
            conversation_id: field("conversation_id"),
            run_id: field("run_id"),
            source: field("source"),
            state: field("state"),
            at: link
                .get("at")
                .and_then(Value::as_i64)
                .filter(|at| *at > 0)
                .unwrap_or(0),
        };
        let identity = crate::creation::canonical_uuid(&parent.session_id)
            || (parent.session_id.is_empty() && !parent.conversation_id.is_empty());
        (crate::creation::canonical_uuid(&parent.machine) && identity && !parent.name.is_empty())
            .then_some(parent)
    }

    /// The child's computer verified this parent running there.
    pub fn live(&self) -> bool {
        self.state == "live"
    }
}

/// Valid shared notification preferences: muted, and the suppressed baseline.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Preferences {
    pub muted: bool,
    pub suppressed: Value,
}

impl Preferences {
    /// Equal as Qt compares preference objects (`QJsonObject ==`):
    /// numbers by value, so a baseline's `12` equals `12.0`.
    pub fn same(&self, other: &Preferences) -> bool {
        self.muted == other.muted && json_equal(&self.suppressed, &other.suppressed)
    }
}

/// Qt 6's `QJsonValue ==`: an integer and a double compare as doubles
/// (`12 == 12.0`), two integers exactly; arrays and objects compare their
/// members so.
pub fn json_equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => match (x.as_i64(), y.as_i64()) {
            (Some(x), Some(y)) => x == y,
            _ => x.as_f64() == y.as_f64(),
        },
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(x, y)| json_equal(x, y))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(key, x)| y.get(key).is_some_and(|y| json_equal(x, y)))
        }
        _ => a == b,
    }
}

fn text<'a>(row: &'a Value, field: &str) -> &'a str {
    row.get(field).and_then(Value::as_str).unwrap_or("")
}

fn text_in(map: &Map<String, Value>, field: &str) -> String {
    map.get(field).and_then(Value::as_str).unwrap_or("").to_owned()
}

fn object<'a>(row: &'a Value, field: &str) -> Option<&'a Map<String, Value>> {
    row.get(field).and_then(Value::as_object)
}

fn number(row: &Value, field: &str) -> Option<f64> {
    row.get(field).and_then(Value::as_f64)
}

fn count(row: &Value, field: &str, inner: &str) -> i64 {
    object(row, field)
        .and_then(|value| value.get(inner))
        .and_then(Value::as_i64)
        .unwrap_or(-1)
}

fn some(value: &str) -> Option<String> {
    (!value.is_empty()).then(|| value.to_owned())
}

/// `name.section('/', from)`: the segments from `from` on, joined by `/`.
fn section(name: &str, from: usize) -> &str {
    let mut start = 0;
    for _ in 0..from {
        match name[start..].find('/') {
            Some(at) => start += at + 1,
            None => return "",
        }
    }
    &name[start..]
}

fn segment(name: &str, index: usize) -> &str {
    name.split('/').nth(index).unwrap_or("")
}

fn path_parts(path: &str) -> Vec<&str> {
    path.split(['/', '\\'])
        .filter(|part| !part.is_empty())
        .collect()
}

/// The fields of one row the presentation reads.
pub const PROCESS_UNVERIFIED: &str = "unverified";

/// Legacy rows without a process observation retain their existing meaning.
pub fn process_may_be_live(state: &str) -> bool {
    !matches!(state, "exited" | PROCESS_UNVERIFIED)
}

struct Session<'a> {
    row: &'a Value,
    name: &'a str,
    state: &'a str,
    phase: &'a str,
    activity: &'a str,
    process_state: &'a str,
    conversation_state: &'a str,
    run_id: &'a str,
    conversation_id: &'a str,
    recovery: &'a str,
    tracked: bool,
    background: i64,
    scheduled: i64,
    subagents_active: i64,
}

impl<'a> Session<'a> {
    fn new(row: &'a Value) -> Self {
        let recovery = object(row, "recovery")
            .and_then(|value| value.get("state"))
            .and_then(Value::as_str)
            .unwrap_or("");
        Self {
            row,
            name: text(row, "name"),
            state: row
                .get("state")
                .and_then(Value::as_str)
                .unwrap_or("running"),
            phase: if row["superseded_provider_attention"] == true
                && number(row, "provider_refusal_at").is_some_and(|at| at > 0.0)
                && row["phase"] == "error"
                && row["activity"] == "unknown"
                && !row["provider_error"].is_object()
            {
                "unknown"
            } else {
                text(row, "phase")
            },
            activity: text(row, "activity"),
            process_state: text(row, "process_state"),
            conversation_state: text(row, "conversation_state"),
            run_id: text(row, "run_id"),
            conversation_id: text(row, "conversation_id"),
            recovery,
            tracked: row.get("tracked").and_then(Value::as_bool).unwrap_or(false),
            background: count(row, "process_work", "count"),
            scheduled: count(row, "schedules", "count"),
            subagents_active: row
                .get("subagent_active_count")
                .and_then(Value::as_i64)
                .or_else(|| row.get("subagent_count").and_then(Value::as_i64))
                .unwrap_or(0),
        }
    }

    fn running(&self) -> bool {
        self.state == "running" && process_may_be_live(self.process_state)
    }

    fn error_kind(&self) -> &str {
        object(self.row, "provider_error")
            .and_then(|value| value.get("error_kind"))
            .and_then(Value::as_str)
            .unwrap_or("")
    }

    fn has_provider_error(&self) -> bool {
        object(self.row, "provider_error").is_some_and(|value| !value.is_empty())
    }

    fn needs_action(&self) -> bool {
        let recovering = matches!(self.recovery, "waiting" | "dispatching" | "retrying");
        let kind = self.error_kind();
        self.running()
            && (self.phase == "approval"
                || self.phase == "input"
                || (self.phase == "error"
                    && (!recovering || kind == "quota" || kind == "provider_policy"))
                || matches!(self.recovery, "uncertain" | "blocked" | "exhausted"))
    }

    fn coordination_wait(&self) -> Option<&'a Map<String, Value>> {
        let wait = object(self.row, "coordination_wait")?;
        let count = wait.get("count").and_then(Value::as_f64).unwrap_or(0.0);
        let valid = wait.get("schema").and_then(Value::as_i64) == Some(1)
            && wait.get("status").and_then(Value::as_str) == Some("ok")
            && !self.run_id.is_empty()
            && !self.conversation_id.is_empty()
            && wait.get("run_id").and_then(Value::as_str) == Some(self.run_id)
            && wait.get("conversation_id").and_then(Value::as_str) == Some(self.conversation_id)
            && count > 0.0
            && count <= 1024.0
            && count.fract() == 0.0;
        valid.then_some(wait)
    }

    fn idle(&self) -> bool {
        self.activity == "idle" && self.phase == "idle"
    }

    fn background_idle(&self) -> bool {
        self.idle() && self.background > 0
    }

    fn scheduled_idle(&self) -> bool {
        self.idle() && self.scheduled > 0
    }

    fn waiting_idle(&self) -> bool {
        self.running()
            && self.idle()
            && self.background <= 0
            && self.subagents_active <= 0
            && self.coordination_wait().is_some()
    }

    fn current_activity(&self) -> bool {
        self.running()
            && self.activity != "unknown"
            && !(self.conversation_state == "ended" && self.activity != "idle")
    }

    /// A keep-warm ping is running: the agent works, but not on the person's turn.
    fn keep_warm_turn(&self) -> bool {
        object(self.row, "keep_warm")
            .and_then(|warm| warm.get("turn_active"))
            .and_then(Value::as_bool)
            == Some(true)
    }

    fn reply_in_progress(&self) -> bool {
        !self.keep_warm_turn()
            && self.current_activity()
            && (self.activity == "busy"
                || self.background > 0
                || self.subagents_active > 0
                || (self.idle() && self.coordination_wait().is_some()))
    }

    /// The read mark of this conversation, when the computer shares read state.
    fn read_mark(&self, field: &str) -> &'a str {
        let Some(read) = object(self.row, "read") else {
            return "";
        };
        if self.conversation_id.is_empty()
            || read.get("conversation_id").and_then(Value::as_str) != Some(self.conversation_id)
        {
            return "";
        }
        read.get(field).and_then(Value::as_str).unwrap_or("")
    }

    /// A computer whose `hgs` reports `attention_signature` shares read marks;
    /// an older one keeps them per device (`store/marks.ts` and the menu
    /// bar's overlay, `menubar::read_state`, apply them).
    fn shared_read(&self) -> bool {
        self.row.get("attention_signature").is_some()
    }

    fn attention_acknowledged(&self) -> bool {
        let signature = text(self.row, "attention_signature");
        self.shared_read()
            && !signature.is_empty()
            && signature == self.read_mark("attention_signature")
    }

    fn unread_reply(&self) -> bool {
        let reply = text(self.row, "reply_id");
        self.shared_read()
            && self.state != "archived"
            && !self.conversation_id.is_empty()
            && !reply.is_empty()
            && self.read_mark("reply_id") != reply
    }

    /// A request only the person can answer that this row shows by itself: a
    /// tool or permission approval of the session or of a native subagent
    /// (zerus-dn4ia), a failed sign-in or a required one. The host adds folder
    /// and hook trust, which only its pending questions show.
    fn person_only_request(&self) -> bool {
        let approval = |child: &Value| {
            ["display_state", "state"]
                .iter()
                .any(|key| child.get(*key).and_then(Value::as_str) == Some("approval"))
        };
        self.phase == "approval"
            || self.error_kind() == "authentication"
            || text(self.row, "activity_summary") == "Sign in required"
            || object(self.row, "subagents").is_some_and(|map| map.values().any(approval))
            || self
                .row
                .get("subagent_previews")
                .and_then(Value::as_array)
                .is_some_and(|list| list.iter().any(approval))
    }

    fn child_needs_input(&self) -> bool {
        if text(self.row, "subagent_source") == "hook_profiles" {
            return false;
        }
        let asks = |child: &Value| {
            let state = child
                .get("display_state")
                .and_then(Value::as_str)
                .filter(|state| !state.is_empty())
                .or_else(|| child.get("state").and_then(Value::as_str))
                .unwrap_or("");
            matches!(state, "approval" | "input" | "attention")
        };
        let children = object(self.row, "subagents").is_some_and(|map| map.values().any(asks));
        let previews = self
            .row
            .get("subagent_previews")
            .and_then(Value::as_array)
            .is_some_and(|list| list.iter().any(asks));
        children || previews
    }

    fn provider_failure(&self) -> &'static str {
        match self.error_kind() {
            "session_limit" => "Session limit reached",
            "quota" => "Usage limit reached",
            "rate_limit" => "Rate limit reached",
            "capacity" => "Model at capacity",
            "authentication" => "Sign-in failed",
            "provider_policy" => "Request blocked by provider",
            "context_limit" => "Context limit reached",
            "model_unavailable" => "Model unavailable",
            _ => "Provider error",
        }
    }

    fn waiting_caption(&self) -> &'static str {
        let awaiting_result = self
            .coordination_wait()
            .and_then(|wait| wait.get("items"))
            .and_then(Value::as_array)
            .and_then(|items| items.first())
            .and_then(|item| item.get("state"))
            .and_then(Value::as_str)
            == Some("awaiting_result");
        if awaiting_result {
            "Waiting for result"
        } else {
            "Waiting for acceptance"
        }
    }

    /// The Qt caption (`SessionPresentation::status`) and the status key.
    fn status(&self) -> (&'static str, String) {
        self.status_with(self.attention_acknowledged())
    }

    /// `status` with the attention acknowledged or not.
    fn status_with(&self, acknowledged: bool) -> (&'static str, String) {
        let caption = |key: &'static str, text: &str| (key, text.to_owned());
        if self.state == "archived" {
            return caption("ended", "Archived");
        }
        if self.state == "paused" {
            return caption("paused", "Paused");
        }
        if self.state == "stopped" {
            return caption("paused", "Stopped");
        }
        if self.process_state == "exited" {
            return caption("ended", "Agent exited");
        }
        if self.process_state == PROCESS_UNVERIFIED {
            return caption("error", "Session availability unverified");
        }
        if !self.tracked && self.activity.is_empty() {
            return caption("ready", "Not tracked");
        }
        let attention = |text: &str| {
            if acknowledged {
                ("ready", text.to_owned())
            } else {
                ("attention", text.to_owned())
            }
        };
        if self.phase == "approval" {
            return attention("Needs approval");
        }
        if self.phase == "input" {
            if self.row["codex_project_unlock"] == true {
                return attention("Unlock project");
            }
            let sign_in = text(self.row, "cmd") == "dsh"
                && text(self.row, "activity_summary") == "Sign in required";
            return attention(if sign_in { "Sign in" } else { "Needs input" });
        }
        if self.phase == "working" && self.row["codex_updating"] == true {
            return caption("working", "Updating Codex");
        }
        let kind = self.error_kind();
        if self.phase == "error" && (kind == "quota" || kind == "provider_policy") {
            return caption("error", self.provider_failure());
        }
        match self.recovery {
            "waiting" => return caption("error", "Waiting to retry"),
            "dispatching" => return caption("error", "Retrying"),
            "uncertain" | "blocked" | "exhausted" => return attention("Needs attention"),
            _ => {}
        }
        if self.phase == "error" {
            let text = if self.has_provider_error() {
                self.provider_failure()
            } else {
                "Error"
            };
            return caption("error", text);
        }
        if self.phase == "interrupted" {
            return caption("error", "Interrupted");
        }
        if !acknowledged && self.current_activity() && self.child_needs_input() {
            return caption("attention", "Needs input");
        }
        if self.keep_warm_turn() {
            return caption("ready", "Warming cache");
        }
        match self.phase {
            "compacting" => return caption("working", "Compacting"),
            "starting" => return caption("starting", "Starting"),
            "tool" => return caption("working", "Using a tool"),
            _ => {}
        }
        if self.activity == "busy" {
            return caption("working", "Working");
        }
        if self.background_idle() {
            return caption("background", "Background");
        }
        if self.waiting_idle() {
            return caption("waiting", self.waiting_caption());
        }
        if self.scheduled_idle() {
            return caption("scheduled", "Scheduled");
        }
        if self.activity == "idle" {
            return caption("ready", "Ready");
        }
        if self.activity == "ended" || self.activity == "unknown" {
            return caption("ready", "Status unknown");
        }
        caption("starting", "Connecting")
    }

    /// Line 3 of the card (`SessionPresentation::currentAction`), empty where
    /// Qt repeats the status alone.
    fn summary(&self) -> String {
        let detail = |main: &str, extra: &str| {
            if extra.is_empty() {
                main.to_owned()
            } else if main.is_empty() {
                extra.to_owned()
            } else {
                format!("{main}: {extra}")
            }
        };
        // The user's own answers read as "Your answer: ..." (QuestionReply).
        let activity_detail = &crate::questions::activity_detail_preview(self.row);
        let tool_detail = text(self.row, "tool_detail");
        let prompt = &crate::questions::prompt_preview(self.row);
        if self.needs_action() {
            return [activity_detail.as_str(), tool_detail, prompt.as_str()]
                .into_iter()
                .find(|value| !value.is_empty())
                .unwrap_or("")
                .to_owned();
        }
        if !self.current_activity() {
            return String::new();
        }
        if self.background_idle() {
            let jobs = if self.background == 1 {
                "1 running command".to_owned()
            } else {
                format!("{} running commands", self.background)
            };
            let command = object(self.row, "process_work")
                .and_then(|work| work.get("command"))
                .and_then(Value::as_str)
                .unwrap_or("");
            return detail(&jobs, command);
        }
        if self.waiting_idle() {
            return self.waiting_detail();
        }
        if self.scheduled_idle() {
            return "Waiting for its next scheduled run".to_owned();
        }
        let summary = text(self.row, "activity_summary");
        if !summary.is_empty() {
            return detail(summary, activity_detail);
        }
        let tool = text(self.row, "current_tool");
        if !tool.is_empty() {
            return detail(tool, tool_detail);
        }
        prompt.to_owned()
    }

    fn waiting_detail(&self) -> String {
        let Some(wait) = self.coordination_wait() else {
            return String::new();
        };
        let item = wait
            .get("items")
            .and_then(Value::as_array)
            .and_then(|items| items.first());
        let field = |outer: &str, inner: &str| {
            item.and_then(|item| item.get(outer))
                .and_then(|value| value.get(inner))
                .and_then(Value::as_str)
                .unwrap_or("")
        };
        let mut result = self.waiting_caption().to_owned();
        let producer = section(field("producer", "name"), 2);
        if !producer.is_empty() {
            result = format!("{result} from {producer}");
        }
        let host = field("producer", "host");
        if !host.is_empty() {
            result = format!("{result} on {host}");
        }
        let label = item
            .and_then(|item| item.get("label"))
            .and_then(Value::as_str)
            .unwrap_or("");
        if !label.is_empty() {
            result = format!("{result}: {label}");
        }
        let count = wait.get("count").and_then(Value::as_i64).unwrap_or(0);
        if count > 1 {
            result = format!("{result} (+{})", count - 1);
        }
        result
    }

    fn folder(&self) -> String {
        if self.row.get("git_worktree").and_then(Value::as_bool) == Some(true) {
            let mut parts = path_parts(text(self.row, "git_common_dir"));
            if parts.len() > 1 && parts.last().is_some_and(|last| last.starts_with('.')) {
                parts.pop();
            }
            let mut name = parts.last().copied().unwrap_or("");
            if name.len() > 4 && name.ends_with(".git") {
                name = &name[..name.len() - 4];
            }
            if !name.is_empty() {
                return name.to_owned();
            }
        }
        let path = [
            text(self.row, "git_root"),
            text(self.row, "cwd"),
            text(self.row, "cwd_canonical"),
        ]
        .into_iter()
        .find(|path| !path.is_empty())
        .unwrap_or("");
        path_parts(path).last().copied().unwrap_or("").to_owned()
    }

    fn branch(&self) -> Option<String> {
        let branch = text(self.row, "git_branch");
        if !branch.is_empty() {
            return Some(branch.to_owned());
        }
        (self.row.get("git_detached").and_then(Value::as_bool) == Some(true))
            .then(|| "detached HEAD".to_owned())
    }

    fn project(&self) -> String {
        let project = text(self.row, "project");
        if project.is_empty() {
            segment(self.name, 1).to_owned()
        } else {
            project.to_owned()
        }
    }

    fn display_title(&self) -> String {
        let project = self.project();
        if project.is_empty() {
            return self.name.to_owned();
        }
        let tag = text(self.row, "tag");
        let tag = if tag.is_empty() {
            section(self.name, 2)
        } else {
            tag
        };
        if tag.is_empty() {
            project
        } else {
            format!("{project} / {tag}")
        }
    }

    fn title(&self) -> String {
        let tag = text(self.row, "tag");
        let tag = if tag.is_empty() {
            section(self.name, 2)
        } else {
            tag
        };
        if !tag.is_empty() {
            return tag.to_owned();
        }
        let project = text(self.row, "project");
        if project.is_empty() {
            self.name.to_owned()
        } else {
            project.to_owned()
        }
    }

    /// The preferences if they pass `SessionNotifications::valid`.
    fn notifications(&self) -> Option<&'a Map<String, Value>> {
        object(self.row, "notification_preferences")
            .filter(|preferences| notifications::valid(preferences, self.conversation_id))
    }

    /// `attentionFingerprint` of the Qt client.
    fn attention_fingerprint(&self) -> String {
        let mut children = Map::new();
        if text(self.row, "subagent_source") != "hook_profiles" {
            for (id, child) in object(self.row, "subagents").into_iter().flatten() {
                let phase = child
                    .get("display_state")
                    .and_then(Value::as_str)
                    .or_else(|| child.get("state").and_then(Value::as_str))
                    .unwrap_or("");
                if !matches!(phase, "approval" | "input" | "attention") {
                    continue;
                }
                let request = child
                    .get("attention_id")
                    .and_then(Value::as_str)
                    .or_else(|| child.get("question_id").and_then(Value::as_str))
                    .unwrap_or("");
                let at = if request.is_empty() {
                    child.get("last_event_at").cloned().unwrap_or(Value::Null)
                } else {
                    Value::Null
                };
                children.insert(id.clone(), serde_json::json!([phase, request, at]));
            }
        }
        let needs = self.needs_action();
        let attention_id = text(self.row, "attention_id");
        let at = if needs && attention_id.is_empty() {
            serde_json::json!(number(self.row, "last_event_at").unwrap_or(0.0))
        } else {
            Value::Null
        };
        Value::Array(vec![
            self.run_id.into(),
            if needs { self.phase } else { "" }.into(),
            if needs { attention_id } else { "" }.into(),
            at,
            Value::Object(children),
        ])
        .to_string()
    }

    fn turn_started(&self) -> Option<f64> {
        let started = if self.background_idle() {
            object(self.row, "process_work")
                .and_then(|work| work.get("started_at"))
                .and_then(Value::as_f64)
        } else if self.phase == "compacting" {
            number(self.row, "compaction_started")
        } else {
            number(self.row, "turn_started")
        };
        started.filter(|at| *at > 0.0)
    }
}

/// The Qt `SessionNotifications` validation of the host's preferences.
/// `SessionNotifications::valid`: complete, bounded shared notification
/// preferences of that conversation.
pub fn preferences_valid(value: &Map<String, Value>, conversation: &str) -> bool {
    notifications::valid(value, conversation)
}

/// `SessionNotifications::revision`: a whole, non-negative number.
pub fn preferences_revision(value: Option<&Value>) -> Option<i64> {
    notifications::revision(value)
}

mod notifications {
    use serde_json::{Map, Value};

    const BUDGET: usize = 384 * 1024;

    fn keys(object: &Map<String, Value>, expected: &[&str]) -> bool {
        object.len() == expected.len() && expected.iter().all(|key| object.contains_key(*key))
    }

    fn text(value: Option<&Value>, maximum: usize, nonempty: bool, line_feed: bool) -> bool {
        let Some(string) = value.and_then(Value::as_str) else {
            return false;
        };
        !((nonempty && string.is_empty())
            || string.len() > maximum
            || string
                .chars()
                .any(|c| (c < ' ' && !(line_feed && c == '\n')) || c == '\u{7f}'))
    }

    fn identity(value: Option<&Value>, maximum: usize) -> bool {
        text(value, maximum, true, false)
    }

    pub fn revision(value: Option<&Value>) -> Option<i64> {
        let number = value?.as_f64()?;
        (number >= 0.0 && number.fract() == 0.0 && number < 9.2e18).then_some(number as i64)
    }

    fn started(value: &Value) -> bool {
        value.is_null() || value.as_f64().is_some_and(|at| at.is_finite() && at > 0.0)
    }

    fn attention(value: &Value, main: bool) -> bool {
        let Some(value) = value.as_object() else {
            return false;
        };
        let expected: &[&str] = if main {
            &["run_id", "phase", "request_id", "started_at"]
        } else {
            &["phase", "request_id", "started_at"]
        };
        if !keys(value, expected) || (main && !identity(value.get("run_id"), 128)) {
            return false;
        }
        if !text(value.get("phase"), 256, false, false)
            || !text(value.get("request_id"), 65536, false, true)
            || !started(&value["started_at"])
        {
            return false;
        }
        if value["request_id"] == "" && value["started_at"].is_null() {
            return false;
        }
        main || matches!(
            value["phase"].as_str(),
            Some("approval" | "input" | "attention")
        )
    }

    fn sha(value: &str) -> bool {
        value.len() == 64
            && value
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    }

    /// `valid(preferences, conversation_id)`.
    pub fn valid(value: &Map<String, Value>, conversation: &str) -> bool {
        // The host applies this ASCII-escaped budget before persisting unmute.
        let json = serde_json::to_string(value).unwrap_or_default();
        let mut bytes = 0;
        for unit in json.encode_utf16() {
            bytes += if unit < 128 { 1 } else { 6 };
            if bytes > BUDGET {
                return false;
            }
        }
        if !keys(
            value,
            &["conversation_id", "muted", "revision", "suppressed"],
        ) || !identity(value.get("conversation_id"), 256)
            || value["conversation_id"] != conversation
            || !value["muted"].is_boolean()
            || revision(value.get("revision")).is_none()
        {
            return false;
        }
        let Some(baseline) = value["suppressed"].as_object() else {
            return false;
        };
        if !keys(
            baseline,
            &[
                "reply_id",
                "attention_signature",
                "optional_question_ids",
                "main_attention",
                "child_attention",
            ],
        ) {
            return false;
        }
        if !baseline["reply_id"].is_null() && !identity(baseline.get("reply_id"), 256) {
            return false;
        }
        let signature = &baseline["attention_signature"];
        if !signature.is_null() && !signature.as_str().is_some_and(sha) {
            return false;
        }
        let (Some(optional), Some(children)) = (
            baseline["optional_question_ids"].as_array(),
            baseline["child_attention"].as_object(),
        ) else {
            return false;
        };
        if optional.len() > 64 {
            return false;
        }
        let mut previous: Option<&str> = None;
        for id in optional {
            if !identity(Some(id), 256) {
                return false;
            }
            let id = id.as_str().unwrap_or("");
            if previous.is_some_and(|last| id.as_bytes() <= last.as_bytes()) {
                return false;
            }
            previous = Some(id);
        }
        let main = &baseline["main_attention"];
        if !main.is_null() && !attention(main, true) {
            return false;
        }
        children.len() <= 256
            && children.iter().all(|(id, child)| {
                identity(Some(&Value::String(id.clone())), 256) && attention(child, false)
            })
    }
}

/// Collapses whitespace like `QString::simplified` and bounds the length.
fn simplified(text: &str) -> String {
    let mut out = String::with_capacity(text.len().min(SUMMARY_CHARS * 4));
    let mut chars = 0;
    for word in text.split_whitespace() {
        if chars > 0 {
            out.push(' ');
            chars += 1;
        }
        for character in word.chars() {
            if chars >= SUMMARY_CHARS {
                out.push('\u{2026}');
                return out;
            }
            out.push(character);
            chars += 1;
        }
    }
    out
}

/// `SessionInfo::needsAttention` (`tray/src/HgsClient.h:107-108`): a request
/// not acknowledged, or, unless archived, a finished unread reply
/// (`visibleUnreadReply`) or a Review later mark. The one rule the view row,
/// the menu bar's overlay and `store/marks.ts` apply.
pub fn attention_needed(
    needs_action: bool,
    acknowledged: bool,
    archived: bool,
    unread: bool,
    review_later: bool,
) -> bool {
    (needs_action && !acknowledged) || (!archived && (unread || review_later))
}

fn positive_time(value: Option<f64>) -> Option<f64> {
    value.filter(|at| at.is_finite() && *at > 0.0)
}

/// The facts `AttentionTracker` and the menu bar read (`HgsClient.cpp:155-260`).
fn notify_facts(value: &Value, session: &Session) -> NotifyFacts {
    let preferences = session.notifications().map(|preferences| Preferences {
        muted: preferences.get("muted").and_then(Value::as_bool) == Some(true),
        suppressed: preferences
            .get("suppressed")
            .cloned()
            .unwrap_or(Value::Null),
    });
    // Strict types: anything but a whole non-negative count is unknown, never 0.
    let (optional_count, optional_ids) = object(value, "optional_questions")
        .and_then(|summary| {
            let count = summary
                .get("count")
                .and_then(Value::as_f64)
                .filter(|c| *c >= 0.0 && *c <= 1e9 && c.fract() == 0.0)?;
            let mut ids: Vec<String> = Vec::new();
            let listed = summary.get("ids").and_then(Value::as_array);
            for id in listed.into_iter().flatten().filter_map(Value::as_str) {
                if !id.is_empty() && !ids.iter().any(|known| known == id) {
                    ids.push(id.to_owned());
                }
            }
            Some((count as i64, ids))
        })
        .unwrap_or((-1, Vec::new()));
    let mut children: Vec<ChildFacts> = object(value, "subagents")
        .into_iter()
        .flatten()
        .filter_map(|(id, child)| {
            let phase = match text(child, "display_state") {
                "" => text(child, "state"),
                display => display,
            };
            if !matches!(phase, "approval" | "input" | "attention") {
                return None;
            }
            let request = match text(child, "attention_id") {
                "" => text(child, "question_id"),
                request => request,
            };
            // `label`, else `name`, else the ID: only a missing or non-string
            // value falls back (`QJsonValue::toString(default)`).
            let label = child
                .get("label")
                .and_then(Value::as_str)
                .or_else(|| child.get("name").and_then(Value::as_str))
                .unwrap_or(id);
            Some(ChildFacts {
                id: id.clone(),
                label: label.to_owned(),
                phase: phase.to_owned(),
                request: request.to_owned(),
                started: positive_time(number(child, "attention_started"))
                    .or_else(|| positive_time(number(child, "last_event_at"))),
            })
        })
        .collect();
    children.sort_by(|a, b| a.id.cmp(&b.id));
    NotifyFacts {
        attached: value.get("attached").and_then(Value::as_i64).unwrap_or(0) > 0,
        client_tty: value
            .get("clients")
            .and_then(Value::as_array)
            .and_then(|clients| clients.first())
            .and_then(Value::as_str)
            .filter(|tty| {
                value.get("attached").and_then(Value::as_i64).unwrap_or(0) > 0
                    && tty.len() <= 4096
                    && !tty.chars().any(char::is_control)
            })
            .unwrap_or_default()
            .to_owned(),
        needs_action: session.needs_action(),
        acknowledged: session.attention_acknowledged(),
        cmd: text(value, "cmd").to_owned(),
        created: number(value, "created").map_or(0, |created| created as i64),
        attention_id: text(value, "attention_id").to_owned(),
        attention_started: number(value, "attention_started").unwrap_or(0.0),
        recovery_reason: object(value, "recovery")
            .and_then(|recovery| recovery.get("reason"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        activity_detail: text(value, "activity_detail").to_owned(),
        unread_reply: session.unread_reply(),
        review_later: false,
        reply_scheduled: value
            .get("reply_scheduled")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        reply_team_notice: value
            .get("reply_team_notice")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        recurring_schedules: count(value, "schedules", "recurring"),
        background: session.background,
        subagents_active: session.subagents_active,
        coordination_wait: session.coordination_wait().is_some(),
        conversation_state: session.conversation_state.to_owned(),
        subagent_source: text(value, "subagent_source").to_owned(),
        children,
        preferences,
        optional_reported: value.get("optional_questions").is_some(),
        optional_count,
        optional_ids,
    }
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn child_roster(value: &Value) -> BTreeMap<String, Value> {
    if text(value, "subagent_source") == "hook_profiles" {
        return BTreeMap::new();
    }
    object(value, "subagents")
        .into_iter()
        .flatten()
        .filter(|(id, child)| {
            child.is_object()
                && !id.is_empty()
                && id.len() <= 160
                && !id.contains(['/', '\\'])
                && !id.chars().any(char::is_control)
        })
        .take(256)
        .map(|(id, child)| (id.clone(), child.clone()))
        .collect()
}

/// The view row of one catalog row.
pub fn row(value: &Value) -> ViewRow {
    let session = Session::new(value);
    let notify = notify_facts(value, &session);
    let (status, caption) = session.status();
    let (acknowledged_status, acknowledged_caption) = session.status_with(true);
    let notifications = session.notifications();
    let attention = (status == "attention")
        .then(|| match session.phase {
            "approval" => Some("approval".to_owned()),
            "input" => Some("question".to_owned()),
            _ => None,
        })
        .flatten();
    let discovered_terminal =
        crate::untracked_shell::Observation::from_listing(value).filter(|_| {
            !session.tracked
                && text(value, "run_id").is_empty()
                && text(value, "conversation_id").is_empty()
                && text(value, "session_id").is_empty()
                && text(value, "launch_id").is_empty()
                && matches!(text(value, "state"), "" | "running")
        });
    let discovered = discovered_terminal.is_some();
    let agent = match text(value, "agent") {
        _ if discovered => "tmux",
        "" => text(value, "cmd"),
        agent => agent,
    };
    let cmd = match text(value, "cmd") {
        _ if discovered => "tmux",
        "" => agent,
        cmd => cmd,
    };
    let flag = |field: &str| value.get(field).and_then(Value::as_bool);
    let backend = text(value, "backend");
    let retired = backend == "agy";
    ViewRow {
        catalog_source: None,
        name: session.name.to_owned(),
        title: if discovered {
            session.name.to_owned()
        } else {
            session.title()
        },
        display_title: session.display_title(),
        agent: if agent == "dsh" { "deepseek" } else { agent }.to_owned(),
        backend: if retired {
            "agy".to_owned()
        } else {
            String::new()
        },
        account_provider: if discovered {
            String::new()
        } else {
            cmd.to_owned()
        },
        account_id: text(value, "account_id").to_owned(),
        account_home: text(value, "account_home").to_owned(),
        account_binding_reported: value.get("account_id").is_some_and(Value::is_string)
            || value.get("account_home").is_some_and(Value::is_string),
        status: status.to_owned(),
        caption: if discovered {
            "tmux".to_owned()
        } else {
            caption
        },
        phase: some(session.phase),
        provider_refusal: if session.phase == "error" && session.error_kind() == "provider_policy" {
            Some("current".into())
        } else if number(value, "provider_refusal_at").is_some_and(|at| at > 0.0) {
            Some("earlier".into())
        } else {
            None
        },
        provider_refusal_at: if session.phase == "error"
            && session.error_kind() == "provider_policy"
        {
            number(&value["provider_error"], "at")
        } else {
            number(value, "provider_refusal_at")
        }
        .filter(|at| *at > 0.0),
        attention,
        unread: session.unread_reply() && !session.reply_in_progress(),
        muted: notifications.is_some_and(|preferences| {
            preferences.get("muted").and_then(Value::as_bool) == Some(true)
        }),
        shared_notifications: notifications.is_some(),
        notification_revision: notifications
            .and_then(|preferences| notifications::revision(preferences.get("revision"))),
        notification_error: None,
        team_muted: false,
        created: number(value, "created").unwrap_or(0.0) as i64,
        attention_fingerprint: session.attention_fingerprint(),
        compact_keys: None,
        needs_action: session.needs_action(),
        needs_attention: attention_needed(
            session.needs_action(),
            session.attention_acknowledged(),
            session.state == "archived",
            session.unread_reply() && !session.reply_in_progress(),
            false,
        ),
        child_attention: session.current_activity() && session.child_needs_input(),
        acknowledged_status: acknowledged_status.to_owned(),
        acknowledged_caption: if discovered {
            "tmux".to_owned()
        } else {
            acknowledged_caption
        },
        unread_candidate: session.state != "archived"
            && !session.conversation_id.is_empty()
            && !text(value, "reply_id").is_empty()
            && !session.reply_in_progress(),
        machine: String::new(),
        project: session.project(),
        folder: session.folder(),
        branch: session.branch(),
        model: some(text(value, "model")),
        effort: some(text(value, "effort")),
        summary: if discovered {
            String::new()
        } else {
            simplified(&session.summary())
        },
        updated_at: number(value, "last_event_at").filter(|at| *at > 0.0),
        advisor_binding_id: some(text(value, "advisor_binding_id")),
        advisor_session_id: some(text(value, "advisor_session_id"))
            .filter(|id| crate::creation::canonical_uuid(id)),
        advisor_conversation: value
            .get("advisor_conversation")
            .and_then(Value::as_str)
            .map(str::to_owned),
        keep_warm: object(value, "keep_warm").map(|warm| Value::Object(warm.clone())),
        question_routing: value
            .get("question_routing")
            .filter(|routing| crate::question_routing::shaped(routing))
            .cloned(),
        archived_at: number(value, "archived_at"),
        turn_started: session.turn_started(),
        launch_id: some(text(value, "launch_id")),
        discovered_terminal,
        run_id: some(session.run_id),
        conversation_id: some(session.conversation_id),
        session_id: some(text(value, "session_id"))
            .filter(|id| crate::creation::canonical_uuid(id)),
        favorite: value.get("favorite").and_then(Value::as_bool),
        favorite_revision: value
            .get("favorite_revision")
            .and_then(Value::as_i64)
            .filter(|n| *n >= 0),
        parent: ParentLink::from_row(value),
        // Only an explicit host classification quiets a row; an older or
        // unknown host keeps the person's attention (zerus-b5oin).
        quiet: ParentLink::from_row(value).is_some_and(|parent| parent.live())
            && value.get("human_request") == Some(&Value::Bool(false))
            && !session.person_only_request(),
        // A live row lists no state; Qt reads it as running (`HgsClient.cpp`).
        state: session.state.to_owned(),
        session_state: text(value, "session_state").to_owned(),
        state_reason: object(value, "state_reason").map(|reason| StateReason {
            kind: text_in(reason, "kind"),
            text: text_in(reason, "text"),
        }),
        build: object(value, "build")
            .filter(|build| !build.is_empty())
            .map(|build| BuildFact {
                label: text_in(build, "label"),
                command: text_in(build, "command"),
                since: build.get("since").and_then(Value::as_f64).unwrap_or(0.0),
            }),
        last_active: number(value, "last_active").filter(|at| *at > 0.0),
        reply_at: number(value, "reply_at").filter(|at| *at > 0.0),
        cache_ttl: object(value, "cache_ttl").map(|ttl| CacheTtl {
            seconds: ttl.get("seconds").and_then(Value::as_f64).unwrap_or(0.0),
            kept_warm: ttl.get("kept_warm").and_then(Value::as_bool).unwrap_or(false),
        }),
        services: object(value, "process_work")
            .and_then(|work| work.get("services"))
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .filter_map(Value::as_object)
                    .map(|service| ServiceFact {
                        name: text_in(service, "name"),
                        command: text_in(service, "command"),
                        since: service.get("since").and_then(Value::as_f64).unwrap_or(0.0),
                    })
                    .filter(|service| !service.name.is_empty())
                    .collect()
            })
            .unwrap_or_default(),
        background_command: object(value, "process_work")
            .map(|work| text_in(work, "command"))
            .unwrap_or_default(),
        team_id: text(value, "team_id").to_owned(),
        team_lead: value["team_lead"].as_bool().unwrap_or(false),
        reply_team_notice: value["reply_team_notice"].as_bool().unwrap_or(false),
        subagent: !text(value, "fork_parent_id").is_empty(),
        tracked: session.tracked,
        resumable: !retired
            && value
                .get("resumable")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        startup_retry_available: !retired && flag("startup_retry_available").unwrap_or(false),
        activity: session.activity.to_owned(),
        process_state: session.process_state.to_owned(),
        native_readiness: value.get("native_readiness").and_then(|proof| {
            serde_json::from_value::<crate::desktop::verified_send::Readiness>(proof.clone())
                .ok()
                .filter(|proof| {
                    proof.matches(
                        text(value, "session_id"),
                        text(value, "run_id"),
                        text(value, "conversation_id"),
                    )
                })
        }),
        background: session.background,
        optional_question_count: (notify.optional_count >= 0).then_some(notify.optional_count),
        archive_id: some(text(value, "archive_id")),
        subagents: child_roster(value),
        subagent_counts_complete: flag("subagent_counts_complete").unwrap_or(false),
        reply_id: some(text(value, "reply_id")),
        attention_signature: some(text(value, "attention_signature")),
        shared_read: session.shared_read(),
        read_reply_id: some(session.read_mark("reply_id")),
        read_attention_signature: some(session.read_mark("attention_signature")),
        local_read_reply: false,
        local_read_attention: false,
        allowed_actions: if retired {
            Some(Vec::new())
        } else {
            value
                .get("allowed_actions")
                .and_then(Value::as_array)
                .map(|list| {
                    list.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
        },
        action_reasons: object(value, "action_reasons")
            .map(|map| {
                map.iter()
                    .filter_map(|(key, reason)| Some((key.clone(), reason.as_str()?.to_owned())))
                    .collect()
            })
            .unwrap_or_default(),
        restore_pending: value["restore_pending"] == true,
        cwd: text(value, "cwd").to_owned(),
        cwd_canonical: text(value, "cwd_canonical").to_owned(),
        git_root: text(value, "git_root").to_owned(),
        git_metadata_state: text(value, "git_metadata_state").to_owned(),
        git_detached: value["git_detached"] == true,
        git_worktree: match flag("git_worktree") {
            Some(false) if !matches!(text(value, "git_metadata_state"), "ok" | "not_repo") => None,
            reported => reported,
        },
        worktree: (value.get("git_worktree").and_then(Value::as_bool) == Some(true))
            .then(|| {
                path_parts(text(value, "git_root"))
                    .last()
                    .filter(|s| !s.is_empty())
                    .map(|s| (*s).to_owned())
            })
            .flatten(),
        terminal_supported: !retired
            && flag("terminal_supported").unwrap_or(!matches!(cmd, "dsh" | "opencode")),
        terminal_reported: flag("terminal_supported").is_some(),
        terminal_attach_supported: !retired && flag("terminal_attach_supported").unwrap_or(false),
        terminal_attach_reported: flag("terminal_attach_supported").is_some(),
        notify,
        bulk_lifecycle_supported: !discovered
            && !retired
            && flag("bulk_lifecycle_supported").unwrap_or(cmd != "opencode"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn a_host_cannot_supply_device_local_read_overlays() {
        let value =
            json!({"name":"codex/example/one","local_read_reply":true,"local_read_attention":true});
        for row in [
            row(&value),
            serde_json::from_value::<ViewRow>(value).unwrap(),
        ] {
            assert!(!row.local_read_reply);
            assert!(!row.local_read_attention);
        }
    }

    /// Task 195: the state facts the card needs come through as listed, and a
    /// row of an older host carries none of them (nothing new on its wire).
    #[test]
    fn a_row_carries_the_hosts_state_facts_and_services() {
        let listed = row(&json!({
            "name":"codex/example/one","session_state":"build",
            "state_reason":{"kind":"build","text":"Running cargo test"},
            "build":{"label":"cargo test","command":"cargo test --workspace","since":990.5},
            "last_active":999.0,"reply_at":998.0,
            "cache_ttl":{"seconds":300,"source":"default","kept_warm":true},
            "process_work":{"count":2,"command":"npm run dev","services":[
                {"name":"vite","command":"npm run dev","since":900.0},{"name":"","command":"x"}]}
        }));
        assert_eq!(listed.state_reason, Some(StateReason { kind: "build".into(), text: "Running cargo test".into() }));
        assert_eq!(listed.build, Some(BuildFact { label: "cargo test".into(), command: "cargo test --workspace".into(), since: 990.5 }));
        assert_eq!(listed.last_active, Some(999.0));
        assert_eq!(listed.reply_at, Some(998.0));
        assert_eq!(listed.cache_ttl, Some(CacheTtl { seconds: 300.0, kept_warm: true }));
        assert_eq!(listed.services, vec![ServiceFact { name: "vite".into(), command: "npm run dev".into(), since: 900.0 }]);
        assert_eq!(listed.background_command, "npm run dev");
        let old = serde_json::to_value(row(&json!({"name":"codex/example/one"}))).unwrap();
        for field in ["state_reason", "build", "last_active", "reply_at", "cache_ttl", "services", "background_command"] {
            assert!(old.get(field).is_none(), "{field}");
        }
        // The idle build row of a host that lists an empty build has none.
        assert_eq!(row(&json!({"name":"a/b/c","build":{}})).build, None);
    }

    /// zerus-ucck P1c: a row keeps the listing's durable session ID only in
    /// its canonical form, and a row without one serializes as before.
    #[test]
    fn a_row_keeps_a_well_formed_parent_link() {
        let machine = "11111111-1111-4111-8111-111111111111";
        let session = "22222222-2222-4222-8222-222222222222";
        let link = json!({"schema":1,"machine":machine,"host":"arch","session_id":session,
            "name":"claude/p/lead","conversation_id":"c","run_id":"r","source":"launch","at":1,"state":"live"});
        let listed = row(&json!({"name":"codex/p/kid","parent":link}));
        let parent = listed.parent.clone().unwrap();
        assert_eq!(
            (
                parent.machine.as_str(),
                parent.session_id.as_str(),
                parent.name.as_str()
            ),
            (machine, session, "claude/p/lead")
        );
        assert!(parent.live());
        // Task 467: the list tells a plain launch from a dependence by it.
        assert_eq!(parent.source, "launch");
        assert_eq!(
            serde_json::to_value(&listed).unwrap()["parent"]["source"],
            "launch"
        );
        assert_eq!(
            serde_json::to_value(&listed).unwrap()["parent"]["state"],
            "live"
        );
        // The link time: when a new child row starts compact (zerus-sa9qn.14).
        assert_eq!(serde_json::to_value(&listed).unwrap()["parent"]["at"], 1);
        let mut undated = link.clone();
        undated["at"] = json!(-5);
        assert_eq!(
            row(&json!({"name":"codex/p/kid","parent":undated}))
                .parent
                .map(|parent| parent.at),
            Some(0)
        );
        let mut older = link.clone();
        older["session_id"] = json!("");
        assert!(
            row(&json!({"name":"codex/p/kid","parent":older}))
                .parent
                .is_some(),
            "conversation fallback"
        );
        // A record older than the source keeps an empty one, never a launch.
        assert_eq!(
            row(&json!({"name":"codex/p/kid","parent":json!({
                "machine":machine,"session_id":session,"name":"claude/p/lead",
                "conversation_id":"c","run_id":"r","state":"live","at":1})}))
            .parent
            .map(|parent| parent.source),
            Some(String::new())
        );
        for (key, value) in [
            ("machine", json!("arch")),
            ("session_id", json!("X")),
            ("name", json!("")),
            ("machine", json!(7)),
        ] {
            let mut bad = link.clone();
            bad[key] = value;
            assert_eq!(
                row(&json!({"name":"codex/p/kid","parent":bad})).parent,
                None,
                "{key}"
            );
        }
        let mut saved = link;
        saved["state"] = json!("saved");
        assert!(!row(&json!({"name":"codex/p/kid","parent":saved}))
            .parent
            .unwrap()
            .live());
        assert_eq!(row(&json!({"name":"codex/p/kid"})).parent, None);
        assert!(serde_json::to_value(row(&json!({"name":"codex/p/kid"})))
            .unwrap()
            .get("parent")
            .is_none());
    }

    #[test]
    fn advisor_display_keeps_the_exact_conversation_and_supports_older_hosts() {
        let id = "3f2a9c1d-0b4e-4d6a-9c1d-2e3f4a5b6c7d";
        let mut input = json!({"name":"codex/example/one","advisor_binding_id":"v1"});
        let legacy = serde_json::to_value(row(&input)).unwrap();
        assert!(legacy.get("advisor_session_id").is_none());
        assert!(legacy.get("advisor_conversation").is_none());
        input["advisor_session_id"] = json!(id);
        input["advisor_conversation"] = json!("");
        let listed = row(&input);
        assert_eq!(listed.advisor_session_id.as_deref(), Some(id));
        assert_eq!(listed.advisor_conversation.as_deref(), Some(""));
        input["advisor_session_id"] = json!("invalid");
        assert!(row(&input).advisor_session_id.is_none());
    }

    #[test]
    fn a_row_keeps_only_a_canonical_session_id() {
        let id = "3f2a9c1d-0b4e-4d6a-9c1d-2e3f4a5b6c7d";
        let listed = row(&json!({"name":"codex/example/one","session_id":id}));
        assert_eq!(listed.session_id.as_deref(), Some(id));
        assert_eq!(serde_json::to_value(&listed).unwrap()["session_id"], id);
        for other in [
            json!(""),
            json!(id.to_uppercase()),
            json!("not-an-id"),
            json!(7),
        ] {
            let view = row(&json!({"name":"codex/example/one","session_id":other}));
            assert_eq!(view.session_id, None, "{other}");
        }
        let plain = row(&json!({"name":"codex/example/one"}));
        assert_eq!(plain.session_id, None);
        assert!(serde_json::to_value(&plain)
            .unwrap()
            .get("session_id")
            .is_none());
    }

    #[test]
    fn account_binding_comes_from_the_listing_even_when_the_provider_is_presented_differently() {
        let view = row(
            &json!({"cmd":"dsh", "account_id":"recorded-profile", "account_home":"/srv/example/old-home", "agent_home":"/srv/example/current-home"}),
        );
        assert_eq!(view.agent, "deepseek");
        assert_eq!(view.account_provider, "dsh");
        assert_eq!(view.account_id, "recorded-profile");
        assert_eq!(view.account_home, "/srv/example/old-home");
        let unknown = row(&json!({"cmd":"claude", "agent_home":"/srv/example/current-home"}));
        assert!(unknown.account_id.is_empty());
        assert!(
            unknown.account_home.is_empty(),
            "a current agent home is not a recorded binding"
        );
    }

    #[test]
    fn a_busy_tool_row_maps_the_card_fields() {
        let view = row(&json!({
            "name": "claude/sample-project/review", "agent": "claude", "project": "sample-project",
            "tag": "review", "run_id": "run-1", "conversation_id": "conv-1", "tracked": true,
            "phase": "tool", "activity": "busy", "process_state": "running",
            "current_tool": "Bash", "tool_detail": "cargo test", "activity_summary": "Running tests",
            "activity_detail": "cargo   test\n--workspace", "git_root": "/home/example/src/sample-project",
            "git_branch": "main", "model": "example-model-large", "effort": "high",
            "last_event_at": 1787840100.5, "turn_started": 1787840000.0, "later_field": [1, 2]
        }));
        assert_eq!(view.name, "claude/sample-project/review");
        assert_eq!(view.title, "review");
        assert_eq!(view.agent, "claude");
        assert_eq!(view.status, "working");
        assert_eq!(view.caption, "Using a tool");
        assert_eq!(view.phase.as_deref(), Some("tool"));
        assert_eq!(view.attention, None);
        assert_eq!(view.project, "sample-project");
        assert_eq!(view.folder, "sample-project");
        assert_eq!(view.branch.as_deref(), Some("main"));
        assert_eq!(view.model.as_deref(), Some("example-model-large"));
        assert_eq!(view.effort.as_deref(), Some("high"));
        assert_eq!(view.summary, "Running tests: cargo test --workspace");
        assert_eq!(view.updated_at, Some(1787840100.5));
        assert_eq!(view.turn_started, Some(1787840000.0));
        assert_eq!(view.run_id.as_deref(), Some("run-1"));
        assert_eq!(view.conversation_id.as_deref(), Some("conv-1"));
        assert!(!view.unread);
        assert_eq!(view.machine, "");
    }

    #[test]
    fn native_child_roster_is_bounded_and_never_uses_hook_profiles() {
        let view = row(&json!({"subagent_counts_complete":true,"subagents":{
            "child-b":{"label":"Reviewer","state":"working"},
            "child-a":{"name":"Explorer","state":"ready"},
            "../bad":{"state":"working"},
            "not-an-object":true
        }}));
        assert_eq!(view.subagents.len(), 2);
        assert!(view.subagent_counts_complete);
        assert!(view.subagents.contains_key("child-a"));
        assert!(view.subagents.contains_key("child-b"));
        let profiles = row(&json!({"subagent_source":"hook_profiles","subagents":{"child":{}}}));
        assert!(profiles.subagents.is_empty());
        let many: serde_json::Map<String, Value> = (0..300)
            .map(|n| (format!("child-{n:03}"), json!({"state":"ready"})))
            .collect();
        assert_eq!(row(&json!({"subagents":many})).subagents.len(), 256);
    }

    #[test]
    fn notify_facts_carry_what_the_attention_tracker_reads() {
        let view = row(&json!({
            "name": "claude/sample-project/review", "cmd": "dsh", "created": 1700000000.0, "tracked": true,
            "state": "running", "phase": "idle", "activity": "idle", "run_id": "r", "conversation_id": "c",
            "attention_id": "a-1", "attention_started": 1761600000.5,
            "recovery": {"state": "blocked", "reason": "Provider\nfailed"}, "activity_detail": "waiting",
            "reply_id": "rep-2", "attention_signature": "sig", "read": {"conversation_id": "c", "reply_id": "rep-1"},
            "reply_scheduled": true, "schedules": {"count": 2, "recurring": 1}, "process_work": {"count": 0},
            "subagent_active_count": 1, "conversation_state": "active", "subagent_source": "native",
            "subagents": {
                "b": {"state": "running"},
                "a": {"display_state": "approval", "attention_id": "q-1", "label": "Reviewer", "attention_started": 5.0}
            },
            "optional_questions": {"count": 2, "ids": ["q2", "q1", "q2", ""]},
            "notification_preferences": {"conversation_id": "c", "muted": true, "revision": 3, "suppressed": {
                "reply_id": null, "attention_signature": null, "optional_question_ids": [],
                "main_attention": null, "child_attention": {}}}
        }));
        let facts = &view.notify;
        assert_eq!(facts.cmd, "dsh", "conversation keys use the raw cmd");
        assert_eq!(facts.created, 1700000000);
        assert_eq!(facts.attention_id, "a-1");
        assert_eq!(facts.attention_started, 1761600000.5);
        assert!(facts.needs_action, "a blocked recovery needs action");
        assert_eq!(facts.recovery_reason, "Provider\nfailed");
        assert!(facts.unread_reply);
        assert!(facts.reply_scheduled);
        assert_eq!(
            (
                facts.recurring_schedules,
                facts.background,
                facts.subagents_active
            ),
            (1, 0, 1)
        );
        assert_eq!(
            facts.children,
            vec![ChildFacts {
                id: "a".into(),
                label: "Reviewer".into(),
                phase: "approval".into(),
                request: "q-1".into(),
                started: Some(5.0),
            }]
        );
        assert!(facts.optional_reported);
        assert_eq!(
            (facts.optional_count, facts.optional_ids.clone()),
            (2, vec!["q2".to_owned(), "q1".to_owned()])
        );
        assert!(facts
            .preferences
            .as_ref()
            .is_some_and(|preferences| preferences.muted));
        let other = row(
            &json!({"name": "x", "conversation_id": "c", "notification_preferences": {
            "conversation_id": "other", "muted": true, "revision": 0, "suppressed": {}}}),
        );
        assert_eq!(
            other.notify.preferences, None,
            "another conversation's preferences are not this row's"
        );
        let unknown = row(&json!({"name": "x", "optional_questions": {"count": null}}));
        assert_eq!(
            (
                unknown.notify.optional_reported,
                unknown.notify.optional_count
            ),
            (true, -1)
        );
    }

    #[test]
    fn notify_facts_follow_qt_fallbacks_and_strict_counts() {
        let view = row(&json!({
            "name": "codex/p/a", "conversation_id": "c", "subagents": {
                "s": {"state": "input", "question_id": "q-s", "name": "Scout", "attention_started": 0, "last_event_at": 7.5},
                "t": {"display_state": "", "state": "attention", "label": 3, "attention_id": ""},
                "u": {"display_state": "working", "state": "approval"}
            },
            "notification_preferences": {"conversation_id": "c", "muted": false, "revision": 0, "suppressed": {
                "reply_id": null, "attention_signature": null, "optional_question_ids": [],
                "main_attention": null, "child_attention": {}}}
        }));
        assert_eq!(
            view.notify.children,
            vec![
                ChildFacts {
                    id: "s".into(),
                    label: "Scout".into(),
                    phase: "input".into(),
                    request: "q-s".into(),
                    started: Some(7.5)
                },
                ChildFacts {
                    id: "t".into(),
                    label: "t".into(),
                    phase: "attention".into(),
                    request: "".into(),
                    started: None
                },
            ],
            "state without display_state, question_id, name, then the ID; a display state wins"
        );
        assert_eq!(
            view.notify.preferences,
            Some(Preferences {
                muted: false,
                suppressed: json!({
            "reply_id": null, "attention_signature": null, "optional_question_ids": [],
            "main_attention": null, "child_attention": {}})
            })
        );
        for count in [json!(1.5), json!(-1), json!(2e9), json!("2")] {
            let facts =
                row(&json!({"name": "x", "optional_questions": {"count": count, "ids": ["a"]}}))
                    .notify;
            assert_eq!(
                (facts.optional_count, facts.optional_ids.len()),
                (-1, 0),
                "{count}"
            );
        }
        let reported = row(&json!({"name": "x", "optional_questions": null})).notify;
        assert_eq!(
            (reported.optional_reported, reported.optional_count),
            (true, -1),
            "Qt's contains()"
        );
        let older = row(&json!({"name": "x"})).notify;
        assert!(!older.optional_reported);
    }

    #[test]
    fn json_equal_compares_numbers_as_qt_does() {
        assert!(json_equal(
            &json!({"a": [12, {"b": 1.0}]}),
            &json!({"a": [12.0, {"b": 1}]})
        ));
        assert!(!json_equal(&json!({"a": 12}), &json!({"a": 12.5})));
        assert!(!json_equal(&json!({"a": 12}), &json!({"a": 12, "b": null})));
        assert!(!json_equal(&json!([1, 2]), &json!([1])));
        assert!(!json_equal(&json!("12"), &json!(12)));
        assert!(json_equal(
            &json!(9_007_199_254_740_993_i64),
            &json!(9_007_199_254_740_993_i64)
        ));
        assert!(
            !json_equal(
                &json!(9_007_199_254_740_993_i64),
                &json!(9_007_199_254_740_992_i64)
            ),
            "integers exactly"
        );
    }

    #[test]
    fn needs_attention_is_qts_session_rule_and_children_are_apart() {
        let asking = json!({"name": "codex/p/a", "run_id": "r", "conversation_id": "c", "tracked": true,
            "state": "running", "activity": "idle", "phase": "idle", "subagent_source": "native",
            "subagents": {"w": {"state": "approval"}}});
        let running = row(&asking);
        assert!(
            running.child_attention && !running.needs_attention,
            "a child asking is the window's, not Qt's tray's"
        );
        let mut paused = asking.clone();
        paused["state"] = json!("paused");
        assert!(!row(&paused).child_attention, "only while the session runs");
        let mut error = asking.clone();
        error["phase"] = json!("error");
        assert!(
            row(&error).needs_attention,
            "an error without recovery needs attention"
        );
        assert_eq!(row(&error).status, "error", "while its status stays");
    }

    #[test]
    fn display_titles_keep_qt_s_original_project_and_tag_fallbacks() {
        for (source, expected) in [
            (json!({"name": "claude/project/tag"}), "project / tag"),
            (json!({"name": "claude/project/a/b"}), "project / a/b"),
            (json!({"name": "sh/project"}), "project"),
            (json!({"name": "shell"}), "shell"),
            (json!({"name": "shell", "tag": "custom"}), "shell"),
            (json!({"name": "shell", "project": "project"}), "project"),
            (
                json!({"name": "shell", "project": "project", "tag": "project"}),
                "project / project",
            ),
            (
                json!({"name": "shell", "project": "project", "tag": "custom"}),
                "project / custom",
            ),
            (
                json!({"name": "claude/old/fallback", "project": "new", "tag": "explicit"}),
                "new / explicit",
            ),
            (
                json!({"name": "claude/old/fallback", "project": "new", "tag": ""}),
                "new / fallback",
            ),
            (
                json!({"name": "claude/project/tag", "project": null, "tag": 7}),
                "project / tag",
            ),
            (json!({"name": "claude//tag"}), "claude//tag"),
            (json!({}), ""),
        ] {
            assert_eq!(row(&source).display_title, expected, "{source}");
        }
        let repeated = row(&json!({"name": "shell", "project": "project", "tag": "project"}));
        assert_eq!(repeated.title, "project", "the card title is unchanged");
        let old: ViewRow = serde_json::from_value(json!({"name": "old", "title": "kept"})).unwrap();
        assert_eq!(old.display_title, "", "old saved projections still load");
        assert_eq!(old.title, "kept");
    }

    #[test]
    fn missing_fields_default_and_wrong_types_are_ignored() {
        let view =
            row(&json!({"name": "sh/sample-project", "phase": 7, "model": null, "read": "x"}));
        // Like Qt's sessionLabel: no tag and no project field leave the name.
        assert_eq!(view.title, "sh/sample-project");
        assert_eq!(view.project, "sample-project");
        assert_eq!(view.status, "ready");
        assert_eq!(view.caption, "Not tracked");
        assert_eq!(view.phase, None);
        assert_eq!(view.model, None);
        assert_eq!(view.run_id, None);
        assert_eq!(view.summary, "");
        let empty = row(&json!({}));
        assert_eq!(
            empty,
            ViewRow {
                status: "ready".into(),
                caption: "Not tracked".into(),
                acknowledged_status: "ready".into(),
                acknowledged_caption: "Not tracked".into(),
                attention_fingerprint: "[\"\",\"\",\"\",null,{}]".into(),
                // Qt's default for a row without a state (`HgsClient.cpp`).
                state: "running".into(),
                background: -1,
                terminal_supported: true,
                bulk_lifecycle_supported: true,
                // Unknown counts are -1, never 0 (`HgsClient.cpp:169-174`, `:194-201`).
                notify: NotifyFacts {
                    recurring_schedules: -1,
                    background: -1,
                    optional_count: -1,
                    ..NotifyFacts::default()
                },
                ..ViewRow::default()
            }
        );
        assert_eq!(row(&json!({"state": "paused"})).state, "paused");
        let not_object = row(&json!([1, 2]));
        assert_eq!(not_object.status, "ready");
    }

    #[test]
    fn attention_follows_the_phase_and_the_shared_read_mark() {
        let approval = row(
            &json!({"name": "kimi/docs-site/outline", "run_id": "r", "conversation_id": "c",
            "tracked": true, "phase": "approval", "activity": "busy", "activity_detail": "rm -rf scratch",
            "attention_signature": "sig-1", "read": {"conversation_id": "c", "attention_signature": "sig-0"}}),
        );
        assert_eq!(approval.status, "attention");
        assert_eq!(approval.attention.as_deref(), Some("approval"));
        assert_eq!(approval.caption, "Needs approval");
        assert_eq!(approval.summary, "rm -rf scratch");
        let question = row(
            &json!({"name": "claude/docs-site/draft", "tracked": true, "phase": "input",
            "activity": "busy", "process_state": "running"}),
        );
        assert_eq!(question.attention.as_deref(), Some("question"));
        let acknowledged = row(
            &json!({"name": "claude/docs-site/draft", "run_id": "r", "conversation_id": "c",
            "tracked": true, "phase": "input", "activity": "busy",
            "attention_signature": "sig-1", "read": {"conversation_id": "c", "attention_signature": "sig-1"}}),
        );
        assert_eq!(acknowledged.status, "ready");
        assert_eq!(acknowledged.attention, None);
        let child = row(
            &json!({"name": "codex/p/t", "tracked": true, "phase": "idle", "activity": "idle",
            "subagents": {"a": {"display_state": "approval"}}}),
        );
        assert_eq!(child.status, "attention");
        assert_eq!(child.attention, None);
    }

    #[test]
    fn unread_needs_a_reply_newer_than_the_read_mark_of_this_conversation() {
        let base = json!({"name": "codex/sample-project/tests", "run_id": "r", "conversation_id": "c",
            "tracked": true, "phase": "idle", "activity": "idle", "reply_id": "reply-7",
            "attention_signature": null, "read": {"conversation_id": "c", "reply_id": "reply-6"}});
        assert!(row(&base).unread);
        let mut read = base.clone();
        read["read"]["reply_id"] = json!("reply-7");
        assert!(!row(&read).unread);
        let mut other = base.clone();
        other["read"]["conversation_id"] = json!("older");
        other["read"]["reply_id"] = json!("reply-7");
        assert!(
            row(&other).unread,
            "a mark of another conversation does not count"
        );
        let mut busy = base.clone();
        busy["activity"] = json!("busy");
        assert!(
            !row(&busy).unread,
            "a reply in progress is not shown as unread yet"
        );
        let mut legacy = base;
        legacy
            .as_object_mut()
            .unwrap()
            .remove("attention_signature");
        assert!(
            !row(&legacy).unread,
            "per-device read state is not known here"
        );
    }

    #[test]
    fn statuses_follow_the_qt_precedence() {
        let status = |value: Value| {
            let view = row(&value);
            (view.status, view.caption)
        };
        let s = |a: &str, b: &str| (a.to_owned(), b.to_owned());
        assert_eq!(status(json!({"state": "archived"})), s("ended", "Archived"));
        assert_eq!(status(json!({"state": "paused"})), s("paused", "Paused"));
        assert_eq!(status(json!({"state": "stopped"})), s("paused", "Stopped"));
        assert_eq!(
            status(json!({"tracked": true, "process_state": "exited"})),
            s("ended", "Agent exited")
        );
        assert_eq!(
            status(
                json!({"tracked": true, "process_state": PROCESS_UNVERIFIED, "phase":"idle", "activity":"idle"})
            ),
            s("error", "Session availability unverified")
        );
        assert_eq!(
            status(json!({"tracked": true, "phase": "error", "activity": "idle"})),
            s("error", "Error")
        );
        assert_eq!(
            status(
                json!({"tracked": true, "phase": "error", "provider_error": {"error_kind": "quota"}})
            ),
            s("error", "Usage limit reached")
        );
        assert_eq!(
            status(json!({"tracked": true, "recovery": {"state": "waiting"}})),
            s("error", "Waiting to retry")
        );
        assert_eq!(
            status(json!({"tracked": true, "recovery": {"state": "blocked"}})),
            s("attention", "Needs attention")
        );
        assert_eq!(
            status(json!({"tracked": true, "phase": "interrupted"})),
            s("error", "Interrupted")
        );
        assert_eq!(
            status(json!({"tracked": true, "phase": "compacting", "activity": "busy"})),
            s("working", "Compacting")
        );
        assert_eq!(
            status(json!({"tracked": true, "phase": "starting", "activity": "busy"})),
            s("starting", "Starting")
        );
        assert_eq!(
            status(json!({"tracked": true, "phase": "working", "activity": "busy"})),
            s("working", "Working")
        );
        assert_eq!(
            status(
                json!({"tracked": true, "phase": "idle", "activity": "idle", "process_work": {"count": 2}})
            ),
            s("background", "Background")
        );
        assert_eq!(
            status(
                json!({"tracked": true, "phase": "idle", "activity": "idle", "schedules": {"count": 1}})
            ),
            s("scheduled", "Scheduled")
        );
        assert_eq!(
            status(
                json!({"tracked": true, "run_id": "r", "conversation_id": "c", "phase": "idle", "activity": "idle",
                "coordination_wait": {"schema": 1, "status": "ok", "run_id": "r", "conversation_id": "c", "count": 1,
                    "items": [{"state": "awaiting_result"}]}})
            ),
            s("waiting", "Waiting for result")
        );
        assert_eq!(
            status(json!({"tracked": true, "phase": "idle", "activity": "idle"})),
            s("ready", "Ready")
        );
        // zerus-yj7ef: an idle DeepSeek listing row, with the count its bridge's
        // listJobs summary gives (null from an older bridge: unknown).
        let dsh = |count: Value| {
            json!({"tracked": true, "backend": "dsh", "account_id": "native-dsh", "state": "running",
                "phase": "idle", "activity": "idle",
                "process_work": {"count": count, "started_at": null, "command": "", "sampled_at": 1.0}})
        };
        assert_eq!(status(dsh(json!(1))), s("background", "Background"));
        assert_eq!(status(dsh(json!(0))), s("ready", "Ready"));
        assert_eq!(status(dsh(Value::Null)), s("ready", "Ready"));
        assert_eq!(
            status(json!({"tracked": true, "activity": "unknown"})),
            s("ready", "Status unknown")
        );
        assert_eq!(
            status(json!({"tracked": true, "activity": "launching"})),
            s("starting", "Connecting")
        );
    }

    #[test]
    fn a_keep_warm_ping_turn_reads_as_ready_not_work() {
        let warm = json!({"enabled": true, "until": null, "revision": 2, "state": "warming",
            "next_at": null, "reason": "", "turn_active": true});
        let ping = row(
            &json!({"tracked": true, "state": "running", "process_state": "running",
            "phase": "working", "activity": "busy", "conversation_id": "c", "run_id": "r",
            "reply_id": "7:1.0", "keep_warm": warm}),
        );
        assert_eq!(
            (ping.status.as_str(), ping.caption.as_str()),
            ("ready", "Warming cache")
        );
        assert!(
            ping.unread_candidate,
            "the previous reply stays the candidate"
        );
        assert_eq!(ping.keep_warm.as_ref().unwrap()["revision"], 2);
        assert_eq!(
            serde_json::to_value(&ping).unwrap()["keep_warm"]["turn_active"],
            true
        );
        // The person's own turn, or a ping that also needs a decision, is not quiet.
        let mut working = json!({"tracked": true, "phase": "working", "activity": "busy",
            "keep_warm": {"enabled": true, "turn_active": false}});
        assert_eq!(row(&working).status, "working");
        working["keep_warm"]["turn_active"] = json!(true);
        working["phase"] = json!("approval");
        assert_eq!(row(&working).status, "attention");
        assert_eq!(
            row(&json!({"tracked": true, "activity": "idle"})).keep_warm,
            None
        );
    }

    #[test]
    fn background_summary_counts_commands() {
        let view = row(
            &json!({"tracked": true, "phase": "idle", "activity": "idle",
            "process_work": {"count": 2, "command": "npm run dev", "started_at": 1787840000.0}}),
        );
        assert_eq!(view.summary, "2 running commands: npm run dev");
        assert_eq!(view.turn_started, Some(1787840000.0));
        assert_eq!(view.background, 2);
        assert_eq!(serde_json::to_value(&view).unwrap()["background"], 2);
        assert_eq!(row(&json!({})).background, -1);
    }

    #[test]
    fn worktrees_name_their_main_checkout_and_detached_heads_say_so() {
        let worktree = row(
            &json!({"git_worktree": true, "git_common_dir": "/home/example/src/sample-project/.git",
            "git_root": "/home/example/src/sample-project-tests"}),
        );
        assert_eq!(worktree.folder, "sample-project");
        let bare =
            row(&json!({"git_worktree": true, "git_common_dir": "/home/example/src/sample.git"}));
        assert_eq!(bare.folder, "sample");
        let detached = row(&json!({"cwd": "C:\\Users\\example\\docs-site", "git_detached": true}));
        assert_eq!(detached.folder, "docs-site");
        assert_eq!(detached.branch.as_deref(), Some("detached HEAD"));
    }

    #[test]
    fn deepseek_rows_name_their_agent_and_muting_needs_this_conversation() {
        let view = row(&json!({"cmd": "dsh", "conversation_id": "c",
            "notification_preferences": preferences()}));
        assert_eq!(view.agent, "deepseek");
        assert!(view.muted);
        let other = row(&json!({"cmd": "codex", "conversation_id": "d",
            "notification_preferences": preferences()}));
        assert!(!other.muted);
        // U43: the host applies a team member's default mute, so a revision 0
        // preference already reads muted on this desktop; a recorded unmute wins.
        let team = row(&json!({"conversation_id": "c",
            "notification_preferences": {"conversation_id": "c", "muted": true, "revision": 0, "suppressed": {"reply_id": null, "attention_signature": null, "optional_question_ids": [], "main_attention": null, "child_attention": {}}}}));
        assert!(team.muted);
        let chosen = row(&json!({"conversation_id": "c",
            "notification_preferences": {"conversation_id": "c", "muted": false, "revision": 1, "suppressed": {"reply_id": null, "attention_signature": null, "optional_question_ids": [], "main_attention": null, "child_attention": {}}}}));
        assert!(!chosen.muted);
        let partial = row(&json!({"cmd": "dsh", "conversation_id": "c",
            "notification_preferences": {"conversation_id": "c", "muted": true}}));
        assert!(!partial.muted, "preferences must be complete");
    }

    #[test]
    fn summaries_are_bounded_and_simplified() {
        let long = "word ".repeat(200);
        let view = row(
            &json!({"tracked": true, "phase": "working", "activity": "busy", "activity_summary": long}),
        );
        assert_eq!(view.summary.chars().count(), SUMMARY_CHARS + 1);
        assert!(view.summary.ends_with('\u{2026}'));
        assert!(!view.summary.contains("  "));
    }

    #[test]
    fn rows_serialize_with_snake_case_fields() {
        let value =
            serde_json::to_value(row(&json!({"name": "a/b/c", "last_event_at": 2.5}))).unwrap();
        for field in [
            "name",
            "title",
            "agent",
            "status",
            "caption",
            "phase",
            "attention",
            "unread",
            "muted",
            "machine",
            "project",
            "folder",
            "branch",
            "model",
            "effort",
            "summary",
            "updated_at",
            "turn_started",
            "run_id",
            "conversation_id",
        ] {
            assert!(value.get(field).is_some(), "{field}");
        }
        assert_eq!(value["updated_at"], 2.5);
    }

    #[test]
    fn discovered_terminal_has_no_agent_authority_even_with_an_agent_name() {
        let mut raw = json!({"name":"opencode", "cmd":"opencode", "created":101,
            "activity_summary":"Status unavailable",
            "discovered_terminal":{"id":"234:1:101","program":"codex"}});
        let view = row(&raw);
        assert_eq!(view.discovered_terminal.unwrap().program, "codex");
        assert_eq!(view.agent, "tmux");
        assert_eq!(view.caption, "tmux");
        assert!(view.summary.is_empty());
        assert!(view.terminal_supported);
        assert!(!view.bulk_lifecycle_supported);
        raw["created"] = json!(102);
        assert!(row(&raw).discovered_terminal.is_none());
        raw["created"] = json!(101);
        raw["run_id"] = json!("real-run");
        assert!(row(&raw).discovered_terminal.is_none());
    }

    #[test]
    fn action_fields_follow_the_catalog_row() {
        let view = row(
            &json!({"name": "claude/p/t", "conversation_id": "conv-1", "state": "paused",
            "resumable": true, "archive_id": "a1", "allowed_actions": ["rename"],
            "action_reasons": {"pause": "already paused", "x": 3},
            "attention_signature": "sig", "reply_id": "rep-1",
            "read": {"conversation_id": "conv-1", "reply_id": "rep-0"}}),
        );
        assert_eq!(view.allowed_actions, Some(vec!["rename".to_owned()]));
        assert!(view.shared_read);
        assert_eq!(view.read_reply_id.as_deref(), Some("rep-0"));
        assert_eq!(view.read_attention_signature, None);
        assert_eq!(view.state, "paused");
        assert!(view.resumable);
        assert_eq!(view.archive_id.as_deref(), Some("a1"));
        assert_eq!(view.reply_id.as_deref(), Some("rep-1"));
        assert_eq!(view.action_reasons.len(), 1);
        let other = row(
            &json!({"conversation_id": "conv-1", "attention_signature": "sig",
            "read": {"conversation_id": "conv-2", "reply_id": "rep-0"}}),
        );
        assert_eq!(other.read_reply_id, None);
        assert_eq!(row(&json!({"name": "a/b/c"})).allowed_actions, None);
        assert!(!row(&json!({"name": "a/b/c"})).shared_read);
    }

    /// The rows the frontend's action tests build their menus from
    /// (`tests/fixtures/action-rows.json`) are what this projection gives.
    #[test]
    fn the_shared_action_rows_are_the_projection() {
        let fixture: Value =
            serde_json::from_str(include_str!("../tests/fixtures/action-rows.json")).unwrap();
        let cases = fixture["rows"].as_array().unwrap();
        assert!(cases.len() >= 4);
        for case in cases {
            assert_eq!(
                serde_json::to_value(row(&case["hgs"])).unwrap(),
                case["view"],
                "{}",
                case["case"]
            );
        }
    }

    #[test]
    fn bulk_lifecycle_defaults_to_true_except_for_opencode() {
        assert!(row(&json!({"cmd": "claude"})).bulk_lifecycle_supported);
        assert!(!row(&json!({"cmd": "opencode"})).bulk_lifecycle_supported);
        assert!(!row(&json!({"agent": "opencode"})).bulk_lifecycle_supported);
        assert!(
            row(&json!({"cmd": "opencode", "bulk_lifecycle_supported": true}))
                .bulk_lifecycle_supported
        );
        assert!(
            !row(&json!({"cmd": "claude", "bulk_lifecycle_supported": false}))
                .bulk_lifecycle_supported
        );
        assert!(
            row(&json!({"cmd": "claude", "bulk_lifecycle_supported": "no"}))
                .bulk_lifecycle_supported
        );
    }

    #[test]
    fn terminal_and_cwd_fields_follow_the_qt_client() {
        let plain = row(&json!({"cmd": "claude", "cwd": "/home/example/sample/project"}));
        assert_eq!(plain.cwd, "/home/example/sample/project");
        assert_eq!(plain.folder, "project");
        assert!(plain.terminal_supported && !plain.terminal_reported);
        assert!(!plain.terminal_attach_supported && !plain.terminal_attach_reported);
        for cmd in ["dsh", "opencode"] {
            assert!(!row(&json!({ "cmd": cmd })).terminal_supported, "{cmd}");
        }
        assert!(!row(&json!({"agent": "opencode"})).terminal_supported);
        let reported = row(&json!({"cmd": "dsh", "terminal_supported": true,
            "terminal_attach_supported": false}));
        assert!(reported.terminal_supported && reported.terminal_reported);
        assert!(!reported.terminal_attach_supported && reported.terminal_attach_reported);
        let attach = row(&json!({"terminal_attach_supported": true, "terminal_supported": "yes"}));
        assert!(attach.terminal_attach_supported && attach.terminal_attach_reported);
        assert!(!attach.terminal_reported);
    }

    // G1: the New session prefill opens on the canonical folder (SessionsWindow
    // 2924), and the worktree picker counts sessions by checkout and folder
    // (WorktreePanel.h:135-139).
    #[test]
    fn the_checkout_and_the_canonical_folder_are_kept_raw() {
        let view = row(
            &json!({"cwd": "/home/example/link/project", "cwd_canonical": "/srv/example/project",
            "git_root": "/srv/example/project"}),
        );
        assert_eq!(view.cwd_canonical, "/srv/example/project");
        assert_eq!(view.git_root, "/srv/example/project");
        let plain = row(&json!({"cwd": "/home/example/notes", "git_root": 1}));
        assert_eq!(
            (plain.git_root.as_str(), plain.cwd_canonical.as_str()),
            ("", "")
        );
        // Every row carries `git_root`; `cwd_canonical` only when it has one.
        let sent = serde_json::to_value(&plain).unwrap();
        assert_eq!(sent["git_root"], json!(""));
        assert!(sent.get("cwd_canonical").is_none());
        let sent = serde_json::to_value(&view).unwrap();
        assert_eq!(sent["cwd_canonical"], json!("/srv/example/project"));
        let back: ViewRow = serde_json::from_value(serde_json::to_value(&plain).unwrap()).unwrap();
        assert_eq!(back.cwd_canonical, "");
    }

    #[test]
    fn notify_facts_carry_attachment_action_and_acknowledgement() {
        let busy = row(&json!({
            "name": "claude/sample-project/review", "attached": 2, "tracked": true,
            "phase": "approval", "conversation_id": "c", "attention_signature": "sig",
            "read": {"conversation_id": "c", "attention_signature": "sig"}
        }));
        assert!(busy.notify.attached);
        assert!(busy.notify.needs_action);
        assert!(busy.notify.acknowledged);
        let quiet =
            row(&json!({"name": "codex/sample-project/docs", "attached": 0, "tracked": true}));
        assert!(!quiet.notify.attached && !quiet.notify.needs_action && !quiet.notify.acknowledged);
        // The frontend never receives the facts.
        assert!(serde_json::to_value(&busy).unwrap().get("notify").is_none());
    }

    #[test]
    fn a_terminal_target_keeps_only_the_first_bounded_attached_client_tty() {
        let mut value = json!({"name":"sh/sample-project", "attached":2,
            "clients":["/dev/pts/7", "/dev/pts/8"]});
        assert_eq!(row(&value).notify.client_tty, "/dev/pts/7");
        // This private hint never goes to the webview.
        assert!(!serde_json::to_string(&row(&value))
            .unwrap()
            .contains("/dev/pts/7"));
        for clients in [
            json!([]),
            json!([7, "/dev/pts/8"]),
            json!(["bad\ntty"]),
            json!(["x".repeat(4097)]),
            json!({"0":"/dev/pts/7"}),
        ] {
            value["clients"] = clients;
            assert_eq!(row(&value).notify.client_tty, "");
        }
        value["clients"] = json!(["/dev/pts/7"]);
        value["attached"] = json!(0);
        assert_eq!(row(&value).notify.client_tty, "");
    }

    fn fingerprint_row() -> Value {
        json!({"name": "claude/sample-project/review", "run_id": "run-1", "conversation_id": "c",
            "tracked": true, "phase": "approval", "activity": "busy", "attention_id": "att-1",
            "last_event_at": 5.0, "activity_detail": "rm -rf scratch"})
    }

    #[test]
    fn the_attention_fingerprint_follows_the_request_and_not_the_summary() {
        let base = row(&fingerprint_row()).attention_fingerprint;
        assert!(!base.is_empty());
        let changed = |edit: &dyn Fn(&mut Value)| {
            let mut value = fingerprint_row();
            edit(&mut value);
            row(&value).attention_fingerprint
        };
        assert_ne!(base, changed(&|v| v["phase"] = json!("input")));
        assert_ne!(base, changed(&|v| v["attention_id"] = json!("att-2")));
        assert_ne!(base, changed(&|v| v["run_id"] = json!("run-2")));
        assert_ne!(
            base,
            changed(
                &|v| v["subagents"] = json!({"a": {"display_state": "input", "question_id": "q1"}})
            )
        );
        assert_eq!(
            base,
            changed(&|v| v["activity_detail"] = json!("other text"))
        );
        assert_eq!(base, changed(&|v| v["last_event_at"] = json!(9.0)));
        let mut without_id = fingerprint_row();
        without_id["attention_id"] = json!("");
        let first = row(&without_id).attention_fingerprint;
        without_id["last_event_at"] = json!(9.0);
        assert_ne!(first, row(&without_id).attention_fingerprint);
        let child = |request: &str, source: &str| {
            let mut value = fingerprint_row();
            value["subagent_source"] = json!(source);
            value["subagents"] = json!({"a": {"state": "attention", "attention_id": request}});
            row(&value).attention_fingerprint
        };
        assert_ne!(child("r1", ""), child("r2", ""));
        assert_eq!(child("r1", "hook_profiles"), base);
        let created = row(&json!({"created": 1793000000.9}));
        assert_eq!(created.created, 1793000000);
        assert!(row(&fingerprint_row()).needs_action);
    }

    #[test]
    fn acknowledged_status_covers_approval_input_recovery_and_child_input() {
        let ack = |extra: Value| {
            let mut value = json!({"name": "a/b/c", "tracked": true, "activity": "busy"});
            for (key, item) in extra.as_object().unwrap() {
                value[key] = item.clone();
            }
            row(&value)
        };
        let update = ack(json!({"phase": "working", "codex_updating": true}));
        assert_eq!(update.status, "working");
        assert_eq!(update.caption, "Updating Codex");
        assert_eq!(update.acknowledged_caption, update.caption);
        let approval = ack(json!({"phase": "approval"}));
        assert_eq!(
            (approval.status.as_str(), approval.caption.as_str()),
            ("attention", "Needs approval")
        );
        assert_eq!(approval.acknowledged_status, "ready");
        assert_eq!(approval.acknowledged_caption, "Needs approval");
        let input = ack(json!({"phase": "input"}));
        assert_eq!(input.acknowledged_status, "ready");
        assert_eq!(input.acknowledged_caption, "Needs input");
        let recovery = ack(json!({"phase": "idle", "recovery": {"state": "blocked"}}));
        assert_eq!(recovery.status, "attention");
        assert_eq!(recovery.acknowledged_status, "ready");
        assert_eq!(recovery.acknowledged_caption, "Needs attention");
        let child = ack(json!({"phase": "idle", "subagents": {"a": {"display_state": "input"}}}));
        assert_eq!(child.status, "attention");
        assert_eq!(child.acknowledged_status, "working");
        assert_eq!(child.acknowledged_caption, "Working");
        let plain = ack(json!({"phase": "tool"}));
        assert_eq!(plain.acknowledged_status, plain.status);
        assert_eq!(plain.acknowledged_caption, plain.caption);
    }

    #[test]
    fn unread_candidate_needs_a_live_conversation_reply_that_is_finished() {
        let base = json!({"name": "a/b/c", "conversation_id": "c", "reply_id": "r1",
            "tracked": true, "phase": "idle", "activity": "idle"});
        assert!(row(&base).unread_candidate);
        let with = |key: &str, value: Value| {
            let mut changed = base.clone();
            changed[key] = value;
            row(&changed).unread_candidate
        };
        assert!(!with("state", json!("archived")));
        assert!(!with("conversation_id", json!("")));
        assert!(!with("reply_id", json!("")));
        assert!(!with("activity", json!("busy")));
        assert!(row(&base).summary.is_empty());
        let mut unread = base.clone();
        unread["activity_detail"] = json!("Reply text");
        unread["attention_signature"] = json!("");
        assert!(row(&unread).unread);
    }

    fn preferences() -> Value {
        json!({"conversation_id": "c", "muted": true, "revision": 3, "suppressed": {
            "reply_id": "r1", "attention_signature": "a".repeat(64),
            "optional_question_ids": ["q1", "q2"],
            "main_attention": {"run_id": "run-1", "phase": "approval", "request_id": "x", "started_at": null},
            "child_attention": {"kid": {"phase": "input", "request_id": "", "started_at": 12.5}}}})
    }

    fn with_preferences(preferences: Value) -> ViewRow {
        row(
            &json!({"name": "a/b/c", "conversation_id": "c", "notification_preferences": preferences}),
        )
    }

    #[test]
    fn a_question_routing_switch_is_shown_only_in_its_exact_shape() {
        let routed = |routing: Value| {
            row(&json!({"name": "claude/b/c", "conversation_id": "c", "question_routing": routing}))
                .question_routing
        };
        assert_eq!(
            routed(json!({"send_to_parent": false, "revision": 2})),
            Some(json!({"send_to_parent": false, "revision": 2}))
        );
        for bad in [
            Value::Null,
            json!({"send_to_parent": "no", "revision": 2}),
            json!({"send_to_parent": true, "revision": -1}),
            json!({"send_to_parent": true}),
            json!({"send_to_parent": true, "revision": 1, "extra": 1}),
        ] {
            assert_eq!(routed(bad.clone()), None, "{bad}");
        }
        assert_eq!(row(&json!({"name": "claude/b/c"})).question_routing, None);
        // The shared contract's parse cases.
        let contract: Value = serde_json::from_str(include_str!(
            "../../../mobile/android/app/src/test/resources/question-routing-contract.json"
        ))
        .unwrap();
        for case in contract["parse"].as_array().unwrap() {
            let expected = Some(case["routing"].clone()).filter(|v| !v.is_null());
            assert_eq!(
                routed(case["question_routing"].clone()),
                expected,
                "{}",
                case["name"]
            );
        }
    }

    #[test]
    fn shared_notifications_port_the_qt_validation() {
        let valid = with_preferences(preferences());
        assert!(valid.shared_notifications && valid.muted);
        assert_eq!(valid.notification_revision, Some(3));
        let mut unmuted = preferences();
        unmuted["muted"] = json!(false);
        let unmuted = with_preferences(unmuted);
        assert!(unmuted.shared_notifications && !unmuted.muted);
        let mut cases: Vec<(&str, Value)> = Vec::new();
        let mut missing = preferences();
        missing.as_object_mut().unwrap().remove("revision");
        cases.push(("missing key", missing));
        let mut extra = preferences();
        extra["more"] = json!(1);
        cases.push(("extra key", extra));
        let mut other = preferences();
        other["conversation_id"] = json!("d");
        cases.push(("other conversation", other));
        let mut negative = preferences();
        negative["revision"] = json!(-1);
        cases.push(("negative revision", negative));
        let mut signature = preferences();
        signature["suppressed"]["attention_signature"] = json!("ABC");
        cases.push(("bad signature", signature));
        let mut unsorted = preferences();
        unsorted["suppressed"]["optional_question_ids"] = json!(["q2", "q1"]);
        cases.push(("unsorted ids", unsorted));
        let mut oversized = preferences();
        let big = json!("\u{e9}".repeat(32_000));
        oversized["suppressed"]["main_attention"]["request_id"] = big.clone();
        oversized["suppressed"]["child_attention"]["kid"]["request_id"] = big.clone();
        oversized["suppressed"]["child_attention"]["kid2"] =
            json!({"phase": "input", "request_id": big, "started_at": null});
        cases.push(("oversized", oversized));
        for (name, case) in cases {
            let view = with_preferences(case);
            assert!(!view.shared_notifications && !view.muted, "{name}");
            assert_eq!(view.notification_revision, None, "{name}");
        }
    }
}

#[cfg(test)]
mod worktree_chip_tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn a_reported_ordinary_folder_is_distinct_from_unreported_or_invalid_metadata() {
        for (value, expected) in [
            (
                json!({"git_worktree": false, "git_metadata_state": "ok"}),
                Some(false),
            ),
            (
                json!({"git_worktree": false, "git_metadata_state": "not_repo"}),
                Some(false),
            ),
            (json!({"git_worktree": false}), None),
            (
                json!({"git_worktree": false, "git_metadata_state": null}),
                None,
            ),
            (
                json!({"git_worktree": false, "git_metadata_state": "unavailable"}),
                None,
            ),
            (json!({"git_worktree": true}), Some(true)),
            (json!({}), None),
            (json!({"git_worktree": null}), None),
            (json!({"git_worktree": "false"}), None),
        ] {
            let projected = row(&value);
            assert_eq!(projected.git_worktree, expected);
            let wire = serde_json::to_value(projected).unwrap();
            assert_eq!(wire.get("git_worktree").and_then(Value::as_bool), expected);
        }
    }
    #[test]
    fn linked_checkout_chip_uses_recorded_git_metadata() {
        assert_eq!(row(&json!({"git_worktree":true,"git_root":"/srv/example/api-work","cwd":"/srv/example/api-work/src"})).worktree.as_deref(), Some("api-work"));
        assert_eq!(
            row(&json!({"git_worktree":true,"git_root":"C:\\workspace\\api-work"}))
                .worktree
                .as_deref(),
            Some("api-work")
        );
        for value in [
            json!({"git_worktree":false,"git_root":"/srv/example/api-work"}),
            json!({"git_root":"/srv/example/api-work"}),
            json!({"git_worktree":true,"cwd":"/srv/example/api-work"}),
        ] {
            let projected = row(&value);
            assert_eq!(projected.worktree, None);
            assert!(serde_json::to_value(projected)
                .unwrap()
                .get("worktree")
                .is_none());
        }
    }
}
