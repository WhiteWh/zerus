//! Incremental metadata extraction at native hook time, never on dashboard reads.
//! Reads at most 128 KiB + one boundary byte / 64 records per invocation, with a
//! 50 ms processing deadline and nonblocking database writes. OS I/O operations
//! can exceed that deadline. Native text is not
//! an identity, classification signal, stored field or exported diagnostic.
use super::{
    adapters,
    model::*,
    store::{is_rejected_metadata, Store},
};
use anyhow::{ensure, Context, Result};
use chrono::{DateTime, Utc};
use serde_json::Value;
use std::{
    fs::OpenOptions,
    io::{BufRead, BufReader, Read, Seek, SeekFrom},
    path::Path,
    time::{Duration, Instant},
};

mod counters;
pub(crate) use counters::observe;

const BYTES: u64 = 64 * 1024;
const HEADER: u64 = 64 * 1024;
const RECORDS: usize = 64;
fn text<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v[key]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 256 && !s.chars().any(char::is_control))
}
fn at(provider: &str, row: &Value) -> Option<i64> {
    if provider == "kimi" {
        return row["time"].as_i64();
    }
    let key = if provider == "agy" {
        "created_at"
    } else {
        "timestamp"
    };
    if provider == "agy" {
        if let Some(t) = row[key].as_f64().filter(|n| (0.0..1.0e13).contains(n)) {
            return Some(if t >= 1e12 {
                t as i64
            } else {
                (t * 1000.0) as i64
            });
        }
    }
    DateTime::parse_from_rfc3339(text(row, key)?)
        .ok()
        .map(|t| t.timestamp_millis())
}
// A native timestamp plus exact typed numeric observation distinguishes updates
// even when the provider emits several snapshots within one millisecond. No text
// or source path participates in this composite metadata identity.
fn usage_id(prefix: &str, row: &Value, counters: &Tokens) -> String {
    format!(
        "{}:{}:{:?}",
        prefix,
        text(row, "timestamp").unwrap_or(""),
        counters.values()
    )
}
fn number(v: &Value) -> Option<u64> {
    v.as_u64().filter(|n| *n <= MAX_VALUE)
}
fn sum(a: Option<u64>, b: Option<u64>) -> Option<u64> {
    a?.checked_add(b?).filter(|n| *n <= MAX_VALUE)
}
fn event(
    record: &Value,
    id: &str,
    at: i64,
    kind: Kind,
    correlation: Option<&str>,
    _hook: &str,
) -> Option<Event> {
    let agent = text(record, "agent")?;
    let provider = Provider::parse(agent);
    let conversation = text(record, "conversation_id")?;
    Some(Event {
        id: Identity::new(&["native", agent, conversation, id]),
        scope: Identity::new(&[agent, conversation, ""]),
        provider,
        producer: Producer::Main,
        correlation: correlation.map(|id| Identity::new(&[provider.name(), conversation, "", id])),
        observed_ms: at,
        clock: None,
        kind,
    })
}

fn live_clock(record: &Value, hook: &Value, event: &Event, now: i64) -> Option<Clock> {
    let name = text(hook, "hook_event_name")?;
    let boundary = match event.kind {
        Kind::TurnStarted => matches!(name, "UserPromptSubmit" | "TurnStarted"),
        Kind::TurnCompleted | Kind::TurnInterrupted => matches!(name, "Stop" | "Interrupt"),
        _ => false,
    };
    if !boundary
        || (now - event.observed_ms).abs() > 2000
        || text(hook, "agent_id").is_some_and(|id| id != "main")
    {
        return None;
    }
    let turn = text(hook, "turn_id")?;
    let native = Identity::new(&[
        event.provider.name(),
        text(record, "conversation_id")?,
        "",
        turn,
    ]);
    if event.correlation.as_ref()?.0 != native.0 {
        return None;
    }
    adapters::clock(record)
}

