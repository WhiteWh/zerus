use serde_json::{json, Value};
use zerus_relay::protocol;

const ID: &str = "77b61747-effa-4b24-a12b-f0bd2bf02eef";

fn request() -> Value {
    json!({"request_id":"00000000-0000-4000-8000-000000000001",
        "computer_id":"00000000-0000-4000-8000-000000000002",
        "operation":"session_favorite","session":"codex/example/session",
        "payload":{"run_id":"fixture-run","conversation_id":"fixture-conversation",
                   "session_id":ID,"favorite":false,"expected_revision":0}})
}

#[test]
fn exact_favorite_mutation_with_a_required_session_and_bounded_revision() {
    assert!(!protocol::READS.contains(&"session_favorite"));
    assert!(protocol::request(&request()).is_ok());
    let mut max = request();
    max["payload"]["expected_revision"] = json!(i64::MAX);
    assert!(protocol::request(&max).is_ok());
    for key in request()["payload"].as_object().unwrap().keys() {
        let mut missing = request();
        missing["payload"].as_object_mut().unwrap().remove(key);
        assert!(protocol::request(&missing).is_err(), "{key}");
    }
    for (key, value) in [
        ("run_id", json!("")),
        ("run_id", json!("é".repeat(65))),
        ("conversation_id", json!("other\nline")),
        ("conversation_id", json!("é".repeat(129))),
        ("session_id", json!(ID.to_uppercase())),
        ("session_id", json!(ID.replace('-', ""))),
        ("session_id", json!("00000000-0000-0000-0000-000000000000")),
        ("favorite", json!(1)),
        ("favorite", json!("false")),
        ("expected_revision", json!(true)),
        ("expected_revision", json!(-1)),
        ("expected_revision", json!(0.0)),
        ("expected_revision", json!(1u64 << 63)),
        ("extra", Value::Null),
    ] {
        let mut bad = request();
        bad["payload"][key] = value;
        assert!(protocol::request(&bad).is_err(), "{bad}");
    }
}
