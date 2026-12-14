use super::*;
use crate::project_tool::files::tests::Fixture;

fn native_call(fixture: &Fixture, name: &str, arguments: Value) -> Decision<Value> {
    let response = fixture.mcp("tools/call", json!({"name":name,"arguments":arguments}))?;
    let text = response["result"]["content"][0]["text"]
        .as_str()
        .ok_or(Refusal::ToolUnavailable)?;
    serde_json::from_str(text).map_err(|_| Refusal::ToolUnavailable)
}

#[test]
fn project_tool_context_delivers_native_config_and_exact_checkout_documents() {
    let mut fixture = Fixture::new();
    let base = fixture.root.parent().unwrap().to_path_buf();
    for (name, text) in [
        ("QWEN.md", "Follow the Qwen project convention."),
        ("CLAUDE.md", "Follow the Claude project convention."),
        ("AGENTS.md", "Follow the shared project convention."),
    ] {
        let body = format!(
            "{text}\nRead {}/src/example.rs through the configured scope.\n",
            fixture.root.display()
        );
        fs::write(fixture.root.join(name), body).unwrap();
    }
    for folder in [".qwen/skills", ".claude/skills", ".agents/skills"] {
        fs::create_dir_all(fixture.root.join(folder)).unwrap();
    }
    fs::write(fixture.root.join("lore.toml"), "[atlas]\nenabled = true\n").unwrap();
    let working = base.join("agent-workspace");
    fs::create_dir(&working).unwrap();
    fs::write(working.join("QWEN.md"), "Unrelated local workspace").unwrap();
    fs::write(working.join("CLAUDE.md"), "Unrelated local workspace").unwrap();

    let mock = working.join("native-config-reader.py");
    fs::write(
        &mock,
        r#"
import json
from pathlib import Path
import sys

arguments = sys.argv[1:]
assert Path("QWEN.md").read_text(encoding="utf-8") == "Unrelated local workspace"
path = Path(arguments[arguments.index("--mcp-config") + 1])
configuration = json.loads(path.read_text(encoding="utf-8"))
print(json.dumps(configuration["mcpServers"]["zerus_project"]))
"#,
    )
    .unwrap();
    let python = platform::which(if cfg!(windows) { "python" } else { "python3" }).unwrap();

    let mut origin = fixture.config.clone();
    origin.dir = base.join("agent-config");
    origin.state = base.join("agent-state");
    origin.selves = vec!["agent".into()];
    origin.peers = vec!["executor".into()];
    let project = fixture.signer.project.id.clone();
    platform::owner_only_dir(&origin.dir).unwrap();
    swarm::fixture_project(&origin, &fixture.session.machine_id.to_string(), &project);
    let mut grants = platform::private_open(fs::OpenOptions::new().create_new(true).write(true))
        .open(origin.dir.join(CONFIG_FILE))
        .unwrap();
    serde_json::to_writer(
        &mut grants,
        &json!({"schema":1,"outbound":[{
            "peer_alias":"executor","peer_machine_id":fixture.signer.peer_machine_id,
            "project":{"id":project},"managed":true,"key":fixture.signer.key
        }]}),
    )
    .unwrap();
    drop(grants);

    for (agent, document, word, skill) in [
        ("qwen", "QWEN.md", "Qwen", ".qwen/skills"),
        ("claude", "CLAUDE.md", "Claude", ".claude/skills"),
    ] {
        fixture.session.name = format!("{agent}/fixture/current");
        fixture.servers(json!({}));
        let session_id = Uuid::new_v4().to_string();
        swarm::fixture_project_binding(&origin, &fixture.session.name, &session_id, &project);
        let mut first = vec![agent.to_owned(), "--".into(), "prompt text".into()];
        let mut resume = vec![
            agent.to_owned(),
            "--resume".into(),
            "conversation-id".into(),
        ];
        // This is the same adapter startup preparation used by the native
        // supervisor, with an exact ID-catalog assignment and isolated state.
        // The reader fixture never starts a production hgs helper.
        let config = mcp::prepare_native_with_image(
            &origin,
            agent,
            &fixture.session.name,
            &session_id,
            &fixture.session.run_id,
            true,
            &mut first,
            &mut resume,
            || Ok(python.clone()),
        )
        .unwrap()
        .unwrap();
        let path: &Path = config.as_ref();
        let generated: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        let entry = &generated["mcpServers"]["zerus_project"];
        assert!(entry["timeout"].as_u64().unwrap() >= 120_000);
        assert_ne!(entry["trust"], true);
        assert_eq!(entry["args"], json!(["project-tool", "mcp", project]));
        assert_eq!(entry["env"]["HGS_SESSION_ID"], session_id);
        assert_eq!(entry["env"]["HGS_SESSION"], fixture.session.name);
        assert!(generated
            .to_string()
            .find(&fixture.root.to_string_lossy().replace('\\', "\\\\"))
            .is_none());
        assert_eq!(first[1], "--mcp-config");
        assert_eq!(first[2], path.to_str().unwrap());
        assert_eq!(first[3], "--");
        assert_eq!(resume[resume.len() - 2], "--mcp-config");
        assert_eq!(resume.last().unwrap(), path.to_str().unwrap());
        let captured = std::process::Command::new(&python)
            .args(["-I", "-B", "-u"])
            .arg(&mock)
            .args(first.iter().skip(1))
            .current_dir(&working)
            .output()
            .unwrap();
        assert!(
            captured.status.success(),
            "{}",
            String::from_utf8_lossy(&captured.stderr)
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&captured.stdout).unwrap(),
            *entry
        );
        let selected = native_call(&fixture, INSTRUCTIONS, json!({})).unwrap();
        assert_eq!(selected["path"], document);
        assert_eq!(selected["root"], "primary");
        let body = selected["text"].as_str().unwrap();
        assert!(
            body.contains(&format!("{word} project convention"))
                && body.contains("primary:/src/example.rs")
        );
        assert!(
            !body.contains("Unrelated local")
                && !body.contains(&fixture.root.to_string_lossy().to_string())
        );
        let projection = native_call(&fixture, CONTEXT, json!({})).unwrap();
        assert_eq!(projection["id"], project);
        assert_eq!(projection["code_lore"]["atlas_configured"], true);
        assert!(projection["skills"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["path"] == skill));
        let other_skill = if agent == "qwen" {
            ".claude/skills"
        } else {
            ".qwen/skills"
        };
        assert!(!projection.to_string().contains(other_skill));
        assert_eq!(
            native_call(
                &fixture,
                CONTEXT,
                json!({"if_revision":projection["revision"]})
            )
            .unwrap()["unchanged"],
            true
        );
        let mut overridden = vec![agent.into(), "--mcp-config=owner.json".into()];
        let mut empty = Vec::new();
        assert!(mcp::prepare_native_with_image(
            &origin,
            agent,
            &fixture.session.name,
            &session_id,
            &fixture.session.run_id,
            true,
            &mut overridden,
            &mut empty,
            || Ok(python.clone()),
        )
        .unwrap()
        .is_none());
        assert_eq!(overridden[1], "--mcp-config=owner.json");
    }
    let subfolder = fixture.root.join("registered-subfolder");
    fs::create_dir(&subfolder).unwrap();
    profile::fixture_file_profile(
        &fixture.config,
        json!({"project_id":project,
        "checkout":fixture.root,"primary_root":subfolder,"file_access":{"primary":{"read":true}}}),
        &fixture.session,
    );
    assert_eq!(
        native_call(&fixture, INSTRUCTIONS, json!({})),
        Err(Refusal::ToolNotGranted)
    );
    let context = native_call(&fixture, CONTEXT, json!({})).unwrap();
    assert!(context["skills"].is_null());
}

