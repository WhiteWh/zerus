//! Full MCP servers live on the project computer and use the existing signed lane.
use super::{
    profile::{workspace, McpServer, McpTransport, Stored},
    *,
};
use serde_json::json;
use sha2::Digest;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, OnceLock,
    },
};

mod catalog;
#[cfg(all(test, windows))]
mod confirmation_tests;
mod socraticode;
#[cfg(test)]
mod tests;
mod wire;

const IDLE: Duration = Duration::from_secs(300);
const CACHE: Duration = Duration::from_secs(5);
const MAX_SERVERS: usize = 32;
const MAX_PAGES: usize = 64;
const MAX_ITEMS: usize = 1024;
const MAX_CATALOG: usize = 2 * 1024 * 1024;
use catalog::{expose, hex, listing, namespace_result, server_prefix, split_uri, stable_name};

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum Adapter {
    Socraticode,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Overrides {
    #[serde(default)]
    tools: BTreeMap<String, ToolOverride>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ToolOverride {
    #[serde(default)]
    disabled: bool,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    timeout_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    python_application: Option<String>,
}

pub(super) fn upstream_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
}

pub(super) fn valid_options(server: &McpServer, primary: &Path, checkout: &Path) -> bool {
    if server.adapter == Some(Adapter::Socraticode)
        && (!matches!(server.transport, McpTransport::Stdio { .. })
            || server.root != profile::PRIMARY
            || primary != checkout)
    {
        return false;
    }
    server.overrides.as_ref().is_none_or(|overrides| {
        overrides.tools.len() <= MAX_ITEMS
            && overrides.tools.iter().all(|(name, settings)| {
                upstream_name(name)
                    && settings.name.as_deref().is_none_or(upstream_name)
                    && settings.timeout_ms.is_none_or(valid_provider_timeout)
                    && settings
                        .python_application
                        .as_deref()
                        .is_none_or(registration::valid_name)
                    && [&settings.title, &settings.description]
                        .into_iter()
                        .all(|value| {
                            value
                                .as_ref()
                                .is_none_or(|value| !value.trim().is_empty() && value.len() <= 4096)
                        })
            })
    })
}

fn valid_provider_timeout(timeout: u64) -> bool {
    (1..=MAX_PROVIDER_TIMEOUT_MS).contains(&timeout)
}

pub(super) fn registered_tool(name: &str) -> bool {
    name.starts_with("mcp_") && registration::valid_name(name)
}

fn registered_server<'a>(
    servers: &'a BTreeMap<String, McpServer>,
    target: &str,
) -> Option<(&'a str, &'a McpServer)> {
    servers
        .iter()
        .find(|(name, _)| target.starts_with(&server_prefix(name)))
        .map(|(name, server)| (name.as_str(), server))
}

fn tool_overrides(server: &McpServer) -> impl Iterator<Item = (&String, &ToolOverride)> {
    server
        .overrides
        .iter()
        .flat_map(|options| options.tools.iter())
}

fn tool_timeout(server: &McpServer, original: &str) -> Option<u64> {
    server
        .overrides
        .as_ref()
        .and_then(|options| options.tools.get(original))
        .and_then(|settings| settings.timeout_ms)
        .filter(|timeout| valid_provider_timeout(*timeout))
}

fn total_timeout(timeout: Option<u64>) -> u64 {
    match timeout {
        Some(timeout) if timeout > MAX_MCP_TIMEOUT_MS => MAX_MCP_TIMEOUT_MS + timeout,
        Some(timeout) => timeout,
        None => MAX_MCP_TIMEOUT_MS,
    }
}

pub(super) fn registered_alias(
    name: &str,
    server: &McpServer,
    provider_name: &str,
) -> Option<String> {
    if !server.is_full() {
        return None;
    }
    let settings = server
        .overrides
        .as_ref()
        .and_then(|options| options.tools.get(provider_name));
    if settings.is_some_and(|settings| settings.disabled) {
        return None;
    }
    Some(stable_name(
        name,
        settings
            .and_then(|settings| settings.name.as_deref())
            .unwrap_or(provider_name),
    ))
}

fn python_application<'a>(server: &'a McpServer, original: &str) -> Option<&'a str> {
    server
        .overrides
        .as_ref()
        .and_then(|settings| settings.tools.get(original))
        .and_then(|settings| settings.python_application.as_deref())
}

