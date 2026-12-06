//! Owner spec 2026-11-14: model servers on `model-catalog/2`.
use super::*;
use crate::state::model_servers::{checked, public, session_settings, set_fake_command, Run};
use std::{cell::RefCell, rc::Rc};

fn config(dir: &std::path::Path) -> Config {
    Config {
        home: dir.display().to_string(),
        dir: dir.to_path_buf(),
        state: dir.join("state"),
        selves: Vec::new(),
        peers: Vec::new(),
        base_peers: Vec::new(),
        peers_from_environment: false,
        machines: std::collections::BTreeMap::new(),
        tab: false,
        tab_colors: String::new(),
    }
}

fn server() -> Server {
    checked(Server {
        name: "gb10".into(),
        base_url: "http://192.0.2.79:4000".into(),
        kind: "anthropic".into(),
        ssh: "gb10".into(),
        protocol: CATALOG_PROTOCOL.into(),
        catalog: vec!["gb10-model".into(), "catalog".into()],
        variant: vec!["gb10-model".into(), "engine".into(), "{model}".into(), "{variant}".into()],
        up: vec!["gb10-model".into(), "up".into(), "{model}".into()],
        down: vec!["gb10-model".into(), "down".into(), "{model}".into()],
        ..Default::default()
    })
    .unwrap()
}

/// The GB10 catalog of the spec, with the running variant and state given.
fn catalog(variant: &str, state: &str) -> Value {
    let context = if variant.ends_with("-1m") { 1_000_000 } else { 262_144 };
    let variants: Vec<Value> = [("llama", 262_144), ("strata", 262_144), ("llama-1m", 1_000_000), ("strata-1m", 1_000_000)]
        .iter()
        .map(|(id, window)| json!({"id": id, "context": window, "needs_gib": 100, "tok_s": 40.0, "code_tok_s": 60.0,
            "selected": *id == variant, "running": *id == variant && state == "ready"}))
        .collect();
    json!({
        "protocol": "model-catalog/2", "generated_at": 1794621120, "host": "gx10.example",
        "memory": {"free": 14.2, "total": 121.6, "unit": "GiB"},
        "gateway": {"openai_base_url": "http://192.0.2.79:4000/v1", "anthropic_base_url": "http://192.0.2.79:4000", "up": true},
        "models": [{
            "name": "qwen3.8-flash-next", "type": "llm", "managed": true, "state": state, "since": 1794615847,
            "memory_gib": 58.6, "needs_gib": 100.0, "fit": null, "context": context, "context_max": 1_000_000,
            "variant": variant, "variant_selected": variant, "variants": variants,
            "api_models": [
                {"id": "qwen3.8-flash-next", "wire": "openai", "for": ["codex", "openai"]},
                {"id": "qwen3.8-flash-next-coder", "wire": "anthropic", "for": ["claude-code"]}],
            "actions": {"up": state != "ready", "down": state == "ready", "variant": true, "logs": true}
        }, {
            "name": "runtime:comfyui-h3img", "type": "comfyui", "managed": false, "state": "external",
            "variants": [], "api_models": [], "actions": {"up": false, "down": false, "variant": false, "logs": false}
        }]
    })
}

/// Every command the fake transport ran, and a catalog it prints.
fn fake(document: Rc<RefCell<Value>>) -> Rc<RefCell<Vec<Vec<String>>>> {
    let calls = Rc::new(RefCell::new(Vec::new()));
    let seen = Rc::clone(&calls);
    set_fake_command(Some(Box::new(move |_: &Server, argv: &[String], _| {
        seen.borrow_mut().push(argv.to_vec());
        let stdout = if argv.get(1).map(String::as_str) == Some("catalog") { document.borrow().to_string() } else { String::new() };
        Ok(Run { code: Some(0), stdout, stderr: String::new() })
    })));
    calls
}

#[test]
fn a_catalog_status_carries_variants_live_context_and_api_names() {
    let temp = tempfile::tempdir().unwrap();
    let config = config(temp.path());
    let _calls = fake(Rc::new(RefCell::new(catalog("strata-1m", "ready"))));
    let value = servers::status(&config, &server()).unwrap();
    set_fake_command(None);
    assert_eq!(value["source"], "catalog");
    assert_eq!(value["memory"], json!({"free": 14.2, "total": 121.6, "unit": "GiB"}));
    let qwen = &value["models"][0];
    assert_eq!((qwen["name"].as_str(), qwen["state"].as_str()), (Some("qwen3.8-flash-next"), Some("ready")));
    assert_eq!(qwen["since"], json!(1794615847.0));
    assert_eq!(qwen["context"], 1_000_000);
    assert_eq!(qwen["variant"], "strata-1m");
    assert_eq!(qwen["variants"].as_array().unwrap().len(), 4);
    assert_eq!(qwen["api_models"][1]["wire"], "anthropic");
    assert_eq!(qwen["speed"], json!({"tok_s": 40.0, "code_tok_s": 60.0}));
    let comfy = &value["models"][1];
    assert_eq!((comfy["managed"].as_bool(), comfy["state"].as_str()), (Some(false), Some("external")));
}

