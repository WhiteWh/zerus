//! History-free hints for previously used, unmarked native conversations.
//! The shared service receives only plugin plumbing. Every model request reads
//! one decided binding under writer locks, with bounded re-observation only
//! for temporary contention; environment is no grant.
use super::*;

const PLUGIN: &str = "zerus.agent-hint.context";
const VERSION: (u64, u64, u64) = (2, 2, 7);
const ADVISOR_VERSION: (u64, u64, u64) = (2, 4, 2);
const REVISION: u64 = 1;
const PACKAGE: &str =
    r#"{"type":"module","name":"zerus-agent-hint-context","exports":{"./server":"./index.js"}}"#;
mod prune;

fn directory() -> PathBuf {
    root().join("opencode/context-hint")
}
fn service_path() -> PathBuf {
    directory().join("service.json")
}
fn index_path(conversation: &str) -> PathBuf {
    directory().join("bindings").join(format!(
        "{:x}.json",
        Sha256::digest(conversation.as_bytes())
    ))
}
fn read(path: &Path, bytes: u64) -> Option<Value> {
    let text = labels::read_file(path, bytes).ok()??;
    serde_json::from_slice(&text).ok()
}
fn birth(pid: u32) -> Option<String> {
    crate::platform::process_identity(pid).map(|identity| identity.birth)
}
/// The plugin's original execFile timeout stays 750 ms. Leave room for
/// process startup and the one JSON reply; never renew this helper deadline.
const CALLBACK_BUDGET: Duration = Duration::from_millis(500);

#[derive(Debug)]
enum LockFailure {
    Contended,
    Unavailable,
}

fn existing_lock(path: &Path) -> std::result::Result<fs::File, LockFailure> {
    // A callback must not create state or run writer recovery. Only the
    // lock operation's explicit contention error permits another observation.
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .map_err(|_| LockFailure::Unavailable)?;
    fs2::FileExt::try_lock_exclusive(&file).map_err(|error| {
        if error
            .raw_os_error()
            .is_some_and(|code| fs2::lock_contended_error().raw_os_error() == Some(code))
        {
            LockFailure::Contended
        } else {
            LockFailure::Unavailable
        }
    })?;
    Ok(file)
}

fn callback_locks(deadline: Instant) -> Option<(fs::File, fs::File)> {
    loop {
        let remaining = deadline.checked_duration_since(Instant::now())?;
        let attempt = (|| {
            let writer = existing_lock(&root().join(".lock"))?;
            let bindings = existing_lock(&bindings_lock())?;
            Ok((writer, bindings))
        })();
        match attempt {
            Ok(locks) => return Some(locks),
            Err(LockFailure::Contended) => {
                // Any partial hold was dropped by the failed attempt before
                // waiting. No binding, registration or identity was read yet.
                std::thread::sleep(Duration::from_millis(5).min(remaining));
            }
            Err(LockFailure::Unavailable) => return None,
        }
    }
}

