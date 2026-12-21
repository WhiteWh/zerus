use super::*;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
mod live;

const ROWS: usize = 530;

#[test]
#[ignore = "private Watch subprocess"]
fn stream_fixture() {
    assert!(std::env::var_os("ZERUS_WATCH_PAGING_FIXTURE").is_some());
    let config = crate::config::Config::load().unwrap();
    assert_eq!(
        crate::watch::run(&config, &["--json".into()], false).unwrap(),
        0
    );
}

#[test]
#[ignore = "private listing-index subprocess"]
fn disable_index_fixture() {
    assert!(std::env::var_os("ZERUS_WATCH_PAGING_FIXTURE").is_some());
    let status = control::dispatch(&["disable".into(), "--json".into()]).unwrap();
    assert_eq!(status["state"], "disabled");
}

#[test]
#[ignore = "private ordinary listing subprocess"]
fn ordinary_listing_fixture() {
    assert!(std::env::var_os("ZERUS_WATCH_PAGING_FIXTURE").is_some());
    assert_eq!(
        crate::cli::dispatch(["ls", "--json", "--local", "--no-archives"].map(str::to_owned).to_vec())
            .unwrap(),
        0
    );
}

struct Fixture {
    root: tempfile::TempDir,
    state: PathBuf,
    names: BTreeSet<String>,
    work: Option<repair::Background>,
}

impl Fixture {
    fn new(count: usize) -> Self {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        for name in ["state", "config", "tmux"] {
            fs::create_dir(root.path().join(name)).unwrap();
        }
        fs::create_dir(state.join("telemetry")).unwrap();
        storage::atomic(&state.join(".lock"), "").unwrap();
        crate::state::watch_source::prepare_listing_paths(&state);
        enable(&state);
        let mut fixture = Self {
            root,
            state,
            names: BTreeSet::new(),
            work: None,
        };
        for number in 0..count {
            fixture.add(number);
        }
        fixture
    }

    fn binding(&self, name: &str) -> PathBuf {
        self.state
            .join(format!("{}.json", storage::label_key(name)))
    }

    fn add(&mut self, number: usize) -> String {
        self.add_agent(number, "codex")
    }

    fn add_agent(&mut self, number: usize, agent: &str) -> String {
        let name = format!("{agent}/example/row-{number:04}");
        let value = json!({"version":1,"name":name,"agent":agent,
            "session_id":uuid::Uuid::new_v4(),"run_id":uuid::Uuid::new_v4(),
            "conversation_id":uuid::Uuid::new_v4(),"phase":"interrupted","activity":"idle"});
        storage::atomic(&self.binding(&name), &value.to_string()).unwrap();
        assert!(self.names.insert(name.clone()));
        name
    }

    fn remove_first_source(&mut self) -> String {
        let name = self
            .names
            .iter()
            .min_by_key(|name| self.binding(name))
            .unwrap()
            .clone();
        fs::remove_file(self.binding(&name)).unwrap();
        assert!(self.names.remove(&name));
        name
    }

    fn index_path(&self) -> PathBuf {
        self.state.join("listing-metadata/certified/index.sqlite3")
    }

    fn reader(&self) -> Store {
        Store::read_listing(&self.state, store::Index::Certified).unwrap()
    }

    fn certificate(&self) -> PathBuf {
        let reader = self.reader();
        let cut = reader.active_cut().unwrap().unwrap();
        self.state.join("listing-coverage-v1").join(
            point::CERTIFICATES[point::certificate_slot(&reader, &cut).unwrap()],
        )
    }

    fn replace_prompt(&self, name: &str, body: &str) {
        let path = self.binding(name);
        let mut record: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        record["prompt"] = json!(body);
        storage::atomic(&path, &record.to_string()).unwrap();
    }

    // These checks need the staged transaction, including its rollback
    // hook. Host preemption during SQL reads must not turn them into a
    // different case (the zero-budget rebuild is covered separately).
    fn stage_next_point(&mut self) {
        self.work.as_mut().unwrap().next_point_budget = Some(Duration::from_secs(2));
    }

    fn publish_point(&mut self, before: &coverage::Cut) -> coverage::Cut {
        self.stage_next_point();
        let step = repair::background_for(&self.state, store::Index::Certified, &mut self.work)
            .unwrap();
        assert_eq!(step.cloned_rows, 0);
        assert!(step.started.is_none());
        let cut = step.published_cut.expect("bounded replacement did not publish");
        assert_eq!(cut.generation, before.generation);
        assert_eq!(cut.high_water, before.high_water + 1);
        assert!(self.reader().covers(&cut));
        cut
    }

    fn publish(&mut self, after: i64) -> (i64, i64) {
        // A fork in another test can inherit the previous writer until
        // exec. PublisherBusy occurs before opening either database. Wait
        // once for that same gate before counting any publication steps.
        match Store::open(&self.state) {
            Err(error) if error.is::<store::PublisherBusy>() => {
                await_writer_release(&self.state);
                drop(Store::open(&self.state).unwrap());
            }
            result => drop(result.unwrap()),
        }
        for _ in 0..2048 {
            let step = repair::background_for(&self.state, store::Index::Certified, &mut self.work)
                .unwrap();
            if step.complete {
                let store = self.reader();
                let cut = store.active_cut().unwrap().unwrap();
                if cut.generation > after {
                    assert!(store.covers(&cut));
                    let revision = store
                        .db
                        .query_row("SELECT revision FROM meta WHERE id=1", [], |r| r.get(0))
                        .unwrap();
                    return (cut.generation, revision);
                }
            }
        }
        panic!("worker did not certify a generation after {after}");
    }

    fn write_gate(&self, name: &str, value: &str) {
        storage::atomic(&self.root.path().join(name), value).unwrap();
    }

    fn held(&self, point: &str, stream: &mut Stream) -> String {
        self.held_child(point, &mut stream.child)
    }

