#![cfg(unix)]
//! Exact favorite mutation and durable receipts, with no real native process.
mod common;
use common::{Scratch, EPOCH};
use serde_json::{json, Value};
use std::cell::RefCell;
use zerus_mobile_connector::{
    capabilities::Flags,
    execute::Outcome,
    journal::{is_mutation, Journal},
    native::{Call, Native, NativeResult, Output},
    runtime::{Connector, Settings},
    session_favorite::{self, HELP_MARKER},
};

const NAME: &str = "codex/example/favorite";
const ID: &str = "77b61747-effa-4b24-a12b-f0bd2bf02eef";
fn payload() -> Value {
    json!({"run_id":"fixture-run","conversation_id":"fixture-conversation","session_id":ID,"favorite":true,"expected_revision":0})
}
fn request(n: usize) -> Value {
    json!({"request_id":format!("00000000-0000-4000-8000-{n:012}"),"operation":"session_favorite","session":NAME,"payload":payload()})
}
fn receipt() -> Value {
    json!({"ok":true,"applied":true,"run_id":"fixture-run","conversation_id":"fixture-conversation","session_id":ID,"favorite":true,"revision":1})
}
struct Fake {
    calls: RefCell<Vec<Call>>,
    result: Value,
}
impl Native for Fake {
    async fn call(&self, call: Call) -> NativeResult {
        self.calls.borrow_mut().push(call);
        Ok(Output::Json(self.result.clone()))
    }
}
fn connector(scratch: &Scratch, result: Value) -> Connector<Fake> {
    let node = Connector::new(
        Fake {
            calls: RefCell::new(vec![]),
            result,
        },
        Journal::open(&scratch.path("state"), "fixture", EPOCH).unwrap(),
        Settings {
            interval: 5.0,
            binding: "fixture".into(),
            default_timeout: 45.0,
            clock_scale: 1.0,
        },
        Box::new(|| EPOCH),
    );
    node.flags.set(Flags::from_help(HELP_MARKER));
    node.state.borrow_mut().sessions.insert(NAME.into());
    node.state.borrow_mut().snapshot_seen_at = Some(node.clock());
    node
}

#[test]
fn exact_marker_and_mutation_class_preserve_read_contracts() {
    assert!(is_mutation("session_favorite"));
    for (help, expected) in [
        ("", false),
        ("favorite <session> --json", false),
        ("session-favorite-v10", false),
        ("session-favorite-v1 suffix", false),
        (HELP_MARKER, true),
    ] {
        let flags = Flags::from_help(help);
        assert_eq!(
            flags.python_operations(true).contains("session_favorite"),
            expected
        );
        assert!(!flags.read);
    }
}

#[test]
fn receipts_bind_identity_value_revision_and_exact_refusal() {
    let valid = |reply: &Value| session_favorite::result_valid(reply, &payload());
    assert!(valid(&receipt()));
    let mut noop = receipt();
    noop["applied"] = json!(false);
    noop["revision"] = json!(0);
    assert!(valid(&noop));
    let mut max = payload();
    max["expected_revision"] = json!(i64::MAX);
    noop["revision"] = json!(i64::MAX);
    assert!(session_favorite::result_valid(&noop, &max));
    assert!(!session_favorite::result_valid(&receipt(), &max));
    for (key, value) in [
        ("ok", json!(1)),
        ("applied", json!(1)),
        ("favorite", json!(false)),
        ("favorite", json!(1)),
        ("revision", json!(true)),
        ("revision", json!(2)),
        ("session_id", json!(ID.to_uppercase())),
        ("run_id", json!("other")),
        ("conversation_id", json!("other")),
        ("extra", Value::Null),
    ] {
        let mut bad = receipt();
        bad[key] = value;
        assert!(!valid(&bad), "{bad}");
    }
    for error in [
        "not_found",
        "stale_identity",
        "conflict",
        "capacity",
        "revision_exhausted",
    ] {
        assert!(valid(&json!({"ok":false,"error":error})));
        assert!(!valid(&json!({"ok":false,"error":error,"favorite":true})));
    }
    assert!(!valid(&json!({"ok":false,"error":"unknown"})));
}