pub(super) fn application_python_tools(
    name: &str,
    server: &McpServer,
    application: &str,
) -> Vec<String> {
    tool_overrides(server)
        .filter(|(_, settings)| settings.python_application.as_deref() == Some(application))
        .filter_map(|(original, _)| registered_alias(name, server, original))
        .collect()
}

fn advertised_timeout(servers: &BTreeMap<String, McpServer>, target: &str) -> Decision<u64> {
    let Some((name, server)) = registered_server(servers, target) else {
        return Ok(MAX_MCP_TIMEOUT_MS);
    };
    if !server.is_full() {
        return Err(Refusal::ToolNotGranted);
    }
    let mut matching = tool_overrides(server).filter(|(original, settings)| {
        stable_name(name, settings.name.as_deref().unwrap_or(original)) == target
    });
    let Some((original, settings)) = matching.next() else {
        return Ok(MAX_MCP_TIMEOUT_MS);
    };
    if settings.disabled || matching.next().is_some() {
        return Err(Refusal::ToolNotGranted);
    }
    Ok(total_timeout(tool_timeout(server, original)))
}

pub(super) fn valid_env(values: &BTreeMap<String, String>) -> bool {
    values.len() <= 64
        && values.iter().all(|(key, value)| {
            !key.is_empty()
                && key.len() <= 128
                && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                && value.len() <= 4096
                && !value.contains('\0')
        })
}

pub(super) fn valid_http(url: &str, headers: &BTreeMap<String, String>) -> bool {
    url.len() <= 4096
        && !url.contains('#')
        && url.parse::<http::Uri>().is_ok_and(|uri| {
            matches!(uri.scheme_str(), Some("http" | "https"))
                && uri
                    .authority()
                    .is_some_and(|authority| !authority.as_str().contains('@'))
        })
        && headers.len() <= 32
        && headers.iter().all(|(name, value)| {
            let normalized = name.to_ascii_lowercase();
            name.len() <= 128
                && value.len() <= 8192
                && http::HeaderName::from_bytes(name.as_bytes()).is_ok()
                && http::HeaderValue::from_str(value).is_ok()
                && !normalized.starts_with("mcp-")
                && !matches!(
                    normalized.as_str(),
                    "accept"
                        | "host"
                        | "content-type"
                        | "content-length"
                        | "transfer-encoding"
                        | "connection"
                        | "upgrade"
                        | "proxy-authorization"
                )
        })
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Method {
    Catalog,
    ToolTimeout,
    Tools,
    Resources,
    Templates,
    Prompts,
    Call,
    Read,
    Get,
}

impl Method {
    pub(super) fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "zerus/catalog" => Self::Catalog,
            "zerus/tool-timeout" => Self::ToolTimeout,
            "tools/list" => Self::Tools,
            "resources/list" => Self::Resources,
            "resources/templates/list" => Self::Templates,
            "prompts/list" => Self::Prompts,
            "tools/call" => Self::Call,
            "resources/read" => Self::Read,
            "prompts/get" => Self::Get,
            _ => return None,
        })
    }

    pub(super) fn invokes(self) -> bool {
        matches!(self, Self::Call | Self::Read | Self::Get)
    }

    pub(super) fn internal(self) -> bool {
        matches!(self, Self::Catalog | Self::ToolTimeout)
    }

    fn name(self) -> &'static str {
        match self {
            Self::Catalog => "zerus/catalog",
            Self::ToolTimeout => "zerus/tool-timeout",
            Self::Tools => "tools/list",
            Self::Resources => "resources/list",
            Self::Templates => "resources/templates/list",
            Self::Prompts => "prompts/list",
            Self::Call => "tools/call",
            Self::Read => "resources/read",
            Self::Get => "prompts/get",
        }
    }

    fn capability(self) -> &'static str {
        match self {
            Self::Tools | Self::Call | Self::Catalog | Self::ToolTimeout => "tools",
            Self::Resources | Self::Templates | Self::Read => "resources",
            Self::Prompts | Self::Get => "prompts",
        }
    }

    fn field(self) -> &'static str {
        match self {
            Self::Tools => "tools",
            Self::Resources => "resources",
            Self::Templates => "resourceTemplates",
            Self::Prompts => "prompts",
            _ => unreachable!("not a listing"),
        }
    }
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Key {
    state: PathBuf,
    project: String,
    peer: Uuid,
    session: String,
    run: String,
    workspace: Option<String>,
    server: String,
}

