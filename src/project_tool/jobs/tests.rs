use super::*;
use crate::project_tool::files::tests::Fixture;

fn tool(fixture: &Fixture, name: &str, args: Value) -> Decision<Value> {
    let response = fixture.mcp("tools/call", json!({"name":name,"arguments":args}))?;
    let text = response["result"]["content"][0]["text"]
        .as_str()
        .ok_or(Refusal::ToolUnavailable)?;
    serde_json::from_str(text).map_err(|_| Refusal::ToolUnavailable)
}

fn await_job(fixture: &Fixture, id: &Value, ready: impl Fn(&Value) -> bool) -> Value {
    let timeout = Instant::now() + Duration::from_secs(12);
    loop {
        let state = tool(fixture, STATUS, json!({"request_id":id})).unwrap();
        if ready(&state) || !matches!(state["status"].as_str(), Some("accepted" | "running")) {
            return state;
        }
        assert!(Instant::now() < timeout, "unexpected job state: {state}");
        std::thread::sleep(Duration::from_millis(40));
    }
}

#[test]
fn project_tool_worktree_job_cancellation_waits_for_the_terminal_receipt() {
    let fixture = Fixture::new();
    let mut db = ledger::open(&fixture.config.state).unwrap();
    let started = Instant::now();
    let call = ApprovedCall {
        request_id: Uuid::new_v4(),
        root: &fixture.root,
        project: &fixture.signer.project,
        workspace: Some("verified-worktree"),
        session: &fixture.session,
        managed: true,
        operation: Operation::Call,
        permitted_tools: &[],
        tool: START,
        arguments: &Value::Null,
        started,
        deadline: started + Duration::from_secs(10),
        max_bytes: 1024,
    };
    let original = &fixture.session;
    let replacement = SessionRef { run_id: "replacement-run".into(), ..original.clone() };
    let project = call.journal_project();
    let (job, _) = ledger::admit(&mut db, &call, "fixture", "digest", 60, None).unwrap();
    job.cancel(&db).unwrap();
    assert!(ledger::recover(&db, &call).unwrap().unwrap()["cancel_requested"] == true);
    assert!(!ledger::unfinished_in_worktree(&db, &project, Some(original)).unwrap());
    assert!(ledger::unfinished_in_worktree(&db, &project, Some(&replacement)).unwrap());
    assert!(!ledger::unfinished_in_worktree(&db, "file-fixture\nother-worktree", Some(&replacement)).unwrap());

    assert!(ledger::finish(&db, &job.id.to_string(), &json!({"status":"cancelled"})));
    assert!(!ledger::unfinished_in_worktree(&db, &project, Some(&replacement)).unwrap());

    let uncertain = ApprovedCall { request_id: Uuid::new_v4(), ..call };
    let (job, _) = ledger::admit(&mut db, &uncertain, "fixture", "digest", 60, None).unwrap();
    assert!(ledger::finish(&db, &job.id.to_string(), &json!({"status":"unknown"})));
    assert!(ledger::unfinished_in_worktree(&db, &project, Some(&replacement)).unwrap());
}

