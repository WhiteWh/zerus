use super::*;

#[test]
fn only_distinct_keys_can_extend_an_initial_wait_once() {
    let start = Instant::now();
    let at = |ms| start + Duration::from_millis(ms);
    let key = |n| Key(format!("bindings/{n:064x}.json"));
    let mut wait = BindingWait::Idle;
    for ms in (0..=240).step_by(60) {
        assert_eq!(wait.observe(key(1), at(ms)), at(ms + 70));
    }
    assert_eq!(wait.observe(key(1), at(300)), at(320));
    assert_eq!(wait.observe(key(2), at(301)), at(371));
    for ms in (360..=540).step_by(60) {
        assert_eq!(wait.observe(key(ms), at(ms)), at(ms + 70));
    }
    assert_eq!(wait.observe(key(3), at(600)), at(640));
    assert_eq!(wait.observe(key(4), at(650)), at(640));

    let mut expired = BindingWait::Idle;
    expired.observe(key(1), start);
    assert_eq!(expired.observe(key(2), at(320)), at(320));
    let mut continuation = BindingWait::Fixed(at(200));
    for ms in [0, 60, 120, 180] {
        assert_eq!(
            continuation.observe(key(ms), at(ms)),
            at((ms + 70).min(200))
        );
    }
}

#[test]
fn ignored_cache_paths_preserve_loss_markers_and_nearby_sources() {
    let root = Path::new("/state");
    for name in [
        "process-index/coverage-lost.json",
        "listing-metadata/writer.lock",
        "events.sqlite3",
        "events.sqlite3-wal",
        "events.sqlite3-shm",
        "events.sqlite3-journal",
    ] {
        let path = root.join(name);
        assert!(auxiliary(root, &path, EVENT_CREATED));
        for flag in [
            EVENT_MUST_SCAN,
            EVENT_USER_DROPPED,
            EVENT_KERNEL_DROPPED,
            EVENT_IDS_WRAPPED,
            EVENT_ROOT_CHANGED,
            EVENT_MOUNT,
            EVENT_UNMOUNT,
        ] {
            assert!(!auxiliary(root, &path, flag | EVENT_CREATED));
        }
    }
    let marker = root
        .join("listing-metadata")
        .join(Directory::LISTING_BARRIER);
    assert!(!auxiliary(root, &marker, EVENT_RENAMED));
    for name in [
        "",
        "sessions",
        "bindings",
        "labels/changed",
        "renames/change",
        "name_routes",
        "process-index-other",
        "events.sqlite3-wal.json",
        "opencode/bindings/events.sqlite3.json",
        "/elsewhere/events.sqlite3",
    ] {
        assert!(!auxiliary(root, &root.join(name), EVENT_RENAMED));
    }
}

fn scratch() -> tempfile::TempDir {
    // Darwin may spell TMPDIR through /var, a link to /private/var. The
    // descriptor walk and FSEvents must use the same canonical spelling.
    tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap()
}

