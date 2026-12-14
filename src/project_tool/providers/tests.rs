use super::*;
use crate::project_tool::files::tests::Fixture;
use std::{
    io::{BufRead, BufReader},
    process::{Child, Command, Stdio},
};

struct Listener(Child);

impl Drop for Listener {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn project_tool_full_mcp_preserves_protocol_and_rechecks_registration() {
    let fixture = Fixture::new();
    let directory = tempfile::tempdir().unwrap();
    let script = directory.path().join("fixture.py");
    fs::write(&script, include_str!("fixture.py")).unwrap();
    let python = platform::which(if cfg!(windows) { "python" } else { "python3" }).unwrap();
    let mut http = Listener(
        Command::new(&python)
            .args(["-I", "-B", "-u"])
            .arg(&script)
            .arg("http")
            .arg(directory.path())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut listen = String::new();
    BufReader::new(http.0.stdout.take().unwrap())
        .read_line(&mut listen)
        .unwrap();
    let port: u16 = listen.trim().parse().unwrap();
    let servers = |disabled: bool| {
        json!({
            "stdio": {"root":"primary","transport":{"kind":"stdio","command":python,
                       "args":["-I","-B","-u",script,"stdio",directory.path()]}},
            "http": {"root":"primary","disabled":disabled,
                     "transport":{"kind":"streamable_http","url":format!("http://127.0.0.1:{port}/mcp"),
                     "headers":{"X-Mcp-Fixture":"synthetic"}},
                     "overrides":{"tools":{"sample":{"description":"Owner description"}}}}
        })
    };
    fixture.servers(servers(false));
    let list = |params: Value| {
        fixture
            .mcp_as("tools/list", params, false, false, 1800)
            .unwrap()
    };
    let start = list(json!({}));
    let old_cursor = start["result"]["nextCursor"].as_str().unwrap();
    let mut entries = start["result"]["tools"].as_array().unwrap().clone();
    let mut cursor = Some(old_cursor.to_owned());
    while let Some(token) = cursor {
        let page = list(json!({"cursor":token}));
        entries.extend(page["result"]["tools"].as_array().unwrap().iter().cloned());
        cursor = page["result"]["nextCursor"].as_str().map(str::to_owned);
    }
    for server in ["http", "stdio"] {
        for tool in ["sample", "another.tool"] {
            let name = stable_name(server, tool);
            let entry = entries.iter().find(|item| item["name"] == name).unwrap();
            assert_eq!(entry["inputSchema"]["properties"]["data"]["type"], "object");
            assert_eq!(entry["outputSchema"]["type"], "object");
            assert_eq!(entry["annotations"], json!({"destructiveHint":true}));
            assert_eq!(entry["_meta"]["test/marker"], 7);
            if server == "http" && tool == "sample" {
                assert_eq!(entry["description"], "Owner description");
            }
            let args = json!({"data":{"index":if tool == "sample" { 3 } else { 7 },
                "items":[true,"literal",null,-42]}});
            let response = fixture
                .mcp("tools/call", json!({"name":name,"arguments":args}))
                .unwrap();
            let result = &response["result"];
            assert_eq!(result["structuredContent"], args);
            let uri = &result["content"][0]["uri"];
            assert_eq!(
                uri,
                &json!(format!("zerus-mcp://{server}/file:///fixture/sample"))
            );
            let reply = fixture.mcp("resources/read", json!({"uri":uri})).unwrap();
            assert_eq!(reply["result"]["contents"][0]["uri"], *uri);
            assert_eq!(reply["result"]["contents"][0]["text"], "selected resource");
        }
        let prompts = fixture.mcp("prompts/list", json!({})).unwrap();
        let name = stable_name(server, "sample");
        assert!(prompts["result"]["prompts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["name"] == name));
        let prompt = fixture
            .mcp(
                "prompts/get",
                json!({"name":name,"arguments":{"who":"different input"}}),
            )
            .unwrap();
        assert_eq!(
            prompt["result"]["messages"][0]["content"]["text"],
            "different input"
        );
        let error = fixture
            .mcp(
                "tools/call",
                json!({"name":name,"arguments":{"rpcError":true}}),
            )
            .unwrap();
        assert_eq!(
            error["error"],
            json!({"code":-32055,"message":"fixture rpc","data":{"retry":false}})
        );
        let tool_error = fixture
            .mcp("tools/call", json!({"name":name,"arguments":{"fail":true}}))
            .unwrap();
        assert_eq!(tool_error["result"]["isError"], true);
    }
    assert_eq!(
        fixture.mcp("resources/list", json!({})).unwrap()["result"]["resources"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let templates = fixture.mcp("resources/templates/list", json!({})).unwrap();
    let template = templates["result"]["resourceTemplates"][0]["uriTemplate"]
        .as_str()
        .unwrap();
    let materialized = template.replace("{id}", "42");
    let resource = fixture
        .mcp("resources/read", json!({"uri":materialized}))
        .unwrap();
    assert_eq!(resource["result"]["contents"][0]["uri"], materialized);

    let before = fixture.mcp("zerus/catalog", json!({})).unwrap();
    fs::write(directory.path().join("refresh"), b"changed").unwrap();
    let _ = fixture.mcp("tools/list", json!({})).unwrap();
    let after = fixture.mcp("zerus/catalog", json!({})).unwrap();
    assert_ne!(
        before["result"]["fingerprints"]["tools"],
        after["result"]["fingerprints"]["tools"]
    );
    assert_eq!(list(json!({"cursor":old_cursor}))["error"]["code"], -32602);
    let tools = fixture.mcp("tools/list", json!({})).unwrap();
    assert!(tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|item| item["name"] == stable_name("http", "new_symbol")));

    let calls = fs::read(directory.path().join("http-calls")).unwrap();
    let http_call = json!({"name":stable_name("http","sample"),"arguments":{"test":"admission"}});
    assert_eq!(
        fixture.mcp_as("tools/call", http_call.clone(), true, false, MAX_MCP_RESULT),
        Err(Refusal::ToolNotGranted)
    );
    assert_eq!(
        fixture.mcp_as("tools/call", http_call.clone(), false, true, MAX_MCP_RESULT),
        Err(Refusal::WrongProject)
    );
    fixture.servers(servers(true));
    assert_eq!(
        fixture.mcp("tools/call", http_call),
        Err(Refusal::ToolNotGranted)
    );
    assert_eq!(
        fs::read(directory.path().join("http-calls")).unwrap(),
        calls
    );
    drop(fixture);
}

#[test]
#[ignore = "requires a preinstalled SocratiCode package, an isolated Qdrant endpoint and local Ollama embeddings"]
fn project_tool_socraticode_semantic_hits_use_the_exact_registered_worktree() {
    let Ok(entry) = std::env::var("ZERUS_TEST_SOCRATICODE_ENTRY") else {
        panic!("set ZERUS_TEST_SOCRATICODE_ENTRY to the installed SocratiCode JS entry");
    };
    let qdrant =
        std::env::var("ZERUS_TEST_SOCRATICODE_QDRANT").expect("isolated fixture Qdrant endpoint");
    let ollama = std::env::var("ZERUS_TEST_SOCRATICODE_OLLAMA")
        .expect("available local fixture embedding endpoint");
    let node = platform::which("node").unwrap();
    let one = Fixture::new();
    let two = Fixture::new();
    one.git(&["init", "-q"]);
    fs::create_dir(one.root.join("src")).unwrap();
    let first = one.root.join("src/location.ts");
    fs::write(
        &first,
        b"export function primaryOrbitBeacon(): string { return 'primary orbit beacon'; }\n",
    )
    .unwrap();
    fs::write(
        one.root.join(".socraticode.json"),
        b"{\"projectId\":\"shared_name\"}\n",
    )
    .unwrap();
    one.git(&["add", "."]);
    one.git(&[
        "-c",
        "user.name=Zerus Fixture",
        "-c",
        "user.email=fixture@example.invalid",
        "commit",
        "-qm",
        "fixture",
    ]);
    one.git(&[
        "worktree",
        "add",
        "-qb",
        "sibling",
        two.root.to_str().unwrap(),
    ]);
    fs::write(
        two.root.join("src/location.ts"),
        b"export function siblingCoralParcel(): string { return 'sibling coral parcel'; }\n",
    )
    .unwrap();
    let registration = json!({"semantic":{"root":"primary","adapter":"socraticode",
    "transport":{"kind":"stdio","command":node,"args":[entry],"env":{
        "QDRANT_MODE":"external","QDRANT_URL":qdrant,
        "OLLAMA_MODE":"external","OLLAMA_URL":ollama,
        "EMBEDDING_PROVIDER":"ollama","EMBEDDING_MODEL":"nomic-embed-text",
        "EMBEDDING_DIMENSIONS":"768","SOCRATICODE_WATCHER":"off",
        "QDRANT_COLLECTION_PREFIX":format!("fixture_{}_",Uuid::new_v4().simple())
    }}}});
    for (fixture, symbol, other) in [
        (&one, "primaryOrbitBeacon", "siblingCoralParcel"),
        (&two, "siblingCoralParcel", "primaryOrbitBeacon"),
    ] {
        fixture.servers(registration.clone());
        let call = |tool: &str, args: Value| {
            let response = fixture
                .mcp(
                    "tools/call",
                    json!({"name":stable_name("semantic",tool),"arguments":args}),
                )
                .unwrap();
            assert!(response.get("error").is_none(), "{tool}: {response}");
            assert_ne!(response["result"]["isError"], true, "{tool}: {response}");
            response["result"].clone()
        };
        let status = call("codebase_status", json!({}));
        assert!(status["content"].is_array());
        let _ = call("codebase_index", json!({}));
        let deadline = Instant::now() + Duration::from_secs(50);
        let hit = loop {
            let result = call(
                "codebase_search",
                json!({"query":symbol,"limit":1,"minScore":0}),
            );
            if result["_meta"]["zerus/locations"].is_array() {
                break result;
            }
            assert!(
                Instant::now() < deadline,
                "no indexed location, last search: {result}; status: {}",
                call("codebase_status", json!({}))
            );
            std::thread::sleep(Duration::from_millis(750));
        };
        let text = hit["content"][0]["text"].as_str().unwrap();
        assert!(text.contains(symbol), "{text}");
        assert!(!text.contains(other), "{text}");
        let location = hit["_meta"]["zerus/locations"][0].clone();
        assert_eq!(location["path"], "src/location.ts");
        let reply = fixture
            .mcp(
                "tools/call",
                json!({"name":"file_read","arguments":location}),
            )
            .unwrap();
        assert!(reply["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains(symbol));
        assert_eq!(
            fixture.mcp(
                "tools/call",
                json!({"name":stable_name("semantic","codebase_search"),
          "arguments":{"query":symbol,"projectPath":"/elsewhere"}})
            ),
            Err(Refusal::ArgumentsNotGranted)
        );
    }
}
