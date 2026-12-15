//! Hold exactly the two authoritative task documents before the Teams writer,
//! using the same existing-only project custody and copy identity as phase
//! controls. No task inventory, repair, write, history or report projection.
use super::*;
use crate::teams::store::land::TaskWitness;
use crate::teams::store::phase_controls::task_custody::copy::{self, Copy};
use sha2::{Digest, Sha256};
use std::time::{Duration, Instant};
use zerus_replica::{execution::Phase, ProjectStore, Stage};
use zerus_team_plan::land::Qualification;

pub(super) struct Tasks {
    _project: ProjectStore,
    state: crate::state::repositories::directory::Directory,
    copy: Copy,
    pub results: Vec<(u32, u32, review::Evidence)>,
    pub stage: TaskWitness,
    pub target: TaskWitness,
    pub copy_sha256: String,
}
impl Tasks {
    pub(super) fn acquire(
        state: &std::path::Path,
        team: &Team,
        session: &SessionKey,
        q: &Qualification,
        deadline: Instant,
    ) -> Result<Self> {
        let state_pin =
            crate::state::repositories::directory::Directory::open(state).map_err(storage)?;
        let copy = Copy::pin(state, &team.project)?;
        let project = ProjectStore::open_copy_review(
            &state.join("replica"),
            &team.project,
            Duration::from_millis(300),
        )
        .map_err(storage)?
        .ok_or_else(|| {
            Problem::new(
                code::STORE_BUSY,
                "The Land task store is busy; nothing was recorded.",
            )
        })?;
        let mut admitted = project.admit_until(deadline).ok_or_else(|| {
            Problem::new(
                code::STORE_BUSY,
                "The Land task store admission is unavailable.",
            )
        })?;
        let mut remaining = 32 * 1024 * 1024;
        let mut proofs = Vec::new();
        let mut results = Vec::new();
        for (scope, stage) in [(&q.stage, true), (&q.target, false)] {
            if Instant::now() >= deadline {
                return Err(invalid(
                    "The Land task read exceeded its original deadline.",
                ));
            }
            copy::task_bytes(project.dir(), &scope.task.uuid, &mut remaining)?;
            let document = admitted.load_complete(&scope.task.uuid).map_err(storage)?;
            admitted.cutover_ready(&document).map_err(storage)?;
            let identity = document.managed_identity().map_err(storage)?;
            let key = document.team().map_err(storage)?;
            if identity.uuid != scope.task.uuid
                || identity.project != team.project
                || !identity.writable
                || !identity.managed
                || identity.cancelled
                || document.team_invalid()
                || !key.is_some_and(|k| k.team == team.id && k.home == team.home)
                || !matches!(identity.stage, Stage::Active | Stage::Review)
                || (!stage && identity.stage != Stage::Review)
            {
                return Err(invalid(
                    "The original Land task document identity or stage changed.",
                ));
            }
            let execution = identity
                .execution
                .ok_or_else(|| invalid("The Land task has no managed execution."))?;
            let current = execution
                .current
                .ok_or_else(|| invalid("The Land task's original attempt is unavailable."))?;
            if execution.conflict
                || !execution.unknown.is_empty()
                || current.legacy
                || current.id != scope.attempt_id
                || current.request_id != scope.attempt_id
                || current.requirement != execution.requirement
                || !matches!(current.phase, Phase::Running | Phase::Ready)
                || (!stage && current.phase != Phase::Ready)
                || current.executor.as_ref().is_none_or(|actor| {
                    actor.session_id.is_empty()
                        || actor.machine != team.home
                        || (stage
                            && (actor.machine != session.machine
                                || actor.session_id != session.session_id))
                })
            {
                return Err(invalid("The original Land attempt changed, is unconfirmed, or belongs to another member session."));
            }
            let attempt = document
                .attempt(&scope.attempt_id)
                .map_err(storage)?
                .ok_or_else(|| invalid("The original Land attempt record is missing."))?;
            results.push((
                scope.node,
                scope.generation,
                review::Evidence::read(&document, team)?,
            ));
            proofs.push(TaskWitness {
                revision: format!("{:x}", Sha256::digest(document.revision().as_bytes())),
                attempt_sha256: attempt.fingerprint(),
            });
        }
        drop(admitted);
        if !copy.current() || Instant::now() >= deadline {
            return Err(invalid(
                "The Land task copy changed or its original deadline passed.",
            ));
        }
        let copy_sha256 = format!(
            "{:x}",
            Sha256::digest(
                serde_json::to_vec(&(state_pin.object().map_err(storage)?, &copy))
                    .map_err(storage)?
            )
        );
        let target = proofs.pop().unwrap();
        let stage = proofs.pop().unwrap();
        Ok(Self {
            _project: project,
            results,
            state: state_pin,
            copy,
            stage,
            target,
            copy_sha256,
        })
    }
    pub(super) fn verify(&self) -> Result<()> {
        self.state.verify().map_err(storage)?;
        if self.copy.current() {
            Ok(())
        } else {
            Err(invalid("The original Land task copy changed."))
        }
    }
}
