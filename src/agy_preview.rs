//! Person-controlled previews on this computer. The existing Antigravity
//! switch keeps its original location and off semantics. Explicit Qwen and
//! Hermes settings take precedence over the historical environment opt-in.
use crate::cli::Result;
use crate::config::Config;
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::path::Path;

const USAGE: &str = "Usage: hgs preview agy|qwen|hermes on|off|status";
fn directory(provider: &str) -> &'static str {
    match provider {
        "agy" => "agy",
        "qwen" => "qwen-preview",
        "hermes" => "hermes-preview",
        _ => unreachable!("preview provider validated before lookup"),
    }
}
const PREVIEW: &str = "preview";

pub(crate) const INACTIVE_CODE: &str = "agy_preview_inactive";
pub(crate) const INACTIVE_MESSAGE: &str =
    "Google Antigravity preview is off on this computer. Turn it on in Settings > Agents or run: hgs preview agy on";

pub(crate) fn enabled(state: &Path) -> bool {
    active(state, "agy")
}

pub(crate) fn active(state: &Path, provider: &str) -> bool {
    // WhiteWh fork: Qwen and Hermes are full agents in this line, on until the
    // person turns one off here; Antigravity stays an opt-in preview.
    let fallback = || provider != "agy";
    read_choice(&state.join(directory(provider)), fallback)
}

