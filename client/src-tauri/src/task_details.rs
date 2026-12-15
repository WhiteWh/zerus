//! The selected task's bounded inspector, sharing the existing media cache.
use crate::composer::{
    fetch::{Fetcher, Opener},
    Composers,
};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use tauri::{Manager, State};
use zerus_client_core::tasks::{add_quick_review_counts, add_quick_review_lane, add_review_lane, check_quick_review_lane, check_review_lane, checked_queried_page, queried_page_call, PageScope};
use zerus_client_core::{attachments, reads::CachedAttachment, task_details, tasks_write};

#[derive(Clone, Default)]
pub struct TaskReads(Arc<AtomicBool>);
pub(crate) struct Permit(TaskReads, Option<Idle>);
impl TaskReads {
    pub(crate) fn begin(&self) -> Result<Permit, String> {
        self.0
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .map_err(|_| "Task details are already loading.".to_owned())?;
        Ok(Permit(self.clone(), None))
    }
}
impl Drop for Permit {
    fn drop(&mut self) {
        self.0 .0.store(false, Ordering::SeqCst);
        if let Some(idle) = &self.1 {
            let callback = crate::composer::lock(idle).clone();
            if let Some(callback) = callback {
                callback();
            }
        }
    }
}

#[tauri::command]
pub async fn task_details(
    state: State<'_, TaskReads>,
    composers: State<'_, Composers>,
    fetcher: State<'_, Arc<Fetcher>>,
    project: String,
    task: String,
    before: Option<String>,
) -> Result<Value, String> {
    if crate::actions::blocked() {
        return Err(crate::screens::REPLAY_NEEDS_HGS.into());
    }
    let call = task_details::call(&project, &task, before.as_deref())?;
    let permit = state.begin()?;
    let (composers, fetcher) = (composers.inner().clone(), Arc::clone(fetcher.inner()));
    tauri::async_runtime::spawn_blocking(move || {
        let _permit = permit;
        let reply = tasks_write::run(&zerus_client_core::default_hgs(), &call)?;
        let raw = task_details::checked(&reply, &project, &task)?;
        let cache = composers.cache();
        let presented = task_details::present(raw, |value, entry| {
            task_details::file_metadata(value)?
                .into_iter()
                .enumerate()
                .map(|(at, meta)| {
                    // A copy already in the cache is shown at once; any other
                    // file is read when the card asks for it.
                    let mut view = match cached(cache.root(), &fetcher, &meta)? {
                        Some(view) => view,
                        None => json!({"path":"","name":meta.name,"mime":meta.mime,
                            "bytes":meta.size,"thumbnail":false,"image_size":null}),
                    };
                    view["source"] = json!({"entry": entry, "file": at + 1, "meta": meta});
                    Ok(view)
                })
                .collect::<Result<Vec<_>, String>>()
                .map(Value::Array)
        })?;
        cache.prune_later(&composers.0.deps.spawn, Arc::new(HashSet::new));
        Ok(presented)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The UUID of the task a deep link's short reference names: one bounded
/// `hgs task get` on a blocking thread, within `task_details::REFERENCE_TIMEOUT`.
/// Any failure or mismatch opens nothing.
#[tauri::command]
pub async fn task_reference(project: String, reference: String) -> Result<String, String> {
    if crate::actions::blocked() {
        return Err(crate::screens::REPLAY_NEEDS_HGS.into());
    }
    tauri::async_runtime::spawn_blocking(move || {
        task_details::resolve(&zerus_client_core::default_hgs(), &project, &reference)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The cached copy of a file a page named, by its digest folder and name, as
/// `attachments::store_at` keeps it, when its size is the page's.
///
/// The size check is enough; the copy is not hashed again. The private cache
/// is content-addressed: `store_at` names the folder after the SHA-256 of the
/// bytes it writes, writes them through a temporary file and an atomic rename,
/// and keeps folders owner-only and the file `0600`. `cached_at` canonicalizes
/// the path, following a link, and accepts only a regular file inside the
/// canonical root. While `store_at` is the only writer there, a copy in the
/// page's digest folder holds the bytes `store_at` wrote for that digest. The
/// size comparison is a cheap check against a copy truncated or replaced
/// outside Zerus; hashing it again would read up to 10 MiB per listed file on
/// every page.
fn cached(
    root: &std::path::Path,
    fetcher: &Fetcher,
    meta: &task_details::FileMeta,
) -> Result<Option<Value>, String> {
    let path = root
        .join(&meta.sha256)
        .join(attachments::cache_name(&meta.name));
    let Some(path) = attachments::cached_at(root, &path)
        .filter(|path| std::fs::metadata(path).is_ok_and(|m| m.len() == meta.size))
    else {
        return Ok(None);
    };
    let (view, _) = fetcher.described(CachedAttachment {
        local_path: path,
        metadata: json!({"name":meta.name,"mime":meta.mime}),
    })?;
    serde_json::to_value(view)
        .map(Some)
        .map_err(|e| e.to_string())
}

/// Files read on their own take turns: one `hgs task attachment` at a time.
static FILE_READS: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// One file of the selected task or of one of its history entries, read
/// when its card needs it and kept in the private cache. It must be the file
/// its page named: the same task, entry, number, name, type, size and digest.
#[tauri::command]
pub async fn task_attachment_read(
    composers: State<'_, Composers>,
    fetcher: State<'_, Arc<Fetcher>>,
    project: String,
    task: String,
    entry: Option<String>,
    file: usize,
    meta: task_details::FileMeta,
) -> Result<Value, String> {
    if crate::actions::blocked() {
        return Err(crate::screens::REPLAY_NEEDS_HGS.into());
    }
    let call = task_details::attachment_call(&project, &task, entry.as_deref(), file)?;
    if task_details::file_metadata(&json!([meta])).is_err() {
        return Err("Invalid task attachment request.".into());
    }
    let (composers, fetcher) = (composers.inner().clone(), Arc::clone(fetcher.inner()));
    tauri::async_runtime::spawn_blocking(move || {
        let _turn = FILE_READS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let cache = composers.cache();
        if let Some(view) = cached(cache.root(), &fetcher, &meta)? {
            return Ok(view);
        }
        let reply = tasks_write::run(&zerus_client_core::default_hgs(), &call)?;
        let read = task_details::checked_attachment(
            &reply,
            &project,
            &task,
            entry.as_deref(),
            file,
            &meta,
        )?;
        attachments::prepare(cache.root(), std::slice::from_ref(&read))
            .map_err(|_| "Could not save the attachment.".to_owned())?;
        cached(cache.root(), &fetcher, &meta)?
            .ok_or_else(|| "Could not save the attachment.".into())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// One session's view (`--session`, `--host`) when a session is given.
fn page_scope<'a>(session: &'a Option<String>, host: &'a Option<String>) -> Option<PageScope<'a>> {
    session.as_deref().map(|session_id| PageScope {
        host: host.as_deref().unwrap_or(""),
        session_id,
    })
}

/// One further page of a stage on the board, after the cursor of its window
/// or of the previous page: `task list --stage --limit --after`, checked.
/// With `session` (an identity, `launch_id:...` or `run_id:...`) and its
/// computer's `host`, a page of that session's view only (`--session`).
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn task_page(
    project: String,
    stage: String,
    limit: usize,
    after: Option<String>,
    session: Option<String>,
    host: Option<String>,
    query: Option<String>,
    review_lane: Option<String>,
    review_before: Option<String>,
    quick_review_lane: Option<String>,
) -> Result<Value, String> {
    if crate::actions::blocked() {
        return Err(crate::screens::REPLAY_NEEDS_HGS.into());
    }
    if session.is_none() && host.is_some() {
        return Err("Invalid task page request.".into());
    }
    let mut call = queried_page_call(
        &project,
        &stage,
        limit,
        after.as_deref(),
        page_scope(&session, &host),
        query.as_deref(),
    )?;
    if quick_review_lane.is_some() && review_lane.is_some() {
        return Err("Choose one review queue.".into());
    }
    if let Some(lane) = &quick_review_lane {
        add_quick_review_lane(&mut call, &stage, lane, review_before.as_deref())?;
    } else if let Some(lane) = &review_lane {
        add_review_lane(&mut call, &stage, lane, review_before.as_deref())?;
    } else if review_before.is_some() {
        return Err("A review cursor needs a review queue.".into());
    }
    tauri::async_runtime::spawn_blocking(move || {
        let reply = tasks_write::run(&zerus_client_core::default_hgs(), &call)?;
        let mut page = checked_queried_page(
            &reply,
            &project,
            &stage,
            limit,
            page_scope(&session, &host),
            query.as_deref(),
        )?;
        if let Some(lane) = quick_review_lane {
            return check_quick_review_lane(&reply, page, &lane);
        }
        if stage == "review" {
            add_quick_review_counts(&reply, &mut page);
        }
        match review_lane {
            Some(lane) => check_review_lane(&reply, page, &lane),
            None => Ok(page),
        }
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn task_attachment_open(
    fetcher: State<'_, Arc<Fetcher>>,
    opener: State<'_, Opener>,
    path: String,
) -> Result<Option<String>, String> {
    let copy = fetcher
        .cache()
        .shown(&path)
        .ok_or("Could not open the attachment. Refresh this task.")?;
    let opener = opener.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        crate::composer::fetch::opened(
            &copy,
            zerus_client_core::external_file::Origin::OtherMachine,
            &opener,
            crate::composer::fetch::OPEN_FAILED,
        )
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_named_file_shows_from_the_cache_only_when_its_copy_is_that_file() {
        use sha2::Digest;
        let root = crate::composer::tests::dir("task-file-cache");
        let cache = root.join("cache");
        let fetch: crate::composer::fetch::FetchFn = Arc::new(|_, _, _| Err("no fetch".into()));
        let fetcher = Fetcher::new(
            crate::composer::files::Cache::new(cache.clone()),
            fetch,
            Arc::new(|job| {
                std::thread::spawn(job);
            }),
        );
        let sha256 = format!("{:x}", sha2::Sha256::digest(b"hello"));
        let meta = task_details::FileMeta {
            name: "notes.txt".into(),
            mime: "text/plain".into(),
            reference: String::new(),
            size: 5,
            sha256: sha256.clone(),
        };
        assert_eq!(cached(&cache, &fetcher, &meta), Ok(None));
        attachments::store_at(&cache, "notes.txt", b"hello").unwrap();
        let view = cached(&cache, &fetcher, &meta).unwrap().unwrap();
        assert_eq!(view["path"], format!("cache/{sha256}/notes.txt"));
        assert_eq!(
            (view["name"].as_str(), view["bytes"].as_u64()),
            (Some("notes.txt"), Some(5))
        );
        for other in [
            task_details::FileMeta {
                size: 6,
                ..meta.clone()
            },
            task_details::FileMeta {
                name: "other.txt".into(),
                ..meta.clone()
            },
            task_details::FileMeta {
                sha256: "0".repeat(64),
                ..meta.clone()
            },
        ] {
            assert_eq!(cached(&cache, &fetcher, &other), Ok(None), "{other:?}");
        }
    }
    #[test]
    fn one_read_holds_its_lane_until_it_finishes() {
        let reads = TaskReads::default();
        let permit = reads.begin().unwrap();
        assert!(reads.begin().is_err());
        drop(permit);
        assert!(reads.begin().is_ok());
    }
}

/// Task writes have a separate, nonqueued lane. Unknown outcomes are returned
/// once to the caller; there is no retry or intent replay.
type Idle = Arc<std::sync::Mutex<Option<Arc<dyn Fn() + Send + Sync>>>>;
#[derive(Clone, Default)]
pub struct TaskWrites {
    lane: TaskReads,
    idle: Idle,
}
impl TaskWrites {
    pub(crate) fn on_idle(&self, callback: Arc<dyn Fn() + Send + Sync>) {
        *crate::composer::lock(&self.idle) = Some(callback);
    }
    pub(crate) fn begin(&self) -> Result<Permit, String> {
        let mut permit = self
            .lane
            .begin()
            .map_err(|_| "Another task change is still in progress.".to_owned())?;
        permit.1 = Some(self.idle.clone());
        Ok(permit)
    }
}

#[tauri::command]
pub async fn task_board_action(
    state: State<'_, TaskWrites>,
    composers: State<'_, crate::composer::Composers>,
    window: tauri::AppHandle,
    project: String,
    task: String,
    expected_stage: String,
    action: zerus_client_core::task_board::Action,
) -> Result<(), String> {
    if crate::actions::blocked() {
        return Err(crate::screens::REPLAY_NEEDS_HGS.into());
    }
    let permit = state.begin()?;
    // The native AppHandle selects these managed services; renderer input
    // cannot provide a service, an action original or a Person admission.
    let service = window
        .try_state::<crate::commands::AppState>()
        .ok_or_else(|| "The desktop app state is unavailable.".to_owned())?
        .desktop_service();
    let native_actions = window
        .try_state::<crate::teams::Teams>()
        .ok_or_else(|| "The native team action state is unavailable.".to_owned())?
        .native_actions();
    let composers = composers.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _permit = permit;
        if let zerus_client_core::task_board::Action::SendToTeam { team } = &action {
            return crate::task_team::run(
                crate::task_team::Context {
                    app: &window,
                    service,
                    actions: &native_actions,
                    composers: &composers,
                },
                &project,
                &task,
                &expected_stage,
                team,
            );
        }
        zerus_client_core::task_board::apply(&project, &task, &expected_stage, &action, |call| {
            tasks_write::run(&zerus_client_core::default_hgs(), call)
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

pub(crate) fn assignment_target(
    row: &zerus_client_core::view::ViewRow,
    target: &zerus_client_core::actions::Target,
    session_id: &str,
) -> Result<tasks_write::TaskTarget, String> {
    let id = row
        .launch_id
        .as_ref()
        .filter(|s| !s.is_empty())
        .map(|s| format!("launch_id:{s}"))
        .or_else(|| {
            row.run_id
                .as_ref()
                .filter(|s| !s.is_empty())
                .map(|s| format!("run_id:{s}"))
        });
    if !row.tracked
        || row.state == "archived"
        || row.name != target.name
        || row.run_id.as_deref().unwrap_or("") != target.run_id
        || row.conversation_id.as_deref().unwrap_or("") != target.conversation_id
        || id.as_deref() != Some(session_id)
    {
        return Err("The selected session changed. Nothing was changed.".into());
    }
    Ok(tasks_write::TaskTarget {
        host: target.computer.clone(),
        session: row.name.clone(),
        session_id: session_id.into(),
        mode: String::new(),
    })
}

fn assignment_receipt(
    project: &str,
    task: &str,
    assignment: &tasks_write::TaskTarget,
    machine: &str,
    result: &serde_json::Map<String, Value>,
) -> Result<(), String> {
    let error = "Task assignment unconfirmed. Refresh the task before changing it again.";
    let returned = result.get("task").ok_or(error)?;
    if returned["uuid"] != task || returned["project"] != project {
        return Err(error.into());
    }
    let actual = &returned["target"];
    if assignment.session.is_empty() {
        return if actual["kind"] == "any" {
            Ok(())
        } else {
            Err(error.into())
        };
    }
    let kind = if assignment.mode.is_empty() {
        "session"
    } else {
        &assignment.mode
    };
    let owner = if kind == "session" {
        actual
    } else {
        &actual["parent"]
    };
    if machine.is_empty()
        || actual["kind"] != kind
        || owner["machine"] != machine
        || owner["host"].as_str().unwrap_or("") != assignment.host
        || owner["session"] != assignment.session
        || owner["session_id"] != assignment.session_id
    {
        return Err(error.into());
    }
    Ok(())
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssignmentChange {
    project: String,
    task: String,
    target: Option<zerus_client_core::actions::Target>,
    catalog_key: Option<String>,
    session_id: Option<String>,
    mode: Option<String>,
    recovery: Option<crate::task_recovery::Decision>,
}
#[tauri::command]
pub async fn task_assign(
    state: State<'_, TaskWrites>,
    app: State<'_, crate::commands::AppState>,
    input: AssignmentChange,
) -> Result<(), String> {
    let AssignmentChange {
        project,
        task,
        target,
        catalog_key,
        session_id,
        mode,
        recovery,
    } = input;
    let mode = mode.unwrap_or_else(|| "session".into());
    if !matches!(mode.as_str(), "session" | "subagent" | "new_session") {
        return Err("Invalid task assignment.".into());
    }
    if crate::actions::blocked() {
        return Err(crate::screens::REPLAY_NEEDS_HGS.into());
    }
    let mut read = task_details::call(&project, &task, None)?;
    let n = read.args.len();
    read.args[n - 1] = "1".into();
    let permit = state.begin()?;
    let pump = app.pump();
    tauri::async_runtime::spawn_blocking(move || {
        let _permit = permit;
        let reply = tasks_write::run(&zerus_client_core::default_hgs(), &read)?;
        let detail = task_details::checked(&reply, &project, &task)?;
        if recovery.is_none() && (!matches!(detail["stage"].as_str(), Some("todo" | "backlog")) || detail["writable"] == false) {
            return Err("Assignment can be edited in To do or Backlog. Nothing was changed.".into());
        }
        let (assignment, machine) = if let Some(target) = target {
            let key = catalog_key.as_deref().ok_or("The selected session is unavailable.")?;
            let row = pump.row(&target.computer, key).ok_or("The selected session is unavailable.")?;
            if !pump.online(&target.computer) || !pump.members_of(&project).iter().any(|(member, _)| member == &format!("{}\n{}", row.machine, row.name)) {
                return Err("The selected session is offline or belongs to another project. Nothing was changed.".into());
            }
            let mut assignment=assignment_target(&row, &target, session_id.as_deref().unwrap_or(""))?;
            if mode != "session" { assignment.mode = mode.clone(); }
            // The project uses the display host. A task pins the swarm machine UUID.
            let machine = pump.live_machine(&zerus_client_core::ComputerId::from(target.computer.as_str()))
                .and_then(|m| m.machine_id).filter(|id| !id.is_empty())
                .ok_or("Refresh the selected computer before assigning this task.")?;
            (assignment, machine)
        } else {
            if catalog_key.is_some() || session_id.is_some() || mode!="session" { return Err("Invalid task assignment.".into()); }
            (tasks_write::TaskTarget::default(), String::new())
        };
        if let Some(decision) = recovery {
            let call = decision.call(&project, &task, &detail, &assignment, &machine)?;
            let result = tasks_write::run(&zerus_client_core::default_hgs(), &call)?;
            decision.receipt(&result, &project, &task)?;
            return if decision.requeue() {
                assignment_receipt(&project, &task, &assignment, &machine, &result)
            } else { Ok(()) };
        }
        let call = tasks_write::TaskCall::target(&project, &task, &assignment);
        let result = tasks_write::run(&zerus_client_core::default_hgs(), &call)?;
        assignment_receipt(&project, &task, &assignment, &machine, &result)?;
        Ok(())
    }).await.map_err(|e| e.to_string())?
}

#[cfg(test)]
mod assignment_tests {
    use super::*;
    use zerus_client_core::{actions::Target, view::ViewRow};
    #[test]
    fn task_writes_are_nonqueued_and_share_one_lane() {
        let writes = TaskWrites::default();
        let shared = writes.clone();
        let first = writes.begin().unwrap();
        assert!(shared.begin().is_err());
        drop(first);
        assert!(shared.begin().is_ok());
    }
    #[test]
    fn releasing_a_write_wakes_the_executor_after_the_shared_lane_is_idle() {
        let writes = TaskWrites::default();
        let lane = writes.lane.0.clone();
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let called = calls.clone();
        writes.on_idle(Arc::new(move || {
            assert!(!lane.load(Ordering::SeqCst));
            called.fetch_add(1, Ordering::SeqCst);
        }));
        let permit = writes.begin().unwrap();
        assert!(writes.begin().is_err());
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        drop(permit);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        drop(writes.begin().unwrap());
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }
    #[test]
    fn planned_assignment_receipts_pin_parent_machine_host_and_session_identity() {
        let assignment = tasks_write::TaskTarget {
            host: "peer".into(),
            session: "codex/example/parent".into(),
            session_id: "launch_id:parent".into(),
            mode: "new_session".into(),
        };
        let reply = json!({"task":{"uuid":"task","project":"project","target":{"kind":"new_session","parent":{"host":"peer","machine":"workstation","session":"codex/example/parent","session_id":"launch_id:parent"}}}});
        assert!(assignment_receipt(
            "project",
            "task",
            &assignment,
            "workstation",
            reply.as_object().unwrap()
        )
        .is_ok());
        for key in ["host", "machine", "session", "session_id"] {
            let mut changed = reply.clone();
            changed["task"]["target"]["parent"][key] = json!("other");
            assert!(assignment_receipt(
                "project",
                "task",
                &assignment,
                "workstation",
                changed.as_object().unwrap()
            )
            .is_err());
        }
        let mut changed = reply;
        changed["task"]["target"]["kind"] = json!("subagent");
        assert!(assignment_receipt(
            "project",
            "task",
            &assignment,
            "workstation",
            changed.as_object().unwrap()
        )
        .is_err());
    }
    #[test]
    fn assignment_checks_run_conversation_and_stable_launch() {
        let mut row = ViewRow {
            name: "codex/example/one".into(),
            tracked: true,
            state: "running".into(),
            run_id: Some("run".into()),
            conversation_id: Some("conversation".into()),
            launch_id: Some("launch".into()),
            ..Default::default()
        };
        let target = Target {
            computer: "peer".into(),
            name: row.name.clone(),
            run_id: "run".into(),
            conversation_id: "conversation".into(),
        };
        let assigned = assignment_target(&row, &target, "launch_id:launch").unwrap();
        assert_eq!(assigned.host, "peer");
        assert_eq!(assigned.session_id, "launch_id:launch");
        assert!(assignment_target(&row, &target, "run_id:run").is_err());
        row.conversation_id = Some("new".into());
        assert!(assignment_target(&row, &target, "launch_id:launch").is_err());
        row.conversation_id = Some("conversation".into());
        row.run_id = Some("new".into());
        assert!(assignment_target(&row, &target, "launch_id:launch").is_err());
    }
}

/// Classify an already reported task at the revision shown in the inspector.
#[tauri::command]
pub async fn task_classify_review(
    state: State<'_, TaskWrites>,
    project: String,
    task: String,
    revision: String,
    owner: String,
    criterion: String,
) -> Result<(), String> {
    if crate::actions::blocked() {
        return Err(crate::screens::REPLAY_NEEDS_HGS.into());
    }
    let call = tasks_write::TaskCall::classify_review(&project, &task, &revision, &owner, &criterion)?;
    let permit = state.begin()?;
    tauri::async_runtime::spawn_blocking(move || {
        let _permit = permit;
        let reply = tasks_write::run(&zerus_client_core::default_hgs(), &call)?;
        let saved = reply.get("task").ok_or("Review assignment could not be verified.")?;
        let assignment = &saved["review_assignment"];
        let matches = if owner == "unspecified" {
            assignment.is_null()
        } else {
            assignment["owner"].as_str() == Some(owner.as_str())
                && assignment["criterion"].as_str() == Some(criterion.trim())
        };
        if saved["project"].as_str() != Some(project.as_str())
            || saved["uuid"].as_str() != Some(task.as_str())
            || !(matches!(saved["stage"].as_str(), Some("backlog" | "todo" | "active"))
                || saved["stage"] == "review" && saved["review_editable"] == true)
            || !matches
        {
            return Err("Review assignment could not be verified. Refresh the task.".into());
        }
        Ok(())
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Save or accept a review outcome bound to the report shown by the UI.
#[tauri::command]
pub async fn task_quick_review(
    state: State<'_, TaskWrites>,
    project: String,
    task: String,
    change: zerus_client_core::task_quick_review::Change,
) -> Result<(), String> {
    if crate::actions::blocked() {
        return Err(crate::screens::REPLAY_NEEDS_HGS.into());
    }
    let call = change.call(&project, &task)?;
    let permit = state.begin()?;
    tauri::async_runtime::spawn_blocking(move || {
        let _permit = permit;
        let reply = tasks_write::run(&zerus_client_core::default_hgs(), &call)?;
        change.check_reply(&reply, &project, &task)
    })
    .await
    .map_err(|error| error.to_string())?
}

/// The person confirmed the disposition of this exact unknown attempt.
#[tauri::command]
pub async fn task_cancel_attempt(
    state: State<'_, TaskWrites>,
    project: String,
    task: String,
    attempt: String,
    reason: String,
) -> Result<(), String> {
    if crate::actions::blocked() {
        return Err(crate::screens::REPLAY_NEEDS_HGS.into());
    }
    let permit = state.begin()?;
    tauri::async_runtime::spawn_blocking(move || {
        let _permit = permit;
        zerus_client_core::task_cancel::abandon(&project, &task, &attempt, &reason, |call| {
            tasks_write::run(&zerus_client_core::default_hgs(), call)
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The UI has already shown the cancel dialog for this exact execution.
#[tauri::command]
pub async fn task_cancel_execution(
    state: State<'_, TaskWrites>,
    project: String,
    task: String,
    execution: zerus_client_core::task_cancel::Execution,
    reason: String,
) -> Result<Option<String>, String> {
    if crate::actions::blocked() {
        return Err(crate::screens::REPLAY_NEEDS_HGS.into());
    }
    let permit = state.begin()?;
    tauri::async_runtime::spawn_blocking(move || {
        let _permit = permit;
        zerus_client_core::task_cancel::apply(&project, &task, &execution, &reason, |call| {
            tasks_write::run(&zerus_client_core::default_hgs(), call)
        })
    })
    .await
    .map_err(|e| e.to_string())?
}
