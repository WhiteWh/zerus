//! An executor-side MCP session. A timed-out invocation is never retried.
use super::*;
use crate::project_tool::registration::{executable, remaining};
use std::{
    io::{BufRead, BufReader},
    process::{Command, Stdio},
    sync::mpsc::{self, Receiver, SyncSender},
    thread,
};

const PROTOCOLS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const FRAME: usize = MAX_MCP_RESULT;
const MAX_MESSAGES: usize = 64;

#[derive(Debug)]
pub(super) enum Answer {
    Result(Value),
    Error(Value),
}

impl Answer {
    pub(super) fn wire(self) -> Value {
        match self {
            Self::Result(result) => json!({"result":result}),
            Self::Error(error) => json!({"error":error}),
        }
    }

    pub(super) fn result(self) -> Decision<Value> {
        match self {
            Self::Result(value) => Ok(value),
            Self::Error(_) => Err(Refusal::ToolUnavailable),
        }
    }
}

fn answer(mut frame: Value, id: u64) -> Decision<Answer> {
    if frame["jsonrpc"] != "2.0" || frame["id"] != id {
        return Err(Refusal::ToolUnavailable);
    }
    match (
        frame.get_mut("result").map(Value::take),
        frame.get_mut("error").map(Value::take),
    ) {
        (Some(result), None) if result.is_object() => Ok(Answer::Result(result)),
        (None, Some(error)) if error["code"].as_i64().is_some() && error["message"].is_string() => {
            Ok(Answer::Error(error))
        }
        _ => Err(Refusal::ToolUnavailable),
    }
}

pub(super) struct Client {
    link: Link,
    id: u64,
    pub(super) capabilities: Value,
    pub(super) stdio_change: u64,
}

type Progress<'a> = Option<&'a dyn Fn(&Value)>;

enum Link {
    Stdio(StdioLink),
    Http(Box<HttpLink>),
}

impl Client {
    pub(super) fn start(server: &McpServer, root: &Path, endpoint: Option<&Endpoint<'_>>, workspace: Option<&str>, deadline: Instant) -> Decision<Self> {
        remaining(deadline)?;
        let mut link = match &server.transport {
            McpTransport::Stdio { command, args, env } => {
                Link::Stdio(StdioLink::start(command, args, env, server.adapter, root, workspace)?)
            }
            McpTransport::Http { url, headers } => Link::Http(Box::new(HttpLink {
                url: endpoint.map_or(url.as_str(), Endpoint::url).to_owned(),
                direct: matches!(endpoint, Some(Endpoint::Application(_))),
                headers: headers.clone(),
                protocol: None,
                session: None,
            })),
        };
        let reply = link
            .exchange(
                json!({
                    "jsonrpc":"2.0","id":1,"method":"initialize","params":{
                        "protocolVersion": PROTOCOLS[0], "capabilities": {},
                        "clientInfo":{"name":"zerus-project","version":env!("CARGO_PKG_VERSION")}
                    }
                }),
                Some(1),
                deadline,
                None,
            )?
            .ok_or(Refusal::ToolUnavailable)?
            .result()?;
        let protocol = reply["protocolVersion"]
            .as_str()
            .filter(|version| PROTOCOLS.contains(version))
            .ok_or(Refusal::UnsupportedPeer)?;
        let capabilities = reply["capabilities"]
            .as_object()
            .ok_or(Refusal::ToolUnavailable)?;
        if let Link::Http(http) = &mut link {
            if protocol == "2024-11-05" {
                return Err(Refusal::UnsupportedPeer);
            }
            http.protocol = Some(protocol.into());
        }
        link.exchange(
            json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
            None,
            deadline,
            None,
        )?;
        Ok(Self {
            link,
            id: 1,
            capabilities: Value::Object(capabilities.clone()),
            stdio_change: 0,
        })
    }

    pub(super) fn change(&self) -> u64 {
        match &self.link {
            Link::Stdio(stdio) => stdio.change.load(Ordering::Relaxed),
            Link::Http(_) => 0,
        }
    }

    pub(super) fn rpc(
        &mut self,
        method: &str,
        params: Value,
        deadline: Instant,
    ) -> Decision<Answer> {
        self.rpc_observed(method, params, deadline, None)
    }

    pub(super) fn rpc_observed(
        &mut self, method: &str, params: Value, deadline: Instant, progress: Progress<'_>,
    ) -> Decision<Answer> {
        remaining(deadline)?;
        self.id = self.id.checked_add(1).ok_or(Refusal::ToolUnavailable)?;
        let request = json!({"jsonrpc":"2.0","id":self.id,"method":method,"params":params});
        self.link
            .exchange(request, Some(self.id), deadline, progress)?
            .ok_or(Refusal::ToolUnavailable)
    }
}

