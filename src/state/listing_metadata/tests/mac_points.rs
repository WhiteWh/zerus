//! Exercise the real FSEvents stream on a private canonical Darwin path.
use super::*;
use process_index::{pins, Birth, Process};

fn live_record() -> Value {
    let mut row = record();
    row.as_object_mut().unwrap().remove("shell_jobs");
    row["pid"] = json!(42);
    row["process_start"] = json!("child-start");
    row["supervisor"] = json!({"pid":41,"start":"parent-start"});
    row["pane"] = json!("%1");
    row["phase"] = json!("idle");
    let process = |pid, seconds| Process {
        pid,
        birth: Birth::Mac { seconds, micros: 1 },
    };
    let pin =
        pins::Pin::capture(&row, "fixture-boot", process(42, 100), process(41, 90), 41).unwrap();
    row[pins::FIELD] = json!(pin);
    row
}

fn publish(root: &Path, work: &mut Option<repair::Background>) -> coverage::Cut {
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        let stats = repair::background_for(root, store::Index::Certified, work).unwrap();
        if let Some(cut) = stats.published_cut {
            assert!(Store::read_listing(root, store::Index::Certified)
                .unwrap()
                .covers(&cut));
            return cut;
        }
        assert!(Instant::now() < until, "missing certified publication");
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn live_versions_survive_a_staging_failure_and_reject_late_changes() {
    for case in ["rollback", "delete", "rename"] {
        let dir = fixture();
        let root = dir.path().canonicalize().unwrap();
        let file = path(&root);
        let mut row = live_record();
        let write = |row: &Value| {
            write_at(&root, &file, row, |publication| {
                storage::atomic_observed(&file, &row.to_string(), publication)
            })
            .unwrap();
        };
        write(&row);
        let mut work = None;
        let original = publish(&root, &mut work);
        let applied = WatchCut::observe(&root).unwrap();
        row["phase"] = json!("working");
        row["activity"] = json!("busy");
        write(&row);
        work.as_mut().unwrap().await_points(1);
        let current = publish(&root, &mut work);
        assert_eq!(current.generation, original.generation);
        assert_eq!(current.high_water, original.high_water + 1);
        assert!(matches!(
            applied.saved_change(&root).unwrap(),
            watch::SavedChange::Regular
        ));

        row["last_event_at"] = json!(12);
        row["phase"] = json!("tool");
        row["active_tools"] = json!({"read":{"name":"Read","detail":"fixture","started":12}});
        write(&row);
        work.as_mut().unwrap().await_points(1);
        let current = publish(&root, &mut work);
        assert_eq!(current.generation, original.generation);
        assert_eq!(current.high_water, original.high_water + 2);
        // A slower reader that missed both versions must restart cleanly.
        assert!(matches!(
            applied.saved_change(&root).unwrap(),
            watch::SavedChange::Rebuild
        ));

        row["active_tools"] = json!({});
        row["phase"] = json!("idle");
        row["activity"] = json!("idle");
        write(&row);
        let background = work.as_mut().unwrap();
        background.await_points(1);
        let source = file.clone();
        background.before_point_commit = Some(Box::new(move || {
            match case {
                "delete" => fs::remove_file(source)?,
                "rename" => fs::rename(&source, source.with_extension("other"))?,
                _ => anyhow::bail!("interrupted after staging"),
            }
            Ok(())
        }));
        let result = repair::background_for(&root, store::Index::Certified, &mut work);
        if case == "rollback" {
            assert!(result
                .unwrap_err()
                .to_string()
                .contains("interrupted after staging"));
            assert!(work.is_none());
            let reader = Store::read_listing(&root, store::Index::Certified).unwrap();
            assert_eq!(reader.active_cut().unwrap().unwrap(), current);
            assert!(reader.matches_certificate(&current));
            drop(reader);
            assert!(publish(&root, &mut work).generation > current.generation);
        } else {
            let cut = result
                .unwrap()
                .published_cut
                .unwrap_or_else(|| publish(&root, &mut work));
            assert!(!file.exists());
            assert!(cut.generation > current.generation);
            let reader = Store::read_listing(&root, store::Index::Certified).unwrap();
            let count: i64 = reader
                .db
                .query_row(
                    "SELECT count(*) FROM snapshots WHERE generation=?1",
                    [cut.generation],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(count, 0);
        }
    }
}

#[test]
fn duplicate_delivery_after_a_live_commit_preserves_the_published_cut() {
    let dir = fixture();
    let root = dir.path().canonicalize().unwrap();
    let file = path(&root);
    let mut row = live_record();
    let write = |row: &Value| {
        write_at(&root, &file, row, |publication| {
            storage::atomic_observed(&file, &row.to_string(), publication)
        }).unwrap();
    };
    write(&row);
    let mut work = None;
    let original = publish(&root, &mut work);
    row["prompt"] = json!("Latest");
    write(&row);
    let key = work.as_mut().unwrap().await_points(1)[0].clone();
    let current = publish(&root, &mut work);
    assert_eq!(current.generation, original.generation);
    let background = work.as_mut().unwrap();
    background.deliver_key(&key);
    background.await_points(1);
    let step = repair::background_for(&root, store::Index::Certified, &mut work).unwrap();
    assert!(step.done && step.complete && step.bytes > 0, "{step:?}");
    assert!(step.started.is_none() && step.published_cut.is_none());
    assert_eq!((step.rows, step.cloned_rows), (0, 0));
    let reader = Store::read_listing(&root, store::Index::Certified).unwrap();
    assert_eq!(reader.active_cut().unwrap().as_ref(), Some(&current));
    assert!(reader.covers(&current));
}

#[test]
fn idle_membership_releases_the_writer_and_rechecks_late_bindings() {
    for replace in [false, true] {
        let dir = fixture();
        let root = dir.path().canonicalize().unwrap();
        let file = path(&root);
        let mut row = live_record();
        let write = |row: &Value| {
            write_at(&root, &file, row, |publication| {
                storage::atomic_observed(&file, &row.to_string(), publication)
            }).unwrap();
        };
        write(&row);
        let mut work = None;
        let original = publish(&root, &mut work);
        fs::write(root.join("unrelated-cache"), b"cache").unwrap();
        let writer_root = root.clone();
        work.as_mut().unwrap().before_membership = Some(Box::new(move || {
            // A hook must be able to reserve the shared writer here.
            drop(Store::open(&writer_root)?);
            Ok(())
        }));
        let check = repair::background_for(&root, store::Index::Certified, &mut work).unwrap();
        assert!(check.continuing && !check.complete && check.published_cut.is_none());
        assert_eq!(check.cloned_rows, 0);
        let background = work.as_mut().unwrap();
        assert!(background.before_membership.is_none());
        assert!(!background.quiet());
        if replace {
            row["phase"] = json!("working");
            row["activity"] = json!("busy");
            write(&row);
        }
        // Wait for the real marker before counting the next slice.
        background.await_points(usize::from(replace));
        let step = repair::background_for(&root, store::Index::Certified, &mut work).unwrap();
        assert!(step.complete);
        assert_eq!(step.cloned_rows, 0);
        let reader = Store::read_listing(&root, store::Index::Certified).unwrap();
        let after = reader.active_cut().unwrap().unwrap();
        assert_eq!(after.generation, original.generation);
        assert_eq!(after.high_water, original.high_water + i64::from(replace));
        assert!(reader.covers(&after));
        assert_eq!(step.published_cut.is_some(), replace);
    }
}

#[test]
fn interrupted_redrain_rechecks_the_latest_file_and_cannot_loop() {
    for interrupt_final in [false, true] {
        let dir = fixture();
        let root = dir.path().canonicalize().unwrap();
        let file = path(&root);
        let replace = |prompt: &str| {
            let mut row = live_record();
            row["prompt"] = json!(prompt);
            write_at(&root, &file, &row, |publication| {
                storage::atomic_observed(&file, &row.to_string(), publication)
            }).unwrap();
        };
        replace("Before");
        let mut work = None;
        let original = publish(&root, &mut work);
        replace("Staged");
        let key = work.as_mut().unwrap().await_points(1)[0].clone();
        for _ in 0..2 {
            let background = work.as_mut().unwrap();
            background.next_point_budget = Some(Duration::from_secs(2));
            background.repeat_after_staging(&key);
            let step = repair::background_for(&root, store::Index::Certified, &mut work).unwrap();
            assert!(step.continuing && !step.complete && step.published_cut.is_none());
            assert!(step.started.is_none());
            assert_eq!(step.cloned_rows, 0);
            let reader = Store::read_listing(&root, store::Index::Certified).unwrap();
            assert_eq!(reader.active_cut().unwrap().unwrap(), original);
            assert!(!reader.covers(&original));
        }

        // A writer can enter between slices. A staged row cannot survive
        // the yield, even for the same key with the same owner.
        replace("Latest");
        let background = work.as_mut().unwrap();
        background.next_point_budget = Some(Duration::from_secs(2));
        if interrupt_final {
            background.repeat_after_staging(&key);
        }
        let step = repair::background_for(&root, store::Index::Certified, &mut work).unwrap();
        assert!(!step.continuing);
        let cut = step.published_cut.unwrap_or_else(|| publish(&root, &mut work));
        if interrupt_final {
            assert!(cut.generation > original.generation);
            assert_eq!(step.started, Some(accounting::Started::Clone(accounting::CloneReason::StageEvent)));
        } else {
            assert!(step.started.is_none());
            assert_eq!(cut.generation, original.generation);
            assert_eq!(cut.high_water, original.high_water + 1);
            assert_eq!(step.cloned_rows, 0);
        }
        let reader = Store::read_listing(&root, store::Index::Certified).unwrap();
        assert!(reader.covers(&cut));
        let prompt: String = reader.db.query_row(
            "SELECT json_extract(seed,'$.record.prompt') FROM snapshots WHERE generation=?1 AND source=?2",
            params![cut.generation, key.0], |row| row.get(0),
        ).unwrap();
        assert_eq!(prompt, "Latest");
    }
}

#[test]
fn late_native_keys_get_one_more_delivery_cut_without_publishing_a_subset() {
    for (count, deliver) in [(1, true), (2, true), (1, false), (2, false)] {
        let dir = fixture();
        let root = dir.path().canonicalize().unwrap();
        let replace = |prompt: &str| {
            for i in 0..count {
                let name = format!("codex/example/late-{i}");
                let file = root.join(format!("{}.json", storage::label_key(&name)));
                let mut row = live_record();
                row["name"] = json!(name);
                row["prompt"] = json!(prompt);
                write_at(&root, &file, &row, |publication| {
                    storage::atomic_observed(&file, &row.to_string(), publication)
                })
                .unwrap();
            }
        };
        replace("Before");
        let mut work = None;
        let original = publish(&root, &mut work);
        replace("After");

        // The writer transactions have settled. Withhold the final native
        // key from the initial drain to model both an empty and a partial
        // callback without depending on dispatch queue scheduling.
        let late = work.as_mut().unwrap().await_points(count).pop().unwrap();
        let step = repair::background_for(&root, store::Index::Certified, &mut work).unwrap();
        assert!(step.continuing && !step.complete && step.published_cut.is_none());
        assert_eq!(step.cloned_rows, 0);
        let reader = Store::read_listing(&root, store::Index::Certified).unwrap();
        assert_eq!(reader.active_cut().unwrap().unwrap(), original);
        assert!(!reader.covers(&original));
        drop(reader);
        let background = work.as_mut().unwrap();
        background.next_point_budget = Some(Duration::from_secs(2));
        if deliver {
            background.deliver_key(&late);
        }
        let step = repair::background_for(&root, store::Index::Certified, &mut work).unwrap();
        assert!(!step.continuing);
        assert!(step.started.is_none());
        if deliver {
            let cut = step.published_cut.unwrap();
            assert_eq!(cut.generation, original.generation);
            assert_eq!(cut.high_water, original.high_water + count as i64);
            assert_eq!(step.cloned_rows, 0);
        } else {
            let step = repair::background_for(&root, store::Index::Certified, &mut work).unwrap();
            let reason = if count == 1 {
                accounting::CensusReason::MissingKeys
            } else {
                accounting::CensusReason::Settlement
            };
            assert_eq!(step.started, Some(accounting::Started::Census(reason)));
            let cut = step.published_cut.unwrap_or_else(|| publish(&root, &mut work));
            assert!(cut.generation > original.generation);
        }
        let reader = Store::read_listing(&root, store::Index::Certified).unwrap();
        let updated: i64 = reader.db.query_row(
            "SELECT count(*) FROM snapshots WHERE generation=(SELECT generation FROM meta WHERE id=1)
             AND json_extract(seed,'$.record.prompt')='After'",
            [],
            |r| r.get(0),
        ).unwrap();
        assert_eq!(updated, count as i64);
    }
}
