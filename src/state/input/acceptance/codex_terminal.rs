//! Observe the Codex rollout from the original Send boundary. A new turn has
//! its own identity. An append to an existing turn only supports presentation.
use super::{codex_header, codex_turn, stamp, text, timestamp};
use crate::state::string;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const APPEND_LIMIT: u64 = 64 << 10;
const OBSERVE_FOR: Duration = Duration::from_millis(120);
const BUSY_TAIL: u64 = 2 << 20;
const BUSY_OBSERVE_FOR: Duration = Duration::from_secs(2);
const PREFIX_BYTES: u64 = 4096;
const DEFERRED_APPEND_BYTES: u64 = 256 << 10;

pub(in crate::state) const DEFERRED_WINDOW: f64 = 30.0;

/// Read-only presentation evidence from the original Enter boundary.
#[derive(Deserialize, Serialize)]
pub(in crate::state) struct BusyAppend {
    path: PathBuf,
    device: u64,
    inode: u64,
    offset: u64,
    prefix: [u8; 32],
    pub turn: Value,
    pub enter_at: f64,
}

fn prefix(file: &mut File, offset: u64) -> Option<[u8; 32]> {
    let length = offset.min(PREFIX_BYTES);
    file.seek(SeekFrom::Start(offset.checked_sub(length)?)).ok()?;
    let mut bytes = vec![0; length as usize];
    file.read_exact(&mut bytes).ok()?;
    (bytes.last() == Some(&b'\n')).then(|| Sha256::digest(bytes).into())
}

impl BusyAppend {
    #[cfg(test)]
    pub(in crate::state) fn fixture(record: &Value, enter_at: f64) -> Option<Self> {
        BeforeEnter::capture(record)?.deferred(enter_at)
    }

    pub(in crate::state) fn read(
        &self, record: &Value, digest: &[u8], until: f64,
    ) -> Option<f64> {
        self.read_bounded(record, digest, until, DEFERRED_APPEND_BYTES)
    }

    pub(in crate::state) fn precedes(
        &self, later: &Self, record: &Value, digest: &[u8], until: f64,
    ) -> bool {
        if self.path != later.path || (self.device, self.inode) != (later.device, later.inode) {
            return false;
        }
        let Some(length) = later.offset.checked_sub(self.offset) else { return false };
        // Only a complete user append within the later capture's prefix
        // separates two equal originals. More tool output alone does not.
        self.read_bounded(record, digest, until.min(later.enter_at), length.min(DEFERRED_APPEND_BYTES)).is_some()
    }

    fn read_bounded(
        &self, record: &Value, digest: &[u8], until: f64, bytes: u64,
    ) -> Option<f64> {
        let path = Path::new(string(record, "transcript"));
        if self.path != path || !path.is_absolute() || record["agent"] != "codex" {
            return None;
        }
        let mut file = open(path)?;
        let before = stamp(&file)?;
        if (before.0, before.1) != (self.device, self.inode) || before.2 < self.offset {
            return None;
        }
        codex_header(&mut file, string(record, "conversation_id"))?;
        if prefix(&mut file, self.offset)? != self.prefix || stamp(&file)? != before {
            return None;
        }
        let mut original = BeforeEnter {
            file, path: self.path.clone(), device: self.device, inode: self.inode,
            offset: self.offset, active_turn: None, prefix: None, awaiting_growth: None,
        };
        let until = until.min(self.enter_at + DEFERRED_WINDOW);
        original.read_append_with_limit(bytes, false, |row| {
            busy_prompt(row, &self.turn, self.enter_at, until, |body| {
                Sha256::digest(body.as_bytes()).as_slice() == digest
            })
        })?
    }
}

pub(in crate::state::input) struct BeforeEnter {
    file: File,
    path: PathBuf,
    device: u64,
    inode: u64,
    offset: u64,
    active_turn: Option<Value>,
    prefix: Option<[u8; 32]>,
    // At most APPEND_LIMIT bytes, only while validating a racing append.
    awaiting_growth: Option<Vec<u8>>,
}

fn open(path: &Path) -> Option<File> {
    crate::platform::no_follow(OpenOptions::new().read(true))
        .open(path)
        .ok()
}

