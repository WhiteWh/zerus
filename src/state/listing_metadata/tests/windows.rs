//! Native refusal controls for the unqualified Windows advisory store.
//! Do not relax publication sharing or claim namespace durability to make a
//! Unix positive-store fixture pass here. Canonical I/O remains authoritative.
use super::*;

fn identity(path: &Path) -> crate::platform::FileIdentity {
    crate::platform::FileIdentity::of(&File::open(path).unwrap()).unwrap()
}

fn cannot_open(error: &anyhow::Error) {
    assert!(
        matches!(error.downcast_ref::<rusqlite::Error>(),
            Some(rusqlite::Error::SqliteFailure(code, _))
                if code.code == rusqlite::ErrorCode::CannotOpen),
        "expected the native SQLite reopening refusal, got {error:#}"
    );
}

#[test]
fn retained_publication_refuses_a_second_writer_until_the_original_closes() {
    let root = tempfile::tempdir().unwrap();
    let directory = Directory::open(&crate::platform::canonical(root.path()).unwrap()).unwrap();
    let original = directory.write_new_file("index.sqlite3", b"").unwrap();
    let path = directory.path.join("index.sqlite3");
    let before = identity(&path);
    let error = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .expect_err("the original denies a second writer");
    assert_eq!(error.raw_os_error(), Some(32), "{error}");
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
        | OpenFlags::SQLITE_OPEN_NO_MUTEX
        | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let error = Connection::open_with_flags(&path, flags)
        .expect_err("SQLite cannot bypass the original share barrier");
    cannot_open(&error.into());
    assert_eq!(identity(&path), before);
    assert!(fs::read(&path).unwrap().is_empty());
    drop(original);
    let reopened = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .expect("closing the original releases its sharing restriction");
    let reopened_identity = crate::platform::FileIdentity::of(&reopened).unwrap();
    assert_eq!(
        (reopened_identity.device, reopened_identity.inode),
        (before.device, before.inode)
    );
}

#[test]
fn a_fresh_store_refusal_cannot_certify_or_rewrite_canonical_state() {
    let root = fixture();
    let path = path(root.path());
    let bytes = record().to_string();
    storage::atomic(&path, &bytes).unwrap();
    let before = identity(&path);
    let error = Store::open(root.path())
        .err()
        .expect("fresh SQLite reopening is unavailable with the held original");
    cannot_open(&error);
    let index = root.path().join("listing-metadata/index.sqlite3");
    let index_before = identity(&index);
    assert!(fs::read(&index).unwrap().is_empty());
    assert!(Store::read(root.path()).is_err());
    assert!(Store::open(root.path()).is_err());
    assert_eq!(identity(&index), index_before);
    assert!(fs::read(&index).unwrap().is_empty());
    assert_eq!(identity(&path), before);
    assert_eq!(fs::read(&path).unwrap(), bytes.as_bytes());
    let status = control::status_at(root.path());
    assert_eq!(status["enabled"], true);
    assert_eq!(status["qualified"], false);
    assert_eq!(status["state"], "unsupported");
}

