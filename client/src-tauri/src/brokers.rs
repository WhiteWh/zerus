//! Build brokers page: the brokers' own web face (`hgs-executor broker-web`),
//! started on this computer's loopback with this computer's broker client
//! configuration and key, and shown inside Zerus. The face ends with Zerus:
//! it watches this process and stops when it is gone.
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;
use tauri::State;
use zerus_client_core::default_hgs;

pub struct Brokers {
    replay: bool,
    running: Mutex<Option<(Child, String)>>,
}

impl Brokers {
    pub fn new(replay: bool) -> Self {
        Self {
            replay,
            running: Mutex::new(None),
        }
    }
}

impl Drop for Brokers {
    fn drop(&mut self) {
        if let Some((mut child, _)) = self
            .running
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            stop(&mut child);
        }
    }
}

/// Ends a page and reaps it (no zombie on Unix).
fn stop(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

const EXECUTOR: &str = if cfg!(windows) {
    "hgs-executor.exe"
} else {
    "hgs-executor"
};

/// The executor `ZERUS_CLIENT_HGS_EXECUTOR` names, else the one beside this
/// app (a Windows release ships it in the app's folder, while the `hgs` it
/// uses is the copy installed in `~/.local/bin`), else the one beside `hgs`.
fn executor() -> Option<PathBuf> {
    if let Some(path) =
        std::env::var_os("ZERUS_CLIENT_HGS_EXECUTOR").filter(|value| !value.is_empty())
    {
        return Some(PathBuf::from(path));
    }
    if let Some(beside_app) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|folder| folder.join(EXECUTOR)))
        .filter(|path| path.is_file())
    {
        return Some(beside_app);
    }
    let hgs = default_hgs();
    let folder = if hgs
        .parent()
        .is_some_and(|parent| !parent.as_os_str().is_empty())
    {
        hgs.parent().map(Path::to_path_buf)
    } else {
        std::env::var_os("PATH").and_then(|path| {
            std::env::split_paths(&path).find(|folder| folder.join(&hgs).is_file())
        })
    }?;
    let beside = folder.join(EXECUTOR);
    beside.is_file().then_some(beside)
}

/// This computer's broker client folder: its key, its list of brokers and
/// the fetch state, apart from every project.
fn client_dir() -> Option<PathBuf> {
    if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(|base| PathBuf::from(base).join("ZerusBrokerClient"))
    } else {
        std::env::var_os("HOME")
            .map(|home| PathBuf::from(home).join(".local/share/zerus-broker-client"))
    }
}

/// The client configuration, created with no brokers when missing.
fn client_config(dir: &Path) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|error| error.to_string())?;
    let config = dir.join("brokers.json");
    if !config.is_file() {
        let value = serde_json::json!({
            "identity": dir.join("identity"),
            "state": dir.join("state"),
            "brokers": [],
        });
        let text = serde_json::to_string_pretty(&value).map_err(|error| error.to_string())?;
        std::fs::write(&config, text).map_err(|error| error.to_string())?;
    }
    Ok(config)
}

/// The embedded page's address from the face's start line
/// ("broker view: http://127.0.0.1:PORT/open?k=SECRET ...").
fn embed_address(line: &str) -> Option<String> {
    let start = line.find("http://127.0.0.1:")?;
    let address = line[start..].split_whitespace().next()?;
    let (origin, query) = address.split_once("/open?k=")?;
    (query.len() == 32 && query.chars().all(|c| c.is_ascii_hexdigit()))
        .then(|| format!("{origin}/embed?k={query}"))
}

