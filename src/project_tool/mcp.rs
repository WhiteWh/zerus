//! Native MCP frontend for the selected project's authenticated tools.
use super::*;
use serde_json::json;
use std::io::{BufRead, Write};

const SERVER: &str = "zerus_project";
// Allow a bounded initial policy lookup and the actual call to acquire the
// existing broker pipe. The executor independently caps each provider.
const CLIENT_TIMEOUT_MS: u64 = MAX_EXTENDED_MCP_TIMEOUT_MS
    + 2 * transport::EXCHANGE_TIMEOUT.as_millis() as u64
    + transport::REPLY_GRACE_MS
    + transport::LOCAL_REPLY_GRACE_MS;
const MAX_IN_FLIGHT_TOOLS: usize = 3;
const SUPPORTED_PROTOCOLS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

#[derive(Debug)]
pub(super) struct ToolFailure {
    pub(super) reason: Refusal,
    pub(super) request_id: Option<Uuid>,
}

impl From<Refusal> for ToolFailure {
    fn from(reason: Refusal) -> Self {
        Self {
            reason,
            request_id: None,
        }
    }
}

fn granted(grant: &Grant) -> bool {
    grant.managed
        || grant
            .tools
            .iter()
            .any(|tool| registration::valid_name(tool))
}

fn selected(grants: Grants, project: &str) -> Decision<Grant> {
    unique_grant(
        grants
            .outbound
            .into_iter()
            .filter(|grant| grant.project.id == project),
        Refusal::ToolNotGranted,
    )
    .and_then(|grant| {
        if granted(&grant) {
            Ok(grant)
        } else {
            Err(Refusal::ToolNotGranted)
        }
    })
}

fn refusal(reason: Refusal) -> cli::Error {
    cli::Error::new(2, reason.message())
}

fn valid_project(project: &str) -> bool {
    !project.is_empty()
        && project.len() <= 128
        && project.trim() == project
        && !project.chars().any(char::is_control)
}

/// A native override already in the user's Qwen command takes precedence.
fn needs_config(args: &[String]) -> bool {
    !args.is_empty()
        && !args
            .iter()
            .take_while(|arg| *arg != "--")
            .any(|arg| arg == "--mcp-config" || arg.starts_with("--mcp-config="))
}

fn add_config(args: &mut Vec<String>, path: &Path) {
    if needs_config(args) {
        let at = args
            .iter()
            .position(|arg| arg == "--")
            .unwrap_or(args.len());
        args.splice(
            at..at,
            ["--mcp-config".into(), path.to_string_lossy().into_owned()],
        );
    }
}

pub(super) fn settings(
    executable: &Path,
    project: &str,
    environment: Value,
    managed: bool,
    adapter: context::Adapter,
) -> Value {
    let mut settings = json!({"mcpServers": {SERVER: {
        "command": executable,
        "args": ["project-tool", "mcp", project],
        "env": environment
    }}});
    if managed {
        settings["mcpServers"][SERVER]["timeout"] = json!(CLIENT_TIMEOUT_MS);
        if adapter == context::Adapter::Qwen {
            settings["mcpServers"][SERVER]["trust"] = json!(false);
        }
    }
    settings
}

pub(crate) struct NativeMcp {
    path: tempfile::TempPath,
    pub(crate) managed_binding: Option<Value>,
}

impl AsRef<Path> for NativeMcp {
    fn as_ref(&self) -> &Path {
        self.path.as_ref()
    }
}

pub(crate) fn prepare_native(
    config: &Config,
    agent: &str,
    name: &str,
    id: &str,
    run: &str,
    id_layout: bool,
    base: &mut Vec<String>,
    resume: &mut Vec<String>,
) -> cli::Result<Option<NativeMcp>> {
    prepare_native_with_image(
        config,
        agent,
        name,
        id,
        run,
        id_layout,
        base,
        resume,
        crate::self_exec::current,
    )
}

