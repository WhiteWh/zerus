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
        work.as_mut().unwrap().await_point();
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
        work.as_mut().unwrap().await_point();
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
        background.await_point();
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
