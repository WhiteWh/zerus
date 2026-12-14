use super::*;
use crate::project_tool::files::tests::Fixture;

struct Application {
    fixture: Fixture,
    definition: Value,
    native_pid: u32,
    birth: String,
    port: u16,
}

fn request(fixture: &Fixture, name: &str, arguments: Value) -> Decision<Value> {
    fixture.mcp("tools/call", json!({"name":name,"arguments":arguments}))
}

fn local_result(fixture: &Fixture, name: &str, arguments: Value) -> Value {
    let reply = request(fixture, name, arguments).unwrap();
    serde_json::from_str(reply["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
}

impl Application {
    fn new(marker: &str) -> Self {
        let fixture = Fixture::new();
        let python = platform::canonical(
            platform::which(if cfg!(windows) { "python" } else { "python3" }).unwrap(),
        )
        .unwrap();
        let source = fixture.root.join("python-app.py");
        let project = fixture.root.join("Workbench.project");
        let ready = fixture.root.join("python-ready.json");
        fs::write(&source, include_str!("python_fixture.py")).unwrap();
        fs::write(&project, b"fixture project").unwrap();
        fs::write(fixture.root.join("fixture-marker.txt"), marker).unwrap();
        #[cfg(windows)]
        let (interpreter, environment) = {
            // Give the app a unique native image while keeping the installed
            // Python runtime. Other Python tests may be starting concurrently.
            let program = fixture
                .root
                .join(format!("fixture-python-{}.exe", Uuid::new_v4()));
            fs::copy(&python, &program).unwrap();
            let home = python.parent().unwrap();
            (
                program,
                json!({"PYTHONHOME":home,"PATH":home,
                "PYTHONNOUSERSITE":"1","PYTHONSAFEPATH":"1"}),
            )
        };
        #[cfg(not(windows))]
        let (interpreter, environment) = (python.clone(), json!({}));
        let definition = json!({"root":"primary","mode":"headless","executable":interpreter,
            "args":["-B","-u",source,"launch",project],"binding":"Workbench.project",
            "process_name":interpreter.file_name().unwrap().to_str().unwrap(),
            "env":environment,"startup_seconds":15,
            "probe":{"executable":python,"timeout_ms":4500,"args":["-I","-B","-u",source,"probe",ready]}
        });
        fixture.capabilities_with_apps(json!({}), json!({}), json!({"workbench":definition}));
        let started = local_result(&fixture, "app_start", json!({"application":"workbench"}));
        assert_eq!(started["status"], "starting", "{started}");
        let status = local_result(
            &fixture,
            "app_wait_ready",
            json!({"application":"workbench","launch_id":started["launch_id"],"wait_ms":8000}),
        );
        assert_eq!(status["status"], "ready", "{status}");
        let endpoint: Value = serde_json::from_slice(&fs::read(ready).unwrap()).unwrap();
        let native_pid = endpoint["pid"].as_u64().unwrap() as u32;
        let birth = platform::process_identity(native_pid).unwrap().birth;
        let port = endpoint["port"].as_u64().unwrap() as u16;
        Self {
            fixture,
            definition,
            native_pid,
            birth,
            port,
        }
    }

    fn receipts(&self, name: &str) -> usize {
        fs::read_to_string(self.fixture.root.join(name)).map_or(0, |log| log.lines().count())
    }

    fn bind(&self, port: u16, path: &str, application: Value) {
        self.fixture.capabilities_with_apps(json!({"fixture":{
            "root":"primary","transport":{"kind":"http","url":format!("http://127.0.0.1:{port}{path}")},
            "overrides":{"tools":{"query_python":{"python_application":"workbench"}}}
        }}),json!({}),application);
    }
}

impl Drop for Application {
    fn drop(&mut self) {
        let _ = fs::write(
            self.fixture.root.join("stop-python-app"),
            b"fixture finished",
        );
        let timeout = Instant::now() + Duration::from_secs(2);
        while Instant::now() < timeout
            && platform::process_identity(self.native_pid)
                .is_some_and(|info| info.birth == self.birth)
        {
            std::thread::sleep(Duration::from_millis(25));
        }
    }
}

#[test]
fn project_tool_python_application_verifies_the_live_process_and_rejects_mismatch() {
    let target = Application::new("registered-checkout");
    let foreign = Application::new("foreign-checkout");
    let app = || json!({"workbench":target.definition});
    target.bind(target.port, "/mcp", app());
    let exposed = providers::registered_alias(
        "fixture",
        &serde_json::from_value(
            json!({"root":"primary","transport":{"kind":"http","url":"http://localhost"}}),
        )
        .unwrap(),
        "query_python",
    )
    .unwrap();
    let list = local_result(&target.fixture, "app_list", json!({}));
    assert_eq!(list["applications"][0]["python_tools"], json!([exposed]));
    let catalog = target.fixture.mcp("tools/list", json!({})).unwrap();
    let entry = catalog["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["name"] == exposed)
        .unwrap();
    assert_eq!(entry["_meta"]["zerus/python_application"], "workbench");

    let args = json!({"expression":"answer + 1"});
    let valid = request(&target.fixture, &exposed, args.clone()).unwrap();
    assert_eq!(
        valid["result"]["structuredContent"],
        json!({"marker":"registered-checkout","value":43})
    );
    assert_eq!(
        valid["result"]["_meta"]["zerus/application_verified"],
        "workbench"
    );
    assert!(valid["result"]["_meta"].get(BINDING_V1).is_none());
    assert_eq!(target.receipts("evaluated.log"), 1);

    // A foreign process can publish the same tool schema and extension.
    // The actual provider must match the proof before it evaluates anything.
    target.bind(foreign.port, "/mcp", app());
    let wrong = request(&target.fixture, &exposed, args.clone()).unwrap();
    assert_eq!(wrong["error"]["code"], -32007);
    assert_eq!(foreign.receipts("received.log"), 1);
    assert_eq!(foreign.receipts("evaluated.log"), 0);

    // A provider with no declared instance-binding contract is not invoked.
    target.bind(target.port, "/unsupported", app());
    assert_eq!(
        request(&target.fixture, &exposed, args.clone()),
        Err(Refusal::UnsupportedPeer)
    );
    assert_eq!(target.receipts("received.log"), 1);

    // The executor itself refuses a stale probe PID and a wrong checkout.
    target.bind(target.port, "/mcp", app());
    let ready = target.fixture.root.join("python-ready.json");
    let mut stale: Value = serde_json::from_slice(&fs::read(&ready).unwrap()).unwrap();
    stale["pid"] = json!(u32::MAX);
    fs::write(&ready, stale.to_string()).unwrap();
    assert_eq!(
        request(&target.fixture, &exposed, args.clone()),
        Err(Refusal::ApplicationNotReady)
    );
    fs::copy(foreign.fixture.root.join("python-ready.json"), &ready).unwrap();
    assert_eq!(
        request(&target.fixture, &exposed, args.clone()),
        Err(Refusal::WrongProject)
    );
    assert_eq!(target.receipts("received.log"), 1);
    let forged = target.fixture.mcp(
        "tools/call",
        json!({"name":exposed,"arguments":args,
        "_meta":{"zerus/application-binding":{"pid":target.native_pid}}}),
    );
    assert_eq!(forged, Err(Refusal::InvalidRequest));

    // Revoking the application leaves the provider override in force.
    target.bind(target.port, "/mcp", json!({}));
    assert_eq!(
        request(&target.fixture, &exposed, json!({})),
        Err(Refusal::ToolNotGranted)
    );
    assert_eq!(target.receipts("evaluated.log"), 1);
}