pub(super) fn prepare_native_with_image(
    config: &Config,
    agent: &str,
    name: &str,
    id: &str,
    run: &str,
    id_layout: bool,
    base: &mut Vec<String>,
    resume: &mut Vec<String>,
    image: impl FnOnce() -> io::Result<std::path::PathBuf>,
) -> cli::Result<Option<NativeMcp>> {
    let Some(adapter) = context::Adapter::parse(agent) else {
        return Ok(None);
    };
    let inject_base = needs_config(base);
    let inject_resume = needs_config(resume);
    if !inject_base && !inject_resume {
        return Ok(None);
    }
    // An explicit owner override wins. Do not certify a run when one of
    // its runnable recipes uses a different MCP configuration.
    let exclusive = (base.is_empty() || inject_base) && (resume.is_empty() || inject_resume);
    let grants = match Grants::load(config) {
        Ok(grants) if grants.outbound.iter().any(granted) => grants,
        Ok(_) | Err(Refusal::ToolNotGranted) => return Ok(None),
        Err(reason) => return Err(refusal(reason)),
    };
    let project = swarm::project_tool_launch_project(config, name, id, id_layout)
        .map_err(|_| refusal(Refusal::LocalUnavailable))?;
    let Some(project) = project.filter(|id| valid_project(id)) else {
        return Ok(None);
    };
    let grant = match selected(grants, &project) {
        Ok(grant) => grant,
        Err(Refusal::ToolNotGranted) => return Ok(None),
        Err(reason) => return Err(refusal(reason)),
    };
    if adapter == context::Adapter::Claude && !grant.managed {
        return Ok(None);
    }
    let executable = image()?;
    let directory = config.state.join("project-tools").join("mcp");
    platform::owner_only_dir(&directory)?;
    if !platform::verify_private(&directory, platform::Private::Directory)? {
        return Err(refusal(Refusal::LocalUnavailable));
    }
    // MCP clients inherit only their small default environment. Pass the
    // launch identity and local hgs directories explicitly to this child.
    let mut context = json!({
        "HGS_SESSION": name, "HGS_SESSION_ID": id, "HGS_RUN_ID": run,
        "HGS_STATE_DIR": config.state, "HGS_CONFIG_DIR": config.dir,
    });
    for key in ["HGS_SELF", "HGS_PEERS", "HGS_SSH"] {
        if let Ok(value) = std::env::var(key) {
            context[key] = json!(value);
        }
    }
    let mut file = tempfile::Builder::new()
        .suffix(".json")
        .tempfile_in(directory)?;
    serde_json::to_writer(
        &mut file,
        &settings(&executable, &project, context, grant.managed, adapter),
    )
    .map_err(io::Error::other)?;
    file.flush()?;
    let config_path = file.into_temp_path();
    add_config(base, &config_path);
    add_config(resume, &config_path);
    let managed_binding = (grant.managed && exclusive).then(|| {
        json!({"project_id":project,"executor":grant.peer_machine_id,"run_id":run})
    });
    Ok(Some(NativeMcp { path: config_path, managed_binding }))
}

pub(crate) fn team_project(config: &Config) -> Option<String> {
    let record = state::session_graph::project_tool_session()?;
    let prepared = &record["project_tools_native"];
    let project = prepared["project_id"].as_str()?;
    let route = selected(Grants::load(config).ok()?, project).ok()?;
    (route.managed && prepared["executor"] == json!(route.peer_machine_id)
        && prepared["run_id"] == record["run_id"]).then(|| project.to_owned())
}

pub(crate) fn team_request(
    config: &Config, project: &str, operation: &str, input: &Value,
) -> cli::Result<Value> {
    invoke(config, project, Operation::Team, operation, input)
        .map_err(|failure| refusal(failure.reason))
}

/// WhiteWh fork (docs/fork-project-panel.md): the desktop grants a session its
/// project's agent pool started once the session's exact run is listed, moments
/// after the agent starts. A call refused as not granted in this server's first
/// minutes waits for that grant for a bounded time instead of failing the agent's
/// first look at the project. A refused call never ran, so asking again is safe.
static STARTED: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
const GRANT_WINDOW: std::time::Duration = std::time::Duration::from_secs(90);
const GRANT_WAIT: std::time::Duration = std::time::Duration::from_secs(30);
const GRANT_POLL: std::time::Duration = std::time::Duration::from_secs(2);

fn invoke(
    config: &Config,
    project: &str,
    operation: Operation,
    tool: &str,
    arguments: &Value,
) -> Result<Value, ToolFailure> {
    let started = *STARTED.get_or_init(std::time::Instant::now);
    let give_up = std::time::Instant::now() + GRANT_WAIT;
    loop {
        let result = invoke_once(config, project, operation, tool, arguments);
        match &result {
            Err(failure) if waits_for_grant(failure, started.elapsed(), give_up) => std::thread::sleep(GRANT_POLL),
            _ => return result,
        }
    }
}

fn waits_for_grant(failure: &ToolFailure, running: std::time::Duration, give_up: std::time::Instant) -> bool {
    failure.reason == Refusal::ToolNotGranted
        && failure.request_id.is_none()
        && running < GRANT_WINDOW
        && std::time::Instant::now() + GRANT_POLL < give_up
}

