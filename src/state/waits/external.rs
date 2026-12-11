//! A job wakes one exact waiting run through ordinary guarded input.
use super::*;
use std::io::{Seek, SeekFrom};
use std::process::{Command, Stdio};

const MAX_RESULT_BYTES: usize = 2048;

fn update(tx: &Connection, value: &Value, state: &str) -> rusqlite::Result<()> {
    tx.execute(
        "UPDATE waits SET state=?2,updated=max(updated+0.001,?3),payload=?4 WHERE id=?1",
        params![text(value, "id"), state, now(), value.to_string()],
    )?;
    tx.execute(
        "UPDATE owners SET revision=revision+1 WHERE run=?1 AND conversation=?2",
        params![
            text(&value["waiter"], "run_id"),
            text(&value["waiter"]["endpoint"], "conversation"),
        ],
    )?;
    Ok(())
}

pub(super) fn publish(
    db: &mut Connection,
    input: &Value,
    machine: &str,
    send: impl FnOnce(&str, &Value) -> anyhow::Result<Value>,
) -> anyhow::Result<Value> {
    let wait = text(input, "wait_id");
    let result = text(input, "result");
    ensure!(uuid(wait), "A canonical wait ID is required");
    ensure!(
        text(input, "waiter_machine") == machine,
        "Choose the waiting computer"
    );
    ensure!(
        !result.trim().is_empty()
            && result.len() <= MAX_RESULT_BYTES
            && !result
                .chars()
                .any(|c| c.is_control() && c != '\n' && c != '\t'),
        "Provide a nonempty external result of at most 2048 bytes"
    );
    let digest = format!("{:x}", Sha256::digest(result.as_bytes()));
    let transaction = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let (payload, state, token): (String, String, String) = transaction.query_row(
        "SELECT payload,state,token FROM waits WHERE id=?1",
        [wait],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    let mut value: Value = serde_json::from_str(&payload)?;
    let supplied = text(input, "reply_token").as_bytes();
    ensure!(
        supplied.len() == token.len()
            && supplied
                .iter()
                .zip(token.as_bytes())
                .fold(0, |diff, (a, b)| diff | (a ^ b))
                == 0,
        "Invalid scoped reply ticket"
    );
    ensure!(
        value["producer"]["provider"] == "external"
            && value["waiter"]["endpoint"]["machine"] == machine
            && input["expected_run_id"] == value["waiter"]["run_id"]
            && input["expected_conversation_id"] == value["waiter"]["endpoint"]["conversation"],
        "External wait identity changed"
    );
    ensure!(state != "cancelled", "This wait was cancelled");
    if let Some(recorded) = value["external_digest"].as_str() {
        ensure!(
            recorded == digest,
            "The original external result already owns this wait"
        );
        if value["external_delivery"] != "budget_deferred" {
            return Ok(public(&value, &state));
        }
    }
    ensure!(state == "awaiting_result", "This wait is not open");
    ensure!(
        uuid(text(&value, "external_request_id")),
        "Missing delivery identity"
    );
    let target = text(&value["waiter"], "name").to_owned();
    ensure!(
        !target.starts_with(['-', '@']) && target.contains('/'),
        "Invalid waiting session name"
    );
    let record = if target.starts_with("dsh/") {
        dsh::binding(&target).ok()
    } else if target.starts_with("opencode/") {
        opencode::binding(&target).ok()
    } else {
        read(&target).ok()
    };
    if let Some(reason) = record
        .as_ref()
        .and_then(|row| crate::accounts::budget::hold(row, now()))
    {
        value["external_digest"] = json!(digest);
        value["external_delivery"] = json!("budget_deferred");
        value["external_hold_reason"] = json!(reason);
        update(&transaction, &value, "awaiting_result")?;
        transaction.commit()?;
        return Ok(public(&value, "awaiting_result"));
    }
    value
        .as_object_mut()
        .unwrap()
        .remove("external_hold_reason");
    let request = json!({
        "request_id": value["external_request_id"],
        "expected_run_id": value["waiter"]["run_id"],
        "expected_conversation_id": value["waiter"]["endpoint"]["conversation"],
        "text": format!("[Zerus external result: {}]\n{}", text(&value, "label"), result.trim()),
    });
    value["external_digest"] = json!(digest);
    value["external_delivery"] = json!("dispatching");
    update(&transaction, &value, "awaiting_result")?;
    transaction.commit()?;

    // Once reserved, the only path with a native effect is this call. When
    // either writer exits without a receipt, a replay can only read status.
    let receipt = send(&target, &request).ok();
    let transaction = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let current_state: String =
        transaction.query_row("SELECT state FROM waits WHERE id=?1", [wait], |row| {
            row.get(0)
        })?;
    let exact = receipt.as_ref().filter(|receipt| {
        receipt["status"] == "submitted"
            && receipt["request_id"] == request["request_id"]
            && receipt["run_id"] == request["expected_run_id"]
            && receipt["conversation_id"] == request["expected_conversation_id"]
    });
    let outcome = if let Some(receipt) = exact {
        value["external_delivery"] = json!("submitted");
        value["result_receipt"] = json!({
            "request_id": receipt["request_id"], "submitted_at": receipt["submitted_at"],
        });
        "completed"
    } else {
        value["external_delivery"] = json!("unconfirmed");
        "awaiting_result"
    };
    let next = if current_state == "cancelled" {
        "cancelled"
    } else {
        outcome
    };
    update(&transaction, &value, next)?;
    transaction.commit()?;
    Ok(public(&value, next))
}

pub(super) fn send(machine: &str, target: &str, request: &Value) -> anyhow::Result<Value> {
    // Regular files give the nested CLI bounded input without holding open
    // terminal pipes. The worker uses the same guarded Send for each backend.
    let mut input = tempfile::tempfile()?;
    serde_json::to_writer(&mut input, request)?;
    input.seek(SeekFrom::Start(0))?;
    let mut output = tempfile::tempfile()?;
    let mut command = Command::new(std::env::current_exe()?);
    command
        .args(["--expect-machine", machine, "send", target, "--json"])
        .stdin(Stdio::from(input))
        .stdout(Stdio::from(output.try_clone()?))
        .stderr(Stdio::null());
    let mut child = crate::platform::spawn_service_child(&mut command)?;
    ensure!(
        child.wait()?.success(),
        "Guarded send did not report success"
    );
    output.seek(SeekFrom::Start(0))?;
    let mut reply = Vec::new();
    output.take(8193).read_to_end(&mut reply)?;
    ensure!(
        reply.len() <= 8192,
        "Guarded send receipt exceeded the limit"
    );
    Ok(serde_json::from_slice(&reply)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (tempfile::TempDir, Connection, Value) {
        let directory = tempfile::tempdir().unwrap();
        let db_path = directory.path().join("waits.sqlite3");
        let mut db = open_at(&db_path, true).unwrap();
        let owner = json!({"name":"codex/example/waiter","run_id":"run",
            "endpoint":{"machine":"machine","conversation":"conversation"}});
        let declaration = json!({"request_id":uuid::Uuid::new_v4().to_string(),"label":"CI"});
        let wait = declare(&mut db, &declaration, &owner, true).unwrap();
        assert_eq!(wait["wait"]["state"], "awaiting_result");
        assert!(wait["wait"].get("external_request_id").is_none());
        let mut ticket = wait["reply_ticket"].clone();
        ticket["result"] = json!("run 42 passed");
        (directory, db, ticket)
    }

    #[test]
    fn completion_uses_one_send_and_checks_the_exact_receipt() {
        let (_directory, mut db, mut input) = fixture();
        let done = publish(&mut db, &input, "machine", |target, request| {
            assert_eq!(target, "codex/example/waiter");
            assert_eq!(request["expected_run_id"], "run");
            assert_eq!(
                request["text"],
                "[Zerus external result: CI]\nrun 42 passed"
            );
            Ok(
                json!({"status":"submitted","request_id":request["request_id"],
                "run_id":"run","conversation_id":"conversation","submitted_at":now()}),
            )
        })
        .unwrap();
        assert_eq!(done["state"], "completed");
        let again = publish(&mut db, &input, "machine", |_, _| panic!("must not resend")).unwrap();
        assert_eq!(done, again);
        input["result"] = json!("changed");
        assert!(publish(&mut db, &input, "machine", |_, _| panic!("must not resend")).is_err());
    }

    #[test]
    fn a_foreign_ticket_and_an_unconfirmed_delivery_never_resend() {
        let (_directory, mut db, mut input) = fixture();
        assert!(publish(&mut db, &input, "other", |_, _| panic!("wrong host")).is_err());
        let token = input["reply_token"].clone();
        input["reply_token"] = json!("wrong");
        assert!(publish(&mut db, &input, "machine", |_, _| panic!("wrong token")).is_err());
        input["reply_token"] = token;
        let result = publish(&mut db, &input, "machine", |_, request| {
            Ok(
                json!({"status":"submitted","request_id":request["request_id"],
                "run_id":"replacement","conversation_id":"conversation"}),
            )
        })
        .unwrap();
        assert_eq!(result["state"], "awaiting_result");
        assert_eq!(result["external_delivery"], "unconfirmed");
        let again = publish(&mut db, &input, "machine", |_, _| panic!("must not resend")).unwrap();
        assert_eq!(again, result);
    }
}