#[test]
fn an_unreachable_server_shows_its_cached_catalog_marked_stale() {
    let temp = tempfile::tempdir().unwrap();
    let config = config(temp.path());
    let _calls = fake(Rc::new(RefCell::new(catalog("strata", "stopped"))));
    servers::status(&config, &server()).unwrap();
    set_fake_command(Some(Box::new(|_: &Server, _: &[String], _| Err(Failure::Unreachable("ssh: no route".into())))));
    let value = servers::status(&config, &server()).unwrap();
    set_fake_command(None);
    assert_eq!(value["stale"], true);
    assert_eq!(value["error"], "unreachable");
    assert!(value["fetched_at"].as_f64().unwrap() > 0.0);
    assert_eq!(value["models"][0]["state"], "stopped");
    // Without a cache the failure is the answer, its kind kept.
    let other = Server { name: "other".into(), ..server() };
    set_fake_command(Some(Box::new(|_: &Server, _: &[String], _| Err(Failure::TimedOut("20 s".into())))));
    assert_eq!(servers::status(&config, &other).unwrap_err().value()["error"], "timed_out");
    set_fake_command(None);
}

#[test]
fn each_agent_gets_its_wire_s_api_name_base_url_and_the_live_window() {
    let server = server();
    let ready = catalog("strata-1m", "ready");
    let claude = resolve_in(&server, &ready, "claude", "qwen3.8-flash-next", None).unwrap();
    assert_eq!(claude.api_model, "qwen3.8-flash-next-coder");
    assert_eq!(claude.base_url, "http://192.0.2.79:4000");
    assert_eq!(claude.context, Some(1_000_000));
    assert_eq!(claude.service, "qwen3.8-flash-next");
    let codex = resolve_in(&server, &ready, "codex", "qwen3.8-flash-next", None).unwrap();
    assert_eq!((codex.api_model.as_str(), codex.base_url.as_str()), ("qwen3.8-flash-next", "http://192.0.2.79:4000/v1"));
    // A session named by an API name of the other wire still gets its own.
    assert_eq!(resolve_in(&server, &ready, "claude", "qwen3.8-flash-next", None).unwrap().api_model, "qwen3.8-flash-next-coder");
    assert_eq!(resolve_in(&server, &ready, "codex", "qwen3.8-flash-next-coder", None).unwrap().api_model, "qwen3.8-flash-next");
    // After a switch to strata the next session gets that window.
    assert_eq!(resolve_in(&server, &catalog("strata", "ready"), "claude", "qwen3.8-flash-next", None).unwrap().context, Some(262_144));
    // A manual window overrides the catalog and says so.
    let mut manual = server.clone();
    manual.contexts.insert("qwen3.8-flash-next-coder".into(), 131_072);
    let resolved = resolve_in(&manual, &ready, "claude", "qwen3.8-flash-next", None).unwrap();
    assert_eq!((resolved.context, resolved.manual_context), (Some(131_072), true));
    // No wire for the agent, or no such service: an explanation, no launch.
    let error = resolve_in(&server, &ready, "claude", "runtime:comfyui-h3img", None).unwrap_err();
    assert!(error.message.contains("no anthropic API name"), "{}", error.message);
    assert!(resolve_in(&server, &ready, "claude", "lfm2.5-8b-a1b", None).unwrap_err().message.contains("not in the catalog"));
}

