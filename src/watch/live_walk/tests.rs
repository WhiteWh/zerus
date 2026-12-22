use super::*;
use crate::watch::tests::{test_config, Sink};

fn row(number: usize, activity: &str) -> Value {
    json!({
        "name":format!("codex/example/live-{number}"),"tracked":true,"cwd_source":"tmux",
        "session_id":format!("session-{number}"),"conversation_id":format!("conversation-{number}"),
        "run_id":format!("run-{number}"),"activity":activity
    })
}

fn listing(values: Vec<Value>) -> Listing {
    let (mut rows, meta) = catalog::split(json!({"sessions":values}));
    let slots = catalog::slots(&mut rows);
    let by_name = rows
        .iter()
        .enumerate()
        .map(|(i, (_, r))| (r["name"].as_str().unwrap().to_owned(), vec![i]))
        .collect();
    let digests = rows.iter().map(|(_, r)| catalog::row_digest(r)).collect();
    Listing {
        slots,
        by_name,
        digests,
        meta,
        cut: None,
        staged: Default::default(),
        structure: Some(1),
        parents: false,
        workspaces: Default::default(),
        packed: (0..rows.len()).map(|_| None).collect(),
        live_subset: Some(catalog::LiveSubset::Complete((0..rows.len()).collect())),
        rows,
    }
}

