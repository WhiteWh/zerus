//! WhiteWh fork: the reverse lane. A computer reaches the sessions of a
//! computer that connects to it, without SSH of its own to that computer.
//!
//! Pairing is often one-way: computer A lists computer B among its machines
//! (`hgs machine ls`) and reaches it over SSH, while B cannot open SSH to A (no
//! SSH server, NAT, a firewall). A's swarm worker therefore keeps one waiting
//! call to each of its machines, `hgs @B __reverse-lane wait --json`. While it
//! waits, B knows A by its machine identity and name. A command on B that
//! names A, by a session reference, by `hgs @A` or through `hgs find`, is kept
//! in B's lane for A; A's waiting call takes it, A runs it on itself as a call
//! guarded by its own identity, and its next wait hands the answer back.
//!
//! Only reads, sends and lookups travel this way ([`COMMANDS`]); a launch, a
//! stop or anything person-only never does. A taken request is never offered
//! again: an answer that is lost leaves a send uncertain, exactly as a dropped
//! SSH connection does, and the caller must inspect rather than resend.
use crate::{cli, config::Config};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    fs, io,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

/// The help line a peer prints when it carries the lane and `hgs find`.
pub(crate) const MARKER: &str = "reverse-lane-v1";
/// The local lookup `hgs find` asks every computer for.
pub(crate) const FIND: &str = "__find-session";
/// What another computer may ask of this one over the lane.
const COMMANDS: &[&str] = &["ls", "inspect", "send", "send-cancel", "history", "read", FIND];
/// The longest one waiting call holds before it returns empty.
const HOLD: Duration = Duration::from_secs(240);
/// A computer whose waiting call was seen this recently is reachable.
const FRESH: f64 = 330.0;
/// How long a request waits for the other computer to take it.
const TAKE: Duration = Duration::from_secs(150);
/// How long a taken request waits for its answer.
const ANSWER: Duration = Duration::from_secs(150);
/// The longest a request runs on the computer that took it.
const RUN: Duration = Duration::from_secs(120);
/// Requests one waiting call takes at once.
const TAKE_LIMIT: usize = 16;
/// Requests that may wait for one computer; more are refused.
const KEEP_LIMIT: usize = 200;
/// The largest stdin a request carries (a send with attachments).
const MAX_INPUT: usize = 16 << 20;
/// The largest stdout or stderr an answer carries.
const MAX_OUTPUT: usize = 8 << 20;
/// Files nobody collected are removed after this long.
const STALE: f64 = 600.0;
/// How often a waiting call shows it is still there.
const BEAT: Duration = Duration::from_secs(20);

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Peer {
    pub(crate) machine: String,
    pub(crate) name: String,
}

pub(crate) struct Answer {
    pub(crate) code: i32,
    pub(crate) stdout: Vec<u8>,
    pub(crate) stderr: Vec<u8>,
}

fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|time| time.as_secs_f64()).unwrap_or_default()
}

#[cfg(test)]
static TEST_ROOT: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);

fn root() -> PathBuf {
    #[cfg(test)]
    if let Some(root) = TEST_ROOT.lock().unwrap().clone() {
        return root;
    }
    crate::state::state_root().join("reverse-lane")
}

fn valid_id(text: &str) -> bool {
    uuid::Uuid::parse_str(text).is_ok_and(|id| id.to_string() == text)
}

fn valid_name(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 64
        && text.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        && !text.starts_with(['-', '.'])
}

fn dir(machine: &str, kind: &str) -> io::Result<PathBuf> {
    let path = root().join(machine).join(kind);
    crate::platform::private_dir(&path)?;
    Ok(path)
}

fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let name = path.file_name().and_then(|name| name.to_str()).unwrap_or("item");
    let stage = path.with_file_name(format!(".{name}.{}.tmp", std::process::id()));
    fs::write(&stage, bytes)?;
    fs::rename(&stage, path).inspect_err(|_| {
        let _ = fs::remove_file(&stage);
    })
}

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

fn json_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension().is_some_and(|ext| ext == "json")
                && path.file_stem().and_then(|stem| stem.to_str()).is_some_and(valid_id)
        })
        .collect();
    files.sort();
    files
}