impl Key {
    fn new(config: &Config, call: &ApprovedCall<'_>, name: &str) -> Self {
        Self {
            state: config.state.clone(),
            project: call.project.id.clone(),
            peer: call.session.machine_id,
            session: call.session.name.clone(),
            run: call.session.run_id.clone(),
            workspace: call.workspace.map(str::to_owned),
            server: name.into(),
        }
    }

    fn same_run(&self, other: &Self) -> bool {
        self.same_session(other) && self.run == other.run && self.workspace == other.workspace
    }

    fn same_session(&self, other: &Self) -> bool {
        self.state == other.state
            && self.project == other.project
            && self.peer == other.peer
            && self.session == other.session
    }
}

struct Live {
    client: wire::Client,
    lists: BTreeMap<Method, (Instant, Arc<Vec<Value>>)>,
}

type Slot = Arc<Mutex<Option<Live>>>;

struct Entry {
    specification: [u8; 32],
    used: Instant,
    slot: Slot,
}

#[derive(Default)]
struct Broker(Mutex<BTreeMap<Key, Entry>>);

impl Broker {
    fn shared() -> &'static Self {
        static SHARED: OnceLock<Broker> = OnceLock::new();
        SHARED.get_or_init(|| {
            std::thread::spawn(|| loop {
                std::thread::sleep(Duration::from_secs(30));
                let Some(broker) = SHARED.get() else { continue };
                broker.trim(|_, entry| entry.used.elapsed() < IDLE);
            });
            Self::default()
        })
    }

    fn trim(&self, mut keep: impl FnMut(&Key, &Entry) -> bool) {
        let mut entries = self.0.lock().unwrap();
        let retired: Vec<_> = entries
            .iter()
            .filter(|(key, entry)| !keep(key, entry))
            .map(|(key, _)| key.clone())
            .collect();
        let retired: Vec<_> = retired
            .iter()
            .filter_map(|key| entries.remove(key))
            .collect();
        drop(entries);
        drop(retired);
    }

    fn acquire(&self, key: Key, spec: [u8; 32]) -> Decision<Slot> {
        self.trim(|existing, entry| {
            entry.used.elapsed() < IDLE
                && (!existing.same_session(&key) || existing.same_run(&key))
                && (*existing != key || spec == entry.specification)
        });
        let mut entries = self.0.lock().unwrap();
        if let Some(entry) = entries.get_mut(&key) {
            if spec != entry.specification {
                return Err(Refusal::ToolUnavailable);
            }
            entry.used = Instant::now();
            return Ok(entry.slot.clone());
        }
        if entries.len() >= MAX_SERVERS {
            return Err(Refusal::ToolUnavailable);
        }
        let slot = Slot::default();
        entries.insert(
            key,
            Entry {
                specification: spec,
                used: Instant::now(),
                slot: slot.clone(),
            },
        );
        Ok(slot)
    }
}

fn digest(value: impl Serialize) -> Decision<[u8; 32]> {
    let bytes = serde_json::to_vec(&value).map_err(|_| Refusal::ToolUnavailable)?;
    Ok(Sha256::digest(bytes).into())
}

struct Access<'a, 'c> {
    config: &'a Config,
    activity: Option<&'a activity::Binding>,
    stored: &'a Stored,
    call: &'a ApprovedCall<'c>,
    servers: &'a BTreeMap<String, McpServer>,
}

#[derive(Serialize)]
enum Endpoint<'a> {
    Configured(&'a str),
    Application(apps::Endpoint),
}

impl Endpoint<'_> {
    fn url(&self) -> &str {
        match self {
            Self::Configured(url) => url,
            Self::Application(endpoint) => &endpoint.url,
        }
    }
}

