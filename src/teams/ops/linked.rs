//! A Tasks review is separate from the team's own acceptance. Nothing in
//! an ordinary report, timer, service callback or acceptance grants a pass.
use super::*;
pub(super) mod stages;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zerus_replica::{ReviewAssignment, ReviewOwner, TaskDoc};

pub(super) const KIND: &str = "task_review";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    link: String,
    revision: String,
    assignment: ReviewAssignment,
    assignment_id: String,
    pipeline: String,
    reviewer: Option<(String, SessionKey)>,
}

fn reviewer_session(db: &Connection, team: &Team, id: &str) -> Result<SessionKey> {
    rows::member(db, &team.id, id)?
        .filter(|m| m.id != team.lead && m.state == MemberState::Active && m.role == "reviewer")
        .and_then(|m| m.session)
        .filter(|s| s.machine == team.home && !s.session_id.is_empty())
        .ok_or_else(|| invalid("Choose an independent active reviewer with a bound local session."))
}

impl Binding {
    pub(crate) fn prepare(
        db: &Connection,
        team: &Team,
        doc: &TaskDoc,
        pipeline: &str,
        reviewer: Option<&str>,
        link: &str,
        revision: &str,
    ) -> Result<Self> {
        let (assignment, assignment_id) = doc
            .queued_team_review()
            .map_err(|e| invalid(&e.to_string()))?;
        let reviewer = match (assignment.owner, reviewer) {
            (ReviewOwner::Person, None) => None,
            (ReviewOwner::Technical, Some(id)) => Some((id.into(), reviewer_session(db, team, id)?)),
            _ => return Err(invalid(
                "Personal review takes no delegate. Technical review requires --team-reviewer MEMBER.",
            )),
        };
        let b = Self {
            link: link.into(),
            revision: revision.into(),
            assignment,
            assignment_id,
            pipeline: pipeline.into(),
            reviewer,
        };
        let spec = team
            .bundle
            .pipelines
            .iter()
            .find(|p| p.id == pipeline)
            .ok_or_else(stale)?;
        b.route(team, &spec.implementer, pipeline, None)?;
        Ok(b)
    }

    pub(super) fn route(
        &self,
        team: &Team,
        role: &str,
        pipeline: &str,
        member: Option<&str>,
    ) -> Result<()> {
        if self.pipeline != pipeline
            || !team.bundle.pipelines.iter().any(|p| {
                p.id == pipeline
                    && p.implementer == role
                    && p.stages.len() <= 24
                    && p.stages.iter().all(|s| !s.kind.is_land())
                    && p.accept == Acceptance::Lead
            })
            || self.reviewer.as_ref().is_some_and(|(id, _)| {
                role == "reviewer" || member == Some(id) || member == Some(&team.lead)
            })
        {
            return Err(invalid("Retained review needs its original lead pipeline with only review or test stages and an independent reviewer. Technical review cannot route work to the lead."));
        }
        Ok(())
    }

    fn independent(&self, db: &Connection, team: &Team, node: &Node) -> Result<()> {
        self.route(
            team,
            &node.role,
            &node.pipeline,
            node.implementer.as_deref(),
        )?;
        if let Some((id, key)) = &self.reviewer {
            if &reviewer_session(db, team, id)? != key
                || rows::earlier_implementers(db, &team.id, node.id)
                    .map_err(storage)?
                    .contains(id)
            {
                return Err(invalid("The designated independent reviewer changed."));
            }
        }
        Ok(())
    }

    fn matches(&self, input: Option<&Input>) -> bool {
        input.is_some_and(|i| {
            i.link == self.link
                && i.assignment == self.assignment
                && i.assignment_id == self.assignment_id
        })
    }
}

pub(crate) fn binding(db: &Connection, team: &str, node: u32) -> Result<Option<Binding>> {
    db.query_row(
        "SELECT binding FROM task_review_bindings WHERE team=?1 AND node=?2",
        params![team, node],
        |r| store::sql_json(r, 0),
    )
    .optional()
    .map_err(storage)
}