/// Prepared only on the existing cold-start path. A unique source directory
/// keeps an upgrade from hot-reloading a plugin inside an already live host.
pub(super) struct Overlay {
    nonce: String,
    folder: PathBuf,
    pub content: String,
}
pub(super) fn overlay() -> Option<Overlay> {
    if !service::version_at_least(&catalog::installed_version()?, VERSION) {
        return None;
    }
    let nonce = uuid::Uuid::new_v4().to_string();
    let state = absolute_root().ok()?;
    // Called under service-start.lock, before preparing another launch.
    if !prune::before_start(&state) {
        return None;
    }
    let folder = state.join("opencode/context-hint/plugins").join(&nonce);
    let hgs = std::env::current_exe().ok()?;
    private_dir(folder.parent()?).ok()?;
    // Reserve a new folder, so failed preparation can remove only this call's
    // files. A failed spawn/connect leaves a complete asset for the next sweep.
    fs::DirBuilder::new().create(&folder).ok()?;
    if crate::platform::restrict_dir(&folder).is_err() {
        let _ = fs::remove_dir(&folder);
        return None;
    }
    let prepared = (|| {
        atomic(
            &folder.join("owner.json"),
            &json!({"revision":2,"nonce":nonce,"launch":"prepared",
                "sha256":format!("{:x}",Sha256::digest(include_bytes!("context_plugin.js")))
            })
            .to_string(),
        )
        .ok()?;
        atomic(&folder.join("index.js"), include_str!("context_plugin.js")).ok()?;
        atomic(&folder.join("package.json"), PACKAGE).ok()?;
        let content = json!({"plugins":[{"package":folder,"options":{
            "hgs":hgs,"state":state,"nonce":nonce
        }}]})
        .to_string();
        Some(Overlay {
            nonce,
            folder: folder.clone(),
            content,
        })
    })();
    if prepared.is_none() {
        for name in ["owner.json", "index.js", "package.json"] {
            let _ = fs::remove_file(folder.join(name));
        }
        let _ = fs::remove_dir(folder);
    }
    prepared
}
pub(super) fn starting(overlay: &Overlay) -> bool {
    let path = overlay.folder.join("owner.json");
    let Some(mut owner) = read(&path, 16384).filter(|v| {
        v["revision"] == 2
            && v["nonce"] == overlay.nonce
            && v["launch"] == "prepared"
            && v.get("service").is_none()
    }) else {
        return false;
    };
    owner["launch"] = json!("starting");
    // Failure omits the overlay; no child may launch while its durable owner
    // still claims to be unused. An uncertain start remains keep forever.
    atomic(&path, &owner.to_string()).is_ok()
}
pub(super) fn spawn_failed(overlay: &Overlay) {
    let path = overlay.folder.join("owner.json");
    if let Some(mut owner) = read(&path, 16384).filter(|v| {
        v["revision"] == 2
            && v["nonce"] == overlay.nonce
            && v["launch"] == "starting"
            && v.get("service").is_none()
    }) {
        // Command::spawn returned an exec/setup error: target code never ran.
        owner["launch"] = json!("prepared");
        let _ = atomic(&path, &owner.to_string());
    }
}
fn pin_service(reg: &service::Registration, overlay: &Overlay) {
    let Some(mut pin) = prune::service_pin(reg.pid, &overlay.content) else {
        return;
    };
    pin["id"] = json!(reg.id);
    let path = overlay.folder.join("owner.json");
    if let Some(mut owner) = read(&path, 16384).filter(|v| {
        v["revision"] == 2
            && v["nonce"] == overlay.nonce
            && v["launch"] == "starting"
            && v.get("service").is_none()
    }) {
        owner["service"] = pin;
        owner["launch"] = json!("bound");
        let _ = atomic(&path, &owner.to_string());
    }
}
pub(super) fn observe(overlay: &Overlay) {
    if let service::RegistrationRead::Present(reg) =
        service::read_registration_at(&service::registration_path())
    {
        pin_service(&reg, overlay);
    }
}
pub(super) fn started(service: &service::Service, overlay: &Overlay) {
    pin_service(&service.reg, overlay);
    if let Some(birth) = birth(service.reg.pid) {
        let _ = atomic(
            &service_path(),
            &json!({"nonce":overlay.nonce,"pid":service.reg.pid,
            "birth":birth,"id":service.reg.id,"home":config_home(),
            "registration":service::registration_path(),"advisor_tool":true})
            .to_string(),
        );
    }
}
fn owned(service: &service::Registration, marker: &Value) -> bool {
    marker["id"] == service.id
        && marker["pid"] == service.pid
        && marker["home"] == config_home().to_string_lossy().as_ref()
        && marker["registration"] == service::registration_path().to_string_lossy().as_ref()
        && birth(service.pid).is_some_and(|b| marker["birth"] == b)
        && marker["nonce"]
            .as_str()
            .is_some_and(|n| uuid::Uuid::parse_str(n).is_ok())
}

