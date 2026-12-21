//! Provider-independent control of verified OS process trees. Native call IDs
//! are never interpreted as PIDs or matched to a process by command text.
use super::*;
use crate::platform::ProcessRow;
use std::time::{Duration, Instant};

#[derive(Clone)]
struct Process {
    pid: u32,
    parent: u32,
    group: Option<u32>,
    birth: String,
    started: f64,
    command: String,
    executable: String,
    #[cfg(unix)]
    tracking_hook_shell: bool,
}

/// Shells an agent starts for its commands, by `platform::program_name`.
/// Windows has no process groups, so its own shells mark background work there.
const SHELLS: &[&str] = if cfg!(windows) {
    &["bash", "zsh", "sh", "dash", "fish", "nu", "pwsh", "powershell", "cmd"]
} else {
    &["bash", "zsh", "sh", "dash", "fish", "nu", "pwsh"]
};

const MAX_ANCESTRY: usize = 128;
fn descendant(pid: u32, root: u32, rows: &BTreeMap<u32, Process>) -> bool {
    let mut at = pid;
    for _ in 0..MAX_ANCESTRY {
        let Some(p) = rows.get(&at) else {
            return false;
        };
        if p.parent == root {
            return true;
        }
        if p.parent == at || p.parent <= 1 {
            return false;
        }
        at = p.parent;
    }
    false
}
impl From<ProcessRow> for Process {
    fn from(row: ProcessRow) -> Self {
        Self {
            pid: row.pid,
            parent: row.parent,
            group: row.group,
            birth: String::new(),
            started: 0.,
            command: String::new(),
            executable: String::new(),
            #[cfg(unix)]
            tracking_hook_shell: false,
        }
    }
}

fn process_table() -> Result<BTreeMap<u32, Process>> {
    Ok(crate::platform::process_table()?.into_iter().map(|(pid, row)| (pid, row.into())).collect())
}

#[cfg(unix)]
fn tracking_hook_shell(
    argv: Option<&[String]>,
    runner: &str,
    expected: &std::cell::OnceCell<Option<String>>,
) -> bool {
    let Some([_, flag, command]) = argv else {
        return false;
    };
    if flag != "-c" || !command.ends_with(" __state hook") {
        return false;
    }
    // Shell operators or additional commands do not match the exact command
    // installed for the selected run. Match the raw argv before display clipping.
    expected
        .get_or_init(|| {
            if Path::new(runner).is_absolute() {
                hooks::fresh_command(runner).ok()
            } else {
                None
            }
        })
        .as_ref()
        == Some(command)
}

fn verified_table(
    record: &Value,
    mut rows: BTreeMap<u32, Process>,
    owner_birth: Option<&str>,
) -> Result<BTreeMap<u32, Process>> {
    let root = record["pid"].as_u64().unwrap_or(0) as u32;
    let owner_current = owner_birth.map_or_else(
        || process_alive(record),
        |birth| crate::platform::process_identity(root).is_some_and(|owner| owner.birth == birth),
    );
    if !owner_current {
        return Err("The owning agent process changed".into());
    }
    let eligible: Vec<_> = rows
        .keys()
        .copied()
        .filter(|&pid| pid == root || descendant(pid, root, &rows))
        .collect();
    rows.retain(|pid, _| eligible.contains(pid));
    #[cfg(unix)]
    let runner = string(record, "hgs");
    #[cfg(unix)]
    let expected_hook = std::cell::OnceCell::new();
    rows.retain(|pid, p| {
        if let Some(identity) = crate::platform::process_identity(*pid) {
            if identity.parent == p.parent && identity.group == p.group {
                p.birth = identity.birth;
                p.started = identity.started;
                // Read executable/argv from the kernel, not newline-delimited `ps` command
                // text. A command containing newlines must not spoof a process row or helper.
                if let Some(image) = crate::platform::describe(*pid) {
                    #[cfg(unix)]
                    {
                        p.tracking_hook_shell = p.parent == root
                            && tracking_hook_shell(image.argv.as_deref(), runner, &expected_hook);
                    }
                    p.command = match image.argv {
                        Some(argv) => journal::clipped(&json!(argv.join(" ")), 16000),
                        None => image.executable.clone(),
                    };
                    p.executable = image.executable;
                    return true;
                }
            }
        }
        false
    });
    if owner_birth.is_some_and(|birth| rows.get(&root).is_none_or(|owner| owner.birth != birth)) {
        return Err("The owning agent process changed".into());
    }
    Ok(rows)
}

// Index only the topology of one OS sample. Build full process records
// only for candidates. The ordinary verifier still checks each candidate
// against the kernel for each owner.
struct ProcessTree {
    rows: BTreeMap<u32, ProcessRow>,
    children: BTreeMap<u32, Vec<u32>>,
}

