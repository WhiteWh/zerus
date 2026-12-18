//! Official DeepSeek Harness backend. Native host lifetime is independent of
//! Zerus, tmux, and individual sessions. HGS stores bindings, not credentials.
use super::*;
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Write;
use std::process::{Command, Stdio};
#[cfg(not(unix))]
use std::time::Instant;
// The native host's socket and start (see `rpc` and `ensure_host`).
#[cfg(unix)]
use std::{
    fs::OpenOptions,
    io::{BufRead, BufReader},
    os::unix::net::UnixStream,
    time::{Duration, Instant},
};

#[cfg(unix)]
pub(in crate::state) mod host_identity;
#[cfg(target_os = "linux")]
mod pid_namespace;
#[cfg(unix)]
mod shell_identity;
pub(crate) mod witness;
mod outbox;
pub(super) use outbox::{send_when_idle, status as outbox_status, valid_message_id as outbox_message_id};
mod answer;
pub(in crate::state) mod dispatch_lock;
pub(in crate::state) mod retirement;
pub(in crate::state) mod native_archives;
#[cfg(all(test, unix))]
pub(super) use host_identity::record_running_for_test;
#[cfg(all(test, unix))]
pub(crate) use host_identity::record_this_boot_for_test;
#[cfg(all(test, unix))]
pub(super) use host_identity::recorded::UNDER_HOST as UNDER_HOST_FOR_TESTS;
#[cfg(all(test, unix))]
pub(crate) use host_identity::recorded::reads as recorded_host_reads;
#[cfg(all(test, unix))]
pub(crate) use host_identity::recorded::named_in as named_host_folder;
/// The shared check (zerus-ppd26.15): Agent Teams' caller proof calls it too.
#[cfg(unix)]
pub(crate) use host_identity::recorded::{hosted_ancestor, Refusal, ANCESTRY_STEPS};
#[cfg(unix)]
pub(crate) use host_identity::recorded::{for_home as recorded_hosts_for_home, Named as NamedHost};

/// Whether this command runs under a DeepSeek host this computer records
/// (zerus-ppd26.15). Such a command can be only that host's own hosted
/// session, never another agent's session and never the person. The process
/// tree and the recorded host files decide, never a marker the caller sets.
/// See `host_identity/recorded.rs` for the rules and limits.
// On Windows a hosted caller is refused until a session proof is available.
#[cfg_attr(not(unix), allow(dead_code))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum HostCheck {
    /// Every record was read and none is an ancestor.
    Outside,
    /// A recorded host is an ancestor.
    Under,
    /// A native DeepSeek host is above the caller without its native record.
    Unregistered,
    /// The native ancestry probe could not establish the caller's scope.
    UnverifiedAncestry(String),
    /// PID 1 bounds the verified local prefix. The caller above it is unknown.
    NamespaceBoundary(PidNamespace),
    /// The ancestry or a record could not be verified: refused like `Under`,
    /// with the sentence that names the path and how to clear it.
    Unverified(String),
}

/// The kernel PID namespace object, read through procfs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PidNamespace(u64, u64);

impl PidNamespace {
    pub(super) fn contains(self, _pid: u32) -> bool {
        #[cfg(target_os = "linux")]
        {
            pid_namespace::process(_pid) == Some(self)
        }
        #[cfg(not(target_os = "linux"))]
        false
    }
}

pub(crate) const NAMESPACE_REFUSAL: &str = "This command runs inside a separate process namespace (for example an agent's sandbox), so a DeepSeek agent host outside it cannot be seen; hgs commands that need the caller proof must run outside that sandbox, or with the agent's private process namespace turned off.";

pub(crate) fn claims_deepseek() -> bool {
    session_graph::hosted_agent_call()
        || std::env::var_os("HGS_DSH_CALL_TOKEN").is_some()
        || std::env::var("HGS_SESSION").is_ok_and(|name| {
            matches!(
                provider_binding::Provider::named(&name),
                Some(provider_binding::Provider::DeepSeek)
            )
        })
}

/// The check for this process. Windows recognizes hosted processes only to refuse them.
pub(crate) fn host_check() -> HostCheck {
    #[cfg(unix)]
    {
        host_identity::unregistered::check()
    }
    #[cfg(windows)]
    {
        windows_host::caller()
    }
    #[cfg(not(any(unix, windows)))]
    {
        HostCheck::Outside
    }
}

impl HostCheck {
    /// The refusal that applies before any hosted caller proof or input routing.
    pub(crate) fn ancestry_refusal(&self) -> Option<&str> {
        match self {
            Self::Unregistered => Some(UNREGISTERED_HOST),
            Self::UnverifiedAncestry(reason) => Some(reason),
            Self::NamespaceBoundary(_) => Some(NAMESPACE_REFUSAL),
            _ => None,
        }
    }

    /// The sentence that refuses the command, or `None` outside every
    /// recorded host.
    pub(crate) fn sentence(self) -> Option<String> {
        match self {
            HostCheck::Outside => None,
            #[cfg(unix)]
            HostCheck::Under => Some(host_identity::recorded::UNDER_HOST.to_owned()),
            #[cfg(not(unix))]
            HostCheck::Under => Some(UNREGISTERED_HOST.into()),
            HostCheck::Unregistered => Some(UNREGISTERED_HOST.to_owned()),
            HostCheck::NamespaceBoundary(_) => Some(NAMESPACE_REFUSAL.into()),
            HostCheck::UnverifiedAncestry(sentence) | HostCheck::Unverified(sentence) => {
                Some(sentence)
            }
        }
    }
}

pub(crate) const UNREGISTERED_HOST: &str = "This command runs under an unregistered DeepSeek agent host and cannot prove its own session. A hosted tool call never acts as the person or as its launching session. Start a new host with Zerus when convenient; this resident host has been left running.";

/// The sentence that refuses this command as an agent session and as the
/// person, or `None` outside every recorded host.
pub(crate) fn host_refusal() -> Option<String> {
    host_check().sentence()
}

#[cfg(any(unix, windows))]
// Resident bridge identity is independent of the installed harness release.
const ADAPTER_VERSION: &str = "0.2.1-rc.2";
#[cfg(any(unix, windows))]
const REVIEWED_VERSIONS: &[&str] = &[
    "0.2.1-rc.2",
    "0.2.1-rc.5",
    "0.2.2-rc.1",
    "0.2.2-rc.5",
    "0.3.0-rc.1",
    "0.3.0-rc.2",
    "0.3.0-rc.3",
    "0.3.0-rc.4",
];
#[cfg(any(unix, windows))]
fn reviewed_harness_version(version: &str) -> bool {
    REVIEWED_VERSIONS.contains(&version)
}
#[cfg(any(unix, windows))]
fn compatible_adapter(ping: &Value) -> bool {
    ping["version"] == ADAPTER_VERSION && ping["protocol"] == 1
}
#[cfg(any(unix, windows))]
const BRIDGE: &str = include_str!("../dsh/bridge.mjs");
fn binding_path(name: &str) -> PathBuf {
    PROVIDER.label_path(name)
}
const PROVIDER: provider_binding::Provider = provider_binding::Provider::DeepSeek;
pub(crate) fn exists(name: &str) -> bool { PROVIDER.exists(name) }
pub(super) fn binding(name: &str) -> Result<Value> { PROVIDER.read(name) }
pub(super) fn read_id(id: &str) -> Result<Value> { PROVIDER.read_id(id) }
/// Saves the binding, then the identity its hosted tool calls carry
/// (`shell_identity`). Every path that starts a run ends here, so the file
/// normally names the run this save established. A failed refresh is reported
/// without undoing the binding. Cleanup may also fail, leaving stale session
/// markers that the hosted caller proof checks against the saved binding.
pub(super) fn save(record: &mut Value) -> Result<()> {
    PROVIDER.save(record)?;
    #[cfg(unix)]
    if let Err(error) = shell_identity::write(record) {
        eprintln!("hgs: {}'s identity could not be refreshed; tool calls may carry stale or missing session markers: {error}", string(record, "name"));
    }
    Ok(())
}
/// Forgets the binding and the identity its tool calls carried.
fn remove(record: &Value) -> Result<()> {
    PROVIDER.remove(record)?;
    #[cfg(unix)]
    shell_identity::remove(record);
    Ok(())
}
fn native_home() -> PathBuf {
    nonempty_env("DSH_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".dsh"))
}
pub(crate) fn account_context(name: &str) -> Result<Value> {
    let record = binding(name)?;
    Ok(
        json!({"provider":"dsh","id":"native-dsh","home":record["agent_home"],"run_id":record["run_id"]}),
    )
}
fn startup_log(record: &Value) -> Result<String> {
    #[cfg(windows)]
    { windows_host::startup_log(&host_dir(record)) }
    #[cfg(not(windows))]
    { fs::read_to_string(host_dir(record).join("host.log")).map_err(|e| e.to_string()) }
}
pub(crate) fn account_ui_url(home: &Path) -> Result<String> {
    // Reading Accounts must not start or restart a native agent host.
    let record = json!({"agent_home":home});
    let log = startup_log(&record)
        .map_err(|_| "Open the native DeepSeek UI to connect this account.".to_owned())?;
    regex::Regex::new(r"http://127\.0\.0\.1:[0-9]+/\?token=[A-Za-z0-9_%.-]+")
        .unwrap()
        .find_iter(&log)
        .last()
        .map(|m| m.as_str().to_owned())
        .ok_or_else(|| "Native DeepSeek UI is unavailable.".into())
}
fn host_dir(record: &Value) -> PathBuf {
    root()
        .join("dsh/hosts")
        .join(host_key(string(record, "agent_home")))
}
/// The name of the host folder of one agent home, the same for every reader.
pub(crate) fn host_key(agent_home: &str) -> String {
    format!("{:x}", Sha256::digest(agent_home.as_bytes()))[..16].to_owned()
}
/// The conversation whose live tool call holds `token`, asked of the host of
/// `agent_home` (zerus-ppd26 Part B). `host` is the recorded host process and
/// birth that the caller proved as its own ancestor: each connection's peer
/// credentials, which name the process that created the listening socket,
/// must be that same process, so the answering socket is the host's (the host
/// never hands its listener to a child). One deadline, `within` from the start, bounds every connect, write
/// and read together, so a peer that answers a byte at a time cannot hold the
/// command longer. An adapter that does not advertise call tokens, no answer
/// in time, a malformed reply or an unknown token is an error, never an answer.
#[cfg(unix)]
pub(crate) fn call_token_conversation(
    agent_home: &str,
    token: &str,
    host: (u32, &str),
    within: Duration,
) -> std::result::Result<String, &'static str> {
    const NO_ANSWER: &str = "The DeepSeek host did not confirm this tool call in time.";
    const OLDER: &str =
        "The running DeepSeek host predates per-call tokens; its tool calls cannot be proven.";
    const UNKNOWN: &str = "The DeepSeek host knows no live tool call with this token.";
    const OTHER_PEER: &str =
        "The DeepSeek host socket is not served by the host this command runs under.";
    let deadline = Instant::now() + within;
    let ask = |method: &str, params: Value| {
        host_request(agent_home, host, deadline, method, params).map_err(|unanswered| {
            match unanswered {
                Unanswered::NoAnswer => NO_ANSWER,
                Unanswered::OtherPeer => OTHER_PEER,
            }
        })
    };
    let ping = ask("ping", json!({}))?;
    if ping["protocol"] != 1 || ping["callTokens"] != true {
        return Err(OLDER);
    }
    let answer = ask("call-token", json!({"token":token}))?;
    if answer["known"] != true {
        return Err(UNKNOWN);
    }
    answer["conversation"]
        .as_str()
        .filter(|conversation| !conversation.is_empty())
        .map(str::to_owned)
        .ok_or(UNKNOWN)
}
/// Why one request to a recorded host has no answer.
#[cfg(unix)]
enum Unanswered {
    /// No connection, write, read or well-formed `ok` reply within the deadline.
    NoAnswer,
    /// The socket's peer is not the recorded host process with its birth.
    OtherPeer,
}

/// One request to the host of `agent_home`, answered only through a socket
/// whose peer credentials name `host`, the recorded process and birth (the
/// exchange of zerus-ppd26 Part B). `deadline` bounds every connect, write and
/// read together, so a peer that answers a byte at a time cannot hold the
/// caller longer; an answer is one line of at most 64 KiB.
#[cfg(unix)]
fn host_request(
    agent_home: &str,
    host: (u32, &str),
    deadline: Instant,
    method: &str,
    params: Value,
) -> std::result::Result<Value, Unanswered> {
    let remaining = || {
        deadline
            .checked_duration_since(Instant::now())
            .filter(|left| !left.is_zero())
            .ok_or(Unanswered::NoAnswer)
    };
    let socket = root()
        .join("dsh/hosts")
        .join(host_key(agent_home))
        .join("host.sock");
    let mut stream =
        crate::platform::connect_unix(&socket, remaining()?).map_err(|_| Unanswered::NoAnswer)?;
    let peer = host_peer(&stream).ok_or(Unanswered::OtherPeer)?;
    if peer != host.0
        || crate::platform::process_identity(peer).is_none_or(|process| process.birth != host.1)
    {
        return Err(Unanswered::OtherPeer);
    }
    let request = format!("{}\n", json!({"method":method,"params":params}));
    let mut written = 0;
    while written < request.len() {
        stream
            .set_write_timeout(Some(remaining()?))
            .map_err(|_| Unanswered::NoAnswer)?;
        match stream.write(&request.as_bytes()[written..]) {
            Ok(0) => return Err(Unanswered::NoAnswer),
            Ok(count) => written += count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return Err(Unanswered::NoAnswer),
        }
    }
    host_response(&mut stream, deadline)
}

/// Read one complete, bounded host reply. XNU may already have shut the
/// socket down after the peer sent it: options then fail, but queued bytes
/// remain readable. That case drains nonblocking and still needs a valid
/// complete reply before the original absolute deadline.
#[cfg(unix)]
fn host_response(stream: &mut UnixStream, deadline: Instant) -> std::result::Result<Value, Unanswered> {
    use std::io::Read;
    let remaining = || {
        deadline
            .checked_duration_since(Instant::now())
            .filter(|left| !left.is_zero())
            .ok_or(Unanswered::NoAnswer)
    };
    let mut response = Vec::new();
    let mut chunk = [0u8; 4096];
    let line = loop {
        let timeout = stream.set_read_timeout(Some(remaining()?));
        let closed = timeout.is_err();
        crate::platform::receive_timeout_result(timeout, cfg!(target_vendor = "apple"))
            .map_err(|_| Unanswered::NoAnswer)?;
        if closed {
            stream.set_nonblocking(true).map_err(|_| Unanswered::NoAnswer)?;
        }
        match stream.read(&mut chunk) {
            Ok(0) => return Err(Unanswered::NoAnswer),
            Ok(count) => response.extend_from_slice(&chunk[..count]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return Err(Unanswered::NoAnswer),
        }
        if let Some(end) = response.iter().position(|byte| *byte == b'\n') {
            break &response[..end];
        }
        if response.len() > 64 * 1024 {
            return Err(Unanswered::NoAnswer);
        }
    };
    remaining()?;
    let reply: Value = serde_json::from_slice(line).map_err(|_| Unanswered::NoAnswer)?;
    if reply["ok"] != true {
        return Err(Unanswered::NoAnswer);
    }
    Ok(reply["value"].clone())
}

/// Whether the host of `agent_home`, the recorded process and birth `host`,
/// advertises per-call tokens (zerus-63rru.28): its `ping` answers protocol 1
/// with `callTokens` true, through the same peer-checked exchange as
/// [`call_token_conversation`] and within one deadline of `within`. Nothing
/// else advertises the capability: the host record holds none and the adapter
/// version did not change with it.
#[cfg(unix)]
#[allow(dead_code)] // The caller-proof seam remains available independently of Teams input capabilities.
pub(crate) fn host_advertises_call_tokens(
    agent_home: &str,
    host: (u32, &str),
    within: Duration,
) -> std::result::Result<bool, &'static str> {
    let ping = host_request(agent_home, host, Instant::now() + within, "ping", json!({})).map_err(
        |unanswered| match unanswered {
            Unanswered::NoAnswer => "The DeepSeek host did not answer in time.",
            Unanswered::OtherPeer => "The DeepSeek host socket is not served by the recorded host.",
        },
    )?;
    Ok(ping["protocol"] == 1 && ping["callTokens"] == true)
}

/// Teams needs both a proven caller and witnessed task input. Query the
/// resident host only; an older bridge is left running unchanged.
#[cfg(unix)]
pub(crate) fn host_advertises_team_inputs(agent_home: &str, host: (u32, &str), within: Duration) -> std::result::Result<bool, &'static str> {
    let ping = host_request(agent_home, host, Instant::now() + within, "ping", json!({}))
        .map_err(|unanswered| match unanswered {
            Unanswered::NoAnswer => "The DeepSeek host did not answer in time.",
            Unanswered::OtherPeer => "The DeepSeek host socket is not served by the recorded host.",
        })?;
    Ok(ping["protocol"] == 1 && ping["callTokens"] == true && ping["inputWitness"] == true && ping["teamLifecycle"] == true)
}

/// A hosted member's lifecycle, from the host's own live-agent answer. An
/// unreachable host, old bridge, changed generation or missing answer is an
/// error, never an ended member. No terminal process or turn-end is used.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn team_live(name: &str, run: &str, conversation: &str, deadline: std::time::Instant) -> Result<bool> {
    let record = binding(name)?;
    if record["run_id"] != run || record["conversation_id"] != conversation { return Err("DeepSeek member identity changed".into()); }
    let agent_home = string(&record, "agent_home");
    let hosts = session_graph::caller_host_for_home(agent_home).map_err(str::to_owned)?;
    let hosts: Vec<_> = hosts.into_iter().filter(|(pid,birth)|
        crate::platform::process_identity(*pid).is_some_and(|process| process.birth == *birth)).collect();
    let [(pid,birth)] = hosts.as_slice() else { return Err("The recorded DeepSeek host is unavailable or ambiguous".into()); };
    let ask = |method, params| host_request(agent_home, (*pid,birth), deadline, method, params)
        .map_err(|_| "The recorded DeepSeek host did not answer its lifecycle check".to_owned());
    let ping = ask("ping", json!({}))?;
    if ping["teamLifecycle"] != true { return Err("The DeepSeek host has no lifecycle answer".into()); }
    let answer = ask("session-lifecycle", json!({"sessionId":conversation}))?;
    if answer["generation"] != ping["generation"] || ping["generation"].as_str().is_none_or(str::is_empty)
        || binding(name)? != record { return Err("The DeepSeek host or member changed during observation".into()); }
    if answer["sessionId"] != conversation { return Err("The DeepSeek lifecycle answer names another session".into()); }
    lifecycle_state(&answer)
}

/// The lifecycle answer's member state (zerus-63rru.102): live, or ended by
/// the host's own disposal. Any other end source reads as unavailable,
/// never ended; an end with a bad time is unavailable too.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn lifecycle_state(answer: &Value) -> Result<bool> {
    match answer["state"].as_str() {
        Some("live") => Ok(true),
        Some("ended")
            if answer["end"]["source"] == "agent/disposed"
                && answer["end"]["at"].as_f64().is_some_and(|at| at.is_finite() && at > 0.0) =>
        {
            Ok(false)
        }
        _ => Err("The DeepSeek host's lifecycle answer is unavailable".into()),
    }
}

/// The process serving a connected host socket, as the kernel recorded it,
/// and only when it runs as this user.
#[cfg(target_os = "linux")]
pub(super) fn host_peer(stream: &UnixStream) -> Option<u32> {
    use std::os::fd::AsRawFd;
    let mut credentials: libc::ucred = unsafe { std::mem::zeroed() };
    let mut size = std::mem::size_of_val(&credentials) as libc::socklen_t;
    // SAFETY: a live socket and exactly sized writable credentials.
    let read = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut credentials as *mut libc::ucred).cast(),
            &mut size,
        )
    };
    (read == 0
        && size as usize == std::mem::size_of_val(&credentials)
        && credentials.pid > 0
        && credentials.uid == unsafe { libc::geteuid() })
    .then_some(credentials.pid as u32)
}
#[cfg(target_os = "macos")]
pub(super) fn host_peer(stream: &UnixStream) -> Option<u32> {
    use std::os::fd::AsRawFd;
    let (mut uid, mut gid): (libc::uid_t, libc::gid_t) = (0, 0);
    // SAFETY: a connected Unix socket and two writable identifiers.
    if unsafe { libc::getpeereid(stream.as_raw_fd(), &mut uid, &mut gid) } != 0
        || uid != unsafe { libc::geteuid() }
    {
        return None;
    }
    let mut pid: libc::pid_t = 0;
    let mut size = std::mem::size_of_val(&pid) as libc::socklen_t;
    // SAFETY: a connected Unix socket and one writable pid_t.
    let read = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_LOCAL,
            libc::LOCAL_PEERPID,
            (&mut pid as *mut libc::pid_t).cast(),
            &mut size,
        )
    };
    (read == 0 && size as usize == std::mem::size_of_val(&pid) && pid > 0).then_some(pid as u32)
}
/// No other Unix reads a socket peer's process here: nothing is proven.
#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
fn host_peer(_: &UnixStream) -> Option<u32> {
    None
}
/// The native host listens on a Unix socket, or on Windows on a named pipe
/// (`windows_host`); nothing else starts or reaches a host.
#[cfg(not(any(unix, windows)))]
const UNSUPPORTED: &str =
    "This DeepSeek operation needs a Linux or macOS machine.";
#[cfg(not(any(unix, windows)))]
fn rpc(_: &Value, _: &str, _: Value) -> Result<Value> {
    Err(UNSUPPORTED.into())
}
#[cfg(not(any(unix, windows)))]
fn search_rpc(_: &Value, _: Value) -> Result<Value> {
    Err(UNSUPPORTED.into())
}
#[cfg(not(any(unix, windows)))]
fn rpc_within(_: &Value, _: &str, _: Value, _: std::time::Duration) -> Result<Value> {
    Err(UNSUPPORTED.into())
}
#[cfg(not(any(unix, windows)))]
fn ensure_host(_: &Value) -> Result<()> {
    Err(UNSUPPORTED.into())
}
#[cfg(windows)]
#[path = "dsh/windows_host.rs"]
mod windows_host;
#[cfg(windows)]
use windows_host::{ensure_host, rpc, rpc_within, search_rpc};
const HOST_UNAVAILABLE: &str = "DeepSeek host is unavailable; resume the session to reconnect";
/// A request the host never got whole. Every `bridge.mjs` since the first
/// runs a request only once a chunk holds its terminating newline and has no
/// end handler, so a request cut short never runs: a definite refusal
/// (zerus-1wchz, pinned by `the_bridge_runs_only_a_newline_terminated_request`).
const INCOMPLETE: &str = "The DeepSeek host never received a complete request";
const PREPARE_FILES_RPC: &str = "prepare-files";
const FILE_PREPARATION_UNCONFIRMED: &str =
    "DeepSeek did not confirm attachment preparation. No message was sent.";