#[tokio::test(flavor = "current_thread")]
async fn selector_and_stdin_bind_same_session_and_replay_survives_reopen() {
    let scratch = Scratch::new("favorite-selected");
    let node = connector(&scratch, receipt());
    node.flags.set(Flags::from_help(
        "session-favorite-v1\nsession-labels-v1\nsession-id-selector-v1",
    ));
    node.state
        .borrow_mut()
        .session_ids
        .insert("fixture-run".into(), ID.into());
    let Outcome::Finished(first) = node.execute(request(1)).await.unwrap() else {
        panic!()
    };
    assert_eq!(first["state"], "completed");
    assert_eq!(first["result"], receipt());
    assert_eq!(
        node.native.calls.borrow().as_slice(),
        &[Call::new(["favorite", NAME, "--session-id", ID, "--json"])
            .payload(payload())
            .failure_json()
            .selecting(zerus_mobile_connector::session_selector::Selection {
                name: NAME.into(),
                id: ID.into()
            })]
    );
    let mut stale = request(2);
    stale["payload"]["session_id"] = json!("00000000-0000-4000-8000-000000000002");
    let Outcome::Finished(second) = node.execute(stale).await.unwrap() else {
        panic!()
    };
    assert_eq!(second["state"], "failed");
    assert_eq!(node.native.calls.borrow().len(), 1);
    drop(node);
    let reopened = connector(&scratch, Value::Null);
    assert_eq!(
        reopened.execute(request(1)).await.unwrap(),
        Outcome::Replayed
    );
    assert!(reopened.native.calls.borrow().is_empty());
}

#[tokio::test(flavor = "current_thread")]
async fn refusal_and_unknown_receipt_are_retained_without_retry() {
    for (reply, state) in [
        (json!({"ok":false,"error":"conflict"}), "completed"),
        (json!({"ok":true}), "uncertain"),
    ] {
        let scratch = Scratch::new("favorite-native");
        let node = connector(&scratch, reply.clone());
        let Outcome::Finished(first) = node.execute(request(1)).await.unwrap() else {
            panic!()
        };
        assert_eq!(first["state"], state);
        if state == "completed" {
            assert_eq!(first["result"], reply);
        }
        assert_eq!(node.execute(request(1)).await.unwrap(), Outcome::Replayed);
        assert_eq!(
            node.native.calls.borrow().as_slice(),
            &[Call::new(["favorite", NAME, "--json"])
                .payload(payload())
                .failure_json()]
        );
    }
}

#[tokio::test(flavor = "current_thread")]
async fn unsupported_unlisted_or_malformed_never_reach_native() {
    let scratch = Scratch::new("favorite-unsupported");
    let node = connector(&scratch, receipt());
    let mut unknown = request(1);
    unknown["session"] = json!("codex/unknown");
    let mut malformed = request(2);
    malformed["payload"]["session_id"] = Value::Null;
    for value in [unknown, malformed, request(3)] {
        if value == request(3) {
            node.flags.set(Flags::default());
        }
        let Outcome::Finished(result) = node.execute(value).await.unwrap() else {
            panic!()
        };
        assert_eq!(result["state"], "failed");
    }
    assert!(node.native.calls.borrow().is_empty());
}

#[test]
fn peer_requires_the_gateway_marker_as_well() {
    let scratch = Scratch::new("favorite-peer");
    let gateway = connector(&scratch, receipt());
    let fleet = gateway.fleet.as_ref().unwrap();
    let peer = gateway.peer_context(
        "peer",
        zerus_mobile_connector::fleet::PeerNative {
            gateway: fleet.gateway.clone(),
            routes: fleet.routes.clone(),
            slots: fleet.slots.clone(),
            identity: "peer".into(),
            machine: "peer".into(),
            default_timeout: 1.0,
        },
    );
    assert!(!peer.session_favorite_supported());
    peer.flags.set(Flags::from_help(HELP_MARKER));
    assert!(peer.session_favorite_supported());
    gateway.flags.set(Flags::default());
    assert!(!peer.session_favorite_supported());
}