#[test]
fn project_tool_registered_jobs_are_scoped_durable_bounded_and_cancellable() {
    let fixture = Fixture::new();
    let script = fixture.root.join("synthetic-job.py");
    fs::write(
        &script,
        r#"
import os, sys, time
from pathlib import Path
mode, number, flag, label = sys.argv[1:]
assert Path.cwd().resolve() == Path(os.environ['FIXTURE_ROOT']).resolve()
assert (number, flag, label) == ('5', 'true', 'an argument with spaces')
print('X' * 12000, flush=True)
print('progress for ' + mode, flush=True)
if mode != 'fast':
    until = time.monotonic() + 15
    while not Path('release-' + mode).exists() and time.monotonic() < until:
        time.sleep(0.02)
Path('product.txt').write_text(mode, encoding='utf-8')
print('artifact ready', flush=True)
"#,
    )
    .unwrap();
    let python = platform::which(if cfg!(windows) { "python" } else { "python3" }).unwrap();
    fixture.capabilities(
        json!({}),
        json!({"fixture":{
            "root":"primary","executable":python,"args":["-I","-B","-u",script],
            "parameters":[
                {"name":"mode","kind":{"type":"choice","values":["fast","slow_a","slow_b"]}},
                {"name":"count","kind":{"type":"integer","min":1,"max":8}},
                {"name":"flag","kind":{"type":"boolean"}},
                {"name":"label","kind":{"type":"string"}}
            ],
            "timeout_seconds":20,"env":{"FIXTURE_ROOT":fixture.root},
            "artifacts":["product.txt"]
        }}),
    );
    let listing = fixture.mcp("tools/list", json!({})).unwrap();
    assert!(listing["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| tool["name"] == START && tool["annotations"]["readOnlyHint"] == false));
    let list = tool(&fixture, LIST, json!({})).unwrap();
    assert_eq!(
        list["jobs"][0]["args_schema"]["properties"]["count"]["type"],
        "integer"
    );
    assert_eq!(list["jobs"][0]["root"], "primary");

    let request = |id: Uuid, mode: &str| {
        json!({"job":"fixture","request_id":id,"args":{
            "mode":mode,"count":5,"flag":true,"label":"an argument with spaces"
        }})
    };
    let mut invalid = request(Uuid::new_v4(), "fast");
    invalid["args"]["count"] = json!("5");
    assert_eq!(tool(&fixture, START, invalid), Err(Refusal::InvalidRequest));
    let mut invalid = request(Uuid::new_v4(), "fast");
    invalid["root"] = json!("notes");
    assert_eq!(tool(&fixture, START, invalid), Err(Refusal::InvalidRequest));
    assert!(!fixture.root.join("product.txt").exists());

    let fast = request(Uuid::new_v4(), "fast");
    let (first, replay) = std::thread::scope(|scope| {
        let peer = scope.spawn(|| tool(&fixture, START, fast.clone()).unwrap());
        let here = tool(&fixture, START, fast.clone()).unwrap();
        (here, peer.join().unwrap())
    });
    assert_eq!(first["job_id"], replay["job_id"]);
    let completed = await_job(&fixture, &fast["request_id"], |_| false);
    assert_eq!(completed["status"], "completed", "{completed}");
    assert_eq!(completed["exit"], 0);
    assert_eq!(
        completed["artifacts"][0],
        json!({"root":"primary","path":"product.txt",
        "status":"present","size_bytes":4,"fresh":true})
    );
    let tail = completed["tail"].as_str().unwrap();
    assert!(tail.contains("artifact ready") && tail.chars().count() <= 4000);
    // The scoped job journal keeps the result after the ordinary hgs build log
    // is pruned. Repeating the accepted UUID still returns the original job.
    let local_record = fixture
        .config
        .state
        .join("builds")
        .join(format!("{}.json", first["job_id"].as_str().unwrap()));
    let until = Instant::now() + Duration::from_secs(3);
    while !local_record.exists() {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(25));
    }
    fs::remove_file(local_record).unwrap();
    assert_eq!(tool(&fixture, START, fast.clone()).unwrap(), completed);
    let mut different = fast.clone();
    different["args"]["mode"] = json!("slow_a");
    assert_eq!(
        tool(&fixture, START, different),
        Err(Refusal::DuplicateRequest)
    );

    let slow_a = request(Uuid::new_v4(), "slow_a");
    let slow_b = request(Uuid::new_v4(), "slow_b");
    let a = tool(&fixture, START, slow_a.clone()).unwrap();
    let b = tool(&fixture, START, slow_b.clone()).unwrap();
    let running = await_job(&fixture, &slow_a["request_id"], |state| {
        state["tail"]
            .as_str()
            .is_some_and(|text| text.contains("progress for slow_a"))
    });
    assert_eq!(running["status"], "running");
    assert!(running["tail"].as_str().unwrap().chars().count() <= 4000);
    let _ = await_job(&fixture, &slow_b["request_id"], |state| {
        state["tail"]
            .as_str()
            .is_some_and(|text| text.contains("progress for slow_b"))
    });
    let denied = fixture.mcp_as(
        "tools/call",
        json!({"name":CANCEL,"arguments":{"job_id":b["job_id"]}}),
        true,
        false,
        MAX_MCP_RESULT,
    );
    assert_eq!(denied, Err(Refusal::ToolNotGranted));
    assert_eq!(
        tool(&fixture, CANCEL, json!({"job_id":a["job_id"]})).unwrap()["cancel_requested"],
        true
    );
    let stopped = await_job(&fixture, &slow_a["request_id"], |_| false);
    assert_eq!(stopped["status"], "cancelled", "{stopped}");
    assert_eq!(
        tool(&fixture, STATUS, json!({"job_id":b["job_id"]})).unwrap()["status"],
        "running"
    );
    fs::write(fixture.root.join("release-slow_b"), b"finish").unwrap();
    let b_done = await_job(&fixture, &slow_b["request_id"], |_| false);
    assert_eq!(b_done["status"], "completed", "{b_done}");
    assert_eq!(
        fs::read(fixture.root.join("product.txt")).unwrap(),
        b"slow_b"
    );
    // Model a broker that durably accepted the request and disappeared before
    // the worker could establish an outcome. The next call must not launch it.
    let orphan_id = Uuid::new_v4();
    let orphan = request(orphan_id, "fast");
    let input: Start = serde_json::from_value(orphan.clone()).unwrap();
    let accepted = Instant::now();
    let call = ApprovedCall {
        request_id: orphan_id,
        root: &fixture.root,
        project: &fixture.signer.project,
        workspace: None,
        session: &fixture.session,
        managed: true,
        operation: Operation::Call,
        permitted_tools: &[],
        tool: START,
        arguments: &orphan,
        started: accepted,
        deadline: accepted + Duration::from_secs(5),
        max_bytes: MAX_RESULT,
    };
    let mut db = ledger::open(&fixture.config.state).unwrap();
    let (original, first) = ledger::admit(&mut db, &call, &input.job, &input.digest(), 20, None).unwrap();
    assert!(first);
    db.execute(
        "UPDATE project_jobs SET accepted=accepted-31 WHERE id=?1",
        [original.id.to_string()],
    )
    .unwrap();
    drop(db);
    let repeated = tool(&fixture, START, orphan.clone()).unwrap();
    assert_eq!(repeated["job_id"], json!(original.id));
    assert_eq!(repeated["status"], "unknown");
    assert!(!fixture
        .config
        .state
        .join("builds")
        .join(format!("{}.running.json", original.id))
        .exists());
    // Simulate a status read whose scoped row predates the worker's final
    // commit and exit. A stale view may not hide the established result.
    let db = ledger::open(&fixture.config.state).unwrap();
    let stale = ledger::owned(&db, &call, original.id, false)
        .unwrap()
        .unwrap();
    assert!(ledger::finish(
        &db,
        &original.id.to_string(),
        &json!({"status":"completed","exit":0})
    ));
    assert_eq!(stale.status(&db).unwrap()["status"], "completed");
}

#[cfg(windows)]
#[test]
#[ignore = "requires the local SampleGame recipe source; builds against a disposable synthetic engine"]
fn project_tool_qualifies_the_sample_game_batch_recipe() {
    let source =
        PathBuf::from(std::env::var_os("ZERUS_TEST_UE_FIXTURE_RECIPE").expect("SampleGame source"));
    let fixture = Fixture::new();
    let dir = fixture.root.join("Tools");
    fs::create_dir(&dir).unwrap();
    for path in [
        "BuildEditorNoPause.bat",
        "SampleGame.uproject",
        "Tools/ResolveEnginePath.ps1",
    ] {
        fs::copy(source.join(path), fixture.root.join(path)).unwrap();
    }
    let engine = tempfile::tempdir().unwrap();
    let batches = engine.path().join("Engine/Build/BatchFiles");
    fs::create_dir_all(&batches).unwrap();
    fs::create_dir_all(fixture.root.join("Binaries/Win64")).unwrap();
    fs::write(
        batches.join("Build.bat"),
        r#"@echo off
if /I not "%CD%"=="%FIXTURE_ROOT%" exit /b 81
if not "%~1"=="SampleGameEditor" exit /b 82
if not "%~2"=="Win64" exit /b 83
if not "%~3"=="Development" exit /b 84
if /I not "%~4"=="-Project" exit /b 86
if /I not "%~5"=="%FIXTURE_ROOT%\SampleGame.uproject" exit /b 87
if /I not "%~6"=="-WaitMutex" exit /b 85
if /I not "%~7"=="-FromMsBuild" exit /b 85
if "%FIXTURE_FAILURE%"=="1" (
    echo UnrealEditor-SampleGame.dll is locked by the synthetic editor 1>&2
    exit /b 37
)
echo synthetic compiled artifact>Binaries\Win64\UnrealEditor-SampleGame.dll
exit /b 0
"#,
    )
    .unwrap();
    let profile = |fail| {
        json!({"sample_game_build":{
            "root":"primary","script":"BuildEditorNoPause.bat","timeout_seconds":30,
            "env":{"SAMPLE_GAME_UE_ENGINE_DIR":engine.path(),"FIXTURE_ROOT":fixture.root,"FIXTURE_FAILURE":fail},
            "artifacts":["Binaries/Win64/UnrealEditor-SampleGame.dll"]
        }})
    };
    for fail in ["0", "1"] {
        fixture.capabilities(json!({}), profile(fail));
        let receipt = json!(Uuid::new_v4());
        let _ = tool(
            &fixture,
            START,
            json!({"job":"sample_game_build","request_id":receipt,"args":{}}),
        )
        .unwrap();
        let done = await_job(&fixture, &receipt, |_| false);
        if fail == "0" {
            assert_eq!(done["status"], "completed", "{done}");
            assert_eq!(done["exit"], 0);
            assert_eq!(done["ready"], true);
            assert_eq!(
                done["artifacts"][0]["path"],
                "Binaries/Win64/UnrealEditor-SampleGame.dll"
            );
            assert_eq!(done["artifacts"][0]["fresh"], true);
        } else {
            assert_eq!(done["status"], "failed", "{done}");
            assert_eq!(done["exit"], 37, "{done}");
            assert_eq!(done["ready"], false);
            assert_eq!(done["artifacts"], json!([]));
            assert!(done["tail"]
                .as_str()
                .unwrap()
                .contains("locked by the synthetic editor"));
        }
    }
}

#[test]
fn project_tool_python_jobs_distinguish_registered_script_and_inline_source() {
    let fixture = Fixture::new();
    let python = platform::which(if cfg!(windows) { "python" } else { "python3" }).unwrap();
    fs::create_dir(fixture.root.join("scripts")).unwrap();
    fs::write(
        fixture.root.join("scripts/report.py"),
        r#"
from pathlib import Path
import sys
assert sys.argv[1:] == ["owner argument", "verified script"]
Path("registered-output.txt").write_text(sys.argv[2], encoding="utf-8")
"#,
    )
    .unwrap();
    fixture.capabilities(json!({}),json!({
        "registered_python":{"root":"primary","python":{"mode":"script","interpreter":python,"script":"scripts/report.py"},
            "args":["owner argument"],"parameters":[{"name":"label","kind":{"type":"choice","values":["verified script"]}}],
            "timeout_seconds":10,"artifacts":["registered-output.txt"]},
        "inline_python":{"root":"primary","python":{"mode":"inline","interpreter":python,"max_source_bytes":40000},
            "parameters":[{"name":"label","kind":{"type":"choice","values":["verified inline"]}}],
            "timeout_seconds":10,"artifacts":["inline-output.txt"]}
    }));
    let listed = tool(&fixture, LIST, json!({})).unwrap();
    let jobs = listed["jobs"].as_array().unwrap();
    let registered = jobs
        .iter()
        .find(|entry| entry["job"] == "registered_python")
        .unwrap();
    assert_eq!(
        registered["python"],
        json!({"mode":"script","script":"scripts/report.py"})
    );
    assert!(registered["args_schema"]["properties"]
        .get("source")
        .is_none());
    let inline = jobs
        .iter()
        .find(|entry| entry["job"] == "inline_python")
        .unwrap();
    assert_eq!(
        inline["python"],
        json!({"mode":"inline","max_source_bytes":40000})
    );
    assert_eq!(
        inline["args_schema"]["properties"]["source"]["type"],
        "string"
    );
    let denied = tool(
        &fixture,
        START,
        json!({"job":"registered_python","request_id":Uuid::new_v4(),
        "args":{"label":"verified script","source":"raise AssertionError('must not execute')"}}),
    );
    assert_eq!(denied, Err(Refusal::InvalidRequest));

    let request = json!(Uuid::new_v4());
    let _ = tool(
        &fixture,
        START,
        json!({"job":"registered_python","request_id":request,
        "args":{"label":"verified script"}}),
    )
    .unwrap();
    let done = await_job(&fixture, &request, |_| false);
    assert_eq!(done["status"], "completed", "{done}");
    assert_eq!(done["artifacts"][0]["root"], "primary");
    assert_eq!(done["artifacts"][0]["path"], "registered-output.txt");
    assert_eq!(
        fs::read(fixture.root.join("registered-output.txt")).unwrap(),
        b"verified script"
    );

    let request = json!(Uuid::new_v4());
    // Source larger than a Windows command line still travels once on stdin.
    let source=format!("# {}\nimport sys\nfrom pathlib import Path\nPath('inline-output.txt').write_text(sys.argv[1],encoding='utf-8')\n",
        "x".repeat(35000));
    let command = json!({"job":"inline_python","request_id":request,
        "args":{"label":"verified inline","source":source}});
    let accepted = tool(&fixture, START, command.clone()).unwrap();
    let done = await_job(&fixture, &request, |_| false);
    assert_eq!(done["status"], "completed", "{done}");
    assert_eq!(done["artifacts"][0]["path"], "inline-output.txt");
    assert_eq!(
        fs::read(fixture.root.join("inline-output.txt")).unwrap(),
        b"verified inline"
    );
    assert_eq!(
        tool(&fixture, START, command).unwrap()["job_id"],
        accepted["job_id"]
    );
    assert_eq!(
        tool(
            &fixture,
            START,
            json!({"job":"inline_python","request_id":Uuid::new_v4(),
        "args":{"label":"verified inline","source":"x".repeat(40001)}})
        ),
        Err(Refusal::InvalidRequest)
    );
}
