//! Read-only account launch defaults. Per-project, managed policies and explicit
//! session switches may still override these; never present them as live state.
use super::*;
use std::io::Read;
mod opencode;

/// Fill the account row with the discovered catalog and the separate account
/// launch projection. Discovery is cached per provider by the caller.
pub(super) fn describe(
    config: &Config,
    row: &mut Value,
    mode: &str,
    catalogs: &mut permission_catalog::Cache,
) {
    let provider = string_field(row, "provider").to_owned();
    let home = PathBuf::from(string_field(row, "home"));
    let base = permission_catalog::catalog_for(config, &provider, &home, catalogs);
    let (catalog, mut current) = permission_catalog::describe_account(
        config,
        &provider,
        &home,
        row["native"].as_bool().unwrap_or(false),
        mode,
        &base,
    );
    let mut effective = permission_catalog::effective_mode(
        &provider,
        current["source"].as_str().unwrap_or("provider"),
        mode,
        &current["values"],
    );
    let mut detail = current["detail"].clone();
    if provider == "opencode" && mode == "provider" {
        // OpenCode keeps its own account-level configuration: read, never changed.
        if let Some((policy, text)) = opencode::native(&home) {
            effective = policy.to_owned();
            detail = json!(text);
        }
    } else if provider == "agy" && mode == "provider" {
        // Antigravity's own settings.json: read, never changed.
        if let Some((policy, text)) = agy_native(&home) {
            effective = policy.to_owned();
            detail = json!(text);
        }
    } else if mode == "bypass" && row["permission_mode_source"] == "default" {
        // The Zerus default (T-6hcfnu), not a choice the person made.
        detail = json!("Zerus default");
    }
    current["detail"] = detail.clone();
    row["permission_catalog"] = catalog;
    row["permission_current"] = current;
    row["permission_mode"] = json!(mode);
    row["effective_permission_mode"] = json!(effective);
    row["permission_detail"] = detail;
}
fn text(path: &Path) -> Option<String> {
    let mut value = String::new();
    match fs::File::open(path) {
        Ok(file) => { file.take(1024 * 1024 + 1).read_to_string(&mut value).ok()?; }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some(String::new()),
        Err(_) => return None,
    }
    (value.len() <= 1024 * 1024).then_some(value)
}
/// Antigravity's launch default from its `settings.json`.
fn agy_native(home: &Path) -> Option<(&'static str, String)> {
    let raw = text(&home.join("settings.json"))?;
    let data: Value = if raw.trim().is_empty() {
        json!({})
    } else {
        serde_json::from_str(&raw).ok()?
    };
    let tool_perm = data["toolPermission"].as_str().unwrap_or("");
    if tool_perm == "always-proceed" {
        return Some(("bypass", "Always-proceed tool permission".into()));
    }
    if tool_perm == "strict" {
        return Some(("default", "Strict review for every tool".into()));
    }
    let agent_mode = match data.get("agentMode") {
        Some(Value::String(s)) => s.as_str(),
        None => "auto",
        _ => return None,
    };
    Some(match agent_mode {
        "auto" => ("auto", "Auto mode: edits and safe commands auto-approved".into()),
        "accept-edits" => ("default", "Accept-edits mode: workspace edits auto-approved".into()),
        "plan" => ("plan", "Plan mode".into()),
        "" => ("default", "Default mode: prompts for edits and commands".into()),
        other => ("unknown", other.into()),
    })
}
fn string_field<'a>(v: &'a Value, key: &str) -> &'a str { v[key].as_str().unwrap_or("") }

#[cfg(test)]
mod tests {
    use super::*;
    fn config(home: &Path) -> Config {
        Config {
            home: home.to_string_lossy().into_owned(),
            dir: home.join("config"),
            state: home.join("state"),
            selves: vec![],
            peers: vec![],
            base_peers: vec![],
            peers_from_environment: false,
            machines: BTreeMap::new(),
            tab: false,
            tab_colors: String::new(),
        }
    }

