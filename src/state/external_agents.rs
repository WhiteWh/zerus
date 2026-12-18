//! Nested agent CLIs and native Codex children inherit the HGS run token. Their
//! SessionStart must never rebind the parent conversation.
use super::*;
use std::io::{BufRead, BufReader};

mod codex_wrapper;

#[derive(Clone, Copy)]
struct Caller {
    pid: u32,
    provider: &'static str,
    headless: bool,
    /// Another program, such as a tool's shell, separates this agent from a
    /// process of the same agent above it: a tool started it, not the
    /// session's agent or that agent's own wrapper.
    nested: bool,
}

fn native_caller(pid: u32, argv: &[String]) -> Option<Caller> {
    let executable = crate::platform::program_name(Path::new(argv.first()?))?;
    // Qwen Code runs as Node.js with its package's entry script, after any
    // Node.js options of its own (`--expose-gc`).
    if executable.trim_end_matches(".exe") == "node"
        && argv.iter().skip(1).any(|arg| arg.replace('\\', "/").contains("/@qwen-code/qwen-code/"))
    {
        return Some(Caller { pid, provider: "qwen", headless: false, nested: false });
    }
    // macOS framework builds run python3 scripts as .../Python.app/Contents/MacOS/Python.
    let offset = if executable == "node" || executable.to_ascii_lowercase().starts_with("python") { 1 } else { 0 };
    let name = crate::platform::program_name(Path::new(argv.get(offset)?))?;
    let provider = match name.as_str() {
        "codex" | "codex.exe" | "codex.js" => "codex",
        "claude" | "claude.exe" => "claude",
        "kimi" | "kimi-code" => "kimi",
        _ => return None,
    };
    let mut args = argv.iter().skip(offset + 1);
    let headless = provider == "codex" && loop {
        let Some(arg) = args.next() else { break false; };
        if arg == "--" { break false; }
        if ["-c", "--config", "-C", "--cd", "-m", "--model", "-p", "--profile",
            "-s", "--sandbox", "-a", "--ask-for-approval", "--enable", "--disable",
            "--add-dir", "--local-provider"].contains(&arg.as_str()) {
            args.next();
        } else if arg.starts_with('-') {
            // Known switches and --option=value cannot consume the next word.
            if !arg.contains('=') && !["--no-daemon", "--no-alt-screen", "--oss", "--search",
                "--dangerously-bypass-hook-trust", "--dangerously-bypass-approvals-and-sandbox",
                "--full-auto"].contains(&arg.as_str()) { break false; }
        } else { break ["exec", "e", "review", "app-server"].contains(&arg.as_str()); }
    };
    Some(Caller { pid, provider, headless, nested: false })
}

fn ancestry(root: u32, mut pid: u32, mut read: impl FnMut(u32) -> Option<(u32, Vec<String>)>) -> Option<Caller> {
    let mut caller: Option<Caller> = None;
    let mut gap = false;
    for _ in 0..64 {
        let (parent, argv) = read(pid)?;
        match (caller.as_mut(), native_caller(pid, &argv)) {
            (None, found) => caller = found,
            (Some(_), None) => gap = true,
            (Some(nearest), Some(above)) if gap && above.provider == nearest.provider => nearest.nested = true,
            _ => {}
        }
        if pid == root { return caller; }
        if parent == pid || parent <= 1 { return None; }
        pid = parent;
    }
    None
}

fn caller(record: &Value) -> Option<Caller> {
    if !process_alive(record) { return None; }
    ancestry(u32::try_from(record["pid"].as_u64()?).ok()?, crate::platform::parent_process_id(), crate::platform::parent_and_argv)
}

/// Re-establish the supervised interactive executable, including a persistent
/// npm wrapper. Never select one of several children by name or age.
pub(super) fn supervised_codex(record: &Value) -> Option<u32> {
    checked_codex(record).ok()
}

