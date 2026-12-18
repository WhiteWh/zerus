//! The optional speech service starts a dedicated hgs child with two anonymous
//! pipes. Only this process listens for local requests. No network listener,
//! arbitrary provider command or peer route is exposed to clients.
use super::{validate_request, Config, Error, Result, MAX_REQUEST_BYTES, MAX_RESPONSE_BYTES};
use crate::host::{
    endpoint,
    pipe::{self, PipeListener, PipeStream},
    token,
};
use serde_json::{json, Value};
use std::{
    io::{self, Read, Write},
    path::Path,
    sync::{mpsc, Arc},
    time::{Duration, Instant},
};

const TIMEOUT: Duration = Duration::from_secs(8);
const UNAVAILABLE: &str = "The local Windows speech service is unavailable";

pub(super) fn local_storage(state: &Path) -> bool {
    use std::path::{Component, Prefix};
    use windows_sys::Win32::{
        Storage::FileSystem::GetDriveTypeW,
        System::WindowsProgramming::{DRIVE_FIXED, DRIVE_RAMDISK, DRIVE_REMOVABLE},
    };
    let Some(Component::Prefix(prefix)) = state.components().next() else {
        return false;
    };
    let Prefix::Disk(letter) = prefix.kind() else {
        return false;
    };
    let root = [letter as u16, b':' as u16, b'\\' as u16, 0];
    // SAFETY: root is a NUL-terminated drive root, valid for this call.
    matches!(
        unsafe { GetDriveTypeW(root.as_ptr()) },
        DRIVE_FIXED | DRIVE_REMOVABLE | DRIVE_RAMDISK
    )
}

fn name(state: &Path, create: bool) -> io::Result<String> {
    let path = crate::platform::canonical(state)?;
    let secret = if create {
        endpoint::secret(&path).map_err(io::Error::other)?
    } else {
        endpoint::existing_secret(&path)
            .map_err(io::Error::other)?
            .ok_or(io::ErrorKind::NotFound)?
    };
    let id = endpoint::pipe_name(&token::user_sid()?, &path, &secret);
    Ok(id.replacen(endpoint::PIPE_PREFIX, r"\\.\pipe\hgs-speech-", 1))
}

fn send(mut out: impl Write, data: &[u8]) -> io::Result<()> {
    out.write_all(&(data.len() as u32).to_le_bytes())?;
    out.write_all(data)?;
    out.flush()
}
fn receive(mut input: impl Read, limit: usize) -> io::Result<Vec<u8>> {
    let mut size = [0; 4];
    input.read_exact(&mut size)?;
    let n = u32::from_le_bytes(size) as usize;
    if n == 0 || n > limit {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut data = vec![0; n];
    input.read_exact(&mut data)?;
    Ok(data)
}
fn configure(stream: &PipeStream) -> io::Result<()> {
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))
}
pub(super) fn exchange(path: &Path, bytes: &[u8]) -> Result<Value> {
    let service = || Error::new(1, UNAVAILABLE);
    let state = path.parent().ok_or_else(service)?;
    let _guard = zerus_windows_private::directory(state, false).map_err(|_| service())?;
    let pipe = name(state, false).map_err(|_| service())?;
    let stream =
        pipe::connect(&pipe, Instant::now() + Duration::from_secs(1)).map_err(|_| service())?;
    configure(&stream)?;
    send(&stream, bytes)?;
    let raw = receive(&stream, MAX_RESPONSE_BYTES)?;
    let result: Value = serde_json::from_slice(&raw).map_err(|_| service())?;
    if result["schema"] != 1 {
        return Err(service());
    }
    Ok(result)
}

// Only one request can be outstanding on the service pipes. A timeout ends
// this bridge instead of attributing a late reply to the next request.
pub(super) fn bridge(config: &Config) -> Result<i32> {
    let path = super::socket_path(config)?;
    let state = path.parent().ok_or_else(|| Error::new(1, UNAVAILABLE))?;
    zerus_windows_private::own_new_files()?;
    let _guard = zerus_windows_private::directory(state, true)?;
    let identity = token::Identity::current()?;
    let listener = Arc::new(
        PipeListener::bind(&name(state, true)?, &identity)
            .map_err(|_| Error::new(1, "Cannot reserve the Windows speech service"))?,
    );
    // An elevated Python process may otherwise create SQLite sidecars
    // owned by Administrators. Keep a single pre-created private journal
    // so a crash never prevents receipt recovery under the original SID.
    for filename in ["service.lock", "jobs.sqlite3", "jobs.sqlite3-journal"] {
        zerus_windows_private::open_file(&state.join(filename), true, true)?;
    }
    for suffix in ["-wal", "-shm"] {
        let path = state.join(format!("jobs.sqlite3{suffix}"));
        if path.try_exists()? {
            zerus_windows_private::open_file(&path, false, false)?;
        }
    }
    let (tx, rx) = mpsc::sync_channel(1);
    let cancel = listener.clone();
    std::thread::spawn(move || {
        let mut input = io::stdin().lock();
        while let Ok(response) = receive(&mut input, MAX_RESPONSE_BYTES) {
            if tx.send(response).is_err() {
                break;
            }
        }
        cancel.close();
    });
    let mut output = io::stdout().lock();
    send(
        &mut output,
        json!({"schema":1,"state_dir":state,"config":config.dir.join("speech.json")})
            .to_string()
            .as_bytes(),
    )?;
    while !listener.is_closed() {
        let stream = match listener.accept() {
            Ok(c) => c,
            Err(_) if listener.is_closed() => break,
            Err(e) => return Err(e.into()),
        };
        if configure(&stream).is_err() {
            continue;
        }
        let Ok(raw) = receive(&stream, MAX_REQUEST_BYTES) else {
            continue;
        };
        if stream.authenticate(&identity).is_err() {
            continue;
        }
        let Ok(input) = serde_json::from_slice::<Value>(&raw) else {
            continue;
        };
        if !matches!(
            input["action"].as_str(),
            Some("providers" | "submit" | "status" | "cancel" | "stats")
        ) || validate_request(&input).is_err()
        {
            continue;
        }
        send(&mut output, &raw)?;
        let response = rx
            .recv_timeout(TIMEOUT)
            .map_err(|_| Error::new(1, UNAVAILABLE))?;
        let _ = send(&stream, &response);
    }
    Ok(0)
}

pub(crate) fn voice_route(config: &Config, machine: &str) -> std::result::Result<String, String> {
    if crate::swarm::local_node_id(config).map_err(|e| e.to_string())? != machine {
        return Err("Select speech on this Windows computer".into());
    }
    Ok(String::new())
}
pub(crate) fn voice_request(
    config: &Config,
    machine: &str,
    input: &Value,
) -> std::result::Result<Value, String> {
    voice_route(config, machine)?;
    super::request(config, input).map_err(|e| e.message)
}
pub(crate) fn voice_computers(config: &Config) -> std::result::Result<Value, String> {
    let id = crate::swarm::local_node_id(config).map_err(|e| e.to_string())?;
    let providers =
        super::request(config, &json!({"action":"providers"})).map_err(|e| e.message)?;
    let mut local = json!({"name":config.selves.first().map_or("Windows",String::as_str),"machine_id":id,
        "profiles":providers["profiles"],"available":providers["available"]});
    if providers["reason"].is_string() {
        local["reason"] = providers["reason"].clone();
    }
    Ok(json!({"schema":1,"computers":[local]}))
}
