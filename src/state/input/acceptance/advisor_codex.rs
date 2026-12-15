//! Active-turn proof used only by Advisor.
use super::*;
use std::time::Instant;

pub(super) fn codex_active_boundary(rows: &[Value], turn: &Value) -> Option<usize> {
    let (index, row) = rows.iter().enumerate().rev().find(|(_, row)| {
        row["type"] == "event_msg"
            && matches!(
                string(&row["payload"], "type"),
                "task_started"
                    | "turn_started"
                    | "task_complete"
                    | "turn_complete"
                    | "turn_aborted"
            )
    })?;
    let payload = &row["payload"];
    (matches!(string(payload, "type"), "task_started" | "turn_started")
        && codex_turn(payload).as_ref() == Some(turn))
    .then_some(index)
}

/// Codex associates each dequeued message's client ID with its first native
/// user item. Receipt text or the most recent enqueued request cannot substitute.
pub(in crate::state) fn advisor_codex_composer(
    config: &crate::config::Config,
    record: &Value,
    turn: &str,
) -> bool {
    advisor_codex_receipt(&config.state, record, turn).is_some_and(|receipt| {
        crate::desktop::advisor_input::matches(
            config,
            &receipt,
            chrono::Utc::now().timestamp_millis(),
        )
    })
}

fn advisor_codex_receipt(state: &Path, record: &Value, turn: &str) -> Option<Value> {
    let account = codex_tasks::history::HistoryRoot::open(record).ok()?;
    let transcript = account
        .resolve_transcript(Path::new(string(record, "transcript")))
        .ok()?;
    let source = source(&transcript, Some(string(record, "conversation_id")), false)?;
    let id = json!(turn);
    let boundary = codex_active_boundary(&source.rows, &id)?;
    let started = &source.rows[boundary];
    let active = &source.rows[boundary + 1..];
    let mut native_prompts = active
        .iter()
        .filter(|row| row["type"] == "event_msg" && row["payload"]["type"] == "user_message");
    let native_prompt = native_prompts.next();
    let event_client = native_prompt.and_then(|row| row["payload"]["client_id"].as_str());
    if native_prompts.next().is_some() {
        return None;
    }
    let queue_turn = started["payload"]["turn_attribution"]["turn_trigger"] == "queue";
    let history = || codex_history_input(&account, string(record, "conversation_id"), turn);
    let queued_receipt = if queue_turn || event_client.is_some() {
        let client = match event_client {
            Some(client) => client.to_owned(),
            None => history()?.1,
        };
        receipt_index::codex_composer_receipt(state, record, turn, Some(&client))
    } else {
        None
    };
    let receipt = if queue_turn || queued_receipt.is_some() {
        queued_receipt?
    } else {
        let receipt = receipt_index::codex_composer_receipt(state, record, turn, None)?;
        let prompt = if let Some(row) = native_prompt {
            row["payload"]["message"].as_str()?
        } else {
            // The rollout also contains synthetic user-role context. Codex's
            // first user item identifies the actual prompt of this turn.
            let (item, _) = history()?;
            active.iter().find_map(|row| {
                let payload = &row["payload"];
                let id = string(payload, "id");
                (row["type"] == "response_item"
                    && payload["type"] == "message"
                    && payload["role"] == "user"
                    && (id == item || id.strip_prefix("msg_") == Some(&item)))
                .then(|| text(&payload["content"], "input_text"))
                .flatten()
            })?
        };
        if prompt != string(&receipt, "submitted_text") {
            return None;
        }
        receipt
    };
    let submitted = receipt["submitted_at"].as_f64()?;
    (submitted > 0.0
        && submitted <= timestamp(started)?
        && source.current()
        && account.verify().is_ok())
    .then_some(receipt)
}