fn bytes(value: &Value) -> Vec<u8> {
    value.as_str().and_then(|text| STANDARD.decode(text).ok()).unwrap_or_default()
}

fn capped(mut bytes: Vec<u8>) -> Vec<u8> {
    if bytes.len() > MAX_OUTPUT {
        bytes.truncate(MAX_OUTPUT);
        bytes.extend_from_slice(b"\n[hgs: output truncated by the reverse lane]\n");
    }
    bytes
}

/// The computers whose waiting call was seen lately, newest first.
pub(crate) fn peers() -> Vec<Peer> {
    let mut seen: Vec<(f64, Peer)> = json_files(&root().join("peers"))
        .iter()
        .filter_map(|path| read_json(path))
        .filter_map(|peer| {
            let machine = peer["machine"].as_str().filter(|id| valid_id(id))?.to_owned();
            let name = peer["name"].as_str().filter(|name| valid_name(name))?.to_owned();
            let seen = peer["seen_at"].as_f64()?;
            (now() - seen < FRESH).then_some((seen, Peer { machine, name }))
        })
        .collect();
    seen.sort_by(|a, b| b.0.total_cmp(&a.0));
    seen.into_iter().map(|(_, peer)| peer).collect()
}

/// The computer `target` names when this computer cannot reach it by SSH
/// itself: a guarded call to `machine` goes to the computer of that identity;
/// otherwise `target` must be no configured machine and the name of a peer.
pub(crate) fn lane_for(config: &Config, target: &str, machine: Option<&str>) -> Option<Peer> {
    let peers = peers();
    if let Some(machine) = machine {
        if let Some(peer) = peers.iter().find(|peer| peer.machine == machine && peer.name == target) {
            return Some(peer.clone());
        }
    }
    if target.is_empty() || config.is_self(target) || config.peers.iter().any(|peer| peer == target) || config.machines.contains_key(target) {
        return None;
    }
    peers.into_iter().find(|peer| peer.name == target)
}

/// The name of the peer with identity `machine`, for a session reference.
pub(crate) fn peer_for_machine(machine: &str) -> Option<String> {
    peers().into_iter().find(|peer| peer.machine == machine).map(|peer| peer.name)
}

/// Keeps `argv` for `peer` and waits for its answer.
pub(crate) fn request(peer: &Peer, argv: &[String], input: Option<Vec<u8>>) -> cli::Result<Answer> {
    let refuse = |code: i32, text: String| cli::Error::new(code, text);
    let io_error = |error: io::Error| refuse(3, format!("{} was not asked: {error}", peer.name));
    if input.as_ref().is_some_and(|input| input.len() > MAX_INPUT) {
        return Err(refuse(3, format!("the input is larger than the reverse lane to {} carries", peer.name)));
    }
    let requests = dir(&peer.machine, "requests").map_err(io_error)?;
    let replies = dir(&peer.machine, "replies").map_err(io_error)?;
    let taken = dir(&peer.machine, "taken").map_err(io_error)?;
    if json_files(&requests).len() >= KEEP_LIMIT {
        return Err(refuse(3, format!("{KEEP_LIMIT} requests already wait for {}", peer.name)));
    }
    let id = uuid::Uuid::new_v4().to_string();
    let item = json!({
        "id": id,
        "argv": argv,
        "input": input.map(|input| STANDARD.encode(input)),
        "queued_at": now(),
    });
    let file = format!("{id}.json");
    write_atomic(&requests.join(&file), item.to_string().as_bytes()).map_err(io_error)?;
    let started = Instant::now();
    loop {
        if let Some(reply) = read_json(&replies.join(&file)) {
            let _ = fs::remove_file(replies.join(&file));
            let _ = fs::remove_file(taken.join(&file));
            return Ok(Answer {
                code: reply["code"].as_i64().unwrap_or(1) as i32,
                stdout: bytes(&reply["stdout"]),
                stderr: bytes(&reply["stderr"]),
            });
        }
        if requests.join(&file).exists() {
            if started.elapsed() >= TAKE {
                match fs::remove_file(requests.join(&file)) {
                    Ok(()) => {
                        return Err(refuse(3, format!(
                            "{} did not collect the request within {} s; nothing was sent there",
                            peer.name,
                            TAKE.as_secs()
                        )))
                    }
                    // Taken in the meantime: wait for its answer.
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(io_error(error)),
                }
            }
        } else if started.elapsed() >= TAKE + ANSWER {
            return Err(refuse(1, format!(
                "{} took the request but its answer did not come back; the result is uncertain: inspect the session and never resend",
                peer.name
            )));
        }
        thread::sleep(Duration::from_millis(100));
    }
}

