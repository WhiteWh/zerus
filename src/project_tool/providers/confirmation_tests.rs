use super::*;
use crate::{peer_channel, project_tool::files::tests::Fixture};
use std::{
    net::{Shutdown, TcpListener, TcpStream},
    sync::mpsc::{self, TryRecvError},
    thread,
};

const EDITOR_CONFIRM_MS: u64 = 120_000;
const EDITOR_RPC_MS: u64 = 135_000;
const SIGNED_EDITOR_MS: u64 = MAX_MCP_TIMEOUT_MS + EDITOR_RPC_MS;
const TOOL: &str = "pqs_editor_close";

const PROVIDER: &str = r#"
import json
from pathlib import Path
import sys
import time

def reply(mid, result):
    print(json.dumps({"jsonrpc":"2.0","id":mid,"result":result}), flush=True)

for raw in sys.stdin:
    message = json.loads(raw)
    if "id" not in message:
        continue
    method = message["method"]
    params = message.get("params", {})
    if method == "initialize":
        result = {"protocolVersion":"2025-11-25","capabilities":{"tools":{}}}
    elif method == "tools/list":
        result = {"tools":[
            {"name":"pqs_editor_close","inputSchema":{"type":"object","properties":{"save":{"type":"boolean"}}}},
            {"name":"pqs_asset","inputSchema":{"type":"object"}}]}
    elif method == "tools/call":
        assert params["name"] == "pqs_editor_close"
        assert params["arguments"] == {"save": True}
        with Path("action-log").open("a", encoding="utf-8") as log:
            log.write("awaiting confirmation\n")
        limit = time.monotonic() + 55
        while not Path("confirm-action").exists() and time.monotonic() < limit:
            time.sleep(0.025)
        confirmed = Path("confirm-action").is_file()
        result = {"content":[], "isError":not confirmed,
                  "structuredContent":{"confirmed":confirmed,"save":params["arguments"]["save"]}}
    else:
        raise AssertionError(method)
    reply(message["id"], result)
"#;

fn wire_frame(link: &mut TcpStream) -> Value {
    peer_channel::read_frame(link).unwrap().unwrap()
}

fn await_action(root: &Path, count: usize) {
    let deadline = Instant::now() + Duration::from_secs(8);
    while fs::read_to_string(root.join("action-log")).map_or(0, |text| text.lines().count()) < count
    {
        assert!(
            Instant::now() < deadline,
            "provider never waited for native confirmation"
        );
        thread::sleep(Duration::from_millis(25));
    }
}

