//! Durable metadata for an observed Zerus send. The caller is proved against
//! its saved native process ancestry, never against an environment label alone.
//! This ledger cannot retry input and stores no prompt or attachment content.
use super::{model::Endpoint, *};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use std::io::{Read, Seek, Write};
use std::process::{Command, Stdio};

const MAX_INPUT: u64 = 29 * 1024 * 1024;
const MAX_RECEIPT: usize = 1024 * 1024;

#[path = "caller_binding.rs"]
mod caller_binding;
#[path = "caller_hosts.rs"]
mod caller_hosts;
#[path = "caller_hosted.rs"]
mod caller_hosted;
pub(crate) use caller_hosted::{hosted_caller, HOSTED_LIMIT};
#[cfg(all(test, unix))]
pub(crate) use caller_hosts::Named;
pub(crate) use caller_hosts::Registered;

/// OpenCode's refusal-only registration. DeepSeek ancestry uses the shared
/// state::dsh helper, independently of this service file.
pub(crate) fn caller_opencode_host() -> Option<Registered> {
    caller_hosts::opencode()
}

/// This boot's identity as the host's own writer reads it, for the tests'
/// host records.
#[cfg(all(test, unix))]
pub(crate) fn written_boot() -> Option<String> {
    caller_hosts::written_boot()
}

/// What one host folder names under `boot`, for the tests of the record rules.
#[cfg(all(test, unix))]
pub(crate) fn caller_host_folder(
    folder: &Path,
    boot: Option<&str>,
) -> std::result::Result<Vec<Named>, &'static str> {
    caller_hosts::named_in(folder, boot)
}

/// The processes this boot's record names as the DeepSeek host of
/// `agent_home`, each with its recorded birth: the very read the hosted
/// caller proof makes (zerus-63rru.28). A process named without a birth is
/// left out, as the proof leaves it out; no record names no host.
#[cfg(unix)]
pub(crate) fn caller_host_for_home(
    agent_home: &str,
) -> std::result::Result<Vec<(u32, String)>, &'static str> {
    Ok(caller_hosts::deepseek_home(agent_home)?
        .into_iter()
        .filter_map(|host| host.birth.map(|birth| (host.pid, birth)))
        .collect())
}

/// On Windows the start records its one host beside the pipe.
#[cfg(windows)]
pub(crate) fn caller_host_for_home(
    agent_home: &str,
) -> std::result::Result<Vec<(u32, String)>, &'static str> {
    Ok(crate::state::dsh::windows_proof::recorded_host(agent_home)?.into_iter().collect())
}

/// Whether a marked claim names a DeepSeek session, whose commands only the
/// hosted caller proof can bind to it: by the name's agent alone, before any
/// binding is read.
pub(crate) fn hosted_claim(name: &str) -> bool {
    matches!(
        crate::state::provider_binding::Provider::named(name),
        Some(crate::state::provider_binding::Provider::DeepSeek)
    )
}

/// The backend of a session a resident host serves, when a marked claim
/// names one by its exact route; `None` for every other claim.
pub(crate) fn caller_hosted_backend(
    name: &str,
    run: &str,
    session: Option<&str>,
) -> Option<String> {
    caller_hosts::hosted_backend(name, run, session)
}

#[cfg(test)]
pub(crate) fn caller_host_reads() -> usize {
    {
        #[cfg(unix)]
        { crate::state::dsh::recorded_host_reads() }
        #[cfg(not(unix))]
        { 0 }
    }
}

/// Explicit, bounded caller admission. Existing send attribution keeps its
/// compatibility behavior; Teams and task intake use this strict reader.
pub(crate) fn caller_record_for(
    name: &str,
    run: &str,
    session: Option<&str>,
) -> std::result::Result<Option<Value>, &'static str> {
    caller_binding::record(name, run, session, None)
}

pub(crate) fn caller_agent_for(
    name: &str,
    run: &str,
    session: Option<&str>,
    pid: u32,
    birth: &str,
) -> std::result::Result<Option<Value>, &'static str> {
    caller_binding::record(name, run, session, Some((pid, birth)))
}

pub(crate) fn caller_machine(
    config: &crate::config::Config,
) -> std::result::Result<String, &'static str> {
    caller_binding::machine(config)
}

#[cfg(test)]
pub(crate) fn caller_binding_reads() -> usize {
    caller_binding::reads()
}

