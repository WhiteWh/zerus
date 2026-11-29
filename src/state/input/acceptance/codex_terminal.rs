//! Observe the Codex rollout from the original Send boundary. A new turn has
//! its own identity. An append to an existing turn only supports presentation.
use super::{codex_header, codex_turn, stamp, text, timestamp};
use crate::state::string;
use serde_json::Value;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const APPEND_LIMIT: u64 = 64 << 10;
const OBSERVE_FOR: Duration = Duration::from_millis(120);
const BUSY_TAIL: u64 = 2 << 20;
const BUSY_OBSERVE_FOR: Duration = Duration::from_secs(2);

pub(in crate::state::input) struct BeforeEnter {
    file: File,
    path: PathBuf,
    device: u64,
    inode: u64,
    offset: u64,
    active_turn: Option<Value>,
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
        Some(Self {
            file,
            path: path.into(),
            device,
            inode,
            offset,
            active_turn,
        })
    }

    pub(in crate::state::input) fn active_turn(&self) -> Option<&Value> {
        self.active_turn.as_ref()
    }

    pub(in crate::state::input) fn append_after(
        mut self,
        expected: &str,
        enter_at: f64,
        started: Instant,
    ) -> Option<f64> {
        let turn = self.active_turn.clone()?;
        self.observe(started + BUSY_OBSERVE_FOR, |row| {
            let p = &row["payload"];
            let body = match (row["type"].as_str(), p["type"].as_str()) {
                (
                    Some("event_msg"),
                    Some(
                        "task_started" | "turn_started" | "task_complete" | "turn_complete"
                        | "turn_aborted",
                    ),
                ) => return None,
                (Some("event_msg"), Some("user_message")) => p["message"].as_str(),
                (Some("response_item"), Some("message")) if p["role"] == "user" => {
                    text(&p["content"], "input_text")
                }
                _ => return Some(None),
            };
            let at = timestamp(row)?;
            if p.get("turn_id").is_some() && codex_turn(p).as_ref() != Some(&turn) {
                return None;
            }
            (at >= enter_at && body == Some(expected)).then_some(Some(at))
        })
    }

    pub(in crate::state::input) fn turn_after(
        &mut self,
        enter_at: f64,
        started: Instant,
    ) -> Option<Value> {
        self.observe(started + OBSERVE_FOR, |row| {
            let payload = &row["payload"];
            if row["type"] == "event_msg"
                && matches!(string(payload, "type"), "task_started" | "turn_started")
            {
                return (timestamp(row)? >= enter_at)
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
        take: impl Fn(&Value) -> Option<Option<T>>,
    ) -> Option<T> {
        while Instant::now() < until {
            if let Some(found) = self.read_append(&take)? {
                return (Instant::now() < until).then_some(found);
            }
            let remaining = until.saturating_duration_since(Instant::now());
            std::thread::sleep(remaining.min(Duration::from_millis(5)));
        }
        None
    }

    // Some(None) means there is no complete new turn yet. An invalid or
    // replaced source abandons the witness immediately.
    fn read_append<T>(&mut self, take: impl Fn(&Value) -> Option<Option<T>>) -> Option<Option<T>> {
        let current @ (device, inode, end, _) = stamp(&self.file)?;
        let len = end.checked_sub(self.offset)?;
        if (device, inode) != (self.device, self.inode) || len > APPEND_LIMIT {
            return None;
        }
        if len == 0 {
            return Some(None);
        }
        self.file.seek(SeekFrom::Start(self.offset)).ok()?;
        let mut append = vec![0; len as usize];
        self.file.read_exact(&mut append).ok()?;
        if stamp(&self.file)? != current {
            return Some(None);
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
                return (stamp(&open(&self.path)?)? == current).then_some(Some(found));
            }
        }
        Some(None)
    }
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