/// `hgs @peer ...` over the lane: the peer's answer as this command's output.
pub(crate) fn forward(peer: &Peer, command: &str, args: &[String], remote_args: Vec<String>, reads_stdin: bool) -> cli::Result<i32> {
    let words = if remote_args.first().is_some_and(|word| word == "--expect-machine") {
        remote_args.get(2..).unwrap_or_default()
    } else {
        &remote_args[..]
    };
    if !words.first().is_some_and(|verb| COMMANDS.contains(&verb.as_str())) {
        return Err(cli::Error::new(1, format!(
            "{} reaches this computer, not the other way round; over that connection it takes only {} (hgs {command} {})",
            peer.name,
            COMMANDS.iter().filter(|verb| !verb.starts_with('_')).copied().collect::<Vec<_>>().join(", "),
            args.join(" ")
        )));
    }
    let input = if reads_stdin {
        let mut bytes = Vec::new();
        io::stdin().take(MAX_INPUT as u64 + 1).read_to_end(&mut bytes)?;
        Some(bytes)
    } else {
        None
    };
    let answer = request(peer, &remote_args, input)?;
    io::stdout().write_all(&answer.stdout)?;
    io::stdout().flush()?;
    io::stderr().write_all(&answer.stderr)?;
    Ok(answer.code)
}

/// The requests `peer` may take now, each moved to its taken folder.
fn take(machine: &str) -> io::Result<Vec<Value>> {
    let requests = dir(machine, "requests")?;
    let taken = dir(machine, "taken")?;
    let mut items = Vec::new();
    for path in json_files(&requests) {
        if items.len() >= TAKE_LIMIT {
            break;
        }
        let Some(name) = path.file_name() else { continue };
        if fs::rename(&path, taken.join(name)).is_err() {
            continue;
        }
        if let Some(item) = read_json(&taken.join(name)) {
            items.push(item);
        }
    }
    Ok(items)
}

/// Puts back requests whose taker could not receive them.
fn untake(machine: &str, items: &[Value]) {
    let (Ok(requests), Ok(taken)) = (dir(machine, "requests"), dir(machine, "taken")) else {
        return;
    };
    for id in items.iter().filter_map(|item| item["id"].as_str()).filter(|id| valid_id(id)) {
        let file = format!("{id}.json");
        let _ = fs::rename(taken.join(&file), requests.join(&file));
    }
}

fn sweep(machine: &str) {
    for kind in ["requests", "taken", "replies"] {
        let Ok(dir) = dir(machine, kind) else { continue };
        for path in json_files(&dir) {
            let old = fs::metadata(&path)
                .and_then(|meta| meta.modified())
                .ok()
                .and_then(|at| at.elapsed().ok())
                .is_some_and(|age| age.as_secs_f64() > STALE);
            if old {
                let _ = fs::remove_file(path);
            }
        }
    }
}

fn announce(peer: &Peer, waiting: bool) {
    let Ok(()) = crate::platform::private_dir(&root().join("peers")) else { return };
    let record = json!({"machine": peer.machine, "name": peer.name, "seen_at": now(), "waiting": waiting});
    let _ = write_atomic(&root().join("peers").join(format!("{}.json", peer.machine)), record.to_string().as_bytes());
}

