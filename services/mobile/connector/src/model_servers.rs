//! WhiteWh fork: a computer's model servers from the phone. The overview of
//! every server and its models, a detached start of one model, that start's
//! outcome and a model's stop all run `hgs model-server`, which owns the
//! servers, their commands and every receipt. Keys and command templates never
//! leave the computer.
use crate::native::Call;
use serde_json::{json, Value};

pub const HELP_MARKER: &str =
    "Mobile model servers ABI: model-servers-v1 (model-server overview --json)";
pub const UNAVAILABLE: &str = "native model servers ABI is unavailable";
pub const INVALID: &str = "native model server answer is invalid";
pub const MAX_BYTES: usize = 192 * 1024;

pub fn validate(operation: &str, payload: &Value, request_id: &str) -> Result<(), String> {
    zerus_relay::model_servers::validate(operation, payload, request_id)
        .map_err(|_| "invalid model server fields".to_owned())
}

/// The native call of an operation; `payload` was validated.
pub fn call(operation: &str, payload: &Value) -> Call {
    let text = |key: &str| payload[key].as_str().expect("validated").to_owned();
    let (argv, timeout): (Vec<String>, f64) = match operation {
        // Each server's status has its own bound (a status command 30 s, an
        // API read 15 s); they run at the same time.
        "model_servers" => (vec!["model-server".into(), "overview".into(), "--json".into()], 45.0),
        "model_server_up_result" => (
            vec!["model-server".into(), "up-result".into(), text("run_id"), "--json".into()],
            10.0,
        ),
        // Detached: hgs starts the up command as its own run and answers at once.
        "model_server_up" => (
            vec!["model-server".into(), "up".into(), text("server"), text("model"), "--detach".into()],
            30.0,
        ),
        // The phone asked the person first; down runs the server's command.
        "model_server_down" => (
            vec!["model-server".into(), "down".into(), text("server"), text("model"), "--yes".into()],
            120.0,
        ),
        _ => unreachable!("validated"),
    };
    let mut call = Call::new(argv).timeout(timeout).failure_json();
    call.max_output_bytes = Some(MAX_BYTES);
    call
}

/// The phone's result: hgs's answer, or its refusal as an error.
pub fn project(operation: &str, answer: Value) -> Result<Value, String> {
    if !answer.is_object() {
        return Err(INVALID.into());
    }
    if answer.get("ok") == Some(&Value::Bool(false)) {
        let detail = answer["detail"].as_str().unwrap_or_default();
        let kind = answer["error"].as_str().unwrap_or("refused");
        let text: String = if detail.is_empty() {
            kind.to_owned()
        } else {
            format!("{kind}: {detail}")
        };
        return Err(text.chars().take(500).collect());
    }
    match operation {
        "model_servers" if answer["servers"].is_array() => Ok(answer),
        "model_server_up" if answer["status"].is_string() => Ok(json!({
            "status": answer["status"], "server": answer["server"], "model": answer["model"],
            "run_id": answer["request_id"], "timeout_minutes": answer["timeout_minutes"],
            "exit": answer["exit"]})),
        "model_server_up_result" if answer["status"].is_string() => Ok(answer),
        "model_server_down" if answer["status"].is_string() => Ok(answer),
        _ => Err(INVALID.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calls_are_hgs_model_server_argv_and_refusals_keep_their_reason() {
        let up = json!({"request_id": "x", "server": "lab", "model": "coder:q4"});
        assert_eq!(
            call("model_server_up", &up).argv,
            ["model-server", "up", "lab", "coder:q4", "--detach"]
        );
        assert_eq!(
            call("model_server_down", &up).argv,
            ["model-server", "down", "lab", "coder:q4", "--yes"]
        );
        assert_eq!(call("model_servers", &json!({})).argv, ["model-server", "overview", "--json"]);
        let refused = json!({"status": "error", "ok": false, "error": "refused", "detail": "lab has no up command"});
        assert_eq!(
            project("model_server_up", refused).unwrap_err(),
            "refused: lab has no up command"
        );
        let started = json!({"status": "started", "server": "lab", "model": "m", "request_id": "r", "timeout_minutes": 30});
        assert_eq!(project("model_server_up", started).unwrap()["run_id"], "r");
        assert!(project("model_servers", json!({"servers": []})).is_ok());
        assert!(project("model_servers", json!([])).is_err());
    }
}
