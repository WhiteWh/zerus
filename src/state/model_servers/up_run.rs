//! A detached `up`: the template runs in its own `hgs model-server __up-run`
//! process, so Zerus never waits minutes for a model to load. Its record under
//! the state root (`model-servers/runs/<request_id>.json`) is written before the
//! run starts and again with its outcome: exit code, time limit and the last
//! characters of its output. Only `up-result` reads it back.
use serde_json::{json, Value};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

/// The output a record keeps, from its end.
const TAIL_BYTES: usize = 16 * 1024;

std::thread_local! {
    /// Tests run the template in this process instead of a detached one.
    pub(crate) static INLINE_RUNNER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn path(id: &str) -> Option<PathBuf> {
    let parsed = uuid::Uuid::parse_str(id).ok()?;
    (parsed.hyphenated().to_string() == id).then(|| {
        super::super::root()
            .join("model-servers")
            .join("runs")
            .join(format!("{id}.json"))
    })
}

fn write(id: &str, record: &Value) -> Result<(), String> {
    let path = path(id).ok_or("Invalid request id")?;
    let parent = path.parent().ok_or("Invalid run path")?;
    crate::platform::private_dir(parent).map_err(|error| error.to_string())?;
    super::super::storage::atomic_private(&path, &record.to_string())
}

/// The record of the detached up `id`, if there is one.
pub(crate) fn record(id: &str) -> Option<Value> {
    super::read_json(&path(id)?, true)
}

/// Records the run, then starts its runner detached (or inline in tests).
pub(crate) fn start(id: &str, label: &str, argv: &[String], minutes: u64) -> Result<(), String> {
    if argv.is_empty() {
        return Err("The up command is empty".into());
    }
    let ticket = uuid::Uuid::new_v4().to_string();
    let record = json!({"version":1,"ticket":ticket,"label": label, "argv": argv, "status": "running", "started": super::super::now(),
        "timeout_secs": minutes.saturating_mul(60)});
    write(id, &record)?;
    if INLINE_RUNNER.with(std::cell::Cell::get) {
        run_once(id, &ticket);
        return Ok(());
    }
    let mut command = Command::new(std::env::current_exe().map_err(|error| error.to_string())?);
    command
        .env("HGS_MODEL_UP_TICKET", ticket)
        .args(["model-server", "__up-run", id])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    crate::platform::spawn_detached(&mut command)
        .map(drop)
        .map_err(|error| error.to_string())
}

/// `hgs model-server __up-run ID`: runs the recorded argv within its time
/// limit and records the outcome.
pub(crate) fn run(id: &str) -> i32 {
    let Ok(ticket) = std::env::var("HGS_MODEL_UP_TICKET") else {
        return 1;
    };
    std::env::remove_var("HGS_MODEL_UP_TICKET");
    run_once(id, &ticket)
}

fn run_once(id: &str, ticket: &str) -> i32 {
    let Some(path) = path(id) else { return 1 };
    let Ok(guard) = super::super::storage::lock(Some(&path.with_file_name(".claim.lock"))) else {
        return 1;
    };
    let Some(mut record) = record(id) else {
        return 1;
    };
    if record["ticket"] != ticket || record["status"] != "running" || record["version"] != 1 {
        return 1;
    }
    let Ok(argv) = serde_json::from_value::<Vec<String>>(record["argv"].take()) else {
        return 1;
    };
    let Some(seconds) = record["timeout_secs"]
        .as_u64()
        .filter(|n| (60..=14400).contains(n))
    else {
        return 1;
    };
    record["ticket"] = Value::Null;
    if argv.is_empty() || write(id, &record).is_err() {
        return 1;
    }
    drop(guard);
    let outcome = execute(&argv, Duration::from_secs(seconds));
    let (exit, timed_out, error, tail) = match outcome {
        Ok((exit, timed_out, tail)) => (
            exit.map_or(Value::Null, |code| json!(code)),
            timed_out,
            Value::Null,
            tail,
        ),
        Err(error) => (Value::Null, false, json!(error), String::new()),
    };
    record["status"] = json!("ran");
    record["exit"] = exit;
    record["timed_out"] = json!(timed_out);
    record["error"] = error;
    record["tail"] = json!(tail);
    record["ended"] = json!(super::super::now());
    i32::from(write(id, &record).is_err())
}

fn execute(argv: &[String], limit: Duration) -> Result<(Option<i32>, bool, String), String> {
    let mut command = Command::new(&argv[0]);
    command.args(&argv[1..]);
    match super::execute(command, limit, false) {
        Ok(run) => {
            let output = format!("{}\n{}", run.stdout, run.stderr);
            let start = output.len().saturating_sub(TAIL_BYTES);
            Ok((
                run.code,
                false,
                String::from_utf8_lossy(&output.as_bytes()[start..]).into_owned(),
            ))
        }
        Err(super::Failure::TimedOut(_)) => Ok((None, true, String::new())),
        Err(error) => Err(error.detail().to_owned()),
    }
}
