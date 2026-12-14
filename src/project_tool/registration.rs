//! Owner-private registrations for the project host's read-only MCP tool.
use super::*;
use serde_json::json;
use std::{
    io::{BufRead, BufReader, Write},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
};

pub(super) const FILE: &str = "project-tool-mcp-v1.json";
const MAX_PROVIDER_FRAME: usize = 256 * 1024;
const MCP_PROTOCOL: &str = "2025-06-18";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Registry {
    schema: u32,
    registrations: Vec<Registration>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Registration {
    pub(super) project: Project,
    pub(super) command: PathBuf,
    pub(super) args: Vec<String>,
    #[serde(default)]
    pub(super) env: std::collections::BTreeMap<String, String>,
    pub(super) provider_tool: String,
    pub(super) tool: Tool,
    pub(super) allowed_arguments: Value,
    pub(super) result_fields: Vec<String>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Tool {
    pub(super) name: String,
    description: String,
    input_schema: Value,
}

pub(super) fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte))
}

impl Tool {
    pub(super) fn new(name: &str, description: &str, input_schema: Value) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
            input_schema,
        }
    }

    pub(super) fn valid(&self) -> bool {
        valid_name(&self.name)
            && !self.description.trim().is_empty()
            && self.description.len() <= 1024
            && !self.description.chars().any(char::is_control)
            && self.input_schema["type"] == "object"
            && serde_json::to_vec(&self.input_schema).is_ok_and(|schema| schema.len() <= 8192)
    }
}

impl Registration {
    fn load(config: &Config, project: &Project) -> Decision<Self> {
        let registry: Registry = read_private_config(config, FILE)?;
        if registry.schema != SCHEMA {
            return Err(Refusal::LocalUnavailable);
        }
        let mut entries = registry
            .registrations
            .into_iter()
            .filter(|entry| entry.project.id == project.id);
        let entry = entries.next().ok_or(Refusal::ToolNotGranted)?;
        if entries.next().is_some() || entry.project != *project || !entry.valid() {
            return Err(Refusal::LocalUnavailable);
        }
        Ok(entry)
    }

    pub(super) fn valid(&self) -> bool {
        self.command.is_absolute()
            && self.tool.valid()
            && valid_name(&self.provider_tool)
            && self.allowed_arguments.is_object()
            && providers::valid_env(&self.env)
            && self.args.len() <= 32
            && self
                .args
                .iter()
                .all(|argument| argument.len() <= 4096 && !argument.contains('\0'))
            && (1..=16).contains(&self.result_fields.len())
            && self.result_fields.iter().all(|field| valid_name(field))
    }

