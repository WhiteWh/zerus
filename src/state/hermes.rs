//! Hermes runs turns for multiple sessions in one runtime per profile. Its
//! process environment may describe another run. Use the native session's
//! title and the exact Zerus binding, never the runtime's session label.
//! The managed layer contains only tracking hooks. Hermes owns consent.
use super::*;
use std::fs;
use std::io::{BufRead, BufReader, Read as _, Write as _};

pub(super) const AGENT: &str = "hermes";

/// Hermes events hgs registers, as Hermes names them.
pub(super) const HOOK_EVENTS: &[&str] = &[
    "on_session_open",
    "pre_llm_call",
    "post_llm_call",
    "pre_tool_call",
    "post_tool_call",
    "pre_approval_request",
    "post_approval_response",
    "on_human_input_request",
    "on_human_input_resolved",
    "on_session_end",
    "on_session_finalize",
];

/// The Claude-shaped events a Hermes session produces.
pub(super) const TRACKED: &[&str] = &[
    "SessionStart",
    "SessionEnd",
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "PermissionRequest",
    "PermissionResult",
    "Stop",
    "StopFailure",
];

/// The hgs conversation of a Hermes session: a UUID from the SHA-256 of a
/// fixed prefix and the Hermes id, so the same session is always the same
/// conversation.
pub(super) fn conversation_id(native: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(format!("zerus-hermes-conversation\n{native}").as_bytes());
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    uuid::Builder::from_random_bytes(bytes)
        .into_uuid()
        .to_string()
}

fn transcripts() -> PathBuf {
    root().join("hermes-transcripts")
}

/// The Claude-format transcript hgs keeps for a Hermes conversation.
pub(super) fn transcript(conversation: &str) -> PathBuf {
    transcripts().join(format!("{conversation}.jsonl"))
}

/// The Hermes session a conversation came from, from its transcript's first line.
pub(super) fn native_id(conversation: &str) -> Option<String> {
    if !session_id::canonical(conversation) {
        return None;
    }
    let file = crate::platform::no_follow(fs::OpenOptions::new().read(true))
        .open(transcript(conversation))
        .ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut first = String::new();
    BufReader::new(file.take(64 * 1024))
        .read_line(&mut first)
        .ok()?;
    let header: Value = serde_json::from_str(first.trim()).ok()?;
    (header["type"] == "hermes-session" && header["sessionId"] == conversation)
        .then(|| string(&header, "hermes_session_id").to_owned())
        .filter(|id| valid_native(id) && conversation_id(id) == conversation)
}

