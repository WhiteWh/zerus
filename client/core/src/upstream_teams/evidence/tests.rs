//! Valid replies are the CLI fixture the root product-writer test pins
//! (`crates/team-plan/fixtures/cli-evidence.json`: m1's report, m3's passing
//! review). Tests named `handwritten_*` corrupt that evidence on purpose.
use super::*;
use serde_json::json;

const TEAM: &str = "00000000-0000-4000-8000-00000000beef";
fn reply() -> Value {
    serde_json::from_str(include_str!(
        "../../../../../crates/team-plan/fixtures/cli-evidence.json"
    ))
    .unwrap()
}

#[test]
fn product_written_evidence_reaches_the_client() {
    let evidence = project(&reply(), TEAM, 1).unwrap();
    let report = evidence.report.as_ref().unwrap();
    assert_eq!(report.member.as_deref(), Some("m1"));
    assert_eq!(report.commit, "0123456789abcdef0123456789abcdef01234567");
    assert_eq!(
        report.text,
        "Trimmed the label and added a case for an empty one."
    );
    assert!(!report.text_truncated);
    assert_eq!(evidence.stages.len(), 1);
    let stage = &evidence.stages[0];
    assert_eq!(
        (stage.node, stage.kind.as_deref(), stage.round),
        (2, Some("review"), 1)
    );
    let verdict = stage.verdict.as_ref().unwrap();
    assert_eq!(verdict.member.as_deref(), Some("m3"));
    assert!(verdict.pass);
    assert!(verdict
        .text
        .starts_with("Reviewed every acceptance criterion."));
    assert!(!evidence.more_stages);
    let pinned: Value = serde_json::from_str(include_str!("../fixtures/evidence.json")).unwrap();
    assert_eq!(
        serde_json::to_value(&evidence).unwrap(),
        pinned,
        "the UI uses the core's projection of the product reply"
    );
}

#[test]
fn the_command_names_one_task_of_one_team() {
    assert_eq!(
        args(TEAM, 7).unwrap(),
        ["team", "evidence", "--team", TEAM, "--node", "7", "--json"]
    );
    assert!(args("--other", 7).is_err());
    assert!(args(TEAM, 0).is_err());
    assert!(args(TEAM, u64::from(u32::MAX) + 1).is_err());
}

#[test]
fn handwritten_foreign_and_malformed_answers_are_refused_whole() {
    let mut cases = Vec::new();
    for (pointer, value) in [
        ("/team", json!("00000000-0000-4000-8000-00000000aaaa")),
        ("/node", json!(2)),
        ("/ok", json!(false)),
        ("/revision", json!("19")),
        ("/report/text", json!(5)),
        ("/report/commit", Value::Null),
        ("/report/notes", json!("none")),
        ("/report/member", json!(7)),
        ("/stages/0/verdict/pass", json!("yes")),
        ("/stages/0/verdict/member", json!("")),
        ("/stages/0/verdict", json!("passed")),
        ("/stages/0/round", Value::Null),
        ("/stages/0/state", Value::Null),
        ("/stages", json!({})),
        ("/more_stages", Value::Null),
    ] {
        let mut broken = reply();
        *broken.pointer_mut(pointer).unwrap() = value;
        cases.push((pointer, broken));
    }
    let mut missing = reply();
    missing.as_object_mut().unwrap().remove("report");
    cases.push(("report removed", missing));
    let mut too_many = reply();
    too_many["stages"] = json!(vec![reply()["stages"][0].clone(); MAX_STAGES + 1]);
    cases.push(("stages over the bound", too_many));
    for (what, broken) in cases {
        assert!(project(&broken, TEAM, 1).is_err(), "{what} was accepted");
    }
}

#[test]
fn handwritten_absent_evidence_stays_absent() {
    let mut empty = reply();
    empty["report"] = Value::Null;
    empty["stages"] = json!([]);
    let evidence = project(&empty, TEAM, 1).unwrap();
    assert_eq!(evidence.report, None);
    assert!(evidence.stages.is_empty());
    let mut unjudged = reply();
    unjudged["stages"][0]["verdict"] = Value::Null;
    unjudged["stages"][0]["kind"] = Value::Null;
    let stage = &project(&unjudged, TEAM, 1).unwrap().stages[0];
    assert_eq!((stage.kind.clone(), stage.verdict.clone()), (None, None));
}

#[test]
fn handwritten_long_texts_are_cut_and_marked() {
    let mut long = reply();
    long["report"]["text"] = json!("r".repeat(TEXT_CHARS + 5));
    long["stages"][0]["verdict"]["text"] = json!("v".repeat(TEXT_CHARS + 1));
    let evidence = project(&long, TEAM, 1).unwrap();
    let report = evidence.report.unwrap();
    assert_eq!(
        (report.text.chars().count(), report.text_truncated),
        (TEXT_CHARS, true)
    );
    let verdict = evidence.stages[0].verdict.clone().unwrap();
    assert_eq!(
        (verdict.text.chars().count(), verdict.text_truncated),
        (TEXT_CHARS, true)
    );
}

