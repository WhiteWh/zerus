//! Passive, bounded workspace metadata. Never used to authorize lifecycle actions.
pub(crate) mod deferred;
use super::*;
use sha2::{Digest, Sha256};
use std::fs;
use std::process::Stdio;
use std::time::{Duration, Instant};

pub(super) fn pane_cwds() -> BTreeMap<String, String> {
    cwds(None)
}

/// `pane_cwds` under the names that an earlier pane snapshot gave each session
/// ID (`$N`) in `names`. A rename keeps the ID, so a session renamed since that
/// snapshot keeps its folder under the name the snapshot listed, and one that
/// started since has none (zerus-18u1).
/// Lists the terminal `terminal` under its session's label in `names`, so its
/// pane folder goes to the row or inspection of that label (P3b).
pub(super) fn relabel(names: &mut BTreeMap<String, String>, terminal: &str, label: &str) {
    for name in names.values_mut().filter(|name| name.as_str() == terminal) {
        *name = label.to_owned();
    }
}

pub(super) fn snapshot_cwds(names: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    cwds(Some(names))
}

fn cwds(names: Option<&BTreeMap<String, String>>) -> BTreeMap<String, String> {
    let Ok(panes) = backend::current().pane_paths() else {
        return BTreeMap::new();
    };
    let mut rows = BTreeMap::<String, (u8, String)>::new();
    for pane in panes {
        if !valid_path(&pane.path) {
            continue;
        }
        // A pane without an ID goes by its name, as in the snapshot.
        let session = match names {
            Some(names) if !pane.session_id.is_empty() => {
                let Some(name) = names.get(&pane.session_id) else {
                    continue;
                };
                name.clone()
            }
            _ => pane.session,
        };
        let priority = u8::from(pane.active_window) * 2 + u8::from(pane.active_pane);
        if rows
            .get(&session)
            .is_none_or(|(score, _)| priority > *score)
        {
            rows.insert(session, (priority, pane.path));
        }
    }
    rows.into_iter()
        .map(|(name, (_, cwd))| (name, cwd))
        .collect()
}

fn valid_path(path: &str) -> bool {
    Path::new(path).is_absolute() && !path.chars().any(char::is_control)
}

fn empty(state: &str) -> Value {
    json!({"git_root":"","git_branch":"","git_worktree":false,
        "git_worktree_name":"","git_detached":false,"git_common_dir":"","git_metadata_state":state})
}

