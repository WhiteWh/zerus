//! Local agent preview switches. The legacy command names and absent
//! provider argument retain the original Antigravity behavior.
use crate::screens::Screens;
use serde_json::Value;
use std::time::Duration;
use tauri::State;
use zerus_client_core::{run_limited, Exit, Invocation};

fn args(provider: &str, action: &str) -> Result<Vec<String>, String> {
    if !matches!(provider, "agy" | "qwen" | "hermes") || !matches!(action, "on" | "off" | "status")
    {
        return Err("Unknown agent preview.".into());
    }
    Ok(["preview", provider, action, "--json"]
        .map(str::to_owned)
        .to_vec())
}

fn decode_reply(code: i32, stdout: &[u8], stderr: &[u8]) -> Result<Value, String> {
    if let Ok(reply) = serde_json::from_slice::<Value>(stdout) {
        if reply.get("ok").and_then(Value::as_bool) == Some(false) {
            let refusal = reply["error"]["code"].as_str().unwrap_or_default();
            let message = reply["error"]["message"].as_str().unwrap_or_default();
            return Err(if message.is_empty() {
                format!("hgs refused: {refusal}")
            } else {
                format!("{refusal}: {message}")
            });
        }
    }
    if code != 0 {
        let text = String::from_utf8_lossy(stderr);
        let text = text.trim();
        return Err(if text.is_empty() {
            "hgs refused the preview request".into()
        } else {
            text.to_owned()
        });
    }
    serde_json::from_slice(stdout).map_err(|error| error.to_string())
}

fn preview_shape(reply: &Value, expected: Option<bool>) -> Result<Value, String> {
    let preview = reply.get("preview").and_then(Value::as_str);
    let ok = reply.get("ok").and_then(Value::as_bool) == Some(true);
    let matches_expected = match expected {
        Some(true) => preview == Some("on"),
        Some(false) => preview == Some("off"),
        None => matches!(preview, Some("on" | "off")),
    };
    if !ok || !matches_expected {
        return Err("The agent preview answer had an unexpected shape.".into());
    }
    Ok(reply.clone())
}

fn run_preview(hgs: &std::path::Path, provider: &str, action: &str) -> Result<Value, String> {
    let invocation = Invocation {
        args: args(provider, action)?,
        stdin: None,
        timeout: Duration::from_secs(15),
        request_id: None,
    };
    let exit = run_limited(hgs, &invocation, &[], zerus_client_core::reads::READ_LIMIT)
        .map_err(|too_large| format!("hgs answer passed {} bytes", too_large.cap))?;
    let (code, stdout, stderr) = match exit {
        Exit::Code {
            code,
            stdout,
            stderr,
        } => (code, stdout, stderr),
        Exit::Abnormal { stderr } => (1, Vec::new(), stderr),
        Exit::TimedOut => return Err("hgs did not answer in time".into()),
        Exit::StartFailed(message) => return Err(format!("hgs did not start: {message}")),
        Exit::WriteFailed => return Err("hgs did not take the request".into()),
    };
    decode_reply(code, &stdout, stderr.as_bytes())
}

pub(crate) fn set_preview(
    hgs: &std::path::Path,
    provider: &str,
    on: bool,
) -> Result<Value, String> {
    let reply = run_preview(hgs, provider, if on { "on" } else { "off" })?;
    preview_shape(&reply, Some(on))
}

#[tauri::command]
pub async fn agy_preview_status(provider: Option<String>) -> Result<Value, String> {
    let hgs = zerus_client_core::default_hgs();
    tauri::async_runtime::spawn_blocking(move || {
        let reply = run_preview(&hgs, provider.as_deref().unwrap_or("agy"), "status")?;
        preview_shape(&reply, None)
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn agy_preview_set(
    on: bool,
    provider: Option<String>,
    screens: State<'_, Screens>,
) -> Result<Value, String> {
    let hgs = zerus_client_core::default_hgs();
    let screens = screens.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let verified = set_preview(&hgs, provider.as_deref().unwrap_or("agy"), on)?;
        let _ = screens.accounts(true);
        Ok(verified)
    })
    .await
    .map_err(|error| error.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_known_local_preview_commands_are_admitted() {
        for p in ["agy", "qwen", "hermes"] {
            assert_eq!(args(p, "on").unwrap(), ["preview", p, "on", "--json"]);
        }
        assert!(args("@host", "on").is_err());
        assert!(args("codex", "on").is_err());
        assert!(args("agy", "--help").is_err());
    }

    #[test]
    fn shape_and_refusal_decoding_are_strict() {
        let on = json!({"ok": true, "preview": "on"});
        assert!(preview_shape(&on, Some(true)).is_ok());
        assert!(preview_shape(&on, Some(false)).is_err());
        assert!(preview_shape(&on, None).is_ok());

        let refused = br#"{"ok":false,"error":{"code":"not_allowed","message":"denied"}}"#;
        let err = decode_reply(1, refused, b"").unwrap_err();
        assert_eq!(err, "not_allowed: denied");
    }
}
