use super::*;

#[cfg(target_os = "linux")]
use std::os::{
    fd::AsRawFd,
    unix::net::{SocketAddr, UnixDatagram},
};

#[cfg(target_os = "linux")]
struct TracedRoot {
    directory: tempfile::TempDir,
    short_path: Option<(File, PathBuf)>,
}

#[cfg(target_os = "linux")]
impl TracedRoot {
    fn path(&self) -> &Path {
        self.short_path
            .as_ref()
            .map_or(self.directory.path(), |(_, path)| path.as_path())
    }
}

#[cfg(target_os = "linux")]
fn traced_fixture() -> (TracedRoot, UnixDatagram) {
    let directory = fixture();
    let address = directory.path().join(publisher_trace::SOCKET_PATH);
    // Keep the fixture on the requested filesystem even with a long TMPDIR.
    // The test-owned descriptor keeps the short Linux address valid.
    let short_path = if SocketAddr::from_pathname(address).is_err() {
        let held = File::open(directory.path()).unwrap();
        let path = PathBuf::from(format!("/proc/self/fd/{}", held.as_raw_fd()));
        Some((held, path))
    } else {
        None
    };
    let root = TracedRoot {
        directory,
        short_path,
    };
    let socket = UnixDatagram::bind(root.path().join(publisher_trace::SOCKET_PATH)).unwrap();
    socket.set_nonblocking(true).unwrap();
    (root, socket)
}

#[cfg(target_os = "macos")]
use std::os::unix::net::UnixDatagram;