#[cfg(unix)]
fn rpc(record: &Value, method: &str, params: Value) -> Result<Value> {
    rpc_within(record, method, params, Duration::from_secs(35))
}
/// Interactive search waits at most this long for one host: the adapter's own
/// 5 s scan budget plus a margin. A host that does not answer counts as
/// unavailable instead of holding up every other provider's results.
#[cfg(unix)]
fn search_rpc(record: &Value, params: Value) -> Result<Value> {
    rpc_within(record, "search-history", params, Duration::from_secs(7))
}
#[cfg(unix)]
fn rpc_within(record: &Value, method: &str, params: Value, read_timeout: Duration) -> Result<Value> {
    rpc_at(
        &host_dir(record).join("host.sock"),
        method,
        params,
        read_timeout,
    )
}
#[cfg(unix)]
fn rpc_at(path: &Path, method: &str, params: Value, read_timeout: Duration) -> Result<Value> {
    let socket = crate::platform::connect_unix(path, read_timeout).map_err(|_| HOST_UNAVAILABLE)?;
    exchange(socket, method, params, read_timeout)
}
/// One request over a connected host socket.
#[cfg(unix)]
fn exchange(
    mut socket: UnixStream,
    method: &str,
    params: Value,
    read_timeout: Duration,
) -> Result<Value> {
    // The request's last byte is its newline, and the compact JSON holds no
    // other, so a failed write never wrote it and the host never ran it.
    (|| -> io::Result<()> {
        socket.set_read_timeout(Some(read_timeout))?;
        socket.set_write_timeout(Some(Duration::from_secs(10)))?;
        writeln!(socket, "{}", json!({"method":method,"params":params}))
    })()
    .map_err(|e| format!("{INCOMPLETE}: {e}"))?;
    let mut response = Vec::new();
    let result = BufReader::new(socket.take(32 * 1024 * 1024)).read_until(b'\n', &mut response);
    parse_response(method, result.map(|_| response))
}
#[cfg(any(unix, windows))]
fn parse_response(method: &str, response: io::Result<Vec<u8>>) -> Result<Value> {
    // Losing the reply to an upload does not lose the reply to a prompt.
    // This call cannot offer a message, and runs before the pending receipt.
    let unreadable_reply = |detail: String| {
        if method == PREPARE_FILES_RPC {
            FILE_PREPARATION_UNCONFIRMED.to_owned()
        } else {
            detail
        }
    };
    let response = response.map_err(|e| unreadable_reply(format!("Native request delivery uncertain: {e}")))?;
    let response: Value = serde_json::from_slice(&response)
        .map_err(|e| unreadable_reply(format!("Invalid native response; delivery uncertain: {e}")))?;
    if !response["ok"].is_boolean() || (response["ok"] == false && !response["error"].is_string()) {
        return Err(unreadable_reply("Invalid native response; delivery uncertain".into()));
    }
    if response["ok"] != true {
        let reason = string(&response, "error");
        if method == PREPARE_FILES_RPC {
            // An upload service's own uncertainty must not look like a lost
            // message acknowledgement to older composers reading stderr.
            if reason.is_empty() || reason.to_ascii_lowercase().contains("delivery uncertain") {
                return Err(FILE_PREPARATION_UNCONFIRMED.into());
            }
            return Err(format!("DeepSeek attachment preparation failed. No message was sent. {reason}"));
        }
        return Err(reason.into());
    }
    Ok(response["value"].clone())
}
/// A refused connect is ECONNREFUSED, or ECONNRESET on some BSD paths: the
/// host's socket is there but the connect was not queued (zerus-xt6re).
#[cfg(unix)]
fn refused(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::ConnectionRefused | io::ErrorKind::ConnectionReset
    )
}
/// The claim's connect, with a test-only refusal so the BSD full-queue answer
/// (ECONNREFUSED at once) can be exercised on Linux (zerus-xt6re).
#[cfg(unix)]
fn claim_connect(path: &Path, limit: Duration) -> io::Result<UnixStream> {
    #[cfg(test)]
    if let Some(kind) = injected_refusal() {
        return Err(io::Error::new(kind, "injected connect refusal"));
    }
    crate::platform::connect_unix(path, limit)
}
#[cfg(all(test, unix))]
thread_local! {
    static INJECTED_REFUSAL: std::cell::Cell<Option<io::ErrorKind>> =
        const { std::cell::Cell::new(None) };
}
#[cfg(all(test, unix))]
fn injected_refusal() -> Option<io::ErrorKind> {
    INJECTED_REFUSAL.with(std::cell::Cell::get)
}
#[cfg(all(test, unix))]
pub(super) fn refuse_connect_for_test(kind: io::ErrorKind) {
    INJECTED_REFUSAL.with(|refused| refused.set(Some(kind)));
}
#[cfg(all(test, unix))]
pub(super) fn allow_connect_for_test() {
    INJECTED_REFUSAL.with(|refused| refused.set(None));
}
/// A socket path exists and its verified recorded owner process is alive:
/// a refused connect to it means the host is saturated, not gone.
#[cfg(unix)]
fn live_owner_socket(dir: &Path) -> bool {
    use std::os::unix::fs::FileTypeExt;
    fs::symlink_metadata(dir.join("host.sock")).is_ok_and(|meta| meta.file_type().is_socket())
        && host_identity::owner_alive(dir)
}
#[cfg(unix)]
fn ensure_host(record: &Value) -> Result<()> {
    let dir = host_dir(record);
    private_dir(&dir)?;
    let _guard = lock(Some(&dir.join("start.lock")))?;
    if let Ok(ping) = rpc(record, "ping", json!({})) {
        if compatible_adapter(&ping) {
            return Ok(());
        }
        return Err("The running DeepSeek host uses an incompatible adapter; close its sessions before upgrading".into());
    }
    match UnixStream::connect(dir.join("host.sock")) {
        Ok(_) => return Err("The running DeepSeek host is not responding; it has been left running. Retry when it recovers".into()),
        Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused) => {},
        Err(e) => return Err(format!("Cannot check the native host: {e}")),
    }
    host_identity::before_start(&dir)?;
    let recommended = REVIEWED_VERSIONS.last().expect("reviewed harness version");
    let version = Command::new("dsh").arg("--version").output().map_err(|_| {
        format!("Install the official harness and its reviewed security overrides: see docs/installation.md#agents (@deepseek-ai/dsh@{recommended})")
    })?;
    if !version.status.success()
        || !reviewed_harness_version(String::from_utf8_lossy(&version.stdout).trim())
    {
        return Err(format!(
            "This adapter requires official @deepseek-ai/dsh@{recommended}; installed version differs"
        ));
    }
    let script = dir.join("hgs-bridge.mjs");
    atomic(&script, BRIDGE)?;
    let socket = dir.join("host.sock");
    // The startup lock excludes competing HGS starters. Only unlink a stale
    // endpoint after a failed connection, never an active native host.
    if socket.exists() {
        fs::remove_file(&socket).map_err(|e| e.to_string())?;
    }
    let overlay = dir.join("hgs.patch.json");
    // The bridge reads each hosted session's own markers from here, one
    // file per native conversation that `save` writes (zerus-ppd26).
    let identities = shell_identity::folder(record);
    private_dir(&identities)?;
    let mut config = bridge_config(&socket, agent_hint::for_account("native-dsh"));
    config["shellIdentities"] = json!(identities);
    atomic(
        &overlay,
        &json!([{"insert":[{"id":"hgs-native-dsh","name":script,"config":config}]}]).to_string(),
    )?;
    let log = crate::platform::private_open(OpenOptions::new().create(true).truncate(true).write(true))
        .open(dir.join("host.log"))
        .map_err(|e| e.to_string())?;
    let mut command = host_command(record, &overlay);
    command
        .stdin(Stdio::null())
        .stdout(log.try_clone().map_err(|e| e.to_string())?)
        .stderr(log);
    // Detach only the dedicated native host. Closing its launching terminal or
    // HGS process must not stop conversations.
    let mut child = host_identity::spawn(&dir, &mut command)?;
    let deadline = Instant::now() + Duration::from_secs(35);
    while Instant::now() < deadline {
        if let Ok(value) = rpc(record, "ping", json!({})) {
            if value["protocol"] == 1 {
                return Ok(());
            }
        }
        if child.try_wait().map_err(|e| e.to_string())?.is_some() {
            return Err(format!(
                "Official DeepSeek host failed to start. Private log: {}",
                dir.join("host.log").display()
            ));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err("DeepSeek host is still starting; retry opening the session".into())
}

/// The variables a native host never takes from the process that starts it:
/// those of the session that process runs in (`host::SESSION_CONTEXT`, which
/// the Windows session host also drops) and its terminal's name. One host
/// serves every DeepSeek session of its agent home, so whichever session
/// happened to start it is not the session of any hosted agent; each hosted
/// tool call carries its own session's markers instead (`shell_identity`).
#[cfg(unix)]
fn host_command(record: &Value, overlay: &Path) -> Command {
    let mut command = Command::new("dsh");
    #[cfg(target_os = "linux")]
    {
        let runtime = PathBuf::from(format!("/run/user/{}", unsafe { libc::getuid() }));
        if runtime.join("systemd/private").exists() && crate::platform::available("systemd-run") {
            // setsid detaches the terminal, but systemd still kills every
            // descendant in the GUI's cgroup on restart. A sibling scope
            // preserves the caller's environment and private log descriptors,
            // while giving the native host an independent lifetime.
            command = Command::new("systemd-run");
            command
                .args([
                    "--user",
                    "--scope",
                    "--quiet",
                    "--collect",
                    "--expand-environment=no",
                    "--unit",
                ])
                .arg(format!("hgs-dsh-{}", uuid::Uuid::new_v4()))
                .args(["--", "dsh"])
                .env("XDG_RUNTIME_DIR", runtime);
        }
    }
    command.args(["--profile", "hgs"]);
    // This flag creates a profile and intentionally rejects existing ones.
    // Reopening the host must retain the native profile and its settings.
    if !Path::new(string(record, "agent_home"))
        .join("profiles/hgs/package.json")
        .exists()
    {
        command.args(["--from-default-profile", "web"]);
    }
    command
        .arg("--patch")
        .arg(overlay)
        .args(["--no-open", "--host", "127.0.0.1", "--port", "0"])
        .env("DSH_HOME", string(record, "agent_home"))
        .current_dir(home());
    for name in crate::state::backend::host::SESSION_CONTEXT
        .iter()
        .chain(&["HGS_TERMINAL_NAME"])
    {
        command.env_remove(name);
    }
    command
}

pub(crate) fn native_ui_url(name: &str) -> Result<String> {
    let record = if name == "@account" {
        json!({"agent_home":native_home()})
    } else {
        binding(name)?
    };
    ensure_host(&record)?;
    let pattern =
        regex::Regex::new(r"http://127\.0\.0\.1:[0-9]+/\?token=[A-Za-z0-9_%.-]+").unwrap();
    // A new host's adapter can answer before its web server logs the address.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    let url = loop {
        let log = startup_log(&record)?;
        if let Some(found) = pattern.find(&log) {
            break found.as_str().to_owned();
        }
        if std::time::Instant::now() >= deadline {
            return Err("Native UI is still starting; try again in a moment".into());
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    };
    if name != "@account" {
        match rpc(
            &record,
            "workspace",
            json!({"sessionId":record["conversation_id"]}),
        ) {
            Ok(_) => {}
            Err(error) if error == "Unsupported HGS native request" => {
                // Upgrade the UI of an active legacy host without restarting
                // its agents. Tokens never appear in process arguments.
                let mut child = crate::platform::spawn(
                    Command::new("node")
                        .args([
                            "--input-type=module",
                            "-e",
                            include_str!("../dsh/ui-compat.mjs"),
                        ])
                        .stdin(Stdio::piped())
                        .stdout(Stdio::null())
                        .stderr(Stdio::piped()),
                )
                .map_err(|e| e.to_string())?;
                child.stdin.take().ok_or("Could not prepare native UI")?
                    .write_all(json!({"url":url,"sessionId":record["conversation_id"],"cwd":record["cwd"]}).to_string().as_bytes())
                    .map_err(|e| e.to_string())?;
                if !child
                    .wait_with_output()
                    .map_err(|e| e.to_string())?
                    .status
                    .success()
                {
                    return Err(
                        "Could not register the session in the native DeepSeek workspace".into(),
                    );
                }
            }
            Err(error) => return Err(error),
        }
    }
    Ok(url)
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn bridge_config(socket: &Path, hint: Option<&str>) -> Value {
    let mut config = json!({"socket": socket, "recoveryPolicy": recovery::policy_path()});
    if let Some(hint) = hint {
        config["agentHint"] = json!(hint);
    }
    config
}

struct PermissionPlan {
    mode: String,
    legacy_url: Option<String>,
    needs_setup: bool,
    generation: Value,
}

fn legacy_permissions(record: &Value, url: &str, operation: &str) -> Result<Value> {
    let mut child = crate::platform::spawn(
        Command::new("node")
            .args([
                "--input-type=module",
                "-e",
                concat!(
                    include_str!("../dsh/account-client.mjs"),
                    "\n",
                    include_str!("../dsh/permissions-compat.mjs")
                ),
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null()),
    )
    .map_err(|e| e.to_string())?;
    child.stdin.take().ok_or("Could not prepare native permissions")?
        .write_all(json!({"url":url,"sessionId":record["conversation_id"],"operation":operation,
            "pending":record["permissions_pending"] == true}).to_string().as_bytes())
        .map_err(|e| e.to_string())?;
    let output = child.wait_with_output().map_err(|e| e.to_string())?;
    let result: Value = serde_json::from_slice(&output.stdout).unwrap_or(Value::Null);
    if !output.status.success() || result["ok"] != true {
        return Err(if operation == "check" {
            "Could not verify bypass permissions on the running DeepSeek host. Check its Native UI; no new session was created."
        } else {
            "DeepSeek did not confirm bypass permissions. Resume this session to finish setup; no message was sent."
        }.into());
    }
    Ok(result)
}

// Extend legacy residents through their authenticated native API, without
// reloading their bridge (which would dispose its owned live agents).
fn permission_plan(record: &Value) -> Result<PermissionPlan> {
    let config = crate::config::Config::load().map_err(|e|e.message)?;
    let mode = crate::accounts::permission_mode(&config,"native-dsh","dsh").map_err(|e|e.message)?;
    let ping = rpc(record, "ping", json!({}))?;
    let mut plan = PermissionPlan { mode, legacy_url: None, needs_setup: false, generation: ping["generation"].clone() };
    if plan.mode == "bypass" && (ping["accountPermissions"] != true || record["permissions_pending"] == true) {
        let url = account_ui_url(Path::new(string(record, "agent_home")))?;
        let checked = legacy_permissions(record, &url, "check")?;
        plan.needs_setup = checked["needs_setup"].as_bool().ok_or("Invalid native permissions response")?;
        plan.legacy_url = Some(url);
    }
    Ok(plan)
}

/// Returns the host generation the session was created or resumed under and
/// the account permission mode it used.
fn create_session(record: &mut Value) -> Result<(Value, String)> {
    create_session_with(record, save)
}

fn create_session_with(record: &mut Value, mut persist: impl FnMut(&mut Value) -> Result<()>) -> Result<(Value, String)> {
    // Deterministic capability/account checks precede persistence; identities
    // still precede native creation so an uncertain reply cannot duplicate it.
    let plan = permission_plan(record)?;
    if rpc(record, "ping", json!({}))?["generation"] != plan.generation {
        return Err("DeepSeek host changed before session creation; retry opening the session".into());
    }
    if plan.needs_setup { record["permissions_pending"] = json!(true); }
    persist(record)?;
    rpc(record, "create", json!({"sessionId":record["conversation_id"],"cwd":record["cwd"],
        "title":string(record,"name").rsplit('/').next(),"permissionMode":plan.mode}))?;
    if let Some(url) = plan.legacy_url.filter(|_| plan.needs_setup) {
        if rpc(record, "ping", json!({}))?["generation"] != plan.generation {
            return Err("DeepSeek host changed before permission setup; resume the session".into());
        }
        legacy_permissions(record, &url, "apply")?;
        if rpc(record, "ping", json!({}))?["generation"] != plan.generation {
            return Err("DeepSeek host changed during permission setup; resume the session".into());
        }
    }
    record.as_object_mut().ok_or("Invalid DeepSeek binding")?.remove("permissions_pending");
    persist(record)?;
    Ok((plan.generation, plan.mode))
}

/// Whether an RPC error leaves the request possibly executed by the host.
fn delivery_uncertain(error: &str) -> bool {
    error.contains("delivery uncertain")
}

/// Account launch defaults (zerus-v7tqa) reach only the session this launch
/// just created, through the host's existing scoped `settings` method and
/// before any prompt, so a resident older bridge needs no reload. The binding
/// records `pending` first, then `applied`, `failed` (never executed) or
/// `uncertain` (may have executed). The launch still succeeds and nothing is
/// retried; the returned text is the warning to report.
fn apply_account_defaults_with(
    record: &mut Value,
    (generation, mode): (&Value, &str),
    model: &str,
    effort: &str,
    mut call: impl FnMut(&str, Value) -> Result<Value>,
    mut persist: impl FnMut(&mut Value) -> Result<()>,
) -> Option<String> {
    let mut outcome = json!({"model":model,"effort":effort,"status":"pending","at":now()});
    record["account_defaults"] = outcome.clone();
    if let Err(error) = persist(record) {
        record["account_defaults"]["status"] = json!("failed");
        record["account_defaults"]["detail"] = json!(error);
        return Some(format!("DeepSeek session started with its native model; account defaults were not applied: {error}"));
    }
    let attempt = (|| -> std::result::Result<Value, (bool, String)> {
        let (provider, id) = model
            .split_once('/')
            .ok_or((false, "Invalid account model default".to_owned()))?;
        let ping = call("ping", json!({})).map_err(|e| (false, e))?;
        if ping["generation"] != *generation {
            return Err((false, "DeepSeek host changed after creating the session".into()));
        }
        // The mode matters only if the session was paused natively meanwhile:
        // the method then resumes it, as a scoped resume would.
        let mut params = json!({"sessionId":record["conversation_id"],"provider":provider,
            "model":id,"generation":generation,"permissionMode":mode});
        if !effort.is_empty() {
            params["reasoningEffort"] = json!(effort);
        }
        let applied = call("settings", params).map_err(|e| (delivery_uncertain(&e), e))?;
        if applied["scope"] != "session" {
            return Err((true, "DeepSeek did not confirm the session selection".into()));
        }
        Ok(applied["selected"].clone())
    })();
    let warning = match attempt {
        Ok(selected) => {
            outcome["status"] = json!("applied");
            outcome["selected"] = selected;
            None
        }
        Err((uncertain, detail)) => {
            outcome["status"] = json!(if uncertain { "uncertain" } else { "failed" });
            outcome["detail"] = json!(detail);
            Some(if uncertain {
                format!("DeepSeek may have applied the account defaults; check this session's model and effort: {detail}")
            } else {
                format!("DeepSeek session started with its native model; account defaults were not applied: {detail}")
            })
        }
    };
    record["account_defaults"] = outcome;
    match persist(record) {
        Ok(()) => warning,
        Err(error) => Some(warning.map_or_else(
            || format!("DeepSeek applied the account defaults, but recording that failed: {error}"),
            |w| format!("{w}; recording the outcome also failed: {error}"),
        )),
    }
}

/// The binding a new session starts with, before its host creates it.
fn new_binding(name: &str, cwd: &Path, launch_id: Option<&str>) -> Value {
    json!({"backend":"dsh","name":name,"agent":"dsh","agent_home":native_home(),"cwd":cwd,
        "conversation_id":format!("session-{}",uuid::Uuid::new_v4()),"run_id":uuid::Uuid::new_v4().to_string(),
        "created":now(),"launch_id":launch_id,"paused":false})
}

// A launch or explicit restore owns the checkout verified for this run.
// An archive may carry an earlier nonce even after the checkout was recreated.
fn capture_worktree(record: &mut Value, cwd: &Path) {
    if let Some(owner) = worktree_lifecycle::for_folder(cwd) {
        record["worktree_owner"] = owner;
        record["launch_dir"] = json!(cwd);
    } else {
        record.as_object_mut().unwrap().remove("worktree_owner");
    }
}

/// A new session's binding exactly as `launch` builds and saves it, with no
/// host started or asked: the Teams caller proof's tests take their binding
/// from this component (zerus-63rru.28).
#[cfg(all(test, unix))]
pub(crate) fn launched_binding_for_test(
    name: &str,
    cwd: &Path,
    launch_id: Option<&str>,
) -> Result<Value> {
    let mut record = new_binding(name, cwd, launch_id);
    save(&mut record)?;
    Ok(record)
}

/// Saves a binding through this component's own `save`, for the same tests.
#[cfg(all(test, unix))]
pub(crate) fn save_binding_for_test(record: &mut Value) -> Result<()> {
    save(record)
}

pub(crate) fn launch(
    name: &str,
    cwd: &str,
    launch_id: Option<&str>,
    dry: bool,
    new_only: bool,
) -> Result<()> {
    if dry {
        println!("Create official dsh session {name} in {cwd}");
        return Ok(());
    }
    let parent = parent_link::launcher_link()?;
    let existing = {
        let _bindings = lock(Some(&root().join("dsh/bindings.lock")))?;
        PROVIDER.existing_for_launch(name)?
    };
    if let Some(observed) = existing {
        if parent_link::claimed_launch() {
            return Err("--parent applies only to new sessions; use hgs parent adopt for an existing session".into());
        }
        if new_only {
            return Err("This DeepSeek session name already exists".into());
        }
        let (_session, mut record) = dispatch_lock::acquire(name)?;
        if record != observed {
            return Err("DeepSeek binding changed before launch; refresh and retry".into());
        }
        if retirement::ready(&mut record)? { return Ok(()); }
        let mut expected = record.clone();
        ensure_host(&record)?;
        create_session_with(&mut record, |record| {
            dispatch_lock::persist(name, &mut expected, record)
        })?;
        record["paused"] = json!(false);
        record["run_id"] = json!(uuid::Uuid::new_v4().to_string());
        dispatch_lock::persist(name, &mut expected, &mut record)?;
        return Ok(());
    }
    if let Some(tag) = name.split('/').nth(2) {
        if let Some(problem) = zerus_client_core::actions::tag_problem(tag) {
            return Err(problem.into());
        }
    }
    // A new name has no durable destination reservation yet. Keep allocation,
    // persistence and native creation together; an uncertain reply must retain
    // this exact conversation, never allocate another one for the same name.
    let _guard = lock(Some(&root().join("dsh/bindings.lock")))?;
    if PROVIDER.existing_for_launch(name)?.is_some() {
        return Err("DeepSeek binding appeared before launch; refresh and retry".into());
    }
    let cwd = crate::platform::canonical(cwd).map_err(|e| e.to_string())?;
    // Only a session created here takes the account defaults; relaunching an
    // existing name above resumes it with its own stored selection.
    let config = crate::config::Config::load().map_err(|e| e.message)?;
    let defaults = crate::accounts::launch_selection(&config, "dsh").map_err(|e| e.message)?;
    let mut record = new_binding(name, &cwd, launch_id);
    capture_worktree(&mut record, &cwd);
    if let Some(parent) = parent {
        record["parent"] = parent;
    }
    placement::prepare(&mut record, &cwd);
    ensure_host(&record)?;
    let (generation, mode) = create_session(&mut record)?;
    if let Some((model, effort)) = defaults {
        let host = record.clone();
        if let Some(warning) = apply_account_defaults_with(
            &mut record,
            (&generation, &mode),
            &model,
            &effort,
            |method, params| rpc(&host, method, params),
            save,
        ) {
            eprintln!("hgs: {warning}");
        }
    }
    // Native creation and defaults have settled. Optional project metadata
    // never needs the creation reservation, including folder inference.
    drop(_guard);
    // A child its proven parent launched starts in the parent's project,
    // written after the bindings lock is released, like a fork (zerus-d5twt).
    if let Some(parent) = record
        .get("parent")
        .filter(|link| crate::swarm::placing_parent(link))
    {
        if let Ok(config) = crate::config::Config::load() {
            crate::swarm::place_child_session(
                &config,
                name,
                &cwd,
                string(&record, "run_id"),
                &record["conversation_id"],
                parent,
            );
        }
    } else if let Ok(config) = crate::config::Config::load() {
        crate::swarm::infer_new_session(&config, name, &cwd);
    }
    Ok(())
}

pub(crate) fn snapshots() -> Result<Vec<Value>> {
    let mut out = Vec::new();
    let preferences = notifications::load();
    let mut hosts = BTreeMap::new();
    for record in binding_records() {
        let key = string(&record, "agent_home").to_owned();
        let list = hosts
            .entry(key)
            .or_insert_with(|| rpc(&record, "list", json!({})).unwrap_or(Value::Null));
        let mut value = snapshot_from(&record, list);
        notifications::enrich(&mut value, preferences.as_ref(), journal::journal_name(&record));
        out.push(value);
    }
    Ok(out)
}

/// Compact caller-supplied rows, one host reply per bounded page. Never inventory bindings.
pub(in crate::state) fn listing_records(
    records: &[Value],
    deadline: Instant,
) -> Result<Vec<Value>> {
    if records.is_empty() {
        return Ok(Vec::new());
    }
    let preferences = notifications::load();
    let mut hosts = BTreeMap::new();
    let mut rows = Vec::new();
    let mut bytes = 0;
    for record in records {
        let key = string(record, "agent_home").to_owned();
        if !hosts.contains_key(&key) {
            if hosts.len() >= 32 {
                return Err("Native listing host budget exceeded".into());
            }
            hosts.insert(
                key.clone(),
                listing_rpc(record, "list", json!({}), deadline).unwrap_or(Value::Null),
            );
        }
        let list = &hosts[&key];
        let mut row = snapshot_with(record, list, &mut |method, params| {
            listing_rpc(record, method, params, deadline)
        });
        notifications::enrich(
            &mut row,
            preferences.as_ref(),
            journal::journal_name(record),
        );
        bytes += serde_json::to_vec(&row)
            .map_err(|error| error.to_string())?
            .len();
        if bytes > 512 << 10 {
            return Err("Native listing response budget exceeded; use a smaller page".into());
        }
        rows.push(row);
    }
    Ok(rows)
}
#[cfg(unix)]
fn listing_rpc(record: &Value, method: &str, params: Value, deadline: Instant) -> Result<Value> {
    use std::io::{Read, Write};
    let remaining = || {
        deadline
            .checked_duration_since(Instant::now())
            .filter(|left| !left.is_zero())
            .ok_or("Native listing deadline exceeded")
    };
    let mut socket =
        crate::platform::connect_unix(&host_dir(record).join("host.sock"), remaining()?)
            .map_err(|_| HOST_UNAVAILABLE)?;
    let request = format!("{}\n", json!({"method":method,"params":params}));
    let mut rest = request.as_bytes();
    while !rest.is_empty() {
        socket
            .set_write_timeout(Some(remaining()?))
            .map_err(|error| error.to_string())?;
        let n = socket.write(rest).map_err(|error| error.to_string())?;
        if n == 0 {
            return Err("Native listing request ended".into());
        }
        rest = &rest[n..];
    }
    let mut response = Vec::new();
    let mut chunk = [0; 4096];
    loop {
        socket
            .set_read_timeout(Some(remaining()?))
            .map_err(|error| error.to_string())?;
        let count = socket.read(&mut chunk).map_err(|error| error.to_string())?;
        if count == 0 {
            return Err("Native listing response ended".into());
        }
        response.extend_from_slice(&chunk[..count]);
        if response.len() > 2 << 20 {
            return Err("Native listing response exceeds its bound".into());
        }
        if let Some(end) = response.iter().position(|byte| *byte == b'\n') {
            remaining()?;
            let reply: Value =
                serde_json::from_slice(&response[..end]).map_err(|error| error.to_string())?;
            if reply["ok"] != true {
                return Err("Native listing unavailable".into());
            }
            return Ok(reply["value"].clone());
        }
    }
}
#[cfg(windows)]
fn listing_rpc(record: &Value, method: &str, params: Value, deadline: Instant) -> Result<Value> {
    windows_host::exchange(&host_dir(record), method, params, deadline, 2 << 20)
}
#[cfg(not(any(unix, windows)))]
fn listing_rpc(_: &Value, _: &str, _: Value, _: Instant) -> Result<Value> {
    Err(UNSUPPORTED.into())
}

/// The same listing projection, without opening every saved DeepSeek binding.
/// The host's existing list RPC and its generation semantics are unchanged.
pub(super) fn snapshot(name: &str) -> Result<Value> {
    let record = binding(name)?;
    snapshot_record(&record)
}
fn snapshot_record(record: &Value) -> Result<Value> {
    let list = rpc(record, "list", json!({})).unwrap_or(Value::Null);
    Ok(snapshot_from(record, &list))
}
/// Whether a claimed parent runs now, asking the host for at most `limit`.
/// No host is a definite no; a host that has not answered by then is busy,
/// never live.
#[cfg(unix)]
pub(super) fn claim_live(record: &Value, limit: Duration) -> Result<bool> {
    let started = std::time::Instant::now();
    let dir = host_dir(record);
    let socket = match claim_connect(&dir.join("host.sock"), limit) {
        Ok(socket) => socket,
        // BSD refuses a connect on a full listen queue at once (ECONNREFUSED,
        // sometimes ECONNRESET). The recorded owner decides: while it is alive
        // the host is saturated, not gone, so the claim is busy; a dead owner
        // or a missing socket stays a definite no. A refusal is never live
        // (zerus-xt6re).
        Err(error) if refused(&error) => {
            return if live_owner_socket(&dir) {
                Err(parent_link::CLAIM_BUSY.into())
            } else {
                Ok(false)
            };
        }
        Err(_) if started.elapsed() >= limit => return Err(parent_link::CLAIM_BUSY.into()),
        Err(_) => return Ok(false),
    };
    match exchange(socket, "list", json!({}), limit) {
        Ok(list) => {
            let row = snapshot_from(record, &list);
            Ok(row["state"] == "running" && row["process_state"] == "running")
        }
        Err(_) if started.elapsed() >= limit => Err(parent_link::CLAIM_BUSY.into()),
        Err(_) => Ok(false),
    }
}
#[cfg(windows)]
pub(super) fn claim_live(record: &Value, limit: std::time::Duration) -> Result<bool> {
    let list = match rpc_within(record, "list", json!({}), limit) {
        Ok(list) => list,
        Err(_) if matches!(windows_host::running(&host_dir(record)), Ok(None)) => return Ok(false),
        Err(_) => return Err(parent_link::CLAIM_BUSY.into()),
    };
    let row = snapshot_from(record, &list);
    Ok(row["state"] == "running" && row["process_state"] == "running")
}
#[cfg(not(any(unix, windows)))]
pub(super) fn claim_live(_: &Value, _: std::time::Duration) -> Result<bool> {
    Ok(false)
}

/// The listing projection of `record` from a host's `list` answer, for the
/// fleet-row fixtures of the Teams actor's tests (zerus-63rru.51).
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
pub(super) fn listed_for_fixture(record: &Value, list: &Value) -> Value {
    snapshot_from(record, list)
}
fn snapshot_from(record: &Value, list: &Value) -> Value {
    snapshot_with(record, list, &mut |method, params| rpc(record, method, params))
}
/// `snapshot_from`, reading the host through `rpc`.
fn snapshot_with(record: &Value, list: &Value, rpc: &mut dyn FnMut(&str, Value) -> Result<Value>) -> Value {
    let row = list["items"].as_array().and_then(|items| {
        items
            .iter()
            .find(|v| v["sessionId"] == record["conversation_id"])
    });
    let row = row.unwrap_or(&Value::Null);
    observe_usage(record, row, &row["projections"]["values"]);
    let (failure, outline) = idle_failure(record, row, &list["generation"], rpc);
    let mut outlined;
    let row = match outline {
        Some(outline) => {
            outlined = row.clone();
            outlined["projections"]["values"]["turnOutline"] = outline;
            &outlined
        }
        None => row,
    };
    let mut value = normalize(record, row, &json!({"provider_error":failure}));
    child_summaries(record, &mut value, list, &list["generation"]);
    // The host lists a tool approval as a question; it is the person's.
    let approval = row["pendingQuestions"].as_array().is_some_and(|questions| {
        questions
            .iter()
            .any(|question| question["approval"] == true)
    });
    parent_link::mark_human_request(&mut value, None, approval);
    if !list.is_null() {
        value["host_generation"] = list["generation"].clone();
    }
    value
}

// Some host versions only include tokenUsage in the complete projection.
// Reuse that already-fetched response. Never request it for analytics alone.
fn observe_usage(record: &Value, row: &Value, values: &Value) {
    if row["sessionId"] == record["conversation_id"] && values["tokenUsage"].is_object() {
        crate::analytics::native::observe(root(), record, &usage::dsh(values)["totals"],
            &values["modelSelection"]["lastUsed"]["model"], &row["updatedAt"]);
    }
}

// A native turn can end unsuccessfully while the agent stays alive. Cache only
// that terminal result; polling must not reload conversation pages every time.
//
// The same idle inspection supplies the turn outline when the host's list
// omits it: from dsh 0.2.2 `turnOutline` is a `summary: false` projection, so
// a list row no longer carries the settled reply that `hgs read` and
// `--current-read` name (zerus-a4mub.24). It comes from the session's full
// projections in that one cached read, never from a separate request. A running
// or stopped row keeps the outline last read for its run; a row whose list
// still carries the outline is unchanged.
fn idle_failure(
    record: &Value,
    row: &Value,
    generation: &Value,
    rpc: &mut dyn FnMut(&str, Value) -> Result<Value>,
) -> (Value, Option<Value>) {
    let summarized = !row["projections"]["values"].is_object()
        || row["projections"]["values"].get("turnOutline").is_some();
    let idle = row["agentAvailable"] == true && row["running"] != true;
    if summarized && !idle {
        return (Value::Null, None);
    }
    let key = format!(
        "{}:{}",
        string(record, "agent_home"),
        string(record, "conversation_id")
    );
    let path = root()
        .join("dsh/errors")
        .join(format!("{:x}.json", Sha256::digest(key.as_bytes())));
    let stamp = json!([record["run_id"], row["updatedAt"], generation]);
    let cached = fs::read(&path)
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .unwrap_or(Value::Null);
    let cached_outline = || {
        (!summarized && cached["stamp"][0] == record["run_id"] && cached["outline"].is_array())
            .then(|| cached["outline"].clone())
    };
    if !idle {
        return (Value::Null, cached_outline());
    }
    if !row["updatedAt"].is_null()
        && cached["stamp"] == stamp
        && (summarized || cached.get("outline").is_some())
    {
        return (cached["error"].clone(), cached_outline());
    }
    let Ok(inspected) = rpc("inspect", json!({"sessionId":record["conversation_id"]})) else {
        return (Value::Null, None);
    };
    observe_usage(record, row, &inspected["baseline"]["values"]);
    let error = latest_failure(&inspected["page"]["records"]);
    let outline = inspected["baseline"]["values"]["turnOutline"].clone();
    if private_dir(path.parent().unwrap()).is_ok() {
        let _ = atomic(
            &path,
            &json!({"stamp":stamp,"error":error,"outline":outline}).to_string(),
        );
    }
    (
        error,
        (!summarized && outline.is_array()).then_some(outline),
    )
}
fn turn_failure(event: &Value) -> Value {
    let reason = &event["data"]["reason"];
    let detail = match string(reason, "kind") {
        "error" => {
            let message = string(&reason["error"], "message");
            if message.is_empty() {
                "Provider request failed".to_owned()
            } else {
                message.to_owned()
            }
        }
        "max-tokens" => "Output token limit reached".to_owned(),
        _ => return Value::Null,
    };
    let mut failure = provider_errors::event(
        &format!("dsh-error-{}", event["seq"]),
        event["time"].as_f64().unwrap_or(0.0) / 1000.0,
        &detail,
        "dsh_native",
    );
    let category = provider_errors::category(&format!(
        "{} {}",
        string(reason, "kind"),
        string(&reason["error"], "code")
    ));
    if category != "provider" {
        failure["error_kind"] = json!(category);
    }
    failure
}
fn latest_failure(records: &Value) -> Value {
    for record in records.as_array().into_iter().flatten().rev() {
        let event = &record["event"];
        match string(event, "type") {
            "turn/end" => return turn_failure(event),
            "turn/start" | "user/message" => return Value::Null,
            _ => {}
        }
    }
    Value::Null
}

fn goal(value: &Value) -> Value {
    if !value.is_object() || string(value, "id").is_empty() {
        return Value::Null;
    }
    json!({"id":value["id"],"objective":value["objective"],"status":value["phase"],"revision":value["revision"],
        "rounds_used":value["roundsStarted"],"round_budget":value["maxGoalRounds"],"activation":value["activation"],
        "reason":value["blockedReason"]["message"],"source":"dsh_goal_v1"})
}

fn child_summaries(record: &Value, value: &mut Value, listed: &Value, generation: &Value) {
    if !generation.is_string() || listed["generation"] != *generation { return; }
    let Some(children) = value["subagents"].as_object_mut() else { return; };
    let mut active = 0;
    let mut completed = 0;
    let mut unknown = 0;
    for (id, child) in children.iter_mut() {
        let candidates: Vec<_> = listed["items"].as_array().into_iter().flatten()
            .filter(|row| row["sessionId"] == id.as_str() && row["parentSessionId"] == record["conversation_id"]
                && row["origin"] == "subagent").collect();
        let [row] = candidates.as_slice() else { unknown += 1; continue; };
        let (Some(running),Some(available)) = (row["running"].as_bool(),row["agentAvailable"].as_bool()) else { unknown += 1; continue; };
        if running && !available { unknown += 1; continue; }
        child["state"] = json!(if running { "working" } else { "finished" });
        child["updated"] = json!(row["updatedAt"].as_f64().unwrap_or(0.0) / 1000.0);
        child["tracking_evidence"] = json!({"source":"dsh_native_api","kind":"live_state","generation":generation,"native_id":id});
        if running { active += 1; } else { completed += 1; }
    }
    value["subagent_active_count"] = json!(active);
    value["subagent_completed_count"] = json!(completed);
    value["subagent_unknown_count"] = json!(unknown);
    value["subagent_count"] = json!(active);
    value["subagent_counts_complete"] = json!(unknown == 0);
}
fn normalize(record: &Value, row: &Value, inspected: &Value) -> Value {
    let parts = string(record, "name").splitn(3, '/').collect::<Vec<_>>();
    let projections = if inspected["baseline"].is_object() {
        &inspected["baseline"]["values"]
    } else {
        &row["projections"]["values"]
    };
    let alive = inspected["live"]
        .as_bool()
        .unwrap_or(row["agentAvailable"] == true);
    let working = row["running"] == true;
    let selection = if inspected["selection"].is_object() {
        &inspected["selection"]
    } else if row["selection"].is_object() {
        &row["selection"]
    } else if projections["modelSelection"]["next"].is_object() {
        &projections["modelSelection"]["next"]
    } else {
        &projections["modelSelection"]["lastUsed"]
    };
    let last_used = &projections["modelSelection"]["lastUsed"];
    let effort = selection
        .get("reasoningEffort")
        .filter(|v| v.is_string())
        .or_else(|| {
            (last_used["provider"] == selection["provider"]
                && last_used["model"] == selection["model"])
                .then(|| last_used.get("reasoningEffort"))
                .flatten()
        })
        .cloned()
        .unwrap_or(Value::Null);
    let pending = inspected["pendingQuestions"]
        .as_array()
        .or(row["pendingQuestions"].as_array())
        .is_some_and(|v| !v.is_empty());
    let auth_required = alive
        && inspected
            .get("authRequired")
            .unwrap_or(&row["authRequired"])
            == true;
    let phase = if pending || auth_required {
        "input"
    } else if working {
        "working"
    } else {
        "idle"
    };
    let native_goal = if inspected.get("goal").is_some() {
        &inspected["goal"]
    } else if row.get("goal").is_some() {
        &row["goal"]
    } else {
        &projections["goal"]
    };
    let outline = projections["turnOutline"].as_array().and_then(|v| v.last());
    let reply = projections["turnOutline"].as_array().and_then(|rows| {
        rows.iter()
            .rev()
            .find(|v| !string(v, "response").is_empty())
    });
    let mut children = serde_json::Map::new();
    for child in projections["subagentCatalog"]
        .as_array()
        .into_iter()
        .flatten()
    {
        children.insert(string(child,"id").to_owned(),json!({"name":child.get("label").unwrap_or(&child["id"]),"state":"unknown","mode":child["mode"]}));
    }
    let mut value = json!({"name":record["name"],"cmd":"dsh","agent":"dsh","backend":"dsh","project":parts.get(1),"tag":parts.get(2),
        "conversation_id":record["conversation_id"],"run_id":record["run_id"],"launch_id":record["launch_id"],"created":record["created"],
        "tracked":true,"resumable":true,"cwd":record["cwd"],"cwd_source":"native_session","attached":0,"clients":[],
        "state":if alive{"running"}else if record["paused"]==true{"paused"}else{"stopped"},
        "process_state":if alive{"running"}else{"exited"},"conversation_state":"active","runtime_state":if alive{"live"}else{"stopped"},
        "phase":phase,"activity":if pending || auth_required{"attention"}else if working{"busy"}else if alive{"idle"}else{"unknown"},
        "activity_summary":if auth_required{"Sign in required"}else if pending{"Needs attention"}else if working{"Working"}else if alive{"Ready"}else{"Stopped"},
        "model":selection["model"],"effort":effort,"model_provider":selection["provider"],
        "goal":goal(native_goal),"goal_source":"dsh_goal_v1","last_event_at":row["updatedAt"].as_f64().unwrap_or(0.0)/1000.0,
        "subagent_source":"dsh_native","subagent_counts_complete":false,"subagent_total_count":children.len(),"subagents":children,
        "prompt":outline.map(|v|v["prompt"].clone()),"activity_detail":outline.map(|v|v["response"].clone()),
        "reply_id":reply.map(|v|format!("dsh-turn-{}",v["seq"].as_u64().unwrap_or(0))),"reply_at":if reply.is_some(){row["updatedAt"].as_f64().unwrap_or(0.0)/1000.0}else{0.0},
        "native_ui_available":true,"settings_change_supported":alive,"send_available":alive && !auth_required && record["permissions_pending"] != true});
    if !string(record, "session_id").is_empty() {
        value["session_id"] = record["session_id"].clone();
    }
    if let Some(parent) = parent_link::listed(record) { value["parent"] = parent; }
    if pending {
        // Native question IDs distinguish one request from the next for read
        // marks and notifications; their generation-bound hashes do not.
        let ids: Vec<&str> = inspected["pendingQuestions"]
            .as_array()
            .or(row["pendingQuestions"].as_array())
            .into_iter()
            .flatten()
            .filter_map(|q| q["id"].as_str())
            .collect();
        value["attention_id"] = json!(format!("dsh_question:{}", ids.join("\n")));
    }
    if record["permissions_pending"] == true {
        value["phase"] = json!("error");
        value["activity"] = json!("attention");
        value["activity_summary"] = json!("Resume to finish permission setup");
        value["settings_change_supported"] = json!(false);
    }
    value["account_id"] = json!("native-dsh");
    value["account_home"] = record["agent_home"].clone();
    // Always present, null for a non-fork: as fork::summary, so a client tells
    // a session that is not a fork from an older hgs without these fields.
    for key in ["fork_parent_id", "fork_source_name"] {
        value[key] = if record[key].is_string() { record[key].clone() } else { Value::Null };
    }
    // Present only while the official Schedule bundle is loaded.
    if row["schedules"].is_object() {
        value["schedules"] = json!({"count":row["schedules"]["count"],"recurring":row["schedules"]["recurring"],
            "next_at":row["schedules"]["nextAt"]});
    }
    value["auth_required"] = json!(auth_required);
    value["account_status"] = inspected
        .get("accountStatus")
        .unwrap_or(&row["accountStatus"])
        .clone();
    if alive && !working && !pending && !auth_required && record["permissions_pending"] != true {
        let failure = inspected
            .get("provider_error")
            .cloned()
            .unwrap_or_else(|| latest_failure(&inspected["page"]["records"]));
        if failure.is_object() {
            provider_errors::apply(&mut value, &failure);
        }
    }
    if let Some(todos) = projections["todos"].as_array() {
        value["task_lists"] = json!({"main":{"source":"dsh_native","run_id":record["run_id"],"items":todos.iter().enumerate().map(|(index,t)|json!({"id":index.to_string(),"title":t["content"],"status":t["status"]})).collect::<Vec<_>>()}});
    }
    let pending_recovery = inspected.get("nativeRecovery").unwrap_or(&row["nativeRecovery"]);
    if alive && !pending && !auth_required && pending_recovery.is_object() && record["permissions_pending"] != true {
        let mut error = provider_errors::event(string(pending_recovery,"id"),
            pending_recovery["at"].as_f64().unwrap_or(0.0),string(pending_recovery,"detail"),"dsh_request_error");
        error["retry_not_before"] = pending_recovery["retryNotBefore"].clone();
        provider_errors::apply(&mut value,&error);
        value["native_recovery"] = pending_recovery.clone();
    }
    recovery::enrich(record,&mut value);
    // An inspection reads the host's processes. A listing row carries the
    // bridge's bounded `listJobs` summary instead (zerus-yj7ef). Only a
    // complete summary is a count; an incomplete one, or a row without one
    // from an older bridge, leaves the count unknown, never idle.
    let listed_jobs = &row["listJobs"];
    let listed = listed_jobs["complete"] == true
        && listed_jobs["jobs"]
            .as_array()
            .map(Vec::len)
            .is_some_and(|n| listed_jobs["count"] == json!(n));
    let listed_source =
        json!({"jobs": if listed { listed_jobs["jobs"].clone() } else { Value::Null }});
    let process_source = if inspected["jobs"].is_array() || inspected["shellCalls"].is_array() {
        inspected
    } else if listed {
        &listed_source
    } else {
        row
    };
    value["process_work"] = processes::dsh_work(record,process_source,alive && value["activity"] == "idle" && value["phase"] == "idle");
    telemetry::pending_input_summary(&mut value, pending);
    value
}

fn native_events(records: &Value) -> Vec<Value> {
    let mut events: Vec<Value> = Vec::new();
    let mut turn_key = String::new();
    let mut last_answer: Option<usize> = None;
    for record in records.as_array().into_iter().flatten() {
        let e = &record["event"];
        let data = &e["data"];
        let kind = string(e, "type");
        if kind == "turn/start" {
            turn_key = format!("dsh-turn-{}", e["seq"].as_u64().unwrap_or(0));
            last_answer = None;
            continue;
        }
        if kind == "turn/end" && !turn_key.is_empty() {
            if let Some(index) = last_answer {
                events[index]["reply_id"] = json!(turn_key);
            }
        }
        let (typ, detail, tool) = match kind {
            "user/message"
                if ["user", "user-question-reply"].contains(&string(&data["source"], "kind")) =>
            {
                ("UserPromptSubmit", message_text(data), String::new())
            }
            "assistant/message" => (
                "AgentMessage",
                message_text(&data["message"]),
                String::new(),
            ),
            "tool/call" => (
                "PreToolUse",
                journal::clipped(&data["arguments"], 1800),
                string(data, "name").to_owned(),
            ),
            "tool/result" => (
                "PostToolUse",
                message_text(&data["message"]),
                string(&data["message"], "name").to_owned(),
            ),
            "turn/end" => {
                let failure = turn_failure(e);
                if failure.is_object() {
                    (
                        "StopFailure",
                        string(&failure, "detail").to_owned(),
                        String::new(),
                    )
                } else {
                    ("Stop", String::new(), String::new())
                }
            }
            _ => continue,
        };
        if detail.is_empty() && typ != "Stop" && typ != "PreToolUse" {
            continue;
        }
        if typ == "AgentMessage" {
            last_answer = Some(events.len());
        }
        let mut event = json!({"type":typ,"agent_id":"","seq":e["seq"].as_i64().unwrap_or(0)+1,"at":e["time"].as_f64().unwrap_or(0.0)/1000.0,
            "detail":detail,"tool":tool,"source":"dsh_native","message_id":data["message"]["id"]});
        if kind == "user/message" && data["source"]["kind"] == "user"
            && session_id::canonical(string(&data["source"], "rpcId"))
            && outbox_message_id(string(data, "id"))
        {
            event["dsh_request_id"] = data["source"]["rpcId"].clone();
            event["dsh_message_id"] = data["id"].clone();
        }
        events.push(event);
    }
    events
}
fn message_text(value: &Value) -> String {
    let content = value.get("content").unwrap_or(value);
    if let Some(s) = content.as_str() {
        return journal::clipped(&json!(s), 32000);
    }
    journal::clipped(
        &json!(content
            .as_array()
            .into_iter()
            .flatten()
            .filter(|p| p["type"] == "text")
            .map(|p| string(p, "text"))
            .collect::<Vec<_>>()
            .join("\n")),
        32000,
    )
}

pub(super) fn process_rpc(record: &Value, method: &str, params: Value) -> Result<Value> { rpc(record,method,params) }

/// A resident adapter advertises each native operation it implements. Older
/// adapters stay running and keep the operation in Native UI.
fn supports(ping: &Value, operation: &str) -> bool {
    ping["nativeOperations"].as_array().is_some_and(|values| values.iter().any(|value| value == operation))
}
const OLDER_ADAPTER: &str = "The running DeepSeek host uses an older adapter; use Native UI until its next ordinary start";

/// Valid DeepSeek bindings, read without contacting any host.
pub(super) fn binding_records() -> Vec<Value> { PROVIDER.records() }

fn fork_reason(record: &Value, ping: &Value, inspected: &Value) -> &'static str {
    if ping["generation"] != inspected["generation"] {
        "DeepSeek host changed; refresh before forking"
    } else if !supports(ping, "fork") || inspected["forkSupported"] != true {
        "The running DeepSeek host uses an older adapter; fork this session in Native UI"
    } else if record["permissions_pending"] == true {
        "Resume this DeepSeek session to finish permission setup before forking"
    } else if inspected["forkReady"] != true {
        "Wait for a completed reply before forking"
    } else {
        ""
    }
}

fn fork_pending_path(record: &Value, tag: Option<&str>) -> PathBuf {
    root().join("dsh/forks").join(format!("{:x}.json", Sha256::digest(format!("{}\n{}", string(record,"session_id"), json!(tag)).as_bytes())))
}

/// Old releases did not retain the requested tag or a stable source key.
/// An exact old record can be migrated by its original retry, below. If that
/// path no longer matches (rename or a newly occupied suffix), refuse rather
/// than mint a different request. This is a bounded pending-intent read only.
fn legacy_fork_unconfirmed(record: &Value) -> Result<bool> {
    let entries = match fs::read_dir(root().join("dsh/forks")) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.to_string()),
    };
    let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
    let mut bytes_read = 0;
    for (count, entry) in entries.enumerate() {
        if count == 5000 || std::time::Instant::now() >= until { return Err("Original fork intents cannot be checked; nothing was changed".into()); }
        let path = entry.map_err(|e| e.to_string())?.path();
        if path.extension().is_none_or(|s| s != "json") { continue; }
        let bytes = labels::read_file(&path, 16 << 10).map_err(|e| e.to_string())?.ok_or("A fork intent changed while it was read")?;
        bytes_read += bytes.len();
        if bytes_read > 4 << 20 { return Err("Original fork intents exceed the review bound; nothing was changed".into()); }
        let intent: Value = serde_json::from_slice(&bytes).map_err(|_| "An original fork intent is unreadable; check Native UI")?;
        if !intent.is_object() || !session_id::canonical(string(&intent,"request_id"))
            || string(&intent,"source_conversation_id").is_empty() || string(&intent,"generation").is_empty()
            || string(&intent,"source").is_empty() || string(&intent,"target").is_empty()
        { return Err("An original fork intent is unreadable; check Native UI".into()); }
        if intent["version"] == 2 {
            let tag = if intent["intent_tag"].is_null() { None } else { Some(intent["intent_tag"].as_str().ok_or("An original fork tag is unreadable")?) };
            if !session_id::canonical(string(&intent,"source_session_id"))
                || fork_pending_path(&json!({"session_id":intent["source_session_id"]}),tag) != path
                || !session_id::canonical(string(&intent,"request_id"))
                || string(&intent,"source_conversation_id").is_empty() || string(&intent,"generation").is_empty()
            { return Err("An original fork intent is unreadable; check Native UI".into()); }
        } else if string(&intent,"source_conversation_id") == string(record,"conversation_id") {
            return Ok(true);
        }
    }
    if std::time::Instant::now() >= until { return Err("Original fork intents cannot be checked in time".into()); }
    Ok(false)
}