/// `hgs __reverse-lane wait --json`, run by a paired computer's worker over
/// its own SSH connection: hands back the answers it brings, then holds until
/// a request for it is kept here or [`HOLD`] passes.
pub(crate) fn command(config: &Config, args: &[String]) -> cli::Result<i32> {
    if let [verb, alias, rest @ ..] = args {
        if verb == "poll" {
            let hold = match rest {
                [] => 30,
                [flag, seconds] if flag == "--hold" => seconds.parse().map_err(|_| cli::Error::new(2, "--hold takes seconds"))?,
                _ => return Err(cli::Error::new(2, "usage: hgs __reverse-lane poll ALIAS [--hold SECONDS]")),
            };
            return poll(config, alias, Duration::from_secs(hold));
        }
    }
    if args != ["wait", "--json"] {
        return Err(cli::Error::new(2, "usage: hgs __reverse-lane wait --json (JSON stdin), or poll ALIAS [--hold SECONDS]"));
    }
    if cli::agent_caller() {
        return Err(cli::Error::new(1, "Only a paired computer's worker waits on the reverse lane"));
    }
    let mut raw = Vec::new();
    io::stdin().take((MAX_OUTPUT as u64) * 4).read_to_end(&mut raw)?;
    let input: Value = serde_json::from_slice(crate::state::without_bom(&raw))
        .map_err(|error| cli::Error::new(2, format!("invalid reverse lane input: {error}")))?;
    let machine = input["machine"].as_str().filter(|id| valid_id(id)).unwrap_or_default();
    let name = input["name"].as_str().filter(|name| valid_name(name)).unwrap_or_default();
    if machine.is_empty() || name.is_empty() {
        return Err(cli::Error::new(2, "the reverse lane input names no valid machine and name"));
    }
    let local = crate::swarm::local_node_id(config).map_err(|error| cli::Error::new(1, error.to_string()))?;
    if local == machine {
        return Err(cli::Error::new(1, "a computer never waits on its own reverse lane"));
    }
    let peer = Peer { machine: machine.into(), name: name.into() };
    let hold = Duration::from_secs(input["hold"].as_u64().unwrap_or(HOLD.as_secs()).clamp(1, HOLD.as_secs()));
    if let (Ok(replies), Ok(taken)) = (dir(machine, "replies"), dir(machine, "taken")) {
        for reply in input["replies"].as_array().into_iter().flatten() {
            let Some(id) = reply["id"].as_str().filter(|id| valid_id(id)) else { continue };
            let file = format!("{id}.json");
            if taken.join(&file).exists() {
                let _ = write_atomic(&replies.join(file), reply.to_string().as_bytes());
            }
        }
    }
    sweep(machine);
    announce(&peer, true);
    let started = Instant::now();
    let mut beat = Instant::now();
    let mut out = io::stdout().lock();
    let items = loop {
        let items = take(machine)?;
        if !items.is_empty() || started.elapsed() >= hold {
            break items;
        }
        if beat.elapsed() >= BEAT {
            beat = Instant::now();
            // Whitespace before the answer keeps the connection alive and
            // ends this call as soon as its computer is gone.
            if out.write_all(b"\n").and_then(|()| out.flush()).is_err() {
                announce(&peer, false);
                return Ok(0);
            }
            announce(&peer, true);
        }
        thread::sleep(Duration::from_millis(200));
    };
    announce(&peer, false);
    let answer = json!({"requests": items});
    if out.write_all(answer.to_string().as_bytes()).and_then(|()| out.write_all(b"\n")).and_then(|()| out.flush()).is_err() {
        untake(machine, &items);
    }
    Ok(0)
}

