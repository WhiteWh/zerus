use super::*;
use crate::project_tool::files::tests::Fixture;
use std::thread;
const FIXTURE: &str = r#"
import json
import os
from pathlib import Path
import sys
import time

kind, path, *args = sys.argv[1:]
if kind == "probe":
    path = Path(path)
    print(path.read_text(encoding="utf-8") if path.exists() else '{"state":"absent"}', flush=True)
elif kind == "launch":
    if args == ["fail"]:
        sys.exit(23)
    with Path("launch.log").open("a",encoding="utf-8") as file:
        file.write(str(os.getpid()) + "\n")
    if args != ["stall"]:
        time.sleep(0.4)
        Path("ready.tmp").write_text(json.dumps({"state":"ready","pid":os.getpid(),"binding":path}), encoding="utf-8")
        Path("ready.tmp").replace("ready.json")
    until = time.monotonic() + 18
    while time.monotonic() < until and not Path("stop").exists():
        time.sleep(0.025)
    Path("ready.json").unlink(missing_ok=True)
else:
    for line in sys.stdin:
        request = json.loads(line)
        if "id" not in request:
            continue
        method = request["method"]
        if method == "initialize":
            result = {"protocolVersion":"2025-11-25","capabilities":{"tools":{}}}
        elif method == "tools/list":
            result = {"tools":[{"name":name,"inputSchema":{"type":"object","properties":{"save":{"type":"boolean"}}}}
                               for name in ("close","restart")]}
        elif method == "tools/call":
            Path("save.request").write_text(json.dumps(request["params"]),encoding="utf-8")
            until = time.monotonic() + 4
            while not Path("confirmation").exists() and time.monotonic() < until:
                time.sleep(0.025)
            if Path("confirmation").exists():
                Path("stop").write_text("native confirmation accepted",encoding="utf-8")
                result = {"content":[],"structuredContent":{"saved":request["params"]["arguments"]["save"]}}
            else:
                result = {"isError":True,"content":[{"type":"text","text":"Native confirmation declined"}]}
        else:
            raise ValueError(method)
        print(json.dumps({"jsonrpc":"2.0","id":request["id"],"result":result}),flush=True)
"#;

fn tool(fixture: &Fixture, name: &str, arguments: Value) -> Decision<Value> {
    let result = fixture.mcp("tools/call", json!({"name":name,"arguments":arguments}))?;
    serde_json::from_str(
        result["result"]["content"][0]["text"]
            .as_str()
            .ok_or(Refusal::ToolUnavailable)?,
    )
    .map_err(|_| Refusal::ToolUnavailable)
}

struct App {
    fixture: Fixture,
    profile: Value,
}

impl App {
    fn new(variant: &str, startup: u64, interactive: bool) -> Self {
        let fixture = Fixture::new();
        let script = fixture.root.join("application.py");
        let binding = fixture.root.join("Fixture.project");
        fs::write(&script, FIXTURE).unwrap();
        fs::write(&binding, b"simple app fixture").unwrap();
        let python = platform::canonical(
            platform::which(if cfg!(windows) { "python" } else { "python3" }).unwrap(),
        )
        .unwrap();
        let filename = python.file_name().unwrap().to_str().unwrap();
        let mut profile = json!({"root":"primary","executable":python,
            "args":["-I","-B","-u",script,"launch",binding,variant],
            "mode":"headless","binding":"Fixture.project","process_name":filename,"startup_seconds":startup,
            "probe":{"executable":python,"timeout_ms":4500,"args":["-I","-B","-u",script,"probe",fixture.root.join("ready.json")]},
            "actions":{"close":{"server":"fixture_server","tool":"close"},"restart":{"server":"fixture_server","tool":"restart"}}
        });
        #[cfg(windows)]
        if interactive {
            profile["mode"] = json!("interactive");
            profile["desktop_sid"] = json!(crate::host::token::user_sid().unwrap());
        }
        let _ = interactive;
        let instance = Self { fixture, profile };
        instance.configure(&instance.profile);
        instance
    }

    fn configure(&self, profile: &Value) {
        let executable = &profile["executable"];
        self.fixture.capabilities_with_apps(
            json!({"fixture_server":{"root":"primary",
            "transport":{"kind":"stdio","command":executable,
                "args":["-I","-B","-u",self.fixture.root.join("application.py"),"mcp","."]}}}),
            json!({}),
            json!({"sample":profile}),
        );
    }

