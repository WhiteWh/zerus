//! Deferred display metadata, independent of the visible git-status workers.
//! A roster indexes only its unresolved rows. A check has no session state
//! and can update only the slots still waiting for that exact folder.
use super::*;
use source::deferred::{self, Requests, Target};
use std::collections::VecDeque;
use std::sync::Mutex;

const WORKERS: usize = 2;
const RESULTS: usize = 8;
const HIDDEN_GAP: Duration = Duration::from_millis(32);
const SLICE: Duration = Duration::from_millis(2);
const ROWS: usize = 32;

pub(super) fn capture<T>(
    initial: bool,
    sender: &mpsc::Sender<Input>,
    read: impl FnOnce() -> T,
) -> (T, Requests) {
    if !initial {
        return deferred::capture(read);
    }
    let sender = sender.clone();
    let mut left = protocol::GIT_SUBSCRIPTIONS;
    deferred::capture_with(
        Some(Box::new(move |cwd, target| {
            if left > 0 {
                left -= 1;
                let _ = sender.send(Input::WarmFolder(cwd.to_owned(), target.clone()));
            }
        })),
        read,
    )
}

struct Group {
    target: Arc<Target>,
    route: Arc<str>,
    slots: BTreeSet<usize>,
}

#[derive(Default)]
pub(super) struct Plan {
    groups: BTreeMap<Arc<str>, Group>,
    // The path a visible Git subscription would use, then the original cwd.
    waiting: BTreeSet<(Arc<str>, Arc<str>)>,
}

struct Job {
    warm: bool,
    cwd: Arc<str>,
    target: Arc<Target>,
}

pub(super) struct Done {
    job: Job,
    data: Option<Value>,
}

fn cwd(row: &Value) -> &str {
    row["cwd"].as_str().unwrap_or_default()
}

impl Plan {
    pub fn from_rows(
        rows: &[(String, Value)],
        packed: &[Option<Packed>],
        requests: &Requests,
    ) -> Self {
        let mut plan = Self::default();
        if !requests.is_empty() {
            for (index, (_, row)) in rows.iter().enumerate() {
                let missing = packed.get(index).and_then(Option::as_ref).map_or_else(
                    || row["git_metadata_state"] == "unavailable",
                    |body| body.workspace_missing,
                );
                if missing || requests.get(cwd(row)).is_some_and(|r| r.refresh) {
                    plan.replace(index, &Value::Null, row, requests);
                }
            }
        }
        plan
    }

    fn remove(&mut self, path: &str) {
        if let Some((path, group)) = self.groups.remove_entry(path) {
            self.waiting.remove(&(group.route, path));
        }
    }