fn invoke_once(
    config: &Config,
    project: &str,
    operation: Operation,
    tool: &str,
    arguments: &Value,
) -> Result<Value, ToolFailure> {
    let grant = selected(Grants::load(config)?, project)?;
    let record = state::session_graph::project_tool_session().ok_or(Refusal::StaleSession)?;
    let adapter = record["agent"]
        .as_str()
        .and_then(context::Adapter::parse)
        .ok_or(Refusal::StaleSession)?;
    if adapter == context::Adapter::Claude && !grant.managed {
        return Err(Refusal::ToolNotGranted.into());
    }
    let field = |name: &str| {
        record[name]
            .as_str()
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .ok_or(Refusal::StaleSession)
    };
    let full_mcp = operation == Operation::Mcp;
    let needs_conversation = operation.is_call() || operation == Operation::Team
        || full_mcp && providers::Method::parse(tool).is_some_and(providers::Method::invokes);
    let target = if full_mcp && tool == "tools/call" {
        Some((arguments["name"].as_str().unwrap_or_default(), &arguments["arguments"]))
    } else if operation.is_call() {
        Some((tool, arguments))
    } else { None };
    let request_id = match target {
        Some((jobs::START, args)) => jobs::request_id(&args["request_id"])?,
        Some((name, args)) if (name == apps::START || files::tool(name).is_some_and(files::FileTool::mutates))
            && args.get("request_id").is_some() => jobs::request_id(&args["request_id"])?,
        _ => Uuid::new_v4(),
    };
    let call = Call {
        schema: SCHEMA,
        request_id,
        session: SessionRef {
            name: field("name")?,
            run_id: field("run_id")?,
            conversation_id: if needs_conversation {
                field("conversation_id")?
            } else {
                String::new()
            },
            machine_id: local_machine(config)?,
        },
        project: grant.wire_project(),
        operation,
        tool: tool.into(),
        arguments: arguments.clone(),
        limits: Limits {
            timeout_ms: if operation == Operation::Team || full_mcp && tool != "zerus/catalog" {
                MAX_MCP_TIMEOUT_MS
            } else {
                MAX_TIMEOUT_MS
            },
            max_bytes: if full_mcp || operation == Operation::Team {
                MAX_MCP_RESULT
            } else if operation.is_call() && !(grant.managed && files::tool(tool).is_some()) {
                4096
            } else {
                MAX_RESULT
            },
        },
    };
    call.validate()?;
    grant.authorize(&call)?;
    prove_live(config, &call)?;
    dispatch(call, &grant, |call| {
        transport::connect(config, call, &grant)
    })
}

pub(super) fn dispatch(
    mut call: Call,
    grant: &Grant,
    mut exchange: impl FnMut(&Call) -> Decision<Reply>,
) -> Result<Value, ToolFailure> {
    if call.operation == Operation::Mcp && call.tool == "tools/call" {
        if let Some(name) = call.arguments["name"]
            .as_str()
            .filter(|name| providers::registered_tool(name))
        {
            let mut probe = call.clone();
            probe.request_id = Uuid::new_v4();
            probe.tool = "zerus/tool-timeout".into();
            probe.arguments = json!({"name":name});
            probe.session.conversation_id.clear();
            probe.limits.timeout_ms = MAX_TIMEOUT_MS;
            probe.limits.max_bytes = 256;
            let reply = exchange(&probe).map_err(|error| {
                if error == Refusal::OutcomeUnknown {
                    Refusal::ToolUnavailable
                } else {
                    error
                }
            })?;
            match reply.outcome {
                Outcome::Ok { result } => {
                    call.limits.timeout_ms = result["timeout_ms"]
                        .as_u64()
                        .filter(|timeout| (1..=MAX_EXTENDED_MCP_TIMEOUT_MS).contains(timeout))
                        .ok_or(Refusal::ToolUnavailable)?;
                }
                Outcome::Refused { error } => return Err(error.code.into()),
            }
        }
    }
    call.validate()?;
    grant.authorize(&call)?;
    let failed = |reason| ToolFailure {
        reason,
        request_id: matches!(reason, Refusal::OutcomeUnknown | Refusal::FileConflict)
            .then_some(call.request_id),
    };
    let reply = exchange(&call).map_err(failed)?;
    match reply.outcome {
        Outcome::Ok { result } => match call.operation {
            Operation::Discover => {
                visible_tools(&result, &grant.tools, grant.managed).map_err(Into::into)
            }
            Operation::Call | Operation::Mcp | Operation::Team if result.is_object() => Ok(result),
            Operation::Call | Operation::Mcp | Operation::Team => Err(Refusal::ToolUnavailable.into()),
        },
        Outcome::Refused { error } => Err(failed(error.code)),
    }
}

