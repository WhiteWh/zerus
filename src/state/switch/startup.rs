//! Observe only the one Linux Codex Keep Switch launch that was admitted.
//! Reading its readiness neither sends input nor confirms a provider hook.
use super::*;
use serde::{Deserialize, Serialize};
use std::fs;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::time::{Duration, Instant};

const WAIT: Duration = Duration::from_secs(5);
const PROBE: Duration = Duration::from_millis(500);
const POLL: Duration = Duration::from_millis(75);
const FDS: usize = 1024;

#[derive(Clone, Deserialize, Serialize)]
pub(in crate::state) struct Target {
    pub name: String,
    pub session: String,
    pub run: String,
    pub parent: String,
    pub account: String,
    pub home: String,
}

pub(super) enum Outcome {
    Ready(Box<Ready>),
    Exited(String),
    Unknown,
}

impl Target {
    pub(super) fn exit_record(&self) -> Option<(Value, String)> {
        let record = self.record()?;
        let exit = supervised_exit(&record)?;
        Some((record, exit))
    }

    pub(super) fn identity_present(&self) -> Result<bool> {
        let path = storage::id_record_path(&self.session).ok_or("Invalid retired Switch target ID")?;
        match fs::symlink_metadata(path) {
            Ok(_) => return Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.to_string()),
        }
        if session_index::find_metadata(&self.session).is_some() {
            return Ok(true);
        }
        let path = storage::label_record_path(&self.name);
        if let Some(raw) = labels::read_file(&path, storage::ID_RECORD_BYTES)
            .map_err(|error| error.to_string())?
        {
            let record = storage::verify_metadata_at(&path, &self.name, &raw)?;
            if record["session_id"] == self.session || record["run_id"] == self.run {
                return Ok(true);
            }
        }
        let snapshot = live()?;
        if snapshot.values().flatten().any(|pane| pane.2 == self.run) {
            return Ok(true);
        }
        storage::launched_as(&snapshot, &self.name, &json!({"name":self.name, "session_id":self.session}))
    }

    pub(super) fn observe(&self) -> Outcome {
        let until = Instant::now() + WAIT;
        while Instant::now() < until {
            if let Some(record) = self.record() {
                if let Some(exit) = supervised_exit(&record) {
                    return Outcome::Exited(exit);
                }
                let probe = until.min(Instant::now() + PROBE);
                if let Some(proof) = ready(&record, probe) {
                    if self.record().as_ref() == Some(&record) && Instant::now() < probe {
                        return Outcome::Ready(Box::new(proof));
                    }
                }
            }
            std::thread::sleep(POLL.min(until.saturating_duration_since(Instant::now())));
        }
        Outcome::Unknown
    }

    pub(super) fn recheck(&self, expected: &Ready) -> Result<Value> {
        let changed = || format!("{}: staged Codex target is no longer verifiably ready", self.name);
        let until = Instant::now() + PROBE;
        let record = self.record().ok_or_else(changed)?;
        if ready(&record, until).as_ref() != Some(expected)
            || self.record().as_ref() != Some(&record)
            || Instant::now() >= until
        {
            return Err(changed());
        }
        Ok(record)
    }

    fn record(&self) -> Option<Value> {
        let mut records = [
            Some(storage::label_record_path(&self.name)),
            storage::id_record_path(&self.session),
        ]
        .into_iter()
        .flatten()
        .filter_map(|path| storage::read_metadata_at(&path, &self.name).ok())
        .filter(|record| {
            record["agent"] == "codex"
                && record["session_id"] == self.session
                && record["run_id"] == self.run
                && record["fork_parent_id"] == self.parent
                && record["account_id"] == self.account
                && string(record, "agent_home") == self.home
                && terminal_name(record) == self.name
        });
        let record = records.next()?;
        records.next().is_none().then_some(record)
    }
}

/// A terminal disappearing or a PID lookup failing does not report exit.
/// The supervisor wrote the status after waiting for its exact child.
fn supervised_exit(record: &Value) -> Option<String> {
    let child = record["pid"].as_u64()?;
    let supervisor = &record["supervisor"];
    let owner = supervisor["pid"].as_u64()?;
    if record["completion_source"] != "supervisor"
        || record["exited_at"].as_f64().is_none_or(|at| at <= 0.0)
        || child == 0
        || owner == 0
        || child == owner
        || string(supervisor, "start").is_empty()
    {
        return None;
    }
    if let Some(signal) = record["termination_signal"]
        .as_u64()
        .filter(|signal| *signal > 0)
    {
        return Some(format!("signal {signal}"));
    }
    record["exit_code"]
        .as_i64()
        .map(|code| format!("exit code {code}"))
}

#[derive(Clone, Deserialize, PartialEq, Eq, Serialize)]
pub(super) struct Ready {
    pin: process_index::pins::Pin,
    pane: String,
    rollout: Rollout,
}