impl BeforeEnter {
    pub(in crate::state::input) fn capture(record: &Value) -> Option<Self> {
        let path = Path::new(string(record, "transcript"));
        let conversation = string(record, "conversation_id");
        if record["agent"] != "codex" || conversation.is_empty() || !path.is_absolute() {
            return None;
        }
        let mut file = open(path)?;
        let before @ (device, inode, offset, _) = stamp(&file)?;
        codex_header(&mut file, conversation)?;
        // The append starts at a complete row of the same held rollout.
        file.seek(SeekFrom::Start(offset.checked_sub(1)?)).ok()?;
        let mut last = [0];
        file.read_exact(&mut last).ok()?;
        if last != *b"\n" || stamp(&file)? != before {
            return None;
        }
        let active_turn = (record["activity"] == "busy")
            .then(|| active_turn(&mut file, offset))
            .flatten()
            .filter(|_| stamp(&file) == Some(before));
        let prefix = active_turn.as_ref().and_then(|_| prefix(&mut file, offset))
            .filter(|_| stamp(&file) == Some(before));
        Some(Self {
            file,
            path: path.into(),
            device,
            inode,
            offset,
            active_turn,
            prefix,
            awaiting_growth: None,
        })
    }

    pub(in crate::state::input) fn active_turn(&self) -> Option<&Value> {
        self.active_turn.as_ref()
    }

    pub(in crate::state::input) fn deferred(&self, enter_at: f64) -> Option<BusyAppend> {
        Some(BusyAppend {
            path: self.path.clone(), device: self.device, inode: self.inode,
            offset: self.offset, prefix: self.prefix?, turn: self.active_turn.clone()?, enter_at,
        })
    }

    pub(in crate::state::input) fn append_after(
        mut self,
        expected: &str,
        enter_at: f64,
        started: Instant,
    ) -> Option<f64> {
        let turn = self.active_turn.clone()?;
        let until = started + BUSY_OBSERVE_FOR;
        self.observe(until, until, |row| {
            busy_prompt(row, &turn, enter_at, f64::INFINITY, |body| body == expected)
        })
    }

    pub(in crate::state::input) fn turn_after(
        &mut self,
        enter_at: f64,
        started: Instant,
    ) -> Option<Value> {
        // tmux can deliver Enter promptly but return after the observation
        // window. Allow one final snapshot on that same file, without another
        // wait or Enter. Only a native start in the original window qualifies.
        let until = started + OBSERVE_FOR;
        let event_end = enter_at + OBSERVE_FOR.as_secs_f64();
        self.observe(until, until + OBSERVE_FOR, |row| {
            let payload = &row["payload"];
            if row["type"] == "event_msg"
                && matches!(string(payload, "type"), "task_started" | "turn_started")
            {
                return (enter_at..event_end)
                    .contains(&timestamp(row)?)
                    .then(|| codex_turn(payload))
                    .flatten()
                    .map(Some);
            }
            Some(None)
        })
    }

    fn observe<T>(
        &mut self,
        until: Instant,
        finish_by: Instant,
        take: impl Fn(&Value) -> Option<Option<T>>,
    ) -> Option<T> {
        loop {
            let sampled = Instant::now();
            if sampled >= finish_by {
                return None;
            }
            if let Some(found) = self.read_append(&take)? {
                return (Instant::now() < finish_by).then_some(found);
            }
            if sampled >= until {
                return None;
            }
            let remaining = until.saturating_duration_since(Instant::now());
            std::thread::sleep(remaining.min(Duration::from_millis(5)));
        }
    }

    // Some(None) means there is no complete new turn yet. An invalid or
    // replaced source abandons the witness immediately.
    fn read_append<T>(&mut self, take: impl Fn(&Value) -> Option<Option<T>>) -> Option<Option<T>> {
        self.read_append_with_limit(APPEND_LIMIT, true, take)
    }

