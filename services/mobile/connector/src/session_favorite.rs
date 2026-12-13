//! A favorite belongs to the durable session, independently of its current label.
use serde_json::Value;
use zerus_relay::protocol::fields;

pub const OPERATION: &str = "session_favorite";
pub const HELP_MARKER: &str = "session-favorite-v1";

pub fn result_valid(result: &Value, payload: &Value) -> bool {
    if result["ok"] == false {
        return fields(result, &["ok", "error"], &[]).is_ok()
            && matches!(
                result["error"].as_str(),
                Some(
                    "not_found" | "stale_identity" | "conflict" | "capacity" | "revision_exhausted"
                )
            );
    }
    let (Some(applied), Some(expected), Some(revision)) = (
        result["applied"].as_bool(),
        payload["expected_revision"].as_i64(),
        result["revision"].as_i64(),
    ) else {
        return false;
    };
    fields(
        result,
        &[
            "ok",
            "applied",
            "run_id",
            "conversation_id",
            "session_id",
            "favorite",
            "revision",
        ],
        &[],
    )
    .is_ok()
        && result["ok"] == true
        && ["run_id", "conversation_id", "session_id", "favorite"]
            .iter()
            .all(|key| result[*key] == payload[*key])
        && expected.checked_add(i64::from(applied)) == Some(revision)
}
