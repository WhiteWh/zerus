use super::*;

fn park(store: Store) -> store::CensusPager {
    let files = store.census_files().unwrap();
    store.park_census(&files).unwrap()
}

#[test]
fn census_pager_reopens_the_gate_and_rejects_an_intervening_commit() {
    let root = fixture();
    let root = root.path();
    let index = store::Index::Certified;
    let store = Store::open_index(root, index).unwrap();
    // A connection-local value makes cache hits observable without
    // materializing any rows in the durable index.
    store.db.execute_batch("CREATE TEMP TABLE marker(value); INSERT INTO marker VALUES(1)").unwrap();
    let hit = |store: &Store| -> bool {
        store.db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_temp_schema WHERE name='marker')",
            [], |r| r.get(0)).unwrap()
    };
    let cached = park(store);
    let store = Store::open_for(root, index, false, Some(cached)).unwrap();
    assert!(hit(&store));
    assert_eq!(store.db.query_row("PRAGMA cache_size", [], |r| r.get::<_, i64>(0)).unwrap(), -8192);
    let cached = park(store);
    let other = Store::open_index(root, index).unwrap();
    assert_eq!(other.db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
    other.db.execute("UPDATE meta SET revision=71 WHERE id=1", []).unwrap();
    drop(other);
    let reopened = Store::open_for(root, index, false, Some(cached)).unwrap();
    assert!(!hit(&reopened));
    assert_eq!(reopened.db.query_row("SELECT revision FROM meta WHERE id=1", [], |r| r.get::<_, i64>(0)).unwrap(), 71);
    let before = reopened.census_files().unwrap();
    reopened.db.execute_batch("BEGIN IMMEDIATE").unwrap();
    assert!(reopened.park_census(&before).is_none());
    assert!(Store::open(root).unwrap().census_files().is_none());
}

#[test]
fn census_pager_never_bypasses_the_writer_gate_or_disable_marker() {
    let root = fixture();
    let root = root.path();
    let index = store::Index::Certified;
    let cache = || park(Store::open_index(root, index).unwrap());
    let cached = cache();
    let guard = Store::open(root).unwrap();
    let err = Store::open_for(root, index, false, Some(cached)).err().unwrap();
    assert!(err.is::<store::PublisherBusy>());
    drop(guard);
    let cached = cache();
    fs::write(root.join("listing-metadata/disabled"), b"1\n").unwrap();
    assert!(Store::open_for(root, index, false, Some(cached)).is_err());
}

#[test]
fn watch_checks_reopen_every_leaf_and_isolate_binding_folders() {
    let root = fixture();
    let store = Store::open(root.path()).unwrap();
    let name = format!("{}.json", storage::label_key("codex/example/one"));
    let mut stamps = Vec::new();
    for folder in storage::BINDING_DIRS {
        let parent = root.path().join(folder);
        fs::create_dir_all(&parent).unwrap();
        let file = if folder.ends_with("sessions") {
            parent.join("11111111-1111-4111-8111-111111111111.json")
        } else {
            parent.join(&name)
        };
        fs::write(&file, b"one").unwrap();
        let key = Key::at(root.path(), &file).unwrap();
        let stamp = store.source_stamp(&key).unwrap().unwrap();
        stamps.push((key.0, stamp));
    }

    let reader = pages::Reader::open_watch(store);
    let mut checks = reader.source_checks(true);
    for (source, stamp) in &stamps {
        checks.verify(source, stamp).unwrap();
    }
    let (source, stamp) = &stamps[0];
    checks.verify(source, stamp).unwrap();
    let file = root.path().join(source);
    fs::rename(&file, root.path().join("retired")).unwrap();
    fs::write(&file, b"two").unwrap();
    assert!(!checks.matches(source, stamp).unwrap());
    fs::remove_file(&file).unwrap();
    assert!(!checks.matches(source, stamp).unwrap());
    checks.finish().unwrap();

    std::os::unix::fs::symlink("retired", &file).unwrap();
    assert!(reader.source_checks(true).matches(source, stamp).is_err());
    assert!(reader.source_checks(true).matches("../bad.json", stamp).is_err());
}

#[test]
fn watch_checks_refuse_a_detached_parent_at_finish_and_folder_change() {
    for switch in [false, true] {
        let root = fixture();
        let store = Store::open(root.path()).unwrap();
        let parent = root.path().join("bindings");
        fs::create_dir_all(&parent).unwrap();
        let file = path(&parent);
        fs::write(&file, b"original").unwrap();
        let key = Key::at(root.path(), &file).unwrap();
        let stamp = store.source_stamp(&key).unwrap().unwrap();
        let reader = pages::Reader::open_watch(store);
        let mut checks = reader.source_checks(true);
        checks.verify(&key.0, &stamp).unwrap();
        fs::rename(&parent, root.path().join("detached")).unwrap();
        fs::create_dir(&parent).unwrap();
        fs::write(&file, b"replacement").unwrap();
        let error = if switch {
            checks.matches(key.0.strip_prefix("bindings/").unwrap(), &stamp).unwrap_err()
        } else {
            checks.finish().unwrap_err()
        };
        assert!(matches!(error.downcast_ref(), Some(PublicationPending::ListingDirectoryStamp(_))));
    }
}

#[test]
#[cfg(target_os = "linux")]
fn rename_staging_preserves_only_the_pinned_read_until_publication() {
    let root = fixture();
    let root = root.path();
    let index = store::Index::Certified;
    drop(Store::open(root).unwrap());
    let mut work = None;
    let mut step = || repair::background_for(root, index, &mut work).unwrap();
    let cut = (0..128).find_map(|_| step().published_cut).unwrap();
    let reader = pages::Reader::open_index(root, index).unwrap();
    let page = reader.page(None).unwrap();
    assert!(page.fresh);

    let guard = storage::lock(Some(&root.join(".lock"))).unwrap();
    let folder = root.join("renames");
    let temp = tempfile::Builder::new()
        .prefix(storage::ATOMIC_PREFIX)
        .tempfile_in(&folder)
        .unwrap();
    // The worker can drain IN_CREATE even before the first byte.
    assert!(step().entries > 0);
    let transaction = json!({
        "version": 1, "old": "claude/a", "new": "claude/b", "listing_epoch": cut.epoch
    });
    fs::write(temp.path(), transaction.to_string()).unwrap();
    step();
    assert!(repair::rename_writer_active(root).unwrap().is_none());
    assert!(!reader.page(None).unwrap().fresh);

    let journal = folder.join(format!("{}.json", uuid::Uuid::new_v4()));
    temp.persist(&journal).unwrap();
    step();
    let pending = repair::rename_writer_active(root).unwrap().unwrap();
    assert!(reader.unchanged_during_rename(&page, &pending.epoch).unwrap());
    drop(guard);
    step();
    assert!(repair::rename_writer_active(root).unwrap().is_none());
    assert!(!reader.unchanged_during_rename(&page, &pending.epoch).unwrap());
    fs::remove_file(journal).unwrap();
    assert!((0..128).any(|_| step().published_cut.is_some()));
}

#[test]
#[cfg(target_os = "linux")]
fn a_busy_shared_read_rechecks_the_same_pinned_rename_only() {
    let root = fixture();
    let root = root.path();
    let index = store::Index::Certified;
    drop(Store::open(root).unwrap());
    let mut work = None;
    let cut = (0..128)
        .find_map(|_| repair::background_for(root, index, &mut work).unwrap().published_cut)
        .unwrap();
    let reader = pages::Reader::open_index(root, index).unwrap();
    let page = reader.page(None).unwrap();
    assert!(page.fresh);
    let guard = storage::lock(Some(&root.join(".lock"))).unwrap();
    let journal = root.join("renames").join(format!("{}.json", uuid::Uuid::new_v4()));
    let record = json!({
        "version": 1, "old": "claude/a", "new": "claude/b", "listing_epoch": cut.epoch
    });
    storage::atomic(&journal, &record.to_string()).unwrap();

    let block = || {
        let db = Connection::open(root.join("listing-metadata/index.sqlite3")).unwrap();
        db.execute_batch("PRAGMA locking_mode=EXCLUSIVE; BEGIN EXCLUSIVE").unwrap();
        db
    };
    let deadline = || Instant::now() + Duration::from_secs(2);
    let check = |epoch: &str| reader.unchanged_during_rename(&page, epoch);
    let mut blocked = Some(block());
    let mut attempts = 0;
    assert!(listing::confirm_rename(root, deadline(), |epoch| {
        attempts += 1;
        let result = check(epoch);
        if let Some(db) = blocked.take() {
            assert!(result.as_ref().is_err_and(sqlite_busy));
            drop(db);
        }
        result
    }).unwrap());
    assert_eq!(attempts, 2);

    let blocked = block();
    assert!(!listing::confirm_rename(root, deadline(), check).unwrap());
    drop(blocked);
    assert!(!listing::confirm_rename(root, Instant::now(), |_| panic!("expired")).unwrap());
    assert!(!listing::confirm_rename(root, deadline(), |epoch| {
        let result = check(epoch)?;
        assert!(result);
        // Even an identical transaction on a replacement inode is a new writer.
        storage::atomic(&journal, &record.to_string()).unwrap();
        Ok(result)
    }).unwrap());
    drop(guard);
    assert!(!listing::confirm_rename(root, deadline(), |_| panic!("abandoned")).unwrap());
}

