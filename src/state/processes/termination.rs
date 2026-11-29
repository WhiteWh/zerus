//! Stop a verified Unix agent tree before terminal teardown loses its ancestry.
//! Never infer ownership from a folder, executable name or reusable process group.
use super::*;
use crate::platform::{PinnedProcess, ProcessRow, ProcessState};
use std::process::Command;
use std::time::{Duration, Instant};

const MAX_PROCESSES: usize = 4096;

struct Frozen {
    process: PinnedProcess,
    resume_on_drop: bool,
}
impl Frozen {
    fn new(pid: u32, birth: &str, deadline: Instant) -> Result<Self> {
        let mut frozen = Self {
            process: PinnedProcess::pin(pid, birth)?,
            resume_on_drop: false,
        };
        if frozen.process.state()? == ProcessState::Running {
            frozen.resume_on_drop = true;
            frozen.process.stop()?;
        }
        while frozen.process.state()? == ProcessState::Running {
            if Instant::now() >= deadline {
                return Err("Could not suspend the session process tree".into());
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        Ok(frozen)
    }
}
impl Drop for Frozen {
    fn drop(&mut self) {
        if self.resume_on_drop {
            let _ = self.process.resume();
        }
    }
}

pub(in crate::state) struct Termination {
    processes: BTreeMap<u32, Frozen>,
    // Restore temporary stops before restoring signal handling. SIGHUP/SIGTERM
    // cancel acquisition through its bounded loop, allowing RAII cleanup.
    _signals: crate::platform::ShutdownGuard,
}

fn process_table(deadline: Instant) -> Result<BTreeMap<u32, ProcessRow>> {
    let (status, out, _) = crate::platform::run_bounded(
        Command::new("ps")
            .args(["-axo", "pid=,ppid=,pgid="])
            .env("LC_ALL", "C"),
        [1024 * 1024, 4096],
        deadline,
        &|| crate::platform::shutdown_signal() != 0,
    )
    .map_err(|_| "Could not verify the session process tree")?;
    if !status.success() {
        return Err("Could not read the session process tree".into());
    }
    let mut rows = BTreeMap::new();
    for line in std::str::from_utf8(&out)
        .map_err(|_| "Invalid process inventory")?
        .lines()
    {
        let numbers = line
            .split_whitespace()
            .map(str::parse::<u32>)
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|_| "Invalid process inventory")?;
        if numbers.len() != 3 || numbers[0] == 0 || rows.len() >= 32768 {
            return Err("Incomplete or excessive process inventory".into());
        }
        let row = ProcessRow {
            pid: numbers[0],
            parent: numbers[1],
            group: Some(numbers[2]),
        };
        if rows.insert(row.pid, row).is_some() {
            return Err("Duplicate process identity in inventory".into());
        }
    }
    if !rows.contains_key(&std::process::id()) {
        return Err("Current process is absent from the inventory".into());
    }
    Ok(rows)
}

impl Termination {
    pub(in crate::state) fn prepare(record: &Value) -> Result<Option<Self>> {
        Self::prepare_original(
            record,
            #[cfg(target_os = "linux")]
            None,
        )
    }

    #[cfg(target_os = "linux")]
    pub(in crate::state) fn prepare_verified(
        record: &Value,
        original: &crate::state::lifecycle::native::Original,
    ) -> Result<Self> {
        Self::prepare_original(record, Some(original))?
            .ok_or_else(|| "The verified original exited before termination; terminal kept".into())
    }

