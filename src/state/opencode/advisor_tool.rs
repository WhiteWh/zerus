//! The OpenCode server dispatches one Advisor command from its native tool
//! executor. A shared server PID alone cannot identify the calling session.
use super::*;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::sync::OnceLock;

struct NativeCall {
    record: Value,
    message: String,
}

static CALL: OnceLock<NativeCall> = OnceLock::new();

fn same_scope(a: &Value, b: &Value) -> bool {
    ["session_id", "run_id", "conversation_id", "cwd", "agent_home"]
        .into_iter()
        .all(|field| !string(a, field).is_empty() && a[field] == b[field])
}

pub(in crate::state) fn caller() -> Option<Value> {
    let call = CALL.get()?;
    let id = string(&call.record, "session_id");
    let current = parent_link::read_session(id, string(&call.record, "name")).ok()??;
    (same_scope(&call.record, &current) && current["backend"] == "opencode"
        && current["rename_shadow"] != true
        && (current["archive_id"].is_null() || current["archive_id"] == ""))
        .then_some(current)
}

/// Open the one tool invocation's socket. The registered service's kernel
/// peer must answer the challenge; a local shell cannot create that listener.
/// The plugin only holds the matching challenge while its dedicated tool runs.
fn host_proves(socket: &str, pid: u32, challenge: &str) -> Option<()> {
    if !Path::new(socket).is_absolute() || socket.len() > 100 || challenge.len() != 64
        || !challenge.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let mut stream = UnixStream::connect(socket).ok()?;
    if dsh::host_peer(&stream)? != pid {
        return None;
    }
    let timeout = Some(Duration::from_millis(250));
    stream.set_read_timeout(timeout).ok()?;
    stream.set_write_timeout(timeout).ok()?;
    writeln!(stream, "{challenge}:{}", std::process::id()).ok()?;
    let mut answer = String::new();
    BufReader::new(stream.take(16)).read_line(&mut answer).ok()?;
    (answer == "accepted\n").then_some(())
}

pub(crate) fn dispatch(args: &[String]) -> Result<i32> {
    let [nonce, pid, cwd, conversation, message, socket, command @ ..] = args else {
        return Err("Invalid OpenCode Advisor tool call".into());
    };
    let host_id = pid.parse::<u32>().map_err(|_| "Invalid OpenCode host identity")?;
    let process = crate::platform::process_identity(std::process::id())
        .ok_or("Could not read the OpenCode Advisor helper's process identity")?;
    if process.parent != host_id || !native_id(message, "msg_") {
        return Err("The OpenCode tool call has no matching host or native message identity".into());
    }
    let challenge = nonempty_env("HGS_OPENCODE_ADVISOR_CHALLENGE")
        .ok_or("Missing OpenCode Advisor invocation proof")?;
    std::env::remove_var("HGS_OPENCODE_ADVISOR_CHALLENGE");
    host_proves(socket, host_id, &challenge)
        .ok_or("The OpenCode host could not confirm the Advisor invocation")?;
    let record = context_hint::model_record(nonce, pid, cwd, conversation)
        .filter(|route| route.advisor)
        .map(|route| route.record)
        .ok_or("The OpenCode Advisor call has no current Zerus session binding")?;

    let prepare = match command {
        [op] if op == "prepare" => true,
        [group, op, format] if group == "wait" && format == "--json"
            && matches!(op.as_str(), "begin" | "ack" | "finish" | "cancel" | "list") => false,
        [group, name, format] if group == "send" && format == "--json"
            && zerus_client_core::desktop::creation_launch::session_name(name) => false,
        _ => return Err("This OpenCode tool only supports Advisor wait and send commands".into()),
    };
    CALL.set(NativeCall { record, message: message.clone() })
        .map_err(|_| "OpenCode Advisor caller is already set")?;
    if prepare {
        let config = crate::config::Config::load().map_err(|error| error.to_string())?;
        let machine = crate::swarm::local_node_id(&config).map_err(|error| error.to_string())?;
        let result = crate::tasks::advisor::prepare(&config, &machine)
            .map_err(|error| error.to_string())?;
        println!("{result}");
        return Ok(0);
    }
    if command.first().is_some_and(|group| group == "send") {
        // The ordinary graph forwarder starts a child. This process alone
        // holds the native caller proof needed by the receiving transport.
        let mut local = vec!["__state".to_owned()];
        local.extend_from_slice(command);
        return crate::cli::dispatch(local).map_err(|error| error.to_string());
    }
    crate::cli::dispatch(command.to_vec()).map_err(|error| error.to_string())
}

fn last_user(native: &service::Service, record: &Value, assistant: Option<&str>) -> Option<Value> {
    let response = native.call_within(
        "GET",
        &session_path(record, "/message?limit=32&order=desc"),
        None,
        Duration::from_millis(650),
    ).ok()?;
    let messages = response["data"].as_array()?;
    let first = messages.first()?;
    if first["type"] != "assistant" || assistant.is_some_and(|id| first["id"] != id) {
        return None;
    }
    // An idle boundary, another user's prompt, or an incomplete history
    // window ends the search. No earlier turn can lend its person mark.
    messages.iter().skip(1).take_while(|row| row["type"] != "idle")
        .find(|row| row["type"] == "user")
        .filter(|row| native_id(string(row, "id"), "msg_")).cloned()
}

pub(in crate::state) fn turn(config: &crate::config::Config, record: &Value) -> Option<Value> {
    let call = CALL.get()?;
    if !same_scope(record, &call.record) {
        return None;
    }
    let service = running_service().ok()?;
    let user = last_user(&service, record, Some(&call.message))?;
    let id = string(&user, "id");
    let ledger = Ledger::current();
    let index = ledger.indexed(id)?;
    let request = string(&index, "request_id");
    let receipt = ledger.sent(request)?;
    let mark = crate::desktop::person_mark::lookup(config, request)?;
    let now_ms = (now() * 1000.0) as i64;
    (receipt["outbox_guarded"] == true && receipt["status"] == "submitted"
        && receipt["sender"].is_null() && receipt["native_message_id"] == id
        && receipt["request_id"] == request && receipt["outbox_session_id"] == record["session_id"]
        && index["conversation_id"] == record["conversation_id"]
        && receipt["conversation_id"] == record["conversation_id"]
        && receipt["run_id"] == record["run_id"]
        && receipt["outbox_input_sha256"] == mark.input_sha256
        && mark.session == string(&receipt, "name") && mark.run_id == string(record, "run_id")
        && mark.conversation_id == string(record, "conversation_id")
        && (0..=crate::desktop::person_mark::TURN_MS).contains(&(now_ms - mark.at))
        && outbox::matches_payload(&user, &receipt, true)
        && caller().is_some_and(|current| same_scope(record, &current)))
        .then(|| json!(id))
}

pub(in crate::state) fn current_turn(record: &Value) -> Option<Value> {
    let service = running_service().ok()?;
    let active = service.call_within("GET", "/api/session/active", None, Duration::from_millis(400)).ok()?;
    let state = active["data"].get(string(record, "conversation_id"))?;
    if state.is_null() {
        return None;
    }
    let user = last_user(&service, record, None)?;
    Some(user["id"].clone())
}