#[test]
fn a_claude_launch_takes_the_coder_name_and_the_catalog_window() {
    let temp = tempfile::tempdir().unwrap();
    let config = config(temp.path());
    servers::save(&config, &[server()]).unwrap();
    let document = Rc::new(RefCell::new(catalog("strata-1m", "ready")));
    let _calls = fake(Rc::clone(&document));
    let settings = session_settings(&config, "gb10", "claude", "qwen3.8-flash-next").unwrap();
    assert!(settings.env.contains(&"ANTHROPIC_MODEL=qwen3.8-flash-next-coder".to_owned()), "{:?}", settings.env);
    assert!(settings.env.contains(&"ANTHROPIC_BASE_URL=http://192.0.2.79:4000".to_owned()));
    assert!(settings.env.contains(&"CLAUDE_CODE_MAX_CONTEXT_TOKENS=1000000".to_owned()));
    assert!(settings.env.contains(&"HGS_MODEL_SERVER_SERVICE=qwen3.8-flash-next".to_owned()));
    *document.borrow_mut() = catalog("strata", "ready");
    let settings = session_settings(&config, "gb10", "claude", "qwen3.8-flash-next").unwrap();
    assert!(settings.env.contains(&"CLAUDE_CODE_MAX_CONTEXT_TOKENS=262144".to_owned()));
    // Codex on the same row: its OpenAI name and /v1.
    let settings = session_settings(&config, "gb10", "codex", "qwen3.8-flash-next").unwrap();
    assert!(settings.args.contains(&"qwen3.8-flash-next".to_owned()));
    assert!(settings.args.iter().any(|arg| arg.contains("base_url=\"http://192.0.2.79:4000/v1\"")), "{:?}", settings.args);
    assert!(settings.args.contains(&"model_context_window=262144".to_owned()));
    set_fake_command(None);
}

#[test]
fn a_variant_is_checked_before_anything_runs_and_a_running_service_asks_first() {
    let temp = tempfile::tempdir().unwrap();
    let config = config(temp.path());
    let document = Rc::new(RefCell::new(catalog("strata-1m", "stopped")));
    let calls = fake(Rc::clone(&document));
    let server = server();
    // An unknown variant never reaches the variant command.
    let refused = variant(&config, &server, "qwen3.8-flash-next", "q2", false, false, false).unwrap_err();
    assert!(refused.value()["detail"].as_str().unwrap().contains("no variant q2"));
    assert!(calls.borrow().iter().all(|argv| argv[1] == "catalog"));
    // A stopped service changes its selection at once.
    let receipt = variant(&config, &server, "qwen3.8-flash-next", "strata", false, false, false).unwrap();
    assert_eq!((receipt["status"].as_str(), receipt["restarted"].as_bool()), (Some("ran"), Some(false)));
    assert_eq!(calls.borrow().last().unwrap(), &["gb10-model", "engine", "qwen3.8-flash-next", "strata"]);
    // auto clears the manual choice.
    variant(&config, &server, "qwen3.8-flash-next", "auto", false, false, false).unwrap();
    // A running service needs --restart, then a confirmation, then restarts.
    *document.borrow_mut() = catalog("strata-1m", "ready");
    let refused = variant(&config, &server, "qwen3.8-flash-next", "strata", false, false, false).unwrap_err();
    assert!(refused.value()["detail"].as_str().unwrap().contains("--restart"));
    let before = calls.borrow().len();
    let confirm = variant(&config, &server, "qwen3.8-flash-next", "strata", true, false, false).unwrap();
    assert_eq!(confirm["status"], "confirm");
    assert!(confirm["sessions"].is_array());
    assert!(calls.borrow()[before..].iter().all(|argv| argv[1] == "catalog"));
    let receipt = variant(&config, &server, "qwen3.8-flash-next", "strata", true, true, false).unwrap();
    assert_eq!(receipt["restarted"], true);
    let tail: Vec<String> = calls.borrow().iter().rev().take(3).map(|argv| argv[1].clone()).collect();
    assert_eq!(tail, ["up", "engine", "down"]);
    // A service outside the server's control offers no variant.
    let refused = variant(&config, &server, "runtime:comfyui-h3img", "auto", false, false, false).unwrap_err();
    assert!(refused.value()["detail"].as_str().unwrap().contains("outside"));
    set_fake_command(None);
}

#[test]
fn sessions_use_a_service_by_any_api_name_or_their_account_s_gateway() {
    let temp = tempfile::tempdir().unwrap();
    let server = server();
    let ready = catalog("strata-1m", "ready");
    let home = temp.path().join("gb10-claude");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(home.join("settings.json"), json!({"env": {"ANTHROPIC_BASE_URL": "http://192.0.2.79:4000/", "ANTHROPIC_MODEL": "qwen3.8-flash-next-coder"}}).to_string()).unwrap();
    let records = vec![
        ("claude/a/coder".to_owned(), json!({"model_server": {"server": "gb10", "model": "qwen3.8-flash-next-coder"}})),
        ("codex/a/openai".to_owned(), json!({"model_server": {"server": "gb10", "model": "qwen3.8-flash-next"}})),
        ("claude/a/account".to_owned(), json!({"agent_home": home.display().to_string()})),
        ("claude/a/cloud".to_owned(), json!({})),
        ("codex/a/other".to_owned(), json!({"model_server": {"server": "lab", "model": "small"}})),
    ];
    let sessions = sessions_using(&server, &ready, records.into_iter());
    let names: Vec<(&str, &str, &str)> = sessions
        .iter()
        .map(|row| (row["name"].as_str().unwrap(), row["service"].as_str().unwrap(), row["via"].as_str().unwrap()))
        .collect();
    assert_eq!(names, [
        ("claude/a/coder", "qwen3.8-flash-next", "server"),
        ("codex/a/openai", "qwen3.8-flash-next", "server"),
        ("claude/a/account", "qwen3.8-flash-next", "account"),
    ]);
}