fn land_reply() -> Value {
    let mut value = reply();
    value["stages"][0]["kind"] = json!("land_v1");
    value["stages"][0]["land_receipt"] = json!({
        "version":1,"request_id":"00000000-0000-4000-8000-000000000011","team":TEAM,"member":"m3",
        "session":{"machine":"00000000-0000-4000-8000-000000000099","session_id":"launch_id:original-member"},
        "reported_by":"reported by launch_id:original-member on 00000000-0000-4000-8000-000000000099","main_observed_at_ms":1234,
        "qualification":{
            "stage":{"node":2,"generation":value["stages"][0]["verdict"]["generation"],"task":{"project":"example","uuid":"00000000-0000-4000-8000-000000000002"},"attempt_id":"00000000-0000-4000-8000-000000000022"},
            "target":{"node":1,"generation":1,"task":{"project":"example","uuid":"00000000-0000-4000-8000-000000000001"},"attempt_id":"00000000-0000-4000-8000-000000000021"},
            "source":{"reported_commit":"ab".repeat(20),"qualified_commit":"cd".repeat(20),"main_ref":"refs/heads/main","main_base":"ef".repeat(20)},
            "gates":[{"name":"private tests","pass":true,"evidence_sha256":"12".repeat(32)}]
        }
    });
    value
}

#[test]
fn land_evidence_retains_exact_member_provenance_and_labels_legacy_history() {
    let value = land_reply();
    let projected = project(&value, TEAM, 1).unwrap();
    let receipt = projected.stages[0].land_receipt.as_ref().unwrap();
    assert_eq!(
        serde_json::to_value(receipt).unwrap(),
        value["stages"][0]["land_receipt"]
    );
    assert!(receipt
        .reported_by
        .starts_with("reported by launch_id:original-member"));
    assert!(!projected.stages[0].legacy_land);
    let mut legacy = reply();
    legacy["stages"][0]["kind"] = json!("land");
    let legacy = project(&legacy, TEAM, 1).unwrap();
    assert!(legacy.stages[0].legacy_land);
    assert!(legacy.stages[0].land_receipt.is_none());
}

#[test]
fn land_projection_refuses_foreign_or_promoted_evidence_and_a_plain_passing_seal() {
    for (pointer, value) in [
        ("/version", json!(2)),
        ("/team", json!("00000000-0000-4000-8000-000000000088")),
        ("/reported_by", json!("engine verified")),
        ("/qualification/stage/node", json!(3)),
        ("/qualification/target/node", json!(4)),
        ("/qualification/stage/generation", json!(99)),
        (
            "/qualification/source/main_ref",
            json!("refs/heads/feature"),
        ),
        ("/session/session_id", json!("changed")),
    ] {
        let mut broken = land_reply();
        *broken["stages"][0]["land_receipt"]
            .pointer_mut(pointer)
            .unwrap() = value;
        assert!(project(&broken, TEAM, 1).is_err(), "{pointer}");
    }
    let mut plain = land_reply();
    plain["stages"][0]
        .as_object_mut()
        .unwrap()
        .remove("land_receipt");
    assert!(project(&plain, TEAM, 1).is_err());
    plain["stages"][0]["verdict"]["pass"] = json!(false);
    assert!(
        project(&plain, TEAM, 1).is_ok(),
        "a Return never invents passing qualification"
    );
}

#[test]
fn land_receipts_share_one_byte_budget_across_the_bounded_stage_page() {
    let mut value = land_reply();
    let mut stage = value["stages"][0].clone();
    stage["land_receipt"]["qualification"]["gates"]=json!((0..32).map(|n|json!({"name":format!("{}-{n}","g".repeat(120)),"pass":true,"evidence_sha256":"ab".repeat(32)})).collect::<Vec<_>>());
    let mut rows = Vec::new();
    for n in 2..MAX_STAGES + 2 {
        let mut row = stage.clone();
        row["node"] = json!(n);
        row["land_receipt"]["qualification"]["stage"]["node"] = json!(n);
        rows.push(row);
    }
    value["stages"] = json!(rows);
    let error = project(&value, TEAM, 1).unwrap_err();
    assert!(format!("{error:?}").contains("byte bound"));
}

#[test]
fn old_reports_are_unconfirmed_and_stage_links_preserve_exact_ids() {
    let mut input = reply();
    let evidence = project(&input, TEAM, 1).unwrap();
    assert_eq!(
        evidence.stages[0].task_uuid.as_deref(),
        Some("00000000-0000-4000-8000-000000000064")
    );
    for key in ["attempt", "outcome"] {
        input["report"].as_object_mut().unwrap().remove(key);
    }
    input["stages"][0]
        .as_object_mut()
        .unwrap()
        .remove("task_uuid");
    let old = project(&input, TEAM, 1).unwrap();
    assert_eq!(old.report.unwrap().outcome, "unresolved");
    assert_eq!(old.stages[0].task_uuid, None);
    input["report"]["outcome"] = json!("blocked");
    assert!(project(&input, TEAM, 1).is_err());
    input["report"]["attempt"] = json!(TEAM);
    assert_eq!(
        project(&input, TEAM, 1).unwrap().report.unwrap().outcome,
        "blocked"
    );
    input["stages"][0]["task_uuid"] = json!("untrusted");
    assert!(project(&input, TEAM, 1).is_err());
}
