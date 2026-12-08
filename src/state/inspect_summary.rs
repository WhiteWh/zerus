//! Compact, content-free projection for ordinary inspection.
use serde_json::{json, Value};

pub(crate) fn project(inspection: &Value) -> Value {
    let mut summary = json!({"schema": 1});
    for key in [
        "name",
        "machine",
        "host",
        "tracked",
        "state",
        "activity",
        "phase",
        "process_state",
        "runtime_state",
        "conversation_state",
        "session_id",
        "run_id",
        "conversation_id",
        "agent",
        "model",
        "effort",
        "account_id",
        "last_event_at",
        "reply_at",
        "previous_message_pending",
    ] {
        if let Some(value) = inspection
            .get(key)
            .filter(|v| v.is_boolean() || v.is_number() || v.is_string())
        {
            summary[key] = value.clone();
        }
    }
    for (field, keys) in [
        ("coordination_wait", &["count", "status"][..]),
        ("schedules", &["count", "next_at"][..]),
        (
            "session_usage",
            &[
                "status",
                "requests",
                "partial",
                "scope",
                "last_trigger",
                "trigger_usage_partial",
            ][..],
        ),
    ] {
        for key in keys {
            if let Some(value) = inspection[field]
                .get(key)
                .filter(|v| v.is_boolean() || v.is_number() || v.is_string())
            {
                summary[field][*key] = value.clone();
            }
        }
    }
    if let Some(usage) = inspection["session_usage"]["totals"].as_object() {
        let totals: serde_json::Map<String, Value> = usage
            .iter()
            .filter(|(key, value)| {
                value.is_number()
                    && [
                        "input",
                        "uncached_input",
                        "cache_read",
                        "cache_write",
                        "output",
                        "reasoning",
                        "total",
                    ]
                    .contains(&key.as_str())
            })
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        summary["session_usage"]["totals"] = Value::Object(totals);
    }
    summary
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_keeps_identity_and_counts_without_bodies() {
        let summary = project(
            &json!({"name":"codex/p/a","run_id":"run","conversation_id":"cid",
            "events":[{"text":"private"}],"last_message":{"text":"private"}, "account_home":"private",
            "coordination_wait":{"count":2,"items":[{"label":"private"}]},
            "session_usage":{"status":"ok","totals":{"input":10,"cache_read":7,"payload":"private"}}}),
        );
        assert_eq!(summary["conversation_id"], "cid");
        assert_eq!(summary["coordination_wait"]["count"], 2);
        assert_eq!(summary["session_usage"]["totals"]["cache_read"], 7);
        assert!(!summary.to_string().contains("private"));
    }
}