pub(super) fn checked_codex(record: &Value) -> Result<u32> {
    use crate::platform;
    let id = |value: &Value| value["pid"].as_u64().and_then(|pid| u32::try_from(pid).ok()).ok_or("Missing process ID");
    let root = id(record)?;
    let supervisor = &record["supervisor"];
    let parent = id(supervisor)?;
    if record["agent"] != "codex" || !process_alive(record) {
        return Err("Codex launch identity changed".into());
    }
    if parent <= 1 || string(supervisor, "start").is_empty()
        || process_start(parent) != string(supervisor, "start")
        || platform::process_identity(root).is_none_or(|p| p.parent != parent)
    {
        return Err("Codex supervisor identity changed".into());
    }
    let image = platform::describe(root).ok_or("Cannot inspect launch image")?;
    let pid = match platform::program_name(Path::new(&image.executable)).as_deref() {
        Some("codex") => root,
        Some("node") => {
            let table = platform::process_table()?;
            let mut children = table.values().filter(|row| row.parent == root);
            let pid = children.next().ok_or("Missing native process")?.pid;
            if children.next().is_some() {
                return Err("Ambiguous npm wrapper children".into());
            }
            if !codex_wrapper::owns(root, pid) {
                return Err("Cannot verify npm package and forwarded arguments".into());
            }
            pid
        }
        _ => return Err("Unrecognized launch image".into()),
    };
    let (_, argv) = platform::parent_and_argv(pid).ok_or("Missing native arguments")?;
    let source = native_caller(pid, &argv).ok_or("Unrecognized native arguments")?;
    if source.provider != "codex" || source.headless || !process_alive(record) {
        return Err("Not the original interactive Codex process".into());
    }
    Ok(pid)
}

pub(super) fn codex_hook_pid(record: &Value) -> Option<u32> {
    let source = caller(record)?;
    (source.provider == "codex" && !source.headless && !source.nested).then_some(source.pid)
}

pub(super) fn main_codex_hook(record: &Value) -> bool {
    // A nested interactive Codex may inherit the token and open files, but it
    // cannot speak for the original supervised process's clear transition.
    caller(record).is_some_and(|source| source.provider == "codex" && !source.headless
        && record["pid"].as_u64() == Some(u64::from(source.pid)))
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) fn background_claude_hook(pid: u32) -> bool {
    ancestry(
        pid,
        crate::platform::parent_process_id(),
        crate::platform::parent_and_argv,
    )
    .is_some_and(|source| source.pid == pid && source.provider == "claude")
}

// An inherited HGS token is not proof that a new same-provider conversation
// belongs to the interactive parent. Codex records its headless entry point in
// the rollout header; /new and /clear still use the interactive source.
fn codex_metadata(event: &Value) -> Option<Value> {
    let path = Path::new(string(event, "transcript_path"));
    if !path.is_absolute() { return None; }
    let file = std::fs::File::open(path).ok()?;
    let mut line = String::new();
    BufReader::new(file.take(256 * 1024)).read_line(&mut line).ok()?;
    if !line.ends_with('\n') { return None; }
    let meta: Value = serde_json::from_str(&line).ok()?;
    (meta["type"] == "session_meta")
        .then(|| meta["payload"].clone())
}

fn codex_subagent(meta: &Value) -> bool {
    meta["source"].get("subagent").is_some()
}

fn codex_parent(meta: &Value, parent: &str) -> bool {
    let parents: Vec<_> = [meta.get("parent_thread_id"),
        meta["source"]["subagent"]["thread_spawn"].get("parent_thread_id")]
        .into_iter().flatten().collect();
    !parent.is_empty() && !parents.is_empty() && parents.iter().all(|id| id.as_str() == Some(parent))
}

fn provider(event: &Value) -> Option<&'static str> {
    // Hgs's own translation of a Hermes hook names its session.
    if !string(event, "hermes_session_id").is_empty() {
        return Some("hermes");
    }
    let id = string(event, "session_id");
    if id
        .strip_prefix("session_")
        .is_some_and(|v| uuid::Uuid::parse_str(v).is_ok())
    {
        return Some("kimi");
    }
    let path = Path::new(string(event, "transcript_path"));
    if path
        .file_name()
        .is_some_and(|name| name.to_string_lossy().starts_with("rollout-"))
    {
        return Some("codex");
    }
    // Qwen Code's chat log below its home (`/clear` starts a new session ID
    // there, after `SessionEnd("clear")`; Qwen Code 0.27.4).
    let qwen = nonempty_env("QWEN_HOME").map(PathBuf::from).unwrap_or_else(|| home().join(".qwen"));
    if path.is_absolute() && path.starts_with(&qwen) && uuid::Uuid::parse_str(id).is_ok() {
        return Some("qwen");
    }
    let claude = nonempty_env("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".claude"));
    if path.is_absolute() && path.starts_with(claude) && uuid::Uuid::parse_str(id).is_ok() {
        return Some("claude");
    }
    None
}