fn advisor_service(service: &service::Registration, marker: &Value) -> bool {
    cfg!(any(target_os = "linux", target_os = "macos"))
        && marker["advisor_tool"] == true
        && service::version_at_least(&service.version, ADVISOR_VERSION)
}

pub(in crate::state) fn advisor_ready(record: &Value) -> bool {
    let Some(marker) = read(&service_path(), 16384) else { return false };
    let Some(pid) = marker["pid"].as_u64() else { return false };
    model_record(string(&marker, "nonce"), &pid.to_string(),
        string(record, "cwd"), string(record, "conversation_id"))
        .is_some_and(|route| route.advisor && route.record["session_id"] == record["session_id"]
            && route.record["run_id"] == record["run_id"])
}
fn ready(service: &service::Service, marker: &Value, cwd: &str) -> bool {
    let deadline = Instant::now() + Duration::from_secs(2);
    let query = format!(
        "/api/plugin?location%5Bdirectory%5D={}",
        catalog::encode(cwd)
    );
    // overlay() creates the source under this canonical root. A configured
    // state alias must not make the same active source look unavailable.
    let Ok(state) = absolute_root() else {
        return false;
    };
    let expected = state
        .join("opencode/context-hint/plugins")
        .join(string(marker, "nonce"));
    // A cold service announces its HTTP endpoint before a location finishes
    // activating plugins. Observe the exact active source within one bounded
    // readiness window; never restart a host or treat a partial list as ready.
    while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
        if let Ok(v) = service.call_within("GET", &query, None, remaining) {
            if let Some(plugin) = v["data"].as_array().and_then(|plugins| {
                plugins.iter().find(|p| {
                    p["id"] == PLUGIN
                        && p["source"]["type"] == "local"
                        && p["source"]["path"] == expected.to_string_lossy().as_ref()
                })
            }) {
                if plugin["state"]["status"] == "active" && plugin["features"]["server"] == true {
                    return Instant::now() < deadline;
                }
                if plugin["state"]["status"] == "failed" {
                    return false;
                }
            }
        }
        if let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
            std::thread::sleep(Duration::from_millis(25).min(remaining));
        }
    }
    false
}

/// This index is a fixed route to one authoritative record, never an authority
/// of its own. A failed/missing update leaves a stale digest and omits the hint.
pub(super) fn note(record: &Value) {
    if !native_id(string(record, "conversation_id"), "ses_")
        || !session_id::canonical(string(record, "session_id"))
        || record["service"] != "opencode2"
        || record["creation_pending"] == true
        || record["rename_shadow"] == true
        || !string(record, "archive_id").is_empty()
    {
        return;
    }
    let path = index_path(string(record, "conversation_id"));
    let previous = read(&path, 16384);
    // Two decided bindings must not silently replace each other's policy for
    // one native conversation. Retain ambiguity rather than choose a winner.
    let ambiguous = previous.as_ref().map_or_else(
        || {
            fs::symlink_metadata(&path)
                .map_or_else(|e| e.kind() != std::io::ErrorKind::NotFound, |_| true)
        },
        |old| old["ambiguous"] == true || old["session_id"] != record["session_id"],
    );
    let route = json!({"name":record["name"],"session_id":record["session_id"],"ambiguous":ambiguous,
        "id_layout":storage::in_id_layout(record),
        "digest":format!("{:x}",Sha256::digest(record.to_string().as_bytes()))});
    let _ = atomic(&path, &route.to_string());
}

pub(super) fn forget(record: &Value) {
    let conversation = string(record, "conversation_id");
    if !native_id(conversation, "ses_") || !session_id::canonical(string(record, "session_id")) {
        return;
    }
    let path = index_path(conversation);
    // Called after removal under the provider writer. Conflicts stay blocked
    // until a complete bounded check proves no holder remains. A bound/error
    // retains the tombstone, never electing another holder as the winner.
    if read(&path, 16384).is_some_and(|old| {
        if old["ambiguous"] == true {
            no_bindings(conversation) == Some(true)
        } else {
            old["session_id"] == record["session_id"]
        }
    }) {
        let _ = archive::remove_synced(&path);
    }
}