fn rows(record: &Value, row: &Value, hook: &str) -> Vec<Event> {
    let provider = text(record, "agent").unwrap_or("");
    let Some(at) = at(provider, row) else {
        return vec![];
    };
    if matches!(provider, "kimi" | "agy" | "qwen") {
        return counters::request(record, row, at).into_iter().collect();
    }
    let mut events = Vec::new();
    if provider == "codex" && row["type"] == "event_msg" {
        let p = &row["payload"];
        let Some(kind) = text(p, "type") else {
            return events;
        };
        if let Some(turn) = text(p, "turn_id") {
            let typed = match kind {
                "task_started" | "turn_started" => Some(("started", Kind::TurnStarted)),
                "task_complete" | "turn_complete" if p["error"].is_null() => {
                    Some(("completed", Kind::TurnCompleted))
                }
                "turn_aborted" if p["reason"] == "interrupted" => {
                    Some(("interrupted", Kind::TurnInterrupted))
                }
                "task_complete" | "turn_complete" if p["error"].is_object() => {
                    Some(("failure", Kind::Failure(Failure::Unknown)))
                }
                _ => None,
            };
            if let Some((label, kind)) = typed {
                if let Some(event) = event(
                    record,
                    &format!("turn:{turn}:{label}"),
                    at,
                    kind,
                    Some(turn),
                    hook,
                ) {
                    events.push(event);
                }
            }
        }
        if kind == "token_count" {
            let usage = &p["info"]["total_token_usage"];
            let counters = Tokens {
                input_tokens: number(&usage["input_tokens"]),
                output_tokens: number(&usage["output_tokens"]),
                cache_tokens: number(&usage["cached_input_tokens"]),
                reasoning_tokens: number(&usage["reasoning_output_tokens"]),
            };
            if counters.values().iter().any(|(_, v)| v.is_some()) {
                let epoch = Identity::new(&[
                    "codex-conversation-totals-v1",
                    text(record, "conversation_id").unwrap_or(""),
                ]);
                if let Some(e) = event(
                    record,
                    &usage_id("usage", row, &counters),
                    at,
                    Kind::Usage { epoch, counters },
                    None,
                    hook,
                ) {
                    events.push(e);
                }
            }
        }
    } else if provider == "claude"
        && row["type"] == "assistant"
        && row["sessionId"] == record["conversation_id"]
    {
        let (Some(uuid), Some(id)) = (text(row, "uuid"), text(&row["message"], "id")) else {
            return events;
        };
        let usage = &row["message"]["usage"];
        let cache = sum(
            number(&usage["cache_read_input_tokens"]),
            number(&usage["cache_creation_input_tokens"]),
        );
        let counters = Tokens {
            input_tokens: sum(number(&usage["input_tokens"]), cache),
            output_tokens: number(&usage["output_tokens"]),
            cache_tokens: cache,
            reasoning_tokens: number(&usage["output_tokens_details"]["thinking_tokens"]),
        };
        if counters.values().iter().any(|(_, v)| v.is_some()) {
            if let Some(mut e) = event(
                record,
                &usage_id(&format!("request:{uuid}"), row, &counters),
                at,
                Kind::RequestUsage { counters },
                None,
                hook,
            ) {
                e.scope = Identity::new(&[
                    "claude",
                    text(record, "conversation_id").unwrap_or(""),
                    "request",
                    id,
                ]);
                events.push(e);
            }
        }
        if row["message"]["stop_reason"] == "end_turn" {
            if let Some(e) = event(
                record,
                &format!("completed:{id}"),
                at,
                Kind::TurnCompleted,
                None,
                hook,
            ) {
                events.push(e);
            }
        }
    }
    events
}

fn read(db: &mut Store, record: &Value, hook: &Value) -> Result<()> {
    // Setup and metadata reads consume the same budget as event processing.
    let deadline = Instant::now() + Duration::from_millis(50);
    read_with_budget(db, record, hook, || Instant::now() >= deadline)
}