impl Access<'_, '_> {
    fn endpoint(&self, name: &str, server: &McpServer) -> Decision<Option<Endpoint<'_>>> {
        if self.call.workspace.is_none() || !matches!(server.transport, McpTransport::Http { .. }) {
            return Ok(None);
        }
        match self.stored.workspace_http(name).ok_or(Refusal::ToolUnavailable)? {
            workspace::Http::Shared => Ok(None),
            workspace::Http::Checkout { routes, application } => {
                let configured = routes.get(self.stored.checkout());
                if let Some(application) = application {
                    let live = apps::http_endpoint(self.stored, application, self.preparation_deadline())?;
                    if configured.is_some_and(|url| *url != live.url) {
                        return Err(Refusal::WrongProject);
                    }
                    Ok(Some(Endpoint::Application(live)))
                } else {
                    configured.map(|url| Some(Endpoint::Configured(url.as_str())))
                        .ok_or(Refusal::ToolUnavailable)
                }
            }
        }
    }

    fn with<T>(&self, name: &str, run: impl FnOnce(&mut Live) -> Decision<T>) -> Decision<T> {
        let server = self
            .servers
            .get(name)
            .filter(|server| server.is_full())
            .ok_or(Refusal::ToolNotGranted)?;
        let root = self.stored.root(&server.root)?;
        let endpoint = self.endpoint(name, server)?;
        let spec = digest((&root, profile::DirectoryId::read(&root)?, server, &endpoint))?;
        let slot = Broker::shared().acquire(Key::new(self.config, self.call, name), spec)?;
        let mut live = slot.try_lock().map_err(|_| Refusal::ToolUnavailable)?;
        if live.is_none() {
            *live = Some(Live {
                client: wire::Client::start(server, &root, endpoint.as_ref(),
                    self.call.workspace, self.preparation_deadline())?,
                lists: BTreeMap::new(),
            });
        }
        let result = run(live.as_mut().unwrap());
        if matches!(
            result,
            Err(Refusal::ToolUnavailable
                | Refusal::UnsupportedPeer
                | Refusal::DeadlineExceeded
                | Refusal::OutcomeUnknown
                | Refusal::ResultTooLarge)
        ) {
            *live = None;
        }
        result
    }

    fn catalog(
        &self,
        kind: Method,
        refresh: bool,
        builtin: &Value,
    ) -> Decision<(Vec<Value>, Vec<String>)> {
        let mut entries = if kind == Method::Tools {
            mcp::visible_tools(builtin, &[], true)?["tools"]
                .as_array()
                .unwrap()
                .clone()
        } else {
            Vec::new()
        };
        let mut unavailable: Vec<_> = self.stored.unavailable().mcp.iter().cloned().collect();
        let mut names: BTreeSet<_> = entries
            .iter()
            .filter_map(|item| item["name"].as_str())
            .map(str::to_owned)
            .collect();
        let mut bytes = 0;
        for (name, server) in self.servers.iter().filter(|(_, server)| server.is_full()) {
            let result = self.with(name, |live| live.list(kind, refresh, self.call.deadline));
            match result {
                Ok(list) => {
                    for item in list.iter() {
                        if kind == Method::Tools
                            && item["name"]
                                .as_str()
                                .and_then(|tool| python_application(server, tool))
                                .is_some_and(|app| self.stored.application(app).is_none())
                        {
                            continue;
                        }
                        let Some(entry) = expose(kind, name, server, item)? else {
                            continue;
                        };
                        let key = &entry[match kind {
                            Method::Resources => "uri",
                            Method::Templates => "uriTemplate",
                            _ => "name",
                        }];
                        if !names.insert(key.as_str().ok_or(Refusal::ToolUnavailable)?.to_owned()) {
                            return Err(Refusal::ToolUnavailable);
                        }
                        bytes += serde_json::to_vec(&entry)
                            .map_err(|_| Refusal::ToolUnavailable)?
                            .len();
                        if bytes > MAX_CATALOG || entries.len() == MAX_ITEMS {
                            return Err(Refusal::ResultTooLarge);
                        }
                        entries.push(entry);
                    }
                }
                Err(_) => unavailable.push(name.clone()),
            }
        }
        Ok((entries, unavailable))
    }

    fn preparation_deadline(&self) -> Instant {
        self.call
            .deadline
            .min(self.call.started + Duration::from_millis(MAX_MCP_TIMEOUT_MS))
    }

    fn invoke(&self, kind: Method, mut params: Value) -> Decision<Value> {
        if params["_meta"].get(apps::BINDING_V1).is_some()
            || params["_meta"].get("zerus/application_verified").is_some()
        {
            return Err(Refusal::InvalidRequest);
        }
        let field = if kind == Method::Read { "uri" } else { "name" };
        let target = params[field].as_str().ok_or(Refusal::InvalidRequest)?;
        if kind == Method::Call {
            let maximum = advertised_timeout(self.servers, target)?;
            if self.call.deadline > self.call.started + Duration::from_millis(maximum) {
                return Err(Refusal::ArgumentsNotGranted);
            }
        }
        let (name, original, has_project_selector) = if kind == Method::Read {
            let (name, uri) = split_uri(target)?;
            (name, uri.to_owned(), false)
        } else if let Some((name, server)) = registered_server(self.servers, target) {
            if !server.is_full() {
                return Err(Refusal::ToolNotGranted);
            }
            let list = if kind == Method::Call {
                Method::Tools
            } else {
                Method::Prompts
            };
            let (original, has_project_selector) = self.with(name, |live| {
                let items = live.list(list, false, self.preparation_deadline())?;
                let mut found = None;
                for item in items.iter() {
                    if expose(list, name, server, item)?
                        .is_some_and(|entry| entry["name"] == target)
                    {
                        if found.is_some() {
                            return Err(Refusal::ToolUnavailable);
                        }
                        found = item["name"].as_str().map(|name| {
                            (
                                name.to_owned(),
                                item["inputSchema"]["properties"]
                                    .get("projectPath")
                                    .is_some(),
                            )
                        });
                    }
                }
                found.ok_or(Refusal::ToolNotGranted)
            })?;
            (name, original, has_project_selector)
        } else if kind == Method::Call {
            let args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            let value = profile::local_tool(self.config, self.stored, self.call, target, &args)?;
            return Ok(wire::Answer::Result(mcp::text_result(&value)).wire());
        } else {
            return Err(Refusal::ToolNotGranted);
        };
        let server = self
            .servers
            .get(name)
            .filter(|server| server.is_full())
            .ok_or(Refusal::ToolNotGranted)?;
        let name = name.to_owned();
        params[field] = json!(original);
        if kind == Method::Call && server.adapter == Some(Adapter::Socraticode) {
            socraticode::arguments(
                &mut params,
                &self.stored.root(&server.root)?,
                has_project_selector,
            )?;
        }
        if self.call.workspace.is_some() && server.adapter.is_none()
            && params["arguments"].get("projectPath").is_some()
        {
            return Err(Refusal::ArgumentsNotGranted);
        }
        let application = if kind == Method::Call {
            python_application(server, &original)
        } else {
            None
        };
        let action = if kind == Method::Call && self.call.workspace.is_some() {
            self.stored.action_application(&name, &original)?
        } else { None };
        if kind == Method::Call && self.call.workspace.is_some() {
            if action.zip(application).is_some_and(|(action, bound)| action != bound) {
                return Err(Refusal::ApplicationNotReady);
            }
            if let Some(app) = action.or(application) {
                if matches!(server.transport, McpTransport::Http { .. }) {
                    if self.stored.workspace_http(&name).and_then(workspace::Http::application) != Some(app) {
                        return Err(Refusal::ApplicationNotReady);
                    }
                } else if application.is_none() {
                    apps::python_binding(self.stored, app, self.preparation_deadline())?;
                }
            }
        }
        let mut proof = None;
        let observed_owner = std::cell::Cell::new(false);
        let token = self.call.request_id.to_string();
        let observe = |notice: &Value| {
            if let Some(app) = action {
                if notice["progressToken"] == token && !observed_owner.replace(true) {
                    activity::observe(self.config, self.activity, self.call.request_id, app, "owner",
                        "Answer the application's native confirmation on the project computer", activity::Observation::NativeConfirmation);
                }
            }
        };
        let answer = self.with(&name, |live| {
            if !live.client.capabilities[kind.capability()].is_object() {
                return Err(Refusal::ToolNotGranted);
            }
            // Preparation stays short. The configured confirmation budget
            // starts when the selected provider tool is about to be called.
            registration::remaining(self.preparation_deadline())?;
            if let Some(application) = application {
                if live.client.capabilities["experimental"][apps::BINDING_V1]["version"] != 1 {
                    return Err(Refusal::UnsupportedPeer);
                }
                let binding =
                    apps::python_binding(self.stored, application, self.preparation_deadline())?;
                if params["_meta"].is_null() {
                    params["_meta"] = json!({});
                }
                params["_meta"]
                    .as_object_mut()
                    .ok_or(Refusal::InvalidRequest)?
                    .insert(apps::BINDING_V1.into(), binding.clone());
                proof = Some(binding);
                registration::remaining(self.preparation_deadline())?;
            }
            let deadline = if kind == Method::Call {
                let timeout = tool_timeout(server, &original).unwrap_or(MAX_MCP_TIMEOUT_MS);
                if self.call.deadline
                    > self.call.started + Duration::from_millis(total_timeout(Some(timeout)))
                {
                    return Err(Refusal::ArgumentsNotGranted);
                }
                self.call
                    .deadline
                    .min(Instant::now() + Duration::from_millis(timeout))
            } else {
                self.call.deadline
            };
            if action.is_some() {
                if params["_meta"].is_null() { params["_meta"] = json!({}); }
                params["_meta"].as_object_mut().ok_or(Refusal::InvalidRequest)?
                    .insert("progressToken".into(), json!(token));
            }
            let progress = action.map(|_| &observe as &dyn Fn(&Value));
            live.client
                .rpc_observed(kind.name(), params, deadline, progress)
                .map_err(|error| {
                    if kind == Method::Call
                        && matches!(error, Refusal::DeadlineExceeded | Refusal::ToolUnavailable)
                    {
                        Refusal::OutcomeUnknown
                    } else {
                        error
                    }
                })
        });
        if let Some(app) = action {
            if observed_owner.get() {
                match &answer {
                    Ok(_) => activity::observe(self.config, self.activity, self.call.request_id, app, "cleared", "", activity::Observation::NativeConfirmation),
                    Err(error) => activity::observe(self.config, self.activity, self.call.request_id, app, "blocked", error.message(), activity::Observation::NativeConfirmation),
                }
            }
        }
        let mut answer = answer?;
        if let wire::Answer::Result(value) = &mut answer {
            let echo = value
                .get_mut("_meta")
                .and_then(Value::as_object_mut)
                .and_then(|meta| {
                    meta.remove("zerus/application_verified");
                    meta.remove(apps::BINDING_V1)
                });
            if let Some(binding) = proof {
                if echo.as_ref() == Some(&binding) {
                    value["_meta"]["zerus/application_verified"] = binding["application"].clone();
                } else if echo.is_some() || value["isError"] != true {
                    // The provider was already called. An unproved success
                    // must never turn into an automatic second invocation.
                    return Err(Refusal::OutcomeUnknown);
                }
            }
            namespace_result(&name, kind, value);
            if kind == Method::Call && server.adapter == Some(Adapter::Socraticode) {
                socraticode::result(&original, self.stored, &server.root, value);
            }
        }
        Ok(answer.wire())
    }
}