#[test]
fn the_catalog_key_stays_private_and_the_row_is_validated() {
    let mut row = server();
    row.api = Some(CatalogApi { base_url: "http://192.0.2.79:4010/".into(), key: "secret-token".into() });
    let row = checked(row).unwrap();
    assert_eq!(row.api.as_ref().unwrap().base_url, "http://192.0.2.79:4010");
    let shown = public(&row).to_string();
    assert!(!shown.contains("secret-token"), "{shown}");
    assert!(shown.contains("\"api\":{\"base_url\":\"http://192.0.2.79:4010\",\"key\":true}"), "{shown}");
    // The variant command names its variant; an unknown protocol is refused;
    // catalog fields need the protocol.
    let mut bad = server();
    bad.variant = vec!["gb10-model".into(), "engine".into(), "{model}".into()];
    assert!(checked(bad).unwrap_err().message.contains("{variant}"));
    let mut bad = server();
    bad.protocol = "model-catalog/9".into();
    assert!(checked(bad).is_err());
    let mut bad = server();
    bad.protocol.clear();
    assert!(checked(bad).unwrap_err().message.contains("need protocol"));
    // A plain row keeps working as before.
    let plain = checked(Server { name: "lab".into(), base_url: "http://127.0.0.1:8080".into(), kind: "openai".into(), ..Default::default() }).unwrap();
    assert!(!is_catalog(&plain));
}

/// A catalog whose gateway is named by `openai` and `anthropic` (null: none).
fn with_gateway(mut catalog: Value, openai: Value, anthropic: Value) -> Value {
    catalog["gateway"] =
        json!({"openai_base_url": openai, "anthropic_base_url": anthropic, "up": true});
    catalog
}

/// Owner, 2026-12-04: a gateway named by a host another computer may not
/// resolve is reached through the row's host, its scheme, port and path kept.
#[test]
fn the_gateway_is_reached_through_the_row_s_host_with_its_own_port_and_path() {
    let server = server();
    let local = with_gateway(
        catalog("strata", "ready"),
        json!("http://gb10.local:4000/v1"),
        json!("http://gb10.local:4000"),
    );
    assert_eq!(
        gateway_base(&server, &local, "openai"),
        "http://192.0.2.79:4000/v1"
    );
    assert_eq!(
        gateway_base(&server, &local, "anthropic"),
        "http://192.0.2.79:4000"
    );
    // The gateway's own port, path and scheme stay; a trailing slash goes.
    let other = with_gateway(
        catalog("strata", "ready"),
        json!("https://gx10.local:4100/api/v1/"),
        json!("http://gx10.local/anthropic"),
    );
    assert_eq!(
        gateway_base(&server, &other, "openai"),
        "https://192.0.2.79:4100/api/v1"
    );
    assert_eq!(
        gateway_base(&server, &other, "anthropic"),
        "http://192.0.2.79/anthropic"
    );
    // The same host is kept as the gateway says, even on another port.
    let same = with_gateway(
        catalog("strata", "ready"),
        json!("http://192.0.2.79:4001/v1"),
        json!("http://192.0.2.79:4001"),
    );
    assert_eq!(
        gateway_base(&server, &same, "openai"),
        "http://192.0.2.79:4001/v1"
    );
    assert_eq!(
        gateway_base(&server, &same, "anthropic"),
        "http://192.0.2.79:4001"
    );
    // A row written with /v1 names the same host.
    let mut v1 = server.clone();
    v1.base_url = "http://192.0.2.80:4000/v1".into();
    assert_eq!(
        gateway_base(&v1, &local, "openai"),
        "http://192.0.2.80:4000/v1"
    );
    assert_eq!(
        gateway_base(&v1, &local, "anthropic"),
        "http://192.0.2.80:4000"
    );
    // A bracketed IPv6 host, on either side, leaves the gateway's URL as it is.
    let six = with_gateway(
        catalog("strata", "ready"),
        json!("http://[fd00::1]:4000/v1"),
        Value::Null,
    );
    assert_eq!(
        gateway_base(&server, &six, "openai"),
        "http://[fd00::1]:4000/v1"
    );
    let mut six_row = server.clone();
    six_row.base_url = "http://[fd00::2]:4000".into();
    assert_eq!(
        gateway_base(&six_row, &local, "openai"),
        "http://gb10.local:4000/v1"
    );
    // No usable gateway URL: the row's own bases.
    for (openai, anthropic) in [
        (Value::Null, Value::Null),
        (json!(""), json!("")),
        (json!("ftp://gx10.local/v1"), json!("gx10.local:4000")),
        (
            json!("http://gx10.local:4000/v1?key=1"),
            json!("http://user@gateway.example:4000"),
        ),
        (json!(42), json!(true)),
    ] {
        let none = with_gateway(
            catalog("strata", "ready"),
            openai.clone(),
            anthropic.clone(),
        );
        assert_eq!(
            gateway_base(&server, &none, "openai"),
            "http://192.0.2.79:4000/v1",
            "{openai}"
        );
        assert_eq!(
            gateway_base(&server, &none, "anthropic"),
            "http://192.0.2.79:4000",
            "{anthropic}"
        );
    }
    let mut bare = catalog("strata", "ready");
    bare.as_object_mut().unwrap().remove("gateway");
    assert_eq!(
        gateway_base(&server, &bare, "openai"),
        "http://192.0.2.79:4000/v1"
    );
    assert_eq!(
        gateway_base(&server, &bare, "anthropic"),
        "http://192.0.2.79:4000"
    );
}