#[test]
fn invalid_opt_in_or_the_kill_switch_preserves_an_existing_cache_unchanged() {
    fn observed(root: &Path, mode: &str, phase: &str, returned: &str) -> Value {
        use sha2::Digest;
        use std::io::{Read, Write};
        let cache = root.join("listing-metadata");
        let index = cache.join("index.sqlite3");
        let meta = fs::symlink_metadata(&index);
        let mut bytes = Vec::new();
        let read = File::open(&index).and_then(|file| file.take(4097).read_to_end(&mut bytes));
        let state = json!({
            "mode": mode, "phase": phase, "returned": returned,
            "file_exists": meta.is_ok(), "file_size": meta.as_ref().ok().map(|m|m.len()),
            "file_is_regular": meta.as_ref().ok().map(|m|m.is_file()),
            "file_error": meta.as_ref().err().map(|e|e.to_string()),
            "read_error": read.as_ref().err().map(|e|e.to_string()),
            "sha256_first_4096": read.is_ok().then(|| format!("{:x}",sha2::Sha256::digest(&bytes[..bytes.len().min(4096)]))),
            "hash_complete": read.is_ok() && bytes.len()<=4096 && meta.as_ref().is_ok_and(|m|m.len()==bytes.len() as u64),
            "enabled_marker_exists": cache.join("enabled").exists(),
            "enabled_marker_is_directory": cache.join("enabled").is_dir(),
            "disabled_marker_exists": cache.join("disabled").exists(),
            "status": control::status_at(root),
        });
        // Write directly: libtest otherwise withholds a failed test's captured
        // assertions until the entire root suite ends, which can hit its limit.
        let _ = writeln!(std::io::stderr().lock(), "WINDOWS_LISTING_REFUSAL {state}");
        state
    }
    for mode in ["absent", "invalid", "disabled", "directory"] {
        let root = fixture();
        macro_rules! observed_step {
            ($phase:literal, $operation:expr $(,)?) => {{
                let result = $operation;
                let returned = match &result {
                    Ok(_) => "ok".to_owned(),
                    Err(error) => format!("error: {error}"),
                };
                let state = observed(root.path(), mode, $phase, &returned);
                result
                    .unwrap_or_else(|error| panic!("{mode}/{}: {error}; observed={state}", $phase))
            }};
        }
        let cache = root.path().join("listing-metadata");
        let canonical = observed_step!("canonical cache", crate::platform::canonical(&cache));
        let directory = observed_step!("pin cache", Directory::open(&canonical));
        observed_step!(
            "publish original cache",
            directory.write_new("index.sqlite3", b"unavailable original cache")
        );
        // Release the setup pin on the fixture root before the canonical writer reopens it.
        drop(directory);
        let index = cache.join("index.sqlite3");
        let before = identity(&index);
        let marker = cache.join("enabled");
        match mode {
            "absent" => observed_step!("remove enabled marker", fs::remove_file(&marker)),
            "invalid" => observed_step!("invalidate enabled marker", fs::write(&marker, b"0\n")),
            "disabled" => {
                observed_step!("write kill switch", fs::write(cache.join("disabled"), b""))
            }
            _ => {
                observed_step!("remove directory marker target", fs::remove_file(&marker));
                observed_step!("create invalid directory marker", fs::create_dir(&marker));
            }
        }
        let state = observed(root.path(), mode, "policy admission", "expect disabled");
        assert!(
            !enabled(root.path()),
            "{mode}: invalid policy was enabled; observed={state}"
        );
        let path = path(root.path());
        let value = record();
        let mut calls = 0;
        let written = write_at(root.path(), &path, &value, |publication| {
            calls += 1;
            assert!(
                publication.is_none(),
                "{mode}: disabled publication; observed={}",
                observed(
                    root.path(),
                    mode,
                    "canonical callback",
                    "unexpected advisory publication"
                )
            );
            storage::atomic_observed(&path, &value.to_string(), publication)
        });
        observed_step!("canonical write", written);
        let bytes = observed_step!("read canonical write", fs::read(&path));
        assert_eq!(
            bytes,
            value.to_string().as_bytes(),
            "{mode}: canonical write bytes changed"
        );
        let removed = remove_at(root.path(), &path, || {
            calls += 1;
            fs::remove_file(&path).map_err(|e| e.to_string())
        });
        observed_step!("canonical removal", removed);
        let state = observed(
            root.path(),
            mode,
            "canonical outcomes",
            &format!("calls={calls}; file_exists={}", path.exists()),
        );
        assert_eq!(
            calls, 2,
            "{mode}: each original runs exactly once; observed={state}"
        );
        assert!(
            !path.exists(),
            "{mode}: canonical removal left its file; observed={state}"
        );
        let step = observed_step!("background result", background_at(root.path(), &mut None));
        let state = observed(root.path(), mode, "background bounds", &format!("{step:?}"));
        assert_eq!(
            (step.entries, step.rows, step.bytes),
            (0, 0, 0),
            "{mode}: disabled background work; observed={state}"
        );
        assert!(
            !step.complete,
            "{mode}: disabled coverage was certified; observed={state}"
        );
        let after = identity(&index);
        let state = observed(
            root.path(),
            mode,
            "final cache",
            &format!("before={before:?}; after={after:?}"),
        );
        assert_eq!(
            after, before,
            "{mode}: original cache identity changed; observed={state}"
        );
        assert_eq!(
            fs::read(&index).unwrap(),
            b"unavailable original cache",
            "{mode}: original cache bytes changed; observed={state}"
        );
        assert!(
            !cache.join("coverage-lost.json").exists(),
            "{mode}: wrote lost coverage; observed={state}"
        );
        assert!(
            !cache.join("writer.lock").exists(),
            "{mode}: acquired an advisory writer; observed={state}"
        );
    }
}

