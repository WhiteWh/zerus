use super::*;

fn damaged_path(root: &Path) -> PathBuf {
    root.join(format!(
        "{}.json",
        storage::label_key("claude/example/damaged")
    ))
}

#[test]
fn a_stable_invalid_json_binding_is_display_only_and_does_not_hide_healthy_rows() {
    let root = fixture();
    let healthy = path(root.path());
    storage::atomic(&healthy, &record().to_string()).unwrap();
    let damaged = damaged_path(root.path());
    storage::atomic(&damaged, "{\"damaged\":").unwrap();
    let original = (fs::read(&healthy).unwrap(), fs::read(&damaged).unwrap());
    assert!(
        repair_to_end(root.path()).complete,
        "known malformed bytes are not unknown coverage"
    );
    let store = Store::open(root.path()).unwrap();
    let page = store.page(None).unwrap();
    assert!(page.fresh);
    assert_eq!(page.rows.len(), 2);
    assert_eq!(
        page.rows
            .iter()
            .filter(|(_, seed)| seed["record"]["name"] == "codex/example/one")
            .count(),
        1
    );
    let issues: Vec<_> = page
        .rows
        .iter()
        .filter_map(|(_, seed)| seed.get("damaged"))
        .collect();
    assert_eq!(
        issues,
        vec![&json!({"file":damaged.file_name().unwrap().to_str().unwrap(),"code":"invalid_json"})]
    );
    assert_eq!(
        (fs::read(healthy).unwrap(), fs::read(damaged).unwrap()),
        original
    );
}

#[test]
fn replacing_even_byte_identical_damaged_data_invalidates_the_display_cut() {
    let root = fixture();
    let damaged = damaged_path(root.path());
    storage::atomic(&damaged, "{\"damaged\":").unwrap();
    assert!(repair_to_end(root.path()).complete);
    assert!(Store::open(root.path()).unwrap().page(None).unwrap().fresh);
    let replacement = root.path().join("replacement.tmp");
    storage::atomic(&replacement, "{\"damaged\":").unwrap();
    fs::rename(replacement, &damaged).unwrap();
    assert!(
        !Store::open(root.path()).unwrap().page(None).unwrap().fresh,
        "a damaged display row must not borrow another file object's stamp"
    );
}

#[test]
fn unsupported_valid_json_is_still_unknown_instead_of_a_malformed_display_row() {
    let root = fixture();
    storage::atomic(&damaged_path(root.path()), "{\"version\":9000}").unwrap();
    assert!(!repair_to_end(root.path()).complete);
    assert!(Store::open(root.path()).unwrap().page(None).is_err());
}

#[test]
fn a_damaged_legacy_binding_with_a_route_never_completes_even_from_cached_diagnostics() {
    for namespace in ["", "bindings"] {
        let root = fixture();
        let bad = root
            .path()
            .join(namespace)
            .join(damaged_path(root.path()).file_name().unwrap());
        storage::atomic(&bad, "{\"damaged\":").unwrap();
        assert!(repair_to_end(root.path()).complete);
        let route = root
            .path()
            .join("name_routes")
            .join(bad.file_name().unwrap());
        storage::atomic(&route, "{\"unresolved\":").unwrap();
        assert!(
            Store::open(root.path()).unwrap().page(None).is_err(),
            "an existing diagnostic must recheck route absence at read time"
        );
        assert!(
            !repair_to_end(root.path()).complete,
            "cached {namespace:?} damage bypassed its unresolved route"
        );
        assert!(Store::open(root.path()).unwrap().page(None).is_err());
        let original = fs::read(&bad).unwrap();
        fs::remove_file(&route).unwrap();
        fs::create_dir(&route).unwrap();
        assert!(
            !repair_to_end(root.path()).complete,
            "an unreadable route object is not absence"
        );
        fs::remove_dir(&route).unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(root.path().join("missing-route"), &route).unwrap();
            assert!(
                !repair_to_end(root.path()).complete,
                "a dangling route link is not absence"
            );
            fs::remove_file(&route).unwrap();
        }
        assert!(repair_to_end(root.path()).complete);
        assert_eq!(fs::read(bad).unwrap(), original);
    }
}

#[test]
#[cfg(target_os = "linux")]
fn damaged_display_evidence_cannot_decode_as_a_binding_or_drive_reconciliation() {
    let root = fixture();
    let bad = damaged_path(root.path());
    storage::atomic(&bad, "{\"damaged\":").unwrap();
    assert!(repair_to_end(root.path()).complete);
    let key = Key::at(root.path(), &bad).unwrap();
    let encoded = damage::encode(&key).unwrap();
    assert!(model::display_decode(&key, &encoded).is_ok());
    assert!(Seed::decode(&key, &encoded).is_err());
    let original = fs::read(&bad).unwrap();
    let mut background = None;
    assert!((0..128).any(|_| repair::background_for(
        root.path(),
        store::Index::Certified,
        &mut background
    )
    .unwrap()
    .complete));
    let page = pages::Reader::open_index(root.path(), store::Index::Certified)
        .unwrap()
        .revisions(0, None)
        .unwrap();
    let changed = page
        .items
        .iter()
        .find(|item| item.source == key.0)
        .unwrap();
    assert!(!changed.tombstone && changed.stamp.is_some());
    assert_eq!(
        changed.value.as_ref().unwrap()["damaged"]["file"],
        key.0.as_str()
    );
    assert!(changed.value.as_ref().unwrap().get("record").is_none());
    let mut worker = reconcile::Reconcile::default();
    worker.step(root.path()).unwrap();
    assert_eq!(fs::read(bad).unwrap(), original);
}

#[test]
fn canonical_display_diagnostics_require_an_unchanged_object_and_complete_census() {
    let root = fixture();
    let bad = damaged_path(root.path());
    storage::atomic(&bad, "{\"damaged\":").unwrap();
    let key = Path::new(bad.file_name().unwrap());
    let capture =
        || damage::Capture::new(root.path(), Instant::now() + Duration::from_secs(2)).unwrap();
    let mut observed = capture();
    observed.begin_records().unwrap();
    observed.observe(key).unwrap();
    observed.end_records().unwrap();
    let mut body = json!({"sessions":[record()]});
    observed.attach(&mut body).unwrap();
    assert_eq!(body["sessions"], json!([record()]));
    assert_eq!(body["session_issues"][0]["file"], key.to_str().unwrap());
    let route = root.path().join("name_routes").join(key);
    storage::atomic(&route, "{\"unresolved\":").unwrap();
    assert!(observed.attach(&mut json!({})).is_err());
    let mut routed = capture();
    routed.begin_records().unwrap();
    assert!(routed.observe(key).is_err());
    fs::remove_file(route).unwrap();
    let replacement = root.path().join("replacement.tmp");
    storage::atomic(&replacement, "{\"damaged\":").unwrap();
    fs::rename(replacement, &bad).unwrap();
    assert!(observed.attach(&mut json!({})).is_err());

    let mut gap = capture();
    gap.begin_records().unwrap();
    gap.observe(key).unwrap();
    storage::atomic(&path(root.path()), &record().to_string()).unwrap();
    assert!(gap.end_records().is_err());
    assert!(gap.attach(&mut json!({})).is_err());

    let mut unknown = capture();
    unknown.begin_records().unwrap();
    fs::remove_file(&bad).unwrap();
    fs::create_dir(&bad).unwrap();
    assert!(
        unknown.observe(key).is_err(),
        "unknown I/O is never a damaged display row"
    );
}