fn traffic(link: &mut TcpStream, id: u64, verb: &str, expected: &str) {
    let mut request = if verb == "ls" {
        json!({"id":id,"args":["ls","--local","--json"]})
    } else {
        json!({"id":id,"args":["send","qwen/fixture/session","--json"]})
    };
    if verb == "send" {
        request["stdin"] = json!(STANDARD.encode(br#"{"text":"normal session traffic"}"#));
    }
    peer_channel::write_frame(link, &request).unwrap();
    let answer = wire_frame(link);
    assert_eq!(answer["id"], id);
    assert_eq!(answer["code"], 0);
    let text = STANDARD.decode(answer["stdout"].as_str().unwrap()).unwrap();
    assert_eq!(String::from_utf8(text).unwrap().trim(), expected);
}

#[test]
fn project_tool_delayed_confirmation_keeps_the_shared_broker_responsive() {
    let fixture = Fixture::new();
    let python = platform::which("python").unwrap();
    let program = fixture.root.join("confirm.py");
    fs::write(&program, PROVIDER).unwrap();
    fixture.servers(json!({"pqs":{
        "root":"primary",
        "transport":{"kind":"stdio","command":python,"args":["-I","-B","-u",program]},
        "overrides":{"tools":{"pqs_editor_close":{"timeout_ms":EDITOR_RPC_MS}}}
    }}));
    let close_tool = stable_name("pqs", TOOL);
    let read_tool = stable_name("pqs", "pqs_asset");

    // The real private profile parser, scope check, and timeout RPC expose
    // enough time for the provider and retain short budgets for nearby reads.
    assert!(EDITOR_RPC_MS > EDITOR_CONFIRM_MS);
    let read = fixture
        .mcp("zerus/tool-timeout", json!({"name":read_tool}))
        .unwrap();
    assert_eq!(read["timeout_ms"], MAX_MCP_TIMEOUT_MS);
    for method in [
        "tools/list",
        "resources/read",
        "prompts/get",
        "zerus/tool-timeout",
    ] {
        let mut session = fixture.session.clone();
        if !Method::parse(method).unwrap().invokes() {
            session.conversation_id.clear();
        }
        let request = Call {
            schema: SCHEMA,
            request_id: Uuid::new_v4(),
            session,
            project: fixture.signer.wire_project(),
            operation: Operation::Mcp,
            tool: method.into(),
            arguments: json!({}),
            limits: Limits {
                timeout_ms: SIGNED_EDITOR_MS,
                max_bytes: 256,
            },
        };
        assert_eq!(request.validate(), Err(Refusal::InvalidRequest));
    }
    let local = mcp::settings(
        Path::new("hgs.exe"),
        &fixture.signer.project.id,
        json!({}),
        true,
        context::Adapter::Qwen,
    );
    assert_eq!(local["mcpServers"]["zerus_project"]["trust"], false);
    assert!(
        local["mcpServers"]["zerus_project"]["timeout"]
            .as_u64()
            .unwrap()
            >= SIGNED_EDITOR_MS + transport::REPLY_GRACE_MS + transport::LOCAL_REPLY_GRACE_MS
    );

    let mut agent = fixture.config.clone();
    let agent_root = fixture.root.parent().unwrap();
    agent.dir = agent_root.join("agent-config");
    agent.state = agent_root.join("agent-state");
    agent.selves = vec!["agent".into()];
    agent.peers.clear();
    platform::owner_only_dir(&agent.dir).unwrap();
    swarm::fixture_project(
        &agent,
        &fixture.session.machine_id.to_string(),
        &fixture.signer.project.id,
    );
    let mut grants = platform::private_open(fs::OpenOptions::new().create_new(true).write(true))
        .open(agent.dir.join(CONFIG_FILE))
        .unwrap();
    serde_json::to_writer(
        &mut grants,
        &json!({"schema":SCHEMA,"outbound":[{
            "peer_alias":"executor","peer_machine_id":fixture.signer.peer_machine_id,
            "project":fixture.signer.wire_project(),"key":fixture.signer.key,"managed":true
        }]}),
    )
    .unwrap();
    drop(grants);

    let commands = fixture.root.join("session-fixture.cmd");
    fs::write(&commands, b"@echo off\r\nif \"%~1\"==\"ls\" echo fixture status\r\nif \"%~1\"==\"send\" echo fixture delivery\r\n").unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let caller = |request_id| Call {
        schema: SCHEMA,
        request_id,
        session: fixture.session.clone(),
        project: fixture.signer.wire_project(),
        operation: Operation::Mcp,
        tool: "tools/call".into(),
        arguments: json!({"name":close_tool,"arguments":{"save":true}}),
        limits: Limits {
            timeout_ms: MAX_MCP_TIMEOUT_MS,
            max_bytes: MAX_MCP_RESULT,
        },
    };
    let submit = |call: Call| {
        mcp::dispatch(call, &fixture.signer, |call| {
            transport::connect_with_proof(&agent, call, &fixture.signer, || Ok(()))
        })
    };

    thread::scope(|scope| {
        let agent_config = agent.clone();
        let peer = scope.spawn(move || {
            let (socket, _) = listener.accept().unwrap();
            peer_channel::serve_fixture(commands, agent_config, socket.try_clone().unwrap(), socket)
        });
        let mut link = TcpStream::connect(address).unwrap();
        link.set_read_timeout(Some(Duration::from_secs(8))).unwrap();
        link.set_write_timeout(Some(Duration::from_secs(8)))
            .unwrap();
        let greeting = wire_frame(&mut link);
        let (endpoint, offer) =
            channel::offer(&fixture.config, "agent", &greeting["project_tools"]).unwrap();
        let endpoint = Arc::new(endpoint);
        peer_channel::write_frame(&mut link, &offer).unwrap();

        let ready = Instant::now() + Duration::from_secs(8);
        loop {
            match peer_channel::open_project_tools(
                &agent,
                fixture.signer.peer_machine_id,
                ready.min(Instant::now() + Duration::from_millis(300)),
            ) {
                Ok(pipe) => {
                    drop(pipe);
                    break;
                }
                Err(error) => {
                    assert!(
                        Instant::now() < ready,
                        "local broker was not ready: {error}"
                    );
                    thread::sleep(Duration::from_millis(15));
                }
            }
        }

        for index in 1..=2 {
            let id = Uuid::new_v4();
            let (result, outcome) = mpsc::sync_channel(1);
            scope.spawn(move || result.send(submit(caller(id))).unwrap());
            let probe = wire_frame(&mut link);
            assert_eq!(probe["body"]["call"]["tool"], "zerus/tool-timeout");
            assert_eq!(
                probe["body"]["call"]["limits"]["timeout_ms"],
                MAX_TIMEOUT_MS
            );
            assert_eq!(
                probe["body"]["call"]["arguments"],
                json!({"name":close_tool})
            );
            let reply = endpoint.answer(probe["body"].clone()).unwrap();
            assert_eq!(reply["body"]["result"]["timeout_ms"], SIGNED_EDITOR_MS);
            if index == 1 {
                assert!(!fixture.root.join("action-log").exists());
            }
            peer_channel::write_frame(&mut link, &reply).unwrap();

            let request = wire_frame(&mut link);
            assert_eq!(request["body"]["call"]["tool"], "tools/call");
            assert_eq!(request["body"]["call"]["request_id"], json!(id));
            assert_eq!(
                request["body"]["call"]["limits"]["timeout_ms"],
                SIGNED_EDITOR_MS
            );
            let endpoint = endpoint.clone();
            let worker = scope.spawn(move || endpoint.answer(request["body"].clone()).unwrap());
            await_action(&fixture.root, index);

            if index == 1 {
                traffic(&mut link, 1, "ls", "fixture status");
                traffic(&mut link, 2, "send", "fixture delivery");
                assert!(matches!(
                    outcome.recv_timeout(Duration::from_secs(31)),
                    Err(mpsc::RecvTimeoutError::Timeout)
                ));
                traffic(&mut link, 3, "ls", "fixture status");
                assert!(matches!(outcome.try_recv(), Err(TryRecvError::Empty)));
                fs::write(fixture.root.join("confirm-action"), b"approved in fixture").unwrap();
                let reply = worker.join().unwrap();
                peer_channel::write_frame(&mut link, &reply).unwrap();
                let response = outcome
                    .recv_timeout(Duration::from_secs(8))
                    .unwrap()
                    .unwrap_or_else(|error| panic!("{}", error.reason.message()));
                assert_eq!(
                    response["result"]["structuredContent"],
                    json!({"confirmed":true,"save":true})
                );
                fs::remove_file(fixture.root.join("confirm-action")).unwrap();
            } else {
                link.shutdown(Shutdown::Both).unwrap();
                let refusal = outcome
                    .recv_timeout(Duration::from_secs(8))
                    .unwrap()
                    .err()
                    .unwrap();
                assert_eq!(refusal.reason, Refusal::OutcomeUnknown);
                assert_eq!(refusal.request_id, Some(id));
                fs::write(
                    fixture.root.join("confirm-action"),
                    b"release fixture worker",
                )
                .unwrap();
                worker.join().unwrap();
                assert_eq!(
                    fs::read_to_string(fixture.root.join("action-log"))
                        .unwrap()
                        .lines()
                        .count(),
                    2
                );
            }
        }
        peer.join().unwrap().unwrap();
    });
}
