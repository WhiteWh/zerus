use super::*;
use crate::project_tool::files::tests::Fixture;

fn via_owner(config: &Config, binding: &Value, action: Value) -> Decision<Value> {
    owner(
        config,
        request(&serde_json::to_vec(&json!({"binding":binding,"action":action})).unwrap())?,
    ).map_err(|error| error.reason)
}

#[test]
fn desktop_registered_registry_scope_and_immediate_run_revocation() {
    let fixture = Fixture::new();
    let agent_dir = tempfile::tempdir().unwrap();
    let mut peer_config = fixture.config.clone();
    peer_config.dir = agent_dir.path().join("config");
    peer_config.state = agent_dir.path().join("state");
    peer_config.selves = vec!["agent".into()];
    peer_config.peers.clear();
    platform::owner_only_dir(&peer_config.dir).unwrap();
    let id = &fixture.signer.project.id;
    let executor = fixture.signer.peer_machine_id;
    let peer = fixture.session.machine_id;
    let name = fixture.session.name.clone();
    let native_run = fixture.session.run_id.clone();
    let native_id = Uuid::new_v4().to_string();

    swarm::fixture_tool_desktop(
        &fixture.config,
        id,
        &executor.to_string(),
        &peer.to_string(),
        &fixture.root,
    );
    swarm::fixture_project(&peer_config, &peer.to_string(), id);
    swarm::fixture_project_binding(&peer_config, &name, &native_id, id);
    assert!(swarm::project_tool_peers(&peer_config).unwrap().is_empty());

    // Use both existing fixed pairing halves. Neither command may rotate a
    // key or pair a different checkout during the managed upgrade.
    let fixed = |config: &Config, side: &str, alias: &str, machine: Uuid| {
        let mut file = platform::private_open(
            fs::OpenOptions::new()
                .create(true)
                .truncate(true)
                .write(true),
        )
        .open(config.dir.join(CONFIG_FILE))
        .unwrap();
        let mut data = json!({"schema":1});
        data[side] = json!([{
            "peer_alias":alias,"peer_machine_id":machine,
            "project":{"id":id,"root":fixture.root},"managed":false,
            "tools":["read_fixture"],"key":fixture.signer.key,
        }]);
        serde_json::to_writer(&mut file, &data).unwrap();
    };
    fixed(&fixture.config, "inbound", "agent", peer);
    fixed(&peer_config, "outbound", "executor", executor);

    // Admit the reverse lane while both halves still speak the fixed checkout
    // scope. The same lane must carry discovery after the desktop upgrades it.
    let hello = channel::hello(&peer_config).unwrap();
    let (executor_lane, offer) =
        channel::offer(&fixture.config, "agent", &json!(hello)).unwrap();
    let agent_lane = channel::admit(&peer_config, &hello, offer["body"].clone()).unwrap();
    let discover = || -> io::Result<Reply> {
        let mut greeting = Vec::new();
        agent_lane.greet(&mut greeting)?;
        let challenge = transport::read_message(&mut greeting.as_slice(), 512)?;
        let mut session = fixture.session.clone();
        session.conversation_id.clear();
        let call = Call {
            schema: SCHEMA,
            request_id: Uuid::new_v4(),
            project: fixture.signer.wire_project(),
            session,
            operation: crate::project_tool::Operation::Mcp,
            tool: "tools/list".into(),
            arguments: json!({}),
            limits: Limits { timeout_ms: MAX_MCP_TIMEOUT_MS, max_bytes: MAX_MCP_RESULT },
        };
        let proof = STANDARD.encode(
            fixture.signer.mac(&challenge, &call).unwrap().finalize().into_bytes(),
        );
        let mut wire = Vec::new();
        transport::write_message(&mut wire, &SignedCall { call, proof }, transport::MAX_SIGNED_CALL)?;
        let (_, frame, _) = agent_lane.authorize(&mut wire.as_slice())?;
        let reply = executor_lane.answer(frame["body"].clone()).unwrap();
        Ok(serde_json::from_value(reply["body"].clone()).unwrap())
    };
    assert!(matches!(discover(), Err(error) if error.kind() == io::ErrorKind::PermissionDenied));

    let binding = json!({"project_id":id,"folder_id":"desktop-folder","machine_id":executor});
    let target = json!({"alias":"agent","machine_id":peer});
    let view = via_owner(&fixture.config, &binding, json!({"operation":"show"})).unwrap();
    assert_eq!(view["checkout"], json!(fixture.root));
    assert_eq!(view["peers"][0]["legacy_pair"], true);
    assert_eq!(view["peers"][0]["paired"], false);
    let first = view["revision"].clone();
    let program = std::env::current_exe().unwrap();
    let added=via_owner(&fixture.config,&binding,json!({
        "operation":"set","revision":first,"collection":"mcp","name":"fixture",
        "definition":{"root":"primary","transport":{"kind":"stdio","command":program},"disabled":true}
    })).unwrap();
    assert_ne!(added["revision"], first);
    assert_eq!(added["profile"]["mcp"][0]["name"], "fixture");
    let wrong = json!({"project_id":id,"folder_id":"different-checkout","machine_id":executor});
    assert_eq!(
        via_owner(&fixture.config, &wrong, json!({"operation":"show"})),
        Err(Refusal::CheckoutMismatch)
    );
    assert_eq!(
        via_owner(
            &fixture.config,
            &binding,
            json!({"operation":"pair","peer":target,"revision":first})
        ),
        Err(Refusal::FileConflict)
    );

    // Inspect the exact frames the product sends to its verified Windows broker.
    // The fixture peer owns a separate catalog, config and real indexed live run.
    let expected_args = json!([
        "--expect-machine",
        peer.to_string(),
        "project-tool",
        "desktop",
        "peer",
        "--json"
    ]);
    let peer_machine = peer_config.clone();
    let live_name = name.clone();
    let live_id = native_id.clone();
    let live_run = native_run.clone();
    let remote = crate::peer_channel::desktop_fixture_peer(
        &fixture.config,
        "agent",
        5,
        move |frame| {
            assert_eq!(frame["args"], expected_args);
            let body = STANDARD.decode(frame["stdin"].as_str().unwrap()).unwrap();
            let request_body: Value = serde_json::from_slice(&body).unwrap();
            if request_body["operation"] == "upgrade" {
                assert!(request_body["proof"].is_string());
                assert!(request_body.get("key").is_none());
            }
            let reply = crate::state::with_test_state_root(&peer_machine.state, || {
                crate::state::session_graph::fixture_project_tool_run(
                    &live_name, &live_id, &live_run,
                );
                match pairing::answer(&peer_machine, request(&body).unwrap()) {
                    Ok(value) => value,
                    Err(reason) => json!({"machine_id":peer,"refusal":reason}),
                }
            });
            json!({"code":0,"stdout":STANDARD.encode(serde_json::to_vec(&reply).unwrap()),"stderr":""})
        },
    );

    // Remove the existing seeded run from this synthetic executor first.
    let revision = added["revision"].clone();
    let access = json!({"machine_id":peer,"name":name,"run_id":native_run});
    via_owner(
        &fixture.config,
        &binding,
        json!({"operation":"revoke","revision":revision,"session":access}),
    )
    .unwrap();
    let paired = via_owner(
        &fixture.config,
        &binding,
        json!({"operation":"pair","revision":revision,"peer":target}),
    )
    .unwrap();
    assert_eq!(paired["peers"][0]["paired"], true);
    assert_eq!(paired["peers"][0]["legacy_pair"], false);
    let saved = Grants::load(&fixture.config).unwrap();
    assert_eq!(saved.inbound[0].key, fixture.signer.key);
    assert!(saved.inbound[0].managed);
    assert!(matches!(discover().unwrap().outcome,
        Outcome::Refused { error } if error.code == Refusal::ToolNotGranted));
    let peer_grants = peer_config.dir.join(CONFIG_FILE);
    let saved_peer = fs::read(&peer_grants).unwrap();
    let route = Grants::load(&peer_config).unwrap().outbound.remove(0);
    assert_eq!(route.key, fixture.signer.key);
    assert_eq!(route.peer_alias, "executor");
    assert!(route.managed && route.project.root.is_empty());
    let repeated = via_owner(
        &fixture.config,
        &binding,
        json!({"operation":"pair","revision":revision,"peer":target}),
    )
    .unwrap();
    assert_eq!(repeated, paired);
    assert_eq!(fs::read(peer_grants).unwrap(), saved_peer);
    let stale = json!({"peer":target,"name":name,"run_id":"previous-run","session_id":native_id});
    assert_eq!(
        via_owner(
            &fixture.config,
            &binding,
            json!({"operation":"review_grant","revision":revision,"session":stale})
        ),
        Err(Refusal::StaleSession)
    );
    let live = json!({"peer":target,"name":name,"run_id":native_run,"session_id":native_id});
    let reviewed = via_owner(
        &fixture.config,
        &binding,
        json!({"operation":"review_grant","revision":revision,"session":live}),
    )
    .unwrap();
    assert_eq!(reviewed["session"], access);
    let granted = via_owner(
        &fixture.config,
        &binding,
        json!({"operation":"grant","revision":revision,"session":live}),
    )
    .unwrap();
    assert_eq!(granted["grants"], json!([access]));
    let Outcome::Ok { result } = discover().unwrap().outcome else {
        panic!("signed discovery was refused after the exact run grant");
    };
    let catalog = &result["result"];
    assert_eq!(catalog["_meta"]["zerus/project"]["id"], json!(id));
    assert!(catalog["tools"].as_array().unwrap().iter().any(|tool| tool["name"] == "file_read"));
    let revoked = via_owner(
        &fixture.config,
        &binding,
        json!({"operation":"revoke","revision":revision,"session":access}),
    )
    .unwrap();
    assert_eq!(revoked["grants"], json!([]));
    assert!(matches!(discover().unwrap().outcome,
        Outcome::Refused { error } if error.code == Refusal::ToolNotGranted));
    remote.join().unwrap();
}

