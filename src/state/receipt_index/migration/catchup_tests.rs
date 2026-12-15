//! zerus-kj3mb: terminal coverage converges while originals keep arriving.
//! A walk that the directory changed under ends with a short catch-up
//! listing instead of staying unknown until a quiet full walk.
use super::*;

/// An unregistered original, published by rename as a writer would.
fn raw(catalog: &Catalog, n: u128, at: f64) -> PathBuf {
    let directory = catalog.state.join(Source::Terminal.directory());
    fs::create_dir_all(&directory).unwrap();
    let id = uuid::Uuid::from_u128(n).to_string();
    let path = directory.join(format!("{id}.json"));
    let value = json!({"request_id":id,"name":"codex/fixture/count","run_id":"run",
        "conversation_id":"conversation","digest":"fixture","status":"submitted","submitted_at":at});
    let staged = directory.join(format!(".{id}.staged"));
    fs::write(&staged, value.to_string()).unwrap();
    fs::rename(&staged, &path).unwrap();
    path
}
/// Every catch-up entry costs a full unit of the step budget, so a listing of
/// these 150+ originals always spans several steps by count (BATCH) instead
/// of by the 25 ms slice, which a fast machine never reaches and a loaded
/// runner reaches early.
fn walker(state: &Path) -> Migration {
    let mut migration = Migration::with_sources(state, vec![Source::Terminal], true).unwrap();
    // drive() observes attempts only between steps. Count each of these
    // 149+ originals against the 64-entry batch so even a fully cached
    // listing yields before it can finish and discard the walk.
    migration.light = 1;
    migration
}
/// Step to the end, calling `between` after every unfinished step. Returns
/// the most catch-up attempts the walk reached.
fn drive(migration: &mut Migration, mut between: impl FnMut(&mut Migration)) -> u32 {
    let mut attempts = 0;
    for _ in 0..10_000 {
        if migration.step().unwrap() {
            return attempts;
        }
        if let Some(walk) = migration.walk.as_ref() {
            attempts = attempts.max(walk.attempts);
        }
        between(migration);
    }
    panic!("the walk did not finish");
}
fn catching_up(migration: &Migration) -> bool {
    migration
        .walk
        .as_ref()
        .is_some_and(|walk| walk.catchup.is_some())
}
fn row_at(catalog: &Catalog, n: u128) -> Option<f64> {
    catalog
        .db
        .query_row(
            "SELECT at FROM receipt_rows WHERE source='terminal' AND request=?",
            [uuid::Uuid::from_u128(n).to_string()],
            |row| row.get(0),
        )
        .optional()
        .unwrap()
}
fn sealed_stamp(catalog: &Catalog) -> String {
    catalog
        .db
        .query_row(
            "SELECT stamp FROM receipt_sources WHERE source='terminal'",
            [],
            |row| row.get(0),
        )
        .unwrap()
}

#[test]
fn appends_and_rewrites_during_a_walk_converge_in_that_walk() {
    let temp = tempfile::tempdir().unwrap();
    let catalog = Catalog::open(temp.path(), true).unwrap();
    for n in 1..=150 {
        original(&catalog, n);
    }
    let mut migration = walker(temp.path());
    let mut rewritten = None;
    let attempts = drive(&mut migration, |migration| {
        if rewritten.is_some()
            || migration
                .walk
                .as_ref()
                .is_none_or(|walk| walk.entries.is_none())
        {
            return;
        }
        // ReadDir order and the number read before a 25 ms yield vary. Choose
        // an unread row whose projection will change, not a fixed filename
        // that Windows may already have listed (zerus-opa8s).
        let request: String = migration
            .catalog
            .db
            .query_row(
                "SELECT request FROM receipt_rows WHERE source='terminal' AND at<>50
               AND request NOT IN (SELECT request FROM receipt_walk_seen)
               ORDER BY request LIMIT 1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let n = uuid::Uuid::parse_str(&request).unwrap().as_u128();
        let legacy_seen: bool = migration
            .catalog
            .db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM receipt_walk_seen WHERE request=?)",
                [uuid::Uuid::from_u128(5).to_string()],
                |row| row.get(0),
            )
            .unwrap();
        eprintln!("CATCHUP_FIXTURE selected_unread={n} legacy_five_already_read={legacy_seen}");
        raw(&catalog, 1_000, 1_000.0);
        raw(&catalog, n, 50.0);
        rewritten = Some(n);
    });
    // #5 is rewritten with a new `at`. When discovery had already passed it,
    // the first catch-up rereads it, the rebound trigger rotates the epoch on
    // purpose, and a second, quiet listing seals; when discovery had not, the
    // first catch-up is quiet. Either way the walk converges by itself.
    assert!((1..=2).contains(&attempts), "attempts: {attempts}");
    assert_eq!(state(&migration), (151, true));
    assert!(migration.catalog.coverage_verified());
    let directory = temp.path().join(Source::Terminal.directory());
    assert_eq!(sealed_stamp(&catalog), stamp(&directory).unwrap());
    assert_eq!(row_at(&catalog, 1_000), Some(1_000.0));
    assert_eq!(row_at(&catalog, rewritten.unwrap()), Some(50.0));
}

