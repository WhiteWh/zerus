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
    rollout_with_stat(record, pid, until, |fd| fs::metadata(fd))
}

fn rollout_with_stat(
    record: &Value,
    pid: u32,
    until: Instant,
    mut stat: impl FnMut(&Path) -> io::Result<fs::Metadata>,
) -> Option<Rollout> {
    let mut closed = false;
    let mut scan = |closed: &mut bool| {
        scan_rollout(record, pid, until, |fd| {
            stat(fd)
                .inspect_err(|err| *closed = err.kind() == io::ErrorKind::NotFound)
                .ok()
        })
    };
    let observed = scan(&mut closed);
    if closed && Instant::now() < until {
        // Codex can close a transient history descriptor after read_link.
        // Discard the whole partial inventory. Only one fresh, unambiguous
        // scan inside this probe can supply evidence, never the lost fd.
        return scan(&mut closed);
    }
    observed
}

fn scan_rollout(
    record: &Value,
    pid: u32,
    until: Instant,
    mut descriptor: impl FnMut(&Path) -> Option<fs::Metadata>,
) -> Option<Rollout> {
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
        if !expected.is_file() || !same_file(descriptor(&fd)?) {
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
        if !same_file(descriptor(&fd)?) || !same_file(fs::symlink_metadata(&path).ok()?) {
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

// Codex can open the child history and draw an empty prompt before it has
// finished the fork. Only inspect the startup header. Copied messages can
// contain the same words.
fn forking_header(screen: &str) -> bool {
    if !screen.contains("Forking session") {
        return false;
    }
    let mut rows = screen
        .lines()
        .take(6)
        .map(input::settle::plain)
        .filter(|row| !row.trim().is_empty());
    // The working directory sits between the banner and the startup status.
    rows.next().is_some_and(|row| row.trim_start().starts_with(">_ OpenAI Codex ("))
        && rows.nth(1).is_some_and(|row| matches!(row.trim(), "Forking session…" | "Forking session..."))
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
    let (screen, (x, y)) = composer_frame(
        until,
        || {
            let input = state()?;
            Some((input.cursor_x.parse().ok()?, input.cursor_y.parse().ok()?))
        },
        || {
            terminal
                .capture_until(pane, backend::Capture::Styled, until, 512 * 1024)
                .ok()
        },
    )?;
    let screen = std::str::from_utf8(&screen).ok()?;
    if forking_header(screen) {
        return None;
    }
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

type Cursor = (usize, usize);

fn composer_frame(
    until: Instant,
    mut cursor: impl FnMut() -> Option<Cursor>,
    mut capture: impl FnMut() -> Option<Vec<u8>>,
) -> Option<(Vec<u8>, Cursor)> {
    let before = cursor()?;
    let screen = capture()?;
    let after = cursor()?;
    if before == after {
        return Some((screen, after));
    }
    // Codex can move the prompt by one row as its startup footer settles.
    // Discard the torn frame. Revalidate ownership around one fresh capture
    // at the new position, still inside the original probe deadline.
    if before.0 != 2
        || after.0 != 2
        || before.1.abs_diff(after.1) != 1
        || Instant::now() >= until
        || cursor()? != after
    {
        return None;
    }
    let fresh = capture()?;
    (cursor()? == after && Instant::now() < until).then_some((fresh, after))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reflow_discards_the_old_screen_even_if_it_looked_empty() {
        let mut positions = [(2, 21), (2, 20), (2, 20), (2, 20)].into_iter();
        let mut frames = [b"empty".to_vec(), b"draft".to_vec()].into_iter();
        let frame = composer_frame(
            Instant::now() + PROBE,
            || positions.next(),
            || frames.next(),
        );
        assert_eq!(frame, Some((b"draft".to_vec(), (2, 20))));
        assert!(positions.next().is_none());
    }

    #[test]
    fn a_fork_in_progress_can_already_have_an_empty_codex_prompt() {
        let banner = concat!(
            "\n  \x1b[38;2;99;168;248m>_ \x1b[1m\x1b[39mOpenAI Codex\x1b[0;2m (v0.177.4)\x1b[0m\n",
            "     \x1b[2m~/project with spaces\x1b[0m\n",
        );
        let rule = "─".repeat(80);
        let prompt = format!("\n{rule}\n› \x1b[2mAsk Codex to do anything\x1b[0m\n{rule}\n  ? for shortcuts");
        let loading = format!("{banner}\x1b[2m  Forking session…\x1b[0m\n{prompt}");
        let record = json!({"agent":"codex"});
        assert_eq!(input::composer::read(&record, &loading, 2, 6), input::composer::Composer::Empty);
        assert!(forking_header(&loading));
        assert!(forking_header(&format!("{banner}  Forking session...\n{prompt}")));
        let loaded = format!("{banner}  permissions: default\n\n  Forking session…\n{prompt}");
        assert!(!forking_header(&loaded));
        assert!(!forking_header("Forking session…\n"));
    }

    #[test]
    fn reflow_does_not_extend_the_probe_or_accept_a_moving_or_unowned_pane() {
        let probe = |positions: &[Cursor], until| {
            let mut reads = positions.iter().copied();
            composer_frame(until, || reads.next(), || Some(Vec::new()))
        };
        let until = Instant::now() + PROBE;
        assert!(probe(&[(2, 21), (2, 20)], until).is_none());
        assert!(probe(&[(2, 21), (2, 20), (2, 20)], until).is_none());
        assert!(probe(&[(2, 21), (2, 20), (2, 21), (2, 21)], until).is_none());
        assert!(probe(&[(2, 21), (2, 20), (2, 20), (2, 19)], until).is_none());
        assert!(probe(&[(2, 21), (3, 21), (3, 21), (3, 21)], until).is_none());
        assert!(probe(&[(2, 21), (2, 19), (2, 19), (2, 19)], until).is_none());
        assert!(probe(&[(2, 21), (2, 20), (2, 20), (2, 20)], Instant::now()).is_none());
    }

    #[test]
    fn one_closed_descriptor_requires_a_complete_fresh_rollout_scan() {
        let home = tempfile::tempdir().unwrap();
        let sessions = home.path().join("sessions");
        fs::create_dir(&sessions).unwrap();
        let record = json!({
            "agent_home": home.path(), "launch_dir": home.path(),
            "base": ["codex"], "fork_parent_id": "parent",
        });
        let open = |name: &str| {
            let path = sessions.join(format!("rollout-{name}.jsonl"));
            let row = json!({"type": "session_meta", "payload": {
                "id": uuid::Uuid::new_v4().to_string(), "source": "cli",
                "forked_from_id": "parent", "cwd": home.path(),
            }});
            fs::write(&path, format!("{row}\n")).unwrap();
            fs::File::open(path).unwrap()
        };
        let held = open("first");
        let pid = std::process::id();
        let until = Instant::now() + WAIT;
        let expected = rollout(&record, pid, until).unwrap();
        for closed_at in [1, 2] {
            let mut reads = 0;
            let fresh = rollout_with_stat(&record, pid, until, |fd| {
                reads += 1;
                if reads == closed_at {
                    return Err(io::Error::from(io::ErrorKind::NotFound));
                }
                fs::metadata(fd)
            });
            assert!(fresh.as_ref() == Some(&expected));
            assert_eq!(reads, closed_at + 2);
        }

        for (error, attempts) in [
            (io::ErrorKind::NotFound, 2),
            (io::ErrorKind::PermissionDenied, 1),
        ] {
            let mut reads = 0;
            assert!(rollout_with_stat(&record, pid, until, |_| {
                reads += 1;
                Err(io::Error::from(error))
            })
            .is_none());
            assert_eq!(reads, attempts);
        }
        let mut reads = 0;
        assert!(rollout_with_stat(&record, pid, until, |_| {
            reads += 1;
            home.path().metadata()
        })
        .is_none());
        assert_eq!(reads, 1);
        assert!(rollout(&record, pid, Instant::now()).is_none());

        // Reopening the inventory must still reject two distinct forks.
        let other = open("other");
        let mut first = true;
        assert!(rollout_with_stat(&record, pid, until, |fd| {
            if std::mem::take(&mut first) {
                return Err(io::Error::from(io::ErrorKind::NotFound));
            }
            fs::metadata(fd)
        })
        .is_none());
        drop((held, other));
        assert!(rollout(&record, pid, until).is_none());
    }
}
