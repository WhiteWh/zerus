use super::*;
use std::process::{Command, Output};
use std::time::Duration;

pub(super) fn argv(record: &Value) -> Result<Vec<String>> {
    let values = record["base"]
        .as_array()
        .ok_or("saved launch arguments are missing")?;
    let result: Vec<String> = values
        .iter()
        .map(|value| {
            value
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| "invalid launch argument".into())
        })
        .collect::<Result<_>>()?;
    if result.first().map(|s| s.is_empty()).unwrap_or(true) {
        return Err("saved agent executable is missing".into());
    }
    Ok(result)
}

pub(super) fn resume_argv(agent: &str, argv: &[String], sid: &str) -> Result<Vec<String>> {
    // A Hermes resume names Hermes's own session id.
    let native;
    let sid = if agent == super::hermes::AGENT && sid != "-" {
        native = super::hermes::native_id(sid).ok_or_else(|| format!("hgs knows no Hermes session for conversation {sid}"))?;
        native.as_str()
    } else {
        sid
    };
    let value_flags: &[&str] = match agent {
        "claude" => &[
            "--model",
            "--effort",
            "--agent",
            "--agents",
            "--append-system-prompt",
            "--system-prompt",
            "--settings",
            "--setting-sources",
            "--permission-mode",
            "--permission-prompt-tool",
            "--remote-control",
            "--mcp-config",
            "--max-budget-usd",
            "--fallback-model",
            "--debug-file",
            "--betas",
            "--system-prompt-snapshot",
        ],
        "codex" => &[
            "-c",
            "--config",
            "-m",
            "--model",
            "-p",
            "--profile",
            "-s",
            "--sandbox",
            "-a",
            "--ask-for-approval",
            "-C",
            "--cd",
            "--enable",
            "--disable",
            "--local-provider",
        ],
        "kimi" => &[
            "-m",
            "--model",
            "--agent",
            "--agent-file",
            "--skills-dir",
            "--add-dir",
        ],
        "agy" => &[
            "--model",
            "--effort",
            "--mode",
            "--add-dir",
            "--agent",
            "--project",
        ],
        // Qwen Code 0.27.4's options that a resume keeps.
        "qwen" => &[
            "-m",
            "--model",
            "--approval-mode",
            "--auth-type",
            "--openai-base-url",
            "--extensions",
            "-e",
            "--include-directories",
            "--allowed-mcp-server-names",
            "--allowed-tools",
            "--exclude-tools",
        ],
        // Hermes Agent 0.23.2's options that a resume keeps.
        "hermes" => &["-m", "--model", "--provider", "-t", "--toolsets"],
        "cursor" => &["-m", "--model"],
        _ => return Err(format!("unsupported agent: {agent}")),
    };
    let multi_flags: &[&str] = match agent {
        "claude" => &[
            "--add-dir",
            "--allowedTools",
            "--allowed-tools",
            "--disallowedTools",
            "--disallowed-tools",
            "--tools",
            "--plugin-dir",
        ],
        "codex" => &["--add-dir"],
        _ => &[],
    };
    let bool_flags: &[&str] = match agent {
        "claude" => &[
            "--verbose",
            "--dangerously-skip-permissions",
            "--allow-dangerously-skip-permissions",
            "--strict-mcp-config",
            "--disable-slash-commands",
            "--ide",
            "--chrome",
            "--no-chrome",
        ],
        "codex" => &[
            "--no-daemon",
            "--no-alt-screen",
            "--oss",
            "--search",
            "--approve-for-me",
            "--dangerously-bypass-approvals-and-sandbox",
            "--dangerously-bypass-hook-trust",
            "--strict-config",
            "--include-non-interactive",
        ],
        "kimi" => &["-y", "--yolo", "--auto", "--plan"],
        "agy" => &[
            "--dangerously-skip-permissions",
            "--sandbox",
            "--remote-control",
            "--remote-agent",
        ],
        "qwen" => &["-y", "--yolo", "--sandbox", "-s", "--debug", "-d", "--chat-recording"],
        "hermes" => &["--yolo", "--cli", "--tui", "--native"],
        "cursor" => &["--zerus-terminal"],
        _ => &[],
    };
    argv.first().ok_or("saved agent executable is missing")?;
    let program = crate::project_launcher::program_words(argv);
    let mut result = argv[..program].to_vec();
    result.extend([
        match agent {
            "codex" => "resume",
            "claude" | "qwen" | "hermes" | "cursor" | "agy" => "--resume",
            _ => "--session",
        }
        .into(),
        sid.into(),
    ]);
    let mut index = program;
    while index < argv.len() {
        let argument = &argv[index];
        let key = argument.split('=').next().unwrap_or(argument);
        if argument == "--" {
            break;
        }
        if agent == "codex" && ["resume", "fork"].contains(&argument.as_str()) {
            index += 1;
            if index < argv.len() && !argv[index].starts_with('-') {
                index += 1;
            }
            continue;
        }
        if agent == "codex" && ["exec", "review", "app-server"].contains(&argument.as_str()) {
            return Err("only interactive Codex sessions support pause/resume".into());
        }
        if agent != "codex"
            && [
                "-r",
                "--resume",
                "-S",
                "--session",
                "--session-id",
                "--conversation",
                "-i",
                "--prompt-interactive",
            ]
            .contains(&key)
            || (agent == "agy" && key == "--settings")
        {
            index += 1;
            if !argument.contains('=') && index < argv.len() && !argv[index].starts_with('-') {
                index += 1;
            }
            continue;
        }
        if (agent == "codex" && ["--last", "--all"].contains(&argument.as_str()))
            || (agent != "codex"
                && ["-c", "--continue", "--fork-session"].contains(&argument.as_str()))
        {
            index += 1;
            continue;
        }
        if value_flags.contains(&key) || multi_flags.contains(&key) {
            result.push(argument.clone());
            index += 1;
            if argument.contains('=') {
                continue;
            }
            if key == "--remote-control" && (index == argv.len() || argv[index].starts_with('-')) {
                continue;
            }
            if index == argv.len() {
                return Err(format!("missing value for {argument}"));
            }
            result.push(argv[index].clone());
            index += 1;
            if agent == "claude" && multi_flags.contains(&key) {
                while index < argv.len() && !argv[index].starts_with('-') {
                    result.push(argv[index].clone());
                    index += 1;
                }
            }
            continue;
        }
        if bool_flags.contains(&argument.as_str()) {
            result.push(argument.clone());
        } else if argument.starts_with('-') {
            return Err(format!(
                "cannot safely restore launch option {argument}; this option is not supported yet"
            ));
        }
        // Other positional arguments are the original prompt, never replayed.
        index += 1;
    }
    Ok(result)
}