#[test]
#[cfg(target_os = "linux")]
fn rename_staging_cannot_cover_a_replacement_an_extra_entry_or_an_abandoned_write() {
    for interruption in ["replacement", "extra", "abandoned", "other control"] {
        let root = fixture();
        let root = root.path();
        fs::create_dir_all(root.join("labels")).unwrap();
        let index = store::Index::Certified;
        drop(Store::open(root).unwrap());
        let mut work = None;
        let mut step = || repair::background_for(root, index, &mut work).unwrap();
        let cut = (0..128).find_map(|_| step().published_cut).unwrap();
        let reader = pages::Reader::open_index(root, index).unwrap();
        let page = reader.page(None).unwrap();
        let guard = storage::lock(Some(&root.join(".lock"))).unwrap();
        let folder = root.join("renames");
        let temp = tempfile::Builder::new()
            .prefix(storage::ATOMIC_PREFIX)
            .tempfile_in(&folder)
            .unwrap();
        assert!(step().entries > 0);
        match interruption {
            "replacement" => {
                let path = folder.join(format!("{}.json", uuid::Uuid::new_v4()));
                let transaction = json!({
                    "version": 1, "old": "claude/a", "new": "claude/b", "listing_epoch": cut.epoch
                });
                fs::write(path, transaction.to_string()).unwrap();
                drop(temp);
                assert!(repair::rename_writer_active(root).unwrap().is_some());
            }
            "extra" => fs::write(folder.join("extra"), []).unwrap(),
            "abandoned" => drop(guard),
            _ => fs::write(root.join("labels/changed"), []).unwrap(),
        }
        assert!((0..16).any(|_| !step().complete), "{interruption}");
        assert!(!reader.unchanged_during_rename(&page, &cut.epoch).unwrap(), "{interruption}");
    }
}

#[test]
#[cfg(target_os = "linux")]
fn resident_repair_rebuilds_an_in_place_rollback_to_the_retained_cut() {
    let root = fixture();
    let root = root.path();
    let index = store::Index::Certified;
    drop(Store::open(root).unwrap());
    let mut work = None;
    let publish = |work: &mut Option<repair::Background>| {
        (0..256)
            .find_map(|_| {
                repair::background_for(root, index, work)
                    .unwrap()
                    .published_cut
            })
            .expect("resident worker did not certify")
    };
    let page = || {
        pages::Reader::open_index(root, index)
            .unwrap()
            .page(None)
            .unwrap()
    };
    let checkpoint = || {
        let store = Store::open_index(root, index).unwrap();
        let busy: i64 = store
            .db
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))
            .unwrap();
        assert_eq!(busy, 0);
    };

    let older = publish(&mut work);
    assert!(page().rows.is_empty());
    let database = root.join("listing-metadata/certified/index.sqlite3");
    checkpoint();
    let backup = fs::read(&database).unwrap();

    let source = path(root);
    let mut occupant = record();
    occupant["paused"] = json!(true);
    write_at(root, &source, &occupant, |publication| {
        storage::atomic_observed(&source, &occupant.to_string(), publication)
    })
    .unwrap();
    let applied = publish(&mut work);
    assert_eq!(
        (applied.database, &applied.epoch),
        (older.database, &older.epoch)
    );
    assert!(applied.generation > older.generation);
    let current = page();
    assert!(current.fresh);
    assert_eq!(current.rows.len(), 1);
    let store = Store::read_listing(root, index).unwrap();
    assert!(
        store.matches_certificate(&older),
        "the previous cut must still be certified"
    );
    let (dirs, gap): (String, String) = store
        .db
        .query_row(
            "SELECT dirs,gap FROM generations WHERE generation=?1",
            [applied.generation],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    drop(store);

    // Both worker steps are explicit. Restore the original SQLite image into
    // the same file while the resident feed still describes the applied cut.
    checkpoint();
    fs::write(&database, backup).unwrap();
    let store = Store::open_index(root, index).unwrap();
    store
        .db
        .execute(
            "UPDATE generations SET dirs=?1,gap=?2 WHERE generation=?3",
            params![dirs, gap, older.generation],
        )
        .unwrap();
    assert_eq!(store.active_cut().unwrap(), Some(older));
    drop(store);
    assert!(
        !page().fresh,
        "the current Shared fence must refuse the rollback"
    );

    let recovered = publish(&mut work);
    let current = page();
    assert!(current.fresh, "the recovered roster must be certified");
    let key = Key::at(root, &source).unwrap();
    assert_eq!(
        current.rows.len(),
        1,
        "certified rollback recovery omitted the saved occupant"
    );
    assert_eq!(current.rows[0].0, key.0);
    assert_ne!(recovered.epoch, applied.epoch);
    assert!(Store::read_listing(root, index).unwrap().covers(&recovered));
}

#[test]
#[cfg(target_os = "linux")]
fn certified_reads_refuse_a_shared_write_before_the_native_record_changes() {
    let root = fixture();
    let source = path(root.path());
    let mut value = record();
    storage::atomic(&source, &value.to_string()).unwrap();
    let saved = fs::read(&source).unwrap();
    drop(Store::open(root.path()).unwrap());
    let mut work = None;
    let index = store::Index::Certified;
    let rebuild = |work: &mut Option<repair::Background>| {
        assert!((0..128).any(|_| repair::background_for(root.path(), index, work)
            .unwrap()
            .complete));
    };
    let page = || {
        pages::Reader::open_index(root.path(), index)
            .unwrap()
            .page(None)
            .unwrap()
    };
    rebuild(&mut work);
    assert!(page().fresh);

    value["prompt"] = json!("Updated by the real publisher");
    write_at(root.path(), &source, &value, |publication| {
        assert!(publication.is_some());
        assert_eq!(fs::read(&source).unwrap(), saved);
        assert!(!page().fresh, "a shared reservation remained publicly fresh");
        let blocked = repair::background_for(root.path(), index, &mut work).unwrap();
        assert_eq!((blocked.entries, blocked.rows, blocked.bytes), (0, 0, 0));
        storage::atomic_observed(&source, &value.to_string(), publication)
    })
    .unwrap();
    assert!(!page().fresh, "a settled write reused the previous certificate");
    rebuild(&mut work);
    let updated = page();
    assert!(updated.fresh);
    assert_eq!(updated.rows.len(), 1);
}

#[test]
#[ignore = "private two-process reader fixture"]
fn pinned_reader_fixture() {
    let Ok(root) = std::env::var("ZERUS_PINNED_READER_FIXTURE") else {
        return;
    };
    let root = PathBuf::from(root);
    let reader = pages::Reader::open_index(&root, store::Index::Certified).unwrap();
    let first = reader.page(None).unwrap();
    let next = first.next.expect("control requires a pinned later page");
    reader.page(Some(&next)).unwrap();
}

