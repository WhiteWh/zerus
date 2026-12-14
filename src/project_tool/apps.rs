//! Registered application startup and exact-checkout readiness. Close and
//! restart remain ordinary native tools on the registered MCP server.
use super::*;
use serde_json::json;

mod journal;
#[cfg(windows)]
mod listener;
mod observe;
mod plan;
#[cfg(test)]
mod tests;

use observe::Signal;
use plan::Plan;
pub(super) use plan::Profile;

const LIST: &str = "app_list";
pub(super) const START: &str = "app_start";
const STATUS: &str = "app_status";
const WAIT: &str = "app_wait_ready";
pub(super) const TOOL_COUNT: usize = 4;
const MAX_WAIT_MS: u64 = 8_000;

pub(super) const BINDING_V1: &str = "zerus/application-binding";

pub(super) fn recover_start(db: &rusqlite::Connection, call: &ApprovedCall<'_>) -> Decision<Option<Value>> {
    let Some((app, reply)) = journal::start_receipt(db, call)? else { return Ok(None) };
    let reply: Value = serde_json::from_str(&reply).map_err(|_| Refusal::LocalUnavailable)?;
    let original = reply["status"].as_str().unwrap_or("unknown");
    let status = match original {
        "ready" => "completed",
        "starting" => {
            let launch = journal::latest(db, &call.journal_project(), &app)?
                .filter(|launch| reply["launch_id"] == launch.id);
            match launch {
                Some(launch) if launch.seen_ready => "completed",
                Some(launch) if observe::alive(&launch) => "running",
                Some(launch) if launch.phase == "failed" => "refused",
                _ => "unknown",
            }
        }
        "startup_failed" | "exited_before_ready" => "refused",
        _ => "unknown",
    };
    Ok(Some(json!({"status":status, "request_id":call.request_id, "application":app,
        "launch_id":reply["launch_id"], "original_status":original, "error":reply["error"]})))
}

#[derive(Serialize)]
pub(super) struct Endpoint {
    pub(super) url: String,
    pid: u32,
    birth: String,
}

pub(super) fn http_endpoint(stored: &profile::Stored, application: &str, deadline: Instant) -> Decision<Endpoint> {
    let app = stored.application(application).ok_or(Refusal::ApplicationNotReady)?;
    let desktop = app.desktop().map_err(|_| Refusal::ApplicationNotReady)?;
    let live = observe::live_instance(&app.plan(stored)?, desktop, deadline)?;
    let url = live.endpoint.ok_or(Refusal::ApplicationNotReady)?;
    Ok(Endpoint { url, pid: live.pid, birth: live.birth })
}

pub(super) fn python_binding(
    stored: &profile::Stored,
    application: &str,
    deadline: Instant,
) -> Decision<Value> {
    use sha2::Digest;
    let app = stored
        .application(application)
        .ok_or(Refusal::ToolNotGranted)?;
    let desktop = app.desktop().map_err(|_| Refusal::ApplicationNotReady)?;
    let plan = app.plan(stored)?;
    let live = observe::live_instance(&plan, desktop, deadline)?;
    let canonical = plan.binding.to_str().ok_or(Refusal::WrongProject)?;
    #[cfg(windows)]
    let canonical = canonical.replace('\\', "/").to_ascii_lowercase();
    let binding = format!("{:x}", Sha256::digest(canonical.as_bytes()));
    Ok(
        json!({"version":1,"application":application,"pid":live.pid,"birth":live.birth,
        "binding_sha256":binding}),
    )
}

pub(super) fn is_tool(name: &str) -> bool {
    matches!(name, LIST | START | STATUS | WAIT)
}

