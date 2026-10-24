//! Windows DeepSeek IPC. hgs, not Node's default pipe listener, owns one
//! private, local-only pipe per RPC. An empty delete-on-close file announces
//! a random challenge in the private host folder. The bridge connects back
//! to the hash of the challenge. No request or reply ever enters that file.
//! Before sending a request hgs verifies the peer user, integrity, PID and
//! creation time. Before executing it the bridge verifies the challenge.
use super::*;
use crate::{
    host::{
        pipe::{PipeListener, PipeStream},
        token::Identity,
    },
    platform,
    state::repositories::directory::Directory,
};
use std::{
    fs::OpenOptions,
    io::Read,
    os::windows::fs::OpenOptionsExt,
    time::{Duration, Instant},
};
use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_DELETE_ON_CLOSE, FILE_SHARE_READ};
use zerus_client_core::fsx;

const OWNER: &str = "windows-host.json";
const PRIVATE: &str = "The DeepSeek host needs a private local state folder";
const UNKNOWN: &str = "Cannot verify the previous DeepSeek host. It has been left untouched";
const STILL_RUNNING: &str =
    "The DeepSeek host is starting or unavailable. It has been left running";
const INCOMPATIBLE: &str =
    "The running DeepSeek host uses an incompatible adapter. Its sessions have been left running";

#[derive(serde::Serialize, serde::Deserialize, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Owner {
    pid: u32,
    birth: String,
}

fn private(dir: &Path) -> Result<Directory> {
    let pinned = Directory::open(dir).map_err(|_| PRIVATE)?;
    if !pinned.private()? {
        return Err(PRIVATE.into());
    }
    Ok(pinned)
}

fn read_owner(dir: &Directory) -> Result<Option<Owner>> {
    let Some(file) = dir.read_private_optional(OWNER)? else {
        return Ok(None);
    };
    if file.metadata().map_err(|_| UNKNOWN)?.len() > 1024 {
        return Err(UNKNOWN.into());
    }
    let owner: Owner = serde_json::from_reader(file.take(1025)).map_err(|_| UNKNOWN)?;
    if owner.pid == 0
        || !owner
            .birth
            .parse::<u64>()
            .is_ok_and(|n| n > 0 && n.to_string() == owner.birth)
    {
        return Err(UNKNOWN.into());
    }
    Ok(Some(owner))
}

fn alive(owner: &Owner) -> Result<bool> {
    let observed = platform::process_start_time(owner.pid).ok_or(UNKNOWN)?;
    Ok(observed == owner.birth)
}

pub(super) fn running(dir: &Path) -> Result<Option<Owner>> {
    if !dir.try_exists().map_err(|_| UNKNOWN)? {
        return Ok(None);
    }
    let Some(owner) = read_owner(&private(dir)?)? else {
        return Ok(None);
    };
    Ok(alive(&owner)?.then_some(owner))
}

/// The native web endpoint is announced during startup. Never consume a
/// log left by an exited host or follow an alias to another user's file.
pub(super) fn startup_log(dir: &Path) -> Result<String> {
    let pinned = private(dir)?;
    let owner = read_owner(&pinned)?.ok_or(HOST_UNAVAILABLE)?;
    if !alive(&owner)? {
        return Err(HOST_UNAVAILABLE.into());
    }
    let file = pinned.read_private("host.log")?;
    let mut startup = Vec::new();
    file.take(256 << 10)
        .read_to_end(&mut startup)
        .map_err(|e| e.to_string())?;
    if !alive(&owner)? || read_owner(&pinned)?.as_ref() != Some(&owner) {
        return Err(UNKNOWN.into());
    }
    Ok(String::from_utf8_lossy(&startup).into_owned())
}