    fn start(&self, id: Uuid) -> Value {
        tool(
            &self.fixture,
            START,
            json!({"application":"sample","request_id":id}),
        )
        .unwrap()
    }

    fn wait(&self, launch: &Value) -> Value {
        tool(
            &self.fixture,
            WAIT,
            json!({"application":"sample","launch_id":launch,"wait_ms":8000}),
        )
        .unwrap()
    }

    fn count(&self) -> usize {
        fs::read_to_string(self.fixture.root.join("launch.log"))
            .map_or(0, |log| log.lines().count())
    }
}

impl Drop for App {
    fn drop(&mut self) {
        let _ = fs::write(self.fixture.root.join("stop"), b"fixture shutdown");
        let log = fs::read_to_string(self.fixture.root.join("launch.log")).unwrap_or_default();
        let identities: Vec<_> = log
            .lines()
            .filter_map(|pid| pid.parse::<u32>().ok())
            .filter_map(|pid| platform::process_identity(pid).map(|identity| (pid, identity.birth)))
            .collect();
        let until = Instant::now() + Duration::from_secs(2);
        while Instant::now() < until
            && identities.iter().any(|(pid, birth)| {
                platform::process_identity(*pid).is_some_and(|identity| identity.birth == *birth)
            })
        {
            thread::sleep(Duration::from_millis(25));
        }
    }
}

#[test]
fn project_tool_application_start_is_coalesced_and_close_uses_native_mcp() {
    let app = App::new("delayed", 10, false);
    let config = tool(&app.fixture, LIST, json!({})).unwrap();
    let close = config["applications"][0]["actions"]["close"]
        .as_str()
        .unwrap();
    assert!(config["applications"][0]["actions"]["restart"].is_string());
    assert_eq!(
        tool(&app.fixture, STATUS, json!({"application":"sample"})).unwrap()["status"],
        "stopped"
    );
    let id = Uuid::new_v4();
    let (first, second) = thread::scope(|scope| {
        let other = scope.spawn(|| app.start(Uuid::new_v4()));
        (app.start(id), other.join().unwrap())
    });
    assert_eq!(
        first["launch_id"], second["launch_id"],
        "{first} versus {second}"
    );
    assert!(first["launch_id"].is_string(), "{first}");
    assert_eq!(app.start(id)["launch_id"], first["launch_id"]);
    assert_eq!(app.wait(&first["launch_id"])["status"], "ready");
    let reuse = app.start(Uuid::new_v4());
    assert_eq!(reuse["status"], "ready");
    assert_eq!(reuse["reused"], true);
    assert_eq!(app.count(), 1);
    assert_eq!(app.wait(&json!(Uuid::new_v4()))["status"], "superseded");

    thread::scope(|scope| {
        let native = scope.spawn(|| {
            app.fixture
                .mcp(
                    "tools/call",
                    json!({"name":close,"arguments":{"save":true}}),
                )
                .unwrap()
        });
        let until = Instant::now() + Duration::from_secs(3);
        let request = app.fixture.root.join("save.request");
        let args: Value = loop {
            if let Ok(data) = fs::read(&request) {
                if let Ok(value) = serde_json::from_slice(&data) {
                    break value;
                }
            }
            assert!(
                Instant::now() < until,
                "registered MCP did not receive the native save argument"
            );
            thread::sleep(Duration::from_millis(20));
        };
        assert_eq!(args, json!({"name":"close","arguments":{"save":true}}));
        assert!(!app.fixture.root.join("stop").exists());
        fs::write(
            app.fixture.root.join("confirmation"),
            b"fixture owner approved",
        )
        .unwrap();
        let result = native.join().unwrap();
        assert_eq!(result["result"]["structuredContent"], json!({"saved":true}));
    });
}

#[test]
fn project_tool_application_wrong_checkout_and_timeout_never_start_twice() {
    let other = App::new("delayed", 10, false);
    let launched = other.start(Uuid::new_v4());
    assert_eq!(launched["status"], "starting", "{launched}");
    assert_eq!(other.wait(&launched["launch_id"])["status"], "ready");
    let app = App::new("stall", 1, false);
    let mut crossed = app.profile.clone();
    crossed["probe"]["args"][5] = json!(other.fixture.root.join("ready.json"));
    app.configure(&crossed);
    assert_eq!(app.start(Uuid::new_v4())["status"], "wrong_project");
    assert_eq!(app.count(), 0);
    app.configure(&app.profile);
    let launch = app.start(Uuid::new_v4());
    assert_eq!(
        app.wait(&launch["launch_id"])["status"],
        "readiness_timed_out"
    );
    assert_eq!(app.start(Uuid::new_v4())["status"], "readiness_timed_out");
    assert_eq!(app.count(), 1);
    assert_eq!(other.count(), 1);

    let broken = App::new("fail", 3, false);
    let launch = broken.start(Uuid::new_v4());
    let outcome = broken.wait(&launch["launch_id"]);
    assert_eq!(outcome["status"], "startup_failed", "{outcome}");
    assert_eq!(outcome["exit"], 23);
}