#[test]
fn a_claude_or_codex_launch_reaches_the_gateway_through_the_row_s_host() {
    let server = server();
    let local = with_gateway(
        catalog("strata-1m", "ready"),
        json!("http://gb10.local:4000/v1"),
        json!("http://gb10.local:4000"),
    );
    let claude = resolve_in(&server, &local, "claude", "qwen3.8-flash-next", None).unwrap();
    assert_eq!(
        (claude.api_model.as_str(), claude.base_url.as_str()),
        ("qwen3.8-flash-next-coder", "http://192.0.2.79:4000")
    );
    let codex = resolve_in(&server, &local, "codex", "qwen3.8-flash-next", None).unwrap();
    assert_eq!(
        (codex.api_model.as_str(), codex.base_url.as_str()),
        ("qwen3.8-flash-next", "http://192.0.2.79:4000/v1")
    );
    // Without a gateway each wire takes the row's own base.
    let none = with_gateway(catalog("strata-1m", "ready"), Value::Null, Value::Null);
    assert_eq!(
        resolve_in(&server, &none, "claude", "qwen3.8-flash-next", None)
            .unwrap()
            .base_url,
        "http://192.0.2.79:4000"
    );
    assert_eq!(
        resolve_in(&server, &none, "codex", "qwen3.8-flash-next", None)
            .unwrap()
            .base_url,
        "http://192.0.2.79:4000/v1"
    );
    // OpenCode has no wire of its own here: resolve_in refuses it.
    assert!(resolve_in(&server, &local, "opencode", "qwen3.8-flash-next", None).is_err());
}

/// The GB10 catalog plus services that exercise OpenCode's choice of names.
fn opencode_catalog() -> Value {
    let mut catalog = catalog("strata-1m", "ready");
    let models = catalog["models"].as_array_mut().unwrap();
    models.extend([
        // Anthropic only: listed under that name and wire.
        json!({"name": "coder-only", "display_name": "Coder only", "state": "stopped", "context": 2000,
            "api_models": [{"id": "claude-local", "wire": "anthropic"}]}),
        // An OpenAI name an agent cannot use falls back to the Anthropic one.
        json!({"name": "odd", "state": "stopped", "context": 20_000_000,
            "api_models": [{"id": "bad name", "wire": "openai"}, {"id": "odd-coder", "wire": "anthropic"}]}),
        // Another service under a name already listed: listed once.
        json!({"name": "qwen-copy", "state": "ready", "context": 65_536,
            "api_models": [{"id": "qwen3.8-flash-next", "wire": "openai"}]}),
        // No usable API name, or an unknown wire: left out.
        json!({"name": "silent", "state": "ready", "api_models": [{"id": "bad name", "wire": "anthropic"}, {"id": "x", "wire": "grpc"}]}),
        json!({"name": "-hidden", "state": "ready", "api_models": [{"id": "hidden", "wire": "openai"}]}),
    ]);
    catalog
}