/// Runs this hgs with `input` on stdin; the child is no session's own.
fn run_hgs(args: &[String], input: Option<&[u8]>, timeout: Duration) -> io::Result<Output> {
    let mut command = Command::new(std::env::current_exe()?);
    command.args(args);
    for name in ["TMUX", "HGS_HOST_PANE", "HGS_SESSION", "HGS_SESSION_ID", "HGS_RUN_ID", "HGS_AGENT", "HGS_DSH_CALL_TOKEN", "DSH_SESSION_ID"] {
        command.env_remove(name);
    }
    match input {
        Some(input) => {
            let mut file = tempfile::tempfile()?;
            file.write_all(input)?;
            io::Seek::rewind(&mut file)?;
            command.stdin(Stdio::from(file));
        }
        None => {
            command.stdin(Stdio::null());
        }
    }
    let mut stdout = tempfile::tempfile()?;
    let mut stderr = tempfile::tempfile()?;
    command.stdout(Stdio::from(stdout.try_clone()?)).stderr(Stdio::from(stderr.try_clone()?));
    let mut child = command.spawn()?;
    let deadline = Instant::now() + timeout;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::new(io::ErrorKind::TimedOut, "timed out"));
        }
        thread::sleep(Duration::from_millis(50));
    };
    let mut output = Output { status, stdout: Vec::new(), stderr: Vec::new() };
    io::Seek::rewind(&mut stdout)?;
    io::Seek::rewind(&mut stderr)?;
    stdout.take(MAX_OUTPUT as u64 + 1).read_to_end(&mut output.stdout)?;
    stderr.take(MAX_OUTPUT as u64 + 1).read_to_end(&mut output.stderr)?;
    Ok(output)
}

/// The words this computer runs for a request of its peer, or why not: one of
/// [`COMMANDS`], always guarded by this computer's own identity so it never
/// travels on to a third computer.
fn admitted(local: &str, argv: &[String]) -> Result<Vec<String>, String> {
    let (expected, words) = match argv {
        [flag, expected, rest @ ..] if flag == "--expect-machine" => {
            let rest = match rest {
                [client, _, rest @ ..] if client == "--client" => rest,
                rest => rest,
            };
            (expected.as_str(), rest)
        }
        words => (local, words),
    };
    if expected != local {
        return Err("Session reference belongs to another computer; the reverse lane reached another one".into());
    }
    match words.first() {
        Some(verb) if COMMANDS.contains(&verb.as_str()) && !words.iter().any(|word| word.starts_with('@')) => {
            Ok(["--expect-machine".to_owned(), local.to_owned()].into_iter().chain(words.iter().cloned()).collect())
        }
        _ => Err("This computer takes only reads, sends and lookups over the reverse lane".into()),
    }
}

fn execute(local: &str, item: &Value) -> Value {
    let id = item["id"].clone();
    let argv: Vec<String> = item["argv"].as_array().into_iter().flatten().filter_map(|word| word.as_str().map(str::to_owned)).collect();
    let reply = |code: i32, stdout: &[u8], stderr: &[u8]| json!({"id": id, "code": code, "stdout": STANDARD.encode(stdout), "stderr": STANDARD.encode(stderr)});
    let words = match admitted(local, &argv) {
        Ok(words) => words,
        Err(refusal) => return reply(1, b"", format!("hgs: {refusal}\n").as_bytes()),
    };
    let input = item["input"].is_string().then(|| bytes(&item["input"]));
    match run_hgs(&words, input.as_deref(), RUN) {
        Ok(output) => reply(output.status.code().unwrap_or(1), &capped(output.stdout), &capped(output.stderr)),
        Err(error) => reply(1, b"", format!("hgs: the request did not finish on this computer ({error}); the result is uncertain: inspect, never resend\n").as_bytes()),
    }
}

/// One waiting call to `alias`: the requests it brought, run here, and their
/// answers handed back. `Err` carries the call's own failure.
fn cycle(config: &Config, alias: &str, hold: Duration, replies: Vec<Value>) -> Result<Vec<Value>, String> {
    let local = crate::swarm::local_node_id(config).map_err(|error| error.to_string())?;
    let name = config.host().to_owned();
    if !valid_name(&name) {
        return Err(format!("this computer's name {name:?} cannot travel the reverse lane"));
    }
    let input = json!({"machine": local, "name": name, "hold": hold.as_secs(), "replies": replies});
    let args = [format!("@{alias}"), "__reverse-lane".into(), "wait".into(), "--json".into()];
    let output = run_hgs(&args, Some(input.to_string().as_bytes()), hold + Duration::from_secs(90)).map_err(|error| error.to_string())?;
    if !output.status.success() {
        let error = String::from_utf8_lossy(&output.stderr);
        return Err(error.trim().trim_start_matches("hgs: ").to_owned());
    }
    let answer: Value = serde_json::from_slice(&output.stdout).map_err(|error| format!("invalid answer: {error}"))?;
    let items: Vec<Value> = answer["requests"].as_array().cloned().unwrap_or_default();
    Ok(thread::scope(|scope| {
        let runs: Vec<_> = items.iter().map(|item| scope.spawn(|| execute(&local, item))).collect();
        runs.into_iter().filter_map(|run| run.join().ok()).collect()
    }))
}

