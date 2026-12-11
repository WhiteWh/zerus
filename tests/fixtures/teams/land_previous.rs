//! Private real predecessor reader. Production source is unchanged.
use super::*;
#[test]
#[ignore = "requires the candidate-owned private Land fixture"]
fn old_engine_refuses_the_new_land_contract_before_a_plain_verdict() {
    let root = std::path::PathBuf::from(std::env::var_os("ZERUS_TEAMS_LAND_PROBE").unwrap());
    let manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(root.join("ready.json")).unwrap()).unwrap();
    let mut store = Store::open(std::path::Path::new(manifest["state"].as_str().unwrap())).unwrap();
    let snapshot = |store: &Store| {
        let db = store.db.as_ref().unwrap();
        (
            db.query_row(
                "SELECT bundle,revision FROM teams WHERE id=?1",
                [TEAM],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, u64>(1)?)),
            )
            .unwrap(),
            db.query_row("SELECT count(*) FROM requests", [], |r| r.get::<_, u64>(0))
                .unwrap(),
            db.query_row("SELECT count(*) FROM verdicts", [], |r| r.get::<_, u64>(0))
                .unwrap(),
            db.query_row("SELECT count(*) FROM land_receipts", [], |r| {
                r.get::<_, u64>(0)
            })
            .unwrap(),
            db.query_row("SELECT count(*) FROM journal", [], |r| r.get::<_, u64>(0))
                .unwrap(),
        )
    };
    let before = snapshot(&store);
    assert!(before.0 .0.contains("land_v1"));
    let read = store.team(TEAM).unwrap_err();
    assert!(
        read.message.contains("unknown variant") && read.message.contains("land_v1"),
        "{read:?}"
    );
    let actor = Actor::Session {
        person: "local".into(),
        team: TEAM.into(),
        member: "m3".into(),
        session: serde_json::from_value(manifest["actor"]["session"].clone()).unwrap(),
    };
    let req = request(
        before.0 .1,
        Operation::Verdict {
            node: manifest["node"].as_u64().unwrap() as u32,
            generation: 1,
            pass: true,
            text: "An old plain pass must never certify the new contract".into(),
        },
    );
    let error = apply(&mut store, &actor, &req, 2000).unwrap_err();
    assert!(
        error.message.contains("unknown variant") && error.message.contains("land_v1"),
        "{error:?}"
    );
    assert_eq!(
        snapshot(&store),
        before,
        "old engines refuse before any row or pipeline effect"
    );
    std::fs::write(root.join("old-refusal.json"),serde_json::to_vec(&serde_json::json!({"old_source":"21987132fedfa67864f80e98a6372c5b27ed10bf","read_error":read.message,"verdict_error":error.message,"writes":false})).unwrap()).unwrap();
}
