//! Cursor and Grok Build are one provider, but not one command-line dialect.
//! Discovery runs only bounded public version/help commands, never a prompt.
use crate::platform;
use serde_json::{json, Value};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

pub(crate) const FALLBACK: &str = "This Cursor CLI has no verified ACP transport. Use Terminal; Activity and UI answers are unavailable.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Dialect {
    Grok,
    Cursor,
    Unknown,
}

pub(crate) fn dialect(version: &str, help: &str) -> Dialect {
    if version.starts_with("grok 2.")
        && version.contains("[unified]")
        && help.contains("--cwd")
        && help.contains("--session-id")
    {
        Dialect::Grok
    } else if version
        .trim()
        .split_once('.')
        .is_some_and(|(year, _)| year.len() == 4 && year.chars().all(|c| c.is_ascii_digit()))
        && help.contains("--workspace")
        && help.contains("--resume")
    {
        Dialect::Cursor
    } else {
        Dialect::Unknown
    }
}

pub(crate) const CURSOR: &str = "native-cursor";
pub(crate) const GROK: &str = "native-grok";

pub(crate) fn program(account: &str) -> &'static str {
    if account == GROK {
        "grok"
    } else {
        "cursor-agent"
    }
}

pub(crate) fn label(account: &str) -> &'static str {
    if account == GROK {
        "Grok Build"
    } else {
        "Cursor CLI"
    }
}

pub(crate) fn executable(account: &str) -> Option<PathBuf> {
    // The Cursor installer provides cursor-agent. Never run the editor or
    // an unrelated "agent" executable, or change a saved account's program.
    platform::which(program(account))
}

pub(crate) fn command(argv: &[String]) -> Result<std::process::Command, String> {
    let mut command = platform::agent_command(argv).map_err(|e| e.to_string())?;
    for key in [
        "CURSOR_API_KEY",
        "GROK_BUILD_API_KEY",
        "XAI_API_KEY",
        "GROK_API_KEY",
    ] {
        command.env_remove(key);
    }
    Ok(command)
}

pub(crate) fn capture_until(
    program: &str,
    args: &[&str],
    deadline: Instant,
) -> Result<String, String> {
    if Instant::now() >= deadline {
        return Err("Cursor CLI probe timed out".into());
    }
    let mut argv = vec![program.to_owned()];
    argv.extend(args.iter().map(|s| (*s).to_owned()));
    let mut command = command(&argv)?;
    let (status, out, _) =
        platform::run_bounded(&mut command, [128 * 1024, 16 * 1024], deadline, &|| false)
            .map_err(|e| format!("Cursor capability probe failed: {e:?}"))?;
    if !status.success() {
        return Err("Cursor CLI capability probe failed".into());
    }
    String::from_utf8(out).map_err(|_| "Cursor CLI returned non-UTF-8 help".into())
}

pub(crate) fn discover(program: &str) -> Result<(Dialect, String), String> {
    discover_until(program, Instant::now() + Duration::from_secs(24))
}

pub(crate) fn discover_until(
    program: &str,
    deadline: Instant,
) -> Result<(Dialect, String), String> {
    let capture = |args: &[&str]| {
        capture_until(
            program,
            args,
            deadline.min(Instant::now() + Duration::from_secs(8)),
        )
    };
    let version = capture(&["--version"])?;
    let kind = dialect(&version, &capture(&["--help"])?);
    // Cursor's ACP command is hidden from the root help on some releases.
    let verified = match kind {
        Dialect::Cursor => capture(&["acp", "--help"])
            .is_ok_and(|s| s.contains("agent acp") && s.contains("Agent Client Protocol")),
        Dialect::Grok => capture(&["agent", "--help"])
            .is_ok_and(|s| s.contains("stdio") && s.contains("--no-leader")),
        Dialect::Unknown => false,
    };
    let kind = if verified { kind } else { Dialect::Unknown };
    Ok((kind, version.trim().into()))
}

pub(crate) fn account(id: &str, installed: bool) -> Value {
    json!({"id":id,"provider":"cursor","label":label(id),
        "home":"","native":true,"portable":false,"installed":installed,
        "launch_supported":installed,"native_login_supported":installed,
        "credential_file":false,"auth_status":"unknown","account_status":"unknown",
        "permission_mode_supported":false,"model_options":[],"windows":[],
        "reason":"Uses the CLI's native subscription sign-in. Credentials are never imported. Models appear after the native session reports them. Refresh Accounts to see usage when the CLI provides it."})
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dialect_requires_both_identity_and_public_flags() {
        assert_eq!(
            dialect(
                "grok 2.0.21 (87734434fd21, public 1.0.112) [unified]",
                "--cwd --session-id"
            ),
            Dialect::Grok
        );
        assert_eq!(
            dialect("2026.12.10-example", "--workspace --resume --print"),
            Dialect::Cursor
        );
        assert_eq!(
            dialect("grok 2.0.21", "--cwd --session-id"),
            Dialect::Unknown
        );
        assert_eq!(
            dialect("grok 3.0 [unified]", "--cwd --session-id"),
            Dialect::Unknown
        );
        assert_eq!(
            dialect("2026.12.10-example", "--cwd --single"),
            Dialect::Unknown
        );
    }
}