#[test]
fn opencode_lists_each_service_once_under_its_openai_name_else_its_anthropic_name() {
    let server = server();
    let models = opencode_models(&server, &opencode_catalog());
    let rows: Vec<(&str, &str, &str, Option<u64>)> = models
        .iter()
        .map(|model| {
            (
                model.id.as_str(),
                model.wire,
                model.name.as_str(),
                model.context,
            )
        })
        .collect();
    assert_eq!(
        rows,
        [
            (
                "qwen3.8-flash-next",
                "openai",
                "qwen3.8-flash-next",
                Some(1_000_000)
            ),
            ("claude-local", "anthropic", "Coder only", None),
            ("odd-coder", "anthropic", "odd", None),
        ]
    );
    // A manual window wins, by the service's name or by an API name.
    let mut manual = server.clone();
    manual.contexts.insert("qwen3.8-flash-next".into(), 131_072);
    manual.contexts.insert("claude-local".into(), 65_536);
    let models = opencode_models(&manual, &opencode_catalog());
    let contexts: Vec<Option<u64>> = models.iter().map(|model| model.context).collect();
    assert_eq!(contexts, [Some(131_072), Some(65_536), None]);
    // An empty or malformed catalog lists nothing.
    assert!(opencode_models(&server, &json!({})).is_empty());
    assert!(opencode_models(&server, &json!({"models": {"a": 1}})).is_empty());
}

#[test]
fn opencode_defaults_to_the_first_ready_service_it_can_name() {
    assert_eq!(
        ready_opencode_model(&catalog("strata-1m", "ready")).as_deref(),
        Some("qwen3.8-flash-next")
    );
    assert_eq!(ready_opencode_model(&catalog("strata-1m", "stopped")), None);
    // A ready service without a usable name is passed over; an older tool's
    // Russian state word counts as ready.
    let catalog = json!({"protocol": CATALOG_PROTOCOL, "models": [
        {"name": "stopped", "state": "stopped", "api_models": [{"id": "stopped-api", "wire": "openai"}]},
        {"name": "nameless", "state": "ready", "api_models": []},
        {"name": "old", "state": "Готова", "api_models": [{"id": "old-coder", "wire": "anthropic"}]},
        {"name": "later", "state": "ready", "api_models": [{"id": "later-api", "wire": "openai"}]},
    ]});
    assert_eq!(ready_opencode_model(&catalog).as_deref(), Some("old-coder"));
    assert_eq!(ready_opencode_model(&json!({})), None);
}

#[test]
fn a_service_s_state_is_found_by_its_name_or_any_api_name() {
    let ready = catalog("strata-1m", "ready");
    let expected = Some(("qwen3.8-flash-next".to_owned(), "ready".to_owned()));
    assert_eq!(service_state(&ready, "qwen3.8-flash-next"), expected);
    assert_eq!(service_state(&ready, "qwen3.8-flash-next-coder"), expected);
    assert_eq!(
        service_state(&catalog("strata", "stopped"), "qwen3.8-flash-next-coder")
            .unwrap()
            .1,
        "stopped"
    );
    assert_eq!(
        service_state(&ready, "runtime:comfyui-h3img").unwrap().1,
        "external"
    );
    assert_eq!(service_state(&ready, "lfm2.5-8b-a1b"), None);
}

#[test]
fn opencode_names_a_service_by_its_openai_name_from_the_catalog() {
    let temp = tempfile::tempdir().unwrap();
    let config = config(temp.path());
    let server = server();
    // No catalog was ever read: the name stays as given.
    set_fake_command(Some(Box::new(|_: &Server, _: &[String], _| {
        Err(Failure::Unreachable("ssh: no route".into()))
    })));
    assert_eq!(
        opencode_name(&config, &server, "qwen3.8-flash-next-coder").unwrap(),
        "qwen3.8-flash-next-coder"
    );
    let _calls = fake(Rc::new(RefCell::new(opencode_catalog())));
    assert_eq!(
        opencode_name(&config, &server, "qwen3.8-flash-next").unwrap(),
        "qwen3.8-flash-next"
    );
    assert_eq!(
        opencode_name(&config, &server, "qwen3.8-flash-next-coder").unwrap(),
        "qwen3.8-flash-next"
    );
    assert_eq!(
        opencode_name(&config, &server, "coder-only").unwrap(),
        "claude-local"
    );
    assert_eq!(opencode_name(&config, &server, "odd").unwrap(), "odd-coder");
    let error = opencode_name(&config, &server, "runtime:comfyui-h3img").unwrap_err();
    assert!(error.message.contains("no API name"), "{}", error.message);
    let error = opencode_name(&config, &server, "lfm2.5-8b-a1b").unwrap_err();
    assert!(
        error.message.contains("not in the catalog"),
        "{}",
        error.message
    );
    // The cached catalog answers when the server does not.
    set_fake_command(Some(Box::new(|_: &Server, _: &[String], _| {
        Err(Failure::Unreachable("ssh: no route".into()))
    })));
    assert_eq!(
        opencode_name(&config, &server, "coder-only").unwrap(),
        "claude-local"
    );
    set_fake_command(None);
}