    pub fn replace(&mut self, index: usize, old: &Value, row: &Value, requests: &Requests) {
        let path = cwd(row);
        let target = requests
            .get(path)
            .map(|r| &r.target)
            .filter(|t| row["cwd_canonical"] == t.canonical);
        if let Some(group) = self.groups.get_mut(cwd(old)) {
            if path == cwd(old) && target == Some(&group.target) {
                group.slots.insert(index);
                return;
            }
            group.slots.remove(&index);
            if group.slots.is_empty() {
                self.remove(cwd(old));
            }
        }
        let Some(target) = target else { return };
        if let Some(group) = self.groups.get_mut(path) {
            if *group.target == *target {
                group.slots.insert(index);
                return;
            }
            // The same pathname now resolves to another directory.
            self.remove(path);
        }
        let route: Arc<str> = row["git_root"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or(&target.canonical)
            .into();
        let path: Arc<str> = path.into();
        self.waiting.insert((route.clone(), path.clone()));
        self.groups.insert(
            path,
            Group {
                target: Arc::new(target.clone()),
                route,
                slots: BTreeSet::from([index]),
            },
        );
    }

    fn take(&mut self, visible: &git::Git, hidden: bool) -> Option<(Job, bool)> {
        let priority = visible.paths().find_map(|path| {
            let start = (Arc::from(path), Arc::from(""));
            self.waiting
                .range(start..)
                .next()
                .filter(|(route, _)| &**route == path)
                .cloned()
        });
        let (cwd, background) = if let Some(key) = priority {
            self.waiting.remove(&key);
            (key.1, false)
        } else if hidden {
            (self.waiting.pop_first()?.1, true)
        } else {
            return None;
        };
        let target = self.groups[&cwd].target.clone();
        Some((
            Job {
                cwd,
                target,
                warm: false,
            },
            background,
        ))
    }

    fn current(&self, job: &Job) -> bool {
        self.groups
            .get(&job.cwd)
            .is_some_and(|group| Arc::ptr_eq(&group.target, &job.target))
    }
}

fn pool(results: mpsc::Sender<Input>) -> mpsc::SyncSender<Job> {
    let (jobs, receiver) = mpsc::sync_channel::<Job>(WORKERS);
    let receiver = Arc::new(Mutex::new(receiver));
    for _ in 0..WORKERS {
        let receiver = receiver.clone();
        let results = results.clone();
        let _ = std::thread::Builder::new()
            .name("watch-workspace".into())
            .spawn(move || loop {
                let job = receiver.lock().unwrap_or_else(|e| e.into_inner()).recv();
                let Ok(job) = job else { return };
                let data = std::panic::catch_unwind(|| deferred::probe(&job.cwd, &job.target))
                    .ok()
                    .flatten();
                if results.send(Input::Workspace(Done { job, data })).is_err() {
                    return;
                }
            });
    }
    jobs
}

#[derive(Default)]
pub(super) struct Workspaces {
    pub plan: Plan,
    pool: Option<mpsc::SyncSender<Job>>,
    running: usize,
    warming: usize,
    hints: VecDeque<Job>,
    background_starts: usize,
    ready: VecDeque<Done>,
    next_hidden: Option<Instant>,
    next_slice: Option<Instant>,
}

impl Workspaces {
    pub fn done(&mut self, done: Done) {
        self.running -= 1;
        if done.job.warm {
            self.warming -= 1;
            return;
        }
        if !self.plan.current(&done.job) {
            return;
        }
        if done.data.is_none() {
            self.plan.remove(&done.job.cwd);
        } else {
            self.ready.push_back(done);
        }
    }

    pub fn warm(&mut self, cwd: String, target: Target) {
        if self.hints.len() < protocol::GIT_SUBSCRIPTIONS {
            self.hints.push_back(Job {
                cwd: cwd.into(),
                target: Arc::new(target),
                warm: true,
            });
        }
    }

    pub fn end_listing(&mut self) {
        // Only repeated folders ahead of the page cursor benefit from warming.
        // Once the roster arrives, the normal visible-first index takes over.
        self.hints.clear();
    }

    fn available(&self) -> bool {
        self.warming == 0
            && self.running < WORKERS
            && self.running + self.ready.len() < RESULTS
            && !self.plan.waiting.is_empty()
    }

    fn submit(&mut self, job: Job, results: &mpsc::Sender<Input>) -> bool {
        let pool = self.pool.get_or_insert_with(|| pool(results.clone()));
        if pool.try_send(job).is_err() {
            self.pool = None;
            return false;
        }
        self.running += 1;
        true
    }

    fn dispatch(&mut self, visible: &git::Git, results: &mpsc::Sender<Input>, now: Instant) {
        while self.running < WORKERS {
            let Some(job) = self.hints.pop_front() else {
                break;
            };
            if self.submit(job, results) {
                self.warming += 1;
            } else {
                self.hints.clear();
                break;
            }
        }
        while self.available() {
            let hidden = self.next_hidden.is_none_or(|t| now >= t);
            let Some((job, background)) = self.plan.take(visible, hidden) else {
                break;
            };
            if background {
                self.background_starts += 1;
                if self.background_starts >= protocol::GIT_SUBSCRIPTIONS {
                    self.next_hidden = Some(now + HIDDEN_GAP);
                }
            }
            if !self.submit(job, results) {
                // Metadata is optional. A new roster may try starting workers again.
                self.plan = Plan::default();
                return;
            }
        }
    }