    fn read_append_with_limit<T>(
        &mut self, limit: u64, require_entire_append: bool,
        take: impl Fn(&Value) -> Option<Option<T>>,
    ) -> Option<Option<T>> {
        let current @ (device, inode, end, _) = stamp(&self.file)?;
        let len = end.checked_sub(self.offset)?;
        if (device, inode) != (self.device, self.inode) || (require_entire_append && len > limit) {
            return None;
        }
        if len == 0 {
            return self.awaiting_growth.is_none().then_some(None);
        }
        self.file.seek(SeekFrom::Start(self.offset)).ok()?;
        let mut append = vec![0; len.min(limit) as usize];
        self.file.read_exact(&mut append).ok()?;
        if stamp(&self.file)? != current {
            return Some(None);
        }
        if let Some(previous) = &self.awaiting_growth {
            if !append.starts_with(previous) {
                return None;
            }
            if append.len() == previous.len() {
                return Some(None);
            }
            self.awaiting_growth = None;
        }
        for line in append.split_inclusive(|byte| *byte == b'\n') {
            if !line.ends_with(b"\n") {
                return Some(None);
            }
            let row: Value = serde_json::from_slice(line).ok()?;
            if row["type"] == "gap" {
                return None;
            }
            if let Some(found) = take(&row)? {
                let live = stamp(&open(&self.path)?)?;
                if live == current {
                    return Some(Some(found));
                }
                // A prompt often follows task_started while we decode it.
                // Discard this result. Only a growing, unchanged prefix on
                // the held file may be re-read from the original offset by
                // observe(), within the original time and byte limits.
                // An in-flight write may publish mtime before the increased
                // size. A newer timestamp alone never proves growth. Keep
                // the observed bytes until a larger stable read matches them.
                if !require_entire_append
                    || (live.0, live.1) != (device, inode)
                    || live.2 < end
                    || (live.2 == end && live.3 <= current.3)
                    || live.2.checked_sub(self.offset)? > limit
                {
                    return None;
                }
                self.file.seek(SeekFrom::Start(self.offset)).ok()?;
                let mut prefix = vec![0; append.len()];
                self.file.read_exact(&mut prefix).ok()?;
                if prefix != append {
                    return None;
                }
                self.awaiting_growth = Some(append);
                return Some(None);
            }
        }
        Some(None)
    }
}

fn busy_prompt(
    row: &Value, turn: &Value, enter_at: f64, until: f64, expected: impl Fn(&str) -> bool,
) -> Option<Option<f64>> {
    let p = &row["payload"];
    let body = match (row["type"].as_str(), p["type"].as_str()) {
        (Some("event_msg"), Some("task_started" | "turn_started" | "task_complete" | "turn_complete" | "turn_aborted")) => return None,
        (Some("event_msg"), Some("user_message")) => p["message"].as_str(),
        (Some("response_item"), Some("message")) if p["role"] == "user" => text(&p["content"], "input_text"),
        _ => return Some(None),
    };
    let at = timestamp(row)?;
    if p.get("turn_id").is_some() && codex_turn(p).as_ref() != Some(turn) {
        return None;
    }
    (at >= enter_at && at < until && body.is_some_and(expected)).then_some(Some(at))
}