/// Native fork through the resident adapter's official Session Controller.
/// The new binding keeps the source's native profile and folder and records
/// the exact identity the engine returned; the source binding never changes.
/// The engine keeps the new live agent until its host next restarts.
pub(super) fn fork(
    name: &str,
    tag: Option<&str>,
    expected_run: Option<&str>,
    expected_conversation: Option<&str>,
    dry: bool,
    scope: Option<&session_action::Scope>,
) -> Result<String> {
    let (_session, mut record) = dispatch_lock::acquire(name)?;
    if let Some(scope) = scope { scope.check(&record)?; }
    if expected_run.is_some_and(|id| id != string(&record, "run_id"))
        || expected_conversation.is_some_and(|id| id != string(&record, "conversation_id"))
    {
        return Err(super::fork::SOURCE_CHANGED.into());
    }
    if dry && retirement::pending(&record) { return Err(retirement::RESTORE_PENDING.into()); }
    retirement::ready(&mut record)?;
    let expected = record.clone();
    let _guard = lock(Some(&root().join("dsh/bindings.lock")))?;
    if binding(name)? != expected { return Err("DeepSeek binding changed before fork".into()); }
    // An archived session's name is free for a new one, as for other agents.
    let mut occupied: std::collections::BTreeSet<String> = binding_records().iter()
        .chain(records()?.iter())
        .map(|record| string(record, "name").to_owned()).collect();
    occupied.insert(name.to_owned());
    let requested = fork::choose_name(name, tag, &Default::default())?;
    let mut target = fork::choose_name(name, tag, &occupied)?;
    if dry {
        println!("Fork official dsh session {name} as {target}");
        return Ok(target);
    }
    drop(_guard);
    let ping = rpc(&record, "ping", json!({}))?;
    if !supports(&ping, "fork") { return Err(OLDER_ADAPTER.into()); }
    let inspected = rpc(&record, "inspect", json!({"sessionId":record["conversation_id"],"includeProcesses":false}))?;
    let reason = fork_reason(&record, &ping, &inspected);
    if !reason.is_empty() { return Err(reason.into()); }
    // Allocation and the native fork still share the global reservation. No
    // target binding exists until the host returns its new conversation ID.
    let _guard = lock(Some(&root().join("dsh/bindings.lock")))?;
    if binding(name)? != expected {
        return Err("DeepSeek binding changed during fork inspection".into());
    }
    occupied = binding_records().iter().chain(records()?.iter())
        .map(|record| string(record, "name").to_owned()).collect();
    occupied.insert(name.to_owned());
    target = fork::choose_name(name, tag, &occupied)?;
    if string(&record, "session_id").is_empty() { save(&mut record)?; }
    if !session_id::canonical(string(&record,"session_id")) { return Err("The source session identity is unavailable; nothing was forked".into()); }
    // A fork whose reply was lost is retried under the same request ID, which
    // the same host answers with the fork it already made.
    let pending = fork_pending_path(&record, tag);
    let legacy = root().join("dsh/forks").join(format!("{:x}.json", Sha256::digest(format!("{name}\n{target}").as_bytes())));
    let previous = labels::read_file(&pending, 16 << 10).map_err(|e| format!("Cannot read the original fork intent: {e}"))?;
    let old = if previous.is_none() { labels::read_file(&legacy, 16 << 10).map_err(|e| e.to_string())? } else { None };
    if previous.is_none() && old.is_none() && legacy_fork_unconfirmed(&record)? {
        return Err("An earlier legacy fork of this conversation is unconfirmed; check Native UI before forking again".into());
    }
    let mut request_id = uuid::Uuid::new_v4().to_string();
    if let Some(bytes) = previous.as_ref().or(old.as_ref()) {
        let intent: Value = serde_json::from_slice(bytes).map_err(|_| "The original fork intent is unreadable; check Native UI")?;
        let is_legacy = previous.is_none();
        let valid_id = uuid::Uuid::parse_str(string(&intent, "request_id"))
            .is_ok_and(|id| !id.is_nil() && id.to_string() == string(&intent, "request_id"));
        if !valid_id || intent["source_conversation_id"] != record["conversation_id"]
            || intent["generation"] != ping["generation"]
            || (!is_legacy && (intent["version"] != 2 || intent["source_session_id"] != record["session_id"]
                || intent["intent_tag"] != json!(tag) || intent["cwd"] != record["cwd"] || intent["agent_home"] != record["agent_home"]))
        {
            return Err(format!("An earlier fork of {name} was not confirmed before its source or DeepSeek host changed; check Native UI before forking again"));
        }
        let original_target = string(&intent, "target");
        // The allocated target is part of the original intent. A later occupied
        // name never selects a suffix and remints the unknown native request.
        if fork::choose_name(name, original_target.rsplit('/').next(), &Default::default())? != original_target
            || occupied.contains(original_target)
        {
            return Err("The original fork destination is no longer available; check Native UI".into());
        }
        target = original_target.to_owned();
        request_id = string(&intent, "request_id").to_owned();
    }
    if !PROVIDER.vacant(&target)? || storage::label_taken(&target) {
        return Err("The original fork destination is not vacant; check Native UI".into());
    }
    if previous.is_none() {
        private_dir(pending.parent().unwrap())?;
        atomic(&pending, &json!({"version":2,"request_id":request_id,"source":name,"source_session_id":record["session_id"],
            "source_conversation_id":record["conversation_id"],"intent_tag":tag,"requested":requested,"target":target,"generation":ping["generation"],
            "cwd":record["cwd"],"agent_home":record["agent_home"],"at":now()}).to_string())?;
        if let Some(bytes) = old {
            if labels::read_file(&legacy, 16 << 10).map_err(|e| e.to_string())?.as_ref() != Some(&bytes) {
                return Err("The original fork intent changed; check Native UI".into());
            }
            archive::remove_synced(&legacy)?;
        }
    }
    if let Some(scope) = scope { scope.changing(); }
    let answer = match rpc(&record, "fork", json!({"sessionId":record["conversation_id"],"cwd":record["cwd"],
        "generation":ping["generation"],"requestId":request_id,"title":target.rsplit('/').next()})) {
        Ok(answer) => answer,
        Err(error) if error.contains("delivery uncertain") => {
            return Err(format!("{error}. Fork {name} as {target} again to adopt the native result"));
        }
        Err(error) => return Err(error),
    };
    let child = string(&answer, "sessionId");
    if answer["requestId"] != request_id.as_str() || answer["sourceSessionId"] != record["conversation_id"]
        || answer["generation"] != ping["generation"] || answer["cwd"] != record["cwd"]
        || !child.starts_with("session-") || child == string(&record, "conversation_id")
    {
        return Err("DeepSeek fork acknowledgement did not match; check Native UI".into());
    }
    let run = uuid::Uuid::new_v4().to_string();
    save(&mut json!({"backend":"dsh","name":target,"agent":"dsh","agent_home":record["agent_home"],"cwd":record["cwd"],
        "conversation_id":child,"run_id":run,"created":now(),"launch_id":null,"paused":false,
        "fork_parent_id":record["conversation_id"],"fork_source_name":name}))?;
    let _ = fs::remove_file(&pending);
    // A fork starts in its source session's project (zerus-zjsj), written
    // after the bindings lock is released (zerus-wx3k).
    drop(_guard);
    if let Ok(config) = crate::config::Config::load() {
        crate::swarm::inherit_fork_project(&config, &target, name, None, record["session_id"].as_str(), &run, &json!(child));
    }
    match scope {
        Some(scope) => scope.result(&target, &run, child, None),
        None => println!("hgs: forked {name} as {target}"),
    }
    Ok(target)
}