fn codex_history_input(
    account: &codex_tasks::history::HistoryRoot,
    thread: &str,
    turn: &str,
) -> Option<(String, String)> {
    use rusqlite::{Connection, OpenFlags};
    let path = account.path().join("thread_history_1.sqlite");
    let file = |suffix: &str| {
        account
            .path()
            .join(format!("thread_history_1.sqlite{suffix}"))
    };
    let regular = |suffix| {
        fs::symlink_metadata(file(suffix))
            .ok()
            .is_some_and(|meta| meta.is_file())
    };
    let absent = |suffix| {
        fs::symlink_metadata(file(suffix)).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
    };
    if !regular("")
        || !absent("-journal")
        || !(regular("-wal") && regular("-shm") || absent("-wal") && absent("-shm"))
    {
        return None;
    }
    let original = crate::platform::file_identity(&path)?;
    #[cfg(unix)]
    let identity = crate::sqlite_file::existing(&path).ok()?;
    let mut db = Connection::open_with_flags(
        &path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .ok()?;
    #[cfg(unix)]
    crate::sqlite_file::bind(&db, identity).ok()?;
    db.busy_timeout(Duration::ZERO).ok()?;
    // Each native user item is bounded independently of the size of the
    // account's history database.
    unsafe {
        rusqlite::ffi::sqlite3_limit(db.handle(), rusqlite::ffi::SQLITE_LIMIT_LENGTH, 384 * 1024);
    }
    let deadline = Instant::now() + Duration::from_millis(75);
    db.progress_handler(250, Some(move || Instant::now() >= deadline)).ok()?;
    db.execute_batch("PRAGMA query_only=ON; PRAGMA trusted_schema=OFF;")
        .ok()?;
    let input = db.query_row(
        "SELECT i.item_id, json_extract(i.item_json,'$.clientId') FROM thread_turns t JOIN thread_items i
           ON i.thread_id=t.thread_id AND i.turn_id=t.turn_id AND i.item_id=t.first_user_item_id
         WHERE t.thread_id=?1 AND t.turn_id=?2 AND t.status='inProgress' AND i.item_type='userMessage'
           AND length(i.item_json)<=393216 AND NOT EXISTS (
             SELECT 1 FROM thread_items later WHERE later.thread_id=i.thread_id AND later.turn_id=i.turn_id
               AND later.rollout_ordinal>i.rollout_ordinal AND later.item_type='userMessage')",
        [thread, turn], |row| Ok((row.get(0)?, row.get::<_, Option<String>>(1)?.unwrap_or_default())),
    ).ok()?;
    #[cfg(unix)]
    crate::sqlite_file::bind(&db, identity).ok()?;
    (Instant::now() < deadline && crate::platform::file_identity(&path) == Some(original))
        .then_some(input)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn advisor_matches_the_consumed_codex_client_with_equal_messages_in_the_queue() {
        let fixture = tempfile::tempdir().unwrap();
        let account = fixture.path().join("codex");
        let transcript = account.join("sessions/rollout.jsonl");
        let state = fixture.path().join("state");
        fs::create_dir_all(transcript.parent().unwrap()).unwrap();
        fs::create_dir_all(state.join("input_receipts")).unwrap();
        let id = |n| uuid::Uuid::from_u128(n).to_string();
        let conversation = id(1);
        let turn = id(2);
        let first = id(3);
        let second = id(4);
        let started_at = chrono::Utc::now() - chrono::Duration::seconds(2);
        let submitted_at = started_at.timestamp() as f64 - 2.0;
        let header = json!({"type":"session_meta","payload":{"id":conversation}});
        let start = json!({"type":"event_msg","timestamp":started_at.to_rfc3339(),
            "payload":{"type":"task_started","turn_id":turn,"turn_attribution":{"turn_trigger":"queue"}}});
        let user = json!({"type":"response_item","timestamp":started_at.to_rfc3339(),
            "payload":{"type":"message","role":"user","id":"msg_first","content":[{"type":"input_text","text":"same"}]}});
        fs::write(&transcript, format!("{header}\n{start}\n{user}\n")).unwrap();
        let record = json!({"name":"codex/example/requester","run_id":id(5),"conversation_id":conversation,
            "agent":"codex","agent_home":account,"transcript":transcript,"input_pending_request":id(8)});
        for (request, queued, client) in [(id(6), id(7), &first), (id(8), id(9), &second)] {
            let receipt = json!({"request_id":request,"name":record["name"],"run_id":record["run_id"],
                "conversation_id":conversation,"transport":"codex_queue","codex_outbox":true,"status":"submitted",
                "submitted_at":submitted_at,"native_queued_message_id":queued,"codex_client_id":client,
                "digest":"b".repeat(64),"submitted_text":"same","attachments":[]});
            receipt_index::persist(
                &state.join(format!("input_receipts/{request}.json")),
                &receipt,
            )
            .unwrap();
        }
        let database = rusqlite::Connection::open(account.join("thread_history_1.sqlite")).unwrap();
        database.execute_batch("CREATE TABLE thread_turns(thread_id,turn_id,status,first_user_item_id);
            CREATE TABLE thread_items(thread_id,turn_id,item_id,item_type,item_json,rollout_ordinal);").unwrap();
        database
            .execute(
                "INSERT INTO thread_turns VALUES (?1,?2,'inProgress','first')",
                [&conversation, &turn],
            )
            .unwrap();
        database
            .execute(
                "INSERT INTO thread_items VALUES (?1,?2,'first','userMessage',?3,1)",
                [&conversation, &turn, &json!({"clientId":first}).to_string()],
            )
            .unwrap();
        assert_eq!(
            advisor_codex_receipt(&state, &record, &turn).unwrap()["request_id"],
            id(6)
        );
        assert!(advisor_codex_receipt(&state, &record, &id(10)).is_none());
        let config = crate::config::Config {
            home: fixture.path().display().to_string(),
            dir: fixture.path().join("config"),
            state: state.clone(),
            selves: vec![],
            peers: vec![],
            base_peers: vec![],
            peers_from_environment: false,
            machines: Default::default(),
            tab: false,
            tab_colors: String::new(),
        };
        assert!(!advisor_codex_composer(&config, &record, &turn));

        database
            .execute(
                "INSERT INTO thread_items VALUES (?1,?2,'later','userMessage',?3,2)",
                [
                    &conversation,
                    &turn,
                    &json!({"clientId":second}).to_string(),
                ],
            )
            .unwrap();
        assert!(advisor_codex_receipt(&state, &record, &turn).is_none());
        database
            .execute("DELETE FROM thread_items WHERE item_id='later'", [])
            .unwrap();
        let terminal = json!({"request_id":id(11),"name":record["name"],"run_id":record["run_id"],
            "conversation_id":conversation,"transport":"terminal","status":"submitted","submitted_at":submitted_at,
            "codex_terminal_turn_id":turn,"digest":"b".repeat(64),"submitted_text":"same","attachments":[]});
        receipt_index::persist(
            &state.join(format!("input_receipts/{}.json", id(11))),
            &terminal,
        )
        .unwrap();
        let mut start = start;
        start["payload"]["turn_attribution"]["turn_trigger"] = json!("user");
        let mut context = user.clone();
        context["payload"]["id"] = json!("msg_context");
        context["payload"]["content"][0]["text"] = json!("synthetic context");
        fs::write(
            &transcript,
            format!("{header}\n{start}\n{context}\n{user}\n"),
        )
        .unwrap();
        assert_eq!(
            advisor_codex_receipt(&state, &record, &turn).unwrap()["request_id"],
            id(11)
        );
        let end = json!({"type":"event_msg","payload":{"type":"turn_aborted","turn_id":turn}});
        fs::write(&transcript, format!("{header}\n{start}\n{user}\n{end}\n")).unwrap();
        assert!(advisor_codex_receipt(&state, &record, &turn).is_none());
    }
}
