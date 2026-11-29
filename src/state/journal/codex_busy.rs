//! Presentation matches are separate from delivery receipts and native events.
use super::*;
use std::time::Duration;

fn initialize(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS codex_busy_activity (
            seq INTEGER PRIMARY KEY, request TEXT NOT NULL UNIQUE, name TEXT NOT NULL,
            run TEXT NOT NULL, conversation TEXT NOT NULL, submitted_at REAL NOT NULL,
            has_files INTEGER NOT NULL
         );
         CREATE INDEX IF NOT EXISTS codex_busy_activity_scope
         ON codex_busy_activity(name, conversation, run, seq);",
    )
    .map_err(|error| error.to_string())
}

pub(super) fn note_turn(record: &Value, hook: &Value, event: &mut Value) {
    if record["agent"] == "codex"
        && event["type"] == "UserPromptSubmit"
        && hook["session_id"] == record["conversation_id"]
        && !string(record, "conversation_id").is_empty()
        && event["message_text"].is_string()
    {
        if let Some(turn) = input::acceptance::codex_turn(hook) {
            event["codex_activity_turn"] = turn;
        }
    }
}

pub(in crate::state) fn record_match(
    record: &Value,
    receipt: &Value,
    turn: &Value,
    enter_at: f64,
    append_at: f64,
) -> Result<()> {
    let db = event_db_with_timeout(&root(), Duration::ZERO)?;
    let name = journal_name(record);
    let run = string(record, "run_id");
    let conversation = string(record, "conversation_id");
    let (Some(turn), Some(submitted_at), Some(files)) = (
        turn.as_str(),
        receipt["submitted_at"].as_f64(),
        receipt["attachments"].as_array(),
    ) else {
        return Ok(());
    };
    // A synchronous hook reports the prompt before Codex appends its input.
    // Ambiguous or absent journal rows never get grouped.
    let mut search = db
        .prepare(
            "SELECT seq,payload FROM (SELECT seq,payload FROM events
           WHERE name=?1 AND conversation=?2 ORDER BY seq DESC LIMIT 64)
         WHERE json_extract(payload,'$.type')='UserPromptSubmit'
           AND json_extract(payload,'$.run_id')=?3
           AND json_extract(payload,'$.codex_activity_turn')=?4
           AND json_extract(payload,'$.at') BETWEEN ?5 AND ?6 LIMIT 2",
        )
        .map_err(|error| error.to_string())?;
    let mut rows = search
        .query(params![name, conversation, run, turn, enter_at, append_at])
        .map_err(|error| error.to_string())?;
    let Some(row) = rows.next().map_err(|error| error.to_string())? else {
        return Ok(());
    };
    let seq: i64 = row.get(0).map_err(|error| error.to_string())?;
    let payload: String = row.get(1).map_err(|error| error.to_string())?;
    if rows.next().map_err(|error| error.to_string())?.is_some() {
        return Ok(());
    }
    drop(rows);
    drop(search);
    let event: Value = serde_json::from_str(&payload).map_err(|error| error.to_string())?;
    if event["message_text"] != receipt["submitted_text"]
        || event["message_text_truncated"] != false
        || event.get("codex_terminal_request_id").is_some()
    {
        return Ok(());
    }
    // Both uniqueness constraints apply atomically, including concurrent
    // observations of the same append. Neither original record is changed.
    initialize(&db)?;
    db.execute(
        "INSERT OR IGNORE INTO codex_busy_activity
         SELECT ?1,?2,?3,?4,?5,?6,?7 FROM events WHERE seq=?1 AND payload=?8",
        params![
            seq,
            string(receipt, "request_id"),
            name,
            run,
            conversation,
            submitted_at,
            !files.is_empty(),
            payload
        ],
    )
    .map_err(|error| error.to_string())?;
    let _ = db.execute(
        "DELETE FROM codex_busy_activity WHERE seq<=?1",
        [seq - 50000],
    );
    Ok(())
}

pub(super) fn decorate(db: &Connection, record: &Value, output: &mut Value) {
    if record["agent"] != "codex"
        || string(record, "conversation_id").is_empty()
        || string(record, "run_id").is_empty()
    {
        return;
    }
    let rows = (|| {
        let mut query = db.prepare(
            "SELECT matches.seq, request, submitted_at, has_files
             FROM codex_busy_activity matches JOIN events ON events.seq=matches.seq
               AND events.name=matches.name AND events.conversation=matches.conversation
             WHERE matches.name=?1 AND matches.conversation=?2 AND matches.run=?3
             ORDER BY matches.seq DESC LIMIT 64",
        )?;
        let matches = query.query_map(
            params![
                journal_name(record),
                string(record, "conversation_id"),
                string(record, "run_id")
            ],
            |row| {
                Ok(json!({"native_seq": row.get::<_, i64>(0)?,
                "request_id": row.get::<_, String>(1)?,
                "submitted_at": row.get::<_, f64>(2)?,
                "has_files": row.get::<_, bool>(3)?}))
            },
        )?;
        matches.collect::<rusqlite::Result<Vec<_>>>()
    })();
    if let Ok(matches) = rows {
        output["codex_busy_activity_matches"] = json!(matches);
    }
}