pub(super) fn visible_tools(result: &Value, allowed: &[String], managed: bool) -> Decision<Value> {
    let tools = result["tools"].as_array().ok_or(Refusal::ToolUnavailable)?;
    if (!managed && tools.len() != 1)
        || tools.len()
            > profile::MAX_TOOLS
                + files::TOOL_COUNT
                + jobs::TOOL_COUNT
                + apps::TOOL_COUNT
                + context::TOOL_COUNT
    {
        return Err(Refusal::ToolUnavailable);
    }
    let mut names = std::collections::BTreeSet::new();
    let mut exposed = Vec::with_capacity(tools.len());
    for entry in tools {
        let tool: registration::Tool =
            serde_json::from_value(entry.clone()).map_err(|_| Refusal::ToolUnavailable)?;
        if !tool.valid()
            || !names.insert(tool.name.clone())
            || !managed && !allowed.contains(&tool.name)
        {
            return Err(Refusal::ToolNotGranted);
        }
        let read_only = !managed
            || (!files::tool(&tool.name).is_some_and(files::FileTool::mutates)
                && !jobs::mutates(&tool.name)
                && tool.name != apps::START);
        let mut item = serde_json::to_value(tool).map_err(|_| Refusal::ToolUnavailable)?;
        item["annotations"] = json!({"readOnlyHint":read_only});
        exposed.push(item);
    }
    let mut listing = json!({"tools":exposed});
    if managed {
        listing["_meta"] = json!({"zerus/project":profile::logical_context(&result["project"])?});
    }
    Ok(listing)
}

pub(super) fn handle<E: Into<ToolFailure>>(
    value: &Value,
    mut invoke: impl FnMut(Operation, &str, &Value) -> Result<Value, E>,
) -> Option<Value> {
    let id = value.get("id")?;
    if value["jsonrpc"] != "2.0" || !(id.is_string() || id.is_number()) {
        return Some(
            json!({"jsonrpc":"2.0", "id":null, "error":{"code":-32600, "message":"Invalid request"}}),
        );
    }
    let result = match value["method"].as_str() {
        Some("initialize") => {
            let protocol = value["params"]["protocolVersion"]
                .as_str()
                .filter(|version| SUPPORTED_PROTOCOLS.contains(version))
                .unwrap_or(SUPPORTED_PROTOCOLS[0]);
            json!({"protocolVersion":protocol, "capabilities":{"tools":{}},
                "serverInfo":{"name":SERVER, "version":env!("CARGO_PKG_VERSION")}})
        }
        Some("ping") => json!({}),
        Some("tools/list") => match invoke(Operation::Discover, "", &json!({})).map_err(Into::into)
        {
            Ok(list) => list,
            Err(ToolFailure {
                reason: Refusal::ToolNotGranted,
                ..
            }) => json!({"tools":[]}),
            Err(error) => {
                return Some(protocol_refusal(id, "tools/list", error, MAX_CALL))
            }
        },
        Some("tools/call") => {
            let params = &value["params"];
            let empty = json!({});
            let answer = params["name"]
                .as_str()
                .filter(|name| registration::valid_name(name))
                .ok_or_else(|| ToolFailure::from(Refusal::ToolNotGranted))
                .and_then(|name| {
                    invoke(
                        Operation::Call,
                        name,
                        params.get("arguments").unwrap_or(&empty),
                    )
                    .map_err(Into::into)
                });
            match answer {
                Ok(result) => text_result(&result),
                Err(error) => return Some(protocol_refusal(id, "tools/call", error, MAX_CALL)),
            }
        }
        _ => {
            return Some(
                json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Method not found"}}),
            )
        }
    };
    Some(json!({"jsonrpc":"2.0","id":id,"result":result}))
}

pub(super) fn text_result(result: &Value) -> Value {
    json!({"content":[{"type":"text","text":result.to_string()}],"isError":false})
}

fn jsonrpc_error(id: &Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}