impl ProcessTree {
    fn new(rows: BTreeMap<u32, ProcessRow>) -> Self {
        let mut children = BTreeMap::<_, Vec<_>>::new();
        for (&pid, process) in &rows {
            children.entry(process.parent).or_default().push(pid);
        }
        Self { rows, children }
    }

    fn candidates(&self, root: u32) -> BTreeMap<u32, Process> {
        let mut selected = BTreeMap::new();
        if let Some(owner) = self.rows.get(&root) {
            selected.insert(root, (*owner).into());
        }
        let mut pending = vec![(root, 0)];
        while let Some((parent, depth)) = pending.pop() {
            if depth == MAX_ANCESTRY || (depth > 0 && parent <= 1) {
                continue;
            }
            let Some(children) = self.children.get(&parent) else { continue };
            for &pid in children {
                if let std::collections::btree_map::Entry::Vacant(slot) = selected.entry(pid) {
                    slot.insert(self.rows[&pid].into());
                    pending.push((pid, depth + 1));
                }
            }
        }
        selected
    }
}

// One lazy OS table per fleet listing, with identities revalidated for each
// owner. This path never scans native transcripts or treats recorded jobs as
// current work. Do not retain this sample across separate listing requests.
#[derive(Default)]
pub(crate) struct WorkSample {
    rows: Option<Result<ProcessTree>>,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    watch: bool,
}
impl WorkSample {
    pub(crate) fn watch() -> Self {
        Self {
            rows: None,
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            watch: true,
        }
    }

    pub(crate) fn summary(&mut self, record: &Value, live: bool) -> Value {
        let unavailable = || json!({"count":null,"started_at":null,"command":"","sampled_at":now()});
        if !live || !process_alive(record) || string(record, "run_id").is_empty()
            || string(record, "conversation_id").is_empty() {
            return unavailable();
        }
        let Ok(tree) = self.rows.get_or_insert_with(|| {
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            if self.watch {
                if let Some(rows) = crate::platform::watch_process_table() {
                    return Ok(ProcessTree::new(rows));
                }
            }
            Ok(ProcessTree::new(crate::platform::process_table()?))
        }) else {
            return unavailable();
        };
        let root = record["pid"].as_u64().unwrap_or(0) as u32;
        let Ok(rows) = verified_table(record, tree.candidates(root), None) else { return unavailable(); };
        let current = roots(record, &rows);
        let first = current.iter().map(|pid| &rows[pid])
            .min_by(|a,b| a.started.total_cmp(&b.started));
        json!({"count":current.len(),"started_at":first.map(|p|p.started),
            "command":first.map(|p|journal::clipped(&json!(p.command),240)).unwrap_or_default(),"sampled_at":now()})
    }
}
fn roots(record: &Value, rows: &BTreeMap<u32, Process>) -> Vec<u32> {
    let root = record["pid"].as_u64().unwrap_or(0) as u32;
    let Some(agent) = rows.get(&root) else {
        return vec![];
    };
    let candidates: Vec<_> = rows
        .values()
        .filter(|p| {
            if p.pid == root
                || !descendant(p.pid, root, rows)
                || p.pid == std::process::id()
                || descendant(std::process::id(), p.pid, rows)
            {
                return false;
            }
            let executable =
                crate::platform::program_name(Path::new(&p.executable)).unwrap_or_default();
            let executable = executable.as_str();
            if [
                "codex-code-mode",
                "codex-code-mode-host",
                "codex-exec-server",
                "hgs",
                "hgs-tray",
            ]
            .contains(&executable)
            {
                return false;
            }
            let direct_shell = p.parent == root && SHELLS.contains(&executable);
            // A synchronous SessionStart hook can publish the binding before
            // its shell exits. A separate process group still establishes work.
            #[cfg(unix)]
            let direct_shell = direct_shell && !(p.group == agent.group && p.tracking_hook_shell);
            (p.group == Some(p.pid) && p.group != agent.group) || direct_shell
        })
        .map(|p| p.pid)
        .collect();
    candidates
        .iter()
        .copied()
        .filter(|pid| {
            !candidates
                .iter()
                .any(|other| pid != other && descendant(*pid, *other, rows))
        })
        .collect()
}
fn job(record: &Value, process: &Process, rows: &BTreeMap<u32, Process>) -> Value {
    let key = format!(
        "os-{:x}",
        Sha256::digest(
            json!([
                record["run_id"],
                record["conversation_id"],
                process.pid,
                process.birth
            ])
            .to_string()
        )
    );
    let children = rows
        .keys()
        .filter(|&&pid| descendant(pid, process.pid, rows))
        .count();
    json!({"id":key,"source":"process_tree","owner":"main","provider":record["agent"],
        "run_id":record["run_id"],"conversation_id":record["conversation_id"],"command":process.command,
        "os_pid":process.pid,"process_birth":process.birth,"started_at":process.started,"updated_at":now(),
        "status":"running","observed":true,"background":true,"child_count":children,
        "description":format!("PID {} ({} child processes)",process.pid,children),
        "capabilities":{"output":false,"stop":true,"stdin":false}})
}
pub(super) fn collect(record: &Value, jobs: &mut Jobs, owner_birth: Option<&str>) -> Result<()> {
    let rows = verified_table(record, process_table()?, owner_birth)?;
    for pid in roots(record, &rows).into_iter().take(MAX_JOBS) {
        put(jobs, job(record, &rows[&pid], &rows));
    }
    Ok(())
}