impl Live {
    fn list(
        &mut self,
        kind: Method,
        refresh: bool,
        deadline: Instant,
    ) -> Decision<Arc<Vec<Value>>> {
        if !self.client.capabilities[kind.capability()].is_object() {
            return Ok(Arc::default());
        }
        let change = self.client.change();
        if change != self.client.stdio_change {
            self.client.stdio_change = change;
            self.lists.clear();
        }
        if !refresh {
            if let Some((_, value)) = self.lists.get(&kind).filter(|(at, _)| at.elapsed() < CACHE) {
                return Ok(value.clone());
            }
        }
        let mut params = json!({});
        let mut seen = BTreeSet::new();
        let mut items = Vec::new();
        let mut bytes = 0;
        for _ in 0..MAX_PAGES {
            let mut result = match self.client.rpc(kind.name(), params, deadline)? {
                wire::Answer::Error(error)
                    if kind == Method::Templates && error["code"] == -32601 =>
                {
                    return Ok(Arc::default());
                }
                answer => answer.result()?,
            };
            let page = result[kind.field()]
                .as_array_mut()
                .ok_or(Refusal::ToolUnavailable)?;
            bytes += serde_json::to_vec(page)
                .map_err(|_| Refusal::ToolUnavailable)?
                .len();
            if bytes > MAX_CATALOG || items.len() + page.len() > MAX_ITEMS {
                return Err(Refusal::ResultTooLarge);
            }
            items.append(page);
            match result.get("nextCursor") {
                None => {
                    let items = Arc::new(items);
                    self.lists.insert(kind, (Instant::now(), items.clone()));
                    return Ok(items);
                }
                Some(value) => {
                    let cursor = value
                        .as_str()
                        .filter(|value| value.len() <= 4096 && seen.insert(value.to_string()))
                        .ok_or(Refusal::ToolUnavailable)?;
                    params = json!({"cursor":cursor});
                }
            }
        }
        Err(Refusal::ResultTooLarge)
    }
}