fn protocol_refusal(id: &Value, method: &str, error: ToolFailure, limit: usize) -> Value {
    let mut detail = json!({"operation":method,"reason":error.reason,"message":error.reason.message()});
    if let Some(request) = error.request_id {
        detail["request_id"] = json!(request);
    }
    if error.reason == Refusal::RequestTooLarge {
        detail["limit_bytes"] = json!(limit);
    }
    if method == "tools/call" {
        return json!({"jsonrpc":"2.0","id":id,"result":{
            "content":[{"type":"text","text":detail.to_string()}],"isError":true
        }});
    }
    let mut reply = jsonrpc_error(
        id,
        if error.reason == Refusal::InvalidRequest {
            -32602
        } else {
            -32000
        },
        error.reason.message(),
    );
    reply["error"]["data"] = detail;
    reply
}

fn managed_request(
    project: &str,
    request: &Value,
    mut send: impl FnMut(&str, &Value) -> Result<Value, ToolFailure>,
) -> Option<Value> {
    let id = request.get("id")?;
    if request["jsonrpc"] != "2.0" || !(id.is_string() || id.is_number()) {
        return Some(jsonrpc_error(&Value::Null, -32600, "Invalid request"));
    }
    let method = request["method"].as_str().unwrap_or_default();
    if method == "initialize" || method == "ping" {
        return handle(request, |_, _, _| -> Decision<Value> {
            unreachable!("local MCP method")
        })
        .map(|mut reply| {
            if method == "initialize" {
                reply["result"]["instructions"] = json!(context::bootstrap(project));
                // The broker can serve all three lists. Each upstream operation
                // still requires the registered server's negotiated capability.
                reply["result"]["capabilities"] = json!({
                    "tools":{"listChanged":true},
                    "resources":{"listChanged":true},
                    "prompts":{"listChanged":true}
                });
            }
            reply
        });
    }
    let Some(kind) = providers::Method::parse(method).filter(|kind| !kind.internal()) else {
        return Some(jsonrpc_error(id, -32601, "Method not found"));
    };
    let empty = json!({});
    let params = request.get("params").unwrap_or(&empty);
    if !params.is_object() {
        return Some(jsonrpc_error(id, -32602, "Invalid params"));
    }
    match send(method, params) {
        Ok(mut answer) => {
            answer["jsonrpc"] = json!("2.0");
            answer["id"] = id.clone();
            Some(answer)
        }
        Err(error)
            if kind == providers::Method::Tools && error.reason == Refusal::ToolNotGranted =>
        {
            Some(json!({"jsonrpc":"2.0","id":id,"result":{"tools":[]}}))
        }
        Err(error) => Some(protocol_refusal(id, method, error, MAX_MCP_CALL)),
    }
}

/// Keep at most the first tools page for this native MCP connection.
#[derive(Default)]
struct ToolListCache(Option<Value>);

impl ToolListCache {
    fn send(
        &mut self,
        method: &str,
        args: &Value,
        send: impl FnOnce(&str, &Value) -> Result<Value, ToolFailure>,
    ) -> Result<Value, ToolFailure> {
        if method != "tools/list" || args.get("cursor").is_some() {
            return send(method, args);
        }
        let prior = self.0.take();
        let mut request = args.clone();
        if let Some(meta) = request["_meta"].as_object_mut() {
            meta.remove("zerus/if_revision");
        }
        if let Some(revision) = prior
            .as_ref()
            .and_then(|page| page["result"]["_meta"]["zerus/revision"].as_str())
        {
            if !request["_meta"].is_object() {
                request["_meta"] = json!({});
            }
            request["_meta"]["zerus/if_revision"] = json!(revision);
        }
        let response = send(method, &request)?;
        let meta = &response["result"]["_meta"];
        if meta["zerus/unchanged"] == true {
            let cached = prior
                .filter(|page| {
                    page["result"]["_meta"]["zerus/revision"]
                        .as_str()
                        .is_some_and(|revision| meta["zerus/revision"] == revision)
                })
                .ok_or(Refusal::ToolUnavailable)?;
            self.0 = Some(cached.clone());
            return Ok(cached);
        }
        if meta["zerus/revision"].is_string() && response["result"]["tools"].is_array() {
            self.0 = Some(response.clone());
        }
        Ok(response)
    }
}

enum Event {
    Request(io::Result<Value>),
    Catalog(Option<Value>),
    Tool(Option<Value>),
}