#[cfg(target_os = "macos")]
fn traced_fixture() -> (tempfile::TempDir, UnixDatagram) {
    // Default Darwin TMPDIR can already exceed the socket path limit.
    let directory = tempfile::tempdir_in("/private/tmp").unwrap();
    enable(directory.path());
    let socket = UnixDatagram::bind(directory.path().join(publisher_trace::SOCKET_PATH)).unwrap();
    socket.set_nonblocking(true).unwrap();
    (directory, socket)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn assert_trace(socket: &UnixDatagram, root: &Path, expected: [&str; 4]) -> u128 {
    let mut buffer = [0; 129];
    let length = socket.recv(&mut buffer).unwrap();
    assert!(length < buffer.len());
    let line = std::str::from_utf8(&buffer[..length]).unwrap();
    assert!(line.ends_with('\n'));
    let fields = line.split_ascii_whitespace().collect::<Vec<_>>();
    assert_eq!(fields.len(), 6, "{line}");
    assert_eq!(fields[..4], expected, "{line}");
    if expected[1] == "gap" {
        let marker: Value = serde_json::from_slice(
            &fs::read(root.join("listing-metadata/coverage-lost.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(marker["nonce"], fields[5]);
    } else {
        assert_eq!(fields[5], "-");
    }
    let wait = fields[4].parse().unwrap();
    assert_eq!(
        socket.recv(&mut buffer).unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    wait
}

#[test]
fn shared_maintenance_rechecks_intents_under_the_writer_gate() {
    let root = fixture();
    let root = root.path();
    let path = path(root);
    let key = Key::at(root, &path).unwrap();
    let value = record();
    let seed = Seed::encode(&key, &value).unwrap();
    let mut writer = Store::open(root).unwrap();
    let id = writer.reserve(&key, Some(&seed)).unwrap();
    // The compatibility worker's first read can observe a publisher in flight.
    let seen = Store::read(root).unwrap();
    let has_intent = |store: &Store| {
        store.db.query_row("SELECT EXISTS(SELECT 1 FROM intents)", [], |r| r.get::<_, bool>(0)).unwrap()
    };
    assert!(has_intent(&seen));
    let mut work = None;
    assert_eq!(repair::settle_abandoned(root, &mut work).unwrap().entries, 0);
    storage::atomic(&path, &value.to_string()).unwrap();
    let stamp = writer.source_stamp(&key).unwrap();
    writer.settle(&id, stamp.as_deref()).unwrap();
    drop(writer);
    assert!(has_intent(&seen));
    // Losing the race to settlement must not even start a directory census.
    let step = repair::settle_abandoned(root, &mut work).unwrap();
    assert_eq!((step.entries, step.rows, step.bytes), (0, 0, 0));
    drop(seen);
    let mut writer = Store::open(root).unwrap();
    assert!(!has_intent(&writer));
    assert_eq!(writer.db.query_row("SELECT serial FROM meta", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
    // A genuinely abandoned reservation still needs the ordinary repair.
    writer.reserve(&key, Some(&seed)).unwrap();
    drop(writer);
    for _ in 0..128 {
        repair::settle_abandoned(root, &mut work).unwrap();
        if !has_intent(&Store::read(root).unwrap()) {
            return;
        }
    }
    panic!("abandoned intent did not settle");
}

#[test]
fn publisher_busy_clears_without_marking_a_gap() {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let (root, trace) = traced_fixture();
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let root = fixture();
    let path = path(root.path());
    let value = record();
    // Finish SQLite setup before the fixture holds just the real writer gate.
    drop(Store::open(root.path()).unwrap());
    let gate = fs::OpenOptions::new()
        .write(true)
        .open(root.path().join("listing-metadata/writer.lock"))
        .unwrap();
    fs2::FileExt::try_lock_exclusive(&gate).unwrap();
    RELEASE_PUBLISHER_GATE_ON_BACKOFF.set(Some(gate));

    write_at(root.path(), &path, &value, |publication| {
        assert!(
            publication.is_some(),
            "writer did not reserve after the gate cleared"
        );
        storage::atomic_observed(&path, &value.to_string(), publication)
    })
    .unwrap();

    assert!(RELEASE_PUBLISHER_GATE_ON_BACKOFF.take().is_none());
    assert!(!root
        .path()
        .join("listing-metadata/coverage-lost.json")
        .exists());
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    assert!(
        assert_trace(
            &trace,
            root.path(),
            ["1", "retry_absorbed", "open", "publisher_busy"]
        ) > 0
    );
    let store = Store::open(root.path()).unwrap();
    assert_eq!(
        store
            .db
            .query_row("SELECT writes FROM meta", [], |row| row.get::<_, u64>(0))
            .unwrap(),
        1
    );
}

#[test]
fn publisher_busy_past_the_deadline_marks_a_gap() {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let (root, trace) = traced_fixture();
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let root = fixture();
    let path = path(root.path());
    let value = record();
    let holder = Store::open(root.path()).unwrap();

    let started = Instant::now();
    write_at(root.path(), &path, &value, |publication| {
        assert!(
            publication.is_none(),
            "writer admitted while the gate was still held"
        );
        assert!(started.elapsed() >= Duration::from_millis(50));
        storage::atomic_observed(&path, &value.to_string(), publication)
    })
    .unwrap();

    assert!(root
        .path()
        .join("listing-metadata/coverage-lost.json")
        .is_file());
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    assert_trace(
        &trace,
        root.path(),
        ["1", "gap", "prepare", "retry_exhausted"],
    );
    assert_eq!(fs::read_to_string(path).unwrap(), value.to_string());
    assert_eq!(
        holder
            .db
            .query_row("SELECT writes FROM meta", [], |row| row.get::<_, u64>(0))
            .unwrap(),
        0
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn publisher_gap_without_trace_listener_keeps_canonical_result() {
    let root = fixture();
    let path = path(root.path());
    let value = record();
    let _holder = Store::open(root.path()).unwrap();
    let listing = root.path().join("listing-metadata");
    let entries = || {
        fs::read_dir(&listing)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect::<std::collections::BTreeSet<_>>()
    };
    let mut expected = entries();
    expected.insert("coverage-lost.json".into());
    let mut calls = 0;
    write_at(root.path(), &path, &value, |publication| {
        assert!(publication.is_none());
        calls += 1;
        storage::atomic_observed(&path, &value.to_string(), publication)
    })
    .unwrap();
    assert_eq!(calls, 1);
    assert_eq!(entries(), expected);
    assert_eq!(fs::read_to_string(path).unwrap(), value.to_string());
}

#[cfg(target_os = "linux")]
#[test]
fn sqlite_open_race_reopens_before_the_single_reservation_and_source_write() {
    let (root, trace) = traced_fixture();
    drop(Store::open(root.path()).unwrap());
    let db = Connection::open(root.path().join("listing-metadata/index.sqlite3")).unwrap();
    db.execute_batch("PRAGMA locking_mode=EXCLUSIVE; BEGIN EXCLUSIVE").unwrap();
    RELEASE_SQLITE_ON_BACKOFF.set(Some(db));
    let path = path(root.path());
    let value = record();
    let mut calls = 0;
    write_at(root.path(), &path, &value, |publication| {
        calls += 1;
        assert!(publication.is_some());
        storage::atomic_observed(&path, &value.to_string(), publication)
    })
    .unwrap();
    assert_eq!(calls, 1);
    assert!(RELEASE_SQLITE_ON_BACKOFF.take().is_none());
    assert_trace(&trace, root.path(), ["1", "retry_absorbed", "open", "lock_contention"]);
    let store = Store::open(root.path()).unwrap();
    let counters = store.db.query_row("SELECT writes,revision FROM meta", [], |row| {
        Ok((row.get::<_, u64>(0)?, row.get::<_, u64>(1)?))
    }).unwrap();
    assert_eq!(counters, (1, 1));
}

#[cfg(target_os = "linux")]
#[test]
fn sqlite_writer_contention_is_distinct_from_publisher_gate_exhaustion() {
    let (root, trace) = traced_fixture();
    drop(Store::open(root.path()).unwrap());
    // An older/external SQLite writer can hold the transaction without the
    // separate publisher gate. No gate retry should be counted for this error.
    let db = Connection::open(root.path().join("listing-metadata/index.sqlite3")).unwrap();
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    let path = path(root.path());
    let value = record();
    write_at(root.path(), &path, &value, |publication| {
        assert!(publication.is_none());
        storage::atomic_observed(&path, &value.to_string(), publication)
    })
    .unwrap();
    assert_eq!(
        assert_trace(
            &trace,
            root.path(),
            ["1", "gap", "prepare", "lock_contention"]
        ),
        0
    );
    assert_eq!(fs::read_to_string(path).unwrap(), value.to_string());
}

#[cfg(target_os = "linux")]
#[test]
fn failed_settlement_is_an_other_gap_and_keeps_the_canonical_write() {
    let (root, trace) = traced_fixture();
    let path = path(root.path());
    let value = record();
    write_at(root.path(), &path, &value, |publication| {
        assert!(publication.is_some());
        storage::atomic(&path, &value.to_string())
    })
    .unwrap();
    assert_eq!(
        assert_trace(&trace, root.path(), ["1", "gap", "settle", "other"]),
        0
    );
    assert_eq!(fs::read_to_string(path).unwrap(), value.to_string());
}

#[test]
fn terminal_provider_and_id_publishers_are_covered_without_native_machine_identity() {
    let root = crate::host::staging::private_tempdir();
    let mut child = std::process::Command::new(std::env::current_exe().unwrap());
    child.args([
        "--exact",
        "state::listing_metadata::tests::writers::writer_fixture",
        "--ignored",
        "--test-threads=1",
    ]);
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("HGS_") {
            child.env_remove(key);
        }
    }
    let result = child
        .env("HOME", root.path())
        .env("HGS_STATE_DIR", root.path().join("state"))
        .env("HGS_CONFIG_DIR", root.path().join("config"))
        .env("TMUX_TMPDIR", root.path().join("tmux"))
        .env("ZERUS_LISTING_WRITER_FIXTURE", "1")
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
}

#[test]
#[ignore = "private child with isolated canonical roots"]
fn writer_fixture() {
    if std::env::var("ZERUS_LISTING_WRITER_FIXTURE").as_deref() != Ok("1") {
        return;
    }
    let root = root();
    private_dir(&root).unwrap();
    enable(&root);
    let mut expected = 0;
    let mut providers = Vec::new();
    for folder in storage::BINDING_DIRS {
        let mut value = record();
        let by_id = folder.ends_with("sessions");
        value["name"] = json!(if folder.starts_with("dsh/") {
            "dsh/example/one"
        } else if folder.starts_with("opencode/") {
            "opencode/example/one"
        } else {
            "codex/example/one"
        });
        value["layout"] = if by_id { json!("id") } else { Value::Null };
        let id = if by_id {
            string(&value, "session_id").to_owned()
        } else {
            storage::label_key(string(&value, "name"))
        };
        let path = root.join(folder).join(format!("{id}.json"));
        let provider = if folder.starts_with("dsh/") {
            Some(provider_binding::Provider::DeepSeek)
        } else if folder.starts_with("opencode/") {
            Some(provider_binding::Provider::OpenCode)
        } else {
            None
        };
        if let Some(provider) = provider {
            value["agent"] = json!(if folder.starts_with("dsh/") {
                "dsh"
            } else {
                "opencode"
            });
            value["backend"] = value["agent"].clone();
            value["conversation_id"] = json!(if folder.starts_with("dsh/") {
                "session-fixture"
            } else {
                "ses_fixture"
            });
            if by_id {
                storage::atomic(&path, &value.to_string()).unwrap();
            }
            provider.save(&mut value).unwrap();
        } else {
            storage::atomic_record(&path, &mut value).unwrap();
        }
        expected += 1;
        let store = Store::open(&root).unwrap();
        assert_eq!(
            store
                .db
                .query_row("SELECT count(*) FROM sources WHERE tombstone=0", [], |r| {
                    r.get::<_, i64>(0)
                })
                .unwrap(),
            expected,
            "missing publisher: {folder}"
        );
        let actual: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        if let Some(provider) = provider {
            providers.push((provider, actual.clone()));
        }
        let key = Key::at(&root, &path).unwrap();
        let (seed, stamp): (String, String) = store
            .db
            .query_row(
                "SELECT seed,stamp FROM sources WHERE source=?1",
                [&key.0],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(
            seed,
            Seed::encode(&key, &actual).unwrap(),
            "publisher parity: {folder}"
        );
        assert_eq!(Some(stamp), store.source_stamp(&key).unwrap());
        drop(store);
    }
    for (provider, value) in providers.into_iter().rev() {
        provider.remove(&value).unwrap();
        expected -= 1;
        let store = Store::open(&root).unwrap();
        assert_eq!(
            store
                .db
                .query_row("SELECT count(*) FROM sources WHERE tombstone=0", [], |r| {
                    r.get::<_, i64>(0)
                })
                .unwrap(),
            expected,
            "provider deletion publisher missing"
        );
    }
}
