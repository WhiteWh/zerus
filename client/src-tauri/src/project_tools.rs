//! Owner actions behind the existing Projects window. Imported profiles and
//! one-shot review intents stay in the native process.
use serde_json::{json, Value};
use std::{io::Read, path::PathBuf, sync::Mutex, time::Duration};
use tauri_plugin_dialog::DialogExt;
use uuid::Uuid;
use zerus_client_core::{run_limited, Exit, Invocation};

const LIMIT: usize = 64 * 1024;
const FAILED: &str = "The project tools backend did not confirm the request.";

type Response<T> = Result<T, Value>;

struct Review {
    token: Uuid,
    request: Value,
}

static REVIEW: Mutex<Option<Review>> = Mutex::new(None);

fn main_window(window: &tauri::Webview) -> Result<(), String> {
    if window.label() != crate::MAIN_WINDOW {
        return Err("Open Project tools from the main Projects window.".into());
    }
    if !crate::actions::actions_allowed(
        std::env::var("ZERUS_CLIENT_REPLAY").ok().as_deref(),
        std::env::var("ZERUS_CLIENT_HGS").ok().as_deref(),
    ) {
        return Err(crate::actions::REPLAY_NEEDS_HGS.into());
    }
    Ok(())
}

fn safe_refusal(stderr: &str) -> String {
    let reason = stderr.trim().strip_prefix("hgs: ").unwrap_or(stderr.trim());
    if [
        "Invalid or oversized project tool request",
        "Invalid project tool request",
        "The exact native session binding is no longer live",
        "The session and grant must select the exact project and root",
        "The agreed project tool peer could not be verified",
        "The peer does not support registered project tools",
        "This project tool is not granted",
        "The project tool is not granted",
        "The project tool connection ended with an unknown outcome",
        "Local project tool configuration or state is unavailable",
        "Project profiles require an owner terminal outside the agent",
    ]
    .contains(&reason)
    {
        reason.to_owned()
    } else if reason == "The file changed or the destination already exists" {
        "The project profile changed while you were reviewing it. Refresh it and try again.".into()
    } else {
        FAILED.into()
    }
}

fn diagnostic(operation: &str, reason: &str, field: &str) -> Value {
    json!({"operation":operation,"detail":{"reason":reason,"field":field}})
}

fn payload_limit(operation: &str, field: &str) -> Value {
    let mut error = diagnostic(operation, "request_too_large", field);
    error["detail"]["limit_bytes"] = json!(LIMIT);
    error
}

fn operation(value: &Value) -> &str {
    ["show", "create", "edit_application", "set", "remove", "pair", "cancel_pair", "review_import", "import", "review_grant",
        "worktrees", "grant", "revoke", "rule_grant"].into_iter()
        .find(|action| value["action"]["operation"] == *action)
        .unwrap_or("request")
}

fn project_refusal(stdout: &[u8], operation: &str) -> Option<Value> {
    let value: Value = serde_json::from_slice(stdout).ok()?;
    let error = &value["project_tools_error"];
    if error["operation"] != operation && error["operation"] != "request" {
        return None;
    }
    let detail = &error["detail"];
    let reason = detail["reason"].as_str()?;
    if ![
        "invalid_request", "request_too_large", "checkout_mismatch", "worktree_unverified", "socraticode_root",
        "legacy_pair_root_conflict", "binding_argument_missing", "binding_argument_mismatch",
        "pairing_expired", "pairing_verification", "pairing_scope_changed", "pairing_already_committed",
        "pairing_desktop_required",
        "wrong_project", "peer_mismatch", "unsupported_peer", "tool_not_granted", "stale_session",
        "local_unavailable", "file_unavailable", "file_conflict", "outcome_unknown",
    ].contains(&reason) {
        return None;
    }
    let field = detail["field"].as_str().filter(|name| [
        "request", "saved_profile", "action", "binding", "checkout", "project_id",
        "primary_root", "root", "definition", "transport", "disabled", "adapter",
        "overrides", "fixed_read", "executable", "script", "python", "timeout_seconds",
        "artifacts", "args", "env", "parameters", "process_name", "probe", "mode",
        "startup_seconds", "actions", "desktop_sid", "revision", "name", "peer", "session",
        "read", "write", "delete", "registrations", "path", "workspace", "shared_with_worktrees", "worktree_http",
    ].contains(name));
    let mut projected = json!({"operation":operation,"detail":{"reason":reason}});
    let public = &mut projected["detail"];
    if let Some(field) = field {
        public["field"] = json!(field);
    }
    if let Some(collection) = detail["collection"].as_str()
        .filter(|name| ["extra_roots", "file_access", "mcp", "cli", "applications"].contains(name))
    {
        public["collection"] = json!(collection);
        if let Some(name) = detail["registration"].as_str().filter(|name| !name.is_empty()
            && name.len() <= 64 && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b)))
        {
            public["registration"] = json!(name);
        }
    }
    if reason == "request_too_large" && detail["limit_bytes"] == LIMIT as u64 {
        public["limit_bytes"] = json!(LIMIT);
    }
    Some(projected)
}