fn ready(record: &Value, until: Instant) -> Option<Ready> {
    let conversation = string(record, "conversation_id");
    let provisional = if conversation.is_empty() {
        resume_input::fork_pending(record) && input::first_message_candidate(record)
    } else {
        record["conversation_state"] == "active"
            && record["activity"] == "idle"
            && record["phase"] == "idle"
            && string(record, "expected_id").is_empty()
    };
    if !provisional
        || !record["exited_at"].is_null()
        || !record["session_end"].is_null()
        || !record["pending_settings"].is_null()
        || record.get("clear_context_request").is_some()
        || record["input_pending_at"].as_f64().unwrap_or_default() > 0.0
        || !string(record, "error").is_empty()
        || terminating::pending(record)
        || pause_active(record)
        || telemetry::work_remains(record)
        || codex_tasks::multiple(record)
    {
        return None;
    }
    let pin = process_index_writer::original_pin(record)?;
    let owned = || {
        native_launch::live_birth(&pin.supervisor)?;
        let child = native_launch::live_birth(&pin.child)?;
        (child.parent == pin.supervisor.pid).then_some(())
    };
    owned()?;
    if fs::read_to_string(format!("/proc/{}/comm", pin.child.pid))
        .ok()?
        .trim()
        != "codex"
    {
        return None;
    }
    let first = rollout(record, pin.child.pid, until)?;
    if !conversation.is_empty()
        && (conversation != first.id
            || crate::platform::canonical(string(record, "transcript")).ok()? != first.path)
    {
        return None;
    }
    empty_composer(record, until)?;
    owned()?;
    if rollout(record, pin.child.pid, until)? != first || Instant::now() >= until {
        return None;
    }
    Some(Ready { pin, pane: string(record, "pane").into(), rollout: first })
}

#[derive(Clone, Deserialize, PartialEq, Eq, Serialize)]
struct Rollout {
    path: PathBuf,
    id: String,
    device: u64,
    inode: u64,
}

fn rollout(record: &Value, pid: u32, until: Instant) -> Option<Rollout> {
    let agent_home = string(record, "agent_home");
    let account = if agent_home.is_empty() {
        home().join(".codex")
    } else {
        PathBuf::from(agent_home)
    };
    let sessions = crate::platform::canonical(account.join("sessions")).ok()?;
    let cwd = resume_input::fork_directory(record).ok()?;
    let parent = string(record, "fork_parent_id");
    let mut found = None;
    for (count, entry) in fs::read_dir(format!("/proc/{pid}/fd")).ok()?.enumerate() {
        if count >= FDS || Instant::now() >= until {
            return None;
        }
        let fd = entry.ok()?.path();
        let path = match fs::read_link(&fd) {
            Ok(path) => path,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => return None,
        };
        if !path.starts_with(&sessions)
            || !path
                .file_name()
                .and_then(|leaf| leaf.to_str())
                .is_some_and(|leaf| leaf.starts_with("rollout-") && leaf.ends_with(".jsonl"))
        {
            continue;
        }
        if crate::platform::canonical(&path).ok()? != path {
            return None;
        }
        let file = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
            .open(&path)
            .ok()?;
        let expected = file.metadata().ok()?;
        let same_file = |metadata: fs::Metadata| {
            metadata.is_file()
                && metadata.dev() == expected.dev()
                && metadata.ino() == expected.ino()
        };
        if !expected.is_file() || !same_file(fs::metadata(&fd).ok()?) {
            return None;
        }
        let meta = resume_input::read_history_meta(file).ok()?;
        let payload = &meta["payload"];
        let id = string(payload, "id");
        if meta["type"] != "session_meta"
            || payload["source"] != "cli"
            || payload["forked_from_id"] != parent
            || id == parent
            || !uuid::Uuid::parse_str(id).is_ok_and(|id| !id.is_nil())
            || crate::platform::canonical(string(payload, "cwd"))
                .ok()
                .as_ref()
                != Some(&cwd)
        {
            continue;
        }
        if !same_file(fs::metadata(&fd).ok()?) || !same_file(fs::symlink_metadata(&path).ok()?) {
            return None;
        }
        let candidate = Rollout {
            path,
            id: id.to_owned(),
            device: expected.dev(),
            inode: expected.ino(),
        };
        if found.as_ref().is_some_and(|first| first != &candidate) {
            return None;
        }
        found = Some(candidate);
    }
    found
}

fn empty_composer(record: &Value, until: Instant) -> Option<()> {
    let terminal = backend::current();
    let pane = string(record, "pane");
    let claim = backend::InputClaim {
        pane,
        name: terminal_name(record),
        run_id: string(record, "run_id"),
        agent: "codex",
        pid: record["pid"].as_u64(),
    };
    let state = || {
        backend::input_state_using(
            &claim,
            |fields| terminal.pane_info_until(backend::Target::Pane(pane), fields, until),
            |args| {
                let mut command = Command::new("ps");
                command.args(args);
                let (status, stdout, stderr) =
                    crate::platform::run_bounded(&mut command, [4096; 2], until, &|| false)
                        .map_err(|error| format!("Cannot verify Codex terminal: {error:?}"))?;
                Ok(std::process::Output {
                    status,
                    stdout,
                    stderr,
                })
            },
        )
        .ok()
    };
    let before = state()?;
    let screen = terminal
        .capture_until(pane, backend::Capture::Styled, until, 512 * 1024)
        .ok()?;
    let after = state()?;
    if (before.cursor_x, before.cursor_y) != (after.cursor_x.clone(), after.cursor_y.clone()) {
        return None;
    }
    let x = after.cursor_x.parse().ok()?;
    let y = after.cursor_y.parse().ok()?;
    let screen = std::str::from_utf8(&screen).ok()?;
    if input::composer::read(record, screen, x, y) == input::composer::Composer::Empty {
        return Some(());
    }
    input::codex_wrapped_columns(record, screen, x, y)?;
    let info = terminal
        .pane_info_until(
            backend::Target::Pane(pane),
            &[backend::PaneField::Width],
            until,
        )
        .ok()?;
    let columns = info.fields().first()?.parse().ok()?;
    input::codex_wrapped_empty(record, screen, x, y, columns).then_some(())
}
