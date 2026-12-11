//! Bounded, body-free context and per-trigger diagnostics.
use super::*;

const RESPONSE_LIMIT: usize = 512;

fn native_trigger(trigger: &str) -> &'static str {
    match trigger {
        "user" => "user_input",
        "queue" => "queued_input",
        "scheduled" | "schedule" | "cron" | "cron_job" => "timer",
        "task" | "background" => "background",
        _ => "unknown",
    }
}

/// A transport label is declared data, not evidence of person authority.
pub(in crate::state) fn declared_trigger(prompt: &str) -> Option<&'static str> {
    let prompt = journal::pasted_text(prompt);
    let prompt = prompt.trim_start();
    if prompt.starts_with("[Zerus external result: ") {
        Some("external_job")
    } else if prompt.starts_with("[Lead tick ") || prompt.starts_with("[Zerus scheduled ") {
        Some("timer")
    } else if prompt == keep_warm::TEXT {
        Some("keep_warm")
    } else if prompt.starts_with("[HGS automatic recovery]") {
        Some("recovery")
    } else if let Some(notice) =
        journal::system_prompt(prompt).filter(|notice| notice["kind"] == "peer_message")
    {
        let body = string(&notice, "report");
        Some(
            if body.trim_start().starts_with("[Zerus external result: ") {
                "external_job"
            } else {
                "agent_message"
            },
        )
    } else if prompt.starts_with("<task-notification>") || prompt.starts_with("<agent-message ") {
        Some("background")
    } else {
        None
    }
}

fn message_text(content: &Value) -> Option<&str> {
    content.as_str().or_else(|| {
        content
            .as_array()?
            .iter()
            .filter(|item| matches!(item["type"].as_str(), Some("text" | "input_text")))
            .find_map(|item| item["text"].as_str())
    })
}

fn account(traffic: &mut Value, origin: &str, sample: Value, id: Option<&str>) {
    if sample.as_object().is_none_or(|fields| fields.is_empty()) {
        return;
    }
    let old = id
        .map(|id| traffic["responses"][id].clone())
        .unwrap_or_default();
    let origin = old["origin"].as_str().unwrap_or(origin);
    let row = &mut traffic["by_trigger"][origin];
    if old.is_null() {
        row["requests"] = json!(number(&row["requests"]).unwrap_or(0).saturating_add(1));
    }
    for (field, current) in sample.as_object().unwrap() {
        let before = number(&old["tokens"][field]).unwrap_or(0);
        let total = number(&row[field]).unwrap_or(0);
        row[field] = json!(total
            .saturating_sub(before)
            .saturating_add(number(current).unwrap_or(0)));
    }
    if let Some(id) = id {
        if old.is_null() {
            if !traffic["order"].is_array() {
                traffic["order"] = json!([]);
            }
            let order = traffic["order"].as_array_mut().unwrap();
            let discard = (order.len() == RESPONSE_LIMIT).then(|| order.remove(0));
            order.push(json!(id));
            if let Some(discard) = discard {
                traffic["responses"]
                    .as_object_mut()
                    .unwrap()
                    .remove(discard.as_str().unwrap());
            }
        }
        let mut counters = old["tokens"].as_object().cloned().unwrap_or_default();
        counters.extend(sample.as_object().unwrap().clone());
        traffic["responses"][id] = json!({"origin":origin,"tokens":counters});
    }
}

fn context_sample(state: &mut Value, source: &str, text: &str) {
    let count = &mut state["context_inputs"][source];
    count["observations"] = json!(number(&count["observations"])
        .unwrap_or(0)
        .saturating_add(1));
    count["last_bytes"] = json!(text.len());
    count["largest_bytes"] = json!(text
        .len()
        .max(number(&count["largest_bytes"]).unwrap_or(0) as usize));
    if text.contains("Warning: truncated output") || text.contains("hook output was truncated") {
        count["truncation_observed"] = json!(true);
    }
}