/// Public messages matching `query` in exact bound sessions, by binding name:
/// `Some((events, truncated))`, or `None` when that history is unavailable.
/// Searching never starts, resumes or reloads a host.
pub(super) fn history_search(records: &[&Value], query: &str, per_session: usize) -> BTreeMap<String, Option<(Vec<Value>, bool)>> {
    let mut homes: BTreeMap<&str, Vec<&Value>> = BTreeMap::new();
    for record in records {
        homes.entry(string(record, "agent_home")).or_default().push(record);
    }
    // Hosts are independent processes: ask them concurrently, each bounded.
    let answers: Vec<Option<Value>> = std::thread::scope(|scope| {
        let queries: Vec<_> = homes.values().map(|group| scope.spawn(move || {
            let ids: Vec<&str> = group.iter().map(|record| string(record, "conversation_id")).collect();
            search_rpc(group[0], json!({"query":query,"sessionIds":ids,"perSession":per_session})).ok()
        })).collect();
        queries.into_iter().map(|query| query.join().ok().flatten()).collect()
    });
    let mut found = BTreeMap::new();
    for (group, answer) in homes.values().zip(answers) {
        for record in group {
            // The host's time budget skips later sessions: limited, not unavailable.
            let session = answer.as_ref().and_then(|answer| answer["sessions"].as_array()?.iter()
                .find(|session| session["sessionId"] == record["conversation_id"] && ["ok", "skipped"].contains(&string(session, "status"))));
            found.insert(storage::owner_key(record), session.map(|session| {
                let rows: Vec<Value> = session["events"].as_array().into_iter().flatten().map(|event| json!({"event":event})).collect();
                (native_events(&json!(rows)), session["truncated"] == true || session["status"] == "skipped")
            }));
        }
    }
    found
}

fn schedule_item(entry: &Value) -> Value {
    let mut record = entry.clone();
    if let Some(fields) = record.as_object_mut() {
        for key in ["sessionId", "status", "lastDelivery"] { fields.remove(key); }
    }
    let next = chrono::DateTime::parse_from_rfc3339(string(entry, "scheduledAt")).map(|at| at.timestamp_millis() as f64 / 1000.0).ok();
    let recurring = ["every", "daily", "weekly", "cron", "rrule"].contains(&string(entry, "kind"));
    let delivery = entry.get("lastDelivery").cloned().unwrap_or(Value::Null);
    json!({"id":entry["id"],"title":entry["title"],"prompt":entry["prompt"],"kind":entry["kind"],"status":entry["status"],
        "recurring":recurring,"scheduled_at":next,"last_delivery":delivery,"record":record})
}

/// Official DeepSeek Schedule tasks of one exact session: list them, or with
/// `--json` delete, edit (native compare-and-set) or read delivery history.
fn schedules(record: &Value, args: &[String]) -> Result<Value> {
    let request = if args.iter().any(|arg| arg == "--json") {
        if record["permissions_pending"] == true {
            return Err("Resume this DeepSeek session to finish permission setup before managing its schedules".into());
        }
        let request = checked_request(record)?;
        if !["delete", "update", "history"].contains(&string(&request, "action")) {
            return Err("Choose delete, update or history".into());
        }
        Some(request)
    } else {
        None
    };
    let ping = rpc(record, "ping", json!({}))?;
    if !supports(&ping, "schedules") { return Err(OLDER_ADAPTER.into()); }
    let identity = json!({"name":record["name"],"run_id":record["run_id"],"conversation_id":record["conversation_id"]});
    let unavailable = "Native Schedule is not enabled for this DeepSeek profile; enable Automation tasks in Native UI Plugins";
    let Some(request) = request else {
        let listed = rpc(record, "schedules", json!({"sessionId":record["conversation_id"],"action":"list"}))?;
        if listed["available"] != true { return Err(unavailable.into()); }
        let mut output = identity;
        output["generation"] = listed["generation"].clone();
        output["items"] = json!(listed["items"].as_array().into_iter().flatten().map(schedule_item).collect::<Vec<_>>());
        return Ok(output);
    };
    let action = string(&request, "action");
    if request["expected_generation"] != ping["generation"] { return Err("DeepSeek host changed; refresh schedules".into()); }
    let mut params = json!({"sessionId":record["conversation_id"],"action":action,"generation":ping["generation"],"id":request["id"]});
    for (from, to) in [("expected", "expected"), ("title", "title"), ("prompt", "prompt"), ("change", "change"), ("limit", "limit"), ("before", "before")] {
        if !request[from].is_null() { params[to] = request[from].clone(); }
    }
    let answer = rpc(record, "schedules", params)?;
    if answer["available"] != true { return Err(unavailable.into()); }
    if answer["generation"] != ping["generation"] { return Err("DeepSeek host changed during the schedule change".into()); }
    let mut output = identity;
    output["request_id"] = request["request_id"].clone();
    output["action"] = json!(action);
    output["result"] = answer["result"].clone();
    Ok(output)
}

pub(super) fn processes(name: &str, output: Option<&str>, stop: Option<&str>, run: Option<&str>, conversation: Option<&str>, generation: Option<&str>) -> Result<i32> {
    let record=binding(name)?;
    if (output.is_some() || stop.is_some()) && (run!=Some(string(&record,"run_id")) || conversation!=Some(string(&record,"conversation_id"))) {
        return Err(super::processes::SESSION_CHANGED.into());
    }
    let inspected=rpc(&record,"inspect",json!({"sessionId":record["conversation_id"]}))?;
    println!("{}",processes::dsh_dispatch(&record,&inspected,output,stop,generation)?);Ok(0)
}

