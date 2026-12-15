//! Task decisions use the exact current replica, never the inbox text. Hold
//! the project lock before the team writer, through the receipt transaction.
//! Only the named task and (for a verdict) its parent are read.
use super::*;
use sha2::{Digest, Sha256};
use std::time::{Duration, Instant};
use store::phase_controls::task_custody::copy;
use zerus_replica::{
    execution::{Phase as ExecutionPhase, ReportKind},
    ProjectStore, Stage, TaskDoc,
};

pub(crate) struct Evidence {
    task: TaskRef,
    pub(super) revision: String,
    pub(super) attempt: String,
    pub(super) executor: SessionKey,
    pub(super) outcome: &'static str,
    pub(super) digest: String,
    pub(super) link: Option<linked::Input>,
    pub(super) report_id: String,
    text: String,
}

impl Evidence {
    pub(crate) fn read(doc: &TaskDoc, team: &Team) -> Result<Self> {
        let (view, ids) = doc.view_with_history_ids().map_err(storage)?;
        let execution = view.execution.as_ref().ok_or_else(stale)?;
        let current = execution.current.as_ref().ok_or_else(stale)?;
        let executor = current.executor.as_ref().ok_or_else(stale)?;
        if !view.writable
            || view.cancelled_at.is_some()
            || view.team_invalid
            || !view
                .team
                .as_ref()
                .is_some_and(|key| key.team == team.id && key.home == team.home)
            || view.project != team.project
            || executor.machine != team.home
            || executor.session_id.is_empty()
            || execution.conflict
            || !execution.unknown.is_empty()
            || !execution.unexplained.is_empty()
            || current.legacy
            || current.id != current.request_id
            || current.requirement != execution.requirement
            || !matches!(
                (view.stage, current.phase),
                (
                    Stage::Active,
                    ExecutionPhase::Submitted | ExecutionPhase::Running
                ) | (Stage::Review | Stage::Done, ExecutionPhase::Ready)
            )
        {
            return Err(invalid(
                "The original team task or its confirmed attempt changed.",
            ));
        }
        let index = view.team_report_index();
        let entry = index.map(|i| (&ids[i], &view.log[i]));
        let link = linked::input(doc);
        let outcome = if link.is_none() && doc.check_team_review().is_err() {
            "review_required"
        } else if view.stage == Stage::Active {
            "active"
        } else {
            match entry.map(|(_, e)| (e.report_applied, e.report_outcome)) {
                Some((Some(true), Some(ReportKind::Ready))) => "ready",
                Some((Some(true), Some(ReportKind::Blocked))) => "blocked",
                _ => "unresolved",
            }
        };
        // A comment or history-only retry does not replace a reviewed
        // result. Bind the full report (before display truncation), immutable
        // entry ID, attempt and exact requirement, including attachments.
        let attempt = doc
            .attempt(&current.id)
            .map_err(storage)?
            .ok_or_else(stale)?;
        let bytes = serde_json::to_vec(&(
            &view.project,
            &view.uuid,
            &view.title,
            doc.requirement_digest().map_err(storage)?,
            execution.requirement,
            attempt.fingerprint(),
            entry,
            outcome,
        ))
        .map_err(storage)?;
        // Preserve the digest of ordinary tasks already accepted by an older
        // writer. For linked work, editing a title and restoring the same
        // bytes must still invalidate the review. Discussion is independent.
        let mut hash = Sha256::new();
        hash.update(bytes);
        if link.is_some() {
            for (id, event) in ids.iter().zip(&view.log) {
                if matches!(event.kind.as_str(), "title" | "review_assignment") {
                    hash.update((id.len() as u64).to_le_bytes());
                    hash.update(id.as_bytes());
                }
            }
        }
        Ok(Self {
            task: TaskRef {
                project: view.project,
                uuid: view.uuid,
            },
            link,
            report_id: entry.map(|(id, _)| id.clone()).unwrap_or_default(),
            revision: doc.revision(),
            attempt: current.id.clone(),
            executor: SessionKey {
                machine: executor.machine.clone(),
                session_id: executor.session_id.clone(),
            },
            outcome,
            digest: format!("{:x}", hash.finalize()),
            text: crate::teams::tasks::report_text(&view.summary),
        })
    }