#[test]
fn an_already_discovered_rewrite_converges_after_rewitnessing() {
    let temp = tempfile::tempdir().unwrap();
    let catalog = Catalog::open(temp.path(), true).unwrap();
    for n in 1..=150 {
        original(&catalog, n);
    }
    let mut migration = walker(temp.path());
    let mut changed = false;
    let attempts = drive(&mut migration, |migration| {
        if !changed
            && migration
                .walk
                .as_ref()
                .is_some_and(|walk| walk.entries.is_none())
        {
            // Unlike the unread case above, catch-up must update this row's
            // projection itself. Its epoch rotation requires a second listing.
            raw(&catalog, 1_000, 1_000.0);
            raw(&catalog, 5, 50.0);
            changed = true;
        }
    });
    assert!(changed);
    assert_eq!(attempts, 2);
    assert_eq!(state(&migration), (151, true));
    assert!(migration.catalog.coverage_verified());
    assert_eq!(row_at(&catalog, 1_000), Some(1_000.0));
    assert_eq!(row_at(&catalog, 5), Some(50.0));
}

#[test]
fn a_catch_up_retries_after_a_change_and_gives_up_after_its_attempts() {
    // Observe retry transitions independently of descheduling and the cheap
    // old-row path: each listing must yield to the controlled writer.
    let _clock = CountOnlySlice::new();
    let temp = tempfile::tempdir().unwrap();
    let catalog = Catalog::open(temp.path(), true).unwrap();
    for n in 1..=150 {
        original(&catalog, n);
    }
    // One change during the walk and one during the first catch-up listing:
    // the second listing is quiet and seals.
    let mut migration = walker(temp.path());
    let mut next = 2_000;
    let attempts = drive(&mut migration, |migration| {
        let first = migration
            .walk
            .as_ref()
            .is_some_and(|walk| walk.attempts <= 1);
        if next < 2_002 && (next == 2_000 || (catching_up(migration) && first)) {
            raw(&catalog, next, next as f64);
            next += 1;
        }
    });
    assert_eq!(
        next, 2_002,
        "both controlled writes must occur before sealing"
    );
    assert_eq!(attempts, 2);
    assert_eq!(state(&migration), (152, true));
    assert!(migration.catalog.coverage_verified());
    // A change during every listing: the walk ends after its attempts,
    // unknown, instead of listing forever.
    let mut migration = walker(temp.path());
    let mut next = 3_000;
    let attempts = drive(&mut migration, |_| {
        raw(&catalog, next, next as f64);
        next += 1;
    });
    assert_eq!(attempts, CATCHUP_ATTEMPTS);
    assert!(!state(&migration).1);
    assert!(!migration.catalog.coverage_verified() || !state(&migration).1);
    // Once the writer stops, the next walk seals every arrival.
    let migration = finish(temp.path());
    assert_eq!(state(&migration).0, 152 + i64::from((next - 3_000) as u32));
    assert!(state(&migration).1);
}

#[test]
fn a_vanished_original_is_never_sealed_without_its_explicit_gap() {
    check_vanished_original(false);
}

#[test]
fn a_vanished_original_exhausts_all_attempts_even_with_cached_rows() {
    let _clock = CountOnlySlice::new();
    check_vanished_original(true);
}

