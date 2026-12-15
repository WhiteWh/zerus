//! Reconciliation reads never compete with the visible Archive's page token.
//! Recovery uses the normal nonqueued task writer and sends no native input.
use crate::task_details::{Permit, TaskReads};
use serde::Deserialize;
use serde_json::{json, Value};
use zerus_client_core::{reads, tasks_write, ComputerId, ViewRow};

#[derive(Default)]
pub struct ArchiveProbe(TaskReads);

impl ArchiveProbe {
    fn begin(&self) -> Result<Permit, String> {
        self.0.begin()
    }
}

fn matches(row: &ViewRow, name: &str, identity: &str) -> bool {
    row.state == "archived"
        && row.name == name
        && row.archive_id.as_deref().is_some_and(|id| !id.is_empty())
        && match identity.split_once(':') {
            Some(("launch_id", id)) if !id.is_empty() => row.launch_id.as_deref() == Some(id),
            Some(("run_id", id)) if !id.is_empty() => row.run_id.as_deref() == Some(id),
            _ => false,
        }
}

/// A matching label alone or an incomplete page cannot offer Restore.
#[tauri::command]
pub async fn task_executor_archive(
    state: tauri::State<'_, ArchiveProbe>,
    app: tauri::State<'_, crate::commands::AppState>,
    computer: String,
    machine: String,
    name: String,
    identity: String,
) -> Result<Option<ViewRow>, String> {
    if crate::actions::blocked()
        || machine.is_empty()
        || app
            .pump()
            .live_machine(&ComputerId::from(computer.as_str()))
            .and_then(|m| m.machine_id)
            .as_deref()
            != Some(&machine)
        || name.is_empty()
        || name.len() > 512
        || name.chars().any(char::is_control)
        || identity.is_empty()
        || identity.len() > 256
    {
        return Err("The executor archive is unavailable.".into());
    }
    let permit = state.begin()?;
    tauri::async_runtime::spawn_blocking(move || {
        let _permit = permit;
        let page = reads::archive_page(
            &zerus_client_core::default_hgs(),
            &ComputerId::from(computer.as_str()),
            0.,
            253402300800.,
            "",
            &name,
        )
        .map_err(|_| "The executor archive could not be checked.")?;
        if page.partial || !page.next_cursor.is_empty() || page.total_capped {
            return Err("The executor archive search is incomplete.".into());
        }
        let mut rows = page
            .rows
            .into_iter()
            .filter(|row| matches(row, &name, &identity));
        let row = rows.next();
        if rows.next().is_some() {
            return Err("Multiple archive entries match this executor.".into());
        }
        Ok(row)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Decision {
    history_revision: String,
    dispatch_id: String,
    stage_at: i64,
    machine: String,
    session_id: String,
    decision: String,
}

impl Decision {
    pub fn call(
        &self,
        project: &str,
        task: &str,
        current: &Value,
        assignment: &tasks_write::TaskTarget,
        machine: &str,
    ) -> Result<tasks_write::TaskCall, String> {
        if current["stage"] != "active"
            || current["writable"] != true
            || current["history_revision"] != self.history_revision
            || current["dispatch_id"] != self.dispatch_id
            || current["stage_at"] != self.stage_at
            || current["session"]["machine"] != self.machine
            || current["session"]["session_id"] != self.session_id
            || !matches!(self.decision.as_str(), "done" | "cancel" | "requeue")
            || self.decision != "requeue" && !assignment.session.is_empty()
        {
            return Err("The execution or task changed. Refresh before resolving it.".into());
        }
        let target = (!assignment.session.is_empty()).then(|| {
            json!({
                "machine": machine, "host": assignment.host, "session": assignment.session,
                "session_id": assignment.session_id, "mode": assignment.mode,
            })
        });
        Ok(tasks_write::TaskCall {
            args: vec!["recover-execution".into(), task.into(), "--project".into(), project.into(), "--json".into()],
            input: json!({"schema":1,"history_revision": self.history_revision, "dispatch_id":self.dispatch_id,
                "stage_at":self.stage_at,"machine":self.machine,"session_id":self.session_id,
                "decision":self.decision,"target":target}).to_string(),
        })
    }

    pub fn requeue(&self) -> bool {
        self.decision == "requeue"
    }
    pub fn receipt(
        &self,
        result: &serde_json::Map<String, Value>,
        project: &str,
        task: &str,
    ) -> Result<(), String> {
        let expected = if self.requeue() { "todo" } else { "done" };
        if result.get("task").is_some_and(|row| {
            row["uuid"] == task
                && row["project"] == project
                && row["stage"] == expected
                && (self.decision == "cancel") == row["cancelled_at"].is_i64()
        }) {
            return Ok(());
        }
        Err("Task recovery unconfirmed. Refresh before changing it again.".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn archive_requires_a_typed_identity_in_addition_to_the_label() {
        let row = ViewRow {
            state: "archived".into(),
            name: "example".into(),
            launch_id: Some("original".into()),
            archive_id: Some("record".into()),
            ..Default::default()
        };
        assert!(matches(&row, "example", "launch_id:original"));
        assert!(!matches(&row, "example", "run_id:original"));
        assert!(!matches(&row, "example", "launch_id:replacement"));
        assert!(!matches(&row, "replacement", "launch_id:original"));
    }

    #[test]
    fn recovery_checks_both_the_original_snapshot_and_the_final_receipt() {
        let guard: Decision = serde_json::from_value(json!({
            "history_revision":"revision", "dispatch_id":"dispatch", "stage_at":1,
            "machine":"original", "session_id":"run_id:original", "decision":"requeue"
        }))
        .unwrap();
        let mut detail = json!({"writable":true, "stage":"active", "session":{"machine":"original","session_id":"run_id:original"},
            "history_revision":"revision", "dispatch_id":"dispatch", "stage_at":1});
        let target = tasks_write::TaskTarget {
            host: "peer".into(),
            session: "other".into(),
            session_id: "launch_id:other".into(),
            mode: String::new(),
        };
        let build = |detail: &Value| guard.call("project", "task", detail, &target, "peer-id");
        let call = build(&detail).unwrap();
        assert_eq!(call.args[0], "recover-execution");
        assert_eq!(
            serde_json::from_str::<Value>(&call.input).unwrap()["target"]["machine"],
            "peer-id"
        );
        detail["history_revision"] = json!("new");
        assert!(build(&detail).is_err());
        let reply = |stage| json!({"task":{"project":"project","uuid":"task","stage":stage}});
        assert!(guard
            .receipt(reply("todo").as_object().unwrap(), "project", "task")
            .is_ok());
        assert!(guard
            .receipt(reply("active").as_object().unwrap(), "project", "task")
            .is_err());
    }
}
