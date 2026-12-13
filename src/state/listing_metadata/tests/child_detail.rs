use super::*;

#[test]
#[cfg(unix)]
fn an_oversized_child_roster_does_not_block_a_complete_listing_cut() {
    let root = fixture();
    let healthy = record();
    fs::write(path(root.path()), healthy.to_string()).unwrap();

    let mut parent = record();
    parent["name"] = json!("codex/example/parent");
    parent["session_id"] = json!("44444444-4444-4444-8444-444444444444");
    parent["run_id"] = json!("55555555-5555-4555-8555-555555555555");
    parent["conversation_id"] = json!("66666666-6666-4666-8666-666666666666");
    parent["journal_name"] = json!("session:44444444-4444-4444-8444-444444444444");
    parent["subagents"] = Value::Object(
        (0..32)
            .map(|index| {
                (format!("child-{index}"), json!({
                    "state": "finished",
                    "reply_id": format!("reply-{index}"),
                    "detail": "界".repeat(4_000)
                }))
            })
            .collect(),
    );
    let key = Key(format!(
        "{}.json",
        storage::label_key(string(&parent, "name"))
    ));
    let source = root.path().join(&key.0);
    let original = parent.to_string();
    fs::write(&source, &original).unwrap();
    assert!(repair_to_end(root.path()).complete);
    let page = Store::open(root.path()).unwrap().page(None).unwrap();
    assert!(page.fresh);
    assert_eq!(page.rows.len(), 2);
    assert!(page.rows.iter().any(|(_, seed)| seed["record"]["name"] == healthy["name"]));

    let (_, seed) = page.rows.iter().find(|(source, _)| source == &key.0).unwrap();
    let projected = &seed["record"];
    assert_eq!(projected["session_id"], parent["session_id"]);
    assert_eq!(projected["run_id"], parent["run_id"]);
    assert_eq!(projected["conversation_id"], parent["conversation_id"]);
    assert!(projected.get("subagents").is_none());
    assert_eq!(projected["_listing"]["subagents_deferred"], true);
    assert_eq!(projected["_listing"]["requires_canonical"], true);
    assert_eq!(projected["_listing"]["live_public"], false);
    assert_eq!(fs::read_to_string(source).unwrap(), original);
}

#[test]
fn long_native_child_replies_are_canonical_only_without_changing_the_text() {
    for state in ["working", "finished", "ended", "unknown"] {
        for text in [
            "x".repeat(16_384),
            "x".repeat(16_385),
            "界".repeat(8_000),
            "🦀".repeat(journal::REPLY_LIMIT),
        ] {
            let mut value = record();
            value["subagents"] = json!({"child":{
                "state":state,"detail":text,"reply_id":"original-child-reply",
                "attention_id":"original-child-question","name":"Worker"}});
            let original = value.clone();
            let key = Key(format!(
                "{}.json",
                storage::label_key(string(&value, "name"))
            ));
            let encoded =
                Seed::encode(&key, &value).expect("a valid native reply must not poison the index");
            assert!(encoded.len() <= model::SEED_BYTES);
            let projected = Seed::decode(&key, &encoded).unwrap();
            let child = &projected["record"]["subagents"]["child"];
            assert_eq!(child["reply_id"], "original-child-reply");
            assert_eq!(child["attention_id"], "original-child-question");
            if text.len() > 16_384 {
                assert!(child.get("detail").is_none());
                assert_eq!(projected["record"]["_listing"]["requires_canonical"], true);
                assert_eq!(projected["record"]["_listing"]["live_public"], false);
            } else {
                assert_eq!(child["detail"], text);
            }
            assert_eq!(value, original, "canonical reply/attention data changed");
        }
    }
}

#[test]
fn canonical_child_detail_admission_does_not_widen_other_compact_fields() {
    let mut value = record();
    let key = Key(format!(
        "{}.json",
        storage::label_key(string(&value, "name"))
    ));
    for field in ["prompt", "description", "detail"] {
        value["subagents"] = json!({"child":{field:if field == "detail" {
            json!(["x".repeat(16_385)])
        } else { json!("x".repeat(16_385)) }}});
        assert!(
            Seed::encode(&key, &value).is_err(),
            "{field} lost its original bound"
        );
    }
    value["subagents"] = json!({});
    value["active_tools"] = json!({"tool":{"detail":"x".repeat(16_385)}});
    assert!(Seed::encode(&key, &value).is_err());
}
