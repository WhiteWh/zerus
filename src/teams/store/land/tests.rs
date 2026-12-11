//! Test the schema itself: REPLACE must not bypass append-only audit rows,
//! even on a connection with SQLite's recursive DELETE triggers disabled.
use rusqlite::Connection;

fn fixture() -> Connection {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(
        "PRAGMA foreign_keys=ON; PRAGMA recursive_triggers=OFF;
         CREATE TABLE node_identity(team TEXT, id INTEGER, PRIMARY KEY(team,id));
         INSERT INTO node_identity VALUES('team',1);",
    )
    .unwrap();
    db.execute_batch(include_str!("../land-schema.sql"))
        .unwrap();
    assert_eq!(
        db.query_row("PRAGMA recursive_triggers", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert_eq!(
        db.query_row("PRAGMA foreign_keys", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        1
    );
    db.execute_batch(
        "INSERT INTO land_receipts(id,team,node,generation,data,witness)
         VALUES('original','team',1,1,'{\"report\":\"original\"}','{\"copy\":\"original\"}');
         INSERT INTO land_receipts(id,team,node,generation,data,witness)
         VALUES('other','team',1,1,'{\"report\":\"other\"}','{\"copy\":\"other\"}');",
    )
    .unwrap();
    db
}

fn snapshot(db: &Connection) -> (String, String, i64) {
    (
        db.query_row(
            "SELECT json_group_array(json_array(seq,id,team,node,generation,data,witness))
             FROM (SELECT * FROM land_receipts ORDER BY seq)",
            [],
            |r| r.get(0),
        )
        .unwrap(),
        db.query_row(
            "SELECT json_group_array(json_array(rowid,team,node,generation,receipt,checked_local_at_ms))
             FROM (SELECT rowid,* FROM land_verdict_receipts ORDER BY team,node,generation)",
            [],
            |r| r.get(0),
        )
        .unwrap(),
        db.query_row(
            "SELECT seq FROM sqlite_sequence WHERE name='land_receipts'",
            [],
            |r| r.get(0),
        )
        .unwrap(),
    )
}

fn refuses_without_changes(db: &Connection, sql: &str, reason: &str) {
    let before = snapshot(db);
    let error = db.execute(sql, []).expect_err("REPLACE must refuse");
    assert!(error.to_string().contains(reason), "{sql}: {error}");
    assert_eq!(snapshot(db), before, "refused replacement changed rows");
    assert!(db
        .prepare("PRAGMA foreign_key_check")
        .unwrap()
        .query([])
        .unwrap()
        .next()
        .unwrap()
        .is_none());
}

#[test]
fn receipt_replacement_by_id_preserves_immutable_bytes_and_sequence() {
    for verb in ["REPLACE", "INSERT OR REPLACE"] {
        let db = fixture();
        // Reusing this exact tuple keeps the compound FK valid; it cannot
        // incidentally protect the original from replacement.
        db.execute_batch("INSERT INTO land_verdict_receipts VALUES('team',1,1,'original',100);")
            .unwrap();
        refuses_without_changes(
            &db,
            &format!(
                "{verb} INTO land_receipts(id,team,node,generation,data,witness)
                 VALUES('original','team',1,1,'{{\"report\":\"replaced\"}}','{{\"copy\":\"replaced\"}}')"
            ),
            "Land receipts are immutable.",
        );
    }
}

#[test]
fn receipt_replacement_by_sequence_cannot_remove_an_original() {
    for verb in ["REPLACE", "INSERT OR REPLACE"] {
        let db = fixture();
        // No referencing verdict exists: only the append-only insert guard
        // can protect the original sequence from a different receipt ID.
        refuses_without_changes(
            &db,
            &format!(
                "{verb} INTO land_receipts(seq,id,team,node,generation,data,witness)
                 VALUES(1,'replacement','team',1,1,'{{}}','{{}}')"
            ),
            "Land receipts are immutable.",
        );
    }
}

#[test]
fn verdict_replacement_preserves_immutable_binding_and_timestamp() {
    for verb in ["REPLACE", "INSERT OR REPLACE"] {
        let db = fixture();
        db.execute_batch("INSERT INTO land_verdict_receipts VALUES('team',1,1,'original',100);")
            .unwrap();
        // Both receipts are valid FK targets. Replacing the timestamp or
        // adopting another receipt must still refuse.
        for receipt in ["original", "other"] {
            refuses_without_changes(
                &db,
                &format!(
                    "{verb} INTO land_verdict_receipts
                     VALUES('team',1,1,'{receipt}',200)"
                ),
                "Land verdict receipt bindings are immutable.",
            );
        }
    }
}

#[test]
fn verdict_replacement_by_rowid_cannot_remove_another_stage_binding() {
    for verb in ["REPLACE", "INSERT OR REPLACE"] {
        let db = fixture();
        db.execute_batch(
            "INSERT INTO land_receipts(id,team,node,generation,data,witness)
             VALUES('next','team',1,2,'{}','{}');
             INSERT INTO land_verdict_receipts(rowid,team,node,generation,receipt,checked_local_at_ms)
             VALUES(7,'team',1,1,'original',100);",
        )
        .unwrap();
        // The new generation and its receipt have no composite-key conflict.
        // The implicit rowid must not be a second replacement lane.
        refuses_without_changes(
            &db,
            &format!(
                "{verb} INTO land_verdict_receipts(rowid,team,node,generation,receipt,checked_local_at_ms)
                 VALUES(7,'team',1,2,'next',200)"
            ),
            "Land verdict receipt bindings are immutable.",
        );
    }
}