/// `hgs __reverse-lane poll ALIAS`: one waiting call by hand, as the worker
/// makes it, for a check or a diagnosis.
fn poll(config: &Config, alias: &str, hold: Duration) -> cli::Result<i32> {
    if !machines(config).iter().any(|machine| machine == alias) {
        return Err(cli::Error::new(1, format!("{alias} is no enabled machine of this computer (hgs machine ls)")));
    }
    let replies = cycle(config, alias, hold, Vec::new()).map_err(|error| cli::Error::new(1, error))?;
    let count = replies.len();
    if count > 0 {
        cycle(config, alias, Duration::from_secs(1), replies).map_err(|error| cli::Error::new(1, format!("answers not handed back: {error}")))?;
    }
    println!("{}", json!({"alias": alias, "answered": count}));
    Ok(0)
}

/// One machine's waiting call, again and again, until `stop` is set.
fn listen_to(alias: String, stop: Arc<AtomicBool>) {
    let mut replies: Vec<Value> = Vec::new();
    let mut failures: u32 = 0;
    while !stop.load(Ordering::SeqCst) {
        let Ok(config) = Config::load() else {
            thread::sleep(Duration::from_secs(60));
            continue;
        };
        if !valid_name(config.host()) {
            return;
        }
        let pause = match cycle(&config, &alias, HOLD, std::mem::take(&mut replies)) {
            Ok(answers) => {
                failures = 0;
                replies = answers;
                Duration::ZERO
            }
            Err(error) => {
                failures += 1;
                if error.to_ascii_lowercase().contains("update the selected computer") {
                    Duration::from_secs(30 * 60)
                } else {
                    Duration::from_secs(30u64.saturating_mul(1 << failures.min(5)).min(600))
                }
            }
        };
        let until = Instant::now() + pause;
        while Instant::now() < until && !stop.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_secs(1));
        }
    }
}

/// The machines this computer keeps a waiting call to: its enabled SSH
/// machines, never itself or a WSL distribution on it.
fn machines(config: &Config) -> Vec<String> {
    config
        .peers
        .iter()
        .filter(|alias| !config.is_self(alias) && crate::wsl::profile(config, alias).is_none())
        .filter(|alias| config.machines.get(*alias).is_none_or(|connection| connection.enabled))
        .filter(|alias| !alias.starts_with('-') && !alias.chars().any(char::is_whitespace))
        .cloned()
        .collect()
}

/// Started once by the swarm worker: one waiting call per machine, following
/// changes to `hgs machine` without a restart.
pub(crate) fn listen() {
    if std::env::var_os("HGS_REVERSE_LANE").is_some_and(|value| value == "0") {
        return;
    }
    thread::spawn(|| {
        let mut running: HashMap<String, Arc<AtomicBool>> = HashMap::new();
        loop {
            if let Ok(config) = Config::load() {
                let wanted = machines(&config);
                running.retain(|alias, stop| {
                    let keep = wanted.contains(alias);
                    if !keep {
                        stop.store(true, Ordering::SeqCst);
                    }
                    keep
                });
                for alias in wanted {
                    if running.contains_key(&alias) {
                        continue;
                    }
                    let stop = Arc::new(AtomicBool::new(false));
                    running.insert(alias.clone(), stop.clone());
                    thread::spawn(move || listen_to(alias, stop));
                }
            }
            thread::sleep(Duration::from_secs(60));
        }
    });
}