/// The resume recipe keeps only safe launch options and never replays the
/// original prompt; without its selector it starts a new conversation.
pub(super) fn fresh_argv(agent: &str, argv: &[String]) -> Result<Vec<String>> {
    let mut argv = resume_argv(agent, argv, "-")?;
    let program = crate::project_launcher::program_words(&argv);
    argv.drain(program..program + 2);
    Ok(argv)
}

pub(super) fn output_timeout(command: &mut Command, duration: Duration) -> Result<Output> {
    // Regular files avoid a blocked pipe when an agent writes substantial
    // diagnostics before it exits, without an unbounded reader-thread join.
    crate::platform::output_until(command, duration).map_err(|error| match error {
        crate::platform::RunError::Spawn(e) | crate::platform::RunError::Io(e) => e.to_string(),
        _ => "timed out verifying agent history".into(),
    })
}

pub(super) fn verify_history(record: &Value, allow_error: bool) -> Result<()> {
    let name = string(record, "name");
    let conversation = string(record, "conversation_id");
    if conversation.is_empty() {
        return Err(format!(
            "{name}: conversation ID is not confirmed; check agent hooks"
        ));
    }
    if !allow_error && !string(record, "error").is_empty() {
        return Err(format!("{name}: {}", string(record, "error")));
    }
    if string(record, "agent") == "hermes" && super::hermes::native_id(conversation).is_none() {
        return Err(format!("{name}: Hermes session identity is unavailable"));
    }
    if string(record, "agent") == "kimi" {
        let mut command = Command::new("kimi");
        command.args(["session", "list", "--all", "--json"]);
        if string(record, "agent_home").is_empty() {
            command.env_remove("KIMI_CODE_HOME");
        } else {
            command.env("KIMI_CODE_HOME", string(record, "agent_home"));
        }
        let output = output_timeout(&mut command, Duration::from_secs(10))?;
        if !output.status.success() {
            return Err(format!(
                "cannot verify Kimi history: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        let sessions: Value = serde_json::from_slice(&output.stdout).map_err(|e| e.to_string())?;
        if !sessions
            .as_array()
            .ok_or("invalid Kimi session list")?
            .iter()
            .any(|session| string(session, "id") == conversation)
        {
            return Err(format!("{name}: saved Kimi conversation no longer exists"));
        }
    } else if !conversation_persisted(record) {
        return Err(format!("{name}: persisted conversation is missing or empty"));
    }
    Ok(())
}

/// The conversation the restore's own history check would accept, for
/// Claude and Codex (zerus-63rru.70): the confirmed conversation ID and a
/// non-empty transcript, one metadata read. Kimi, DeepSeek and OpenCode
/// keep today's decision and are never read here; the presentation gate in
/// session_action reuses this same code, never a second rule.
pub(super) fn conversation_persisted(record: &Value) -> bool {
    let agent = string(record, "agent");
    if matches!(agent, "claude" | "codex" | "qwen" | "hermes") {
        !string(record, "conversation_id").is_empty() && transcript_saved(record)
    } else if agent == "agy" {
        let cid = string(record, "conversation_id");
        if cid.is_empty() {
            return false;
        }
        if transcript_saved(record) {
            return true;
        }
        if agy_statusline::normalize_transcript_path(string(record, "transcript"), cid)
            .is_some_and(|p| p.metadata().map(|m| m.is_file() && m.len() > 0).unwrap_or(false))
        {
            return true;
        }
        home()
            .join(".gemini")
            .join("antigravity-cli")
            .join("conversations")
            .join(format!("{cid}.db"))
            .is_file()
    } else {
        true
    }
}

/// Whether the record's transcript (Claude's transcript, Codex's rollout) is
/// a non-empty regular file: one metadata read, never its content.
fn transcript_saved(record: &Value) -> bool {
    #[cfg(test)]
    crate::state::journal::read_order::note("transcript");
    Path::new(string(record, "transcript"))
        .metadata()
        .map(|metadata| metadata.is_file() && metadata.len() > 0)
        .unwrap_or(false)
}



#[cfg(test)]
mod tests {
    use super::*;
    fn strings(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }
    #[test]
    fn powershell_wrappers_keep_the_prefix_across_resume_and_fresh() {
        let prefix = strings(&[r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe", "-NoLogo", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", r"C:\project\run_codex.ps1"]);
        for agent in ["codex", "claude", "kimi"] {
            let mut base = prefix.clone();
            base.extend(strings(&["--model", "model-name", "prompt must not replay"]));
            let resume = resume_argv(agent, &base, "same-id").unwrap();
            assert_eq!(&resume[..7], prefix.as_slice());
            assert_eq!(resume[8], "same-id");
            assert_eq!(&resume[9..], ["--model", "model-name"]);
            assert_eq!(fresh_argv(agent, &resume).unwrap(), [prefix.clone(), strings(&["--model", "model-name"])].concat());
        }
        let mut bad = prefix;bad.push("--unreviewed-option".into());
        assert!(resume_argv("codex", &bad, "id").is_err());
    }
    #[test]
    fn fresh_launches_keep_options_without_conversation_or_prompt() {
        assert_eq!(
            fresh_argv("codex", &strings(&["codex", "resume", "old", "-m", "gpt-6-astra", "prompt"])).unwrap(),
            strings(&["codex", "-m", "gpt-6-astra"])
        );
        assert_eq!(
            fresh_argv("claude", &strings(&["claude", "--resume", "old", "--effort", "high", "--fork-session"])).unwrap(),
            strings(&["claude", "--effort", "high"])
        );
        assert_eq!(
            fresh_argv("kimi", &strings(&["kimi", "--session", "old", "--plan"])).unwrap(),
            strings(&["kimi", "--plan"])
        );
        assert_eq!(
            resume_argv(
                "agy",
                &strings(&[
                    "agy",
                    "-c",
                    "--model",
                    "gemini-4-neon-high",
                    "--effort",
                    "high",
                    "--dangerously-skip-permissions",
                    "--settings",
                    "C:/tmp/s.json",
                    "initial prompt"
                ]),
                "cid-123"
            )
            .unwrap(),
            strings(&[
                "agy",
                "--resume",
                "cid-123",
                "--model",
                "gemini-4-neon-high",
                "--effort",
                "high",
                "--dangerously-skip-permissions"
            ])
        );
        assert!(fresh_argv("codex", &strings(&["codex", "--unknown"])).is_err());
    }
}