fn read_with_budget(
    db: &mut Store,
    record: &Value,
    hook: &Value,
    mut exhausted: impl FnMut() -> bool,
) -> Result<()> {
    db.nonblocking_observer()?;
    if !db.enabled()? {
        return Ok(());
    }
    let provider = text(record, "agent").context("Unknown native provider")?;
    if provider == "hermes" {
        if matches!(
            text(hook, "hook_event_name"),
            Some("SessionStart" | "UserPromptSubmit" | "Stop" | "StopFailure" | "PostToolUse")
        ) {
            if let Some(totals) = crate::state::hermes_totals(record, hook) {
                let now = Utc::now().timestamp_millis();
                counters::save(db, record, &totals, &totals["model"], now, now)?;
            }
        }
        return Ok(());
    }
    if !matches!(provider, "codex" | "claude" | "kimi" | "agy" | "qwen") {
        return Ok(());
    }
    let conversation = text(record, "conversation_id").context("Missing native conversation")?;
    if provider != "kimi" {
        ensure!(
            !uuid::Uuid::parse_str(conversation)?.is_nil(),
            "Invalid native conversation"
        );
    } else if !matches!(
        text(hook, "hook_event_name"),
        Some("Stop" | "StopFailure" | "Interrupt" | "UserPromptSubmit" | "TurnStarted")
    ) {
        return Ok(());
    }
    let path = crate::state::native_usage_path(record).map_err(anyhow::Error::msg)?;
    let mut file = crate::platform::no_follow(OpenOptions::new().read(true)).open(path)?;
    let (identity, meta) = crate::platform::FileIdentity::with_metadata(&file)?;
    ensure!(meta.is_file(), "Native metadata must be a file");
    let mut inherited_before = 0;
    if provider == "codex" {
        // session_meta includes instructions and can be tens of KiB. Check
        // the complete first record without materializing its other fields.
        #[derive(serde::Deserialize)]
        struct Header {
            #[serde(rename = "type")]
            kind: String,
            payload: Payload,
        }
        #[derive(serde::Deserialize)]
        struct Payload {
            id: String,
            forked_from_id: Option<String>,
            timestamp: Option<String>,
        }
        let mut line = Vec::new();
        BufReader::new((&mut file).take(HEADER.min(meta.len()))).read_until(b'\n', &mut line)?;
        ensure!(line.ends_with(b"\n"), "Incomplete native metadata");
        let header: Header = serde_json::from_slice(&line)?;
        if header.payload.forked_from_id.is_some() {
            inherited_before = header
                .payload
                .timestamp
                .as_deref()
                .and_then(|v| DateTime::parse_from_rfc3339(v).ok())
                .map_or(i64::MAX, |v| v.timestamp_millis());
        }
        ensure!(
            header.kind == "session_meta" && header.payload.id == conversation,
            "Native metadata identity mismatch"
        );
    }
    let fingerprint = Identity::new(&[&identity.device.to_string(), &identity.inode.to_string()]);
    let key = Identity::new(&[provider, conversation]);
    let now = Utc::now().timestamp_millis();
    let Some(mut db) = db.native_batch(&key, now)? else {
        return Ok(());
    };
    let mut continuous = true;
    let mut offset = match db.cursor(&key)? {
        Some((old, offset)) if old.0 == fingerprint.0 && offset <= meta.len() => offset,
        _ => {
            db.note_gap(Gap::Observation, now)?;
            continuous = false;
            meta.len().saturating_sub(BYTES)
        }
    };
    if offset == meta.len() {
        return db.commit();
    }
    // If a previous bounded pass stopped inside an oversized line, skip its
    // remainder. No unbounded allocation or repeated scan from its start.
    let mut detail =
        super::store::detail::Detail::begin(&db, record, &key, &fingerprint, continuous)?;
    if let Some(d) = &mut detail {
        d.start_after(inherited_before);
        // Large inline attachments can otherwise strand the observer many
        // hooks behind live work. Restart at the tail with a fresh baseline.
        if meta.len().saturating_sub(offset) > 4 * BYTES {
            offset = meta.len() - BYTES;
            d.interrupt();
            db.note_gap(Gap::Observation, now)?;
        }
    }
    let mut boundary = true;
    if offset > 0 {
        file.seek(SeekFrom::Start(offset - 1))?;
        let mut prior = [0];
        file.read_exact(&mut prior)?;
        boundary = prior[0] == b'\n';
    }
    file.seek(SeekFrom::Start(offset))?;
    let mut bytes = Vec::new();
    (&mut file).take(BYTES).read_to_end(&mut bytes)?;
    'lines: for (count, line) in bytes.split_inclusive(|b| *b == b'\n').enumerate() {
        if count >= RECORDS || exhausted() {
            db.note_gap(Gap::Observation, now)?;
            break;
        }
        if !line.ends_with(b"\n") {
            if offset + (line.len() as u64) < meta.len() {
                offset += line.len() as u64;
                if let Some(d) = &mut detail {
                    d.interrupt()
                }
                db.note_gap(Gap::Observation, now)?;
            }
            break;
        }
        if !boundary {
            offset += line.len() as u64;
            boundary = true;
            db.note_gap(Gap::Observation, now)?;
            continue;
        }
        let Ok(row) = serde_json::from_slice::<Value>(line) else {
            offset += line.len() as u64;
            if let Some(d) = &mut detail {
                d.interrupt()
            }
            db.note_gap(Gap::Observation, now)?;
            continue;
        };
        if let Some(d) = &mut detail {
            d.row(&row);
        }
        for mut e in rows(record, &row, text(hook, "hook_event_name").unwrap_or("")) {
            e.clock = live_clock(record, hook, &e, now);
            if exhausted() {
                db.note_gap(Gap::Observation, now)?;
                // Replay this line, including any already accepted event IDs.
                break 'lines;
            }
            // A contradictory native metadata row must not pin all future reads.
            // Only a typed metadata rejection is skippable. Storage and unknown
            // failures roll back the pass, including already accepted events, so
            // a later independent pass can replay from its original cursor.
            match db.record_native(&e, now, detail.as_mut()) {
                Ok(_) => (),
                Err(error) if is_rejected_metadata(&error) => db.note_gap(Gap::Observation, now)?,
                Err(error) => return Err(error),
            }
        }
        offset += line.len() as u64;
    }
    if let Some(d) = detail {
        d.save(&db, now)?;
    }
    db.save_cursor(&key, &fingerprint, offset, now)?;
    db.commit()
}