/// `hgs __find-session NUMBER --json`: this computer's saved sessions whose
/// session, conversation or run ID starts with NUMBER, or whose name it is.
pub(crate) fn find_local(config: &Config, number: &str) -> cli::Result<Value> {
    let local = crate::swarm::local_node_id(config).map_err(|error| cli::Error::new(1, error.to_string()))?;
    let mut matches = Vec::new();
    for record in crate::state::sessions_numbered(number, 20).map_err(|error| cli::Error::new(1, error))? {
        let reference = crate::session_reference::from_record(config, &record)
            .map(|(reference, _)| reference.uri())
            .unwrap_or_default();
        matches.push(json!({
            "computer": config.host(),
            "machine": local,
            "name": record["name"],
            "reference": reference,
            "session_id": record["session_id"],
            "conversation_id": record["conversation_id"],
            "run_id": record["run_id"],
        }));
    }
    Ok(json!({"machine": local, "computer": config.host(), "matches": matches}))
}

/// A number `hgs find` accepts: an ID or its start, or a session name.
pub(crate) fn valid_number(number: &str) -> bool {
    let number = number.trim();
    if number.contains('/') {
        return !number.is_empty() && number.len() <= 256 && !number.chars().any(char::is_control);
    }
    number.len() >= 6 && number.len() <= 64 && number.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
}