    #[test]
    fn reads_provider_defaults_without_exposing_or_changing_credentials() {
        let tmp = tempfile::tempdir().unwrap(); let home = tmp.path();
        let config = config(home);
        let mut cache = permission_catalog::Cache::default();
        let path = home.join("config.toml");
        fs::write(&path,"approval_policy = 'never'\nsandbox_mode = 'danger-full-access'\napi_key = 'secret'\n").unwrap();
        let mut row = json!({"id":"native-codex","provider":"codex","home":home});
        describe(&config, &mut row, "provider", &mut cache);
        assert_eq!(row["permission_current"]["values"]["approval"], "never");
        assert_eq!(row["permission_current"]["values"]["sandbox"], "danger-full-access");
        assert_eq!(row["effective_permission_mode"], "bypass");
        assert!(!row.to_string().contains("secret"));

        fs::write(&path,"permission_mode = 'yolo'\napi_key = 'secret'\n").unwrap();
        let mut row = json!({"id":"native-kimi","provider":"kimi","home":home});
        describe(&config, &mut row, "provider", &mut cache);
        assert_eq!(row["permission_current"]["values"]["mode"], "yolo");
        assert_eq!(row["effective_permission_mode"], "default");
        assert!(!row.to_string().contains("secret"));
    }

    #[test]
    fn antigravity_settings_map_to_launch_defaults() {
        let agy_home = tempfile::tempdir().unwrap();
        let agy_settings = agy_home.path().join("settings.json");
        assert_eq!(agy_native(agy_home.path()).unwrap().0, "auto");
        fs::write(&agy_settings, r#"{"toolPermission":"always-proceed"}"#).unwrap();
        assert_eq!(agy_native(agy_home.path()).unwrap().0, "bypass");
        fs::write(&agy_settings, r#"{"toolPermission":"strict"}"#).unwrap();
        assert_eq!(agy_native(agy_home.path()).unwrap().0, "default");
        fs::write(&agy_settings, r#"{"agentMode":"accept-edits"}"#).unwrap();
        assert_eq!(agy_native(agy_home.path()).unwrap().0, "default");
        fs::write(&agy_settings, r#"{"agentMode":"plan"}"#).unwrap();
        assert_eq!(agy_native(agy_home.path()).unwrap().0, "plan");
        fs::write(&agy_settings, r#"{"agentMode":""}"#).unwrap();
        assert_eq!(agy_native(agy_home.path()).unwrap().0, "default");
    }

    #[test]
    fn absent_native_defaults_are_not_guessed() {
        let tmp = tempfile::tempdir().unwrap();
        let config = config(tmp.path());
        let mut cache = permission_catalog::Cache::default();
        let mut row = json!({"id":"native-codex","provider":"codex","home":tmp.path()});
        describe(&config, &mut row, "provider", &mut cache);
        assert!(row["permission_current"]["values"].as_object().unwrap().is_empty());
        assert_eq!(row["effective_permission_mode"], "default");
        assert!(row["permission_current"]["detail"].as_str().unwrap().contains("do not pin"));
    }

    #[test]
    fn claude_native_setting_is_projected_without_collapsing_to_default() {
        let tmp = tempfile::tempdir().unwrap();
        let config = config(tmp.path());
        let mut cache = permission_catalog::Cache::default();
        fs::write(
            tmp.path().join("settings.json"),
            r#"{"permissions":{"defaultMode":"acceptEdits"},"apiKey":"secret"}"#,
        )
        .unwrap();
        let mut row = json!({"id":"native-claude","provider":"claude","native":true,"home":tmp.path()});
        describe(&config, &mut row, "provider", &mut cache);
        assert_eq!(row["permission_current"]["values"]["mode"], "acceptEdits");
        assert_eq!(row["permission_current"]["source"], "provider");
        assert_eq!(row["effective_permission_mode"], "default");
        assert!(!row.to_string().contains("secret"));
    }

    #[test]
    fn saved_native_selection_is_kept_when_options_are_unavailable() {
        let tmp = tempfile::tempdir().unwrap();
        let config = config(tmp.path());
        let mut cache = permission_catalog::Cache::default();
        let mut row = json!({"id":"native-claude","provider":"claude","home":tmp.path()});
        describe(&config, &mut row, "native:{\"mode\":\"acceptEdits\"}", &mut cache);
        assert_eq!(row["permission_catalog"]["selected"]["mode"], "acceptEdits");
        assert_eq!(row["permission_current"]["source"], "zerus");
    }
}