fn invoke(input: Value) -> Response<Value> {
    invoke_endpoint(input, "owner")
}

fn invoke_endpoint(input: Value, endpoint: &str) -> Response<Value> {
    let operation = if endpoint == "enrollment" { "enrollment" } else { operation(&input) };
    let bytes = serde_json::to_vec(&input).map_err(|_| FAILED.to_owned())?;
    if bytes.len() > LIMIT {
        return Err(payload_limit(operation, "request"));
    }
    let invocation = Invocation {
        args: ["project-tool", "desktop", endpoint, "--json"]
            .map(str::to_owned)
            .into(),
        stdin: Some(bytes),
        timeout: Duration::from_secs(38),
        request_id: None,
    };
    match run_limited(
        &zerus_client_core::default_hgs(),
        &invocation,
        &[],
        LIMIT * 2,
    ) {
        Ok(Exit::Code {
            code: 0, stdout, ..
        }) => serde_json::from_slice(&stdout).map_err(|_| FAILED.into()),
        Ok(Exit::Code { stdout, stderr, .. }) => Err(project_refusal(&stdout, operation)
            .unwrap_or_else(|| Value::String(safe_refusal(&stderr)))),
        _ => Err(FAILED.into()),
    }
}

async fn run(input: Value) -> Response<Value> {
    tauri::async_runtime::spawn_blocking(move || invoke(input))
        .await
        .map_err(|_| FAILED.to_owned())?
}

fn application_edit(mut reply: Value) -> Response<Value> {
    let args = reply.get_mut("args").map(Value::take).ok_or(FAILED)?;
    let args: Vec<String> = serde_json::from_value(args).map_err(|_| FAILED)?;
    Ok(json!({"args":args}))
}

fn review(request: Value, mut display: Value) -> Result<Value, String> {
    let token = Uuid::new_v4();
    display["token"] = json!(token);
    *REVIEW.lock().map_err(|_| FAILED.to_owned())? = Some(Review { token, request });
    Ok(display)
}

