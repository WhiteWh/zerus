//! Session Workflow (docs/superpowers/plans/2026-11-28-session-workflow.md):
//! the guarded `hgs project workflow <op> --json` call for one session, on
//! the computer that owns it. hgs validates every graph, runs every
//! transition and writes the CodeLore journal; this module checks the call,
//! probes the CLI's marker and sorts the reply. A write that may have run is
//! uncertain and never sent again by itself: the tab reads again.
use crate::actions::{failure_detail, Exit, Invocation};
use crate::text::Text;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::Path;
use std::time::Duration;

/// The help marker of a CLI that has `hgs project workflow`.
pub const MARKER: &str = "session-workflow-v1";
const READ_LIMIT: usize = 4 * 1024 * 1024;
const READS: &[&str] = &["validate", "preview", "draft-get", "show", "design-get", "template-list", "template-get"];
const WRITES: &[&str] = &[
    "draft-save", "apply", "enable", "start", "report", "execute", "rebase", "stop", "resume", "delivery",
    "design", "propose", "proposal-decide", "template-save",
];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorkflowCall {
    /// The session's Zerus name; hgs resolves its stable ID.
    pub session: String,
    /// The session's stable ID when the tab read it, so a renamed or
    /// replaced session is refused instead of edited.
    #[serde(default)]
    pub session_id: String,
    /// The project the session belongs to (its memory decides the store).
    #[serde(default)]
    pub project: String,
    pub op: String,
    /// The operation's fields (definition, heads, run, outcome, ...).
    #[serde(default)]
    pub input: Value,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum WorkflowOutcome {
    Done { reply: Value },
    /// This computer's hgs has no `project workflow`.
    Unsupported { detail: Text },
    /// Nothing was changed: refused, or never sent.
    Failed { detail: Text },
    /// The write may have been applied. Read again before anything else.
    Uncertain { detail: Text },
}

fn plain(text: &str, limit: usize) -> bool {
    !text.is_empty() && text.len() <= limit && !text.chars().any(char::is_control)
}

impl WorkflowCall {
    fn write(&self) -> bool {
        WRITES.contains(&self.op.as_str())
    }

    /// The JSON hgs reads on stdin.
    pub fn stdin(&self) -> Value {
        let mut input = match &self.input {
            Value::Object(fields) => Value::Object(fields.clone()),
            _ => json!({}),
        };
        input["session"] = json!(self.session);
        if !self.session_id.is_empty() {
            input["session_id"] = json!(self.session_id);
        }
        if !self.project.is_empty() {
            input["project"] = json!(self.project);
        }
        input
    }

    pub fn prepare(&self) -> Result<Invocation, WorkflowOutcome> {
        let failed = |detail: Text| Err(WorkflowOutcome::Failed { detail });
        if !READS.contains(&self.op.as_str()) && !self.write() {
            return failed(crate::text!("Not a workflow operation."));
        }
        if !plain(&self.session, 400) {
            return failed(crate::text!("Choose a session first."));
        }
        if !self.input.is_object() && !self.input.is_null() {
            return failed(crate::text!("Not a workflow request."));
        }
        // A command step runs up to ten minutes in hgs (COMMAND_LIMIT).
        let timeout = match self.op.as_str() {
            "preview" | "validate" => 30,
            "execute" => 660,
            // The designer's request is one guarded send to the chat's agent.
            "design" => 180,
            _ => 120,
        };
        Ok(Invocation {
            args: vec!["project".into(), "workflow".into(), self.op.clone(), "--json".into()],
            stdin: Some(self.stdin().to_string().into_bytes()),
            timeout: Duration::from_secs(timeout),
            request_id: None,
        })
    }
}

/// Sorts what the runner saw into an outcome. A write that may have run is
/// uncertain; a read never is.
pub fn classify(write: bool, exit: Exit) -> WorkflowOutcome {
    let uncertain = |detail: Text| if write { WorkflowOutcome::Uncertain { detail } } else { WorkflowOutcome::Failed { detail } };
    match exit {
        Exit::Code { code: 0, stdout, .. } => match serde_json::from_slice::<Value>(&stdout) {
            Ok(reply) if reply.is_object() => WorkflowOutcome::Done { reply },
            _ => uncertain(crate::text!("Invalid workflow response.")),
        },
        exit @ (Exit::Code { .. } | Exit::StartFailed(_)) => WorkflowOutcome::Failed {
            detail: Text::verbatim(failure_detail(exit)),
        },
        exit => uncertain(Text::verbatim(failure_detail(exit))),
    }
}

fn probe() -> Invocation {
    Invocation {
        args: vec!["--help".into()],
        stdin: None,
        timeout: Duration::from_secs(15),
        request_id: None,
    }
}

/// Runs one call: the marker probe, then the call itself.
pub fn run(hgs: &Path, call: &WorkflowCall) -> WorkflowOutcome {
    let invocation = match call.prepare() {
        Ok(invocation) => invocation,
        Err(outcome) => return outcome,
    };
    let unsupported = || WorkflowOutcome::Unsupported {
        detail: crate::text!("Update this computer's hgs to use Session Workflow."),
    };
    match crate::run::run_limited(hgs, &probe(), &[], 1024 * 1024) {
        Ok(Exit::Code { code: 0, stdout, .. }) if String::from_utf8_lossy(&stdout).contains(MARKER) => {}
        Ok(Exit::Code { code: 0, .. }) | Err(_) => return unsupported(),
        Ok(other) => {
            return WorkflowOutcome::Failed {
                detail: Text::verbatim(failure_detail(other)),
            }
        }
    }
    match crate::run::run_limited(hgs, &invocation, &[], READ_LIMIT) {
        Ok(exit) => classify(call.write(), exit),
        Err(_) => classify(call.write(), Exit::Abnormal { stderr: "Workflow reply is too large.".into() }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(op: &str, input: Value) -> WorkflowCall {
        WorkflowCall { session: "codex/p/one".into(), session_id: "sid".into(), project: "p".into(), op: op.into(), input }
    }

    #[test]
    fn a_call_names_its_session_and_operation() {
        let invocation = call("report", json!({"run": "r", "session": "spoofed"})).prepare().unwrap();
        assert_eq!(invocation.args, ["project", "workflow", "report", "--json"]);
        let stdin: Value = serde_json::from_slice(invocation.stdin.as_ref().unwrap()).unwrap();
        assert_eq!(stdin, json!({"run": "r", "session": "codex/p/one", "session_id": "sid", "project": "p"}));
        assert!(matches!(call("drop", json!({})).prepare(), Err(WorkflowOutcome::Failed { .. })));
        assert!(matches!(WorkflowCall { session: String::new(), ..call("show", Value::Null) }.prepare(), Err(WorkflowOutcome::Failed { .. })));
    }

    #[test]
    fn an_unclear_write_is_uncertain_and_an_unclear_read_failed() {
        assert!(matches!(classify(true, Exit::TimedOut), WorkflowOutcome::Uncertain { .. }));
        assert!(matches!(classify(false, Exit::TimedOut), WorkflowOutcome::Failed { .. }));
        let done = classify(false, Exit::Code { code: 0, stdout: br#"{"attachment":null}"#.to_vec(), stderr: String::new() });
        assert_eq!(done, WorkflowOutcome::Done { reply: json!({"attachment": null}) });
        let refused = classify(true, Exit::Code { code: 1, stdout: vec![], stderr: "The run moved on meanwhile".into() });
        assert!(matches!(refused, WorkflowOutcome::Failed { .. }));
    }
}
