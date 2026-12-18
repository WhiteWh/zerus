//! Stateless, phone-opted-in projection of an already authorized V2 live read.
//! The five message sources change independently. Everything else (including
//! questions, read evidence and action eligibility) comes from THIS inspection.
use super::{crypto, OperationClass};
use serde_json::{json, Map, Value};

const SYNC: &str = "inspect_sync_v1";
const STREAMS: [&str; 5] = [
    "events",
    "message_events",
    "provider_messages",
    "attachment_messages",
    "user_message_bodies",
];

pub(super) struct Preference {
    known: Map<String, Value>,
    processes: bool,
}

impl Preference {
    pub(super) fn parse(body: &Value, class: OperationClass) -> Option<Self> {
        if class != OperationClass::Read
            || body["operation"] != "inspect"
            || !body["payload"].as_object()?.is_empty()
        {
            return None;
        }
        let hint = body["encrypted_transport"].get(SYNC)?.as_object()?;
        let known = hint.get("known")?.as_object()?;
        if hint.len() != 2
            || known.len() > STREAMS.len()
            || known.iter().any(|(key, value)| {
                !STREAMS.contains(&key.as_str())
                    || !value
                        .as_str()
                        .is_some_and(|s| s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit()))
            })
        {
            return None;
        }
        Some(Self {
            known: known.clone(),
            processes: hint.get("processes")?.as_bool()?,
        })
    }

    pub(super) fn project(self, mut receipt: Value) -> Value {
        if receipt["state"] != "completed" {
            return receipt;
        }
        let Some(row) = receipt["result"].as_object_mut() else {
            return receipt;
        };
        // Require an exact live identity to issue a reusable token. Include
        // it in each digest so identical bytes on another run never alias.
        let (Some(name), Some(run), Some(conversation)) = (
            row.get("name").and_then(Value::as_str),
            row.get("run_id").and_then(Value::as_str),
            row.get("conversation_id").and_then(Value::as_str),
        ) else {
            return receipt;
        };
        if name.is_empty() || run.is_empty() || conversation.is_empty() {
            return receipt;
        }
        let mut revisions = Map::new();
        for field in STREAMS {
            if let Some(value) = row.get(field) {
                let key = (name, row.get("session_id"), run, conversation, field, value);
                let Ok(bytes) = serde_json::to_vec(&key) else {
                    return receipt;
                };
                revisions.insert(
                    field.to_owned(),
                    Value::String(zerus_relay::json::digest(bytes)),
                );
            }
        }
        for (field, known) in self.known {
            if revisions.get(&field) == Some(&known) {
                row.remove(&field);
            }
        }
        if !self.processes {
            if let Some(processes) = row.get_mut("processes").and_then(Value::as_object_mut) {
                if processes.remove("items").is_some() {
                    processes.insert("complete".to_owned(), json!(false));
                    processes.insert("mobile_deferred".to_owned(), json!(true));
                }
            }
        }
        let mut sync = json!({"revisions":revisions});
        if let Some(bytes) = serde_json::to_vec(row)
            .ok()
            .filter(|bytes| bytes.len() >= 4096)
        {
            let compressed = miniz_oxide::deflate::compress_to_vec_zlib(&bytes, 1);
            // Include the base64url expansion in the decision.
            if compressed.len() * 4 / 3 + 64 < bytes.len() {
                sync["zlib"] = Value::String(crypto::encode(&compressed));
                receipt["result"] = json!({});
            }
        }
        receipt[SYNC] = sync;
        receipt
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(known: Value, processes: bool) -> Value {
        json!({"operation":"inspect","payload":{},"encrypted_transport":{
            "inspect_sync_v1":{"known":known,"processes":processes}
        }})
    }

    fn project(known: Value, row: Value, processes: bool) -> Value {
        Preference::parse(&request(known, processes), OperationClass::Read)
            .unwrap()
            .project(json!({"state":"completed","result":row}))
    }

    fn fixture() -> Value {
        json!({"name":"chat","session_id":"id","run_id":"run","conversation_id":"conversation",
            "cursor":17,"events":[{"seq":17}],"message_events":[],"provider_messages":[{"detail":"old"}],
            "user_message_bodies":["hello"],"attachment_messages":[],
            "current_read":{"reply_id":"old"},"process_work":"active",
            "processes":{"active_count":1,"complete":true,"items":[{"id":"job"}]}})
    }

    #[test]
    fn only_a_live_parent_read_can_opt_in() {
        let mut req = request(json!({}), false);
        assert!(Preference::parse(&req, OperationClass::Mutation).is_none());
        for payload in [
            json!({"archive_id":"archive"}),
            json!({"agent_id":"child"}),
            json!({"after":2}),
        ] {
            req["payload"] = payload;
            assert!(Preference::parse(&req, OperationClass::Read).is_none());
        }
        for known in [
            json!({"events":"short"}),
            json!({"current_read":"a".repeat(64)}),
            json!([]),
        ] {
            assert!(Preference::parse(&request(known, false), OperationClass::Read).is_none());
        }
        req = request(json!({}), false);
        req["operation"] = json!("send");
        assert!(Preference::parse(&req, OperationClass::Read).is_none());
        assert!(Preference::parse(
            &json!({"operation":"inspect","payload":{}}),
            OperationClass::Read
        )
        .is_none());
    }

    #[test]
    fn fixed_cursor_can_carry_a_changed_provider_reply_and_fresh_authority() {
        let first = project(json!({}), fixture(), false);
        let tokens = &first[SYNC]["revisions"];
        assert_eq!(tokens.as_object().unwrap().len(), 5);
        assert_eq!(
            first["result"]["processes"],
            json!({"active_count":1,"complete":false,"mobile_deferred":true})
        );
        assert_eq!(first["result"]["process_work"], "active");
        let mut changed = fixture();
        changed["provider_messages"][0]["detail"] = json!("new");
        changed["current_read"]["reply_id"] = json!("new");
        changed["pending_questions"] = json!([{"id":"prompt"}]);
        changed
            .as_object_mut()
            .unwrap()
            .remove("attachment_messages");
        let next = project(tokens.clone(), changed.clone(), true);
        assert!(next["result"].get("events").is_none());
        assert_eq!(next[SYNC]["revisions"]["events"], tokens["events"]);
        assert!(next[SYNC]["revisions"].get("attachment_messages").is_none());
        assert_ne!(
            next[SYNC]["revisions"]["provider_messages"],
            tokens["provider_messages"]
        );
        for k in [
            "provider_messages",
            "current_read",
            "pending_questions",
            "processes",
        ] {
            assert_eq!(next["result"][k], changed[k]);
        }
        for key in ["name", "run_id", "conversation_id", "session_id"] {
            let mut other = fixture();
            other[key] = json!("changed");
            assert!(project(tokens.clone(), other, false)["result"]
                .get("events")
                .is_some());
        }
    }

    #[test]
    fn compressed_result_is_bounded_and_lossless() {
        let mut row = fixture();
        row["events"] = json!([{"detail":"тест".repeat(4000)}]);
        let wire = project(json!({}), row.clone(), true);
        let bytes = crypto::decode(wire[SYNC]["zlib"].as_str().unwrap(), 1024 * 1024).unwrap();
        let plain =
            miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(&bytes, 1024 * 1024).unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&plain).unwrap(), row);
        assert_eq!(wire["result"], json!({}));
        assert!(bytes.len() < plain.len() / 10);
    }
}