/// This machine's ID for a receipt's attribution. Receipts are written under
/// the state lock. Read the existing catalog without its lock. At first use,
/// acquire the catalog only if immediately available, so optional attribution
/// cannot wait on a writer that is itself waiting for the state lock.
fn machine() -> Option<String> {
    let config = crate::config::Config::load().ok()?;
    if let Some(machine) = crate::swarm::existing_local_node_id(&config) {
        return Some(machine);
    }
    if config.dir.join("swarm/catalog.json").exists() {
        return None;
    }
    crate::swarm::try_local_node_id(&config).ok()
}

/// A verified native target is useful even when an older caller has no source
/// attribution. Do not add it to an old receipt on replay.
pub(crate) fn target_receipt(record: &Value) -> Option<Value> {
    target_receipt_for_machine(record, &machine()?)
}

/// Test/debug builds only: a test may hold the input writer here, under the
/// state lock, right before its receipt's attribution reads this machine's
/// ID (`HGS_TEST_RECEIPT_PAUSE`, a folder for its `ready` and `release`
/// files).
#[cfg(any(test, debug_assertions))]
pub(crate) fn receipt_pause() {
    let Some(folder) = std::env::var_os("HGS_TEST_RECEIPT_PAUSE") else {
        return;
    };
    let folder = std::path::PathBuf::from(folder);
    if std::fs::write(folder.join("ready"), b"held").is_err() {
        return;
    }
    let until = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !folder.join("release").exists() && std::time::Instant::now() < until {
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

/// The same target from an already verified, existing machine identity.
/// This factory never loads, initializes or saves a machine catalog.
pub(crate) fn target_receipt_for_machine(record: &Value, machine: &str) -> Option<Value> {
    let endpoint = Endpoint::from_record(machine, record)?;
    Some(json!({"schema":1,"node":endpoint.key(),"endpoint":endpoint,
        "name":record["name"],"run_id":record["run_id"]}))
}

pub(crate) fn send_origin() -> Option<Value> {
    target_receipt(&owned_record()?)
}

/// Check the native caller using bounded saved identity reads. The direct CLI
/// has already excluded hosted ancestry. No presentation or graph refresh.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn has_proven_send_origin() -> Result<bool> {
    if let (Some(name), Some(run)) = (nonempty_env("HGS_SESSION"), nonempty_env("HGS_RUN_ID")) {
        let by_name = storage::read_metadata(&name).ok()
            .filter(|record| string(record, "run_id") == run);
        let record = if by_name.is_some() {
            by_name
        } else {
            let mut matches = session_index::metadata_records_unrepaired()?.into_iter()
                .filter(|record| string(record, "run_id") == run);
            let found = matches.next();
            if matches.next().is_some() {
                return Err("Caller run identity is ambiguous; use the ordinary send route".into());
            }
            found
        };
        if record.as_ref().is_some_and(|record| bound_ancestor(record).is_some()) {
            return Ok(true);
        }
    }
    continuations::background_session_metadata().map(|record| record.is_some())
}

/// The live binding whose native agent is an actual ancestor of this CLI, or
/// whose agent window holds the Claude background job this CLI runs under.
/// Its name may be a rename shadow's: hooks and agents keep the environment
/// they started with.
fn owned_record() -> Option<Value> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if let Some(record) = super::super::opencode::advisor_tool::caller() {
        return Some(record);
    }
    token_record().or_else(super::super::continuations::background_session)
}

fn token_record() -> Option<Value> {
    let name = nonempty_env("HGS_SESSION")?;
    let run = nonempty_env("HGS_RUN_ID")?;
    // A hosted DeepSeek tool call has no agent process of its own; its host's
    // per-call token proves the conversation (zerus-ppd26 Part B).
    if matches!(
        crate::state::provider_binding::Provider::named(&name),
        Some(crate::state::provider_binding::Provider::DeepSeek)
    ) {
        return hosted_caller(&name, &run, nonempty_env("HGS_SESSION_ID").as_deref())
            .ok()
            .flatten();
    }
    let record = read_run(&name, &run).ok()??;
    // Ancestry through a recorded DeepSeek host proves no other agent's
    // session (zerus-ppd26.15).
    if crate::state::dsh::host_check() != crate::state::dsh::HostCheck::Outside {
        return None;
    }
    proven(record)
}

/// Prove a project-tool caller through its native launch ID and exact indexed
/// route. Keep the Windows session-host job proof used by normal Qwen calls.
pub(crate) fn project_tool_session() -> Option<Value> {
    let label = nonempty_env("HGS_SESSION")?;
    let id = nonempty_env("HGS_SESSION_ID")?;
    let run = nonempty_env("HGS_RUN_ID")?;
    indexed_project_tool_caller(&id, &label, &run)
}