    pub(super) fn check(
        &self,
        db: &Connection,
        team: &Team,
        node: &Node,
        generation: u32,
    ) -> Result<()> {
        if node.task.as_ref() != Some(&self.task) {
            return Err(stale());
        }
        let (id, member): (String, String) = db.query_row(
            "SELECT request_id,member FROM effects WHERE team=?1 AND node=?2 AND generation=?3 ORDER BY seq DESC LIMIT 1",
            params![team.id,node.id,generation], |r| Ok((r.get(0)?,r.get(1)?)))
            .optional().map_err(storage)?.ok_or_else(stale)?;
        if self.attempt != id
            || !rows::member(db, &team.id, &member)?.is_some_and(|m| {
                m.state != MemberState::Removed && m.session.as_ref() == Some(&self.executor)
            })
        {
            return Err(invalid("The report holder or task attempt changed."));
        }
        Ok(())
    }

    pub(crate) fn ready(
        &self,
        db: &Connection,
        team: &Team,
        node: &Node,
        generation: u32,
    ) -> Result<Option<linked::Approval>> {
        self.reported(db, team, node, generation)?;
        linked::approval(db, team, node, generation, self)
    }

    pub(super) fn reported(
        &self,
        db: &Connection,
        team: &Team,
        node: &Node,
        generation: u32,
    ) -> Result<()> {
        self.check(db, team, node, generation)?;
        if node.decided_by == Some(Decider::Lead)
            && node.implementer.as_ref() == Some(&team.lead)
            && !store::phase_controls::lead_work(db, team, node)?
        {
            return Err(invalid("Lead self-acceptance is no longer authorized."));
        }
        // A stage gives an independent verdict while still Active. A
        // blocked report, including one racing that verdict, cannot pass.
        if node.kind == NodeKind::Stage && matches!(self.outcome, "active" | "ready") {
            return Ok(());
        }
        self.exact_report(db, team, node, generation)
    }

    pub(super) fn exact_report(
        &self,
        db: &Connection,
        team: &Team,
        node: &Node,
        generation: u32,
    ) -> Result<()> {
        if self.outcome != "ready" {
            return Err(invalid(explanation(self.outcome)));
        }
        let matching: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM task_results t JOIN reports r USING(team,node,generation)
             WHERE t.team=?1 AND t.node=?2 AND t.generation=?3 AND t.attempt=?4 AND t.digest=?5
             AND t.outcome='ready' AND t.commit_id=r.commit_id)",
            params![team.id,node.id,generation,self.attempt,self.digest], |r|r.get(0)).map_err(storage)?;
        if !matching {
            return Err(invalid("The exact ready report is missing or changed. Return or reassign this task for a new attempt."));
        }
        Ok(())
    }
}

fn explanation(outcome: &str) -> &'static str {
    match outcome {
        "blocked" => "Blocked. The lead must resolve the blocker and return or reassign the task.",
        "review_required" => {
            "A separate Tasks review is required. The team cannot accept this result."
        }
        _ => "The report outcome is unconfirmed. Return or reassign the task for a new attempt.",
    }
}

pub(super) struct Prepared {
    _store: ProjectStore,
    copy: copy::Copy,
    items: Vec<(u32, Evidence)>,
}