fn check_vanished_original(cached: bool) {
    let temp = tempfile::tempdir().unwrap();
    let catalog = Catalog::open(temp.path(), true).unwrap();
    let mut paths = Vec::new();
    for n in 1..=150 {
        paths.push(original(&catalog, n));
    }
    let gone = format!("{}.json", uuid::Uuid::from_u128(7));
    let gap = |catalog: &Catalog| -> bool {
        catalog
            .db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM receipt_errors WHERE source='terminal' AND name=?)",
                [&gone],
                |row| row.get(0),
            )
            .unwrap()
    };
    // The original disappears after discovery listed it: the row pass skips
    // it as seen, so only the catch-up's row/original agreement can notice.
    let mut migration = walker(temp.path());
    if cached {
        // Model a slow setup where even the newest file is old enough
        // for the cheaper metadata check during catch-up.
        let newest = paths
            .iter()
            .map(|path| file_state(path).unwrap().1)
            .fold(0.0, f64::max);
        migration.reuse_since = Some(newest + COARSE_CLOCK + 1.0);
    }
    let mut removed = false;
    let attempts = drive(&mut migration, |migration| {
        let listed = migration
            .walk
            .as_ref()
            .is_some_and(|walk| walk.entries.is_none() && walk.catchup.is_none());
        if listed && !removed {
            fs::remove_file(&paths[6]).unwrap();
            removed = true;
        }
    });
    assert!(removed);
    assert_eq!(attempts, CATCHUP_ATTEMPTS);
    assert_eq!(state(&migration), (150, false));
    assert!(!gap(&catalog));
    // The next walk records the explicit gap and seals with it.
    let mut migration = finish(temp.path());
    assert_eq!(state(&migration), (150, true));
    assert!(gap(&catalog));
    let scope = Scope {
        source: Source::Terminal,
        name: Some("codex/fixture/count".into()),
        run: "run".into(),
        conversation: "conversation".into(),
        agent: "".into(),
    };
    assert_eq!(
        migration
            .catalog
            .page(&scope, "", 10, false)
            .unwrap()
            .metadata["unattributed_errors"],
        1
    );
}

#[test]
fn a_rewrite_that_keeps_size_and_mtime_is_reread_near_the_walk_start() {
    let temp = tempfile::tempdir().unwrap();
    let catalog = Catalog::open(temp.path(), true).unwrap();
    for n in 1..=150 {
        original(&catalog, n);
    }
    let path = temp
        .path()
        .join(Source::Terminal.directory())
        .join(format!("{}.json", uuid::Uuid::from_u128(9)));
    // Near the walk start whatever the setup cost: writing 150 originals can
    // take longer than the coarse clock on a slow runner.
    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_times(fs::FileTimes::new().set_modified(std::time::SystemTime::now()))
        .unwrap();
    let value: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    catalog.remember(Source::Terminal, &path, &value).unwrap();
    let mut migration = walker(temp.path());
    let mut rewritten = false;
    drive(&mut migration, |migration| {
        // After discovery read it: same length, same mtime (a coarse clock),
        // different projection.
        let discovered = migration
            .walk
            .as_ref()
            .is_some_and(|walk| walk.entries.is_none());
        if discovered && !rewritten {
            let (before_stamp, file_at) = file_state(&path).unwrap();
            // Model a coarse clock explicitly. Seeding 150 durable rows on a
            // slow runner need not finish within the real two-second window.
            // The input clock is one second after this original's mtime.
            eprintln!(
                "CATCHUP_CLOCK real_setup_age={} window={COARSE_CLOCK}",
                migration.walk.as_ref().unwrap().at - file_at
            );
            migration.walk.as_mut().unwrap().at = file_at + 1.0;
            let cached: String = migration
                .catalog
                .db
                .query_row(
                    "SELECT stamp FROM receipt_rows WHERE source='terminal' AND request=?",
                    [uuid::Uuid::from_u128(9).to_string()],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(cached, before_stamp);
            let modified = fs::metadata(&path).unwrap().modified().unwrap();
            let before = fs::read_to_string(&path).unwrap();
            let after = before.replace("\"submitted_at\":9.0", "\"submitted_at\":8.0");
            assert_ne!(before, after);
            assert_eq!(before.len(), after.len());
            let staged = path.with_extension("staged");
            fs::write(&staged, after).unwrap();
            fs::File::options()
                .write(true)
                .open(&staged)
                .unwrap()
                .set_times(fs::FileTimes::new().set_modified(modified))
                .unwrap();
            fs::rename(&staged, &path).unwrap();
            assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), modified);
            let replacement = file_stamp(&path).unwrap();
            #[cfg(unix)]
            assert_ne!(
                replacement, before_stamp,
                "native identity also detects the replacement"
            );
            // Handwritten cache metadata models a coarse native stamp too,
            // preserving this control of the independent recent-file guard.
            migration
                .catalog
                .db
                .execute(
                    "UPDATE receipt_rows SET stamp=? WHERE source='terminal' AND request=?",
                    params![replacement, uuid::Uuid::from_u128(9).to_string()],
                )
                .unwrap();
            rewritten = true;
        }
    });
    assert!(rewritten);
    assert_eq!(state(&migration), (150, true));
    assert_eq!(row_at(&catalog, 9), Some(8.0));
}