pub(super) fn stop(record: &Value, id: &str) -> Result<Value> {
    let guard = lock(None)?;
    let current = read(string(record, "name"))?;
    if current["run_id"] != record["run_id"]
        || current["conversation_id"] != record["conversation_id"]
        || current["pid"] != record["pid"]
        || !matches(&current, panes_of(&live()?, record))
        || !process_alive(&current)
    {
        return Err("Session changed before stopping the process".into());
    }
    let rows = verified_table(&current, process_table()?, None)?;
    let pid = roots(&current, &rows)
        .into_iter()
        .find(|pid| job(&current, &rows[pid], &rows)["id"] == id)
        .ok_or("This live process no longer belongs to the selected session")?;
    let mut targets: Vec<_> = rows
        .values()
        .filter(|p| p.pid == pid || descendant(p.pid, pid, &rows))
        .cloned()
        .collect();
    // Leaf processes first. Never signal the agent or a whole reusable process group.
    targets.sort_by_key(|p| {
        std::cmp::Reverse(
            rows.keys()
                .filter(|&&parent| descendant(p.pid, parent, &rows))
                .count(),
        )
    });
    let targets: Vec<_> = targets
        .into_iter()
        .map(|p| crate::platform::PinnedProcess::pin(p.pid, &p.birth))
        .collect::<Result<_>>()?;
    drop(guard);
    for target in &targets {
        target.terminate()?;
    }
    let deadline = Instant::now() + Duration::from_secs(2);
    while targets.iter().any(crate::platform::PinnedProcess::alive) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(40));
    }
    for target in &targets {
        target.kill()?;
    }
    Ok(
        json!({"id":id,"run_id":record["run_id"],"conversation_id":record["conversation_id"],"status":"requested","os_pid":pid}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn indexed_candidates_match_direct_ancestry_including_orphans_cycles_and_depth_limit() {
        let mut rows = BTreeMap::new();
        let mut add = |pid, parent| {
            rows.insert(pid, ProcessRow { pid, parent, group: None });
        };
        for (pid, parent) in [(0, 0), (1, 0), (2, 1), (3, 5), (4, 3), (5, 4), (6, 6), (7, 8), (9, 3)] {
            add(pid, parent);
        }
        for pid in 10..=150 { add(pid, pid - 1); }
        for pid in 151..=1000 { add(pid, 2); }
        let full = rows.iter().map(|(&pid, &row)| (pid, Process::from(row))).collect::<BTreeMap<_, _>>();
        let tree = ProcessTree::new(rows);
        for root in [0, 1, 2, 3, 6, 8, 9, 10, 87, 1000, 1001] {
            let expected = tree.rows.keys().copied()
                .filter(|&pid| pid == root || descendant(pid, root, &full))
                .collect::<Vec<_>>();
            let selected = tree.candidates(root);
            assert_eq!(selected.keys().copied().collect::<Vec<_>>(), expected);
            for pid in expected {
                assert_eq!(descendant(pid, root, &selected), descendant(pid, root, &full));
            }
        }
    }

    #[test]
    fn roots_keep_shell_trees_and_exclude_helpers_and_foreign_processes() {
        let make = |pid, parent, group, exe: &str| Process {
            pid,
            parent,
            group: Some(group),
            birth: "birth".into(),
            started: 1.,
            command: "spoofed\n999 1 999 sh".into(),
            executable: exe.into(),
            #[cfg(unix)]
            tracking_hook_shell: false,
        };
        let rows: BTreeMap<_, _> = [
            make(10, 1, 10, "/bin/agent"),
            make(20, 10, 20, "/bin/sh"),
            make(21, 20, 21, "/bin/child"),
            make(30, 10, 10, "/bin/bash"),
            make(40, 10, 40, "/opt/codex-code-mode-host"),
            make(41, 40, 41, "/bin/sh"),
            make(50, 10, 10, "/bin/node"),
            make(60, 1, 60, "/bin/sh"),
        ]
        .into_iter()
        .map(|p| (p.pid, p))
        .collect();
        assert_eq!(roots(&json!({"pid":10}), &rows), vec![20, 30, 41]);
        let record = json!({"run_id":"run","conversation_id":"conversation"});
        let original = job(&record, &rows[&20], &rows)["id"].clone();
        let mut reused = rows[&20].clone();
        reused.birth = "new-birth".into();
        assert_ne!(original, job(&record, &reused, &rows)["id"]);
    }
}