/// Refusal evidence only. A shared host does not identify a conversation.
/// Check even a tool that lost its environment markers, without ever
/// granting a caller identity from a PID alone.
pub(super) fn caller() -> HostCheck {
    if claims_deepseek() {
        return HostCheck::Under;
    }
    let unknown = || HostCheck::UnverifiedAncestry(UNKNOWN.into());
    let folders = match fs::read_dir(root().join("dsh/hosts")) {
        Ok(folders) => folders,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return HostCheck::Outside,
        Err(_) => return unknown(),
    };
    let mut owners = Vec::new();
    for (index, folder) in folders.enumerate() {
        let Ok(folder) = folder else { return unknown() };
        if index >= 128 {
            return unknown();
        }
        let name = folder.file_name();
        let name = name.to_string_lossy();
        if name.len() != 16 || !name.bytes().all(|c| c.is_ascii_hexdigit()) {
            continue;
        }
        match running(&folder.path()) {
            Ok(Some(owner)) => owners.push(owner),
            Ok(None) => {}
            Err(_) => return unknown(),
        }
    }
    if owners.is_empty() {
        return HostCheck::Outside;
    }
    let Ok(processes) = platform::process_table() else {
        return unknown();
    };
    let mut pid = std::process::id();
    for _ in 0..64 {
        if owners.iter().any(|owner| owner.pid == pid) {
            return HostCheck::Under;
        }
        let Some(row) = processes.get(&pid) else {
            return HostCheck::Outside;
        };
        if row.parent == 0 {
            return HostCheck::Outside;
        }
        pid = row.parent;
    }
    unknown()
}

fn remaining(deadline: Instant) -> io::Result<Duration> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|left| !left.is_zero())
        .ok_or(io::ErrorKind::TimedOut.into())
}

fn rendezvous(dir: &Path, deadline: Instant) -> Result<(PipeStream, String)> {
    let pinned = private(dir).map_err(|_| HOST_UNAVAILABLE)?;
    let owner = read_owner(&pinned)?.ok_or(HOST_UNAVAILABLE)?;
    if !alive(&owner)? {
        return Err(HOST_UNAVAILABLE.into());
    }
    let identity = Identity::current().map_err(|_| PRIVATE)?;
    let nonce = uuid::Uuid::new_v4().simple().to_string();
    let pipe = format!(r"\\.\pipe\hgs-dsh-{:x}", Sha256::digest(nonce.as_bytes()));
    let listener = PipeListener::bind(&pipe, &identity).map_err(|_| HOST_UNAVAILABLE)?;
    remaining(deadline).map_err(|_| HOST_UNAVAILABLE)?;
    let _notice = OpenOptions::new()
        .create_new(true)
        .write(true)
        .custom_flags(FILE_FLAG_DELETE_ON_CLOSE)
        .open(dir.join(format!("call-{nonce}")))
        .map_err(|_| PRIVATE)?;
    let mut stream = listener
        .accept_until(Some(deadline))
        .map_err(|_| HOST_UNAVAILABLE)?;
    let mut hello = [0];
    stream
        .set_read_timeout(Some(remaining(deadline).map_err(|_| HOST_UNAVAILABLE)?))
        .and_then(|_| stream.read_exact(&mut hello))
        .map_err(|_| HOST_UNAVAILABLE)?;
    if hello != [1]
        || stream.authenticate(&identity).map_err(|_| UNKNOWN)?.pid != owner.pid
        || !alive(&owner)?
        || read_owner(&pinned)?.as_ref() != Some(&owner)
    {
        return Err(UNKNOWN.into());
    }
    Ok((stream, nonce))
}

pub(super) fn rpc(record: &Value, method: &str, params: Value) -> Result<Value> {
    rpc_within(record, method, params, Duration::from_secs(35))
}

pub(super) fn search_rpc(record: &Value, params: Value) -> Result<Value> {
    rpc_within(record, "search-history", params, Duration::from_secs(7))
}

pub(super) fn rpc_within(
    record: &Value,
    method: &str,
    params: Value,
    timeout: Duration,
) -> Result<Value> {
    exchange(
        &host_dir(record),
        method,
        params,
        Instant::now() + timeout,
        32 << 20,
    )
}