#[test]
#[cfg(target_os = "linux")]
fn pinned_reader_survives_worker_close_at_deterministic_reopen_gaps() {
    for point in ["reopened", "closed"] {
        let root = fixture();
        let source = path(root.path());
        let mut value = record();
        storage::atomic(&source, &value.to_string()).unwrap();
        for n in 0..256 {
            let mut initial = record();
            initial["name"] = json!(format!("codex/example/initial-{n}"));
            storage::atomic(
                &root.path().join(format!(
                    "{}.json",
                    storage::label_key(string(&initial, "name"))
                )),
                &initial.to_string(),
            )
            .unwrap();
        }
        drop(Store::open(root.path()).unwrap());
        let mut work = None;
        assert!((0..128).any(|_| {
            repair::background_for(root.path(), store::Index::Certified, &mut work)
                .unwrap()
                .complete
        }));
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        child
            .args([
                "--exact",
                "state::listing_metadata::tests::readers::pinned_reader_fixture",
                "--ignored",
                "--test-threads=1",
            ])
            .env("ZERUS_PINNED_READER_FIXTURE", root.path())
            .env("ZERUS_LISTING_PAUSE_POINT", point)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        for (key, _) in std::env::vars_os() {
            if key.to_string_lossy().starts_with("HGS_") {
                child.env_remove(key);
            }
        }
        let mut child = child.spawn().unwrap();
        let marker = root.path().join(format!("reader-{point}"));
        for _ in 0..2000 {
            if marker.exists() || child.try_wait().unwrap().is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        if !marker.exists() {
            let output = child.wait_with_output().unwrap();
            panic!(
                "reader did not reach {point}: {}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
        value["phase"] = json!("working");
        write_at(root.path(), &source, &value, |publication| {
            storage::atomic_observed(&source, &value.to_string(), publication)
        })
        .unwrap();
        for n in 0..256 {
            let mut added = record();
            added["name"] = json!(format!("codex/example/reopen-{n}"));
            storage::atomic(
                &root.path().join(format!(
                    "{}.json",
                    storage::label_key(string(&added, "name"))
                )),
                &added.to_string(),
            )
            .unwrap();
        }
        assert!((0..128).any(|_| {
            repair::background_for(root.path(), store::Index::Certified, &mut work)
                .unwrap()
                .complete
        }));
        for round in 0..4 {
            value["last_event_at"] = json!(round + 1);
            write_at(root.path(), &source, &value, |publication| {
                storage::atomic_observed(&source, &value.to_string(), publication)
            })
            .unwrap();
            assert!((0..128).any(|_| {
                repair::background_for(root.path(), store::Index::Certified, &mut work)
                    .unwrap()
                    .complete
            }));
        }
        let unlinked = !root
            .path()
            .join("listing-metadata/certified/index.sqlite3-wal")
            .exists();
        fs::write(root.path().join(format!("worker-{point}")), []).unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(!unlinked, "{point}: worker unlinked a live reader's WAL");
        assert!(
            output.status.success(),
            "{point}: worker unlinked WAL={unlinked}; {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn a_listing_reader_recovers_from_a_brief_exclusive_database_lock() {
    let root = fixture();
    drop(Store::open(root.path()).unwrap());
    let writer = Connection::open(root.path().join("listing-metadata/index.sqlite3")).unwrap();
    writer
        .execute_batch("PRAGMA journal_mode=DELETE; BEGIN EXCLUSIVE")
        .unwrap();
    let immediate = match Store::read(root.path()) {
        Err(error) => error,
        Ok(_) => panic!("SQLite admitted a reader through the exclusive lock"),
    };
    assert!(matches!(
        immediate.downcast_ref::<rusqlite::Error>(),
        Some(rusqlite::Error::SqliteFailure(error, _))
            if error.code == rusqlite::ErrorCode::DatabaseBusy
    ));
    let (start, waiting) = std::sync::mpsc::channel();
    let release = std::thread::spawn(move || {
        waiting.recv_timeout(Duration::from_secs(1)).unwrap();
        std::thread::sleep(Duration::from_millis(20));
        writer.execute_batch("ROLLBACK").unwrap();
    });
    start.send(()).unwrap();
    let reader = Store::read_listing(root.path(), store::Index::Shared);
    release.join().unwrap();
    let timeout: i64 = reader
        .expect("listing reader must survive a brief exclusive lock")
        .db
        .query_row("PRAGMA busy_timeout", [], |row| row.get(0))
        .unwrap();
    assert_eq!(timeout, 100);
}

#[test]
fn a_pinned_read_view_does_not_hold_the_publisher_gate() {
    let root = fixture();
    let selected = path(root.path());
    let mut value = record();
    value.as_object_mut().unwrap().remove("shell_jobs");
    storage::atomic(&selected, &value.to_string()).unwrap();
    assert!(repair_to_end(root.path()).complete);
    let reader = pages::Reader::open(root.path()).unwrap();
    assert!(reader.page(None).unwrap().fresh);
    value["phase"] = json!("working");
    write_at(root.path(), &selected, &value, |publication| {
        storage::atomic_observed(&selected, &value.to_string(), publication)
    })
    .unwrap();
    assert!(
        !root
            .path()
            .join("listing-metadata/coverage-lost.json")
            .exists(),
        "an ordinary page reader contended with its publisher"
    );
    let writer = Store::open(root.path()).unwrap();
    let pending: i64 = writer
        .db
        .query_row("SELECT count(*) FROM intents", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        pending, 0,
        "a page forced the canonical publisher to lose coverage"
    );
    assert!(
        !reader.page(None).unwrap().fresh,
        "an old pinned seed borrowed a later native version"
    );
}

#[test]
fn an_in_place_change_cannot_reuse_a_fresh_snapshot() {
    let root = fixture();
    let selected = path(root.path());
    let mut value = record();
    value.as_object_mut().unwrap().remove("shell_jobs");
    storage::atomic(&selected, &value.to_string()).unwrap();
    assert!(repair_to_end(root.path()).complete);
    let store = Store::open(root.path()).unwrap();
    assert!(store.page(None).unwrap().fresh);
    value["phase"] = json!("working");
    // Keep the directory generation intact: only the original file changes.
    fs::write(&selected, value.to_string()).unwrap();
    assert!(
        !store.page(None).unwrap().fresh,
        "a directory witness cannot certify a changed snapshot row"
    );
}

#[test]
#[cfg(target_os = "linux")]
fn ordinary_writes_between_slices_do_not_require_a_globally_quiet_pass() {
    let root = fixture();
    let mut current = record();
    current.as_object_mut().unwrap().remove("shell_jobs");
    for n in 0..384 {
        let mut value = current.clone();
        value["name"] = json!(format!("codex/example/member-{n}"));
        let selected = root.path().join(format!(
            "{}.json",
            storage::label_key(string(&value, "name"))
        ));
        storage::atomic(&selected, &value.to_string()).unwrap();
    }
    let selected = path(root.path());
    let publish = |value: &Value| {
        write_at(root.path(), &selected, value, |publication| {
            storage::atomic_observed(&selected, &value.to_string(), publication)
        })
        .unwrap();
    };
    publish(&current);
    assert!(repair_to_end(root.path()).complete);
    current["last_event_at"] = json!(1);
    publish(&current);
    let mut work = None;
    for tick in 0..128 {
        let stats = background_at(root.path(), &mut work).unwrap();
        assert!(stats.entries <= 256 && stats.rows <= 128 && stats.bytes <= 16 << 20);
        if stats.done && stats.complete {
            return;
        }
        current["last_event_at"] = json!(tick + 2);
        publish(&current);
    }
    panic!("continuous observed writes starved every complete display cut");
}

#[test]
fn a_pinned_reader_cannot_make_advisory_wal_growth_unbounded() {
    let root = fixture();
    let selected = path(root.path());
    let mut value = record();
    value.as_object_mut().unwrap().remove("shell_jobs");
    storage::atomic(&selected, &value.to_string()).unwrap();
    assert!(repair_to_end(root.path()).complete);
    let reader = pages::Reader::open(root.path()).unwrap();
    assert!(reader.page(None).unwrap().fresh);
    let store = Store::open(root.path()).unwrap();
    store
        .db
        .execute_batch("CREATE TABLE private_wal_pressure(body BLOB)")
        .unwrap();
    store
        .db
        .execute(
            "INSERT INTO private_wal_pressure VALUES(zeroblob(?1))",
            [65 << 20],
        )
        .unwrap();
    drop(store);
    assert!(
        fs::metadata(root.path().join("listing-metadata/index.sqlite3-wal"))
            .unwrap()
            .len()
            > 64 << 20
    );
    let outcome = Store::open(root.path());
    assert!(
        outcome.is_err(),
        "a pinned read transaction let advisory WAL grow without a quota"
    );
    assert!(outcome.err().unwrap().to_string().contains("WAL"));
    value["phase"] = json!("working");
    let mut calls = 0;
    let result: Result<()> = write_at(root.path(), &selected, &value, |publication| {
        calls += 1;
        storage::atomic_observed(&selected, &value.to_string(), publication)?;
        Err("original unknown outcome".into())
    });
    assert_eq!(result.unwrap_err(), "original unknown outcome");
    assert_eq!(calls, 1);
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(selected).unwrap()).unwrap()["phase"],
        "working"
    );
    let mut work = None;
    assert!(
        background_at(root.path(), &mut work).is_err(),
        "a pinned reader cannot be forced out by a quota checkpoint"
    );
    drop(reader);
    for _ in 0..128 {
        if background_at(root.path(), &mut work).unwrap().complete {
            assert_eq!(
                pages::Reader::open(root.path())
                    .unwrap()
                    .page(None)
                    .unwrap()
                    .rows[0]
                    .1["record"]["phase"],
                "working"
            );
            assert_eq!(
                calls, 1,
                "display repair replayed an unknown canonical write"
            );
            return;
        }
    }
    panic!("background WAL recovery did not resume after the reader released its pin");
}

#[test]
#[cfg(target_os = "linux")]
fn a_sqlite_failure_after_native_hints_forces_a_new_census() {
    let root = fixture();
    let selected = path(root.path());
    let mut value = record();
    value.as_object_mut().unwrap().remove("shell_jobs");
    storage::atomic(&selected, &value.to_string()).unwrap();
    let mut work = None;
    for _ in 0..128 {
        if background_at(root.path(), &mut work).unwrap().complete {
            break;
        }
    }
    let store = Store::open(root.path()).unwrap();
    assert!(store.page(None).unwrap().fresh);
    store.db.execute_batch("CREATE TRIGGER fail_hint BEFORE INSERT ON dirty BEGIN SELECT RAISE(FAIL,'Resource temporarily unavailable (os error 11): private consumed-event cut'); END;").unwrap();
    drop(store);
    value["phase"] = json!("working");
    storage::atomic(&selected, &value.to_string()).unwrap();
    assert!(background_at(root.path(), &mut work).is_err());
    assert!(
        work.is_none(),
        "consumed native events survived a rolled-back step"
    );
    let store = Store::open(root.path()).unwrap();
    store.db.execute_batch("DROP TRIGGER fail_hint").unwrap();
    drop(store);
    for _ in 0..128 {
        if background_at(root.path(), &mut work).unwrap().complete {
            let page = pages::Reader::open(root.path())
                .unwrap()
                .page(None)
                .unwrap();
            assert!(page.fresh);
            assert_eq!(page.rows[0].1["record"]["phase"], "working");
            return;
        }
    }
    panic!("a consumed-event SQL failure lost the only changed source");
}

#[test]
#[cfg(target_os = "linux")]
fn failed_cache_recovery_also_discards_consumed_native_state() {
    let root = fixture();
    let selected = path(root.path());
    let mut value = record();
    storage::atomic(&selected, &value.to_string()).unwrap();
    let mut work = None;
    for _ in 0..128 {
        if background_at(root.path(), &mut work).unwrap().complete {
            break;
        }
    }
    let store = Store::open(root.path()).unwrap();
    assert!(store.page(None).unwrap().fresh);
    // The resident idle drain consumes the actual replacement hint before the
    // missing snapshot table fails SQL. Recovery then fails on an invalid
    // private quarantine destination, outside worker::entry's extra reset.
    store.db.execute_batch("DROP TABLE snapshots").unwrap();
    drop(store);
    let invalid_backup = root.path().join("listing-metadata/retained-index.sqlite3");
    fs::create_dir(&invalid_backup).unwrap();
    value["phase"] = json!("working");
    storage::atomic(&selected, &value.to_string()).unwrap();
    let outcome = background_at(root.path(), &mut work);
    assert!(
        outcome.is_err(),
        "the injected recovery failure did not run"
    );
    assert!(
        work.is_none(),
        "failed cache recovery retained already-consumed native state: {outcome:?}"
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(&selected).unwrap()).unwrap(),
        value
    );
    fs::remove_dir(invalid_backup).unwrap();
    for _ in 0..128 {
        if background_at(root.path(), &mut work).unwrap().complete {
            let page = pages::Reader::open(root.path())
                .unwrap()
                .page(None)
                .unwrap();
            assert!(page.fresh);
            assert_eq!(page.rows[0].1["record"]["phase"], "working");
            return;
        }
    }
    panic!("failed recovery did not resume a fresh canonical census");
}

#[test]
fn later_pages_do_not_reuse_a_pinned_ready_bit_after_a_publisher() {
    let root = fixture();
    let mut changed = record();
    changed.as_object_mut().unwrap().remove("shell_jobs");
    for n in 0..256 {
        changed["name"] = json!(format!("codex/example/paged-{n}"));
        let path = root.path().join(format!(
            "{}.json",
            storage::label_key(string(&changed, "name"))
        ));
        storage::atomic(&path, &changed.to_string()).unwrap();
    }
    assert!(repair_to_end(root.path()).complete);
    let reader = pages::Reader::open(root.path()).unwrap();
    let first = reader.page(None).unwrap();
    assert!(first.fresh && first.next.is_some());
    let (source, seed) = &first.rows[0];
    let selected = root.path().join(source);
    changed = seed["record"].clone();
    changed["phase"] = json!("working");
    // Pause a real publisher after its durable intent, before any file change.
    // Every native row/parent stamp and coverage-gap witness stays unchanged.
    let mut store = Store::open(root.path()).unwrap();
    let key = Key::at(root.path(), &selected).unwrap();
    let projected = Seed::encode(&key, &changed).unwrap();
    store.reserve(&key, Some(&projected)).unwrap();
    drop(store);
    assert!(
        !root
            .path()
            .join("listing-metadata/coverage-lost.json")
            .exists()
    );
    // Current readiness must be checked outside the old pinned transaction.
    assert!(
        !reader.page(first.next.as_ref()).unwrap().fresh,
        "a later page reused ready=true from the pinned SQLite transaction"
    );
}

#[test]
fn a_byte_identical_database_copy_needs_its_own_census() {
    let root = fixture();
    let selected = path(root.path());
    let value = record();
    write_at(root.path(), &selected, &value, |publication| {
        storage::atomic_observed(&selected, &value.to_string(), publication)
    })
    .unwrap();
    assert!(repair_to_end(root.path()).complete);
    let store = Store::open(root.path()).unwrap();
    store.db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)").unwrap();
    drop(store);
    let cache = root.path().join("listing-metadata");
    let database = cache.join("index.sqlite3");
    let copy = cache.join("restored.sqlite3");
    fs::copy(&database, &copy).unwrap();
    fs::rename(copy, database).unwrap();

    let page = pages::Reader::open(root.path()).unwrap().page(None).unwrap();
    assert!(!page.fresh, "the witness followed a replacement database");
    assert!(repair_to_end(root.path()).complete);
    let page = pages::Reader::open(root.path()).unwrap().page(None).unwrap();
    assert!(page.fresh);
    assert_eq!(page.rows.len(), 1);
}

#[test]
fn a_changed_generation_cut_is_not_fresh_even_with_the_same_generation_number() {
    let root = fixture();
    let selected = path(root.path());
    let value = record();
    write_at(root.path(), &selected, &value, |publication| {
        storage::atomic_observed(&selected, &value.to_string(), publication)
    })
    .unwrap();
    assert!(repair_to_end(root.path()).complete);
    let reader = pages::Reader::open(root.path()).unwrap();
    assert!(reader.page(None).unwrap().fresh);
    let store = Store::open(root.path()).unwrap();
    store.db.execute(
        "UPDATE generations SET high_water=high_water+1
         WHERE generation=(SELECT generation FROM meta WHERE id=1)",
        [],
    ).unwrap();
    drop(store);

    assert!(!reader.page(None).unwrap().fresh, "a retained reader accepted a different cut");
    let fresh = pages::Reader::open(root.path()).unwrap();
    assert!(!fresh.page(None).unwrap().fresh, "a new reader accepted a different cut");
}

#[test]
#[cfg(target_os = "linux")]
fn an_incremental_rename_shadow_removes_its_old_snapshot_row() {
    let root = fixture();
    let selected = path(root.path());
    let mut value = record();
    value.as_object_mut().unwrap().remove("shell_jobs");
    storage::atomic(&selected, &value.to_string()).unwrap();
    let mut work = None;
    for _ in 0..128 {
        if background_at(root.path(), &mut work).unwrap().complete {
            break;
        }
    }
    assert_eq!(
        pages::Reader::open(root.path())
            .unwrap()
            .page(None)
            .unwrap()
            .rows
            .len(),
        1
    );
    value["rename_shadow"] = json!(true);
    storage::atomic(&selected, &value.to_string()).unwrap();
    for _ in 0..128 {
        if background_at(root.path(), &mut work).unwrap().complete {
            assert!(
                pages::Reader::open(root.path())
                    .unwrap()
                    .page(None)
                    .unwrap()
                    .rows
                    .is_empty(),
                "incremental clone retained a shadow from its old generation"
            );
            return;
        }
    }
    panic!("rename shadow did not settle");
}

#[test]
fn parent_point_reads_share_one_query_byte_budget() {
    let root = fixture();
    let value = record();
    storage::atomic(&path(root.path()), &value.to_string()).unwrap();
    assert!(repair_to_end(root.path()).complete);
    let reader = pages::Reader::open(root.path()).unwrap();
    for _ in 0..4096 {
        if let Err(error) = reader.parent(&value) {
            assert!(error.to_string().contains("budget"), "{error}");
            return;
        }
    }
    panic!("parent overlays bypassed the shared query byte budget");
}

#[test]
fn pinned_pages_retain_their_own_rows_during_generation_gc_and_epoch_replacement() {
    let root = fixture();
    let mut value = record();
    for n in 0..260 {
        value["name"] = json!(format!("codex/example/retained-{n}"));
        let path = root.path().join(format!(
            "{}.json",
            storage::label_key(string(&value, "name"))
        ));
        storage::atomic(&path, &value.to_string()).unwrap();
    }
    assert!(repair_to_end(root.path()).complete);
    let reader = pages::Reader::open(root.path()).unwrap();
    let first = reader.page(None).unwrap();
    let token = first.next.unwrap();
    let original_second = reader.page(Some(&token)).unwrap().rows;
    for _ in 0..4 {
        assert!(repair_to_end(root.path()).complete);
    }
    let retained = reader.page(Some(&token)).unwrap();
    assert!(!retained.fresh);
    assert_eq!(
        retained.rows, original_second,
        "GC mixed generation bodies in a pinned view"
    );
    assert!(
        pages::Reader::open(root.path())
            .unwrap()
            .page(Some(&token))
            .is_err(),
        "collected cursor returned a partial success"
    );
    assert!(
        Store::recover(
            root.path(),
            store::Index::Shared,
            &anyhow::anyhow!("Display root/store identity changed")
        )
        .unwrap()
    );
    assert!(repair_to_end(root.path()).complete);
    assert!(
        reader.page(None).is_err(),
        "a replaced native cache object reused the old reader"
    );
    assert!(
        pages::Reader::open(root.path())
            .unwrap()
            .page(Some(&token))
            .is_err(),
        "another epoch adopted an old cursor"
    );
}

#[test]
#[cfg(target_os = "linux")]
fn cold_census_catches_a_real_overlapping_canonical_writer() {
    let root = fixture();
    let mut value = record();
    value.as_object_mut().unwrap().remove("shell_jobs");
    for n in 0..2048 {
        value["name"] = json!(format!("codex/example/cold-{n}"));
        let path = root.path().join(format!(
            "{}.json",
            storage::label_key(string(&value, "name"))
        ));
        storage::atomic(&path, &value.to_string()).unwrap();
    }
    let selected = root.path().join(format!(
        "{}.json",
        storage::label_key(string(&value, "name"))
    ));
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let publications = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    std::thread::scope(|scope| {
        let worker_stop = stop.clone();
        let publications = publications.clone();
        let selected = selected.clone();
        let root_path = root.path();
        scope.spawn(move || {
            while !worker_stop.load(std::sync::atomic::Ordering::SeqCst) {
                value["last_event_at"] = json!(now());
                write_at(root_path, &selected, &value, |publication| {
                    storage::atomic_observed(&selected, &value.to_string(), publication)
                })
                .unwrap();
                publications.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(8));
            }
        });
        let mut work = None;
        let until = Instant::now() + Duration::from_secs(15);
        let mut complete = false;
        while Instant::now() < until {
            if background_at(root.path(), &mut work).is_ok_and(|stats| stats.complete) {
                complete = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(
            complete,
            "live writer starved discovery of stable late records"
        );
    });
    assert!(publications.load(std::sync::atomic::Ordering::SeqCst) > 1);
    assert!(repair_to_end(root.path()).complete);
    let reader = pages::Reader::open(root.path()).unwrap();
    let mut cursor = None;
    let mut rows = 0;
    loop {
        let page = reader.page(cursor.as_ref()).unwrap();
        assert!(page.fresh);
        rows += page.rows.len();
        cursor = page.next;
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!(rows, 2048);
}

#[test]
fn large_compact_rows_share_a_bounded_background_write_budget() {
    let root = fixture();
    let mut value = record();
    let children: serde_json::Map<String, Value> = (0..100)
        .map(|n| {
            (
                format!("child-{n}"),
                json!({"name":"Worker","state":"working","prompt":"x".repeat(1400)}),
            )
        })
        .collect();
    value["subagents"] = json!(children);
    for n in 0..12 {
        value["name"] = json!(format!("codex/example/large-{n}"));
        let path = root.path().join(format!(
            "{}.json",
            storage::label_key(string(&value, "name"))
        ));
        storage::atomic(&path, &value.to_string()).unwrap();
    }
    let mut work = None;
    let mut largest = 0;
    for _ in 0..128 {
        let stats = background_at(root.path(), &mut work).unwrap();
        largest = largest.max(stats.seed_bytes);
        assert!(
            stats.seed_bytes <= 512 << 10,
            "one background step wrote unbounded seed bytes"
        );
        if stats.done {
            assert!(stats.complete);
            assert!(largest > 256 << 10);
            return;
        }
    }
    panic!("bounded large rows did not finish");
}

#[test]
#[cfg(target_os = "linux")]
fn an_early_advisory_writer_collision_retains_the_census_and_native_feed() {
    let root = fixture();
    let mut value = record();
    for n in 0..2048 {
        value["name"] = json!(format!("codex/example/contention-{n}"));
        let path = root.path().join(format!(
            "{}.json",
            storage::label_key(string(&value, "name"))
        ));
        storage::atomic(&path, &value.to_string()).unwrap();
    }
    let mut work = None;
    assert!(!background_at(root.path(), &mut work).unwrap().done);
    let store = Store::open(root.path()).unwrap();
    let selected = root.path().join(format!(
        "{}.json",
        storage::label_key(string(&value, "name"))
    ));
    let before: (i64, i64, String) = store
        .db
        .query_row(
            "SELECT generation,folder,after_key FROM scan WHERE id=1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    for _ in 0..64 {
        value["phase"] = json!("working");
        let mut calls = 0;
        write_at(root.path(), &selected, &value, |publication| {
            calls += 1;
            storage::atomic_observed(&selected, &value.to_string(), publication)
        })
        .unwrap();
        assert_eq!(calls, 1);
        let result = background_at(root.path(), &mut work);
        assert!(
            work.is_some(),
            "early writer collision discarded native feed/census: {result:?}"
        );
        let stats = result.expect("early writer collision was not a bounded retry");
        assert_eq!((stats.entries, stats.rows, stats.bytes), (0, 0, 0));
        assert!(
            !stats.complete && !stats.done,
            "a busy publisher certified coverage"
        );
    }
    let after: (i64, i64, String) = store
        .db
        .query_row(
            "SELECT generation,folder,after_key FROM scan WHERE id=1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(
        before, after,
        "pre-admission contention changed census position"
    );
    drop(store);
    await_writer_release(root.path());
    // Each time-limited repair step may yield before filling its row quota.
    for _ in 0..2048 {
        if background_at(root.path(), &mut work).unwrap().complete {
            return;
        }
    }
    panic!("retained census did not resume");
}

#[test]
#[cfg(target_os = "linux")]
fn a_real_commit_busy_after_native_drain_requires_a_new_census() {
    let root = fixture();
    let selected = path(root.path());
    let mut value = record();
    storage::atomic(&selected, &value.to_string()).unwrap();
    let mut work = None;
    for _ in 0..128 {
        if background_at(root.path(), &mut work).unwrap().complete {
            break;
        }
    }
    // A real SQLite commit collision, not a mocked error or permission change.
    let database = root.path().join("listing-metadata/index.sqlite3");
    let reader = Connection::open(&database).unwrap();
    reader
        .execute_batch("PRAGMA journal_mode=DELETE; BEGIN; SELECT * FROM meta;")
        .unwrap();
    value["phase"] = json!("working");
    storage::atomic(&selected, &value.to_string()).unwrap();
    let error = background_at(root.path(), &mut work).unwrap_err();
    assert!(
        error.to_string().contains("COMMIT"),
        "failure did not reach commit: {error:#}"
    );
    assert!(error.downcast_ref::<rusqlite::Error>().is_some());
    assert!(
        work.is_none(),
        "post-drain SQL busy was confused with untouched writer admission"
    );
    reader
        .execute_batch("ROLLBACK; PRAGMA journal_mode=WAL;")
        .unwrap();
    drop(reader);
    for _ in 0..128 {
        if background_at(root.path(), &mut work).unwrap().complete {
            let page = pages::Reader::open(root.path())
                .unwrap()
                .page(None)
                .unwrap();
            assert!(page.fresh);
            assert_eq!(page.rows[0].1["record"]["phase"], "working");
            return;
        }
    }
    panic!("commit-failure recovery lost the changed canonical source");
}

#[test]
fn a_generation_row_never_borrows_a_later_sources_stamp() {
    let root = fixture();
    let mut value = record();
    value["phase"] = json!("interrupted");
    for n in 0..2 {
        value["name"] = json!(format!("codex/example/stamp-{n}"));
        storage::atomic(
            &root.path().join(format!(
                "{}.json",
                storage::label_key(string(&value, "name"))
            )),
            &value.to_string(),
        )
        .unwrap();
    }
    assert!(repair_to_end(root.path()).complete);
    let (token, original) = {
        let store = Store::open(root.path()).unwrap();
        let first = store.page_limit(None, 1).unwrap();
        let token = first.next.unwrap();
        let second = store.page_limit(Some(&token), 1).unwrap();
        (token, second.rows[0].clone())
    };
    let selected = root.path().join(&original.0);
    let mut changed: Value = serde_json::from_slice(&fs::read(&selected).unwrap()).unwrap();
    changed["phase"] = json!("working");
    write_at(root.path(), &selected, &changed, |publication| {
        storage::atomic_observed(&selected, &changed.to_string(), publication)
    })
    .unwrap();
    let store = Store::open(root.path()).unwrap();
    let retained = store.page_limit(Some(&token), 1).unwrap();
    assert!(!retained.fresh);
    assert_eq!(retained.rows[0].1["record"]["phase"], "interrupted");
    assert_eq!(
        retained.rows[0].1["native_stamp"], original.1["native_stamp"],
        "immutable seed borrowed a different publisher's source stamp"
    );
}

#[test]
fn generation_collection_retires_a_cursor_before_the_first_partial_delete() {
    let root = fixture();
    let mut value = record();
    for n in 0..260 {
        value["name"] = json!(format!("codex/example/partial-gc-{n}"));
        storage::atomic(
            &root.path().join(format!(
                "{}.json",
                storage::label_key(string(&value, "name"))
            )),
            &value.to_string(),
        )
        .unwrap();
    }
    assert!(repair_to_end(root.path()).complete);
    let reader = pages::Reader::open(root.path()).unwrap();
    let token = reader.page_limit(None, 1).unwrap().next.unwrap();
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let revision_token = reader.revisions(0, None).unwrap().next.unwrap();
    assert!(repair_to_end(root.path()).complete);
    assert!(repair_to_end(root.path()).complete);
    let mut work = None;
    let _ = background_at(root.path(), &mut work).unwrap();
    let store = Store::open(root.path()).unwrap();
    let remaining: i64 = store
        .db
        .query_row(
            "SELECT count(*) FROM snapshots WHERE generation=?1",
            [token.generation()],
            |row| row.get(0),
        )
        .unwrap();
    assert!(
        (1..260).contains(&remaining),
        "control did not stop during partial collection: {remaining}"
    );
    drop(store);
    assert!(
        pages::Reader::open(root.path())
            .unwrap()
            .page(Some(&token))
            .is_err(),
        "a half-collected generation returned a partial page"
    );
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        Store::open(root.path())
            .unwrap()
            .db
            .execute("UPDATE source_change_state SET floor=0 WHERE id=1", [])
            .unwrap();
        let retired = pages::Reader::open(root.path())
            .unwrap()
            .revisions(0, Some(&revision_token))
            .unwrap_err();
        assert!(retired.to_string().contains("retired"), "{retired}");
    }
}

#[test]
fn native_candidate_points_use_both_indexes_and_their_own_generation_stamp() {
    let root = fixture();
    let selected = path(root.path());
    let mut value = record();
    storage::atomic(&selected, &value.to_string()).unwrap();
    assert!(repair_to_end(root.path()).complete);
    let reader = pages::Reader::open(root.path()).unwrap();
    let store = Store::read(root.path()).unwrap();
    let mut statement = store
        .db
        .prepare(&format!(
            "EXPLAIN QUERY PLAN {}",
            pages::TERMINAL_CANDIDATES
        ))
        .unwrap();
    let plan = statement
        .query_map(
            params![string(&value, "name"), reader.generation().unwrap()],
            |row| row.get::<_, String>(3),
        )
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert!(
        plan.iter()
            .any(|step| step.contains("SEARCH locator USING INDEX sources_name")),
        "{plan:?}"
    );
    assert!(
        plan.iter()
            .any(|step| step.contains("SEARCH s USING INDEX sqlite_autoindex_snapshots")),
        "{plan:?}"
    );
    assert!(!plan.iter().any(|step| step.contains("SCAN")), "{plan:?}");
    let found = reader.terminal_candidates(string(&value, "name")).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].1["record"]["run_id"], value["run_id"]);
    value["phase"] = json!("working");
    storage::atomic(&selected, &value.to_string()).unwrap();
    assert!(
        reader.terminal_candidates(string(&value, "name")).is_err(),
        "old native membership borrowed a changed source stamp"
    );
}