pub(super) fn descriptors(profiles: &[Value]) -> Vec<registration::Tool> {
    let names: Vec<_> = profiles
        .iter()
        .filter_map(|profile| profile["application"].as_str())
        .collect();
    let app = json!({"type":"string","enum":names});
    let uuid = json!({"type":"string","format":"uuid"});
    vec![
        registration::Tool::new(LIST,"List registered applications, launch modes and native MCP actions.",
            json!({"type":"object","additionalProperties":false})),
        registration::Tool::new(START,"Start the configured application or reuse its verified live instance.",
            json!({"type":"object","properties":{"application":app,"request_id":uuid},
                   "required":["application"],"additionalProperties":false})),
        registration::Tool::new(STATUS,"Check the registered application's exact project readiness.",
            json!({"type":"object","properties":{"application":app,"launch_id":uuid},
                   "required":["application"],"additionalProperties":false})),
        registration::Tool::new(WAIT,"Wait up to eight seconds for the registered application to become ready. A starting result can be waited on again.",
            json!({"type":"object","properties":{"application":app,"launch_id":uuid,
                   "wait_ms":{"type":"integer","minimum":0,"maximum":MAX_WAIT_MS}},
                   "required":["application"],"additionalProperties":false})),
    ]
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    application: String,
    request_id: Option<String>,
    launch_id: Option<String>,
    wait_ms: Option<u64>,
}

fn response(
    app: &str,
    root: &str,
    state: &str,
    error: Option<&str>,
    launch: Option<&str>,
) -> Value {
    json!({"application":app,"root":root,"status":state,"error":error,
           "launch_id":launch,"ready":state=="ready"})
}

struct Access<'a, 'b> {
    config: &'a Config,
    call: &'a ApprovedCall<'b>,
    app: &'a str,
    plan: Plan<'a>,
}

impl Access<'_, '_> {
    fn state(
        &self,
        latest: Option<&journal::Launch>,
        expected: Option<&str>,
        desktop: Option<u32>,
        deadline: Instant,
    ) -> Value {
        let id = latest.map(|record| record.id.as_str());
        let result = |state, error| response(self.app, &self.plan.profile.root, state, error, id);
        if expected.is_some() && expected != id {
            return result(
                "superseded",
                Some("The requested launch is not the current application launch"),
            );
        }
        let signal = observe::probe(&self.plan, desktop, deadline);
        let timeout = latest.is_some_and(|record| {
            journal::clock() - record.started >= self.plan.profile.startup_seconds as f64
        });
        match (signal, latest) {
            (Signal::Ready, _) => result("ready", None),
            (Signal::WrongProject, _) => result(
                "wrong_project",
                Some("The readiness endpoint belongs to another checkout"),
            ),
            (Signal::ProbeFailed, Some(record)) if !timeout && observe::alive(record) => result(
                "starting",
                Some("The launcher is alive and the readiness probe has not responded yet"),
            ),
            (Signal::ProbeFailed, Some(record)) if timeout && observe::alive(record) => result(
                "readiness_timed_out",
                Some("The launcher is still running and the readiness probe window expired"),
            ),
            (Signal::ProbeFailed, _) => result(
                "probe_failed",
                Some("The configured readiness probe did not return a valid result"),
            ),
            (Signal::Unverified, _) => result(
                "process_unverified",
                Some("The live image, owner, desktop or exact checkout could not be verified"),
            ),
            (Signal::Starting, _) if timeout => result(
                "readiness_timed_out",
                Some("The app is running but its configured readiness window expired"),
            ),
            (Signal::Starting, _) => result("starting", None),
            (Signal::Absent, Some(record)) if record.phase == "reserved" => {
                if timeout {
                    result(
                        "launch_unknown",
                        Some("The original launch has no verified process receipt"),
                    )
                } else {
                    result("starting", None)
                }
            }
            (Signal::Absent, Some(record))
                if record.phase == "launched" && observe::alive(record) =>
            {
                if timeout {
                    result(
                        "readiness_timed_out",
                        Some("The launch is still running but its readiness window expired"),
                    )
                } else {
                    result("starting", None)
                }
            }
            (Signal::Absent, Some(record)) if record.phase == "failed" => {
                let mut status = result(
                    "startup_failed",
                    Some("The registered launch could not start"),
                );
                status["exit"] = json!(record.exit);
                status
            }
            (Signal::Absent, Some(record)) if record.seen_ready => result("stopped", None),
            (Signal::Absent, Some(record)) if !timeout && record.exit.unwrap_or(0) == 0 => {
                // Some launch scripts return as soon as the editor is queued.
                // Its startup window is still reserved for the original call.
                result("starting", None)
            }
            (Signal::Absent, Some(record)) => {
                let (state, message) = if record.exit.is_some_and(|exit| exit != 0) {
                    (
                        "startup_failed",
                        "The registered launcher exited with an error",
                    )
                } else {
                    (
                        "exited_before_ready",
                        "The registered process exited before readiness was observed",
                    )
                };
                let mut status = result(state, Some(message));
                status["exit"] = json!(record.exit);
                status
            }
            (Signal::Absent, None) => result("stopped", None),
        }
    }