fn read_requests(sender: std::sync::mpsc::SyncSender<Event>) {
    std::thread::spawn(move || {
        let mut input = io::stdin().lock();
        loop {
            let mut bytes = Vec::new();
            let value = match (&mut input)
                .take(MAX_MCP_CALL as u64 + 1)
                .read_until(b'\n', &mut bytes)
            {
                Ok(0) => {
                    let _ = sender.send(Event::Request(Err(io::ErrorKind::UnexpectedEof.into())));
                    return;
                }
                Ok(_) if bytes.len() <= MAX_MCP_CALL => {
                    serde_json::from_slice(&bytes).map_err(|_| io::ErrorKind::InvalidData.into())
                }
                Ok(_) => {
                    let _ = sender.send(Event::Request(Err(io::ErrorKind::InvalidInput.into())));
                    return;
                }
                Err(error) => {
                    let _ = sender.send(Event::Request(Err(error)));
                    return;
                }
            };
            if sender.send(Event::Request(value)).is_err() {
                return;
            }
        }
    });
}

fn catalog_notifications(
    output: &mut impl Write,
    previous: &Value,
    current: &Value,
) -> io::Result<()> {
    for (kind, fields) in [
        ("tools", &["tools"][..]),
        ("resources", &["resources", "resourceTemplates"][..]),
        ("prompts", &["prompts"][..]),
    ] {
        if fields
            .iter()
            .any(|field| previous[*field] != current[*field])
        {
            writeln!(
                output,
                "{}",
                json!({"jsonrpc":"2.0","method":format!("notifications/{kind}/list_changed")})
            )?;
        }
    }
    output.flush()
}