pub(super) fn prepare(store: &Store, request: &Request) -> Result<Option<Prepared>> {
    let db = store.db.as_ref().ok_or_else(missing)?;
    let id = match &request.operation {
        Operation::AskOwner { node, .. }
        | Operation::AnswerChoice { node, .. }
        | Operation::AskRoutine { node, .. }
        | Operation::AnswerRoutine { node, .. }
        | Operation::ReviewVerdict { node, .. }
        | Operation::Accept { node }
        | Operation::RecordReport { node, .. }
        | Operation::Verdict { node, .. } => *node,
        Operation::DecideCard { card, decision } => {
            let node: Option<u32> = db.query_row(
                "SELECT node FROM cards WHERE team=?1 AND seq=?2 AND (kind IN ('implementation_choice','task_review') OR (?3='approve' AND kind IN ('integration','pipeline_acceptance')))",
                params![request.team,card,decision], |r|r.get(0)).optional().map_err(storage)?;
            let Some(node) = node else { return Ok(None) };
            node
        }
        _ => return Ok(None),
    };
    if db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM requests WHERE id=?1)",
            [&request.request_id],
            |r| r.get::<_, bool>(0),
        )
        .map_err(storage)?
    {
        return Ok(None);
    }
    let team = rows::team(db, &request.team)?.ok_or_else(missing)?;
    let node = rows::node(db, &team.id, id)?.ok_or_else(missing)?;
    let mut nodes = vec![id];
    if let Operation::Verdict { .. } = &request.operation {
        nodes.push(node.stage_of.ok_or_else(stale)?);
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    let copy = copy::Copy::pin(store.state(), &team.project)?;
    let project = ProjectStore::open_copy_review(
        &store.state().join("replica"),
        &team.project,
        Duration::from_millis(300),
    )
    .map_err(storage)?
    .ok_or_else(|| Problem::new(code::STORE_BUSY, "The team task store is busy."))?;
    let mut admitted = project.admit_until(deadline).ok_or_else(stale)?;
    let mut remaining = copy::MAX_BYTES;
    let mut items = Vec::new();
    for id in nodes {
        let task = rows::node(db, &team.id, id)?
            .and_then(|n| n.task)
            .ok_or_else(stale)?;
        uuid(&task.uuid)?;
        if task.project != team.project || Instant::now() >= deadline {
            return Err(stale());
        }
        copy::task_bytes(project.dir(), &task.uuid, &mut remaining)?;
        let doc = admitted.load_complete(&task.uuid).map_err(storage)?;
        admitted.cutover_ready(&doc).map_err(storage)?;
        items.push((id, Evidence::read(&doc, &team)?));
    }
    drop(admitted);
    Ok(Some(Prepared {
        _store: project,
        copy,
        items,
    }))
}

pub(super) fn evidence<'a>(ctx: &'a Context<'_>, node: &Node) -> Result<&'a Evidence> {
    let prepared = ctx
        .review
        .as_ref()
        .map_err(Clone::clone)?
        .as_ref()
        .ok_or_else(stale)?;
    if !prepared.copy.current() {
        return Err(stale());
    }
    prepared
        .items
        .iter()
        .find(|(id, _)| *id == node.id)
        .map(|(_, e)| e)
        .ok_or_else(stale)
}

pub(super) fn ready(ctx: &Context<'_>, node: &Node) -> Result<()> {
    // The qualified Land path already holds both documents.
    if matches!(ctx.op, Operation::LandVerdict { .. }) {
        return Ok(());
    }
    #[cfg(test)]
    if tests::modeled_task(ctx, node)? {
        return Ok(());
    }
    evidence(ctx, node)?
        .ready(ctx.db, ctx.team, node, ctx.generation(node.id)?)
        .map(|_| ())
}

pub(super) fn record(
    ctx: &Context<'_>,
    node: &Node,
    text: &str,
    commit: &str,
) -> Result<Option<ReportNote>> {
    #[cfg(test)]
    if tests::modeled_task(ctx, node)? {
        return Ok(None);
    }
    let evidence = evidence(ctx, node)?;
    let generation = ctx.generation(node.id)?;
    evidence.check(ctx.db, ctx.team, node, generation)?;
    let observation = rows::observation(ctx.db, &ctx.team.id, node.id)?.ok_or_else(stale)?;
    let outcome = linked::outcome(ctx.db, ctx.team, node, evidence, commit)?;
    if observation.revision != evidence.revision
        || evidence.attempt != observation.attempt_id
        || evidence.outcome == "active"
        || (outcome == "ready" && commit.is_empty())
        || crate::teams::clean::lines(&evidence.text) != text
    {
        return Err(stale());
    }
    ctx.db.execute(
        "INSERT INTO task_results(team,node,generation,attempt,digest,outcome,commit_id) VALUES(?1,?2,?3,?4,?5,?6,?7)",
        params![ctx.team.id,node.id,generation,evidence.attempt,evidence.digest,outcome,commit]).map_err(storage)?;
    Ok((outcome != "ready").then(|| ReportNote {
        code: format!("report_{outcome}"),
        text: Some(explanation(outcome).into()),
        parameters: Vec::new(),
    }))
}