#[tauri::command]
pub async fn project_tools_request(
    window: tauri::Webview,
    organization: tauri::State<'_, crate::organization::Organization>,
    binding: Value,
    mut action: Value,
) -> Response<Value> {
    main_window(&window)?;
    match action["operation"].as_str() {
        Some("show" | "create" | "set" | "remove" | "pair" | "cancel_pair" | "worktrees" | "revoke") => {
            run(json!({"binding":binding,"action":action})).await
        }
        Some("edit_application") => {
            let reply = run(json!({"binding":binding,"action":action})).await?;
            application_edit(reply)
        }
        Some("review_grant") => {
            let selection = action["selection"]
                .as_object()
                .ok_or_else(|| diagnostic("review_grant", "invalid_request", "session"))?;
            let field = |name: &str| selection.get(name).and_then(Value::as_str);
            let exact = organization
                .project_tool_run(
                    field("alias").ok_or_else(|| diagnostic("review_grant", "invalid_request", "peer"))?,
                    field("key").ok_or_else(|| diagnostic("review_grant", "invalid_request", "session"))?,
                    field("run").ok_or_else(|| diagnostic("review_grant", "invalid_request", "session"))?,
                )
                .ok_or_else(|| diagnostic("review_grant", "stale_session", "session"))?;
            let origin = field("alias").unwrap().to_owned();
            action.as_object_mut().unwrap().remove("selection");
            action["session"] = exact;
            let mut approved = action.clone();
            approved["operation"] = json!("grant");
            let mut preview = run(json!({"binding":binding,"action":action})).await?;
            if approved["worktree"].is_string() {
                let proof = preview.as_object_mut()
                    .and_then(|preview| preview.remove("worktree_review"))
                    .filter(Value::is_string)
                    .ok_or_else(|| diagnostic("review_grant", "worktree_unverified", "checkout"))?;
                approved["worktree_review"] = proof;
            }
            preview["origin"] = json!(origin);
            Ok(review(json!({"binding":binding,"action":approved}), preview)?)
        }
        Some("rule_grant") => {
            // WhiteWh fork (docs/fork-project-panel.md): the person's saved project rule
            // stands in for the review dialog. Only a session on a pool computer in
            // Project tools mode, with automatic access on, is granted; the exact run
            // is still resolved here and verified by hgs as a reviewed grant is.
            let selection = action["selection"].as_object()
                .ok_or_else(|| diagnostic("rule_grant", "invalid_request", "session"))?;
            let field = |name: &str| selection.get(name).and_then(Value::as_str);
            let alias = field("alias").ok_or_else(|| diagnostic("rule_grant", "invalid_request", "peer"))?;
            let project = binding["project_id"].as_str().unwrap_or_default().to_owned();
            let setups = tauri::async_runtime::spawn_blocking(|| setup_invoke(json!({"op":"show"})))
                .await.map_err(|_| FAILED.to_owned())??;
            let rules = setups["projects"].as_array().into_iter().flatten()
                .find(|row| row["project"] == project.as_str())
                .map(|row| row["routing"].to_string())
                .unwrap_or_default();
            if !rule_allows(&rules, alias) {
                return Err(diagnostic("rule_grant", "tool_not_granted", "session"));
            }
            let exact = organization
                .project_tool_run(alias, field("key").ok_or_else(|| diagnostic("rule_grant", "invalid_request", "session"))?,
                    field("run").ok_or_else(|| diagnostic("rule_grant", "invalid_request", "session"))?)
                .ok_or_else(|| diagnostic("rule_grant", "stale_session", "session"))?;
            let revision = action["revision"].clone();
            run(json!({"binding":binding,"action":{"operation":"grant","revision":revision,"session":exact}})).await
        }
        _ => Err("Invalid Project tools action.".into()),
    }
}

/// Whether the project's saved agent rules grant Project tools access to a
/// session on `alias` without a review: that computer is in the pool, in
/// Project tools mode, and automatic access is on.
fn rule_allows(rules: &str, alias: &str) -> bool {
    let Ok(rules) = serde_json::from_str::<Value>(rules) else {
        return false;
    };
    let entry = &rules["pool"][alias];
    !alias.is_empty() && rules["autoGrant"] == true && entry["enabled"] == true && entry["mode"] == "tools"
}

/// WhiteWh fork (docs/fork-project-panel.md): a project's setup and routing,
/// read and changed through `hgs project setup` (shared with agents and the CLI).
#[tauri::command]
pub async fn project_setup(window: tauri::Webview, action: Value) -> Response<Value> {
    main_window(&window)?;
    tauri::async_runtime::spawn_blocking(move || setup_invoke(action))
        .await
        .map_err(|_| FAILED.to_owned())?
}

