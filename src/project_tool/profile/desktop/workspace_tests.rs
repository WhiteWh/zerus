use super::*;
use std::io::{BufRead, BufReader};

struct SharedServer(Child);

impl Drop for SharedServer {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Applications<'a>([&'a Path; 2]);

impl Drop for Applications<'_> {
    fn drop(&mut self) {
        for root in self.0 {
            let _ = fs::write(root.join("closed"), "fixture shutdown");
        }
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline
            && self.0.iter().any(|root| root.join("ready.json").exists())
        {
            std::thread::sleep(Duration::from_millis(25));
        }
    }
}

fn value(outcome: Outcome) -> Value {
    match outcome {
        Outcome::Ok { result } => result,
        Outcome::Refused { error } => panic!("project tool refused with {:?}", error.code),
    }
}

fn builtin(reply: Value) -> Value {
    serde_json::from_str(
        reply["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_else(|| panic!("missing built-in result in {reply}")),
    )
    .unwrap()
}

fn alias(server: &str, name: &str) -> String {
    format!("mcp_{}_{server}_r_{name}", server.len())
}

fn provider(server: &str, name: &str) -> Value {
    json!({"name":alias(server, name),"arguments":{}})
}

fn tool(name: &str, args: Value) -> Value {
    json!({"name":name,"arguments":args})
}

fn wait(mut read: impl FnMut() -> Value, until: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + Duration::from_secs(18);
    loop {
        let result = read();
        if until(&result) {
            return result;
        }
        assert!(
            Instant::now() < deadline,
            "fixture did not settle: {result}"
        );
        std::thread::sleep(Duration::from_millis(40));
    }
}

pub(super) fn qualify(
    fixture: &Fixture,
    temporary: &Path,
    alpha: &Path,
    beta: &Path,
    native: &impl Fn(Value) -> Decision<Value>,
    call: &mut impl FnMut(usize, &str, Value) -> Outcome,
) {
    let base = &fixture.root;
    let worktrees = [alpha, beta];
    let _applications = Applications(worktrees);
    let shared = temporary.join("shared");
    let outside = temporary.join("unshared");
    for path in [&shared, &outside] {
        fs::create_dir(path).unwrap();
        fs::write(
            path.join("same.txt"),
            path.file_name().unwrap().to_str().unwrap(),
        )
        .unwrap();
    }
    for (root, label) in [
        (base.as_path(), "Original"),
        (alpha, "Alpha"),
        (beta, "Beta"),
    ] {
        fs::write(
            root.join("workspace_fixture.py"),
            include_str!("workspace_fixture.py"),
        )
        .unwrap();
        fs::write(root.join("Fixture.project"), label).unwrap();
        fs::write(root.join("QWEN.md"), format!("{label} instructions")).unwrap();
        let skills = root.join(".qwen/skills/sample");
        fs::create_dir_all(&skills).unwrap();
        fs::write(skills.join("SKILL.md"), format!("{label} skill")).unwrap();
        let data = root.join("data");
        fs::create_dir(&data).unwrap();
        fs::write(data.join("same.txt"), format!("Data {label}")).unwrap();
    }
    let python = platform::canonical(platform::which("python").unwrap()).unwrap();
    let application = application_python(fixture, &python);
    let process_name = application.file_name().and_then(|name| name.to_str()).unwrap();
    let script = base.join("workspace_fixture.py");
    let specimen = base.join("specimen.txt");
    let mut shared_server = SharedServer(
        Command::new(&python)
            .args(["-I", "-B", "-u"])
            .arg(&script)
            .arg("shared")
            .current_dir(&shared)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut line = String::new();
    use std::io::BufRead;
    std::io::BufReader::new(shared_server.0.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let shared_url = line.trim();
    assert!(providers::valid_http(shared_url, &BTreeMap::new()));
    let external = |root: &str| json!({"root":root,"transport":{"kind":"http","url":shared_url}});
    let mut editor_api = external("primary");
    editor_api["overrides"] = json!({"tools":{"python_scan":{"python_application":"editor"}}});
    let readonly = json!({"read":true});
    let profile = json!({
        "project_id":fixture.signer.project.id,"checkout":base,"primary_root":base,
        "extra_roots":{"data":base.join("data"),"shared":shared,"outside":outside,"sibling":beta},
        "file_access":{"primary":readonly,"data":readonly,"shared":readonly,"outside":readonly,"sibling":readonly},
        "mcp":{
            "stdio":{"root":"primary","transport":{"kind":"stdio","command":python,
                "args":["-I","-B","-u",script,"stdio",specimen]}},
            "semantic":{"root":"primary","adapter":"socraticode","transport":{"kind":"stdio","command":python,
                "args":["-I","-B","-u",script,"semantic"]}},
            "shared":external("shared"),"static_route":external("primary"),"editor_api":editor_api,
        },
        "cli":{
            "assemble":{"root":"primary","executable":python,"args":["-I","-B","-u",script,"job",specimen,"assembly.txt"],
                "env":{"FIXTURE_ROOT":base},"artifacts":["assembly.txt"]},
            "python":{"root":"primary","python":{"mode":"script","interpreter":python,"script":"workspace_fixture.py"},
                "args":["job",specimen,"python.txt"],"env":{"FIXTURE_ROOT":base},"artifacts":["python.txt"]},
            "inline":{"root":"primary","python":{"mode":"inline","interpreter":python},"artifacts":["inline.txt"]},
            "unavailable":{"root":"outside","executable":python,"args":["-V"]},
        },
        "applications":{"editor":{"root":"primary","executable":application,"mode":"headless",
            "binding":"Fixture.project","process_name":process_name,"startup_seconds":15,
            "args":["-I","-B","-u",script,"app",base.join("Fixture.project")],
            "probe":{"executable":python,"args":["-I","-B","-u",script,"probe",base.join("ready.json")]},
            "actions":{"close":{"server":"editor_api","tool":"close"}}}},
        "workspace":{
            "shared_roots":["shared","sibling"],
            "http":{"shared":{"mode":"shared"},"static_route":{"mode":"checkout","routes":{(alpha.to_str().unwrap()):shared_url}},
                    "editor_api":{"mode":"checkout","application":"editor"}}
        }
    });
    let review = native(json!({"operation":"review_import","profile":profile})).unwrap();
    let mut stored = native(
        json!({"operation":"import","revision":review["expected_revision"],"profile":profile}),
    )
    .unwrap();
    let flat: Value = serde_json::from_slice(
        &fs::read(
            fixture
                .config
                .dir
                .join(filename(&fixture.signer.project.id, "json")),
        )
        .unwrap(),
    )
    .unwrap();
    assert!(flat["profile"].get("workspace").is_none());
    assert_eq!(stored["grants"].as_array().unwrap().len(), 3);

    for (index, name) in [(1, "Alpha"), (2, "Beta")] {
        let instructions = builtin(value(call(
            index,
            "tools/call",
            tool("project_instructions", json!({})),
        )));
        assert_eq!(instructions["text"], format!("{name} instructions"));
        let context = builtin(value(call(
            index,
            "tools/call",
            tool("project_context", json!({})),
        )));
        assert!(context["skills"]
            .as_array()
            .unwrap()
            .iter()
            .any(|skill| skill["path"] == ".qwen/skills"));
        let results = [
            (
                "file_read",
                json!({"root":"primary","path":".qwen/skills/sample/SKILL.md"}),
                format!("{name} skill"),
            ),
            (
                "file_search",
                json!({"root":"data","path":".","query":name}),
                format!("Data {name}"),
            ),
            (
                "file_read",
                json!({"root":"shared","path":"same.txt"}),
                "shared".into(),
            ),
        ];
        for (tool_name, args, expected) in results {
            let result = builtin(value(call(index, "tools/call", tool(tool_name, args))));
            assert!(result.to_string().contains(&expected), "{result}");
        }
        for root in ["outside", "sibling"] {
            assert!(matches!(
                call(
                    index,
                    "tools/call",
                    tool("file_read", json!({"root":root,"path":"same.txt"}))
                ),
                Outcome::Refused { .. }
            ));
        }
        let identified = value(call(index, "tools/call", provider("stdio", "identify")));
        assert_eq!(
            identified["result"]["structuredContent"]["label"],
            format!("{name} checkout")
        );
        let common = value(call(index, "tools/call", provider("shared", "identify")));
        assert_eq!(
            common["result"]["structuredContent"]["label"],
            "Shared service"
        );
    }
    let original = value(call(0, "tools/call", provider("static_route", "identify")));
    assert_eq!(
        original["result"]["structuredContent"]["label"],
        "Shared service"
    );
    let static_route = value(call(1, "tools/call", provider("static_route", "identify")));
    assert_eq!(
        static_route["result"]["structuredContent"]["label"],
        "Shared service"
    );
    let missing = value(call(2, "tools/call", provider("static_route", "identify")));
    assert_eq!(missing["error"]["data"]["registration"], "static_route");

    let mut indexes = Vec::new();
    for index in [1, 2] {
        let semantic = value(call(
            index,
            "tools/call",
            tool(
                &alias("semantic", "codebase_search"),
                json!({"query":"fixture"}),
            ),
        ));
        assert_eq!(
            semantic["result"]["_meta"]["zerus/locations"][0]["path"],
            "specimen.txt"
        );
        assert_eq!(
            semantic["result"]["structuredContent"]["label"],
            if index == 1 {
                "Alpha checkout"
            } else {
                "Beta checkout"
            }
        );
        indexes.push(
            semantic["result"]["structuredContent"]["index"]
                .as_str()
                .unwrap()
                .to_owned(),
        );
    }
    assert_ne!(indexes[0], indexes[1]);

    let mut jobs = Vec::new();
    for (index, name) in [(1, "Alpha"), (2, "Beta")] {
        for (recipe, artifact) in [("assemble", "assembly.txt"), ("python", "python.txt")] {
            let request = Uuid::new_v4();
            let job = builtin(value(call(
                index,
                "tools/call",
                tool(
                    "job_start",
                    json!({"job":recipe,"request_id":request,"args":{}}),
                ),
            )));
            assert!(job["job_id"].is_string(), "{job}");
            let result = wait(
                || {
                    builtin(value(call(
                        index,
                        "tools/call",
                        tool("job_status", json!({"request_id":request})),
                    )))
                },
                |status| status["status"] == "completed",
            );
            assert_eq!(result["exit"], 0, "{result}");
            assert_eq!(result["artifacts"][0]["path"], artifact);
            assert!(result["tail"]
                .as_str()
                .unwrap()
                .contains(&format!("Artifact from {name} checkout")));
            assert_eq!(
                fs::read_to_string(worktrees[index - 1].join(artifact)).unwrap(),
                format!("{name} checkout")
            );
            jobs.push(job["job_id"].clone());
        }
    }
    assert_ne!(jobs[0], jobs[2]);
    assert!(matches!(
        call(
            2,
            "tools/call",
            tool("job_status", json!({"job_id":jobs[0]}))
        ),
        Outcome::Refused { .. }
    ));
    assert!(!base.join("assembly.txt").exists() && !base.join("python.txt").exists());
    let inline = |id| {
        tool(
            "job_start",
            json!({
                "job":"inline","request_id":id,
                "args":{"source":"from pathlib import Path\nPath('inline.txt').write_text(Path('specimen.txt').read_text())\n"},
            }),
        )
    };
    for index in [1, 2] {
        let refused = builtin(value(call(index, "tools/call", inline(Uuid::new_v4()))));
        assert_eq!(refused["job"], "inline");
        assert_eq!(refused["code"], "inline_python_worktree");
        assert!(!worktrees[index - 1].join("inline.txt").exists());
    }
    assert!(!base.join("inline.txt").exists());
    let id = Uuid::new_v4();
    builtin(value(call(0, "tools/call", inline(id))));
    wait(
        || {
            builtin(value(call(
                0,
                "tools/call",
                tool("job_status", json!({"request_id":id})),
            )))
        },
        |status| status["status"] == "completed",
    );
    assert_eq!(
        fs::read_to_string(base.join("inline.txt")).unwrap(),
        "Original checkout"
    );

    let start = tool("app_start", json!({"application":"editor"}));
    let first = builtin(value(call(1, "tools/call", start.clone())));
    let second = builtin(value(call(2, "tools/call", start)));
    assert_ne!(first["launch_id"], second["launch_id"]);
    let status = tool("app_status", json!({"application":"editor"}));
    for index in [1, 2] {
        wait(
            || builtin(value(call(index, "tools/call", status.clone()))),
            |state| state["ready"] == true,
        );
    }
    let wrong_launch = builtin(value(call(
        2,
        "tools/call",
        tool(
            "app_status",
            json!({
                "application":"editor","launch_id":first["launch_id"]
            }),
        ),
    )));
    assert_eq!(wrong_launch["status"], "superseded");
    for (index, label) in [(1, "Alpha checkout"), (2, "Beta checkout")] {
        let result = value(call(
            index,
            "tools/call",
            provider("editor_api", "identify"),
        ));
        assert_eq!(result["result"]["structuredContent"]["label"], label);
        let python = value(call(
            index,
            "tools/call",
            provider("editor_api", "python_scan"),
        ));
        assert_eq!(python["result"]["structuredContent"]["label"], label);
        assert_eq!(
            python["result"]["_meta"]["zerus/application_verified"],
            "editor"
        );
    }

    let alpha_ready = fs::read(alpha.join("ready.json")).unwrap();
    let beta_ready = fs::read(beta.join("ready.json")).unwrap();
    fs::write(alpha.join("ready.json"), &beta_ready).unwrap();
    let wrong = builtin(value(call(1, "tools/call", status.clone())));
    assert_eq!(wrong["status"], "wrong_project");
    let wrong = value(call(1, "tools/call", provider("editor_api", "identify")));
    assert_eq!(wrong["error"]["data"]["registration"], "editor_api");
    let endpoint: Value = serde_json::from_slice(&beta_ready).unwrap();
    let mut crossed: Value = serde_json::from_slice(&alpha_ready).unwrap();
    crossed["endpoint"] = endpoint["endpoint"].clone();
    fs::write(alpha.join("ready.json"), serde_json::to_vec(&crossed).unwrap()).unwrap();
    let wrong = builtin(value(call(1, "tools/call", status.clone())));
    assert_eq!(wrong["ready"], false);
    let wrong = value(call(1, "tools/call", provider("editor_api", "identify")));
    assert_eq!(wrong["error"]["data"]["registration"], "editor_api");
    fs::write(alpha.join("ready.json"), &alpha_ready).unwrap();
    let list = value(call(1, "tools/list", json!({})));
    let old_revision = &list["result"]["_meta"]["zerus/revision"];
    let configure = |revision: &Value, routes: Value| {
        native(json!({
        "operation":"set","revision":revision,"collection":"mcp","name":"editor_api",
        "definition":{"root":"primary","worktree_http":{"mode":"checkout","application":"editor","routes":routes}}
    })).unwrap()
    };
    stored = configure(
        &stored["revision"],
        json!({(alpha.to_str().unwrap()):endpoint["endpoint"]}),
    );
    let wrong = value(call(1, "tools/call", provider("editor_api", "identify")));
    assert_eq!(wrong["error"]["data"]["registration"], "editor_api");
    let refreshed = value(call(
        1,
        "tools/list",
        json!({"_meta":{"zerus/if_revision":old_revision}}),
    ));
    assert_ne!(
        refreshed["result"]["_meta"]["zerus/revision"],
        *old_revision
    );
    assert!(refreshed["result"]["_meta"]["zerus/unavailable"]
        .as_array()
        .unwrap()
        .iter()
        .any(|entry| entry == "editor_api"));
    configure(&stored["revision"], json!({}));

    fs::write(alpha.join("allow-close"), "fixture confirmation").unwrap();
    let closed = value(call(1, "tools/call", provider("editor_api", "close")));
    assert_eq!(
        closed["result"]["structuredContent"]["label"],
        "Alpha checkout"
    );
    assert!(alpha.join("closed").is_file() && !beta.join("closed").exists());
    assert_eq!(builtin(value(call(2, "tools/call", status)))["ready"], true);
    fs::write(beta.join("allow-close"), "fixture confirmation").unwrap();
    let closed = value(call(2, "tools/call", provider("editor_api", "close")));
    assert_eq!(
        closed["result"]["structuredContent"]["label"],
        "Beta checkout"
    );
    for ready in [&alpha_ready, &beta_ready] {
        let ready: Value = serde_json::from_slice(ready).unwrap();
        let pid = u32::try_from(ready["pid"].as_u64().unwrap()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while platform::process_alive(pid) {
            assert!(Instant::now() < deadline, "closed fixture application did not exit");
            std::thread::sleep(Duration::from_millis(25));
        }
    }
    // The following substitution check renames the checkout. End the fixture's
    // cached stdio sessions so their current directories no longer hold it open.
    providers::retire_fixture(&fixture.config);
    println!("two worktrees resolved files, search, instructions, skills, jobs, stdio, HTTP and independent application instances");
}
