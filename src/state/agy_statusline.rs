//! Google Antigravity (`agy`) session-only `--settings` status line telemetry,
//! quote-free Windows command formatting, and transcript path normalization.
use super::*;
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{Read, Write};

const TELEMETRY_DIR: &str = "context-telemetry";
const SETTINGS_DIR: &str = "agy-settings";
const IDENTITY_FILE: &str = "agy-identity.json";
const RETAIN_SECONDS: u64 = 30 * 24 * 3600;
const MAX_INPUT: u64 = 4 * 1024 * 1024;
const MAX_SETTINGS: u64 = 1024 * 1024;

#[cfg(windows)]
const CMD_UNSAFE: &[char] = &['"', '%', '!', '&', '|', '<', '>', '^', ';', '(', ')'];

#[cfg(windows)]
fn short_path_windows(path: &str) -> Option<String> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};

    #[link(name = "kernel32")]
    extern "system" {
        fn GetShortPathNameW(
            lpszlongpath: *const u16,
            lpszshortpath: *mut u16,
            cchbuffer: u32,
        ) -> u32;
    }

    let wide: Vec<u16> = OsStr::new(path)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let needed = unsafe { GetShortPathNameW(wide.as_ptr(), std::ptr::null_mut(), 0) };
    if needed == 0 {
        return None;
    }
    let mut buf = vec![0u16; needed as usize];
    let written = unsafe { GetShortPathNameW(wide.as_ptr(), buf.as_mut_ptr(), needed) };
    if written == 0 || written >= needed {
        return None;
    }
    buf.truncate(written as usize);
    std::ffi::OsString::from_wide(&buf).into_string().ok()
}

/// Format an `agy` hook or statusLine command cleanly.
///
/// On Windows, Go's `exec.Command("cmd", "/c", command)` escapes inner `"` to `\"`,
/// breaking `"C:/path/hgs.exe" ...`. Unquoted forward-slash paths execute cleanly;
/// if the path contains spaces we resolve an 8.3 short path via `GetShortPathNameW`
/// and refuse cleanly if spaces or `cmd.exe` metacharacters remain.
pub(super) fn quote_free_command(executable: &str, args: &[&str]) -> Result<String> {
    #[cfg(windows)]
    {
        let mut path = executable.replace('\\', "/");
        if path.chars().any(char::is_whitespace) {
            if let Some(short) = short_path_windows(executable) {
                path = short.replace('\\', "/");
            }
        }
        let bytes = path.as_bytes();
        let drive = bytes.len() > 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && bytes[2] == b'/';
        let unc = path.starts_with("//") && !path.starts_with("//?/") && !path.starts_with("//./");
        if !drive && !unc {
            return Err(format!(
                "the stable hgs CLI path {path} is not an absolute drive or UNC path for Antigravity hooks"
            ));
        }
        if path.chars().any(char::is_control) || path.chars().any(char::is_whitespace) {
            return Err(format!(
                "the stable hgs CLI path {path} contains whitespace or control characters that Antigravity's cmd /c runner cannot execute without quotes"
            ));
        }
        if let Some(bad) = path.chars().find(|c| CMD_UNSAFE.contains(c)) {
            return Err(format!(
                "the stable hgs CLI path {path} contains {bad:?}, which cmd /c interprets specially"
            ));
        }
        let mut out = path;
        for arg in args {
            out.push(' ');
            out.push_str(arg);
        }
        Ok(out)
    }
    #[cfg(not(windows))]
    {
        let mut parts = Vec::with_capacity(1 + args.len());
        parts.push(executable.to_owned());
        parts.extend(args.iter().map(|s| (*s).to_owned()));
        Ok(join_command(&parts))
    }
}

/// Normalize an `agy` transcript path, compensating for `agy`'s `statusLine`
/// bug where `.gemini/antigravity/brain/...` omits `-cli`.
pub(super) fn normalize_transcript_path(raw: &str, conversation_id: &str) -> Option<PathBuf> {
    normalize_transcript_path_with_home(raw, conversation_id, &home())
}