fn indexed_project_tool_caller(id: &str, label: &str, run: &str) -> Option<Value> {
    let record = indexed_project_tool_record(id, label, run)?;
    if dsh::host_check() != dsh::HostCheck::Outside {
        return None;
    }
    let record = proven(record)?;
    process_alive(&record).then_some(record)
}

/// Owner-side liveness observation. This never conveys caller or execution authority.
pub(crate) fn indexed_project_tool_record(id: &str, label: &str, run: &str) -> Option<Value> {
    use session_index::Kind;
    if !session_id::canonical(id) {
        return None;
    }
    let (name, kind) = session_index::indexed(id)?;
    if !matches!(kind, Kind::Record | Kind::IdRecord) {
        return None;
    }
    let record = session_index::fixed_metadata(&name, kind, id).ok()?;
    if record["session_id"] != id
        || record["run_id"] != run
        || (label != name && record["launch_label"] != label)
        || record["rename_shadow"] == true
        || !string(&record, "archive_id").is_empty()
        || !process_alive(&record)
    {
        return None;
    }
    Some(record)
}

#[cfg(test)]
pub(crate) fn fixture_project_tool_run(name: &str, id: &str, run: &str) {
    fixture_project_tool_run_with(name, id, run, json!({}));
}

#[cfg(test)]
pub(crate) fn fixture_project_tool_run_with(name: &str, id: &str, run: &str, extra: Value) {
    let pid = std::process::id();
    let mut record = json!({"version":1,"agent":"qwen","session_id":id,"name":name,
        "run_id":run,"conversation_id":"example-conversation","pid":pid,
        "process_start":process_start(pid),"layout":"id"});
    record.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    let path = storage::id_record_path(id).unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, record.to_string()).unwrap();
    session_index::note(&record, session_index::Kind::IdRecord);
}

/// Upstream's guard: the session is not archived and this process belongs to it.
fn bound_ancestor(record: &Value) -> Option<()> {
    proven(record.clone()).map(|_| ())
}

/// The record when this process belongs to its session: a descendant of its
/// owner, or (task #33) in that very session by the host's word.
fn proven(record: Value) -> Option<Value> {
    // Upstream: an archived session proves no caller. A live owner is proven by
    // the ancestry walk itself; the host's word covers a broken chain.
    if record["state"] == "archived" {
        return None;
    }
    let owner = u32::try_from(record["pid"].as_u64()?).ok()?;
    if descends_from(owner) {
        return Some(record);
    }
    // Task #33: a Git Bash wrapper (`bash -c`, `env`, `timeout`, `xargs`, ...)
    // ends a Windows process between the session and this one, so the walk
    // stops at a dead PID. The session host then names the session whose job
    // holds this process, by the PID the kernel gives the host; the record the
    // environment names must be that very session and run. The environment
    // alone never proves it (H7): a leaked HGS_SESSION names another session.
    host_vouches(&record).then_some(record)
}

/// Whether this process is `owner` or descends from it through live
/// processes of this user.
fn descends_from(owner: u32) -> bool {
    // Task #6 (team ede724c4): on Windows `process_identity` snapshots every
    // process to read one parent, so a walk of eight ancestors took eight
    // snapshots on each call of a member's hgs. One table serves the whole
    // walk; each process is still verified (alive, this user, created before
    // the table, its parent older than it), as the process listing does.
    #[cfg(windows)]
    let listed = {
        let at = now();
        let Ok(table) = crate::platform::process_table() else { return false };
        (table, at)
    };
    let mut pid = std::process::id();
    for _ in 0..64 {
        #[cfg(windows)]
        let Some(process) = listed.0.get(&pid).and_then(|row| crate::platform::listed_identity(pid, row.parent, listed.1)) else { return false };
        #[cfg(not(windows))]
        let Some(process) = crate::platform::process_identity(pid) else { return false };
        if pid == owner {
            return true;
        }
        if process.parent == 0 || process.parent == pid {
            return false;
        }
        pid = process.parent;
    }
    false
}

/// Task #33: the host's answer for this process matches `record`: its name,
/// its pane and its run marker, which the launch set to the record's run.
fn host_vouches(record: &Value) -> bool {
    host_session().is_some_and(|found| vouched(record, &found))
}

fn vouched(record: &Value, found: &crate::host::protocol::CallerSession) -> bool {
    let run = string(record, "run_id");
    !run.is_empty()
        && found.run_marker == run
        && found.name == string(record, "name")
        && !found.pane.is_empty()
        && found.pane == string(record, "pane")
}

