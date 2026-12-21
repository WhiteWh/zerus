//! One project tool call over an authenticated SSH connection. The executor
//! issues a challenge and trusts the paired caller to attest its native run.
pub(crate) mod activity;
mod apps;
#[cfg(windows)]
pub(crate) mod channel;
pub(crate) use profile::{desktop::team, enrollment};
mod context;
mod files;
pub(crate) mod jobs;
mod mcp;
mod profile;
mod providers;
mod registration;
// WhiteWh fork: a project's setup and routing (docs/fork-project-panel.md).
pub(crate) mod setup;
mod transport;

pub(crate) use mcp::{prepare_native, team_project, team_request};

use crate::{cli, config::Config, platform, state, swarm};
use base64::{engine::general_purpose::STANDARD, Engine};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::Sha256;
use std::{
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use uuid::Uuid;

const SCHEMA: u32 = 1;
const DOMAIN: &str = "zerus/project-tool/call/v1";
const MAX_CALL: usize = 16 * 1024;
const MAX_RESULT: usize = 32 * 1024;
const MAX_TIMEOUT_MS: u64 = 5_000;
const MAX_MCP_CALL: usize = 256 * 1024;
const MAX_MCP_RESULT: usize = 512 * 1024;
const MAX_MCP_TIMEOUT_MS: u64 = 25_000;
const MAX_PROVIDER_TIMEOUT_MS: u64 = 180_000;
const MAX_EXTENDED_MCP_TIMEOUT_MS: u64 = MAX_MCP_TIMEOUT_MS + MAX_PROVIDER_TIMEOUT_MS;
const MAX_CONFIGURATION: u64 = 64 * 1024;
const CONFIG_FILE: &str = "project-tools-v1.json";
type Decision<T> = Result<T, Refusal>;

#[cfg(windows)]
pub(crate) fn write_channel_reply(writer: &mut impl io::Write, reply: &Value) -> io::Result<()> {
    transport::write_message(writer, reply, MAX_MCP_RESULT + 1024)
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Call {
    schema: u32,
    request_id: Uuid,
    session: SessionRef,
    project: Project,
    #[serde(default, skip_serializing_if = "Operation::is_call")]
    operation: Operation,
    tool: String,
    arguments: Value,
    limits: Limits,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Operation {
    Discover,
    #[default]
    Call,
    Mcp,
    Team,
}

impl Operation {
    fn is_call(&self) -> bool {
        *self == Self::Call
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct SessionRef {
    name: String,
    run_id: String,
    conversation_id: String,
    machine_id: Uuid,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Project {
    id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    root: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Limits {
    timeout_ms: u64,
    max_bytes: usize,
}

impl Call {
    fn needs_conversation(&self) -> bool {
        (self.operation.is_call() || self.operation == Operation::Team)
            || (self.operation == Operation::Mcp
                && providers::Method::parse(&self.tool).is_some_and(providers::Method::invokes))
    }

    fn job_start(&self) -> bool {
        (self.operation == Operation::Call && self.tool == jobs::START)
            || (self.operation == Operation::Mcp
                && self.tool == "tools/call"
                && self.arguments["name"] == jobs::START)
    }

    fn app_start(&self) -> bool {
        (self.operation == Operation::Call && self.tool == apps::START)
            || (self.operation == Operation::Mcp
                && self.tool == "tools/call"
                && self.arguments["name"] == apps::START)
    }

    fn extended_wait(&self) -> bool {
        self.operation == Operation::Mcp
            && self.tool == "tools/call"
            && self.limits.timeout_ms > MAX_MCP_TIMEOUT_MS
    }

    fn validate(&self) -> Decision<()> {
        let field = |value: &str, max| {
            !value.is_empty()
                && value.len() <= max
                && value.trim() == value
                && !value.chars().any(char::is_control)
        };
        if self.schema != SCHEMA {
            return Err(Refusal::UnsupportedPeer);
        }
        let valid_operation = match self.operation {
            Operation::Discover => {
                self.tool.is_empty()
                    && self
                        .arguments
                        .as_object()
                        .is_some_and(|args| args.is_empty())
                    && self.session.conversation_id.is_empty()
            }
            Operation::Call => {
                field(&self.session.conversation_id, 512)
                    && field(&self.tool, 128)
                    && self.arguments.is_object()
            }
            Operation::Team => {
                matches!(self.tool.as_str(), "run" | "commit" | "report" | "recover" | "result" | "current")
                    && field(&self.session.conversation_id, 512) && self.arguments.is_object()
            }
            Operation::Mcp => {
                providers::Method::parse(&self.tool).is_some()
                    && self.arguments.is_object()
                    && if self.needs_conversation() {
                        field(&self.session.conversation_id, 512)
                    } else {
                        self.session.conversation_id.is_empty()
                    }
            }
        };
        let (max_timeout, max_bytes) = if matches!(self.operation, Operation::Mcp | Operation::Team) {
            (
                if self.extended_wait() {
                    MAX_EXTENDED_MCP_TIMEOUT_MS
                } else {
                    MAX_MCP_TIMEOUT_MS
                },
                MAX_MCP_RESULT,
            )
        } else {
            (MAX_TIMEOUT_MS, MAX_RESULT)
        };
        let max_request = if matches!(self.operation, Operation::Mcp | Operation::Team) {
            MAX_MCP_CALL
        } else {
            MAX_CALL
        };
        if serde_json::to_vec(self).map_err(|_| Refusal::InvalidRequest)?.len() > max_request {
            return Err(Refusal::RequestTooLarge);
        }
        if self.request_id.is_nil()
            || self.session.machine_id.is_nil()
            || !field(&self.session.name, 512)
            || !field(&self.session.run_id, 128)
            || !field(&self.project.id, 128)
            || !self.project.root.is_empty() && !field(&self.project.root, 4096)
            || !valid_operation
            || !(1..=max_timeout).contains(&self.limits.timeout_ms)
            || !(1..=max_bytes).contains(&self.limits.max_bytes)
        {
            return Err(Refusal::InvalidRequest);
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Refusal {
    InvalidRequest,
    RequestTooLarge,
    CheckoutMismatch,
    CatalogBusy,
    WorktreeUnverified,
    WorkspaceBusy,
    SocraticodeRoot,
    LegacyPairRootConflict,
    PairingExpired,
    PairingVerification,
    PairingScopeChanged,
    PairingAlreadyCommitted,
    PairingDesktopRequired,
    BindingArgumentMissing,
    BindingArgumentMismatch,
    StaleSession,
    ApplicationNotReady,
    WrongProject,
    PeerMismatch,
    UnsupportedPeer,
    ToolNotGranted,
    ArgumentsNotGranted,
    DuplicateRequest,
    ToolUnavailable,
    OutcomeUnknown,
    FileConflict,
    FileUnavailable,
    DeadlineExceeded,
    ResultTooLarge,
    LocalUnavailable,
}

impl Refusal {
    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::InvalidRequest => "Invalid project tool request",
            Self::RequestTooLarge => "The project tool request exceeds its size limit",
            Self::CheckoutMismatch => "The profile belongs to a different project checkout",
            Self::CatalogBusy => "The shared project catalog is busy. Try again shortly.",
            Self::WorktreeUnverified => "The selected Git worktree could not be verified",
            Self::WorkspaceBusy => "The Team worktree is still in use by an earlier request",
            Self::SocraticodeRoot => "SocratiCode requires the checkout itself as the primary root",
            Self::LegacyPairRootConflict => "The existing fixed pairing belongs to a different checkout",
            Self::PairingExpired => "This project tool pairing attempt expired",
            Self::PairingVerification => "The project tool pairing code could not be verified",
            Self::PairingScopeChanged => "The project tool pairing checkout changed",
            Self::PairingAlreadyCommitted => "The receiving computer already saved this pairing",
            Self::PairingDesktopRequired => "Pairing verification requires the active Zerus desktop",
            Self::BindingArgumentMissing => "The executable requires the checkout binding in its launcher arguments",
            Self::BindingArgumentMismatch => "The launcher arguments do not contain the exact checkout binding",
            Self::StaleSession => "The exact native session binding is no longer live",
            Self::ApplicationNotReady => {
                "The registered application has no verified ready instance"
            }
            Self::WrongProject => "The session and grant must select the exact project and root",
            Self::PeerMismatch => "The agreed project tool peer could not be verified",
            Self::UnsupportedPeer => "The peer does not support registered project tools",
            Self::ToolNotGranted => "The project tool is not granted",
            Self::ArgumentsNotGranted => {
                "The arguments are outside the approved project tool scope"
            }
            Self::DuplicateRequest => "This request ID was already dispatched",
            Self::ToolUnavailable => "The granted project tool is unavailable",
            Self::OutcomeUnknown => "The project tool connection ended with an unknown outcome",
            Self::FileConflict => "The file changed or the destination already exists",
            Self::FileUnavailable => {
                "The file or directory cannot be used inside the registered root"
            }
            Self::DeadlineExceeded => "The project tool exceeded its deadline",
            Self::ResultTooLarge => "The project tool result exceeds the requested limit",
            Self::LocalUnavailable => "Local project tool configuration or state is unavailable",
        }
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for Refusal {}

#[derive(Debug, Deserialize, Serialize)]
struct Reply {
    schema: u32,
    request_id: Uuid,
    tool: String,
    #[serde(flatten)]
    outcome: Outcome,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum Outcome {
    Ok { result: Value },
    Refused { error: Rejection },
}

#[derive(Debug, Deserialize, Serialize)]
struct Rejection {
    code: Refusal,
    message: String,
}

impl Reply {
    fn new(call: &Call, decision: Decision<Value>) -> Self {
        Self {
            schema: SCHEMA,
            request_id: call.request_id,
            tool: call.tool.clone(),
            outcome: match decision {
                Ok(result) => Outcome::Ok { result },
                Err(code) => Outcome::Refused {
                    error: Rejection {
                        code,
                        message: code.message().into(),
                    },
                },
            },
        }
    }

    fn exit_code(&self) -> i32 {
        match self.outcome {
            Outcome::Ok { .. } => 0,
            Outcome::Refused { .. } => 2,
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Grants {
    schema: u32,
    #[serde(default)]
    outbound: Vec<Grant>,
    #[serde(default)]
    inbound: Vec<Grant>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Grant {
    peer_alias: String,
    peer_machine_id: Uuid,
    project: Project,
    #[serde(default)]
    tools: Vec<String>,
    #[serde(default)]
    managed: bool,
    key: String,
}

impl Grants {
    fn load(config: &Config) -> Decision<Self> {
        let grants: Self = read_private_config(config, CONFIG_FILE)?;
        if grants.schema != SCHEMA {
            return Err(Refusal::LocalUnavailable);
        }
        Ok(grants)
    }
}

fn read_private_config<T: serde::de::DeserializeOwned>(
    config: &Config,
    filename: &str,
) -> Decision<T> {
    let path = config.dir.join(filename);
    let meta = path.symlink_metadata().map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            Refusal::ToolNotGranted
        } else {
            Refusal::LocalUnavailable
        }
    })?;
    if !meta.is_file() {
        return Err(Refusal::LocalUnavailable);
    }
    let file = platform::no_follow(fs::OpenOptions::new().read(true))
        .open(path)
        .map_err(|_| Refusal::LocalUnavailable)?;
    if !platform::verify_private_file(&file).unwrap_or(false) {
        return Err(Refusal::LocalUnavailable);
    }
    let mut bytes = Vec::new();
    file.take(MAX_CONFIGURATION + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Refusal::LocalUnavailable)?;
    if bytes.len() as u64 > MAX_CONFIGURATION {
        return Err(Refusal::LocalUnavailable);
    }
    serde_json::from_slice(state::without_bom(&bytes)).map_err(|_| Refusal::LocalUnavailable)
}

impl Grant {
    fn enabled(&self) -> bool {
        self.managed || !self.tools.is_empty()
    }

    fn wire_project(&self) -> Project {
        Project {
            id: self.project.id.clone(),
            root: if self.managed {
                String::new()
            } else {
                self.project.root.clone()
            },
        }
    }

    fn authorize(&self, call: &Call) -> Decision<()> {
        if self.peer_machine_id.is_nil() {
            return Err(Refusal::PeerMismatch);
        }
        if call.project != self.wire_project() || !self.managed && self.project.root.is_empty() {
            return Err(Refusal::WrongProject);
        }
        let permitted = if self.managed {
            registration::valid_name(&call.tool)
        } else {
            self.tools.contains(&call.tool)
        };
        if !self.enabled()
            || call.operation.is_call() && !permitted
            || matches!(call.operation, Operation::Mcp | Operation::Team) && !self.managed
        {
            return Err(Refusal::ToolNotGranted);
        }
        Ok(())
    }

    fn keyed_mac(&self) -> Decision<Hmac<Sha256>> {
        let key = STANDARD
            .decode(&self.key)
            .map_err(|_| Refusal::LocalUnavailable)?;
        if key.len() != 32 {
            return Err(Refusal::LocalUnavailable);
        }
        Hmac::<Sha256>::new_from_slice(&key).map_err(|_| Refusal::LocalUnavailable)
    }

    fn mac(&self, challenge: &Challenge, call: &Call) -> Decision<Hmac<Sha256>> {
        let mut mac = self.keyed_mac()?;
        let mut canonical = call.clone();
        canonical.arguments.sort_all_objects();
        let envelope = serde_json::to_vec(&(DOMAIN, challenge, canonical))
            .map_err(|_| Refusal::InvalidRequest)?;
        mac.update(&envelope);
        Ok(mac)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Challenge {
    schema: u32,
    machine_id: Uuid,
    nonce: Uuid,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct SignedCall {
    call: Call,
    proof: String,
}

pub(crate) fn valid_project_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 128 && id.trim() == id && !id.chars().any(char::is_control)
}

pub(crate) fn supports_native(agent: &str) -> bool {
    context::Adapter::parse(agent).is_some()
}

pub(crate) fn check_team_receiver(config: &Config, receiver: Uuid) -> cli::Result<()> {
    if local_machine(config) != Ok(receiver) {
        return Err(cli::Error::new(2, Refusal::PeerMismatch.message()));
    }
    Ok(())
}

pub(crate) fn check_team_peer(config: &Config, project: &str, executor: Uuid) -> cli::Result<()> {
    let eligible = || -> Decision<()> {
        unique_grant(Grants::load(config)?.outbound.into_iter().filter(|grant| {
            grant.managed && grant.project.id == project && grant.project.root.is_empty()
                && grant.peer_machine_id == executor
        }), Refusal::ToolNotGranted).map(drop)
    };
    eligible().map_err(|reason| cli::Error::new(2, reason.message()))
}

fn local_machine(config: &Config) -> Decision<Uuid> {
    swarm::existing_local_node_id(config)
        .and_then(|id| Uuid::parse_str(&id).ok())
        .filter(|id| !id.is_nil())
        .ok_or(Refusal::LocalUnavailable)
}

fn catalog_refusal(error: anyhow::Error) -> Refusal {
    if swarm::catalog_busy(&error) {
        Refusal::CatalogBusy
    } else {
        Refusal::LocalUnavailable
    }
}

fn prove_live(config: &Config, call: &Call) -> Decision<()> {
    let verify_session = || {
        let record = state::session_graph::project_tool_session().ok_or(Refusal::StaleSession)?;
        if record["name"] != call.session.name
            || record["run_id"] != call.session.run_id
            || (call.needs_conversation()
                && record["conversation_id"].as_str()
                    != Some(call.session.conversation_id.as_str()))
        {
            return Err(Refusal::StaleSession);
        }
        let id = record["session_id"].as_str().ok_or(Refusal::StaleSession)?;
        Ok((id.to_owned(), record["layout"] == "id"))
    };
    let (session_id, id_layout) = verify_session()?;
    match swarm::project_tool_membership(
        config,
        &call.session.machine_id.to_string(),
        &call.session.name,
        &session_id,
        id_layout,
        &call.project.id,
    )
    .map_err(catalog_refusal)?
    {
        Some(true) if verify_session()? == (session_id, id_layout) => Ok(()),
        Some(true) => Err(Refusal::StaleSession),
        Some(false) => Err(Refusal::WrongProject),
        None => Err(Refusal::PeerMismatch),
    }
}

fn read_call(mut input: impl Read) -> Decision<Call> {
    let mut bytes = Vec::new();
    input
        .by_ref()
        .take(MAX_MCP_CALL as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Refusal::InvalidRequest)?;
    if bytes.len() > MAX_MCP_CALL {
        return Err(Refusal::RequestTooLarge);
    }
    serde_json::from_slice(state::without_bom(&bytes)).map_err(|_| Refusal::InvalidRequest)
}

pub(crate) fn dispatch(
    config: Config,
    alias: &str,
    args: &[String],
    dry: bool,
) -> cli::Result<i32> {
    if args.first().is_some_and(|command| command == "profile") {
        if !alias.is_empty() || dry {
            return Err(cli::Error::new(
                2,
                "Manage project profiles on the project computer",
            ));
        }
        return profile::command(&config, &args[1..]);
    }
    if args.first().is_some_and(|command| command == "desktop") && alias.is_empty() && !dry {
        return profile::desktop::command(&config, &args[1..]);
    }
    if let [operation, project] = args {
        if operation == "mcp" && alias.is_empty() && !dry {
            return mcp::serve(config, project);
        }
    }
    if args != ["call", "--json"] || dry || alias.is_empty() {
        return Err(cli::Error::new(
            2,
            "usage: hgs @host project-tool call --json",
        ));
    }
    let call =
        read_call(io::stdin().lock()).map_err(|refusal| cli::Error::new(2, refusal.message()))?;
    let prepared = (|| {
        call.validate()?;
        let grants = Grants::load(&config)?;
        let grant = unique_grant(
            grants
                .outbound
                .into_iter()
                .filter(|grant| grant.project.id == call.project.id),
            Refusal::WrongProject,
        )?;
        if grant.peer_alias != alias {
            return Err(Refusal::PeerMismatch);
        }
        grant.authorize(&call)?;
        prove_live(&config, &call)?;
        Ok(grant)
    })();
    let reply = match prepared {
        Ok(grant) => transport::connect(&config, &call, &grant).map_err(|reason| {
            cli::Error::new(
                3,
                format!(
                    "Project tool request {}: {}",
                    call.request_id,
                    reason.message()
                ),
            )
        })?,
        Err(code) => Reply::new(&call, Err(code)),
    };
    println!(
        "{}",
        serde_json::to_string(&reply).map_err(io::Error::other)?
    );
    Ok(reply.exit_code())
}

fn unique_grant(mut candidates: impl Iterator<Item = Grant>, missing: Refusal) -> Decision<Grant> {
    let first = candidates.next().ok_or(missing)?;
    if candidates.next().is_some() {
        return Err(Refusal::LocalUnavailable);
    }
    Ok(first)
}

#[derive(Clone, Copy)]
struct ApprovedCall<'a> {
    request_id: Uuid,
    root: &'a Path,
    project: &'a Project,
    workspace: Option<&'a str>,
    session: &'a SessionRef,
    managed: bool,
    operation: Operation,
    permitted_tools: &'a [String],
    tool: &'a str,
    arguments: &'a Value,
    started: Instant,
    deadline: Instant,
    max_bytes: usize,
}

impl ApprovedCall<'_> {
    fn journal_project(&self) -> std::borrow::Cow<'_, str> {
        match self.workspace {
            // Project IDs exclude control characters. This private key keeps
            // the existing journal indexes and the original default records.
            Some(workspace) => format!("{}\n{workspace}", self.project.id).into(),
            None => self.project.id.as_str().into(),
        }
    }
}

fn authorize_and_dispatch(
    config: &Config,
    peer_alias: &str,
    challenge: &Challenge,
    signed: &SignedCall,
    execute: impl FnOnce(ApprovedCall<'_>) -> Decision<Value>,
) -> Decision<Value> {
    let call = &signed.call;
    call.validate()?;
    let grants = Grants::load(config)?;
    let mut candidates = grants
        .inbound
        .into_iter()
        .filter(|grant| {
            grant.peer_machine_id == call.session.machine_id && grant.peer_alias == peer_alias
        })
        .peekable();
    if candidates.peek().is_none() {
        return Err(Refusal::PeerMismatch);
    }
    let grant = unique_grant(
        candidates.filter(|grant| grant.project.id == call.project.id),
        Refusal::WrongProject,
    )?;
    // Check the proof before consulting any path or calling the executor.
    let proof = STANDARD
        .decode(&signed.proof)
        .map_err(|_| Refusal::PeerMismatch)?;
    grant
        .mac(challenge, call)?
        .verify_slice(&proof)
        .map_err(|_| Refusal::PeerMismatch)?;
    grant.authorize(call)?;
    let root = resolve_root(&grant.project)?;
    let started = Instant::now();
    let deadline = started + Duration::from_millis(call.limits.timeout_ms);
    let approved = ApprovedCall {
        request_id: call.request_id,
        root: &root,
        project: &grant.project,
        workspace: None,
        session: &call.session,
        managed: grant.managed,
        operation: call.operation,
        permitted_tools: &grant.tools,
        tool: &call.tool,
        arguments: &call.arguments,
        started,
        deadline,
        max_bytes: call.limits.max_bytes,
    };
    let max_bytes = approved.max_bytes;
    // Job admission claims this same replay ledger atomically with the
    // durable job identity. A duplicate can then return that exact job.
    if call.needs_conversation() && !(grant.managed && (call.job_start() || call.app_start())) {
        reserve_request(&config.state, &call.session, approved.request_id)?;
    }
    let result = execute(approved)?;
    if Instant::now() >= deadline {
        return Err(
            if files::tool(&call.tool).is_some_and(files::FileTool::mutates)
                || (grant.managed && (call.job_start() || call.app_start()))
                || (call.operation == Operation::Mcp && call.needs_conversation())
            {
                Refusal::OutcomeUnknown
            } else {
                Refusal::DeadlineExceeded
            },
        );
    }
    let bytes = serde_json::to_vec(&result).map_err(|_| Refusal::ToolUnavailable)?;
    if bytes.len() > max_bytes {
        return Err(Refusal::ResultTooLarge);
    }
    Ok(result)
}

fn resolve_root(project: &Project) -> Decision<PathBuf> {
    let configured = Path::new(&project.root);
    if !configured.is_absolute() {
        return Err(Refusal::WrongProject);
    }
    let canonical = platform::canonical(configured).map_err(|_| Refusal::WrongProject)?;
    if canonical.as_os_str() != configured.as_os_str() || !canonical.is_dir() {
        return Err(Refusal::WrongProject);
    }
    Ok(canonical)
}

fn request_database(state: &Path) -> anyhow::Result<rusqlite::Connection> {
    let directory = state.join("project-tools");
    platform::owner_only_dir(&directory)?;
    anyhow::ensure!(platform::verify_private(
        &directory,
        platform::Private::Directory
    )?);
    let path = directory.join("calls.sqlite3");
    let flags = rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE
        | rusqlite::OpenFlags::SQLITE_OPEN_CREATE
        | rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let db = rusqlite::Connection::open_with_flags(path, flags)?;
    db.busy_timeout(Duration::from_secs(1))?;
    db.execute_batch(
        "PRAGMA synchronous = FULL;
            CREATE TABLE IF NOT EXISTS calls (
                machine_id TEXT NOT NULL,
                request_id TEXT NOT NULL,
                PRIMARY KEY (machine_id, request_id)
            ) WITHOUT ROWID;",
    )?;
    Ok(db)
}

fn reserve_request(state: &Path, session: &SessionRef, request_id: Uuid) -> Decision<()> {
    let reserve = || -> anyhow::Result<_> {
        Ok(request_database(state)?.execute(
            "INSERT INTO calls (machine_id, request_id) VALUES (?1, ?2) ON CONFLICT DO NOTHING",
            (session.machine_id.to_string(), request_id.to_string()),
        )?)
    };
    match reserve() {
        Ok(1) => Ok(()),
        Ok(_) => Err(Refusal::DuplicateRequest),
        Err(_) => Err(Refusal::LocalUnavailable),
    }
}

#[cfg(test)]
mod tests;