fn held_walk(run: impl FnOnce(&mut Watch<'_>, &Sink)) {
    let dir = tempfile::tempdir().unwrap();
    let config = test_config(dir.path());
    let sink = Sink::default();
    let writer = Writer::spawn(
        sink.clone(),
        protocol::QUEUE_BYTES,
        Duration::from_secs(3600),
        || {},
    );
    let (results, _input) = mpsc::channel();
    let mut watch = Watch::with_root(&config, writer, results, dir.path().to_owned());
    let base = listing(vec![row(1, "idle"), row(2, "idle")]);
    watch.live_subset = base.live_subset;
    watch.by_name = base.by_name;
    watch.structure = base.structure;
    watch.rows = Arc::new(base.rows);
    watch.digests = base.digests;
    watch.slots = base.slots;
    watch.packed = base.packed;
    watch.listed = true;
    watch.indexed = true;
    watch.snapshot_sent = true;
    watch.source_revision = 51;
    watch.journal_max = 72;
    watch.revision = 8;
    for (i, (key, value)) in watch.rows.iter().enumerate() {
        watch
            .sent
            .insert(key.clone(), Sent::of(value, watch.digests[i]));
    }
    watch.listed_at = Some(Instant::now());
    watch.catalog_job = Some(CatalogJob::List);
    watch.walk_live.begin();
    run(&mut watch, &sink)
}

fn observed(rows: Vec<Value>) -> Sample {
    Sample {
        started: Instant::now(),
        result: Ok(Some((rows, Duration::ZERO))),
        requests: Default::default(),
    }
}

#[test]
fn checked_saved_rows_keep_their_probe_and_only_defer_a_bounded_live_retry() {
    held_walk(|watch, _| {
        let now = Instant::now();
        let ceiling = now + FULL;
        let checked = |indices| catalog::LiveSubset::Checked(indices, Default::default());
        for indices in [Vec::new(), (0..=LIVE_REFRESH_LIMIT).collect()] {
            watch.live_subset = Some(checked(indices));
            assert!(!watch.can_defer_publication());
        }
        watch.live_subset = Some(checked(vec![0, 1]));
        assert!(watch.complete_live_subset().is_none());
        assert_eq!(watch.can_defer_publication(), cfg!(target_os = "macos"));

        watch.listing_due = Some(now);
        watch.publication_retry_until = Some(ceiling);
        watch.defer_live_retry(now);
        if cfg!(target_os = "macos") {
            assert_eq!(watch.listing_due, Some(now + 3 * PULSE));
            watch.schedule(now, "revision_unready");
            watch.defer_live_retry(ceiling - PULSE);
            assert_eq!(watch.listing_due, Some(ceiling));
        } else {
            assert_eq!(watch.listing_due, Some(now));
        }
        watch.probe(now);
        assert!(matches!(watch.probe_due, Some(Probe::Checked(..))));
        watch.schedule(now, "row_refresh_unavailable");
        assert!(watch.publication_retry_until.is_none());
        assert!(watch.listing_due.is_some_and(|due| due < ceiling));
        assert_eq!((watch.source_revision, watch.journal_max), (51, 72));
    });
}

#[test]
fn mixed_sample_only_updates_its_tracked_slots_and_keeps_full_probes() {
    held_walk(|watch, sink| {
        watch.live_subset = Some(catalog::LiveSubset::Mixed(vec![1]));
        assert!(!watch.can_defer_publication());
        let before = watch.rows[0].clone();
        let requests = Default::default();
        watch.publish_walk_rows(vec![row(1, "busy")], &requests);
        assert_eq!(watch.revision, 8);
        watch.publish_walk_rows(vec![row(2, "busy")], &requests);
        assert!(sink.shows("\"activity\":\"busy\""));
        assert_eq!(watch.rows[0], before);
        assert_eq!((watch.revision, watch.source_revision, watch.journal_max), (9, 51, 72));
        let now = Instant::now();
        watch.full_observed_at = Some(now - FULL);
        watch.finish_catalog_pulse(now, None, BTreeSet::new());
        assert!(matches!(watch.probe_due, Some(Probe::All)));
        assert!(watch.listing_due.is_some());
        let mut stopped = row(2, "idle");
        stopped["state"] = json!("stopped");
        assert!(watch.apply_refresh(vec![stopped], &requests));
        assert!(watch.sample_targets().is_none());
    });
}

#[test]
fn publish_during_walk_then_resample_conflicts_by_run_not_position() {
    held_walk(|watch, sink| {
        assert!(watch.walk_rows_ready());
        let requests = Default::default();
        watch.publish_walk_rows(vec![row(2, "idle"), row(1, "busy")], &requests);
        assert!(sink.shows("\"activity\":\"busy\""));
        assert_eq!(
            (watch.revision, watch.source_revision, watch.journal_max),
            (9, 51, 72)
        );
        assert!(watch.catalog_job == Some(CatalogJob::List));
        watch.publish_walk_rows(vec![row(1, "busy"), row(2, "idle")], &requests);
        assert_eq!(watch.revision, 9);
        let mut replacement = listing(vec![row(2, "idle"), row(1, "idle")]);
        let conflicts =
            |l: &Listing| l.conflicts(&watch.walk_live.exposed, &watch.slots, &watch.digests);
        let keys = conflicts(&replacement);
        assert_eq!(keys, BTreeSet::from([catalog::key(&row(1, "busy"))]));
        assert!(!replacement.merge_live(&keys, observed(vec![row(2, "busy")])));
        assert!(replacement.merge_live(&keys, observed(vec![row(1, "busy")])));
        assert!(conflicts(&replacement).is_empty());
        assert!(catalog::diff(&watch.sent, &replacement.rows, &replacement.digests).is_empty());
        // Removal, another run under the same name and a saved transition
        // belong to the full listing. An interim sample cannot resurrect them.
        assert!(conflicts(&listing(vec![row(2, "idle")])).is_empty());
        let mut next = row(1, "idle");
        next["run_id"] = json!("next-run");
        assert!(conflicts(&listing(vec![next])).is_empty());
        let mut stopped = row(1, "idle");
        stopped["state"] = json!("stopped");
        assert!(conflicts(&listing(vec![stopped])).is_empty());
    })
}

#[test]
fn reject_the_whole_sample_on_identity_change_and_drop_late_results() {
    held_walk(|watch, _| {
        for field in [
            "name",
            "run_id",
            "session_id",
            "conversation_id",
            "state",
            "parent",
        ] {
            let mut changed = row(2, "busy");
            changed[field] = json!("replacement");
            watch.publish_walk_rows(vec![row(1, "busy"), changed], &Default::default());
        }
        watch.publish_walk_rows(vec![row(1, "busy")], &Default::default());
        watch.publish_walk_rows(vec![row(1, "busy"), row(1, "busy")], &Default::default());
        watch.walk_live.reading = watch.listed_at;
        watch.listed_at = Some(watch.listed_at.unwrap() + PULSE);
        watch.walk_live.begin();
        watch.finish_walk_rows(observed(vec![row(1, "busy"), row(2, "busy")]));
        assert!(watch.walk_live.reading.is_none());
        assert!(watch.walk_live.exposed.is_empty());
        assert_eq!(watch.revision, 8);
        assert_eq!(watch.rows[0].1["activity"], "idle");
        watch.catalog_resync = true;
        assert!(!watch.walk_rows_ready());
        watch.catalog_resync = false;
        watch.snapshot_page = Some((1, 1));
        assert!(!watch.walk_rows_ready());
        watch.snapshot_page = None;
        watch.walk_live.window = Window::Confirming;
        assert!(!watch.walk_rows_ready());
        watch.walk_live.window = Window::Retry;
        watch.walk_live.begin();
        assert!(!watch.walk_rows_ready());
        watch.walk_live.begin();
        assert!(watch.walk_rows_ready());
    })
}

#[test]
fn preserve_full_parent_decoration_only_for_unchanged_links_and_liveness() {
    held_walk(|watch, _| {
        watch.parents = true;
        Arc::get_mut(&mut watch.rows).unwrap()[0].1["parent"] =
            json!({"session_id":"other","state":"live"});
        let mut child = row(1, "busy");
        child["parent"] = json!({"session_id":"other","state":"missing"});
        let mut exited = row(2, "idle");
        exited["process_state"] = json!("exited");
        watch.publish_walk_rows(vec![child.clone(), exited], &Default::default());
        assert_eq!(watch.revision, 8);
        watch.publish_walk_rows(vec![child, row(2, "idle")], &Default::default());
        assert_eq!(watch.rows[0].1["parent"]["state"], "live");
        assert_eq!(watch.revision, 9);
    })
}
