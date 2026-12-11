use super::*;
use std::time::{Duration, Instant};

fn probe(case: &str) {
    let private = tempfile::tempdir().unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "state::archive_catalog::refresh_tests::isolated_catalog_probe",
            "--ignored",
            "--nocapture",
        ])
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", private.path())
        .env("HGS_STATE_DIR", private.path().join("state"))
        .env("HGS_CONFIG_DIR", private.path().join("config"))
        .env("ZERUS_ARCHIVE_REFRESH_PROBE", case)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn a_cold_catalog_leaves_archive_body_reads_to_background_work() {
    probe("cold");
}

#[test]
fn a_schema_less_catalog_file_reads_as_incomplete_coverage() {
    probe("cold-schema");
}

#[test]
fn a_replacement_archive_is_read_once_for_search_and_reference_metadata() {
    probe("replacement");
}

macro_rules! controls {
    ($($name:ident => $case:literal),* $(,)?) => {$(#[test] fn $name() {probe($case);})*};
}
controls! {
    a_worker_slice_has_a_record_and_byte_bound => "slice",
    committed_progress_survives_a_worker_restart_without_rereading => "restart",
    additions_and_removals_never_reuse_a_stale_absence_proof => "membership",
    identical_size_and_mtime_do_not_hide_a_replaced_file => "stamp",
    unchanged_coverage_does_not_rewrite_the_catalog => "unchanged",
    corrupt_routing_rows_cannot_mint_presence_or_absence => "corrupt",
    reference_projection_limits_do_not_prune_valid_search_input => "projection",
    corrupt_native_manifests_never_mint_presence_or_absence => "manifest",
    search_omission_never_hides_a_native_archive_identity => "shadow",
    a_late_worker_never_recreates_a_removed_state_root => "removed-root",
    a_page_keeps_one_cache_revision_while_a_worker_commits => "page-snapshot",
    a_configured_root_alias_reads_the_same_ready_catalog => "root-alias-read",
    a_configured_root_alias_allows_the_original_catalog_worker => "root-alias-worker",
    a_reader_waits_out_a_brief_exclusive_lock_but_not_past_its_budget => "reader-lock-wait",
    a_root_replaced_between_open_checks_refuses_the_catalog => "root-swap-open",
    a_catalog_symlink_below_the_selected_root_stays_refused => "root-child-catalog",
    an_archive_symlink_below_the_selected_root_stays_refused => "root-child-archives",
    a_worker_symlink_below_the_selected_root_stays_refused => "root-child-worker",
    a_bound_worker_retires_its_own_update_and_keeps_the_other_root => "root-update-retirement",
    a_committed_projection_keeps_a_newer_same_id_update => "root-newer-update",
    update_publication_and_retirement_share_nonwaiting_exclusion => "root-update-exclusion",
}

macro_rules! retarget_controls {
    ($($name:ident => $case:literal),* $(,)?) => {$(#[test] fn $name() {
        probe($case);
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        probe(concat!($case, "-team"));
    })*};
}
retarget_controls! {
    the_worker_keeps_one_root_before_builder_open => "retarget-before",
    the_worker_keeps_one_root_after_builder_open => "retarget-after",
    the_worker_keeps_one_root_during_archive_read => "retarget-walk",
}

fn retarget_selected_root() {
    let alias = root();
    assert!(alias.is_symlink());
    fs::remove_file(&alias).unwrap();
    std::os::unix::fs::symlink(std::env::var_os("ZERUS_ARCHIVE_RETARGET").unwrap(), alias).unwrap();
}

fn work() -> (usize, usize) {
    archive_references::METADATA_WORK.with(std::cell::Cell::get)
}

fn reset_work() {
    archive_references::METADATA_WORK.with(|work| work.set((0, 0)));
}

fn reconciled() -> Catalog {
    assert_eq!(
        worker().unwrap(),
        0,
        "private bounded worker did not complete"
    );
    catalog().unwrap()
}

#[test]
#[ignore = "private process and state root"]
fn isolated_catalog_probe() {
    let Ok(case) = std::env::var("ZERUS_ARCHIVE_REFRESH_PROBE") else {
        return;
    };
    private_dir(&root().join("archives")).unwrap();
    let mut originals = Vec::new();
    let count = if matches!(case.as_str(), "slice" | "restart") {
        150
    } else if matches!(case.as_str(), "root-newer-update" | "root-update-exclusion") {
        1
    } else {
        8
    };
    for index in 0..count {
        let id = uuid::Uuid::from_u128(index + 1).to_string();
        let mut value = json!({"version":1,"archive_id":id,"agent":"codex",
            "name":format!("codex/example/archive-{index}"),
            "run_id":format!("run-{index}"),"conversation_id":format!("conversation-{index}"),
            "archived_at":index+1,"created":1,"cwd":"/srv/example/archive",
            "shell_jobs":{"unknown":{"status":"unknown","output":"x".repeat(4096)}}});
        if case == "shadow" && index == 0 {
            value["rename_shadow"] = json!(true);
            value["rename_target"] = json!("codex/example/renamed");
            value["legacy_shadow"] = json!({"run_id":value["run_id"],"name":value["name"]});
        }
        if case == "stamp" {
            value["title"] = json!("initial");
        }
        if case == "projection" && index == 0 {
            value["cwd"] = json!(format!("/srv/example/{}", "x".repeat(70 << 10)));
        }
        let path = archive::path(&id).unwrap();
        let bytes = serde_json::to_vec(&value).unwrap();
        fs::write(&path, &bytes).unwrap();
        originals.push((path, bytes));
    }
    reset_work();
    if case == "root-newer-update" {
        drop(reconciled());
        let path = originals[0].0.clone();
        let mut record: Value = serde_json::from_slice(&originals[0].1).unwrap();
        record["cwd"] = json!("/srv/example/first-pending");
        fs::write(&path, serde_json::to_vec(&record).unwrap()).unwrap();
        archive_references::note(&path, &record);
        let committed = archive_references::current_stamp(&path).unwrap();
        std::env::set_var("ZERUS_ARCHIVE_UPDATE_PATH", &path);
        fn publish_newer() {
            let path = PathBuf::from(std::env::var_os("ZERUS_ARCHIVE_UPDATE_PATH").unwrap());
            let mut record: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            record["cwd"] = json!("/srv/example/newer-pending");
            fs::write(&path, serde_json::to_vec(&record).unwrap()).unwrap();
            archive_references::note(&path, &record);
            std::env::set_var("ZERUS_ARCHIVE_NEWER_WRITTEN", "1");
        }
        refresh::AFTER_PROJECTION_COMMIT.with(|slot| slot.set(Some(publish_newer)));
        let mut builder = refresh::Builder::new(Instant::now() + Duration::from_secs(2)).unwrap();
        for _ in 0..32 {
            builder.step().unwrap();
            if std::env::var_os("ZERUS_ARCHIVE_NEWER_WRITTEN").is_some() {
                break;
            }
        }
        assert!(std::env::var_os("ZERUS_ARCHIVE_NEWER_WRITTEN").is_some());
        let id = record["archive_id"].as_str().unwrap();
        let update = root()
            .join("archive-reference-writes-v1")
            .join(format!("{:x}.json", Sha256::digest(id.as_bytes())));
        let mut expected_newer = record.clone();
        expected_newer["cwd"] = json!("/srv/example/newer-pending");
        originals[0].1 = serde_json::to_vec(&expected_newer).unwrap();
        let newer = fs::read(&update).unwrap();
        assert_eq!(fs::read(&path).unwrap(), originals[0].1);
        let current = archive_references::current_stamp(&path).unwrap();
        assert_ne!(current, committed);
        builder.step().unwrap(); // Exercise the committed slice's retirement.
        assert_eq!(fs::read(&update).unwrap(), newer);
        let db = refresh::existing().unwrap();
        let indexed: String = db
            .query_row(
                "SELECT stamp FROM archive_references WHERE id=?",
                [id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(indexed, committed);
        let retained: Value = serde_json::from_slice(&newer).unwrap();
        assert_eq!(
            retained["stamp"],
            serde_json::from_str::<Value>(&current).unwrap()
        );
        drop(db);
        drop(builder);
        drop(reconciled());
        assert!(
            !update.exists(),
            "the newer committed update was not retired"
        );
    } else if case == "root-update-exclusion" {
        drop(reconciled());
        let path = originals[0].0.clone();
        let mut record: Value = serde_json::from_slice(&originals[0].1).unwrap();
        record["cwd"] = json!("/srv/example/first-pending");
        fs::write(&path, serde_json::to_vec(&record).unwrap()).unwrap();
        archive_references::note(&path, &record);
        let id = record["archive_id"].as_str().unwrap().to_owned();
        let update = root()
            .join("archive-reference-writes-v1")
            .join(format!("{:x}.json", Sha256::digest(id.as_bytes())));
        let before = fs::read(&update).unwrap();
        let hint: Value = serde_json::from_slice(&before).unwrap();
        let directory = super::super::repositories::directory::Directory::open(
            &crate::platform::canonical(root()).unwrap(),
        )
        .unwrap();
        let exclusion = directory
            .open_private_lock(".archive-reference-writes.lock")
            .unwrap();
        fs2::FileExt::try_lock_exclusive(&exclusion).unwrap();
        record["cwd"] = json!("/srv/example/newer-pending");
        let canonical = serde_json::to_vec(&record).unwrap();
        originals[0].1 = canonical.clone();
        fs::write(&path, &canonical).unwrap();
        archive_references::note(&path, &record);
        assert_eq!(fs::read(&path).unwrap(), canonical);
        assert_eq!(
            fs::read(&update).unwrap(),
            before,
            "publisher ignored exclusion"
        );
        assert!(
            archive_references::retire_update_in(
                &directory,
                &id,
                &hint["stamp"].to_string(),
                hint["digest"].as_str().unwrap(),
            )
            .is_err(),
            "retirement ignored exclusion"
        );
        assert_eq!(fs::read(&update).unwrap(), before);
        drop(exclusion);
        archive_references::note(&path, &record);
        assert_ne!(fs::read(&update).unwrap(), before);
        drop(reconciled());
        assert!(!update.exists());
    } else if case == "root-update-retirement" {
        drop(reconciled());
        let selected = root();
        let original_root = crate::platform::canonical(&selected).unwrap();
        let mut original: Value = serde_json::from_slice(&originals[0].1).unwrap();
        original["title"] = json!("original root update");
        originals[0].1 = serde_json::to_vec(&original).unwrap();
        fs::write(&originals[0].0, &originals[0].1).unwrap();
        archive_references::note(&originals[0].0, &original);
        let id = original["archive_id"].as_str().unwrap();
        let key = format!("{:x}.json", Sha256::digest(id.as_bytes()));
        let own_update = original_root.join("archive-reference-writes-v1").join(&key);
        assert!(
            own_update.is_file(),
            "the original writer did not publish its update"
        );
        let other = original_root.with_extension("other-root");
        private_dir(&other.join("archives")).unwrap();
        let other_archive = other
            .join("archives")
            .join(originals[0].0.file_name().unwrap());
        let mut foreign = original.clone();
        foreign["name"] = json!("codex/other/update-holder");
        let foreign_bytes = serde_json::to_vec(&foreign).unwrap();
        fs::write(&other_archive, &foreign_bytes).unwrap();
        std::env::set_var("HGS_STATE_DIR", &other);
        archive_references::note(&other_archive, &foreign);
        let other_update = other.join("archive-reference-writes-v1").join(&key);
        let other_bytes = fs::read(&other_update).unwrap();
        std::env::set_var("HGS_STATE_DIR", &selected);
        let alias = original_root.with_extension("selected-alias");
        std::os::unix::fs::symlink(&original_root, &alias).unwrap();
        std::env::set_var("HGS_STATE_DIR", &alias);
        assert_eq!(worker().unwrap(), 0);
        assert!(
            !own_update.exists(),
            "the worker bypassed original update retirement"
        );
        assert_eq!(fs::read(other_update).unwrap(), other_bytes);
        assert_eq!(fs::read(other_archive).unwrap(), foreign_bytes);
        assert!(!other.join("archive-catalog-v1.sqlite3").exists());
    } else if case.starts_with("retarget-") {
        drop(reconciled());
        let original_root = crate::platform::canonical(root()).unwrap();
        let foreign_root = original_root.with_extension("other-root");
        private_dir(&foreign_root.join("archives")).unwrap();
        private_dir(&foreign_root.join("archive-reference-writes-v1")).unwrap();
        let mut foreign = Vec::new();
        for (path, bytes) in &originals {
            let mut record: Value = serde_json::from_slice(bytes).unwrap();
            record["name"] = json!(format!(
                "codex/other/{}",
                record["archive_id"].as_str().unwrap()
            ));
            let changed = serde_json::to_vec(&record).unwrap();
            let target = foreign_root
                .join("archives")
                .join(path.file_name().unwrap());
            fs::write(&target, &changed).unwrap();
            foreign.push((target, changed));
            let id = record["archive_id"].as_str().unwrap();
            let update = foreign_root
                .join("archive-reference-writes-v1")
                .join(format!("{:x}.json", Sha256::digest(id.as_bytes())));
            let retained = b"unrelated original update".to_vec();
            fs::write(&update, &retained).unwrap();
            foreign.push((update, retained));
        }
        let mut pending_update = None;
        if case.starts_with("retarget-walk") {
            let mut changed: Value = serde_json::from_slice(&originals[0].1).unwrap();
            changed["title"] = json!("pending original-root change");
            originals[0].1 = serde_json::to_vec(&changed).unwrap();
            fs::write(&originals[0].0, &originals[0].1).unwrap();
            archive_references::note(&originals[0].0, &changed);
            let id = changed["archive_id"].as_str().unwrap();
            let update = original_root
                .join("archive-reference-writes-v1")
                .join(format!("{:x}.json", Sha256::digest(id.as_bytes())));
            let bytes = fs::read(&update).unwrap();
            pending_update = Some((update, bytes));
            fn retarget_before_read(_: &Path) {
                retarget_selected_root();
            }
            BEFORE_METADATA_READ.with(|slot| slot.set(Some(retarget_before_read)));
        } else if case.starts_with("retarget-before") {
            refresh::BEFORE_BUILDER_OPEN.with(|slot| slot.set(Some(retarget_selected_root)));
        } else {
            refresh::AFTER_BUILDER_OPEN.with(|slot| slot.set(Some(retarget_selected_root)));
        }
        let database = original_root.join("archive-catalog-v1.sqlite3");
        let original_cache = fs::read(&database).unwrap();
        let alias = original_root.with_extension("selected-alias");
        std::os::unix::fs::symlink(&original_root, &alias).unwrap();
        std::env::set_var("HGS_STATE_DIR", &alias);
        std::env::set_var("ZERUS_ARCHIVE_RETARGET", &foreign_root);
        let result = if case.ends_with("-team") {
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            {
                team_worker()
            }
            #[cfg(not(any(target_os = "linux", target_os = "macos")))]
            {
                unreachable!("Teams retarget fixture requires a supported Unix host")
            }
        } else {
            worker()
        };
        assert_eq!(
            fs::canonicalize(&alias).unwrap(),
            foreign_root,
            "retarget callback did not run: {case}"
        );
        fs::remove_file(&alias).unwrap();
        std::os::unix::fs::symlink(&original_root, &alias).unwrap();
        assert!(
            result
                .as_ref()
                .is_err_and(|error| error.contains("State root changed")),
            "wrong root admitted: {case}: {result:?}"
        );
        assert_eq!(
            fs::read(&database).unwrap(),
            original_cache,
            "original cache changed: {case}"
        );
        assert!(
            !foreign_root.join("archive-catalog-v1.sqlite3").exists(),
            "foreign cache was opened: {case}"
        );
        assert!(
            !foreign_root.join("archive-catalog-v2").exists(),
            "foreign worker was admitted: {case}"
        );
        assert!(
            !foreign_root.join(".lock").exists(),
            "foreign writer was admitted: {case}"
        );
        if let Some((path, bytes)) = pending_update {
            assert_eq!(
                fs::read(&path).ok().as_deref(),
                Some(bytes.as_slice()),
                "uncommitted original-root update was retired: {case}"
            );
        }
        for (path, bytes) in foreign {
            assert_eq!(
                fs::read(&path).ok().as_deref(),
                Some(bytes.as_slice()),
                "foreign source/update changed: {case}"
            );
        }
    } else if case == "root-alias-read" || case == "root-alias-worker" {
        let expected = if case == "root-alias-read" {
            drop(reconciled());
            Some(page_with(&json!({"limit":1}), true).unwrap())
        } else {
            None
        };
        let original_root = crate::platform::canonical(root()).unwrap();
        let alias = original_root.with_extension("selected-alias");
        std::os::unix::fs::symlink(&original_root, &alias).unwrap();
        std::env::set_var("HGS_STATE_DIR", &alias);
        if case == "root-alias-worker" {
            drop(reconciled());
        }
        let actual = page_with(&json!({"limit":1}), true).unwrap();
        assert_eq!(actual["sessions"].as_array().unwrap().len(), 1);
        assert_eq!(actual["total"], 8);
        if let Some(expected) = expected {
            assert_eq!(
                actual, expected,
                "the configured alias changed the ready page"
            );
        }
        drop(writer_catalog().unwrap());
        assert!(alias.is_symlink());
        assert_eq!(fs::canonicalize(alias).unwrap(), original_root);
    } else if case == "root-swap-open" {
        drop(reconciled());
        let database = root().join("archive-catalog-v1.sqlite3");
        let bytes = fs::read(&database).unwrap();
        fn replace_root() {
            let selected = root();
            let retained = selected.with_extension("retained-original");
            fs::rename(&selected, &retained).unwrap();
            private_dir(&selected).unwrap();
            fs::copy(
                retained.join("archive-catalog-v1.sqlite3"),
                selected.join("archive-catalog-v1.sqlite3"),
            )
            .unwrap();
        }
        refresh::BEFORE_SQLITE_OPEN.with(|slot| slot.set(Some(replace_root)));
        let error = refresh::existing().err();
        let replacement = fs::read(&database).unwrap();
        fs::remove_dir_all(root()).unwrap();
        fs::rename(root().with_extension("retained-original"), root()).unwrap();
        assert_eq!(
            fs::read(&database).unwrap(),
            bytes,
            "the original catalog changed"
        );
        assert_eq!(replacement, bytes, "the replacement catalog changed");
        assert!(
            error
                .as_deref()
                .is_some_and(|error| error.contains("State root changed")),
            "changed root was admitted: {error:?}"
        );
    } else if case.starts_with("root-child-") {
        drop(reconciled());
        let selected = root();
        let alias = selected.with_extension("selected-alias");
        std::os::unix::fs::symlink(&selected, &alias).unwrap();
        let child = match case.as_str() {
            "root-child-catalog" => "archive-catalog-v1.sqlite3",
            "root-child-archives" => "archives",
            "root-child-worker" => "archive-catalog-v2",
            _ => unreachable!(),
        };
        let path = selected.join(child);
        let retained = selected.join(format!("retained-{child}"));
        fs::rename(&path, &retained).unwrap();
        std::os::unix::fs::symlink(&retained, &path).unwrap();
        std::env::set_var("HGS_STATE_DIR", &alias);
        let refused = if case == "root-child-worker" {
            worker().is_err()
        } else {
            catalog().is_err()
        };
        let linked = path.is_symlink();
        fs::remove_file(&path).unwrap();
        fs::rename(&retained, &path).unwrap();
        assert!(refused, "a descendant symlink was followed: {case}");
        assert!(linked, "a descendant symlink was removed: {case}");
    } else if case == "cold-schema" {
        // The catalog file exists before the worker created its schema: the
        // reader reaches meta() and must report incomplete coverage, not
        // "no such table".
        let path = root().join("archive-catalog-v1.sqlite3");
        fs::write(&path, b"").unwrap();
        let result = catalog();
        assert_eq!(
            work(),
            (0, 0),
            "a schema-less cold request rebuilt the archive catalog inline"
        );
        let error = match result {
            Ok(_) => panic!("a schema-less cold read succeeded"),
            Err(error) => error.to_string(),
        };
        assert!(
            error.starts_with(refresh::INCOMPLETE),
            "a schema-less cold read surfaced a hard error: {error}"
        );
    } else if case == "cold" {
        let result = catalog();
        assert_eq!(
            work(),
            (0, 0),
            "a request rebuilt the archive catalog inline"
        );
        match result {
            Ok(db) => {
                let missing = json!({"name":"codex/example/missing","run_id":"missing","conversation_id":"missing"});
                assert!(
                    contains(&db, &missing).is_err(),
                    "partial coverage became absence"
                );
                assert!(
                    find(&db, &missing).is_err(),
                    "partial coverage became absence"
                );
            }
            Err(error) => {
                // A read that arrives before the worker creates the schema must
                // report incomplete coverage, never a hard schema error.
                assert!(
                    error.starts_with(refresh::INCOMPLETE),
                    "a cold read surfaced a hard error: {error}"
                );
            }
        }
    } else if case == "replacement" {
        drop(reconciled());
        let (path, bytes) = &mut originals[0];
        let mut value: Value = serde_json::from_slice(bytes).unwrap();
        value["title"] = json!("replacement archive");
        *bytes = serde_json::to_vec(&value).unwrap();
        let replacement = path.with_extension("next");
        fs::write(&replacement, &*bytes).unwrap();
        fs::rename(replacement, &*path).unwrap();
        reset_work();
        drop(reconciled());
        assert_eq!(
            work(),
            (1, bytes.len()),
            "a replacement was read repeatedly"
        );
    } else if matches!(case.as_str(), "slice" | "restart") {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let mut builder = refresh::Builder::new(until).unwrap();
        assert!(matches!(builder.step().unwrap(), refresh::Step::Progress));
        assert!(matches!(builder.step().unwrap(), refresh::Step::Progress));
        let partial = work();
        assert!(partial.0 > 0 && partial.0 <= 64, "{partial:?}");
        assert!(partial.1 <= 32 << 20, "{partial:?}");
        assert!(
            catalog().is_err(),
            "a partial scan became complete evidence"
        );
        drop(builder);
        if case == "restart" {
            drop(reconciled());
            assert_eq!(
                work().0,
                count as usize,
                "restart reread committed native bodies"
            );
        }
    } else if case == "membership" {
        let missing =
            json!({"name":"codex/example/missing","run_id":"missing","conversation_id":"missing"});
        let held = reconciled();
        assert_eq!(find(&held, &missing).unwrap(), None);
        let mut arrived: Value = serde_json::from_slice(&originals[0].1).unwrap();
        arrived["archive_id"] = json!(uuid::Uuid::from_u128(999).to_string());
        arrived["name"] = json!("codex/example/arrived");
        arrived["run_id"] = json!("arrived-run");
        arrived["conversation_id"] = json!("arrived-conversation");
        let path = archive::path(string(&arrived, "archive_id")).unwrap();
        let bytes = serde_json::to_vec(&arrived).unwrap();
        fs::write(&path, &bytes).unwrap();
        originals.push((path, bytes));
        assert!(
            find(&held, &arrived).is_err(),
            "a changed namespace reused an old absence proof"
        );
        drop(held);
        let fresh = reconciled();
        assert!(find(&fresh, &arrived).unwrap().is_some());
        drop(fresh);
        let (path, bytes) = originals.remove(0);
        let removed: Value = serde_json::from_slice(&bytes).unwrap();
        fs::remove_file(path).unwrap();
        reset_work();
        let fresh = reconciled();
        assert_eq!(work(), (0, 0), "removal reread unrelated bodies");
        assert_eq!(find(&fresh, &removed).unwrap(), None);
    } else if case == "stamp" {
        drop(reconciled());
        let (path, bytes) = &mut originals[0];
        let modified = fs::metadata(&*path).unwrap().modified().unwrap();
        let mut value: Value = serde_json::from_slice(bytes).unwrap();
        value["title"] = json!("changed");
        let replacement = serde_json::to_vec(&value).unwrap();
        assert_eq!(replacement.len(), bytes.len());
        let next = path.with_extension("next");
        fs::write(&next, &replacement).unwrap();
        fs::File::open(&next)
            .unwrap()
            .set_times(fs::FileTimes::new().set_modified(modified))
            .unwrap();
        fs::rename(next, &*path).unwrap();
        *bytes = replacement;
        assert_eq!(fs::metadata(&*path).unwrap().modified().unwrap(), modified);
        reset_work();
        drop(reconciled());
        assert_eq!(
            work(),
            (1, bytes.len()),
            "same-size/time replacement reused a stale native stamp"
        );
    } else if case == "unchanged" {
        drop(reconciled());
        let path = root().join("archive-catalog-v1.sqlite3");
        let modified = fs::metadata(&path).unwrap().modified().unwrap();
        reset_work();
        drop(reconciled());
        assert_eq!(work(), (0, 0));
        assert_eq!(
            fs::metadata(path).unwrap().modified().unwrap(),
            modified,
            "unchanged worker rewrote the index"
        );
    } else if case == "corrupt" {
        drop(reconciled());
        let expected: Value = serde_json::from_slice(&originals[0].1).unwrap();
        let mut foreign = expected.clone();
        foreign["run_id"] = json!("foreign-run");
        {
            let db = Connection::open(root().join("archive-catalog-v1.sqlite3")).unwrap();
            db.execute(
                "UPDATE archive_rows SET run='foreign-run' WHERE id=?",
                [string(&expected, "archive_id")],
            )
            .unwrap();
        }
        let stale = catalog().unwrap();
        assert!(
            find(&stale, &expected).unwrap().is_some(),
            "display corruption hid native presence"
        );
        assert_eq!(
            find(&stale, &foreign).unwrap(),
            None,
            "display corruption minted foreign presence"
        );
        drop(stale);
        reset_work();
        let repaired = reconciled();
        assert_eq!(work().0, 1, "repair reread unaffected native files");
        assert!(find(&repaired, &expected).unwrap().is_some());
    } else if case == "manifest" {
        drop(reconciled());
        let expected: Value = serde_json::from_slice(&originals[0].1).unwrap();
        let mut foreign = expected.clone();
        foreign["run_id"] = json!("foreign-run");
        {
            let db = Connection::open(root().join("archive-catalog-v1.sqlite3")).unwrap();
            db.execute(
                "UPDATE archive_identities SET run='foreign-run' WHERE id=?",
                [string(&expected, "archive_id")],
            )
            .unwrap();
        }
        let stale = catalog().unwrap();
        assert!(
            find(&stale, &expected).is_err(),
            "incomplete native manifest became absence"
        );
        assert!(
            find(&stale, &foreign).is_err(),
            "a forged native identity became presence"
        );
        drop(stale);
        reset_work();
        let repaired = reconciled();
        assert_eq!(work().0, 1);
        assert!(find(&repaired, &expected).unwrap().is_some());
    } else if case == "shadow" {
        let db = reconciled();
        let rows: u64 = db
            .query_row("SELECT count(*) FROM archive_rows", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, 7, "raw-label search omission changed");
        let mut expected: Value = serde_json::from_slice(&originals[0].1).unwrap();
        super::super::rename::normalize_archive(&mut expected).unwrap();
        assert!(
            find(&db, &expected).unwrap().is_some(),
            "display omission hid a retained native identity"
        );
        let missing =
            json!({"name":"codex/example/missing","run_id":"missing","conversation_id":"missing"});
        assert_eq!(find(&db, &missing).unwrap(), None);
    } else if case == "page-snapshot" {
        drop(reconciled());
        let db = Connection::open(root().join("archive-catalog-v1.sqlite3")).unwrap();
        db.execute_batch("PRAGMA journal_mode=WAL").unwrap();
        drop(db);
        fn worker_commit() {
            let db = Connection::open(root().join("archive-catalog-v1.sqlite3")).unwrap();
            db.execute(
                "DELETE FROM archive_rows WHERE id>?",
                [uuid::Uuid::from_u128(2).to_string()],
            )
            .unwrap();
        }
        for bounded in [false, true] {
            drop(reconciled());
            AFTER_PAGE_COUNT.with(|slot| slot.set(Some(worker_commit)));
            let page = page_with(&json!({}), bounded).unwrap();
            assert_eq!(page["total"], json!(8));
            assert_eq!(
                page["sessions"].as_array().unwrap().len(),
                8,
                "one page mixed cache revisions"
            );
            let db = Connection::open(root().join("archive-catalog-v1.sqlite3")).unwrap();
            let remaining: u64 = db
                .query_row("SELECT count(*) FROM archive_rows", [], |row| row.get(0))
                .unwrap();
            assert_eq!(remaining, 2, "the independent cache writer did not commit");
        }
    } else if case == "removed-root" {
        drop(reconciled());
        let moved = root().with_extension("retained");
        fs::rename(root(), &moved).unwrap();
        let result = worker();
        let recreated = root().exists();
        fs::rename(moved, root()).unwrap();
        assert!(result.is_err());
        assert!(!recreated, "late worker recreated the removed state root");
    } else if case == "projection" {
        let db = reconciled();
        let count: u64 = db
            .query_row("SELECT count(*) FROM archive_rows", [], |row| row.get(0))
            .unwrap();
        assert_eq!(
            count, 8,
            "reference projection refusal pruned valid search input"
        );
        let missing =
            json!({"name":"codex/example/missing","run_id":"missing","conversation_id":"missing"});
        assert_eq!(find(&db, &missing).unwrap(), None);
        drop(db);
        let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
        assert!(
            archive_references::visit_metadata(until, |_| Ok(())).is_err(),
            "search completeness authorized an incomplete folder proof"
        );
    } else if case == "reader-lock-wait" {
        drop(reconciled());
        let path = root().join("archive-catalog-v1.sqlite3");
        let hold_lock = |mode: &str, hold: Duration| {
            let path = path.clone();
            let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
            let locked = barrier.clone();
            let mode = mode.to_owned();
            let holder = std::thread::spawn(move || {
                let conn = rusqlite::Connection::open_with_flags(
                    &path,
                    rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE
                        | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX
                        | rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW,
                )
                .unwrap();
                conn.execute_batch(&format!("BEGIN {mode}")).unwrap();
                locked.wait();
                std::thread::sleep(hold);
                let _ = conn.execute_batch("ROLLBACK");
            });
            barrier.wait();
            holder
        };
        // A brief exclusive window is waited out, without a hot spin.
        let holder = hold_lock("EXCLUSIVE", Duration::from_millis(150));
        let started = Instant::now();
        let brief = catalog();
        holder.join().unwrap();
        assert!(
            brief.is_ok(),
            "the reader did not wait out a brief exclusive lock: {:?}",
            brief.err()
        );
        assert!(
            started.elapsed() >= Duration::from_millis(100),
            "the reader returned before the brief lock released"
        );
        assert!(
            refresh::reader_busy_calls() < 200,
            "the reader hot-spun through too many busy ticks: {}",
            refresh::reader_busy_calls()
        );
        drop(brief);
        // A hold past the budget refuses the reader within that single budget.
        let holder = hold_lock("EXCLUSIVE", Duration::from_secs(3));
        let started = Instant::now();
        let long = catalog();
        let waited = started.elapsed();
        holder.join().unwrap();
        assert!(
            long.is_err(),
            "a hold past the budget must refuse the reader"
        );
        assert!(
            waited < Duration::from_secs(3),
            "the reader waited past its cumulative budget: {:?}",
            waited
        );
        drop(long);
        // The writer fails fast under either exclusive or immediate hold: its
        // pre-check now passes a zero-wait deadline and open(true) keeps
        // busy_timeout(0).
        for mode in ["EXCLUSIVE", "IMMEDIATE"] {
            let holder = hold_lock(mode, Duration::from_secs(5));
            let started = Instant::now();
            let writer = writer_catalog();
            let waited = started.elapsed();
            holder.join().unwrap();
            assert!(
                writer.is_err(),
                "the writer must fail under a BEGIN {mode} hold"
            );
            assert!(
                waited < Duration::from_millis(200),
                "the writer blocked under BEGIN {mode}: {:?}",
                waited
            );
        }
    } else {
        panic!("unknown private catalog probe");
    }
    for (path, bytes) in originals {
        assert_eq!(
            fs::read(path).unwrap(),
            bytes,
            "catalog readers rewrote canonical evidence"
        );
    }
}