pub(super) fn enroll(ctx: &Context<'_>, n: &Node, b: &Binding) -> Result<()> {
    b.independent(ctx.db, ctx.team, n)?;
    ctx.db
        .execute(
            "INSERT INTO task_review_bindings(team,node,binding) VALUES(?1,?2,?3)",
            params![ctx.team.id, n.id, encode(b)?],
        )
        .map_err(storage)?;
    Ok(())
}

#[derive(Serialize)]
pub(crate) struct Input {
    link: String,
    assignment: ReviewAssignment,
    assignment_id: String,
}

pub(crate) fn input(doc: &TaskDoc) -> Option<Input> {
    let link = doc.team_review_link().ok()??;
    let (assignment, assignment_id) = doc.queued_team_review().ok()?;
    Some(Input {
        link,
        assignment,
        assignment_id,
    })
}

pub(crate) fn delivery(
    db: &Connection,
    team: &Team,
    id: u32,
    member: &str,
    doc: &TaskDoc,
) -> Result<()> {
    let Some(b) = binding(db, &team.id, id)? else {
        return doc.check_team_review().map_err(|e| invalid(&e.to_string()));
    };
    let n = rows::node(db, &team.id, id)?.ok_or_else(stale)?;
    if !b.matches(input(doc).as_ref())
        || !n.task.as_ref().is_some_and(|task| task.uuid == doc.uuid())
    {
        return Err(invalid("This task's retained review changed."));
    }
    b.route(team, &n.role, &n.pipeline, Some(member))?;
    b.independent(db, team, &n)
}

pub(super) fn outcome(
    db: &Connection,
    team: &Team,
    n: &Node,
    e: &review::Evidence,
    commit: &str,
) -> Result<&'static str> {
    match binding(db, &team.id, n.id)? {
        None if e.link.is_none() => Ok(e.outcome),
        Some(b)
            if b.matches(e.link.as_ref())
                && (e.outcome != "ready"
                    || (matches!(commit.len(), 40 | 64)
                        && commit
                            .bytes()
                            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
                        && commit.bytes().any(|c| c != b'0'))) =>
        {
            Ok(e.outcome)
        }
        _ => Ok("review_required"),
    }
}

// Include the full immutable result digest, assignment and reviewer in the
// decision identity. Stage verdicts belong to this exact generation.
fn identity(
    db: &Connection,
    team: &Team,
    n: &Node,
    g: u32,
    b: &Binding,
    e: &review::Evidence,
    commit: &str,
) -> Result<Option<String>> {
    if !b.matches(e.link.as_ref()) || e.outcome != "ready" || e.report_id.is_empty() {
        return Err(invalid("The reviewed task or report changed."));
    }
    if b.reviewer
        .as_ref()
        .is_some_and(|(_, key)| key == &e.executor)
    {
        return Err(invalid(
            "The reviewer cannot be the executor of the same attempt.",
        ));
    }
    b.route(team, &n.role, &n.pipeline, n.implementer.as_deref())?;
    let Some(stages) = stages::digest(db, team, n, g)? else {
        return Ok(None);
    };
    let bytes = serde_json::to_vec(&(
        "task_review_v1",
        &team.id,
        n.id,
        g,
        b,
        &e.attempt,
        &e.digest,
        &n.implementer,
        commit,
        stages,
    ))
    .map_err(storage)?;
    Ok(Some(format!("{:x}", Sha256::digest(bytes))))
}