    fn apply(
        &mut self,
        rows: &mut [(String, Value)],
        packed: &mut [Option<Packed>],
        digests: &mut [Digest32],
    ) -> catalog::Change {
        let mut change = catalog::Change::default();
        let until = Instant::now() + SLICE;
        for _ in 0..ROWS {
            let Some(done) = self.ready.front() else {
                break;
            };
            let job = &done.job;
            if !self.plan.current(job) {
                self.ready.pop_front();
                continue;
            }
            let group = self.plan.groups.get_mut(&job.cwd).unwrap();
            let index = group.slots.pop_first().unwrap();
            let row = &mut rows[index].1;
            if cwd(row) == &*job.cwd && row["cwd_canonical"] == job.target.canonical {
                let body = &mut packed[index];
                let mut value = body.as_ref().map_or_else(|| row.take(), Packed::expand);
                let data = done.data.as_ref().unwrap().as_object().unwrap();
                value.as_object_mut().unwrap().extend(data.clone());
                if body.is_some() {
                    *body = Packed::new(&mut value);
                }
                let digest = body
                    .as_ref()
                    .map_or_else(|| catalog::row_digest(&value), |p| p.digest);
                *row = value;
                if digest != digests[index] {
                    digests[index] = digest;
                    change.upsert.push(index);
                }
            }
            if group.slots.is_empty() {
                self.plan.remove(&job.cwd);
                self.ready.pop_front();
            }
            if Instant::now() >= until {
                break;
            }
        }
        // A checkout shared by thousands of sessions must yield to the others.
        if self.ready.len() > 1 {
            self.ready.rotate_left(1);
        }
        self.next_slice = Some(Instant::now() + Duration::from_millis(5));
        change
    }
}

impl Watch<'_> {
    fn workspace_idle(&self) -> bool {
        self.catalog_idle()
            && self.snapshot_sent
            && !self.pending
            && !self.catalog_resync
            && self.out.writer.backlog() <= DEFER_BYTES
    }

    pub(super) fn workspace_due(&self, now: Instant) -> Option<Instant> {
        let ws = &self.workspaces;
        let apply =
            (!ws.ready.is_empty() && self.workspace_idle()).then_some(ws.next_slice.unwrap_or(now));
        let launch = ws.available().then_some(ws.next_hidden.unwrap_or(now));
        apply.into_iter().chain(launch).min()
    }