pub(crate) fn collect(root: &Path, record: &Value, hook: &Value) {
    // OFF performs no source reads and creates no analytics storage.
    let Ok(Some(mut db)) = Store::open_observer(&root.join("analytics")) else {
        return;
    };
    if read(&mut db, record, hook).is_err() {
        let _ = db.note_gap(Gap::Observation, Utc::now().timestamp_millis());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    const ID: &str = "22222222-2222-4222-8222-222222222222";
    #[test]
    fn only_typed_codex_turns_and_cumulative_values_are_selected() {
        let record = json!({"agent":"codex","conversation_id":ID});
        let row = json!({"type":"event_msg","timestamp":"2026-10-18T12:00:00Z","payload":{"type":"task_complete","turn_id":"turn","last_agent_message":"SECRET_TEXT"}});
        let e = rows(&record, &row, "Stop");
        assert_eq!(e.len(), 1);
        assert!(matches!(e[0].kind, Kind::TurnCompleted));
        assert!(e[0].clock.is_none());
        let missing = json!({"type":"event_msg","timestamp":"2026-10-18T12:00:00Z","payload":{"type":"task_complete","last_agent_message":"completed"}});
        assert!(rows(&record, &missing, "Stop").is_empty());
        let prose = json!({"type":"response_item","timestamp":"2026-10-18T12:00:00Z","payload":{"type":"message","role":"assistant","content":"turn completed 999 tokens"}});
        assert!(rows(&record, &prose, "Stop").is_empty());
    }
    #[test]
    fn claude_request_identity_and_scope_are_required_not_text() {
        let record = json!({"agent":"claude","conversation_id":ID});
        let row = json!({"type":"assistant","timestamp":"2026-10-18T12:00:00Z","sessionId":ID,"uuid":"native-row","message":{"id":"request","content":"SECRET","usage":{"input_tokens":3,"cache_read_input_tokens":5,"cache_creation_input_tokens":2,"output_tokens":7},"stop_reason":"end_turn"}});
        let e = rows(&record, &row, "Stop");
        assert_eq!(e.len(), 2);
        let Kind::RequestUsage { counters } = &e[0].kind else {
            panic!("request usage")
        };
        assert_eq!(counters.input_tokens, Some(10));
        assert_eq!(counters.cache_tokens, Some(7));
        let mut wrong = row;
        wrong["sessionId"] = json!("foreign");
        assert!(rows(&record, &wrong, "Stop").is_empty());
    }

    #[test]
    fn time_proximity_without_exact_main_turn_proof_never_measures_work() {
        let now = Utc::now().timestamp_millis();
        let record = json!({"agent":"codex","conversation_id":ID,"run_id":"run","process_start":"process-generation"});
        let e = event(
            &record,
            "start",
            now,
            Kind::TurnStarted,
            Some("exact-turn"),
            "TurnStarted",
        )
        .unwrap();
        assert!(live_clock(&record, &json!({"hook_event_name":"TurnStarted"}), &e, now).is_none());
        assert!(live_clock(
            &record,
            &json!({"hook_event_name":"TurnStarted","turn_id":"other-turn"}),
            &e,
            now
        )
        .is_none());
        assert!(live_clock(
            &record,
            &json!({"hook_event_name":"TurnStarted","turn_id":"exact-turn","agent_id":"child"}),
            &e,
            now
        )
        .is_none());
        #[cfg(unix)]
        assert!(live_clock(
            &record,
            &json!({"hook_event_name":"TurnStarted","turn_id":"exact-turn"}),
            &e,
            now
        )
        .is_some());
    }
    fn fixture() -> (tempfile::TempDir, Store, Value, i64) {
        let dir = tempfile::tempdir().unwrap();
        let mut db = Store::open(&dir.path().join("analytics"), true, true)
            .unwrap()
            .unwrap();
        let now = Utc::now().timestamp_millis();
        db.configure(super::super::store::NIL_EPOCH, true, 90, now - 10_000)
            .unwrap();
        let path = dir.path().join(format!("rollout-{ID}.jsonl"));
        let record = json!({"agent":"codex","conversation_id":ID,"transcript":path});
        let header = json!({"type":"session_meta","payload":{"id":ID}});
        std::fs::write(path, format!("{header}\n")).unwrap();
        (dir, db, record, now - 5000)
    }
    fn append(record: &Value, row: &Value) {
        use std::io::Write;
        let mut f = OpenOptions::new()
            .append(true)
            .open(record["transcript"].as_str().unwrap())
            .unwrap();
        writeln!(f, "{row}").unwrap();
    }
    fn usage(at: i64, input: u64) -> Value {
        json!({"type":"event_msg","timestamp":DateTime::from_timestamp_millis(at).unwrap().to_rfc3339(),
            "payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":input,"output_tokens":1}}}})
    }
    fn drain(db: &mut Store, record: &Value) {
        drain_with_hook(db, record, &json!({"hook_event_name":"Stop"}));
    }
    fn drain_with_hook(db: &mut Store, record: &Value, hook: &Value) {
        let key = Identity::new(&[record["agent"].as_str().unwrap(), ID]);
        let length = std::fs::metadata(record["transcript"].as_str().unwrap())
            .unwrap()
            .len();
        for _ in 0..64 {
            read(db, record, hook).unwrap();
            if db
                .cursor(&key)
                .unwrap()
                .is_some_and(|(_, offset)| offset == length)
            {
                return;
            }
        }
        panic!("bounded passes did not reach the synthetic stream end");
    }
    fn total(db: &Store, key: &str) -> u64 {
        let today = Utc::now().date_naive();
        let s = db
            .summary(
                "11111111-1111-4111-8111-111111111111",
                &(today - chrono::Duration::days(1)).to_string(),
                &today.to_string(),
                Utc::now().timestamp_millis(),
            )
            .unwrap();
        s["buckets"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|b| b["counters"][key].as_u64())
            .sum()
    }
    #[test]
    fn same_millisecond_updates_advance_and_replay_without_duplicate_usage() {
        let (_dir, mut db, record, at) = fixture();
        assert_ne!(
            rows(&record, &usage(at, 10), "Stop")[0].id.0,
            rows(&record, &usage(at, 12), "Stop")[0].id.0
        );
        append(&record, &usage(at, 10));
        append(&record, &usage(at, 12));
        append(&record, &usage(at + 1, 15));
        drain(&mut db, &record);
        assert_eq!(total(&db, "input_tokens"), 5);
        let key = Identity::new(&["codex", ID]);
        let (fingerprint, _) = db.cursor(&key).unwrap().unwrap();
        db.save_cursor(&key, &fingerprint, 0, Utc::now().timestamp_millis())
            .unwrap();
        drain(&mut db, &record);
        assert_eq!(total(&db, "input_tokens"), 5);
    }
    #[test]
    fn conflicting_lifecycle_metadata_cannot_pin_following_rows() {
        let (_dir, mut db, record, at) = fixture();
        let turn = |t| {
            json!({"type":"event_msg","timestamp":DateTime::from_timestamp_millis(t).unwrap().to_rfc3339(),
            "payload":{"type":"task_complete","turn_id":"same-turn"}})
        };
        append(&record, &turn(at));
        append(&record, &turn(at + 1));
        append(&record, &usage(at + 2, 10));
        append(&record, &usage(at + 3, 13));
        drain(&mut db, &record);
        assert_eq!(total(&db, "turn_completed"), 1);
        assert_eq!(total(&db, "input_tokens"), 3);
    }
    #[test]
    fn partial_records_wait_for_newline_and_replaced_sources_replay_safely() {
        use std::io::Write;
        let (_dir, mut db, record, at) = fixture();
        append(&record, &usage(at, 10));
        drain(&mut db, &record);
        let path = Path::new(record["transcript"].as_str().unwrap());
        let row = usage(at + 1, 14).to_string();
        let mut f = OpenOptions::new().append(true).open(path).unwrap();
        write!(f, "{row}").unwrap();
        read(&mut db, &record, &json!({"hook_event_name":"Stop"})).unwrap();
        assert_eq!(total(&db, "input_tokens"), 0);
        writeln!(f).unwrap();
        drop(f);
        drain(&mut db, &record);
        assert_eq!(total(&db, "input_tokens"), 4);
        let replacement = path.with_extension("replacement");
        std::fs::copy(path, &replacement).unwrap();
        std::fs::rename(replacement, path).unwrap();
        drain(&mut db, &record);
        assert_eq!(total(&db, "input_tokens"), 4);
        std::fs::write(
            path,
            format!("{}\n", json!({"type":"session_meta","payload":{"id":ID}})),
        )
        .unwrap();
        append(&record, &usage(at + 2, 16));
        drain(&mut db, &record);
        assert_eq!(total(&db, "input_tokens"), 6);
    }
    #[test]
    fn disabled_collection_never_opens_or_validates_a_native_source() {
        let (_dir, mut db, mut record, _) = fixture();
        let today = Utc::now().date_naive().to_string();
        let now = Utc::now().timestamp_millis();
        let s = db.summary(ID, &today, &today, now).unwrap();
        db.configure(s["source_epoch"].as_str().unwrap(), false, 90, now)
            .unwrap();
        record["transcript"] = json!("/nonexistent/foreign-private-source");
        assert!(read(&mut db, &record, &json!({"hook_event_name":"Stop"})).is_ok());
        assert!(db.cursor(&Identity::new(&["codex", ID])).unwrap().is_none());
    }
    #[test]
    fn deadline_before_event_keeps_line_for_the_next_pass() {
        let (_dir, mut db, record, at) = fixture();
        drain(&mut db, &record);
        let key = Identity::new(&["codex", ID]);
        let before = db.cursor(&key).unwrap().unwrap().1;
        let row = json!({"type":"event_msg","timestamp":DateTime::from_timestamp_millis(at).unwrap().to_rfc3339(),
            "payload":{"type":"task_complete","turn_id":"budget-turn"}});
        append(&record, &row);
        let mut checks = 0;
        read_with_budget(&mut db, &record, &json!({"hook_event_name":"Stop"}), || {
            checks += 1;
            checks >= 2
        })
        .unwrap();
        assert_eq!(total(&db, "turn_completed"), 0);
        assert_eq!(
            db.cursor(&key).unwrap().unwrap().1,
            before,
            "deadline must not consume an unattempted event"
        );
        drain(&mut db, &record);
        assert_eq!(total(&db, "turn_completed"), 1);
    }

    #[test]
    fn deadline_between_events_replays_the_unfinished_line_exactly_once() {
        let (_dir, mut db, mut record, at) = fixture();
        record["agent"] = json!("claude");
        let key = Identity::new(&["claude", ID]);
        drain(&mut db, &record);
        let before = db.cursor(&key).unwrap().unwrap().1;
        let row = json!({"type":"assistant","timestamp":DateTime::from_timestamp_millis(at).unwrap().to_rfc3339(),
            "sessionId":ID,"uuid":"row-budget","message":{"id":"request-budget",
            "usage":{"input_tokens":3,"cache_read_input_tokens":0,"cache_creation_input_tokens":0,"output_tokens":7},
            "stop_reason":"end_turn"}});
        append(&record, &row);
        let mut checks = 0;
        read_with_budget(&mut db, &record, &json!({"hook_event_name":"Stop"}), || {
            checks += 1;
            checks >= 3
        })
        .unwrap();
        assert_eq!(total(&db, "input_tokens"), 3);
        assert_eq!(total(&db, "turn_completed"), 0);
        assert_eq!(
            db.cursor(&key).unwrap().unwrap().1,
            before,
            "deadline must leave the partially attempted line replayable"
        );
        read_with_budget(&mut db, &record, &json!({"hook_event_name":"Stop"}), || {
            false
        })
        .unwrap();
        read_with_budget(&mut db, &record, &json!({"hook_event_name":"Stop"}), || {
            false
        })
        .unwrap();
        assert_eq!(total(&db, "input_tokens"), 3);
        assert_eq!(total(&db, "turn_completed"), 1);
    }

    #[test]
    fn expired_budget_and_record_limit_keep_exact_cursor_boundaries() {
        let (_dir, mut db, record, at) = fixture();
        drain(&mut db, &record);
        let key = Identity::new(&["codex", ID]);
        let before = db.cursor(&key).unwrap().unwrap().1;
        for i in 0..100 {
            append(&record, &usage(at + i, 10 + i as u64));
        }
        let hook = json!({"hook_event_name":"Stop"});
        read_with_budget(&mut db, &record, &hook, || true).unwrap();
        assert_eq!(db.cursor(&key).unwrap().unwrap().1, before);
        assert_eq!(total(&db, "input_tokens"), 0);
        read_with_budget(&mut db, &record, &hook, || false).unwrap();
        let expected = before
            + (0..64)
                .map(|i| usage(at + i, 10 + i as u64).to_string().len() as u64 + 1)
                .sum::<u64>();
        assert_eq!(db.cursor(&key).unwrap().unwrap().1, expected);
        assert_eq!(total(&db, "input_tokens"), 63);
        drain(&mut db, &record);
        assert_eq!(total(&db, "input_tokens"), 99);
    }

    #[test]
    fn cursor_write_failure_rolls_back_accepted_events_and_allows_replay() {
        let (dir, mut db, record, at) = fixture();
        drain(&mut db, &record);
        let key = Identity::new(&["codex", ID]);
        let before = db.cursor(&key).unwrap().unwrap().1;
        let raw =
            rusqlite::Connection::open(dir.path().join("analytics/analytics.sqlite3")).unwrap();
        raw.execute_batch("CREATE TRIGGER reject_cursor BEFORE UPDATE ON cursors BEGIN SELECT RAISE(ABORT,'synthetic cursor failure'); END;").unwrap();
        append(
            &record,
            &json!({"type":"event_msg","timestamp":DateTime::from_timestamp_millis(at).unwrap().to_rfc3339(),
            "payload":{"type":"task_complete","turn_id":"cursor-failure-turn"}}),
        );
        assert!(
            read_with_budget(&mut db, &record, &json!({"hook_event_name":"Stop"}), || {
                false
            })
            .is_err()
        );
        assert_eq!(db.cursor(&key).unwrap().unwrap().1, before);
        assert_eq!(
            total(&db, "turn_completed"),
            0,
            "event and cursor must commit atomically"
        );
        raw.execute_batch("DROP TRIGGER reject_cursor;").unwrap();
        drain(&mut db, &record);
        assert_eq!(total(&db, "turn_completed"), 1);
    }

    #[test]
    fn second_event_sql_failure_rolls_back_the_pass_and_replays() {
        let (dir, mut db, record, at) = fixture();
        drain(&mut db, &record);
        let key = Identity::new(&["codex", ID]);
        let before = db.cursor(&key).unwrap().unwrap().1;
        for turn in ["first-valid", "second-valid"] {
            append(
                &record,
                &json!({"type":"event_msg","timestamp":DateTime::from_timestamp_millis(at).unwrap().to_rfc3339(),
                "payload":{"type":"task_complete","turn_id":turn}}),
            );
        }
        let raw =
            rusqlite::Connection::open(dir.path().join("analytics/analytics.sqlite3")).unwrap();
        // The message deliberately resembles a semantic rejection. Classification
        // must use the error type, never text from a SQLite error or native row.
        raw.execute_batch("CREATE TRIGGER reject_second_event BEFORE INSERT ON events WHEN (SELECT count(*) FROM events)=1 BEGIN SELECT RAISE(ABORT,'Conflicting analytics event identity'); END;").unwrap();
        let hook = json!({"hook_event_name":"Stop"});
        let failed = read_with_budget(&mut db, &record, &hook, || false);
        assert_eq!(
            (
                failed.is_err(),
                total(&db, "turn_completed"),
                db.cursor(&key).unwrap().unwrap().1
            ),
            (true, 0, before),
            "SQL failure must roll back the prior accepted event and cursor"
        );
        raw.execute_batch("DROP TRIGGER reject_second_event;")
            .unwrap();
        read_with_budget(&mut db, &record, &hook, || false).unwrap();
        assert_eq!(total(&db, "turn_completed"), 2);
        assert_eq!(
            db.cursor(&key).unwrap().unwrap().1,
            std::fs::metadata(record["transcript"].as_str().unwrap())
                .unwrap()
                .len()
        );
        read_with_budget(&mut db, &record, &hook, || false).unwrap();
        assert_eq!(total(&db, "turn_completed"), 2);
    }

    #[test]
    fn stream_identity_and_byte_record_bounds_are_enforced_without_storing_text() {
        use std::io::Write;
        let (dir, mut db, record, at) = fixture();
        let path = Path::new(record["transcript"].as_str().unwrap());
        let mut f = OpenOptions::new().append(true).open(path).unwrap();
        writeln!(
            f,
            "{}",
            json!({"type":"response_item","text":"PRIVATE_SENTINEL".repeat(8000)})
        )
        .unwrap();
        drop(f);
        for i in 0..100 {
            append(&record, &usage(at + i, 10 + i as u64));
        }
        let (identity, _) =
            crate::platform::FileIdentity::with_metadata(&std::fs::File::open(path).unwrap())
                .unwrap();
        let fingerprint =
            Identity::new(&[&identity.device.to_string(), &identity.inode.to_string()]);
        let key = Identity::new(&["codex", ID]);
        db.save_cursor(&key, &fingerprint, 0, Utc::now().timestamp_millis())
            .unwrap();
        read(&mut db, &record, &json!({"hook_event_name":"Stop"})).unwrap();
        assert!(db.cursor(&key).unwrap().unwrap().1 <= BYTES);
        drain(&mut db, &record);
        assert_eq!(total(&db, "input_tokens"), 99);
        let bytes = std::fs::read(dir.path().join("analytics/analytics.sqlite3")).unwrap();
        assert!(!bytes
            .windows(b"PRIVATE_SENTINEL".len())
            .any(|w| w == b"PRIVATE_SENTINEL"));
        std::fs::write(
            path,
            format!(
                "{}\n",
                json!({"type":"session_meta","payload":{"id":"foreign"}})
            ),
        )
        .unwrap();
        assert!(read(&mut db, &record, &json!({"hook_event_name":"Stop"})).is_err());
    }

    #[test]
    fn large_codex_header_is_verified_before_reading_any_usage() {
        let (_dir, mut db, record, at) = fixture();
        let key = Identity::new(&["codex", ID]);
        let hook = json!({});
        for n in [28 * 1024, HEADER as usize] {
            let header =
                json!({"type":"session_meta","payload":{"id":ID,"instructions":"x".repeat(n)}});
            std::fs::write(
                record["transcript"].as_str().unwrap(),
                format!("{header}\n"),
            )
            .unwrap();
            append(&record, &usage(at, 2));
            if n < HEADER as usize {
                append(&record, &usage(at + 1, 7));
                // Header verification can consume the whole first hook.
                // No usage or cursor progress until a later bounded pass.
                read_with_budget(&mut db, &record, &hook, || true).unwrap();
                assert_eq!(total(&db, "input_tokens"), 0);
                assert_eq!(db.cursor(&key).unwrap().unwrap().1, 0);
                drain_with_hook(&mut db, &record, &hook);
            } else {
                // Distinct usage would change the total if it leaked through.
                append(&record, &usage(at + 2, 19));
                let before = db.cursor(&key).unwrap().unwrap().1;
                let err = read(&mut db, &record, &hook).unwrap_err();
                assert_eq!(err.to_string(), "Incomplete native metadata");
                assert_eq!(db.cursor(&key).unwrap().unwrap().1, before);
            }
            assert_eq!(total(&db, "input_tokens"), 5);
        }
    }

    #[test]
    fn implicit_codex_launch_shares_native_usage_but_never_relabels_a_switch() {
        use super::super::store::detail::handle;
        let (dir, mut db, mut record, at) = fixture();
        let run = |q| handle(dir.path(), q, at - 1).unwrap();
        let before = run(json!({"action":"status"}));
        run(
            json!({"action":"configure","epoch":before["epoch"],"days":14,"mib":16,"enabled":true,"confirm":true}),
        );
        record["run_identity_version"] = json!(1);
        record["startup_kind"] = json!("new");
        record["supervisor"] = json!({"pid":42,"start":"fixture"});
        record["agent_home"] = Value::Null;
        // The supervisor records a null ID when the launcher relies on the native default.
        for (i, account) in [
            Value::Null,
            Value::Null,
            json!("native-codex"),
            json!("native-codex"),
            json!("work"),
            json!("work"),
        ]
        .into_iter()
        .enumerate()
        {
            record["account_id"] = account;
            append(&record, &usage(at + i as i64, 10 * (i as u64 + 1)));
            drain(&mut db, &record);
        }
        let res = run(json!({"action":"read","from":at-1,"until":at+10}));
        let rows = res["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 5);
        assert_ne!(rows[2][3], "");
        assert_eq!(rows[0][3], rows[2][3]);
        assert_eq!(rows[1][3], rows[2][3]);
        assert_eq!(rows[3][3], "");
        assert_ne!(rows[4][3], "");
        assert_ne!(rows[4][3], rows[2][3]);
        assert!(!res.to_string().contains("native-codex"));
    }

    #[test]
    fn local_detail_conserves_input_and_preserves_version_and_privacy() {
        use super::super::store::detail::handle;
        let (dir, mut db, mut record, at) = fixture();
        record["account_id"] = json!("PRIVATE_PROFILE");
        let run = |q| handle(dir.path(), q, at - 1).unwrap();
        let before = run(json!({"action":"status"}));
        assert_eq!(before["enabled"], false);
        let q = json!({"action":"configure","epoch":before["epoch"],"days":14,"mib":16,"enabled":true,"confirm":true});
        let on = run(q.clone());
        assert!(handle(dir.path(), q, at).is_err());
        let read_page = || {
            handle(
                dir.path(),
                json!({"action":"read","from":at-200,"until":at+500}),
                at + 500,
            )
            .unwrap()
        };
        append(
            &record,
            &json!({"type":"turn_context","payload":{"model":"gpt-6.3-astra","text":"HIDDEN"}}),
        );
        for (i, n) in [10, 1010, 1040].into_iter().enumerate() {
            let mut row = usage(at + i as i64, n);
            let tokens = &mut row["payload"]["info"]["total_token_usage"];
            tokens["cached_input_tokens"] = json!(if i == 0 { 0 } else { 800 });
            tokens["output_tokens"] = json!(if i == 0 { 1 } else { 201 });
            tokens["reasoning_output_tokens"] = json!(if i == 0 { 0 } else { 60 });
            if i == 2 {
                record["account_id"] = json!("CHANGED");
            }
            append(&record, &row);
            drain(&mut db, &record);
        }
        let res = read_page();
        assert_eq!(res["rows"].as_array().unwrap().len(), 2);
        let row = res["rows"][0].as_array().unwrap();
        assert_eq!(row[4], "gpt-6.3-astra");
        assert_eq!(
            row[5..10],
            [json!(200), json!(200), json!(800), Value::Null, json!(60)]
        );
        assert_ne!(row[3], "");
        assert_eq!(res["rows"][1][3], "");
        for secret in [ID, "PRIVATE_PROFILE", "HIDDEN"] {
            assert!(!res.to_string().contains(secret));
        }
        let cleared = handle(
            dir.path(),
            json!({"action":"clear","epoch":on["epoch"],"confirm":true}),
            at + 5,
        )
        .unwrap();
        assert_ne!(on["salt"], cleared["salt"]);
        assert_eq!(read_page()["rows"], json!([]));
        assert_eq!(total(&db, "input_tokens"), 1030);
    }

    #[test]
    fn missing_cache_and_large_attachments_do_not_relabel_prior_usage() {
        use super::super::store::detail::handle;
        let (dir, mut db, record, at) = fixture();
        let run = |q| handle(dir.path(), q, at - 1).unwrap();
        let before = run(json!({"action":"status"}));
        run(
            json!({"action":"configure","epoch":before["epoch"],"days":14,"mib":16,"enabled":true,"confirm":true}),
        );
        for i in 0..5 {
            let mut row = usage(at + i, 10 * (1 + i as u64));
            row["payload"]["info"]["total_token_usage"]["cached_input_tokens"] =
                if i == 1 { Value::Null } else { json!(i) };
            if i == 3 {
                append(
                    &record,
                    &json!({"type":"response_item","text":"x".repeat(512*1024)}),
                );
            }
            append(&record, &row);
            drain(&mut db, &record);
        }
        let res = run(json!({"action":"read","from":at-200,"until":at+500}));
        let rows = res["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0][10], 10);
        assert_eq!(rows[1][10], 10);
        assert_eq!(rows[2][5], 9);
        assert_eq!(rows[2][7], 1);
    }

    #[test]
    fn claude_detail_keeps_distinct_cache_components_and_deduplicates() {
        use super::super::store::detail::handle;
        let (dir, mut db, mut record, at) = fixture();
        record["agent"] = json!("claude");
        let before = handle(dir.path(), json!({"action":"status"}), at - 1).unwrap();
        let on=handle(dir.path(),json!({"action":"configure","epoch":before["epoch"],"days":14,"mib":16,"enabled":true,"confirm":true}),at-1).unwrap();
        let row = json!({"type":"assistant","timestamp":DateTime::from_timestamp_millis(at).unwrap().to_rfc3339(),"sessionId":ID,
            "uuid":"one","message":{"id":"exact","model":"claude-opus-5-5","usage":{"input_tokens":120,"cache_read_input_tokens":600,"cache_creation_input_tokens":80,"output_tokens":200}}});
        for _ in 0..2 {
            append(&record, &row);
            drain(&mut db, &record);
        }
        let page = handle(
            dir.path(),
            json!({"action":"read","from":at,"until":at+1}),
            at + 1,
        )
        .unwrap();
        assert_eq!(page["rows"].as_array().unwrap().len(), 1);
        assert_eq!(
            page["rows"][0].as_array().unwrap()[4..9],
            [
                json!("claude-opus-5-5"),
                json!(120),
                json!(200),
                json!(600),
                json!(80)
            ]
        );
        db.purge(on["epoch"].as_str().unwrap(), at + 3).unwrap();
        let after = handle(dir.path(), json!({"action":"status"}), at + 4).unwrap();
        assert_eq!(after["entries"], 0);
        assert_ne!(after["salt"], on["salt"]);
    }
}
