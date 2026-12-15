//! Only an explicit positive stage verdict on a durably ready attempt can
//! contribute to the final packet. A capability to override team routing,
//! a staffing failure and a pipeline hand-back are never passing evidence.
use super::*;

pub(in crate::teams::ops) fn before_verdict(
    ctx: &Context<'_>,
    target: &Node,
    stage: &Node,
    pass: bool,
) -> Result<()> {
    let Some(b) = binding(ctx.db, &ctx.team.id, target.id)? else {
        return review::ready(ctx, target);
    };
    let parent = review::evidence(ctx, target)?;
    parent.reported(ctx.db, ctx.team, target, ctx.generation(target.id)?)?;
    b.route(
        ctx.team,
        &target.role,
        &target.pipeline,
        target.implementer.as_deref(),
    )?;
    if !b.matches(parent.link.as_ref()) {
        return Err(stale());
    }
    if pass {
        review::evidence(ctx, stage)?.exact_report(
            ctx.db,
            ctx.team,
            stage,
            ctx.generation(stage.id)?,
        )?;
    }
    Ok(())
}

type StageResult = (u32, String, String, String, String, String);

pub(super) fn digest(
    db: &Connection,
    team: &Team,
    parent: &Node,
    generation: u32,
) -> Result<Option<String>> {
    let spec = team
        .bundle
        .pipelines
        .iter()
        .find(|p| p.id == parent.pipeline)
        .ok_or_else(stale)?;
    let mut statement=db.prepare("SELECT node FROM stage_tasks WHERE team=?1 AND target=?2 AND generation=?3 AND state='finished' ORDER BY node LIMIT ?4").map_err(storage)?;
    let ids = statement
        .query_map(
            params![team.id, parent.id, generation, spec.stages.len() + 1],
            |r| r.get::<_, u32>(0),
        )
        .map_err(storage)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(storage)?;
    if ids.len() != spec.stages.len() {
        return Ok(None);
    }
    let mut hash = Sha256::new();
    hash.update(serde_json::to_vec(&spec.stages).map_err(storage)?);
    for (index, (step, id)) in spec.stages.iter().zip(ids).enumerate() {
        let n = rows::node(db, &team.id, id)?.ok_or_else(stale)?;
        if n.stage_of != Some(parent.id)
            || n.round != parent.round
            || n.stage_index as usize != index
            || n.role != step.role
            || n.kind != NodeKind::Stage
            || n.task.is_none()
        {
            return Ok(None);
        }
        // Task markers may be released after the stage completes. Its
        // immutable result and verdict stay with its exact generation.
        let row:Option<StageResult>=db.query_row(
            "SELECT v.generation,v.actor,v.text,t.digest,t.attempt,t.commit_id
             FROM verdicts v JOIN task_results t USING(team,node,generation) JOIN reports r USING(team,node,generation)
             WHERE v.team=?1 AND v.node=?2 AND v.pass=1 AND t.outcome='ready' AND t.commit_id=r.commit_id
             AND v.generation=(SELECT generation FROM nodes WHERE team=?1 AND id=?2 UNION ALL
               SELECT generation FROM node_archive WHERE team=?1 AND id=?2 LIMIT 1)",
            params![team.id,id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?))).optional().map_err(storage)?;
        let Some(row) = row else { return Ok(None) };
        hash.update(serde_json::to_vec(&(id, n.task, n.round, row)).map_err(storage)?);
    }
    Ok(Some(format!("{:x}", hash.finalize())))
}
