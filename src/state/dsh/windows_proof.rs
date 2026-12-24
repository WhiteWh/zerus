//! WhiteWh fork: the DeepSeek host's identity on Windows, for the hosted
//! caller proof (`session_graph::hosted_caller`), the parent claim and a
//! sandboxed tool call's own reads.
//!
//! A start records the host's process ID and creation time beside its pipe.
//! The kernel names the process that serves a connected pipe
//! (`GetNamedPipeServerProcessId`), as peer credentials do for the Unix
//! socket, so an answer counts only from that very process. A host started
//! before this record exists proves nothing and is left running.
use super::*;
use crate::host::pipe::{self, ConnectError, PipeStream};
use std::io::Read;

const FILE: &str = "host.birth.json";
const UNREADABLE: &str = "Cannot verify a recorded agent host.";
/// The port of the bridge's read relay, in a tool call's environment.
const READ_PORT: &str = "HGS_DSH_READ_PORT";
/// The longest answer the relay sends; `bridge.mjs` cuts nothing longer, it refuses.
const READ_BYTES: u64 = 32 * 1024 * 1024;

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Host {
    pid: u32,
    birth: String,
}

/// Records the host just started from `dir`. A birth that cannot be read
/// removes an older record: no record proves nothing, a wrong one misleads.
pub(super) fn record_host(dir: &Path, pid: u32) -> Result<()> {
    let path = dir.join(FILE);
    let Some(process) = crate::platform::process_identity(pid) else {
        return match fs::remove_file(&path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error.to_string()),
            _ => Ok(()),
        };
    };
    atomic(&path, &json!({"pid":pid,"birth":process.birth}).to_string())
}

/// The recorded host of `agent_home`, or none when none was recorded.
pub(crate) fn recorded_host(
    agent_home: &str,
) -> std::result::Result<Option<(u32, String)>, &'static str> {
    let path = root().join("dsh/hosts").join(host_key(agent_home)).join(FILE);
    let file = match crate::platform::no_follow(OpenOptions::new().read(true)).open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(UNREADABLE),
    };
    if !crate::platform::verify_private_file(&file).unwrap_or(false) {
        return Err(UNREADABLE);
    }
    let host: Host = serde_json::from_reader(file.take(1024)).map_err(|_| UNREADABLE)?;
    if host.pid == 0 || !host.birth.parse::<u64>().is_ok_and(|birth| birth > 0) {
        return Err(UNREADABLE);
    }
    Ok(Some((host.pid, host.birth)))
}

/// One request line and its reply line over a connected pipe, all within
/// `deadline`; the reply holds at most `limit` bytes.
fn answer(
    stream: &mut PipeStream,
    method: &str,
    params: Value,
    deadline: Instant,
    limit: usize,
) -> std::result::Result<Value, Unanswered> {
    let remaining = || {
        deadline
            .checked_duration_since(Instant::now())
            .filter(|left| !left.is_zero())
            .ok_or(Unanswered::NoAnswer)
    };
    let request = format!("{}\n", json!({"method":method,"params":params}));
    let mut rest = request.as_bytes();
    while !rest.is_empty() {
        stream.set_write_timeout(Some(remaining()?)).map_err(|_| Unanswered::NoAnswer)?;
        match stream.write(rest) {
            Ok(count) if count > 0 => rest = &rest[count..],
            _ => return Err(Unanswered::NoAnswer),
        }
    }
    let mut response = Vec::new();
    let mut chunk = [0u8; 8192];
    let end = loop {
        stream.set_read_timeout(Some(remaining()?)).map_err(|_| Unanswered::NoAnswer)?;
        let count = match stream.read(&mut chunk) {
            Ok(count) if count > 0 => count,
            _ => return Err(Unanswered::NoAnswer),
        };
        let from = response.len();
        response.extend_from_slice(&chunk[..count]);
        if let Some(end) = response[from..].iter().position(|byte| *byte == b'\n') {
            break from + end;
        }
        if response.len() > limit {
            return Err(Unanswered::NoAnswer);
        }
    };
    let reply: Value =
        serde_json::from_slice(&response[..end]).map_err(|_| Unanswered::NoAnswer)?;
    if reply["ok"] != true {
        return Err(Unanswered::NoAnswer);
    }
    Ok(reply["value"].clone())
}

/// The Windows side of `host_request`: the pipe's server must be `host`, the
/// recorded process with its birth, before anything is sent.
pub(super) fn request(
    agent_home: &str,
    host: (u32, &str),
    deadline: Instant,
    method: &str,
    params: Value,
) -> std::result::Result<Value, Unanswered> {
    let dir = root().join("dsh/hosts").join(host_key(agent_home));
    let name = endpoint(&dir);
    let mut stream =
        pipe::connect(&name.to_string_lossy(), deadline).map_err(|_| Unanswered::NoAnswer)?;
    if stream.server_pid().map_err(|_| Unanswered::OtherPeer)? != host.0
        || crate::platform::process_identity(host.0).is_none_or(|process| process.birth != host.1)
    {
        return Err(Unanswered::OtherPeer);
    }
    answer(&mut stream, method, params, deadline, 64 * 1024)
}