impl Link {
    fn exchange(
        &mut self,
        request: Value,
        id: Option<u64>,
        deadline: Instant,
        progress: Progress<'_>,
    ) -> Decision<Option<Answer>> {
        match self {
            Self::Stdio(stdio) => stdio.exchange(request, id, deadline, progress),
            Self::Http(http) => http.exchange(request, id, deadline, progress),
        }
    }
}

#[cfg(windows)]
type Child = platform::Spawned;
#[cfg(unix)]
type Child = std::process::Child;

struct StdioLink {
    child: Child,
    send: SyncSender<Value>,
    receive: Receiver<Value>,
    change: Arc<AtomicU64>,
    monitor: Arc<std::sync::atomic::AtomicBool>,
}

struct Monitor<'a>(&'a std::sync::atomic::AtomicBool);
impl Drop for Monitor<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

impl StdioLink {
    fn start(
        program: &Path,
        args: &[String],
        env: &BTreeMap<String, String>,
        adapter: Option<Adapter>,
        root: &Path,
        workspace: Option<&str>,
    ) -> Decision<Self> {
        let mut command = Command::new(executable(program)?);
        command
            .args(args)
            .envs(env)
            .current_dir(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        if adapter == Some(Adapter::Socraticode) {
            socraticode::configure(&mut command, root, workspace)?;
        }
        let mut child =
            platform::spawn_group(&mut command).map_err(|_| Refusal::ToolUnavailable)?;
        let (send, requests) = mpsc::sync_channel(2);
        let (replies, receive) = mpsc::sync_channel(8);
        let mut input = child.stdin.take().expect("piped");
        let mut output = BufReader::new(child.stdout.take().expect("piped"));
        let change = Arc::new(AtomicU64::new(0));
        let changes = change.clone();
        let monitor = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let watching = monitor.clone();
        thread::spawn(move || {
            for request in requests {
                if transport::write_message(&mut input, &request, MAX_MCP_CALL + 1024).is_err() {
                    break;
                }
            }
        });
        thread::spawn(move || {
            while let Ok(frame) = transport::read_message::<Value>(&mut output, FRAME) {
                if frame["jsonrpc"] != "2.0" {
                    break;
                }
                if frame.get("id").is_none() {
                    if method_change(&frame) {
                        changes.fetch_add(1, Ordering::Relaxed);
                    } else if watching.load(Ordering::Acquire) && native_progress(&frame) {
                        let _ = replies.try_send(frame);
                    }
                    continue;
                }
                if replies.try_send(frame).is_err() {
                    break;
                }
            }
        });
        Ok(Self {
            child,
            send,
            receive,
            change,
            monitor,
        })
    }

    fn exchange(
        &self,
        request: Value,
        id: Option<u64>,
        deadline: Instant,
        progress: Progress<'_>,
    ) -> Decision<Option<Answer>> {
        let _monitor = progress.map(|_| {
            self.monitor.store(true, Ordering::Release);
            Monitor(&self.monitor)
        });
        self.send
            .try_send(request)
            .map_err(|_| Refusal::ToolUnavailable)?;
        let Some(id) = id else { return Ok(None) };
        for _ in 0..MAX_MESSAGES {
            let frame =
                self.receive
                    .recv_timeout(remaining(deadline)?)
                    .map_err(|error| match error {
                        mpsc::RecvTimeoutError::Timeout => Refusal::DeadlineExceeded,
                        mpsc::RecvTimeoutError::Disconnected => Refusal::ToolUnavailable,
                    })?;
            if frame.get("id").is_none() {
                if let Some(observe) = progress.filter(|_| native_progress(&frame)) {
                    observe(&frame["params"]);
                }
                continue;
            }
            if frame["method"].is_string() {
                // No client sampling, elicitation or roots were negotiated.
                let mut reply = json!({"jsonrpc":"2.0","id":frame["id"]});
                if frame["method"] == "ping" {
                    reply["result"] = json!({});
                } else {
                    reply["error"] = json!({"code":-32601,"message":"Method not negotiated"});
                }
                self.send
                    .try_send(reply)
                    .map_err(|_| Refusal::ToolUnavailable)?;
                continue;
            }
            return answer(frame, id).map(Some);
        }
        Err(Refusal::ToolUnavailable)
    }
}

impl Drop for StdioLink {
    fn drop(&mut self) {
        #[cfg(windows)]
        self.child.terminate();
        #[cfg(unix)]
        if !self.child.try_wait().is_ok_and(|status| status.is_some()) {
            platform::kill_process_group(&mut self.child);
        }
        let _ = self.child.wait();
    }
}

fn native_progress(value: &Value) -> bool {
    value["jsonrpc"] == "2.0" && value["method"] == "notifications/progress"
        && value["params"]["_meta"]["zerus/native_confirmation"] == "waiting"
}

fn method_change(value: &Value) -> bool {
    matches!(
        value["method"].as_str(),
        Some(
            "notifications/tools/list_changed"
                | "notifications/resources/list_changed"
                | "notifications/prompts/list_changed"
        )
    )
}

struct HttpLink {
    url: String,
    direct: bool,
    headers: BTreeMap<String, String>,
    protocol: Option<String>,
    session: Option<String>,
}

impl HttpLink {
    fn agent(&self, deadline: Instant) -> Decision<ureq::Agent> {
        use ureq::tls::{RootCerts, TlsConfig};
        let mut config = ureq::Agent::config_builder()
            .timeout_global(Some(remaining(deadline)?))
            .max_redirects(0)
            .tls_config(
                TlsConfig::builder()
                    .root_certs(RootCerts::PlatformVerifier)
                    .build(),
            );
        if self.direct {
            config = config.proxy(None);
        }
        Ok(config.build().into())
    }

