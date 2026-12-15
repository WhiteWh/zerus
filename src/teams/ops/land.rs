//! Record member-reported gate evidence without advancing anything. A separate
//! explicit verdict rechecks every original before existing pipeline policy.
use super::*;
use std::time::{Duration, Instant};
use zerus_team_plan::{
    catalog::StageKind,
    land::{report_provenance, Qualification, Receipt, VERSION},
};
mod tasks;

pub(crate) struct Prepared {
    qualification: Qualification,
    member: Member,
    tasks: tasks::Tasks,
    recorded: Option<store::land::Recorded>,
    deadline: Instant,
    source: std::cell::RefCell<Option<crate::teams::integrate::land::Read>>,
}

fn qualification(
    store: &Store,
    request: &Request,
) -> Result<(Qualification, Option<store::land::Recorded>)> {
    match &request.operation {
        Operation::RecordLand { qualification } => Ok((qualification.as_ref().clone(), None)),
        Operation::LandVerdict {
            node,
            generation,
            receipt_id,
            ..
        } => {
            uuid(receipt_id)?;
            let row = store::land::by_id(
                store.db.as_ref().ok_or_else(missing)?,
                &request.team,
                receipt_id,
            )?
            .ok_or_else(missing)?;
            if row.receipt.qualification.stage.node != *node
                || row.receipt.qualification.stage.generation != *generation
            {
                return Err(invalid(
                    "The Land receipt belongs to another stage attempt.",
                ));
            }
            Ok((row.receipt.qualification.clone(), Some(row)))
        }
        _ => unreachable!(),
    }
}

/// Only exact new requests acquire native task custody. Receipt replay must
/// return its historical observation and must not re-attest or repeat work.
pub(crate) fn prepare(store: &Store, actor: &Actor, request: &Request) -> Option<Result<Prepared>> {
    if !matches!(
        request.operation,
        Operation::RecordLand { .. } | Operation::LandVerdict { .. }
    ) {
        return None;
    }
    let db = store.db.as_ref()?;
    let saved = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM requests WHERE id=?1)",
        [&request.request_id],
        |r| r.get::<_, bool>(0),
    );
    if matches!(saved, Ok(true)) {
        return None;
    }
    Some((|| {
        saved.map_err(storage)?;
        let deadline = Instant::now() + Duration::from_secs(10);
        let tx = db.unchecked_transaction().map_err(storage)?;
        let team = rows::team(&tx, &request.team)?.ok_or_else(missing)?;
        authority(actor, &request.operation, &team)?;
        if team.revision != request.expected_revision {
            return Err(stale());
        }
        let Actor::Session {
            member, session, ..
        } = actor
        else {
            return Err(invalid(
                "Land evidence requires the original member session.",
            ));
        };
        let member = rows::member(&tx, &team.id, member)?
            .filter(|m| m.state != MemberState::Removed && m.session.as_ref() == Some(session))
            .ok_or_else(|| invalid("The original Land member binding changed."))?;
        let (q, recorded) = qualification(store, request)?;
        q.validate()?;
        check_scope(&tx, &team, &member.id, &q)?;
        if recorded
            .as_ref()
            .is_some_and(|r| r.receipt.member != member.id || r.receipt.session != *session)
        {
            return Err(invalid(
                "Only the receipt's exact original member session may use it.",
            ));
        }
        tx.commit().map_err(storage)?;
        let tasks = tasks::Tasks::acquire(store.state(), &team, session, &q, deadline)?;
        Ok(Prepared {
            qualification: q,
            member,
            tasks,
            recorded,
            deadline,
            source: std::cell::RefCell::new(None),
        })
    })())
}