    fn start(&self, db: &mut rusqlite::Connection, desktop: Option<u32>) -> Decision<Value> {
        let scope = self.call.journal_project();
        let project = scope.as_ref();
        let _lock = journal::lock(&self.config.state, project, self.app, self.call.deadline)?;
        if let Some(replay) = journal::replay(db, self.call, self.app)? {
            return Ok(replay);
        }
        let latest = journal::latest(db, project, self.app)?;
        let mut state = self.state(latest.as_ref(), None, desktop, self.call.deadline);
        if state["ready"] == true {
            journal::mark_ready(db, project, self.app, latest.as_ref());
        }
        state["request_id"] = json!(self.call.request_id);
        if !matches!(
            state["status"].as_str(),
            Some("stopped" | "startup_failed" | "exited_before_ready")
        ) {
            state["reused"] = json!(state["status"] == "ready" || state["status"] == "starting");
            journal::accept(db, self.call, self.app, None, &state)?;
            return Ok(state);
        }
        registration::remaining(self.call.deadline)?;
        let id = Uuid::new_v4().to_string();
        let mut ack = response(
            self.app,
            &self.plan.profile.root,
            "starting",
            None,
            Some(&id),
        );
        ack["request_id"] = json!(self.call.request_id);
        ack["reused"] = json!(false);
        journal::accept(db, self.call, self.app, Some(&id), &ack)?;
        match self.plan.launch() {
            Ok(mut child) => {
                let pid = child.id();
                if let Some(identity) = platform::process_identity(pid) {
                    journal::save_process(db, project, self.app, &id, pid, &identity.birth)?;
                } else if let Ok(Some(exit)) = child.try_wait() {
                    journal::settled(db, project, self.app, &id, "exited", exit.code())?;
                    ack=response(self.app,&self.plan.profile.root,"exited_before_ready",
                        Some("The registered launcher exited before a live instance could be verified"),Some(&id));
                    ack["exit"] = json!(exit.code());
                }
                // The observation is advisory. The caller may disconnect, or
                // the broker may exit. The saved birth identity and probe are
                // the durable basis for later status checks.
                let state = self.config.state.clone();
                let (project, app) = (project.to_owned(), self.app.to_owned());
                std::thread::spawn(move || {
                    if let Ok(exit) = child.wait() {
                        if let Ok(db) = journal::open(&state) {
                            let _ =
                                journal::settled(&db, &project, &app, &id, "exited", exit.code());
                        }
                    }
                });
            }
            Err(reason) => {
                journal::settled(db, project, self.app, &id, "failed", None)?;
                ack = response(
                    self.app,
                    &self.plan.profile.root,
                    "startup_failed",
                    Some(reason),
                    Some(&id),
                );
            }
        }
        ack["request_id"] = json!(self.call.request_id);
        journal::update_response(db, self.call, &ack)?;
        Ok(ack)
    }

    fn inspect(
        &self,
        db: &rusqlite::Connection,
        expected: Option<&str>,
        desktop: Option<u32>,
        wait: Duration,
    ) -> Decision<Value> {
        let transport_bound = self
            .call
            .deadline
            .checked_sub(Duration::from_millis(250))
            .unwrap_or(self.call.deadline);
        let until = (Instant::now() + wait).min(transport_bound);
        let project = self.call.journal_project();
        let mut last = None;
        loop {
            let now = Instant::now();
            if now >= until {
                if let Some(last) = last {
                    return Ok(last);
                }
            }
            let latest = journal::latest(db, &project, self.app)?;
            let probe_until = if wait.is_zero() {
                transport_bound
            } else {
                until
            };
            let state = self.state(latest.as_ref(), expected, desktop, probe_until);
            if state["ready"] == true {
                journal::mark_ready(db, &project, self.app, latest.as_ref());
            }
            if state["status"] != "starting" || Instant::now() >= until {
                return Ok(state);
            }
            last = Some(state);
            std::thread::sleep(
                Duration::from_millis(200).min(until.saturating_duration_since(Instant::now())),
            );
        }
    }
}

