//! Owner, 2026-12-01 ("Quit Zerus must close the Zerus app completely, but not
//! break sessions"): Quit tells hgs the app is closed - the team worker stops
//! and nothing starts it again, keep cache warm sends nothing - and stops this
//! computer's mobile relay. The session host and its agents keep running. The
//! next start opens the app again, which starts the worker when a team needs
//! it. A replay touches nothing.
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;
use zerus_client_core::default_hgs;

fn replay() -> bool {
    std::env::var_os("ZERUS_CLIENT_REPLAY").is_some_and(|list| !list.is_empty())
}

/// Runs `hgs team worker FLAG` and waits at most `wait` for it; a slower one
/// finishes on its own (the marker and the stop request come first).
fn worker(flag: &str, wait: Duration) {
    let mut command = Command::new(default_hgs());
    command
        .args(["team", "worker", flag])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let Ok(mut child) = command.spawn() else {
        return;
    };
    let (done, finished) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = child.wait();
        let _ = done.send(());
    });
    let _ = finished.recv_timeout(wait);
}

/// At start, off the UI thread.
pub(crate) fn open() {
    if replay() {
        return;
    }
    std::thread::spawn(|| worker("--app-open", Duration::from_secs(30)));
}

/// At Quit, after the drafts are saved.
pub(crate) fn quit() {
    if replay() {
        return;
    }
    worker("--app-quit", Duration::from_secs(3));
    zerus_client_core::mobile::local_services::stop();
}
