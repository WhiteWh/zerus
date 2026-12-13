#![cfg(unix)]
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};
use zerus_client_core::account_actions::Values;
use zerus_client_core::{
    account_actions::{Binding, Kind},
    ComputerId,
};
static NEXT: AtomicUsize = AtomicUsize::new(0);
struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
/// A symlink to the checked-in (executable) fake, never a copy: writing a new
/// executable while another test thread forks lets the child inherit the
/// write fd, and exec then fails with ETXTBSY. The fake reads its files beside
/// the link (`Path(__file__).parent`), not beside the target.
fn link_fake(dir: &Path, script: &str) {
    let hgs = dir.join("hgs");
    let _ = fs::remove_file(&hgs);
    std::os::unix::fs::symlink(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/support")
            .join(script),
        hgs,
    )
    .unwrap();
}
fn setup() -> (Scratch, Binding) {
    let dir = std::env::temp_dir().join(format!(
        "zerus-account-edit-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir(&dir).unwrap();
    link_fake(&dir, "fake_hgs_account_edits.py");
    let catalog = json!({"revision":"r1","setup_revision":true,"profiles":[{"id":"work","provider":"codex","home":"/accounts/example","label":"Example","auth_revision":"a1"}]});
    fs::write(dir.join("catalog.json"), catalog.to_string()).unwrap();
    let binding = Binding::capture(
        ComputerId("studio".into()),
        "11111111-1111-4111-8111-111111111111".into(),
        &catalog,
        "work",
    )
    .unwrap();
    (Scratch(dir), binding)
}
#[test]
fn each_catalog_edit_reads_fresh_then_dispatches_exactly_once() {
    for kind in [Kind::Rename, Kind::Default, Kind::Remove] {
        let (scratch, binding) = setup();
        let result = binding
            .execute(&scratch.0.join("hgs"), kind, "New account")
            .unwrap();
        assert_eq!(result["revision"], "r2");
        let calls: Vec<Value> = fs::read_to_string(scratch.0.join("calls.jsonl"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0][4], "ls");
        match kind {
            Kind::Rename => assert_eq!(result["profiles"][0]["label"], "New account"),
            Kind::Default => assert_eq!(result["profiles"][0]["is_default"], true),
            Kind::Remove => assert_eq!(result["profiles"], json!([])),
            _ => unreachable!(),
        }
    }
}
#[test]
fn changed_catalog_refuses_before_the_effect() {
    let (scratch, binding) = setup();
    let mut catalog: Value =
        serde_json::from_slice(&fs::read(scratch.0.join("catalog.json")).unwrap()).unwrap();
    catalog["revision"] = json!("new");
    fs::write(scratch.0.join("catalog.json"), catalog.to_string()).unwrap();
    assert!(binding
        .execute(&scratch.0.join("hgs"), Kind::Remove, "")
        .is_err());
    assert_eq!(
        fs::read_to_string(scratch.0.join("calls.jsonl"))
            .unwrap()
            .lines()
            .count(),
        1
    );
}
#[test]
fn an_uncertain_exit_never_replays_the_mutation() {
    let (scratch, binding) = setup();
    fs::write(scratch.0.join("uncertain"), b"fixture").unwrap();
    assert!(binding
        .execute(&scratch.0.join("hgs"), Kind::Rename, "New account")
        .is_err());
    assert_eq!(
        fs::read_to_string(scratch.0.join("calls.jsonl"))
            .unwrap()
            .lines()
            .count(),
        2
    );
    assert!(binding
        .execute(&scratch.0.join("hgs"), Kind::Rename, "New account")
        .is_err());
    assert_eq!(
        fs::read_to_string(scratch.0.join("calls.jsonl"))
            .unwrap()
            .lines()
            .count(),
        3,
        "second explicit call performs only its read and refuses the stale revision"
    );
}

#[test]
fn model_catalog_is_read_only_and_settings_use_the_same_guarded_cas() {
    let (scratch, binding) = setup();
    let models = binding.model_settings(&scratch.0.join("hgs")).unwrap();
    assert_eq!(models.models[0].id, "model-a");
    assert_eq!(models.provider_defaults.effort, "low");
    assert_eq!(
        fs::read_to_string(scratch.0.join("calls.jsonl"))
            .unwrap()
            .lines()
            .count(),
        2
    );
    let values = Values {
        model: "model-a".into(),
        effort: "high".into(),
        ..Default::default()
    };
    models.validate(&values).unwrap();
    let saved = binding
        .execute_values(&scratch.0.join("hgs"), Kind::Model, &values)
        .unwrap();
    assert_eq!(
        saved["profiles"][0]["model_defaults"],
        json!({"model":"model-a","effort":"high"})
    );
    let (scratch, binding) = setup();
    let saved = binding
        .execute_values(
            &scratch.0.join("hgs"),
            Kind::Permissions,
            &Values {
                mode: "bypass".into(),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(saved["profiles"][0]["permission_mode"], "bypass");
    assert_eq!(
        fs::read_to_string(scratch.0.join("calls.jsonl"))
            .unwrap()
            .lines()
            .count(),
        2
    );
}

#[test]
fn setup_creates_once_restores_only_exact_saved_evidence_and_keeps_keys_off_arguments() {
    use zerus_client_core::account_actions::setup::Host;
    let (scratch, binding) = setup();
    let read = || {
        serde_json::from_slice::<Value>(&fs::read(scratch.0.join("catalog.json")).unwrap()).unwrap()
    };
    let host = Host::capture(
        binding.computer.clone(),
        binding.machine_id.clone(),
        &read(),
    )
    .unwrap();
    let created = host
        .create(&scratch.0.join("hgs"), "codex-new", "codex", "Work")
        .unwrap();
    assert_eq!(created["profiles"][1]["id"], "codex-new");
    assert!(host
        .create(&scratch.0.join("hgs"), "codex-other", "codex", "Work")
        .is_err());
    let mut catalog = read();
    let saved = catalog["profiles"].as_array_mut().unwrap().remove(1);
    catalog["removed_profiles"] = json!([saved.clone()]);
    fs::write(scratch.0.join("catalog.json"), catalog.to_string()).unwrap();
    let host = Host::capture(
        binding.computer.clone(),
        binding.machine_id.clone(),
        &catalog,
    )
    .unwrap();
    let mut forged = saved.clone();
    forged["home"] = json!("/accounts/other");
    assert!(host.restore(&scratch.0.join("hgs"), &forged).is_err());
    let restored = host.restore(&scratch.0.join("hgs"), &saved).unwrap();
    assert_eq!(restored["profiles"][1]["id"], "codex-new");
    let mut catalog = read();
    catalog["profiles"] =
        json!([{"id":"native-dsh","provider":"dsh","installed":true,"label":"Example"}]);
    fs::write(scratch.0.join("catalog.json"), catalog.to_string()).unwrap();
    let host = Host::capture(binding.computer, binding.machine_id, &catalog).unwrap();
    host.set_key(&scratch.0.join("hgs"), Some("Work"), "fixture-secret")
        .unwrap();
    assert!(!fs::read_to_string(scratch.0.join("calls.jsonl"))
        .unwrap()
        .contains("fixture-secret"));
}

#[test]
fn usage_keys_travel_on_stdin_under_the_catalog_revision() {
    use sha2::Digest;
    use zerus_client_core::account_actions::{self, setup::Host};
    let (scratch, binding) = setup();
    let mut catalog: Value =
        serde_json::from_slice(&fs::read(scratch.0.join("catalog.json")).unwrap()).unwrap();
    catalog["subscriptions"] = serde_json::json!([{"id":"zai","name":"Z.ai GLM Coding Plan","host":"https://api.z.ai","key_saved":false,"usage":null}]);
    fs::write(scratch.0.join("catalog.json"), catalog.to_string()).unwrap();
    let hgs = scratch.0.join("hgs");
    let host = Host::capture(
        binding.computer.clone(),
        binding.machine_id.clone(),
        &catalog,
    )
    .unwrap();
    let added = host
        .set_usage_key(&hgs, "zai", "Work", "fixture-secret", None)
        .unwrap();
    // As the real CLI, the fake marks the saved key's row: the marker is the
    // first 16 hexadecimal characters of the key's SHA-256.
    let marker: String = format!("{:x}", sha2::Sha256::digest(b"fixture-secret"));
    assert_eq!(
        added["subscriptions"][0],
        serde_json::json!({"id":"zai","name":"Z.ai GLM Coding Plan","host":"https://api.z.ai","key_saved":true,"label":"Work","usage":null,"usage_binding":{"source":"zai","credential":&marker[..16]}})
    );
    assert_eq!(
        added["revision"], "r1",
        "a key edit does not move the catalog revision"
    );
    // Review Focus 5: the row gained a key since this host was captured. The
    // revision is still r1, so only the row check refuses the second Add.
    assert_eq!(
        host.set_usage_key(&hgs, "zai", "", "fixture-secret", None)
            .unwrap_err(),
        account_actions::CHANGED
    );
    // Replace goes through the same call with the saved key's marker.
    let replaced = host
        .set_usage_key(&hgs, "zai", "Home", "fixture-secret", Some(&marker[..16]))
        .unwrap();
    assert_eq!(
        replaced["subscriptions"][0]["label"],
        serde_json::json!("Home")
    );
    assert_eq!(replaced["revision"], "r1");
    let removed = host
        .remove_usage_key(&hgs, "zai", Some(&marker[..16]))
        .unwrap();
    assert_eq!(
        removed["subscriptions"][0]["key_saved"],
        serde_json::json!(false)
    );
    assert_eq!(
        host.remove_usage_key(&hgs, "zai", Some(&marker[..16]))
            .unwrap_err(),
        account_actions::CHANGED,
        "nothing left to remove: the row check again"
    );
    // The fake logs each whole argv as a JSON array, `@studio
    // --expect-machine ID account …`: the verb is the fifth word.
    let calls: Vec<Value> = fs::read_to_string(scratch.0.join("calls.jsonl"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let verbs: Vec<&str> = calls.iter().map(|call| call[4].as_str().unwrap()).collect();
    assert_eq!(
        verbs,
        [
            "ls",
            "usage-key",
            "ls",
            "ls",
            "usage-key",
            "ls",
            "usage-key",
            "ls"
        ],
        "one fresh read before each call, and no call for a refused edit"
    );
    let tail = |at: usize| calls[at].as_array().unwrap()[4..].to_vec();
    assert_eq!(
        tail(1),
        ["usage-key", "set", "zai", "--json", "--revision", "r1"]
    );
    assert_eq!(
        tail(4),
        ["usage-key", "set", "zai", "--json", "--revision", "r1"]
    );
    assert_eq!(tail(6), ["usage-key", "rm", "zai", "--revision", "r1"]);
    assert!(!calls
        .iter()
        .any(|call| call.to_string().contains("fixture-secret")));
}

#[test]
fn a_key_replaced_since_the_dialog_is_never_overwritten_or_removed() {
    use zerus_client_core::account_actions::{setup::Host, CHANGED};

    let (scratch, binding) = setup();
    let catalog_path = scratch.0.join("catalog.json");
    let hgs = scratch.0.join("hgs");
    let mut catalog: Value = serde_json::from_slice(&fs::read(&catalog_path).unwrap()).unwrap();
    let marker_a = "0123456789abcdef";
    let marker_b = "fedcba9876543210";
    let saved = |marker, label| {
        json!({
            "id": "zai",
            "key_saved": true,
            "label": label,
            "usage_binding": {"source":"zai","credential":marker}
        })
    };
    catalog["subscriptions"] = json!([saved(marker_a, "Original")]);
    fs::write(&catalog_path, catalog.to_string()).unwrap();
    let host = Host::capture(binding.computer, binding.machine_id, &catalog).unwrap();
    catalog["subscriptions"][0] = saved(marker_b, "Terminal");
    fs::write(&catalog_path, catalog.to_string()).unwrap();

    assert_eq!(
        host.set_usage_key(&hgs, "zai", "Work", "fixture-secret", Some(marker_a)),
        Err(CHANGED.to_owned()),
        "the fresh listing refuses to overwrite a replacement"
    );
    assert_eq!(
        host.remove_usage_key(&hgs, "zai", Some(marker_a)),
        Err(CHANGED.to_owned()),
        "the fresh listing refuses to remove a replacement"
    );
    let read = json!([
        "@studio",
        "--expect-machine",
        "11111111-1111-4111-8111-111111111111",
        "account",
        "ls"
    ]);
    let calls = |dir: &Path| -> Vec<Value> {
        fs::read_to_string(dir.join("calls.jsonl"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    };
    assert_eq!(
        calls(&scratch.0),
        [read.clone(), read.clone()],
        "Replace and Remove dispatch only the two fresh reads"
    );
    let after: Value = serde_json::from_slice(&fs::read(&catalog_path).unwrap()).unwrap();
    assert_eq!(
        after["subscriptions"][0],
        saved(marker_b, "Terminal"),
        "the terminal's replacement marker and label are preserved"
    );

    let (scratch, binding) = setup();
    let catalog_path = scratch.0.join("catalog.json");
    let hgs = scratch.0.join("hgs");
    let mut catalog: Value = serde_json::from_slice(&fs::read(&catalog_path).unwrap()).unwrap();
    catalog["subscriptions"] = json!([{"id":"zai","key_saved":false}]);
    fs::write(&catalog_path, catalog.to_string()).unwrap();
    let host = Host::capture(binding.computer, binding.machine_id, &catalog).unwrap();
    catalog["subscriptions"][0] = saved(marker_b, "Terminal");
    fs::write(&catalog_path, catalog.to_string()).unwrap();

    assert_eq!(
        host.set_usage_key(&hgs, "zai", "Work", "fixture-secret", None),
        Err(CHANGED.to_owned()),
        "the fresh listing refuses an Add after a key was saved"
    );
    assert_eq!(
        calls(&scratch.0),
        [read],
        "a refused Add dispatches only the fresh read"
    );
}

#[test]
fn transfer_uses_existing_hgs_copy_with_both_computer_catalog_and_auth_guards() {
    use zerus_client_core::account_actions::{setup::Host, transfer};
    for scenario in ["success", "legacy", "uncertain", "changed"] {
        let (scratch, binding) = setup();
        link_fake(&scratch.0, "fake_hgs_account_transfer.py");
        let mut source: Value =
            serde_json::from_slice(&fs::read(scratch.0.join("catalog.json")).unwrap()).unwrap();
        source["copy_revision"] = json!(true);
        source["profiles"][0]["portable"] = json!(true);
        source["profiles"][0]["credential_file"] = json!(true);
        if scenario == "changed" {
            source["profiles"][0]["auth_revision"] = json!("different");
        }
        fs::write(scratch.0.join("studio.json"), source.to_string()).unwrap();
        let destination = json!({"revision":"r1","setup_revision":true,"copy_revision":true,"profiles":[],"removed_profiles":[]});
        fs::write(scratch.0.join("lab.json"), destination.to_string()).unwrap();
        let target = Host::capture(
            ComputerId("lab".into()),
            "22222222-2222-4222-8222-222222222222".into(),
            &destination,
        )
        .unwrap();
        if ["legacy", "uncertain"].contains(&scenario) {
            fs::write(scratch.0.join(scenario), b"fixture").unwrap();
        }
        let result = transfer::copy(
            &scratch.0.join("hgs"),
            &binding,
            &target,
            "codex-copy",
            "Example",
        );
        match scenario {
            "success" => assert_eq!(result.unwrap()["profiles"][0]["id"], "codex-copy"),
            "uncertain" => assert!(result.unwrap_err().issued),
            _ => assert!(!result.unwrap_err().issued),
        }
        let calls: Vec<Value> = fs::read_to_string(scratch.0.join("calls.jsonl"))
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        let effects = calls
            .iter()
            .filter(|args| args[0] == "account" && args[1] == "copy")
            .count();
        assert_eq!(
            effects,
            usize::from(["success", "uncertain"].contains(&scenario))
        );
    }
}

/// #2533 review (P3): Teams' member choices list one provider's accounts
/// (`account ls --provider P`) and nothing else; other providers and a
/// malformed computer identity are refused before any call.
#[test]
fn a_provider_listing_reads_only_that_providers_accounts() {
    use zerus_client_core::account_actions::{provider_catalog, CHANGED};
    const MACHINE: &str = "11111111-1111-4111-8111-111111111111";
    let (scratch, _) = setup();
    let path = scratch.0.join("catalog.json");
    let mut catalog: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    catalog["profiles"].as_array_mut().unwrap().push(
        json!({"id":"kimi-work","provider":"kimi","home":"/accounts/kimi","label":"Kimi","auth_revision":"a1"}),
    );
    fs::write(&path, catalog.to_string()).unwrap();
    let hgs = scratch.0.join("hgs");
    let listed = provider_catalog(&hgs, MACHINE, "kimi").unwrap();
    assert_eq!(listed["revision"], "r1");
    let ids: Vec<_> = listed["profiles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["kimi-work"]);
    let calls = || -> Vec<Value> {
        fs::read_to_string(scratch.0.join("calls.jsonl"))
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    };
    assert_eq!(
        calls(),
        [json!([
            "--expect-machine",
            MACHINE,
            "account",
            "ls",
            "--provider",
            "kimi"
        ])]
    );
    for (machine, provider) in [
        (MACHINE, "opencode"),
        (MACHINE, "dsh"),
        ("not-a-machine", "kimi"),
    ] {
        assert_eq!(
            provider_catalog(&hgs, machine, provider),
            Err(CHANGED.to_string()),
            "{provider}"
        );
    }
    assert_eq!(calls().len(), 1);
}