#[test]
fn advisory_refusal_preserves_each_original_write_outcome_without_replay() {
    for outcome in ["success", "refused", "unknown"] {
        let root = fixture();
        let index = root.path().join("listing-metadata/index.sqlite3");
        assert!(!index.exists());
        let path = path(root.path());
        let original = record();
        let original_bytes = original.to_string();
        storage::atomic(&path, &original_bytes).unwrap();
        let before = identity(&path);
        let draft = root.path().join("draft.json");
        storage::atomic(&draft, "editable synthetic draft").unwrap();
        let draft_before = identity(&draft);
        let mut next = original;
        next["last_message"] = json!("New canonical reply");
        let mut calls = 0;
        let result = write_at(root.path(), &path, &next, |publication| {
            calls += 1;
            assert!(publication.is_none(), "no advisory witness was admitted");
            if outcome == "refused" {
                return Err("original write refused".into());
            }
            storage::atomic_observed(&path, &next.to_string(), publication)?;
            if outcome == "unknown" {
                Err("original write outcome unknown".into())
            } else {
                Ok("original write receipt")
            }
        });
        assert_eq!(
            result,
            match outcome {
                "refused" => Err("original write refused".into()),
                "unknown" => Err("original write outcome unknown".into()),
                _ => Ok("original write receipt"),
            }
        );
        assert_eq!(calls, 1, "{outcome}: never retry the canonical callback");
        assert!(
            index.is_file(),
            "{outcome}: advisory open must be attempted"
        );
        assert!(fs::read(&index).unwrap().is_empty());
        let expected = if outcome == "refused" {
            assert_eq!(identity(&path), before);
            original_bytes
        } else {
            next.to_string()
        };
        assert_eq!(fs::read(&path).unwrap(), expected.as_bytes());
        assert_eq!(identity(&draft), draft_before);
        assert_eq!(fs::read(&draft).unwrap(), b"editable synthetic draft");
        assert!(Store::read(root.path()).is_err());
        assert_eq!(control::status_at(root.path())["state"], "unsupported");
    }
}

#[test]
fn advisory_refusal_preserves_each_original_removal_outcome_without_replay() {
    for outcome in ["success", "refused", "unknown"] {
        let root = fixture();
        let index = root.path().join("listing-metadata/index.sqlite3");
        assert!(!index.exists());
        let path = path(root.path());
        let bytes = record().to_string();
        storage::atomic(&path, &bytes).unwrap();
        let before = identity(&path);
        let mut calls = 0;
        let result = remove_at(root.path(), &path, || {
            calls += 1;
            if outcome == "refused" {
                return Err("original removal refused".into());
            }
            fs::remove_file(&path).map_err(|e| e.to_string())?;
            if outcome == "unknown" {
                Err("original removal outcome unknown".into())
            } else {
                Ok("original removal receipt")
            }
        });
        assert_eq!(
            result,
            match outcome {
                "refused" => Err("original removal refused".into()),
                "unknown" => Err("original removal outcome unknown".into()),
                _ => Ok("original removal receipt"),
            }
        );
        assert_eq!(calls, 1, "{outcome}: never retry the canonical callback");
        assert!(
            index.is_file(),
            "{outcome}: advisory open must be attempted"
        );
        assert!(fs::read(&index).unwrap().is_empty());
        if outcome == "refused" {
            assert_eq!(identity(&path), before);
            assert_eq!(fs::read(&path).unwrap(), bytes.as_bytes());
        } else {
            assert!(!path.exists());
        }
        assert!(Store::read(root.path()).is_err());
        assert_eq!(control::status_at(root.path())["state"], "unsupported");
    }
}

#[test]
fn manual_opt_in_cannot_qualify_a_native_feed_or_namespace_durability() {
    let root = tempfile::tempdir().unwrap();
    control::automatic(root.path());
    assert!(!root.path().join("listing-metadata").exists());
    enable(root.path());
    assert!(enabled(root.path()));
    assert!(!changes::qualified());
    assert!(changes::Changes::new(root.path()).unwrap().is_none());
    assert_eq!(control::status_at(root.path())["state"], "unsupported");
    let directory = Directory::open(&crate::platform::canonical(root.path()).unwrap()).unwrap();
    assert_eq!(
        directory.sync().unwrap_err(),
        "Native namespace durability is unverified on this computer"
    );
    assert!(!root.path().join("listing-metadata/index.sqlite3").exists());
}

#[test]
fn verification_rechecks_the_fresh_named_private_file() {
    let root = fixture();
    let root = Directory::open(&crate::platform::canonical(root.path()).unwrap()).unwrap();
    let cache = root.child("listing-metadata").unwrap();
    let original = cache
        .write_new_file("index.sqlite3", b"verification fixture")
        .unwrap();
    let index = cache.path.join("index.sqlite3");
    let alias = cache.path.join("linked.sqlite3");
    let cache_path = cache.path.clone();
    let before = crate::platform::FileIdentity::of(&original).unwrap();
    drop(original);
    drop(cache);
    drop(root);
    fs::hard_link(&index, &alias).unwrap();
    let cache = Directory::open(&cache_path).unwrap();
    assert!(store::verification_index_metadata(&cache).is_err());
    drop(cache);
    fs::remove_file(alias).unwrap();
    let cache = Directory::open(&cache_path).unwrap();
    let after = store::verification_index_metadata(&cache).unwrap();
    assert_eq!((after.device, after.inode), (before.device, before.inode));
    drop(cache);
    fs::remove_file(index).unwrap();
    let cache = Directory::open(&cache_path).unwrap();
    assert!(
        store::verification_index_metadata(&cache)
            .unwrap_err()
            .is::<PublicationPending>()
    );
}