#[test]
fn project_tool_desktop_diagnostics_keep_scope_and_arguments_private() {
    let fixture = Fixture::new();
    let id = &fixture.signer.project.id;
    let machine = fixture.signer.peer_machine_id;
    swarm::fixture_tool_desktop(&fixture.config, id, &machine.to_string(),
        &fixture.session.machine_id.to_string(), &fixture.root);
    let binding = json!({"project_id":id,"folder_id":"desktop-folder","machine_id":machine});
    let invoke = |action| {
        let input = serde_json::to_vec(&json!({"binding":binding,"action":action})).unwrap();
        owner_reply(&fixture.config, &input, || true).map_err(|(json, _)| json["project_tools_error"].clone())
    };
    let mut profile = json!({"project_id":id,"checkout":fixture.root,"primary_root":fixture.root});
    let verify_import = |profile: &Value| invoke(json!({"operation":"review_import","profile":profile})).unwrap_err();
    profile["checkout"] = json!(fixture.root.parent().unwrap());
    let error = verify_import(&profile);
    assert_eq!(error["operation"], "review_import");
    assert_eq!(error["detail"]["reason"], "checkout_mismatch");
    assert_eq!(error["detail"]["field"], "checkout");
    profile["checkout"] = json!(fixture.root);
    let nested = fixture.root.join("nested");
    fs::create_dir(&nested).unwrap();
    profile["primary_root"] = json!(nested);
    let program = std::env::current_exe().unwrap();
    profile["mcp"] = json!({"code_search":{"root":"primary","adapter":"socraticode",
        "transport":{"kind":"stdio","command":program}}});
    let error = verify_import(&profile);
    assert_eq!(error["detail"], json!({"reason":"socraticode_root","field":"root","collection":"mcp","registration":"code_search"}));

    profile["mcp"]["code_search"]["transport"]["env"] = json!({"PRIVATE_FIXTURE_KEY": ["synthetic-fixture-secret"]});
    let error = verify_import(&profile);
    assert_eq!(error["detail"]["reason"], "invalid_request");
    assert_eq!(error["detail"]["registration"], "code_search");
    assert_eq!(error["detail"]["field"], "transport");
    assert!(!error.to_string().contains("synthetic-fixture-secret"));
    assert!(!error.to_string().contains("PRIVATE_FIXTURE_KEY"));
    let oversized = vec![b' '; MAX_CONFIGURATION as usize + 1];
    let (error, reason) = owner_reply(&fixture.config, &oversized, || true).unwrap_err();
    assert_eq!(reason, Refusal::RequestTooLarge);
    assert_eq!(error["project_tools_error"]["detail"]["limit_bytes"], MAX_CONFIGURATION);

    let view = invoke(json!({"operation":"show"})).unwrap();
    let mut app = json!({"root":"primary","executable":program,"binding":".","process_name":"editor.exe",
        "mode":"headless","probe":{"executable":program}});
    let save = |revision: &Value, definition: &Value| invoke(json!({
        "operation":"set","revision":revision,"name":"editor","collection":"application","definition":definition
    }));
    app["args"] = json!([fixture.root.join("launcher.py"), fixture.root.join("settings.json")]);
    let error = save(&view["revision"], &app).unwrap_err();
    assert_eq!(error["detail"], json!({"reason":"binding_argument_missing","field":"args","collection":"applications","registration":"editor"}));
    app["args"] = json!([fixture.root]);
    let saved = save(&view["revision"], &app).unwrap();
    let snapshot = fs::read(fixture.config.dir.join(filename(id, "json"))).unwrap();
    fs::write(fixture.root.join("changed.uproject"), b"fixture").unwrap();
    app["binding"] = json!("changed.uproject");
    app["args"] = json!([fixture.root, "synthetic-fixture-secret"]);
    let error = save(&saved["revision"], &app).unwrap_err();
    assert_eq!(error["detail"]["reason"], "binding_argument_mismatch");
    assert_eq!(error["detail"]["field"], "args");
    assert!(!error.to_string().contains("synthetic-fixture-secret"));
    assert_eq!(fs::read(fixture.config.dir.join(filename(id, "json"))).unwrap(), snapshot);

    let path = fixture.config.dir.join(CONFIG_FILE);
    let mut file = platform::private_open(fs::OpenOptions::new().write(true).truncate(true))
        .open(&path).unwrap();
    serde_json::to_writer(&mut file, &json!({"schema":SCHEMA,"inbound":[{
        "peer_alias":"agent","peer_machine_id":fixture.session.machine_id,
        "project":{"id":id,"root":nested},"tools":["read_fixture"],"key":fixture.signer.key
    }]})).unwrap();
    drop(file);
    let previous = fs::read(&path).unwrap();
    let error = invoke(json!({"operation":"pair","revision":saved["revision"],
        "peer":{"alias":"agent","machine_id":fixture.session.machine_id}})).unwrap_err();
    assert_eq!(error["detail"], json!({"reason":"legacy_pair_root_conflict","field":"checkout"}));
    assert_eq!(fs::read(path).unwrap(), previous);
}

