//! A Codex clear can be visible in Terminal before the new conversation has
//! an identity. Keep input fenced independently of the display boundary.
use super::*;

pub(in crate::state) const WAIT: &str =
    "Codex is changing context. Open Terminal to check the reset before sending.";
// Deploy the fence with the closed native helper that can start the reset.
pub(in crate::state) const ENABLED: bool = cfg!(any(target_os = "linux", target_os = "macos"));
const FIELD: &str = "codex_clear_send";

fn tracked(record: &Value) -> bool {
    ENABLED
        && record["agent"] == "codex"
        && !string(record, "run_id").is_empty()
        && !string(record, "conversation_id").is_empty()
}

fn current(record: &Value) -> Option<&Value> {
    let fence = &record[FIELD];
    (tracked(record)
        && fence.is_object()
        && fence["run_id"] == record["run_id"]
        && fence["session_id"] == record["session_id"])
        .then_some(fence)
}

pub(in crate::state) fn pending(record: &Value) -> bool {
    tracked(record)
        && (current(record).is_some_and(|f| f["successor"].is_null())
            || awaiting_start(record)
            || (record["clear_context_request"]["run_id"] == record["run_id"]
                && record["clear_context_request"]["conversation_id"] == record["conversation_id"]
                && record["clear_context_request"].is_object()))
}

pub(super) fn remember(record: &mut Value, reset: bool) {
    if !tracked(record) {
        return;
    }
    if reset
        && current(record).is_some_and(|f| {
            f["successor"].is_null() && f["predecessor"] == record["conversation_id"]
        })
    {
        record[FIELD]["reset"] = json!(true);
    } else {
        record[FIELD] = json!({
            "id": uuid::Uuid::new_v4().to_string(), "name": record["name"],
            "session_id": record["session_id"], "run_id": record["run_id"],
            "predecessor": record["conversation_id"], "reset": reset,
        });
    }
}

pub(super) fn retain_observed_reset(record: &mut Value) -> Result<()> {
    if tracked(record)
        && current(record).is_none()
        && awaiting_start(record)
        && record["session_clear"]["source"] == "native_terminal"
        && record["session_clear"]["at"]
            .as_f64()
            .is_some_and(|at| at > 0.0)
    {
        remember(record, true);
        write(record)?;
    }
    Ok(())
}

pub(in crate::state) fn accept_start(record: &mut Value, event: &Value) {
    if !tracked(record) {
        return;
    }
    let next = string(event, "session_id");
    let clear_start = event["hook_event_name"] == "SessionStart"
        && event["source"] == "clear"
        && string(event, "agent_id").is_empty()
        && uuid::Uuid::parse_str(next).is_ok();
    if current(record).is_none() && pending(record) {
        // A pre-upgrade requested or observed reset is already fenced.
        remember(record, awaiting_start(record));
    }
    if !clear_start {
        return;
    }
    if current(record).is_none_or(|f| !f["successor"].is_null()) {
        if next == string(record, "conversation_id") {
            return;
        }
        remember(record, false);
    }
    if current(record).is_some_and(|f| {
        next != string(f, "predecessor")
            && (f["predecessor"] == record["conversation_id"]
                || (next == string(record, "conversation_id")
                    && record["session_clear"]["previous_conversation_id"] == f["predecessor"]
                    && record["session_clear"]["run_id"] == f["run_id"]))
    }) {
        record[FIELD]["successor"] = json!(next);
    }
}

