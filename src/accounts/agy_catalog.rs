//! Google Antigravity (`agy`) executable discovery, quota inspection (`agy usage --json`),
//! and model catalog (`agy models`).
use super::*;
use std::time::{Duration, Instant};

const CACHE_MAX_BYTES: u64 = 1024 * 1024;
const MODELS_CACHE_TTL_SECS: u64 = 10 * 60;
const COMMAND_TIMEOUT_SECS: u64 = 15;
const EFFORT_ORDER: &[&str] = &["low", "medium", "high", "xhigh", "max"];

/// Locate the `agy` executable on PATH or in standard per-user install locations.
pub(crate) fn executable() -> Option<PathBuf> {
    if let Some(found) = executable_on_path() {
        return Some(found);
    }
    fallback_candidates()
        .into_iter()
        .find(|candidate| candidate.is_file())
}

fn executable_on_path() -> Option<PathBuf> {
    let path = env::var_os("PATH")?;
    for dir in env::split_paths(&path) {
        #[cfg(windows)]
        let names = ["agy.exe", "agy.cmd"];
        #[cfg(not(windows))]
        let names = ["agy"];
        for name in names {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn fallback_candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(home) = platform::home() {
        let local_bin = Path::new(&home).join(".local").join("bin");
        #[cfg(windows)]
        {
            out.push(local_bin.join("agy.exe"));
            out.push(local_bin.join("agy.cmd"));
        }
        #[cfg(not(windows))]
        {
            out.push(local_bin.join("agy"));
        }
    }
    #[cfg(windows)]
    if let Some(local_app_data) = env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
        let agy_bin = PathBuf::from(local_app_data).join("agy").join("bin");
        out.push(agy_bin.join("agy.exe"));
        out.push(agy_bin.join("agy.cmd"));
    }
    out
}

fn capture_agy(
    program: &Path,
    args: &[&str],
    timeout_secs: u64,
) -> std::result::Result<(bool, Vec<u8>, Vec<u8>), String> {
    let mut argv = vec![program.to_string_lossy().into_owned()];
    argv.extend(args.iter().map(|s| (*s).to_owned()));
    let mut cmd =
        platform::agent_command(&argv).map_err(|_| "Antigravity CLI is unavailable.".to_owned())?;
    // One deadline covers both pipes, including inherited writers.
    let (status, out, err) = platform::run_bounded(
        &mut cmd,
        [CACHE_MAX_BYTES as usize, 256 * 1024],
        Instant::now() + Duration::from_secs(timeout_secs),
        &|| false,
    )
    .map_err(|_| "Antigravity CLI request failed or exceeded its limits.".to_owned())?;
    Ok((status.success(), out, err))
}

fn clean_text(value: &str, max_chars: usize) -> String {
    value
        .chars()
        .filter(|c| !c.is_control())
        .take(max_chars)
        .collect::<String>()
        .trim()
        .to_owned()
}

fn is_epoch_sentinel(reset_time: &str) -> bool {
    let trimmed = reset_time.trim();
    if trimmed.is_empty() {
        return true;
    }
    // `agy usage --json` reports "1970-01-01T00:00:00Z" for 100%-remaining unused buckets.
    if let Ok(parsed) = chrono::DateTime::parse_from_rfc3339(trimmed) {
        return parsed.timestamp() <= 86_400;
    }
    false
}

fn looks_signed_out(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    [
        "not logged in",
        "not logged into",
        "not signed in",
        "unauthenticated",
        "authenticate",
        "sign in",
        "login required",
        "no credentials",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

/// Parse `agy usage --json` stdout/stderr into Zerus's account inspection payload.
pub(crate) fn parse_usage_json(stdout: &[u8], stderr: &[u8], exit_ok: bool) -> Value {
    let combined_text = format!(
        "{}\n{}",
        String::from_utf8_lossy(stdout),
        String::from_utf8_lossy(stderr)
    );
    let parsed: Option<Value> = serde_json::from_slice(stdout).ok();
    let status_field = parsed
        .as_ref()
        .and_then(|v| v["status"].as_str())
        .unwrap_or("");
    if !exit_ok || parsed.is_none() || status_field.eq_ignore_ascii_case("ERROR") {
        let error_text = parsed
            .as_ref()
            .and_then(|v| v["error"].as_str().or_else(|| v["response"].as_str()))
            .unwrap_or(&combined_text);
        if looks_signed_out(error_text) || looks_signed_out(&combined_text) {
            return json!({
                "identity": {},
                "windows": [],
                "source": "Antigravity CLI",
                "status": "signed_out",
                "auth_status": "signed_out",
                "reason": "Sign in to Google Antigravity to view quota usage.",
            });
        }
        return json!({
            "identity": {},
            "windows": [],
            "source": "Antigravity CLI",
            "status": "unavailable",
        });
    }

    let root = parsed.unwrap();
    let groups = root["command"]["data"]["groups"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    let mut by_id: BTreeMap<String, Value> = BTreeMap::new();
    let mut extra: Vec<Value> = Vec::new();
    for group in groups {
        let group_name = group["name"].as_str().unwrap_or("");
        let buckets = group["buckets"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        for bucket in buckets {
            let id = clean_text(bucket["id"].as_str().unwrap_or(""), 64);
            if id.is_empty() {
                continue;
            }
            let Some(remaining) = bucket["remaining_fraction"]
                .as_f64()
                .filter(|v| v.is_finite())
            else {
                continue;
            };
            let used_percent = ((1.0 - remaining) * 100.0).clamp(0.0, 100.0);
            let window_kind = bucket["window"].as_str().unwrap_or("");
            let minutes: Option<u64> = match (id.as_str(), window_kind) {
                (_, "5h") | ("gemini-5h" | "3p-5h", _) => Some(300),
                (_, "weekly") | ("gemini-weekly" | "3p-weekly", _) => Some(10_080),
                _ => None,
            };
            let label = match id.as_str() {
                "gemini-5h" | "gemini-weekly" => "Gemini".to_owned(),
                "3p-5h" | "3p-weekly" => "Claude/GPT".to_owned(),
                _ => {
                    let g = clean_text(group_name, 64);
                    if g.is_empty() {
                        clean_text(bucket["name"].as_str().unwrap_or(&id), 64)
                    } else {
                        g
                    }
                }
            };
            let reset_raw = bucket["reset_time"].as_str().unwrap_or("");
            let resets_at = if is_epoch_sentinel(reset_raw) {
                Value::Null
            } else {
                json!(clean_text(reset_raw, 64))
            };
            let Some(row) = inspection::window(&id, &label, Some(used_percent), minutes, resets_at)
            else {
                continue;
            };
            if matches!(
                id.as_str(),
                "gemini-5h" | "gemini-weekly" | "3p-5h" | "3p-weekly"
            ) {
                by_id.insert(id, row);
            } else {
                extra.push(row);
            }
        }
    }

    let mut windows = Vec::new();
    for key in ["gemini-5h", "gemini-weekly", "3p-5h", "3p-weekly"] {
        if let Some(row) = by_id.remove(key) {
            windows.push(row);
        }
    }
    windows.extend(extra);

    json!({
        "identity": {},
        "windows": windows,
        "source": "Antigravity CLI",
        "status": "ok",
        "auth_status": "signed_in",
    })
}

/// Read the latest identity observed from `agy_statusline` telemetry, if any.
pub(crate) fn cached_identity(state_root: &Path) -> Option<Value> {
    let path = state_root.join("agy-identity.json");
    let data = inspection::read_json(&path);
    let mut identity = json!({});
    let email = clean_text(data["email"].as_str().unwrap_or(""), 160);
    let plan = clean_text(
        data["plan_tier"]
            .as_str()
            .or_else(|| data["plan"].as_str())
            .unwrap_or(""),
        120,
    );
    if !email.is_empty() {
        identity["email"] = json!(email);
    }
    if !plan.is_empty() {
        identity["plan"] = json!(plan);
    }
    (!identity.as_object().is_none_or(serde_json::Map::is_empty)).then_some(identity)
}

/// Run `agy usage --json` and merge any cached statusLine identity.
pub(crate) fn inspect_usage(config: &Config) -> Value {
    let Some(program) = executable() else {
        return json!({
            "identity": {},
            "windows": [],
            "source": "Antigravity CLI",
            "status": "unavailable",
        });
    };
    let mut result = match capture_agy(&program, &["usage", "--json"], COMMAND_TIMEOUT_SECS) {
        Ok((exit_ok, stdout, stderr)) => parse_usage_json(&stdout, &stderr, exit_ok),
        Err(_) => json!({
            "identity": {},
            "windows": [],
            "source": "Antigravity CLI",
            "status": "unavailable",
        }),
    };
    if result["status"] == "ok" {
        let _ = models(config);
    }
    if result["status"] != "signed_out" {
        if let Some(identity) = cached_identity(&config.state) {
            result["identity"] = identity;
        }
    }
    result
}

fn split_effort_suffix(id: &str, label: &str) -> Option<(String, String, String)> {
    for &effort in EFFORT_ORDER {
        let suffix = format!("-{effort}");
        if let Some(base_id) = id.strip_suffix(&suffix) {
            if base_id.is_empty() {
                continue;
            }
            let base_label = strip_label_effort(label, effort);
            return Some((base_id.to_owned(), base_label, effort.to_owned()));
        }
    }
    None
}

fn strip_label_effort(label: &str, effort: &str) -> String {
    let trimmed = label.trim();
    if let Some((head, tail)) = trimmed.rsplit_once(" (") {
        if let Some(inside) = tail.strip_suffix(')') {
            if inside.eq_ignore_ascii_case(effort) {
                return head.trim().to_owned();
            }
        }
    }
    trimmed.to_owned()
}

/// Parse `agy models` tab-separated output into Zerus's grouped model catalog shape.
pub(crate) fn parse_models_output(text: &str) -> Value {
    struct Entry {
        id: String,
        label: String,
        efforts: Vec<String>,
        default_effort: String,
        raw_ids: BTreeMap<String, String>,
    }

    let mut order: Vec<String> = Vec::new();
    let mut entries: BTreeMap<String, Entry> = BTreeMap::new();

    for line in text.lines() {
        let Some((raw_id, raw_label)) = line.split_once('\t') else {
            continue;
        };
        let id = clean_text(raw_id, 120);
        let label = clean_text(raw_label, 160);
        if id.is_empty() || id.starts_with('-') || label.is_empty() {
            continue;
        }
        if let Some((base_id, base_label, effort)) = split_effort_suffix(&id, &label) {
            if !entries.contains_key(&base_id) {
                order.push(base_id.clone());
                entries.insert(
                    base_id.clone(),
                    Entry {
                        id: base_id.clone(),
                        label: base_label,
                        efforts: Vec::new(),
                        default_effort: effort.clone(),
                        raw_ids: BTreeMap::new(),
                    },
                );
            }
            let entry = entries.get_mut(&base_id).unwrap();
            if !entry.efforts.contains(&effort) {
                entry.efforts.push(effort.clone());
            }
            entry.raw_ids.insert(effort, id);
        } else {
            if !entries.contains_key(&id) {
                order.push(id.clone());
                entries.insert(
                    id.clone(),
                    Entry {
                        id: id.clone(),
                        label,
                        efforts: Vec::new(),
                        default_effort: String::new(),
                        raw_ids: BTreeMap::new(),
                    },
                );
            }
        }
    }

    let mut models = Vec::new();
    for key in order.iter().take(64) {
        if let Some(mut entry) = entries.remove(key) {
            entry.efforts.sort_by_key(|e| {
                EFFORT_ORDER
                    .iter()
                    .position(|&known| known == e.as_str())
                    .unwrap_or(EFFORT_ORDER.len())
            });
            models.push(json!({
                "id": entry.id,
                "label": entry.label,
                "effort_options": entry.efforts,
                "default_effort": entry.default_effort,
                "raw_ids": entry.raw_ids,
            }));
        }
    }

    json!({
        "models": models,
        "truncated": order.len() > 64,
    })
}

fn models_cache_path(config: &Config) -> PathBuf {
    config.dir.join("account-status").join("agy-models.json")
}

/// Return true if the cached `agy models` catalog exists and has at least one model.
pub(crate) fn has_models_cache(config: &Config) -> bool {
    cached_models_json(config).is_some()
}

/// Read the cached `agy models` catalog from disk without spawning `agy`.
pub(crate) fn cached_models_json(config: &Config) -> Option<Value> {
    let cached = inspection::read_json(&models_cache_path(config));
    cached["catalog"]["models"]
        .as_array()
        .filter(|arr| !arr.is_empty())
        .map(|_| cached["catalog"].clone())
}

/// Read the cached `agy models` catalog, refreshing via `<agy> models` if missing or stale (>10m).
pub(crate) fn models(config: &Config) -> Value {
    let cache_path = models_cache_path(config);
    let cached = inspection::read_json(&cache_path);
    let now = inspection::now();
    if cached["cached_at"]
        .as_u64()
        .is_some_and(|at| now.saturating_sub(at) < MODELS_CACHE_TTL_SECS)
        && cached["catalog"]["models"].is_array()
    {
        return cached["catalog"].clone();
    }
    let Some(program) = executable() else {
        return if cached["catalog"]["models"].is_array() {
            cached["catalog"].clone()
        } else {
            json!({"models": [], "truncated": false})
        };
    };
    let Ok((exit_ok, stdout, _)) = capture_agy(&program, &["models"], COMMAND_TIMEOUT_SECS) else {
        return if cached["catalog"]["models"].is_array() {
            cached["catalog"].clone()
        } else {
            json!({"models": [], "truncated": false})
        };
    };
    if !exit_ok {
        return if cached["catalog"]["models"].is_array() {
            cached["catalog"].clone()
        } else {
            json!({"models": [], "truncated": false})
        };
    }
    let text = String::from_utf8_lossy(&stdout);
    let catalog = parse_models_output(&text);
    if catalog["models"]
        .as_array()
        .is_some_and(|arr| !arr.is_empty())
    {
        let cache_dir = config.dir.join("account-status");
        if private_dir(&cache_dir).is_ok() {
            if let Ok(mut file) = tempfile::NamedTempFile::new_in(&cache_dir) {
                let _ = platform::make_private(file.as_file());
                let payload = json!({"cached_at": now, "catalog": catalog});
                if file.write_all(payload.to_string().as_bytes()).is_ok() {
                    let _ = platform::persist(file, &cache_path);
                }
            }
        }
    }
    catalog
}

/// Resolve a saved model/effort pair to an exact CLI `--model` identifier accepted by `agy`.
pub(crate) fn resolve_cli_model(model: &str, effort: &str, catalog: Option<&Value>) -> String {
    if let Some(entries) = catalog.and_then(|c| c["models"].as_array()) {
        if let Some(entry) = entries.iter().find(|e| e["id"].as_str() == Some(model)) {
            let chosen_effort = if !effort.is_empty() {
                effort
            } else {
                entry["default_effort"].as_str().unwrap_or("")
            };
            if let Some(raw) = entry["raw_ids"][chosen_effort].as_str() {
                if !raw.is_empty() {
                    return raw.to_owned();
                }
            }
        }
    }
    if !effort.is_empty()
        && !EFFORT_ORDER
            .iter()
            .any(|known| model.ends_with(&format!("-{known}")))
    {
        return format!("{model}-{effort}");
    }
    model.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_usage_json_in_priority_order_and_clears_epoch_sentinel() {
        let sample = json!({
            "status": "SUCCESS",
            "command": {
                "name": "usage",
                "data": {
                    "groups": [
                        {
                            "name": "Gemini Models",
                            "buckets": [
                                {
                                    "id": "gemini-weekly",
                                    "name": "Weekly Limit Remaining",
                                    "window": "weekly",
                                    "remaining_fraction": 0.92,
                                    "reset_time": "2030-01-08T12:00:00Z"
                                },
                                {
                                    "id": "gemini-5h",
                                    "name": "Five Hour Limit Remaining",
                                    "window": "5h",
                                    "remaining_fraction": 0.75,
                                    "reset_time": "2030-01-01T18:00:00Z"
                                }
                            ]
                        },
                        {
                            "name": "Claude and GPT models",
                            "buckets": [
                                {
                                    "id": "3p-weekly",
                                    "name": "Weekly Limit Remaining",
                                    "window": "weekly",
                                    "remaining_fraction": 1.0,
                                    "reset_time": "1970-01-01T00:00:00Z"
                                },
                                {
                                    "id": "3p-5h",
                                    "name": "Five Hour Limit Remaining",
                                    "window": "5h",
                                    "remaining_fraction": 1.0,
                                    "reset_time": "1970-01-01T00:00:00Z"
                                }
                            ]
                        }
                    ]
                }
            }
        });
        let parsed = parse_usage_json(sample.to_string().as_bytes(), b"", true);
        assert_eq!(parsed["status"], "ok");
        let windows = parsed["windows"].as_array().unwrap();
        assert_eq!(windows.len(), 4);
        assert_eq!(windows[0]["id"], "gemini-5h");
        assert_eq!(windows[0]["label"], "Gemini");
        assert_eq!(windows[0]["window_minutes"], 300);
        assert!((windows[0]["used_percent"].as_f64().unwrap() - 25.0).abs() < 0.01);
        assert_eq!(windows[0]["resets_at"], "2030-01-01T18:00:00Z");

        assert_eq!(windows[1]["id"], "gemini-weekly");
        assert_eq!(windows[1]["window_minutes"], 10080);

        assert_eq!(windows[2]["id"], "3p-5h");
        assert_eq!(windows[2]["label"], "Claude/GPT");
        assert_eq!(windows[2]["used_percent"], 0.0);
        assert!(windows[2]["resets_at"].is_null());

        assert_eq!(windows[3]["id"], "3p-weekly");
        assert!(windows[3]["resets_at"].is_null());
    }

    #[test]
    fn detects_signed_out_usage_errors() {
        let parsed = parse_usage_json(
            b"",
            b"Error: You are not logged into Antigravity. Please authenticate first.",
            false,
        );
        assert_eq!(parsed["status"], "signed_out");
        assert_eq!(parsed["auth_status"], "signed_out");
    }

    #[test]
    fn parses_models_into_grouped_effort_catalog_and_resolves_cli_ids() {
        let output = "\
Fetching available models...
gemini-4-neon-high\tGemini 4 Neon (High)
gemini-4-neon-xhigh\tGemini 4 Neon (XHigh)
gemini-4-neon-medium\tGemini 4 Neon (Medium)
gemini-4-neon-low\tGemini 4 Neon (Low)
gemini-pro-orchestrator-neon\tOrchestrator (Neon)
claude-opus-5-5-high\tClaude Opus 5.5 (High)
claude-opus-5-5-low\tClaude Opus 5.5 (Low)
";
        let catalog = parse_models_output(output);
        let models = catalog["models"].as_array().unwrap();
        assert_eq!(models.len(), 3);
        assert_eq!(models[0]["id"], "gemini-4-neon");
        assert_eq!(models[0]["label"], "Gemini 4 Neon");
        assert_eq!(models[0]["default_effort"], "high");
        assert_eq!(
            models[0]["effort_options"],
            json!(["low", "medium", "high", "xhigh"])
        );
        assert_eq!(models[1]["id"], "gemini-pro-orchestrator-neon");
        assert_eq!(models[1]["effort_options"], json!([]));
        assert_eq!(
            resolve_cli_model("gemini-4-neon", "xhigh", Some(&catalog)),
            "gemini-4-neon-xhigh"
        );
        assert_eq!(
            resolve_cli_model("gemini-4-neon", "", Some(&catalog)),
            "gemini-4-neon-high"
        );
        assert_eq!(
            resolve_cli_model("gemini-pro-orchestrator-neon", "", Some(&catalog)),
            "gemini-pro-orchestrator-neon"
        );
    }
}