#[test]
fn native_candidates_share_point_bytes_and_refuse_capped_ambiguity() {
    let root = fixture();
    fs::create_dir(root.path().join("sessions")).unwrap();
    let mut value = record();
    value["layout"] = json!("id");
    value["subagents"] = json!((0..100)
        .map(|n| (
            format!("child-{n}"),
            json!({"state":"working","prompt":"x".repeat(1400)})
        ))
        .collect::<serde_json::Map<_, _>>());
    for _ in 0..2 {
        value["session_id"] = json!(uuid::Uuid::new_v4().to_string());
        storage::atomic(
            &root
                .path()
                .join("sessions")
                .join(format!("{}.json", string(&value, "session_id"))),
            &value.to_string(),
        )
        .unwrap();
    }
    assert!(repair_to_end(root.path()).complete);
    let reader = pages::Reader::open(root.path()).unwrap();
    assert_eq!(
        reader
            .terminal_candidates(string(&value, "name"))
            .unwrap()
            .len(),
        2
    );
    assert!(
        reader.terminal_candidates(string(&value, "name")).is_err(),
        "native point lookups escaped the shared512KiB budget"
    );
    drop(reader);
    value["session_id"] = json!(uuid::Uuid::new_v4().to_string());
    storage::atomic(
        &root
            .path()
            .join("sessions")
            .join(format!("{}.json", string(&value, "session_id"))),
        &value.to_string(),
    )
    .unwrap();
    assert!(repair_to_end(root.path()).complete);
    let reader = pages::Reader::open(root.path()).unwrap();
    assert!(reader
        .terminal_candidates(string(&value, "name"))
        .unwrap_err()
        .to_string()
        .contains("ambiguous"));
}

