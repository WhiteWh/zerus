//! An explicit person decision about an unfinished execution. No native input,
//! notification or implicit retry. The ordinary task writer owns the only save.
use super::*;
use serde::Deserialize;

const CHANGED: &str = "The execution or task changed. Refresh before resolving it.";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Recovery {
    schema: u32,
    history_revision: String,
    dispatch_id: String,
    stage_at: i64,
    machine: String,
    session_id: String,
    decision: Decision,
    target: Option<Destination>,
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Decision {
    Requeue,
    Done,
    Cancel,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Destination {
    host: String,
    machine: String,
    session: String,
    session_id: String,
    mode: String,
}

pub(super) fn read() -> Result<Recovery> {
    let mut bytes = vec![];
    std::io::stdin()
        .take(8193)
        .read_to_end(&mut bytes)
        .map_err(fail)?;
    if bytes.len() > 8192 {
        return Err(fail("Task recovery input too long."));
    }
    serde_json::from_slice(crate::state::without_bom(&bytes)).map_err(fail)
}

impl Recovery {
    pub(super) fn authorize(
        &self,
        actor: &Actor,
        machines: &Machines,
    ) -> Result<Option<crate::caller::PersonRequest>> {
        if matches!(actor, Actor::Agent(_)) {
            if self.decision != Decision::Done || self.target.is_some() {
                return Err(fail(
                    "Only the person can cancel or requeue an interrupted task.",
                ));
            }
            self.check_absence(
                &machines.here,
                machines.bindings_complete,
                &machines.bindings,
            )?;
        }
        person_request_for(
            actor,
            "Only the person or an agent at the person's request can mark an interrupted task done",
        )
    }

    // A missing label, ambiguous resolution, a remote hint or partial inventory
    // is never proof of absence. Match even an old run pinned before launch IDs.
    fn check_absence(&self, here: &str, complete: bool, rows: &[Value]) -> Result<()> {
        let absent = self.session_id.split_once(':').is_some_and(|(key, id)| {
            matches!(key, "launch_id" | "run_id")
                && !id.is_empty()
                && !rows.iter().any(|row| row[key].as_str() == Some(id))
        });
        if !complete || self.machine != here || !absent {
            return Err(fail(
                "Delegated completion requires a missing local executor. Refresh the task and its session.",
            ));
        }
        Ok(())
    }

    pub(super) fn check(&self, task: &TaskDoc) -> Result<()> {
        let v = task.view().map_err(fail)?;
        if self.schema != 1
            || self.history_revision != task.revision()
            || self.dispatch_id.is_empty()
            || self.stage_at <= 0
            || self.machine.is_empty()
            || self.session_id.is_empty()
            || !v.writable
            || v.stage != Stage::Active
            || v.stage_at != self.stage_at
            || v.execution_id().as_deref() != Some(&self.dispatch_id)
            || !v
                .session
                .as_ref()
                .is_some_and(|s| s.machine == self.machine && s.session_id == self.session_id)
            || v.team.is_some()
            || v.team_invalid
            || v.worker.is_some()
            || self.target.is_some() && self.decision != Decision::Requeue
        {
            return Err(fail(CHANGED));
        }
        let e = v.execution.as_ref().ok_or_else(|| fail(CHANGED))?;
        let current = e.current.as_ref().ok_or_else(|| fail(CHANGED))?;
        if e.conflict
            || !e.unknown.is_empty()
            || !e.unexplained.is_empty()
            || current.executor != v.session
            || !matches!(
                current.phase,
                zerus_replica::execution::Phase::Running
                    | zerus_replica::execution::Phase::Submitted
                    | zerus_replica::execution::Phase::Paused
            )
            || self.decision == Decision::Done
                && (e.requirement != current.requirement
                    || v.review_assignment
                        .is_some_and(|r| r.owner == ReviewOwner::Technical))
        {
            return Err(fail(
                "Review the execution or required technical check first.",
            ));
        }
        Ok(())
    }

    fn destination(&self, machines: &Machines) -> Result<Target> {
        let Some(d) = &self.target else {
            return Ok(Target::Any);
        };
        let machine = machines.node((!d.host.is_empty()).then_some(d.host.as_str()))?;
        if machine != d.machine
            || d.session_id.is_empty()
            || d.session.is_empty()
            || (machine == self.machine && d.session_id == self.session_id)
        {
            return Err(fail("Choose another verified project session."));
        }
        let parent = machines.target(
            machine,
            &d.session,
            &["--session-id".into(), d.session_id.clone()],
        )?;
        if parent.session != d.session || parent.session_id != d.session_id {
            return Err(fail(CHANGED));
        }
        match d.mode.as_str() {
            "" => Ok(Target::Session(parent)),
            "new_session" => Ok(Target::NewSession { parent }),
            _ => Err(fail("Invalid recovery target.")),
        }
    }

    pub(super) fn apply(
        &self,
        store: &ProjectStore,
        task: &mut TaskDoc,
        actor: &Actor,
        machines: &Machines,
    ) -> Result<()> {
        self.check(task)?;
        if matches!(actor, Actor::Agent(_)) {
            if self.decision != Decision::Done || task.request().is_none() {
                return Err(fail(CHANGED));
            }
            // After a possible migration and while holding person authority,
            // recheck canonical bindings, including a concurrent restore.
            let current = crate::state::task_bindings().map_err(fail)?;
            self.check_absence(&machines.here, current.complete, &current.rows)?;
        }
        let at = now();
        match self.decision {
            Decision::Done => task.complete_interrupted(actor, at).map_err(fail),
            Decision::Cancel => {
                task.record_cancel("Cancelled during task reconciliation.", actor, at)
                    .map_err(fail)?;
                task.set_stage(Stage::Done, actor, at).map_err(fail)
            }
            Decision::Requeue => {
                let target = self.destination(machines)?;
                task.record_cancel(
                    "Returned to To do after an interrupted execution.",
                    actor,
                    at,
                )
                .map_err(fail)?;
                placed(store, |placement| {
                    store
                        .change_stage_placed(placement, task, Stage::Todo, actor, at)
                        .map_err(fail)
                })?;
                task.set_target(&target, actor, at).map_err(fail)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_complete_local_inventory_can_show_the_original_executor_is_absent() {
        let mut decision: Recovery = serde_json::from_value(json!({
            "schema": 1, "history_revision": "revision", "dispatch_id": "dispatch",
            "stage_at": 1, "machine": "here", "session_id": "run_id:old", "decision": "done"
        }))
        .unwrap();
        let original = json!({"run_id":"old", "launch_id":"launch", "name":"new-name"});
        let rows = [original.clone(), original];
        assert!(decision.check_absence("here", true, &[]).is_ok());
        assert!(decision.check_absence("elsewhere", true, &[]).is_err());
        assert!(decision.check_absence("here", false, &[]).is_err());
        assert!(decision.check_absence("here", true, &rows).is_err());
        decision.session_id = "launch_id:launch".into();
        assert!(decision.check_absence("here", true, &rows).is_err());
        decision.session_id = "name:old".into();
        assert!(decision.check_absence("here", true, &[]).is_err());
    }
}