#[test]
fn project_tool_desktop_preserves_unchanged_r5_launches_during_unrelated_edits() {
    let fixture = Fixture::new();
    let id = &fixture.signer.project.id;
    let machine = fixture.signer.peer_machine_id;
    swarm::fixture_tool_desktop(&fixture.config, id, &machine.to_string(),
        &fixture.session.machine_id.to_string(), &fixture.root);
    let binding = json!({"project_id":id,"folder_id":"desktop-folder","machine_id":machine});
    let invoke = |action| {
        let input = serde_json::to_vec(&json!({"binding":binding,"action":action})).unwrap();
        owner_reply(&fixture.config, &input, || true).map_err(|(json, _)| json["project_tools_error"].clone())
    };
    let path = fixture.config.dir.join(filename(id, "json"));
    let read_saved = || serde_json::from_slice::<Value>(&fs::read(&path).unwrap()).unwrap();
    let mut saved = read_saved();
    let program = std::env::current_exe().unwrap();
    let launcher = fixture.root.join("launcher.py");
    let settings = fixture.root.join("settings.json");
    fs::write(&launcher, b"# synthetic launcher").unwrap();
    fs::write(&settings, b"{}").unwrap();
    let legacy_application: apps::Profile = serde_json::from_value(json!({
        "root":"primary","executable":program,"binding":".","process_name":"editor.exe",
        "mode":"headless","probe":{"executable":program},"args":[launcher,settings],
    })).unwrap();
    let legacy_application = serde_json::to_value(legacy_application).unwrap();
    // R5 saved this shape before executable bindings were validated at save.
    saved["profile"]["applications"]["original_editor"] = legacy_application.clone();
    fs::write(&path, serde_json::to_vec(&saved).unwrap()).unwrap();

    let view = invoke(json!({"operation":"show"})).unwrap();
    let added = invoke(json!({"operation":"set","revision":view["revision"],
        "collection":"mcp","name":"inspection","definition":{"root":"primary","disabled":true,
            "transport":{"kind":"stdio","command":program}}})).unwrap();
    assert_eq!(added["profile"]["mcp"][0]["name"], "inspection");
    assert_eq!(read_saved()["profile"]["applications"]["original_editor"], legacy_application);
    let removed = invoke(json!({"operation":"remove","revision":added["revision"],
        "collection":"mcp","name":"inspection"})).unwrap();
    assert_eq!(removed["profile"]["mcp"], json!([]));
    assert_eq!(read_saved()["profile"]["applications"]["original_editor"], legacy_application);

    let updated = invoke(json!({"operation":"set","revision":removed["revision"],"collection":"application",
        "name":"original_editor","definition":{"startup_seconds":150}})).unwrap();
    let stored_editor = &read_saved()["profile"]["applications"]["original_editor"];
    assert_eq!(stored_editor["startup_seconds"], 150);
    assert_eq!(stored_editor["args"], legacy_application["args"]);

    let snapshot = fs::read(&path).unwrap();
    let error = invoke(json!({"operation":"set","revision":updated["revision"],"collection":"application",
        "name":"original_editor","definition":{"args":[launcher,settings,"fixture-private-argument"]}}))
        .unwrap_err();
    assert_eq!(error["detail"], json!({"reason":"binding_argument_missing","field":"args",
        "collection":"applications","registration":"original_editor"}));
    assert!(!error.to_string().contains("fixture-private-argument"));
    assert_eq!(fs::read(&path).unwrap(), snapshot);
    let review = invoke(json!({"operation":"review_import","profile":read_saved()["profile"]})).unwrap_err();
    assert_eq!(review["detail"], error["detail"]);

    let first_root = fixture.root.join("first-editor");
    let second_root = fixture.root.join("second-editor");
    for root in [&first_root, &second_root] {
        fs::create_dir(root).unwrap();
    }
    let set_root = |revision: &Value, root: &Path| invoke(json!({
        "operation":"set","revision":revision,"collection":"folder","name":"editor_root",
        "definition":{"path":root,"read":true},
    }));
    let rooted = set_root(&updated["revision"], &first_root).unwrap();
    let ready = invoke(json!({"operation":"set","revision":rooted["revision"],"collection":"application",
        "name":"second_editor","definition":{"root":"editor_root","executable":program,"binding":".",
            "process_name":"editor.exe","mode":"headless","probe":{"executable":program},"args":[first_root]}}))
        .unwrap();
    let snapshot = fs::read(&path).unwrap();
    let error = set_root(&ready["revision"], &second_root).unwrap_err();
    assert_eq!(error["detail"], json!({"reason":"binding_argument_mismatch","field":"args",
        "collection":"applications","registration":"second_editor"}));
    assert_eq!(fs::read(&path).unwrap(), snapshot);
}

