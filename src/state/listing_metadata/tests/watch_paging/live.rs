use super::*;
use process_index::{pins, Birth, Process};

fn live(fixture: &Fixture, name: &str) -> Value {
    let path = fixture.binding(name);
    let mut record: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    record["pid"] = json!(42);
    record["process_start"] = json!("child-start");
    record["supervisor"] = json!({"pid":41,"start":"parent-start"});
    record["pane"] = json!("%1");
    record["phase"] = json!("idle");
    let pin = pins::Pin::capture(
        &record,
        "original-boot",
        Process {
            pid: 42,
            birth: Birth::Linux(100),
        },
        Process {
            pid: 41,
            birth: Birth::Linux(90),
        },
        41,
    )
    .unwrap();
    record[pins::FIELD] = json!(pin);
    storage::atomic(&path, &record.to_string()).unwrap();
    record
}

fn write(fixture: &Fixture, record: &Value) {
    let path = fixture.binding(record["name"].as_str().unwrap());
    write_at(&fixture.state, &path, record, |publication| {
        storage::atomic_observed(&path, &record.to_string(), publication)
    })
    .unwrap();
}

#[test]
fn live_changes_require_the_same_public_session_and_process() {
    let mut fixture = Fixture::new(0);
    for agent in ["codex", "claude"] {
        let name = fixture.add_agent(1, agent);
        let original = live(&fixture, &name);
        let key = Key::at(&fixture.state, &fixture.binding(&name)).unwrap();
        let old = Seed::encode(&key, &original).unwrap();
        let mut active = original.clone();
        active["activity"] = json!("busy");
        active["phase"] = json!("working");
        active["last_event_at"] = json!(12);
        let eligible = |record: &Value| {
            matches!(
                repair::point_change(&key, &old, &Seed::encode(&key, record).unwrap()).unwrap(),
                Some(repair::PointChange::Live)
            )
        };
        assert!(eligible(&active));
        active["phase"] = json!("tool");
        active["active_tools"] = json!({"a":{"name":"Read","detail":"fixture","started":12}});
        assert!(eligible(&active));
        // A public tool update never makes a simultaneous approval,
        // child transition or change of identity eligible.
        for (field, value) in [
            ("pid", json!(53)),
            ("pane", json!("%5")),
            ("process_start", json!("reused")),
            ("run_id", json!("new-run")),
            ("conversation_id", json!("new-conversation")),
            ("pending_approval", json!({"id":"request"})),
            ("pending_questions", json!({"q":{"id":"question"}})),
            ("subagents", json!({"other":{"state":"working"}})),
            ("reply_id", json!("reply")),
            ("rename_shadow", json!(true)),
            ("state", json!("paused")),
            ("model", json!("other")),
            ("error", json!("failure")),
        ] {
            let mut other = active.clone();
            other[field] = value;
            assert!(!eligible(&other), "{agent} {field}");
        }
        active[pins::FIELD]["child"]["birth"] = json!({"Linux": 101});
        assert!(!eligible(&active));
        active.as_object_mut().unwrap().remove(pins::FIELD);
        assert!(!eligible(&active));
    }
}

#[test]
fn overlapping_live_hooks_publish_one_revision_per_row_and_use_the_regular_watch_path() {
    check_live_batches(2, 18);
    // Two consecutive 20-key bursts exceed the 32-entry active proof.
    check_live_batches(20, 3);
}