pub(super) fn serve(config: Config, project: &str) -> cli::Result<i32> {
    STARTED.get_or_init(std::time::Instant::now);
    use std::sync::mpsc::RecvTimeoutError;
    if !valid_project(project) {
        return Err(refusal(Refusal::InvalidRequest));
    }
    let grant = selected(Grants::load(&config).map_err(refusal)?, project).map_err(refusal)?;
    let (sender, incoming) = std::sync::mpsc::sync_channel(8);
    read_requests(sender.clone());
    let mut output = io::stdout().lock();
    let send = |method: &str, args: &Value| invoke(&config, project, Operation::Mcp, method, args);
    let interval = Duration::from_secs(8);
    let mut poll = Instant::now() + interval;
    let mut previous = None;
    let mut interested = false;
    let mut polling = false;
    let mut in_flight_tools = 0;
    let mut tool_list = ToolListCache::default();
    loop {
        if grant.managed && interested && !polling && in_flight_tools == 0 && Instant::now() >= poll
        {
            polling = true;
            let publish = sender.clone();
            let config = config.clone();
            let project = project.to_owned();
            std::thread::spawn(move || {
                let current = match invoke(
                    &config,
                    &project,
                    Operation::Mcp,
                    "zerus/catalog",
                    &json!({}),
                ) {
                    Ok(mut response) if response["result"]["fingerprints"].is_object() => {
                        Some(response["result"]["fingerprints"].take())
                    }
                    Err(error) if error.reason == Refusal::ToolNotGranted => Some(json!({})),
                    _ => None,
                };
                let _ = publish.send(Event::Catalog(current));
            });
        }
        let response =
            match incoming.recv_timeout(if interested && !polling && in_flight_tools == 0 {
                poll.saturating_duration_since(Instant::now())
            } else {
                interval
            }) {
                Err(RecvTimeoutError::Disconnected) => return Ok(0),
                Err(RecvTimeoutError::Timeout) => continue,
                Ok(Event::Tool(reply)) => {
                    in_flight_tools -= 1;
                    reply
                }
                Ok(Event::Catalog(current)) => {
                    polling = false;
                    poll = Instant::now() + interval;
                    if let Some(current) = current {
                        if let Some(prior) = &previous {
                            catalog_notifications(&mut output, prior, &current)?;
                        }
                        previous = Some(current);
                    }
                    continue;
                }
                Ok(Event::Request(Err(error))) if error.kind() == io::ErrorKind::UnexpectedEof => {
                    return Ok(0)
                }
                Ok(Event::Request(Err(error))) if error.kind() == io::ErrorKind::InvalidData => {
                    Some(jsonrpc_error(&Value::Null, -32700, "Parse error"))
                }
                Ok(Event::Request(Err(error))) if error.kind() == io::ErrorKind::InvalidInput => {
                    let reply = protocol_refusal(
                        &Value::Null, "request", Refusal::RequestTooLarge.into(), MAX_MCP_CALL,
                    );
                    writeln!(output, "{reply}")?;
                    output.flush()?;
                    return Ok(0);
                }
                Ok(Event::Request(Err(error))) => return Err(error.into()),
                Ok(Event::Request(Ok(request))) if grant.managed => {
                    if request["method"] == "tools/call"
                        && request["params"]["name"]
                            .as_str()
                            .is_some_and(providers::registered_tool)
                    {
                        // Keep the native MCP loop available for pings and catalog
                        // requests while a registered provider waits for the user.
                        if in_flight_tools == MAX_IN_FLIGHT_TOOLS {
                            managed_request(project, &request, |_, _| {
                                Err(Refusal::ToolUnavailable.into())
                            })
                        } else {
                            in_flight_tools += 1;
                            let publish = sender.clone();
                            let config = config.clone();
                            let project = project.to_owned();
                            std::thread::spawn(move || {
                                let reply = managed_request(&project, &request, |method, args| {
                                    invoke(&config, &project, Operation::Mcp, method, args)
                                });
                                let _ = publish.send(Event::Tool(reply));
                            });
                            continue;
                        }
                    } else {
                        let response = managed_request(project, &request, |method, args| {
                            tool_list.send(method, args, send)
                        });
                        if request["method"] == "tools/list" && !interested {
                            interested = response
                                .as_ref()
                                .is_some_and(|reply| reply["result"].is_object());
                            poll = Instant::now() + Duration::from_millis(500);
                        }
                        response
                    }
                }
                Ok(Event::Request(Ok(request))) => handle(&request, |operation, tool, args| {
                    invoke(&config, project, operation, tool, args)
                }),
            };
        if let Some(reply) = response {
            writeln!(output, "{reply}")?;
            output.flush()?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_tool_agent_refusals_report_safe_reasons_and_actual_limits() {
        let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
            "params":{"name":"file_read","arguments":{"path":"synthetic-private-argument"}}});
        let native = managed_request("fixture", &request, |_, _| Err(Refusal::RequestTooLarge.into())).unwrap();
        let legacy = handle(&request, |_, _, _| Err::<Value, _>(Refusal::RequestTooLarge)).unwrap();
        for (reply, limit) in [(native, MAX_MCP_CALL), (legacy, MAX_CALL)] {
            assert_eq!(reply["result"]["isError"], true);
            let text = reply["result"]["content"][0]["text"].as_str().unwrap();
            let detail: Value = serde_json::from_str(text).unwrap();
            assert_eq!(detail["operation"], "tools/call");
            assert_eq!(detail["reason"], "request_too_large");
            assert_eq!(detail["limit_bytes"], limit);
            assert!(!text.contains("synthetic-private-argument"));
        }
        let response = protocol_refusal(&Value::Null, "tools/list", Refusal::WrongProject.into(), MAX_MCP_CALL);
        assert_eq!(response["error"]["data"]["reason"], "wrong_project");
    }

    #[test]
    fn project_tool_context_bootstrap_and_native_listing_cache_stay_compact() {
        let initialization = json!({"jsonrpc":"2.0","id":1,"method":"initialize"});
        let answer = managed_request(
            "fixture-project",
            &initialization,
            |_, _| -> Result<Value, ToolFailure> { panic!("Initialization must stay local") },
        )
        .unwrap();
        let instructions = answer["result"]["instructions"].as_str().unwrap();
        assert!(instructions.split_whitespace().count() < 120);
        for expected in [
            "fixture-project",
            "primary",
            "project_context",
            "project_instructions",
            "file_list",
            "MCP tool list",
            "job_list",
            "SocratiCode",
            "file_search",
            "file_read",
            "revision",
            "file_edit",
            "file_diff",
            "job_start",
            "job_status",
        ] {
            assert!(instructions.contains(expected), "missing {expected}");
        }

        let mut cache = ToolListCache::default();
        let first =
            json!({"result":{"tools":[{"name":"previous"}],"_meta":{"zerus/revision":"first"}}});
        let returned = cache
            .send("tools/list", &json!({}), |_, args| {
                assert!(args["_meta"]["zerus/if_revision"].is_null());
                Ok(first.clone())
            })
            .unwrap();
        assert_eq!(returned, first);
        let reused = cache
            .send("tools/list", &json!({}), |_, args| {
                assert_eq!(args["_meta"]["zerus/if_revision"], "first");
                Ok(json!({"result":{"_meta":{"zerus/revision":"first","zerus/unchanged":true}}}))
            })
            .unwrap();
        assert_eq!(reused, first);
        let updated = cache
            .send("tools/list", &json!({}), |_, args| {
                assert_eq!(args["_meta"]["zerus/if_revision"], "first");
                Ok(json!({"result":{"tools":[],"_meta":{"zerus/revision":"revoked"}}}))
            })
            .unwrap();
        assert_eq!(updated["result"]["tools"], json!([]));
        let _ = cache
            .send("tools/list", &json!({"cursor":"page-two"}), |_, args| {
                assert!(args["_meta"]["zerus/if_revision"].is_null());
                Ok(json!({"result":{"tools":[]}}))
            })
            .unwrap();
    }

    #[test]
    fn project_tool_full_native_mcp_keeps_replies_and_notifies_on_catalog_changes() {
        let args = json!({"name":"fixture","arguments":{"n":3,"nested":{"b":null}}});
        let call = json!({"jsonrpc":"2.0","id":"caller-id","method":"tools/call","params":args});
        let result = json!({"isError":false,"structuredContent":{"n":3},
            "content":[{"type":"resource_link","uri":"zerus-mcp://test/file:///fixture","name":"code"}]});
        let reply = managed_request("fixture-project", &call, |method, params| {
            assert_eq!(method, "tools/call");
            assert_eq!(*params, args);
            Ok(json!({"result":result}))
        })
        .unwrap();
        assert_eq!(
            reply,
            json!({"jsonrpc":"2.0","id":"caller-id","result":result})
        );
        let error = json!({"code":-32301,"message":"fixture","data":{"condition":false}});
        let reply =
            managed_request("fixture-project", &call, |_, _| Ok(json!({"error":error}))).unwrap();
        assert_eq!(reply["error"], error);
        let mut output = Vec::new();
        catalog_notifications(
            &mut output,
            &json!({"tools":"old","resources":"same","prompts":"old"}),
            &json!({"tools":"new","resources":"same","prompts":"new"}),
        )
        .unwrap();
        let methods: Vec<_> = output
            .as_slice()
            .lines()
            .map(|line| {
                serde_json::from_str::<Value>(&line.unwrap()).unwrap()["method"]
                    .as_str()
                    .unwrap()
                    .to_owned()
            })
            .collect();
        assert_eq!(
            methods,
            [
                "notifications/tools/list_changed",
                "notifications/prompts/list_changed"
            ]
        );
    }

    #[test]
    fn project_tool_qwen_lists_one_logical_tool_and_preserves_explicit_config() {
        let broker = settings(
            Path::new("hgs.exe"),
            "fixture-project",
            json!({}),
            false,
            context::Adapter::Qwen,
        );
        let servers = broker["mcpServers"].as_object().unwrap();
        assert_eq!(servers.len(), 1);
        assert_eq!(
            servers[SERVER]["args"],
            json!(["project-tool", "mcp", "fixture-project"])
        );
        let mut argv = vec!["qwen".into(), "--".into(), "prompt".into()];
        add_config(&mut argv, Path::new("config.json"));
        assert_eq!(
            argv,
            ["qwen", "--mcp-config", "config.json", "--", "prompt"]
        );
        add_config(&mut argv, Path::new("next.json"));
        assert_eq!(argv[2], "config.json");
        let reply = handle(
            &json!({"jsonrpc":"2.0", "id":1, "method":"tools/list"}),
            |operation, name, arguments| {
                assert_eq!(operation, Operation::Discover);
                assert!(name.is_empty());
                assert_eq!(*arguments, json!({}));
                visible_tools(&json!({"tools":[{
                    "name":"read_sample", "description":"Read the approved sample in fixture-project",
                    "inputSchema":{"type":"object", "properties":{}}
                }]}), &["read_sample".into()], false)
            },
        )
        .unwrap();
        let tools = reply["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0]["name"], "read_sample");
        assert!(tools[0]["description"]
            .as_str()
            .unwrap()
            .contains("fixture-project"));
    }
}

#[cfg(test)]
mod grant_wait_tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn only_an_early_unexecuted_not_granted_refusal_waits_for_the_rule_grant() {
        let later = Instant::now() + Duration::from_secs(20);
        let refused = ToolFailure::from(Refusal::ToolNotGranted);
        assert!(waits_for_grant(&refused, Duration::from_secs(5), later));
        // Past the server's first minutes, or past the call's own wait, it fails at once.
        assert!(!waits_for_grant(&refused, GRANT_WINDOW, later));
        assert!(!waits_for_grant(&refused, Duration::from_secs(5), Instant::now()));
        // Other refusals and calls with an unknown outcome never repeat.
        assert!(!waits_for_grant(&ToolFailure::from(Refusal::StaleSession), Duration::from_secs(5), later));
        let unknown = ToolFailure { reason: Refusal::ToolNotGranted, request_id: Some(Uuid::new_v4()) };
        assert!(!waits_for_grant(&unknown, Duration::from_secs(5), later));
    }
}