#[test]
#[cfg(target_os = "linux")]
fn a_resident_incremental_clone_shares_the_whole_step_seed_budget() {
    let root = fixture();
    let mut value = record();
    value.as_object_mut().unwrap().remove("shell_jobs");
    value["recovery_user_text"] = json!("r".repeat(64 << 10));
    let mut selected = PathBuf::new();
    for n in 0..16 {
        value["name"] = json!(format!("codex/example/incremental-budget-{n}"));
        selected = root.path().join(format!(
            "{}.json",
            storage::label_key(string(&value, "name"))
        ));
        storage::atomic(&selected, &value.to_string()).unwrap();
    }
    let mut work = None;
    let mut complete = false;
    for _ in 0..128 {
        let stats = background_at(root.path(), &mut work).unwrap();
        assert!(stats.seed_bytes <= 512 << 10);
        if stats.complete {
            complete = true;
            break;
        }
    }
    assert!(complete);
    let generation: i64 = Store::read(root.path())
        .unwrap()
        .db
        .query_row("SELECT generation FROM meta WHERE id=1", [], |row| {
            row.get(0)
        })
        .unwrap();
    value["last_event_at"] = json!(1);
    write_at(root.path(), &selected, &value, |publication| {
        storage::atomic_observed(&selected, &value.to_string(), publication)
    })
    .unwrap();
    let expected = fs::read(&selected).unwrap();
    let mut complete = false;
    let mut retained_generation = None;
    for _ in 0..128 {
        let stats = background_at(root.path(), &mut work).unwrap();
        assert!(
            stats.seed_bytes <= 512 << 10,
            "incremental step would terminate the real worker: {stats:?}"
        );
        assert!(stats.entries <= 256 && stats.rows <= 128 && stats.bytes <= 16 << 20);
        assert!(
            work.is_some(),
            "budget yield discarded the retained native stream"
        );
        let store = Store::read(root.path()).unwrap();
        let serial: i64 = store
            .db
            .query_row("SELECT serial FROM meta WHERE id=1", [], |row| row.get(0))
            .unwrap();
        if let Some(previous) = retained_generation {
            assert_eq!(serial, previous, "budget yield restarted the census");
        } else {
            retained_generation = Some(serial);
        }
        let scan: Option<(i64, String)> = store
            .db
            .query_row("SELECT phase,after_key FROM scan WHERE id=1", [], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .optional()
            .unwrap();
        if let Some((6, after)) = scan {
            let last: Option<String> = store
                .db
                .query_row(
                    "SELECT max(source) FROM snapshots WHERE generation=?1",
                    [serial],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(
                last.as_deref(),
                Some(after.as_str()),
                "cursor advanced beyond its last copied row"
            );
        }
        drop(store);
        if stats.complete {
            complete = true;
            break;
        }
    }
    assert!(
        complete,
        "bounded incremental work never regained a complete cut"
    );
    let reader = pages::Reader::open(root.path()).unwrap();
    let mut rows = Vec::new();
    let mut cursor = None;
    loop {
        let page = reader.page(cursor.as_ref()).unwrap();
        assert!(page.fresh);
        rows.extend(page.rows);
        cursor = page.next;
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!(rows.len(), 16, "a budget boundary skipped snapshot members");
    let current: i64 = Store::read(root.path())
        .unwrap()
        .db
        .query_row("SELECT generation FROM meta WHERE id=1", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert!(current > generation);
    assert_eq!(
        fs::read(&selected).unwrap(),
        expected,
        "repair replayed a canonical write"
    );
    let key = Key::at(root.path(), &selected).unwrap();
    let changed = rows.iter().find(|(source, _)| source == &key.0).unwrap();
    assert_eq!(changed.1["record"]["last_event_at"], 1);
}

#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn source_revision_journal_retains_upserts_and_tombstones() {
    let root = fixture();
    let selected = path(root.path());
    let mut value = record();
    value.as_object_mut().unwrap().remove("shell_jobs");
    for prompt in ["first", "second"] {
        value["prompt"] = json!(prompt);
        write_at(root.path(), &selected, &value, |publication| {
            storage::atomic_observed(&selected, &value.to_string(), publication)
        })
        .unwrap();
    }
    remove_at(root.path(), &selected, || {
        fs::remove_file(&selected).map_err(|error| error.to_string())
    })
    .unwrap();
    let store = Store::read(root.path()).unwrap();
    let mut statement = store
        .db
        .prepare("SELECT seed,tombstone FROM source_changes ORDER BY revision")
        .unwrap();
    let rows = statement
        .query_map([], |row| {
            Ok((row.get::<_, Option<String>>(0)?, row.get::<_, bool>(1)?))
        })
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(serde_json::from_str::<Value>(rows[0].0.as_deref().unwrap()).unwrap()["record"]["prompt"], "first");
    assert_eq!(serde_json::from_str::<Value>(rows[1].0.as_deref().unwrap()).unwrap()["record"]["prompt"], "second");
    assert_eq!(rows[2], (None, true));
}

#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn revision_pages_reject_a_writer_that_skipped_history() {
    let root = fixture();
    let store = Store::open(root.path()).unwrap();
    let missing = |since| {
        let reader = pages::Reader::open(root.path()).unwrap();
        assert!(reader.revisions(since, None).unwrap_err().is::<pages::RevisionGap>());
    };
    // Older writers can bump meta without adding a source_changes row.
    store.db.execute("UPDATE meta SET revision=1 WHERE id=1", []).unwrap();
    missing(0);
    store.db.execute("UPDATE meta SET revision=2 WHERE id=1", []).unwrap();
    Store::record_change(&store.db, &Key(format!("{:064x}.json", 2)), None, None, true).unwrap();
    missing(0);
    let reader = pages::Reader::open(root.path()).unwrap();
    assert_eq!(reader.revisions(1, None).unwrap().through, 2);
}

#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn revision_pages_hold_their_high_water_across_reader_reopen() {
    let root = fixture();
    let mut value = record();
    value.as_object_mut().unwrap().remove("shell_jobs");
    let mut selected = PathBuf::new();
    for n in 0..260 {
        value["name"] = json!(format!("codex/example/revision-{n}"));
        selected = root.path().join(format!(
            "{}.json",
            storage::label_key(string(&value, "name"))
        ));
        storage::atomic(&selected, &value.to_string()).unwrap();
    }
    assert!(repair_to_end(root.path()).complete);
    let reader = pages::Reader::open(root.path()).unwrap();
    let first = reader.revisions(0, None).unwrap();
    assert!(!first.items.is_empty());
    let through = first.through;
    let token = first.next.unwrap();
    assert_eq!(token.generation(), reader.generation().unwrap());
    let retired = token.clone();
    let encoded = token.encode().unwrap();
    let token = pages::RevisionCursor::decode(&encoded).unwrap();
    let mut items = first.items;
    drop(reader);

    value["prompt"] = json!("Written between revision pages");
    write_at(root.path(), &selected, &value, |publication| {
        storage::atomic_observed(&selected, &value.to_string(), publication)
    })
    .unwrap();
    let reader = pages::Reader::open(root.path()).unwrap();
    let mut cursor = Some(token);
    while let Some(token) = cursor {
        let page = reader.revisions(0, Some(&token)).unwrap();
        assert_eq!(page.through, through);
        items.extend(page.items);
        cursor = page.next;
    }
    assert_eq!(items.len(), 260);
    assert!(items.windows(2).all(|pair| pair[0].revision < pair[1].revision));
    let later = reader.revisions(through, None).unwrap();
    assert!(!later.fresh);
    assert!(later.items.iter().any(|item| {
        item.value.as_ref().is_some_and(|value| value["record"]["prompt"] == "Written between revision pages")
    }));
    assert!(repair_to_end(root.path()).complete);
    assert!(pages::Reader::open(root.path()).unwrap().revisions(through, None).unwrap().fresh);
    let older = reader.revisions(0, Some(&retired)).unwrap();
    assert!(!older.fresh, "an older pinned page borrowed newer ready coverage");
    for _ in 0..4 {
        assert!(repair_to_end(root.path()).complete);
    }
    assert!(
        pages::Reader::open(root.path()).unwrap().revisions(0, Some(&retired)).is_err(),
        "a collected generation checkpoint remained usable"
    );
}

#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn revision_reader_preserves_upserts_removals_and_rename_shadows() {
    let root = fixture();
    let selected = path(root.path());
    let mut value = record();
    value.as_object_mut().unwrap().remove("shell_jobs");
    for prompt in ["first", "second"] {
        value["prompt"] = json!(prompt);
        write_at(root.path(), &selected, &value, |publication| {
            storage::atomic_observed(&selected, &value.to_string(), publication)
        })
        .unwrap();
    }
    remove_at(root.path(), &selected, || {
        fs::remove_file(&selected).map_err(|error| error.to_string())
    })
    .unwrap();
    value["rename_shadow"] = json!(true);
    write_at(root.path(), &selected, &value, |publication| {
        storage::atomic_observed(&selected, &value.to_string(), publication)
    })
    .unwrap();

    let reader = pages::Reader::open(root.path()).unwrap();
    let page = reader.revisions(0, None).unwrap();
    assert_eq!(page.items.len(), 4);
    assert_eq!(page.items[0].value.as_ref().unwrap()["record"]["prompt"], "first");
    assert_eq!(page.items[1].value.as_ref().unwrap()["record"]["prompt"], "second");
    assert!(page.items[2].tombstone && page.items[2].value.is_none());
    assert!(page.items[3].tombstone && page.items[3].value.is_none());
    assert!(page.items[2].stamp.is_none());
    assert!(page.items[3].stamp.is_some());
    let after = reader.revisions(page.items[0].revision, None).unwrap();
    assert_eq!(after.items.len(), 3);
    assert!(after.items.iter().all(|item| item.value.as_ref().is_none_or(|value| value["record"]["prompt"] != "first")));
}