    pub(super) fn service_workspaces(&mut self) {
        let now = Instant::now();
        if !self.workspaces.ready.is_empty()
            && self.workspace_idle()
            && self.workspaces.next_slice.is_none_or(|at| now >= at)
        {
            let roster = Arc::get_mut(&mut self.rows).expect("catalog worker has finished");
            let change = self
                .workspaces
                .apply(roster, &mut self.packed, &mut self.digests);
            if !change.is_empty() {
                // These fields do not invalidate Activity or any source revision.
                for sub in &mut self.subs {
                    if let Some(slot) = self.slots.get(&sub.key) {
                        if change.upsert.contains(&slot.index) {
                            sub.row = Some(self.digests[slot.index]);
                        }
                    }
                }
                self.delta(change);
            }
        }
        self.workspaces.dispatch(&self.git, &self.git_results, now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(parent: &std::path::Path, name: &str, requests: &mut Requests) -> Value {
        let path = parent.join(name);
        std::fs::create_dir(&path).unwrap();
        let canonical = json!(crate::platform::canonical(&path).unwrap());
        let cwd = path.to_str().unwrap();
        requests.insert(
            cwd.to_owned(),
            deferred::Request::new(Target::observe(cwd, &canonical).unwrap(), false),
        );
        json!({"cwd":cwd,"cwd_canonical":canonical,"cwd_source":"saved","state":"stopped",
               "git_metadata_state":"unavailable","name":"codex/example/one","prompt":"before"})
    }

    #[test]
    fn visible_first_even_when_throttled_and_no_reuse_across_rosters() {
        let root = tempfile::tempdir().unwrap();
        let mut requests = Requests::new();
        let first = folder(root.path(), "a", &mut requests);
        let last = folder(root.path(), "z", &mut requests);
        let mut visible = git::Git::new();
        let path = last["cwd_canonical"].as_str().unwrap();
        visible.subscribe(path, Instant::now()).unwrap();
        let rows = vec![("a".into(), first), ("z".into(), last.clone())];
        let mut plan = Plan::from_rows(&rows, &[], &requests);
        let (job, background) = plan.take(&visible, false).unwrap();
        assert!(!background);
        assert_eq!(&*job.cwd, cwd(&last));
        assert!(plan.take(&visible, false).is_none());
        assert!(plan.take(&visible, true).unwrap().1);
        assert!(plan.current(&job));
        assert!(!Plan::from_rows(&rows, &[], &requests).current(&job));
        plan.replace(1, &last, &rows[0].1, &requests);
        assert!(!plan.current(&job));
    }

    #[test]
    fn a_repeated_folder_only_needs_rows_that_missed_the_warm_cache() {
        let root = tempfile::tempdir().unwrap();
        let mut requests = Requests::new();
        let cold = folder(root.path(), "shared", &mut requests);
        let mut hot = cold.clone();
        hot["git_metadata_state"] = json!("ok");
        let mut rows = vec![("a".into(), cold), ("b".into(), hot)];
        let packed: Vec<_> = rows.iter_mut().map(|(_, row)| Packed::new(row)).collect();
        let plan = Plan::from_rows(&rows, &packed, &requests);
        let path = cwd(&rows[0].1);
        assert_eq!(plan.groups[path].slots, BTreeSet::from([0]));
        let target = &requests[path].target;
        let mut ws = Workspaces::default();
        for _ in 0..100 {
            ws.warm(path.to_owned(), target.clone());
        }
        assert_eq!(ws.hints.len(), protocol::GIT_SUBSCRIPTIONS);
        ws.end_listing();
        assert!(ws.hints.is_empty());
        ws.plan = plan;
        ws.running = WORKERS;
        assert!(!ws.available());
        ws.running = 0;
        assert!(ws.available());
    }

    #[test]
    fn shared_folder_updates_latest_packed_and_live_rows_in_slices() {
        let root = tempfile::tempdir().unwrap();
        let mut requests = Requests::new();
        let folder = folder(root.path(), "shared", &mut requests);
        let mut rows: Vec<_> = (0..100).map(|i| (i.to_string(), folder.clone())).collect();
        let mut packed: Vec<_> = rows
            .iter_mut()
            .enumerate()
            .map(|(i, (_, row))| {
                row["run_id"] = json!(format!("run-{i}"));
                if i % 2 == 0 {
                    Packed::new(row)
                } else {
                    row["state"] = json!("running");
                    None
                }
            })
            .collect();
        let plan = Plan::from_rows(&rows, &packed, &requests);
        let mut ws = Workspaces {
            plan,
            running: 1,
            ..Default::default()
        };
        let (job, _) = ws.plan.take(&git::Git::new(), true).unwrap();
        assert!(ws.plan.waiting.is_empty());
        ws.done(Done {
            job,
            data: Some(
                json!({"git_branch":"topic","git_root":folder["cwd"],"git_metadata_state":"ok"}),
            ),
        });
        let mut changed = packed[0].as_ref().unwrap().expand();
        changed["prompt"] = json!("newer");
        packed[0] = Packed::new(&mut changed);
        rows[0].1 = changed;
        rows[1].1["cwd"] = json!("moved");
        let mut digests = vec![[0; 32]; rows.len()];
        let mut touched = BTreeSet::new();
        while !ws.ready.is_empty() {
            let change = ws.apply(&mut rows, &mut packed, &mut digests);
            assert!(change.upsert.len() <= ROWS && change.remove.is_empty());
            for i in change.upsert {
                assert!(touched.insert(i));
                let row = packed[i]
                    .as_ref()
                    .map_or_else(|| rows[i].1.clone(), Packed::expand);
                assert_eq!(digests[i], catalog::row_digest(&row));
                assert_eq!(row["prompt"], if i == 0 { "newer" } else { "before" });
                assert_eq!(row["state"], if i % 2 == 0 { "stopped" } else { "running" });
                assert_eq!(row["git_branch"], "topic");
            }
        }
        assert_eq!(touched.len(), 99);
        assert!(!touched.contains(&1));
        assert!(ws.plan.groups.is_empty());
    }
}