    fn prepare_original(
        record: &Value,
        #[cfg(target_os = "linux")] original: Option<&crate::state::lifecycle::native::Original>,
    ) -> Result<Option<Self>> {
        if supervisor::owned_pending(record) {
            return Err("Original descendant owner requires a cohort-aware controller; terminal kept".into());
        }
        let root = record["pid"]
            .as_u64()
            .and_then(|pid| u32::try_from(pid).ok())
            .filter(|pid| *pid > 0)
            .ok_or("Invalid agent PID")?;
        #[cfg(target_os = "linux")]
        let verified = original.is_some();
        #[cfg(target_os = "macos")]
        let verified = false;
        if !verified && !process_alive(record) {
            return if crate::platform::process_state(root, None)? == ProcessState::Exited {
                Ok(None)
            } else {
                Err("Agent process identity changed; terminal kept".into())
            };
        }
        let deadline = Instant::now() + Duration::from_secs(3);
        let signals = crate::platform::ShutdownGuard::install().map_err(|e| e.to_string())?;
        let rows = process_table(deadline)?;
        // An invocation inside this tree cannot both kill itself and confirm the
        // result. Refuse before suspending any caller or caller ancestor.
        let mut caller = std::process::id();
        for _ in 0..=rows.len() {
            if caller == root {
                return Err("Terminate this session from outside its own process tree".into());
            }
            let Some(row) = rows.get(&caller) else {
                break;
            };
            if row.parent <= 1 || row.parent == caller {
                break;
            }
            caller = row.parent;
        }
        let legacy_birth = || {
            let identity = crate::platform::process_identity(root)
                .ok_or("Agent process identity is unavailable")?;
            if !process_alive(record) {
                return Err("Agent identity changed before termination".to_owned());
            }
            Ok(identity.birth)
        };
        #[cfg(target_os = "linux")]
        let birth = if let Some(original) = original {
            original.recheck(record, crate::state::lifecycle::native::Operation::Terminate, None)?;
            original.child_birth()?
        } else {
            legacy_birth()?
        };
        #[cfg(target_os = "macos")]
        let birth = legacy_birth()?;
        let mut owned = Self {
            processes: BTreeMap::new(),
            _signals: signals,
        };
        owned
            .processes
            .insert(root, Frozen::new(root, &birth, deadline)?);
        let mut stable = false;
        loop {
            if Instant::now() >= deadline || crate::platform::shutdown_signal() != 0 {
                return Err("Session process verification was interrupted; terminal kept".into());
            }
            if owned.processes[&root].process.state()? != ProcessState::Stopped {
                return Err("Agent exited during process verification; terminal kept".into());
            }
            let rows = process_table(deadline)?;
            let mut added = false;
            // Parents are stopped before their children. Repeat within a sample
            // for PID wraparound and arbitrary tree depth; sample again afterward
            // to include children forked just before a parent became stopped.
            loop {
                let mut progress = false;
                for row in rows.values() {
                    if owned.processes.contains_key(&row.pid) {
                        continue;
                    }
                    let Some(parent) = owned.processes.get(&row.parent) else {
                        continue;
                    };
                    if parent.process.state()? != ProcessState::Stopped {
                        return Err("Session process ancestry changed; terminal kept".into());
                    }
                    let Some(identity) = crate::platform::process_identity(row.pid) else {
                        if crate::platform::process_state(row.pid, None)? == ProcessState::Exited {
                            continue;
                        }
                        return Err(
                            "A session child process could not be identified; terminal kept".into(),
                        );
                    };
                    if identity.parent != row.parent {
                        continue;
                    }
                    if owned.processes.len() >= MAX_PROCESSES || Instant::now() >= deadline {
                        return Err(
                            "Session process tree exceeded its verification bound; terminal kept"
                                .into(),
                        );
                    }
                    let child = Frozen::new(row.pid, &identity.birth, deadline)?;
                    if owned.processes[&row.parent].process.state()? != ProcessState::Stopped {
                        return Err("Session process ancestry changed; terminal kept".into());
                    }
                    owned.processes.insert(row.pid, child);
                    progress = true;
                    added = true;
                }
                if !progress {
                    break;
                }
            }
            if !added && stable {
                for frozen in owned.processes.values() {
                    if frozen.process.state()? == ProcessState::Running {
                        return Err("A session process resumed during verification; terminal kept".into());
                    }
                }
                if owned.processes[&root].process.state()? != ProcessState::Stopped {
                    return Err("Agent identity changed during process verification; terminal kept".into());
                }
                return Ok(Some(owned));
            }
            stable = !added;
        }
    }

    /// Called only after the exact terminal accepted teardown. Frozen children
    /// cannot fork replacements while their confirmed identities are killed.
    /// Terminate is forced; Pause and native Stop retain their existing meaning.
    pub(in crate::state) fn finish(&self) -> Result<()> {
        // End the agent too: resuming it for a hangup would allow its shutdown
        // handlers to fork after the verified tree was fenced. Reparenting also
        // lets init reap killed children while the agent's supervisor reaps it.
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut signalled = std::collections::BTreeSet::new();
        loop {
            let mut remaining = false;
            for (&pid, frozen) in &self.processes {
                // Darwin can temporarily withhold BSD info while a killed PID
                // is still present. Unknown is pending, never proof of exit.
                match frozen.process.state() {
                    Ok(ProcessState::Exited) => {}
                    Ok(_) => {
                        remaining = true;
                        if !signalled.contains(&pid) && frozen.process.kill().is_ok() {
                            signalled.insert(pid);
                        }
                    }
                    Err(_) => remaining = true,
                }
            }
            if !remaining {
                break;
            }
            if Instant::now() >= deadline {
                return Err("Terminal closed, but owned background processes have not exited; cleanup was not started".into());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Ok(())
    }

    /// Ask the pinned original tree to exit together. Restore only the
    /// temporary suspensions we issued and leave the terminal intact while
    /// any of these processes may still be running.
    pub(in crate::state) fn request_normal_stop(&mut self) -> Option<String> {
        // A process can exit during this handoff. An unavailable read for one
        // pin must neither prove exit nor leave the other original pins suspended.
        let mut issue = None;
        for (&pid, frozen) in &self.processes {
            if let Err(error) = frozen.process.terminate() {
                issue.get_or_insert_with(|| format!("SIGTERM for original PID {pid}: {error}"));
            }
        }
        for (&pid, frozen) in &mut self.processes {
            if !frozen.resume_on_drop {
                continue;
            }
            match frozen.process.resume() {
                Ok(()) => frozen.resume_on_drop = false,
                Err(error) => {
                    issue.get_or_insert_with(|| format!("Restoring original PID {pid}: {error}"));
                }
            }
        }
        issue
    }

    pub(in crate::state) fn wait_normal_exit(&self, signal_issue: Option<String>) -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && crate::platform::shutdown_signal() == 0 {
            if self.processes.values().all(|frozen| {
                #[cfg(target_os = "linux")]
                {
                    // A zombie leader can still have live threads. Only the
                    // original process pidfd proves the whole group exited.
                    matches!(frozen.process.exit_observed(), Ok(true))
                }
                #[cfg(target_os = "macos")]
                {
                    frozen.process.state() == Ok(ProcessState::Exited)
                }
            }) {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let detail = "Stop was not confirmed. The original binding and terminal were kept.";
        Err(match signal_issue {
            Some(issue) => format!("{detail} {issue}"),
            None => detail.into(),
        })
    }
}