fn start(executor: &Path, config: &Path) -> Result<(Child, String), String> {
    let mut command = Command::new(executor);
    command
        .args(["broker-web"])
        .arg(config)
        .args(["127.0.0.1:0", "quiet"])
        .arg(format!("parent={}", std::process::id()))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = command
        .spawn()
        .map_err(|error| format!("The brokers' page did not start: {error}"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or("The brokers' page did not start")?;
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stderr);
        let mut line = String::new();
        let mut sent = false;
        let mut last = String::new();
        while reader.read_line(&mut line).unwrap_or(0) > 0 {
            if !sent {
                if let Some(address) = embed_address(&line) {
                    let _ = sender.send(Ok(address));
                    sent = true;
                } else {
                    last = line.trim().to_owned();
                }
            }
            line.clear();
        }
        if !sent {
            let _ = sender.send(Err(if last.is_empty() {
                "The brokers' page stopped at start".to_owned()
            } else {
                last
            }));
        }
        // Keep draining so the face never blocks on a full pipe.
        let _ = reader.read_to_end(&mut Vec::new());
    });
    match receiver.recv_timeout(Duration::from_secs(20)) {
        Ok(Ok(address)) => Ok((child, address)),
        Ok(Err(error)) => {
            stop(&mut child);
            Err(error)
        }
        Err(_) => {
            stop(&mut child);
            Err("The brokers' page did not answer within 20 seconds".into())
        }
    }
}

/// Whether this computer can show the brokers' page (its executor exists).
#[tauri::command]
pub fn brokers_available(brokers: State<'_, Brokers>) -> bool {
    !brokers.replay && executor().is_some()
}

/// The address of the brokers' page, started once per Zerus run.
#[tauri::command]
pub async fn brokers_page(brokers: State<'_, Brokers>) -> Result<String, String> {
    if brokers.replay {
        return Err("Build brokers need hgs-executor; a replay has none.".into());
    }
    {
        let mut running = brokers
            .running
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some((child, address)) = running.as_mut() {
            if matches!(child.try_wait(), Ok(None)) {
                return Ok(address.clone());
            }
            *running = None;
        }
    }
    let executor = executor().ok_or_else(|| {
        format!(
            "{EXECUTOR} was not found beside hgs. It comes with every Windows release of Zerus."
        )
    })?;
    let dir = client_dir().ok_or("No folder for the broker client")?;
    let config = client_config(&dir)?;
    let (mut child, address) =
        tauri::async_runtime::spawn_blocking(move || start(&executor, &config))
            .await
            .map_err(|error| error.to_string())??;
    let mut running = brokers
        .running
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    // Two quick visits may both start a page: keep the first, end the other.
    if let Some((first, kept)) = running.as_mut() {
        if matches!(first.try_wait(), Ok(None)) {
            let kept = kept.clone();
            drop(running);
            stop(&mut child);
            return Ok(kept);
        }
    }
    *running = Some((child, address.clone()));
    Ok(address)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_start_line_gives_the_embedded_address() {
        let line = "broker view: http://127.0.0.1:53211/open?k=0123456789abcdef0123456789abcdef (Ctrl+C to stop)\n";
        assert_eq!(
            embed_address(line).as_deref(),
            Some("http://127.0.0.1:53211/embed?k=0123456789abcdef0123456789abcdef")
        );
        assert_eq!(
            embed_address("broker view: http://example.invalid/open?k=0123"),
            None
        );
        assert_eq!(embed_address("broker: configuration: unknown field"), None);
        assert_eq!(
            embed_address("broker view: http://127.0.0.1:1/open?k=short"),
            None
        );
    }

    #[test]
    fn a_new_client_folder_gets_an_empty_configuration() {
        let dir = std::env::temp_dir().join(format!("zerus-brokers-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let config = client_config(&dir).unwrap();
        let value: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&config).unwrap()).unwrap();
        assert_eq!(value["brokers"], serde_json::json!([]));
        assert!(value["identity"].as_str().unwrap().ends_with("identity"));
        // An existing configuration is kept.
        std::fs::write(&config, "{\"brokers\":[{\"name\":\"kept\"}]}").unwrap();
        client_config(&dir).unwrap();
        assert!(std::fs::read_to_string(&config).unwrap().contains("kept"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