#[cfg(test)]
thread_local! {
    /// A test's session host answer; Some(None) is "outside every session".
    static HOST_SESSION: std::cell::RefCell<Option<Option<crate::host::protocol::CallerSession>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub(crate) fn set_test_host_session(found: Option<Option<crate::host::protocol::CallerSession>>) {
    HOST_SESSION.with(|value| *value.borrow_mut() = found);
}

fn host_session() -> Option<crate::host::protocol::CallerSession> {
    #[cfg(test)]
    if let Some(found) = HOST_SESSION.with(|value| value.borrow().clone()) {
        return found;
    }
    #[cfg(windows)]
    {
        super::super::backend::host::HOST.caller_session()
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// The `HGS_AGENT` value a resident DeepSeek host's bridge sets on the
/// processes of every tool call, whether or not it also has that session's
/// own markers (zerus-ppd26).
pub(crate) const HOSTED_AGENT: &str = "dsh";

/// Whether this command runs in a resident host's tool call. Such a command
/// is an agent's even when no session can be proven for it (no identity file
/// yet, an agent the native UI opened, or a host this hgs cannot prove), so a
/// guard that would otherwise take an unmarked caller for the person refuses
/// it. Like every marker this guards against accidental use, not against an
/// agent that clears its own environment.
pub(crate) fn hosted_agent_call() -> bool {
    std::env::var_os("HGS_AGENT").is_some_and(|agent| agent == HOSTED_AGENT)
}

/// Why a resident DeepSeek host's tool call (`HGS_AGENT=dsh`) cannot act as
/// its session, or `None` when this is no such call or its hosted proof holds
/// (zerus-ppd26 Part B). Such a call is never the person: a path that would
/// otherwise go on with no origin (a send without a sender, a launch without
/// a parent) refuses it with this sentence instead. A call that scrubs every
/// marker is outside this rule, as for every agent.
pub(crate) fn hosted_proof_refusal() -> Option<String> {
    if !hosted_agent_call() {
        return None;
    }
    let (Some(name), Some(run)) = (nonempty_env("HGS_SESSION"), nonempty_env("HGS_RUN_ID")) else {
        // A host started before this hgs gives a call no markers on Windows.
        #[cfg(windows)]
        return Some("It carries no session markers. A DeepSeek host started by an older hgs gives none; they come after that host's next start.".into());
        #[cfg(not(windows))]
        return Some("It carries no session markers.".into());
    };
    match hosted_caller(&name, &run, nonempty_env("HGS_SESSION_ID").as_deref()) {
        Ok(Some(record)) if target_receipt(&record).is_some() => None,
        Ok(Some(_)) => Some("Its session cannot be named on this computer.".into()),
        Ok(None) => Some("Its session is archived.".into()),
        Err(reason) => Some(reason.to_owned()),
    }
}

/// The calling agent's own binding under its current name, proven like a
/// send's origin.
pub(crate) fn caller_record() -> Option<Value> {
    let record = owned_record()?;
    if record["rename_shadow"] != true {
        return Some(record);
    }
    read_run(string(&record, "rename_target"), string(&record, "run_id"))
        .ok()?
        .filter(|current| current["rename_shadow"] != true)
}

fn path() -> PathBuf {
    root().join("graph/sends.sqlite3")
}

pub(super) fn open(read_only: bool) -> anyhow::Result<Connection> {
    let path = path();
    if let Ok(meta) = path.symlink_metadata() {
        ensure!(
            meta.is_file() && !meta.file_type().is_symlink(),
            "Nonregular graph send ledger"
        );
    }
    if !read_only {
        private_dir(path.parent().unwrap()).map_err(anyhow::Error::msg)?;
        #[cfg(unix)]
        if !path.exists() {
            crate::sqlite_file::create(&path)?;
        }
        #[cfg(not(unix))]
        if !path.exists() {
            crate::platform::private_open(fs::OpenOptions::new().write(true).create_new(true))
                .open(&path)?;
        }
    }
    let db = Connection::open_with_flags(
        &path,
        if read_only {
            OpenFlags::SQLITE_OPEN_READ_ONLY
        } else {
            OpenFlags::SQLITE_OPEN_READ_WRITE
        },
    )?;
    db.busy_timeout(Duration::from_millis(100))?;
    if !read_only {
        db.execute_batch("PRAGMA journal_mode=DELETE; PRAGMA max_page_count=8192;
            CREATE TABLE IF NOT EXISTS sends(id TEXT PRIMARY KEY,at REAL NOT NULL,payload TEXT NOT NULL);
            CREATE INDEX IF NOT EXISTS sends_at ON sends(at,id);")?;
    }
    Ok(db)
}

fn reserve(
    origin: &Value,
    route: &str,
    name: &str,
    input: &[u8],
) -> anyhow::Result<(String, Value)> {
    let request: Value = serde_json::from_slice(input)?;
    let request_id = string(&request, "request_id");
    ensure!(
        uuid::Uuid::parse_str(request_id)
            .is_ok_and(|id| !id.is_nil() && id.to_string() == request_id),
        "Invalid send request ID"
    );
    ensure!(
        name.len() <= 512 && !name.chars().any(char::is_control) && route.len() <= 256,
        "Invalid graph send scope"
    );
    let digest = format!("{:x}", Sha256::digest(input));
    let id = model::id("event", &json!([origin["node"], request_id]));
    let event = json!({"schema":1,"id":id,"source":origin,"route":route,"name":name,
        "request_id":request_id,"expected_run_id":request["expected_run_id"],
        "expected_conversation_id":request["expected_conversation_id"],
        "digest":digest,"at":now(),"status":"unknown"});
    let db = open(false)?;
    db.execute(
        "DELETE FROM sends WHERE at<?1",
        [now() - 30.0 * 24.0 * 3600.0],
    )?;
    if let Some(prior) = db
        .query_row("SELECT payload FROM sends WHERE id=?1", [&id], |r| {
            r.get::<_, String>(0)
        })
        .optional()?
    {
        let prior: Value = serde_json::from_str(&prior)?;
        ensure!(
            prior["digest"] == digest && prior["source"] == *origin,
            "Graph send identity changed"
        );
        return Ok((id, prior));
    }
    db.execute(
        "INSERT INTO sends VALUES(?1,?2,?3)",
        params![id, now(), event.to_string()],
    )?;
    Ok((id, event))
}

fn confirm(id: &str, mut event: Value, bytes: &[u8]) -> anyhow::Result<()> {
    let receipt: Value = serde_json::from_slice(bytes)?;
    let target = &receipt["graph_target"];
    let endpoint: Endpoint = serde_json::from_value(target["endpoint"].clone())?;
    ensure!(
        endpoint.valid() && target["schema"] == 1 && target["node"] == endpoint.key(),
        "Unverified graph target"
    );
    ensure!(
        receipt["status"] == "submitted"
            && receipt["request_id"] == event["request_id"]
            && receipt["name"] == event["name"]
            && receipt["run_id"] == event["expected_run_id"]
            && receipt["conversation_id"] == event["expected_conversation_id"]
            && target["name"] == receipt["name"]
            && target["run_id"] == receipt["run_id"]
            && endpoint.conversation == string(&receipt, "conversation_id")
            && (endpoint.provisional_run.is_empty()
                || endpoint.provisional_run == string(&receipt, "run_id"))
            && string(&receipt, "agent_id").is_empty(),
        "Graph delivery receipt did not match"
    );
    event["target"] = target.clone();
    event["status"] = json!("submitted");
    // submitted_at is supplied by terminal/native receipt, not guessed from
    // inter-host clock ordering. The local observation time remains separate.
    event["submitted_at"] = receipt["submitted_at"].clone();
    open(false)?.execute(
        "UPDATE sends SET payload=?2,at=max(at+0.001,?3) WHERE id=?1",
        params![id, event.to_string(), now()],
    )?;
    Ok(())
}

/// Deliver in a child without attributing the same send twice, preserving
/// every native delivery guard and exact exit status. Only metadata capture is bounded;
/// stdout is streamed byte-for-byte, and errors retain the normal stderr route.
pub(crate) fn forward_send(route: &str, local: bool, args: &[String], origin: Value) -> crate::cli::Result<i32> {
    let executable = crate::self_exec::current()?;
    let mut input = Vec::new();
    std::io::stdin()
        .take(MAX_INPUT + 1)
        .read_to_end(&mut input)?;
    if input.len() as u64 > MAX_INPUT {
        return Err(crate::cli::Error::new(1, "message payload exceeds 29 MiB"));
    }
    // The ledger digest and the receiving send's request identity both cover
    // the exact text delivered.
    // N34: a BOM is dropped before the envelope and the ledger digest.
    let input = enveloped(crate::state::without_bom(&input).to_vec());
    let reservation = match reserve(&origin, route, &args[0], &input) {
        Ok(value) => Some(value),
        Err(_) => {
            let marker = root().join("graph/recording-gap.json");
            if !marker.exists() {
                let _ = atomic(
                    &marker,
                    &json!({"since":now(),"reason":"metadata_recording_unavailable"}).to_string(),
                );
            }
            eprintln!(
                "hgs: Graph attribution could not be recorded; ordinary send guards remain active"
            );
            None
        }
    };
    let mut file = tempfile::tempfile()?;
    file.write_all(&input)?;
    file.rewind()?;
    let mut command = Command::new(executable);
    if !local {
        command.arg(format!("@{route}"));
    }
    // This endpoint came from send_origin's native caller proof, never from
    // stdin. A hosted caller's child remains under its host: clearing that
    // proof would make main's found-host gate correctly refuse the child.
    // For a local delivery the original ancestry remains provable in the
    // child. Keep it so the receiving transport can record the sender in its
    // receipt. The native state entry avoids attributing the envelope twice.
    // Remote routing still rechecks hosted proof before its SSH hop.
    let hosted = origin["endpoint"]["provider"] == "dsh";
    if hosted || local {
        command.arg("__state");
    } else {
        command
            .env_remove("HGS_SESSION")
            .env_remove("HGS_SESSION_ID")
            .env_remove("HGS_RUN_ID")
            .env_remove("HGS_AGENT")
            .env_remove("HGS_DSH_CALL_TOKEN");
    }
    command
        .arg("send")
        .args(args)
        .stdin(file)
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    let mut child = crate::platform::spawn(&mut command)?;
    let mut pipe = child.stdout.take().unwrap();
    let mut output = std::io::stdout().lock();
    let mut receipt = Vec::new();
    let mut chunk = [0; 8192];
    loop {
        let n = pipe.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        output.write_all(&chunk[..n])?;
        if receipt.len() <= MAX_RECEIPT {
            receipt.extend_from_slice(&chunk[..n]);
        }
    }
    output.flush()?;
    let status = child.wait()?;
    if status.success() && receipt.len() <= MAX_RECEIPT {
        if let Some((id, event)) = reservation {
            let _ = confirm(&id, event, &receipt);
        }
    }
    Ok(status.code().unwrap_or(1))
}

/// `input` with its text inside the calling agent's sender envelope. A payload
/// without text, or a caller whose reference cannot be proven, stays as it is.
fn enveloped(input: Vec<u8>) -> Vec<u8> {
    let Ok(mut request) = serde_json::from_slice::<Value>(crate::state::without_bom(&input)) else {
        // Forward malformed input untouched. The child must reject it even
        // when the original carried more than one BOM.
        return input;
    };
    let input = crate::state::stdin_json_bytes(input);
    let Some(text) = request.get("text").and_then(Value::as_str) else {
        return input;
    };
    let Some(text) = crate::session_reference::sender_envelope(text) else {
        return input;
    };
    request["text"] = json!(text);
    serde_json::to_vec(&request).unwrap_or(input)
}

pub(super) fn source_ids(root: &Path) -> anyhow::Result<Vec<(String, String)>> {
    if !root.join("graph/sends.sqlite3").exists() {
        return Ok(Vec::new());
    }
    let db = open(true)?;
    let mut q = db.prepare("SELECT id,at FROM sends WHERE at>=?1 ORDER BY id LIMIT 10001")?;
    let rows = q
        .query_map([now() - 30.0 * 24.0 * 3600.0], |r| {
            Ok((r.get(0)?, format!("send-v1:{:.9}", r.get::<_, f64>(1)?)))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

pub(super) fn load(id: &str) -> anyhow::Result<Value> {
    Ok(serde_json::from_str(&open(true)?.query_row(
        "SELECT payload FROM sends WHERE id=?1",
        [id],
        |r| r.get::<_, String>(0),
    )?)?)
}

pub(super) fn coverage() -> anyhow::Result<Value> {
    let mut value = json!({"unknown_deliveries":0,"recording_gap":root().join("graph/recording-gap.json").exists()});
    if path().exists() {
        value["unknown_deliveries"]=json!(open(true)?.query_row("SELECT count(*) FROM sends WHERE at>=?1 AND json_extract(payload,'$.status')<>'submitted'",[now()-30.0*24.0*3600.0],|r|r.get::<_,i64>(0))?);
    }
    Ok(value)
}

#[cfg(test)]
mod caller_proof_tests {
    use super::*;
    use crate::host::protocol::CallerSession;

    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    #[test]
    fn project_tool_pins_the_qwen_session_id_run_and_birth() {
        let state = tempfile::tempdir().unwrap();
        crate::state::with_test_state_root(state.path(), || {
            use session_index::Kind;
            let name = "qwen/example/main";
            let pid = std::process::id();
            for kind in [Kind::Record, Kind::IdRecord] {
                let id = uuid::Uuid::new_v4().to_string();
                let mut native = json!({
                    "version": 1, "agent": "qwen", "session_id": id, "name": name,
                    "run_id": "run-one", "conversation_id": "conversation-one", "pid": pid,
                    "process_start": process_start(pid)
                });
                let by_id = kind == Kind::IdRecord;
                let path = if by_id {
                    native["layout"] = json!("id");
                    storage::id_record_path(&id).unwrap()
                } else {
                    storage::label_record_path(name)
                };
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(&path, native.to_string()).unwrap();
                session_index::note(&native, kind);
                let verify = |run| indexed_project_tool_caller(&id, name, run);
                assert_eq!(verify("run-one"), Some(native.clone()));
                assert_eq!(verify("replacement"), None);
                native["process_start"] = json!("stale-process");
                std::fs::write(path, native.to_string()).unwrap();
                assert_eq!(verify("run-one"), None);
            }
        });
    }

    fn record(owner: u32) -> Value {
        json!({"name":"claude/p/core","run_id":"830f440e-c015-40cf-9779-a7afa1e46bba","pane":"%7","pid":owner})
    }

    fn answer(name: &str, pane: &str, run: &str) -> CallerSession {
        CallerSession { session: "$7".into(), name: name.into(), pane: pane.into(), run_marker: run.into() }
    }

    fn with_host<T>(found: Option<CallerSession>, body: impl FnOnce() -> T) -> T {
        set_test_host_session(Some(found));
        let result = body();
        set_test_host_session(None);
        result
    }

    /// Task #6 (team ede724c4): the walk reads one process table and still
    /// verifies each ancestor: this process and its parent are reached, a PID
    /// no ancestor has is not.
    #[test]
    fn the_ancestry_walk_reaches_this_process_and_its_parent_only() {
        assert!(descends_from(std::process::id()));
        let parent = crate::platform::process_identity(std::process::id()).map(|process| process.parent).unwrap_or(0);
        if parent != 0 {
            assert!(descends_from(parent), "the parent {parent} is an ancestor");
        }
        assert!(!descends_from(u32::MAX - 7));
    }

    /// Task #33: a broken chain is proven only by the host naming this exact
    /// session, pane and run. A leaked HGS_SESSION (H7: the host names another
    /// session, or the same name under another run) and a process outside
    /// every session stay refused.
    #[test]
    fn only_the_hosts_word_for_this_very_session_proves_a_broken_chain() {
        // A PID that is no ancestor of this test: the chain does not reach it.
        let stranger = u32::MAX - 7;
        let run = "830f440e-c015-40cf-9779-a7afa1e46bba";
        assert!(with_host(Some(answer("claude/p/core", "%7", run)), || proven(record(stranger))).is_some());
        for found in [
            None,
            Some(answer("claude/p/other", "%9", "another-run")),
            Some(answer("claude/p/core", "%7", "an-older-run")),
            Some(answer("claude/p/core", "%8", run)),
            Some(answer("claude/p/core", "", run)),
        ] {
            assert!(with_host(found.clone(), || proven(record(stranger))).is_none(), "{found:?}");
        }
        // A record without a run never matches an empty marker.
        let mut bare = record(stranger);
        bare["run_id"] = json!("");
        assert!(with_host(Some(answer("claude/p/core", "%7", "")), || proven(bare)).is_none());
        // An intact chain needs no host at all.
        assert!(with_host(None, || proven(record(std::process::id()))).is_some());
    }

    /// The helper side of the test below: run through Git Bash's `env`, as the
    /// audit ran `env hgs run --list --json`.
    #[test]
    fn wrapped_chain_helper() {
        let Some(owner) = std::env::var("HGS_TEST_CHAIN_OWNER").ok().and_then(|owner| owner.parse::<u32>().ok()) else { return };
        let descends = descends_from(owner);
        let run = "830f440e-c015-40cf-9779-a7afa1e46bba";
        let proven = with_host(Some(answer("claude/p/core", "%7", run)), || proven(record(owner))).is_some();
        println!("descends={descends} proven={proven}");
    }

    /// Task #29 P1 / task #33: in a Claude session `env hgs run --list --json`
    /// (or bash -c, nohup, timeout, xargs, sh -c, npx -c) was refused as
    /// "run it from inside a Zerus session". Bash forks for `env`, and the
    /// fork's exec of a Cygwin program ends that Windows process, so the chain
    /// from hgs never reaches the session. Here the test process is the
    /// session's owner and Git Bash runs `env <helper>; true`: the chain breaks
    /// exactly so, and the host's answer proves the helper.
    #[cfg(windows)]
    #[test]
    fn a_process_started_through_git_bash_env_is_proven_by_the_host() {
        let Some(bash) = git_bash() else { return };
        let exe = std::env::current_exe().unwrap();
        let helper = "state::session_graph::sends::caller_proof_tests::wrapped_chain_helper";
        let run = |wrapped: bool| {
            let mut command = if wrapped {
                let exe = exe.display().to_string().replace('\\', "/");
                let mut command = Command::new(&bash);
                command.arg("-c").arg(format!("env '{exe}' {helper} --exact --nocapture --test-threads=1; true"));
                command
            } else {
                let mut command = Command::new(&exe);
                command.args([helper, "--exact", "--nocapture", "--test-threads=1"]);
                command
            };
            let output = command
                .env("HGS_TEST_CHAIN_OWNER", std::process::id().to_string())
                .stdin(Stdio::null())
                .output()
                .unwrap();
            String::from_utf8_lossy(&output.stdout).into_owned()
        };
        let direct = run(false);
        assert!(direct.contains("descends=true proven=true"), "{direct}");
        let wrapped = run(true);
        assert!(wrapped.contains("descends=false"), "the wrapper broke the chain as in the audit: {wrapped}");
        assert!(wrapped.contains("proven=true"), "{wrapped}");
    }

    /// Git for Windows' bash.exe, found next to git.
    #[cfg(windows)]
    fn git_bash() -> Option<std::path::PathBuf> {
        let output = Command::new("git").arg("--exec-path").output().ok()?;
        let exec = std::path::PathBuf::from(String::from_utf8_lossy(&output.stdout).trim());
        // <git>/mingw64/libexec/git-core -> <git>/bin/bash.exe
        let bash = exec.parent()?.parent()?.parent()?.join("bin").join("bash.exe");
        bash.is_file().then_some(bash)
    }
}

#[cfg(test)]
mod receipt_tests {
    use super::*;
    #[test]
    fn existing_machine_factory_and_initializing_wrapper_keep_identical_shapes() {
        let home=tempfile::tempdir().unwrap();
        let output=std::process::Command::new(std::env::current_exe().unwrap())
            .env_clear().env("PATH",std::env::var_os("PATH").unwrap_or_default())
            .env("HOME",home.path()).env("HGS_CONFIG_DIR",home.path().join("config"))
            .env("HGS_STATE_DIR",home.path().join("state"))
            .args(["--exact","state::session_graph::sends::receipt_tests::private_factory_fixture","--ignored","--test-threads=1"])
            .stdin(std::process::Stdio::null()).output().unwrap();
        assert!(output.status.success(),"{}",String::from_utf8_lossy(&output.stdout));
    }
    #[test]
    #[ignore="private machine-initialization compatibility fixture"]
    fn private_factory_fixture() {
        let config=crate::config::Config::load().unwrap();
        let catalog=config.dir.join("swarm/catalog.json");
        let machine=uuid::Uuid::new_v4().to_string();
        let record=json!({"agent":"codex","run_id":"run","conversation_id":"cid","name":"codex/example/receipt"});
        let value=target_receipt_for_machine(&record,&machine).unwrap();
        let endpoint=Endpoint::from_record(&machine,&record).unwrap();
        assert_eq!(value,json!({"schema":1,"node":endpoint.key(),"endpoint":endpoint,"name":record["name"],"run_id":record["run_id"]}));
        assert!(!catalog.exists() && !root().join("graph").exists(),"read-only factory created state");
        // The optional first receipt must not wait behind a writer that
        // holds the catalog lock before it publishes its initial catalog.
        let held = crate::swarm::lock_catalog_for_tests(&config);
        assert!(!catalog.exists());
        let (send, receive) = std::sync::mpsc::channel();
        let candidate = record.clone();
        let contender = std::thread::spawn(move || {
            send.send(target_receipt(&candidate)).unwrap();
        });
        assert_eq!(
            receive
                .recv_timeout(std::time::Duration::from_secs(3))
                .expect("receipt attribution waited for a busy catalog"),
            None
        );
        contender.join().unwrap();
        assert!(!catalog.exists());
        drop(held);

        let old=target_receipt(&record).unwrap();
        assert!(catalog.exists(),"ordinary wrapper stopped initializing machine identity");
        let bytes=fs::read(&catalog).unwrap();
        let persisted=crate::swarm::existing_node_id(&bytes).unwrap();
        assert_eq!(old,target_receipt_for_machine(&record,&persisted).unwrap());
        for agent in ["claude","codex","kimi","dsh","opencode"] {
            for cid in [Value::Null,json!(""),json!("cid")] {
                let mut record=record.clone();record["agent"]=json!(agent);record["conversation_id"]=cid;
                assert_eq!(target_receipt(&record),target_receipt_for_machine(&record,&persisted));
            }
        }
        assert_eq!(fs::read(catalog).unwrap(),bytes,"factory or stable wrapper changed the catalog");
        assert!(!root().join("graph").exists());
    }
}
