//! The runtime's whole top-level async body is `Box::pin`'d so it lives on
//! the heap, not on the caller's stack. Windows reserves only 1 MiB for the
//! main thread against 8 MiB on Linux, so run the startup path on a 1 MiB
//! thread: a regression overflows on every platform, not only on Windows.
use std::sync::mpsc;
use std::time::Duration;

use zerus_mobile_connector::{config, run, start};

#[test]
fn the_runtime_startup_survives_a_one_mebibyte_stack() {
    let dir = std::env::temp_dir().join(format!("zerus-connector-stack-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let config_path = dir.join("connector.json");
    std::fs::write(
        &config_path,
        serde_json::json!({
            "server_url": "https://relay.example.test",
            "node_token": "fixture-token",
            "state_dir": dir.join("state"),
        })
        .to_string(),
    )
    .unwrap();
    let environment = config::Environment::current().unwrap();
    let started = start(&config_path, false, &environment, 1.0).unwrap();
    let (tx, rx) = mpsc::channel();
    let handle = std::thread::Builder::new()
        .stack_size(1024 * 1024)
        .spawn(move || {
            let code = run(started);
            let _ = tx.send(code);
        })
        .unwrap();
    // The unreachable relay keeps the heartbeat and request loops retrying;
    // a stack overflow aborts the thread before it can send its exit code.
    match rx.recv_timeout(Duration::from_secs(5)) {
        Ok(code) => {
            handle.join().unwrap();
            assert!(code <= 1, "the runtime exited with {code}");
        }
        Err(mpsc::RecvTimeoutError::Timeout) => {
            assert!(
                !handle.is_finished(),
                "the runtime overflowed its 1 MiB stack before the heartbeat"
            );
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            panic!("the runtime aborted before starting (stack overflow)");
        }
    }
    // The started runtime still holds the journal; the temporary state is
    // left for the OS to reap once this test binary exits.
}

#[test]
fn the_encrypted_startup_survives_a_one_mebibyte_stack() {
    use std::collections::BTreeMap;
    use zerus_mobile_connector::workspace::{self, Profile};
    use zerus_mobile_crypto::{
        self as crypto, Identity, MembershipAction, MembershipState, MembershipStatement, Role,
        SignedMembership,
    };

    let temporary = tempfile::tempdir().unwrap();
    let private_dir = temporary.path().join("workspace-private");
    let computer = Identity::generate(
        "00000000-0000-4000-8000-000000000001".into(),
        Role::Computer,
    )
    .unwrap();
    let phone =
        Identity::generate("00000000-0000-4000-8000-000000000002".into(), Role::Phone).unwrap();
    let genesis = SignedMembership::sign(
        MembershipStatement {
            workspace_id: "00000000-0000-4000-8000-000000000003".into(),
            revision: 0,
            previous_head: crypto::encode(&[0; 32]),
            issuer_device_id: computer.public().device_id.clone(),
            issuer_key_generation: 1,
            action: MembershipAction::Add,
            device: Some(computer.public().clone()),
            revoked_device_id: None,
        },
        &computer,
    )
    .unwrap();
    let mut membership = MembershipState::from_genesis(&genesis).unwrap();
    let mut historical_heads = BTreeMap::from([(0, membership.head.clone())]);
    membership
        .apply_next(
            &SignedMembership::sign(
                MembershipStatement {
                    workspace_id: membership.workspace_id.clone(),
                    revision: 1,
                    previous_head: membership.head.clone(),
                    issuer_device_id: computer.public().device_id.clone(),
                    issuer_key_generation: 1,
                    action: MembershipAction::Add,
                    device: Some(phone.public().clone()),
                    revoked_device_id: None,
                },
                &computer,
            )
            .unwrap(),
        )
        .unwrap();
    historical_heads.insert(1, membership.head.clone());
    let profile = Profile {
        server_url: "http://127.0.0.1:1".into(),
        workspace_name: "Private workspace".into(),
        computer_name: "Private computer".into(),
        node_token: crypto::encode(&[1; 32]),
        identity: computer.to_record(),
        membership,
        historical_heads,
        state_dir: private_dir.join(format!("receipts-{}", computer.public().device_id)),
    };
    let store = zerus_mobile_connector::private_state::Store::lock(&private_dir, true).unwrap();
    store
        .replace("active.json", "", &serde_json::to_vec(&profile).unwrap())
        .unwrap();
    drop(store);
    let _ = workspace::relay(&profile, true);

    let config_path = temporary.path().join("connector.json");
    std::fs::write(
        &config_path,
        serde_json::json!({
            "server_url": profile.server_url,
            "state_dir": profile.state_dir,
            "hgs_path": "hgs",
            "encrypted_workspace": {"version": 1, "state_dir": private_dir},
        })
        .to_string(),
    )
    .unwrap();
    let environment = config::Environment::current().unwrap();
    let started = start(&config_path, true, &environment, 1.0).unwrap();
    let (tx, rx) = mpsc::channel();
    let handle = std::thread::Builder::new()
        .stack_size(1024 * 1024)
        .spawn(move || {
            let code = run(started);
            let _ = tx.send(code);
        })
        .unwrap();
    // The encrypted runtime reaches workspace_lifecycle::publish before its
    // heartbeat loop; a stack overflow aborts the thread before the control
    // file appears. Require positive post-entry progress, not just no crash.
    let control = profile.state_dir.join("workspace-control.json");
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    while !control.exists() && std::time::Instant::now() < deadline {
        if handle.is_finished() {
            let code = rx.try_recv().ok();
            panic!("the encrypted runtime exited before publishing (stack overflow): {code:?}");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        control.exists(),
        "the encrypted runtime never reached generation publish"
    );
}