fn read_choice(folder: &Path, fallback: impl FnOnce() -> bool) -> bool {
    let path = folder.join(PREVIEW);
    // Only absence allows fallback. Never follow links or open a FIFO.
    for (name, dir) in [(folder, true), (path.as_path(), false)] {
        match std::fs::symlink_metadata(name) {
            Ok(m) if (dir && m.is_dir()) || (!dir && m.is_file()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return fallback(),
            _ => return false,
        }
    }
    let mut opts = std::fs::OpenOptions::new();
    let Ok(file) = crate::platform::no_follow(opts.read(true)).open(path) else {
        return false;
    };
    let mut bytes = Vec::new();
    file.metadata().is_ok_and(|m| m.is_file())
        && file.take(4).read_to_end(&mut bytes).is_ok()
        && bytes == b"on\n"
}

fn real_directory(folder: &Path) -> bool {
    std::fs::symlink_metadata(folder).is_ok_and(|m| m.is_dir() && !m.is_symlink())
}

fn words(args: &[String]) -> Vec<&str> {
    args.iter()
        .map(String::as_str)
        .filter(|word| *word != "--json")
        .collect()
}

/// Whether `args` after `hgs preview` would change the preview state.
pub(crate) fn mutation(args: &[String]) -> bool {
    matches!(
        words(args).as_slice(),
        ["agy" | "qwen" | "hermes", "on" | "off", ..]
    )
}

fn write_choice(state: &Path, provider: &str, on: bool) -> std::io::Result<()> {
    let folder = state.join(directory(provider));
    let path = folder.join(PREVIEW);
    if !on && provider == "agy" {
        if !real_directory(&folder) {
            return if folder.try_exists()? {
                Err(std::io::Error::other("Unexpected Antigravity state folder"))
            } else {
                Ok(())
            };
        }
        match std::fs::remove_file(path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let _ = std::fs::remove_dir(folder);
        return Ok(());
    }
    if std::fs::symlink_metadata(&folder).is_ok_and(|m| !m.is_dir()) {
        return Err(std::io::Error::other("Unexpected preview folder"));
    }
    crate::platform::private_dir(&folder)?;
    if !real_directory(&folder) {
        return Err(std::io::Error::other("Expected a preview folder"));
    }
    let mut temp = tempfile::NamedTempFile::new_in(&folder)?;
    crate::platform::make_private(temp.as_file())?;
    temp.write_all(if on { b"on\n" } else { b"off\n" })?;
    crate::platform::persist(temp, path)
        .map(|_| ())
        .map_err(|error| error.error)
}

fn shown(state: &Path, provider: &str) -> Value {
    json!({
        "ok": true,
        "preview": if active(state, provider) { "on" } else { "off" },
    })
}

fn refusal(code: &str, message: &str) -> (Value, i32) {
    (
        json!({
            "ok": false,
            "error": { "code": code, "message": message },
        }),
        1,
    )
}

fn handle(state: &Path, args: &[String], dry: bool, from_agent: bool) -> (Value, i32) {
    let words = words(args);
    let (provider, action) = match words.as_slice() {
        [p @ ("agy" | "qwen" | "hermes")] => (*p, "status"),
        [p @ ("agy" | "qwen" | "hermes"), a @ ("on" | "off" | "status")] => (*p, *a),
        _ => return refusal("invalid_usage", USAGE),
    };
    if action == "status" {
        return (shown(state, provider), 0);
    }
    if dry {
        return refusal("not_allowed", "A dry run cannot change the agent preview.");
    }
    if from_agent {
        return refusal(
            "not_allowed",
            "An agent session cannot change the agent preview.",
        );
    }
    match write_choice(state, provider, action == "on") {
        Ok(()) => (shown(state, provider), 0),
        Err(_) => refusal("invalid_state", "Cannot change the agent preview."),
    }
}

fn caller_is_agent(args: &[String]) -> bool {
    if crate::cli::agent_caller() {
        return true;
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if mutation(args) && crate::tasks::person::check().is_err() {
        return true;
    }
    let _ = args;
    false
}

pub(crate) fn dispatch(config: &Config, args: &[String], dry: bool) -> Result<i32> {
    let from_agent = caller_is_agent(args);
    let (reply, exit) = handle(&config.state, args, dry, from_agent);
    println!("{reply}");
    Ok(exit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_by_default_and_toggles_cleanly() {
        let tmp = tempfile::tempdir().unwrap();
        let state = tmp.path();
        assert!(!enabled(state));
        let (reply, exit) = handle(state, &["agy".into(), "status".into()], false, false);
        assert_eq!(exit, 0);
        assert_eq!(reply, json!({"ok": true, "preview": "off"}));
        assert!(!state.join("agy").exists());

        let (reply, exit) = handle(
            state,
            &["agy".into(), "on".into(), "--json".into()],
            false,
            false,
        );
        assert_eq!(exit, 0);
        assert_eq!(reply, json!({"ok": true, "preview": "on"}));
        assert!(enabled(state));

        let (reply, exit) = handle(state, &["agy".into(), "status".into()], false, false);
        assert_eq!(exit, 0);
        assert_eq!(reply, json!({"ok": true, "preview": "on"}));

        let (reply, exit) = handle(state, &["agy".into(), "off".into()], false, false);
        assert_eq!(exit, 0);
        assert_eq!(reply, json!({"ok": true, "preview": "off"}));
        assert!(!enabled(state));
        assert!(!state.join("agy").exists());
    }

    #[test]
    fn refuses_dry_run_and_agent_caller_on_mutations() {
        let tmp = tempfile::tempdir().unwrap();
        let state = tmp.path();

        let (reply, exit) = handle(state, &["agy".into(), "on".into()], true, false);
        assert_eq!(exit, 1);
        assert_eq!(reply["ok"], false);
        assert_eq!(reply["error"]["code"], "not_allowed");
        assert!(!enabled(state));

        let (reply, exit) = handle(state, &["agy".into(), "on".into()], false, true);
        assert_eq!(exit, 1);
        assert_eq!(reply["ok"], false);
        assert_eq!(reply["error"]["code"], "not_allowed");
        assert!(!enabled(state));

        // Read-only status still succeeds for dry-run and agent callers.
        let (reply, exit) = handle(state, &["agy".into(), "status".into()], true, true);
        assert_eq!(exit, 0);
        assert_eq!(reply, json!({"ok": true, "preview": "off"}));
    }

    #[test]
    fn malformed_markers_and_links_cannot_activate_preview() {
        let tmp = tempfile::tempdir().unwrap();
        let state = tmp.path();
        write_choice(state, "agy", true).unwrap();
        std::fs::write(state.join("agy").join(PREVIEW), b"on\njunk").unwrap();
        assert!(!enabled(state));
        #[cfg(unix)]
        {
            let other = state.join("other");
            std::fs::write(&other, b"on\n").unwrap();
            std::fs::remove_file(state.join("agy").join(PREVIEW)).unwrap();
            std::os::unix::fs::symlink(&other, state.join("agy").join(PREVIEW)).unwrap();
            assert!(!enabled(state));
            std::fs::write(&other, b"kept").unwrap();
            write_choice(state, "agy", true).unwrap();
            assert_eq!(std::fs::read(other).unwrap(), b"kept");
        }
    }

    #[test]
    fn independent_switches_override_legacy_opt_in_and_keep_the_same_guards() {
        let tmp = tempfile::tempdir().unwrap();
        let state = tmp.path();
        for p in ["qwen", "hermes"] {
            let folder = state.join(directory(p));
            assert!(read_choice(&folder, || true));
            let args = ["--json".into(), p.into(), "on".into()];
            assert!(mutation(&args));
            assert_eq!(handle(state, &args, false, true).1, 1);
            assert_eq!(handle(state, &args, true, false).1, 1);
            assert!(!folder.exists());
            assert_eq!(handle(state, &args, false, false).0["preview"], "on");
            assert!(read_choice(&folder, || false));
            assert!(!enabled(state));
            assert_eq!(
                handle(state, &[p.into(), "off".into()], false, false).0["preview"],
                "off"
            );
            assert!(!read_choice(&folder, || true));
            std::fs::write(folder.join(PREVIEW), b"on\njunk").unwrap();
            assert!(!read_choice(&folder, || true));
        }
    }

    #[test]
    fn rejects_invalid_usage() {
        let tmp = tempfile::tempdir().unwrap();
        let (reply, exit) = handle(tmp.path(), &["unknown".into()], false, false);
        assert_eq!(exit, 1);
        assert_eq!(reply["error"]["code"], "invalid_usage");
    }
}