fn check_scope(db: &Connection, team: &Team, member: &str, q: &Qualification) -> Result<()> {
    if !matches!(team.status, TeamStatus::Running | TeamStatus::Paused)
        || !team.settings.land_allowed
        || team.settings.integration != Integration::Branch
    {
        return Err(invalid(
            "Qualified Land requires an active branch-integrated team with landing enabled.",
        ));
    }
    let stage = rows::node(db, &team.id, q.stage.node)?.ok_or_else(missing)?;
    let target = rows::node(db, &team.id, q.target.node)?.ok_or_else(missing)?;
    if stage.kind != NodeKind::Stage
        || stage.stage_of != Some(target.id)
        || stage.round != target.round
        || stage.pipeline != target.pipeline
        || stage.task.as_ref() != Some(&q.stage.task)
        || target.task.as_ref() != Some(&q.target.task)
        || target.state != NodeState::Reported
        || !matches!(stage.state, NodeState::InProgress | NodeState::Reported)
        || q.stage.task.project != team.project
        || q.target.task.project != team.project
    {
        return Err(invalid("The original Land stage or target task changed."));
    }
    let spec = team
        .bundle
        .pipelines
        .iter()
        .find(|p| p.id == target.pipeline)
        .and_then(|p| p.stages.get(stage.stage_index as usize));
    if !spec.is_some_and(|s| s.kind == StageKind::LandV1 && s.role == stage.role) {
        return Err(invalid(
            "This stage does not have the versioned Land contract.",
        ));
    }
    if !db.query_row("SELECT EXISTS(SELECT 1 FROM pipeline_runs WHERE team=?1 AND node=?2 AND state='active' AND stage=?3 AND generation=?4)",params![team.id,target.id,stage.id,q.target.generation],|r|r.get::<_,bool>(0)).map_err(storage)? {
        return Err(invalid("The original Land pipeline generation changed."));
    }
    for scope in [&q.stage, &q.target] {
        let row = db.query_row("SELECT n.generation,e.request_id,e.state FROM nodes n JOIN effects e ON e.team=n.team AND e.node=n.id AND e.generation=n.generation WHERE n.team=?1 AND n.id=?2 ORDER BY e.seq DESC LIMIT 1",params![team.id,scope.node],|r|Ok((r.get::<_,u32>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?))).optional().map_err(storage)?;
        if !row.is_some_and(|(generation, id, state)| {
            generation == scope.generation
                && id == scope.attempt_id
                && matches!(state.as_str(), "submitted" | "reported")
        }) {
            return Err(invalid(
                "The Land receipt must name both original confirmed delivered attempts.",
            ));
        }
    }
    let report = db
        .query_row(
            "SELECT commit_id FROM reports WHERE team=?1 AND node=?2 AND generation=?3",
            params![team.id, target.id, q.target.generation],
            |r| r.get::<_, String>(0),
        )
        .optional()
        .map_err(storage)?;
    if report.as_deref() != Some(q.source.reported_commit.as_str()) {
        return Err(invalid(
            "The original target report or reported commit changed.",
        ));
    }
    let holder = store::holder_of(db, &team.id, stage.id)?;
    if !holder
        .as_ref()
        .is_some_and(|h| h.member == member && h.generation == q.stage.generation)
        || stage.implementer.as_deref() == Some(member)
    {
        return Err(Problem::new(
            code::NOT_ALLOWED,
            "Only the current non-implementing Land holder may record or use its receipt.",
        ));
    }
    Ok(())
}

pub(super) fn execute(
    ctx: &mut Context<'_>,
    repository: &dyn Fn(&Team) -> Result<crate::teams::integrate::Repo>,
) -> Result<()> {
    let prepared = ctx
        .land_prepared
        .ok_or_else(|| invalid("Original Land task custody is missing."))?
        .as_ref()
        .map_err(Clone::clone)?;
    let q = &prepared.qualification;
    check_scope(ctx.db, ctx.team, &prepared.member.id, q)?;
    if ctx.member(&prepared.member.id)? != prepared.member {
        return Err(invalid(
            "The original Land member or worktree binding changed.",
        ));
    }
    prepared.tasks.verify()?;
    for (node, generation, result) in &prepared.tasks.results {
        result.ready(ctx.db, ctx.team, &ctx.node(*node)?, *generation)?;
    }
    let repo = repository(ctx.team)?;
    let source = crate::teams::integrate::land::Read::capture(
        ctx.state,
        &repo,
        &prepared.member,
        &q.source,
        prepared.deadline,
    )?;
    let witness = store::land::Witness {
        repository: source.witness().clone(),
        copy_sha256: prepared.tasks.copy_sha256.clone(),
        stage: prepared.tasks.stage.clone(),
        target: prepared.tasks.target.clone(),
    };
    source.verify(&q.source)?;
    prepared.tasks.verify()?;
    check_scope(ctx.db, ctx.team, &prepared.member.id, q)?;
    if let Operation::LandVerdict { .. } = ctx.op {
        let original = prepared
            .recorded
            .as_ref()
            .ok_or_else(|| invalid("The original Land receipt is missing."))?;
        if original.witness != witness || !q.gates.iter().all(|g| g.pass) {
            return Err(invalid("The original Land evidence changed or does not report every gate passing; requalify without replay."));
        }
    }
    // Retain every original native handle through the common writer commit.
    *prepared.source.borrow_mut() = Some(source);
    match ctx.op {
        Operation::RecordLand { .. } => Ok(()),
        Operation::LandVerdict {
            node,
            generation,
            text,
            ..
        } => pipeline::finish_verdict(ctx, *node, *generation, true, text, true),
        _ => unreachable!(),
    }
}