pub(super) fn observe(state: &mut Value, event: &Value, provider: &str, conversation: &str) {
    match (provider, event["type"].as_str().unwrap_or_default()) {
        ("codex", "event_msg") => {
            let item = &event["payload"];
            match item["type"].as_str() {
                Some("task_started" | "turn_started") => {
                    let trigger = native_trigger(string(&item["turn_attribution"], "turn_trigger"));
                    state["traffic"]["active"] =
                        json!({"turn_id":item["turn_id"],"origin":trigger});
                }
                Some("user_message") => {
                    if let Some(origin) = declared_trigger(string(item, "message")) {
                        state["traffic"]["active"]["origin"] = json!(origin);
                    }
                }
                _ => {}
            }
        }
        ("codex", "response_item") => {
            let item = &event["payload"];
            if let Some(text) = message_text(&item["content"]) {
                if item["role"] == "developer"
                    && (text.contains("[bd prime]")
                        || text.contains("Shared memory project wing:")
                        || text.starts_with("This agent runs in a Zerus session:")
                        || text.starts_with("Zerus tasks are this project"))
                {
                    let source = if text.contains("[bd prime]") {
                        "beads"
                    } else if text.contains("Shared memory project wing:") {
                        "memory"
                    } else {
                        "zerus"
                    };
                    context_sample(state, source, text);
                } else if item["role"] == "user" {
                    if let Some(origin) = declared_trigger(text) {
                        state["traffic"]["active"]["origin"] = json!(origin);
                    }
                }
            }
        }
        ("codex", "token_usage_record") => {
            let item = &event["payload"];
            let id = string(item, "response_id");
            if item["thread_id"] != conversation || id.is_empty() || id.len() > 256 {
                return;
            }
            let active = &state["traffic"]["active"];
            let origin = if active["turn_id"].is_string()
                && (item["turn_id"] == active["turn_id"]
                    || item["root_turn_id"] == active["turn_id"])
            {
                string(active, "origin")
            } else {
                "unknown"
            }
            .to_owned();
            let mut sample = buckets(&item["usage"], provider);
            if let (Some(input), Some(cached)) =
                (number(&sample["input"]), number(&sample["cache_read"]))
            {
                if let Some(uncached) = input.checked_sub(cached) {
                    sample["uncached_input"] = json!(uncached);
                }
            }
            account(&mut state["traffic"], &origin, sample, Some(id));
        }
        ("claude", "user") if event["sessionId"] == conversation && event["isMeta"] != true => {
            let message = &event["message"]["content"];
            if let Some(text) = message_text(message) {
                state["traffic"]["active"]["origin"] =
                    json!(declared_trigger(text).unwrap_or("user_input"));
            }
        }
        ("claude", "assistant") if event["sessionId"] == conversation => {
            let message = &event["message"];
            let id = string(message, "id");
            if !id.is_empty() && id.len() <= 256 {
                let origin = string(&state["traffic"]["active"], "origin").to_owned();
                account(
                    &mut state["traffic"],
                    if origin.is_empty() {
                        "unknown"
                    } else {
                        &origin
                    },
                    buckets(&message["usage"], provider),
                    Some(id),
                );
            }
        }
        ("claude", "attachment") if event["sessionId"] == conversation => {
            let attachment = &event["attachment"];
            if attachment["type"] == "hook_additional_context" {
                for part in attachment["content"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .take(32)
                {
                    if let Some(text) = part.as_str() {
                        context_sample(state, "hook", text);
                    }
                }
            }
        }
        ("kimi", "turn.prompt") if event["agentId"] == "main" => {
            let origin = native_trigger(string(&event["origin"], "kind"));
            state["traffic"]["active"] = json!({"turn_id":event["turnId"],"origin":origin});
        }
        ("kimi", "usage.record") if event["agentId"] == "main" || event["agentId"].is_null() => {
            let active = &state["traffic"]["active"];
            let origin = if active["turn_id"].is_number() && event["turnId"] == active["turn_id"] {
                string(active, "origin")
            } else {
                "unknown"
            }
            .to_owned();
            account(
                &mut state["traffic"],
                &origin,
                buckets(&event["usage"], provider),
                None,
            );
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_codex_turn_and_response_are_accounted_once() {
        let mut state = json!({});
        let events = [
            json!({"type":"event_msg","payload":{"type":"task_started","turn_id":"t","turn_attribution":{"turn_trigger":"user"}}}),
            json!({"type":"event_msg","payload":{"type":"user_message","message":"[Zerus external result: CI]\nexample"}}),
        ];
        for event in events {
            observe(&mut state, &event, "codex", "cid");
        }
        let response = json!({"type":"token_usage_record","payload":{"response_id":"r","turn_id":"t","thread_id":"cid",
            "usage":{"input_tokens":10,"cached_input_tokens":7,"output_tokens":2}}});
        observe(&mut state, &response, "codex", "cid");
        observe(&mut state, &response, "codex", "cid");
        let row = &state["traffic"]["by_trigger"]["external_job"];
        assert_eq!(row["requests"], 1);
        assert_eq!(row["cache_read"], 7);
        assert_eq!(row["uncached_input"], 3);
    }

    #[test]
    fn observed_context_records_size_and_truncation_without_content() {
        let mut state = json!({});
        let event = json!({"type":"response_item","payload":{"type":"message","role":"developer",
            "content":[{"type":"input_text","text":"Warning: truncated output\n[bd prime] private"}]}});
        observe(&mut state, &event, "codex", "cid");
        assert_eq!(
            state["context_inputs"]["beads"]["truncation_observed"],
            true
        );
        assert!(!state.to_string().contains("private"));
    }
}
