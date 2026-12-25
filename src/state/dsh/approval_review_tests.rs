use super::*;

const CONVERSATION: &str = "session-91250d76-ca68-48b6-87f8-3a0e4400c314";

struct State(tempfile::TempDir);
impl Drop for State {
    fn drop(&mut self) {
        storage::set_test_root(None);
    }
}

fn state() -> State {
    let state = tempfile::tempdir().unwrap();
    storage::set_test_root(Some(state.path().join("state")));
    private_dir(&root()).unwrap();
    let mut record = json!({"backend":"dsh","name":"dsh/project/reviewed","agent":"dsh","agent_home":state.path(),
        "cwd":state.path(),"conversation_id":CONVERSATION,"run_id":"run-1","session_id":"6a4c5887-557a-4f31-b1c8-ad0a94c3c705"});
    private_dir(&shell_identity::folder(&record)).unwrap();
    save(&mut record).unwrap();
    State(state)
}

fn turn(word: &str) {
    assert_eq!(command(&[word.to_owned()]), Ok(0));
}

fn begin(run: &str, id: &str) -> Result<Value> {
    record(&root().join("approval-audit"), &json!({"op":"begin","session":"dsh/project/reviewed","conversation":CONVERSATION,"run":run,"id":id,
        "tool":"pwsh","command":"git status","reason":"look"}))
}

#[test]
fn the_check_is_off_until_a_private_exact_file_turns_it_on() {
    let _state = state();
    assert!(!enabled());
    turn("on");
    assert!(enabled());
    for other in [r#"{"version":1,"enabled":false}"#, r#"{"enabled":true}"#, r#"{"version":2,"enabled":true}"#, "{", ""] {
        storage::atomic_private(&path(), other).unwrap();
        assert!(!enabled(), "{other}");
    }
    turn("on");
    turn("off");
    assert!(!enabled());
    assert!(command(&["maybe".to_owned()]).is_err());
}

#[test]
fn an_answer_is_journaled_once_and_only_for_the_current_run_while_on() {
    let _state = state();
    let id = "0c5d3c0e-6c0b-4f86-9d7f-111111111111";
    assert_eq!(begin("run-1", id), Err("the danger check is off".into()));
    turn("on");
    assert!(begin("run-0", id).is_err());
    assert!(begin("run-1", "not-an-id").is_err());
    let entry = begin("run-1", id).unwrap();
    // The same card is never reserved, so never answered, a second time.
    assert!(begin("run-1", id).is_err());
    let finish = |status: &str| record(&root().join("approval-audit"),
        &json!({"op":"finish","id":entry["id"],"request_id":entry["request_id"],"status":status}));
    assert_eq!(finish("approved").unwrap()["status"], "approved");
    assert!(finish("cancelled").is_err());
}