pub(in crate::state) fn proof(record: &Value) -> Option<&Value> {
    let fence = current(record)?;
    (fence["name"] == record["name"]
        && uuid::Uuid::parse_str(string(fence, "session_id")).is_ok()
        && (fence["successor"] == record["conversation_id"]
            || (fence["successor"].is_null()
                && fence["reset"] == true
                && fence["predecessor"] == record["conversation_id"])))
        .then_some(fence)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(in crate::state) fn fresh_matches(
    record: &Value,
    clear: &zerus_client_core::desktop::verified_send::Clear,
) -> bool {
    proof(record)
        .and_then(|fence| serde_json::from_value(fence.clone()).ok())
        .as_ref()
        == Some(clear)
        && clear.awaiting_start()
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(in crate::state) fn reserve(record: &mut Value, request_id: &str) {
    record["codex_clear_fresh_request"] =
        json!({"clear_id": record[FIELD]["id"], "id": request_id});
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(in crate::state) fn reserved<'a>(record: &'a Value, clear_id: &str) -> Option<&'a str> {
    let request = &record["codex_clear_fresh_request"];
    (request["clear_id"] == clear_id)
        .then(|| string(request, "id"))
        .filter(|id| !id.is_empty())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn entered_receipt(root: &Path, record: &Value, clear: &Value) -> Result<Option<(PathBuf, Value)>> {
    let clear_id = string(clear, "id");
    let Some(request) = reserved(record, clear_id)
        .filter(|id| uuid::Uuid::parse_str(id).is_ok_and(|uuid| uuid.to_string() == *id))
    else {
        return Ok(None);
    };
    let path = root.join("input_receipts").join(format!("{request}.json"));
    let Some(bytes) = labels::read_file(&path, 4 << 20).map_err(|error| error.to_string())? else {
        return Ok(None);
    };
    let receipt: Value = serde_json::from_slice(&bytes).map_err(|error| error.to_string())?;
    if receipt["request_id"] != request
        || receipt["fresh_clear_id"] != clear_id
        || receipt["name"] != record["name"]
        || receipt["run_id"] != record["run_id"]
        || receipt["transport"] != "terminal"
        || receipt["fresh_clear_entered"] != true
    {
        return Ok(None);
    }
    Ok(Some((path, receipt)))
}

/// A point read of this reset's original receipt. This lets the desktop
/// settle a held draft even when the Send helper returned before SessionStart.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(in crate::state) fn submitted_request(record: &Value, clear: &Value) -> Option<Value> {
    if clear["successor"] != record["conversation_id"] {
        return None;
    }
    let (_, receipt) = entered_receipt(&absolute_root().ok()?, record, clear).ok()??;
    (receipt["status"] == "submitted" && receipt["conversation_id"] == clear["successor"])
        .then(|| receipt["request_id"].clone())
}

/// Root is held and the accepted SessionStart is durable. An entered receipt
/// can bind to that successor here or in its still-running original helper.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(in crate::state) fn settle_fresh_receipt(record: &Value) -> Result<bool> {
    let Some(clear) = proof(record).filter(|clear| clear["successor"] == record["conversation_id"])
    else {
        return Ok(false);
    };
    let root = absolute_root()?;
    let Some((path, mut receipt)) = entered_receipt(&root, record, clear)? else {
        return Ok(false);
    };
    if receipt["status"] == "submitted" {
        return Ok(receipt["conversation_id"] == record["conversation_id"]);
    }
    if receipt["status"] != "in_progress" || receipt["conversation_id"] != "" {
        return Ok(false);
    }
    receipt["conversation_id"] = record["conversation_id"].clone();
    receipt["status"] = json!("submitted");
    if let Some(target) = session_graph::target_receipt(record) {
        delivery::bind(&mut receipt, record, &target);
        receipt["graph_target"] = target;
    }
    receipt_index::persist(&path, &receipt)?;
    crate::analytics::adapters::delivery(
        &root,
        record,
        &receipt,
        crate::analytics::adapters::Delivery::Submitted,
    );
    Ok(true)
}

pub(in crate::state) fn reset_frame(record: &Value) -> Result<bool> {
    let terminal = backend::current();
    let pane = string(record, "pane");
    let bounded = || {
        terminal.capture_until(
            pane,
            backend::Capture::Plain,
            Instant::now() + Duration::from_millis(600),
            512 * 1024,
        )
    };
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let screen = if effort::picker_entered() {
        terminal.capture(pane, backend::Capture::Plain)?
    } else {
        bounded()?
    };
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let screen = bounded()?;
    if screen.len() > 512 * 1024 {
        return Err("Terminal snapshot is too large".into());
    }
    let screen = String::from_utf8(screen).map_err(|_| "Invalid terminal text")?;
    Ok(codex_reset_panel(&screen, string(record, "cwd")))
}

pub(in crate::state) fn fenced(record: &Value) -> Result<bool> {
    Ok(pending(record)
        || (tracked(record)
            && (!string(record, "prompt").is_empty()
                || !string(record, "last_message").is_empty())
            && reset_frame(record)?))
}

pub(in crate::state) fn check(record: &Value) -> Result<()> {
    if fenced(record)? {
        return Err(WAIT.into());
    }
    Ok(())
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests {
    use super::*;

    #[test]
    fn only_a_matching_main_clear_start_releases_the_original_fence() {
        let next = "22222222-2222-4222-8222-222222222222";
        let wrong = "33333333-3333-4333-8333-333333333333";
        let mut record = json!({
            "agent":"codex","run_id":"run","conversation_id":"old",
            "session_id":"11111111-1111-4111-8111-111111111111","name":"codex/fixture",
        });
        remember(&mut record, false);
        assert!(pending(&record));
        assert!(proof(&record).is_none());
        remember(&mut record, true);
        let clear_id = proof(&record).unwrap()["id"].clone();
        accept_start(
            &mut record,
            &json!({
                "hook_event_name":"UserPromptSubmit","source":"clear","session_id":next,
            }),
        );
        // A recovery hook may already have bound a new conversation.
        record["session_clear"] = json!({"run_id":"run","previous_conversation_id":"old"});
        record["conversation_id"] = json!(next);
        assert!(pending(&record));
        accept_start(
            &mut record,
            &json!({
                "hook_event_name":"SessionStart","source":"clear","session_id":wrong,
            }),
        );
        assert!(pending(&record));
        accept_start(
            &mut record,
            &json!({
                "hook_event_name":"SessionStart","source":"clear","session_id":next,
            }),
        );
        assert!(!pending(&record));
        let clear = proof(&record).unwrap();
        assert_eq!(clear["id"], clear_id);
        assert_eq!(clear["successor"], next);
    }
}
