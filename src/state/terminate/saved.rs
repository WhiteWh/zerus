//! Stop the confirmed original and leave its launch record in Saved.
use super::*;

pub(in crate::state) const FLAG: &str = "--keep-saved";
pub(in crate::state) const ACTION: &str = "stop_saved";
const UNAVAILABLE: &str = "Stop into Saved requires a verified, resumable Claude, Codex or Kimi session on Linux or macOS";

pub(in crate::state) fn supported(record: &Value) -> bool {
    cfg!(any(target_os = "linux", target_os = "macos"))
        && matches!(string(record, "agent"), "claude" | "codex" | "kimi" | "agy")
        && !string(record, "conversation_id").is_empty()
        && string(record, "expected_id").is_empty()
        && record["restore_archive_id"].is_null()
        && record["pausing"].is_null()
        && !supervisor::owned_pending(record)
}

pub(in crate::state) fn completed(record: &Value) -> bool {
    record["completion_source"] == "manual_stop_saved"
}

pub(in crate::state) fn dispatch(
    args: &[String],
    scope: Option<&session_action::Scope>,
) -> Result<i32> {
    let dry = args.iter().any(|arg| arg == "--dry-run");
    let args: Vec<_> = args
        .iter()
        .filter(|arg| !matches!(arg.as_str(), FLAG | "--dry-run"))
        .collect();
    let (name, run) = match args.as_slice() {
        [name] => (name.as_str(), None),
        [name, flag, run] if flag.as_str() == "--expected-run-id" && !run.is_empty() => {
            (name.as_str(), Some(run.as_str()))
        }
        _ => {
            return Err(
                "usage: hgs terminate <session> --keep-saved [--expected-run-id ID]".into(),
            );
        }
    };
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        stop(name, run, dry, scope)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (name, run, dry, scope);
        Err(UNAVAILABLE.into())
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn stop(
    name: &str,
    expected: Option<&str>,
    dry: bool,
    scope: Option<&session_action::Scope>,
) -> Result<i32> {
    let (original, marker, terminal, tree, signal_issue) = {
        let _guard = lock(None)?;
        let mut record = read(name)?;
        terminating::check_mutation(&record)?;
        if let Some(scope) = scope {
            scope.check(&record)?;
        }
        if expected.is_some_and(|run| run != string(&record, "run_id")) {
            return Err("Session identity changed. Its replacement was kept.".into());
        }
        if !supported(&record) || !matches(&record, panes_of(&live()?, &record)) {
            return Err(UNAVAILABLE.into());
        }
        recipes::verify_history(&record, false)?;
        recipes::resume_argv(
            string(&record, "agent"),
            &recipes::argv(&record)?,
            string(&record, "conversation_id"),
        )?;
        let terminal = OriginalTerminal::read(&record)?;
        if dry {
            println!("hgs: would stop {name} and keep it in Saved");
            return Ok(0);
        }
        #[cfg(target_os = "linux")]
        let mut tree = if record["run_identity_version"] == 1 && !process_alive(&record) {
            let witness =
                lifecycle::native::observe(&record, lifecycle::native::Operation::Terminate)
                    .ok_or(
                        "Could not verify the original session processes. The terminal was kept.",
                    )?;
            let original = lifecycle::native::Original::pin(witness)?;
            processes::Termination::prepare_verified(&record, &original)?
        } else {
            processes::Termination::prepare(&record)?
                .ok_or("The original process exited while checking. The terminal was kept.")?
        };
        #[cfg(target_os = "macos")]
        let mut tree = processes::Termination::prepare(&record)?
            .ok_or("The original process exited while checking. The terminal was kept.")?;
        if OriginalTerminal::read(&record)? != terminal {
            return Err("The original terminal changed before Stop.".into());
        }
        let marker = json!({"action":ACTION,"run_id":record["run_id"],"request_id":uuid::Uuid::new_v4().to_string()});
        // Older running supervisors already recognize this reservation as an
        // intentional exit. The terminating marker fences concurrent writers.
        let owner = std::process::id();
        record["pausing"] = json!({"pid":owner,"start":process_start(owner)});
        let pause_owner = record["pausing"].clone();
        record["terminating"] = marker.clone();
        if let Some(scope) = scope {
            scope.changing();
        }
        write(&mut record)?;
        let signal_issue = tree.request_normal_stop();
        (record, (marker, pause_owner), terminal, tree, signal_issue)
    };
    // The supervisor and final hooks must be able to record exit while the
    // original marker prevents a concurrent write or automatic archive.
    tree.wait_normal_exit(signal_issue)?;
    terminal.settle()?;
    let _guard = lock(None)?;
    let mut record = read(name)?;
    if lifecycle::saved_binding(&record) != lifecycle::saved_binding(&original)
        || record["terminating"] != marker.0
        || record["pausing"] != marker.1
        || terminal_live(&live()?, &record)?
        || process_alive(&record)
    {
        return Err("Stop settlement is unconfirmed. The session binding was kept.".into());
    }
    record["completion_source"] = json!("manual_stop_saved");
    record["completion_reason"] = json!("user_stopped");
    record["exited_at"] = json!(now());
    record.as_object_mut().unwrap().remove("terminating");
    record.as_object_mut().unwrap().remove("pausing");
    write(&mut record)?;
    if let Some(scope) = scope {
        scope.result_record(&record);
    } else {
        println!("hgs: stopped {name} and kept it in Saved");
    }
    Ok(0)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[derive(PartialEq)]
struct OriginalTerminal {
    pane: String,
    session: String,
    server: String,
    created: String,
    process: String,
    run: String,
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
impl OriginalTerminal {
    fn read(record: &Value) -> Result<Self> {
        use backend::PaneField::*;
        let pane = string(record, "pane");
        let info = backend::current().pane_info(
            backend::Target::Pane(pane),
            &[
                PaneId,
                SessionId,
                ServerPid,
                SessionCreated,
                PanePid,
                RunMarker,
                Dead,
                SessionWindows,
                WindowPanes,
            ],
        )?;
        let changed = "The original terminal identity could not be verified";
        let fields = info.fields();
        let [found, session, server, created, process, run, "0", "1", "1"] = fields.as_slice()
        else {
            return Err(changed.into());
        };
        let digits = |s: &str| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit());
        if *found != pane
            || *run != string(record, "run_id")
            || process.parse::<u64>().ok() != record["supervisor"]["pid"].as_u64()
            || record["supervisor"]["pid"].as_u64().is_none()
            || !pane.strip_prefix('%').is_some_and(digits)
            || !session.strip_prefix('$').is_some_and(digits)
            || ![server, created, process]
                .into_iter()
                .all(|value| digits(value))
            || !zerus_client_core::creation::canonical_uuid(run)
        {
            return Err(changed.into());
        }
        let supervisor = process.parse::<u32>().map_err(|_| changed)?;
        let agent = record["pid"]
            .as_u64()
            .and_then(|pid| u32::try_from(pid).ok())
            .ok_or(changed)?;
        if crate::platform::process_identity(agent)
            .is_none_or(|identity| identity.parent != supervisor)
        {
            return Err(changed.into());
        }
        if record.get("process_index_pin").is_some() {
            use crate::platform::ProcessState::{Running, Stopped};
            if !matches!(
                process_index_writer::original_process_states(record),
                Some((Running | Stopped, Some(Running)))
            ) {
                return Err(changed.into());
            }
        } else if string(&record["supervisor"], "start") != process_start(supervisor) {
            return Err(changed.into());
        }
        Ok(Self {
            pane: pane.into(),
            session: (*session).into(),
            server: (*server).into(),
            created: (*created).into(),
            process: (*process).into(),
            run: (*run).into(),
        })
    }

    fn settle(&self) -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(3);
        // Newer tmux clears pane_pid once the original pane is dead.
        // The atomic comparison still requires the original run and a dead
        // pane, so a live replacement can never be closed.
        let mut condition = format!(
            "#{{&&:#{{||:#{{==:#{{pane_pid}},}},#{{==:#{{pane_pid}},{}}}}},#{{&&:#{{==:#{{session_windows}},1}},#{{==:#{{window_panes}},1}}}}}}",
            self.process,
        );
        for (key, value) in [
            ("pane_id", self.pane.as_str()),
            ("session_id", &self.session),
            ("@hgs_run", &self.run),
            ("pid", &self.server),
            ("session_created", &self.created),
            ("pane_dead", "1"),
        ] {
            condition = format!("#{{&&:#{{==:#{{{key}}},{value}}},{condition}}}");
        }
        let effect = format!("kill-pane -t {}", self.pane);
        while Instant::now() < deadline {
            let (snapshot, names) = storage::live_sessions()?;
            if !names.contains_key(&self.session)
                && !snapshot
                    .values()
                    .flatten()
                    .any(|(pane, _, _)| pane == &self.pane)
            {
                return Ok(());
            }
            let result = crate::platform::output_until(
                std::process::Command::new("tmux").args([
                    "if-shell",
                    "-F",
                    "-t",
                    &self.pane,
                    &condition,
                    &effect,
                    "display-message -p HGS_SAVED_STOP_WAIT",
                ]),
                deadline.saturating_duration_since(Instant::now()),
            );
            if result.is_ok_and(|out| out.status.success() && out.stdout.is_empty()) {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        Err("Stop was not confirmed. The original terminal did not settle.".into())
    }
}
