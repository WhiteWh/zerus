//! An answer to a closed set of presentation questions in the team inbox.
//! No terminal input, provider permission or owner card is ever produced.
use super::*;

impl Recommendation {
    pub(super) fn question(self) -> String {
        let prompt = match self {
            Self::ReportChecklist | Self::ReportSummary => {
                "Should my report be a checklist or a short summary?"
            }
            Self::ChangesFirst | Self::ChecksFirst => {
                "Should my report list changes or checks first?"
            }
        };
        format!("{prompt} My recommendation is to {}.", self.choice())
    }

    fn choice(self) -> &'static str {
        match self {
            Self::ReportChecklist => "use a checklist",
            Self::ReportSummary => "use a short summary",
            Self::ChangesFirst => "list changes first",
            Self::ChecksFirst => "list checks first",
        }
    }
}

pub(crate) fn enabled(team: &Team) -> bool {
    let d = team.settings.delegations;
    team.status == TeamStatus::Running
        && d.answer_members
        && d.autonomy.is_some_and(|p| p.answer_recommended)
}

pub(super) fn current(
    ctx: &Context<'_>,
    id: u32,
    generation: u32,
    attempt: &str,
    member: &str,
    session: &SessionKey,
) -> Result<String> {
    let node = ctx.live_node(id)?;
    let owner = ctx.member(member)?;
    if ctx.team.status != TeamStatus::Running
        || ctx.generation(id)? != generation
        || node.hold
        || node.state != NodeState::InProgress
        || node.kind != NodeKind::Task
        || owner.state != MemberState::Active
        || owner.session.as_ref() != Some(session)
        || ctx.pending(id)?.is_some()
    {
        return Err(stale());
    }
    let observation = rows::observation(ctx.db, &ctx.team.id, id)?.ok_or_else(stale)?;
    if observation.attempt_id != attempt
        || observation.attempt_conflict
        || observation.current_cancelled
        || observation.cancelled
        || observation.key != KeyState::Ours
        || observation.stage != TaskStage::InProgress
    {
        return Err(stale());
    }
    let proof = review::evidence(ctx, &node)?;
    proof.check(ctx.db, ctx.team, &node, generation)?;
    if proof.link.is_some()
        || proof.attempt != attempt
        || proof.outcome != "active"
        || &proof.executor != session
    {
        return Err(stale());
    }
    let delivered:bool = ctx.db.query_row(
        "SELECT EXISTS(SELECT 1 FROM effects WHERE request_id=?1 AND team=?2 AND node=?3 AND generation=?4 AND member=?5 AND state='submitted')",
        params![attempt,ctx.team.id,id,generation,member], |r|r.get(0)).map_err(storage)?;
    if !delivered {
        return Err(stale());
    }
    Ok(proof.revision.clone())
}

pub(super) fn ask(ctx: &mut Context<'_>) -> Result<()> {
    let Operation::AskRoutine {
        node,
        generation,
        attempt,
        recommended,
    } = ctx.op
    else {
        unreachable!()
    };
    let Actor::Session {
        member, session, ..
    } = ctx.actor
    else {
        return Err(stale());
    };
    if !enabled(ctx.team) || member == &ctx.team.lead {
        return Err(stale());
    }
    uuid(attempt)?;
    let revision = current(ctx, *node, *generation, attempt, member, session)?;
    let due = ctx
        .now
        .checked_add(Autonomy::ANSWER_TIMEOUT_MS)
        .ok_or_else(stale)?;
    talk::question(ctx, node, generation, &recommended.question())?;
    ctx.db.execute(
        "INSERT INTO routine_questions(item,team,node,generation,member,session,attempt,revision,recommended,due_ms)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
        params![ctx.reply.item,ctx.team.id,node,generation,member,encode(session)?,attempt,revision,encode(recommended)?,due]).map_err(storage)?;
    Ok(())
}

pub(super) fn answer(ctx: &mut Context<'_>) -> Result<()> {
    let Operation::AnswerRoutine {
        item,
        node,
        generation,
    } = ctx.op
    else {
        unreachable!()
    };
    // Compare the exact original question under the same writer as Reply.
    // Time comes from the home service, never from a session's request.
    let (member,session,attempt,revision,recommended,body,actor): (String,SessionKey,String,String,Recommendation,String,String) = ctx.db.query_row(
        "SELECT q.member,q.session,q.attempt,q.revision,q.recommended,i.text,i.actor
         FROM routine_questions q JOIN inbox i ON i.seq=q.item AND i.team=q.team AND i.node=q.node AND i.generation=q.generation
         WHERE q.item=?1 AND q.team=?2 AND q.node=?3 AND q.generation=?4 AND q.state='waiting'
         AND q.due_ms<=?5 AND q.due_ms=i.created_ms+?6 AND i.state='open' AND i.reply IS NULL
         AND i.kind GLOB 'question:*'",
        params![item,ctx.team.id,node,generation,ctx.now,Autonomy::ANSWER_TIMEOUT_MS],
        |r|Ok((r.get(0)?,store::sql_json(r,1)?,r.get(2)?,r.get(3)?,store::sql_json(r,4)?,r.get(5)?,r.get(6)?)))
        .optional().map_err(storage)?.ok_or_else(stale)?;
    let original = Actor::Session {
        person: ctx.team.owner.clone(),
        team: ctx.team.id.clone(),
        member: member.clone(),
        session: session.clone(),
    };
    let exact = current(ctx, *node, *generation, &attempt, &member, &session);
    // An obsolete or unreadable question remains available for a human
    // answer. Never silently revive it when the team resumes or a task returns.
    let valid = enabled(ctx.team)
        && member != ctx.team.lead
        && exact.is_ok_and(|r| r == revision)
        && recommended.question() == body
        && encode(&original)? == actor;
    ctx.db
        .execute(
            "UPDATE routine_questions SET state=?2,settled_ms=?3 WHERE item=?1",
            params![item, if valid { "answered" } else { "manual" }, ctx.now],
        )
        .map_err(storage)?;
    if !valid {
        ctx.event = Some("routine_deferred");
        return Ok(());
    }
    let answer = format!(
        "Team service recommendation for report formatting only. Please {}.",
        recommended.choice()
    );
    let updated = ctx.db.execute("UPDATE inbox SET reply=?3,reply_actor=?4,state='closed' WHERE team=?1 AND seq=?2 AND state='open' AND reply IS NULL",
        params![ctx.team.id,item,answer,encode(ctx.actor)?]).map_err(storage)?;
    if updated != 1 {
        return Err(stale());
    }
    ctx.event = Some("routine_answered");
    timers::mark_answer(ctx, *item)
}

pub(crate) fn due(store: &Store, team: &Team, now: i64) -> Result<Vec<Operation>> {
    if !enabled(team) {
        return Ok(Vec::new());
    }
    let db = store.db.as_ref().ok_or_else(missing)?;
    let mut statement = db
        .prepare(
            "SELECT item,node,generation FROM routine_questions INDEXED BY routine_due
         WHERE team=?1 AND state='waiting' AND due_ms<=?2 ORDER BY due_ms,item LIMIT 8",
        )
        .map_err(storage)?;
    let due = statement
        .query_map(params![team.id, now], |r| {
            Ok(Operation::AnswerRoutine {
                item: r.get(0)?,
                node: r.get(1)?,
                generation: r.get(2)?,
            })
        })
        .map_err(storage)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(storage);
    due
}