fn normalize_transcript_path_with_home(
    raw: &str,
    conversation_id: &str,
    home_dir: &Path,
) -> Option<PathBuf> {
    // A provider hint never authorizes reading an arbitrary file. Resolve
    // both supported names under this conversation in the selected home.
    let id = uuid::Uuid::parse_str(conversation_id).ok()?;
    if id.to_string() != conversation_id {
        return None;
    }
    let brain = home_dir
        .join(".gemini")
        .join("antigravity-cli")
        .join("brain");
    let logs = brain
        .join(conversation_id)
        .join(".system_generated")
        .join("logs");
    let compact = logs.join("transcript.jsonl");
    let full = logs.join("transcript_full.jsonl");
    let preferred = if Path::new(raw)
        .file_name()
        .is_some_and(|n| n == "transcript_full.jsonl")
    {
        [&full, &compact]
    } else {
        [&compact, &full]
    };
    for file in preferred {
        match fs::symlink_metadata(file) {
            Ok(meta) if meta.is_file() => {
                let base = crate::platform::canonical(&brain).ok()?;
                let expected = base.join(file.strip_prefix(&brain).ok()?);
                if crate::platform::canonical(file).ok()? == expected {
                    return Some(file.clone());
                }
                return None;
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
            _ => return None,
        }
    }
    // A new conversation can be reported before the transcript is written.
    Some(compact)
}

fn agy_config_dir() -> PathBuf {
    home().join(".gemini").join("antigravity-cli")
}

fn read_settings_file(path: &Path) -> Option<Value> {
    let file = crate::platform::no_follow(fs::OpenOptions::new().read(true))
        .open(path)
        .ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_SETTINGS + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > MAX_SETTINGS {
        return None;
    }
    let value: Value = serde_json::from_slice(&bytes).ok()?;
    value.is_object().then_some(value)
}

fn user_status_line(config_dir: &Path) -> Option<Value> {
    let settings = read_settings_file(&config_dir.join("settings.json"))?;
    let line = settings.get("statusLine")?.as_object()?;
    let kind = line.get("type").and_then(Value::as_str).unwrap_or("");
    let cmd = line.get("command").and_then(Value::as_str).unwrap_or("");
    (kind == "command" && !cmd.trim().is_empty()).then(|| Value::Object(line.clone()))
}

fn chooses_settings(argv: &[String]) -> bool {
    let end = argv.iter().position(|a| a == "--").unwrap_or(argv.len());
    argv[..end]
        .iter()
        .any(|arg| arg.split('=').next() == Some("--settings"))
}

fn hash_file(folder: &Path, run_id: &str) -> PathBuf {
    folder.join(format!("{:x}.json", Sha256::digest(run_id.as_bytes())))
}

fn prune_old_json(folder: &Path) {
    let Ok(entries) = fs::read_dir(folder) else {
        return;
    };
    for entry in entries.take(64).flatten() {
        let name = entry.file_name();
        let old = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|modified| modified.elapsed().ok())
            .is_some_and(|age| age.as_secs() > RETAIN_SECONDS);
        if old
            && name
                .to_str()
                .and_then(|n| n.strip_suffix(".json"))
                .is_some_and(|hash| hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// Write a session-only `--settings <path>` JSON file registering `hgs __state agy-statusline`.
/// Never mutates `~/.gemini/antigravity-cli/settings.json`.
pub(super) fn launch_settings(run_id: &str, argvs: &[&Vec<String>]) -> Option<PathBuf> {
    if run_id.is_empty() || argvs.iter().any(|argv| chooses_settings(argv)) {
        return None;
    }
    let executable = runner_executable().ok()?;
    let command = quote_free_command(&executable, &["__state", "agy-statusline"]).ok()?;
    // Keep an existing status line under the native CLI's control. Zerus
    // must not run shell commands read from a settings file in a hook.
    if user_status_line(&agy_config_dir()).is_some() {
        return None;
    }
    let folder = root().join(SETTINGS_DIR);
    crate::platform::private_dir(&folder).ok()?;
    prune_old_json(&folder);
    let path = hash_file(&folder, run_id);
    let payload = json!({
        "statusLine": {
            "type": "command",
            "command": command,
            "stack_with_default": true,
            "padding": 0
        }
    });
    let mut temp = tempfile::Builder::new()
        .prefix(".hgs-agy-")
        .tempfile_in(&folder)
        .ok()?;
    let _ = crate::platform::make_private(temp.as_file());
    temp.write_all(payload.to_string().as_bytes()).ok()?;
    crate::platform::persist(temp, &path).ok()?;
    Some(path)
}

pub(super) fn add_settings(argv: &mut Vec<String>, settings_path: &Path) {
    if argv.is_empty() {
        return;
    }
    let at = argv
        .iter()
        .position(|arg| arg == "--")
        .unwrap_or(argv.len());
    argv.splice(
        at..at,
        [
            "--settings".to_owned(),
            settings_path.to_string_lossy().into_owned(),
        ],
    );
}

fn clean_str(value: &Value, max_chars: usize) -> String {
    value
        .as_str()
        .unwrap_or("")
        .chars()
        .filter(|c| !c.is_control())
        .take(max_chars)
        .collect::<String>()
        .trim()
        .to_owned()
}

fn positive_u64(value: &Value) -> Option<u64> {
    value
        .as_u64()
        .filter(|n| *n > 0 && *n <= 9_007_199_254_740_991)
}

fn build_sample(input: &Value, run_id: &str, observed_at: f64, home_dir: &Path) -> Value {
    let conversation_id = clean_str(
        if !clean_str(&input["conversation_id"], 120).is_empty() {
            &input["conversation_id"]
        } else {
            &input["session_id"]
        },
        120,
    );
    let raw_transcript = clean_str(&input["transcript_path"], 2048);
    let transcript_path =
        normalize_transcript_path_with_home(&raw_transcript, &conversation_id, home_dir)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
    let model_id = clean_str(&input["model"]["id"], 160);
    let model_display = clean_str(&input["model"]["display_name"], 160);
    let effort = clean_str(&input["model"]["effort"], 32).to_ascii_lowercase();
    let ctx = &input["context_window"];
    let context_window_size = positive_u64(&ctx["context_window_size"]).unwrap_or(0);
    let used_percentage = ctx["used_percentage"]
        .as_f64()
        .filter(|v| v.is_finite() && *v >= 0.0 && *v <= 100.0);
    let current_usage = if ctx["current_usage"].is_object() {
        ctx["current_usage"].clone()
    } else {
        Value::Null
    };
    let agent_state = clean_str(&input["agent_state"], 64).to_ascii_lowercase();
    let tool_confirmation_pending = input["tool_confirmation_pending"]
        .as_bool()
        .unwrap_or(false);
    let cycle_mode = clean_str(&input["cycle_mode"], 64);
    let task_count = input["task_count"].as_u64().unwrap_or(0);
    let subagents = if input["subagents"].is_array() || input["subagents"].is_object() {
        input["subagents"].clone()
    } else {
        Value::Null
    };

    json!({
        "version": 1,
        "source": "agy_statusline",
        "run_id": run_id,
        "conversation_id": conversation_id,
        "transcript_path": transcript_path,
        "model": {
            "id": model_id,
            "display_name": model_display,
            "effort": effort,
        },
        "context_window_size": context_window_size,
        "used_percentage": used_percentage,
        "current_usage": current_usage,
        "agent_state": agent_state,
        "tool_confirmation_pending": tool_confirmation_pending,
        "cycle_mode": cycle_mode,
        "subagents": subagents,
        "task_count": task_count,
        "observed_at": observed_at,
    })
}

fn record_sample(sample: &Value, run_id: &str, observed_at: f64) -> Result<()> {
    let folder = root().join(TELEMETRY_DIR);
    crate::platform::private_dir(&folder).map_err(|e| e.to_string())?;
    let path = hash_file(&folder, run_id);
    let _guard = lock(Some(&folder.join(".lock")))?;
    let previous = read_settings_file(&path);
    if previous
        .as_ref()
        .and_then(|prev| prev["observed_at"].as_f64())
        .is_some_and(|at| at > observed_at)
    {
        return Ok(());
    }
    let mut temp = tempfile::Builder::new()
        .prefix(".hgs-")
        .tempfile_in(&folder)
        .map_err(|e| e.to_string())?;
    let _ = crate::platform::make_private(temp.as_file());
    temp.write_all(sample.to_string().as_bytes())
        .map_err(|e| e.to_string())?;
    crate::platform::persist(temp, &path).map_err(|e| e.to_string())?;
    if previous.is_none() {
        prune_old_json(&folder);
    }
    Ok(())
}

fn record_identity(input: &Value, observed_at: f64) {
    let email = clean_str(&input["email"], 160);
    let plan_tier = clean_str(&input["plan_tier"], 120);
    if email.is_empty() && plan_tier.is_empty() {
        return;
    }
    let dir = root();
    if crate::platform::private_dir(&dir).is_err() {
        return;
    }
    let path = dir.join(IDENTITY_FILE);
    let payload = json!({
        "email": email,
        "plan_tier": plan_tier,
        "observed_at": observed_at,
    });
    if let Ok(mut temp) = tempfile::Builder::new()
        .prefix(".hgs-id-")
        .tempfile_in(&dir)
    {
        let _ = crate::platform::make_private(temp.as_file());
        if temp.write_all(payload.to_string().as_bytes()).is_ok() {
            let _ = crate::platform::persist(temp, &path);
        }
    }
}

fn matching_sample(record: &Value, sample: &Value, observed_at: f64) -> bool {
    if record["agent"] != "agy"
        || record["backend"] == "agy"
        || record["last_event_at"]
            .as_f64()
            .is_some_and(|at| at > observed_at)
    {
        return false;
    }
    let id = string(sample, "conversation_id");
    let current = string(record, "conversation_id");
    let expected = string(record, "expected_id");
    if id.is_empty() {
        return current.is_empty() && expected.is_empty();
    }
    uuid::Uuid::parse_str(id).is_ok_and(|uuid| uuid.to_string() == id)
        && (expected.is_empty() || id == expected)
        && (current.is_empty()
            || id == current
            || id == expected
            || clear_context::awaiting_start(record))
}

fn reconcile_session_record(record: &mut Value, sample: &Value, observed_at: f64) -> (bool, bool) {
    if !matching_sample(record, sample, observed_at) {
        return (false, false);
    }
    let mut changed = false;
    let mut confirmed_restore = false;

    let cid = sample["conversation_id"].as_str().unwrap_or("");
    if !cid.is_empty() {
        let current = string(record, "conversation_id").to_owned();
        let expected = string(record, "expected_id").to_owned();
        if cid != current {
            if expected.is_empty() || cid == expected || clear_context::awaiting_start(record) {
                // Bind newly created or rotated (e.g. /clear or --resume) conversation_id.
                record["conversation_id"] = json!(cid);
                record["conversation_state"] = json!("active");
                let cleanup_pending = clear_context::cleanup_pending(record);
                let map = record.as_object_mut().unwrap();
                for key in [
                    "expected_id",
                    "requested_id",
                    "session_end",
                    "pending_settings",
                    "resume_settings",
                    "compact_context_request",
                    "active_tools",
                    "prompt",
                    "last_message",
                    "input_pending_at",
                    "input_pending_request",
                    "input_pending_digest",
                    "input_pending_text_sha256",
                ] {
                    map.remove(key);
                }
                if !cleanup_pending {
                    map.remove("clear_context_request");
                }
                confirmed_restore = !string(record, "restore_archive_id").is_empty();
                changed = true;
            }
        } else if !expected.is_empty() && cid == expected {
            let map = record.as_object_mut().unwrap();
            map.remove("expected_id");
            map.remove("requested_id");
            map.remove("session_end");
            record["conversation_state"] = json!("active");
            confirmed_restore = true;
            changed = true;
        }
    }

    let transcript = sample["transcript_path"].as_str().unwrap_or("");
    if !cid.is_empty() && !transcript.is_empty() && transcript != string(record, "transcript") {
        record["transcript"] = json!(transcript);
        changed = true;
    }

    let model = sample["model"]["display_name"]
        .as_str()
        .filter(|s| !s.is_empty())
        .or_else(|| sample["model"]["id"].as_str().filter(|s| !s.is_empty()))
        .unwrap_or("");
    if !model.is_empty() && model != string(record, "model") {
        record["model"] = json!(model);
        changed = true;
    }

    let effort = sample["model"]["effort"].as_str().unwrap_or("");
    if !effort.is_empty() && effort::valid(effort) && effort != string(record, "effort") {
        record["effort"] = json!(effort);
        changed = true;
    }

    let agent_state = sample["agent_state"].as_str().unwrap_or("");
    let confirm = sample["tool_confirmation_pending"]
        .as_bool()
        .unwrap_or(false);
    let desired: Option<(&str, &str, bool)> = if confirm {
        Some(("busy", "approval", false))
    } else {
        match agent_state {
            "working" => Some(("busy", "working", false)),
            "tool_use" => Some(("busy", "tool", false)),
            "idle" => Some(("idle", "idle", true)),
            _ => None,
        }
    };
    if let Some((activity, phase, main_done)) = desired {
        if string(record, "activity") != activity || string(record, "phase") != phase {
            record["activity"] = json!(activity);
            record["phase"] = json!(phase);
            record["main_done"] = json!(main_done);
            // Keep `last_event_at` unset before the first conversation exists so
            // `input::first_message_candidate` allows sending the opening prompt.
            if !string(record, "conversation_id").is_empty() {
                record["last_event_at"] = json!(observed_at);
            }
            if main_done {
                record["active_tools"] = json!({});
            }
            changed = true;
        }
    }

    (changed, confirmed_restore)
}

/// Accept telemetry only for a live terminal binding. A stale status-line
/// process must not change a successor's usage, identity or restore state.
pub(super) fn run() -> Result<i32> {
    let (Some(name), Some(run_id)) = (nonempty_env("HGS_SESSION"), nonempty_env("HGS_RUN_ID"))
    else {
        return Ok(0);
    };
    let observed_at = now();
    let mut input = Vec::new();
    if io::stdin()
        .take(MAX_INPUT + 1)
        .read_to_end(&mut input)
        .map_err(|e| e.to_string())? as u64
        > MAX_INPUT
    {
        return Ok(0);
    }
    let Ok(payload) = serde_json::from_slice::<Value>(crate::state::without_bom(&input)) else {
        return Ok(0);
    };
    let sample = build_sample(&payload, &run_id, observed_at, &home());
    {
        let _guard = lock(None)?;
        let Some(mut record) = read_own_run(&name, &run_id)? else {
            return Ok(0);
        };
        if !matching_sample(&record, &sample, observed_at)
            || !terminating::completion_hook(&record, "StatusLine")
            || !process_alive(&record)
        {
            return Ok(0);
        }
        let (changed, confirmed_restore) =
            reconcile_session_record(&mut record, &sample, observed_at);
        if changed {
            write(&mut record)?;
            if confirmed_restore {
                let _ = archive::confirm_restore(&mut record);
            }
        }
    }
    let _ = record_sample(&sample, &run_id, observed_at);
    record_identity(&payload, observed_at);
    Ok(0)
}

pub(super) fn latest_sample(run_id: &str) -> Option<Value> {
    if run_id.is_empty() {
        return None;
    }
    let path = hash_file(&root().join(TELEMETRY_DIR), run_id);
    let mut bytes = Vec::new();
    fs::File::open(path)
        .ok()?
        .take(64 * 1024)
        .read_to_end(&mut bytes)
        .ok()?;
    let sample: Value = serde_json::from_slice(&bytes).ok()?;
    (sample["source"] == "agy_statusline" && string(&sample, "run_id") == run_id).then_some(sample)
}

pub(super) fn is_busy(record: &Value) -> bool {
    let Some(sample) = latest_sample(string(record, "run_id")) else {
        return false;
    };
    if sample["tool_confirmation_pending"]
        .as_bool()
        .unwrap_or(false)
    {
        return true;
    }
    matches!(
        sample["agent_state"].as_str().unwrap_or(""),
        "working" | "tool_use" | "authenticating"
    )
}

pub(super) fn confirmation_pending(record: &Value) -> bool {
    latest_sample(string(record, "run_id"))
        .and_then(|s| s["tool_confirmation_pending"].as_bool())
        .unwrap_or(false)
}

/// Apply live `agy` statusLine context-window capacity & usage to a session's usage payload.
pub(super) fn apply(record: &Value, usage: &mut Value) {
    if string(record, "agent") != "agy" {
        return;
    }
    let Some(sample) = latest_sample(string(record, "run_id")) else {
        return;
    };
    let cid = string(record, "conversation_id");
    let sample_cid = string(&sample, "conversation_id");
    if !cid.is_empty() && !sample_cid.is_empty() && cid != sample_cid {
        return;
    }
    let Some(limit) = positive_u64(&sample["context_window_size"]) else {
        return;
    };
    if !usage["context"].is_object() {
        usage["context"] = json!({});
    }
    usage["context"]["limit"] = json!(limit);
    usage["context"]["limit_source"] = json!("native_statusline");
    usage["context"]["limit_observed_at"] = sample["observed_at"].clone();
    let model = string(&sample["model"], "display_name");
    if !model.is_empty() {
        usage["context"]["limit_model"] = json!(model);
    }
    if let Some(pct) = sample["used_percentage"].as_f64() {
        usage["context"]["used_percent"] = json!(pct);
    }
    if usage["context"]["used"].is_null() {
        let current = &sample["current_usage"];
        let mut used = None;
        if let Some(input_tokens) = current["input_tokens"].as_u64() {
            let sum = input_tokens
                .saturating_add(current["cache_read_input_tokens"].as_u64().unwrap_or(0))
                .saturating_add(current["cache_creation_input_tokens"].as_u64().unwrap_or(0));
            if sum > 0 {
                used = Some(sum);
            }
        }
        if used.is_none() {
            if let Some(pct) = sample["used_percentage"].as_f64().filter(|p| *p > 0.0) {
                used = Some(((pct / 100.0) * (limit as f64)).round() as u64);
            }
        }
        if let Some(used) = used {
            usage["context"]["used"] = json!(used);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_statusline_transcript_path_missing_cli_suffix() {
        let tmp = tempfile::tempdir().unwrap();
        let cid = "11111111-2222-3333-4444-555555555555";
        let real = tmp
            .path()
            .join(".gemini")
            .join("antigravity-cli")
            .join("brain")
            .join(cid)
            .join(".system_generated")
            .join("logs")
            .join("transcript.jsonl");
        fs::create_dir_all(real.parent().unwrap()).unwrap();
        fs::write(&real, "{}\n").unwrap();

        let buggy = tmp
            .path()
            .join(".gemini")
            .join("antigravity")
            .join("brain")
            .join(cid)
            .join(".system_generated")
            .join("logs")
            .join("transcript.jsonl");
        let resolved =
            normalize_transcript_path_with_home(&buggy.to_string_lossy(), cid, tmp.path()).unwrap();
        assert_eq!(resolved, real);
    }

    #[test]
    fn never_adopts_an_unrelated_transcript_or_redirected_conversation() {
        let root = tempfile::tempdir().unwrap();
        let other = root.path().join("unrelated.jsonl");
        fs::write(&other, "private").unwrap();
        let hint = other.to_str().unwrap();
        let id = "11111111-2222-3333-4444-555555555555";
        assert!(normalize_transcript_path_with_home(hint, "..", root.path()).is_none());
        let target = normalize_transcript_path_with_home(hint, id, root.path()).unwrap();
        assert_ne!(target, other);
        #[cfg(unix)]
        {
            fs::create_dir_all(target.parent().unwrap()).unwrap();
            std::os::unix::fs::symlink(&other, &target).unwrap();
            assert!(normalize_transcript_path_with_home(hint, id, root.path()).is_none());
        }
    }

    #[test]
    fn builds_sample_from_statusline_payload() {
        let tmp = tempfile::tempdir().unwrap();
        let payload = json!({
            "conversation_id": "11111111-2222-3333-4444-555555555555",
            "transcript_path": "",
            "model": {"id": "Gemini 4 Neon (High)", "display_name": "Gemini 4 Neon (High)", "effort": "high"},
            "context_window": {
                "context_window_size": 1048576,
                "used_percentage": 1.25,
                "current_usage": {"input_tokens": 2000, "output_tokens": 100}
            },
            "agent_state": "tool_use",
            "tool_confirmation_pending": true,
            "cycle_mode": "accept-edits",
            "email": "user@example.com",
            "plan_tier": "Example Tier"
        });
        let sample = build_sample(&payload, "run-1", 100.0, tmp.path());
        assert_eq!(sample["source"], "agy_statusline");
        assert_eq!(sample["context_window_size"], 1048576);
        assert_eq!(sample["agent_state"], "tool_use");
        assert_eq!(sample["tool_confirmation_pending"], true);
        assert_eq!(sample["model"]["effort"], "high");
    }

    #[test]
    #[cfg(windows)]
    fn windows_quote_free_command_avoids_quotes_and_special_chars() {
        let cmd = quote_free_command(r"C:\tools\bin\hgs.exe", &["__state", "hook"]).unwrap();
        assert_eq!(cmd, "C:/tools/bin/hgs.exe __state hook");
        assert!(!cmd.contains('"'));
        assert!(quote_free_command(r"C:\bad%path\hgs.exe", &["__state", "hook"]).is_err());
    }

    #[test]
    fn agy_reconcile_confirms_resumed_expected_id_and_populates_context_used() {
        let cid = "11111111-2222-3333-4444-555555555555";
        let other = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
        let mut record = json!({
            "agent": "agy",
            "name": "agy/example/resumed",
            "conversation_id": cid,
            "expected_id": cid,
            "restore_archive_id": "99999999-8888-4777-8666-555555555555",
            "activity": "idle",
            "phase": "idle",
        });
        let mismatch_sample = json!({
            "conversation_id": other,
            "agent_state": "idle",
            "tool_confirmation_pending": false,
            "model": {"display_name": "Gemini 4 Neon (High)", "effort": "high"},
        });
        let (changed, confirmed) = reconcile_session_record(&mut record, &mismatch_sample, 100.0);
        assert_eq!(record["expected_id"], cid);
        assert_eq!(record["conversation_id"], cid);
        assert!(!confirmed);
        assert!(!changed);
        assert!(record.get("model").is_none());
        record.as_object_mut().unwrap().remove("expected_id");
        assert!(!matching_sample(&record, &mismatch_sample, 100.0));
        record["expected_id"] = json!(cid);

        let match_sample = json!({
            "conversation_id": cid,
            "agent_state": "idle",
            "tool_confirmation_pending": false,
            "model": {"display_name": "Gemini 4 Neon (High)", "effort": "high"},
            "context_window_size": 1_048_576,
            "used_percentage": 1.375,
            "current_usage": {"input_tokens": 10_300, "cache_read_input_tokens": 4_000}
        });
        let (changed, confirmed) = reconcile_session_record(&mut record, &match_sample, 101.0);
        assert!(changed);
        assert!(confirmed);
        assert!(record.get("expected_id").is_none());
        assert_eq!(record["conversation_state"], "active");

        let usage_sample = json!({
            "source": "agy_statusline",
            "run_id": "run-1",
            "conversation_id": cid,
            "context_window_size": 1_048_576,
            "used_percentage": 1.375,
            "current_usage": {"input_tokens": 10_300, "cache_read_input_tokens": 4_000},
            "model": {"display_name": "Gemini 4 Neon (High)"},
            "observed_at": 101.0,
        });
        let dir = tempfile::tempdir().unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "state::agy_statusline::tests::agy_apply_context_used_probe",
                "--ignored",
                "--nocapture",
            ])
            .env("HOME", dir.path())
            .env("USERPROFILE", dir.path())
            .env("HGS_STATE_DIR", dir.path().join("state"))
            .env("ZERUS_AGY_SL_SAMPLE", usage_sample.to_string())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "stdout={}\nstderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    #[ignore]
    fn agy_apply_context_used_probe() {
        let raw = std::env::var("ZERUS_AGY_SL_SAMPLE").unwrap();
        let sample: Value = serde_json::from_str(&raw).unwrap();
        record_sample(&sample, "run-1", 101.0).unwrap();
        let record = json!({"agent": "agy", "run_id": "run-1", "conversation_id": sample["conversation_id"]});
        let mut usage = json!({"status": "ok", "context": {}});
        apply(&record, &mut usage);
        assert_eq!(usage["context"]["used"], 14_300);
        assert_eq!(usage["context"]["limit"], 1_048_576);
    }

    #[test]
    fn agy_reconcile_ignores_transcript_when_conversation_id_empty() {
        let mut record = json!({
            "agent": "agy",
            "name": "agy/example/new",
            "activity": "idle",
            "phase": "idle",
        });
        let pre_cid = json!({
            "conversation_id": "",
            "transcript_path": "/placeholder/.gemini/antigravity/brain/.system_generated/logs/transcript.jsonl",
            "agent_state": "idle",
        });
        let (changed, _) = reconcile_session_record(&mut record, &pre_cid, 100.0);
        assert!(record.get("transcript").is_none());
        assert!(!changed);
        assert!(record.get("model").is_none());

        let cid = "11111111-2222-3333-4444-555555555555";
        let real_path = "/real/.gemini/antigravity-cli/brain/11111111-2222-3333-4444-555555555555/.system_generated/logs/transcript.jsonl";
        let with_cid = json!({
            "conversation_id": cid,
            "transcript_path": real_path,
            "agent_state": "idle",
        });
        let (changed, _) = reconcile_session_record(&mut record, &with_cid, 101.0);
        assert!(changed);
        assert_eq!(record["transcript"], real_path);
    }
}