pub(crate) fn inspect(name: &str, agent_id: Option<&str>) -> Result<Value> {
    // Internal recovery/input checks never need a process inventory.
    inspect_with_processes(name, agent_id, false, false)
}
/// `hgs inspect NAME` with its process inventory, for `hgs watch`.
pub(crate) fn inspect_processes(name: &str) -> Result<Value> {
    inspect_with_processes(name, None, true, false)
}
/// `hgs inspect NAME` options: the subagent, whether to list processes and whether to name the current read.
/// Archived reads select the saved archive before provider dispatch.
fn inspect_options(args: &[String]) -> Result<(Option<&str>, bool, bool)> {
    if args.iter().any(|arg| arg == "--archive") {
        return Err("DeepSeek archives are unavailable".into());
    }
    let agent = args.windows(2).find(|pair| pair[0] == "--agent").map(|pair| pair[1].as_str());
    Ok((agent, !args.iter().any(|arg| arg == "--skip-processes"), args.iter().any(|arg| arg == "--current-read")))
}
/// The host reads of one `current_read` capture share this budget (zerus-a4mub.32), as search-history bounds
/// one host: a stalled host adds at most about this much to an inspection, which then names nothing.
const CAPTURE_BUDGET: std::time::Duration = std::time::Duration::from_secs(7);
#[cfg(unix)]
const CAPTURE_EXPIRED: &str = "The DeepSeek host did not answer the current read in time";
/// One capture read from the host socket at `path`, ending by `deadline`.
#[cfg(unix)]
fn rpc_by(path: &Path, method: &str, params: Value, deadline: std::time::Instant) -> Result<Value> {
    let left = deadline.saturating_duration_since(std::time::Instant::now());
    if left.is_zero() {
        return Err(CAPTURE_EXPIRED.into());
    }
    rpc_at(path, method, params, left)
}
#[cfg(windows)]
fn rpc_by(dir: &Path, method: &str, params: Value, deadline: Instant) -> Result<Value> {
    windows_host::exchange(dir, method, params, deadline, 32 << 20)
}
#[cfg(not(any(unix, windows)))]
fn rpc_by(_: &Path, _: &str, _: Value, _: std::time::Instant) -> Result<Value> {
    Err(UNSUPPORTED.into())
}
fn inspect_with_processes(name: &str, agent_id: Option<&str>, include_processes: bool, current_read: bool) -> Result<Value> {
    let record = binding(name)?;
    let socket = host_dir(&record);
    #[cfg(unix)]
    let socket = socket.join("host.sock");
    let deadline = std::time::Instant::now() + CAPTURE_BUDGET;
    inspect_record(name, &record, agent_id, include_processes, current_read,
        &mut |method, params| rpc_by(&socket, method, params, deadline),
        &mut |method, params| rpc(&record, method, params))
}
/// `hgs read`'s own view of a DeepSeek session (`snapshot`) and the host list
/// it came from, for `current_read` (zerus-a4mub.24). The inspection captures
/// it before it reads the page it shows. The reply is the turn outline's
/// settled response, committed at `turn/end` after the turn's final message,
/// so that message is in the page or an earlier one. Its requests are signed
/// through `attention_id` before the page lists its own, so every signed
/// request still pending is listed. `capture` reads the host within the
/// capture's own deadline (zerus-a4mub.32). None when any of its reads fails,
/// including an idle row's failure read: a view missing that failure would
/// sign what `hgs read` may not accept.
fn read_capture(record: &Value, capture: &mut dyn FnMut(&str, Value) -> Result<Value>) -> Option<(Value, Value)> {
    let failed = std::cell::Cell::new(false);
    let mut checked = |method: &str, params: Value| {
        let answer = capture(method, params);
        if answer.is_err() {
            failed.set(true);
        }
        answer
    };
    let list = checked("list", json!({})).ok()?;
    let view = snapshot_with(record, &list, &mut checked);
    (!failed.get()).then_some((view, list))
}
/// The values `hgs read` would accept now from a `read_capture`, only for
/// the host generation that served the inspection's page. As `hgs read`, the
/// signature carries no separate question set; a host row without its
/// pending requests leaves them unknown, never acknowledgeable.
fn current_read_of(name: &str, record: &Value, (view, list): (Value, Value), inspected: &Value) -> Option<Value> {
    let generation = list["generation"].as_str()?;
    if inspected["generation"].as_str() != Some(generation) {
        return None;
    }
    let row = list["items"].as_array().into_iter().flatten().find(|row| row["sessionId"] == record["conversation_id"]);
    let known = row.is_some_and(|row| row["pendingQuestions"].is_array());
    read_marks::native_current_read(name, view, known.then_some(&[][..]))
}
/// One inspection: `capture` serves the bounded `current_read` capture, `rpc` the inspection's own reads.
fn inspect_record(name: &str, record: &Value, agent_id: Option<&str>, include_processes: bool, current_read: bool,
    capture: &mut dyn FnMut(&str, Value) -> Result<Value>, rpc: &mut dyn FnMut(&str, Value) -> Result<Value>) -> Result<Value> {
    let record = record.clone();
    // Only a main inspection names what a read mark may acknowledge.
    let read = if current_read && agent_id.is_none() { read_capture(&record, capture) } else { None };
    let inspected = rpc(
        "inspect",
        json!({"sessionId":record["conversation_id"],"agentId":agent_id,"includeProcesses":include_processes}),
    )?;
    let listed = rpc("list", json!({}))?;
    let row = listed["items"]
        .as_array()
        .and_then(|rows| {
            rows.iter()
                .find(|v| v["sessionId"] == record["conversation_id"])
        })
        .unwrap_or(&Value::Null);
    let child_row = agent_id.and_then(|id| listed["items"].as_array().and_then(|items| {
        let rows: Vec<_> = items.iter().filter(|child| child["sessionId"] == id
            && child["parentSessionId"] == record["conversation_id"] && child["origin"] == "subagent").collect();
        if let [row] = rows.as_slice() { Some(*row) } else { None }
    })).filter(|_| listed["generation"] == inspected["generation"]);
    let mut result = normalize(&record, child_row.unwrap_or(row), &inspected);
    if agent_id.is_none() { waits::decorate(std::slice::from_mut(&mut result)); }
    child_summaries(&record, &mut result, &listed, &inspected["generation"]);
    let mut events = native_events(&inspected["page"]["records"]);
    let process_snapshot=if include_processes { processes::dsh_snapshot(&record,&inspected) } else { Value::Null };
    for event in &mut events {
        if agent_id.is_none() && event["dsh_request_id"].is_string() {
            event["conversation_id"] = record["conversation_id"].clone();
            event["run_id"] = record["run_id"].clone();
        }
        let source=inspected["page"]["records"].as_array().into_iter().flatten().map(|v|&v["event"]).find(|e|e["seq"]==event["seq"]);
        if let Some(source)=source {
            let call=source["data"].get("callId").or_else(||source["data"]["message"].get("toolCallId"));
            if let Some(job)=process_snapshot["items"].as_array().into_iter().flatten().find(|j|j["owner"]=="main" && Some(&j["call_id"])==call) {event["process_id"]=job["id"].clone();}
        }
    }
    result["turn_started"] = json!(inspected["page"]["records"].as_array().into_iter().flatten().rev()
        .find(|v|v["event"]["type"]=="turn/start").and_then(|v|v["event"]["time"].as_f64()).unwrap_or(0.0)/1000.0);
    for event in &events {
        if event["type"] == "UserPromptSubmit" {
            result["recovery_user_at"] = event["at"].clone();
            result["recovery_user_text"] = event["detail"].clone();
        }
    }
    for event in inspected["page"]["records"].as_array().into_iter().flatten().map(|v|&v["event"]) {
        if event["type"] == "turn/end" && event["data"]["reason"]["kind"] == "completed" {
            result["recovery_success_at"] = json!(event["time"].as_f64().unwrap_or(0.0) / 1000.0);
        }
        if event["type"] == "turn/end" && ["aborted","interrupted","blocked"].contains(&string(&event["data"]["reason"],"kind")) {
            result["recovery_cancel_at"] = json!(event["time"].as_f64().unwrap_or(0.0) / 1000.0);
        }
    }
    result["cursor"] = json!(0);
    // Include Zerus's own notices in the main conversation's native Activity.
    let events = if agent_id.is_none() {
        journal::merge_zerus_notices(&record, events)
    } else {
        events
    };
    result["events"] = json!(events);
    attachments::decorate(&record, agent_id.unwrap_or(""), &mut result);
    result["voice_messages"] = conversation_history::inspected_voice_messages(&record, &result, agent_id);
    result["replace_events"] = json!(true);
    result["history_truncated"] = inspected["page"]["hasMore"].clone();
    result["host_generation"] = inspected["generation"].clone();
    let ping=rpc("ping",json!({})).unwrap_or(Value::Null);
    if agent_id.is_none() && ping["outboxSend"] == true && ping["generation"] == inspected["generation"]
        && !string(&ping, "generation").is_empty()
    {
        result["guarded_idle_send"] = json!(true);
        result["dsh_outbox_supported"] = json!(true);
        result["dsh_outbox_ready"] = json!(inspected["outboxReady"] == true);
        if ping["outboxQueueSend"] == true {
            result["dsh_busy_outbox_supported"] = json!(true);
            result["dsh_busy_outbox_ready"] = json!(inspected["outboxQueueReady"] == true);
        }
    }
    result["terminal_supported"]=json!(false);
    result["terminal_reason"]=json!(backend::DEEPSEEK_TERMINAL.text());
    let restoring = retirement::pending(&record);
    result["allowed_actions"]=if !restoring && agent_id.is_none() && ping["sessionActions"]==true && ping["generation"]==inspected["generation"] {
        inspected["lifecycleActions"].clone()
    } else {json!([])};
    result["action_reasons"]=json!({"archive":"Archive requires a confirmed stopped DeepSeek session","fork":"Native DeepSeek has no fork lifecycle API",
        "terminate":"Requires a supported resident adapter and its owned handle",
        "pause":"Requires a supported resident adapter and its owned handle","resume":"Requires a supported resident adapter and a stopped session",
        "rename":"Requires the supported resident scoped adapter","forget":"Requires a supported resident adapter and its owned handle"});
    if let Some(actions) = result["allowed_actions"].as_array_mut() {
        if inspected["live"] == false && actions.iter().any(|action| action == "resume") {
            actions.extend([json!("archive"), json!("terminate")]);
        } else if inspected["live"] == true && actions.iter().any(|action| action == "forget") {
            actions.push(json!("terminate"));
        }
    }
    let fork_reason = if agent_id.is_some() { "Fork the parent DeepSeek session" } else { fork_reason(&record, &ping, &inspected) };
    result["fork_supported"] = json!(!restoring && fork_reason.is_empty());
    result["fork_reason"] = json!(if restoring { retirement::RESTORE_PENDING } else { fork_reason });
    if !restoring && fork_reason.is_empty() {
        if let Some(actions) = result["allowed_actions"].as_array_mut() { actions.push(json!("fork")); }
        result["action_reasons"].as_object_mut().unwrap().remove("fork");
    } else {
        result["action_reasons"]["fork"] = json!(fork_reason);
    }
    result["pending_questions"] = json!(question_cards(&record, &inspected));
    result["native_questions"] = inspected["pendingQuestions"].clone();
    result["native_projections"] = inspected["baseline"]["values"].clone();
    result["session_usage"] = usage::dsh(&inspected["baseline"]["values"]);
    if agent_id.is_none() {
        observe_usage(&record, row, &inspected["baseline"]["values"]);
    }
    if include_processes { result["processes"] = process_snapshot; }
    result["compact_context_supported"] = json!(agent_id.is_none() && inspected["compactSupported"] == true && result["phase"] == "idle");
    result["compact_context_request"] = inspected["compactRequest"].clone();
    if result["compact_context_request"].is_object() {
        result["compact_context_request"]["run_id"] = record["run_id"].clone();
        result["compact_context_request"]["conversation_id"] = record["conversation_id"].clone();
        if result["compact_context_request"]["status"] == "compacting" {
            result["phase"] = json!("compacting"); result["activity"] = json!("busy");
            result["compaction_started"] = result["compact_context_request"]["at"].clone();
            result["compact_context_supported"] = json!(false);
        }
    }
    result["interrupt_supported"] = json!(inspected["interruptSupported"] == true &&
        ["working","tool","compacting"].contains(&string(&result,"phase")) && result["process_state"] == "running" && result["turn_started"].as_f64().unwrap_or(0.0)>0.0);
    if let Some(id) = agent_id {
        // The child's native status must never inherit the parent's running flag.
        let children: Vec<_> = listed["items"].as_array().into_iter().flatten()
            .filter(|child| child["sessionId"] == id && child["parentSessionId"] == record["conversation_id"]
                && child["origin"] == "subagent").collect();
        if let [child] = children.as_slice() {
            if listed["generation"] == inspected["generation"] && child["running"].is_boolean()
                && child["agentAvailable"].is_boolean() && (child["running"] != true || child["agentAvailable"] == true) {
                let running = child["running"] == true;
                if !["input","approval","error"].contains(&string(&result,"phase")) {
                    result["phase"] = json!(if running { "working" } else { "idle" });
                    result["activity"] = json!(if running { "busy" } else { "idle" });
                    result["activity_summary"] = json!(if running { "Working" } else { "Ready" });
                }
                result["tracking_evidence"] = json!({"source":"dsh_native_api","kind":"live_state","generation":inspected["generation"],"native_id":id});
            } else {
                result["phase"] = json!("unknown");
                result["activity"] = json!("unknown");
                result["activity_summary"] = json!("Status unavailable");
            }
        } else {
            result["phase"] = json!("unknown");
            result["activity"] = json!("unknown");
            result["activity_summary"] = json!("Status unavailable");
        }
        result["agent_id"] = json!(id);
        result["parent_conversation_id"] = record["conversation_id"].clone();
        result["conversation_id"] = json!(format!("{}/{id}", string(&record, "conversation_id")));
        result["send_supported"] = inspected["childSendSupported"].clone();
        result["read_only"] = json!(inspected["childSendSupported"] != true);
        result["child_mode"] = inspected["childMode"].clone();
        result["history_scope"] = json!("Native DeepSeek subagent history");
    } else if let Ok(catalog) = rpc("catalog", json!({})) {
        if string(&result, "effort").is_empty() {
            if let Some(model) = catalog["groups"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|g| g["id"] == result["model_provider"])
                .and_then(|g| g["models"].as_array())
                .and_then(|models| models.iter().find(|m| m["id"] == result["model"]))
            {
                result["effort"] = model["reasoning"]["defaultEffort"].clone();
            }
        }
        result["settings_model"] = json!(format!(
            "{}/{}",
            string(&result, "model_provider"),
            string(&result, "model")
        ));
        result["model_options"] = json!(model_options(&catalog));
    }
    if agent_id.is_none() && record.get("account_defaults").is_some() {
        result["account_defaults"] = record["account_defaults"].clone();
    }
    if agent_id.is_none() {
        notifications::enrich(
            &mut result,
            notifications::load().as_ref(),
            journal::journal_name(&record),
        );
        question_routing::enrich(&mut result, question_routing::load().as_ref());
    }
    if let Some(current) = read.and_then(|read| current_read_of(name, &record, read, &inspected)) {
        result["current_read"] = current;
    }
    Ok(result)
}

/// Read-only resident host methods; never ensure_host or a lifecycle RPC.
/// Native catalog choices as `provider/model`, labelled "Model (Provider)".
fn model_options(catalog: &Value) -> Vec<Value> {
    catalog["groups"].as_array().into_iter().flatten().flat_map(|g| {
        g["models"].as_array().into_iter().flatten().map(move |m| json!({
            "id":format!("{}/{}",string(g,"id"),string(m,"id")),
            "label":format!("{} ({})",string(m,"name"),string(g,"name")),
            "effort_options":m["reasoning"]["efforts"].as_array().into_iter().flatten().map(|e|e["id"].clone()).collect::<Vec<_>>()}))
    }).collect()
}

/// Settings > Accounts: the resident host's catalog through its read-only
/// `catalog` method. Never starts, restarts or reloads a host; without one
/// the list is empty. The native default (agent-default-model) comes along.
pub(crate) fn account_models(home: &Path) -> Value {
    let catalog = rpc(&json!({"agent_home":home}), "catalog", json!({})).unwrap_or(Value::Null);
    account_models_from(&catalog)
}
fn account_models_from(catalog: &Value) -> Value {
    let models = model_options(catalog);
    let default = &catalog["default"];
    let model = match (string(default, "provider"), string(default, "model")) {
        (provider, model) if !provider.is_empty() && !model.is_empty() => format!("{provider}/{model}"),
        _ => String::new(),
    };
    json!({"models":models.iter().take(64).collect::<Vec<_>>(),"truncated":models.len()>64,
        "provider_defaults":{"model":model,"effort":string(default,"reasoningEffort")}})
}

pub(super) fn notification_snapshot(record: &Value) -> Result<(Value, Option<Vec<Value>>)> {
    notification_snapshot_with(record, |method, params| rpc(record, method, params))
}
fn notification_snapshot_with(record: &Value, mut observe: impl FnMut(&str, Value) -> Result<Value>) -> Result<(Value, Option<Vec<Value>>)> {
    let inspected = observe("inspect", json!({"sessionId":record["conversation_id"],"includeProcesses":false}))?;
    let listed = observe("list", json!({}))?;
    if !inspected["generation"].is_string() || inspected["generation"] != listed["generation"] { return Err("baseline_unavailable".into()); }
    let pending = inspected["pendingQuestions"].as_array().ok_or("baseline_unavailable")?;
    if pending.iter().any(|question| string(question, "id").is_empty() || string(question, "id").len() > 256 || string(question, "id").chars().any(char::is_control)) { return Err("baseline_unavailable".into()); }
    let row = listed["items"].as_array().and_then(|rows| rows.iter().find(|row| row["sessionId"] == record["conversation_id"])).ok_or("baseline_unavailable")?;
    let mut view = normalize(record, row, &inspected);
    child_summaries(record, &mut view, &listed, &inspected["generation"]);
    // Listing read signatures represent these requests through attention_id;
    // only Codex optional questions have a separate listing question set here.
    Ok((view, Some(Vec::new())))
}

fn question_cards(record: &Value, inspected: &Value) -> Vec<Value> {
    inspected["pendingQuestions"].as_array().into_iter().flatten().map(|q| {
        let items=q["questions"].as_array().into_iter().flatten().map(|item|json!({
            "id":item["id"],"question":item["question"],"header":item["header"],"body":item["detail"],"multi_select":item["multiSelect"],
            "allow_other":q["approval"]!=true,"required":true,"options":item["options"].as_array().into_iter().flatten().enumerate().map(|(i,o)|json!({"id":if q["approval"]==true {if i==0 {"allow".to_owned()}else{"deny".to_owned()}}else{i.to_string()},"label":o["label"],"description":o["description"]})).collect::<Vec<_>>()
        })).collect::<Vec<_>>();
        let hash=format!("{:x}",Sha256::digest(json!([inspected["generation"],q]).to_string().as_bytes()));
        json!({"question_id":q["id"],"question_hash":hash,"tool_call_id":q["id"],"run_id":record["run_id"],"conversation_id":record["conversation_id"],
            "agent_id":"main","source":"dsh_native","blocking":q["blocking"]==true && q["approval"]==false,"approval":q["approval"]==true,"can_answer":true,"answer_transport":"native_dsh","questions":items})
    }).collect()
}

pub(super) fn recover(snapshot: &Value, request_id: &str) -> Result<Value> {
    let _guard = lock(None)?;
    let record = binding(string(snapshot,"name"))?;
    if record["permissions_pending"] == true {
        return Err("Resume this DeepSeek session to finish permission setup before recovery".into());
    }
    if record["run_id"] != snapshot["run_id"] || record["conversation_id"] != snapshot["conversation_id"] {
        return Err("DeepSeek session changed before recovery".into());
    }
    recovery::check_native_submission(snapshot)?;
    let fresh=inspect(string(snapshot,"name"),None)?;
    for key in ["run_id","conversation_id","host_generation","model","provider_error","recovery_user_at","recovery_cancel_at"] {
        if fresh[key]!=snapshot[key] {return Err("DeepSeek failed request changed before recovery".into());}
    }
    if fresh["phase"]!="error" || fresh["process_state"]!="running" {
        return Err("DeepSeek is no longer waiting after this failure".into());
    }
    if snapshot["native_recovery"].is_object() {
        rpc(&record,"recover",json!({"sessionId":record["conversation_id"],"id":snapshot["native_recovery"]["id"],
            "generation":snapshot["host_generation"],"requestId":request_id}))
    } else {
        let native=rpc(&record,"send",json!({"sessionId":record["conversation_id"],"requestId":request_id,
            "content":[{"type":"text","text":recovery::CONTINUATION}]}))?;
        Ok(json!({"status":"confirmed","request_id":request_id,"native":native}))
    }
}
pub(super) fn dismiss_recovery(snapshot: &Value) -> Result<Value> {
    let record = binding(string(snapshot,"name"))?;
    rpc(&record,"cancel-recovery",json!({"sessionId":record["conversation_id"],"id":snapshot["native_recovery"]["id"]}))
}

pub(super) fn interrupt(snapshot: &Value) -> Result<Value> {
    let record=binding(string(snapshot,"name"))?;
    if record["run_id"]!=snapshot["run_id"] || record["conversation_id"]!=snapshot["conversation_id"] {
        return Err("DeepSeek session changed before interruption".into());
    }
    interrupt_with(&record, snapshot, rpc)
}
/// The interrupt request of `snapshot`'s turn, through `rpc`, with each
/// error classified by [`interrupt_refusal`].
fn interrupt_with(
    record: &Value,
    snapshot: &Value,
    rpc: impl FnOnce(&Value, &str, Value) -> Result<Value>,
) -> Result<Value> {
    rpc(record,"interrupt",json!({"sessionId":record["conversation_id"],"generation":snapshot["host_generation"],"turnStarted":snapshot["turn_started"]}))
        .map_err(interrupt_refusal)
}
/// The host disarms goals and aborts a compaction before its native cancel,
/// so only a refusal before those effects is definite (zerus-1wchz): no host
/// to reach, a request it never got whole, or one of the bridge's own checks
/// ahead of them.
fn interrupt_refusal(error: String) -> String {
    const BEFORE_EFFECTS: [&str; 4] = [
        HOST_UNAVAILABLE,
        "DeepSeek host changed",
        "Use the parent to manage a subagent",
        "DeepSeek turn changed; nothing was stopped",
    ];
    if BEFORE_EFFECTS.contains(&error.as_str())
        || error.starts_with(INCOMPLETE)
        || error.contains("delivery uncertain")
    {
        error
    } else {
        format!("Interrupt delivery uncertain: {error}")
    }
}

/// Text, inline images and files in composer order. Native file receipts are
/// prepared separately for the exact destination before offering the prompt.
fn message_content(request: &Value) -> Result<Vec<Value>> {
    let text = string(request, "text");
    if text.len() > 65536 {
        return Err("Message exceeds 64 KiB".into());
    }
    let files = match &request["attachments"] {
        Value::Null => &[][..],
        Value::Array(files) if files.len() <= attachments::MAX_ATTACHMENTS => files,
        Value::Array(_) => return Err(format!("At most {} attachments are allowed", attachments::MAX_ATTACHMENTS)),
        _ => return Err("Invalid attachments".into()),
    };
    if files.iter().any(|file| {
        !file["name"].as_str().is_some_and(|name| name.len() <= 1024)
            || !file["mime"].as_str().is_some_and(|mime| !mime.is_empty() && mime.len() <= 255)
            || !(file["reference"].is_null() || file["reference"].is_string())
    }) {
        return Err("Invalid DeepSeek attachment metadata".into());
    }
    let references = files
        .iter()
        .map(|f| string(f, "reference"))
        .collect::<Vec<_>>();
    attachments::validate_references(&references)?;
    let mut content = Vec::new();
    for part in attachments::ordered_parts(text, &references) {
        match part {
            attachments::MessagePart::Text(value) => {
                if !value.trim().is_empty() {
                    content.push(json!({"type":"text","text":value}));
                }
            }
            attachments::MessagePart::Attachment(index) => {
                let file = &files[index];
                if !references[index].is_empty() && !text.contains(references[index]) {
                    content.push(json!({"type":"text","text":references[index]}));
                }
                if ["image/png", "image/jpeg", "image/webp", "image/gif"].contains(&string(file, "mime")) {
                    content.push(json!({"type":"image","mediaType":file["mime"],"data":file["data_base64"],"name":file["name"]}));
                } else {
                    content.push(json!({"type":"file","data":file["data_base64"],"name":file["name"]}));
                }
            }
        }
    }
    if content.is_empty() {
        return Err("Message is empty".into());
    }
    Ok(content)
}

fn has_file_parts(content: &[Value]) -> bool {
    content.iter().any(|part| part["type"] == "file")
}