pub(super) fn execute(
    config: &Config,
    stored: &profile::Stored,
    call: ApprovedCall<'_>,
) -> Decision<Value> {
    let binding = activity::for_call(config, &call).ok().flatten();
    let result = execute_inner(config, stored, &call);
    if let Ok(value) = &result {
        if let Some(app) = value["application"].as_str() {
            match value["status"].as_str() {
                Some("ready") => activity::observe(config, binding.as_ref(), call.request_id, app, "cleared", "", activity::Observation::Application),
                Some("wrong_project" | "desktop_unavailable" | "probe_failed" |
                    "readiness_timed_out" | "process_unverified" | "launch_unknown" |
                    "configuration_unavailable" | "startup_failed" | "exited_before_ready") => {
                    if let Some(reason) = value["error"].as_str() {
                        activity::observe(config, binding.as_ref(), call.request_id, app, "blocked", reason, activity::Observation::Application);
                    }
                }
                _ => {}
            }
        }
    }
    result
}

fn execute_inner(
    config: &Config, stored: &profile::Stored, call: &ApprovedCall<'_>,
) -> Decision<Value> {
    if call.tool == LIST {
        return if call
            .arguments
            .as_object()
            .is_some_and(serde_json::Map::is_empty)
        {
            let mut result = json!({"applications":stored.describe_applications()});
            if !stored.unavailable().applications.is_empty() {
                result["unavailable"] = json!(stored.unavailable().applications);
            }
            Ok(result)
        } else {
            Err(Refusal::InvalidRequest)
        };
    }
    let request: Request =
        serde_json::from_value(call.arguments.clone()).map_err(|_| Refusal::InvalidRequest)?;
    let wait = request
        .wait_ms
        .unwrap_or(if call.tool == WAIT { MAX_WAIT_MS } else { 0 });
    if !registration::valid_name(&request.application)
        || wait > MAX_WAIT_MS
        || (call.tool != WAIT && request.wait_ms.is_some())
        || (call.tool == START && request.launch_id.is_some())
        || (call.tool != START && request.request_id.is_some())
    {
        return Err(Refusal::InvalidRequest);
    }
    if let Some(id) = request.request_id {
        if jobs::request_id(&json!(id))? != call.request_id {
            return Err(Refusal::InvalidRequest);
        }
    }
    if let Some(id) = &request.launch_id {
        jobs::request_id(&json!(id))?;
    }
    if stored.unavailable().applications.contains(&request.application) {
        return Ok(json!({"application":request.application,"status":"configuration_unavailable",
            "error":"The registration cannot be resolved in this worktree","ready":false}));
    }
    let application = stored
        .application(&request.application)
        .ok_or(Refusal::ToolNotGranted)?;
    let mut db = journal::open(&config.state)?;
    if call.tool == START {
        if let Some(mut replay) = journal::replay(&db, &call, &request.application)? {
            replay["actions"] = stored.application_actions(application);
            return Ok(replay);
        }
    }
    let desktop = match application.desktop() {
        Ok(desktop) => desktop,
        Err(reason) => {
            return Ok(response(
                &request.application,
                &application.root,
                "desktop_unavailable",
                Some(reason),
                None,
            ))
        }
    };
    let plan = match application.plan(stored) {
        Ok(plan) => plan,
        Err(reason) => {
            return Ok(response(
                &request.application,
                &application.root,
                "configuration_unavailable",
                Some(reason.message()),
                None,
            ))
        }
    };
    let access = Access {
        config,
        call: &call,
        app: &request.application,
        plan,
    };
    let mut result = if call.tool == START {
        access.start(&mut db, desktop)?
    } else {
        access.inspect(
            &db,
            request.launch_id.as_deref(),
            desktop,
            Duration::from_millis(wait),
        )?
    };
    result["actions"] = stored.application_actions(application);
    Ok(result)
}

#[cfg(all(test, any(windows, target_os = "linux")))]
mod python_tests;