#[test]
fn project_tool_desktop_edits_imported_launcher_arguments_in_owner_scope_only() {
    let fixture = Fixture::new();
    let id = &fixture.signer.project.id;
    let machine = fixture.signer.peer_machine_id;
    swarm::fixture_tool_desktop(&fixture.config, id, &machine.to_string(),
        &fixture.session.machine_id.to_string(), &fixture.root);
    let binding = json!({"project_id":id,"folder_id":"desktop-folder","machine_id":machine});
    let invoke = |action| via_owner(&fixture.config, &binding, action);
    let program = std::env::current_exe().unwrap();
    let mut args = vec![
        r"D:\Program Files\Fixture Tools\launcher.py", "--repeat", "--repeat", "",
        "  spaced value  ", "first\r\nsecond", "synthetic-launcher-secret",
    ];
    let profile = json!({
        "project_id":id,"checkout":fixture.root,"primary_root":fixture.root,
        "applications":{
            "loose":{"root":"primary","executable":program,"args":args,
                "env":{"FIXTURE_PRIVATE":"synthetic-environment-secret"}},
            "bound":{"root":"primary","executable":program,"binding":".","process_name":"fixture.exe",
                "probe":{"executable":program},"args":[fixture.root,"synthetic-other-app-secret"]},
        }
    });
    let redacted = |value: &Value| {
        let text = value.to_string();
        for secret in ["synthetic-launcher-secret", "synthetic-environment-secret", "synthetic-other-app-secret"] {
            assert!(!text.contains(secret));
        }
    };
    let reviewed = invoke(json!({"operation":"review_import","profile":profile})).unwrap();
    redacted(&reviewed);
    let imported = invoke(json!({"operation":"import","revision":reviewed["expected_revision"],"profile":profile})).unwrap();
    redacted(&imported);
    redacted(&invoke(json!({"operation":"show"})).unwrap());
    redacted(&fixture.mcp("tools/list", json!({})).unwrap());

    let edit = |revision: &Value| json!({"operation":"edit_application","revision":revision,"name":"loose"});
    let path = fixture.config.dir.join(filename(id, "json"));
    let original = fs::read(&path).unwrap();
    assert_eq!(invoke(edit(&imported["revision"])).unwrap(), json!({"args":args}));
    assert_eq!(fs::read(&path).unwrap(), original);
    let different_checkout = json!({"project_id":id,"folder_id":"different-checkout","machine_id":machine});
    assert_eq!(
        via_owner(&fixture.config, &different_checkout, edit(&imported["revision"])),
        Err(Refusal::CheckoutMismatch),
    );
    assert!(request::<pairing::PeerRequest>(&serde_json::to_vec(&edit(&imported["revision"])).unwrap()).is_err());

    let save = |revision: &Value, definition: Value| invoke(
        json!({"operation":"set","revision":revision,"collection":"application","name":"loose","definition":definition})
    );
    let metadata = save(&imported["revision"], json!({"startup_seconds":137})).unwrap();
    redacted(&metadata);
    assert_eq!(invoke(edit(&metadata["revision"])).unwrap(), json!({"args":args}));
    let stale = serde_json::to_vec(&json!({"binding":binding,"action":edit(&imported["revision"])})).unwrap();
    let (error, reason) = owner_reply(&fixture.config, &stale, || true).unwrap_err();
    assert_eq!(reason, Refusal::FileConflict);
    redacted(&error);

    args[0] = r"D:\Other Tools\launcher.py";
    args.remove(2);
    args.push("--new");
    let modified = save(&metadata["revision"], json!({"args":args})).unwrap();
    assert_eq!(invoke(edit(&modified["revision"])).unwrap(), json!({"args":args}));
    redacted(&modified);
    let cleared = save(&modified["revision"], json!({"args":[]})).unwrap();
    assert_eq!(invoke(edit(&cleared["revision"])).unwrap(), json!({"args":[]}));
    redacted(&cleared);
    let current = fs::read(&path).unwrap();
    assert_eq!(invoke(json!({"operation":"set","revision":cleared["revision"],"collection":"application",
        "name":"bound","definition":{"args":[]}})), Err(Refusal::BindingArgumentMissing));
    assert_eq!(fs::read(path).unwrap(), current);
}

