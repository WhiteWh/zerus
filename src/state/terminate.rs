//! Explicit stop-and-archive. `kill`/`forget` retain their removal semantics.
use super::*;
use std::time::{Duration, Instant};
use zerus_client_core::end_action::FolderChoice;

pub(super) mod saved;

pub(super) const SESSION_CHANGED: &str = "session changed before termination; refresh and try again";

pub(super) fn dispatch(args: &[String], dry: bool) -> Result<i32> { dispatch_scoped(args,dry,None,false) }

pub(super) fn dispatch_scoped(args: &[String], dry: bool, scope: Option<&session_action::Scope>, forget: bool) -> Result<i32> {
    dispatch_with_folder(args, dry, scope, forget, None)
}

pub(super) fn dispatch_with_folder(
    args: &[String],
    dry: bool,
    scope: Option<&session_action::Scope>,
    forget: bool,
    choice: Option<FolderChoice>,
) -> Result<i32> {
    let (name, expected_run) = match args {
        [name] => (name.as_str(), None),
        [name, flag, run] if flag == "--expected-run-id" && !run.is_empty() => {
            (name.as_str(), Some(run.as_str()))
        }
        _ => return Err("usage: hgs terminate <session> [--expected-run-id ID]".into()),
    };
    let (original, verified, had_terminal) = {
        let _guard = lock(None)?;
        let record = read(name)?;
        terminating::check_mutation(&record)?;
        if supervisor::owned_pending(&record) {
            return Err("Original descendant owner requires a cohort-aware controller; terminal kept".into());
        }
        if let Some(scope)=scope {scope.check(&record)?;}
        if expected_run.is_some_and(|run| run != string(&record, "run_id")) {
            return Err(SESSION_CHANGED.into());
        }
        let snapshot = live()?;
        // The session's own terminal (P3b), never another under its label;
        // a terminal another session's launch holds is not this session's.
        let own = terminal_live(&snapshot, &record)?;
        #[cfg(target_os = "linux")]
        let verified = if own && scope.is_some() && !forget && record["agent"] == "codex"
            && record["run_identity_version"] == 1 && !process_alive(&record)
        {
            // Original process exit alone cannot identify the currently
            // hosted pane. tmux can respawn it under the same ID and run.
            let witness = lifecycle::native::observe(&record, lifecycle::native::Operation::Terminate)
                .ok_or("Could not verify the exact session processes; terminal kept")?;
            Some(lifecycle::native::Original::pin(witness)?)
        } else {
            None
        };
        #[cfg(not(target_os = "linux"))]
        let verified = ();
        if let Some(panes) = panes_of(&snapshot, &record).filter(|_| own) {
            if panes.len() != 1
                || panes[0].0 != string(&record, "pane")
                || panes[0].2 != string(&record, "run_id")
                || panes[0].2.is_empty()
            {
                return Err("session terminal identity changed; refresh before terminating".into());
            }
            let resolve_terminal = || {
                backend::current().pane_info(
                    backend::Target::Pane(string(&record, "pane")),
                    &[backend::PaneField::SessionId],
                ).map(|info| info.value().to_owned())
            };
            #[cfg(target_os = "linux")]
            let target = match &verified {
                Some(original) => original.terminal_session_id().to_owned(),
                None => resolve_terminal()?,
            };
            #[cfg(not(target_os = "linux"))]
            let target = resolve_terminal()?;
            if !target
                .strip_prefix('$')
                .is_some_and(|id| !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()))
            {
                return Err("could not confirm the session terminal".into());
            }
            if !dry {
                // Pin the tmux instance, never resolve a reusable name a second time.
                // The writer lock prevents a concurrent HGS rename/relaunch here.
                // Pin Keep before terminal teardown can race the supervisor's
                // archive hook. Never let a failed pin turn into ordinary cleanup.
                worktree_lifecycle::prepare_choice(&record, choice)?;
                if let Some(scope)=scope {scope.changing();}
                #[cfg(target_os = "linux")]
                let owned = match &verified {
                    Some(original) => processes::Termination::prepare_verified(&record, original).map(Some),
                    None => processes::Termination::prepare(&record),
                }.map_err(|error| format!("Could not verify session processes; terminal kept: {error}"))?;
                #[cfg(target_os = "macos")]
                let owned = processes::Termination::prepare(&record)
                    .map_err(|error| format!("Could not verify session processes; terminal kept: {error}"))?;
                #[cfg(target_os = "linux")]
                if let Some(original) = &verified {
                    original.kill_terminal(&record)?;
                } else {
                    backend::current().kill_session(backend::Target::Session(&target))?;
                }
                #[cfg(not(target_os = "linux"))]
                backend::current().kill_session(backend::Target::Session(&target))?;
                #[cfg(any(target_os = "linux", target_os = "macos"))]
                if let Some(owned) = owned { owned.finish()
                    .map_err(|error| format!("Terminal closed, but process shutdown was not confirmed; worktree kept: {error}"))?; }
            }
        } else {
            if process_alive(&record) {
                return Err(
                    "tracked agent is running without its expected terminal; no process was stopped"
                        .into(),
                );
            }
            require_exit_without_terminal(&record, scope, forget)?;
            if !dry {
                worktree_lifecycle::prepare_choice(&record, choice)?;
            }
        }
        (record, verified, own)
    };
    if dry {
        println!("hgs: would terminate and archive {name}");
        return Ok(0);
    }
    // Supervisors and final hooks can now record the exit. On timeout the binding
    // stays in place: stopping a terminal must never silently forget its history.
    // A Windows session host first pauses the agent for up to 10 s, then closes
    // its console, which leaves another 5 s (spec D11).
    let deadline = Instant::now() + Duration::from_secs(if cfg!(windows) { 20 } else { 10 });
    while termination_pending(&original, &verified)? {
        if Instant::now() >= deadline {
            return Err(
                "terminal closed, but the agent has not exited; its saved binding was kept".into(),
            );
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    // A Windows session host lists the session until its supervisor has recorded
    // the exit, which takes the state lock, and ended (spec D11): wait for that
    // without the lock. tmux dropped it with kill-session already.
    #[cfg(windows)]
    while listed(&live()?, terminal_name(&original), string(&original, "run_id")) {
        if Instant::now() >= deadline {
            return Err(
                "terminal closed, but its supervisor has not ended; its saved binding was kept"
                    .into(),
            );
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _guard = lock(None)?;
    if let Some(archived) = archive::complete_records()?.into_iter().find(|entry| {
        entry["name"] == original["name"]
            && entry["conversation_id"] == original["conversation_id"]
            && (entry["run_id"] == original["run_id"]
                || (!string(&original, "restore_archive_id").is_empty()
                    && entry["archive_id"] == original["restore_archive_id"]))
    }) {
        if forget {
            // Check every retained binding and recovery reference before the
            // first removal. A newly launched/awaiting restore owns its source.
            let current = if record_path(name).exists() {
                Some(read(name)?)
            } else {
                None
            };
            forget_archive_preflight(&archived, current.as_ref(), scope)?;
            let snapshot = live()?;
            let running = match current.as_ref() {
                Some(record) => terminal_live(&snapshot, record)? || process_alive(record),
                None => snapshot.contains_key(name),
            };
            if running {
                return Err("Session is still running; no archive or binding was forgotten".into());
            }
            if let Some(scope) = scope {
                scope.changing();
            }
            archive::remove_synced(&archive::path(string(&archived, "archive_id"))?)?;
            if let Some(record) = &current {
                storage::remove_record(record)?;
            }
            worktree_lock::left(&archived);
            if let Some(record) =
                current.filter(|record| record["session_id"] != archived["session_id"])
            {
                worktree_lock::left(&record);
            }
        } else {
            drop(_guard);
            worktree_lifecycle::after_termination(
                &archived,
                string(&archived, "archive_id"),
                choice,
            );
            if let Some(scope) = scope {
                scope.result_record(&archived);
            } else {
                println!("hgs: archived {name} ({})", string(&archived, "archive_id"));
            }
        }
        return Ok(0);
    }
    let mut record = read(name)?;
    if let Some(scope)=scope {scope.check(&record)?;}
    if record["run_id"] != original["run_id"] || record["created"] != original["created"] {
        return Err(
            "session binding changed while terminating; the replacement was left intact".into(),
        );
    }
    // No live instance of the session may be removed from the catalog.
    if terminal_live(&live()?, &record)? || process_alive(&record) {
        return Err("session is still running; its saved binding was kept".into());
    }
    if !had_terminal {
        require_exit_without_terminal(&record, scope, forget)?;
    }
    if let Some(scope)=scope {scope.changing();}
    if forget {
        storage::remove_record(&record)?;
        worktree_lock::left(&record);
        return Ok(0);
    }
    record["completion_source"] = json!("manual_terminate");
    record["completion_reason"] = json!("user_terminated");
    let id = archive::save(&record)?;
    let archived = archive::read_archive(name,&id)?;
    drop(_guard);
    worktree_lifecycle::after_termination(&record, &id, choice);
    if let Some(scope)=scope {scope.result_record(&archived);} else {println!("hgs: terminated and archived {name} ({id})");}
    Ok(0)
}

#[cfg(target_os = "linux")]
fn termination_pending(record: &Value, original: &Option<lifecycle::native::Original>) -> Result<bool> {
    original.as_ref().map_or_else(|| Ok(process_alive(record)), |pin| pin.child_exited().map(|exited| !exited))
}

#[cfg(not(target_os = "linux"))]
fn termination_pending(record: &Value, _: &()) -> Result<bool> {
    Ok(process_alive(record))
}

fn require_exit_without_terminal(record: &Value, scope: Option<&session_action::Scope>, forget: bool) -> Result<()> {
    #[cfg(target_os = "linux")]
    {
        // A running-row confirmation with a missing terminal may have lost
        // its original pane without either recorded process exiting. A wall
        // stamp mismatch, unavailable launch pin or occupied PID proves no
        // exit here. The exact, already-ended binding remains archivable.
        if scope.is_some() && !forget && record["agent"] == "codex"
            && record["run_identity_version"] == 1
        {
            use crate::platform::ProcessState::Exited;
            let exited = process_index_writer::original_pin(record).is_some_and(|pin| {
                [pin.child.pid, pin.supervisor.pid].into_iter()
                    .all(|pid| crate::platform::process_state(pid, None) == Ok(Exited))
            });
            if !exited {
                return Err("Could not confirm the original session exited without its terminal; binding kept".into());
            }
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (record, scope, forget);
    }
    Ok(())
}

/// Whether `snapshot` still lists the terminal `terminal` with a pane of run
/// `run_id`.
#[cfg_attr(not(windows), allow(dead_code))]
fn listed(snapshot: &Snapshot, terminal: &str, run_id: &str) -> bool {
    snapshot
        .get(terminal)
        .is_some_and(|panes| panes.iter().any(|(_, _, run)| run == run_id))
}

fn forget_archive_preflight(archived: &Value, current: Option<&Value>, scope: Option<&session_action::Scope>) -> Result<()> {
    if let Some(current)=current {
        if !string(current,"restore_archive_id").is_empty() && current["restore_archive_id"] == archived["archive_id"] {
            return Err("Archive restore is awaiting confirmation; its recovery source was kept".into());
        }
        if let Some(scope)=scope {scope.check(current)?;}
    }
    Ok(())
}

#[cfg(test)] mod scoped_tests {
    use super::*;
    #[test] fn replacement_restore_protects_archive_before_any_removal() {
        let archived=json!({"archive_id":"archive","run_id":"old"});
        let replacement=json!({"run_id":"new","restore_archive_id":"archive"});
        assert!(forget_archive_preflight(&archived,Some(&replacement),None).is_err());
        assert!(forget_archive_preflight(&archived,None,None).is_ok());
    }
    #[test] fn only_the_terminated_run_keeps_the_wait() {
        let pane=|run: &str| ("%1".to_owned(),"0".to_owned(),run.to_owned());
        let snapshot=Snapshot::from([("a".to_owned(),vec![pane("run-1")]),("b".to_owned(),vec![pane("run-2")])]);
        assert!(listed(&snapshot,"a","run-1"));
        // Another run under the name, or none, ends the wait; the binding checks
        // after it refuse a replacement.
        assert!(!listed(&snapshot,"a","run-2"));
        assert!(!listed(&snapshot,"c","run-1"));
        assert!(!listed(&Snapshot::new(),"a","run-1"));
    }
}
