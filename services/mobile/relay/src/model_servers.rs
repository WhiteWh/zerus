//! WhiteWh fork: a computer's model servers from the phone (`hgs model-server`).
//! Computer-scoped: the overview of every server and its models, starting a
//! model detached and reading that start's outcome, and stopping a model.
//! Native hgs owns the servers, their commands and every receipt.
use crate::error::{Error, Result};
use serde_json::Value;

pub const OPERATIONS: &[&str] = &[
    "model_servers",
    "model_server_up",
    "model_server_up_result",
    "model_server_down",
];
pub const READS: &[&str] = &["model_servers", "model_server_up_result"];
pub const READ_SQL: &str = "('model_servers','model_server_up_result')";
/// A finished read is kept this long (seconds): the phone reads it at once
/// and asks again for a fresh one.
pub const READ_RETENTION: f64 = 120.0;

/// A server name as hgs accepts it: letters, digits and `-_.`, at most 64,
/// not starting with `-` or `.`.
pub fn valid_server(name: &str) -> bool {
    !name.is_empty()
        && name.chars().count() <= 64
        && !name.starts_with(['-', '.'])
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
}

/// A model name as hgs accepts it: letters, digits and `-_.:/@+`, at most
/// 200, without a leading `-`.
pub fn valid_model(name: &str) -> bool {
    !name.is_empty()
        && name.chars().count() <= 200
        && !name.starts_with('-')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_.:/@+".contains(c))
}

pub fn validate(operation: &str, payload: &Value, id: &str) -> Result<()> {
    let p = payload.as_object().ok_or(Error::BAD)?;
    match operation {
        "model_servers" if p.is_empty() => Ok(()),
        "model_server_up_result" => {
            if p.len() != 1 {
                return Err(Error::BAD);
            }
            crate::protocol::uuid(&payload["run_id"], false)?;
            Ok(())
        }
        "model_server_up" | "model_server_down" => {
            if p.len() != 3 || payload["request_id"] != id {
                return Err(Error::BAD);
            }
            crate::protocol::uuid(&payload["request_id"], false)?;
            let server = payload["server"].as_str().ok_or(Error::BAD)?;
            let model = payload["model"].as_str().ok_or(Error::BAD)?;
            if !valid_server(server) || !valid_model(model) {
                return Err(Error::BAD);
            }
            Ok(())
        }
        _ => Err(Error::BAD),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const ID: &str = "0b8f4c2e-6b1a-4c55-9a0e-3d6f1e2a7b90";

    #[test]
    fn only_bounded_names_and_the_request_s_own_identity_pass() {
        assert!(validate("model_servers", &json!({}), ID).is_ok());
        assert!(validate("model_servers", &json!({"x": 1}), ID).is_err());
        assert!(validate("model_server_up_result", &json!({"run_id": ID}), ID).is_ok());
        assert!(validate("model_server_up_result", &json!({"run_id": "nope"}), ID).is_err());
        let up = json!({"request_id": ID, "server": "lab", "model": "coder-a:q4"});
        assert!(validate("model_server_up", &up, ID).is_ok());
        assert!(validate("model_server_down", &up, ID).is_ok());
        let other = "1b8f4c2e-6b1a-4c55-9a0e-3d6f1e2a7b90";
        assert!(validate("model_server_up", &up, other).is_err(), "another request's identity");
        for (server, model) in [("-lab", "m"), ("la b", "m"), ("lab", "-m"), ("lab", "a b"), ("lab", "")] {
            let bad = json!({"request_id": ID, "server": server, "model": model});
            assert!(validate("model_server_up", &bad, ID).is_err(), "{server} {model}");
        }
        assert!(validate("model_server_up", &json!({"request_id": ID, "server": "lab", "model": "m", "x": 1}), ID).is_err());
        assert!(validate("launch", &json!({}), ID).is_err());
    }
}
