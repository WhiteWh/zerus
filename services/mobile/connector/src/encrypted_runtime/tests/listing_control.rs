//! Optional exact-CLI-body control; the author owns/captures private live state.
use super::*;
use std::{
    io::{Read, Write},
    net::TcpListener,
    time::Instant,
};

#[cfg(unix)]
#[tokio::test]
#[ignore = "requires ZERUS_LISTING_CAPTURE from the genuine private live CLI control"]
async fn genuine_full_listing_survives_native_snapshot_encryption_and_phone_open() {
    use std::os::unix::fs::PermissionsExt;
    let path = std::path::PathBuf::from(
        std::env::var_os("ZERUS_LISTING_CAPTURE").expect("private CLI capture"),
    );
    let raw = std::fs::read(&path).unwrap();
    assert!(raw.len() <= crate::native::MAX_BYTES);
    let expected: Value = serde_json::from_slice(&raw).unwrap();
    assert_eq!(expected["host"], "test");
    let count = expected["sessions"].as_array().unwrap().len();
    assert!(count >= 20);
    let expected_ids = |rows: &Value| -> BTreeMap<String, Value> {
        rows.as_array()
            .unwrap()
            .iter()
            .map(|row| {
                (
                    row["name"].as_str().unwrap().into(),
                    json!([row["session_id"], row["run_id"], row["conversation_id"]]),
                )
            })
            .collect()
    };
    let ids = expected_ids(&expected["sessions"]);
    assert_eq!(ids.len(), count);

    // The real production native pipe/JSON cap, without a live gateway/state.
    let mut f = Fixture::new();
    let source = f._temporary.path().join("listing.json");
    std::fs::write(&source, &raw).unwrap();
    let executable = f._temporary.path().join("native-fixture");
    std::fs::write(
        &executable,
        format!("#!/bin/sh\nexec cat '{}'\n", source.display()),
    )
    .unwrap();
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
    let native = crate::native::Process::new(executable.to_str().unwrap().into(), 5.0);
    let parsed = native
        .call(Call::new(["ls", "--json", "--local", "--no-archives"]))
        .await
        .unwrap()
        .json();
    assert_eq!(parsed, expected);
    *f.connector.native.listing.borrow_mut() = Some(parsed);
    *f.connector.native.observation.borrow_mut() = Some(Observation {
        machine: MACHINE.into(),
        change_after_listing: false,
        inventory_reads: 0,
    });
    // Exercise the resident's real cached-extra path with nonempty public
    // projects and an OpenCode catalog. No native service/account is started.
    let choices = json!([{"value":"fixture/local","label":"Fixture A","provider":"fixture"}]);
    let accounts = json!({"profiles":[{"id":"opencode-fixture","provider":"opencode",
        "label":"Fixture account","installed":false,"catalog_state":"ready",
        "model_options":choices,"model_options_truncated":false}]});
    assert_eq!(
        crate::accounts::launch_catalog(&accounts).unwrap()["accounts"][0]["model_options"],
        choices
    );
    {
        let mut state = f.connector.state.borrow_mut();
        state.project_cache = Some(
            crate::projects::normalize(
                &json!({"schema":1,"initialized":true,"node_id":MACHINE,
                    "swarm_id":"fixture-swarm","organization":{"projects":[{
                        "id":"fixture-project","name":"Fixture project","folders":[],"sessions":[]}]}}),
                &expected,
                &f.connector.settings.binding,
            )
            .unwrap(),
        );
        state.project_next_poll = f64::MAX;
        state
            .accounts
            .apply_catalog(crate::accounts::catalog(&accounts), crate::now());
        state.accounts.next_catalog = f64::MAX;
    }
    let receiver = Receiver::new();
    let profile = receiver.bind(&mut f);
    let engine = f.engine();
    let snapshot = engine.observe_local(MACHINE).await.unwrap();
    assert_eq!(expected_ids(&snapshot["sessions"]), ids);
    assert!(snapshot["mobile_projects"].is_object());
    assert!(snapshot["mobile_accounts"].is_object());
    assert_eq!(
        snapshot["mobile_projects"]["projects"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        snapshot["mobile_accounts"]["accounts"][0]["model_options"],
        choices
    );
    // Same receiver budget used for a forwarded peer snapshot, with extras.
    let mobile_bytes = encoded(&snapshot).unwrap().len();
    assert!(mobile_bytes <= crate::fleet::MAX_PEER_SNAPSHOT);
    engine
        .snapshot(
            &profile,
            MACHINE,
            &profile.identity.device.device_id,
            "Private computer",
            snapshot,
            Value::Null,
        )
        .await
        .unwrap();
    let requests = receiver.requests();
    assert_eq!(requests.len(), 2);
    assert!(requests[0].0.starts_with("POST /v2/node/snapshot "));
    assert!(requests[1].0.starts_with("POST /v2/node/signals "));
    let envelope: EncryptedEnvelope =
        serde_json::from_value(requests[0].1["envelope"].clone()).unwrap();
    let plain = crypto::open(
        &f.phone,
        &profile.identity.device,
        &envelope.header,
        &envelope,
    )
    .unwrap();
    assert!(plain.len() <= 1024 * 1024);
    let decoded: Value = serde_json::from_slice(&plain).unwrap();
    assert_eq!(decoded["machine_id"], MACHINE);
    assert_eq!(expected_ids(&decoded["snapshot"]["sessions"]), ids);
    assert!(decoded["snapshot"]["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .all(|row| row["relay_scope_id"].is_string()));
    println!("{{\"sessions\":{count},\"cli_bytes\":{},\"mobile_snapshot_bytes\":{mobile_bytes},\"encrypted_plaintext_bytes\":{},\"posted_ciphertext_bytes\":{}}}",raw.len(),plain.len(),encoded(&requests[0].1).unwrap().len());

    // Same canonical body limit, no truncate-to-success or enlarged transport.
    let mut oversized = decoded["snapshot"].clone();
    oversized["fixture_padding"] = json!("x".repeat(1024 * 1024));
    assert!(!receiver.task.as_ref().unwrap().is_finished());
    assert!(matches!(
        engine
            .snapshot(
                &profile,
                MACHINE,
                &profile.identity.device.device_id,
                "Private computer",
                oversized,
                Value::Null
            )
            .await,
        Err(Failure::Retry)
    ));
    assert_eq!(
        receiver.requests().len(),
        2,
        "oversize reached the live receiver"
    );
    receiver.finish().await;
}

/// Remains available through the negative; a cap mutant cannot hide behind a
/// receiver that already returned after the positive request.
struct Receiver {
    url: String,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    rows: std::sync::Arc<std::sync::Mutex<Vec<(String, Value)>>>,
    confirm: std::sync::Arc<std::sync::atomic::AtomicBool>,
    task: Option<tokio::task::JoinHandle<()>>,
}
impl Receiver {
    fn new() -> Self {
        Self::with_membership(Value::Null)
    }
    fn with_membership(membership: Value) -> Self {
        let membership = serde_json::to_vec(&membership).unwrap();
        use std::sync::{
            atomic::{AtomicBool, Ordering},
            Arc, Mutex,
        };
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let stop = Arc::new(AtomicBool::new(false));
        let rows = Arc::new(Mutex::new(Vec::new()));
        let stopped = Arc::clone(&stop);
        let captured = Arc::clone(&rows);
        let confirm = Arc::new(AtomicBool::new(true));
        let confirmed = Arc::clone(&confirm);
        let task = tokio::task::spawn_blocking(move || {
            let until = Instant::now() + Duration::from_secs(15);
            while !stopped.load(Ordering::SeqCst) && Instant::now() < until {
                let (mut stream, _) = match listener.accept() {
                    Ok(v) => v,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(1));
                        continue;
                    }
                    Err(e) => panic!("private receiver failed: {e}"),
                };
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut bytes = Vec::new();
                let start = loop {
                    let mut block = [0; 4096];
                    let n = stream.read(&mut block).unwrap();
                    assert!(n > 0 && bytes.len() + n < MAX_SMALL);
                    bytes.extend_from_slice(&block[..n]);
                    if let Some(i) = bytes.windows(4).position(|v| v == b"\r\n\r\n") {
                        break i + 4;
                    }
                };
                let header = String::from_utf8(bytes[..start].to_vec()).unwrap();
                let length = header
                    .lines()
                    .find_map(|line| {
                        let (n, v) = line.split_once(':')?;
                        n.eq_ignore_ascii_case("content-length")
                            .then(|| v.trim().parse::<usize>().unwrap())
                    })
                    .unwrap_or(0);
                while bytes.len() < start + length {
                    let mut block = [0; 4096];
                    let n = stream.read(&mut block).unwrap();
                    assert!(n > 0 && bytes.len() + n < MAX_SMALL);
                    bytes.extend_from_slice(&block[..n]);
                }
                let row = (
                    header.lines().next().unwrap().to_owned(),
                    if length == 0 {
                        Value::Null
                    } else {
                        serde_json::from_slice(&bytes[start..start + length]).unwrap()
                    },
                );
                captured.lock().unwrap().push(row);
                let reply: &[u8] = if header.starts_with("GET /v2/node/membership?") {
                    &membership
                } else if confirmed.load(Ordering::SeqCst) {
                    br#"{"ok":true}"#
                } else {
                    b"{}"
                };
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    reply.len()
                )
                .unwrap();
                stream.write_all(reply).unwrap();
            }
        });
        Self {
            url,
            stop,
            rows,
            confirm,
            task: Some(task),
        }
    }
    fn bind(&self, f: &mut Fixture) -> Profile {
        *f.connector.native.observation.borrow_mut() = Some(Observation {
            machine: MACHINE.into(),
            change_after_listing: false,
            inventory_reads: 0,
        });
        let mut profile = workspace::load_active(&f.private_dir).unwrap();
        profile.server_url = self.url.clone();
        let store = Store::lock(&f.private_dir, false).unwrap();
        let old = store.read("active.json").unwrap().unwrap();
        store
            .replace(
                "active.json",
                &Store::revision(Some(&old)),
                &serde_json::to_vec(&profile).unwrap(),
            )
            .unwrap();
        drop(store);
        f.relay = workspace::relay(&profile, true).unwrap();
        profile
    }
    fn requests(&self) -> Vec<(String, Value)> {
        self.rows.lock().unwrap().clone()
    }
    async fn finish(mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        self.task.take().unwrap().await.unwrap();
    }
}
impl Drop for Receiver {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

fn enroll_inventory_devices(f: &Fixture, profile: &mut Profile, devices: &[&Identity]) {
    let computer = Identity::from_record(&profile.identity).unwrap();
    for device in devices {
        let statement = MembershipStatement {
            workspace_id: profile.membership.workspace_id.clone(),
            revision: profile.membership.revision + 1,
            previous_head: profile.membership.head.clone(),
            issuer_device_id: computer.public().device_id.clone(),
            issuer_key_generation: computer.public().key_generation,
            action: MembershipAction::Add,
            device: Some(device.public().clone()),
            revoked_device_id: None,
        };
        profile
            .membership
            .apply_next(&SignedMembership::sign(statement, &computer).unwrap())
            .unwrap();
        profile
            .historical_heads
            .insert(profile.membership.revision, profile.membership.head.clone());
    }
    let store = Store::lock(&f.private_dir, false).unwrap();
    let old = store.read("active.json").unwrap().unwrap();
    store
        .replace(
            "active.json",
            &Store::revision(Some(&old)),
            &encoded(profile).unwrap(),
        )
        .unwrap();
}

fn inventory_wire(
    f: &Fixture,
    profile: &Profile,
    sender: &Identity,
    id: &str,
    operation: &str,
    payload: Value,
) -> Value {
    let me = &profile.identity.device;
    let mut header = f.request(profile, id, &me.device_id, "").header;
    header.sender_device_id = sender.public().device_id.clone();
    header.sender_key_generation = sender.public().key_generation;
    let body = json!({
        "request_id": id, "computer_id": MACHINE, "operation": operation,
        "session": "", "payload": payload,
        "encrypted_transport": {
            "gateway_id": me.device_id, "route_id": me.device_id, "machine_id": MACHINE,
        },
    });
    serde_json::to_value(crypto::seal(sender, me, header, &encoded(&body).unwrap()).unwrap())
        .unwrap()
}

fn inventory_receipt(f: &Fixture, profile: &Profile, id: &str) -> (String, Value) {
    let (_, _, sealed) = f
        .connector
        .journal
        .encrypted_pending()
        .unwrap()
        .into_iter()
        .find(|(request, _, _)| request == id)
        .unwrap();
    let sealed = sealed.unwrap();
    let envelope: EncryptedEnvelope = serde_json::from_str(&sealed).unwrap();
    let bytes = crypto::open(
        &f.phone,
        &profile.identity.device,
        &envelope.header,
        &envelope,
    )
    .unwrap();
    (sealed, serde_json::from_slice(&bytes).unwrap())
}

#[tokio::test]
async fn inventory_is_per_phone_and_only_pages_a_retained_local_revision() {
    let mut f = Fixture::new();
    let receiver = Receiver::new();
    let mut profile = receiver.bind(&mut f);
    let legacy =
        Identity::generate("00000000-0000-4000-8000-000000000004".into(), Role::Phone).unwrap();
    let expired =
        Identity::generate("00000000-0000-4000-8000-000000000005".into(), Role::Phone).unwrap();
    let computer = Identity::generate(
        "00000000-0000-4000-8000-000000000006".into(),
        Role::Computer,
    )
    .unwrap();
    enroll_inventory_devices(&f, &mut profile, &[&legacy, &expired, &computer]);
    let me = &profile.identity.device;
    let workspace = &profile.membership.workspace_id;
    let journal = &f.connector.journal;
    let engine = f.engine();
    let broken = inventory_wire(
        &f,
        &profile,
        &computer,
        REQUEST,
        inventory::READER,
        json!({"schema":1,"request_id":REQUEST}),
    );
    assert!(matches!(
        engine.receive(&profile, broken).await,
        Err(Failure::Retry)
    ));
    assert!(journal.encrypted_pending().unwrap().is_empty());
    assert!(journal
        .inventory_reader_until(
            workspace,
            me,
            &computer.public().device_id,
            1,
            crate::now() as u64
        )
        .unwrap()
        .is_none());
    let small = json!({"host":"test","sessions":[]});
    let rows: Vec<_> = (0..400).map(|i| json!({
        "name":format!("codex/fixture/{i:05}"), "run_id":format!("fixture-run-{i}"),
        "conversation_id":format!("fixture-conversation-{i}"), "phase":"ready","activity":"idle",
        "last_event_at":i,"allowed_actions":["inspect"], "details":"x".repeat(4000)
    })).collect();
    let publish = |snapshot| {
        engine.snapshot(
            &profile,
            MACHINE,
            &me.device_id,
            "Private computer",
            snapshot,
            Value::Null,
        )
    };
    let mut big = json!({"host":"test","sessions":rows});
    big["sessions"][0]["mobile_attention"] = json!([{"question_id":"muted-question"}]);
    big["sessions"][0]["notification_preferences"] = json!({
        "conversation_id":"fixture-conversation-0","muted":true,"revision":0,"suppressed":{}
    });
    big["sessions"][1]["phase"] = json!("error");
    big["sessions"][2]["reply_id"] = json!("active-reply");
    big["sessions"][3]["phase"] = json!("input");
    let phone_bytes = |start, id: &Identity| -> Vec<Vec<u8>> {
        receiver.requests()[start..]
            .iter()
            .filter_map(|(line, body)| {
                if !line.starts_with("POST /v2/node/snapshot ") {
                    return None;
                }
                let envelope: EncryptedEnvelope =
                    serde_json::from_value(body["envelope"].clone()).unwrap();
                (envelope.header.recipient_device_id == id.public().device_id).then(|| {
                    crypto::open(id, me, &envelope.header, &envelope)
                        .unwrap()
                        .to_vec()
                })
            })
            .collect()
    };
    publish(small.clone()).await.unwrap();
    assert_eq!(receiver.requests().len(), 4);
    let original = phone_bytes(0, &f.phone).pop().unwrap();
    assert_eq!(phone_bytes(0, &legacy), std::slice::from_ref(&original));
    assert!(matches!(publish(big.clone()).await, Err(Failure::Retry)));
    assert_eq!(receiver.requests().len(), 4);

    let expired_id = "00000000-0000-4000-8000-000000000009";
    let opt_in = inventory_wire(
        &f,
        &profile,
        &expired,
        expired_id,
        inventory::READER,
        json!({"schema":1,"request_id":expired_id}),
    );
    engine.receive(&profile, opt_in).await.unwrap();
    journal
        .encrypted_delivered(expired_id, crate::now())
        .unwrap();
    let db = rusqlite::Connection::open(profile.state_dir.join(crate::journal::JOURNAL)).unwrap();
    assert_eq!(
        db.execute(
            "UPDATE encrypted_inventory_readers SET opted_at=1,expires_at=86401 WHERE device=?",
            [&expired.public().device_id],
        )
        .unwrap(),
        1,
    );
    drop(db);

    let opt_in = inventory_wire(
        &f,
        &profile,
        &f.phone,
        REQUEST,
        inventory::READER,
        json!({"schema":1,"request_id":REQUEST}),
    );
    engine.receive(&profile, opt_in).await.unwrap();
    assert_eq!(
        inventory_receipt(&f, &profile, REQUEST).1["state"],
        "completed"
    );
    publish(small.clone()).await.unwrap();
    assert_eq!(phone_bytes(4, &f.phone), std::slice::from_ref(&original));
    assert_eq!(phone_bytes(4, &legacy), std::slice::from_ref(&original));
    assert_eq!(phone_bytes(4, &expired), std::slice::from_ref(&original));
    let start = receiver.requests().len();
    publish(big).await.unwrap();
    assert!(phone_bytes(start, &legacy).is_empty());
    assert!(phone_bytes(start, &expired).is_empty());
    let packet: Value = serde_json::from_slice(&phone_bytes(start, &f.phone)[0]).unwrap();
    assert_eq!(packet["snapshot"]["inventory"]["total"], 400);
    let revision = packet["snapshot"]["inventory"]["revision"]
        .as_str()
        .unwrap();
    assert_eq!(
        packet["snapshot"]["sessions"][0]["mobile_attention"][0]["question_id"],
        "muted-question"
    );
    assert_eq!(
        packet["snapshot"]["sessions"][1]["name"],
        "codex/fixture/00001"
    );
    assert_eq!(
        packet["snapshot"]["sessions"][2]["reply_id"],
        "active-reply"
    );
    assert_eq!(
        packet["snapshot"]["sessions"][3]["name"],
        "codex/fixture/00003"
    );
    let update = receiver.requests().pop().unwrap().1;
    let signal_kinds: HashSet<_> = update["signals"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["kind"].as_str().unwrap())
        .collect();
    assert_eq!(signal_kinds, HashSet::from(["input", "error", "completed"]));

    let page_request = |id| {
        inventory_wire(
            &f,
            &profile,
            &f.phone,
            id,
            inventory::ROWS,
            json!({"schema":1,"request_id":id,"revision":revision,"after":null}),
        )
    };
    let id = "00000000-0000-4000-8000-000000000010";
    let page = page_request(id);
    engine.receive(&profile, page.clone()).await.unwrap();
    let (sealed, receipt) = inventory_receipt(&f, &profile, id);
    assert_eq!(receipt["state"], "completed");
    assert_eq!(receipt["result"]["revision"], revision);
    assert!(receipt["result"]["rows"][0]["details"].is_string());
    publish(small).await.unwrap();
    engine.receive(&profile, page).await.unwrap();
    assert_eq!(inventory_receipt(&f, &profile, id).0, sealed);
    let id = "00000000-0000-4000-8000-000000000011";
    engine.receive(&profile, page_request(id)).await.unwrap();
    let mismatch = inventory_receipt(&f, &profile, id).1;
    assert_eq!(mismatch["state"], "failed");
    assert_ne!(mismatch["result"]["revision"], revision);
    assert_eq!(mismatch["result"]["rows"], json!([]));
    let id = "00000000-0000-4000-8000-000000000012";
    f.engine()
        .receive(&profile, page_request(id))
        .await
        .unwrap();
    assert_eq!(
        inventory_receipt(&f, &profile, id).1["error"],
        inventory::UNAVAILABLE
    );
    assert!(f.connector.native.calls.borrow().is_empty());
    receiver.finish().await;
}

#[tokio::test]
async fn inventory_refuses_a_corrupt_first_opt_in_on_reopen() {
    assert_inventory_refuses_unproven_lease(|db| {
        db.execute(
            "UPDATE metadata SET value=json_set(value,'$.signature', ?2) WHERE key=?1",
            rusqlite::params![crate::journal::INVENTORY_OPT_IN, crypto::encode(&[0; 64])],
        )
    })
    .await;
}

#[tokio::test]
async fn inventory_refuses_a_missing_first_opt_in_on_reopen() {
    assert_inventory_refuses_unproven_lease(|db| {
        db.execute(
            "DELETE FROM metadata WHERE key=?",
            [crate::journal::INVENTORY_OPT_IN],
        )
    })
    .await;
}

async fn assert_inventory_refuses_unproven_lease(
    change_proof: impl FnOnce(&rusqlite::Connection) -> rusqlite::Result<usize>,
) {
    let mut f = Fixture::new();
    let receiver = Receiver::new();
    let profile = receiver.bind(&mut f);
    let gateway = &profile.identity.device;
    let rows: Vec<_> = (0..300)
        .map(|i| {
            json!({
                "name":format!("codex/fixture/{i:05}"), "run_id":format!("run-{i}"),
                "conversation_id":format!("conversation-{i}"), "phase":"ready",
                "last_event_at":i, "details":"x".repeat(4_000),
            })
        })
        .collect();
    let snapshot = json!({"host":"test","sessions":rows});
    let retained = {
        let engine = f.engine();
        let opt_in = inventory_wire(
            &f,
            &profile,
            &f.phone,
            REQUEST,
            inventory::READER,
            json!({"schema":1,"request_id":REQUEST}),
        );
        engine.receive(&profile, opt_in).await.unwrap();
        assert_eq!(
            inventory_receipt(&f, &profile, REQUEST).1["state"],
            "completed"
        );
        engine
            .snapshot(
                &profile,
                MACHINE,
                &gateway.device_id,
                "Private computer",
                snapshot.clone(),
                Value::Null,
            )
            .await
            .unwrap();
        engine.inventory.take().unwrap()
    };
    let snapshots = || {
        receiver
            .requests()
            .into_iter()
            .filter(|(line, _)| line.starts_with("POST /v2/node/snapshot "))
            .collect::<Vec<_>>()
    };
    let published = snapshots();
    assert_eq!(published.len(), 1);
    let wire: EncryptedEnvelope =
        serde_json::from_value(published[0].1["envelope"].clone()).unwrap();
    let plain = crypto::open(&f.phone, gateway, &wire.header, &wire).unwrap();
    let packet: Value = serde_json::from_slice(&plain).unwrap();
    let revision = packet["snapshot"]["inventory"]["revision"]
        .as_str()
        .unwrap();
    assert!(packet["snapshot"]["inventory"]["light"].as_u64().unwrap() > 0);

    drop(f.connector);
    let db = rusqlite::Connection::open(profile.state_dir.join(crate::journal::JOURNAL)).unwrap();
    assert_eq!(change_proof(&db).unwrap(), 1);
    drop(db);
    f.connector = Fixture::open_connector(&profile);
    let engine = f.engine();
    let published_again = engine
        .snapshot(
            &profile,
            MACHINE,
            &gateway.device_id,
            "Private computer",
            snapshot,
            Value::Null,
        )
        .await;
    // Exercise the page's own lease gate even when a prior verified listing
    // remains in memory. An empty cache alone would also refuse a page.
    engine.inventory.replace(Some(retained));
    let id = "00000000-0000-4000-8000-000000000022";
    let page = inventory_wire(
        &f,
        &profile,
        &f.phone,
        id,
        inventory::ROWS,
        json!({"schema":1,"request_id":id,"revision":revision,"after":null}),
    );
    engine.receive(&profile, page).await.unwrap();
    let (_, receipt) = inventory_receipt(&f, &profile, id);
    assert_eq!(
        (
            matches!(published_again, Err(Failure::Retry)),
            snapshots().len(),
            receipt["state"].as_str(),
            receipt["error"].as_str(),
            receipt["result"].is_null(),
        ),
        (
            true,
            1,
            Some("failed"),
            Some("Inventory reader opt-in is required"),
            true
        ),
        "a live lease without its first authenticated opt-in granted inventory access",
    );
    assert!(f.connector.native.calls.borrow().is_empty());
    receiver.finish().await;
}

#[tokio::test]
async fn native_task_edits_are_advertised_only_from_the_canonical_configuration() {
    use crate::capabilities::{
        Flags, TASK_EDIT_FEATURE, TASK_EDIT_HELP_MARKER, TASK_UPLOAD_HELP_MARKER,
    };

    const PRIVATE_XDG: &str = "ZERUS_CONNECTOR_ADVERTISEMENT_TEST_XDG";
    let Some(xdg) = std::env::var_os(PRIVATE_XDG) else {
        // Canonical configuration selection uses the original process's environment.
        let root = tempfile::tempdir().unwrap();
        let case = std::thread::current().name().unwrap().to_owned();
        let output = tokio::time::timeout(
            std::time::Duration::from_secs(30),
            tokio::process::Command::new(std::env::current_exe().unwrap())
                .args([&case, "--exact", "--test-threads=1"])
                .env(PRIVATE_XDG, root.path())
                .env("XDG_CONFIG_HOME", root.path())
                .env("HOME", root.path())
                .kill_on_drop(true)
                .output(),
        )
        .await
        .unwrap()
        .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    };
    assert_eq!(std::env::var_os("XDG_CONFIG_HOME"), Some(xdg.clone()));
    let root = std::path::PathBuf::from(xdg);
    let canonical = root.join("hgs/mobile/connector.json");
    let foreign = canonical.with_file_name("other-connector.json");

    let mut fixture = Fixture::new();
    let receiver = Receiver::new();
    let profile = receiver.bind(&mut fixture);
    let config = json!({
        "server_url": profile.server_url,
        "node_token": profile.node_token,
        "state_dir": root.join("journal"),
    });
    std::fs::create_dir_all(canonical.parent().unwrap()).unwrap();
    for path in [&canonical, &foreign] {
        crate::workspace_cli::replace_config(path, "", &config).unwrap();
    }
    let environment = crate::config::Environment::current().unwrap();
    let marker = format!("hgs task exchange|digests --json\n{TASK_UPLOAD_HELP_MARKER}\n");
    let supported = Flags::from_help(&format!("{marker}{TASK_EDIT_HELP_MARKER}\n"));
    let older = Flags::from_help(&marker);
    let gateway = profile.identity.device.device_id.as_str();
    let peer = "00000000-0000-4000-8000-000000000030";

    for (path, route, flags, expected) in [
        (&canonical, gateway, supported, true),
        (&foreign, gateway, supported, false),
        (&canonical, gateway, older, false),
        (&canonical, peer, supported, false),
    ] {
        let started = crate::start(path, true, &environment, crate::now()).unwrap();
        let mut engine = fixture.engine();
        engine.native_edits_slot =
            crate::session_labels::Selection::allows_native_edits(started.labels.as_ref());
        engine.connector.flags.set(flags);
        let snapshot = json!({
            "host": "test",
            "sessions": [],
            "mobile_capabilities": flags.advertised(false),
        });
        let start = receiver.requests().len();
        engine
            .snapshot(
                &profile,
                MACHINE,
                route,
                "Private computer",
                snapshot,
                Value::Null,
            )
            .await
            .unwrap();
        let posts = receiver.requests();
        let (request, body) = &posts[start];
        assert!(request.starts_with("POST /v2/node/snapshot "));
        let envelope: EncryptedEnvelope = serde_json::from_value(body["envelope"].clone()).unwrap();
        let plain = crypto::open(
            &fixture.phone,
            &profile.identity.device,
            &envelope.header,
            &envelope,
        )
        .unwrap();
        let opened: Value = serde_json::from_slice(&plain).unwrap();
        let features = opened["snapshot"]["mobile_capabilities"]["features"]
            .as_array()
            .unwrap();
        assert!(features.contains(&json!(crate::capabilities::TASK_UPLOAD_FEATURE)));
        assert_eq!(
            features.contains(&json!(TASK_EDIT_FEATURE)),
            expected,
            "configuration {}, route {route}, native edit capability {}",
            path.file_name().unwrap().to_string_lossy(),
            flags.task_admitted_edit,
        );
    }
    receiver.finish().await;
}

#[tokio::test]
async fn exact_plaintext_ceiling_accepts_one_mib_and_refuses_next_byte_before_live_receiver() {
    let mut f = Fixture::new();
    let receiver = Receiver::new();
    let profile = receiver.bind(&mut f);
    let engine = f.engine();
    let base = json!({"host":"test","sessions":[],"fixture_padding":""});
    engine
        .snapshot(
            &profile,
            MACHINE,
            &profile.identity.device.device_id,
            "Private computer",
            base.clone(),
            Value::Null,
        )
        .await
        .unwrap();
    let open = |body: &Value| {
        let envelope: EncryptedEnvelope = serde_json::from_value(body["envelope"].clone()).unwrap();
        crypto::open(
            &f.phone,
            &profile.identity.device,
            &envelope.header,
            &envelope,
        )
        .unwrap()
    };
    let baseline = receiver.requests();
    assert_eq!(baseline.len(), 2);
    let baseline_bytes = open(&baseline[0].1).len();
    let mut exact = base;
    exact["fixture_padding"] = json!("x".repeat(1024 * 1024 - baseline_bytes));
    engine
        .snapshot(
            &profile,
            MACHINE,
            &profile.identity.device.device_id,
            "Private computer",
            exact.clone(),
            Value::Null,
        )
        .await
        .unwrap();
    let accepted = receiver.requests();
    assert_eq!(accepted.len(), 4);
    assert_eq!(open(&accepted[2].1).len(), 1024 * 1024);
    assert!(!receiver.task.as_ref().unwrap().is_finished());
    exact["fixture_padding"] = json!(format!("{}x", exact["fixture_padding"].as_str().unwrap()));
    assert!(matches!(
        engine
            .snapshot(
                &profile,
                MACHINE,
                &profile.identity.device.device_id,
                "Private computer",
                exact,
                Value::Null
            )
            .await,
        Err(Failure::Retry)
    ));
    assert_eq!(
        receiver.requests().len(),
        4,
        "oversized plaintext reached a healthy receiver"
    );
    assert!(!receiver.task.as_ref().unwrap().is_finished());
    receiver.finish().await;
}

#[tokio::test]
async fn optional_archive_preview_fits_the_packet_while_current_rows_stay_exact() {
    let mut f = Fixture::new();
    let receiver = Receiver::new();
    let profile = receiver.bind(&mut f);
    let engine = f.engine();
    let current = json!({"name":"codex/fixture/main","session_id":MACHINE,
        "run_id":REQUEST,"conversation_id":"fixture-conversation","state":"running",
        "activity":"working","phase":"working","reply_id":"original-reply",
        "unread_reply":false,"mobile_unread_reply":false,
        "allowed_actions":["inspect"],"pending_question_count":0,
        "subagents":[{"id":"child","state":"working","detail":"Original child detail"}]});
    let mut snapshot = json!({"host":"test","sessions":[current],"fixture_padding":"",
        "mobile_archive":{"schema":1,"available":true,"loaded":0,"total":80,"partial":true},
        "mobile_projects":{"available":true,"projects":[{"id":"fixture-project"}]},
        "mobile_accounts":{"available":true,"accounts":[{"id":"fixture-account"}]}});
    engine
        .snapshot(
            &profile,
            MACHINE,
            &profile.identity.device.device_id,
            "Private computer",
            snapshot.clone(),
            Value::Null,
        )
        .await
        .unwrap();
    let open = |body: &Value| {
        let envelope: EncryptedEnvelope = serde_json::from_value(body["envelope"].clone()).unwrap();
        let plain = crypto::open(
            &f.phone,
            &profile.identity.device,
            &envelope.header,
            &envelope,
        )
        .unwrap();
        assert!(plain.len() <= 1024 * 1024);
        (
            plain.len(),
            serde_json::from_slice::<Value>(&plain).unwrap(),
        )
    };
    let baseline = receiver.requests();
    assert_eq!(baseline.len(), 2);
    let (base_bytes, expected) = open(&baseline[0].1);
    snapshot["fixture_padding"] = json!("x".repeat(1024 * 1024 - base_bytes - 3500));
    let archived: Vec<Value> = (1..=3).map(|index| json!({
        "name":"codex/fixture/main", "state":"archived",
        "archive_id":format!("00000000-0000-4000-8000-{index:012}"),
        "run_id":format!("archived-run-{index}"),"conversation_id":format!("archived-conversation-{index}"),
        "last_message":"y".repeat(2000),"archived_at":100-index,
        "allowed_actions":["inspect","restore"]})).collect();
    snapshot["sessions"]
        .as_array_mut()
        .unwrap()
        .extend(archived.clone());
    snapshot["mobile_archive"]["loaded"] = json!(3);
    let before = snapshot.clone();
    let result = engine
        .snapshot(
            &profile,
            MACHINE,
            &profile.identity.device.device_id,
            "Private computer",
            snapshot,
            Value::Null,
        )
        .await;
    assert!(
        result.is_ok(),
        "optional preview blocked the entire current catalog: {result:?}"
    );
    let posted = receiver.requests();
    assert_eq!(posted.len(), 4);
    let (_, decoded) = open(&posted[2].1);
    let actual = &decoded["snapshot"];
    assert_eq!(actual["sessions"][0], expected["snapshot"]["sessions"][0]);
    assert_eq!(actual["sessions"].as_array().unwrap().len(), 2);
    assert_eq!(actual["sessions"][1], archived[0]);
    assert_eq!(
        actual["mobile_archive"],
        json!({"schema":1,"available":true,"loaded":1,"total":80,"partial":true})
    );
    for key in ["fixture_padding", "mobile_projects", "mobile_accounts"] {
        assert_eq!(actual[key], before[key]);
    }
    let mut mandatory_overflow = before;
    mandatory_overflow["fixture_padding"] = json!("z".repeat(1024 * 1024));
    assert!(matches!(
        engine
            .snapshot(
                &profile,
                MACHINE,
                &profile.identity.device.device_id,
                "Private computer",
                mandatory_overflow,
                Value::Null
            )
            .await,
        Err(Failure::Retry)
    ));
    assert_eq!(
        receiver.requests().len(),
        4,
        "mandatory overflow reached the healthy receiver"
    );
    assert!(!receiver.task.as_ref().unwrap().is_finished());
    receiver.finish().await;
}

#[tokio::test]
async fn quiet_listings_still_signal_and_only_confirmed_snapshots_can_be_skipped() {
    use std::sync::atomic::Ordering;
    let mut f = Fixture::new();
    let receiver = Receiver::new();
    let profile = receiver.bind(&mut f);
    let gateway = &profile.identity.device;
    let engine = f.engine();
    let publish = |clock, reply: &str| {
        engine.snapshot(
            &profile,
            MACHINE,
            &gateway.device_id,
            "Private computer",
            json!({"host":"test","metrics":{"uptime_seconds":clock},
                "sessions":[{"name":"codex/fixture/session","goal_observed_at":clock,
                    "phase":"ready","reply_id":reply}]}),
            json!({"away_for":clock}),
        )
    };
    let uploads = || {
        receiver
            .requests()
            .into_iter()
            .filter(|(line, _)| line.starts_with("POST /v2/node/snapshot "))
            .collect::<Vec<_>>()
    };
    publish(1, "first").await.unwrap();
    publish(2, "first").await.unwrap();
    assert_eq!(uploads().len(), 1);
    let signals = receiver.requests().pop().unwrap();
    assert!(signals.0.starts_with("POST /v2/node/signals "));
    assert_eq!(signals.1["presence"]["away_for"], 2);
    // A changed reply must be sent immediately, with its current observations.
    publish(3, "second").await.unwrap();
    let packets = uploads();
    assert_eq!(packets.len(), 2);
    let envelope: EncryptedEnvelope =
        serde_json::from_value(packets[1].1["envelope"].clone()).unwrap();
    let raw = crypto::open(&f.phone, gateway, &envelope.header, &envelope).unwrap();
    let decoded: Value = serde_json::from_slice(&raw).unwrap();
    assert_eq!(decoded["snapshot"]["metrics"]["uptime_seconds"], 3);
    assert_eq!(decoded["snapshot"]["sessions"][0]["goal_observed_at"], 3);
    assert_eq!(decoded["snapshot"]["sessions"][0]["reply_id"], "second");

    receiver.confirm.store(false, Ordering::SeqCst);
    publish(4, "third").await.unwrap();
    publish(4, "third").await.unwrap();
    receiver.confirm.store(true, Ordering::SeqCst);
    publish(5, "second").await.unwrap();
    assert_eq!(uploads().len(), 5);
    assert_eq!(receiver.requests().len(), 11);
    // A new engine may reuse durable ciphertext, never a previous acknowledgement.
    drop(engine);
    f.engine()
        .snapshot(
            &profile,
            MACHINE,
            &gateway.device_id,
            "Private computer",
            json!({"host":"test","metrics":{"uptime_seconds":5},
            "sessions":[{"name":"codex/fixture/session","goal_observed_at":5,
                "phase":"ready","reply_id":"second"}]}),
            Value::Null,
        )
        .await
        .unwrap();
    assert_eq!(uploads().len(), 6);
    receiver.finish().await;
}

#[tokio::test]
async fn membership_changes_refresh_every_recipient_and_idle_routes_only_send_signals() {
    let mut f = Fixture::new();
    let receiver = Receiver::new();
    let mut profile = receiver.bind(&mut f);
    let engine = f.engine();
    let listing = |sample| {
        json!({"host":"test","metrics":{"sampled_at":sample},
        "sessions":[{"name":"codex/fixture/session","goal_observed_at":sample,
        "details":"a".repeat(128 * 1024)}]})
    };
    engine
        .snapshot(
            &profile,
            MACHINE,
            &profile.identity.device.device_id,
            "Computer",
            listing(0),
            Value::Null,
        )
        .await
        .unwrap();
    let added =
        Identity::generate("00000000-0000-4000-8000-000000000004".into(), Role::Phone).unwrap();
    enroll_inventory_devices(&f, &mut profile, &[&added]);
    let gateway = &profile.identity.device;
    for sample in 1..=10 {
        engine
            .snapshot(
                &profile,
                MACHINE,
                &gateway.device_id,
                "Computer",
                listing(sample),
                Value::Null,
            )
            .await
            .unwrap();
    }
    let requests = receiver.requests();
    let packets: Vec<_> = requests
        .iter()
        .filter(|(line, _)| line.starts_with("POST /v2/node/snapshot "))
        .collect();
    assert_eq!(packets.len(), 3);
    assert_eq!(
        requests
            .iter()
            .filter(|(line, _)| line.starts_with("POST /v2/node/signals "))
            .count(),
        11
    );
    for phone in [&f.phone, &added] {
        let wire = packets[1..]
            .iter()
            .find(|(_, body)| {
                body["envelope"]["header"]["recipient_device_id"] == phone.public().device_id
            })
            .unwrap();
        let envelope: EncryptedEnvelope =
            serde_json::from_value(wire.1["envelope"].clone()).unwrap();
        assert_eq!(envelope.header.membership_head, profile.membership.head);
        let raw = crypto::open(phone, gateway, &envelope.header, &envelope).unwrap();
        let row: Value = serde_json::from_slice(&raw).unwrap();
        assert_eq!(row["snapshot"]["metrics"]["sampled_at"], 1);
    }
    receiver.finish().await;
}

#[cfg(unix)]
#[tokio::test]
async fn slow_peer_never_blocks_local_or_fast_peer_and_cannot_publish_after_withdrawal() {
    let mut f = Fixture::new();
    let settings = &mut Rc::get_mut(&mut f.connector).unwrap().settings;
    settings.interval = 0.05;
    settings.default_timeout = 10.0;
    let profile = workspace::load_active(&f.private_dir).unwrap();
    let receiver = Receiver::with_membership(json!({
        "changes": [], "membership_revision": profile.membership.revision,
        "membership_head": profile.membership.head
    }));
    receiver.bind(&mut f);
    let native = &f.connector.native;
    let mut peers = ["one", "two"].map(|via| {
        let machine = uuid::Uuid::new_v4().to_string();
        (crate::fleet::route_id(via, &machine), via, machine)
    });
    peers.sort();
    let [(slow, via, _), (fast, _, _)] = &peers;
    *native.slow_peer.borrow_mut() = via.to_string();
    *native.peers.borrow_mut() = peers
        .iter()
        .map(|(_, via, id)| json!({"via":via,"machine_id":id,"name":via,"online":true}))
        .collect();
    let engine = f.engine();
    let gateway = &profile.identity.device.device_id;
    let signals = |route: &str| {
        receiver
            .requests()
            .iter()
            .filter(|(_, body)| body["complete_route"] == route)
            .count()
    };
    let scenario = async {
        native.peer_started.wait().await;
        let first = signals(gateway);
        assert!(first >= 1);
        while signals(gateway) < first + 2 || signals(fast) == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(
            native
                .observation
                .borrow()
                .as_ref()
                .unwrap()
                .inventory_reads,
            1
        );
        assert_eq!(signals(slow), 0);
        let manifests: Vec<_> = receiver
            .requests()
            .into_iter()
            .filter(|(path, _)| path.starts_with("POST /v2/node/routes "))
            .collect();
        assert_eq!(manifests.len(), 1);
        assert_eq!(manifests[0].1["routes"].as_array().unwrap().len(), 3);
        // Model a previously published route withdrawn during the slow listing.
        engine.published.borrow_mut().insert(slow.clone());
        f.connector
            .fleet
            .as_ref()
            .unwrap()
            .routes
            .borrow_mut()
            .remove(slow);
        native.peers.borrow_mut().retain(|row| row["via"] != *via);
        native.peer_release.set();
        while signals(fast) < 2 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let rows = receiver.requests();
        assert!(rows
            .iter()
            .any(|(path, _)| path.starts_with(&format!("DELETE /v2/node/routes/{slow} "))));
        assert!(!rows
            .iter()
            .any(|(_, body)| body["envelope"]["header"]["route_id"] == *slow));
        assert_eq!(signals(slow), 0);
    };
    let run = async {
        if let Either::Left(_) =
            future::select(Box::pin(engine.heartbeats()), Box::pin(scenario)).await
        {
            panic!("heartbeat loop stopped before the slow listing settled");
        }
    };
    tokio::time::timeout(Duration::from_secs(5), run)
        .await
        .unwrap();
    receiver.finish().await;
}

#[tokio::test]
async fn snapshot_sync_is_opted_in_per_reader_and_recovers_without_native_replay() {
    let mut f = Fixture::new();
    let receiver = Receiver::new();
    let mut profile = receiver.bind(&mut f);
    let legacy =
        Identity::generate("00000000-0000-4000-8000-000000000004".into(), Role::Phone).unwrap();
    enroll_inventory_devices(&f, &mut profile, &[&legacy]);
    let gateway = &profile.identity.device;
    let engine = f.engine();
    let header = f.request(&profile, REQUEST, &gateway.device_id, "").header;
    let body = json!({"request_id":REQUEST,"computer_id":MACHINE,"session":"codex/fixture/sync",
        "operation":"inspect","payload":{},"encrypted_transport":{"gateway_id":gateway.device_id,
            "route_id":gateway.device_id,"machine_id":MACHINE,"snapshot_sync_v1":true}});
    let wire = crypto::seal(&f.phone, gateway, header, &encoded(&body).unwrap()).unwrap();
    engine.receive(&profile, json!(wire)).await.unwrap();
    let native_count = f.connector.native.calls.borrow().len();
    for change in 0..2 {
        let sessions: Vec<_> = (0..400)
            .map(|i| {
                json!({
                    "name":format!("codex/fixture/{i}"),"summary":if i == 30 {change} else {0},
                    "run_id":format!("run-{i}"),"details":"every other session remains unchanged"
                })
            })
            .collect();
        engine
            .snapshot(
                &profile,
                MACHINE,
                &gateway.device_id,
                "Fixture",
                json!({"sessions":sessions}),
                Value::Null,
            )
            .await
            .unwrap();
    }
    let mut sources = Vec::new();
    let mut legacy_sizes = Vec::new();
    let mut sync_sizes = Vec::new();
    for (path, body) in receiver.requests() {
        if !path.starts_with("POST /v2/node/snapshot ") {
            continue;
        }
        let envelope: EncryptedEnvelope = serde_json::from_value(body["envelope"].clone()).unwrap();
        let upgraded = envelope.header.recipient_device_id == f.phone.public().device_id;
        let phone = if upgraded { &f.phone } else { &legacy };
        let bytes = crypto::open(phone, gateway, &envelope.header, &envelope).unwrap();
        let row: Value = serde_json::from_slice(&bytes).unwrap();
        if upgraded {
            sync_sizes.push(encoded(&body).unwrap().len());
            sources.push(row[snapshot_sync::FIELD].clone());
        } else {
            legacy_sizes.push(encoded(&body).unwrap().len());
            assert_eq!(row["snapshot"]["sessions"].as_array().unwrap().len(), 400);
        }
    }
    assert_eq!(sources.len(), 2);
    assert_eq!(legacy_sizes.len(), 2);
    assert!(sources[0]["base"].is_null());
    assert_eq!(sources[1]["base"], sources[0]["hash"]);
    assert!(sync_sizes[0] < legacy_sizes[0]);
    assert!(sync_sizes[1] < sync_sizes[0]);
    println!("400 sessions, encrypted POST sizes legacy={legacy_sizes:?} sync={sync_sizes:?}");
    let id = uuid::Uuid::new_v4().to_string();
    let request = inventory_wire(
        &f,
        &profile,
        &f.phone,
        &id,
        snapshot_sync::RECOVER,
        json!({"base":sources[0]["hash"]}),
    );
    engine.receive(&profile, request.clone()).await.unwrap();
    let (sealed, receipt) = inventory_receipt(&f, &profile, &id);
    assert_eq!(receipt["result"], sources[0]);
    engine.receive(&profile, request).await.unwrap();
    assert_eq!(inventory_receipt(&f, &profile, &id).0, sealed);
    assert_eq!(f.connector.native.calls.borrow().len(), native_count);
    receiver.finish().await;
}

#[cfg(unix)]
#[tokio::test]
async fn ready_reads_follow_the_current_discovery_and_leave_mutations_alone() {
    let mut f = Fixture::new();
    let receiver = Receiver::new();
    receiver.bind(&mut f);
    let native = &f.connector.native;
    let engine = f.engine();
    engine.observe_local(MACHINE).await.unwrap();
    for hint in [json!(true), json!(false), json!("true"), Value::Null] {
        *native.peers.borrow_mut() = vec![json!({"via":"fixture","online":true,"machine_id":
            "00000000-0000-4000-8000-000000000099","name":"Peer","posix_ready":hint})];
        engine.discover_peers(MACHINE).await;
        let fleet = f.connector.fleet.as_ref().unwrap();
        let peer = fleet.contexts.borrow().values().next().unwrap().clone();
        let route = fleet.routes.borrow().values().next().unwrap().clone();
        assert!(route.manifest().get("posix_ready").is_none());
        for op in [
            "ls",
            "archives",
            "inspect",
            "account",
            "__mobile-catalog",
            "--help",
            "send",
            "task",
            "answer",
            "repository",
            "swarm",
        ] {
            let _ = peer.native(crate::native::Call::new([op])).await;
            let calls = native.calls.borrow();
            let argv = calls.last().unwrap();
            let read = matches!(
                op,
                "ls" | "archives" | "inspect" | "account" | "__mobile-catalog" | "--help"
            );
            if read && hint == true {
                assert_eq!(argv, &["swarm", "mobile-peer", "--json", "--ready"]);
            } else {
                assert_eq!(argv, &["swarm", "mobile-peer", "--json"]);
            }
        }
    }
    receiver.finish().await;
}

#[cfg(unix)]
#[tokio::test]
async fn snapshot_sync_peer_batch_requires_both_markers_and_reuses_all_three_reads() {
    for gateway in [false, true] {
        let mut f = Fixture::new();
        let receiver = Receiver::new();
        receiver.bind(&mut f);
        let native = &f.connector.native;
        *native.peers.borrow_mut() = vec![json!({"via":"fixture","online":true,"machine_id":
            "00000000-0000-4000-8000-000000000099","name":"Peer"})];
        let engine = f.engine();
        engine.observe_local(MACHINE).await.unwrap();
        let mut flags = f.connector.flags.get();
        flags.peer_catalog = gateway;
        f.connector.flags.set(flags);
        engine.discover_peers(MACHINE).await;
        let peer = f
            .connector
            .fleet
            .as_ref()
            .unwrap()
            .contexts
            .borrow()
            .values()
            .next()
            .unwrap()
            .clone();
        let snapshot = peer.snapshot().await.unwrap();
        assert_eq!(
            snapshot["mobile_projects"]["projects"][0]["tasks_digest"],
            "a".repeat(64)
        );
        let peer_calls = || {
            native
                .payloads
                .borrow()
                .iter()
                .flatten()
                .filter_map(|row| row["argv"][0].as_str().map(str::to_owned))
                .collect::<Vec<_>>()
        };
        let calls = peer_calls();
        if gateway {
            assert_eq!(calls, ["--help", "ls", "__mobile-catalog"]);
        } else {
            assert_eq!(calls, ["--help", "ls", "swarm", "task", "account"]);
        }
        peer.snapshot().await.unwrap();
        assert_eq!(&peer_calls()[calls.len()..], ["ls"]);
        receiver.finish().await;
    }
}

fn guarded_fixture() -> Fixture {
    let f = Fixture::new();
    let native = &f.connector.native;
    *native.observation.borrow_mut() = Some(Observation {
        machine: MACHINE.into(),
        change_after_listing: false,
        inventory_reads: 0,
    });
    native.guarded_snapshot.set(true);
    *native.listing.borrow_mut() = Some(json!({
        "guarded_snapshot_v1": MACHINE, "sessions":[{
            "name":"codex/fixture/live", "cmd":"codex","tracked":true,
            "process_state":"running","runtime_state":"live",
            "run_id":"run","conversation_id":"conversation",
            "mobile_attention_v1":[{"question_id":"z","question_hash":"q","optional":true},
                {"question_id":"a","question_hash":"h"}]
        }]
    }));
    f
}

#[tokio::test]
async fn guarded_listing_reuses_only_complete_current_attention_and_checks_the_machine() {
    let f = guarded_fixture();
    let native = &f.connector.native;
    let engine = f.engine();
    engine.machine.replace(None);
    let count = |word: &str| {
        native
            .calls
            .borrow()
            .iter()
            .filter(|argv| argv.iter().any(|a| a == word))
            .count()
    };
    let (_, snapshot) = engine.local_observation().await.unwrap();
    assert!(snapshot.get("guarded_snapshot_v1").is_none());
    let row = &snapshot["sessions"][0];
    assert!(row.get("mobile_attention_v1").is_none());
    assert_eq!(
        row["mobile_attention"],
        json!([{"question_id":"a","question_hash":"h"},
        {"question_id":"z","question_hash":"q","optional":true}])
    );

    let set = |cards| {
        native.listing.borrow_mut().as_mut().unwrap()["sessions"][0]["mobile_attention_v1"] = cards
    };
    set(json!([]));
    let (_, snapshot) = engine.local_observation().await.unwrap();
    assert_eq!(snapshot["sessions"][0]["mobile_attention"], json!([]));
    assert_eq!(count("identity"), 1);
    assert_eq!(count("inspect"), 0);
    assert_eq!(count("--mobile-snapshot"), 2);
    assert!(native
        .calls
        .borrow()
        .iter()
        .filter(|call| call.windows(2).any(|a| a == ["ls", "--json"]))
        .all(|call| call
            == &[
                "--expect-machine",
                MACHINE,
                "ls",
                "--json",
                "--local",
                "--no-archives",
                "--mobile-snapshot"
            ]));

    for invalid in [
        Value::Null,
        json!([{"question_id":"a","question_hash":"h","body":"private"}]),
        json!([{"question_id":"","question_hash":"h"}]),
        Value::Array(vec![json!({"question_id":"a","question_hash":"h"}); 65]),
    ] {
        let before = count("inspect");
        set(invalid);
        let (_, snapshot) = engine.local_observation().await.unwrap();
        let row = &snapshot["sessions"][0];
        assert!(row.get("mobile_attention_v1").is_none());
        assert!(row.get("mobile_attention").is_none());
        assert_eq!(count("inspect"), before + 1);
    }
    native.guarded_snapshot.set(false);
    assert_eq!(engine.local_identity().await.unwrap(), MACHINE);
    assert_eq!(count("identity"), 2);
    assert!(!f.connector.flags.get().guarded_snapshot);
}

#[tokio::test]
async fn guarded_listing_never_publishes_an_unverified_machine_or_replays_a_failed_listing() {
    let f = guarded_fixture();
    let native = &f.connector.native;
    let engine = f.engine();
    engine.local_observation().await.unwrap();
    let other = "00000000-0000-4000-8000-000000000099";
    for invalid in [
        json!({"sessions":[]}),
        json!({"guarded_snapshot_v1":other,"sessions":[]}),
    ] {
        *native.listing.borrow_mut() = Some(invalid);
        assert!(engine.local_observation().await.is_err());
        assert!(!f.connector.stopping.is_set());
    }
    native.observation.borrow_mut().as_mut().unwrap().machine = other.into();
    assert!(engine.local_observation().await.is_err());
    assert!(f.connector.stopping.is_set());
    assert_eq!(
        native
            .calls
            .borrow()
            .iter()
            .filter(|argv| argv.windows(2).any(|a| a == ["ls", "--json"]))
            .count(),
        4
    );
}
