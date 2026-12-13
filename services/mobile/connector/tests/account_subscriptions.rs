//! `account ls`'s `subscriptions`, the saved key behind them and every usage
//! marker stay on the computer: the phone reads `profiles` only.
use serde_json::{json, Value};
use zerus_mobile_connector::accounts;

const NOW: f64 = 1_792_267_200.0;

fn listing() -> Value {
    json!({"revision": "r1", "profiles": [], "subscriptions": [{
        "id": "zai", "name": "Z.ai GLM Coding Plan", "host": "https://api.z.ai", "key_saved": true, "label": "Work",
        "usage_binding": {"source": "zai", "credential": "7777aaaa3333ffff"},
        "api_key": "synthetic-zai-key",
        "usage": {"status": "ok", "plan": "GLM Coding Plan Max",
            "windows": [{"id": "five_hour", "label": "", "used_percent": 42, "window_minutes": 300}],
            "identity": {"plan": "GLM Coding Plan Max"}, "checked_at": 1_792_267_200_u64, "attempted_at": 1_792_267_200_u64,
            "retry_at": null, "usage_binding": {"source": "zai", "credential": "7777aaaa3333ffff"}}}]})
}

#[test]
fn subscriptions_keys_and_markers_never_reach_the_phone() {
    let mut raw = listing();
    let mut second = raw["subscriptions"][0].clone();
    second["api_key"] = json!("second-synthetic-key");
    raw["subscriptions"].as_array_mut().unwrap().push(second);
    for (i, key) in ["legacy", "112233aabbcc"].into_iter().enumerate() {
        raw["subscriptions"][i]["key_count"] = json!(2);
        raw["subscriptions"][i]["key_id"] = json!(key);
        raw["subscriptions"][i]["opencode"] = json!(i == 0);
    }
    let mut cache = accounts::AccountCache::default();
    cache.apply_catalog(accounts::catalog(&raw), NOW);
    let view = cache.view(NOW).to_string();
    for withheld in [
        "synthetic-zai-key",
        "second-synthetic-key",
        "112233aabbcc",
        "7777aaaa3333ffff",
        "GLM Coding Plan",
        "subscriptions",
        "api.z.ai",
        "usage_binding",
    ] {
        assert!(!view.contains(withheld), "{withheld}: {view}");
    }
    assert_eq!(cache.view(NOW)["available"], true);
    assert!(cache.view(NOW)["accounts"].as_array().unwrap().is_empty());
    let launch = accounts::launch_catalog(&raw).unwrap();
    assert!(
        !launch.to_string().contains("synthetic-zai-key")
            && !launch.to_string().contains("7777aaaa3333ffff"),
        "{launch}"
    );
    assert!(launch["accounts"].as_array().unwrap().is_empty());
    // Handed a usage object that carries both, the usage projection drops the
    // marker and the key.
    let mut handed = raw["subscriptions"][0]["usage"].clone();
    handed["api_key"] = json!("synthetic-zai-key");
    let usage = accounts::usage(&handed);
    assert!(usage.get("usage_binding").is_none());
    assert!(!usage.to_string().contains("synthetic-zai-key"));
}

// Delivery 1: for a Claude account on the plan, `status` is the usage status
// of the plan and `auth_status` the sign-in. The launch catalog takes `status`
// unless `auth_status` is signed in or out, and the marker never crosses, so in
// a Keychain state it reads "unknown". The heartbeat snapshot shows the plan's
// usage and no sign-in state. Both tests pin today's behavior and do not claim
// it is right; whether the connector should read `auth_status` for every known
// state is the owner's decision.
fn plan_bound_listing() -> Value {
    json!({"revision": "r1", "subscriptions": [], "profiles": [{
        "id": "native-claude", "provider": "claude", "label": "Claude", "installed": true,
        "account_status": {"status": "ok", "auth_status": "credentials_locked",
            "api_key": "synthetic-zai-key",
            "windows": [{"id": "five_hour", "used_percent": 42, "window_minutes": 300}],
            "identity": {"plan": "GLM Coding Plan Max"},
            "usage_binding": {"source": "zai", "credential": "7777aaaa3333ffff"}}}]})
}

#[test]
fn a_plan_bound_account_in_a_keychain_state_reads_unknown_in_the_launch_catalog() {
    let launch = accounts::launch_catalog(&plan_bound_listing()).unwrap();
    let account = &launch["accounts"][0];
    assert_eq!(account["auth_status"], "unknown");
    assert_eq!(
        account["usage"]["windows"].as_array().unwrap().len(),
        1,
        "the plan's windows still reach the phone"
    );
    assert!(!launch.to_string().contains("7777aaaa3333ffff"), "{launch}");
    assert!(
        !launch.to_string().contains("synthetic-zai-key"),
        "{launch}"
    );
    assert!(account["usage"].get("usage_binding").is_none());
}

#[test]
fn a_plan_bound_account_s_plan_usage_reaches_the_heartbeat_snapshot_without_a_sign_in_state() {
    let mut cache = accounts::AccountCache::default();
    cache.apply_catalog(accounts::catalog(&plan_bound_listing()), NOW);
    let view = cache.view(NOW);
    let account = &view["accounts"][0];
    assert_eq!(account["usage"]["status"], "ok");
    assert!(account.get("auth_status").is_none());
    assert_eq!(
        account["usage"]["windows"].as_array().unwrap().len(),
        1,
        "the plan's windows still reach the phone"
    );
    assert!(!view.to_string().contains("7777aaaa3333ffff"), "{view}");
    assert!(!view.to_string().contains("synthetic-zai-key"), "{view}");
    assert!(account["usage"].get("usage_binding").is_none());
}
