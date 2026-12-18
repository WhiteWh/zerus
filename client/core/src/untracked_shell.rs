//! Exact terminal evidence for an untracked shell; never a tracked agent run.
use serde::{Deserialize, Serialize};

/// Display metadata only. Never accepted as evidence for terminal actions.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Observation {
    pub id: String,
    pub program: String,
    pub launcher: Option<String>,
    pub launcher_run: Option<String>,
}

impl Observation {
    pub fn from_listing(row: &serde_json::Value) -> Option<Self> {
        let mut d: Self = serde_json::from_value(row.get("discovered_terminal")?.clone()).ok()?;
        let mut fields = d.id.split(':');
        let server = fields.next()?.parse::<u32>().ok()?;
        let _number = fields.next()?.parse::<u64>().ok()?;
        let created = fields.next()?.parse::<u64>().ok()?;
        if server <= 1
            || created == 0
            || Some(created) != row["created"].as_u64()
            || fields.next().is_some()
        {
            return None;
        }
        if !matches!(
            d.program.as_str(),
            "sh" | "codex" | "claude" | "kimi" | "qwen" | "hermes" | "opencode" | "cursor" | "dsh"
        ) {
            d.program = "unknown".into();
        }
        if !d
            .launcher
            .as_deref()
            .is_some_and(crate::creation::canonical_uuid)
            || !d
                .launcher_run
                .as_deref()
                .is_some_and(crate::creation::canonical_uuid)
        {
            d.launcher = None;
            d.launcher_run = None;
        }
        Some(d)
    }
}

pub const UNVERIFIED: &str = "This session is not tracked by Zerus and its terminal could not be verified. Open its terminal and close it with exit after its jobs finish.";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Identity {
    pub version: u8,
    pub socket: String,
    pub socket_dev: String,
    pub socket_ino: String,
    pub server_pid: u32,
    pub server_start: String,
    pub session_id: String,
    pub session_created: u64,
    pub pane_id: String,
    pub pane_pid: u32,
    pub pane_start: String,
    pub shell: String,
}
fn text(s: &str, limit: usize) -> bool {
    !s.is_empty() && s.len() <= limit && !s.chars().any(char::is_control)
}
fn id(s: &str, prefix: char) -> bool {
    s.strip_prefix(prefix)
        .is_some_and(|s| !s.is_empty() && s.len() <= 20 && s.bytes().all(|b| b.is_ascii_digit()))
}
pub fn shell(command: &str) -> bool {
    matches!(
        command,
        "sh" | "bash" | "zsh" | "fish" | "dash" | "ksh" | "mksh" | "tcsh" | "csh"
    )
}
impl Identity {
    pub fn field(&self) -> &'static str {
        if self.version == 2 {
            "discovered_program"
        } else {
            "untracked_terminal"
        }
    }
    pub fn observation_id(&self) -> String {
        format!(
            "{}:{}:{}",
            self.server_pid,
            self.session_id.trim_start_matches('$'),
            self.session_created
        )
    }
    pub fn valid(&self) -> bool {
        // V1 remains shell-only. V2 additionally requires an unmanaged
        // terminal at capture and execution. This token is compared in a
        // tmux format expression, so forbid all expression delimiters.
        let program = match self.version {
            1 => shell(&self.shell),
            2 => {
                !shell(&self.shell)
                    && !matches!(self.shell.as_str(), "tmux" | "hgs")
                    && !self.shell.is_empty()
                    && self.shell.len() <= 128
                    && self
                        .shell
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            }
            _ => false,
        };
        program
            && text(&self.socket, 4096)
            && self.socket.starts_with('/')
            && self.socket_dev.parse::<u64>().is_ok()
            && self.socket_ino.parse::<u64>().is_ok_and(|n| n > 0)
            && self.server_pid > 1
            && self.pane_pid > 1
            && text(&self.server_start, 128)
            && text(&self.pane_start, 128)
            && id(&self.session_id, '$')
            && id(&self.pane_id, '%')
            && self.session_created > 0
    }
}