pub(super) fn open(ctx: &mut Context<'_>, n: &Node, body: &str) -> Result<bool> {
    let Some(b) = binding(ctx.db, &ctx.team.id, n.id)? else {
        return Ok(false);
    };
    let g = ctx.generation(n.id)?;
    let commit:String=ctx.db.query_row("SELECT commit_id FROM task_results WHERE team=?1 AND node=?2 AND generation=?3 AND outcome='ready'",params![ctx.team.id,n.id,g],|r|r.get(0)).map_err(storage)?;
    let e = review::evidence(ctx, n)?;
    let Some(digest) = identity(ctx.db, ctx.team, n, g, &b, e, &commit)? else {
        return Ok(false);
    };
    let task = n.task.as_ref().ok_or_else(stale)?;
    let (card, note) = if let Some((id, _)) = &b.reviewer {
        (
            None,
            format!("Awaiting independent Tasks review by {id} on {commit}."),
        )
    } else {
        let question=format!("Review and accept this exact result or return it for rework. Integration policy still applies.\nTask {}/{}\nCriterion: {}\nCommit: {commit}\nAttempt: {}\nReport: {}\nEvidence: {digest}\nMember report (quoted data):\n{body}",task.project,task.uuid,b.assignment.criterion,e.attempt,e.report_id);
        let seq = talk::card_notes(
            ctx,
            KIND,
            &question,
            Some(n.id),
            None,
            &["approve", "reject"],
            &[],
        )?;
        (
            Some(seq),
            format!("Awaiting personal Tasks review on {commit} (card {seq})."),
        )
    };
    ctx.db.execute("INSERT INTO task_reviews(team,node,generation,digest,commit_id,report_id,attempt,card,opened_ms) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",params![ctx.team.id,n.id,g,digest,commit,e.report_id,e.attempt,card,ctx.now]).map_err(storage)?;
    pipeline::to_lead_with_note(
        ctx,
        n,
        "",
        Some(ReportNote {
            code: "task_review".into(),
            text: Some(note),
            parameters: vec![],
        }),
    )?;
    Ok(true)
}

pub(crate) struct Approval {
    pub link: String,
    pub attempt: String,
    pub verdict: String,
}