fn no_bindings(conversation: &str) -> Option<bool> {
    let until = Instant::now() + Duration::from_millis(25);
    let mut count = 0;
    let mut remaining = 1u64 << 20;
    for name in ["bindings", "sessions"] {
        let entries = match fs::read_dir(root().join("opencode").join(name)) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => return None,
        };
        for entry in entries {
            count += 1;
            if count > 64 || Instant::now() >= until {
                return None;
            }
            let path = entry.ok()?.path();
            if path.extension().is_none_or(|s| s != "json") {
                continue;
            }
            let bytes = labels::read_file(&path, remaining).ok()??;
            remaining = remaining.checked_sub(bytes.len() as u64)?;
            let binding: Value = serde_json::from_slice(&bytes).ok()?;
            let native = binding["conversation_id"].as_str()?;
            if native == conversation {
                return Some(false);
            }
        }
    }
    (Instant::now() < until).then_some(true)
}

/// Called only after the normal launch/resume verified the exact native
/// session under the writer and provider locks. Never migrate retained entries.
pub(super) fn configure(service: &service::Service, record: &mut Value) {
    if record.get("agent_hint").is_some() {
        return;
    }
    let enabled = agent_hint::for_account("native-opencode").is_some();
    let marker = read(&service_path(), 16384);
    let mut mark = json!({"revision":REVISION,"enabled":false,"state":"off"});
    if enabled {
        let ready = marker
            .as_ref()
            .filter(|m| owned(&service.reg, m))
            .filter(|m| ready(service, m, string(record, "cwd")));
        if let Some(marker) = ready {
            mark = json!({"revision":REVISION,"enabled":true,"state":"ready",
                "run_id":record["run_id"],"conversation_id":record["conversation_id"],"cwd":record["cwd"],
                "service_id":service.reg.id,"nonce":marker["nonce"]});
        } else {
            mark["state"] = json!("unavailable");
            mark["reason"] = json!("This OpenCode service has no ready Zerus context plugin; the optional coordination hint is omitted");
            eprintln!("hgs: {}", mark["reason"].as_str().unwrap());
        }
    }
    record["agent_hint_context"] = mark;
    let _ = save(record);
}

fn admitted(record: &Value, marker: &Value, nonce: &str, cwd: &str, conversation: &str) -> bool {
    let m = &record["agent_hint_context"];
    core_admitted(record, cwd, conversation)
        && record.get("agent_hint").is_none()
        && m["revision"] == REVISION
        && m["enabled"] == true
        && m["state"] == "ready"
        && m["run_id"] == record["run_id"]
        && m["conversation_id"] == conversation
        && m["cwd"] == cwd
        && m["service_id"] == marker["id"]
        && m["nonce"] == nonce
}

fn core_admitted(record: &Value, cwd: &str, conversation: &str) -> bool {
    record["backend"] == "opencode"
        && record["agent"] == "opencode"
        && record["service"] == "opencode2"
        && (record["creation_pending"].is_null() || record["creation_pending"] == false)
        && (record["archive_id"].is_null() || record["archive_id"] == "")
        && (record["rename_shadow"].is_null() || record["rename_shadow"] == false)
        && !string(record, "run_id").is_empty()
        && record["conversation_id"] == conversation
        && record["cwd"] == cwd
        && record["agent_home"] == config_home().to_string_lossy().as_ref()
}

