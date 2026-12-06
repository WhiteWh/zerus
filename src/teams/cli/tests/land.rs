//! Command admission remains separate from member-supplied qualification.
use super::harness::*;
use crate::teams::cli::{actor::Caller, commands};
use crate::teams::ops::Operation;
use serde_json::{json, Value};

fn record(h: &Harness) -> Value {
    json!({"request_id":uid(0xc001),"team":TEAM,"expected_revision":h.revision(),
    "qualification":{
        "stage":{"node":2,"generation":1,"task":{"project":"example-project","uuid":uid(2)},"attempt_id":uid(22)},
        "target":{"node":1,"generation":1,"task":{"project":"example-project","uuid":uid(1)},"attempt_id":uid(21)},
        "source":{"reported_commit":"ab".repeat(20),"qualified_commit":"cd".repeat(20),"main_ref":"refs/heads/main","main_base":"ef".repeat(20)},
        "gates":[{"name":"member's private gate","pass":true,"evidence_sha256":"12".repeat(32)}]
    }})
}

#[test]
fn land_commands_refuse_nonmembers_before_reading_input_and_never_grant_lead_authority() {
    let h = Harness::new();
    h.create();
    h.bind("lead", LEAD_SESSION);
    for command in ["record-land", "land-verdict"] {
        for caller in [Caller::Person, Caller::Session(key(OTHER_SESSION))] {
            let (reply, exit) = h.cli(&caller, command, "not JSON");
            assert_eq!(
                (code(&reply), exit),
                ("not_allowed", 1),
                "{command}: {reply}"
            );
        }
        let value = if command == "record-land" {
            record(&h)
        } else {
            json!({"request_id":uid(0xc002),"team":TEAM,"expected_revision":h.revision(),"node":2,"generation":1,"receipt_id":uid(0xc001),"text":"No coordinator Git authority"})
        };
        let before = h.revision();
        let (reply, exit) = h.cli(
            &Caller::Session(key(LEAD_SESSION)),
            command,
            &value.to_string(),
        );
        assert_eq!(
            (code(&reply), exit),
            ("not_allowed", 1),
            "{command}: {reply}"
        );
        assert_eq!(h.revision(), before);
    }
}

#[test]
fn land_command_mapping_and_json_never_accept_actor_paths_or_engine_attestation() {
    let h = Harness::new();
    h.create();
    let value = record(&h);
    let request = commands::build(
        commands::variant("record-land").unwrap(),
        &value.to_string(),
    )
    .unwrap();
    assert!(matches!(request.operation, Operation::RecordLand { .. }));
    for (pointer, value) in [
        (
            "/qualification/source/repository",
            json!("/candidate/chosen"),
        ),
        ("/qualification/main_observed_at_ms", json!(1)),
        ("/qualification/reported_by", json!("engine verified")),
    ] {
        let mut bad = record(&h);
        let (parent, field) = pointer.rsplit_once('/').unwrap();
        bad.pointer_mut(parent)
            .unwrap()
            .as_object_mut()
            .unwrap()
            .insert(field.into(), value);
        assert!(
            commands::build("record_land", &bad.to_string()).is_err(),
            "{pointer}"
        );
    }
    for field in ["actor", "op"] {
        let mut bad = record(&h);
        bad[field] = json!("service");
        assert!(
            commands::build("record_land", &bad.to_string()).is_err(),
            "{field}"
        );
    }
}

#[test]
fn land_ready_is_an_explicit_bounded_lookup_that_records_nothing() {
    let h = Harness::new();
    h.create();
    let before = h.revision();
    let (reply, exit) = h.cli(
        &Caller::Person,
        &format!("land-ready --team {TEAM} --receipt {}", uid(0xc001)),
        "",
    );
    assert_eq!((code(&reply), exit), ("not_found", 1), "{reply}");
    assert_eq!(h.revision(), before);
    assert!(super::super::USAGE.contains("record-land"));
    assert!(super::super::USAGE.contains("land-ready"));
    assert!(super::super::USAGE.contains("land-verdict"));
}