#[cfg(windows)]
#[test]
fn project_tool_application_refuses_a_different_desktop_account() {
    let app = App::new("delayed", 10, true);
    let mut denied = app.profile.clone();
    denied["desktop_sid"] = json!("S-1-5-21-1-2-3-4");
    app.configure(&denied);
    let result = app.start(Uuid::new_v4());
    assert_eq!(result["status"], "desktop_unavailable");
    assert!(result["error"]
        .as_str()
        .unwrap()
        .contains("configured desktop account"));
    assert_eq!(app.count(), 0);
}

#[cfg(windows)]
#[test]
#[ignore = "requires the current account's active Windows desktop"]
fn project_tool_application_runs_in_the_configured_interactive_desktop() {
    assert!(crate::host::token::active_desktop_session().is_some());
    let app = App::new("delayed", 10, true);
    let start = app.start(Uuid::new_v4());
    assert_eq!(start["status"], "starting", "{start}");
    assert_eq!(app.wait(&start["launch_id"])["status"], "ready");
    assert_eq!(app.start(Uuid::new_v4())["reused"], true);
    assert_eq!(app.count(), 1);
}

#[cfg(windows)]
#[test]
#[ignore = "real RunEditor.bat with a disposable editor and PQS endpoint"]
fn project_tool_sample_game_run_editor_readiness_fixture() {
    let source =
        PathBuf::from(std::env::var_os("ZERUS_TEST_UE_FIXTURE_LAUNCH").expect("SampleGame source"));
    let synthetic =
        PathBuf::from(std::env::var_os("ZERUS_TEST_UE_FIXTURE_EDITOR").expect("synthetic editor"));
    let probe = PathBuf::from(
        std::env::var_os("ZERUS_TEST_UE_FIXTURE_PQS_PROBE").expect("PQS readiness adapter"),
    );
    let engine = tempfile::tempdir().unwrap();
    let mut app = App::new("delayed", 20, true);
    fs::create_dir(app.fixture.root.join("Tools")).unwrap();
    for name in [
        "RunEditor.bat",
        "SampleGame.uproject",
        "Tools/ResolveEnginePath.ps1",
    ] {
        fs::copy(source.join(name), app.fixture.root.join(name)).unwrap();
    }
    let bin = engine.path().join("Engine/Binaries/Win64");
    fs::create_dir_all(&bin).unwrap();
    fs::copy(synthetic, bin.join("UnrealEditor.exe")).unwrap();
    let python = app.profile["executable"].clone();
    let fixture_script = app.fixture.root.join("application.py");
    let profile = json!({"root":"primary","script":"RunEditor.bat","binding":"SampleGame.uproject",
        "mode":"interactive","desktop_sid":crate::host::token::user_sid().unwrap(),
        "process_name":"UnrealEditor.exe","startup_seconds":20,
        "env":{"SAMPLE_GAME_UE_ENGINE_DIR":engine.path()},
        "probe":{"executable":python,"args":["-I","-B","-u",probe,
             "--project-file",app.fixture.root.join("SampleGame.uproject"),
             "--live-registry",app.fixture.root.join("live.json")]},
    });
    app.fixture.capabilities_with_apps(
        json!({"fixture_server":{"root":"primary",
        "transport":{"kind":"stdio","command":python,
          "args":["-I","-B","-u",fixture_script,"mcp","."]}}}),
        json!({}),
        json!({"sample":profile}),
    );
    app.profile = profile;
    let first = app.start(Uuid::new_v4());
    assert_eq!(first["status"], "starting", "{first}");
    let ready = tool(
        &app.fixture,
        WAIT,
        json!({"application":"sample","launch_id":first["launch_id"],"wait_ms":8000}),
    )
    .unwrap();
    assert_eq!(ready["status"], "ready", "{ready}");
    let again = app.start(Uuid::new_v4());
    assert_eq!(again["launch_id"], first["launch_id"]);
    assert_eq!(again["reused"], true);
    assert_eq!(app.count(), 1);
}