#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn revision_reader_enforces_retention_bounds_and_indexed_pages() {
    let root = fixture();
    let selected = path(root.path());
    let mut value = record();
    value.as_object_mut().unwrap().remove("shell_jobs");
    for prompt in ["first", "second", "third"] {
        value["prompt"] = json!(prompt);
        write_at(root.path(), &selected, &value, |publication| {
            storage::atomic_observed(&selected, &value.to_string(), publication)
        })
        .unwrap();
    }
    let store = Store::open(root.path()).unwrap();
    Store::trim_changes(&store.db, 2, 16 << 20).unwrap();
    let (floor, items, bytes): (i64, i64, i64) = store
        .db
        .query_row("SELECT floor,items,bytes FROM source_change_state WHERE id=1", [], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })
        .unwrap();
    assert!(floor > 0 && items == 2 && bytes > 0, "floor={floor} items={items} bytes={bytes}");
    let plan = store
        .db
        .prepare(
            "EXPLAIN QUERY PLAN SELECT revision,source,seed,stamp,tombstone,bytes FROM source_changes
             WHERE (revision,source)>(?1,?2) AND revision<=?3 ORDER BY revision,source LIMIT ?4",
        )
        .unwrap()
        .query_map(params![floor, "", floor + 2, 128], |row| row.get::<_, String>(3))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert!(plan.iter().any(|step| step.contains("SEARCH")), "{plan:?}");
    assert!(!plan.iter().any(|step| step.contains("SCAN")), "{plan:?}");
    drop(store);

    let reader = pages::Reader::open(root.path()).unwrap();
    assert!(reader.revisions(0, None).unwrap_err().is::<pages::RevisionGap>());
    assert_eq!(reader.revisions(floor, None).unwrap().items.len(), 2);
    assert!(pages::RevisionCursor::decode(&"x".repeat(2049)).is_err());
}

