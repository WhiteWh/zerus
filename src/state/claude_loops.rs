//! A read-only projection of the owning Claude process's native scheduler.
use super::{now, string};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::Read;
use std::path::Path;

const EVIDENCE: &str = "claude_loop_evidence";
const JOBS: usize = 50;
const FILE_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
struct Scope {
    run: String,
    conversation: String,
    pid: u32,
    birth: String,
    started_ms: u64,
}

impl Scope {
    fn current(record: &Value) -> Option<Self> {
        let run = string(record, "run_id");
        let conversation = string(record, "conversation_id");
        if string(record, "agent") != "claude"
            || run.is_empty()
            || uuid::Uuid::parse_str(conversation).is_err()
            || !string(record, "expected_id").is_empty()
            || record["session_end"].is_object()
            || record["conversation_state"] == "ended"
            || record["phase"] == "ended"
            || super::clear_context::awaiting_start(record)
            || !string(record, "error").is_empty()
            || record["paused"] == true
            || !string(record, "archive_id").is_empty()
        {
            return None;
        }
        let pid = u32::try_from(record["pid"].as_u64()?).ok()?;
        let process = crate::platform::process_identity(pid)?;
        // Check the launch pin as well as retaining the kernel's precise birth.
        if !super::hook_caller::native_alive(record) || process.birth.is_empty() {
            return None;
        }
        Some(Self {
            run: run.to_owned(),
            conversation: conversation.to_owned(),
            pid,
            birth: process.birth,
            started_ms: (process.started * 1000.) as u64,
        })
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Mode {
    Fixed,
    DynamicWakeup,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Job {
    mode: Mode,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_ms: Option<u64>,
}

#[derive(Debug, Deserialize, Serialize)]
struct FixedTime {
    next_ms: u64,
    cron: String,
    durable: bool,
}

#[derive(Debug, Deserialize, Serialize)]
struct Wakeup {
    next_ms: u64,
    prompt_hash: String,
}

#[derive(Debug, Default, Deserialize, Serialize)]
struct Evidence {
    jobs: BTreeMap<String, Job>,
    // CronCreate and CronList can confirm times for file-backed jobs. The
    // scheduler file still has to confirm that the job belongs to us and exists.
    fixed_times: BTreeMap<String, FixedTime>,
    ids: BTreeSet<String>,
    wakeup: Option<Wakeup>,
}

fn id(value: &Value) -> Option<&str> {
    value
        .as_str()
        .filter(|id| id.len() == 8 && id.bytes().all(|c| c.is_ascii_hexdigit()))
}

fn millis(value: &Value) -> Option<u64> {
    value
        .as_u64()
        .filter(|time| (1..=253_402_300_799_999).contains(time))
}

// Claude's scheduler jitter can put fractional milliseconds in nextFireAt
// on both CronCreate and CronList. Match the native Date's millisecond
// precision for display. Keep ownership, expiry and wakeup inputs strict.
fn next_fire_ms(value: &Value) -> Option<u64> {
    value
        .as_f64()
        .filter(|time| (1.0..=253_402_300_799_999.0).contains(time))
        .map(|time| time as u64)
}

fn expression(value: &Value) -> Option<&str> {
    value
        .as_str()
        .filter(|cron| cron.len() <= 256 && cron.split_whitespace().count() == 5)
}

fn prompt_hash(value: &Value) -> Option<String> {
    let text = value.as_str()?;
    (!text.is_empty() && text.len() <= 32 * 1024)
        .then(|| format!("{:x}", Sha256::digest(text.as_bytes())))
}

fn scoped_evidence(record: &Value, scope: &Scope) -> Option<Evidence> {
    let stored = &record[EVIDENCE];
    if serde_json::from_value::<Scope>(stored["scope"].clone())
        .ok()
        .as_ref()
        != Some(scope)
    {
        return None;
    }
    let found: Evidence = serde_json::from_value(stored["data"].clone()).ok()?;
    (found.jobs.len() <= JOBS && found.ids.len() <= JOBS && found.fixed_times.len() <= JOBS)
        .then_some(found)
}

fn array(value: &Value) -> Option<&[Value]> {
    value
        .as_array()
        .filter(|rows| rows.len() <= JOBS)
        .map(Vec::as_slice)
}

impl Evidence {
    // The Stop snapshot owns membership for in-memory jobs. A pending dynamic
    // tool receipt may name the only newly observed one-shot ID with this
    // prompt, but a match across multiple candidates is not evidence.
    fn snapshot(&mut self, rows: &[Value], from_list: bool) {
        let mut jobs = BTreeMap::new();
        let mut ids = BTreeSet::new();
        let mut candidates = Vec::new();
        for row in rows {
            let Some(id) = id(&row["id"]) else {
                *self = Self::default();
                return;
            };
            if !ids.insert(id.to_owned()) {
                *self = Self::default();
                return;
            }
            let listed_time = from_list.then(|| next_fire_ms(&row["nextFireAt"])).flatten();
            if row["recurring"] == true {
                let cron = expression(&row[if from_list { "cron" } else { "schedule" }]);
                let durable = from_list && row["durable"] != false;
                if let (Some(next_ms), Some(cron)) = (listed_time, cron) {
                    self.fixed_times.insert(
                        id.to_owned(),
                        FixedTime {
                            next_ms,
                            cron: cron.to_owned(),
                            durable,
                        },
                    );
                }
                // File-backed jobs in CronList omit durable=false; those
                // remain subject to the owning file's provenance below.
                if !from_list || row["durable"] == false {
                    jobs.insert(
                        id.to_owned(),
                        Job {
                            mode: Mode::Fixed,
                            next_ms: cron.and_then(|cron| self.fixed_time(id, cron, false)),
                        },
                    );
                }
                continue;
            }
            if let Some(job) = self
                .jobs
                .get(id)
                .filter(|job| job.mode == Mode::DynamicWakeup)
            {
                jobs.insert(id.to_owned(), job.clone());
            }
            if let Some(wakeup) = &self.wakeup {
                let one_shot = if from_list {
                    row["durable"] == false
                        && row.get("recurring").is_none()
                        && listed_time == Some(wakeup.next_ms)
                } else {
                    row["recurring"] == false
                };
                let observed_wakeup = from_list
                    && jobs
                        .get(id)
                        .is_some_and(|job| job.mode == Mode::DynamicWakeup);
                if (!self.ids.contains(id) || observed_wakeup)
                    && one_shot
                    && prompt_hash(&row["prompt"]).as_deref() == Some(&wakeup.prompt_hash)
                {
                    candidates.push(id);
                }
            }
        }
        if let ([id], Some(wakeup)) = (candidates.as_slice(), self.wakeup.take()) {
            jobs.insert(
                (*id).to_owned(),
                Job {
                    mode: Mode::DynamicWakeup,
                    next_ms: Some(wakeup.next_ms),
                },
            );
        }
        // A snapshot from CronList covers the entire scheduler, including the
        // durable jobs the Stop hook deliberately omits.
        self.fixed_times
            .retain(|id, time| ids.contains(id) || (!from_list && time.durable));
        self.jobs = jobs;
        self.ids = ids;
    }

    fn fixed_time(&self, id: &str, cron: &str, durable: bool) -> Option<u64> {
        self.fixed_times
            .get(id)
            .filter(|time| time.durable == durable && time.cron == cron)
            .map(|time| time.next_ms)
    }

    fn observe(&mut self, event: &Value) {
        match string(event, "hook_event_name") {
            "Stop" => {
                if let Some(rows) = array(&event["session_crons"]) {
                    self.snapshot(rows, false);
                } else {
                    // An older or incomplete hook cannot renew a live view.
                    self.jobs.clear();
                    self.ids.clear();
                    self.wakeup = None;
                }
            }
            "UserPromptSubmit" if event["source"] == "loop_wakeup" => self.clear_wakeups(),
            "PostToolUse" => self.observe_tool(event),
            _ => {}
        }
    }

    fn clear_wakeups(&mut self) {
        self.wakeup = None;
        self.jobs.retain(|_, job| job.mode != Mode::DynamicWakeup);
    }

    fn observe_tool(&mut self, event: &Value) {
        let input = &event["tool_input"];
        let response = &event["tool_response"];
        match string(event, "tool_name") {
            "ScheduleWakeup" if response["stopped"] == true => self.clear_wakeups(),
            "ScheduleWakeup" => {
                self.wakeup = millis(&response["scheduledFor"]).and_then(|next_ms| {
                    Some(Wakeup {
                        next_ms,
                        prompt_hash: prompt_hash(&input["prompt"])?,
                    })
                });
            }
            "CronCreate" => {
                let Some(id) = id(&response["id"]) else {
                    return;
                };
                // Record even a one-shot ID so its Stop row cannot be
                // confused with a ScheduleWakeup issued in the same turn.
                if self.ids.len() < JOBS {
                    self.ids.insert(id.to_owned());
                }
                if response["recurring"] == true && self.fixed_times.len() < JOBS {
                    if let (Some(next_ms), Some(cron)) =
                        (next_fire_ms(&response["nextFireAt"]), expression(&input["cron"]))
                    {
                        self.fixed_times.insert(
                            id.to_owned(),
                            FixedTime {
                                next_ms,
                                cron: cron.to_owned(),
                                durable: response["durable"] == true,
                            },
                        );
                    }
                }
            }
            "CronDelete" => {
                if let Some(id) = id(&response["id"]).filter(|_| response["id"] == input["id"]) {
                    self.jobs.remove(id);
                    self.ids.remove(id);
                    self.fixed_times.remove(id);
                    if response["endedLoopWakeup"] == true {
                        self.wakeup = None;
                    }
                }
            }
            "CronList" => {
                if let Some(rows) = array(&response["jobs"]) {
                    self.snapshot(rows, true);
                }
            }
            _ => {}
        }
    }
}

/// Only the admitted main hook writer calls this. Never infer a loop from
/// commands typed into the composer, model text, another agent, or a transcript.
pub(super) fn observe(record: &mut Value, event: &Value) {
    if record["agent"] != "claude" || !string(event, "agent_id").is_empty() {
        return;
    }
    match string(event, "hook_event_name") {
        "SessionStart" | "SessionEnd" => {
            record.as_object_mut().unwrap().remove(EVIDENCE);
            return;
        }
        "Stop" | "UserPromptSubmit" | "PostToolUse" => {}
        _ => return,
    }
    if string(event, "session_id") != string(record, "conversation_id")
        || (event["hook_event_name"] == "UserPromptSubmit" && event["source"] != "loop_wakeup")
        || (event["hook_event_name"] == "PostToolUse"
            && !["CronCreate", "CronDelete", "CronList", "ScheduleWakeup"]
                .contains(&string(event, "tool_name")))
    {
        return;
    }
    let Some(scope) = Scope::current(record) else {
        return;
    };
    let mut evidence = scoped_evidence(record, &scope).unwrap_or_default();
    evidence.observe(event);
    record[EVIDENCE] = json!({"scope":scope,"data":evidence});
}

fn durable_file(path: &Path) -> Option<Value> {
    let directory = path.join(".claude");
    if crate::platform::canonical(&directory).ok()?.as_path() != directory
        || !fs::symlink_metadata(&directory).ok()?.is_dir()
    {
        return None;
    }
    let path = directory.join("scheduled_tasks.json");
    if !fs::symlink_metadata(&path).ok()?.is_file() {
        return None;
    }
    super::scan_cache::cached("claude-loops-v1", &path, "", || {
        read_durable_file(&path, &directory)
    })
}

fn read_durable_file(path: &Path, directory: &Path) -> Option<Value> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
    }
    let file = options.open(path).ok()?;
    let (identity, metadata) = crate::platform::FileIdentity::with_metadata(&file).ok()?;
    if !metadata.is_file() || metadata.len() > FILE_BYTES {
        return None;
    }
    let mut content = Vec::new();
    file.take(FILE_BYTES + 1).read_to_end(&mut content).ok()?;
    if content.len() as u64 != metadata.len()
        || crate::platform::file_identity(path) != Some(identity)
        || crate::platform::canonical(directory).ok()?.as_path() != directory
        || !fs::symlink_metadata(directory).ok()?.is_dir()
    {
        return None;
    }
    let native: Value = serde_json::from_slice(&content).ok()?;
    // The shared scan cache keeps only fields needed to prove ownership and
    // pending status. Prompts and other provider data stay in Claude's file.
    let tasks = array(&native["tasks"])?
        .iter()
        .map(|row| {
            json!({
                "id":id(&row["id"]), "cron":expression(&row["cron"]),
                "createdBySessionId": bounded_text(&row["createdBySessionId"], 36),
                "createdInProject": bounded_text(&row["createdInProject"], 4096),
                "createdByPid":row["createdByPid"].as_u64(),
                "createdByProcStart":bounded_text(&row["createdByProcStart"], 128),
                "recurring":row["recurring"].as_bool(), "createdAt":millis(&row["createdAt"]),
                "maxAgeMs":millis(&row["maxAgeMs"])
            })
        })
        .collect::<Vec<_>>();
    Some(json!({"tasks":tasks}))
}

fn bounded_text(value: &Value, length: usize) -> Option<&str> {
    value.as_str().filter(|text| text.len() <= length)
}

fn add_durable(
    jobs: &mut BTreeMap<String, Job>,
    evidence: &Evidence,
    file: &Value,
    scope: &Scope,
    project: &str,
    native_birth: &str,
    at: u64,
) {
    let Some(rows) = array(&file["tasks"]) else {
        return;
    };
    let mut seen = BTreeSet::new();
    if !rows
        .iter()
        .all(|row| id(&row["id"]).is_some_and(|id| seen.insert(id)))
    {
        return;
    }
    for row in rows {
        let Some(id) = id(&row["id"]) else { continue };
        let Some(cron) = expression(&row["cron"]) else {
            continue;
        };
        if row["recurring"] != true
            || string(row, "createdBySessionId") != scope.conversation
            || string(row, "createdInProject") != project
        {
            continue;
        }
        let Some(created) = millis(&row["createdAt"]).filter(|created| *created <= at) else {
            continue;
        };
        // CronList can also display file rows from another process or an
        // older run. Only this process's own file provenance makes it live.
        if created < scope.started_ms
            || row["createdByPid"].as_u64() != Some(u64::from(scope.pid))
            || native_birth.is_empty()
            || string(row, "createdByProcStart") != native_birth
        {
            continue;
        }
        if millis(&row["maxAgeMs"]).is_some_and(|age| created.saturating_add(age) <= at) {
            continue;
        }
        if jobs.len() < JOBS {
            jobs.entry(id.to_owned()).or_insert(Job {
                mode: Mode::Fixed,
                next_ms: evidence.fixed_time(id, cron, true),
            });
        }
    }
}

fn project_jobs(record: &Value, scope: &Scope, at: u64) -> BTreeMap<String, Job> {
    let mut evidence = scoped_evidence(record, scope).unwrap_or_default();
    let mut jobs = std::mem::take(&mut evidence.jobs);
    // The native owner may already have consumed a due wakeup. Wait for a
    // fresh receipt instead of keeping a pending badge from an old timestamp.
    jobs.retain(|_, job| job.mode == Mode::Fixed || job.next_ms.is_some_and(|ms| ms > at));
    let cwd = string(record, "cwd");
    if Path::new(cwd).is_absolute() {
        if let Some(file) = durable_file(Path::new(cwd)) {
            // Claude's native token is /proc start ticks on Linux and the UTC
            // lstart text on macOS. Scope itself always uses the precise pin.
            let native_birth = if cfg!(target_os = "linux") {
                scope.birth.as_str()
            } else {
                string(record, "process_start")
            };
            add_durable(&mut jobs, &evidence, &file, scope, cwd, native_birth, at);
        }
    }
    jobs
}

pub(super) fn projection(record: &Value, running: bool, details: bool) -> Option<(Value, Value)> {
    let scope = running.then(|| Scope::current(record)).flatten()?;
    let at = (now() * 1000.) as u64;
    let jobs = project_jobs(record, &scope, at);
    if jobs.is_empty() {
        return None;
    }
    let next = |job: &Job| {
        job.next_ms
            .filter(|ms| *ms > at)
            .map(|ms| ms as f64 / 1000.)
    };
    let next_at = jobs
        .values()
        .map(next)
        .try_fold(f64::INFINITY, |a, b| Some(a.min(b?)));
    let inventory = if details {
        json!(jobs
            .iter()
            .map(|(id, job)| json!({"id":id,"mode":job.mode,"next_at":next(job)}))
            .collect::<Vec<_>>())
    } else {
        Value::Null
    };
    Some((json!({"count":jobs.len(),"next_at":next_at}), inventory))
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_795_884_000_000;
    const CONVERSATION: &str = "11111111-1111-4111-8111-111111111111";
    const CRON: &str = "17 3,15 * * *";

    fn tool(name: &str, input: Value, response: Value) -> Value {
        json!({"hook_event_name":"PostToolUse","tool_name":name,"tool_input":input,
            "tool_response":response,"session_id":CONVERSATION})
    }

    fn stop(rows: Value) -> Value {
        json!({"hook_event_name":"Stop","session_id":CONVERSATION,"session_crons":rows})
    }

    fn schedule(evidence: &mut Evidence) {
        evidence.observe(&tool(
            "ScheduleWakeup",
            json!({"prompt":"ordinary test"}),
            json!({"scheduledFor":NOW+600_000}),
        ));
    }

    #[test]
    fn native_scheduler_jitter_keeps_fixed_times_through_create_list_and_stop() {
        let mut state = Evidence::default();
        let at = NOW + 60_000;
        let row = json!({"id":"10000001","cron":CRON,"recurring":true,
            "durable":true,"nextFireAt":at as f64 + 0.125});
        state.observe(&tool("CronCreate", json!({"cron":CRON}), row.clone()));
        assert_eq!(state.fixed_time("10000001", CRON, true), Some(at));
        state = Evidence::default();
        state.observe(&tool("CronList", json!({}), json!({"jobs":[row]})));
        state.observe(&stop(json!([])));
        assert_eq!(state.fixed_time("10000001", CRON, true), Some(at));
        assert_eq!(millis(&json!(at as f64 + 0.125)), None);
        for bad in [json!(-1), json!(0.9), json!(253_402_300_800_000_u64), json!("1000"), Value::Null] {
            assert_eq!(next_fire_ms(&bad), None);
        }
    }

    #[test]
    fn native_stop_and_results_keep_fixed_and_dynamic_ids_and_cancel_individually() {
        let mut state = Evidence::default();
        state.observe(&tool(
            "CronCreate",
            json!({"cron":CRON}),
            json!({
                "id":"10000001","recurring":true,"durable":false,"nextFireAt":NOW+3_600_000
            }),
        ));
        schedule(&mut state);
        state.observe(&stop(json!([
            {"id":"10000001","schedule":CRON,"recurring":true,"prompt":"ordinary fixed"},
            {"id":"10000002","schedule":"30 8 * * *","recurring":false,"prompt":"ordinary test"}
        ])));
        assert_eq!(state.jobs["10000001"].mode, Mode::Fixed);
        assert_eq!(state.jobs["10000001"].next_ms, Some(NOW + 3_600_000));
        assert_eq!(state.jobs["10000002"].mode, Mode::DynamicWakeup);
        assert_eq!(state.jobs["10000002"].next_ms, Some(NOW + 600_000));
        state.observe(&tool(
            "CronDelete",
            json!({"id":"10000001"}),
            json!({"id":"10000002"}),
        ));
        assert_eq!(state.jobs.len(), 2);
        state.observe(&tool(
            "CronDelete",
            json!({"id":"10000002"}),
            json!({"id":"10000002","endedLoopWakeup":true}),
        ));
        assert_eq!(state.jobs.keys().collect::<Vec<_>>(), ["10000001"]);
        state.observe(&stop(json!([])));
        assert!(state.jobs.is_empty());
    }

    #[test]
    fn native_lists_cannot_turn_equal_text_or_ambiguous_wakeups_into_a_loop() {
        let mut state = Evidence::default();
        schedule(&mut state);
        state.observe(&tool(
            "CronCreate",
            json!({"cron":CRON}),
            json!({
                "id":"10000001","recurring":false,"durable":false,"nextFireAt":NOW+600_000
            }),
        ));
        let same =
            json!({"id":"10000001","schedule":CRON,"recurring":false,"prompt":"ordinary test"});
        state.observe(&stop(json!([same])));
        assert!(state.jobs.is_empty());
        schedule(&mut state);
        state.observe(&stop(json!([
            same,
            {"id":"10000002","schedule":CRON,"recurring":false,"prompt":"ordinary test"},
            {"id":"10000003","schedule":CRON,"recurring":false,"prompt":"ordinary test"}
        ])));
        assert!(state.jobs.is_empty());
        assert!(state.wakeup.is_none());
        schedule(&mut state);
        state.observe(&tool("CronList", json!({}),json!({"jobs":[
            {"id":"10000002","cron":CRON,"durable":false,"prompt":"ordinary test","nextFireAt":NOW+600_000},
            {"id":"10000003","cron":CRON,"durable":false,"prompt":"ordinary test","nextFireAt":NOW+600_000},
            {"id":"10000004","cron":CRON,"durable":false,"prompt":"ordinary test","nextFireAt":NOW+600_000}
        ]})));
        assert_eq!(state.jobs["10000004"].mode, Mode::DynamicWakeup);
        state.observe(&json!({"hook_event_name":"UserPromptSubmit","source":"loop_wakeup"}));
        assert!(state.jobs.is_empty());
    }

    #[test]
    fn a_durable_job_requires_the_current_native_owner_and_unchanged_schedule() {
        let scope = scope("run-one");
        let mut evidence = Evidence::default();
        evidence.observe(&tool(
            "CronCreate",
            json!({"cron":CRON}),
            json!({
                "id":"10000001","recurring":true,"durable":true,"nextFireAt":NOW+3_600_000
            }),
        ));
        let project = "/example/project";
        let expected = json!({"id":"10000001","cron":CRON,"recurring":true,"createdBySessionId":CONVERSATION,
            "createdInProject":project,"createdByPid":13,"createdByProcStart":"first-birth",
            "createdAt":NOW,"maxAgeMs":86_400_000});
        let mut foreign = expected.clone();
        foreign["id"] = json!("10000002");
        foreign["createdByProcStart"] = json!("previous-birth");
        let mut wrong_project = expected.clone();
        wrong_project["id"] = json!("10000003");
        wrong_project["createdInProject"] = json!("/example/old");
        let mut jobs = BTreeMap::new();
        add_durable(
            &mut jobs,
            &evidence,
            &json!({"tasks":[expected,foreign,wrong_project]}),
            &scope,
            project,
            &scope.birth,
            NOW,
        );
        assert_eq!(jobs.keys().collect::<Vec<_>>(), ["10000001"]);
        assert_eq!(jobs["10000001"].next_ms, Some(NOW + 3_600_000));
        let mut changed = expected;
        changed["cron"] = json!("33 4 * * *");
        let mut jobs = BTreeMap::new();
        add_durable(
            &mut jobs,
            &evidence,
            &json!({"tasks":[changed]}),
            &scope,
            project,
            &scope.birth,
            NOW,
        );
        assert_eq!(jobs["10000001"].next_ms, None);
    }

    fn scope(run: &str) -> Scope {
        Scope {
            run: run.into(),
            conversation: CONVERSATION.into(),
            pid: 13,
            birth: "first-birth".into(),
            started_ms: NOW - 10_000,
        }
    }

    #[test]
    fn old_run_reused_pid_ended_run_and_due_wakeup_cannot_project_current_jobs() {
        let mut state = Evidence::default();
        schedule(&mut state);
        state.observe(&stop(
            json!([{"id":"10000001","schedule":CRON,"recurring":false,"prompt":"ordinary test"}]),
        ));
        let current = scope("run-one");
        let mut record = json!({ EVIDENCE:{"scope":current,"data":state}});
        assert_eq!(project_jobs(&record, &current, NOW).len(), 1);
        assert!(project_jobs(&record, &current, NOW + 600_000).is_empty());
        assert!(project_jobs(&record, &scope("run-two"), NOW).is_empty());
        let mut replacement = current.clone();
        replacement.birth = "second-birth".into();
        assert!(project_jobs(&record, &replacement, NOW).is_empty());
        record["agent"] = json!("claude");
        observe(
            &mut record,
            &json!({"hook_event_name":"SessionEnd","session_id":CONVERSATION}),
        );
        assert!(record.get(EVIDENCE).is_none());
        assert!(projection(&record, false, true).is_none());
    }
}
