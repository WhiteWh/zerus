//! The test process stands in for the native host: it serves the pipe, and a
//! child test process is the tool call below it.
use super::*;
use crate::host::{pipe::PipeListener, token::Identity};
use crate::state::session_graph::hosted_caller;

const CONVERSATION: &str = "session-91250d76-ca68-48b6-87f8-3a0e4400c314";
const SESSION: &str = "6a4c5887-557a-4f31-b1c8-ad0a94c3c705";
const NAME: &str = "dsh/project/hosted";
const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

struct Host {
    state: tempfile::TempDir,
    home: PathBuf,
    record: Value,
}

impl Drop for Host {
    fn drop(&mut self) {
        storage::set_test_root(None);
    }
}

/// A saved binding and, when `serve`, a host answering for it on its pipe.
fn host(serve: bool) -> Host {
    let state = tempfile::tempdir().unwrap();
    let home = state.path().join("native");
    fs::create_dir_all(&home).unwrap();
    storage::set_test_root(Some(state.path().join("state")));
    private_dir(&root()).unwrap();
    let mut record = json!({"backend":"dsh","name":NAME,"agent":"dsh","agent_home":home,
        "cwd":state.path(),"conversation_id":CONVERSATION,"run_id":"run-1","session_id":SESSION});
    let dir = host_dir(&record);
    private_dir(&dir).unwrap();
    private_dir(&shell_identity::folder(&record)).unwrap();
    save(&mut record).unwrap();
    if serve {
        let listener = PipeListener::bind(&endpoint(&dir).to_string_lossy(), &Identity::current().unwrap()).unwrap();
        std::thread::spawn(move || {
            while let Ok(stream) = listener.accept() {
                std::thread::spawn(move || respond(stream));
            }
        });
    }
    Host { state, home, record }
}

fn respond(mut stream: PipeStream) {
    let mut line = String::new();
    if BufReader::new(stream.try_clone().unwrap()).read_line(&mut line).is_err() || line.is_empty() {
        return;
    }
    let request: Value = serde_json::from_str(&line).unwrap();
    let value = match request["method"].as_str().unwrap() {
        "ping" => json!({"protocol":1,"callTokens":true}),
        "call-token" if request["params"]["token"] == TOKEN => json!({"known":true,"conversation":CONVERSATION}),
        "call-token" => json!({"known":false}),
        "rows" => {
            assert_eq!(request["params"]["sessionIds"], json!([CONVERSATION]));
            json!({"generation":"g","items":[{"sessionId":CONVERSATION,"agentAvailable":true,"running":true}]})
        }
        other => panic!("unexpected {other}"),
    };
    let _ = writeln!(stream, "{}", json!({"ok":true,"value":value}));
}

/// Runs the proof as a tool call: a child of this process with the markers.
fn call(host: &Host, token: &str, run: &str) -> String {
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "state::dsh::windows_proof::tests::tool_call", "--ignored", "--nocapture", "--test-threads=1"])
        .env("HGS_STATE_DIR", host.state.path().join("state"))
        .env("HGS_CONFIG_DIR", host.state.path().join("config"))
        .env("DSH_HOME", &host.home)
        .env("HGS_AGENT", "dsh")
        .env("HGS_SESSION", NAME)
        .env("HGS_RUN_ID", run)
        .env("HGS_SESSION_ID", SESSION)
        .env("HGS_DSH_CALL_TOKEN", token)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.lines()
        .find_map(|line| line.split_once("proof=").map(|(_, proof)| proof.to_owned()))
        .unwrap_or_else(|| panic!("{text}{}", String::from_utf8_lossy(&output.stderr)))
}

#[test]
#[ignore = "run by its host fixture"]
fn tool_call() {
    let run = std::env::var("HGS_RUN_ID").unwrap();
    match hosted_caller(NAME, &run, Some(SESSION)) {
        Ok(Some(record)) => println!("proof=host {} {} send={:?}", record["caller_proof"]["host_pid"], record["conversation_id"],
            crate::state::session_graph::hosted_proof_refusal()),
        other => println!("proof={other:?}"),
    }
}

#[test]
fn a_tool_call_is_proven_by_its_recorded_host_and_its_own_token() {
    let host = host(true);
    let me = std::process::id();
    let home = host.home.to_string_lossy().into_owned();
    assert!(call(&host, TOKEN, "run-1").contains("No live DeepSeek host is recorded"));
    record_host(&host_dir(&host.record), me).unwrap();
    assert_eq!(recorded_host(&home).unwrap().unwrap().0, me);
    assert_eq!(call(&host, TOKEN, "run-1"), format!("host {me} \"{CONVERSATION}\" send=None"));
    assert!(call(&host, &"f".repeat(64), "run-1").contains("knows no live tool call"));
    assert!(call(&host, TOKEN, "run-2").contains("Cannot verify the DeepSeek session binding"));
    // Another process with the recorded ID is no host.
    atomic(&host_dir(&host.record).join(FILE), &json!({"pid":me,"birth":"1"}).to_string()).unwrap();
    // Which refusal depends on who started this test: the walk goes above it.
    let refused = call(&host, TOKEN, "run-1");
    assert!(refused.contains("does not run under the DeepSeek host") || refused.contains("Cannot read this command's process ancestry"), "{refused}");
    atomic(&host_dir(&host.record).join(FILE), "{}").unwrap();
    assert!(call(&host, TOKEN, "run-1").contains("Cannot verify a recorded agent host"));
}

#[test]
fn an_answer_from_another_process_than_the_recorded_host_is_refused() {
    let host = host(true);
    let home = host.home.to_string_lossy().into_owned();
    let deadline = Instant::now() + Duration::from_secs(5);
    let birth = crate::platform::process_identity(std::process::id()).unwrap().birth;
    let ask = |pid, birth: &str| request(&home, (pid, birth), deadline, "ping", json!({}));
    assert!(ask(std::process::id(), &birth).is_ok());
    assert!(matches!(ask(std::process::id(), "1"), Err(Unanswered::OtherPeer)));
    assert!(matches!(ask(4, &birth), Err(Unanswered::OtherPeer)));
}

#[test]
fn a_claimed_session_is_live_only_while_its_host_serves_it() {
    let served = host(true);
    assert_eq!(claim_live(&served.record, Duration::from_secs(5)), Ok(true));
    let mut other = served.record.clone();
    other["agent_home"] = json!("C:/nobody/.dsh");
    assert_eq!(claim_live(&other, Duration::from_secs(1)), Ok(false));
}

#[test]
fn a_saved_binding_names_its_session_for_the_bridge() {
    let host = host(false);
    let file = shell_identity::folder(&host.record).join(format!("{CONVERSATION}.json"));
    let value: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    assert_eq!((value["session"].as_str(), value["run"].as_str()), (Some(NAME), Some("run-1")));
    remove(&host.record).unwrap();
    assert!(!file.exists());
}

#[test]
fn the_relay_runs_reads_only() {
    let argv = |text: &str| text.split(' ').map(str::to_owned).collect::<Vec<_>>();
    for read in ["ls", "ls --json --local", "self", "self --json", "inspect claude/p/t", "inspect claude/p/t --summary",
        "find 898d9c82-e5d7-4446-acf8-2b68634f8313", "task list --project P"] {
        assert!(relayed(&argv(read)), "{read}");
    }
    for refused in ["send claude/p/t --json", "launch claude p", "kill claude/p/t", "@peer ls", "find --all", "self --json x",
        "inspect claude/p/t --read-observation", "inspect @peer --summary", "task add --project P", "__dsh-read", ""] {
        assert!(!relayed(&argv(refused)), "{refused}");
    }
}