/// Internal bounded read-only helper. Called before ordinary CLI/config/job
/// dispatch. Temporary lock contention is re-observed within one budget;
/// other failures, stale records and exhausted contention emit no context.
pub(crate) fn lookup(args: &[String]) -> (Option<&'static str>, Option<String>) {
    let [nonce, pid, cwd, conversation] = args else {
        return (None, None);
    };
    let Some(route) = model_record(nonce, pid, cwd, conversation) else {
        return (None, None);
    };
    let advisor = if route.advisor {
        crate::tasks::advisor::opencode_context(&root(), &route.record)
    } else {
        None
    };
    (route.static_hint, advisor)
}

pub(super) struct ModelRoute {
    pub record: Value,
    pub advisor: bool,
    static_hint: Option<&'static str>,
}

pub(super) fn model_record(nonce: &str, pid: &str, cwd: &str, conversation: &str) -> Option<ModelRoute> {
    if pid.len() > 10
        || nonce.len() > 64
        || uuid::Uuid::parse_str(nonce).is_err()
        || cwd.len() > 16384
        || !Path::new(cwd).is_absolute()
        || !native_id(conversation, "ses_")
    {
        return None;
    }
    let pid = pid.parse::<u32>().ok()?;
    let deadline = Instant::now() + CALLBACK_BUDGET;
    let (_writer, _bindings) = callback_locks(deadline)?;
    let marker = read(&service_path(), 16384)?;
    let service::RegistrationRead::Present(reg) =
        service::read_registration_at(&service::registration_path())
    else {
        return None;
    };
    if reg.pid != pid || marker["nonce"] != *nonce || !owned(&reg, &marker) {
        return None;
    }
    let route = read(&index_path(conversation), 16384)?;
    if route["ambiguous"] != false {
        return None;
    }
    let record = if route["id_layout"] == true {
        PROVIDER.read_id(string(&route, "session_id")).ok()?
    } else if route["id_layout"] == false {
        PROVIDER.read_label(string(&route, "name")).ok()?
    } else {
        return None;
    };
    if route["digest"] != format!("{:x}", Sha256::digest(record.to_string().as_bytes()))
        || !core_admitted(&record, cwd, conversation)
    {
        return None;
    }
    // Exclude native children even if somebody adopted one as a main binding.
    let advisor = advisor_service(&reg, &marker);
    let service = service::Service { reg, manual_compact: false, desktop_outbox: false };
    let native = service
        .call_within(
            "GET",
            &session_path(&record, ""),
            None,
            deadline
                .checked_duration_since(Instant::now())?
                .min(Duration::from_millis(250)),
        )
        .ok()?;
    let native = exact_session(&record, native).ok()?;
    if !native["parentID"].is_null() {
        return None;
    }
    // A provider move or an old run's retained native metadata cannot grant a
    // different current run. Migrated sessions may have no Zerus metadata.
    if !native["metadata"]["zerus"]["run_id"].is_null()
        && native["metadata"]["zerus"]["run_id"] != record["run_id"]
    {
        return None;
    }
    birth(pid).filter(|b| marker["birth"] == *b)?;
    let static_hint = admitted(&record, &marker, nonce, cwd, conversation).then_some(agent_hint::HINT);
    (Instant::now() < deadline).then_some(ModelRoute { record, advisor, static_hint })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn readiness_matches_the_overlay_through_a_symlinked_state_parent() {
        readiness_alias(0);
    }

    #[cfg(unix)]
    #[test]
    fn readiness_accepts_a_cold_activation_slower_than_one_poll_inside_two_seconds() {
        readiness_alias(400);
    }

    #[cfg(unix)]
    fn readiness_alias(delay_ms: u64) {
        private_child(
            "state::opencode::context_hint::tests::readiness_alias_child",
            delay_ms,
        );
    }

    #[cfg(unix)]
    fn private_child(test: &str, delay_ms: u64) {
        use std::process::{Command, Stdio};
        let temp = tempfile::tempdir().unwrap();
        let physical = temp.path().join("physical");
        fs::create_dir_all(physical.join("state")).unwrap();
        let alias = temp.path().join("alias");
        std::os::unix::fs::symlink(&physical, &alias).unwrap();
        let output = temp.path().join("child.log");
        let log = fs::File::create(&output).unwrap();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "--ignored", test])
            .env("HGS_STATE_DIR", alias.join("state"))
            .env("OPENCODE_CONFIG_DIR", temp.path().join("native-config"))
            .env("XDG_STATE_HOME", temp.path().join("native-state"))
            .env("ZERUS_OPENCODE_ALIAS_CHILD", "1")
            .env("ZERUS_OPENCODE_READY_DELAY_MS", delay_ms.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::from(log.try_clone().unwrap()))
            .stderr(Stdio::from(log))
            .spawn()
            .unwrap();
        let end = Instant::now() + Duration::from_secs(15);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if Instant::now() >= end {
                child.kill().unwrap();
                let _ = child.wait();
                panic!("The private alias readiness child did not finish");
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        let mut detail = String::new();
        std::io::Read::read_to_string(
            &mut std::io::Read::take(fs::File::open(output).unwrap(), 32768),
            &mut detail,
        )
        .unwrap();
        assert!(status.success(), "{detail}");
    }

    #[cfg(unix)]
    #[test]
    #[ignore = "private environment child, run by readiness_matches_the_overlay_through_a_symlinked_state_parent"]
    fn readiness_alias_child() {
        use std::io::{BufRead, Write};
        assert_eq!(
            std::env::var("ZERUS_OPENCODE_ALIAS_CHILD").as_deref(),
            Ok("1")
        );
        let nonce = uuid::Uuid::new_v4().to_string();
        let physical = absolute_root().unwrap();
        assert_ne!(root(), physical);
        let source = physical.join("opencode/context-hint/plugins").join(&nonce);
        fs::create_dir_all(&source).unwrap();
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let worker = std::thread::spawn(move || {
            let end = Instant::now() + Duration::from_secs(5);
            let mut peer = loop {
                match listener.accept() {
                    Ok((peer, _)) => break peer,
                    Err(error)
                        if error.kind() == std::io::ErrorKind::WouldBlock
                            && Instant::now() < end =>
                    {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    other => panic!("Private plugin query did not arrive: {other:?}"),
                }
            };
            // BSD sockets inherit O_NONBLOCK from the listener on accept
            // (Linux does not); the timed reads below need a blocking peer.
            peer.set_nonblocking(false).unwrap();
            peer.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            peer.set_write_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut reader = std::io::BufReader::new(std::io::Read::take(&mut peer, 8192));
            let mut bytes = 0;
            loop {
                let mut line = String::new();
                let read = reader.read_line(&mut line).unwrap();
                bytes += read;
                assert!(read > 0 && bytes <= 8192);
                if line == "\r\n" {
                    break;
                }
            }
            let delay: u64 = std::env::var("ZERUS_OPENCODE_READY_DELAY_MS")
                .unwrap()
                .parse()
                .unwrap();
            std::thread::sleep(Duration::from_millis(delay));
            let body = json!({"data":[{"id":PLUGIN,"source":{"type":"local","path":source},
                "state":{"status":"active"},"features":{"server":true}}]})
            .to_string();
            if let Err(error) = write!(
                peer,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            ) {
                // The RED parent may close its short poll before activation.
                // The decision assertion below, not that expected disconnect,
                // must identify a readiness failure.
                assert!(
                    delay > 0
                        && matches!(
                            error.kind(),
                            io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset
                        ),
                    "{error}"
                );
            }
        });
        let service = service::Service {
            manual_compact: false,
            desktop_outbox: false,
            reg: service::Registration {
                id: "private-alias-fixture".into(),
                version: "2.2.7".into(),
                port,
                pid: std::process::id(),
                password: None,
            },
        };
        let active = ready(&service, &json!({"nonce":nonce}), "/example");
        worker.join().unwrap();
        assert!(
            active,
            "The active canonical overlay must match through the state alias"
        );
    }

    #[cfg(unix)]
    #[test]
    fn lookup_reobserves_transient_sender_contention_without_caching_identity() {
        private_child(
            "state::opencode::context_hint::tests::lookup_contention_child",
            0,
        );
    }

    #[cfg(unix)]
    #[test]
    #[ignore = "private environment child, run by lookup_reobserves_transient_sender_contention_without_caching_identity"]
    fn lookup_contention_child() {
        use std::io::{BufRead, Write};
        use std::sync::{mpsc, Arc, Barrier};
        assert_eq!(
            std::env::var("ZERUS_OPENCODE_ALIAS_CHILD").as_deref(),
            Ok("1")
        );
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let conversation = "ses_private_contention";
        let cwd = "/example";
        let (stop, stopping) = mpsc::channel();
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = calls.clone();
        let server = std::thread::spawn(move || {
            let until = Instant::now() + Duration::from_secs(10);
            while matches!(stopping.try_recv(), Err(mpsc::TryRecvError::Empty))
                && Instant::now() < until
            {
                let mut peer = match listener.accept() {
                    Ok((peer, _)) => peer,
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(1));
                        continue;
                    }
                    Err(e) => panic!("private native read: {e}"),
                };
                peer.set_nonblocking(false).unwrap();
                peer.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
                peer.set_write_timeout(Some(Duration::from_secs(1)))
                    .unwrap();
                let mut input = std::io::BufReader::new(std::io::Read::take(&mut peer, 8192));
                let mut line = String::new();
                input.read_line(&mut line).unwrap();
                assert_eq!(
                    line,
                    format!("GET /api/session/{conversation} HTTP/1.1\r\n")
                );
                loop {
                    line.clear();
                    assert!(input.read_line(&mut line).unwrap() > 0);
                    if line == "\r\n" {
                        break;
                    }
                }
                counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let body =
                    json!({"data":{"id":conversation,"location":{"directory":cwd}}}).to_string();
                write!(
                    peer,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                )
                .unwrap();
            }
        });
        let pid = std::process::id();
        let nonce = uuid::Uuid::new_v4().to_string();
        atomic(&service::registration_path(), &json!({"id":"private-service","pid":pid,"version":"2.2.7","url":format!("http://127.0.0.1:{port}")}).to_string()).unwrap();
        atomic(&service_path(), &json!({"nonce":nonce,"pid":pid,"birth":birth(pid).unwrap(),"id":"private-service","home":config_home(),"registration":service::registration_path()}).to_string()).unwrap();
        let mut record = json!({"name":"opencode/private/contention","backend":"opencode","agent":"opencode","service":"opencode2","run_id":"private-run","conversation_id":conversation,"cwd":cwd,"agent_home":config_home(),"session_id":uuid::Uuid::new_v4().to_string(),
            "agent_hint_context":{"revision":REVISION,"enabled":true,"state":"ready","run_id":"private-run","conversation_id":conversation,"cwd":cwd,"service_id":"private-service","nonce":nonce}});
        save(&mut record).unwrap();
        let locks = [root().join(".lock"), bindings_lock()];
        for path in &locks {
            fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .open(path)
                .unwrap();
        }
        let args = vec![nonce, pid.to_string(), cwd.into(), conversation.into()];
        assert_eq!(
            lookup(&args).0,
            Some(agent_hint::HINT),
            "the uncontended fixture must be valid"
        );
        for path in &locks {
            let held = fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(path)
                .unwrap();
            fs2::FileExt::lock_exclusive(&held).unwrap();
            let entered = Arc::new(Barrier::new(2));
            let ready = entered.clone();
            let original = args.clone();
            let (finished, result) = mpsc::channel();
            let worker = std::thread::spawn(move || {
                ready.wait();
                finished.send(lookup(&original)).unwrap();
            });
            entered.wait();
            assert!(matches!(result.recv_timeout(Duration::from_millis(75)), Err(mpsc::RecvTimeoutError::Timeout)), "temporary sender contention must be re-observed inside the original callback window");
            drop(held);
            assert_eq!(
                result.recv_timeout(Duration::from_millis(650)).unwrap().0,
                Some(agent_hint::HINT)
            );
            worker.join().unwrap();
        }
        // A changed binding while waiting must be read afresh, never accepted
        // from a snapshot taken before the lock became available.
        let held = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(bindings_lock())
            .unwrap();
        fs2::FileExt::lock_exclusive(&held).unwrap();
        let original = args.clone();
        let (finished, result) = mpsc::channel();
        let worker = std::thread::spawn(move || finished.send(lookup(&original)).unwrap());
        assert!(matches!(
            result.recv_timeout(Duration::from_millis(75)),
            Err(mpsc::RecvTimeoutError::Timeout)
        ));
        let path = PROVIDER.label_path(string(&record, "name"));
        let mut changed = record.clone();
        changed["run_id"] = json!("replacement-run");
        atomic(&path, &changed.to_string()).unwrap();
        let before = calls.load(std::sync::atomic::Ordering::SeqCst);
        drop(held);
        assert_eq!(
            result.recv_timeout(Duration::from_millis(650)).unwrap(),
            (None, None)
        );
        worker.join().unwrap();
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), before);
        atomic(&path, &record.to_string()).unwrap();
        assert_eq!(lookup(&args).0, Some(agent_hint::HINT));
        // Long contention still omits within the original 750 ms callback.
        let held = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(bindings_lock())
            .unwrap();
        fs2::FileExt::lock_exclusive(&held).unwrap();
        let before = calls.load(std::sync::atomic::Ordering::SeqCst);
        let started = Instant::now();
        assert_eq!(lookup(&args), (None, None));
        assert!(started.elapsed() < Duration::from_millis(750));
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), before);
        drop(held);
        // Missing locks never become contention, and no helper creates them.
        fs::remove_file(bindings_lock()).unwrap();
        assert_eq!(lookup(&args), (None, None));
        assert!(!bindings_lock().exists());
        stop.send(()).unwrap();
        server.join().unwrap();
    }

    #[test]
    fn exact_decided_context_binding_excludes_stale_off_and_entry_backed_records() {
        let marker = json!({"id":"service"});
        let record = json!({"backend":"opencode","agent":"opencode","service":"opencode2",
            "run_id":"run","conversation_id":"ses_A","cwd":"/example","agent_home":config_home(),
            "agent_hint_context":{"revision":1,"enabled":true,"state":"ready","run_id":"run",
                "conversation_id":"ses_A","cwd":"/example","service_id":"service","nonce":"nonce"}});
        assert!(admitted(&record, &marker, "nonce", "/example", "ses_A"));
        for (field, value) in [
            ("agent_hint", json!({"revision":1})),
            ("creation_pending", json!(true)),
            ("creation_pending", json!("invalid")),
            ("run_id", json!("other")),
            ("cwd", json!("/other")),
            ("conversation_id", json!("ses_other")),
            ("service", json!("other")),
            ("archive_id", json!("archived")),
            ("archive_id", json!(1)),
            ("rename_shadow", json!(true)),
            ("rename_shadow", json!("invalid")),
        ] {
            let mut bad = record.clone();
            bad[field] = value;
            assert!(
                !admitted(&bad, &marker, "nonce", "/example", "ses_A"),
                "{field}"
            );
        }
        for (field, value) in [
            ("enabled", json!(false)),
            ("revision", json!(2)),
            ("state", json!("unavailable")),
            ("run_id", json!("old")),
            ("service_id", json!("other")),
            ("nonce", json!("other")),
        ] {
            let mut bad = record.clone();
            bad["agent_hint_context"][field] = value;
            assert!(
                !admitted(&bad, &marker, "nonce", "/example", "ses_A"),
                "{field}"
            );
        }
    }
}
