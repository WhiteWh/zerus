//! Bounded native identity locators. The original receipt remains the proof.
use super::*;

pub(super) fn install(db: &Connection) -> Result<()> {
    sql(db.execute_batch(
        "CREATE TABLE IF NOT EXISTS receipt_codex_input(request TEXT PRIMARY KEY, native TEXT NOT NULL);
         CREATE INDEX IF NOT EXISTS receipt_codex_input_native ON receipt_codex_input(native,request);
         CREATE TRIGGER IF NOT EXISTS receipt_codex_input_removed AFTER DELETE ON receipt_rows
           WHEN OLD.source='terminal' BEGIN DELETE FROM receipt_codex_input WHERE request=OLD.request; END;",
    ))
}

fn native_key(receipt: &Value) -> Option<String> {
    if !string(receipt, "name").starts_with("codex/")
        || receipt["status"] != "submitted"
        || !receipt["sender"].is_null()
        || !receipt["origin"].is_null()
        || !receipt["delivery"].is_null()
    {
        return None;
    }
    if receipt["transport"] == "codex_queue" && receipt["codex_outbox"] == true {
        let client = string(receipt, "codex_client_id");
        let queued = string(receipt, "native_queued_message_id");
        return (canonical_id(client) && canonical_id(queued)).then(|| format!("client:{client}"));
    }
    if receipt["transport"] == "terminal" {
        let turn = string(receipt, "codex_terminal_turn_id");
        return (!turn.is_empty() && turn.len() <= 200).then(|| format!("turn:{turn}"));
    }
    None
}

fn canonical_id(value: &str) -> bool {
    uuid::Uuid::parse_str(value).is_ok_and(|id| !id.is_nil() && id.to_string() == value)
}

pub(super) fn remember(db: &Connection, source: Source, receipt: &Value) -> Result<()> {
    if source == Source::Terminal {
        if let Some(native) = native_key(receipt) {
            sql(db.execute(
                "INSERT OR IGNORE INTO receipt_codex_input VALUES (?1,?2)",
                params![string(receipt, "request_id"), native],
            ))?;
        }
    }
    Ok(())
}

pub(in crate::state) fn codex_composer_receipt(
    state: &Path,
    record: &Value,
    turn: &str,
    client: Option<&str>,
) -> Option<Value> {
    let native = match client {
        Some(client) if canonical_id(client) => format!("client:{client}"),
        Some(_) => return None,
        None => format!("turn:{turn}"),
    };
    let catalog = Catalog::open(state, false).ok()?;
    let mut statement = catalog
        .db
        .prepare_cached(
            "SELECT i.request FROM receipt_codex_input i JOIN receipt_rows r
         ON r.source='terminal' AND r.request=i.request WHERE i.native=?1
         AND r.name=?2 AND r.run=?3 AND r.conversation=?4 LIMIT 2",
        )
        .ok()?;
    let mut rows = statement
        .query(params![
            native,
            string(record, "name"),
            string(record, "run_id"),
            string(record, "conversation_id")
        ])
        .ok()?;
    let request: String = rows.next().ok()??.get(0).ok()?;
    if rows.next().ok()?.is_some() || !canonical_id(&request) {
        return None;
    }
    let receipt = read_codex_display_original(
        &catalog
            .state
            .join("input_receipts")
            .join(format!("{request}.json")),
    )
    .ok()?;
    (native_key(&receipt).as_deref() == Some(&native)
        && receipt["request_id"] == request
        && receipt["name"] == record["name"]
        && receipt["run_id"] == record["run_id"]
        && receipt["conversation_id"] == record["conversation_id"])
        .then_some(receipt)
}