#[cfg(test)]
thread_local! {
    /// How many git processes this thread asked for.
    static GIT_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn git(cwd: &str, args: &[&str], deadline: Instant) -> Option<(bool, String)> {
    #[cfg(test)]
    GIT_CALLS.with(|calls| calls.set(calls.get() + 1));
    let until = (Instant::now() + Duration::from_millis(200)).min(deadline);
    if Instant::now() >= until {
        return None;
    }
    let mut command = crate::platform::git_command();
    command
        .args([
            "--no-optional-locks",
            "-C",
            cwd,
            "-c",
            "core.fsmonitor=false",
        ])
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("LC_ALL", "C");
    for key in [
        "GIT_DIR",
        "GIT_COMMON_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_CONFIG_COUNT",
    ] {
        command.env_remove(key);
    }
    let mut child = crate::platform::spawn_git(&mut command).ok()?;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < until => std::thread::sleep(Duration::from_millis(2)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    let mut output = String::new();
    child
        .stdout
        .take()?
        .take(16 * 1024)
        .read_to_string(&mut output)
        .ok()?;
    Some((status.success(), output))
}

fn inspect_git(cwd: &str, deadline: Instant) -> Value {
    let Some((ok, output)) = git(
        cwd,
        &[
            "rev-parse",
            "--show-toplevel",
            "--absolute-git-dir",
            "--git-common-dir",
        ],
        deadline,
    ) else {
        return empty("unavailable");
    };
    if !ok {
        return empty("not_repo");
    }
    let lines: Vec<_> = output.lines().collect();
    if lines.len() != 3 {
        return empty("unavailable");
    }
    let absolute = |path: &str| {
        let path = Path::new(path);
        let path = if path.is_absolute() {
            path.to_owned()
        } else {
            Path::new(cwd).join(path)
        };
        crate::platform::canonical(&path).unwrap_or(path)
    };
    let root = absolute(lines[0]);
    let worktree = absolute(lines[1]) != absolute(lines[2]);
    let Some((named, branch)) = git(
        cwd,
        &["symbolic-ref", "--quiet", "--short", "HEAD"],
        deadline,
    ) else {
        return empty("unavailable");
    };
    json!({"git_root":root,"git_branch":if named {branch.trim()} else {""},
        "git_worktree":worktree,"git_worktree_name":if worktree {root.file_name().and_then(|s|s.to_str()).unwrap_or("")} else {""},
        "git_detached":!named,"git_common_dir":absolute(lines[2]),"git_metadata_state":"ok"})
}

/// Search publishes only the capped result window's folder scopes. Unlike
/// `enrich`, this never writes a metadata cache or reads live pane state.
pub(super) fn search_scopes(cwd: &str, deadline: Instant) -> Option<Value> {
    if !valid_path(cwd) || cwd.len() > 16 * 1024 || Instant::now() >= deadline {
        return None;
    }
    let canonical = crate::platform::canonical(Path::new(cwd)).ok();
    // `git -C` in a folder that does not exist only fails.
    if missing_directory(cwd) {
        return Some(json!({"cwd_canonical":canonical,"git_root":""}));
    }
    let (ok, root) = git(cwd, &["rev-parse", "--show-toplevel"], deadline)?;
    Some(json!({"cwd_canonical":canonical,"git_root":if ok { root.trim() } else { "" }}))
}

// A transient filesystem or permission error does not prove a folder is gone.
fn missing_directory(cwd: &str) -> bool {
    match fs::metadata(cwd) {
        Ok(meta) => !meta.is_dir(),
        Err(e) => matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory),
    }
}

fn cache_path(cwd: &str) -> PathBuf {
    root().join("metadata-cache").join(format!("{:x}.json", Sha256::digest(cwd.as_bytes())))
}

fn read_cache(path: &Path, cwd: &str, target: &deferred::Target) -> Option<(f64, Value)> {
    let file = crate::platform::no_follow(fs::OpenOptions::new().read(true)).open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() >= 32768 {
        return None;
    }
    use std::io::Read;
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(32768).read_to_end(&mut bytes).ok()?;
    let mut cache: Value = serde_json::from_slice(&bytes).ok()?;
    let age = now() - cache["at"].as_f64()?;
    if age < 0.0 || cache["cwd"] != cwd || cache["target"] != target.stamp() {
        return None;
    }
    let data = cache["data"].take();
    let fields = data.as_object()?;
    let shape = empty("ok");
    if !matches!(data["git_metadata_state"].as_str(), Some("ok" | "not_repo"))
        || fields.len() != shape.as_object()?.len()
        || !fields.iter().all(|(k, v)| matches!((&shape[k], v),
            (Value::String(_), Value::String(_)) | (Value::Bool(_), Value::Bool(_))))
    {
        return None;
    }
    Some((age, data))
}

fn write_cache(path: &Path, cwd: &str, target: &deferred::Target, data: &Value) {
    let record = json!({"cwd":cwd,"at":now(),"target":target.stamp(),"data":data}).to_string();
    if record.len() < 32768 {
        let _ = atomic(path, &record);
    }
}

fn cached(cwd: &str, canonical: &Value, deadline: Instant) -> Value {
    if !valid_path(cwd) {
        return empty("unavailable");
    }
    // A folder that does not exist is no repository. `git -C` fails there
    // with the same row fields; deleted team and worktree folders and absent
    // drives made every listing spawn it once their 15 s window passed.
    // Nothing is cached, so a folder that appears again is checked by the
    // next listing.
    if missing_directory(cwd) {
        return empty("not_repo");
    }
    let path = cache_path(cwd);
    let target = deferred::Target::observe(cwd, canonical);
    let previous = target.as_ref().and_then(|t| read_cache(&path, cwd, t));
    if let Some((age, data)) = &previous {
        if *age < 15.0 {
            return data.clone();
        }
    }
    // Task 234: a read that runs out of the listing's budget (git is slow on a
    // loaded machine) never replaces good metadata: the last good entry is
    // shown, and kept, until a read succeeds.
    if Instant::now() >= deadline {
        return previous.map(|(_, data)| data).unwrap_or_else(|| empty("unavailable"));
    }
    let data = inspect_git(cwd, deadline);
    if data["git_metadata_state"] == "unavailable" {
        if let Some((_, known)) = previous {
            return known;
        }
    }
    if let Some(target) = target.filter(|_| data["git_metadata_state"] != "unavailable") {
        write_cache(&path, cwd, &target, &data);
    }
    data
}

pub(super) fn enrich(rows: &mut [Value], live_cwds: &BTreeMap<String, String>) {
    let deadline = Instant::now() + Duration::from_millis(750);
    let mut values = BTreeMap::new();
    for row in rows {
        if string(row, "state") != "archived" {
            if let Some(cwd) = live_cwds.get(string(row, "name")) {
                row["cwd"] = json!(cwd);
                row["cwd_source"] = json!("tmux");
            }
        }
        // Rows sharing a folder in this listing should see the same path
        // resolution and Git observation. A new page resolves it afresh.
        let (canonical, value) = values
            .entry(string(row, "cwd").to_owned())
            .or_insert_with_key(|cwd| {
                let canonical = json!(crate::platform::canonical(cwd).ok());
                let data = deferred::lookup(cwd, &canonical).unwrap_or_else(|| cached(cwd, &canonical, deadline));
                (canonical, data)
            });
        row["cwd_canonical"] = canonical.clone();
        if let (Some(target), Some(data)) = (row.as_object_mut(), value.as_object()) {
            target.extend(data.clone());
        }
    }
}

/// Task 234: a folder's Git metadata is reused while its HEAD is unchanged,
/// instead of spawning git twice per folder every 15 seconds.
#[cfg(test)]
mod metadata_cache_tests {
    use super::*;

    #[test]
    #[cfg(unix)]
    fn shared_paths_resolve_after_pane_selection_and_again_on_the_next_page() {
        let dir = tempfile::tempdir().unwrap();
        let alias = dir.path().join("alias");
        let missing = dir.path().join("missing");
        let mut rows = vec![
            json!({"name":"live", "cwd":missing}),
            json!({"name":"saved", "cwd":alias}),
            json!({"name":"archived", "state":"archived", "cwd":missing}),
        ];
        let live = ["live", "archived"].map(|name| (name.into(), alias.to_str().unwrap().into())).into();
        for name in ["first", "next"] {
            // A regular file keeps this fixture out of Git and its disk cache.
            let target = dir.path().join(name);
            fs::write(&target, b"").unwrap();
            std::os::unix::fs::symlink(&target, &alias).unwrap();
            enrich(&mut rows, &live);
            let resolved = json!(crate::platform::canonical(target).unwrap());
            assert_eq!(rows[0]["cwd_canonical"], resolved);
            assert_eq!(rows[1]["cwd_canonical"], resolved);
            assert!(rows[2]["cwd_canonical"].is_null());
            fs::remove_file(&alias).unwrap();
        }
    }

    #[test]
    fn a_missing_folder_never_calls_git() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("deleted-worktree").to_string_lossy().into_owned();
        GIT_CALLS.with(|calls| calls.set(0));
        let far = Instant::now() + Duration::from_secs(60);
        for _ in 0..3 {
            assert_eq!(cached(&missing, &Value::Null, far), empty("not_repo"));
            assert_eq!(search_scopes(&missing, far).unwrap()["git_root"], "");
        }
        assert_eq!(GIT_CALLS.with(|calls| calls.get()), 0);
    }
}