pub(super) fn settle(ctx: &mut Context<'_>) -> Result<()> {
    let prepared = ctx
        .land_prepared
        .ok_or_else(|| invalid("Original Land custody is missing."))?
        .as_ref()
        .map_err(Clone::clone)?;
    let held = prepared.source.borrow();
    let source = held
        .as_ref()
        .ok_or_else(|| invalid("Original Land source is missing."))?;
    source.verify(&prepared.qualification.source)?;
    prepared.tasks.verify()?;
    let q = &prepared.qualification;
    match ctx.op {
        Operation::RecordLand { .. } => {
            check_scope(ctx.db, ctx.team, &prepared.member.id, q)?;
            let session = prepared
                .member
                .session
                .clone()
                .ok_or_else(|| invalid("The original member session is missing."))?;
            let receipt = Receipt {
                version: VERSION,
                request_id: ctx.request_id.into(),
                team: ctx.team.id.clone(),
                member: prepared.member.id.clone(),
                reported_by: report_provenance(&session),
                session,
                qualification: q.clone(),
                main_observed_at_ms: source.observed_at_ms(),
            };
            let witness = store::land::Witness {
                repository: source.witness().clone(),
                copy_sha256: prepared.tasks.copy_sha256.clone(),
                stage: prepared.tasks.stage.clone(),
                target: prepared.tasks.target.clone(),
            };
            store::land::insert(ctx.db, &receipt, &witness)?;
            ctx.reply.land_receipt = Some(Box::new(receipt));
        }
        Operation::LandVerdict {
            node,
            generation,
            receipt_id,
            ..
        } => {
            ctx.db.execute("INSERT INTO land_verdict_receipts(team,node,generation,receipt,checked_local_at_ms) VALUES(?1,?2,?3,?4,?5)",params![ctx.team.id,node,generation,receipt_id,source.observed_at_ms()]).map_err(storage)?;
        }
        _ => unreachable!(),
    }
    Ok(())
}

pub(super) fn before_save(ctx: &Context<'_>) -> Result<()> {
    if !matches!(
        ctx.op,
        Operation::RecordLand { .. } | Operation::LandVerdict { .. }
    ) {
        return Ok(());
    }
    #[cfg(test)]
    FINAL_CHECK.with(|slot| {
        if let Some(action) = slot.borrow_mut().take() {
            action();
        }
    });
    let prepared = ctx
        .land_prepared
        .ok_or_else(|| invalid("Original Land custody is missing."))?
        .as_ref()
        .map_err(Clone::clone)?;
    let held = prepared.source.borrow();
    let source = held
        .as_ref()
        .ok_or_else(|| invalid("Original Land source is missing."))?;
    source.verify(&prepared.qualification.source)?;
    prepared.tasks.verify()
}

#[cfg(test)]
thread_local! {
    pub(in crate::teams::ops) static FINAL_CHECK: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
}

pub(in crate::teams) fn local_time() -> Result<i64> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| invalid("The local observation clock is unavailable."))?;
    i64::try_from(now.as_millis())
        .map_err(|_| invalid("The local observation clock exceeds its bound."))
}