/// Only the supervised native process can replace an established conversation.
/// Initial binding and same-conversation hooks retain their startup behavior.
pub(super) fn main_start(record: &Value, event: &Value) -> bool {
    if codex_metadata(event).as_ref().is_some_and(|meta| meta["id"] != event["session_id"] || codex_subagent(meta))
        || (record["agent"] == "codex" && record["subagents"].get(string(event, "session_id"))
            .is_some_and(|child| child.is_object() && child["external"] != true)) {
        return false;
    }
    if event["session_id"] == record["conversation_id"] {
        return true;
    }
    if record["agent"] == "codex"
        && (codex_tasks::known(record, string(event, "session_id"))
            || codex_tasks::unresolved(record))
    {
        return false;
    }
    let agent = string(record, "agent");
    let event_provider = provider(event);
    if string(record, "conversation_id").is_empty() {
        return event_provider
            .or_else(|| caller(record).map(|source| source.provider))
            .is_none_or(|provider| provider == agent);
    }
    event_provider.is_none_or(|provider| provider == agent)
        && caller(record).is_some_and(|source| {
            let root = record["pid"]
                .as_u64()
                .and_then(|pid| u32::try_from(pid).ok());
            source.provider == agent
                && !source.headless
                && root.is_some_and(|root| {
                    root == source.pid
                        || (source.provider == "codex" && codex_wrapper::owns(root, source.pid))
                })
                && process_alive(record)
        })
}

fn original_process(record: &Value, source: Caller) -> Option<Value> {
    if record["pid"].as_u64() == Some(u64::from(source.pid)) { return None; }
    let before = subagent_lifecycle::capture(record, source.pid)?;
    // Fresh kernel ancestry between birth observations; a PID or provider name
    // from hook JSON can never establish this binding.
    let again = caller(record)?;
    if again.pid != source.pid || again.provider != source.provider { return None; }
    (subagent_lifecycle::capture(record, source.pid)? == before).then_some(before)
}

/// Return a child-scoped event, without touching parent identity, model, or
/// native transcript. Unknown foreign conversations cannot claim a child.
pub(super) fn route(record: &mut Value, event: &Value) -> Option<Value> {
    route_from(record, event, caller)
}