#[test]
fn a_counter_desync_during_a_walk_blocks_the_catch_up_seal() {
    let temp = tempfile::tempdir().unwrap();
    let catalog = Catalog::open(temp.path(), true).unwrap();
    let mut paths = Vec::new();
    for n in 1..=150 {
        paths.push(original(&catalog, n));
    }
    let mut migration = walker(temp.path());
    let (mut removed, mut desynced) = (false, false);
    drive(&mut migration, |migration| {
        let Some(walk) = migration.walk.as_ref() else {
            return;
        };
        // After discovery listed it, an original disappears (the walk then
        // needs a catch-up); once the catch-up runs, the counter drops with
        // it, as a trigger-bypassing delete would leave it. Rows and listed
        // originals now agree by count alone; only the witness token shows
        // that the counter is no longer exact.
        if walk.entries.is_none() && walk.catchup.is_none() && !removed {
            fs::remove_file(&paths[11]).unwrap();
            removed = true;
        } else if walk.catchup.is_some() && removed && !desynced {
            catalog
                .db
                .execute(
                    "UPDATE receipt_sources SET indexed=indexed-1 WHERE source='terminal'",
                    [],
                )
                .unwrap();
            desynced = true;
        }
    });
    assert!(desynced);
    assert_eq!(state(&migration), (149, false));
    assert!(!migration.catalog.coverage_verified());
}

#[test]
fn a_recorded_mismatch_never_gets_a_catch_up_even_if_its_token_returns() {
    let temp = tempfile::tempdir().unwrap();
    let catalog = Catalog::open(temp.path(), true).unwrap();
    for n in 1..=150 {
        original(&catalog, n);
    }
    catalog
        .db
        .execute(
            "UPDATE receipt_sources SET indexed=indexed+1 WHERE source='terminal'",
            [],
        )
        .unwrap();
    let mut migration = walker(temp.path());
    drive(&mut migration, |migration| {
        // Once the walk has counted, any writable open re-witnesses: after
        // the mismatch that restores a token over the repaired counter.
        if migration
            .walk
            .as_ref()
            .is_none_or(|walk| walk.entries.is_none())
        {
            drop(Catalog::open(temp.path(), true).unwrap());
        }
    });
    // The walk that recorded the mismatch did not seal, catch-up or not.
    assert_eq!(state(&migration), (150, false));
    assert!(catalog
        .db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM receipt_errors WHERE source='terminal' AND name='@witness')",
            [],
            |row| row.get::<_, bool>(0),
        )
        .unwrap());
}

fn error_for(catalog: &Catalog, name: &str) -> bool {
    catalog
        .db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM receipt_errors WHERE source='terminal' AND name=?)",
            [name],
            |row| row.get(0),
        )
        .unwrap()
}

