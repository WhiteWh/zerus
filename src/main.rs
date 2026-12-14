mod accounts;
mod agent_guide;
mod agy_preview;
mod analytics;
mod approval_log;
mod caller;
mod claude_gateway;
mod cli;
mod config;
mod desktop;
mod delegate;
mod download;
mod host;
mod machines;
mod macos_session;
mod metrics;
#[cfg(any(unix, windows))]
mod mobile_peers;
// The target-side ABI must be compiled on Windows too. Native integration
// tests exercise its identity, closed dispatch and private payload input.
#[cfg(all(test, windows))]
const _: fn(&config::Config, &[String]) -> cli::Result<i32> = mobile_peers::dispatch;
mod native_ui;
mod path_info;
mod phones;
mod platform;
mod presence;
mod remote_shell;
mod project_launcher;
mod screen;
mod self_exec;
mod session_reference;
mod speech;
mod ssh_bytes;
mod sqlite_file;
mod state;
mod status;
mod swarm;
mod tasks;
mod teams;
#[cfg(all(test, unix))]
mod test_process;
mod watch;

fn main() {
    #[cfg(target_os = "linux")]
    if remote_shell::fleet_ssh_child() {
        return;
    }
    // Capture and strip the internal test-only report variable before any
    // descendant can inherit it; only the measured top-level process writes.
    let io_report = std::env::var_os("HGS_TEST_IO_REPORT");
    std::env::remove_var("HGS_TEST_IO_REPORT");
    // A native context callback is an optional bounded read, never ordinary
    // CLI dispatch (which can prepare managers, peers and live-session work).
    if std::env::args().nth(1).as_deref() == Some("--opencode-agent-hint") {
        let args: Vec<String> = std::env::args().skip(2).collect();
        let (context, advisor) = state::opencode::hint_context(&args);
        println!("{}", serde_json::json!({"context":context,"advisor":advisor}));
        return;
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if std::env::args().nth(1).as_deref() == Some("--opencode-advisor") {
        let args: Vec<String> = std::env::args().skip(2).collect();
        match state::opencode::advisor_tool::dispatch(&args) {
            Ok(code) => std::process::exit(code),
            Err(error) => {
                eprintln!("hgs: {error}");
                std::process::exit(1);
            }
        }
    }
    #[cfg(windows)]
    let entered = std::time::Instant::now();
    // What an elevated administrator's hgs creates (a peer's
    // commands over Windows OpenSSH) belongs to the user, not Administrators.
    #[cfg(windows)]
    let _ = platform::own_new_files();
    zerus_client_core::quit_origin::capture_process_entry();
    // A creation launch child keeps the desktop actor's custody lock for its
    // own lifetime only: marked close-on-exec before anything else starts;
    // after the pure raw-input capture, which reads the unmodified
    // environment and starts nothing.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if let Err(error) = desktop::creation_launch::adopt_custody() {
        eprintln!("hgs: {error}");
        std::process::exit(2);
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if let Err(error) = desktop::teams::adopt_custody() {
        eprintln!("hgs: {error}");
        std::process::exit(2);
    }
    // The same for a task message child, with its own descriptor.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if let Err(error) = desktop::task_message::adopt_custody() {
        eprintln!("hgs: {error}");
        std::process::exit(2);
    }
    // The same for a deferred send child, with its own descriptor.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if let Err(error) = desktop::deferred_send::adopt_custody() {
        eprintln!("hgs: {error}");
        std::process::exit(2);
    }
    // The same for a deferred answer child, with its own descriptor.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if let Err(error) = desktop::deferred_answer::adopt_custody() {
        eprintln!("hgs: {error}");
        std::process::exit(2);
    }
    // The same for a compact-to-send child, with its own descriptor.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if let Err(error) = desktop::compact_to_send::adopt_custody() {
        eprintln!("hgs: {error}");
        std::process::exit(2);
    }
    // The same for a session resume child, with its own descriptor.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if let Err(error) = desktop::session_resume::adopt_custody() {
        eprintln!("hgs: {error}");
        std::process::exit(2);
    }
    // Byte framing is local SSH plumbing, before configuration or managers.
    if std::env::args().nth(1).as_deref() == Some("--ssh-bytes-client") {
        let code = match ssh_bytes::run(std::env::args().skip(2).collect()) {
            Ok(code) => code,
            Err(error) => { eprintln!("hgs: Windows SSH pipe: {error}"); 255 }
        };
        std::process::exit(code);
    }
    // COM cold activation cannot load config, create jobs or acquire ownership.
    #[cfg(windows)]
    if let Some(code) = desktop::windows_notification_activation(std::env::args().nth(1).as_deref())
    {
        std::process::exit(code);
    }
    // Native implementation workers validate a fixed bounded frame before
    // selecting configuration or any ownership/manager operation.
    #[cfg(windows)]
    if let Some(code) =
        desktop::windows_registration_entry(&std::env::args().skip(1).collect::<Vec<_>>())
    {
        std::process::exit(code);
    }
    if std::env::args().nth(1).as_deref() == Some("--macos-session-service") {
        std::process::exit(macos_session::serve());
    }
    // The Windows session host and its tools, before `cli::dispatch` puts
    // hgs.exe into its own kill-on-close job (spec D1, D4).
    #[cfg(windows)]
    if std::env::args().nth(1).as_deref() == Some("__host") {
        let args: Vec<String> = std::env::args().skip(2).collect();
        std::process::exit(host::run(&args));
    }
    #[cfg(windows)]
    let result = cli::dispatch_at(std::env::args().skip(1).collect(), entered);
    #[cfg(not(windows))]
    let result = cli::dispatch_process(std::env::args().skip(1).collect());
    let code = match result {
        Ok(code) => code,
        Err(err) => {
            #[cfg(windows)]
            desktop::startup_diagnostic::record(
                &std::env::args().skip(1).collect::<Vec<_>>(),
                err.code,
                &err.message,
            );
            // One write (eprintln! writes each piece on its own), so that no
            // frame a pseudoconsole paints shows the prefix without the message.
            let line = cli::error_line(&err.message);
            eprint!("{line}");
            err.code
        }
    };
    write_test_io_report(io_report.as_deref());
    std::process::exit(code);
}

