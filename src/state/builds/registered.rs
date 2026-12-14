//! An already admitted project job uses the same detached, contained run worker.
use super::*;
use crate::project_tool::jobs::{self, LaunchKind, Plan};
use uuid::Uuid;

pub(crate) fn start(
    state: &Path,
    id: Uuid,
    label: &str,
    session: Value,
    plan: &Plan,
) -> Result<()> {
    let id = id.to_string();
    let folder = state.join("builds");
    private_dir(&folder)?;
    prune_in(&folder);
    let path = folder.join(format!("{id}.running.json"));
    // The private job journal already reserved this ID and its request. Keep
    // the build worker's normal running/finished files for existing observers.
    let claim = json!({"request_id":id,"label":label,"command":label,"cwd":plan.root,
        "session":session,"started":now(),"timeout_secs":plan.timeout_seconds,
        "source":"project_tool","plan":plan});
    storage::atomic_private(&path, &claim.to_string())?;
    let mut runner = Command::new(std::env::current_exe().map_err(|error| error.to_string())?);
    #[cfg(not(test))]
    runner.args(["run", "--worker", &id]);
    #[cfg(test)]
    runner
        .args([
            "--exact",
            "state::builds::registered::tests::project_job_worker_fixture",
            "--ignored",
        ])
        .env("ZERUS_TEST_PROJECT_JOB", &id);
    runner
        .env("HGS_STATE_DIR", state)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for key in ["TMUX", "HGS_HOST_PANE", "HGS_SESSION", "HGS_RUN_ID"] {
        runner.env_remove(key);
    }
    // The test harness itself is in the owning hgs run's Windows job. It
    // may start another process inside that job, and may not break out of it.
    #[cfg(all(test, windows))]
    {
        use std::os::windows::process::CommandExt;
        runner.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }
    #[cfg(test)]
    let launched = runner.spawn();
    #[cfg(not(test))]
    let launched = crate::platform::spawn_detached(&mut runner);
    if let Err(error) = launched {
        let _ = fs::remove_file(path);
        return Err(error.to_string());
    }
    Ok(())
}

pub(crate) fn fixed_batch(script: &Path) -> Result<Command> {
    if !jobs::batch_path(script) {
        return Err("Invalid configured batch script".into());
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let system = std::env::var_os("SystemRoot").ok_or("SystemRoot is unavailable")?;
        let mut command = Command::new(PathBuf::from(system).join("System32").join("cmd.exe"));
        command
            .args(["/D", "/S", "/V:OFF", "/C"])
            .raw_arg(format!("\"\"{}\"\"", script.display()));
        Ok(command)
    }
    #[cfg(not(windows))]
    return Err("Batch scripts require Windows".into());
}

fn program(plan: &Plan) -> Result<Command> {
    let mut command = match plan.kind {
        LaunchKind::Argv => {
            let mut command = Command::new(&plan.program);
            command.args(&plan.argv);
            command
        }
        LaunchKind::Batch => {
            if !plan.argv.is_empty() {
                return Err("Invalid configured batch arguments".into());
            }
            fixed_batch(&plan.program)?
        }
    };
    command
        .current_dir(&plan.root)
        .envs(&plan.env)
        .stdin(Stdio::null());
    Ok(command)
}

fn execute(plan: &Plan, job: &jobs::Worker) -> Result<Value> {
    let mut command = program(plan)?;
    let (root, _script) = plan
        .pin()
        .map_err(|_| "Registered working root or executable changed".to_owned())?;
    let before = plan.inspect_artifacts();
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let cwd = root.descriptor();
        // SAFETY: the original directory descriptor remains open through
        // spawn. fchdir is async-signal-safe and sets the exact registered cwd.
        unsafe {
            command.pre_exec(move || {
                if libc::fchdir(cwd) == 0 {
                    Ok(())
                } else {
                    Err(std::io::Error::last_os_error())
                }
            });
        }
    }
    root.verify()?;
    let review = job.review_checkout().and_then(|checkout| plan.begin_review(checkout));
    let timeout = Duration::from_secs(plan.timeout_seconds);
    let (outcome, cancelled) = teams::templates::run_tree_controlled(
        &mut command,
        timeout,
        plan.source.as_ref().map(|code| code.as_bytes().to_vec()),
        Some(&mut |tail| job.poll(tail)),
    );
    drop(root);
    let mut status = if cancelled {
        "cancelled"
    } else if outcome.timed_out {
        "timed_out"
    } else if outcome.exit != Some(0) {
        "failed"
    } else {
        "completed"
    };
    let mut error = outcome.error;
    let mut artifacts = Vec::new();
    if status == "completed" {
        let (found, ready) = plan.results(&before);
        artifacts = found;
        if !ready {
            status = "failed";
            error = "A declared artifact could not be verified in its registered root".into();
        }
    }
    let proof = if status == "completed" {
        review.and_then(|start| plan.finish_review(start, &artifacts))
    } else { None };
    let mut result = json!({"status":status,"ready":status == "completed","exit":outcome.exit,
        "tail":outcome.tail,"error":error,"elapsed_ms":outcome.ms,"artifacts":artifacts});
    if let Some(proof) = proof {
        result["team_review"] = serde_json::to_value(proof).map_err(|error| error.to_string())?;
    }
    Ok(result)
}

pub(super) fn worker(id: &str, mut claim: Value) -> Result<i32> {
    let Some(job) = jobs::Worker::claim(&root(), id) else {
        return Ok(1);
    };
    claim["pid"] = json!(std::process::id());
    // Publish normal build state for observers and keep authoritative request
    // identity and result in the durable scoped job journal.
    let result = if storage::atomic_private(&running_path(id), &claim.to_string()).is_ok() {
        let plan: Result<Plan> = serde_json::from_value(claim["plan"].clone())
            .map_err(|_| "The job's private launch plan is invalid".to_owned());
        plan.and_then(|plan| execute(&plan, &job))
    } else {
        Err("The worker could not record its build state".into())
    };
    let outcome =
        result.unwrap_or_else(|error| json!({"status":"failed","ready":false,"error":error}));
    let recorded = job.finish(&outcome);
    claim.as_object_mut().unwrap().remove("plan");
    claim.as_object_mut().unwrap().remove("pid");
    claim["status"] = json!("ran");
    claim["job_status"] = outcome["status"].clone();
    claim["exit"] = outcome["exit"].clone();
    claim["tail"] = outcome["tail"].clone();
    claim["error"] = outcome["error"].clone();
    claim["ms"] = outcome["elapsed_ms"].clone();
    claim["timed_out"] = json!(outcome["status"] == "timed_out");
    claim["ended"] = json!(now());
    storage::atomic_private(&result_path(id), &claim.to_string())?;
    let _ = fs::remove_file(running_path(id));
    Ok(if recorded { 0 } else { 1 })
}

#[cfg(test)]
mod tests {
    #[test]
    #[ignore = "subprocess fixture for real registered job runners"]
    fn project_job_worker_fixture() {
        let id = std::env::var("ZERUS_TEST_PROJECT_JOB").expect("registered job id");
        assert_eq!(super::super::worker(&id), Ok(0));
    }
}