/// `route` with the hook's calling agent process read by `source`.
fn route_from(record: &mut Value, event: &Value, source: impl Fn(&Value) -> Option<Caller>) -> Option<Value> {
    let sid = string(event, "session_id");
    if sid.is_empty()
        || sid.len() > 100
        || sid.contains(['/', '\\'])
        || sid.chars().any(char::is_control)
        || string(record, "conversation_id").is_empty()
        || sid == string(record, "conversation_id")
    {
        return None;
    }
    let metadata = codex_metadata(event);
    if metadata.as_ref().is_some_and(|meta| meta["id"] != event["session_id"]) { return None; }
    if metadata.as_ref().is_some_and(|meta| codex_subagent(meta)
        && !codex_parent(meta, string(record, "conversation_id"))) { return None; }
    let native = record["agent"] == "codex" && (
        metadata.as_ref().is_some_and(|meta| codex_subagent(meta)
            && codex_parent(meta, string(record, "conversation_id")))
        || record["subagents"].get(sid).is_some_and(|child| child.is_object() && child["external"] != true));
    // A native child's mismatched or missing parent is never a new root or an
    // external review. Its native ID also keeps SubagentStart/Stop in one row.
    if metadata.as_ref().is_some_and(codex_subagent) && !native { return None; }
    let known = record["subagents"].as_object().and_then(|children| {
        children
            .iter()
            .find(|(_, child)| child["external"] == true && child["conversation_id"] == sid)
            .map(|(id, _)| id.clone())
    });
    let id = if native {
        if !record["subagents"].is_object() { record["subagents"] = json!({}); }
        if !record["subagents"][sid].is_object() {
            record["subagents"][sid] = json!({"name":format!("codex {}", sid.chars().take(8).collect::<String>()), "started":now()});
        }
        sid.to_owned()
    } else if let Some(id) = known {
        id
    } else {
        let native_task = codex_tasks::known(record, sid);
        if string(event, "hook_event_name") != "SessionStart" && !native_task {
            return None;
        }
        let source = source(record);
        let agent = provider(event).or_else(|| source.map(|source| source.provider))?;
        let headless = agent == "codex" && (metadata.as_ref().is_some_and(|meta| meta["source"] == "exec")
            || source.is_some_and(|source| source.provider == "codex" && source.headless));
        // An agent of the session's own kind that a tool started (`claude -p`
        // from its Bash tool) inherits the token too: a child, never the
        // session's own /new or /clear.
        let nested = source.is_some_and(|source| source.provider == agent && source.nested);
        if agent == string(record, "agent") && !headless && !native_task && !nested {
            return None;
        }
        let id = format!("external:{agent}:{sid}");
        let agent_home = nonempty_env(home_var(agent).ok()?)
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                home().join(if agent == "kimi" {
                    ".kimi-code"
                } else if agent == "codex" {
                    ".codex"
                } else if agent == "qwen" {
                    ".qwen"
                } else if agent == "hermes" {
                    ".hermes"
                } else {
                    ".claude"
                })
            });
        if !record["subagents"].is_object() {
            record["subagents"] = json!({});
        }
        record["subagents"][&id] = json!({"external":true,"provider":agent,"conversation_id":sid,
            "name":format!("{} {}",agent,sid.trim_start_matches("session_").chars().take(8).collect::<String>()),
            "started":now(),"transcript":event["transcript_path"],"cwd":event["cwd"],"agent_home":agent_home});
        id
    };
    let provider = string(&record["subagents"][&id], "provider").to_owned();
    let starting = event["hook_event_name"] == "SessionStart";
    let ended = record["subagents"][&id]["state"] == "ended";
    let previous = record["subagents"][&id].get("original_process");
    let original = if starting || ended || previous.is_none() {
        caller(record).filter(|source| source.provider == provider).and_then(|source| original_process(record,source))
    } else {None};
    // A fresh native observation can recover mistaken legacy retirement. A
    // different original still requires SessionStart; never adopt a reused PID.
    let verified = original.as_ref().is_some_and(|original| starting || previous.is_none() || previous == Some(original));
    let terminal = ["Stop", "SubagentStop", "SessionEnd", "StopFailure"].contains(&string(event,"hook_event_name"));
    let ignored = ended && !terminal && !verified;
    let child = &mut record["subagents"][&id];
    // Explicit retirement of an unbound legacy record was not proof of an
    // exit. Preserve that route's verified recovery before the journal's
    // final-child guard; a proven process exit or native completion never
    // uses this exception; a non-start hook with a mismatching birth refuses.
    if ended && verified && !terminal && child["completion_source"] == "explicit_retirement" {
        child["state"] = json!("working");
        child.as_object_mut().unwrap().remove("completion_source");
        child.as_object_mut().unwrap().remove("display_state");
    }
    if !ignored && (starting || child.get("original_process").is_none()) {
        if let Some(original) = original { child["original_process"] = original; }
    }
    for (from, to) in [
        ("cwd", "cwd"),
        ("transcript_path", "transcript"),
        ("model", "model"),
        ("reasoning_effort", "effort"),
        ("effort", "effort"),
    ] {
        if !string(event, from).is_empty() {
            child[to] = event[from].clone();
        }
    }
    let mut scoped = event.clone();
    // Internal result, always overwritten here rather than trusted from input.
    scoped["hgs_retired_external_hook"] = json!(ignored);
    scoped["agent_id"] = json!(id);
    // Keep the registered label: a native agent_type such as "default" belongs
    // to the foreign harness, not to the parent provider's profile registry.
    scoped["agent_type"] = child["name"].clone();
    Some(scoped)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn caller_requires_ancestry_to_the_owned_parent() {
        let rows = [
            (50, (40, vec!["sh", "-c", "hgs __state hook"])),
            (40, (30, vec!["/opt/codex", "exec", "--ephemeral"])),
            (30, (20, vec!["bash", "-c", "review"])),
            (20, (1, vec!["/opt/claude"])),
        ];
        let read = |pid| rows.iter().find(|(id, _)| *id == pid).map(|(_, (parent, argv))|
            (*parent, argv.iter().map(|arg| arg.to_string()).collect()));
        let child = ancestry(20, 50, read).unwrap();
        assert_eq!(child.pid, 40);
        assert_eq!(child.provider, "codex");
        assert!(child.headless);
        assert!(ancestry(21, 50, read).is_none());
        assert!(ancestry(20, 51, read).is_none());
        let parent = ancestry(20, 20, read).unwrap();
        assert_eq!(parent.pid, 20);
        assert_eq!(parent.provider, "claude");
        assert!(!parent.headless);
        let wrapper = |pid| Some((if pid == 20 { 1 } else { 20 },
            vec!["node".into(), "/opt/bin/codex.js".into(), "--".into(), "exec".into()]));
        let wrapped = ancestry(20, 30, wrapper).unwrap();
        assert_eq!(wrapped.pid, 30);
        assert!(!wrapped.headless);
        assert!(ancestry(20, 30, |pid| Some((pid, vec![]))).is_none());
        for (argv, headless) in [
            (vec!["codex", "-m", "exec"], false),
            (vec!["codex", "--no-daemon", "-c", "model=fixture", "exec", "--ephemeral"], true),
            (vec!["node", "/opt/codex.js", "resume", "exec"], false),
        ] {
            assert_eq!(native_caller(20, &argv.into_iter().map(str::to_owned).collect::<Vec<_>>()).unwrap().headless, headless);
        }
    }

    #[test]
    fn macos_framework_python_hosts_agents() {
        // macOS ps reports a python3 shebang script under the framework executable.
        let argv = ["/Library/Frameworks/Python.framework/Versions/3.13/Resources/Python.app/Contents/MacOS/Python",
            "/opt/bin/claude"].map(str::to_owned);
        assert_eq!(native_caller(20, &argv).unwrap().provider, "claude");
    }

    #[test]
    fn unidentified_start_preserves_established_parent_but_allows_legacy_bootstrap() {
        let parent = json!({"agent":"claude","conversation_id":"parent"});
        let unknown = json!({"session_id":"foreign"});
        assert!(!main_start(&parent, &unknown));
        assert!(main_start(&json!({"agent":"claude"}), &unknown));
        assert!(main_start(&parent, &json!({"session_id":"parent"})));
        assert!(!main_start(&parent, &json!({"session_id":"foreign", "transcript_path":"/tmp/rollout-foreign.jsonl"})));
    }
    #[test]
    fn nested_codex_exec_cannot_replace_the_interactive_conversation() {
        let dir = tempfile::tempdir().unwrap();
        let sid = uuid::Uuid::new_v4().to_string();
        let path = dir.path().join(format!("rollout-{sid}.jsonl"));
        let mut meta = json!({"type":"session_meta","payload":{"id":sid,"source":"exec"}});
        std::fs::write(&path,meta.to_string()+"\n").unwrap();
        let parent = json!({"agent":"codex","conversation_id":"parent","transcript":"parent-rollout","model":"parent-model","subagents":{}});
        let event = json!({"hook_event_name":"SessionStart","session_id":sid,"transcript_path":path,"cwd":"/child","model":"child-model"});
        let mut record = parent.clone();
        let scoped = route(&mut record,&event).unwrap();
        let child = string(&scoped,"agent_id");
        assert_eq!(record["conversation_id"],"parent");
        assert_eq!(record["transcript"],"parent-rollout");
        assert_eq!(record["model"],"parent-model");
        assert_eq!(record["subagents"][child]["provider"],"codex");
        let stop = json!({"hook_event_name":"Stop","session_id":sid,"last_assistant_message":"child finished"});
        let scoped = route(&mut record,&stop).unwrap();
        journal::update_activity(&mut record,&scoped);
        assert_eq!(record["subagents"][child]["state"],"finished");
        assert_eq!(record["conversation_id"],"parent");
        // A real /new still replaces the parent's conversation. Neither an
        // unrelated header nor a first headless launch can claim a child.
        for source in ["cli","vscode"] {
            meta["payload"]["source"]=json!(source);
            std::fs::write(&path,meta.to_string()+"\n").unwrap();
            assert!(route(&mut parent.clone(),&event).is_none());
        }
        meta["payload"]["source"]=json!("exec");
        meta["payload"]["id"]=json!("wrong");
        std::fs::write(&path,meta.to_string()+"\n").unwrap();
        assert!(route(&mut parent.clone(),&event).is_none());
        meta["payload"]["id"]=json!(sid);
        std::fs::write(&path,meta.to_string()+"\n").unwrap();
        let mut fresh=parent.clone();fresh["conversation_id"]=Value::Null;
        assert!(route(&mut fresh,&event).is_none());
    }

    #[test]
    fn native_codex_children_keep_the_parent_and_their_native_identity() {
        let dir = tempfile::tempdir().unwrap();
        let sid = uuid::Uuid::new_v4().to_string();
        let parent_id = uuid::Uuid::new_v4().to_string();
        let path = dir.path().join(format!("rollout-{sid}.jsonl"));
        for (source, announced) in [
            (json!({"subagent":{"thread_spawn":{"parent_thread_id":parent_id,"depth":1}}}), true),
            (json!({"subagent":{"other":"guardian"}}), false),
            (json!({"subagent":"review"}), false),
        ] {
            let meta = json!({"type":"session_meta","payload":{"id":sid,"parent_thread_id":parent_id,"source":source}});
            std::fs::write(&path, meta.to_string()+"\n").unwrap();
            let mut parent = json!({"agent":"codex","conversation_id":parent_id,"transcript":"parent-rollout",
                "cwd":"parent-folder","model":"parent-model","effort":"high","prompt":"Parent task",
                "last_message":"Parent reply","main_done":false,"active_tools":{"parent-tool":{}},
                "subagents":{}});
            if announced { parent["subagents"][&sid] = json!({"name":"Reviewer","started":1.0}); }
            let event = json!({"hook_event_name":"SessionStart","session_id":sid,"transcript_path":path,
                "cwd":"child-folder","model":"child-model","reasoning_effort":"low"});
            assert!(!main_start(&parent, &event));
            let mut record = parent.clone();
            let scoped = route(&mut record, &event).unwrap();
            assert_eq!(scoped["agent_id"], sid);
            if announced { assert_eq!(record["subagents"][&sid]["name"], "Reviewer"); }
            assert_eq!(record["subagents"][&sid]["model"], "child-model");
            assert_ne!(record["subagents"][&sid]["external"], true);
            journal::update_activity(&mut record, &scoped);
            // Later hooks can omit both agent_id and transcript_path. Keep the
            // same roster entry that the parent's SubagentStart/Stop uses.
            for event in [
                json!({"hook_event_name":"PreToolUse","session_id":sid,"tool_name":"shell","tool_use_id":"child-tool"}),
                json!({"hook_event_name":"Stop","session_id":sid,"last_assistant_message":"Child result"}),
            ] {
                let scoped = route(&mut record, &event).unwrap();
                assert_eq!(scoped["agent_id"], sid);
                journal::update_activity(&mut record, &scoped);
            }
            assert_eq!(record["subagents"].as_object().unwrap().len(), 1);
            assert_eq!(record["subagents"][&sid]["state"], "finished");
            assert_eq!(record["subagents"][&sid]["detail"], "Child result");
            for key in ["conversation_id","transcript","cwd","model","effort","prompt","last_message","main_done","active_tools"] {
                assert_eq!(record[key], parent[key], "{key}");
            }
            // The parent's next event is still its own work.
            let event = json!({"hook_event_name":"Stop","session_id":parent_id,"last_assistant_message":"Parent result"});
            assert!(route(&mut record, &event).is_none());
            journal::update_activity(&mut record, &event);
            assert_eq!(record["last_message"], "Parent result");
        }
    }

    #[test]
    fn native_codex_starts_require_parent_proof_and_never_bootstrap_a_root() {
        let dir = tempfile::tempdir().unwrap();
        let sid = uuid::Uuid::new_v4().to_string();
        let path = dir.path().join(format!("rollout-{sid}.jsonl"));
        let parent = json!({"agent":"codex","conversation_id":"parent","subagents":{}});
        for payload in [
            json!({"id":sid,"source":{"subagent":{"other":"guardian"}}}),
            json!({"id":sid,"parent_thread_id":"unrelated","source":{"subagent":{"other":"guardian"}}}),
            json!({"id":sid,"parent_thread_id":null,"source":{"subagent":{"thread_spawn":{"parent_thread_id":"parent"}}}}),
            json!({"id":sid,"parent_thread_id":"parent","source":{"subagent":{"thread_spawn":{"parent_thread_id":"unrelated"}}}}),
            json!({"id":"wrong","parent_thread_id":"parent","source":{"subagent":{"other":"guardian"}}}),
        ] {
            std::fs::write(&path, json!({"type":"session_meta","payload":payload}).to_string()+"\n").unwrap();
            let event = json!({"hook_event_name":"SessionStart","session_id":sid,"transcript_path":path});
            let mut record = parent.clone();
            assert!(route(&mut record, &event).is_none());
            assert_eq!(record, parent);
            assert!(!main_start(&record, &event));
            record["subagents"][&sid] = json!({"name":"Reviewer"});
            assert!(route(&mut record, &event).is_none());
            record["conversation_id"] = Value::Null;
            assert!(route(&mut record, &event).is_none());
            assert!(!main_start(&record, &event));
        }
        // A known child's start stays child-scoped even without its rollout.
        let mut record = parent.clone();
        record["subagents"][&sid] = json!({"name":"Reviewer"});
        assert!(!main_start(&record, &json!({"session_id":sid})));
        assert_eq!(route(&mut record, &json!({"hook_event_name":"SessionStart","session_id":sid})).unwrap()["agent_id"], sid);
        // A user fork is an interactive root, despite its parent/fork metadata.
        for source in ["cli", "vscode"] {
            let meta = json!({"type":"session_meta","payload":{"id":sid,"parent_thread_id":"parent","forked_from_id":"parent","source":source}});
            std::fs::write(&path, meta.to_string()+"\n").unwrap();
            let event = json!({"hook_event_name":"SessionStart","session_id":sid,"transcript_path":path});
            assert!(route(&mut parent.clone(), &event).is_none());
            // Upstream 8dd63fc4b: only the supervised native process replaces an
            // established conversation; the fork still binds a session that has none.
            assert!(!main_start(&parent, &event));
            let mut unbound = parent.clone();
            unbound["conversation_id"] = Value::Null;
            assert!(main_start(&unbound, &event));
        }
    }
    #[test]
    fn mixed_children_keep_parent_binding_model_and_history() {
        for (parent, child, sid, path) in [
            (
                "kimi",
                "codex",
                "11111111-1111-4111-8111-111111111111",
                "/tmp/rollout-11111111-1111-4111-8111-111111111111.jsonl",
            ),
            (
                "codex",
                "kimi",
                "session_22222222-2222-4222-8222-222222222222",
                "/tmp/kimi-session",
            ),
        ] {
            let mut record = json!({"agent":parent,"conversation_id":"parent-id","model":"parent-model","transcript":"parent-path","main_done":false,"subagents":{}});
            let mut event = json!({"hook_event_name":"SessionStart","session_id":sid,"transcript_path":path,"cwd":"/tmp/test","model":"child-model"});
            let scoped = route(&mut record, &event).unwrap();
            let id = string(&scoped, "agent_id").to_owned();
            journal::update_activity(&mut record, &scoped);
            assert_eq!(record["conversation_id"], "parent-id");
            assert_eq!(record["transcript"], "parent-path");
            assert_eq!(record["model"], "parent-model");
            assert_eq!(record["subagents"][&id]["provider"], child);
            event["hook_event_name"] = json!("Stop");
            event["last_assistant_message"] = json!("child done");
            let scoped = route(&mut record, &event).unwrap();
            journal::update_activity(&mut record, &scoped);
            assert_eq!(record["subagents"][&id]["state"], "finished");
            assert_eq!(record["subagents"][&id]["detail"], "child done");
            assert_eq!(record["model"], "parent-model");
            assert_eq!(record["main_done"], false);
        }
    }
    #[test]
    fn a_same_provider_agent_a_tool_started_is_nested() {
        let read = |rows: &'static [(u32, u32, &'static [&'static str])]| move |pid: u32| rows.iter()
            .find(|(id, _, _)| *id == pid).map(|(_, parent, argv)| (*parent, argv.iter().map(|a| a.to_string()).collect()));
        // A session's Bash tool runs `claude -p`, whose hook reports with the inherited token.
        let tool: &[(u32, u32, &[&str])] = &[(60, 50, &["sh", "-c", "hgs __state hook"]), (50, 40, &["claude", "-p", "x"]),
            (40, 30, &["sh", "/tmp/clean-claude.sh"]), (30, 20, &["/bin/bash", "-c", "spike"]), (20, 1, &["claude"])];
        let nested = ancestry(20, 60, read(tool)).unwrap();
        assert_eq!((nested.pid, nested.provider, nested.nested), (50, "claude", true));
        // The session's own process reporting its /clear is not nested.
        let own: &[(u32, u32, &[&str])] = &[(61, 20, &["sh", "-c", "hgs __state hook"]), (20, 1, &["claude"])];
        assert!(!ancestry(20, 61, read(own)).unwrap().nested);
        // Nor an agent behind its own wrapper, or below a project launcher.
        let wrapper: &[(u32, u32, &[&str])] = &[(62, 31, &["sh", "-c", "hgs"]), (31, 20, &["/opt/codex/bin/codex"]),
            (20, 1, &["node", "/opt/codex/bin/codex.js"])];
        assert!(!ancestry(20, 62, read(wrapper)).unwrap().nested);
        let launcher: &[(u32, u32, &[&str])] = &[(63, 32, &["sh", "-c", "hgs"]), (32, 33, &["codex"]),
            (33, 20, &["sh", "-c", "codex"]), (20, 1, &["/bin/bash", "run_codex.sh"])];
        assert!(!ancestry(20, 63, read(launcher)).unwrap().nested);
        // Another agent between is a different provider's child, as before.
        let mixed: &[(u32, u32, &[&str])] = &[(64, 34, &["sh", "-c", "hgs"]), (34, 35, &["codex", "exec"]),
            (35, 20, &["bash"]), (20, 1, &["claude"])];
        assert!(!ancestry(20, 64, read(mixed)).unwrap().nested);
    }
    #[test]
    fn a_nested_same_provider_start_never_rebinds_the_parent() {
        let parent = json!({"agent":"claude","conversation_id":"parent","transcript":"parent.jsonl","model":"parent-model","subagents":{}});
        let start = json!({"hook_event_name":"SessionStart","session_id":"11111111-1111-4111-8111-111111111111",
            "transcript_path":"/other-account/projects/w/11111111-1111-4111-8111-111111111111.jsonl","cwd":"/w"});
        let caller = |nested| move |_: &Value| Some(Caller { pid: 50, provider: "claude", headless: false, nested });
        let mut record = parent.clone();
        let scoped = route_from(&mut record, &start, caller(true)).unwrap();
        let id = string(&scoped, "agent_id").to_owned();
        assert_eq!(id, "external:claude:11111111-1111-4111-8111-111111111111");
        assert_eq!((record["conversation_id"].clone(), record["transcript"].clone()), (json!("parent"), json!("parent.jsonl")));
        let stop = json!({"hook_event_name":"Stop","session_id":"11111111-1111-4111-8111-111111111111","last_assistant_message":"391"});
        let scoped = route_from(&mut record, &stop, caller(true)).unwrap();
        journal::update_activity(&mut record, &scoped);
        assert_eq!(record["subagents"][&id]["state"], "finished");
        assert_eq!(record["conversation_id"], "parent");
        // The session's own process starting a new conversation still rebinds.
        assert!(route_from(&mut parent.clone(), &start, caller(false)).is_none());
    }
    #[test]
    fn same_provider_new_conversation_and_unknown_child_are_not_routed() {
        let mut record = json!({"agent":"codex","conversation_id":"parent","subagents":{}});
        assert!(route(&mut record,&json!({"hook_event_name":"SessionStart","session_id":"new","transcript_path":"/tmp/rollout-new.jsonl"})).is_none());
        assert!(route(
            &mut record,
            &json!({"hook_event_name":"Stop","session_id":"unknown"})
        )
        .is_none());
        assert!(route(
            &mut record,
            &json!({"hook_event_name":"SessionStart","session_id":"session_../../other"})
        )
        .is_none());
        assert_eq!(record["subagents"], json!({}));
    }
}