fn collect(feed: &mut Changes, limit: usize, expected: usize) -> BTreeSet<String> {
    let mut keys = BTreeSet::new();
    let until = Instant::now() + Duration::from_secs(5);
    while Instant::now() < until {
        let batch = feed.drain(limit).unwrap();
        assert!(batch.entries <= limit && !batch.restart);
        keys.extend(batch.keys.into_iter().map(|key| key.0));
        if batch.caught_up && keys.len() == expected {
            return keys;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    let queued = feed.state.lock().unwrap().events.len();
    panic!(
        "native feed did not deliver {expected} sources through its barrier; got {}; after={} pending={:?} queued={queued} started={:?}",
        keys.len(),
        feed.after,
        feed.pending,
        feed.barrier_started
    );
}

#[test]
fn actual_directory_events_are_bounded_candidates_through_the_delivery_barrier() {
    let root = scratch();
    fs::create_dir(root.path().join("bindings")).unwrap();
    let mut feed = Changes::new(root.path()).unwrap().unwrap();
    for n in 0..32 {
        fs::write(
            root.path()
                .join("bindings")
                .join(format!("{:064x}.json", n)),
            b"the hint never reads this body",
        )
        .unwrap();
    }
    feed.wait_for_activity();
    let keys = collect(&mut feed, 3, 32);
    assert_eq!(keys.len(), 32);
    assert!(feed.state.lock().unwrap().events.len() <= QUEUE_EVENTS);
    assert!(feed.drain(3).unwrap().caught_up);
}

#[test]
fn quiet_checks_never_consume_controls_or_bypass_a_barrier() {
    let root = scratch();
    let mut feed = Changes::new(root.path()).unwrap().unwrap();
    assert!(!feed.quiet());
    collect(&mut feed, 256, 0);
    assert!(feed.quiet());
    feed.barrier_started = Some(Instant::now());
    assert!(!feed.quiet());
    feed.barrier_started = None;
    feed.inject_at(&root.path().join("renames/change"), 0);
    assert!(!feed.quiet());
    let batch = feed.drain(256).unwrap();
    assert!(batch.rename && batch.restart);
    feed.state.lock().unwrap().restart = true;
    assert!(!feed.quiet());
    assert!(feed.drain(256).unwrap().restart);
}

#[test]
fn a_stale_sentinel_cannot_complete_a_later_barrier() {
    let root = scratch();
    let mut feed = Changes::new(root.path()).unwrap().unwrap();
    let marker = feed.marker.clone();
    feed.after = 100;
    feed.pending.insert(marker.clone());
    feed.barrier_started = Some(Instant::now());
    for (id, complete) in [(100, false), (101, true)] {
        feed.state.lock().unwrap().events.push_back(RawEvent {
            id,
            path: marker.clone(),
            flags: 0x11800,
        });
        assert_eq!(feed.drain(256).unwrap().caught_up, complete);
    }
}

#[test]
fn every_native_loss_or_queue_overflow_requires_a_new_census() {
    for flags in [
        EVENT_MUST_SCAN,
        EVENT_USER_DROPPED,
        EVENT_KERNEL_DROPPED,
        EVENT_ROOT_CHANGED,
        EVENT_UNMOUNT,
    ] {
        let root = scratch();
        let mut feed = Changes::new(root.path()).unwrap().unwrap();
        feed.inject(flags);
        feed.wait_for_activity();
        assert!(!feed.quiet());
        let batch = feed.drain(256).unwrap();
        assert!(
            batch.restart && !batch.caught_up,
            "loss flag {flags} claimed coverage"
        );
    }
    let root = scratch();
    let mut feed = Changes::new(root.path()).unwrap().unwrap();
    for _ in 0..300 {
        feed.inject(0);
    }
    feed.wait_for_activity();
    let batch = feed.drain(256).unwrap();
    assert!(batch.restart && !batch.caught_up);
    assert!(feed.state.lock().unwrap().events.len() <= QUEUE_EVENTS);
}

#[test]
fn the_delivery_barrier_never_creates_absent_namespaces() {
    let root = scratch();
    fs::create_dir(root.path().join("bindings")).unwrap();
    let mut feed = Changes::new(root.path()).unwrap().unwrap();
    let absent: Vec<_> = feed
        .namespaces
        .iter()
        .filter(|path| !feed.existing_namespaces.contains_key(*path))
        .cloned()
        .collect();
    assert!(!absent.is_empty());
    feed.drain(256).unwrap();
    for path in absent {
        assert!(!path.exists(), "barrier created {}", path.display());
    }
}

#[test]
fn existing_namespace_creation_notifications_do_not_force_a_census() {
    let root = scratch();
    let bindings = root.path().join("bindings");
    fs::create_dir(&bindings).unwrap();
    let mut feed = Changes::new(root.path()).unwrap().unwrap();
    for path in [root.path(), bindings.as_path()] {
        feed.inject_at(path, 0x28100);
    }
    assert!(!feed.drain(256).unwrap().restart);
    feed.inject_at(&bindings, EVENT_REMOVED | EVENT_IS_DIR);
    assert!(feed.drain(256).unwrap().restart);
}

#[test]
fn a_new_namespace_never_continues_the_old_feed_coverage() {
    let root = scratch();
    let mut feed = Changes::new(root.path()).unwrap().unwrap();
    fs::create_dir(root.path().join("sessions")).unwrap();
    let until = Instant::now() + Duration::from_secs(5);
    while Instant::now() < until {
        let batch = feed.drain(256).unwrap();
        if batch.restart {
            assert!(!batch.caught_up);
            return;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    panic!("new native namespace did not invalidate the old feed");
}

#[test]
fn a_replaced_namespace_cannot_receive_an_outstanding_barrier() {
    let root = scratch();
    let bindings = root.path().join("bindings");
    fs::create_dir(&bindings).unwrap();
    let mut feed = Changes::new(root.path()).unwrap().unwrap();
    fs::rename(&bindings, root.path().join("saved")).unwrap();
    fs::create_dir(&bindings).unwrap();
    assert!(feed.start_barrier().is_err());
    assert!(!bindings.join(Directory::LISTING_BARRIER).exists());
}

#[test]
fn namespace_moves_and_rename_controls_restart_the_feed() {
    let root = scratch();
    for (name, flags, rename) in [
        ("bindings", EVENT_RENAMED | EVENT_IS_DIR, false),
        ("renames/request.json", EVENT_CREATED, true),
    ] {
        let mut feed = Changes::new(root.path()).unwrap().unwrap();
        feed.inject_at(&root.path().join(name), flags);
        let batch = feed.drain(256).unwrap();
        assert!(batch.restart && !batch.caught_up);
        assert_eq!(batch.rename, rename);
    }
}

#[test]
fn macos_qualification_uses_the_native_consumer() {
    let root = scratch();
    assert!(super::super::qualified());
    assert!(super::super::Changes::new(root.path()).unwrap().is_some());
}

#[test]
fn a_legacy_addition_after_a_known_write_is_still_a_candidate() {
    let root = scratch();
    fs::create_dir(root.path().join("bindings")).unwrap();
    let first = root
        .path()
        .join("bindings")
        .join(format!("{:064x}.json", 1));
    let second = root
        .path()
        .join("bindings")
        .join(format!("{:064x}.json", 2));
    let mut feed = Changes::new(root.path()).unwrap().unwrap();
    fs::write(&first, b"known rewrite").unwrap();
    let initial = collect(&mut feed, 8, 1);
    assert!(initial.contains(&format!(
        "bindings/{}",
        first.file_name().unwrap().to_str().unwrap()
    )));
    fs::write(&second, b"unpublished legacy addition").unwrap();
    let added = collect(&mut feed, 8, 1);
    assert!(added.contains(&format!(
        "bindings/{}",
        second.file_name().unwrap().to_str().unwrap()
    )));
}

#[test]
fn native_stream_and_callback_queue_release_survive_repeated_recreation() {
    let root = scratch();
    for _ in 0..256 {
        let feed = Changes::new(root.path()).unwrap().unwrap();
        feed.inject(0);
        drop(feed);
    }
}