fn active_turn(file: &mut File, end: u64) -> Option<Value> {
    let start = end.saturating_sub(BUSY_TAIL);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut tail = Vec::new();
    file.take(end - start).read_to_end(&mut tail).ok()?;
    let mut turn = None;
    let mut boundary = false;
    for (index, line) in tail.split_inclusive(|byte| *byte == b'\n').enumerate() {
        if start != 0 && index == 0 {
            continue;
        }
        let row: Value = serde_json::from_slice(line).ok()?;
        if row["type"] == "gap" {
            return None;
        }
        let payload = &row["payload"];
        match (row["type"].as_str(), payload["type"].as_str()) {
            (Some("event_msg"), Some("task_started" | "turn_started")) => {
                turn = codex_turn(payload);
                boundary = true;
            }
            (Some("event_msg"), Some("task_complete" | "turn_complete" | "turn_aborted")) => {
                turn = None;
                boundary = true;
            }
            // A long active turn's start can precede the bounded tail.
            (Some("turn_context" | "token_usage_record"), _)
            | (Some("event_msg"), Some("item_completed"))
                if !boundary =>
            {
                turn = codex_turn(payload).or(turn);
            }
            _ => {}
        }
    }
    turn
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Write;

    #[test]
    fn late_enter_return_preserves_only_the_first_on_time_native_start() {
        let observed = |first: &str, age: Duration| {
            let mut file = tempfile::NamedTempFile::new().unwrap();
            writeln!(
                file,
                "{}",
                json!({"type":"session_meta","payload":{"id":"conversation"}})
            )
            .unwrap();
            let record =
                json!({"agent":"codex","conversation_id":"conversation","transcript":file.path()});
            let mut witness = BeforeEnter::capture(&record).unwrap();
            for (at, turn) in [(first, "first"), ("2025-01-01T00:00:00.105Z", "second")] {
                writeln!(
                    file,
                    "{}",
                    json!({
                        "type":"event_msg","timestamp":at,
                        "payload":{"type":"task_started","turn_id":turn}
                    })
                )
                .unwrap();
            }
            witness.turn_after(1_735_689_600.0, Instant::now() - age)
        };
        let delayed = Duration::from_millis(155);
        let on_time = "2025-01-01T00:00:00.004Z";
        assert_eq!(observed(on_time, delayed), Some(json!("first")));
        assert_eq!(observed("2024-12-31T23:59:59.999Z", delayed), None);
        assert_eq!(observed("2025-01-01T00:00:00.120Z", delayed), None);
        assert_eq!(observed("2025-01-01T00:00:00.159Z", delayed), None);
        assert_eq!(observed("invalid", delayed), None);
        assert_eq!(observed(on_time, OBSERVE_FOR * 2), None);
    }

    #[test]
    fn timestamp_before_size_requires_growth_and_the_same_observed_bytes() {
        for rewrite in [false, true] {
            let mut rollout = tempfile::NamedTempFile::new().unwrap();
            writeln!(
                rollout,
                "{}",
                json!({"type":"session_meta","payload":{"id":"conversation"}})
            )
            .unwrap();
            let record =
                json!({"agent":"codex","conversation_id":"conversation","transcript":rollout.path()});
            let mut witness = BeforeEnter::capture(&record).unwrap();
            writeln!(rollout, "{}", json!({"turn":"first"})).unwrap();
            let first = |row: &Value| Some(Some(row["turn"].clone()));
            let raced = witness.read_append(|row: &Value| {
                // A writer can make mtime visible before publishing the larger size.
                let file = rollout.as_file();
                let changed = file.metadata().unwrap().modified().unwrap() + Duration::from_secs(2);
                file.set_modified(changed).unwrap();
                first(row)
            });
            assert_eq!(raced, Some(None));
            assert_eq!(witness.read_append(first), Some(None));
            if rewrite {
                rollout.as_file().set_len(witness.offset).unwrap();
                rollout.seek(SeekFrom::End(0)).unwrap();
                writeln!(rollout, "{}", json!({"turn":"other"})).unwrap();
            }
            writeln!(rollout, "{}", json!({"turn":"second"})).unwrap();
            let expected = if rewrite { None } else { Some(Some(json!("first"))) };
            assert_eq!(witness.read_append(first), expected);
        }
    }

    #[test]
    fn growth_during_the_final_path_check_rechecks_the_same_first_turn() {
        let mut rollout = tempfile::NamedTempFile::new().unwrap();
        writeln!(rollout, "{}", json!({"type":"session_meta","payload":{"id":"conversation"}})).unwrap();
        let record = json!({"agent":"codex","conversation_id":"conversation","transcript":rollout.path()});
        let mut witness = BeforeEnter::capture(&record).unwrap();
        writeln!(rollout, "{}", json!({"turn":"first"})).unwrap();
        let first = |row: &Value| Some(Some(row["turn"].clone()));
        let raced = witness.read_append(|row: &Value| {
            writeln!(rollout.as_file(), "{}", json!({"turn":"second"})).unwrap();
            first(row)
        });
        assert_eq!(raced, Some(None));
        assert_eq!(witness.read_append(first), Some(Some(json!("first"))));

        let offset = witness.offset;
        let changed = witness.read_append(|row: &Value| {
            rollout.as_file().set_len(offset).unwrap();
            let mut other = OpenOptions::new().append(true).open(rollout.path()).unwrap();
            writeln!(other, "{}", json!({"turn":"replacement with a longer body than both previous rows"})).unwrap();
            first(row)
        });
        assert_eq!(changed, None);
    }

    #[test]
    fn a_different_first_append_cannot_be_skipped_to_bind_equal_text() {
        let mut rollout = tempfile::NamedTempFile::new().unwrap();
        let row = |kind: &str, payload| {
            json!({
                "type": kind, "timestamp": "2025-01-01T00:00:00Z", "payload": payload,
            })
        };
        writeln!(
            rollout,
            "{}",
            row("session_meta", json!({"id":"conversation"}))
        )
        .unwrap();
        writeln!(
            rollout,
            "{}",
            row("event_msg", json!({"type":"task_started","turn_id":"turn"}))
        )
        .unwrap();
        let record = json!({
            "agent": "codex", "activity": "busy", "conversation_id": "conversation",
            "transcript": rollout.path(),
        });
        let witness = BeforeEnter::capture(&record).unwrap();
        assert_eq!(witness.active_turn(), Some(&json!("turn")));
        for body in ["different manual input", "the original"] {
            let input = row(
                "response_item",
                json!({"type":"message","role":"user",
                "content":[{"type":"input_text","text":body}]}),
            );
            writeln!(rollout, "{input}").unwrap();
        }
        assert_eq!(
            witness.append_after("the original", 1.0, Instant::now()),
            None
        );
    }
}