    pub(super) fn invoke(
        self,
        root: &Path,
        operation: Operation,
        deadline: Instant,
    ) -> Decision<Value> {
        remaining(deadline)?;
        let mut command = Command::new(executable(&self.command)?);
        command
            .args(&self.args)
            .envs(&self.env)
            .current_dir(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child =
            platform::spawn_group(&mut command).map_err(|_| Refusal::ToolUnavailable)?;
        let mut input = child.stdin.take().expect("piped");
        let mut output = BufReader::new(child.stdout.take().expect("piped"));
        let (finished, wait) = mpsc::sync_channel(1);
        thread::spawn(move || {
            let _ = finished.send(self.exchange(&mut input, &mut output, operation));
        });
        let result = remaining(deadline).and_then(|left| {
            wait.recv_timeout(left).map_err(|error| match error {
                mpsc::RecvTimeoutError::Timeout => Refusal::DeadlineExceeded,
                mpsc::RecvTimeoutError::Disconnected => Refusal::ToolUnavailable,
            })?
        });
        #[cfg(windows)]
        child.terminate();
        #[cfg(unix)]
        if !child.try_wait().is_ok_and(|status| status.is_some()) {
            platform::kill_process_group(&mut child);
        }
        let _ = child.wait();
        result
    }

    fn exchange(
        &self,
        input: &mut impl Write,
        output: &mut impl BufRead,
        operation: Operation,
    ) -> Decision<Value> {
        let initialized = rpc(
            input,
            output,
            1,
            "initialize",
            json!({
                "protocolVersion": MCP_PROTOCOL,
                "capabilities": {},
                "clientInfo": {"name":"zerus-project", "version":env!("CARGO_PKG_VERSION")}
            }),
        )?;
        if initialized["protocolVersion"] != MCP_PROTOCOL
            || !initialized["capabilities"]["tools"].is_object()
        {
            return Err(Refusal::ToolUnavailable);
        }
        transport::write_message(
            input,
            &json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
            MAX_CALL,
        )
        .map_err(|_| Refusal::ToolUnavailable)?;
        match operation {
            Operation::Discover => {
                let listing = rpc(input, output, 2, "tools/list", json!({}))?;
                let mut named = listing["tools"]
                    .as_array()
                    .ok_or(Refusal::ToolUnavailable)?
                    .iter()
                    .filter(|entry| {
                        entry["name"] == self.provider_tool
                            && entry["inputSchema"]["type"] == "object"
                    });
                if named.next().is_none() || named.next().is_some() {
                    return Err(Refusal::ToolUnavailable);
                }
                // The registration publishes its logical schema. The raw provider
                // catalog and names stay on the executor.
                Ok(json!({"tools":[self.tool]}))
            }
            Operation::Mcp | Operation::Team => Err(Refusal::ToolNotGranted),
            Operation::Call => {
                let reply = rpc(
                    input,
                    output,
                    2,
                    "tools/call",
                    json!({
                        "name": self.provider_tool, "arguments": self.allowed_arguments
                    }),
                )?;
                if reply
                    .get("isError")
                    .is_some_and(|flag| flag.as_bool() != Some(false))
                {
                    return Err(Refusal::ToolUnavailable);
                }
                let object = reply["structuredContent"]
                    .as_object()
                    .ok_or(Refusal::ToolUnavailable)?;
                let fields: Option<serde_json::Map<String, Value>> = self
                    .result_fields
                    .iter()
                    .map(|field| {
                        let value = object
                            .get(field)
                            .filter(|value| !value.is_array() && !value.is_object())?;
                        Some((field.clone(), value.clone()))
                    })
                    .collect();
                fields.map(Value::Object).ok_or(Refusal::ToolUnavailable)
            }
        }
    }
}

pub(super) fn executable(path: &Path) -> Decision<PathBuf> {
    let program = platform::canonical(path).map_err(|_| Refusal::ToolUnavailable)?;
    if !platform::executable(&program)
        || cfg!(windows)
            && !program
                .extension()
                .and_then(std::ffi::OsStr::to_str)
                .is_some_and(|extension| extension.eq_ignore_ascii_case("exe"))
    {
        return Err(Refusal::ToolUnavailable);
    }
    Ok(program)
}

pub(super) fn remaining(deadline: Instant) -> Decision<Duration> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|duration| !duration.is_zero())
        .ok_or(Refusal::DeadlineExceeded)
}

fn rpc(
    input: &mut impl Write,
    output: &mut impl BufRead,
    id: u64,
    method: &str,
    params: Value,
) -> Decision<Value> {
    transport::write_message(
        input,
        &json!({"jsonrpc":"2.0", "id":id, "method":method, "params":params}),
        MAX_CALL,
    )
    .map_err(|_| Refusal::ToolUnavailable)?;
    for _ in 0..8 {
        let mut reply: Value = transport::read_message(output, MAX_PROVIDER_FRAME)
            .map_err(|_| Refusal::ToolUnavailable)?;
        if reply["jsonrpc"] != "2.0" {
            break;
        }
        if reply["id"] == id && reply.get("error").is_none() && reply["result"].is_object() {
            return Ok(reply["result"].take());
        }
        if reply.get("id").is_some()
            || !reply["method"]
                .as_str()
                .is_some_and(|method| method.starts_with("notifications/"))
        {
            break;
        }
    }
    Err(Refusal::ToolUnavailable)
}

pub(super) fn execute(config: &Config, call: ApprovedCall<'_>) -> Decision<Value> {
    let registration = Registration::load(config, call.project)?;
    if !call.permitted_tools.contains(&registration.tool.name)
        || call.operation.is_call() && call.tool != registration.tool.name
    {
        return Err(Refusal::ToolNotGranted);
    }
    if call.operation.is_call() && *call.arguments != registration.allowed_arguments {
        return Err(Refusal::ArgumentsNotGranted);
    }
    registration.invoke(call.root, call.operation, call.deadline)
}