fn check_live_batches(count: usize, steps: usize) {
    let mut fixture = Fixture::new(count + 2);
    let mut rows: Vec<_> = fixture
        .names
        .iter()
        .take(count)
        .map(|name| live(&fixture, name))
        .collect();
    fixture.publish(0);
    let mut original = fixture.reader().active_cut().unwrap().unwrap();
    let first = WatchCut::observe(&fixture.state).unwrap();
    for step in 0..steps {
        let applied = WatchCut::observe(&fixture.state).unwrap();
        for row in &mut rows {
            row["last_event_at"] = json!(step);
            write(&fixture, row);
            let (phase, activity) = if step % 2 == 0 {
                ("working", "busy")
            } else {
                ("idle", "idle")
            };
            row["phase"] = json!(phase);
            row["activity"] = json!(activity);
            if step % 4 == 2 {
                row["phase"] = json!("tool");
                row["active_tools"] = json!({
                    "first":{"name":"Read","detail":"fixture","started":step},
                    "second":{"name":"Search","started":step}
                });
            } else {
                row["active_tools"] = json!({});
            }
            write(&fixture, row);
        }
        fixture.stage_next_point();
        let stats =
            repair::background_for(&fixture.state, store::Index::Certified, &mut fixture.work)
                .unwrap();
        assert_eq!((stats.cloned_rows, stats.rows), (0, count));
        let cut = stats.published_cut.unwrap();
        assert_eq!(cut.generation, original.generation);
        assert_eq!(cut.high_water, original.high_water + count as i64);
        assert!(matches!(
            applied.saved_change(&fixture.state).unwrap(),
            watch::SavedChange::Regular
        ));
        let reader = fixture.reader();
        assert!(reader.covers(&cut));
        assert!(matches!(
            first
                .saved_change_since(&fixture.state, cut.high_water)
                .unwrap(),
            watch::SavedChange::Unchanged
        ));
        if step > 0 {
            assert!(matches!(
                first
                    .saved_change_since(&fixture.state, original.high_water)
                    .unwrap(),
                watch::SavedChange::Regular
            ));
        }
        let previous = reader
            .page_limit(Some(&pages::Cursor::after_cut(&original, "")), 128)
            .unwrap();
        assert_eq!(previous.rows.len(), count + 2);
        let before = if step % 2 == 0 { "idle" } else { "busy" };
        assert_eq!(
            previous
                .rows
                .iter()
                .filter(|(_, row)| row["record"]["activity"] == before
                    && row["record"]["_listing"]["live_public"] == true)
                .count(),
            count
        );
        for row in &rows {
            let key = Key::at(
                &fixture.state,
                &fixture.binding(row["name"].as_str().unwrap()),
            )
            .unwrap();
            let seed: String = reader
                .db
                .query_row(
                    "SELECT seed FROM snapshots WHERE generation=?1 AND source=?2",
                    params![cut.generation, key.0],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(seed, Seed::encode(&key, row).unwrap());
        }
        original = cut;
    }
}

#[test]
fn split_live_bursts_can_renew_across_multiple_committed_drains() {
    let mut fixture = Fixture::new(20);
    let mut rows: Vec<_> = fixture
        .names
        .iter()
        .map(|name| live(&fixture, name))
        .collect();
    fixture.publish(0);
    let original = fixture.reader().active_cut().unwrap().unwrap();
    let mut through = original.high_water;
    for step in 0..6 {
        let chunks: &[usize] = if step % 2 == 0 { &[8, 9, 3] } else { &[10, 10] };
        let mut start = 0;
        for &count in chunks {
            for row in &mut rows[start..start + count] {
                row["updated"] = json!(step);
                write(&fixture, row);
            }
            fixture.stage_next_point();
            let stats =
                repair::background_for(&fixture.state, store::Index::Certified, &mut fixture.work)
                    .unwrap();
            assert_eq!(stats.cloned_rows, 0);
            let cut = stats.published_cut.unwrap();
            through += count as i64;
            assert_eq!(
                (cut.generation, cut.high_water),
                (original.generation, through)
            );
            let reader = fixture.reader();
            assert!(reader.covers(&cut));
            let base: i64 = reader
                .db
                .query_row("SELECT base_revision FROM point_frontier", [], |row| {
                    row.get(0)
                })
                .unwrap();
            assert!((1..=point::PROOF_ROWS).contains(&(through - base)));
            start += count;
        }
    }
}

#[test]
fn a_failed_live_renewal_retains_the_original_proof_and_drops_the_resident_witness() {
    let mut fixture = Fixture::new(20);
    let mut rows: Vec<_> = fixture
        .names
        .iter()
        .map(|name| live(&fixture, name))
        .collect();
    fixture.publish(0);
    let base = fixture.reader().active_cut().unwrap().unwrap();
    for row in &mut rows {
        row["updated"] = json!(1);
        write(&fixture, row);
    }
    fixture.stage_next_point();
    let first = repair::background_for(&fixture.state, store::Index::Certified, &mut fixture.work)
        .unwrap()
        .published_cut
        .unwrap();
    assert_eq!(first.generation, base.generation);
    for row in &mut rows {
        row["updated"] = json!(2);
        write(&fixture, row);
    }
    fixture.stage_next_point();
    fixture.work.as_mut().unwrap().before_point_commit =
        Some(Box::new(|| anyhow::bail!("Abort live renewal")));
    let error = repair::background_for(&fixture.state, store::Index::Certified, &mut fixture.work)
        .unwrap_err();
    assert!(error.to_string().contains("Abort live renewal"));
    assert!(fixture.work.is_none());
    let reader = fixture.reader();
    assert_eq!(reader.active_cut().unwrap().unwrap(), first);
    assert_eq!(
        reader
            .db
            .query_row("SELECT base_revision FROM point_frontier", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        base.high_water
    );
    point::verify_active_rows(&reader, &first).unwrap();
}

#[test]
fn an_incomplete_or_unrelated_shared_burst_cannot_certify_a_point() {
    for damage in [
        "DELETE FROM source_changes WHERE revision=1",
        "UPDATE source_changes SET source='unrelated' WHERE revision=1",
        "UPDATE source_changes SET tombstone=1 WHERE revision=1",
        "UPDATE source_changes SET stamp='obsolete' WHERE revision=2",
        "UPDATE source_change_state SET floor=1",
        "UPDATE meta SET revision=revision+1",
        "UPDATE meta SET writes=writes+1",
    ] {
        let mut fixture = Fixture::new(1);
        let name = fixture.names.first().unwrap().clone();
        let mut record = live(&fixture, &name);
        fixture.publish(0);
        let cut = fixture.reader().active_cut().unwrap().unwrap();
        for step in 1..=2 {
            record["updated"] = json!(step);
            write(&fixture, &record);
        }
        let shared = Store::open(&fixture.state).unwrap();
        let key = Key::at(&fixture.state, &fixture.binding(&name)).unwrap();
        let stamp = shared.source_stamp(&key).unwrap().unwrap();
        let stamps = BTreeMap::from([(key.0.as_str(), stamp.as_str())]);
        let reader = fixture.reader();
        assert!(reader.point_fence(&cut, &stamps).unwrap().is_some());
        assert_eq!(shared.db.execute(damage, []).unwrap(), 1);
        assert!(
            reader.point_fence(&cut, &stamps).unwrap().is_none(),
            "{damage}"
        );
    }
}

#[test]
fn live_stamp_budget_is_independent_of_the_display_row_limit() {
    let mut fixture = Fixture::new(1);
    let mut record = live(&fixture, fixture.names.first().unwrap());
    fixture.publish(0);
    let cut = fixture.reader().active_cut().unwrap().unwrap();
    let key = Key::at(
        &fixture.state,
        &fixture.binding(record["name"].as_str().unwrap()),
    )
    .unwrap();
    for step in 1..=65 {
        record["updated"] = json!(step);
        write(&fixture, &record);
        if step >= 64 {
            let reader = fixture.reader();
            let stamp = reader.source_stamp(&key).unwrap().unwrap();
            let stamps = BTreeMap::from([(key.0.as_str(), stamp.as_str())]);
            assert_eq!(
                reader.point_fence(&cut, &stamps).unwrap().is_some(),
                step == 64
            );
        }
    }
}

#[test]
fn a_legacy_certificate_still_allows_reads_but_cannot_anchor_a_burst() {
    let mut fixture = Fixture::new(1);
    let mut record = live(&fixture, fixture.names.first().unwrap());
    fixture.publish(0);
    let cut = fixture.reader().active_cut().unwrap().unwrap();
    let certificate = fixture.certificate();
    let mut witness: Value = serde_json::from_slice(&fs::read(&certificate).unwrap()).unwrap();
    assert!(witness
        .as_object_mut()
        .unwrap()
        .remove("shared_revision")
        .is_some());
    storage::atomic(&certificate, &witness.to_string()).unwrap();
    assert!(fixture.reader().covers(&cut));
    for step in 1..=2 {
        record["updated"] = json!(step);
        write(&fixture, &record);
    }
    let reader = fixture.reader();
    let key = Key::at(
        &fixture.state,
        &fixture.binding(record["name"].as_str().unwrap()),
    )
    .unwrap();
    let stamp = reader.source_stamp(&key).unwrap().unwrap();
    let stamps = BTreeMap::from([(key.0.as_str(), stamp.as_str())]);
    assert!(reader.point_fence(&cut, &stamps).unwrap().is_none());
}