#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn revision_history_migrates_without_inventing_old_changes() {
    let root = fixture();
    let selected = path(root.path());
    let value = record();
    write_at(root.path(), &selected, &value, |publication| {
        storage::atomic_observed(&selected, &value.to_string(), publication)
    })
    .unwrap();
    let current: i64 = Store::open(root.path())
        .unwrap()
        .db
        .query_row("SELECT revision FROM meta WHERE id=1", [], |row| row.get(0))
        .unwrap();
    let db = Connection::open(root.path().join("listing-metadata/index.sqlite3")).unwrap();
    db.execute_batch(
        "PRAGMA user_version=3;
         DROP TRIGGER source_change_insert;
         DROP TRIGGER source_change_delete;
         DROP TABLE source_changes;
         DROP TABLE source_change_state;
         ALTER TABLE generations DROP COLUMN epoch;",
    )
    .unwrap();
    drop(db);
    let pending = pages::Reader::open(root.path()).unwrap().revisions(current, None);
    assert!(pending.unwrap_err().is::<PublicationPending>());
    drop(Store::open(root.path()).unwrap());
    let reader = pages::Reader::open(root.path()).unwrap();
    assert!(reader.revisions(current - 1, None).unwrap_err().is::<pages::RevisionGap>());
    let page = reader.revisions(current, None).unwrap();
    assert!(page.items.is_empty() && page.next.is_none() && page.through == current);
}

#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn a_journal_replacement_after_revision_validation_requires_a_fresh_reader() {
    let root = fixture();
    let root = root.path();
    let selected = path(root);
    let mut value = record();
    value.as_object_mut().unwrap().remove("shell_jobs");
    let journal = value["journal_name"].as_str().unwrap().to_owned();
    let write = |record: &Value| {
        write_at(root, &selected, record, |publication| {
            storage::atomic_observed(&selected, &record.to_string(), publication)
        }).unwrap();
    };
    write(&value);
    assert!(repair_to_end(root).complete);
    let reader = pages::Reader::open(root).unwrap();
    let first = reader.revisions(0, None).unwrap();
    assert!(first.invalidations_fresh);
    assert_eq!(reader.journal_identities(&journal).unwrap(), ["codex/example/one"]);

    // The pinned snapshot passed the page check before a fresh hook.
    value["prompt"] = json!("Another hook");
    write(&value);
    let error = reader.journal_identities(&journal).unwrap_err();
    assert!(error.is::<PublicationPending>(), "{error}");
    assert!(!publication_pending(&reader.parent(&value).unwrap_err()));
    assert!(reader.cut_parent(&value).unwrap().is_some());
    assert!(!publication_pending(&reader.journal_identities(&"x".repeat(2049)).unwrap_err()));
    drop(reader);
    assert!(repair_to_end(root).complete);
    let fresh = pages::Reader::open(root).unwrap();
    let page = fresh.revisions(0, None).unwrap();
    assert!(page.invalidations_fresh && page.through > first.through);
    assert_eq!(fresh.journal_identities(&journal).unwrap(), ["codex/example/one"]);
    fs::remove_file(&selected).unwrap();
    assert!(!publication_pending(&fresh.journal_identities(&journal).unwrap_err()));
}