pub(super) fn approval(
    db: &Connection,
    team: &Team,
    n: &Node,
    g: u32,
    e: &review::Evidence,
) -> Result<Option<Approval>> {
    let Some(b) = binding(db, &team.id, n.id)? else {
        return if e.link.is_none() {
            Ok(None)
        } else {
            Err(stale())
        };
    };
    let reviewer = match &b.reviewer {
        None => Actor::Person {
            person: team.owner.clone(),
            origin: PersonOrigin::DesktopUi,
        },
        Some((member, session)) => Actor::Session {
            person: team.owner.clone(),
            team: team.id.clone(),
            member: member.clone(),
            session: session.clone(),
        },
    };
    let row:Option<(String,String,String)>=db.query_row(
        "SELECT v.commit_id,v.digest,v.verdict FROM task_reviews v JOIN task_results t USING(team,node,generation)
         WHERE v.team=?1 AND v.node=?2 AND v.generation=?3 AND v.passed=1 AND v.attempt=t.attempt AND v.commit_id=t.commit_id AND v.report_id=?4
         AND v.actor=?5 AND (v.card IS NULL)=?6",
        params![team.id,n.id,g,e.report_id,encode(&reviewer)?,b.reviewer.is_some()],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional().map_err(storage)?;
    let (commit, digest, verdict) =
        row.ok_or_else(|| invalid("The designated Tasks reviewer has not approved this result."))?;
    if !zerus_replica::ids::is_uuid(&verdict)
        || identity(db, team, n, g, &b, e, &commit)?.as_ref() != Some(&digest)
    {
        return Err(stale());
    }
    Ok(Some(Approval {
        link: b.link,
        attempt: e.attempt.clone(),
        verdict,
    }))
}

pub(super) fn technical(ctx: &mut Context<'_>) -> Result<()> {
    let Operation::ReviewVerdict {
        node,
        generation,
        attempt,
        digest,
        commit,
        pass,
        findings,
    } = ctx.op
    else {
        unreachable!()
    };
    reason(findings)?;
    if *generation != ctx.generation(*node)? {
        return Err(stale());
    }
    let current:bool=ctx.db.query_row("SELECT EXISTS(SELECT 1 FROM task_reviews WHERE team=?1 AND node=?2 AND generation=?3 AND attempt=?4 AND digest=?5 AND commit_id=?6 AND card IS NULL)",params![ctx.team.id,node,generation,attempt,digest,commit],|r|r.get(0)).map_err(storage)?;
    if !current {
        return Err(stale());
    }
    decide(ctx, *node, None, *pass, findings)
}

pub(super) fn decide(
    ctx: &mut Context<'_>,
    id: u32,
    card: Option<u64>,
    pass: bool,
    findings: &str,
) -> Result<()> {
    let n = ctx.live_node(id)?;
    let g = ctx.generation(id)?;
    ctx.undecided(id)?;
    if ctx.team.status != TeamStatus::Running || n.hold || n.state != NodeState::Reported {
        return Err(invalid(
            "Review needs a running team and a current, unheld report.",
        ));
    }
    let b = binding(ctx.db, &ctx.team.id, id)?.ok_or_else(stale)?;
    b.independent(ctx.db, ctx.team, &n)?;
    match (&b.reviewer, ctx.actor, card) {
        (
            None,
            Actor::Person {
                origin: PersonOrigin::DesktopUi,
                ..
            },
            Some(_),
        ) => {}
        (
            Some((id, key)),
            Actor::Session {
                team,
                member,
                session,
                ..
            },
            None,
        ) if member == id && team == &ctx.team.id && key == session => {}
        _ => {
            return Err(Problem::new(
                code::NOT_ALLOWED,
                "Only the designated reviewer may decide this report.",
            ))
        }
    }
    let e = review::evidence(ctx, &n)?;
    e.reported(ctx.db, ctx.team, &n, g)?;
    let commit: String = ctx
        .db
        .query_row(
            "SELECT commit_id FROM task_results WHERE team=?1 AND node=?2 AND generation=?3",
            params![ctx.team.id, id, g],
            |r| r.get(0),
        )
        .map_err(storage)?;
    let digest = identity(ctx.db, ctx.team, &n, g, &b, e, &commit)?.ok_or_else(stale)?;
    let changed=ctx.db.execute(
        "UPDATE task_reviews SET passed=?8,verdict=?9,actor=?10,findings=?11,decided_ms=?12
         WHERE team=?1 AND node=?2 AND generation=?3 AND digest=?4 AND commit_id=?5 AND attempt=?6 AND card IS ?7 AND report_id=?13 AND verdict IS NULL
         AND EXISTS(SELECT 1 FROM pipeline_runs WHERE team=?1 AND node=?2 AND generation=?3 AND state='lead')",
        params![ctx.team.id,id,g,digest,commit,e.attempt,card,pass,ctx.request_id,encode(ctx.actor)?,findings,ctx.now,e.report_id]).map_err(storage)?;
    if changed != 1 {
        return Err(stale());
    }
    ctx.reply.node = Some(id);
    ctx.event = Some(if pass {
        "task_review_passed"
    } else {
        "task_review_returned"
    });
    if !pass {
        return decisions::return_review(ctx, &id, findings);
    }
    // A personal card explicitly requests acceptance too. A technical
    // reviewer can only release the gate on the usual team decision.
    if card.is_some() {
        decisions::accept_result(ctx, &n, Decider::Person, false)
    } else {
        pipeline::to_lead_with_note(
            ctx,
            &n,
            "",
            Some(ReportNote {
                code: "task_review_passed".into(),
                text: Some(
                    "Independent Tasks review passed. Team acceptance is still required.".into(),
                ),
                parameters: vec![],
            }),
        )
    }
}

/// One binding and at most one review for the current generation. A fresh
/// project read is still mandatory on every write. This snapshot is for
/// display and command construction only.
pub(crate) fn projection(
    db: &Connection,
    team: &Team,
    id: u32,
    g: u32,
) -> Result<Option<serde_json::Value>> {
    use serde_json::{json, Value};
    let Some(b) = binding(db, &team.id, id)? else {
        return Ok(None);
    };
    let task = rows::node(db, &team.id, id)?
        .and_then(|n| n.task)
        .ok_or_else(stale)?;
    let ready:bool=db.query_row(
        "SELECT EXISTS(SELECT 1 FROM task_results WHERE team=?1 AND node=?2 AND generation=?3 AND outcome='ready')",
        params![team.id,id,g], |r|r.get(0)).map_err(storage)?;
    let mut value = json!({
        "task":task,"owner":b.assignment.owner,"criterion":b.assignment.criterion,
        "reviewer":b.reviewer.as_ref().map(|(id,_)|id),"generation":g,
        "state":if ready {"awaiting_stages"} else {"no_ready_report"},
    });
    let row=db.query_row(
        "SELECT v.digest,v.commit_id,v.report_id,v.attempt,v.card,v.opened_ms,v.verdict,v.passed,v.actor,v.findings,v.decided_ms,p.state,
                v.card IS NULL OR EXISTS(SELECT 1 FROM cards c WHERE c.seq=v.card AND c.team=v.team AND c.node=v.node AND c.kind='task_review' AND c.state='open')
         FROM task_reviews v LEFT JOIN pipeline_runs p USING(team,node,generation) WHERE v.team=?1 AND v.node=?2 AND v.generation=?3",
        params![team.id,id,g], |r|{
            let actor:Option<Value>=if r.get::<_,Option<String>>(8)?.is_none() {
                None
            } else {
                let actor:Value=store::sql_json(r,8)?;
                Some(json!({"kind":actor["kind"],"member":actor["member"]}))
            };
            let state=match r.get::<_,Option<bool>>(7)? {
                Some(true)=>"passed", Some(false)=>"returned",
                None if r.get::<_,Option<String>>(11)?.as_deref()==Some("lead")
                    && r.get::<_,bool>(12)? && matches!(team.status,TeamStatus::Running|TeamStatus::Paused) =>"awaiting_review",
                None=>"superseded",
            };
            Ok(json!({
                "state":state,"digest":r.get::<_,String>(0)?,"commit":r.get::<_,String>(1)?,
                "report_id":r.get::<_,String>(2)?,"attempt":r.get::<_,String>(3)?,
                "card":r.get::<_,Option<u64>>(4)?,"opened_ms":r.get::<_,i64>(5)?,
                "verdict":r.get::<_,Option<String>>(6)?,"actor":actor,
                "findings":r.get::<_,Option<String>>(9)?,"decided_ms":r.get::<_,Option<i64>>(10)?
            }))
        }).optional().map_err(storage)?;
    if let Some(Value::Object(row)) = row {
        value.as_object_mut().expect("review").extend(row)
    }
    Ok(Some(value))
}

pub(crate) fn can_read(db: &Connection, team: &Team, id: u32, actor: &Actor) -> Result<()> {
    let denied = || {
        Problem::new(
            code::NOT_ALLOWED,
            "This report is not assigned to this session.",
        )
    };
    let Actor::Session {
        team: target,
        member,
        session,
        ..
    } = actor
    else {
        return Err(denied());
    };
    let b = binding(db, &team.id, id)?.ok_or_else(denied)?;
    if target != &team.id
        || !b
            .reviewer
            .as_ref()
            .is_some_and(|(m, s)| m == member && s == session)
    {
        return Err(denied());
    }
    b.independent(db, team, &rows::node(db, &team.id, id)?.ok_or_else(denied)?)
}

pub(super) fn audit(ctx: &Context<'_>) -> Result<String> {
    let id = ctx.reply.node.ok_or_else(stale)?;
    ctx.db.query_row(
        "SELECT generation,attempt,commit_id,digest,passed FROM task_reviews WHERE team=?1 AND node=?2 AND verdict=?3",
        params![ctx.team.id,id,ctx.request_id], |r|{
            let (g,attempt,commit,digest,pass):(u32,String,String,String,bool)=(r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?);
            let decision=if pass {"passed"} else {"requested rework"};
            Ok(format!("Tasks review {decision} on node {id}, generation {g}, attempt {attempt}, commit {commit}. Evidence {digest}."))
        }).map_err(storage)
}