fn valid_native(id: &str) -> bool {
    id.strip_prefix("local-").is_some_and(|suffix| {
        suffix.len() == 64
            && suffix
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

/// Append one Claude-format line, writing the transcript's header first.
fn append(conversation: &str, native: &str, line: &Value) -> Result<()> {
    let path = transcript(conversation);
    private_dir(&transcripts())?;
    let _guard = lock(Some(&path.with_extension("lock")))?;
    let mut options = fs::OpenOptions::new();
    crate::platform::private_open(options.create(true).append(true));
    let mut file = crate::platform::no_follow(&mut options)
        .open(&path)
        .map_err(|e| e.to_string())?;
    let metadata = file.metadata().map_err(|e| e.to_string())?;
    if !metadata.is_file()
        || (metadata.len() != 0 && native_id(conversation).as_deref() != Some(native))
    {
        return Err("Hermes transcript identity changed".into());
    }
    if metadata.len() == 0 {
        let header = json!({"type":"hermes-session","sessionId":conversation,"hermes_session_id":native,"timestamp":now()});
        writeln!(file, "{header}").map_err(|e| e.to_string())?;
    }
    writeln!(file, "{line}").map_err(|e| e.to_string())
}

/// The newest reply in a conversation's transcript, read from its last 256 KiB.
fn last_reply(conversation: &str) -> Option<String> {
    use std::io::{Seek, SeekFrom};
    let mut file = crate::platform::no_follow(fs::OpenOptions::new().read(true))
        .open(transcript(conversation))
        .ok()?;
    let length = file.metadata().ok()?.len();
    file.seek(SeekFrom::Start(length.saturating_sub(256 * 1024)))
        .ok()?;
    let mut tail = Vec::new();
    file.take(256 * 1024).read_to_end(&mut tail).ok()?;
    for bytes in tail
        .split(|b| *b == b'\n')
        .rev()
        .filter(|line| !line.is_empty())
    {
        let line: Value = serde_json::from_slice(bytes).ok()?;
        match string(&line, "type") {
            "assistant" => {
                return line["message"]["content"][0]["text"]
                    .as_str()
                    .map(str::to_owned)
            }
            "user" | "hermes-open" => break,
            _ => {}
        }
    }
    None
}

/// The Claude-shaped event of one Hermes hook payload, or None when hgs takes
/// nothing from it. A turn's prompt and reply are added to the transcript.
pub(super) fn translate(payload: &Value) -> Result<Option<Value>> {
    let native = string(payload, "session_id");
    if !valid_native(native) {
        return Ok(None);
    }
    let conversation = conversation_id(native);
    let extra = &payload["extra"];
    let base = |name: &str| {
        json!({
            "hook_event_name": name,
            "session_id": conversation,
            "transcript_path": transcript(&conversation).to_string_lossy(),
            "hermes_session_id": native,
        })
    };
    let tool_id = string(extra, "tool_call_id");
    let event = match string(payload, "hook_event_name") {
        "on_session_open" => {
            let mut event = base("SessionStart");
            event["source"] = json!(if string(extra, "reason") == "create" {
                "startup"
            } else {
                "resume"
            });
            // The transcript exists from the start, so a resume finds its id.
            append(
                &conversation,
                native,
                &json!({"type":"hermes-open","sessionId":conversation,"timestamp":now()}),
            )?;
            event
        }
        "pre_llm_call" => {
            let prompt = string(extra, "user_message");
            append(
                &conversation,
                native,
                &json!({
                "type":"user","sessionId":conversation,"uuid":uuid::Uuid::new_v4().to_string(),"timestamp":now(),
                "message":{"role":"user","content":prompt}}),
            )?;
            let mut event = base("UserPromptSubmit");
            event["prompt"] = json!(prompt);
            event
        }
        "post_llm_call" => {
            let reply = string(extra, "assistant_response");
            if !reply.trim().is_empty() {
                append(
                    &conversation,
                    native,
                    &json!({
                    "type":"assistant","sessionId":conversation,"uuid":uuid::Uuid::new_v4().to_string(),"timestamp":now(),
                    "message":{"role":"assistant","content":[{"type":"text","text":reply}]}}),
                )?;
            }
            return Ok(None);
        }
        "pre_tool_call" | "post_tool_call" => {
            let mut event = base(if string(payload, "hook_event_name") == "pre_tool_call" {
                "PreToolUse"
            } else {
                "PostToolUse"
            });
            event["tool_name"] = json!(string(payload, "tool_name"));
            event["tool_input"] = payload["tool_input"].clone();
            event["tool_use_id"] = json!(tool_id);
            event
        }
        "pre_approval_request" => {
            let mut event = base("PermissionRequest");
            event["tool_name"] = json!("terminal");
            event["tool_input"] = json!({"command": string(extra, "command"), "description": string(extra, "description")});
            event["tool_use_id"] = json!(tool_id);
            event
        }
        // A clarifying question waits for the person like Claude's
        // AskUserQuestion; an approval's request is pre_approval_request's.
        "on_human_input_request" if string(extra, "kind") == "clarify" => {
            let mut event = base("PermissionRequest");
            event["tool_name"] = json!("AskUserQuestion");
            event["tool_input"] = json!({"question": string(extra, "prompt")});
            event["tool_use_id"] = json!(string(extra, "request_id"));
            event
        }
        "post_approval_response" | "on_human_input_resolved" => base("PermissionResult"),
        "on_session_end" => {
            let failed = extra["failed"] == true;
            let mut event = base(if failed { "StopFailure" } else { "Stop" });
            if failed {
                event["error"] = json!(string(extra, "turn_exit_reason"));
            } else if let Some(reply) = last_reply(&conversation) {
                // The turn's reply came with post_llm_call, before its end.
                event["last_assistant_message"] = json!(reply);
            }
            event
        }
        "on_session_finalize" => base("SessionEnd"),
        _ => return Ok(None),
    };
    Ok(Some(event))
}

/// The title a fresh hgs start gives its Hermes session (`chat -c TITLE
/// --create-if-missing`): hgs's durable session ID and the run, so a hook can
/// name the session whatever process runs it. Hermes runs a turn in a
/// runtime shared by every client of its home, started with the first
/// client's environment, so a hook's `HGS_SESSION` may be another session's.
pub(super) fn session_title(session: &str, run: &str) -> String {
    format!("zerus-{session}-{run}")
}

/// A fresh start names its new Hermes session; a resume keeps its own.
pub(super) fn name_session(argv: &mut Vec<String>, session: &str, run: &str) {
    let chosen = argv.iter().any(|arg| {
        let key = arg.split('=').next().unwrap_or(arg);
        ["-c", "--continue", "-r", "--resume", "-q", "--query", "-z"].contains(&key)
    });
    if !chosen && uuid::Uuid::parse_str(session).is_ok() {
        if !argv.iter().any(|arg| arg == "chat") {
            argv.insert(crate::project_launcher::program_words(argv), "chat".into());
        }
        argv.extend([
            "-c".into(),
            session_title(session, run),
            "--create-if-missing".into(),
        ]);
    }
}

/// A live initial binding must have the complete current launch title. Once
/// bound, including across resume, only that exact native conversation can
/// update the record. A different run's title alone grants no authority.
fn owned(record: &Value, title: &str, native: &str) -> bool {
    let run = string(record, "run_id");
    let session = string(record, "session_id");
    if !session_id::canonical(run)
        || string(record, "agent") != AGENT
        || owner_session(title) != Some(session)
        || !valid_native(native)
    {
        return false;
    }
    let conversation = string(record, "conversation_id");
    let expected = string(record, "expected_id");
    let id = conversation_id(native);
    if !expected.is_empty() && expected != id {
        return false;
    }
    if !conversation.is_empty() {
        return conversation == id;
    }
    title == session_title(session, run) || expected == id
}

pub(super) fn owner(native: &str) -> Option<(String, String, bool)> {
    if !valid_native(native) {
        return None;
    }
    let database = hermes_home().join("state.db");
    if !fs::symlink_metadata(&database).ok()?.is_file() {
        return None;
    }
    let connection = rusqlite::Connection::open_with_flags(
        &database,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .ok()?;
    connection
        .busy_timeout(std::time::Duration::from_millis(100))
        .ok()?;
    // The creation hook can narrowly precede the title's commit.
    let title = (0..5).find_map(|attempt| {
        if attempt > 0 {
            std::thread::sleep(std::time::Duration::from_millis(80));
        }
        connection
            .query_row(
                "SELECT title FROM sessions WHERE id = ?1 AND length(title) <= 80",
                [native],
                |row| row.get::<_, Option<String>>(0),
            )
            .ok()
            .flatten()
    })?;
    let session = owner_session(&title)?;
    let record = super::session_index::find(session)?.record;
    if !owned(&record, &title, native)
        || !attempts::agent_home_matches(&record, AGENT).ok()?
        || !process_alive(&record)
    {
        return None;
    }
    let (name, run) = (string(&record, "name"), string(&record, "run_id"));
    if name.is_empty() {
        return None;
    }
    std::env::set_var("HGS_SESSION", name);
    std::env::set_var("HGS_RUN_ID", run);
    std::env::set_var("HGS_SESSION_ID", session);
    let needs_start = string(&record, "conversation_id").is_empty()
        || !string(&record, "expected_id").is_empty();
    Some((name.to_owned(), run.to_owned(), needs_start))
}

fn owner_session(title: &str) -> Option<&str> {
    let rest = title.strip_prefix("zerus-")?;
    let id = rest.get(..36)?;
    let run = rest.get(36..)?.strip_prefix('-')?;
    // Old preview titles used an eight-character suffix. They can identify
    // an already bound conversation but cannot establish a fresh binding.
    (session_id::canonical(id)
        && (session_id::canonical(run)
            || (run.len() == 8 && run.bytes().all(|b| b.is_ascii_hexdigit()))))
    .then_some(id)
}

/// The Hermes home of this launch: `HERMES_HOME`, else Hermes's default.
/// The native session table has disjoint input, cache read and cache write
/// counters. Look up only the exact session named by the verified hook.
pub(crate) fn hermes_totals(record: &Value, hook: &Value) -> Option<Value> {
    let native = string(hook, "hermes_session_id");
    if !valid_native(native) || record["conversation_id"] != conversation_id(native) {
        return None;
    }
    let database = hermes_home().join("state.db");
    session_totals(&database, native)
}

fn session_totals(database: &Path, native: &str) -> Option<Value> {
    if !fs::symlink_metadata(database).ok()?.is_file() {
        return None;
    }
    let db = rusqlite::Connection::open_with_flags(
        database,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW,
    ).ok()?;
    db.busy_timeout(std::time::Duration::ZERO).ok()?;
    db.query_row(
        "SELECT input_tokens,output_tokens,cache_read_tokens,cache_write_tokens,reasoning_tokens,substr(model,1,97) FROM sessions WHERE id=?",
        [native], |row| {
            let count = |i| row.get::<_, u64>(i);
            Ok(json!({"uncached_input":count(0)?, "output":count(1)?, "cache_read":count(2)?,
                "cache_write":count(3)?, "reasoning":row.get::<_,Option<u64>>(4)?, "model":row.get::<_,Option<String>>(5)?}))
        }
    ).ok()
}

fn hermes_home() -> PathBuf {
    if let Some(home) = nonempty_env("HERMES_HOME") {
        return PathBuf::from(home);
    }
    if cfg!(windows) {
        if let Some(local) = nonempty_env("LOCALAPPDATA") {
            return PathBuf::from(local).join("hermes");
        }
    }
    home().join(".hermes")
}

/// The command a Hermes hook runs: hgs's own `__state hook`.
fn hook_command(executable: &str) -> String {
    if cfg!(windows) {
        format!("\"{executable}\" __state hook")
    } else {
        format!("'{}' __state hook", executable.replace('\'', r"'\''"))
    }
}

/// hgs's managed layer: only its hooks.
pub(super) fn managed_config(command: &str) -> Value {
    let hooks: serde_json::Map<String, Value> = HOOK_EVENTS
        .iter()
        .map(|event| {
            (
                (*event).to_owned(),
                json!([{"command": command, "timeout": 30}]),
            )
        })
        .collect();
    json!({"hooks": hooks})
}

/// An existing managed policy or native hook collection takes priority.
/// Never change the person's config or their shell-hook allowlist.
pub(super) fn prepare(executable: &str) -> Result<()> {
    if nonempty_env("HERMES_MANAGED_DIR").is_some()
        || (cfg!(unix) && Path::new("/etc/hermes").try_exists().unwrap_or(true))
    {
        return Err("Hermes has a managed configuration. Tracking cannot replace it.".into());
    }
    if let Some(bytes) = hook_health::read_bounded(&hermes_home().join("config.yaml"), 1 << 20)? {
        let text =
            std::str::from_utf8(&bytes).map_err(|_| "Cannot inspect the Hermes configuration")?;
        // Never overlay an existing hook list (including aliases or escaped
        // YAML keys). Managed lists replace, rather than extend, user lists.
        if text.contains("hooks") || text.contains("<<") || text.contains('\\') {
            return Err("Hermes already has hooks or an ambiguous configuration. Tracking cannot replace them.".into());
        }
    }
    let command = hook_command(executable);
    let dir = absolute_root()?.join("hermes-managed");
    private_dir(&dir)?;
    let wanted = format!(
        "{}\n",
        serde_json::to_string_pretty(&managed_config(&command)).map_err(|e| e.to_string())?
    );
    let path = dir.join("config.yaml");
    if hook_health::read_bounded(&path, 1 << 20)?.as_deref() != Some(wanted.as_bytes()) {
        atomic(&path, &wanted)?;
    }
    std::env::set_var("HERMES_MANAGED_DIR", &dir);
    eprintln!("hgs: review the tracking hooks in Hermes before approving them");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const NATIVE: &str = "local-0a18fd4b950342dc23670e318f562207594daeb1c4d5ad3d85f36cca4dbd8230";

    fn payload(event: &str, extra: Value) -> Value {
        json!({"hook_event_name":event,"tool_name":null,"tool_input":null,"session_id":NATIVE,"cwd":"C:\\x","profile":"default","extra":extra})
    }

    #[test]
    fn totals_use_only_the_named_session_and_require_native_counters() {
        let temp = tempfile::tempdir().unwrap();
        let database = temp.path().join("state.db");
        let db = rusqlite::Connection::open(&database).unwrap();
        db.execute_batch("CREATE TABLE sessions (id TEXT PRIMARY KEY, model TEXT, input_tokens INTEGER,
            output_tokens INTEGER, cache_read_tokens INTEGER, cache_write_tokens INTEGER, reasoning_tokens INTEGER);
            INSERT INTO sessions VALUES ('one','qwen3',12,4,3,1,2),('two','qwen3',999,4,3,1,2)").unwrap();
        assert_eq!(session_totals(&database, "one").unwrap(), json!({
            "model":"qwen3","uncached_input":12,"output":4,"cache_read":3,"cache_write":1,"reasoning":2
        }));
        assert!(session_totals(&database, "missing").is_none());
        db.execute_batch("DROP TABLE sessions").unwrap();
        assert!(session_totals(&database, "one").is_none());
    }

    #[test]
    fn a_hermes_session_is_one_stable_uuid_conversation() {
        let id = conversation_id(NATIVE);
        assert!(uuid::Uuid::parse_str(&id).is_ok());
        assert_eq!(id, conversation_id(NATIVE));
        assert_ne!(id, conversation_id("local-other"));
        assert!(valid_native(NATIVE) && !valid_native("") && !valid_native("a b"));
    }

    #[test]
    fn hermes_events_become_the_events_hgs_tracks() {
        let _guard = crate::accounts::ENV_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let old = std::env::var("HGS_STATE_DIR").ok();
        std::env::set_var("HGS_STATE_DIR", dir.path());
        let conversation = conversation_id(NATIVE);
        let open = translate(&payload("on_session_open", json!({"reason":"create"})))
            .unwrap()
            .unwrap();
        assert_eq!(
            (open["hook_event_name"].as_str(), open["source"].as_str()),
            (Some("SessionStart"), Some("startup"))
        );
        assert_eq!(open["session_id"], conversation);
        let resumed = translate(&payload("on_session_open", json!({"reason":"resume"})))
            .unwrap()
            .unwrap();
        assert_eq!(resumed["source"], "resume");
        let prompt = translate(&payload("pre_llm_call", json!({"user_message":"Say hi"})))
            .unwrap()
            .unwrap();
        assert_eq!(
            (
                prompt["hook_event_name"].as_str(),
                prompt["prompt"].as_str()
            ),
            (Some("UserPromptSubmit"), Some("Say hi"))
        );
        assert!(translate(&payload(
            "post_llm_call",
            json!({"assistant_response":"Hi there"})
        ))
        .unwrap()
        .is_none());
        let mut tool = payload("pre_tool_call", json!({"tool_call_id":"call_1"}));
        tool["tool_name"] = json!("terminal");
        tool["tool_input"] = json!({"command":"echo hi"});
        let tool = translate(&tool).unwrap().unwrap();
        assert_eq!(
            (
                tool["hook_event_name"].as_str(),
                tool["tool_use_id"].as_str()
            ),
            (Some("PreToolUse"), Some("call_1"))
        );
        assert_eq!(tool["tool_input"]["command"], "echo hi");
        let ask = translate(&payload(
            "pre_approval_request",
            json!({"command":"rm -rf x","tool_call_id":"call_1"}),
        ))
        .unwrap()
        .unwrap();
        assert_eq!(
            (
                ask["hook_event_name"].as_str(),
                ask["tool_input"]["command"].as_str()
            ),
            (Some("PermissionRequest"), Some("rm -rf x"))
        );
        assert!(translate(&payload(
            "on_human_input_request",
            json!({"kind":"approval"})
        ))
        .unwrap()
        .is_none());
        let clarify = translate(&payload(
            "on_human_input_request",
            json!({"kind":"clarify","prompt":"Which?","request_id":"r1"}),
        ))
        .unwrap()
        .unwrap();
        assert_eq!(clarify["tool_name"], "AskUserQuestion");
        assert_eq!(
            translate(&payload("post_approval_response", json!({})))
                .unwrap()
                .unwrap()["hook_event_name"],
            "PermissionResult"
        );
        let stop = translate(&payload(
            "on_session_end",
            json!({"completed":true,"failed":false}),
        ))
        .unwrap()
        .unwrap();
        assert_eq!(
            (
                stop["hook_event_name"].as_str(),
                stop["last_assistant_message"].as_str()
            ),
            (Some("Stop"), Some("Hi there"))
        );
        let failed = translate(&payload(
            "on_session_end",
            json!({"failed":true,"turn_exit_reason":"api_error"}),
        ))
        .unwrap()
        .unwrap();
        assert_eq!(
            (failed["hook_event_name"].as_str(), failed["error"].as_str()),
            (Some("StopFailure"), Some("api_error"))
        );
        assert_eq!(
            translate(&payload("on_session_finalize", json!({})))
                .unwrap()
                .unwrap()["hook_event_name"],
            "SessionEnd"
        );
        assert!(translate(&payload("on_session_start", json!({})))
            .unwrap()
            .is_none());
        // The transcript holds the turn in Claude's format and names the session.
        assert_eq!(native_id(&conversation).as_deref(), Some(NATIVE));
        let text = fs::read_to_string(transcript(&conversation)).unwrap();
        let lines: Vec<Value> = text
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let user = lines.iter().find(|line| line["type"] == "user").unwrap();
        assert_eq!(user["message"]["content"], "Say hi");
        let reply = lines
            .iter()
            .find(|line| line["type"] == "assistant")
            .unwrap();
        assert_eq!(reply["message"]["content"][0]["text"], "Hi there");
        assert!(lines.iter().all(|line| line["sessionId"] == conversation));
        translate(&payload(
            "pre_llm_call",
            json!({"user_message":"Another prompt"}),
        ))
        .unwrap();
        assert_eq!(
            last_reply(&conversation),
            None,
            "a prior turn cannot answer this prompt"
        );
        assert!(native_id("../other").is_none());
        match old {
            Some(value) => std::env::set_var("HGS_STATE_DIR", value),
            None => std::env::remove_var("HGS_STATE_DIR"),
        }
    }

    #[test]
    fn a_fresh_start_names_its_hermes_session_and_a_resume_keeps_its_own() {
        let session = "f2e7d6e8-2a34-46a3-92ae-e633cd46e63c";
        let title = session_title(session, "df392d1c-c521-4d60-92e2-cd69af50d3a3");
        assert_eq!(
            title,
            "zerus-f2e7d6e8-2a34-46a3-92ae-e633cd46e63c-df392d1c-c521-4d60-92e2-cd69af50d3a3"
        );
        assert_eq!(owner_session(&title), Some(session));
        assert_eq!(owner_session("OK from fake #7"), None);
        assert_eq!(owner_session("zerus-not-a-uuid"), None);
        let mut fresh = vec!["hermes".to_owned(), "--yolo".to_owned()];
        name_session(&mut fresh, session, "df392d1c-c521-4d60-92e2-cd69af50d3a3");
        assert_eq!(
            fresh[1..],
            [
                "chat",
                "--yolo",
                "-c",
                title.as_str(),
                "--create-if-missing"
            ]
        );
        let mut resumed = vec![
            "hermes".to_owned(),
            "--resume".to_owned(),
            NATIVE.to_owned(),
        ];
        name_session(&mut resumed, session, "df392d1c");
        assert_eq!(resumed.len(), 3, "a resume opens its own session");
    }

    #[test]
    fn the_managed_layer_holds_only_hgs_hooks() {
        let command = hook_command(r"C:\Program Files\Zerus\hgs.exe");
        let layer = managed_config(&command);
        assert_eq!(layer.as_object().unwrap().len(), 1);
        assert_eq!(layer["hooks"].as_object().unwrap().len(), HOOK_EVENTS.len());
        assert_eq!(layer["hooks"]["pre_llm_call"][0]["command"], command);
        if cfg!(windows) {
            assert_eq!(command, r#""C:\Program Files\Zerus\hgs.exe" __state hook"#);
        }
    }

    #[test]
    fn only_a_current_title_or_confirmed_native_conversation_can_claim_a_hook() {
        let session = "f2e7d6e8-2a34-46a3-92ae-e633cd46e63c";
        let run = "df392d1c-c521-4d60-92e2-cd69af50d3a3";
        let title = session_title(session, run);
        let mut record = json!({"agent":"hermes","session_id":session,"run_id":run});
        assert!(owned(&record, &title, NATIVE));
        assert!(!owned(&record, &format!("{title}-suffix"), NATIVE));
        assert!(!owned(&record, &session_title(session, "df392d1c"), NATIVE));
        record["run_id"] = json!(uuid::Uuid::new_v4().to_string());
        assert!(!owned(&record, &title, NATIVE));
        record["expected_id"] = json!(conversation_id(NATIVE));
        assert!(owned(&record, &title, NATIVE));
        record["conversation_id"] = json!(conversation_id(NATIVE));
        assert!(!owned(&record, &title, &NATIVE.replace("0a18", "0a19")));
        record["agent"] = json!("claude");
        assert!(!owned(&record, &title, NATIVE));
        assert!(!valid_native("../other"));
        assert!(!valid_native("--yolo"));
    }
}