fn prepare_files(
    record: &Value,
    capabilities: &Value,
    content: &mut [Value],
    prepare: impl FnOnce(Value) -> Result<Value>,
) -> Result<Option<Value>> {
    let parts: Vec<_> = content.iter_mut().filter(|part| part["type"] == "file").collect();
    if parts.is_empty() {
        return Ok(None);
    }
    let generation = &capabilities["generation"];
    if capabilities["fileAttachments"]["root"] != true || string(capabilities, "generation").is_empty() {
        return Err("This DeepSeek host does not support file attachments through Zerus".into());
    }
    let files: Vec<_> = parts.iter().map(|part| json!({"data":part["data"],"name":part["name"]})).collect();
    let answer = prepare(json!({"sessionId":record["conversation_id"],"generation":generation,"files":files}))?;
    let receipts = answer["receipts"].as_array().filter(|receipts| receipts.len() == parts.len())
        .ok_or("DeepSeek file preparation did not confirm every attachment")?;
    if answer["generation"] != *generation || answer["sessionId"] != record["conversation_id"]
        || receipts.iter().enumerate().any(|(index, receipt)| {
            !receipt.as_str().is_some_and(session_id::canonical) || receipts[..index].contains(receipt)
        })
    {
        return Err("DeepSeek file preparation did not match this conversation".into());
    }
    for (part, receipt) in parts.into_iter().zip(receipts) {
        *part = json!({"type":"file","receiptId":receipt});
    }
    Ok(Some(generation.clone()))
}
fn checked_request(record: &Value) -> Result<Value> {
    let mut bytes = Vec::new();
    io::stdin()
        .take(30 * 1024 * 1024 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > 30 * 1024 * 1024 {
        return Err("Native request is too large".into());
    }
    let request: Value = serde_json::from_slice(crate::state::without_bom(&bytes)).map_err(|e| e.to_string())?;
    uuid::Uuid::parse_str(string(&request, "request_id")).map_err(|_| "Invalid request ID")?;
    if request["expected_run_id"] != record["run_id"]
        || request["expected_conversation_id"] != record["conversation_id"]
    {
        return Err("Session changed; refresh before trying again".into());
    }
    Ok(request)
}
/// Lifecycle remains confined to a supported resident host. Never start,
/// dispose, reload or replace a host to implement a mobile scoped action.
pub(super) fn session_action(
    name: &str,
    action: &str,
    new_name: Option<&str>,
    scope: &session_action::Scope,
) -> Result<()> {
    if matches!(action, "archive" | "terminate") {
        return retirement::dispatch(action, &[name.to_owned()], Some(scope)).map(|_| ());
    }
    if !["pause", "resume", "rename", "forget"].contains(&action) {
        return Err("This native DeepSeek adapter has no archive lifecycle API".into());
    }
    let (_session, mut record) = dispatch_lock::acquire(name)?;
    scope.check(&record)?;
    if retirement::ready(&mut record)? && action == "resume" {
        scope.result_record(&record);
        return Ok(());
    }
    let expected = record.clone();
    if let Some(new) = new_name {
        let old: Vec<_> = name.split('/').collect();
        let parts: Vec<_> = new.split('/').collect();
        if parts.len() != 3
            || old.len() != 3
            || parts[..2] != old[..2]
            || parts.iter().any(|p| {
                p.is_empty()
                    || p.trim() != *p
                    || p.contains([':', '.'])
                    || p.chars().any(char::is_control)
            })
        {
            return Err("Rename must preserve the original DeepSeek provider and project".into());
        }
        rename::validate_new_tag(new)?;
        if new != name && exists(new) {
            return Err("The destination session already exists".into());
        }
    }
    if action == "rename" {
        if legacy_fork_unconfirmed(&record)? {
            return Err("Resolve the original legacy fork before renaming this session".into());
        }
        dispatch_lock::transaction(name, &expected, || {
            if new_name != Some(name) && exists(new_name.unwrap()) {
                return Err("The destination session already exists".into());
            }
            PROVIDER.prepare_label(&record, new_name.unwrap())
        })?;
    }
    let inspected = supported_lifecycle_view(&record)?;
    if !inspected["lifecycleActions"]
        .as_array()
        .is_some_and(|values| values.iter().any(|value| value == action))
    {
        return Err("This action is unavailable for the exact native DeepSeek handle".into());
    }
    let mode = crate::accounts::permission_mode(
        &crate::config::Config::load().map_err(|e| e.message)?,
        "native-dsh",
        "dsh",
    )
    .map_err(|e| e.message)?;
    native_lifecycle_action(
        &record,
        action,
        &inspected,
        json!({"title":new_name.map(|name|name.rsplit('/').next().unwrap()),"permissionMode":mode}),
        Some(scope),
    )
    .map_err(|error| {
        if error.definite {
            scope.unchanged();
        }
        error.message
    })?;
    dispatch_lock::transaction(name, &expected, || {
        if action == "rename" && new_name != Some(name) && exists(new_name.unwrap()) {
            return Err("The destination session already exists".into());
        }
        match action {
            "pause" => record["paused"] = json!(true),
            "resume" => {
                record["paused"] = json!(false);
                record["run_id"] = json!(uuid::Uuid::new_v4().to_string());
                record
                    .as_object_mut()
                    .unwrap()
                    .remove("permissions_pending");
            }
            "rename" => {
                notifications::anchor(&mut record);
                if storage::in_id_layout(&record) {
                    recovery::rename_job_in_place(&record, new_name.unwrap())?;
                } else {
                    recovery::rename_job(name, new_name.unwrap(), string(&record, "run_id"))?;
                }
                record["name"] = json!(new_name.unwrap());
            }
            "forget" => {
                remove(&record)?;
                return Ok(());
            }
            _ => unreachable!(),
        }
        save(&mut record)?;
        if action == "rename" && new_name != Some(name) && !storage::in_id_layout(&record) {
            archive::remove_synced(&binding_path(name))?;
            // The rename is done; losing read marks only shows a reply as unread again.
            let _ = read_marks::rename_owner(name, new_name.unwrap());
        }
        scope.result_record(&record);
        Ok(())
    })
}

fn supported_lifecycle_view(record: &Value) -> Result<Value> {
    let ping = rpc(record, "ping", json!({}))?;
    if ping["sessionActions"] != true || string(&ping, "generation").is_empty() {
        return Err("The resident DeepSeek adapter lacks scoped lifecycle; it was left running".into());
    }
    let inspected = rpc(
        record,
        "inspect",
        json!({"sessionId":record["conversation_id"],"includeProcesses":false}),
    )?;
    if ping["generation"] != inspected["generation"] {
        return Err("DeepSeek host changed before lifecycle handoff".into());
    }
    Ok(inspected)
}

struct NativeLifecycleError {
    message: String,
    definite: bool,
}

fn native_lifecycle_action(
    record: &Value,
    action: &str,
    inspected: &Value,
    mut params: Value,
    scope: Option<&session_action::Scope>,
) -> std::result::Result<(), NativeLifecycleError> {
    params["sessionId"] = record["conversation_id"].clone();
    params["generation"] = inspected["generation"].clone();
    params["action"] = json!(action);
    if let Some(scope) = scope {
        scope.changing();
    }
    let answer = rpc(record, "session-action", params).map_err(|message| {
        let definite = message == HOST_UNAVAILABLE || message.starts_with(INCOMPLETE);
        NativeLifecycleError { message, definite }
    })?;
    let uncertain = |message: &str| NativeLifecycleError { message: message.into(), definite: false };
    if answer["sessionId"] != record["conversation_id"] || answer["action"] != action {
        return Err(uncertain("DeepSeek lifecycle acknowledgement did not match"));
    }
    if answer["generation"] != inspected["generation"] {
        return Err(uncertain("DeepSeek host changed during lifecycle handoff"));
    }
    match answer["status"].as_str() {
        Some("completed") => Ok(()),
        Some("failed") => Err(NativeLifecycleError { message: string(&answer, "error").into(), definite: true }),
        _ => Err(uncertain("DeepSeek lifecycle handoff was not confirmed")),
    }
}

pub(crate) fn dispatch(command: &str, args: &[String]) -> Result<i32> {
    if matches!(command, "archive" | "terminate") {
        return retirement::dispatch(command, args, None);
    }
    let name = args.first().ok_or("Choose a DeepSeek session")?;
    let (session, mut record) = if !["inspect", "exists", "schedules"].contains(&command) {
        let (guard, record) = dispatch_lock::acquire(name)?;
        (Some(guard), record)
    } else {
        (None, binding(name)?)
    };
    if session.is_some() {
        if args.iter().any(|arg| arg == "--dry-run") && retirement::pending(&record) {
            return Err(retirement::RESTORE_PENDING.into());
        }
        if retirement::ready(&mut record)? && command == "resume" { return Ok(0); }
    }
    let mut expected = record.clone();
    match command {
        "inspect" => {
            let (agent, include_processes, current_read) = inspect_options(args)?;
            println!("{}", inspect_with_processes(name, agent, include_processes, current_read)?);
        }
        "compact-context" => {
            let request = checked_request(&record)?;
            let current = inspect(name, None)?;
            if current["compact_context_supported"] != true { return Err("Native compaction is unavailable or the agent is busy".into()); }
            rpc(&record, "compact", json!({"sessionId":record["conversation_id"],"generation":current["host_generation"],"requestId":request["request_id"]}))?;
            println!("{}",json!({"request_id":request["request_id"],"name":name,"run_id":record["run_id"],"conversation_id":record["conversation_id"],"status":"submitted"}));
        }
        "send" | "settings" => {
            if record["permissions_pending"] == true {
                return Err("Resume this DeepSeek session to finish permission setup before sending or changing settings".into());
            }
            let request = checked_request(&record)?;
            let receipt = json!({"request_id":request["request_id"],"name":name,"run_id":record["run_id"],"conversation_id":record["conversation_id"],"at":now()});
            let mut receipt = receipt;
            if command == "send" {
                let agent_id = string(&request, "agent_id");
                let text = string(&request, "text");
                let receipt_path = root()
                    .join("dsh/receipts")
                    .join(format!("{}.json", string(&request, "request_id")));
                // One request offers at most once across ordinary and witnessed
                // sends (zerus-hfw2s.5). The session guard precedes this request
                // guard; no machine-wide binding lock is held while waiting.
                let _request = witness::request_lock(string(&request, "request_id"))?;
                let digest = format!(
                    "{:x}",
                    Sha256::digest(json!([name, request]).to_string().as_bytes())
                );
                if receipt_path.exists() {
                    let previous: Value = serde_json::from_slice(
                        &fs::read(&receipt_path).map_err(|e| e.to_string())?,
                    )
                    .map_err(|e| e.to_string())?;
                    if previous["digest"] != digest {
                        return Err("This request ID was already used for another message".into());
                    }
                    if previous["status"] == "submitted" {
                        println!("{previous}");
                        return Ok(0);
                    }
                    return Err("Delivery uncertain: this message may already be in DeepSeek. Check Activity before sending it again".into());
                }
                let mut content = message_content(&request)?;
                if !agent_id.is_empty() {
                    if has_file_parts(&content) {
                        return Err("DeepSeek child conversations support image attachments only".into());
                    }
                    let child = inspect(name, Some(agent_id))?;
                    if child["send_supported"] != true {
                        return Err("This child cannot accept messages; it must be continuable with a live parent".into());
                    }
                    receipt["agent_id"] = json!(agent_id);
                }
                // Authentication is a definite preflight failure, not an
                // uncertain delivery. Do not leave a pending receipt for it.
                let readiness = rpc(
                    &record,
                    "inspect",
                    json!({"sessionId":record["conversation_id"]}),
                )?;
                if readiness["authRequired"] == true {
                    return Err(
                        "Sign in to DeepSeek in the native UI before sending a message".into(),
                    );
                }
                let staged = attachments::prepare_native(&request)?;
                let file_generation = prepare_files(&record, &readiness, &mut content, |params| {
                    rpc(&record, PREPARE_FILES_RPC, params)
                })?;
                // The Teams actor checked idle for this lead. Queue at the
                // native turn boundary if a new turn started since that read.
                let mode = if request["only_when_idle"] == true { "queue" } else { "steer" };
                receipt["digest"] = json!(digest);
                receipt["attachments"] = staged.keep();
                receipt["text"] = json!(text);
                receipt["submitted_text"] = json!(text);
                receipt["submitted_at"] = json!(now());
                receipt["status"] = json!("pending");
                delivery::bind_sender(&mut receipt);
                if let Some(target) = session_graph::target_receipt(&record) {
                    delivery::bind(&mut receipt, &record, &target);
                    if agent_id.is_empty() {
                        receipt["graph_target"] = target;
                    }
                }
                receipt_index::persist(&receipt_path, &receipt)?;
                if agent_id.is_empty() {
                    let mut params = json!({"sessionId":record["conversation_id"],"requestId":request["request_id"],"content":content,"mode":mode,"expectedCompactionId":request["expected_compaction_id"]});
                    if let Some(generation) = file_generation {
                        params["generation"] = generation;
                    }
                    rpc(&record, "send", params)?;
                } else {
                    rpc(
                        &record,
                        "send-child",
                        json!({"parentSessionId":record["conversation_id"],"childSessionId":agent_id,
                        "requestId":request["request_id"],"content":content,"mode":"continuable","delivery":"steer"}),
                    )?;
                }
                receipt["status"] = json!("submitted");
                receipt["transport"] = json!("native_dsh");
                receipt_index::persist(&receipt_path, &receipt)?;
            } else {
                let current = inspect(name, None)?;
                let selected = if string(&request, "model").is_empty() {
                    string(&current, "settings_model")
                } else {
                    string(&request, "model")
                };
                let (provider, model) = selected
                    .split_once('/')
                    .ok_or("Choose a native provider and model")?;
                // A paused session resumes under the account permission mode.
                let mode = crate::accounts::permission_mode(&crate::config::Config::load().map_err(|e|e.message)?,"native-dsh","dsh").map_err(|e|e.message)?;
                let mut params = json!({"sessionId":record["conversation_id"],"provider":provider,"model":model,"permissionMode":mode});
                if !string(&request, "effort").is_empty() {
                    params["reasoningEffort"] = request["effort"].clone();
                }
                let applied = rpc(&record, "settings", params)?;
                receipt["status"] = json!("applied");
                receipt["scope"] = json!("session");
                receipt["model"] = json!(selected);
                receipt["effort"] = applied["selected"]["reasoningEffort"].clone();
            }
            println!("{receipt}");
        }
        "answer" => {
            let (request, digest) = answer::read()?;
            println!("{}", answer::run(name, &record, &request, &digest)?);
        }
        "pause" | "resume" => {
            if args.iter().any(|v| v == "--dry-run") {
                println!("{command} official dsh {name}");
                return Ok(0);
            }
            if command == "resume" {
                ensure_host(&record)?;
            }
            if command == "resume" {
                create_session_with(&mut record, |record| dispatch_lock::persist(name, &mut expected, record))?;
            } else {
                rpc(
                    &record,
                    command,
                    json!({"sessionId":record["conversation_id"]}),
                )?;
            }
            record["paused"] = json!(command == "pause");
            if command == "resume" {
                record["run_id"] = json!(uuid::Uuid::new_v4().to_string());
            }
            dispatch_lock::persist(name, &mut expected, &mut record)?;
        }
        "rename" => {
            let new = args.get(1).ok_or("Choose a new session name")?;
            if !new.starts_with("dsh/")
                || new.split('/').count() != 3
                || new.contains(['\n', '\r', ':'])
                || new.split('/').take(2).any(|part| part.chars().any(char::is_whitespace))
            {
                return Err("Invalid DeepSeek session name".into());
            }
            rename::validate_new_tag(new)?;
            if exists(new) {
                return Err("This name is already used".into());
            }
            if args.iter().any(|v| v == "--dry-run") {
                return Ok(0);
            }
            if legacy_fork_unconfirmed(&record)? { return Err("Resolve the original legacy fork before renaming this session".into()); }
            dispatch_lock::transaction(name, &expected, || {
                if exists(new) { return Err("This name is already used".into()); }
                PROVIDER.prepare_label(&record, new)
            })?;
            rpc(
                &record,
                "rename",
                json!({"sessionId":record["conversation_id"],"title":new.rsplit('/').next()}),
            )?;
            dispatch_lock::transaction(name, &expected, || {
                if exists(new) { return Err("This name is already used".into()); }
                notifications::anchor(&mut record);
                record["name"] = json!(new);
                if storage::in_id_layout(&record) { recovery::rename_job_in_place(&record,new)?; } else { recovery::rename_job(name,new,string(&record,"run_id"))?; }
                save(&mut record)?;
                if !storage::in_id_layout(&record) { archive::remove_synced(&binding_path(name))?; }
                // The rename is done; losing read marks only shows a reply as unread again.
                if !storage::in_id_layout(&record) { let _ = read_marks::rename_owner(name, new); }
                Ok(())
            })?;
            println!(
                "{}",
                json!({"old_name":name,"name":new,"new_name":new,"run_id":record["run_id"],"conversation_id":record["conversation_id"]})
            );
        }
        "forget" => {
            if args.iter().any(|v| v == "--dry-run") {
                return Ok(0);
            }
            rpc(
                &record,
                "pause",
                json!({"sessionId":record["conversation_id"]}),
            )?;
            dispatch_lock::transaction(name, &expected, || remove(&record))?;
        }
        "exists" => return Ok(0),
        "schedules" => println!("{}", schedules(&record, &args[1..])?),
        _ => {
            return Err(format!(
                "{command} is not supported for native DeepSeek sessions yet"
            ))
        }
    }
    Ok(0)
}

// DeepSeek is a Phase 2 non-goal on Windows.
#[cfg(all(test, unix))]
mod current_read_tests {
    use super::*;

    /// zerus-a4mub.24: a DeepSeek inspection names exactly what `hgs read`
    /// accepts on the host list read before its page, never a later one. The
    /// inspection reads attachment, wait and recovery state, so the fixture
    /// runs in a child process with private state and a scripted host.
    #[test]
    fn current_read_is_hgs_reads_view_captured_before_the_page() {
        run_private("state::dsh::current_read_tests::fixture");
    }

    /// zerus-lgr9s: a supervised DeepSeek child's listed row says whether it
    /// waits for the person, by the generic rule. Its unread reply or its own
    /// question is the parent's, so the row stays quiet; a tool approval or
    /// signing in is the person's.
    #[test]
    fn listed_child_rows_mark_only_person_requests() {
        run_private("state::dsh::current_read_tests::child_rows");
    }

    /// zerus-yj7ef: an idle DeepSeek row in a listing reports its running
    /// background jobs from the bridge's bounded summary: one running job is
    /// Background, a settled one is none, and a row from an older bridge, or
    /// one over the bound, stays unknown.
    #[test]
    fn listed_rows_report_background_work() {
        run_private("state::dsh::current_read_tests::list_processes");
    }

    /// The advisor consultation notice reaches the DeepSeek Activity window:
    /// the main inspection merges the session's Zerus-side journal notices
    /// after the provider's events, with their exact wire format — the
    /// production constructor's notice, never a hand-written shape.
    #[test]
    fn advisor_notices_reach_the_provider_window() {
        run_private("state::dsh::current_read_tests::advisor_notice_window");
    }

    /// Runs the ignored fixture `test` in a child process with private state.
    fn run_private(test: &str) {
        let state = tempfile::tempdir().unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test, "--ignored", "--test-threads=1"])
            .env("HGS_STATE_DIR", state.path())
            .env("ZERUS_DSH_CURRENT_READ_FIXTURE", "1")
            .env_remove("HGS_SESSION")
            .env_remove("HGS_SESSION_ID")
            .env_remove("HGS_RUN_ID")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success() && stdout.contains("test result: ok. 1 passed"),
            "{stdout}{}", String::from_utf8_lossy(&output.stderr));
    }

    const NAME: &str = "dsh/project/current";
    fn record() -> Value {
        json!({"name":NAME,"backend":"dsh","conversation_id":"session-A","run_id":"run-A","agent_home":"/nonexistent/dsh-home"})
    }
    /// One host row: a working session with `questions` pending and the
    /// settled turns `turns` in its outline.
    fn row(turns: &[u64], questions: Option<&[&str]>) -> Value {
        let outline: Vec<Value> = turns.iter().map(|seq| json!({"turn":seq,"seq":seq,"prompt":"prompt","response":format!("reply {seq}")})).collect();
        let mut row = json!({"sessionId":"session-A","agentAvailable":true,"running":true,"updatedAt":1_000_000.0,
            "projections":{"values":{"turnOutline":outline}}});
        if let Some(questions) = questions {
            row["pendingQuestions"] = json!(questions.iter().map(|id| json!({"id":id,"questions":[]})).collect::<Vec<_>>());
        }
        row
    }
    fn list(generation: &str, rows: Vec<Value>) -> Value {
        json!({"generation":generation,"items":rows})
    }
    /// The page the inspection shows, through the newest turn.
    fn page(generation: &str, turns: &[u64], questions: &[&str]) -> Value {
        json!({"generation":generation,"live":true,"baseline":{"asOfSeq":20,"values":{"turnOutline":turns.iter()
            .map(|seq| json!({"turn":seq,"seq":seq,"prompt":"prompt","response":format!("reply {seq}")})).collect::<Vec<_>>()}},
            "page":{"records":[],"hasMore":false},
            "pendingQuestions":questions.iter().map(|id| json!({"id":id,"questions":[]})).collect::<Vec<_>>()})
    }
    type Script = BTreeMap<&'static str, Vec<Result<Value>>>;
    /// Inspects through a scripted host: each method answers from its queue. Reads through the capture seam
    /// are logged as `capture:METHOD`; `captured` answers them, else the shared `answers`.
    fn inspect_with(current_read: bool, agent: Option<&str>, answers: Script, captured: Script) -> (Result<Value>, Vec<String>) {
        let log = std::cell::RefCell::new(Vec::new());
        let answers = std::cell::RefCell::new(answers);
        let captured = std::cell::RefCell::new(captured);
        let answer = |script: &std::cell::RefCell<Script>, method: &str| {
            script.borrow_mut().get_mut(method).filter(|queue| !queue.is_empty()).map(|queue| queue.remove(0))
        };
        let result = inspect_record(NAME, &record(), agent, false, current_read,
            &mut |method, _| {
                log.borrow_mut().push(format!("capture:{method}"));
                answer(&captured, method).or_else(|| answer(&answers, method)).unwrap_or_else(|| Err("not scripted".into()))
            },
            &mut |method, _| {
                log.borrow_mut().push(method.to_owned());
                answer(&answers, method).unwrap_or_else(|| Err("not scripted".into()))
            });
        (result, log.into_inner())
    }
    fn inspect(current_read: bool, agent: Option<&str>, answers: Script) -> (Result<Value>, Vec<String>) {
        inspect_with(current_read, agent, answers, Script::new())
    }

    #[test]
    #[ignore = "run by listed_child_rows_mark_only_person_requests"]
    fn child_rows() {
        if std::env::var_os("ZERUS_DSH_CURRENT_READ_FIXTURE").is_none() {
            return;
        }
        let unasked =
            |method: &str, _: Value| -> Result<Value> { Err(format!("{method} was not expected")) };
        let link = json!({"schema":1,"machine":"11111111-1111-4111-8111-111111111111","host":"arch",
            "session_id":"22222222-2222-4222-8222-222222222222","name":"claude/p/lead",
            "conversation_id":"c","run_id":"r","source":"launch","at":1});
        let mut child = record();
        child["parent"] = link;
        let listed = |child: &Value, row: Value| {
            snapshot_with(child, &list("host-1", vec![row]), &mut |m, p| unasked(m, p))
        };
        // Idle with an unread reply: the parent reads it.
        let mut idle = row(&[3], None);
        idle["running"] = json!(false);
        let view = listed(&child, idle.clone());
        assert_eq!(
            (&view["reply_id"], &view["human_request"]),
            (&json!("dsh-turn-3"), &json!(false)),
            "{view}"
        );
        // The child's own question is the parent's to answer.
        let mut asked = idle.clone();
        asked["pendingQuestions"] = json!([{"id":"q1","questions":[],"approval":false}]);
        let view = listed(&child, asked.clone());
        assert_eq!(
            (&view["phase"], &view["human_request"]),
            (&json!("input"), &json!(false)),
            "{view}"
        );
        // A tool approval and signing in are the person's.
        asked["pendingQuestions"][0]["approval"] = json!(true);
        let view = listed(&child, asked);
        assert_eq!(
            (&view["phase"], &view["human_request"]),
            (&json!("input"), &json!(true)),
            "{view}"
        );
        let mut sign_in = idle.clone();
        sign_in["authRequired"] = json!(true);
        let view = listed(&child, sign_in);
        assert_eq!(
            (&view["activity_summary"], &view["human_request"]),
            (&json!("Sign in required"), &json!(true)),
            "{view}"
        );
        // A row without a parent link carries no field.
        assert!(listed(&record(), idle).get("human_request").is_none());
    }

    #[test]
    #[ignore = "run by listed_rows_report_background_work"]
    fn list_processes() {
        if std::env::var_os("ZERUS_DSH_CURRENT_READ_FIXTURE").is_none() {
            return;
        }
        let unasked =
            |method: &str, _: Value| -> Result<Value> { Err(format!("{method} was not expected")) };
        let listed = |row: Value| {
            snapshot_with(&record(), &list("host-1", vec![row]), &mut |m, p| {
                unasked(m, p)
            })
        };
        let job = |status: &str, owner: &str| json!({"id":"7","kind":"bash","owner":owner,"status":status,"startedAt":1_000_000.0,"label":"npm run dev","callId":"call-1"});
        let mut idle = row(&[3], None);
        idle["running"] = json!(false);
        let with = |jobs: Vec<Value>| {
            let mut row = idle.clone();
            row["listJobs"] = json!({"complete":true,"count":jobs.len(),"jobs":jobs});
            row
        };
        let work = |row: Value| listed(row)["process_work"].clone();
        let running = work(with(vec![job("running", "session-A")]));
        assert_eq!(
            (&running["count"], &running["command"]),
            (&json!(1), &json!("npm run dev")),
            "{running}"
        );
        // A subagent's job is its parent's background work too, as in an inspection.
        assert_eq!(work(with(vec![job("running", "child-1")]))["count"], 1);
        assert_eq!(work(with(vec![]))["count"], 0, "a settled job leaves none");
        assert_eq!(work(with(vec![job("completed", "session-A")]))["count"], 0);
        // An older bridge sends no summary, and an incomplete one (no registry,
        // or over the bound) is no count: both stay unknown.
        assert!(work(idle.clone())["count"].is_null());
        let mut over = idle.clone();
        over["listJobs"] = json!({"complete":false,"count":null,"jobs":[]});
        assert!(work(over)["count"].is_null());
        let mut torn = with(vec![job("running", "session-A")]);
        torn["listJobs"]["count"] = json!(2);
        assert!(
            work(torn)["count"].is_null(),
            "a count that disagrees with its jobs is unknown"
        );
        // A working row reports no count, as before.
        let mut busy = with(vec![job("running", "session-A")]);
        busy["running"] = json!(true);
        assert!(work(busy)["count"].is_null());
    }

    #[test]
    #[ignore = "run by current_read_is_hgs_reads_view_captured_before_the_page"]
    fn fixture() {
        if std::env::var_os("ZERUS_DSH_CURRENT_READ_FIXTURE").is_none() {
            return;
        }
        // Read before the page: turn 3 settled, request q1 pending. Turn 9
        // and request q2 arrive before the page and the inspection's own list.
        let before = list("host-1", vec![row(&[3], Some(&["q1"]))]);
        let after = list("host-1", vec![row(&[3, 9], Some(&["q1", "q2"]))]);
        let script = || BTreeMap::from([
            ("list", vec![Ok(before.clone()), Ok(after.clone())]),
            ("inspect", vec![Ok(page("host-1", &[3, 9], &["q1", "q2"]))]),
        ]);
        let (shown, called) = inspect(true, None, script());
        let shown = shown.unwrap();
        // The capture is the first host read, through its own bounded seam; then the page, then the
        // inspection's own list.
        assert_eq!(called[..3], ["capture:list", "inspect", "list"]);
        assert_eq!(called.iter().filter(|m| m.ends_with("list") || m.ends_with("inspect")).count(), 3);
        let current = &shown["current_read"];
        let view = snapshot_from(&record(), &before);
        assert_eq!(current["reply_id"], "dsh-turn-3");
        assert_eq!(*current, json!({"schema":1,"run_id":"run-A","conversation_id":"session-A","reply_id":"dsh-turn-3",
            "attention_signature":read_marks::signature(&view, Some(&[])),"attention_complete":true}));
        assert!(current["attention_signature"].as_str().is_some_and(|s| s.len() == 64));
        // Parity: `hgs read` on the same snapshot applies both values; on the
        // newer host state neither applies.
        assert_eq!(read_marks::accepts(&view, Some(&[]), current), (true, true));
        assert_eq!(read_marks::accepts(&snapshot_from(&record(), &after), Some(&[]), current), (false, false));
        // The page itself shows the newer turn and both requests.
        assert_eq!(shown["reply_id"], "dsh-turn-9");
        assert_eq!(shown["pending_questions"].as_array().unwrap().len(), 2);

        // Without the flag nothing is captured or added.
        let (plain, called) = inspect(false, None, script());
        assert!(plain.unwrap().get("current_read").is_none());
        assert_eq!(called[..2], ["inspect", "list"]);
        assert_eq!(called.iter().filter(|m| m.ends_with("list")).count(), 1);
        assert!(!called.iter().any(|m| m.starts_with("capture:")));
        // A subagent inspection names nothing.
        let (child, called) = inspect(true, Some("child-1"), script());
        assert!(child.unwrap().get("current_read").is_none());
        assert_eq!(called[0], "inspect");
        assert!(!called.iter().any(|m| m.starts_with("capture:")));

        // Another host generation served the page: nothing is claimed.
        let (changed, _) = inspect(true, None, BTreeMap::from([
            ("list", vec![Ok(list("host-0", vec![row(&[3], Some(&["q1"]))])), Ok(after.clone())]),
            ("inspect", vec![Ok(page("host-1", &[3, 9], &["q1", "q2"]))]),
        ]));
        assert!(changed.unwrap().get("current_read").is_none());
        // A capture the host refused: the inspection still answers, unbound.
        let (refused, _) = inspect(true, None, BTreeMap::from([
            ("list", vec![Err("busy".into()), Ok(after.clone())]),
            ("inspect", vec![Ok(page("host-1", &[3, 9], &["q1", "q2"]))]),
        ]));
        assert!(refused.unwrap().get("current_read").is_none());

        // Unknown requests: a row without its pending requests, or no row.
        for rows in [vec![row(&[3], None)], vec![]] {
            let unknown = list("host-1", rows);
            let (shown, _) = inspect(true, None, BTreeMap::from([
                ("list", vec![Ok(unknown.clone()), Ok(after.clone())]),
                ("inspect", vec![Ok(page("host-1", &[3, 9], &["q1"]))]),
            ]));
            let current = shown.unwrap()["current_read"].clone();
            assert_eq!(current["attention_complete"], false, "{unknown}");
            assert!(!read_marks::accepts(&snapshot_from(&record(), &unknown), Some(&[]), &current).1, "{unknown}");
        }
        // zerus-a4mub.32: an idle row's failure read is part of the capture, through the same bounded seam.
        // When it fails or its deadline passes, the view would miss a failure hgs read may see: nothing is
        // claimed, and the inspection still answers.
        // A successful failure read is cached by its stamp; each case has its own update time.
        let idle_row = |updated: f64| { let mut row = row(&[3], Some(&[])); row["running"] = json!(false); row["updatedAt"] = json!(updated); row };
        let failure_page = json!({"generation":"host-1","page":{"records":[]}});
        for (updated, failure, named) in [(2_000_000.0, Ok(failure_page), true),
            (3_000_000.0, Err("The DeepSeek host did not answer the current read in time".into()), false)] {
            let idle_list = list("host-1", vec![idle_row(updated)]);
            let (shown, called) = inspect_with(true, None,
                BTreeMap::from([("list", vec![Ok(idle_list.clone())]), ("inspect", vec![Ok(page("host-1", &[3], &[]))])]),
                BTreeMap::from([("list", vec![Ok(idle_list.clone())]), ("inspect", vec![failure])]));
            assert_eq!(called[..4], ["capture:list", "capture:inspect", "inspect", "list"]);
            assert_eq!(shown.unwrap().get("current_read").is_some(), named);
        }

        // zerus-a4mub.24 with dsh 0.2.2: `turnOutline` is a `summary: false` projection, so a list row no
        // longer carries it. The idle row's one cached inspection supplies the outline: the capture and
        // `hgs read` name the same settled reply, and a later running row keeps it without another read.
        let summary_row = |running: bool, updated: f64| {
            let mut row = row(&[], Some(&[]));
            row["projections"]["values"]
                .as_object_mut()
                .unwrap()
                .remove("turnOutline");
            row["running"] = json!(running);
            row["updatedAt"] = json!(updated);
            row
        };
        let idle_summary = list("host-1", vec![summary_row(false, 4_000_000.0)]);
        let (shown, called) = inspect_with(
            true,
            None,
            BTreeMap::from([
                ("list", vec![Ok(idle_summary.clone())]),
                ("inspect", vec![Ok(page("host-1", &[3, 7], &[]))]),
            ]),
            BTreeMap::from([
                ("list", vec![Ok(idle_summary.clone())]),
                ("inspect", vec![Ok(page("host-1", &[3, 7], &[]))]),
            ]),
        );
        assert_eq!(
            called[..4],
            ["capture:list", "capture:inspect", "inspect", "list"]
        );
        let shown = shown.unwrap();
        let current = &shown["current_read"];
        assert_eq!(current["reply_id"], "dsh-turn-7", "{shown}");
        assert_eq!(shown["reply_id"], "dsh-turn-7");
        let unasked =
            |method: &str, _: Value| -> Result<Value> { Err(format!("{method} was not expected")) };
        let view = snapshot_with(&record(), &idle_summary, &mut |m, p| unasked(m, p));
        assert_eq!(view["reply_id"], "dsh-turn-7");
        // Idle with nothing pending: the reply applies; a null signature acknowledges nothing.
        assert!(current["attention_signature"].is_null());
        assert_eq!(
            read_marks::accepts(&view, Some(&[]), current),
            (true, false)
        );
        let running = list("host-1", vec![summary_row(true, 5_000_000.0)]);
        assert_eq!(
            snapshot_with(&record(), &running, &mut |m, p| unasked(m, p))["reply_id"],
            "dsh-turn-7"
        );
        // A list that still carries the outline is read as before: its own outline wins.
        let mut carried = row(&[3], Some(&[]));
        carried["running"] = json!(false);
        carried["updatedAt"] = json!(4_000_000.0);
        let carried = list("host-1", vec![carried]);
        assert_eq!(
            snapshot_with(&record(), &carried, &mut |m, p| unasked(m, p))["reply_id"],
            "dsh-turn-3"
        );

        // zerus-a4mub.32 end to end, through the production seams: a host that never answers the capture's
        // list (holding it past the ordinary read timeout) costs about the capture budget, and the inspection
        // still answers, without current_read.
        let mut bound = record();
        bound["session_id"] = json!("11111111-1111-4111-8111-111111111111");
        bound["cwd"] = json!("/nonexistent/workspace");
        bound["created"] = json!(1.0);
        save(&mut bound).unwrap();
        let socket = host_dir(&bound).join("host.sock");
        std::fs::create_dir_all(socket.parent().unwrap()).unwrap();
        let host = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let served = page("host-1", &[3], &[]);
        let listed = list("host-1", vec![row(&[3], Some(&[]))]);
        std::thread::spawn(move || {
            let mut lists = 0;
            for stream in host.incoming().flatten() {
                let mut line = String::new();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                if reader.read_line(&mut line).is_err() { continue; }
                let method = serde_json::from_str::<Value>(&line).map(|request| string(&request, "method").to_owned()).unwrap_or_default();
                let value = match method.as_str() {
                    "list" => { lists += 1; if lists == 1 { std::thread::spawn(move || { std::thread::sleep(Duration::from_secs(45)); drop(stream) }); continue; } listed.clone() }
                    "inspect" => served.clone(),
                    _ => { let _ = writeln!(&stream, "{}", json!({"ok":false,"error":"not scripted"})); continue; }
                };
                let _ = writeln!(&stream, "{}", json!({"ok":true,"value":value}));
            }
        });
        let started = Instant::now();
        let shown = inspect_with_processes(NAME, None, false, true).unwrap();
        let elapsed = started.elapsed();
        assert!(shown.get("current_read").is_none());
        assert_eq!(shown["reply_id"], "dsh-turn-3");
        assert!(elapsed >= CAPTURE_BUDGET - Duration::from_millis(500) && elapsed < CAPTURE_BUDGET + Duration::from_secs(5), "{elapsed:?}");

        // No request pending: nothing to sign, and the reply still applies.
        let idle = list("host-1", vec![row(&[3], Some(&[]))]);
        let (shown, _) = inspect(true, None, BTreeMap::from([
            ("list", vec![Ok(idle.clone()), Ok(idle.clone())]),
            ("inspect", vec![Ok(page("host-1", &[3], &[]))]),
        ]));
        let current = shown.unwrap()["current_read"].clone();
        assert_eq!((current["attention_signature"].clone(), current["attention_complete"].clone()), (Value::Null, json!(true)));
        assert_eq!(read_marks::accepts(&snapshot_from(&record(), &idle), Some(&[]), &current), (true, false));
    }

    /// The main inspection of a DeepSeek session merges the session's
    /// Zerus-side journal notices into the provider's event window. The notice
    /// is built by the production constructor and seeded through the real
    /// journal writer, in a child process with private state.
    #[test]
    #[ignore = "run by advisor_notices_reach_the_provider_window"]
    fn advisor_notice_window() {
        if std::env::var_os("ZERUS_DSH_CURRENT_READ_FIXTURE").is_none() {
            return;
        }
        use crate::tasks::advisor::consultation_notice;
        use zerus_replica::advisor::{Consultation, Outcome};
        std::fs::create_dir_all(root()).unwrap();
        let consultation = Consultation {
            checkpoint: "before-report-attempt".into(),
            task_ref: "T-234567".into(),
            attempt: "9d724474-4cf6-4be3-a00a-ae4b6feb064e".into(),
            input_digest: "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855".into(),
            wait_id: "wa1".into(),
            outcome: Outcome::Consulted,
            advisor_name: "codex/example/advisor".into(),
            advisor_agent: "codex".into(),
            advisor_account: "advisor@example.invalid".into(),
            advisor_run: "advisor-run".into(),
            advisor_conversation: "advisor-conv".into(),
            advisor_reference:
                "zerus://session?machine=m1&name=codex%2Fexample%2Fadvisor&conversation=advisor-conv&run=advisor-run"
                    .into(),
            requester_reference:
                "zerus://session?machine=m1&name=dsh%2Fproject%2Fcurrent&conversation=session-A&run=run-A"
                    .into(),
            delivery_request_id: Some("55555555-5555-4555-8555-555555555555".into()),
        };
        let caller =
            json!({"name": NAME, "run_id": "run-A", "conversation_id": "session-A"});
        let notice = consultation_notice(&consultation, &caller, 1_733_700_000.5);
        journal::activity_notice(&record(), &notice).unwrap();
        // The provider window: one completed turn's answer, then the merged
        // notice after it.
        let mut inspected = page("host-1", &[3], &[]);
        inspected["page"]["records"] = json!([
            {"event": {"type": "turn/start", "seq": 1, "time": 1_000_000.0, "data": {}}},
            {"event": {"type": "assistant/message", "seq": 2, "time": 2_000_000.0,
                "data": {"message": {"id": "m1", "content": [{"type": "text", "text": "hello"}]}}}},
        ]);
        let (shown, _) = inspect(false, None, BTreeMap::from([
            ("list", vec![Ok(list("host-1", vec![row(&[3], Some(&[]))]))]),
            ("inspect", vec![Ok(inspected)]),
        ]));
        let shown = shown.unwrap();
        let events = shown["events"].as_array().expect("the inspection window");
        let answer_at = events
            .iter()
            .position(|event| event["type"] == "AgentMessage")
            .expect("the provider answer");
        let notice_at = events
            .iter()
            .position(|event| event["source"] == "zerus_advisor")
            .expect("the merged notice");
        assert!(notice_at > answer_at, "{events:#?}");
        let answer = &events[answer_at];
        assert_eq!(answer["source"].as_str(), Some("dsh_native"));
        // The notice keeps the production wire format: the seconds `at`, the
        // bare outcome word, both sides with their exact identity, and the
        // stable notice identity.
        let merged = &events[notice_at];
        assert_eq!(merged["at"].as_f64(), Some(1_733_700_000.5));
        assert_eq!(merged["advisor_consultation"]["outcome"].as_str(), Some("consulted"));
        assert_eq!(merged["advisor_consultation"]["requester_name"].as_str(), Some(NAME));
        assert_eq!(
            merged["advisor_consultation"]["advisor_name"].as_str(),
            Some("codex/example/advisor")
        );
        assert_eq!(
            merged["advisor_consultation"]["advisor_account"].as_str(),
            Some("advisor@example.invalid")
        );
        assert_eq!(merged["advisor_consultation"]["checkpoint"].as_str(), Some("before-report-attempt"));
        assert_eq!(merged["advisor_consultation"]["wait_id"].as_str(), Some("wa1"));
        assert_eq!(merged["message_id"], notice["message_id"]);
        assert!(merged["seq"].is_null());
    }
}