// HGS_TEST_IO_REPORT is an internal test-only variable, not part of the
// user-facing HGS_* surface. After the command returns, write this process's
// own /proc/self/io counters (rchar, wchar, read_bytes) so tests can measure
// a child's read volume without the parent reading /proc/PID/io, which hosted
// runners deny with EACCES. No-op on non-Linux and when the variable is unset.
#[cfg(target_os = "linux")]
fn write_test_io_report(path: Option<&std::ffi::OsStr>) {
    let Some(path) = path else {
        return;
    };
    let Ok(io) = std::fs::read_to_string("/proc/self/io") else {
        return;
    };
    let mut lines = Vec::new();
    for line in io.lines() {
        if let Some((key, value)) = line.split_once(':') {
            if matches!(key.trim(), "rchar" | "wchar" | "read_bytes") {
                lines.push(format!("{} {}", key.trim(), value.trim()));
            }
        }
    }
    if lines.is_empty() {
        return;
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true); // O_CREAT|O_EXCL
    crate::platform::private_open(&mut options);
    crate::platform::refuse_link(&mut options); // O_NOFOLLOW
    let content = lines.join("\n") + "\n";
    let _ = options.open(path).and_then(|mut file| {
        use std::io::Write;
        file.write_all(content.as_bytes())
    });
}

#[cfg(not(target_os = "linux"))]
fn write_test_io_report(_path: Option<&std::ffi::OsStr>) {}

#[cfg(all(test, target_os = "linux"))]
#[path = "../tests/support/executable.rs"]
mod test_executable;
