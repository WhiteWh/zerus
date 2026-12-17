//! Keep process-exit evidence separate from provider SessionEnd notifications.
use super::*;
use crate::platform::ExitInfo;
use std::process::{Child, ExitStatus};

/// A reserved owned launch cannot use legacy root-only retirement, including
/// a malformed reservation or an original root which has already exited.
pub(super) fn owned_pending(record: &Value) -> bool { record.get("original_owner").is_some() }

pub(super) fn check_relaunch(record: &Value) -> Result<()> {
    if owned_pending(record) { return Err("Original creation still reserved; review without replay".into()); }
    if record.get("claude_gateway").is_some() {
        return Err("Start a new OmniRoute test session from Settings".into());
    }
    Ok(())
}

pub(super) fn shutdown_requested() -> bool {
    crate::platform::shutdown_signal() != 0
}

// Compiled but unreachable in production. No environment or setting override.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) const ORIGINAL_OWNER: bool = false;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod owned;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) use owned::spawn as spawn_owned;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) use owned::CreationSource;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) use owned::appearance::{Appearance, Producer as AppearanceProducer};

mod sealed {
    pub trait Status {}
    impl Status for std::process::Child {}
}
/// Startup observers borrow status, never an owned-mode raw Child or handle.
pub(super) trait ChildStatus: sealed::Status {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn appearance(&mut self, _record: &Value, _request: &str) -> Result<Option<Appearance>> {
        Ok(None)
    }
    fn id(&self) -> u32;
    fn try_wait(&mut self) -> std::io::Result<Option<ExitStatus>>;
    fn wait(&mut self) -> std::io::Result<ExitStatus>;
}
impl ChildStatus for Child {
    fn id(&self) -> u32 { Child::id(self) }
    fn try_wait(&mut self) -> std::io::Result<Option<ExitStatus>> { Child::try_wait(self) }
    fn wait(&mut self) -> std::io::Result<ExitStatus> { Child::wait(self) }
}

pub(super) struct Spawned<C = Child> {
    pub(super) child: C,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(super) record: Value,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(super) identity: Option<crate::platform::ProcessIdentity>,
}

pub(super) fn spawn(
    argv: &[String],
    name: &str,
    run_id: &str,
    gateway: Option<&crate::claude_gateway::Launch>,
) -> Result<Spawned> {
    spawn_checked(argv, name, run_id, gateway, |_| Ok(()))
}

/// Keep authorization for an in-pane restart and the actual spawn in one
/// state-lock interval, including the last check against Pause/Terminate.
pub(super) fn spawn_checked(
    argv: &[String],
    name: &str,
    run_id: &str,
    gateway: Option<&crate::claude_gateway::Launch>,
    check: impl FnOnce(&mut Value) -> Result<()>,
) -> Result<Spawned> {
    let _guard = lock(None)?;
    let mut record = read_own_run(name, run_id)?.ok_or("session changed while launching agent")?;
    terminating::check_mutation(&record)?;
    check(&mut record)?;
    let child = match gateway {
        Some(launch) if record["claude_gateway"] == "omniroute" => {
            if owned_pending(&record)
                || record["pid"].as_u64() != Some(u64::from(std::process::id()))
            {
                return Err("OmniRoute launch no longer owns this session".into());
            }
            launch.spawn().map_err(|error| error.message)?
        }
        Some(_) => return Err("OmniRoute launch binding changed".into()),
        None => {
            check_relaunch(&record)?;
            // Windows finds the program and reads npm shims itself (spec D8).
            let cursor_argv;
            let argv = if record["agent"] == "cursor" { cursor_argv = cursor::wrapped(argv)?; &cursor_argv[..] } else { argv };
            let mut command = crate::platform::agent_command(argv).map_err(|error| format!("{}: {error}",argv[0]))?;
            super::model_servers::prepare_child(&mut command,&record)?;
            zerus_client_core::child_environment::spawn(&mut command)
                .map_err(|error| format!("{}: {error}", argv[0]))?
        }
    };
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let identity = crate::platform::process_identity(child.id());
    crate::platform::forward_shutdown(&child);
    record["pid"] = json!(child.id());
    record["process_start"] = json!(process_start(child.id()));
    record["supervisor"] =
        json!({"pid": std::process::id(), "start": process_start(std::process::id())});
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    codex_update::prepare(&mut record);
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if let Some(identity) = &identity {
        super::process_index_writer::capture_spawn(&mut record, identity);
    } else {
        record["process_index_pin"] = json!({"version":1,"unavailable":true});
    }
    write(&mut record)?;
    Ok(Spawned {
        child,
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        record,
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        identity,
    })
}

pub(super) fn wait<C: ChildStatus>(child: &mut C) -> Result<ExitStatus> {
    let status = child.wait().map_err(|error| error.to_string())?;
    crate::platform::shutdown_child_exited();
    Ok(status)
}

pub(super) fn finish(name: &str, run_id: &str, child_id: u32, status: ExitStatus) -> Result<()> {
    let _guard = lock(None)?;
    let Some(mut record) = read_own_run(name, run_id)? else {
        return Ok(());
    };
    if record["pid"].as_u64() != Some(child_id.into()) {
        return Ok(());
    }
    let signal = crate::platform::shutdown_signal();
    let exit = ExitInfo::of(status);
    record["exit_code"] = json!(exit.code);
    record["termination_signal"] =
        json!(exit
            .signal
            .or(if signal == 0 { None } else { Some(signal) }));
    record["exited_at"] = json!(now());
    if terminate::saved::completed(&record) {
        return write(&mut record);
    }
    record["completion_source"] = json!("supervisor");
    let paused = record.get("pausing").is_some() || record["paused"].as_bool().unwrap_or(false);
    let successful = status.success()
        && signal == 0
        && !paused
        && string(&record, "expected_id").is_empty()
        && string(&record, "error").is_empty();
    let clean = successful
        && !string(&record, "conversation_id").is_empty()
        && archive::known_exit(&record);
    let empty = successful && archive::empty_codex(&record);
    record["completion_reason"] = json!(if paused {
        "pause"
    } else if signal != 0 || exit.signal.is_some() {
        "signal"
    } else if clean {
        "clean_exit"
    } else if empty {
        archive::EMPTY_CODEX_EXIT
    } else {
        "unconfirmed_exit"
    });
    write(&mut record)?;
    // Exit evidence may commit while Terminate owns finalization. Neither a
    // clean SessionEnd nor failed Restore may archive or discard this record.
    if terminating::pending(&record) || owned_pending(&record) {
        return Ok(());
    }
    if archive::failed_restore(&mut record)? {
        return Ok(());
    }
    if clean || empty {
        let archive_id = archive::save(&record)?;
        drop(_guard);
        // A launch without a confirmed conversation cannot restore a checkout.
        if clean {
            super::worktree_lifecycle::after_archive(&record, &archive_id);
        }
    }
    Ok(())
}