fn setup_invoke(action: Value) -> Response<Value> {
    let text = |key: &str| action[key].as_str()
        .filter(|value| !value.is_empty() && value.len() <= 1024 && !value.starts_with('-') && !value.chars().any(char::is_control))
        .map(str::to_owned);
    let invalid = || Value::String("Invalid project setup request.".into());
    let (args, stdin, seconds): (Vec<String>, Option<Vec<u8>>, u64) = match action["op"].as_str() {
        Some("show") => (["project", "setup", "--json"].map(str::to_owned).into(), None, 20),
        Some("set") => {
            let mut input = action.clone();
            input.as_object_mut().ok_or_else(invalid)?.remove("op");
            let bytes = serde_json::to_vec(&input).map_err(|_| invalid())?;
            if bytes.len() > LIMIT {
                return Err(invalid());
            }
            (["project", "setup", "set", "--json"].map(str::to_owned).into(), Some(bytes), 20)
        }
        Some("connect") => {
            let mut args: Vec<String> = ["project", "setup", "connect"].map(str::to_owned).into();
            args.push(text("project").ok_or_else(invalid)?);
            args.push(text("computer").ok_or_else(invalid)?);
            if let Some(workspace) = text("workspace") {
                args.extend(["--workspace".to_owned(), workspace]);
            }
            args.push("--json".into());
            (args, None, 90)
        }
        _ => return Err(invalid()),
    };
    let invocation = Invocation { args, stdin, timeout: Duration::from_secs(seconds), request_id: None };
    match run_limited(&zerus_client_core::default_hgs(), &invocation, &[], LIMIT * 4) {
        // `connect` exits 3 with its reply when the pairing still needs the code.
        Ok(Exit::Code { code: 0 | 3, stdout, .. }) if !stdout.is_empty() =>
            serde_json::from_slice(&stdout).map_err(|_| FAILED.into()),
        // Setup refusals are hgs's own sentences (no paths or keys): show the first line.
        Ok(Exit::Code { stderr, .. }) => {
            let line = stderr.trim().strip_prefix("hgs: ").unwrap_or(stderr.trim()).lines().next().unwrap_or_default();
            Err(Value::String(if line.is_empty() { FAILED.into() } else { line.chars().take(400).collect() }))
        }
        _ => Err(FAILED.into()),
    }
}

#[tauri::command]
pub async fn project_tools_enrollment(window: tauri::Webview, project: String, mut action: Value) -> Response<Value> {
    main_window(&window)?;
    let request = action.as_object_mut().ok_or_else(|| diagnostic("enrollment", "invalid_request", "action"))?;
    request.insert("project".into(), json!(project));
    tauri::async_runtime::spawn_blocking(move || invoke_endpoint(action, "enrollment"))
        .await.map_err(|_| FAILED.to_owned())?
}

fn load_profile(path: PathBuf) -> Response<Value> {
    let unreadable = || diagnostic("review_import", "file_unavailable", "profile_file");
    let file = std::fs::File::open(path).map_err(|_| unreadable())?;
    if !file
        .metadata()
        .map_err(|_| unreadable())?
        .is_file()
    {
        return Err(unreadable());
    }
    let mut bytes = Vec::new();
    file.take((LIMIT + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| unreadable())?;
    if bytes.len() > LIMIT {
        return Err(payload_limit("review_import", "profile_file"));
    }
    serde_json::from_slice(bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes))
        .map_err(|_| diagnostic("review_import", "invalid_request", "profile_file"))
}

#[tauri::command]
pub async fn project_tools_review_import(
    window: tauri::Webview,
    app: tauri::AppHandle,
    binding: Value,
) -> Response<Option<Value>> {
    main_window(&window)?;
    tauri::async_runtime::spawn_blocking(move || {
        let mut dialog = app.dialog().file().set_title("Review project tool profile")
            .add_filter("JSON profile", &["json"]);
        let parent = crate::main_window(&app);
        if let Some(parent) = &parent {
            dialog = dialog.set_parent(parent);
        }
        let Some(file) = dialog.blocking_pick_file().and_then(|file| file.into_path().ok()) else {
            return Ok(None);
        };
        let profile = load_profile(file)?;
        let preview = invoke(json!({
            "binding":binding,"action":{"operation":"review_import","profile":profile}
        }))?;
        Ok(Some(review(json!({
            "binding":binding,"action":{"operation":"import","revision":preview["expected_revision"],"profile":profile}
        }), preview)?))
    })
    .await
    .map_err(|_| FAILED.to_owned())?
}

