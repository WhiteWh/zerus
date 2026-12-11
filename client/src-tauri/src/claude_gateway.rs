//! Local Settings port for the selected hgs. Its request contains no credential.
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::time::Duration;
use uuid::Uuid;
use zerus_client_core::{
    actions::{help_invocation, Exit, Invocation},
    default_hgs,
    run::run_limited,
};

const HELP_MARKER: &str = "claude-omniroute-profile-v1";

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Selection {
    enabled: bool,
    port: u16,
    model: String,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum ConfirmationDecision {
    Confirm { credential_reference: String },
    Revoke,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    Status,
    Set {
        expected_revision: Option<String>,
        selection: Selection,
    },
    ConfirmRoute {
        expected_revision: String,
        decision: ConfirmationDecision,
    },
    Launch {
        revision: String,
        directory: String,
        launch_id: String,
    },
}

fn exact_uuid(value: &str) -> bool {
    Uuid::parse_str(value).is_ok_and(|id| !id.is_nil() && id.to_string() == value)
}

fn call(request: Request) -> Result<Value, String> {
    let program = default_hgs();
    let Ok(Exit::Code {
        code: 0, stdout, ..
    }) = run_limited(&program, &help_invocation(), &[], 256 * 1024)
    else {
        return Err("OmniRoute settings could not read the local hgs.".into());
    };
    if !String::from_utf8_lossy(&stdout)
        .lines()
        .any(|line| line.trim() == HELP_MARKER)
    {
        return Err("Update the local hgs to use OmniRoute settings.".into());
    }
    let (words, stdin, launch_id) = match request {
        Request::Status => (vec!["status".into(), "--json".into()], None, None),
        Request::Set {
            expected_revision,
            selection,
        } => {
            let data = json!({ "expected_revision": expected_revision, "selection": selection });
            (
                vec!["set".into(), "--json".into()],
                Some(data.to_string().into_bytes()),
                None,
            )
        }
        Request::ConfirmRoute {
            expected_revision,
            decision,
        } => {
            if !exact_uuid(&expected_revision) {
                return Err("Refresh the OmniRoute settings to verify their current state.".into());
            }
            let data = json!({ "expected_revision": expected_revision, "decision": decision });
            (
                vec!["confirm-route".into(), "--json".into()],
                Some(data.to_string().into_bytes()),
                None,
            )
        }
        Request::Launch {
            revision,
            directory,
            launch_id,
        } => {
            if !exact_uuid(&launch_id)
                || !exact_uuid(&revision)
                || directory.len() > 4096
                || directory.chars().any(char::is_control)
                || !std::path::Path::new(&directory).is_absolute()
            {
                return Err("Choose an existing local folder for the test session.".into());
            }
            (
                vec![
                    "launch".into(),
                    directory,
                    "--profile-revision".into(),
                    revision,
                    "--launch-id".into(),
                    launch_id.clone(),
                ],
                None,
                Some(launch_id),
            )
        }
    };
    let mut args = vec!["account".into(), "claude-gateway".into()];
    args.extend(words);
    let invocation = Invocation {
        args,
        stdin,
        timeout: Duration::from_secs(20),
        request_id: None,
    };
    match run_limited(&program, &invocation, &[], 4096) {
        Ok(Exit::Code {
            code: 0, stdout, ..
        }) => match launch_id {
            Some(id) => Ok(json!({"launch_id": id})),
            None => serde_json::from_slice(&stdout).map_err(|_| {
                "Refresh the OmniRoute settings to verify their current state.".into()
            }),
        },
        _ if launch_id.is_some() => {
            Err("Launch was not confirmed. Check Sessions before trying again.".into())
        }
        _ => Err("Refresh the OmniRoute settings to verify their current state.".into()),
    }
}

#[tauri::command]
pub async fn claude_gateway(request: Request) -> Result<Value, String> {
    if crate::actions::blocked() {
        return Err(crate::actions::REPLAY_NEEDS_HGS.into());
    }
    tauri::async_runtime::spawn_blocking(move || call(request))
        .await
        .map_err(|_| "Refresh the OmniRoute settings to verify their current state.".to_owned())?
}