    fn exchange(
        &mut self,
        request: Value,
        id: Option<u64>,
        deadline: Instant,
        progress: Progress<'_>,
    ) -> Decision<Option<Answer>> {
        let bytes = serde_json::to_vec(&request).map_err(|_| Refusal::InvalidRequest)?;
        if bytes.len() > MAX_MCP_CALL + 1024 {
            return Err(Refusal::InvalidRequest);
        }
        let agent = self.agent(deadline)?;
        let mut http = agent
            .post(&self.url)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/event-stream");
        if let Some(version) = &self.protocol {
            http = http.header("MCP-Protocol-Version", version);
        }
        if let Some(session) = &self.session {
            http = http.header("Mcp-Session-Id", session);
        }
        for (key, value) in &self.headers {
            http = http.header(key, value);
        }
        let mut response = http
            .send(bytes)
            .map_err(|error| http_error(error, deadline))?;
        if self.protocol.is_none() {
            if let Some(value) = response.headers().get("Mcp-Session-Id") {
                let session = value
                    .to_str()
                    .ok()
                    .filter(|value| {
                        !value.is_empty()
                            && value.len() <= 1024
                            && value.bytes().all(|b| (0x21..=0x7e).contains(&b))
                    })
                    .ok_or(Refusal::ToolUnavailable)?;
                self.session = Some(session.into());
            }
        }
        let Some(id) = id else {
            return if response.status() == 202 {
                Ok(None)
            } else {
                Err(Refusal::ToolUnavailable)
            };
        };
        let content_type = response
            .headers()
            .get("Content-Type")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split(';').next())
            .map(|value| value.trim().to_ascii_lowercase());
        let mut data = response.body_mut().as_reader().take(FRAME as u64 + 1);
        match content_type.as_deref() {
            Some("application/json") => {
                let mut bytes = Vec::new();
                data.read_to_end(&mut bytes)
                    .map_err(|error| io_error(error, deadline))?;
                if bytes.len() > FRAME {
                    return Err(Refusal::ResultTooLarge);
                }
                answer(
                    serde_json::from_slice(&bytes).map_err(|_| Refusal::ToolUnavailable)?,
                    id,
                )
                .map(Some)
            }
            Some("text/event-stream") => read_sse(BufReader::new(data), id, deadline, progress).map(Some),
            _ => Err(Refusal::ToolUnavailable),
        }
    }
}

fn http_error(error: ureq::Error, deadline: Instant) -> Refusal {
    if matches!(error, ureq::Error::Timeout(_)) || remaining(deadline).is_err() {
        Refusal::DeadlineExceeded
    } else {
        Refusal::ToolUnavailable
    }
}

fn io_error(error: io::Error, deadline: Instant) -> Refusal {
    if error.kind() == io::ErrorKind::TimedOut || remaining(deadline).is_err() {
        Refusal::DeadlineExceeded
    } else {
        Refusal::ToolUnavailable
    }
}

fn read_sse(mut stream: impl BufRead, id: u64, deadline: Instant, progress: Progress<'_>) -> Decision<Answer> {
    let mut bytes = Vec::new();
    let mut event = Vec::new();
    let mut total = 0;
    loop {
        bytes.clear();
        remaining(deadline)?;
        let count = stream
            .read_until(b'\n', &mut bytes)
            .map_err(|error| io_error(error, deadline))?;
        if count == 0 {
            return Err(Refusal::ToolUnavailable);
        }
        total += count;
        if total > FRAME {
            return Err(Refusal::ResultTooLarge);
        }
        let line = bytes.strip_suffix(b"\n").unwrap_or(&bytes);
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if let Some(data) = line.strip_prefix(b"data:") {
            if !event.is_empty() {
                event.push(b'\n');
            }
            event.extend_from_slice(data.strip_prefix(b" ").unwrap_or(data));
        } else if line.is_empty() && !event.is_empty() {
            let frame: Value =
                serde_json::from_slice(&event).map_err(|_| Refusal::ToolUnavailable)?;
            if frame.get("id").is_some() {
                return answer(frame, id);
            }
            if let Some(observe) = progress.filter(|_| native_progress(&frame)) {
                observe(&frame["params"]);
            }
            event.clear();
        }
    }
}