#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn a_revision_page_rechecks_each_canonical_source_stamp() {
    let root = fixture();
    let selected = path(root.path());
    let mut value = record();
    value.as_object_mut().unwrap().remove("shell_jobs");
    write_at(root.path(), &selected, &value, |publication| {
        storage::atomic_observed(&selected, &value.to_string(), publication)
    })
    .unwrap();
    value["prompt"] = json!("Another write within the same pulse");
    write_at(root.path(), &selected, &value, |publication| {
        storage::atomic_observed(&selected, &value.to_string(), publication)
    })
    .unwrap();
    assert!(repair_to_end(root.path()).complete);
    let page = pages::Reader::open(root.path()).unwrap().revisions(0, None).unwrap();
    assert!(page.items.len() >= 2);
    assert!(!page.fresh);
    assert!(page.invalidations_fresh);
    value["prompt"] = json!("Changed without advisory publication");
    fs::write(&selected, value.to_string()).unwrap();
    let page = pages::Reader::open(root.path()).unwrap().revisions(0, None).unwrap();
    assert!(!page.items.is_empty());
    assert!(!page.invalidations_fresh);
    assert!(!page.fresh);
}

#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn an_epoch_reset_does_not_replay_the_previous_revision_history() {
    let root = fixture();
    let selected = path(root.path());
    let mut value = record();
    value.as_object_mut().unwrap().remove("shell_jobs");
    write_at(root.path(), &selected, &value, |publication| {
        storage::atomic_observed(&selected, &value.to_string(), publication)
    })
    .unwrap();
    assert!(repair_to_end(root.path()).complete);
    let before: i64 = Store::read(root.path())
        .unwrap()
        .db
        .query_row("SELECT revision FROM meta WHERE id=1", [], |row| row.get(0))
        .unwrap();
    fs::remove_file(root.path().join("listing-coverage-v1/cut.json")).unwrap();
    assert!(repair_to_end(root.path()).complete);
    let reader = pages::Reader::open(root.path()).unwrap();
    assert!(reader.revisions(0, None).unwrap_err().is::<pages::RevisionGap>());
    let page = reader.revisions(before, None).unwrap();
    assert_eq!(page.items.len(), 1);
    assert!(page.items[0].revision > before);
    assert_eq!(page.items[0].value.as_ref().unwrap()["record"]["name"], value["name"]);
}

#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn revision_retention_stays_bounded_with_small_tombstones() {
    let root = fixture();
    let store = Store::open(root.path()).unwrap();
    for n in 0..70 {
        store.db.execute("UPDATE meta SET revision=revision+1 WHERE id=1", []).unwrap();
        let key = Key(format!("{:064x}.json", n + 1));
        let seed = "x".repeat(256 << 10);
        Store::record_change(&store.db, &key, Some(&seed), Some("stamp"), false).unwrap();
        let bytes: i64 = store.db.query_row("SELECT bytes FROM source_change_state WHERE id=1", [], |row| row.get(0)).unwrap();
        assert!(bytes <= 16 << 20, "revision journal exceeded 16 MiB");
    }
    store.db.execute("UPDATE meta SET revision=revision+1 WHERE id=1", []).unwrap();
    Store::record_change(&store.db, &Key(format!("{:064x}.json", 999)), None, None, true).unwrap();
    let bytes: i64 = store.db.query_row("SELECT bytes FROM source_change_state WHERE id=1", [], |row| row.get(0)).unwrap();
    assert!(bytes <= 16 << 20);
    for n in 0..130 {
        store.db.execute("UPDATE meta SET revision=revision+1 WHERE id=1", []).unwrap();
        Store::record_change(&store.db, &Key(format!("{:064x}.json", n + 1000)), None, None, true).unwrap();
    }
    let error = Store::trim_changes(&store.db, 0, 16 << 20).unwrap_err();
    assert!(error.to_string().contains("retention exceeds"), "{error}");
}

#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn repair_retains_bounded_eviction_progress_with_small_tombstones_first() {
    let root = fixture();
    let selected = path(root.path());
    let mut value = record();
    value.as_object_mut().unwrap().remove("shell_jobs");
    storage::atomic(&selected, &value.to_string()).unwrap();
    let original = fs::read(&selected).unwrap();
    drop(Store::open(root.path()).unwrap());
    let db = Connection::open(root.path().join("listing-metadata/index.sqlite3")).unwrap();
    for n in 0..198 {
        let revision = n + 1;
        let source = format!("{:064x}.json", revision);
        let seed = (n >= 128).then(|| "x".repeat(256 << 10));
        let stamp = seed.as_ref().map(|_| "stamp");
        let bytes = source.len() + seed.as_ref().map_or(0, String::len) + stamp.map_or(0, str::len) + 64;
        db.execute(
            "INSERT INTO source_changes(revision,source,seed,stamp,tombstone,bytes) VALUES(?1,?2,?3,?4,?5,?6)",
            params![revision, source, seed, stamp, n < 128, bytes as i64],
        )
        .unwrap();
    }
    db.execute("UPDATE meta SET revision=198 WHERE id=1", []).unwrap();
    drop(db);
    let retained = || {
        Store::read(root.path())
            .unwrap()
            .db
            .query_row("SELECT bytes FROM source_change_state WHERE id=1", [], |row| row.get::<_, i64>(0))
            .unwrap()
    };
    let mut previous = retained();
    let mut progress = false;
    let mut complete = false;
    let mut work = None;
    for _ in 0..256 {
        match background_at(root.path(), &mut work) {
            Err(_) => {
                let current = retained();
                assert!(current < previous, "failed repair rolled back eviction: {previous} -> {current}");
                previous = current;
                progress = true;
            }
            Ok(stats) if stats.complete => {
                complete = true;
                break;
            }
            Ok(_) => {}
        }
    }
    assert!(progress && complete);
    assert!(retained() <= 16 << 20);
    assert_eq!(fs::read(&selected).unwrap(), original);
    let page = pages::Reader::open(root.path()).unwrap().page(None).unwrap();
    assert!(page.fresh && page.rows.len() == 1);
}

#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn empty_revision_pages_require_fresh_namespace_gap_and_write_witnesses() {
    let root = fixture();
    let selected = path(root.path());
    let mut value = record();
    value.as_object_mut().unwrap().remove("shell_jobs");
    write_at(root.path(), &selected, &value, |publication| {
        storage::atomic_observed(&selected, &value.to_string(), publication)
    })
    .unwrap();
    let mut work = None;
    for _ in 0..128 {
        if repair::background_for(root.path(), store::Index::Certified, &mut work).unwrap().complete {
            break;
        }
    }
    let reader = pages::Reader::open_index(root.path(), store::Index::Certified).unwrap();
    let current = reader.revision().unwrap();
    assert!(reader.revisions(current, None).unwrap().fresh);

    assert!(root.path().join("renames").is_dir());
    fs::write(root.path().join("renames/pending.json"), "{}").unwrap();
    assert!(!reader.revisions(current, None).unwrap().fresh);
    fs::remove_file(root.path().join("renames/pending.json")).unwrap();
    for _ in 0..128 {
        if repair::background_for(root.path(), store::Index::Certified, &mut work).unwrap().complete {
            break;
        }
    }
    let reader = pages::Reader::open_index(root.path(), store::Index::Certified).unwrap();
    let current = reader.revision().unwrap();
    assert!(reader.revisions(current, None).unwrap().fresh);
    fs::write(root.path().join("listing-metadata/coverage-lost.json"), "{}\n").unwrap();
    assert!(!reader.revisions(current, None).unwrap().fresh);

    fs::remove_file(root.path().join("listing-metadata/coverage-lost.json")).unwrap();
    for _ in 0..128 {
        if repair::background_for(root.path(), store::Index::Certified, &mut work).unwrap().complete {
            break;
        }
    }
    let reader = pages::Reader::open_index(root.path(), store::Index::Certified).unwrap();
    let current = reader.revision().unwrap();
    assert!(reader.revisions(current, None).unwrap().fresh);
    let key = Key::at(root.path(), &selected).unwrap();
    let projected = Seed::encode(&key, &value).unwrap();
    Store::open(root.path()).unwrap().reserve(&key, Some(&projected)).unwrap();
    let page = reader.revisions(current, None).unwrap();
    assert!(page.items.is_empty());
    assert!(!page.fresh, "an empty page ignored the pending canonical write");
}

#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn revision_pages_enforce_the_byte_budget() {
    let root = fixture();
    let mut value = record();
    value.as_object_mut().unwrap().remove("shell_jobs");
    value["recovery_user_text"] = json!("r".repeat(64 << 10));
    for n in 0..16 {
        value["name"] = json!(format!("codex/example/revision-bytes-{n}"));
        let selected = root.path().join(format!(
            "{}.json",
            storage::label_key(string(&value, "name"))
        ));
        storage::atomic(&selected, &value.to_string()).unwrap();
    }
    // This counts one revision per seed. Drain setup events first so a
    // cold restart cannot contribute another partial generation.
    #[cfg(target_os = "macos")]
    settle_cold_fixture(root.path());
    assert!(repair_to_end(root.path()).complete);
    let reader = pages::Reader::open(root.path()).unwrap();
    let mut cursor = None;
    let mut pages = 0;
    let mut items = 0;
    loop {
        let page = reader.revisions(0, cursor.as_ref()).unwrap();
        assert!(page.fresh);
        assert!(page.bytes <= 512 << 10);
        assert!(page.items.len() <= 128);
        pages += 1;
        items += page.items.len();
        cursor = page.next;
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!(items, 16);
    assert!(pages > 1, "64-KiB fields crossed the byte boundary without paging");
}