pub(super) fn exchange(
    dir: &Path,
    method: &str,
    params: Value,
    deadline: Instant,
    limit: usize,
) -> Result<Value> {
    let (mut stream, nonce) = rendezvous(dir, deadline)?;
    let body = json!({"method":method,"params":params,"nonce":nonce}).to_string();
    let mut rest = body.as_bytes();
    if rest.len() >= 30 << 20 {
        return Err(INCOMPLETE.into());
    }
    // A compact JSON body has no LF. Until the terminator is offered, the
    // bridge cannot have executed this request. Never retry a failed LF.
    while !rest.is_empty() {
        let n = remaining(deadline)
            .and_then(|left| stream.set_write_timeout(Some(left)))
            .and_then(|_| stream.write(rest))
            .map_err(|e| format!("{INCOMPLETE}: {e}"))?;
        if n == 0 {
            return Err(INCOMPLETE.into());
        }
        rest = &rest[n..];
    }
    remaining(deadline)
        .and_then(|left| stream.set_write_timeout(Some(left)))
        .map_err(|e| format!("{INCOMPLETE}: {e}"))?;
    parse_response(
        method,
        (|| {
            if stream.write(b"\n")? != 1 {
                return Err(io::ErrorKind::WriteZero.into());
            }
            let mut bytes = Vec::new();
            let mut chunk = [0; 8192];
            loop {
                stream.set_read_timeout(Some(remaining(deadline)?))?;
                let n = stream.read(&mut chunk)?;
                if n == 0 {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
                if bytes.len() + n > limit {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                bytes.extend_from_slice(&chunk[..n]);
                if chunk[..n].contains(&b'\n') {
                    remaining(deadline)?;
                    return Ok(bytes);
                }
            }
        })(),
    )
}

pub(super) fn ensure_host(record: &Value) -> Result<()> {
    if !platform::local_sessions() {
        return Err("Enable local sessions to use DeepSeek on Windows".into());
    }
    let deadline = Instant::now() + Duration::from_secs(35);
    let dir = host_dir(record);
    fsx::ensure_private_dir(&dir).map_err(|_| PRIVATE)?;
    let pinned = private(&dir)?;
    let _guard =
        lock_open_until(pinned.open_private_lock("start.lock")?, deadline)?.ok_or(STILL_RUNNING)?;
    let owner = match running(&dir)? {
        Some(owner) => owner,
        None => launch_host(&dir, &pinned, record, deadline)?,
    };
    while Instant::now() < deadline {
        if !alive(&owner)? {
            return Err(format!(
                "Official DeepSeek host failed to start. Private log: {}",
                dir.join("host.log").display()
            ));
        }
        // Only a ping may be retried. A previous launcher may have exited
        // while Node was still loading the native profile and the watcher.
        let end = deadline.min(Instant::now() + Duration::from_millis(750));
        if let Ok(ping) = exchange(&dir, "ping", json!({}), end, 64 << 10) {
            if !compatible_adapter(&ping) {
                return Err(INCOMPATIBLE.into());
            }
            return Ok(());
        }
        std::thread::sleep(
            Duration::from_millis(40).min(deadline.saturating_duration_since(Instant::now())),
        );
    }
    Err(STILL_RUNNING.into())
}

/// The detached child receives explicit stdio. Also clear inheritance on
/// the CLI's *original* redirected handles, or a caller waiting for EOF on
/// its command pipes would wait until the entire native host exits.
fn detach_stdio() -> io::Result<()> {
    use windows_sys::Win32::{
        Foundation::{SetHandleInformation, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE},
        Storage::FileSystem::{GetFileType, FILE_TYPE_DISK, FILE_TYPE_PIPE},
        System::Console::{GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE},
    };
    for name in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: these are borrowed process handles. They stay open and
        // usable by the launcher. Command duplicates its own child handles.
        unsafe {
            let handle = GetStdHandle(name);
            if !handle.is_null()
                && handle != INVALID_HANDLE_VALUE
                && matches!(GetFileType(handle), FILE_TYPE_PIPE | FILE_TYPE_DISK)
                && SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) == 0
            {
                return Err(io::Error::last_os_error());
            }
        }
    }
    Ok(())
}