#[test]
fn project_tool_context_revision_changes_and_revoked_tools_are_refused() {
    let fixture = Fixture::new();
    let directory = tempfile::tempdir().unwrap();
    let script = directory.path().join("catalog_fixture.py");
    fs::write(&script, include_str!("../providers/fixture.py")).unwrap();
    let python = platform::which(if cfg!(windows) { "python" } else { "python3" }).unwrap();
    let servers = |description| {
        json!({"catalog":{
            "root":"primary","transport":{"kind":"stdio","command":python,"args":["-I","-B","-u",script,"stdio",directory.path()]},
            "overrides":{"tools":{"sample":{"description":description}}}
        }})
    };
    fixture.servers(servers("Initial text"));
    let start = native_call(&fixture, CONTEXT, json!({})).unwrap();
    let calls = |revision: &Value| {
        fixture
            .mcp(
                "tools/list",
                json!({"_meta":{"zerus/if_revision":revision}}),
            )
            .unwrap()
    };
    let first = fixture.mcp("tools/list", json!({})).unwrap();
    let revision = &first["result"]["_meta"]["zerus/revision"];
    assert!(revision.is_string());
    assert_eq!(calls(revision)["result"]["_meta"]["zerus/unchanged"], true);
    fixture.servers(servers("Initial text"));
    assert_eq!(calls(revision)["result"]["_meta"]["zerus/unchanged"], true);

    fixture.servers(servers("Changed text"));
    let after = calls(revision);
    let changed = &after["result"]["_meta"]["zerus/revision"];
    assert_ne!(changed, revision);
    let tools = after["result"]["tools"].as_array().unwrap();
    let upstream = tools
        .iter()
        .find(|item| item["description"] == "Changed text")
        .unwrap();
    let name = upstream["name"].clone();
    let call = fixture
        .mcp(
            "tools/call",
            json!({"name":name,"arguments":{"data":{"status":"active"}}}),
        )
        .unwrap();
    assert_eq!(
        call["result"]["structuredContent"]["data"]["status"],
        "active"
    );

    profile::fixture_revoke_mcp(&fixture.config, &fixture.signer.project.id, "catalog");
    // Revocation is enforced even before the next discovery refresh.
    assert_eq!(
        fixture.mcp("tools/call", json!({"name":name,"arguments":{}})),
        Err(Refusal::ToolNotGranted)
    );
    let revoked = calls(changed);
    assert_ne!(revoked["result"]["_meta"]["zerus/revision"], *changed);
    assert!(!revoked["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|entry| entry["name"] == name));
    let current = native_call(&fixture, CONTEXT, json!({"if_revision":start["revision"]})).unwrap();
    assert_eq!(current["mcp_servers"], json!([]));
    assert_ne!(current["revision"], start["revision"]);
}