/// `hgs find NUMBER [--json]`: the session with that number here, on every
/// machine and on every computer that waits on this one's reverse lane.
pub(crate) fn find(config: &Config, args: &[String]) -> cli::Result<i32> {
    let json_out = args.iter().any(|arg| arg == "--json");
    let words: Vec<&String> = args.iter().filter(|arg| *arg != "--json").collect();
    let [number] = words.as_slice() else {
        return Err(cli::Error::new(2, "usage: hgs find NUMBER [--json]   NUMBER: a session, conversation or run ID (at least 6 characters of it) or a session name"));
    };
    let number = number.trim().to_ascii_lowercase();
    if !valid_number(&number) {
        return Err(cli::Error::new(2, "hgs find: give a session, conversation or run ID (at least 6 characters of it) or a full session name"));
    }
    let mut matches: Vec<Value> = Vec::new();
    let mut unreached: Vec<Value> = Vec::new();
    match find_local(config, &number) {
        Ok(found) => matches.extend(found["matches"].as_array().cloned().unwrap_or_default()),
        Err(error) => unreached.push(json!({"computer": config.host(), "error": error.message})),
    }
    let ask = [FIND.to_owned(), number.clone(), "--json".to_owned()];
    let lanes = peers();
    let mut seen_machines: Vec<String> = crate::swarm::local_node_id(config).into_iter().collect();
    thread::scope(|scope| {
        let mut runs = Vec::new();
        for alias in machines(config) {
            let ask = &ask;
            runs.push((alias.clone(), "ssh", scope.spawn(move || {
                let mut words = vec![format!("@{alias}")];
                words.extend(ask.iter().cloned());
                run_hgs(&words, None, Duration::from_secs(30))
                    .map_err(|error| error.to_string())
                    .and_then(|output| if output.status.success() {
                        serde_json::from_slice::<Value>(&output.stdout).map_err(|error| error.to_string())
                    } else {
                        Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
                    })
            })));
        }
        for peer in &lanes {
            let ask = &ask;
            runs.push((peer.name.clone(), "reverse", scope.spawn(move || {
                request(peer, ask, None).map_err(|error| error.message).and_then(|answer| if answer.code == 0 {
                    serde_json::from_slice::<Value>(&answer.stdout).map_err(|error| error.to_string())
                } else {
                    Err(String::from_utf8_lossy(&answer.stderr).trim().to_owned())
                })
            })));
        }
        for (computer, via, run) in runs {
            match run.join().unwrap_or_else(|_| Err("the lookup failed".into())) {
                Ok(found) => {
                    let machine = found["machine"].as_str().unwrap_or_default().to_owned();
                    if !machine.is_empty() && seen_machines.contains(&machine) {
                        continue;
                    }
                    seen_machines.push(machine);
                    for mut item in found["matches"].as_array().cloned().unwrap_or_default() {
                        item["computer"] = json!(computer);
                        item["via"] = json!(via);
                        matches.push(item);
                    }
                }
                Err(error) => unreached.push(json!({"computer": computer, "via": via, "error": error})),
            }
        }
    });
    if json_out {
        println!("{}", json!({"matches": matches, "unreached": unreached}));
    } else {
        if matches.is_empty() {
            println!("No session numbered {number} here or on the computers paired with this one.");
        }
        for item in &matches {
            println!("{}  {}\n  {}", item["computer"].as_str().unwrap_or_default(), item["name"].as_str().unwrap_or_default(), item["reference"].as_str().unwrap_or_default());
        }
        for item in &unreached {
            eprintln!("hgs find: {} not searched: {}", item["computer"].as_str().unwrap_or_default(), item["error"].as_str().unwrap_or_default());
        }
        if !matches.is_empty() {
            println!("Inspect or message it by its reference: hgs inspect '<reference>', hgs send '<reference>' --json");
        }
    }
    Ok(if matches.is_empty() { 1 } else { 0 })
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOCAL: &str = "00000000-0000-4000-8000-000000000001";
    const OTHER: &str = "00000000-0000-4000-8000-000000000002";

    fn words(list: &[&str]) -> Vec<String> {
        list.iter().map(|word| word.to_string()).collect()
    }

    #[test]
    fn only_reads_sends_and_lookups_run_guarded_by_this_computer() {
        assert_eq!(admitted(LOCAL, &words(&["ls", "--local", "--json"])).unwrap(), words(&["--expect-machine", LOCAL, "ls", "--local", "--json"]));
        assert_eq!(
            admitted(LOCAL, &words(&["--expect-machine", LOCAL, "--client", "gb", "send", "zerus://session?x", "--json"])).unwrap(),
            words(&["--expect-machine", LOCAL, "send", "zerus://session?x", "--json"])
        );
        assert!(admitted(LOCAL, &words(&["--expect-machine", OTHER, "send", "x", "--json"])).is_err(), "another computer's reference");
        for refused in [&["claude"][..], &["kill", "x"], &["task", "list"], &["--client", "gb", "claude"], &["inspect", "@other"], &[]] {
            assert!(admitted(LOCAL, &words(refused)).is_err(), "{refused:?}");
        }
    }

    #[test]
    fn numbers_are_ids_or_names() {
        assert!(valid_number("cb898728"));
        assert!(valid_number("cb898728-5b79-4a89-a8f0-d94cc3d7d375"));
        assert!(valid_number("claude/AI/gb10-setup"));
        assert!(!valid_number("cb89"));
        assert!(!valid_number("hello world"));
    }

    #[test]
    fn a_request_is_taken_once_and_answered_through_the_next_wait() {
        let temp = tempfile::tempdir().unwrap();
        *TEST_ROOT.lock().unwrap() = Some(temp.path().to_path_buf());
        let peer = Peer { machine: OTHER.into(), name: "pc-a".into() };
        assert!(peers().is_empty());
        announce(&peer, true);
        assert_eq!(peers(), vec![peer.clone()]);
        let waiter = peer.clone();
        let asked = thread::spawn(move || request(&waiter, &words(&["inspect", "x"]), Some(b"in".to_vec())));
        let started = Instant::now();
        let items = loop {
            let items = take(OTHER).unwrap();
            if !items.is_empty() || started.elapsed() > Duration::from_secs(10) {
                break items;
            }
            thread::sleep(Duration::from_millis(20));
        };
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["argv"], json!(["inspect", "x"]));
        assert_eq!(bytes(&items[0]["input"]), b"in");
        assert!(take(OTHER).unwrap().is_empty(), "a taken request is never offered again");
        let id = items[0]["id"].as_str().unwrap();
        let reply = json!({"id": id, "code": 0, "stdout": STANDARD.encode("out"), "stderr": ""});
        write_atomic(&dir(OTHER, "replies").unwrap().join(format!("{id}.json")), reply.to_string().as_bytes()).unwrap();
        let answer = asked.join().unwrap().unwrap();
        assert_eq!((answer.code, answer.stdout.as_slice()), (0, &b"out"[..]));
        untake(OTHER, &items);
        assert!(take(OTHER).unwrap().is_empty(), "an answered request is gone");
        *TEST_ROOT.lock().unwrap() = None;
    }
}