fn launch_host(dir: &Path, pinned: &Directory, record: &Value, deadline: Instant) -> Result<Owner> {
    // Refuse to adopt or restart any live legacy PID without birth evidence.
    if let Some(file) = pinned.read_private_optional("host.pid")? {
        let mut raw = String::new();
        file.take(32)
            .read_to_string(&mut raw)
            .map_err(|_| UNKNOWN)?;
        let pid = raw.trim().parse::<u32>().map_err(|_| UNKNOWN)?;
        if !platform::process_start_time(pid).is_some_and(|s| s.is_empty()) {
            return Err(UNKNOWN.into());
        }
    }
    let recommended = REVIEWED_VERSIONS.last().expect("reviewed harness version");
    let missing = || {
        format!(
            "Install the reviewed official @deepseek-ai/dsh@{recommended} harness and Node.js. See docs/installation.md#agents"
        )
    };
    let mut command = platform::agent_command(&["dsh".into()]).map_err(|_| missing())?;
    let mut version = Command::new(command.get_program());
    version
        .args(command.get_args())
        .arg("--version")
        .current_dir(home())
        .env("DSH_HOME", string(record, "agent_home"));
    let (status, out, _) = platform::run_bounded(&mut version, [4096, 4096], deadline, &|| false)
        .map_err(|_| missing())?;
    if !status.success() || !reviewed_harness_version(String::from_utf8_lossy(&out).trim()) {
        return Err(missing());
    }
    // The host inherits the log handle. Deny a second writer even if the
    // launcher dies between spawning Node and publishing its birth record.
    if pinned.read_private_optional("host.log")?.is_none() {
        pinned.write_new("host.log", &[])?;
    }
    let log = platform::no_follow(
        OpenOptions::new()
            .read(true)
            .write(true)
            .truncate(false)
            .share_mode(FILE_SHARE_READ),
    )
    .open(dir.join("host.log"))
    .map_err(|_| STILL_RUNNING)?;
    if !platform::verify_private_file(&log).map_err(|_| PRIVATE)? {
        return Err(PRIVATE.into());
    }
    log.set_len(0).map_err(|_| PRIVATE)?;
    let script = dir.join("hgs-bridge.mjs");
    let overlay = dir.join("hgs.patch.json");
    pinned.replace_file("command-guard.mjs", COMMAND_GUARD.as_bytes())?;
    pinned.replace_file("hgs-bridge.mjs", BRIDGE.as_bytes())?;
    let config = bridge_config(dir, agent_hint::for_account("native-dsh"));
    pinned.replace_file(
        "hgs.patch.json",
        json!([{"insert":[{"id":"hgs-native-dsh","name":script,"config":config}]}])
            .to_string()
            .as_bytes(),
    )?;
    command.args(["--profile", "hgs"]);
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
        .current_dir(home())
        .stdin(Stdio::null())
        .stdout(log.try_clone().map_err(|e| e.to_string())?)
        .stderr(log);
    for name in crate::state::backend::host::SESSION_CONTEXT
        .iter()
        .chain(&["HGS_TERMINAL_NAME", "HGS_DSH_CALL_TOKEN"])
    {
        command.env_remove(name);
    }
    command.env("HGS_AGENT", "dsh");
    remaining(deadline).map_err(|_| STILL_RUNNING)?;
    detach_stdio().map_err(|e| e.to_string())?;
    let child = platform::spawn_detached(&mut command).map_err(|e| e.to_string())?;
    let pid = child.id();
    let birth = platform::process_start_time(pid)
        .filter(|s| !s.is_empty())
        .ok_or(UNKNOWN)?;
    let owner = Owner { pid, birth };
    pinned.replace_file(OWNER, &serde_json::to_vec(&owner).map_err(|_| UNKNOWN)?)?;
    Ok(owner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::pipe;
    use std::{io::BufRead, thread};

    fn owner() -> Owner {
        let pid = std::process::id();
        Owner {
            pid,
            birth: platform::process_start_time(pid).unwrap(),
        }
    }

    fn fixture(owner: &Owner) -> (tempfile::TempDir, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("host");
        fsx::ensure_private_dir(&dir).unwrap();
        private(&dir)
            .unwrap()
            .replace_file(OWNER, &serde_json::to_vec(owner).unwrap())
            .unwrap();
        (temp, dir)
    }

    fn notice(dir: &Path) -> Option<String> {
        fs::read_dir(dir)
            .unwrap()
            .filter_map(|entry| {
                let name = entry.ok()?.file_name();
                Some(name.to_str()?.strip_prefix("call-")?.to_owned())
            })
            .next()
    }

    fn respond(
        dir: &Path,
        work: impl FnOnce(PipeStream, String) + Send + 'static,
    ) -> thread::JoinHandle<()> {
        let dir = dir.to_owned();
        thread::spawn(move || {
            let stop = Instant::now() + Duration::from_secs(8);
            let nonce = loop {
                if let Some(nonce) = notice(&dir) {
                    break nonce;
                }
                assert!(Instant::now() < stop, "missing private notice");
                thread::sleep(Duration::from_millis(5));
            };
            let name = format!(r"\\.\pipe\hgs-dsh-{:x}", Sha256::digest(nonce.as_bytes()));
            let client = pipe::connect(&name, stop).unwrap();
            client
                .set_read_timeout(Some(Duration::from_secs(4)))
                .unwrap();
            work(client, nonce)
        })
    }

    #[test]
    fn new_windows_start_locks_belong_to_the_user_and_aliases_are_refused() {
        let (_temp, dir) = fixture(&owner());
        let pinned = private(&dir).unwrap();
        let first = pinned.open_private_lock("start.lock").unwrap();
        assert!(platform::verify_private_file(&first).unwrap());
        let second = pinned.open_private_lock("start.lock").unwrap();
        assert_eq!(
            platform::FileIdentity::of(&first).unwrap(),
            platform::FileIdentity::of(&second).unwrap()
        );
        drop((first, second, pinned));
        // Creating a hard link requires deletion sharing on the parent,
        // which the pinned directory deliberately denies.
        fs::hard_link(dir.join("start.lock"), dir.join("other.lock")).unwrap();
        assert!(private(&dir)
            .unwrap()
            .open_private_lock("start.lock")
            .is_err());
    }

    #[test]
    fn only_a_matching_birth_and_authorized_peer_receive_the_request() {
        let (_temp, dir) = fixture(&owner());
        let client = respond(&dir, |mut client, nonce| {
            client.write_all(&[1]).unwrap();
            let mut line = String::new();
            io::BufReader::new(&client).read_line(&mut line).unwrap();
            assert!(line.ends_with('\n'));
            assert_eq!(
                serde_json::from_str::<Value>(&line).unwrap(),
                json!({"method":"send","params":{"text":"a\nb"},"nonce":nonce})
            );
            client.write_all(b"{\"ok\":true,\"value\":42}\n").unwrap();
        });
        let value = exchange(
            &dir,
            "send",
            json!({"text":"a\nb"}),
            Instant::now() + Duration::from_secs(4),
            1024,
        )
        .unwrap();
        client.join().unwrap();
        assert_eq!(value, 42);
        assert!(notice(&dir).is_none());

        let (_other, stale) = fixture(&Owner {
            birth: "1".into(),
            ..owner()
        });
        let error = exchange(
            &stale,
            "send",
            json!({}),
            Instant::now() + Duration::from_secs(4),
            1024,
        )
        .unwrap_err();
        assert_eq!(error, HOST_UNAVAILABLE);
        assert!(notice(&stale).is_none());
    }

    #[test]
    fn changing_the_owner_during_the_handshake_discloses_no_request() {
        let (_temp, dir) = fixture(&owner());
        let target = dir.clone();
        let client = respond(&dir, move |mut client, _| {
            let changed = Owner {
                birth: "1".into(),
                ..owner()
            };
            private(&target)
                .unwrap()
                .replace_file(OWNER, &serde_json::to_vec(&changed).unwrap())
                .unwrap();
            client.write_all(&[1]).unwrap();
            let received = client.read(&mut [0]);
            assert!(!matches!(received, Ok(1)));
        });
        let result = exchange(
            &dir,
            "send",
            json!({}),
            Instant::now() + Duration::from_secs(4),
            1024,
        );
        client.join().unwrap();
        assert_eq!(result.unwrap_err(), UNKNOWN);
    }

    #[test]
    fn accept_expires_and_an_incomplete_host_record_never_authorizes_a_new_start() {
        let (_temp, dir) = fixture(&owner());
        let deadline = Instant::now() + Duration::from_millis(100);
        assert_eq!(
            exchange(&dir, "ping", json!({}), deadline, 1024).unwrap_err(),
            HOST_UNAVAILABLE
        );
        assert!(Instant::now() < deadline + Duration::from_secs(2));
        assert!(notice(&dir).is_none());
        private(&dir)
            .unwrap()
            .replace_file(OWNER, br#"{"pid":1}"#)
            .unwrap();
        assert_eq!(running(&dir).unwrap_err(), UNKNOWN);
    }

    #[test]
    fn a_lost_or_oversized_reply_is_uncertain_only_after_a_possible_submission() {
        for (method, reply) in [
            ("send", b"".as_slice()),
            ("send", b"{\"ok\":true}"),
            ("send", b"{\"ok\":true,\"value\":1234567890123456789}\n"),
            ("send", b"{}\n"),
            (PREPARE_FILES_RPC, b""),
        ] {
            let (_temp, dir) = fixture(&owner());
            let client = respond(&dir, move |mut client, _| {
                client.write_all(&[1]).unwrap();
                let mut line = String::new();
                io::BufReader::new(&client).read_line(&mut line).unwrap();
                assert!(line.ends_with('\n'));
                client.write_all(reply).unwrap();
            });
            let error = exchange(
                &dir,
                method,
                json!({}),
                Instant::now() + Duration::from_secs(4),
                32,
            )
            .unwrap_err();
            client.join().unwrap();
            if method == PREPARE_FILES_RPC {
                assert_eq!(error, FILE_PREPARATION_UNCONFIRMED);
            } else {
                assert!(delivery_uncertain(&error), "{error}");
            }
        }
    }

    #[test]
    fn a_stalled_writer_or_reader_cannot_hold_an_rpc_past_its_deadline() {
        for send_body in [true, false] {
            let (_temp, dir) = fixture(&owner());
            let client = respond(&dir, move |mut client, _| {
                client.write_all(&[1]).unwrap();
                if !send_body {
                    let mut line = String::new();
                    io::BufReader::new(&client).read_line(&mut line).unwrap();
                    assert!(line.ends_with('\n'));
                }
                thread::sleep(Duration::from_secs(2));
                drop(client);
            });
            let params = if send_body {
                json!({"text":"x".repeat(4 << 20)})
            } else {
                json!({})
            };
            let deadline = Instant::now() + Duration::from_secs(1);
            let error = exchange(&dir, "send", params, deadline, 32).unwrap_err();
            assert!(Instant::now() < deadline + Duration::from_millis(900));
            if send_body {
                assert!(error.starts_with(INCOMPLETE), "{error}");
            } else {
                assert!(delivery_uncertain(&error), "{error}");
            }
            client.join().unwrap();
        }
    }
}