#[test]
fn an_opencode_model_is_named_by_its_server_s_provider() {
    let temp = tempfile::tempdir().unwrap();
    let config = config(temp.path());
    let plain = checked(Server {
        name: "Lab_2".into(),
        base_url: "http://192.0.2.80:8000/v1".into(),
        kind: "openai".into(),
        ..Default::default()
    })
    .unwrap();
    servers::save(&config, &[server(), plain]).unwrap();
    let _calls = fake(Rc::new(RefCell::new(opencode_catalog())));
    assert_eq!(
        servers::opencode_model(&config, "gb10", "qwen3.8-flash-next-coder").unwrap(),
        "hgs-gb10/qwen3.8-flash-next"
    );
    assert_eq!(
        servers::opencode_model(&config, "gb10", "coder-only").unwrap(),
        "hgs-gb10/claude-local"
    );
    // A plain row serves the name as given, under its provider id.
    assert_eq!(
        servers::opencode_model(&config, "Lab_2", "small:7b").unwrap(),
        "hgs-lab-2/small:7b"
    );
    assert!(servers::opencode_model(&config, "nowhere", "small")
        .unwrap_err()
        .message
        .contains("Unknown model server"));
    assert!(servers::opencode_model(&config, "Lab_2", "bad name").is_err());
    assert!(servers::opencode_model(&config, "gb10", "-x").is_err());
    set_fake_command(None);
}