#[cfg(all(test, unix))]
mod current_read_bounds {
    use super::*;

    /// zerus-a4mub.32: the capture's host reads share one short deadline; a stalled host costs at most about that.
    #[test]
    fn a_capture_read_ends_by_its_deadline() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("host.sock");
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        // A host that accepts and never answers.
        let held = std::thread::spawn(move || listener.accept().map(|(stream, _)| { std::thread::sleep(Duration::from_secs(4)); drop(stream) }));
        let started = Instant::now();
        assert!(rpc_by(&path, "list", json!({}), started + Duration::from_millis(300)).is_err());
        assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());
        // An expired deadline never reaches the host.
        assert_eq!(rpc_by(&dir.path().join("absent.sock"), "list", json!({}), Instant::now()).unwrap_err(), CAPTURE_EXPIRED);
        assert!(CAPTURE_BUDGET <= Duration::from_secs(7));
        held.join().unwrap().unwrap();
    }

    /// zerus-a4mub.33: DeepSeek has no archive inspection; the arm refuses it rather than inspecting the live session.
    #[test]
    fn inspect_refuses_an_archive_and_reads_its_options() {
        let args = |list: &[&str]| list.iter().map(|value| (*value).to_owned()).collect::<Vec<_>>();
        for refused in [args(&["dsh/project/a", "--archive", "11111111-1111-4111-8111-111111111111"]),
            args(&["dsh/project/a", "--current-read", "--archive", "11111111-1111-4111-8111-111111111111"])] {
            assert_eq!(inspect_options(&refused).unwrap_err(), "DeepSeek archives are unavailable");
        }
        assert_eq!(inspect_options(&args(&["dsh/project/a"])).unwrap(), (None, true, false));
        assert_eq!(inspect_options(&args(&["dsh/project/a", "--skip-processes", "--current-read"])).unwrap(), (None, false, true));
        assert_eq!(inspect_options(&args(&["dsh/project/a", "--agent", "child-1"])).unwrap(), (Some("child-1"), true, false));
    }
}

#[cfg(all(test, unix))]
mod provider_failure_tests {
    use super::*;
    #[test]
    fn account_defaults_reach_only_the_created_generation_once() {
        type Calls = Vec<(String, Value)>;
        let run = |answer: &dyn Fn(&str) -> Result<Value>, persist_ok: bool| {
            let mut record = json!({"conversation_id":"session-fixture"});
            let (mut calls, mut saved): (Calls, Vec<Value>) = (Vec::new(), Vec::new());
            let warning = apply_account_defaults_with(
                &mut record,
                (&json!("generation-a"), "bypass"),
                "route/model",
                "max",
                |method, params| {
                    calls.push((method.into(), params));
                    answer(method)
                },
                |r| {
                    saved.push(r["account_defaults"]["status"].clone());
                    if persist_ok { Ok(()) } else { Err("read-only binding".into()) }
                },
            );
            (record, calls, saved, warning)
        };
        let selected = json!({"provider":"route","model":"model","reasoningEffort":"max"});
        let applied = |method: &str| Ok(if method == "ping" { json!({"generation":"generation-a"}) }
            else { json!({"scope":"session","selected":selected}) });
        // Pending is durable before the one scoped settings call on the same generation.
        let (record, calls, saved, warning) = run(&applied, true);
        assert!(warning.is_none());
        assert_eq!(saved, [json!("pending"), json!("applied")]);
        assert_eq!(calls.iter().map(|c| c.0.as_str()).collect::<Vec<_>>(), ["ping", "settings"]);
        assert_eq!(calls[1].1, json!({"sessionId":"session-fixture","provider":"route","model":"model",
            "generation":"generation-a","permissionMode":"bypass","reasoningEffort":"max"}));
        assert_eq!(record["account_defaults"]["selected"], selected);
        // A replaced host never receives settings: that would resume the session.
        let moved = |_: &str| Ok(json!({"generation":"generation-b"}));
        let (record, calls, saved, warning) = run(&moved, true);
        assert_eq!(calls.len(), 1);
        assert_eq!(saved, [json!("pending"), json!("failed")]);
        assert!(warning.unwrap().contains("not applied"));
        assert!(record["account_defaults"]["detail"].as_str().unwrap().contains("host changed"));
        // A refusal is definite; a lost reply may have applied. Neither retries.
        for (error, status) in [
            ("This model is unavailable for the native account", "failed"),
            (HOST_UNAVAILABLE, "failed"),
            ("Native request delivery uncertain: timed out", "uncertain"),
        ] {
            let answer = |method: &str| if method == "ping" { Ok(json!({"generation":"generation-a"})) } else { Err(error.to_owned()) };
            let (record, calls, saved, warning) = run(&answer, true);
            assert_eq!(calls.len(), 2, "{error}");
            assert_eq!(saved, [json!("pending"), json!(status)]);
            assert_eq!(record["account_defaults"]["status"], status);
            assert!(warning.is_some());
        }
        // Without a durable pending record nothing is sent.
        let (_, calls, saved, warning) = run(&applied, false);
        assert!(calls.is_empty());
        assert_eq!(saved, [json!("pending")]);
        assert!(warning.unwrap().contains("not applied"));
    }