pub(super) fn execute(
    config: &Config,
    stored: &Stored,
    servers: &BTreeMap<String, McpServer>,
    call: &ApprovedCall<'_>,
    builtin: impl FnOnce() -> Value,
) -> Decision<Value> {
    let kind = Method::parse(call.tool).ok_or(Refusal::InvalidRequest)?;
    let activity = if kind.invokes() { activity::for_call(config, call).ok().flatten() } else { None };
    let registration = if call.workspace.is_some() {
        if kind == Method::Read {
            call.arguments["uri"].as_str().and_then(|uri| split_uri(uri).ok())
                .map(|(name, _)| name).filter(|name| servers.contains_key(*name) || stored.unavailable().mcp.contains(*name))
                .map(str::to_owned)
        } else {
            call.arguments["name"].as_str().and_then(|target| {
                servers.keys().chain(stored.unavailable().mcp.iter())
                    .find(|name| target.starts_with(&server_prefix(name))).cloned()
            })
        }
    } else {
        None
    };
    let unavailable = |name: &str| wire::Answer::Error(json!({
        "code":-32010,"message":"The registration is unavailable in this worktree",
        "data":{"registration":name},
    })).wire();
    if let Some(name) = registration.as_deref().filter(|name| stored.unavailable().mcp.contains(*name)) {
        activity::observe(config, activity.as_ref(), call.request_id, name, "blocked", "The registration is unavailable in this worktree", activity::Observation::Provider);
        return Ok(unavailable(name));
    }
    if kind == Method::ToolTimeout {
        let target = call.arguments["name"]
            .as_str()
            .filter(|name| registered_tool(name))
            .ok_or(Refusal::InvalidRequest)?;
        // The private profile and run were checked by profile::execute.
        // Getting a wait budget never launches or calls a provider.
        return Ok(json!({"timeout_ms":advertised_timeout(servers, target)?}));
    }
    let scope = Key::new(config, call, "");
    Broker::shared().trim(|key, _| {
        !key.same_session(&scope)
            || key.same_run(&scope) && servers.get(&key.server).is_some_and(McpServer::is_full)
    });
    let access = Access {
        config,
        activity: activity.as_ref(),
        stored,
        call,
        servers,
    };
    if kind.invokes() {
        let reply = access.invoke(kind, call.arguments.clone());
        if let Some(name) = registration {
            let app = stored.workspace_http(&name).and_then(workspace::Http::application);
            let (subject, source) = app.map_or((name.as_str(), activity::Observation::Provider),
                |app| (app, activity::Observation::Application));
            match &reply {
                Err(reason @ (Refusal::ApplicationNotReady | Refusal::ToolUnavailable | Refusal::WrongProject)) => {
                    activity::observe(config, activity.as_ref(), call.request_id, subject, "blocked", reason.message(), source);
                    return Ok(unavailable(&name));
                }
                Err(reason @ (Refusal::UnsupportedPeer | Refusal::DeadlineExceeded | Refusal::OutcomeUnknown)) => {
                    activity::observe(config, activity.as_ref(), call.request_id, subject, "blocked", reason.message(), source);
                }
                Ok(result) if result.get("result").is_some_and(|result| result["isError"] != true) => {
                    activity::observe(config, activity.as_ref(), call.request_id, subject, "cleared", "", source);
                }
                _ => {}
            }
        }
        return reply;
    }
    let builtin = builtin();
    if kind != Method::Catalog {
        let refresh = call.arguments.get("cursor").is_none()
            && call.arguments["_meta"]["zerus/if_revision"]
                .as_str()
                .is_none();
        let (entries, unavailable) = access.catalog(kind, refresh, &builtin)?;
        return listing(
            kind,
            entries,
            unavailable,
            &builtin,
            call.arguments,
            call.max_bytes,
        );
    }
    let mut flavors = serde_json::Map::new();
    for kind in [
        Method::Tools,
        Method::Resources,
        Method::Templates,
        Method::Prompts,
    ] {
        let (entries, unavailable) = access.catalog(kind, false, &builtin)?;
        flavors.insert(
            kind.field().into(),
            json!(hex(&digest((
                entries,
                unavailable,
                &builtin["project"],
                &builtin["registry_revision"]
            ))?)),
        );
    }
    Ok(wire::Answer::Result(json!({"fingerprints":flavors})).wire())
}

#[cfg(test)]
pub(super) fn retire_fixture(config: &Config) {
    Broker::shared().trim(|key, _| key.state != config.state);
}