/// Explicit read-only readiness. Stored audits are historical; every use of
/// this answer or a passing verdict must perform the same checks again.
pub(crate) fn readiness(
    store: &Store,
    viewer: &Actor,
    team_id: &str,
    receipt_id: &str,
    repository: &dyn Fn(&Team) -> Result<crate::teams::integrate::Repo>,
) -> Result<serde_json::Value> {
    uuid(receipt_id)?;
    let db = store.db.as_ref().ok_or_else(missing)?;
    let tx = db.unchecked_transaction().map_err(storage)?;
    let team = rows::team(&tx, team_id)?.ok_or_else(missing)?;
    // Admit the caller before reading a private receipt. Labels never grant
    // coordinator or original-member authority.
    let bound = match viewer {
        Actor::Session {
            team: id,
            member,
            session,
            ..
        } if id == team_id => rows::member(&tx, team_id, member)?.is_some_and(|m| {
            m.state != MemberState::Removed && m.session.as_ref() == Some(session)
        }),
        _ => false,
    };
    if viewer.person() != team.owner || (!matches!(viewer, Actor::Person { .. }) && !bound) {
        return Err(Problem::new(
            code::NOT_ALLOWED,
            "Only the person, coordinator or original receipt member may inspect Land readiness.",
        ));
    }
    let recorded = store::land::by_id(&tx, team_id, receipt_id)?.ok_or_else(missing)?;
    let allowed = viewer.person() == team.owner
        && match viewer {
            Actor::Person { .. } => true,
            Actor::Session {
                team: id,
                member,
                session,
                ..
            } => {
                id == team_id
                    && rows::member(&tx, team_id, member)?.is_some_and(|m| {
                        m.state != MemberState::Removed && m.session.as_ref() == Some(session)
                    })
                    && (member == &team.lead
                        || (member == &recorded.receipt.member
                            && session == &recorded.receipt.session))
            }
            _ => false,
        };
    if !allowed {
        return Err(Problem::new(
            code::NOT_ALLOWED,
            "Only the person, coordinator or original receipt member may inspect Land readiness.",
        ));
    }
    let member = rows::member(&tx, team_id, &recorded.receipt.member)?.ok_or_else(missing)?;
    tx.commit().map_err(storage)?;
    let check = (|| -> Result<()> {
        let q = &recorded.receipt.qualification;
        if member.session.as_ref() != Some(&recorded.receipt.session) {
            return Err(invalid("The receipt's original member session changed."));
        }
        if !q.gates.iter().all(|g| g.pass) {
            return Err(invalid(
                "The member did not report every Land gate passing.",
            ));
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        let tasks =
            tasks::Tasks::acquire(store.state(), &team, &recorded.receipt.session, q, deadline)?;
        let repo = repository(&team)?;
        let source = crate::teams::integrate::land::Read::capture(
            store.state(),
            &repo,
            &member,
            &q.source,
            deadline,
        )?;
        let witness = store::land::Witness {
            repository: source.witness().clone(),
            copy_sha256: tasks.copy_sha256.clone(),
            stage: tasks.stage.clone(),
            target: tasks.target.clone(),
        };
        if witness != recorded.witness {
            return Err(invalid(
                "The receipt's source or original task evidence changed.",
            ));
        }
        let prior: u64 = db
            .query_row("PRAGMA busy_timeout", [], |r| r.get(0))
            .map_err(storage)?;
        db.busy_timeout(Duration::from_millis(300))
            .map_err(storage)?;
        let tx = rusqlite::Transaction::new_unchecked(db, rusqlite::TransactionBehavior::Immediate);
        db.busy_timeout(Duration::from_millis(prior))
            .map_err(storage)?;
        let tx = tx.map_err(store::begin_error)?;
        let current = rows::team(&tx, team_id)?.ok_or_else(missing)?;
        check_scope(&tx, &current, &member.id, q)?;
        if rows::member(&tx, team_id, &member.id)?.as_ref() != Some(&member) {
            return Err(invalid("The original Land member binding changed."));
        }
        source.verify(&q.source)?;
        tasks.verify()?;
        tx.commit().map_err(storage)?;
        Ok(())
    })();
    Ok(
        serde_json::json!({"ok":true,"team":team_id,"receipt":recorded.receipt,
        "ready":check.is_ok(),"reason":check.err().map(|e|e.message),
        "checked_local_at_ms":local_time()?,"freshness":"local observation only; recheck before every use"}),
    )
}