    #[test]
    fn account_catalog_lists_native_routes_and_the_native_default() {
        let catalog = json!({"default":{"provider":"deepseek-official","model":"deepseek-flash"},
            "groups":[{"id":"deepseek-official","name":"DeepSeek","models":[{"id":"deepseek-flash","name":"DeepSeek-V4.1-Flash",
            "reasoning":{"efforts":[{"id":"off"},{"id":"low"},{"id":"high"},{"id":"max"}],"defaultEffort":"high"}}]}]});
        let models = account_models_from(&catalog);
        assert_eq!(models["models"], json!([{"id":"deepseek-official/deepseek-flash","label":"DeepSeek-V4.1-Flash (DeepSeek)",
            "effort_options":["off","low","high","max"]}]));
        assert_eq!(models["provider_defaults"], json!({"model":"deepseek-official/deepseek-flash","effort":""}));
        let empty = account_models_from(&Value::Null);
        assert_eq!(empty["models"], json!([]));
        assert_eq!(empty["provider_defaults"], json!({"model":"","effort":""}));
    }

    #[test]
    fn child_summaries_require_own_identity_and_one_host_generation() {
        let record=json!({"conversation_id":"parent"});
        let mut value=json!({"subagents":{"active":{"state":"unknown"},"idle":{"state":"unknown"},"foreign":{"state":"unknown"}}});
        let list=json!({"generation":"host-one","items":[
            {"sessionId":"active","parentSessionId":"parent","origin":"subagent","running":true,"agentAvailable":true},
            {"sessionId":"idle","parentSessionId":"parent","origin":"subagent","running":false,"agentAvailable":false},
            {"sessionId":"foreign","parentSessionId":"other","origin":"subagent","running":false,"agentAvailable":true}]});
        child_summaries(&record,&mut value,&list,&json!("host-one"));
        assert_eq!(value["subagents"]["active"]["state"],"working");
        assert_eq!(value["subagents"]["idle"]["state"],"finished");
        assert_eq!(value["subagents"]["foreign"]["state"],"unknown");
        assert_eq!(value["subagent_active_count"],1);assert_eq!(value["subagent_counts_complete"],false);
        let mut stale=json!({"subagents":{"active":{"state":"unknown"}}});let before=stale.clone();
        child_summaries(&record,&mut stale,&list,&json!("host-two"));assert_eq!(stale,before);
    }
    #[test]
    fn failed_native_turn_needs_attention_without_confusing_tool_results() {
        let record =
            json!({"name":"dsh/test/session","conversation_id":"session-one","run_id":"run"});
        let row = json!({"agentAvailable":true,"running":false});
        let failed = json!({"event":{"type":"turn/end","seq":12,"time":100000,"data":{"reason":{"kind":"error","error":{"code":"insufficient_quota","message":"Insufficient balance"}}}}});
        let mut records = json!([{"event":{"type":"tool/result","seq":11,"data":{"message":{"content":"model at capacity"}}}},failed]);
        let normalized = normalize(&record, &row, &json!({"page":{"records":records}}));
        assert_eq!(normalized["phase"], "error");
        assert_eq!(normalized["activity_summary"], "Usage limit reached");
        assert_eq!(normalized["attention_id"], "dsh_native:dsh-error-12");
        assert_eq!(
            native_events(&records).last().unwrap()["type"],
            "StopFailure"
        );
        records
            .as_array_mut()
            .unwrap()
            .push(json!({"event":{"type":"turn/start","seq":13}}));
        assert!(latest_failure(&records).is_null());
        assert_eq!(
            normalize(&record, &row, &json!({"page":{"records":records}}))["phase"],
            "idle"
        );
        records.as_array_mut().unwrap().pop();
        let mut working = row.clone();
        working["running"] = json!(true);
        assert_eq!(
            normalize(&record, &working, &json!({"page":{"records":records}}))["phase"],
            "working"
        );
        let mut stopped = row.clone();
        stopped["agentAvailable"] = json!(false);
        assert_ne!(
            normalize(&record, &stopped, &json!({"page":{"records":records}}))["phase"],
            "error"
        );
        records[1]["event"]["data"]["reason"] = json!({"kind":"completed"});
        assert!(latest_failure(&records).is_null());
        assert_eq!(native_events(&records).last().unwrap()["type"], "Stop");
        records[1]["event"]["data"]["reason"] = json!({"kind":"max-tokens"});
        assert_eq!(latest_failure(&records)["error_kind"], "context_limit");
    }
}

#[cfg(all(test, unix))]
mod native_operation_tests {
    use super::*;
    #[test]
    fn fork_needs_one_advertising_host_generation_and_a_completed_reply() {
        let record = json!({"name":"dsh/test/session"});
        let ping = json!({"generation":"host","nativeOperations":["fork","history-search","schedules"]});
        let ready = json!({"generation":"host","forkSupported":true,"forkReady":true});
        assert_eq!(fork_reason(&record, &ping, &ready), "");
        assert!(fork_reason(&record, &json!({"generation":"host","sessionActions":true}), &ready).contains("older adapter"));
        let mut other = ready.clone();
        other["generation"] = json!("replacement");
        assert!(fork_reason(&record, &ping, &other).contains("host changed"));
        let mut empty = ready.clone();
        empty["forkReady"] = json!(false);
        assert_eq!(fork_reason(&record, &ping, &empty), "Wait for a completed reply before forking");
        let pending = json!({"permissions_pending":true});
        assert!(fork_reason(&pending, &ping, &ready).contains("permission setup"));
    }
    #[test]
    fn schedule_items_keep_the_exact_native_record_for_compare_and_set() {
        let entry = json!({"id":"schedule-1","kind":"cron","title":"Deploy","prompt":"Check","expression":"0 9 * * 1-5",
            "timeZone":"UTC","scheduledAt":"2026-10-16T09:00:00.000Z","sessionId":"session-a","status":"active",
            "lastDelivery":{"messageId":"m"}});
        let item = schedule_item(&entry);
        assert_eq!(item["record"], json!({"id":"schedule-1","kind":"cron","title":"Deploy","prompt":"Check",
            "expression":"0 9 * * 1-5","timeZone":"UTC","scheduledAt":"2026-10-16T09:00:00.000Z"}));
        assert_eq!((item["recurring"].as_bool(), item["scheduled_at"].as_f64()), (Some(true), Some(1792141200.0)));
        assert_eq!(item["last_delivery"]["messageId"], "m");
        let modern = json!({"id":"schedule-2","kind":"rrule","title":"Check","prompt":"Check",
            "rrule":"DTSTART:20261105T200000Z\nRRULE:FREQ=HOURLY","scheduledAt":"2026-11-05T20:00:00.000Z",
            "target":{"kind":"session","sessionId":"original"},"involvedSessionIds":["editor","original"],
            "updatedAt":"2026-11-05T18:00:00.001Z","status":"active"});
        let item = schedule_item(&modern);
        assert_eq!(item["recurring"], true);
        let mut expected = modern;
        expected.as_object_mut().unwrap().remove("status");
        assert_eq!(item["record"], expected);
    }
}

#[cfg(all(test, unix))]
mod question_identity_tests {
    use super::*;
    /// The approval card built from `src/dsh/bridge.mjs`'s published
    /// approval names its tool for automatic-approval categories.
    #[test]
    fn automatic_approval_categories_read_the_bridge_approval_card() {
        use zerus_client_core::approvals::automatic::{categories, once, Category};
        let record = json!({"name":"dsh/test/session","conversation_id":"session-one","run_id":"run"});
        let card = |tool: &str| {
            let inspected = json!({"generation":"g1","pendingQuestions":[{"id":"q1","approval":true,"questions":[
                {"id":"decision","header":"Approval required","question":format!("Allow {tool}?"),"detail":"",
                 "options":[{"label":"Allow once"},{"label":"Reject"}]}]}]});
            question_cards(&record, &inspected).remove(0)
        };
        assert!(once("dsh", &card("bash")).is_some());
        for (tool, expected) in [("bash", Category::Shell), ("web_search", Category::Paid),
            ("mcp__docs__lookup", Category::Mcp), ("create_worktree", Category::Other)] {
            assert_eq!(categories::tool("dsh", &card(tool)).category, expected, "{tool}");
        }
    }
    #[test]
    fn pending_native_questions_have_an_exact_attention_identity() {
        let record = json!({"name":"dsh/test/session","conversation_id":"session-one","run_id":"run"});
        let row = json!({"agentAvailable":true,"running":false});
        let first = normalize(&record, &row, &json!({"pendingQuestions":[{"id":"question-1"}]}));
        assert_eq!(first["phase"], "input");
        assert_eq!(first["activity_summary"], "Needs attention");
        let also_auth = normalize(&record, &row, &json!({"authRequired":true,"pendingQuestions":[{"id":"question-1"}]}));
        assert_eq!(also_auth["activity_summary"], "Sign in required");
        assert_eq!(also_auth["auth_required"], true);
        assert_eq!(first["attention_id"], "dsh_question:question-1");
        let next = normalize(&record, &row, &json!({"pendingQuestions":[{"id":"question-2"}]}));
        assert_ne!(next["attention_id"], first["attention_id"]);
        assert!(normalize(&record, &row, &json!({}))["attention_id"].is_null());
    }
}

#[cfg(test)]
mod notification_tests {
    use super::*;
    #[test]
    fn only_positive_ordinary_host_proof_marks_a_question_as_blocking() {
        let record = json!({"run_id":"run","conversation_id":"session-A"});
        let q = json!({"id":"native-call","approval":false,"blocking":true,"questions":[{
            "id":"choice","question":"Pick one","options":[{"label":"First"}]}]});
        let card = |q: &Value| {
            question_cards(
                &record,
                &json!({"generation":"host","pendingQuestions":[q]}),
            )
            .remove(0)
        };
        let original = card(&q);
        assert_eq!(original["blocking"], true);
        for (key, value) in [
            ("blocking", Value::Null),
            ("blocking", json!(false)),
            ("blocking", json!("true")),
            ("approval", json!(true)),
            ("approval", Value::Null),
        ] {
            let mut changed = q.clone();
            changed[key] = value;
            let card = card(&changed);
            assert_eq!(card["blocking"], false, "{key}");
            assert_eq!(
                card["can_answer"], true,
                "manual availability stays independent"
            );
            assert_ne!(card["question_hash"], original["question_hash"]);
        }
    }
    #[test]
    fn notification_baseline_observes_only_inspect_and_list_with_matching_generation() {
        let record = json!({"name":"dsh/test/session","backend":"dsh","conversation_id":"session-A","run_id":"run-A"});
        let mut called = Vec::new();
        let (view, questions) = notification_snapshot_with(&record, |method, params| {
            called.push(method.to_owned());
            match method {
                "inspect" => { assert_eq!(params, json!({"sessionId":"session-A","includeProcesses":false})); Ok(json!({"generation":"host-1","pendingQuestions":[],"live":true})) },
                "list" => { assert_eq!(params, json!({})); Ok(json!({"generation":"host-1","items":[{"sessionId":"session-A","agentAvailable":true,"running":false}]})) },
                _ => panic!("a preference must not issue a native action"),
            }
        }).unwrap();
        assert_eq!(called, ["inspect", "list"]);
        assert_eq!(view["conversation_id"], "session-A"); assert_eq!(view["run_id"], "run-A");
        assert_eq!(view["phase"], "idle"); assert_eq!(questions, Some(Vec::new()));
        let (pending, questions) = notification_snapshot_with(&record, |method, _| Ok(if method == "inspect" {
            json!({"generation":"host","pendingQuestions":[{"id":"question-1"}],"live":true})
        } else { json!({"generation":"host","items":[{"sessionId":"session-A","agentAvailable":true,"running":false}]}) })).unwrap();
        assert_eq!(pending["phase"], "input");
        assert_eq!(pending["attention_id"], "dsh_question:question-1");
        assert_eq!(read_marks::signature(&pending, questions.as_deref()), read_marks::signature(&pending, Some(&[])));
        assert!(notification_snapshot_with(&record, |method, _| Ok(if method == "inspect" { json!({"generation":"host","pendingQuestions":[{}]}) } else { json!({"generation":"host"}) })).is_err());
        assert!(notification_snapshot_with(&record, |method, _| Ok(if method == "inspect" { json!({"generation":"old","pendingQuestions":[]}) } else { json!({"generation":"new"}) })).is_err());
        assert!(notification_snapshot_with(&record, |_, _| Ok(json!({"generation":"host"}))).is_err());
    }
}

#[cfg(all(test, unix))]
mod compatibility_tests {
    use super::*;

    /// zerus-ppd26: the session that happens to start a native host is not
    /// the session of any hosted agent, so the host never takes its markers.
    #[test]
    fn a_native_host_never_takes_the_markers_of_the_session_that_starts_it() {
        let record = json!({"agent_home":"/nonexistent/hgs-native-home"});
        let command = host_command(&record, Path::new("/nonexistent/hgs.patch.json"));
        let envs: BTreeMap<String, Option<String>> = command
            .get_envs()
            .map(|(key, value)| {
                (
                    key.to_string_lossy().into_owned(),
                    value.map(|v| v.to_string_lossy().into_owned()),
                )
            })
            .collect();
        for name in crate::state::backend::host::SESSION_CONTEXT.iter().chain(&[
            "HGS_TERMINAL_NAME",
            "HGS_SESSION",
            "HGS_SESSION_ID",
            "HGS_RUN_ID",
            "HGS_AGENT",
            "HGS_ACCOUNT_ID",
        ]) {
            assert_eq!(envs.get(*name), Some(&None), "{name} must be removed");
        }
        assert_eq!(
            envs.get("DSH_HOME"),
            Some(&Some("/nonexistent/hgs-native-home".to_owned()))
        );
        // The host belongs to this state root and configuration.
        for kept in ["HGS_STATE_DIR", "HGS_CONFIG_DIR"] {
            assert!(!envs.contains_key(kept), "{kept} must be inherited");
        }
    }

    #[test]
    fn startup_accepts_only_the_explicitly_reviewed_harness_releases() {
        assert!(reviewed_harness_version("0.2.1-rc.2"));
        assert!(reviewed_harness_version("0.2.1-rc.5"));
        assert!(reviewed_harness_version("0.2.2-rc.1"));
        assert!(reviewed_harness_version("0.2.2-rc.5"));
        assert!(reviewed_harness_version("0.3.0-rc.1"));
        assert!(reviewed_harness_version("0.3.0-rc.2"));
        assert!(reviewed_harness_version("0.3.0-rc.3"));
        assert!(reviewed_harness_version("0.3.0-rc.4"));
        assert!(!reviewed_harness_version("0.3.0-rc.5"));
        for unknown in ["0.2.1-rc.1", "0.2.1-rc.3", "0.2.1-rc.4", "0.2.1-rc.6",
            "0.2.1-rc.50", "0.2.1", "0.2.2", "0.2.2-rc.2", "0.3.0", "0.2.1-rc.5+unreviewed", "0.2.1-rc.5\nother"] {
            assert!(!reviewed_harness_version(unknown), "{unknown}");
        }
    }

    #[test]
    fn reviewed_engine_versions_do_not_change_the_resident_adapter_identity() {
        assert!(compatible_adapter(&json!({"protocol":1,"version":"0.2.1-rc.2"})));
        for ping in [json!({"protocol":1,"version":"0.2.1-rc.5"}), json!({"protocol":1,"version":"0.2.2-rc.1"}),
            json!({"protocol":2,"version":"0.2.1-rc.2"}), json!({"protocol":1})] {
            assert!(!compatible_adapter(&ping));
        }
    }
}

#[cfg(all(test, unix))]
mod delivery_tests {
    use super::*;
    use std::os::unix::net::UnixListener;

    /// zerus-1wchz: a host that takes the connection and goes away while the
    /// request is still being written. The bridge runs only a whole,
    /// newline-terminated request, so this one never ran: a definite refusal.
    #[test]
    fn a_request_cut_short_is_a_definite_refusal() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("host.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let host = std::thread::spawn(move || drop(listener.accept().unwrap()));
        // Larger than any socket buffer: the write is still running when the
        // host closes, so it fails rather than the read.
        let content = "x".repeat(16 * 1024 * 1024);
        let error = rpc_at(
            &path,
            "send",
            json!({"sessionId":"session-A","content":content}),
            Duration::from_secs(5),
        )
        .unwrap_err();
        host.join().unwrap();
        assert!(error.starts_with(INCOMPLETE), "{error}");
        assert!(!error.contains("delivery uncertain"), "{error}");
        assert_eq!(interrupt_refusal(error.clone()), error);
    }

    /// Every shipped bridge, the running ones included (a resident host is
    /// never reloaded), runs a request only from a chunk holding its newline
    /// and has no end handler. If that changes, a cut-short request may run,
    /// and `INCOMPLETE` stops being a definite refusal.
    #[test]
    fn the_bridge_runs_only_a_newline_terminated_request() {
        assert_eq!(BRIDGE.matches("socket.on('data', chunk => {").count(), 1);
        assert_eq!(
            BRIDGE.matches("if (!chunk.includes(10)) return;").count(),
            1
        );
        for handler in [
            "readline",
            "createInterface",
            "on('end'",
            "once('end'",
            "on('close'",
            "once('close'",
        ] {
            assert!(!BRIDGE.contains(handler), "{handler}");
        }
    }

    /// The production interrupt path, answered by a host: a failure after the
    /// bridge's own checks is uncertain, one of those checks stays definite.
    #[test]
    fn an_interrupt_refused_after_its_effects_is_uncertain_through_the_host() {
        let record = json!({"conversation_id":"session-A"});
        let snapshot = json!({"host_generation":"host-1","turn_started":1793000000.5});
        for (error, expected) in [
            (
                "Session not found",
                "Interrupt delivery uncertain: Session not found",
            ),
            (
                "DeepSeek turn changed; nothing was stopped",
                "DeepSeek turn changed; nothing was stopped",
            ),
            ("DeepSeek host changed", "DeepSeek host changed"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("host.sock");
            let listener = UnixListener::bind(&path).unwrap();
            let host = std::thread::spawn(move || {
                let (mut socket, _) = listener.accept().unwrap();
                let mut request = String::new();
                BufReader::new(&socket).read_line(&mut request).unwrap();
                writeln!(socket, "{}", json!({"ok":false,"error":error})).unwrap();
                serde_json::from_str::<Value>(&request).unwrap()
            });
            let answer = interrupt_with(&record, &snapshot, |record, method, params| {
                assert_eq!(record["conversation_id"], "session-A");
                rpc_at(&path, method, params, Duration::from_secs(5))
            });
            assert_eq!(answer.unwrap_err(), expected);
            assert_eq!(
                host.join().unwrap(),
                json!({"method":"interrupt","params":{"sessionId":"session-A",
                    "generation":"host-1","turnStarted":1793000000.5}})
            );
        }
    }

    #[test]
    fn no_host_to_reach_is_a_definite_refusal() {
        let dir = tempfile::tempdir().unwrap();
        let error = rpc_at(
            &dir.path().join("host.sock"),
            "send",
            json!({}),
            Duration::from_secs(1),
        )
        .unwrap_err();
        assert_eq!(error, HOST_UNAVAILABLE);
        assert_eq!(interrupt_refusal(error), HOST_UNAVAILABLE);
    }

    /// The bridge's own checks ahead of its effects stay definite; anything
    /// after them may follow a stopped turn.
    #[test]
    fn only_an_interrupt_refused_before_its_effects_is_definite() {
        for definite in [
            "DeepSeek host changed",
            "Use the parent to manage a subagent",
            "DeepSeek turn changed; nothing was stopped",
            HOST_UNAVAILABLE,
        ] {
            assert_eq!(interrupt_refusal(definite.into()), definite);
        }
        let incomplete = format!("{INCOMPLETE}: Broken pipe (os error 32)");
        assert_eq!(interrupt_refusal(incomplete.clone()), incomplete);
        for already in [
            "Native request delivery uncertain: Broken pipe (os error 32)",
            "Invalid native response; delivery uncertain: EOF while parsing a value",
        ] {
            assert_eq!(interrupt_refusal(already.into()), already);
        }
        for after in [
            "Session not found",
            "DeepSeek host changed; refresh Processes",
            "",
        ] {
            assert_eq!(
                interrupt_refusal(after.into()),
                format!("Interrupt delivery uncertain: {after}")
            );
        }
    }
}

#[cfg(test)]
mod pending_identity_tests {
    use super::*;

    #[test]
    fn fork_intents_of_label_twins_are_distinct() {
        let source = |id, conversation| json!({"name":"dsh/example/shared","session_id":id,"conversation_id":conversation});
        let one = source("11111111-1111-4111-8111-111111111111", "session-one");
        let two = source("22222222-2222-4222-8222-222222222222", "session-two");
        assert_ne!(fork_pending_path(&one,Some("child")), fork_pending_path(&two,Some("child")));
    }
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests {
    use super::*;

    #[test]
    fn inline_images_and_uploads_share_one_message_limit() {
        let mut files: Vec<_> = (0..attachments::MAX_ATTACHMENTS).map(|i| json!({
            "name":format!("shot-{i}.png"),"mime":"image/png","data_base64":"YQ=="
        })).collect();
        files[0]["mime"] = json!("text/plain");
        let parts = message_content(&json!({"attachments":files})).unwrap();
        assert_eq!(parts.len(), attachments::MAX_ATTACHMENTS);
        assert_eq!(parts[0]["type"], "file");
        assert_eq!(parts.last().unwrap()["type"], "image");
        files.push(files[0].clone());
        assert!(message_content(&json!({"attachments":files})).is_err());
    }

    /// zerus-63rru.102: only the host's own disposal reads as ended; any
    /// other source, or a bad time, reads as unavailable, never ended.
    #[test]
    fn a_lifecycle_end_other_than_the_hosts_disposal_reads_not_ended() {
        let ended = json!({"state": "ended", "end": {"source": "agent/disposed", "at": 100}});
        assert!(!lifecycle_state(&ended).unwrap());
        // A source the host never writes. It is bound to a variable, so the
        // question-route inventory of real `source` literals does not count it.
        let foreign = "agent/exit";
        for bad in [
            json!({"state": "ended", "end": {"source": foreign, "at": 100}}),
            json!({"state": "ended", "end": {"source": "agent/disposed", "at": 0}}),
            json!({"state": "ended", "end": {"source": "agent/disposed"}}),
        ] {
            assert!(lifecycle_state(&bad).is_err(), "{bad}");
        }
        assert!(lifecycle_state(&json!({"state": "live"})).unwrap());
    }

    #[test]
    fn a_new_host_gets_the_agent_hint_only_when_it_is_on() {
        let socket = Path::new("/state/dsh/hosts/key/host.sock");
        let on = bridge_config(socket, Some(agent_hint::HINT));
        assert_eq!(
            (on["socket"].as_str(), on["agentHint"].as_str()),
            (Some("/state/dsh/hosts/key/host.sock"), Some(agent_hint::HINT))
        );
        assert!(on["recoveryPolicy"].is_string());
        let off = bridge_config(socket, None);
        assert!(off.get("agentHint").is_none());
        assert_eq!(off["socket"], on["socket"]);
    }
}

#[cfg(all(test, unix))]
mod host_exchange_tests;