    fn held_child(&self, point: &str, child: &mut Child) -> String {
        let gate = self.root.path().join(format!("{point}-entered"));
        let until = Instant::now() + Duration::from_secs(20);
        loop {
            if let Ok(value) = fs::read_to_string(&gate) {
                return value;
            }
            assert!(Instant::now() < until, "stream never reached {point}");
            assert!(
                child.try_wait().unwrap().is_none(),
                "fixture exited before {point}"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn command(&self, fixture: &str) -> Command {
        let mut command = Command::new(std::env::current_exe().unwrap());
        for (key, _) in std::env::vars_os() {
            if key.to_string_lossy().starts_with("HGS_") {
                command.env_remove(key);
            }
        }
        command
            .arg("--exact")
            .arg(format!(
                "state::listing_metadata::tests::watch_paging::{fixture}"
            ))
            .args(["--ignored", "--quiet", "--nocapture"])
            .env_remove("TMUX")
            .env_remove("TMUX_PANE")
            .env("HOME", self.root.path())
            .env("XDG_CONFIG_HOME", self.root.path().join("config"))
            .env("XDG_STATE_HOME", &self.state)
            .env("XDG_DATA_HOME", self.root.path().join("data"))
            .env("HGS_SELF", "example")
            .env("HGS_PEERS", "")
            .env("HGS_STATE_DIR", &self.state)
            .env("HGS_CONFIG_DIR", self.root.path().join("config"))
            .env("TMUX_TMPDIR", self.root.path().join("tmux"))
            .env("ZERUS_WATCH_PAGING_FIXTURE", self.root.path());
        command
    }

    fn stream(&self, point: &str) -> Stream {
        let mut command = self.command("stream_fixture");
        if self.root.path().join("profile").exists() {
            command
                .env("ZERUS_WATCH_PROFILE", "1")
                .stderr(fs::File::create(self.root.path().join("profile")).unwrap());
        }
        let mut child = command
            .env("ZERUS_WATCH_PAGING_PAUSE", point)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let (send, frames) = mpsc::sync_channel(64);
        let output = child.stdout.take().unwrap();
        std::thread::spawn(move || {
            for line in BufReader::new(output)
                .lines()
                .map_while(std::result::Result::ok)
            {
                // libtest writes its own lines around the real Watch stream.
                if let Ok(frame) = serde_json::from_str::<Value>(&line) {
                    if send.send(frame).is_err() {
                        break;
                    }
                }
            }
        });
        let mut stream = Stream {
            child,
            frames,
            deadline: Instant::now() + Duration::from_secs(45),
        };
        assert_eq!(stream.frame()["t"], "hello");
        stream
    }
}

struct Stream {
    child: Child,
    frames: Receiver<Value>,
    deadline: Instant,
}

impl Drop for Stream {
    fn drop(&mut self) {
        drop(self.child.stdin.take());
        let until = Instant::now() + Duration::from_secs(2);
        while self.child.try_wait().unwrap().is_none() {
            if Instant::now() >= until {
                let _ = self.child.kill();
                let _ = self.child.wait();
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

impl Stream {
    fn frame(&mut self) -> Value {
        self.frames
            .recv_timeout(self.deadline.saturating_duration_since(Instant::now()))
            .expect("Watch frame timed out")
    }

    fn ping(&mut self) {
        writeln!(
            self.child.stdin.as_mut().unwrap(),
            "{}",
            json!({"op":"ping","id":"gate"})
        )
        .unwrap();
    }

    fn quiescent_through_pong(&mut self) {
        loop {
            let frame = self.frame();
            if frame["t"] == "pong" {
                assert_eq!(frame["id"], "gate");
                return;
            }
            assert_eq!(
                frame["t"], "heartbeat",
                "published at an unverified cut: {frame}"
            );
        }
    }

    fn snapshot(&mut self, expected: &BTreeSet<String>) -> (i64, BTreeMap<String, String>) {
        self.snapshot_at(expected, 1, None)
    }

    fn snapshot_at(&mut self, expected: &BTreeSet<String>, cursor: i64, prompt: Option<(&str, &str)>) -> (i64, BTreeMap<String, String>) {
        let mut keys = BTreeMap::new();
        let mut page = 0;
        loop {
            let frame = self.frame();
            if frame["t"] == "heartbeat" {
                continue;
            }
            assert_eq!(
                (&frame["t"], &frame["topic"]),
                (&json!("snapshot"), &json!("catalog")),
                "{frame}"
            );
            assert_eq!(frame["cursor"], cursor);
            assert_eq!(frame["page"], page);
            page += 1;
            for item in frame["items"].as_array().unwrap() {
                let name = string(&item["row"], "name").to_owned();
                let key = string(item, "key").to_owned();
                if let Some((_, text)) = prompt.filter(|(target, _)| *target == name) {
                    assert_eq!(item["row"]["prompt"], text);
                }
                assert!(keys.insert(name, key).is_none());
            }
            if frame["last"] == true {
                assert!(keys.keys().eq(expected), "incorrect Watch roster: {keys:?}");
                let meta = self.frame();
                assert_eq!(
                    (&meta["t"], &meta["topic"]),
                    (&json!("snapshot"), &json!("catalog.meta"))
                );
                assert_eq!(meta["cursor"], frame["cursor"]);
                return (frame["cursor"].as_i64().unwrap(), keys);
            }
        }
    }

    fn listing_failure(&mut self, message: &str) {
        loop {
            let frame = self.frame();
            if frame["t"] == "heartbeat" {
                continue;
            }
            assert_eq!(
                frame["t"], "error",
                "published with an invalid store: {frame}"
            );
            assert_eq!(frame["topic"], "catalog");
            assert_eq!(frame["code"], "listing_failed");
            assert!(string(&frame, "message").contains(message), "{frame}");
            return;
        }
    }

    fn replacement_delta(&mut self, previous: i64, added: &str, removed: &str) {
        loop {
            let frame = self.frame();
            if frame["t"] == "heartbeat" {
                continue;
            }
            assert_eq!(frame["t"], "delta", "{frame}");
            assert_eq!(frame["topic"], "catalog");
            assert_eq!(frame["cursor"], previous + 1);
            let upsert = frame["upsert"].as_array().unwrap();
            assert_eq!(upsert.len(), 1, "{frame}");
            assert_eq!(upsert[0]["row"]["name"], added);
            let remove = frame["remove"].as_array().unwrap();
            assert_eq!(remove.len(), 1, "{frame}");
            assert_eq!(remove[0]["key"], removed);
            return;
        }
    }
}

fn damage_database(fixture: &Fixture) {
    let index = fixture.index_path();
    fs::write(&index, vec![b'x'; 4096]).unwrap();
}

#[test]
fn resident_cut_keeps_its_generation_when_only_directory_timestamps_change() {
    let mut fixture = Fixture::new(1);
    fixture.publish(0);
    let before = fixture.reader().active_cut().unwrap().unwrap();
    let directory = File::open(&fixture.state).unwrap();
    let modified = directory.metadata().unwrap().modified().unwrap();
    directory.set_modified(modified + Duration::from_secs(2)).unwrap();

    let step = repair::background_for(&fixture.state, store::Index::Certified, &mut fixture.work)
        .unwrap();
    assert!(step.complete);
    assert!(step.published_cut.is_none());
    let reader = fixture.reader();
    assert_eq!(reader.active_cut().unwrap().as_ref(), Some(&before));
    assert!(reader.covers(&before));
    let recorded: String = reader.db.query_row(
        "SELECT dirs FROM generations WHERE generation=?1",
        [before.generation],
        |row| row.get(0),
    ).unwrap();
    assert_eq!(recorded, repair::directories(&reader).unwrap());
}

#[test]
fn timestamp_census_checks_each_pinned_namespace_and_refuses_a_replaced_parent() {
    let mut fixture = Fixture::new(1);
    let bindings = fixture.state.join("bindings");
    fs::create_dir_all(&bindings).unwrap();
    let second = fixture.add(1);
    let original = fixture.binding(&second);
    let nested = bindings.join(original.file_name().unwrap());
    fs::rename(&original, &nested).unwrap();
    fixture.publish(0);
    let reader = fixture.reader();
    let recorded = repair::directories(&reader).unwrap();
    for path in [&fixture.state, &bindings] {
        let directory = File::open(path).unwrap();
        let modified = directory.metadata().unwrap().modified().unwrap();
        directory.set_modified(modified + Duration::from_secs(2)).unwrap();
    }
    assert!(repair::directories_match(&reader, &recorded).unwrap());

    // Keep the exact file and name, but replace the directory containing it.
    let old = fixture.root.path().join("old-bindings");
    fs::rename(&bindings, &old).unwrap();
    fs::create_dir(&bindings).unwrap();
    fs::rename(old.join(nested.file_name().unwrap()), &nested).unwrap();
    assert!(!repair::directories_match(&reader, &recorded).unwrap());
}

#[test]
fn selected_overlay_uses_the_newer_record_with_the_same_identity() {
    let mut fixture = Fixture::new(1);
    // Kimi's saved rows always require the canonical overlay.
    let name = fixture.add_agent(1, "kimi");
    fixture.publish(0);
    fixture.write_gate("armed", "");
    let mut stream = fixture.stream("overlay");
    fixture.held("overlay", &mut stream);
    fixture.replace_prompt(&name, "New canonical overlay");
    fixture.write_gate("overlay-release", "");
    let frame = loop {
        let frame = stream.frame();
        if frame["t"] != "heartbeat" {
            break frame;
        }
    };
    assert_eq!(frame["t"], "snapshot", "{frame}");
    assert_eq!(frame["topic"], "catalog");
    assert_eq!(frame["cursor"], 1);
    assert_eq!(frame["last"], true);
    let rows: BTreeMap<_, _> = frame["items"].as_array().unwrap().iter()
        .map(|item| (string(&item["row"], "name"), string(&item["row"], "prompt"))).collect();
    assert!(rows.keys().copied().eq(fixture.names.iter().map(String::as_str)), "{frame}");
    assert_eq!(rows[&name.as_str()], "New canonical overlay");
    let meta = stream.frame();
    assert_eq!(meta["topic"], "catalog.meta");
    assert_eq!(meta["cursor"], frame["cursor"]);
}

#[test]
fn watch_waits_for_a_matching_certificate_before_opening_a_walk() {
    let mut fixture = Fixture::new(1);
    let (generation, _) = fixture.publish(0);
    let original = fixture.reader().active_cut().unwrap().unwrap();
    let name = fixture.names.first().unwrap().clone();
    let source = fixture.binding(&name);
    let mut record: Value = serde_json::from_slice(&fs::read(&source).unwrap()).unwrap();
    record["prompt"] = json!("Settled before Watch admission");
    write_at(&fixture.state, &source, &record, |publication| {
        assert!(publication.is_some());
        storage::atomic_observed(&source, &record.to_string(), publication)
    })
    .unwrap();
    assert!(!fixture.reader().covers(&original));

    let state = fixture.state.clone();
    let started = Instant::now();
    let mut current_revision = None;
    let walk = WatchWalk::start_with_retry(&state, true, || {
        // The rejected read has closed its SQLite transaction. Complete the
        // writer before reopening so they cannot race to recover the WAL.
        assert!(started.elapsed() >= Duration::from_millis(20));
        assert!(current_revision.is_none(), "fresh certificate did not admit the next read");
        fixture.add(10);
        let (_, revision) = fixture.publish(generation);
        current_revision = Some(revision);
    }).unwrap();
    let current_revision = current_revision.expect("Watch must refuse the initial cut and wait");
    let page = walk.page(None, 10).unwrap();
    assert!(page.next.is_none());
    let listed = page.rows.iter().map(|(_, seed)| string(&seed["record"], "name").to_owned())
        .collect::<BTreeSet<_>>();
    assert_eq!(listed, fixture.names);
    let row = page.rows.iter().find(|(_, seed)| seed["record"]["name"] == name).unwrap();
    assert_eq!(row.1["record"]["prompt"], record["prompt"]);
    assert_eq!(walk.finish(&state).unwrap().0.revision(), current_revision);
}

#[test]
fn watch_refuses_an_unresolved_gap_or_intent_after_the_admission_wait() {
    for (gap_lost, initial) in [(true, true), (false, true), (true, false)] {
        let mut fixture = Fixture::new(1);
        fixture.publish(0);
        if gap_lost {
            gap(&fixture.state);
        } else {
            let key = Key::at(&fixture.state, &fixture.binding(fixture.names.first().unwrap())).unwrap();
            Store::open(&fixture.state).unwrap().reserve(&key, None).unwrap();
        }
        let started = Instant::now();
        let mut retries = 0;
        let error = match WatchWalk::start_with_retry(&fixture.state, initial, || retries += 1) {
            Ok(_) => panic!("Watch opened a walk without current coverage"),
            Err(error) => error,
        };
        assert!(publication_pending(&error), "{error}");
        let elapsed = started.elapsed();
        let slept = WatchWalk::admission_sleep(&error);
        assert_eq!(slept > Duration::ZERO, initial);
        assert!(slept <= elapsed);
        if initial {
            assert!(retries <= 6, "too many cold retries: {retries}");
        }
        eprintln!("Watch admission timed out after {elapsed:?}");
        assert!(elapsed >= Duration::from_millis(350), "{elapsed:?}");
        assert!(elapsed < Duration::from_secs(2), "{elapsed:?}");
    }
}

#[test]
fn watch_keeps_the_certified_roster_after_a_same_identity_write_before_admission() {
    let mut fixture = Fixture::new(1);
    let name = fixture.add_agent(1, "kimi");
    fixture.publish(0);
    fixture.replace_prompt(&name, "New record before the walk");
    let mut stream = fixture.stream("");
    let frame = loop {
        let frame = stream.frame();
        if frame["t"] != "heartbeat" {
            break frame;
        }
    };
    assert_eq!(frame["t"], "snapshot", "{frame}");
    assert_eq!(frame["last"], true);
    let rows = frame["items"].as_array().unwrap();
    assert_eq!(rows.len(), fixture.names.len());
    let row = rows.iter().find(|item| item["row"]["name"] == name).unwrap();
    assert_eq!(row["row"]["prompt"], "New record before the walk");
}

#[test]
fn a_certified_saved_write_at_the_first_publication_repairs_only_its_row() {
    let mut fixture = Fixture::new(3);
    fixture.publish(0);
    let initial = fixture.reader().active_cut().unwrap().unwrap();
    fixture.write_gate("profile", "");
    fixture.write_gate("armed", "");
    let mut stream = fixture.stream("final");
    fixture.held("final", &mut stream);
    let name = fixture.names.first().unwrap().clone();
    fixture.replace_prompt(&name, "Changed before the first publication");
    fixture.publish_point(&initial);
    fixture.write_gate("final-release", "");
    let frame = loop {
        let next = stream.frame();
        if next["t"] != "heartbeat" {
            break next;
        }
    };
    assert_eq!(frame["t"], "snapshot", "{frame}");
    let rows = frame["items"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    let changed = rows.iter().find(|r| r["row"]["name"] == name).unwrap();
    assert_eq!(
        changed["row"]["prompt"],
        "Changed before the first publication"
    );
    let profile = fs::read_to_string(fixture.root.path().join("profile")).unwrap();
    assert!(profile.contains("\"reprojected\":1"), "{profile}");
    assert_eq!(profile.matches("\"stage\":\"finish\"").count(), 1);
}

#[test]
fn watch_finishes_after_a_later_same_identity_write_to_an_opened_record() {
    let mut fixture = Fixture::new(0);
    let name = fixture.add_agent(1, "kimi");
    fixture.publish(0);
    fixture.write_gate("armed", "");
    let mut stream = fixture.stream("final");
    fixture.held("final", &mut stream);
    fixture.replace_prompt(&name, "New record after projection");
    fixture.write_gate("final-release", "");
    stream.snapshot(&fixture.names);
}

#[test]
fn relaunch_during_an_overlay_refuses_the_original_walk() {
    let mut fixture = Fixture::new(0);
    let name = fixture.add_agent(1, "kimi");
    let (generation, _) = fixture.publish(0);
    fixture.write_gate("armed", "");
    let mut stream = fixture.stream("overlay");
    fixture.held("overlay", &mut stream);
    let path = fixture.binding(&name);
    let mut record: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    record["run_id"] = json!(uuid::Uuid::new_v4());
    storage::atomic(&path, &record.to_string()).unwrap();
    stream.ping();
    fixture.write_gate("overlay-release", "");
    stream.quiescent_through_pong();
    fixture.publish(generation);
    stream.snapshot(&fixture.names);
}

#[test]
fn watch_can_publish_one_complete_generation_behind_and_then_catch_up() {
    let mut fixture = Fixture::new(1);
    let original_names = fixture.names.clone();
    let (generation, _) = fixture.publish(0);
    fixture.write_gate("armed", "");
    let mut stream = fixture.stream("final");
    fixture.held("final", &mut stream);
    let added = fixture.add(2);
    fixture.publish(generation);
    fixture.write_gate("final-release", "");
    let (cursor, _) = stream.snapshot(&original_names);
    for _ in 0..32 {
        let frame = stream.frame();
        if frame["topic"] == "catalog" {
            assert_eq!(frame["t"], "delta", "{frame}");
            assert_eq!(frame["cursor"], cursor + 1);
            assert_eq!(frame["upsert"][0]["row"]["name"], added);
            return;
        }
    }
    panic!("the Watch catalog did not catch up");
}

#[test]
fn an_ordinary_read_retains_one_generation_and_refuses_more_than_three_steps_behind() {
    for advances in [3, 4] {
        let mut fixture = Fixture::new(2);
        let original_names = fixture.names.clone();
        let (mut generation, _) = fixture.publish(0);
        let reader = pages::Reader::open_unpaged(&fixture.state).unwrap();
        let cut = reader.admit(None).unwrap();
        let first = reader.cut_page(&cut, None, 1).unwrap();
        for i in 0..advances {
            fixture.add(10 + i);
            (generation, _) = fixture.publish(generation);
        }
        let last = reader.cut_page(&cut, first.next.as_ref(), 1).unwrap();
        assert!(last.next.is_none());
        let names = first.rows.into_iter().chain(last.rows)
            .map(|(_, seed)| string(&seed["record"], "name").to_owned())
            .collect::<BTreeSet<_>>();
        assert_eq!(names, original_names);
        let result = reader.verify_end(&cut);
        if advances == 3 {
            result.unwrap();
        } else {
            let error = result.unwrap_err();
            assert!(publication_pending(&error), "{error}");
        }
    }
}

#[test]
fn ordinary_listing_publishes_the_admitted_generation_after_three_rebuilds() {
    let mut fixture = Fixture::new(1);
    let original = fixture.names.clone();
    let (mut generation, _) = fixture.publish(0);
    let mut child = fixture.command("ordinary_listing_fixture")
        .env("ZERUS_LISTING_PAUSE_POINT", "closed")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn().unwrap();
    let until = Instant::now() + Duration::from_secs(8);
    while !fixture.state.join("reader-closed").exists() {
        if Instant::now() >= until || child.try_wait().unwrap().is_some() {
            let _ = child.kill();
            let output = child.wait_with_output().unwrap();
            panic!("listing did not reach publication: {}", String::from_utf8_lossy(&output.stderr));
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    for i in 0..3 {
        fixture.add(10 + i);
        (generation, _) = fixture.publish(generation);
    }
    fs::write(fixture.state.join("worker-closed"), "").unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let stdout = String::from_utf8(output.stdout).unwrap();
    let body: Value = serde_json::from_str(stdout.lines().find(|line| line.starts_with('{')).unwrap()).unwrap();
    let names = body["sessions"].as_array().unwrap().iter()
        .map(|row| string(row, "name").to_owned()).collect::<BTreeSet<_>>();
    assert_eq!(names, original);
}

#[test]
fn a_nonregular_selected_overlay_is_a_hard_watch_error() {
    let mut fixture = Fixture::new(0);
    let name = fixture.add_agent(0, "kimi");
    fixture.publish(0);
    fixture.write_gate("armed", "");
    let mut stream = fixture.stream("overlay");
    fixture.held("overlay", &mut stream);
    let path = fixture.binding(&name);
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    fixture.write_gate("overlay-release", "");
    stream.listing_failure("Selected listing source is not regular");
}

#[test]
fn retired_and_retained_continuations_restart_with_a_certified_replacement() {
    for retire in [false, true] {
        let mut fixture = Fixture::new(ROWS);
        let (first, _) = fixture.publish(0);
        fixture.write_gate("armed", "");
        let mut stream = fixture.stream("continuation");
        fixture.held("continuation", &mut stream);
        fixture.remove_first_source();
        fixture.add(ROWS);
        let (second, _) = fixture.publish(first);
        if retire {
            fixture.add(ROWS + 1);
            let (third, _) = fixture.publish(second);
            // Collection runs at the start of a worker batch and retains
            // the active generation and its immediate predecessor.
            fixture.add(ROWS + 2);
            fixture.publish(third);
        }
        let was_retained = fixture
            .reader()
            .db
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM generations WHERE generation=?1 AND complete=1)",
                [first],
                |row| row.get::<_, bool>(0),
            )
            .unwrap();
        assert_eq!(was_retained, !retire);
        stream.ping();
        fixture.write_gate("continuation-release", "");
        stream.quiescent_through_pong();
        stream.snapshot(&fixture.names);
    }
}

#[test]
fn supersession_waits_for_coverage_of_the_intact_new_generation() {
    let mut fixture = Fixture::new(ROWS);
    let (first, _) = fixture.publish(0);
    let certificate = fixture.certificate();
    let old = fs::read_to_string(&certificate).unwrap();
    fixture.write_gate("armed", "");
    let mut stream = fixture.stream("continuation");
    fixture.held("continuation", &mut stream);
    fixture.remove_first_source();
    fixture.add(ROWS);
    fixture.publish(first);
    let certificate = fixture.certificate();
    let certified = fs::read_to_string(&certificate).unwrap();
    storage::atomic(&certificate, &old).unwrap();
    stream.ping();
    fixture.write_gate("continuation-release", "");
    stream.quiescent_through_pong();
    storage::atomic(&certificate, &certified).unwrap();
    stream.snapshot(&fixture.names);
}

#[test]
fn cold_watch_paths_do_not_invalidate_the_first_published_roster() {
    let mut fixture = Fixture::new(1);
    for name in [".lock", "metadata-cache", "scan-cache", "telemetry"] {
        assert!(fixture.state.join(name).exists(), "{name}");
    }
    fixture.publish(0);
    let before = repair::directories_at(&Directory::open(&fixture.state).unwrap()).unwrap();
    crate::state::watch_source::prepare_listing_paths(&fixture.state);
    let step = repair::background_for(&fixture.state, store::Index::Certified, &mut fixture.work).unwrap();
    assert!(step.complete && step.published_cut.is_none());
    assert_eq!(step.cloned_rows, 0);
    assert_eq!(repair::directories_at(&Directory::open(&fixture.state).unwrap()).unwrap(), before);
}

#[test]
fn saved_burst_keeps_a_complete_predecessor_and_checks_the_entire_interval() {
    let mut fixture = Fixture::new(20);
    fixture.publish(0);
    let original = fixture.reader().active_cut().unwrap().unwrap();
    let applied = watch::WatchCut::observe(&fixture.state).unwrap();
    for name in &fixture.names {
        fixture.replace_prompt(name, "A single burst");
    }
    fixture.stage_next_point();
    let step = repair::background_for(&fixture.state, store::Index::Certified, &mut fixture.work).unwrap();
    assert_eq!(step.cloned_rows, 0);
    let cut = step.published_cut.unwrap();
    assert_eq!(cut.generation, original.generation);
    assert_eq!(cut.high_water, original.high_water + 20);
    let watch::SavedChange::Replace(batch) = applied.saved_change(&fixture.state).unwrap() else { panic!() };
    assert_eq!(batch.rows.len(), 20);
    batch.verify(&fixture.state).unwrap();
    let cursor = pages::Cursor::after_cut(&original, "");
    let reader = fixture.reader();
    let old = reader.page_limit(Some(&cursor), 128).unwrap();
    assert_eq!(old.rows.len(), 20);
    assert!(old.rows.iter().all(|(_, v)| v["record"]["prompt"] != "A single burst"));
    let current = reader.page_limit(None, 128).unwrap();
    assert_eq!(current.rows.len(), 20);
    assert!(current.rows.iter().all(|(_, v)| v["record"]["prompt"] == "A single burst"));
    drop(reader);
    let writer = Store::open_index(&fixture.state, store::Index::Certified).unwrap();
    writer.db.execute("DELETE FROM point_versions WHERE until_revision=?1", [cut.high_water - 1]).unwrap();
    assert!(fixture.reader().page_limit(Some(&cursor), 1).is_err());
    assert!(applied.saved_change(&fixture.state).is_err());
}

#[test]
fn closing_without_a_write_keeps_the_cut_but_never_hides_a_second_source() {
    let mut fixture = Fixture::new(4);
    fixture.publish(0);
    let cut = fixture.reader().active_cut().unwrap().unwrap();
    let first = fixture.binding(fixture.names.first().unwrap());
    let second = fixture.names.last().unwrap().clone();
    let close = || drop(fs::OpenOptions::new().append(true).open(&first).unwrap());
    close();
    fixture.stage_next_point();
    let step = repair::background_for(&fixture.state, store::Index::Certified, &mut fixture.work).unwrap();
    assert!(step.done && step.complete && step.entries > 0 && step.bytes > 0, "{step:?}");
    assert!(step.started.is_none() && step.published_cut.is_none());
    assert_eq!((step.rows, step.cloned_rows), (0, 0));
    assert_eq!(fixture.reader().active_cut().unwrap().as_ref(), Some(&cut));

    fixture.replace_prompt(&second, "First real write");
    let current = fixture.publish_point(&cut);
    close();
    fixture.replace_prompt(&second, "Mixed with a duplicate");
    let (_, revision) = fixture.publish(current.generation);
    // Reconciliation journals both dirty keys, including the duplicate.
    assert_eq!(revision, current.high_water + 2);
    let page = fixture.reader().page_limit(None, 128).unwrap();
    assert!(page.rows.iter().any(|(_, v)| v["record"]["prompt"] == "Mixed with a duplicate"));
}

#[test]
fn accounting_counts_one_start_across_all_committed_slices() {
    let mut fixture = Fixture::new(270);
    drop(Store::open(&fixture.state).unwrap());
    let mut counts = accounting::Accounting::new();
    for change in [false, true] {
        if change {
            fixture.replace_prompt(fixture.names.first().unwrap(), "Rebuild once");
            fixture.work.as_mut().unwrap().next_point_budget = Some(Duration::ZERO);
        }
        let mut slices = 0;
        for _ in 0..2048 {
            let stats = repair::background_for(
                &fixture.state, store::Index::Certified, &mut fixture.work,
            ).unwrap();
            counts.record(&stats);
            slices += 1;
            if stats.published_cut.is_some() {
                break;
            }
        }
        assert!((3..2048).contains(&slices));
        let sample = json!(counts);
        assert_eq!(sample["censuses"], json!({"stream_start":1}));
        if change {
            assert_eq!(sample["clones"], json!({"deadline":1}));
            assert_eq!(sample["cloned_rows"], 270);
        } else {
            assert_eq!(sample["clones"], json!({}));
            assert_eq!(sample["cloned_rows"], 0);
        }
    }
}

#[test]
fn expired_point_budget_rebuilds_the_burst_in_a_new_generation() {
    let mut fixture = Fixture::new(20);
    let (generation, revision) = fixture.publish(0);
    for name in &fixture.names {
        fixture.replace_prompt(name, "Rebuild this burst");
    }
    fixture.work.as_mut().unwrap().next_point_budget = Some(Duration::ZERO);
    let (_, rebuilt) = fixture.publish(generation);
    assert_eq!(rebuilt, revision + 20);
    let current = fixture.reader().page_limit(None, 128).unwrap();
    assert_eq!(current.rows.len(), 20);
    assert!(current.rows.iter().all(|(_, v)| v["record"]["prompt"] == "Rebuild this burst"));
}

#[test]
fn held_watch_recovers_two_replacements_from_its_applied_cut_in_one_delta() {
    let mut fixture = Fixture::new(2);
    fixture.publish(0);
    let original = fixture.reader().active_cut().unwrap().unwrap();
    fixture.write_gate("armed", "");
    let mut stream = fixture.stream("point-open");
    let (cursor, keys) = stream.snapshot(&fixture.names);
    fixture.held("point-open", &mut stream);
    let names: Vec<_> = fixture.names.iter().cloned().collect();
    fixture.replace_prompt(&names[0], "First independent point");
    let first = fixture.publish_point(&original);
    fixture.replace_prompt(&names[1], "Second independent point");
    fixture.publish_point(&first);
    stream.ping();
    fixture.write_gate("point-open-release", "");
    stream.quiescent_through_pong();
    let frame = stream.frame();
    assert_eq!(frame["t"], "delta", "{frame}");
    assert_eq!(frame["cursor"], cursor + 1);
    assert_eq!(frame["remove"], json!([]));
    let upserts: BTreeMap<_, _> = frame["upsert"].as_array().unwrap().iter()
        .map(|item| (string(item, "key"), string(&item["row"], "prompt"))).collect();
    assert_eq!(upserts, BTreeMap::from([
        (keys[&names[0]].as_str(), "First independent point"),
        (keys[&names[1]].as_str(), "Second independent point"),
    ]));
}

#[test]
fn held_point_stamp_recheck_withholds_the_superseded_row() {
    let mut fixture = Fixture::new(1);
    fixture.publish(0);
    let original = fixture.reader().active_cut().unwrap().unwrap();
    let mut stream = fixture.stream("point-final");
    let (cursor, _) = stream.snapshot(&fixture.names);
    let name = fixture.names.iter().next().unwrap().clone();
    fixture.write_gate("armed", "");
    fixture.replace_prompt(&name, "Staged replacement");
    let staged = fixture.publish_point(&original);
    fixture.held("point-final", &mut stream);

    // Rewrite in place so the source version changes without a directory
    // membership change. The old certificate alone cannot authorize emission.
    let path = fixture.binding(&name);
    let mut record: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    record["prompt"] = json!("Newer canonical replacement");
    fs::write(&path, record.to_string()).unwrap();
    stream.ping();
    fixture.write_gate("point-final-release", "");
    stream.quiescent_through_pong();
    fixture.publish_point(&staged);
    let frame = stream.frame();
    assert_eq!(frame["t"], "delta", "{frame}");
    assert_eq!(frame["cursor"], cursor + 1);
    assert_eq!(frame["upsert"][0]["row"]["prompt"], "Newer canonical replacement");
}

#[test]
fn disable_at_the_held_point_boundary_restarts_with_legacy_on_the_same_stream() {
    let mut fixture = Fixture::new(1);
    fixture.publish(0);
    let original = fixture.reader().active_cut().unwrap().unwrap();
    let mut stream = fixture.stream("point-final");
    let (cursor, _) = stream.snapshot(&fixture.names);
    let name = fixture.names.iter().next().unwrap().clone();
    fixture.write_gate("armed", "");
    fixture.replace_prompt(&name, "Staged replacement");
    fixture.publish_point(&original);
    fixture.held("point-final", &mut stream);
    let disabled = fixture.command("disable_index_fixture").output().unwrap();
    assert!(disabled.status.success(), "{}", String::from_utf8_lossy(&disabled.stderr));
    fixture.replace_prompt(&name, "Legacy replacement after disable");
    fixture.write_gate("point-final-release", "");
    let frame = stream.frame();
    assert_eq!(frame["t"], "delta", "{frame}");
    assert_eq!(frame["cursor"], cursor + 1);
    assert_eq!(frame["upsert"][0]["row"]["prompt"], "Legacy replacement after disable");
}

#[test]
fn point_publications_retain_one_predecessor_and_restart_a_held_watch_walk() {
    let mut fixture = Fixture::new(ROWS);
    fixture.publish(0);
    let original = fixture.reader().active_cut().unwrap().unwrap();
    fixture.write_gate("armed", "");
    let mut stream = fixture.stream("continuation");
    fixture.held("continuation", &mut stream);
    let name = fixture.names.iter().last().unwrap().clone();
    let source = fixture.binding(&name);
    let source = source.file_name().unwrap().to_str().unwrap();
    // Seek immediately before the changed source, regardless of its rank.
    let seek = &source[..source.len() - 1];
    fixture.replace_prompt(&name, "First saved prompt");
    let first = fixture.publish_point(&original);
    fixture.replace_prompt(&name, "Second saved prompt");
    let second = fixture.publish_point(&first);
    let reader = fixture.reader();
    let retained = reader.page_limit(Some(&pages::Cursor::after_cut(&first, seek)), 1).unwrap();
    assert!(!retained.fresh);
    assert_eq!(retained.rows[0].1["record"]["prompt"], "First saved prompt");
    let current = reader.page_limit(Some(&pages::Cursor::after_cut(&second, seek)), 1).unwrap();
    assert!(current.fresh);
    assert_eq!(current.rows[0].1["record"]["prompt"], "Second saved prompt");
    assert!(reader.page_limit(Some(&pages::Cursor::after_cut(&original, seek)), 1)
        .err().unwrap().to_string().contains("retired"));
    drop(reader);
    stream.ping();
    fixture.write_gate("continuation-release", "");
    stream.quiescent_through_pong();
    stream.snapshot(&fixture.names);
}

#[test]
fn a_replacement_between_the_idle_drain_and_directory_check_uses_its_queued_event() {
    let mut fixture = Fixture::new(8);
    fixture.publish(0);
    let cut = fixture.reader().active_cut().unwrap().unwrap();
    let applied = WatchCut::observe(&fixture.state).unwrap();
    let path = fixture.binding(fixture.names.iter().next().unwrap());
    fixture.work.as_mut().unwrap().after_idle_drain = Some(Box::new(move || {
        let mut record: Value = serde_json::from_slice(&fs::read(&path)?)?;
        record["prompt"] = json!("Arrived just after the drain");
        checked(storage::atomic(&path, &record.to_string()))
    }));
    fixture.publish_point(&cut);
    let watch::SavedChange::Replace(batch) = applied.saved_change(&fixture.state).unwrap() else { panic!() };
    batch.verify(&fixture.state).unwrap();
    assert_eq!(batch.rows[0].row["prompt"], "Arrived just after the drain");
}

#[test]
fn busy_gate_preserves_prepared_events_and_includes_later_writes() {
    let mut fixture = Fixture::new(4);
    fixture.publish(0);
    let cut = fixture.reader().active_cut().unwrap().unwrap();
    let applied = WatchCut::observe(&fixture.state).unwrap();
    let gate = Store::open(&fixture.state).unwrap();
    fixture.replace_prompt(fixture.names.first().unwrap(), "Before contention");
    let step = repair::background_for(&fixture.state, store::Index::Certified, &mut fixture.work).unwrap();
    assert!(!step.done && step.entries == 0);
    fixture.replace_prompt(fixture.names.last().unwrap(), "During contention");
    drop(gate);
    fixture.stage_next_point();
    let step = repair::background_for(&fixture.state, store::Index::Certified, &mut fixture.work).unwrap();
    assert_eq!(step.cloned_rows, 0);
    let after = step.published_cut.unwrap();
    assert_eq!(after.generation, cut.generation);
    assert_eq!(after.high_water, cut.high_water + 2);
    let watch::SavedChange::Replace(batch) = applied.saved_change(&fixture.state).unwrap() else { panic!() };
    batch.verify(&fixture.state).unwrap();
    let mut prompts: Vec<_> = batch.rows.iter().map(|r| r.row["prompt"].as_str().unwrap()).collect();
    prompts.sort();
    assert_eq!(prompts, ["Before contention", "During contention"]);
}

#[test]
fn a_full_native_page_can_continue_once_and_never_admits_a_partial_burst() {
    for case in ["last_page", "still_full", "delete"] {
        let mut fixture = Fixture::new(4);
        fixture.publish(0);
        let cut = fixture.reader().active_cut().unwrap().unwrap();
        let name = fixture.names.first().unwrap().clone();
        fixture.replace_prompt(&name, "First page");
        // Each unrelated directory produces IN_CREATE and IN_DELETE.
        let noise = fixture.state.join("fixture-cache");
        for _ in 0..if case == "still_full" { 270 } else { 130 } {
            fs::create_dir(&noise).unwrap();
            fs::remove_dir(&noise).unwrap();
        }
        let step = repair::background_for(&fixture.state, store::Index::Certified, &mut fixture.work).unwrap();
        assert_eq!((step.entries, step.cloned_rows), (256, 0));
        assert!(step.continuing && step.published_cut.is_none());
        assert_eq!(fixture.reader().active_cut().unwrap().unwrap(), cut);
        if case == "delete" {
            fs::remove_file(fixture.binding(&name)).unwrap();
        }
        fixture.stage_next_point();
        let step = repair::background_for(&fixture.state, store::Index::Certified, &mut fixture.work).unwrap();
        assert!(!step.continuing && step.entries <= 256);
        if case == "last_page" {
            assert_eq!(step.cloned_rows, 0);
            let after = step.published_cut.unwrap();
            assert_eq!(after.generation, cut.generation);
            assert_eq!(after.high_water, cut.high_water + 1);
            assert!(fixture.reader().covers(&after));
        } else {
            let generation = step.published_cut.map(|c| c.generation)
                .unwrap_or_else(|| fixture.publish(cut.generation).0);
            assert!(generation > cut.generation);
            if case == "delete" {
                let reader = fixture.reader();
                let count: i64 = reader.db.query_row("SELECT count(*) FROM snapshots WHERE generation=?1",
                    [generation], |row| row.get(0)).unwrap();
                assert_eq!(count, 3);
            }
        }
    }
}

#[test]
fn cache_creation_during_settling_keeps_the_verified_generation() {
    let mut fixture = Fixture::new(4);
    fixture.publish(0);
    let cut = fixture.reader().active_cut().unwrap().unwrap();
    fs::create_dir(fixture.state.join("fixture-cache")).unwrap();
    let cache = fixture.state.join("another-fixture-cache");
    let root = fixture.state.clone();
    fixture.work.as_mut().unwrap().during_idle_settle = Some(Box::new(move || {
        let _writer = Store::open(&root)?;
        fs::create_dir(cache)?;
        Ok(())
    }));
    let step = repair::background_for(&fixture.state, store::Index::Certified, &mut fixture.work).unwrap();
    assert!(fixture.state.join("another-fixture-cache").is_dir());
    assert!(step.done && step.complete && step.published_cut.is_none());
    assert_eq!(step.cloned_rows, 0);
    let reader = fixture.reader();
    assert_eq!(reader.active_cut().unwrap().unwrap(), cut);
    assert!(reader.covers(&cut));
    let dirs: String = reader.db.query_row("SELECT dirs FROM generations WHERE generation=?1",
        [cut.generation], |row| row.get(0)).unwrap();
    assert_eq!(dirs, repair::directories(&reader).unwrap());
}

#[test]
fn canonical_saved_probe_checks_only_the_exception_without_a_safety_walk() {
    let mut fixture = Fixture::new(4);
    let file = fixture.binding(fixture.names.first().unwrap());
    let mut row: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    row["pausing"] = json!(false);
    storage::atomic(&file, &row.to_string()).unwrap();
    fixture.publish(0);
    fixture.write_gate("profile", "");
    fixture.write_gate("armed", "");
    let mut stream = fixture.stream("refresh");
    stream.snapshot(&fixture.names);
    fixture.held("refresh", &mut stream);
    stream.ping();
    stream.quiescent_through_pong();
    fixture.write_gate("refresh-release", "");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        std::thread::sleep(Duration::from_millis(25));
        stream.ping();
        stream.quiescent_through_pong();
        let log = fs::read_to_string(fixture.root.path().join("profile")).unwrap();
        let counters = log.lines().rev().find_map(|s| s.strip_prefix("ZERUS_WATCH_COUNTERS=")).unwrap();
        let report: Value = serde_json::from_str(counters).unwrap();
        if report["last_refresh"]["finish_us"].as_u64().unwrap() != 0 {
            assert_eq!(report["counts"]["saved_sources"], 3);
            assert_eq!(report["counts"]["full_walks"], 1);
            assert_eq!(report["counts"]["scheduled"], json!({}));
            break;
        }
        assert!(Instant::now() < deadline, "canonical probe did not finish");
    }
}

#[test]
fn probe_worker_leaves_the_control_loop_available() {
    let mut fixture = Fixture::new(1);
    fixture.publish(0);
    fixture.write_gate("armed", "");
    let mut stream = fixture.stream("refresh");
    stream.snapshot(&fixture.names);
    fixture.held("refresh", &mut stream);
    stream.ping();
    stream.deadline = Instant::now() + Duration::from_secs(3);
    stream.quiescent_through_pong();
    fixture.write_gate("refresh-release", "");
}

#[test]
fn distinct_source_bursts_renew_the_base_without_cloning_or_losing_the_predecessor() {
    let mut fixture = Fixture::new(96);
    fixture.publish(0);
    let original = fixture.reader().active_cut().unwrap().unwrap();
    let walking = WatchWalk::start(&fixture.state, false).unwrap();
    let applied = WatchCut::observe(&fixture.state).unwrap();
    assert!(!walking.retired(&fixture.state));
    let names: Vec<_> = fixture.names.iter().cloned().collect();
    let mut cut = original.clone();
    for (index, chunk) in names.chunks(16).enumerate() {
        let held = WatchCut::observe(&fixture.state).unwrap();
        for name in chunk {
            fixture.replace_prompt(name, "Changed");
        }
        fixture.stage_next_point();
        let step = repair::background_for(&fixture.state, store::Index::Certified, &mut fixture.work).unwrap();
        assert_eq!(step.cloned_rows, 0);
        let previous = cut;
        cut = step.published_cut.unwrap();
        assert_eq!(cut.generation, original.generation);
        assert_eq!(cut.high_water, previous.high_water + 16);
        // Even a 16-row successor can repair the walk. Only the next
        // publication retires the original cut.
        assert_eq!(walking.retired(&fixture.state), index > 0);
        if index > 0 {
            assert!(matches!(applied.saved_change(&fixture.state).unwrap(), watch::SavedChange::Rebuild));
            let progress = applied.saved_progress(&fixture.state, previous.high_water).unwrap().unwrap();
            progress.verify(&fixture.state).unwrap();
            assert_eq!(progress.through, cut.high_water);
            assert_eq!(progress.rows.len(), 16);
        }
        let watch::SavedChange::Replace(batch) = held.saved_change(&fixture.state).unwrap() else { panic!() };
        assert_eq!(batch.rows.len(), 16);
        batch.verify(&fixture.state).unwrap();
        let reader = fixture.reader();
        let base: i64 = reader.db.query_row("SELECT base_revision FROM point_frontier", [], |row| row.get(0)).unwrap();
        assert_eq!(base, original.high_water + (index as i64 / 2) * 32);
        for (cursor, changed) in [(Some(pages::Cursor::after_cut(&previous, "")), index * 16),
                                 (None, (index + 1) * 16)] {
            let page = reader.page_limit(cursor.as_ref(), 128).unwrap();
            assert_eq!(page.rows.len(), names.len());
            for (_, row) in &page.rows {
                let name = row["record"]["name"].as_str().unwrap();
                assert_eq!(row["record"]["prompt"] == "Changed", names[..changed].iter().any(|n| n == name));
            }
        }
    }
}

#[test]
fn renewing_the_base_needs_intact_sources_and_rolls_back_with_the_batch() {
    let mut fixture = Fixture::new(33);
    fixture.publish(0);
    let original = fixture.reader().active_cut().unwrap().unwrap();
    let names: Vec<_> = fixture.names.iter().cloned().collect();
    for group in names[..32].chunks(16) {
        for name in group {
            fixture.replace_prompt(name, "Committed");
        }
        fixture.stage_next_point();
        let step = repair::background_for(&fixture.state, store::Index::Certified, &mut fixture.work).unwrap();
        assert_eq!(step.published_cut.unwrap().generation, original.generation);
    }
    let cut = fixture.reader().active_cut().unwrap().unwrap();
    let writer = Store::open_index(&fixture.state, store::Index::Certified).unwrap();
    let reserve = || point::reserve_proof(&writer, &cut, 256, 1, &BTreeMap::new(), Instant::now() + Duration::from_secs(2));
    {
        let tx = writer.db.unchecked_transaction().unwrap();
        assert_eq!(tx.execute("UPDATE sources SET revision=1 WHERE revision=?1", [cut.high_water - 30]).unwrap(), 1);
        assert!(!reserve().unwrap());
    }
    {
        let tx = writer.db.unchecked_transaction().unwrap();
        tx.execute("DELETE FROM source_changes WHERE revision=?1", [cut.high_water - 30]).unwrap();
        assert!(reserve().is_err());
    }
    {
        let _tx = writer.db.unchecked_transaction().unwrap();
        assert!(reserve().unwrap());
    }
    let base: i64 = writer.db.query_row("SELECT base_revision FROM point_frontier", [], |row| row.get(0)).unwrap();
    assert_eq!(base, original.high_water);
    fixture.replace_prompt(&names[0], "Rewritten outside of the index");
    {
        let _tx = writer.db.unchecked_transaction().unwrap();
        assert!(!reserve().unwrap());
    }
    drop(writer);
    fixture.replace_prompt(&names[32], "Another change");
    let (_, revision) = fixture.publish(cut.generation);
    assert_eq!(revision, cut.high_water + 2);
}

#[test]
fn the_point_proof_byte_limit_still_requires_a_new_generation() {
    let mut fixture = Fixture::new(8);
    let names: Vec<_> = fixture.names.iter().cloned().collect();
    for name in &names {
        let path = fixture.binding(name);
        let mut record: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        record["recovery_user_text"] = json!("r".repeat(64 << 10));
        storage::atomic(&path, &record.to_string()).unwrap();
    }
    fixture.publish(0);
    let mut cut = fixture.reader().active_cut().unwrap().unwrap();
    for name in &names[..7] {
        fixture.replace_prompt(name, "Replacement");
        cut = fixture.publish_point(&cut);
    }
    fixture.replace_prompt(&names[7], "Replacement at the proof bound");
    let (generation, revision) = fixture.publish(cut.generation);
    assert!(generation > cut.generation);
    assert_eq!(revision, cut.high_water + 1);
    let rebuilt = fixture.reader().active_cut().unwrap().unwrap();
    fixture.replace_prompt(&names[0], "Replacement after the full publication");
    fixture.publish_point(&rebuilt);
}

#[test]
fn proof_compaction_preserves_the_predecessor_and_each_last_change() {
    for extra_bytes in [0, 64 << 10] {
        let mut fixture = Fixture::new(2);
        let names: Vec<_> = fixture.names.iter().cloned().collect();
        let path = fixture.binding(&names[0]);
        let mut record: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        record["recovery_user_text"] = json!("r".repeat(extra_bytes));
        storage::atomic(&path, &record.to_string()).unwrap();
        fixture.publish(0);
        let original = fixture.reader().active_cut().unwrap().unwrap();
        let mut cut = original.clone();
        for i in 0..70 {
            let held = WatchCut::observe(&fixture.state).unwrap();
            let index = i % 2;
            fixture.replace_prompt(&names[index], &format!("Replacement {i}"));
            let previous = cut;
            cut = fixture.publish_point(&previous);
            let watch::SavedChange::Replace(batch) = held.saved_change(&fixture.state).unwrap() else { panic!() };
            batch.verify(&fixture.state).unwrap();
            assert_eq!(batch.rows[0].row["prompt"], format!("Replacement {i}"));
            let reader = fixture.reader();
            let old = reader.page_limit(Some(&pages::Cursor::after_cut(&previous, "")), 128).unwrap();
            assert!(!old.fresh);
            if i >= 2 {
                let prior = old.rows.iter().find(|(_, r)| r["record"]["name"] == names[index]).unwrap();
                assert_eq!(prior.1["record"]["prompt"], format!("Replacement {}", i - 2));
            }
        }
        assert_eq!(cut.high_water, original.high_water + 70);
        let db = Connection::open(fixture.index_path()).unwrap();
        let base: i64 = db.query_row("SELECT base_revision FROM point_frontier", [], |row| row.get(0)).unwrap();
        assert!(base > original.high_water && cut.high_water - base <= point::PROOF_ROWS);
        let reader = fixture.reader();
        assert!(reader.page_limit(Some(&pages::Cursor::after_cut(&original, "")), 128).is_err());
        drop(reader);
        // Losing a covered revision must still fail closed after rotations.
        db.execute("DELETE FROM source_changes WHERE revision=?1", [cut.high_water - 1]).unwrap();
        assert!(WatchCut::observe(&fixture.state).err().unwrap().to_string().contains("proof is incomplete"));
    }
}

#[test]
fn compaction_rolls_back_with_a_failed_publication() {
    let mut fixture = Fixture::new(1);
    fixture.publish(0);
    let name = fixture.names.iter().next().unwrap().clone();
    let mut cut = fixture.reader().active_cut().unwrap().unwrap();
    let base = cut.high_water;
    for i in 0..point::PROOF_ROWS {
        fixture.replace_prompt(&name, &format!("Replacement {i}"));
        cut = fixture.publish_point(&cut);
    }
    fixture.replace_prompt(&name, "Uncommitted");
    fixture.stage_next_point();
    fixture.work.as_mut().unwrap().before_point_commit = Some(Box::new(|| anyhow::bail!("Rollback compacted proof")));
    let error = repair::background_for(&fixture.state, store::Index::Certified, &mut fixture.work).unwrap_err();
    assert!(error.to_string().contains("Rollback compacted proof"));
    let reader = fixture.reader();
    assert_eq!(reader.active_cut().unwrap().unwrap(), cut);
    assert_eq!(reader.db.query_row("SELECT base_revision FROM point_frontier", [], |row| row.get::<_, i64>(0)).unwrap(), base);
    point::verify_active_rows(&reader, &cut).unwrap();
}

#[test]
fn a_missing_point_revision_is_a_hard_watch_error() {
    let mut fixture = Fixture::new(2);
    fixture.publish(0);
    let original = fixture.reader().active_cut().unwrap().unwrap();
    let names: Vec<_> = fixture.names.iter().cloned().collect();
    fixture.replace_prompt(&names[0], "First replacement");
    let first = fixture.publish_point(&original);
    fixture.replace_prompt(&names[1], "Second replacement");
    fixture.publish_point(&first);
    let db = Connection::open(fixture.index_path()).unwrap();
    db.execute("DELETE FROM source_changes WHERE revision=?1", [first.high_water]).unwrap();
    let error = WatchCut::observe(&fixture.state).err().unwrap();
    assert!(error.to_string().contains("active display replacement proof is incomplete"), "{error}");
    assert!(!publication_pending(&error));
}

#[test]
fn staged_point_rollback_preserves_cuts_and_reclamation_recovers_capacity() {
    let mut fixture = Fixture::new(2);
    let writer = Store::open_index(&fixture.state, store::Index::Certified).unwrap();
    writer.db.execute("UPDATE meta SET revision=5000 WHERE id=1", []).unwrap();
    drop(writer);
    fixture.publish(0);
    let name = fixture.names.iter().next().unwrap().clone();
    let other = fixture.names.iter().last().unwrap().clone();
    let original = fixture.reader().active_cut().unwrap().unwrap();
    fixture.replace_prompt(&name, "Previous");
    let previous = fixture.publish_point(&original);
    fixture.replace_prompt(&name, "Committed");
    let committed = fixture.publish_point(&previous);
    let mut writer = Store::open_index(&fixture.state, store::Index::Certified).unwrap();
    let count: i64 = writer.db.query_row("SELECT items FROM point_history", [], |row| row.get(0)).unwrap();
    let tx = writer.db.transaction().unwrap();
    for rev in 1..=4096 - count {
        tx.execute(
            "INSERT INTO point_versions VALUES(?1,1,'retired',?2,'seed','stamp',75)",
            params![rev, rev - 1],
        ).unwrap();
    }
    tx.commit().unwrap();
    assert!(!point::reserve(&writer, 1024, 1).unwrap());
    drop(writer);
    await_writer_release(&fixture.state);

    let idle = repair::background_for(&fixture.state, store::Index::Certified, &mut fixture.work).unwrap();
    assert!(idle.complete && idle.published_cut.is_none(), "{idle:?}");
    let reader = fixture.reader();
    let remaining: i64 = reader.db.query_row("SELECT items FROM point_history", [], |row| row.get(0)).unwrap();
    assert!((1..=128).contains(&(4096 - remaining)));
    assert!(point::reserve(&reader, 1024, 1).unwrap());
    drop(reader);

    fixture.replace_prompt(&other, "Never certified");
    fixture.stage_next_point();
    fixture.work.as_mut().unwrap().before_point_commit = Some(Box::new(|| anyhow::bail!("Held point rollback")));
    let error = repair::background_for(&fixture.state, store::Index::Certified, &mut fixture.work).unwrap_err();
    assert!(error.to_string().contains("Held point rollback"));
    assert!(fixture.work.is_none());
    let reader = fixture.reader();
    assert_eq!(reader.active_cut().unwrap().unwrap(), committed);
    assert!(reader.matches_certificate(&committed));
    let page = reader.page_limit(Some(&pages::Cursor::after_cut(&previous, "")), 128).unwrap();
    assert!(page.rows.iter().any(|(_, row)| row["record"]["prompt"] == "Previous"));
    assert!(reader.page_limit(Some(&pages::Cursor::after_cut(&original, "")), 128).is_err());
    drop(reader);
    let coverage = fixture.state.join("listing-coverage-v1");
    let orphan = point::CERTIFICATES.iter().find_map(|name| {
        let path = coverage.join(name);
        let bytes = fs::read(&path).ok()?;
        let cut: Value = serde_json::from_slice(&bytes).ok()?;
        (cut["generation"] == committed.generation && cut["high_water"] == committed.high_water + 1)
            .then_some((path, bytes))
    }).expect("rollback fixture never staged a certificate");

    fixture.publish(committed.generation);
    match fs::read(orphan.0) {
        Ok(bytes) => assert_ne!(bytes, orphan.1),
        Err(error) => assert_eq!(error.kind(), std::io::ErrorKind::NotFound),
    }
    let recovered = fixture.reader().active_cut().unwrap().unwrap();
    fixture.replace_prompt(&name, "Point path after restart");
    fixture.publish_point(&recovered);
}

#[test]
fn idle_reclamation_obeys_the_history_byte_reservation() {
    let mut fixture = Fixture::new(1);
    let writer = Store::open_index(&fixture.state, store::Index::Certified).unwrap();
    writer.db.execute("UPDATE meta SET revision=80 WHERE id=1", []).unwrap();
    drop(writer);
    fixture.publish(0);
    let mut writer = Store::open_index(&fixture.state, store::Index::Certified).unwrap();
    let tx = writer.db.transaction().unwrap();
    let seed = "a".repeat((256 << 10) - "retired".len() - "stamp".len() - 64);
    for rev in 1..=64 {
        tx.execute(
            "INSERT INTO point_versions VALUES(?1,1,'retired',?2,?3,'stamp',262144)",
            params![rev, rev - 1, seed],
        ).unwrap();
    }
    tx.commit().unwrap();
    assert!(!point::reserve(&writer, 1024, 1).unwrap());
    drop(writer);
    await_writer_release(&fixture.state);
    let step = repair::background_for(&fixture.state, store::Index::Certified, &mut fixture.work).unwrap();
    assert!(step.complete && step.published_cut.is_none());
    let reader = fixture.reader();
    let bytes: i64 = reader.db.query_row("SELECT bytes FROM point_history", [], |row| row.get(0)).unwrap();
    assert!((1..=512 << 10).contains(&((16 << 20) - bytes)));
    assert!(point::reserve(&reader, 1024, 1).unwrap());
}

#[test]
fn cold_shared_write_fence_preserves_publication_pending() {
    let fixture = Fixture::new(0);
    drop(Store::open_index(&fixture.state, store::Index::Certified).unwrap());
    let error = pages::Reader::open_certified(&fixture.state).err().unwrap();
    assert!(matches!(error.downcast_ref::<PublicationPending>(), Some(PublicationPending::SharedFence(_))), "{error}");
}

#[test]
fn shared_sqlite_contention_preserves_publication_pending() {
    let mut fixture = Fixture::new(1);
    fixture.publish(0);
    let shared = Connection::open(fixture.state.join("listing-metadata/index.sqlite3")).unwrap();
    shared.execute_batch("PRAGMA locking_mode=EXCLUSIVE; BEGIN EXCLUSIVE").unwrap();
    let error = Store::read(&fixture.state).err().unwrap();
    assert!(sqlite_busy(&error), "{error}");
    let error = pages::Reader::open_certified(&fixture.state).err().unwrap();
    assert!(
        matches!(error.downcast_ref::<PublicationPending>(), Some(PublicationPending::SharedFence("database is locked"))),
        "{error}"
    );
}

#[test]
fn missing_manifest_or_active_replacement_row_is_a_hard_watch_error() {
    for remove_manifest in [false, true] {
        let mut fixture = Fixture::new(2);
        fixture.publish(0);
        let original = fixture.reader().active_cut().unwrap().unwrap();
        let name = fixture.names.iter().next().unwrap().clone();
        fixture.replace_prompt(&name, "A new saved prompt");
        let current = fixture.publish_point(&original);
        let db = Connection::open(fixture.index_path()).unwrap();
        let diagnostic = if remove_manifest {
            db.execute("DELETE FROM point_cuts WHERE position=0", []).unwrap();
            "certificate slot is missing"
        } else {
            db.execute(
                "DELETE FROM snapshots WHERE generation=?1 AND source=(SELECT overlay FROM point_cuts WHERE position=1)",
                [current.generation],
            ).unwrap();
            "active display replacement row is missing"
        };
        let error = WatchCut::observe(&fixture.state).err().unwrap();
        assert!(error.to_string().contains(diagnostic), "{error}");
        assert!(!publication_pending(&error));
    }
}

#[test]
fn a_late_prompt_retries_the_entire_batch_but_structural_changes_and_disable_still_stop_it() {
    for late in ["prompt", "rewrite", "structural", "disable"] {
        let mut fixture = Fixture::new(2);
        fixture.publish(0);
        let before = fixture.reader().active_cut().unwrap().unwrap();
        let held = WatchCut::observe(&fixture.state).unwrap();
        let name = fixture.names.iter().next().unwrap().clone();
        let other = fixture.binding(if late == "rewrite" { &name } else { fixture.names.iter().last().unwrap() });
        let marker = fixture.state.join("listing-metadata/disabled");
        fixture.replace_prompt(&name, "First change under test");
        fixture.stage_next_point();
        fixture.work.as_mut().unwrap().before_point_commit = Some(Box::new(move || {
            if late == "disable" {
                checked(storage::atomic(&marker, "1"))?;
            } else {
                let mut value: Value = serde_json::from_slice(&fs::read(&other)?)?;
                value["prompt"] = json!("Second source after staging");
                if late == "structural" {
                    value["run_id"] = json!(uuid::Uuid::new_v4());
                }
                checked(storage::atomic(&other, &value.to_string()))?;
            }
            Ok(())
        }));
        let step = repair::background_for(&fixture.state, store::Index::Certified, &mut fixture.work).unwrap();
        assert!(fixture.work.as_ref().unwrap().before_point_commit.is_none());
        if late == "disable" {
            assert!(step.published_cut.is_none());
            assert!(fixture.state.join("listing-metadata/disabled").is_file());
            assert!(WatchCut::observe(&fixture.state).err().unwrap().is::<WatchIndexDisabled>());
        } else if late == "structural" {
            let cut = step.published_cut.unwrap_or_else(|| {
                fixture.publish(before.generation);
                fixture.reader().active_cut().unwrap().unwrap()
            });
            assert!(cut.generation > before.generation);
            assert_eq!(cut.high_water, before.high_water + 2);
        } else {
            let cut = step.published_cut.unwrap();
            let count = if late == "rewrite" { 1 } else { 2 };
            assert_eq!(cut.generation, before.generation);
            assert_eq!(cut.high_water, before.high_water + count);
            assert_eq!(step.cloned_rows, 0);
            let watch::SavedChange::Replace(batch) = held.saved_change(&fixture.state).unwrap() else { panic!() };
            batch.verify(&fixture.state).unwrap();
            assert_eq!(batch.rows.len(), count as usize);
            assert!(batch.rows.iter().any(|change| change.row["prompt"] == "Second source after staging"));
        }
    }
}

#[test]
fn missing_active_generation_and_database_damage_are_hard_at_continuation() {
    for damage in [false, true] {
        let mut fixture = Fixture::new(ROWS);
        let (first, _) = fixture.publish(0);
        fixture.write_gate("armed", "");
        let mut stream = fixture.stream("continuation");
        fixture.held("continuation", &mut stream);
        let diagnostic = if damage {
            damage_database(&fixture);
            "cannot be read"
        } else {
            let db = Connection::open(fixture.index_path()).unwrap();
            db.execute("DELETE FROM generations WHERE generation=?1", [first])
                .unwrap();
            "advertised Watch listing generation is missing"
        };
        fixture.write_gate("continuation-release", "");
        stream.listing_failure(diagnostic);
    }
}

#[test]
fn cold_missing_empty_busy_and_locked_observations_keep_one_stream() {
    for cold in ["missing", "empty", "busy", "locked"] {
        let mut fixture = Fixture::new(2);
        let point = match cold {
            "missing" => "",
            "empty" => {
                let dir = fixture.index_path().parent().unwrap().to_owned();
                fs::create_dir(dir).unwrap();
                storage::atomic(&fixture.index_path(), "").unwrap();
                ""
            }
            _ => {
                fixture.publish(0);
                fixture.write_gate("armed", "");
                "initial"
            }
        };
        let mut stream = fixture.stream(point);
        if !point.is_empty() {
            fixture.held(point, &mut stream);
        }
        stream.ping();
        if !point.is_empty() {
            fixture.write_gate("initial-release", cold);
        }
        stream.quiescent_through_pong();
        if point.is_empty() {
            fixture.publish(0);
        } else {
            // Hold the injected contention through all admission attempts.
            fixture.write_gate("initial-release", "");
        }
        stream.snapshot(&fixture.names);
    }
}

#[test]
fn disabled_index_during_continuation_switches_to_legacy_on_the_same_stream() {
    for point in ["continuation", "canonical-writer"] {
        let mut fixture = Fixture::new(ROWS);
        fixture.publish(0);
        fixture.write_gate("armed", "");
        let mut stream = fixture.stream(point);
        fixture.held(point, &mut stream);
        fixture.remove_first_source();
        fixture.add(ROWS);

        let writer = fs::File::open(fixture.state.join(".lock")).unwrap();
        fs2::FileExt::lock_exclusive(&writer).unwrap();
        let disable = fixture.command("disable_index_fixture").output().unwrap();
        assert!(
            disable.status.success(),
            "{}",
            String::from_utf8_lossy(&disable.stderr)
        );
        stream.ping();
        fixture.write_gate(&format!("{point}-release"), "");
        stream.quiescent_through_pong();
        drop(writer);
        stream.snapshot(&fixture.names);
    }
}

#[test]
fn writer_timeout_on_a_superseded_walk_retries_without_publishing_an_error() {
    let mut fixture = Fixture::new(ROWS);
    let (first, _) = fixture.publish(0);
    fixture.write_gate("armed", "");
    let mut stream = fixture.stream("continuation,writer-timeout");
    fixture.held("continuation", &mut stream);
    fixture.remove_first_source();
    fixture.add(ROWS);
    fixture.publish(first);
    let writer = fs::File::open(fixture.state.join(".lock")).unwrap();
    fs2::FileExt::lock_exclusive(&writer).unwrap();
    fixture.write_gate("continuation-release", "");
    fixture.held("writer-timeout", &mut stream);
    stream.ping();
    stream.quiescent_through_pong();
    drop(writer);
    fixture.write_gate("writer-timeout-release", "");
    stream.snapshot(&fixture.names);
}

#[test]
fn an_enabled_index_still_reports_a_held_canonical_writer() {
    let mut fixture = Fixture::new(ROWS);
    fixture.publish(0);
    fixture.write_gate("armed", "");
    let mut stream = fixture.stream("continuation");
    fixture.held("continuation", &mut stream);
    let writer = fs::File::open(fixture.state.join(".lock")).unwrap();
    fs2::FileExt::lock_exclusive(&writer).unwrap();
    fixture.write_gate("continuation-release", "");
    stream.listing_failure("waiting for the canonical writer");
}

#[test]
fn final_reopen_preserves_the_published_catalog_on_contention_or_hard_error() {
    for fault in ["busy", "locked", "damage", "replacement", "epoch"] {
        let mut fixture = Fixture::new(2);
        let (first, revision) = fixture.publish(0);
        let mut stream = fixture.stream("final");
        let (previous, keys) = stream.snapshot(&fixture.names);
        fixture.write_gate("armed", &(revision + 1).to_string());
        let removed = fixture.remove_first_source();
        let added = fixture.add(2);
        let (_, staged) = fixture.publish(first);
        assert_eq!(fixture.held("final", &mut stream), staged.to_string());
        let diagnostic = match fault {
            "damage" => {
                damage_database(&fixture);
                "cannot be read"
            }
            "replacement" => {
                let backup = fixture.root.path().join("original.sqlite3");
                fs::rename(fixture.index_path(), &backup).unwrap();
                fs::copy(backup, fixture.index_path()).unwrap();
                "store was replaced"
            }
            "epoch" => {
                let db = Connection::open(fixture.index_path()).unwrap();
                db.execute(
                    "UPDATE meta SET epoch=?1",
                    [uuid::Uuid::new_v4().to_string()],
                )
                .unwrap();
                "store epoch changed"
            }
            _ => "",
        };
        // Even a held final verification must leave the control loop live.
        stream.ping();
        stream.quiescent_through_pong();
        fixture.write_gate(
            "final-release",
            if diagnostic.is_empty() { fault } else { "" },
        );
        if diagnostic.is_empty() {
            stream.replacement_delta(previous, &added, &keys[&removed]);
        } else {
            stream.listing_failure(diagnostic);
        }
    }
}

#[test]
fn legacy_watch_answers_while_discovery_is_held_and_lists_the_new_roster() {
    let mut fixture = Fixture::new(2);
    assert!(fixture.command("disable_index_fixture").status().unwrap().success());
    fixture.write_gate("armed", "");
    let mut stream = fixture.stream("legacy-scan");
    fixture.held("legacy-scan", &mut stream);
    stream.ping();
    stream.quiescent_through_pong();
    fixture.remove_first_source();
    fixture.add(2);
    fixture.write_gate("legacy-scan-release", "");
    stream.snapshot(&fixture.names);
}

#[test]
fn saved_progress_requires_the_exact_published_source_and_rejects_rewrites() {
    let mut fixture = Fixture::new(3);
    fixture.publish(0);
    let applied = watch::WatchCut::observe(&fixture.state).unwrap();
    let original = fixture.reader().active_cut().unwrap().unwrap();
    let names = fixture.names.iter().cloned().collect::<Vec<_>>();
    fixture.replace_prompt(&names[0], "First");
    let first = fixture.publish_point(&original);
    fixture.replace_prompt(&names[1], "Second");
    let newest = fixture.publish_point(&first);
    let batch = applied.saved_progress(&fixture.state, applied.revision()).unwrap().unwrap();
    assert_eq!(batch.rows.len(), 2);
    assert_eq!(batch.through, newest.high_water);
    batch.verify(&fixture.state).unwrap();
    assert!(applied.saved_progress(&fixture.state, batch.through).unwrap().is_none());
    fixture.replace_prompt(&names[1], "Unpublished");
    assert!(batch.verify(&fixture.state).is_err());
    let valid = applied.saved_progress(&fixture.state, applied.revision()).unwrap().unwrap();
    valid.verify(&fixture.state).unwrap();
    assert_eq!(valid.rows.len(), 1);
    assert_eq!(valid.rows[0].row["prompt"], "First");
    storage::atomic(&fixture.state.join("renames/change.json"), "{}").unwrap();
    assert!(valid.verify(&fixture.state).is_err());
}

#[test]
fn legacy_watch_retries_a_changed_census_on_the_same_stream() {
    let mut fixture = Fixture::new(1);
    assert!(fixture.command("disable_index_fixture").status().unwrap().success());
    fixture.write_gate("armed", "");
    let mut stream = fixture.stream("legacy-census");
    fixture.held("legacy-census", &mut stream);
    fixture.add(1);
    stream.ping();
    fixture.write_gate("legacy-census-release", "");
    stream.quiescent_through_pong();
    stream.snapshot(&fixture.names);
}

fn ordinary_rows_after(mut fixture: Fixture, point: &str, change: impl FnOnce(&mut Fixture)) -> Vec<Value> {
    fixture.write_gate("armed", "");
    let mut child = fixture.command("ordinary_listing_fixture")
        .env("ZERUS_WATCH_PAGING_PAUSE", point)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn().unwrap();
    fixture.held_child(point, &mut child);
    change(&mut fixture);
    fixture.write_gate(&format!("{point}-release"), "");
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let stdout = String::from_utf8(output.stdout).unwrap();
    let body: Value = stdout.lines().find_map(|line| serde_json::from_str(line).ok()).unwrap();
    body["sessions"].as_array().unwrap().clone()
}

fn canonical_rows_after(change: impl FnOnce(&mut Fixture)) -> Vec<Value> {
    let fixture = Fixture::new(1);
    assert!(fixture.command("disable_index_fixture").status().unwrap().success());
    ordinary_rows_after(fixture, "canonical-publication", change)
}

#[test]
fn ordinary_listing_retries_a_removed_indexed_overlay() {
    let mut fixture = Fixture::new(0);
    fixture.add_agent(0, "kimi");
    let (generation, _) = fixture.publish(0);
    let rows = ordinary_rows_after(fixture, "overlay", |fixture| {
        fixture.remove_first_source();
        fixture.publish(generation);
    });
    assert!(rows.is_empty());
}

#[test]
fn ordinary_listing_retries_a_changed_canonical_source_before_publication() {
    let name = "codex/example/row-0000";
    let rows = canonical_rows_after(|fixture| {
        fixture.replace_prompt(name, "Replacement before publication");
    });
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["name"], name);
    assert_eq!(rows[0]["prompt"], "Replacement before publication");
}

#[test]
fn ordinary_listing_retries_a_removed_canonical_source_before_publication() {
    let rows = canonical_rows_after(|fixture| {
        fixture.remove_first_source();
    });
    assert!(rows.is_empty());
}

#[test]
fn ordinary_listing_retries_a_new_canonical_source_before_publication() {
    let rows = canonical_rows_after(|fixture| {
        fixture.add(1);
    });
    let mut names: Vec<_> = rows.iter().map(|row| row["name"].as_str().unwrap()).collect();
    names.sort_unstable();
    assert_eq!(names, ["codex/example/row-0000", "codex/example/row-0001"]);
}

#[test]
fn startup_preview_precedes_the_authoritative_catalog_only_when_requested() {
    let mut fixture = Fixture::new(ROWS);
    fixture.publish(0);
    fixture.write_gate("armed", "");
    let mut stream = fixture.stream("initial");
    fixture.held("initial", &mut stream);
    writeln!(
        stream.child.stdin.as_mut().unwrap(),
        "{}",
        json!({"op":"subscribe","topic":"catalog.preview"})
    )
    .unwrap();
    stream.ping();
    stream.quiescent_through_pong();
    fixture.write_gate("initial-release", "");
    let preview = loop {
        let frame = stream.frame();
        if frame["t"] != "heartbeat" {
            break frame;
        }
    };
    assert_eq!(preview["topic"], "catalog.preview");
    assert_eq!(preview["cursor"], 0);
    assert_eq!(preview["last"], true);
    let sample = preview["items"].as_array().unwrap();
    assert!(!sample.is_empty() && sample.len() <= zerus_watch_protocol::PREVIEW_ROWS);
    let (_, roster) = stream.snapshot(&fixture.names);
    for item in sample {
        let row = &item["row"];
        assert!(row.get(crate::state::WATCH_SAVED_SOURCE).is_none());
        assert_eq!(item["key"], roster[string(row, "name")]);
    }
}

#[test]
fn staged_first_pages_survive_only_an_exact_finish() {
    for action in ["replace", "remove", "keep"] {
        let mut fixture = Fixture::new(ROWS);
        let (generation, _) = fixture.publish(0);
        let original = fixture.reader().active_cut().unwrap().unwrap();
        fixture.write_gate("armed", "");
        let mut stream = fixture.stream("initial,final");
        fixture.held("initial", &mut stream);
        writeln!(stream.child.stdin.as_mut().unwrap(),
            "{}", json!({"op":"subscribe","topic":"catalog.preview"})).unwrap();
        stream.ping();
        stream.quiescent_through_pong();
        fixture.write_gate("initial-release", "");
        fixture.held("final", &mut stream);
        assert_eq!(stream.frame()["topic"], "catalog.preview");
        // The entire walk is deliberately stopped before its final proof.
        // Control traffic must still pass and no staged page may finish it.
        stream.ping();
        let mut names = BTreeSet::new();
        let mut staged = BTreeMap::new();
        let mut page = 0;
        loop {
            let frame = stream.frame();
            if frame["t"] == "pong" {
                break;
            }
            if frame["t"] == "heartbeat" {
                continue;
            }
            assert_eq!(frame["topic"], "catalog");
            assert_eq!(frame["t"], "snapshot");
            assert_eq!(frame["cursor"], 1);
            assert_eq!(frame["page"], page);
            assert_eq!(frame["last"], false);
            page += 1;
            for item in frame["items"].as_array().unwrap() {
                assert!(item["row"].get(crate::state::WATCH_SAVED_SOURCE).is_none());
                staged.insert(string(&item["row"], "name").to_owned(), string(item, "key").to_owned());
                assert!(names.insert(string(&item["row"], "name").to_owned()));
            }
        }
        assert!(!names.is_empty() && names.len() < ROWS);
        match action {
            "replace" => {
                fixture.replace_prompt(names.first().unwrap(), "New prompt after staging");
                fixture.publish_point(&original);
            }
            "remove" => {
                assert!(names.contains(&fixture.remove_first_source()));
                fixture.add(ROWS);
                fixture.publish(generation);
            }
            _ => {}
        }
        fixture.write_gate("final-release", "");
        if action != "keep" {
            let gap = stream.frame();
            assert_eq!(gap["t"], "gap");
            assert_eq!(gap["topic"], "catalog");
            assert_eq!(gap["reason"], "reset");
            let prompt = (action == "replace").then(|| (names.first().unwrap().as_str(), "New prompt after staging"));
            stream.snapshot_at(&fixture.names, 2, prompt);
            continue;
        }
        loop {
            let frame = stream.frame();
            assert_eq!(frame["topic"], "catalog");
            assert_eq!(frame["cursor"], 1);
            assert_eq!(frame["page"], page);
            page += 1;
            for item in frame["items"].as_array().unwrap() {
                assert!(names.insert(string(&item["row"], "name").to_owned()));
            }
            if frame["last"] == true {
                break;
            }
        }
        assert_eq!(names, fixture.names);
        assert_eq!(stream.frame()["topic"], "catalog.meta");
        let removed = fixture.remove_first_source();
        let added = fixture.add(ROWS);
        fixture.publish(generation);
        stream.replacement_delta(1, &added, &staged[&removed]);
    }
}

#[test]
fn cold_queue_reconciles_changes_on_both_sides_of_the_cursor() {
    for previous_schema in [false, true] {
        let mut fixture = Fixture::new(ROWS);
        if previous_schema {
            let db = Store::open_index(&fixture.state, store::Index::Certified).unwrap();
            db.db.execute_batch(
                "DROP INDEX sources_issues;
                 DROP TABLE queue;
                 CREATE TABLE queue(generation INTEGER NOT NULL,source TEXT NOT NULL,PRIMARY KEY(generation,source));",
            ).unwrap();
        }
        for _ in 0..64 {
            let stats = repair::background_for(&fixture.state, store::Index::Certified, &mut fixture.work).unwrap();
            assert!(!stats.done);
            if stats.rows >= 2 {
                break;
            }
        }
        let mut ordered: Vec<_> = fixture.names.iter().cloned().collect();
        ordered.sort_by_key(|name| fixture.binding(name));
        let first = &ordered[1];
        let last = ordered.last().unwrap();
        let reader = fixture.reader();
        let projected = |name: &str| {
            let source = format!("{}.json", storage::label_key(name));
            reader.db.query_row("SELECT EXISTS(SELECT 1 FROM sources WHERE source=?1)",
                                [source], |row| row.get::<_, bool>(0)).unwrap()
        };
        assert!(projected(first) && !projected(last));
        assert!(reader.active_cut().unwrap().is_none());
        drop(reader);
        fixture.remove_first_source();
        fixture.replace_prompt(first, "already read");
        fixture.replace_prompt(last, "still queued");
        fixture.add(ROWS);
        let (generation, revision) = fixture.publish(0);
        let reader = fixture.reader();
        let mut statement = reader.db.prepare(
            "SELECT json_extract(seed,'$.record.name'), json_extract(seed,'$.record.prompt')
             FROM snapshots WHERE generation=?1",
        ).unwrap();
        let rows: BTreeMap<String, Option<String>> = statement.query_map([generation],
            |row| Ok((row.get(0)?, row.get(1)?))).unwrap().collect::<rusqlite::Result<_>>().unwrap();
        assert_eq!(rows.keys().cloned().collect::<BTreeSet<_>>(), fixture.names);
        assert_eq!(rows[first].as_deref(), Some("already read"));
        assert_eq!(rows[last].as_deref(), Some("still queued"));
        let high: i64 = reader.db.query_row("SELECT max(revision) FROM source_changes", [],
            |row| row.get(0)).unwrap();
        assert_eq!(high, revision);
    }
}

#[test]
fn wal_pressure_preserves_a_partial_clone_and_queued_events() {
    let mut fixture = Fixture::new(ROWS);
    let (generation, revision) = fixture.publish(0);
    fixture.add(ROWS);
    let index = store::Index::Certified;
    await_writer_release(&fixture.state);
    let first = repair::background_for(&fixture.state, index, &mut fixture.work).unwrap();
    assert!(!first.done && first.cloned_rows > 0, "{first:?}");
    let reader = fixture.reader();
    let original = reader.active_cut().unwrap().unwrap();
    let cursor = |store: &Store| {
        store.db.query_row("SELECT after_key FROM scan", [], |r| r.get::<_, String>(0)).unwrap()
    };
    let held = cursor(&reader);
    assert!(!held.is_empty());
    await_writer_release(&fixture.state);
    let writer = Store::open_index(&fixture.state, index).unwrap();
    writer.db.execute_batch("CREATE TABLE pressure(body BLOB);
        INSERT INTO pressure VALUES(zeroblob(61 << 20))").unwrap();
    assert!(!writer.wal_headroom().unwrap());
    drop(writer);

    fixture.add(ROWS + 1);
    for _ in 0..2 {
        await_writer_release(&fixture.state);
        let step = repair::background_for(&fixture.state, index, &mut fixture.work).unwrap();
        assert!(step.wal_busy && !step.done && step.entries == 0 && step.rows == 0, "{step:?}");
        let current = fixture.reader();
        assert_eq!(current.active_cut().unwrap().unwrap(), original);
        assert_eq!(cursor(&current), held);
    }
    assert_eq!(reader.active_cut().unwrap().unwrap(), original);
    drop(reader);
    let (next, through) = fixture.publish(generation);
    assert_eq!((next, through), (generation + 1, revision + 2));
    let current = fixture.reader();
    let count: usize = current.db.query_row("SELECT count(*) FROM snapshots WHERE generation=?1",
        [next], |r| r.get(0)).unwrap();
    assert_eq!(count, ROWS + 2);
}

#[test]
fn census_releases_its_snapshot_and_publisher_gate_between_slices() {
    let mut fixture = Fixture::new(ROWS);
    for _ in 0..64 {
        let step = repair::background_for(&fixture.state, store::Index::Certified, &mut fixture.work).unwrap();
        assert!(!step.done);
        if step.rows > 0 {
            break;
        }
    }
    let reader = fixture.work.as_ref().unwrap().census_connection().unwrap();
    assert!(reader.is_autocommit());
    assert!(reader.is_readonly(rusqlite::MAIN_DB).unwrap());
    await_writer_release(&fixture.state);
    let writer = Store::open_index(&fixture.state, store::Index::Certified).unwrap();
    let busy: i64 = writer.db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0)).unwrap();
    assert_eq!(busy, 0);
    drop(writer);
    fixture.publish(0);
    assert!(fixture.work.as_ref().unwrap().census_connection().is_none());
}

#[test]
fn startup_hints_require_the_unchanged_binding_and_never_admit_a_cut() {
    let mut fixture = Fixture::new(ROWS);
    for _ in 0..64 {
        let step = repair::background_for(&fixture.state, store::Index::Certified, &mut fixture.work).unwrap();
        assert!(!step.complete);
        if step.rows > 0 {
            break;
        }
    }
    let sample = WatchWalk::startup_rows(&fixture.state).unwrap().unwrap();
    assert!(!sample.is_empty() && sample.len() <= 32);
    for row in &sample {
        assert!(row.get("git_metadata_state").is_none());
        assert!(public_listing::SELECTED_ONLY_FIELDS
            .iter()
            .all(|field| row.get(*field).is_none()));
    }
    let name = string(&sample[0], "name");
    assert!(fixture.names.contains(name));
    assert!(fixture.reader().active_cut().unwrap().is_none());
    fixture.replace_prompt(name, "newer record");
    assert!(WatchWalk::startup_rows(&fixture.state).is_err());
}