/// Owner, 2026-12-04: every configured server is one OpenCode provider; its
/// key goes only into the service's environment; a configured server on a
/// well-known local port stands for that local server.
#[test]
fn opencode_providers_offer_every_configured_server_with_its_key_kept_out() {
    use std::io::{Read, Write};
    let temp = tempfile::tempdir().unwrap();
    let config = config(temp.path());
    // A plain OpenAI server on a root of its own.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let served = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buffer = [0u8; 4096];
        let _ = stream.read(&mut buffer).unwrap();
        let body = r#"{"data":[{"id":"small"},{"id":"nomic-embed-text"}]}"#;
        write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len()).unwrap();
    });
    let mut gb10 = server();
    gb10.key = "secret-token".into();
    gb10.contexts.insert("claude-local".into(), 131_072);
    // A catalog server on Ollama's local address, without a key.
    let mut box_row = server();
    box_row.name = "box".into();
    box_row.base_url = "http://localhost:11434".into();
    box_row.ssh.clear();
    let mut lab = checked(Server {
        name: "lab".into(),
        base_url: format!("http://127.0.0.1:{port}/v1"),
        kind: "openai".into(),
        key: "sk-lab".into(),
        ..Default::default()
    })
    .unwrap();
    lab.contexts.insert("small".into(), 65_536);
    // A server kind OpenCode cannot use never reaches it (checked() refuses
    // one, so none is stored).
    servers::save(&config, &[gb10, box_row, lab]).unwrap();
    let gb10_catalog = with_gateway(
        opencode_catalog(),
        json!("http://gb10.local:4000/v1"),
        json!("http://gb10.local:4000"),
    );
    let box_catalog = with_gateway(
        catalog("strata", "stopped"),
        json!("http://box.local:4000/v1"),
        json!("http://box.local:4000"),
    );
    set_fake_command(Some(Box::new(
        move |server: &Server, argv: &[String], _| {
            let stdout = match (server.name.as_str(), argv.get(1).map(String::as_str)) {
                ("gb10", Some("catalog")) => gb10_catalog.to_string(),
                ("box", Some("catalog")) => box_catalog.to_string(),
                _ => String::new(),
            };
            Ok(Run {
                code: Some(0),
                stdout,
                stderr: String::new(),
            })
        },
    )));
    servers::set_http_timeout(Some(Duration::from_millis(500)));
    let out = servers::opencode_providers(&config, Duration::from_secs(5));
    servers::set_http_timeout(None);
    set_fake_command(None);
    served.join().unwrap();

    let gb10 = &out.providers["hgs-gb10"];
    assert_eq!(gb10["npm"], "@ai-sdk/openai-compatible");
    assert_eq!(gb10["name"], "gb10 (model server)");
    assert_eq!(
        gb10["options"],
        json!({"baseURL": "http://192.0.2.79:4000/v1", "apiKey": "{env:HGS_MODEL_SERVER_KEY_GB10}"})
    );
    let models = gb10["models"].as_object().unwrap();
    let mut ids: Vec<&str> = models.keys().map(String::as_str).collect();
    ids.sort_unstable();
    assert_eq!(ids, ["claude-local", "odd-coder", "qwen3.8-flash-next"]);
    assert_eq!(
        models["qwen3.8-flash-next"],
        json!({"name": "qwen3.8-flash-next", "tool_call": true,
        "limit": {"context": 1_000_000, "output": 32_768}})
    );
    // An Anthropic-only model speaks Anthropic on the gateway's /v1.
    assert_eq!(
        models["claude-local"],
        json!({"name": "Coder only", "tool_call": true,
        "limit": {"context": 131_072, "output": 32_768},
        "provider": {"npm": "@ai-sdk/anthropic", "api": "http://192.0.2.79:4000/v1"}})
    );
    // No window known: OpenCode is told 32768, a quarter of it for output.
    assert_eq!(
        models["odd-coder"]["limit"],
        json!({"context": 32_768, "output": 8192})
    );
    // The catalog server on the local address, without a key.
    let local = &out.providers["hgs-box"];
    assert_eq!(local["options"]["baseURL"], "http://localhost:4000/v1");
    assert_eq!(local["options"]["apiKey"], "{env:HGS_MODEL_SERVER_KEY_BOX}");
    // The plain server: its list on its kind, with its window, embeddings kept.
    let lab = &out.providers["hgs-lab"];
    assert_eq!(lab["npm"], "@ai-sdk/openai-compatible");
    assert_eq!(
        lab["options"]["baseURL"],
        format!("http://127.0.0.1:{port}/v1")
    );
    assert_eq!(
        lab["models"]["small"]["limit"],
        json!({"context": 65_536, "output": 16_384})
    );
    assert!(lab["models"]["nomic-embed-text"].is_object());
    // A configured server on Ollama's port stands for it.
    assert!(
        !out.providers.contains_key("hgs-local-ollama"),
        "{:?}",
        out.providers.keys().collect::<Vec<_>>()
    );
    // Keys go only into the environment, "local" where a row has none.
    let text = Value::Object(out.providers.clone()).to_string();
    assert!(
        !text.contains("secret-token") && !text.contains("sk-lab"),
        "{text}"
    );
    let env: std::collections::BTreeMap<&str, &str> = out
        .env
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    assert_eq!(env.get("HGS_MODEL_SERVER_KEY_GB10"), Some(&"secret-token"));
    assert_eq!(env.get("HGS_MODEL_SERVER_KEY_BOX"), Some(&"local"));
    assert_eq!(env.get("HGS_MODEL_SERVER_KEY_LAB"), Some(&"sk-lab"));
    // Every provider's key variable is in the environment.
    for (id, provider) in &out.providers {
        let variable = provider["options"]["apiKey"]
            .as_str()
            .unwrap()
            .trim_start_matches("{env:")
            .trim_end_matches('}');
        assert!(env.contains_key(variable), "{id}: {variable}");
    }
    // The first configured server running a model gives the default.
    assert_eq!(
        out.default_model.as_deref(),
        Some("hgs-gb10/qwen3.8-flash-next")
    );
}

#[test]
fn opencode_providers_read_a_cached_catalog_and_skip_a_server_without_one() {
    let temp = tempfile::tempdir().unwrap();
    let config = config(temp.path());
    let mut stopped = server();
    stopped.name = "cold".into();
    servers::save(&config, &[server(), stopped]).unwrap();
    // gb10's catalog was read before; cold's never.
    let _calls = fake(Rc::new(RefCell::new(catalog("strata", "stopped"))));
    fetch(&config, &server(), Duration::from_secs(5)).unwrap();
    set_fake_command(Some(Box::new(|_: &Server, _: &[String], _| {
        Err(Failure::Unreachable("ssh: no route".into()))
    })));
    servers::set_http_timeout(Some(Duration::from_millis(300)));
    let out = servers::opencode_providers(&config, Duration::from_secs(1));
    servers::set_http_timeout(None);
    set_fake_command(None);
    let gb10 = &out.providers["hgs-gb10"];
    assert_eq!(
        gb10["models"]
            .as_object()
            .unwrap()
            .keys()
            .collect::<Vec<_>>(),
        ["qwen3.8-flash-next"]
    );
    assert!(!out.providers.contains_key("hgs-cold"));
    assert!(!out
        .env
        .iter()
        .any(|(name, _)| name == "HGS_MODEL_SERVER_KEY_COLD"));
    // Nothing runs, so no default model is named.
    assert_eq!(out.default_model, None);
}
