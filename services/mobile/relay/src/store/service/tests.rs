use super::*;
use crate::{config::Config, db::Arg, test_backend::Backend};

async fn backend() -> Backend {
    Backend::new(Config {
        public_enrollment: true,
        background: false,
        large_payload_slots: 2,
        max_spool_bytes: 164 * 1024 * 1024,
        team_reserved_percent: 25,
        maintenance_interval: 3600.0,
        ..Config::default()
    })
    .await
}

#[tokio::test]
async fn retained_counts_follow_the_current_class_and_preserve_local_eviction() {
    let b = backend().await;
    let store = b.store().await;
    let mut t = store.db.begin().await.unwrap();
    // Exercise both queues at their real thresholds without filling the
    // retained history. Only the live accounting rows should be needed.
    for id in ["caller", "other", "team"] {
        t.exec("INSERT INTO workspaces(id,name) VALUES(?,?)", args![id, id])
            .await
            .unwrap();
        t.exec(
            "INSERT INTO workspace_usage(workspace_id) VALUES(?)",
            args![id],
        )
        .await
        .unwrap();
    }
    t.exec(
        "UPDATE workspaces SET service_class='team' WHERE id='team'",
        &[],
    )
    .await
    .unwrap();
    for (queue, field, max) in [
        (Queue::Events, "events", 100_000_i64),
        (Queue::PushJobs, "push_jobs", 10_000_i64),
    ] {
        let cap = max * 3 / 4;
        let local = max / 10;
        let fleet = format!("UPDATE global_usage SET {field}=? WHERE id=1");
        let usage = format!("UPDATE workspace_usage SET {field}=? WHERE workspace_id=?");
        t.exec(&usage, args![cap - 1, "other"]).await.unwrap();
        t.exec(&fleet, args![cap - 1]).await.unwrap();
        assert_eq!(
            store.queue_eviction(&mut t, "caller", queue).await.unwrap(),
            Eviction::None
        );
        t.exec(&usage, args![1_i64, "team"]).await.unwrap();
        t.exec(&fleet, args![cap]).await.unwrap();
        assert_eq!(
            store.queue_eviction(&mut t, "caller", queue).await.unwrap(),
            Eviction::None
        );
        t.exec(&usage, args![cap, "other"]).await.unwrap();
        t.exec(&fleet, args![cap + 1]).await.unwrap();
        assert_eq!(
            store.queue_eviction(&mut t, "caller", queue).await.unwrap(),
            Eviction::Fleet {
                standard_only: true
            }
        );
        assert_eq!(
            store.queue_eviction(&mut t, "team", queue).await.unwrap(),
            Eviction::None
        );
        t.exec(
            "UPDATE workspaces SET service_class='team' WHERE id='other'",
            &[],
        )
        .await
        .unwrap();
        assert_eq!(
            store.queue_eviction(&mut t, "caller", queue).await.unwrap(),
            Eviction::None
        );
        t.exec(&usage, args![max - 1, "other"]).await.unwrap();
        t.exec(&fleet, args![max]).await.unwrap();
        assert_eq!(
            store.queue_eviction(&mut t, "team", queue).await.unwrap(),
            Eviction::Fleet {
                standard_only: false
            }
        );
        assert_eq!(
            store.queue_eviction(&mut t, "caller", queue).await.unwrap(),
            Eviction::Fleet {
                standard_only: true
            }
        );
        t.exec(&usage, args![local, "caller"]).await.unwrap();
        t.exec(
            "UPDATE workspaces SET service_class='standard' WHERE id='other'",
            &[],
        )
        .await
        .unwrap();
        assert_eq!(
            store.queue_eviction(&mut t, "caller", queue).await.unwrap(),
            Eviction::Workspace
        );
    }
    drop(t);
    store.db.close().await;
}

#[tokio::test]
async fn cleanup_after_expiry_cannot_refund_a_replacement_lease() {
    let b = backend().await;
    let store = b.store().await;
    let stale = store
        .acquire_service("cpu", ServiceClass::Standard, 3)
        .await
        .unwrap()
        .unwrap();
    store
        .db
        .exec(
            "UPDATE service_leases SET expires=0 WHERE id=?",
            args![&stale.id],
        )
        .await
        .unwrap();
    let new = store
        .acquire_service("cpu", ServiceClass::Team, 4)
        .await
        .unwrap()
        .unwrap();
    store
        .release_service(&stale.id, ServiceClass::Standard)
        .await
        .unwrap();
    assert!(matches!(
        store
            .acquire_service("cpu", ServiceClass::Standard, 1)
            .await,
        Err(error) if error.0 == Error::BUSY.0
    ));
    store
        .release_service(&new.id, ServiceClass::Team)
        .await
        .unwrap();
    drop((stale, new));
    store.db.close().await;
}

#[tokio::test]
async fn two_workers_racing_for_the_last_slot_and_releasing_twice() {
    let b = backend().await;
    if !b.is_postgres() {
        return;
    }
    let a = b.store().await;
    let b2 = b.store().await;
    let held = a
        .acquire_service("cpu", ServiceClass::Standard, 2)
        .await
        .unwrap();
    for _ in 0..10 {
        let (one, two) = tokio::join!(
            a.acquire_service("cpu", ServiceClass::Standard, 1),
            b2.acquire_service("cpu", ServiceClass::Standard, 1)
        );
        let grant = match (one, two) {
            (Ok(Some(grant)), Err(error)) | (Err(error), Ok(Some(grant)))
                if error.0 == Error::BUSY.0 =>
            {
                grant
            }
            _ => panic!("only one worker may acquire the remaining standard slot"),
        };
        let (r1, r2) = tokio::join!(
            a.release_service(&grant.id, grant.class),
            b2.release_service(&grant.id, grant.class)
        );
        r1.unwrap();
        r2.unwrap();
        let usage =
            a.db.one(
                "SELECT used_standard,used_total FROM service_resources WHERE lane='cpu'",
                &[],
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(usage, json!({"used_total":2,"used_standard":2}));
    }
    drop(held);
    b2.db.close().await;
    a.db.close().await;
}

#[tokio::test]
async fn periodic_maintenance_coalesces_but_recovers_after_a_worker_exit() {
    let b = backend().await;
    let a = b.store().await;
    if b.is_postgres() {
        let other = b.store().await;
        let (x, y) = tokio::join!(a.periodic_turn(), other.periodic_turn());
        assert_ne!(x.unwrap(), y.unwrap());
        a.db.close().await;
        other
            .db
            .exec("UPDATE relay_maintenance_tick SET tick=tick-1", &[])
            .await
            .unwrap();
        assert!(other.periodic_turn().await.unwrap());
        other
            .db
            .exec("TRUNCATE relay_maintenance_tick", &[])
            .await
            .unwrap();
        assert!(other.periodic_turn().await.unwrap());
        other.db.close().await;
    } else {
        assert!(a.periodic_turn().await.unwrap());
        assert!(a.periodic_turn().await.unwrap());
        a.db.close().await;
    }
}

#[tokio::test]
async fn nullable_expiry_and_timestamp_can_share_one_connection() {
    let b = backend().await;
    let store = b.store().await;
    let mut t = store.db.begin().await.unwrap();
    let sql = "SELECT CAST(? AS DOUBLE PRECISION) AS expires_at";
    for _ in 0..3 {
        for (arg, expected) in [(Arg::Null, Value::Null), (Arg::Float(42.25), json!(42.25))] {
            let row = t.one(sql, &[arg]).await.unwrap().unwrap();
            assert_eq!(row["expires_at"], expected);
        }
    }
    t.commit().await.unwrap();
    store.db.close().await;
}