/// Whether a claimed parent runs now (`claim_live`). No host is a definite
/// no; one that does not answer in time is busy, never live. Only this
/// conversation's row is read: a whole list takes seconds on a long history.
pub(super) fn claim_live(record: &Value, limit: Duration) -> Result<bool> {
    let deadline = Instant::now() + limit;
    let name = endpoint(&host_dir(record));
    let mut stream = match pipe::connect(&name.to_string_lossy(), deadline) {
        Ok(stream) => stream,
        Err(ConnectError::NoHost) => return Ok(false),
        Err(ConnectError::Busy) => return Err(parent_link::CLAIM_BUSY.into()),
        Err(error) => return Err(format!("The claimed parent's host cannot be asked: {error}")),
    };
    let params = json!({"sessionIds":[string(record, "conversation_id")]});
    let Ok(rows) = answer(&mut stream, "rows", params, deadline, 32 << 20) else {
        return Err(parent_link::CLAIM_BUSY.into());
    };
    let row = snapshot_from(record, &rows);
    Ok(row["state"] == "running" && row["process_state"] == "running")
}

/// The reads a sandboxed tool call may have the bridge run for it: those a
/// sandboxed team member asks its worker for, and `self`, `find` and an
/// inspection's summary. None writes, sends, starts or attaches.
fn relayed(argv: &[String]) -> bool {
    let words: Vec<&str> = argv.iter().map(String::as_str).collect();
    match words.as_slice() {
        ["self"] | ["self", "--json"] => true,
        ["find", number] => uuid::Uuid::parse_str(number).is_ok(),
        ["inspect", name, "--summary"] => {
            teams::outbox::sandbox_read_allowed(&["inspect".to_owned(), (*name).to_owned()])
        }
        _ => teams::outbox::sandbox_read_allowed(argv),
    }
}

/// A sandboxed DeepSeek tool call's read, run by its host's bridge outside
/// the sandbox. Its shell runs at Low integrity: it can open neither the
/// host's pipe nor the session host's. The bridge listens on this computer's
/// loopback only and answers only a live call's own token. None leaves the
/// command as it was: outside a sandbox, another command, or no relay.
pub(crate) fn sandbox_read(args: &[String]) -> Option<Result<i32>> {
    if !crate::platform::sandboxed() || !relayed(args) {
        return None;
    }
    let port: u16 = nonempty_env(READ_PORT)?.parse().ok()?;
    let token = nonempty_env("HGS_DSH_CALL_TOKEN")?;
    let address = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let stream = std::net::TcpStream::connect_timeout(&address, Duration::from_secs(2)).ok()?;
    Some(relay(stream, &token, args))
}

fn relay(mut stream: std::net::TcpStream, token: &str, args: &[String]) -> Result<i32> {
    let failed = |error: io::Error| format!("the DeepSeek host did not answer this read: {error}");
    stream.set_read_timeout(Some(Duration::from_secs(60))).map_err(failed)?;
    stream.set_write_timeout(Some(Duration::from_secs(5))).map_err(failed)?;
    writeln!(stream, "{}", json!({"token":token,"argv":args})).map_err(failed)?;
    let mut line = String::new();
    BufReader::new(stream.take(READ_BYTES)).read_line(&mut line).map_err(failed)?;
    let reply: Value = serde_json::from_str(&line)
        .map_err(|_| "the DeepSeek host did not answer this read".to_owned())?;
    let Some(exit) = reply["exit"].as_i64() else {
        return Err(format!("the DeepSeek host refused this read: {}", string(&reply, "error")));
    };
    let mut stdout = io::stdout().lock();
    stdout.write_all(string(&reply, "stdout").as_bytes()).map_err(|e| e.to_string())?;
    stdout.flush().map_err(|e| e.to_string())?;
    eprint!("{}", string(&reply, "stderr"));
    Ok(i32::try_from(exit).unwrap_or(1))
}

/// The relayed command's own arguments, from the bridge's standard input: the
/// one place that decides what the relay runs.
pub(crate) fn relayed_args() -> Result<Vec<String>> {
    let mut text = String::new();
    io::stdin().take(64 * 1024).read_to_string(&mut text).map_err(|e| e.to_string())?;
    let argv: Vec<String> =
        serde_json::from_str(&text).map_err(|_| "Invalid relayed read".to_owned())?;
    if !relayed(&argv) {
        return Err("a sandboxed DeepSeek call may only read here (hgs ls, inspect, find, self, task list and task get)".into());
    }
    Ok(argv)
}

#[cfg(test)]
#[path = "windows_proof_tests.rs"]
mod tests;