/// zerus-kj3mb.1, the review probe: a gap restored after the row pass and an
/// already listed original that vanishes must not cancel out.
#[test]
fn a_restored_gap_cannot_offset_a_vanished_original() {
    let temp = tempfile::tempdir().unwrap();
    let catalog = Catalog::open(temp.path(), true).unwrap();
    let mut paths = Vec::new();
    for n in 1..=150 {
        paths.push(original(&catalog, n));
    }
    // #3's original is missing before the walk: the row pass records its gap.
    let kept = fs::read(&paths[2]).unwrap();
    fs::remove_file(&paths[2]).unwrap();
    let third = format!("{}.json", uuid::Uuid::from_u128(3));
    let seventh = format!("{}.json", uuid::Uuid::from_u128(7));
    let mut migration = walker(temp.path());
    let mut swapped = false;
    drive(&mut migration, |migration| {
        let Some(walk) = migration.walk.as_ref() else {
            return;
        };
        // After the row pass recorded #3's gap, before the walk publishes:
        // #3 comes back and #7, already listed, disappears.
        if walk.entries.is_none()
            && walk.catchup.is_none()
            && error_for(&catalog, &third)
            && !swapped
        {
            fs::write(&paths[2], &kept).unwrap();
            fs::remove_file(&paths[6]).unwrap();
            swapped = true;
        }
    });
    assert!(swapped);
    // The row without an original keeps the source unknown.
    assert_eq!(state(&migration), (150, false));
    assert!(!error_for(&catalog, &third), "the restored gap was re-read");
    // The next walk records #7's explicit gap and seals with it.
    let next = finish(temp.path());
    assert_eq!(state(&next), (150, true));
    assert!(error_for(&catalog, &seventh));
}

/// zerus-kj3mb.2: a catch-up that cannot enumerate leaves a visible error,
/// which only a complete walk that started after it clears.
#[test]
fn a_catch_up_enumeration_failure_stays_visible_until_a_complete_walk() {
    let _clock = CountOnlySlice::new();
    let temp = tempfile::tempdir().unwrap();
    let catalog = Catalog::open(temp.path(), true).unwrap();
    let mut newest_original: f64 = 0.0;
    for n in 1..=150 {
        let path = original(&catalog, n);
        newest_original = newest_original.max(file_state(&path).unwrap().1);
    }
    let mut migration = walker(temp.path());
    let mut appended = false;
    drive(&mut migration, |migration| {
        if !appended {
            raw(&catalog, 4_000, 4_000.0);
            appended = true;
        } else if catching_up(migration) {
            FAIL_CATCHUP_ENTRY.with(|fail| fail.set(true));
        }
    });
    assert!(!state(&migration).1);
    assert!(error_for(&catalog, "@enumeration"));
    // An incomplete walk (a change in every listing) keeps it.
    let mut migration = walker(temp.path());
    assert!(!migration.step().unwrap());
    let walk = migration.walk.as_mut().unwrap();
    assert!(walk.entries.is_some());
    // Let cached originals take the cheap path regardless of fixture setup time.
    walk.at = newest_original + COARSE_CLOCK + 1.0;
    let directory = temp.path().join(Source::Terminal.directory());
    raw(&catalog, 5_000, 5_000.0);
    assert_ne!(stamp(&directory).unwrap(), walk.started);

    let mut changed_attempts = 0;
    let attempts = drive(&mut migration, |migration| {
        let Some(walk) = migration.walk.as_ref() else {
            return;
        };
        let Some(catchup) = walk.catchup.as_ref() else {
            return;
        };
        if walk.attempts == changed_attempts {
            return;
        }
        assert_eq!(walk.attempts, changed_attempts + 1);
        assert_eq!(stamp(&directory).unwrap(), catchup.started);
        let next = 5_000 + u128::from(walk.attempts);
        assert!(raw(&catalog, next, next as f64).is_file());
        assert_ne!(stamp(&directory).unwrap(), catchup.started);
        changed_attempts = walk.attempts;
    });
    assert_eq!(
        changed_attempts, CATCHUP_ATTEMPTS,
        "a writer must interleave with every catch-up"
    );
    assert_eq!(attempts, CATCHUP_ATTEMPTS);
    assert!(!state(&migration).1);
    assert!(error_for(&catalog, "@enumeration"));
    // A complete walk clears it.
    let migration = finish(temp.path());
    assert!(state(&migration).1);
    assert!(!error_for(&catalog, "@enumeration"));
}