#[test]
fn desktop_pair_upgrade_refuses_unproved_or_ambiguous_routes() {
    let fixture = Fixture::new();
    let directory = tempfile::tempdir().unwrap();
    let mut config = fixture.config.clone();
    config.dir = directory.path().join("config");
    config.state = directory.path().join("state");
    config.peers.clear();
    platform::owner_only_dir(&config.dir).unwrap();
    let origin = fixture.session.machine_id;
    let executor = fixture.signer.peer_machine_id;
    let project = &fixture.signer.project.id;
    let other_executor = Uuid::new_v4();
    let other_origin = Uuid::new_v4();
    for id in [project.as_str(), "other-project", "unpaired-project"] {
        swarm::fixture_project(&config, &origin.to_string(), id);
    }
    let path = config.dir.join(CONFIG_FILE);
    let row = |id: &str| json!({
        "peer_alias":"executor","peer_machine_id":executor,
        "project":{"id":id,"root":fixture.root},
        "tools":["read_fixture"],"key":fixture.signer.key,
    });
    let seed = |rows: Value| {
        let mut file = platform::private_open(fs::OpenOptions::new()
            .create(true).truncate(true).write(true))
            .open(&path).unwrap();
        serde_json::to_writer(&mut file, &json!({"schema":SCHEMA,"outbound":rows})).unwrap();
    };
    seed(json!([row(project), row("other-project")]));
    let check = |request_body: Value, expected| {
        let before = fs::read(&path).unwrap();
        let action = request(&serde_json::to_vec(&request_body).unwrap()).unwrap();
        assert_eq!(pairing::answer(&config, action), Err(expected));
        assert_eq!(fs::read(&path).unwrap(), before);
    };
    let proof = |claimed_executor, recipient, id| {
        let mac = pairing::upgrade_mac(&fixture.signer, claimed_executor, recipient, id).unwrap();
        STANDARD.encode(mac.finalize().into_bytes())
    };
    let upgrade = |executor, project: &str, proof: String| {
        json!({"operation":"upgrade","executor":executor,"project":project,"proof":proof})
    };
    let original = proof(executor, origin, project);
    for altered in [
        upgrade(executor, project, STANDARD.encode([0; 32])),
        upgrade(other_executor, project, proof(other_executor, origin, project)),
        upgrade(executor, project, proof(executor, other_origin, project)),
        upgrade(executor, "other-project", original.clone()),
    ] {
        check(altered, Refusal::PeerMismatch);
    }
    check(
        upgrade(executor, "unpaired-project", proof(executor, origin, "unpaired-project")),
        Refusal::ToolNotGranted,
    );
    check(
        json!({"operation":"pair","executor":other_executor,"project":"unpaired-project","key":fixture.signer.key}),
        Refusal::PeerMismatch,
    );
    // Even proof from the correct key cannot disambiguate duplicated rows.
    seed(json!([row(project), row(project)]));
    check(upgrade(executor, project, original), Refusal::PeerMismatch);
}

#[test]
fn desktop_import_projection_never_returns_transport_credentials() {
    let fixture = Fixture::new();
    let project = &fixture.signer.project.id;
    let machine = fixture.signer.peer_machine_id;
    swarm::fixture_tool_desktop(
        &fixture.config,
        project,
        &machine.to_string(),
        &fixture.session.machine_id.to_string(),
        &fixture.root,
    );
    let binding = json!({"project_id":project,"folder_id":"desktop-folder","machine_id":machine});
    let private = "synthetic-private-credential";
    let prepared=via_owner(&fixture.config,&binding,json!({"operation":"review_import","profile":{
        "project_id":project,"checkout":fixture.root,"primary_root":fixture.root,
        "file_access":{"primary":{"read":true}},
        "mcp":{"http_provider":{"root":"primary","transport":{"kind":"http","url":"http://127.0.0.1:8443/mcp","headers":{"Authorization":private}}}}
    }})).unwrap();
    assert_eq!(
        prepared["preview"]["profile"]["mcp"][0]["private_options"],
        true
    );
    assert!(!prepared.to_string().contains(private));
    assert!(load(&fixture.config, project)
        .unwrap()
        .unwrap()
        .profile
        .mcp
        .is_empty());
}