#[tauri::command]
pub async fn project_tools_confirm(window: tauri::Webview, token: Uuid) -> Response<Value> {
    main_window(&window)?;
    let request = {
        let mut review = REVIEW.lock().map_err(|_| FAILED.to_owned())?;
        if review.as_ref().is_none_or(|current| current.token != token) {
            return Err("The review has expired. Review the change again.".into());
        }
        review.take().unwrap().request
    };
    run(request).await
}

#[tauri::command]
pub fn project_tools_cancel(window: tauri::Webview, token: Uuid) -> Result<(), String> {
    main_window(&window)?;
    let mut review = REVIEW.lock().map_err(|_| FAILED.to_owned())?;
    if review
        .as_ref()
        .is_some_and(|current| current.token == token)
    {
        *review = None;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rule_grants_only_an_enabled_project_tools_computer_with_automatic_access() {
        let rules = r#"{"pool":{"peer":{"enabled":true,"mode":"tools","workspace":""},"off":{"enabled":false,"mode":"tools"},
            "own":{"enabled":true,"mode":"folder"}},"autoGrant":true}"#;
        assert!(super::rule_allows(rules, "peer"));
        assert!(!super::rule_allows(rules, "off"));
        assert!(!super::rule_allows(rules, "own"));
        assert!(!super::rule_allows(rules, "unknown"));
        assert!(!super::rule_allows(rules, ""));
        assert!(!super::rule_allows(&rules.replace(r#""autoGrant":true"#, r#""autoGrant":false"#), "peer"));
        assert!(!super::rule_allows("", "peer"));
        assert!(!super::rule_allows("not json", "peer"));
    }

    #[test]
    fn project_tools_application_edit_only_projects_the_launcher_argument_list() {
        let args = json!([r"D:\Program Files\Fixture Tools\launcher.exe", "--flag", "--flag", "", "a\r\nb"]);
        let reply = application_edit(json!({"args":args,
            "env":{"FIXTURE_SECRET":"private"},"probe":{"args":["private"]},"checkout":"private"})).unwrap();
        assert_eq!(reply, json!({"args":args}));
        assert!(application_edit(json!({"args":[{"private":"fixture"}]})).is_err());
        assert!(application_edit(json!(17)).is_err());
    }

    #[test]
    fn project_tool_diagnostics_project_only_safe_fields_and_limits() {
        let input = json!({"project_tools_error":{"operation":"set","detail":{
            "reason":"binding_argument_mismatch","field":"args","collection":"applications",
            "registration":"editor","message":"synthetic-private-value","env":{"SECRET":"synthetic-secret"},
        }}});
        assert_eq!(project_refusal(&serde_json::to_vec(&input).unwrap(), "set"),
            Some(json!({"operation":"set","detail":{
                "reason":"binding_argument_mismatch","field":"args","collection":"applications","registration":"editor"
            }})));
        assert!(project_refusal(&serde_json::to_vec(&input).unwrap(), "pair").is_none());
        assert_eq!(payload_limit("review_import", "profile_file")["detail"]["limit_bytes"], 65536);
    }

    #[test]
    fn project_tool_enrollment_failure_keeps_comparison_data_private() {
        let input = json!({"project_tools_error":{"operation":"enrollment","detail":{
            "reason":"pairing_verification","verification_code":"synthetic-code","credential":"synthetic-key",
        }}});
        assert_eq!(
            project_refusal(&serde_json::to_vec(&input).unwrap(), "enrollment"),
            Some(json!({"operation":"enrollment","detail":{"reason":"pairing_verification"}})),
        );
    }
}
